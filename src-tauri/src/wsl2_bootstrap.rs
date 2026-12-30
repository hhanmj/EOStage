//! Dockerless WSL2 rootfs bootstrap, read-only preflight, cancellation, and
//! safe uninstall lifecycle for the dedicated `EOStage-ISCE3` distribution.
//!
//! Compiles unconditionally on macOS, Linux, and Windows:
//! - On Windows (`#[cfg(target_os = "windows")]`), invokes `%SystemRoot%\System32\wsl.exe`
//!   directly via argv (`WSL_UTF8=1`, `CREATE_NO_WINDOW`, UTF-16LE/UTF-8 decoding).
//! - On non-Windows (`#[cfg(not(target_os = "windows"))]`), fails closed gracefully with
//!   `WSL2_REQUIRES_WINDOWS_HOST` without panicking.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use insar_agent::adapters::isce3::{
    LocalWsl2Isce3Plan, WSL2_SANDBOX_ENFORCEMENT_BWRAP, WSL2_SANDBOX_ENFORCEMENT_UNCONFINED,
    WSL2_SANDBOX_UNAVAILABLE_CODE,
};
use insar_agent::compute_target::ComputeJobState;
use insar_agent::remote_job_ledger::now_epoch_ms;
use insar_agent::slurm_controller::SharedRemoteJobLedger;
use insar_agent::wsl2_target::{
    evaluate_wsl2_preflight_raw, is_valid_drvfs_subpath, parse_kernel_semver,
    parse_wsl_list_verbose, validate_wsl2_distro_name, Wsl2DistroState, Wsl2PathTranslator,
    Wsl2PreflightRaw, Wsl2PreflightReport, DEFAULT_WSL2_CONDA_ENV_DIR, DEFAULT_WSL2_DISTRO_NAME,
    DEFAULT_WSL2_USER, DEFAULT_WSL2_WORK_ROOT_POSIX, WSL2_REQUIRES_WINDOWS_HOST_CODE,
};
use insar_core::ProxyPolicy;
use insar_provider::network_proxy::blocking_builder_with_proxy;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

pub const PINNED_ROOTFS_CONTRACT_JSON: &str =
    include_str!("../../contracts/wsl2-isce3-rootfs.v1.json");

pub const WSL2_ROOTFS_SHA256_MISMATCH_CODE: &str = "WSL2_ROOTFS_SHA256_MISMATCH";
pub const WSL2_ROOTFS_SHA256_UNPINNED_CODE: &str = "WSL2_ROOTFS_SHA256_UNPINNED";
pub const WSL2_UNTRUSTED_ORIGIN_CODE: &str = "WSL2_UNTRUSTED_ORIGIN";
pub const WSL2_DISTRO_ALREADY_EXISTS_CODE: &str = "WSL2_DISTRO_ALREADY_EXISTS";
pub const WSL2_INSUFFICIENT_DISK_SPACE_CODE: &str = "WSL2_INSUFFICIENT_DISK_SPACE";
pub const WSL2_UNINSTALL_FORBIDDEN_DISTRO_CODE: &str = "WSL2_UNINSTALL_FORBIDDEN_DISTRO";
pub const WSL2_UNINSTALL_DIR_UNVERIFIED_CODE: &str = "WSL2_UNINSTALL_DIR_UNVERIFIED";
pub const WSL2_INSTALL_MARKER_FILENAME: &str = ".eostage_wsl2_install_marker.json";
pub const WSL2_INTEROP_NOT_HARDENED_CODE: &str = "WSL2_INTEROP_NOT_HARDENED";
pub const WSL2_EXT4_LOW_DISK_CODE: &str = "WSL2_EXT4_LOW_DISK";

const MIN_EXT4_FREE_GB: f64 = 10.0;
const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const WSL_CMD_TIMEOUT: Duration = Duration::from_secs(15);
const WSL_IMPORT_TIMEOUT: Duration = Duration::from_secs(600);
const WSL_DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const WSL_DOWNLOAD_READ_TIMEOUT: Duration = Duration::from_secs(45);
const WSL_DOWNLOAD_TOTAL_TIMEOUT: Duration = Duration::from_secs(1800);
const CANCEL_SIGTERM_GRACE_SECS: u64 = 5;
const CANCEL_SIGKILL_GRACE_SECS: u64 = 5;
const CANCEL_POLL_INTERVAL_MS: u64 = 250;

static TMP_NONCE: AtomicU64 = AtomicU64::new(1);

/// Inline read-only Python probe fallback used if `/opt/eostage/bin/preflight_probe.sh`
/// is absent in a custom or older `EOStage-ISCE3` image.
const INLINE_DISTRO_PREFLIGHT_PY: &str = r##"import configparser,errno,importlib,json,os,shutil,stat,subprocess,tempfile
def pv(n):
 try:
  m=importlib.import_module(n)
  return str(getattr(m,"__version__",getattr(m,"release_version","installed")))
 except Exception: return None
def ro_test():
 bw=shutil.which("bwrap")
 if not bw: return False,None,"bwrap binary not found"
 ver=None
 try:
  r=subprocess.run([bw,"--version"],capture_output=True,text=True,timeout=5)
  if r.returncode==0: ver=r.stdout.strip()
 except Exception: pass
 with tempfile.TemporaryDirectory(prefix="eostage_ro_") as td:
  py="import errno,sys\ntry:\n open('/zone_r/probe/t','w').close(); sys.exit(42)\nexcept OSError as e:\n sys.exit(0 if e.errno==errno.EROFS else 43)\n"
  cmd=[bw,"--unshare-net","--unshare-pid","--die-with-parent","--new-session","--ro-bind","/usr","/usr","--ro-bind","/lib","/lib","--ro-bind","/lib64","/lib64","--ro-bind","/bin","/bin","--ro-bind","/etc","/etc","--ro-bind","/opt/eostage-env","/opt/eostage-env","--ro-bind",td,"/zone_r/probe","--tmpfs","/tmp","--dev","/dev","--proc","/proc","--","/opt/eostage-env/bin/python3","-I","-s","-c",py]
  try:
   r=subprocess.run(cmd,capture_output=True,text=True,timeout=10)
   return (True,ver,None) if r.returncode==0 else (False,ver,f"rc={r.returncode}: {r.stderr.strip()}")
  except Exception as exc: return False,ver,str(exc)
def gpu():
 try: dxg=stat.S_ISCHR(os.stat("/dev/dxg").st_mode)
 except OSError: dxg=False
 cuda=os.access("/usr/lib/wsl/lib/libcuda.so.1",os.R_OK)
 model=None
 smi="/usr/lib/wsl/lib/nvidia-smi"
 if dxg and cuda and os.access(smi,os.X_OK):
  try:
   r=subprocess.run([smi,"--query-gpu=name,memory.total,driver_version","--format=csv,noheader"],capture_output=True,text=True,timeout=5)
   if r.returncode==0: model=next((l.strip() for l in r.stdout.splitlines() if l.strip()),None)
  except Exception: pass
 return bool(dxg and cuda and model),model
def conf_ok():
 try:
  cfg=configparser.RawConfigParser(inline_comment_prefixes=("#",";"))
  if not cfg.read("/etc/wsl.conf",encoding="utf-8"): return False
  if not cfg.has_section("interop"): return False
  return cfg.getboolean("interop","enabled") is False and cfg.getboolean("interop","appendWindowsPath") is False
 except Exception: return False
bo,bv,be=ro_test()
go,gm=gpu()
fs="/var/eostage" if os.path.isdir("/var/eostage") else "/"
st=os.statvfs(fs)
print(json.dumps({"bwrap_ro_verified":bo,"bwrap_version":bv,"bwrap_error":be,"wsl_conf_hardened":conf_ok(),"ext4_free_gb":round((st.f_bavail*st.f_frsize)/(1024.0**3),3),"gpu_available":go,"gpu_model":gm,"packages":{"isce3":pv("isce3"),"nisar":pv("nisar"),"compass":pv("compass"),"dolphin":pv("dolphin"),"mintpy":pv("mintpy"),"numpy":pv("numpy"),"gdal":pv("osgeo.gdal"),"h5py":pv("h5py")}},sort_keys=True))
"##;

#[derive(Debug, Error)]
pub enum Wsl2BootstrapError {
    #[error(
        "{WSL2_REQUIRES_WINDOWS_HOST_CODE}: LocalWSL2 is only supported on Windows 10/11 hosts"
    )]
    RequiresWindowsHost,
    #[error("invalid WSL2 rootfs contract: {0}")]
    InvalidContract(String),
    #[error("invalid WSL2 request: {0}")]
    InvalidRequest(String),
    #[error("security rejected: {0}")]
    SecurityRejected(String),
    #[error("{WSL2_UNTRUSTED_ORIGIN_CODE}: {0}")]
    UntrustedOrigin(String),
    #[error("{WSL2_ROOTFS_SHA256_UNPINNED_CODE}: {0}")]
    Sha256Unpinned(String),
    #[error("{WSL2_ROOTFS_SHA256_MISMATCH_CODE}: expected={expected}, actual={actual}")]
    Sha256Mismatch { expected: String, actual: String },
    #[error("{WSL2_DISTRO_ALREADY_EXISTS_CODE}: distro '{0}' already exists (pass reinstall=true to replace)")]
    DistroAlreadyExists(String),
    #[error("{WSL2_INSUFFICIENT_DISK_SPACE_CODE}: {available_gb:.1} GiB free < required {required_gb:.1} GiB")]
    InsufficientDiskSpace { available_gb: f64, required_gb: f64 },
    #[error(
        "{WSL2_UNINSTALL_FORBIDDEN_DISTRO_CODE}: refusing to uninstall non-EOStage distro '{0}'"
    )]
    UninstallForbiddenDistro(String),
    #[error("{WSL2_UNINSTALL_DIR_UNVERIFIED_CODE}: {0}")]
    UninstallDirUnverified(String),
    #[error("WSL2 archive exceeds size limit ({actual} > {limit} bytes)")]
    ArchiveTooLarge { actual: u64, limit: u64 },
    #[error("WSL2 operation cancelled")]
    Cancelled,
    #[error("WSL2 command timed out after {0} ms")]
    Timeout(u64),
    #[error("WSL2 command failed (exit={exit_code}): {stderr}")]
    CommandFailed { exit_code: i32, stderr: String },
    #[error("WSL2 post-import verification failed: {0}")]
    PostImportVerificationFailed(String),
    #[error("WSL2 download error: {0}")]
    DownloadFailed(String),
    #[error("WSL2 I/O error: {0}")]
    Io(String),
}

impl Wsl2BootstrapError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::RequiresWindowsHost => WSL2_REQUIRES_WINDOWS_HOST_CODE,
            Self::InvalidContract(_) => "WSL2_INVALID_CONTRACT",
            Self::InvalidRequest(_) => "WSL2_INVALID_REQUEST",
            Self::SecurityRejected(_) => "WSL2_SECURITY_REJECTED",
            Self::UntrustedOrigin(_) => WSL2_UNTRUSTED_ORIGIN_CODE,
            Self::Sha256Unpinned(_) => WSL2_ROOTFS_SHA256_UNPINNED_CODE,
            Self::Sha256Mismatch { .. } => WSL2_ROOTFS_SHA256_MISMATCH_CODE,
            Self::DistroAlreadyExists(_) => WSL2_DISTRO_ALREADY_EXISTS_CODE,
            Self::InsufficientDiskSpace { .. } => WSL2_INSUFFICIENT_DISK_SPACE_CODE,
            Self::UninstallForbiddenDistro(_) => WSL2_UNINSTALL_FORBIDDEN_DISTRO_CODE,
            Self::UninstallDirUnverified(_) => WSL2_UNINSTALL_DIR_UNVERIFIED_CODE,
            Self::ArchiveTooLarge { .. } => "WSL2_ARCHIVE_TOO_LARGE",
            Self::Cancelled => "WSL2_CANCELLED",
            Self::Timeout(_) => "WSL2_TIMEOUT",
            Self::CommandFailed { .. } => "WSL2_COMMAND_FAILED",
            Self::PostImportVerificationFailed(_) => "WSL2_POST_IMPORT_VERIFY_FAILED",
            Self::DownloadFailed(_) => "WSL2_DOWNLOAD_FAILED",
            Self::Io(_) => "WSL2_IO_ERROR",
        }
    }
}

/// Redacts proxy credentials (`scheme://user:pass@host`), bearer tokens, and
/// query-string secrets from error strings before returning them over Tauri IPC.
pub fn redact_secrets_for_error(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(pos) = rest.find("://") {
        let prefix = &rest[..pos + 3];
        out.push_str(prefix);
        rest = &rest[pos + 3..];
        let end_auth = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '\'' | '"' | ')'))
            .unwrap_or(rest.len());
        let authority = &rest[..end_auth];
        if let Some(at_idx) = authority.rfind('@') {
            out.push_str("<redacted>@");
            out.push_str(&authority[at_idx + 1..]);
        } else {
            out.push_str(authority);
        }
        rest = &rest[end_auth..];
    }
    out.push_str(rest);

    let mut sanitized_tokens = Vec::new();
    let mut redact_next = false;
    for tok in out.split_whitespace() {
        if redact_next {
            sanitized_tokens.push("<redacted>".to_owned());
            redact_next = false;
            continue;
        }
        let lower = tok.to_ascii_lowercase();
        if lower == "bearer" || lower == "basic" || lower == "authorization:" {
            sanitized_tokens.push(tok.to_owned());
            redact_next = true;
            continue;
        }
        if let Some((k, _)) = tok.split_once('=') {
            let kl = k.to_ascii_lowercase();
            if kl.contains("token")
                || kl.contains("password")
                || kl.contains("passwd")
                || kl.contains("secret")
                || kl.contains("apikey")
                || kl.contains("api_key")
            {
                sanitized_tokens.push(format!("{k}=<redacted>"));
                continue;
            }
        }
        sanitized_tokens.push(tok.to_owned());
    }
    sanitized_tokens.join(" ")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WslConfPolicy {
    pub default_user: String,
    pub automount_enabled: bool,
    pub automount_options: String,
    pub interop_enabled: bool,
    pub append_windows_path: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wsl2RootfsContract {
    pub schema_version: u32,
    pub distro_name: String,
    pub default_user: String,
    pub work_root_posix: String,
    pub conda_env_dir: String,
    pub rootfs_version: String,
    pub arch: String,
    pub archive_format: String,
    pub allowed_https_origins: Vec<String>,
    pub download_url_template: String,
    pub download_url: String,
    pub compressed_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncompressed_tar_sha256: Option<String>,
    pub max_archive_bytes: u64,
    pub min_free_disk_gb: f64,
    pub min_wsl_kernel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_gpu_wsl_kernel: Option<String>,
    #[serde(default)]
    pub expected_packages: BTreeMap<String, String>,
    pub wsl_conf_policy: WslConfPolicy,
}

impl Wsl2RootfsContract {
    pub fn load_pinned() -> Result<Self, Wsl2BootstrapError> {
        Self::parse_json(PINNED_ROOTFS_CONTRACT_JSON)
    }

    pub fn parse_json(raw: &str) -> Result<Self, Wsl2BootstrapError> {
        let parsed: Self = serde_json::from_str(raw)
            .map_err(|e| Wsl2BootstrapError::InvalidContract(e.to_string()))?;
        parsed.validate()?;
        Ok(parsed)
    }

    pub fn validate(&self) -> Result<(), Wsl2BootstrapError> {
        if self.schema_version != 1 {
            return Err(Wsl2BootstrapError::InvalidContract(format!(
                "unsupported schema_version {}",
                self.schema_version
            )));
        }
        validate_wsl2_distro_name(&self.distro_name)
            .map_err(|e| Wsl2BootstrapError::InvalidContract(e.to_string()))?;
        if self.distro_name != DEFAULT_WSL2_DISTRO_NAME {
            return Err(Wsl2BootstrapError::InvalidContract(format!(
                "pinned contract distro_name must be '{DEFAULT_WSL2_DISTRO_NAME}'"
            )));
        }
        if self.allowed_https_origins.is_empty() {
            return Err(Wsl2BootstrapError::InvalidContract(
                "allowed_https_origins must not be empty".to_owned(),
            ));
        }
        for origin in &self.allowed_https_origins {
            validate_https_origin(origin)?;
        }
        validate_pinned_download_url(&self.download_url, &self.allowed_https_origins)?;
        if self.max_archive_bytes == 0 {
            return Err(Wsl2BootstrapError::InvalidContract(
                "max_archive_bytes must be > 0".to_owned(),
            ));
        }
        if !self.min_free_disk_gb.is_finite() || self.min_free_disk_gb <= 0.0 {
            return Err(Wsl2BootstrapError::InvalidContract(
                "min_free_disk_gb must be finite and > 0".to_owned(),
            ));
        }
        if parse_kernel_semver(&self.min_wsl_kernel).is_none() {
            return Err(Wsl2BootstrapError::InvalidContract(format!(
                "invalid min_wsl_kernel '{}'",
                self.min_wsl_kernel
            )));
        }
        if self.wsl_conf_policy.interop_enabled || self.wsl_conf_policy.append_windows_path {
            return Err(Wsl2BootstrapError::InvalidContract(
                "wsl_conf_policy must enforce interop_enabled=false and append_windows_path=false"
                    .to_owned(),
            ));
        }
        Ok(())
    }
}

pub fn is_valid_sha256_hex(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

fn validate_https_origin(origin: &str) -> Result<(), Wsl2BootstrapError> {
    if !origin.starts_with("https://")
        || origin.contains('@')
        || origin.contains("..")
        || origin.contains('?')
        || origin.contains('#')
        || origin.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(Wsl2BootstrapError::UntrustedOrigin(format!(
            "invalid HTTPS origin '{}'",
            redact_secrets_for_error(origin)
        )));
    }
    let after = &origin["https://".len()..];
    let host = after.split('/').next().unwrap_or("");
    if host.is_empty()
        || host.eq_ignore_ascii_case("localhost")
        || host.starts_with("127.")
        || host == "[::1]"
    {
        return Err(Wsl2BootstrapError::UntrustedOrigin(format!(
            "disallowed origin host in '{}'",
            redact_secrets_for_error(origin)
        )));
    }
    Ok(())
}

pub fn validate_pinned_download_url(
    url: &str,
    allowed_origins: &[String],
) -> Result<(), Wsl2BootstrapError> {
    if url.is_empty()
        || !url.starts_with("https://")
        || url.contains('@')
        || url.contains("..")
        || url.contains('?')
        || url.contains('#')
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(Wsl2BootstrapError::UntrustedOrigin(format!(
            "download URL must be a clean HTTPS URL without credentials or traversal: '{}'",
            redact_secrets_for_error(url)
        )));
    }
    let origin_matched = allowed_origins
        .iter()
        .any(|origin| url.starts_with(origin.as_str()));
    if !origin_matched {
        return Err(Wsl2BootstrapError::UntrustedOrigin(format!(
            "download URL '{}' does not match any pinned HTTPS origin",
            redact_secrets_for_error(url)
        )));
    }
    let lower = url.to_ascii_lowercase();
    if !(lower.ends_with(".tar")
        || lower.ends_with(".tar.gz")
        || lower.ends_with(".tgz")
        || lower.ends_with(".tar.zst"))
    {
        return Err(Wsl2BootstrapError::InvalidRequest(
            "rootfs archive URL must end with .tar, .tar.gz, .tgz, or .tar.zst".to_owned(),
        ));
    }
    Ok(())
}

/// Validates a host install directory path (Windows path on Windows; local test
/// dir in unit tests) against traversal, UNC, device prefixes, symlinks, and
/// root/system directory targets.
pub fn validate_install_dir_path(
    path: &Path,
    require_windows_drive_syntax: bool,
) -> Result<(), Wsl2BootstrapError> {
    let raw = path.to_str().ok_or_else(|| {
        Wsl2BootstrapError::SecurityRejected("install_dir must be valid UTF-8".to_owned())
    })?;
    if raw.trim().is_empty()
        || raw.contains('\0')
        || raw.chars().any(char::is_control)
        || raw.starts_with(r"\\")
        || raw.starts_with("//")
        || raw.starts_with(r"\??\")
    {
        return Err(Wsl2BootstrapError::SecurityRejected(
            "install_dir must not be empty, UNC, device, or contain control characters".to_owned(),
        ));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir))
        || raw.split(['/', '\\']).any(|seg| seg == "..")
    {
        return Err(Wsl2BootstrapError::SecurityRejected(
            "install_dir must not contain parent traversal '..'".to_owned(),
        ));
    }
    if require_windows_drive_syntax {
        let drvfs = Wsl2PathTranslator::windows_to_drvfs(raw)
            .map_err(|e| Wsl2BootstrapError::SecurityRejected(e.to_string()))?;
        if !is_valid_drvfs_subpath(&drvfs) {
            return Err(Wsl2BootstrapError::SecurityRejected(
                "install_dir must be a concrete subdirectory beneath a Windows drive root"
                    .to_owned(),
            ));
        }
    } else if !path.is_absolute() {
        return Err(Wsl2BootstrapError::SecurityRejected(
            "install_dir must be an absolute path".to_owned(),
        ));
    }

    let lower = raw
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase();
    if lower.is_empty()
        || lower == "/"
        || (lower.len() == 2 && lower.as_bytes()[1] == b':')
        || [
            "/etc",
            "/usr",
            "/bin",
            "/sbin",
            "/system",
            "/library",
            "/proc",
            "/sys",
            "/dev",
            "/root",
            "c:/windows",
            "c:/program files",
            "c:/program files (x86)",
            "c:/programdata",
        ]
        .iter()
        .any(|p| lower == *p || lower.starts_with(&format!("{p}/")))
    {
        return Err(Wsl2BootstrapError::SecurityRejected(
            "install_dir must not target a root or OS system directory".to_owned(),
        ));
    }

    reject_symlink_ancestors(path, "install_dir")?;
    Ok(())
}

/// Validates a user-supplied offline rootfs archive path: must be an existing
/// regular file, absolute, non-UNC, non-traversal, non-symlink (including
/// ancestors), with an allowed archive extension.
pub fn validate_offline_archive_path(
    path: &Path,
    max_archive_bytes: u64,
) -> Result<u64, Wsl2BootstrapError> {
    let raw = path.to_str().ok_or_else(|| {
        Wsl2BootstrapError::SecurityRejected("offline_archive_path must be valid UTF-8".to_owned())
    })?;
    if raw.trim().is_empty()
        || raw.contains('\0')
        || raw.chars().any(char::is_control)
        || raw.starts_with(r"\\")
        || raw.starts_with("//")
        || raw.starts_with(r"\??\")
    {
        return Err(Wsl2BootstrapError::SecurityRejected(
            "offline_archive_path must not be UNC, device, or contain control characters"
                .to_owned(),
        ));
    }
    if !path.is_absolute()
        || path.components().any(|c| matches!(c, Component::ParentDir))
        || raw.split(['/', '\\']).any(|seg| seg == "..")
    {
        return Err(Wsl2BootstrapError::SecurityRejected(
            "offline_archive_path must be absolute without '..' traversal".to_owned(),
        ));
    }
    let lower = raw.to_ascii_lowercase();
    if !(lower.ends_with(".tar")
        || lower.ends_with(".tar.gz")
        || lower.ends_with(".tgz")
        || lower.ends_with(".tar.zst"))
    {
        return Err(Wsl2BootstrapError::InvalidRequest(
            "offline archive must be .tar, .tar.gz, .tgz, or .tar.zst".to_owned(),
        ));
    }
    reject_symlink_ancestors(path, "offline_archive_path")?;
    let meta = fs::symlink_metadata(path).map_err(|e| {
        Wsl2BootstrapError::InvalidRequest(format!("offline archive cannot be inspected: {e}"))
    })?;
    if is_symlink_or_reparse_point(&meta) {
        return Err(Wsl2BootstrapError::SecurityRejected(
            "offline_archive_path must not be a symbolic link or NTFS reparse point".to_owned(),
        ));
    }
    if !meta.is_file() {
        return Err(Wsl2BootstrapError::InvalidRequest(
            "offline_archive_path must be a regular file".to_owned(),
        ));
    }
    let size = meta.len();
    if size == 0 {
        return Err(Wsl2BootstrapError::InvalidRequest(
            "offline archive file is empty".to_owned(),
        ));
    }
    if size > max_archive_bytes {
        return Err(Wsl2BootstrapError::ArchiveTooLarge {
            actual: size,
            limit: max_archive_bytes,
        });
    }
    Ok(size)
}

/// Detects POSIX/Windows symbolic links AND Windows NTFS directory junctions
/// (`FILE_ATTRIBUTE_REPARSE_POINT` `0x0400`) where `FileType::is_symlink()`
/// returns `false` while `is_dir()` returns `true`.
pub(crate) fn is_symlink_or_reparse_point(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

/// Strictly confines WSL2 lifecycle operations (`preflight`, `cancel`,
/// `uninstall`, and `LocalWsl2` profile registration) to EOStage-managed
/// distributions (`EOStage-ISCE3` or `EOStage-*`), protecting personal user
/// distributions such as `Ubuntu` or `Debian`.
pub fn validate_eostage_managed_distro_name(distro: &str) -> Result<(), Wsl2BootstrapError> {
    validate_wsl2_distro_name(distro)
        .map_err(|e| Wsl2BootstrapError::SecurityRejected(e.to_string()))?;
    if distro != DEFAULT_WSL2_DISTRO_NAME && !distro.starts_with("EOStage-") {
        return Err(Wsl2BootstrapError::UninstallForbiddenDistro(
            distro.to_owned(),
        ));
    }
    Ok(())
}

/// Validates that a WSL2 `zone_w_run_dir` is a canonical ext4 POSIX directory
/// path outside DrvFS (`/mnt`), temp roots (`/tmp`, `/var/tmp`, `/dev/shm`),
/// and system directories (`/dev`, `/proc`, `/sys`, `/etc`, etc.).
pub fn validate_wsl2_ext4_zone_w_dir(path: &str) -> Result<(), Wsl2BootstrapError> {
    let trimmed = path.trim();
    if trimmed.is_empty()
        || !trimmed.starts_with('/')
        || trimmed == "/"
        || trimmed.contains("//")
        || trimmed.contains('\\')
        || trimmed.contains('\0')
        || trimmed.chars().any(char::is_control)
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'))
    {
        return Err(Wsl2BootstrapError::SecurityRejected(format!(
            "zone_w_run_dir '{trimmed}' must be a clean absolute POSIX path"
        )));
    }
    let norm = trimmed.trim_end_matches('/');
    for seg in norm[1..].split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.starts_with('-') {
            return Err(Wsl2BootstrapError::SecurityRejected(format!(
                "zone_w_run_dir '{trimmed}' contains invalid path segment '{seg}'"
            )));
        }
    }
    let first = norm[1..].split('/').next().unwrap_or("");
    if matches!(
        first,
        "mnt"
            | "tmp"
            | "etc"
            | "proc"
            | "sys"
            | "dev"
            | "root"
            | "bin"
            | "sbin"
            | "lib"
            | "lib64"
            | "usr"
            | "zone_w"
            | "zone_r"
    ) || norm == "/var/tmp"
        || norm.starts_with("/var/tmp/")
    {
        return Err(Wsl2BootstrapError::SecurityRejected(format!(
            "zone_w_run_dir '{trimmed}' must reside on WSL2 ext4 outside DrvFS and system/temp dirs"
        )));
    }
    Ok(())
}

fn reject_symlink_ancestors(path: &Path, label: &str) -> Result<(), Wsl2BootstrapError> {
    let mut cur = PathBuf::new();
    for comp in path.components() {
        cur.push(comp);
        if let Ok(meta) = fs::symlink_metadata(&cur) {
            if is_symlink_or_reparse_point(&meta) {
                // Allow macOS standard system symlinks (/var -> /private/var, /tmp -> /private/tmp)
                // when cur itself is the top-level /var or /tmp system alias, while still rejecting
                // any user-level symlink beneath it!
                #[cfg(target_os = "macos")]
                {
                    if matches!(cur.to_str(), Some("/var" | "/tmp" | "/etc")) {
                        continue;
                    }
                }
                return Err(Wsl2BootstrapError::SecurityRejected(format!(
                    "{label} traverses or targets symbolic link or reparse point '{}'",
                    cur.display()
                )));
            }
        }
    }
    Ok(())
}

/// Parses `/etc/wsl.conf` and verifies that `[interop]` enforces
/// `enabled=false` and `appendWindowsPath=false` so Linux scripts inside
/// `EOStage-ISCE3` cannot invoke Windows `.exe` binaries via WSL interop.
pub fn verify_wsl_conf_hardened(raw: &str) -> Result<(), Wsl2BootstrapError> {
    let mut section = String::new();
    let mut interop_enabled: Option<bool> = None;
    let mut append_win_path: Option<bool> = None;

    for line in raw.lines() {
        let stripped = line.split(['#', ';']).next().unwrap_or("").trim();
        if stripped.is_empty() {
            continue;
        }
        if let Some(sec) = stripped.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = sec.trim().to_ascii_lowercase();
            continue;
        }
        if section == "interop" {
            if let Some((k, v)) = stripped.split_once('=') {
                let key = k.trim().to_ascii_lowercase();
                let val = v.trim().to_ascii_lowercase();
                let parsed = match val.as_str() {
                    "true" | "1" => Some(true),
                    "false" | "0" => Some(false),
                    _ => None,
                };
                if key == "enabled" {
                    interop_enabled = parsed;
                } else if key == "appendwindowspath" {
                    append_win_path = parsed;
                }
            }
        }
    }

    if interop_enabled != Some(false) || append_win_path != Some(false) {
        return Err(Wsl2BootstrapError::PostImportVerificationFailed(format!(
            "{WSL2_INTEROP_NOT_HARDENED_CODE}: /etc/wsl.conf must set [interop] enabled=false and appendWindowsPath=false"
        )));
    }
    Ok(())
}

struct TmpFileGuard(Option<PathBuf>);

impl TmpFileGuard {
    fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }

    fn path(&self) -> Option<&Path> {
        self.0.as_deref()
    }
}

impl Drop for TmpFileGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = fs::remove_file(p);
        }
    }
}

fn create_exclusive_tmp_path(install_dir: &Path, suffix: &str) -> PathBuf {
    let nonce = TMP_NONCE.fetch_add(1, Ordering::Relaxed);
    install_dir.join(format!(
        ".eostage_wsl2_{}.{}.{suffix}",
        std::process::id(),
        nonce
    ))
}

fn stage_local_archive_with_sha256(
    src_path: &Path,
    tmp_dest: &Path,
    max_bytes: u64,
    cancel: &Arc<AtomicBool>,
) -> Result<(u64, String), Wsl2BootstrapError> {
    let mut reader = File::open(src_path).map_err(|e| Wsl2BootstrapError::Io(e.to_string()))?;
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut writer = opts
        .open(tmp_dest)
        .map_err(|e| Wsl2BootstrapError::Io(e.to_string()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
    let mut total: u64 = 0;

    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(Wsl2BootstrapError::Cancelled);
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| Wsl2BootstrapError::Io(e.to_string()))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            return Err(Wsl2BootstrapError::ArchiveTooLarge {
                actual: total,
                limit: max_bytes,
            });
        }
        hasher.update(&buf[..n]);
        writer
            .write_all(&buf[..n])
            .map_err(|e| Wsl2BootstrapError::Io(e.to_string()))?;
    }
    writer
        .sync_all()
        .map_err(|e| Wsl2BootstrapError::Io(e.to_string()))?;
    let digest = format!("{:x}", hasher.finalize());
    Ok((total, digest))
}

fn verify_gzip_uncompressed_sha256(
    gz_path: &Path,
    expected_sha256: &str,
    max_uncompressed_bytes: u64,
    cancel: &Arc<AtomicBool>,
) -> Result<(), Wsl2BootstrapError> {
    let file = File::open(gz_path).map_err(|e| Wsl2BootstrapError::Io(e.to_string()))?;
    let mut decoder = GzDecoder::new(file);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
    let mut total: u64 = 0;
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(Wsl2BootstrapError::Cancelled);
        }
        let n = decoder
            .read(&mut buf)
            .map_err(|e| Wsl2BootstrapError::Io(format!("gzip decompression failed: {e}")))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_uncompressed_bytes {
            return Err(Wsl2BootstrapError::ArchiveTooLarge {
                actual: total,
                limit: max_uncompressed_bytes,
            });
        }
        hasher.update(&buf[..n]);
    }
    let actual = format!("{:x}", hasher.finalize());
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        return Err(Wsl2BootstrapError::Sha256Mismatch {
            expected: expected_sha256.to_ascii_lowercase(),
            actual,
        });
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Public Lifecycle Request / Report Types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wsl2PreflightRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distro_name: Option<String>,
    #[serde(default)]
    pub allow_unconfined_fallback: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Wsl2DistroProbeResult {
    pub bwrap_ro_verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bwrap_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bwrap_error: Option<String>,
    pub wsl_conf_hardened: bool,
    pub ext4_free_gb: f64,
    pub gpu_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_model: Option<String>,
    #[serde(default)]
    pub packages: BTreeMap<String, Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Wsl2BootstrapPreflightReport {
    pub available: bool,
    pub host_supported: bool,
    pub target_distro: String,
    pub distro_state: Wsl2DistroState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distro_version: Option<u8>,
    pub sandbox_enforcement: String,
    pub bwrap_ro_verified: bool,
    pub wsl_conf_hardened: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext4_free_gb: Option<f64>,
    pub gpu_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_model: Option<String>,
    #[serde(default)]
    pub detected_packages: BTreeMap<String, String>,
    pub host_report: Wsl2PreflightReport,
    #[serde(default)]
    pub blockers: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

impl Wsl2BootstrapPreflightReport {
    pub fn unsupported_host(target_distro: &str) -> Self {
        let host_report = Wsl2PreflightReport::unsupported_host(target_distro);
        Self {
            available: false,
            host_supported: false,
            target_distro: target_distro.to_owned(),
            distro_state: Wsl2DistroState::NotInstalled,
            distro_version: None,
            sandbox_enforcement: "unavailable".to_owned(),
            bwrap_ro_verified: false,
            wsl_conf_hardened: false,
            ext4_free_gb: None,
            gpu_available: false,
            gpu_model: None,
            detected_packages: BTreeMap::new(),
            blockers: host_report.blockers.clone(),
            warnings: Vec::new(),
            host_report,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wsl2InstallRequest {
    pub install_dir: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_archive_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_uncompressed_tar_sha256: Option<String>,
    #[serde(default)]
    pub reinstall: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wsl2InstallMarker {
    pub schema_version: u32,
    pub distro_name: String,
    pub install_dir: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Wsl2InstallReceipt {
    pub distro_name: String,
    pub install_dir: PathBuf,
    pub rootfs_version: String,
    pub verified_sha256: String,
    pub archive_bytes: u64,
    pub offline_import: bool,
    pub reinstalled: bool,
    pub wsl_conf_hardened: bool,
    #[serde(default)]
    pub detected_packages: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wsl2UninstallRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distro_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wsl2UninstallReceipt {
    pub distro_name: String,
    pub terminated: bool,
    pub unregistered: bool,
    pub install_dir_removed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wsl2CancelRequest {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distro_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pgid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone_w_run_dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wsl2CancelReceipt {
    pub run_id: String,
    pub distro_name: String,
    pub pgid: Option<u32>,
    pub sigterm_sent: bool,
    pub sigkill_sent: bool,
    pub distro_terminated: bool,
    pub already_exited: bool,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct Wsl2CancelTimings {
    pub sigterm_grace: Duration,
    pub sigkill_grace: Duration,
    pub poll_interval: Duration,
}

impl Default for Wsl2CancelTimings {
    fn default() -> Self {
        Self {
            sigterm_grace: Duration::from_secs(CANCEL_SIGTERM_GRACE_SECS),
            sigkill_grace: Duration::from_secs(CANCEL_SIGKILL_GRACE_SECS),
            poll_interval: Duration::from_millis(CANCEL_POLL_INTERVAL_MS),
        }
    }
}

// ---------------------------------------------------------------------------
// Managed Runtime State (Active Run & Install Cancel Registry)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ActiveWsl2RunEntry {
    pub run_id: String,
    pub distro_name: String,
    pub pgid: Option<u32>,
    pub cancel_flag: Arc<AtomicBool>,
    pub host_kill_flag: Arc<AtomicBool>,
}

#[derive(Clone, Default)]
pub struct Wsl2BootstrapRuntimeState {
    active_runs: Arc<Mutex<BTreeMap<String, ActiveWsl2RunEntry>>>,
    install_cancels: Arc<Mutex<Vec<Arc<AtomicBool>>>>,
}

impl Wsl2BootstrapRuntimeState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_install_cancel(&self) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        let mut guard = self
            .install_cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.retain(|f| Arc::strong_count(f) > 1);
        guard.push(Arc::clone(&flag));
        flag
    }

    pub fn register_run(
        &self,
        run_id: impl Into<String>,
        distro_name: impl Into<String>,
        pgid: Option<u32>,
    ) -> (Arc<AtomicBool>, Arc<AtomicBool>) {
        let run_id = run_id.into();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let host_kill_flag = Arc::new(AtomicBool::new(false));
        let mut guard = self.active_runs.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(
            run_id.clone(),
            ActiveWsl2RunEntry {
                run_id,
                distro_name: distro_name.into(),
                pgid,
                cancel_flag: Arc::clone(&cancel_flag),
                host_kill_flag: Arc::clone(&host_kill_flag),
            },
        );
        (cancel_flag, host_kill_flag)
    }

    pub fn is_run_active(&self, run_id: &str) -> bool {
        self.active_runs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(run_id)
    }

    pub fn set_run_pgid(&self, run_id: &str, pgid: u32) {
        let mut guard = self.active_runs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(run_id) {
            entry.pgid = Some(pgid);
        }
    }

    pub fn unregister_run(&self, run_id: &str) {
        let mut guard = self.active_runs.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(run_id);
    }

    /// Marks logical cancellation without immediately killing the host `wsl.exe`
    /// wrapper so Linux `SIGTERM -> SIGKILL` graceful escalation can complete.
    pub fn mark_run_cancelled(&self, run_id: &str) -> Option<ActiveWsl2RunEntry> {
        let guard = self.active_runs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get(run_id) {
            entry.cancel_flag.store(true, Ordering::Release);
            return Some(entry.clone());
        }
        None
    }

    /// Signals the background host `wsl.exe` waiter to terminate after Linux
    /// `SIGTERM -> SIGKILL` (or distro termination) has finished.
    pub fn trigger_host_kill(&self, run_id: &str) {
        let guard = self.active_runs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get(run_id) {
            entry.host_kill_flag.store(true, Ordering::Release);
        }
    }

    pub fn cancel_all_active(&self) {
        for flag in self
            .install_cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
        {
            flag.store(true, Ordering::Release);
        }
        for entry in self
            .active_runs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
        {
            entry.cancel_flag.store(true, Ordering::Release);
            entry.host_kill_flag.store(true, Ordering::Release);
        }
    }
}

// ---------------------------------------------------------------------------
// Host Driver Abstraction (Real Windows `wsl.exe` vs Cross-Platform Test Mock)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WslExecRawOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub trait Wsl2HostDriver: Send + Sync {
    fn is_windows_host(&self) -> bool;
    fn require_windows_drive_paths(&self) -> bool {
        self.is_windows_host()
    }
    fn run_wsl(
        &self,
        args: &[String],
        timeout: Duration,
        cancel: &Arc<AtomicBool>,
    ) -> Result<WslExecRawOutput, Wsl2BootstrapError>;
    fn free_disk_gb(&self, dir: &Path) -> Result<f64, Wsl2BootstrapError>;
    fn download_https_to_file(
        &self,
        url: &str,
        allowed_origins: &[String],
        dest_tmp: &Path,
        max_bytes: u64,
        proxy_policy: ProxyPolicy,
        cancel: &Arc<AtomicBool>,
    ) -> Result<(u64, String), Wsl2BootstrapError>;
    fn sleep(&self, dur: Duration) {
        std::thread::sleep(dur);
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemWsl2HostDriver;

#[cfg(target_os = "windows")]
fn resolve_system_wsl_exe() -> Result<PathBuf, Wsl2BootstrapError> {
    let sys_root = std::env::var_os("SystemRoot")
        .or_else(|| std::env::var_os("WINDIR"))
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Wsl2BootstrapError::CommandFailed {
            exit_code: -1,
            stderr: "SystemRoot environment variable is not set".to_owned(),
        })?;
    let root_str = sys_root.to_str().ok_or_else(|| {
        Wsl2BootstrapError::SecurityRejected("SystemRoot is not valid UTF-8".to_owned())
    })?;
    if root_str.contains('\0')
        || root_str.contains("..")
        || root_str.starts_with(r"\\")
        || root_str.starts_with("//")
    {
        return Err(Wsl2BootstrapError::SecurityRejected(
            "SystemRoot contains unsafe characters or traversal".to_owned(),
        ));
    }
    let root = PathBuf::from(root_str);
    if !root.is_absolute() {
        return Err(Wsl2BootstrapError::SecurityRejected(
            "SystemRoot must be an absolute path".to_owned(),
        ));
    }
    let exe = root.join("System32").join("wsl.exe");
    if !exe.is_file() {
        return Err(Wsl2BootstrapError::CommandFailed {
            exit_code: -1,
            stderr: format!(
                "WSL2_NOT_ENABLED: system wsl.exe not found at {}",
                exe.display()
            ),
        });
    }
    Ok(exe)
}

#[cfg(target_os = "windows")]
fn windows_free_disk_gb(dir: &Path) -> Result<f64, Wsl2BootstrapError> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let mut probe = dir.to_path_buf();
    while !probe.exists() {
        let Some(parent) = probe.parent() else {
            break;
        };
        if parent == probe {
            break;
        }
        probe = parent.to_path_buf();
    }
    let wide: Vec<u16> = probe
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free_avail: u64 = 0;
    let mut total_bytes: u64 = 0;
    let mut total_free: u64 = 0;
    // SAFETY: `wide` is NUL-terminated UTF-16 and output pointers are valid stack u64s.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_avail,
            &mut total_bytes,
            &mut total_free,
        )
    };
    if ok == 0 {
        return Err(Wsl2BootstrapError::Io(format!(
            "GetDiskFreeSpaceExW failed for {}",
            probe.display()
        )));
    }
    Ok((free_avail as f64) / (1024.0 * 1024.0 * 1024.0))
}

#[cfg(any(target_os = "windows", test))]
pub(crate) const MAX_WSL_CAPTURE_BYTES: usize = 512 * 1024;

/// Captures up to `max_capture_bytes` of child stdout/stderr for diagnostics
/// and continues draining the stream to EOF so long-running WSL2 commands
/// never receive `SIGPIPE` / `BrokenPipeError` when output exceeds 512 KiB.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn read_bounded_and_drain_to_eof<R: Read>(
    mut reader: R,
    max_capture_bytes: usize,
) -> Vec<u8> {
    let mut captured = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if captured.len() < max_capture_bytes {
                    let take = (max_capture_bytes - captured.len()).min(n);
                    captured.extend_from_slice(&chunk[..take]);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    captured
}

#[cfg(target_os = "windows")]
fn run_wsl_exe_windows(
    args: &[String],
    timeout: Duration,
    cancel: &Arc<AtomicBool>,
) -> Result<WslExecRawOutput, Wsl2BootstrapError> {
    use insar_agent::wsl2_target::decode_wsl_output;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    if cancel.load(Ordering::Acquire) {
        return Err(Wsl2BootstrapError::Cancelled);
    }
    let wsl_exe = resolve_system_wsl_exe()?;
    let started = Instant::now();
    let mut cmd = Command::new(&wsl_exe);
    cmd.env("WSL_UTF8", "1")
        .creation_flags(CREATE_NO_WINDOW)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| Wsl2BootstrapError::Io(e.to_string()))?;
    let child_stdout = child.stdout.take();
    let child_stderr = child.stderr.take();

    let result: Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), Wsl2BootstrapError> =
        std::thread::scope(|scope| {
            let out_h = scope.spawn(move || {
                child_stdout
                    .map(|s| read_bounded_and_drain_to_eof(s, MAX_WSL_CAPTURE_BYTES))
                    .unwrap_or_default()
            });
            let err_h = scope.spawn(move || {
                child_stderr
                    .map(|s| read_bounded_and_drain_to_eof(s, MAX_WSL_CAPTURE_BYTES))
                    .unwrap_or_default()
            });
            let st_res = loop {
                if cancel.load(Ordering::Acquire) {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(Wsl2BootstrapError::Cancelled);
                }
                match child.try_wait() {
                    Ok(Some(st)) => break Ok(st),
                    Ok(None) if started.elapsed() >= timeout => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break Err(Wsl2BootstrapError::Timeout(timeout.as_millis() as u64));
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(15)),
                    Err(e) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break Err(Wsl2BootstrapError::Io(e.to_string()));
                    }
                }
            };
            let out_b = out_h.join().unwrap_or_default();
            let err_b = err_h.join().unwrap_or_default();
            st_res.map(|st| (st, out_b, err_b))
        });

    let (st, out_b, err_b) = result?;
    Ok(WslExecRawOutput {
        exit_code: st.code().unwrap_or(-1),
        stdout: decode_wsl_output(&out_b),
        stderr: decode_wsl_output(&err_b),
    })
}

impl Wsl2HostDriver for SystemWsl2HostDriver {
    fn is_windows_host(&self) -> bool {
        cfg!(target_os = "windows")
    }

    fn run_wsl(
        &self,
        args: &[String],
        timeout: Duration,
        cancel: &Arc<AtomicBool>,
    ) -> Result<WslExecRawOutput, Wsl2BootstrapError> {
        #[cfg(target_os = "windows")]
        {
            run_wsl_exe_windows(args, timeout, cancel)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (args, timeout, cancel);
            Err(Wsl2BootstrapError::RequiresWindowsHost)
        }
    }

    fn free_disk_gb(&self, dir: &Path) -> Result<f64, Wsl2BootstrapError> {
        #[cfg(target_os = "windows")]
        {
            windows_free_disk_gb(dir)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = dir;
            Err(Wsl2BootstrapError::RequiresWindowsHost)
        }
    }

    fn download_https_to_file(
        &self,
        url: &str,
        allowed_origins: &[String],
        dest_tmp: &Path,
        max_bytes: u64,
        proxy_policy: ProxyPolicy,
        cancel: &Arc<AtomicBool>,
    ) -> Result<(u64, String), Wsl2BootstrapError> {
        validate_pinned_download_url(url, allowed_origins)?;
        if cancel.load(Ordering::Acquire) {
            return Err(Wsl2BootstrapError::Cancelled);
        }

        // GitHub releases redirect to `objects.githubusercontent.com` / `release-assets.githubusercontent.com`
        // over HTTPS only; restrict redirects strictly to HTTPS and <= 5 hops with no downgrade.
        let allowed_redirect_hosts = [
            "github.com",
            "objects.githubusercontent.com",
            "release-assets.githubusercontent.com",
        ];
        let policy = reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= 5 {
                return attempt.error("too many redirects");
            }
            let next = attempt.url();
            if next.scheme() != "https" || !next.username().is_empty() || next.password().is_some()
            {
                return attempt.error("redirect must remain credential-free HTTPS");
            }
            let host_ok = next.host_str().is_some_and(|h| {
                allowed_redirect_hosts
                    .iter()
                    .any(|allowed| h.eq_ignore_ascii_case(allowed))
            });
            if !host_ok {
                return attempt.error("redirect target host is not in allowlist");
            }
            attempt.follow()
        });

        let builder = reqwest::blocking::Client::builder()
            .connect_timeout(WSL_DOWNLOAD_CONNECT_TIMEOUT)
            .timeout(WSL_DOWNLOAD_READ_TIMEOUT)
            .redirect(policy);
        let client = blocking_builder_with_proxy(builder, proxy_policy)
            .build()
            .map_err(|e| {
                Wsl2BootstrapError::DownloadFailed(redact_secrets_for_error(&e.to_string()))
            })?;

        let started = Instant::now();
        let mut resp = client.get(url).send().map_err(|e| {
            Wsl2BootstrapError::DownloadFailed(redact_secrets_for_error(&e.to_string()))
        })?;
        if !resp.status().is_success() {
            return Err(Wsl2BootstrapError::DownloadFailed(format!(
                "HTTP status {} downloading pinned rootfs",
                resp.status().as_u16()
            )));
        }
        if let Some(cl) = resp.content_length() {
            if cl > max_bytes {
                return Err(Wsl2BootstrapError::ArchiveTooLarge {
                    actual: cl,
                    limit: max_bytes,
                });
            }
        }

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut out_file = opts
            .open(dest_tmp)
            .map_err(|e| Wsl2BootstrapError::Io(e.to_string()))?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
        let mut total: u64 = 0;

        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(Wsl2BootstrapError::Cancelled);
            }
            if started.elapsed() >= WSL_DOWNLOAD_TOTAL_TIMEOUT {
                return Err(Wsl2BootstrapError::Timeout(
                    WSL_DOWNLOAD_TOTAL_TIMEOUT.as_millis() as u64,
                ));
            }
            let n = resp.read(&mut buf).map_err(|e| {
                Wsl2BootstrapError::DownloadFailed(redact_secrets_for_error(&e.to_string()))
            })?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > max_bytes {
                return Err(Wsl2BootstrapError::ArchiveTooLarge {
                    actual: total,
                    limit: max_bytes,
                });
            }
            hasher.update(&buf[..n]);
            out_file
                .write_all(&buf[..n])
                .map_err(|e| Wsl2BootstrapError::Io(e.to_string()))?;
        }
        out_file
            .sync_all()
            .map_err(|e| Wsl2BootstrapError::Io(e.to_string()))?;
        Ok((total, format!("{:x}", hasher.finalize())))
    }
}

// ---------------------------------------------------------------------------
// Lifecycle Operations: preflight, install, cancel, uninstall, launch
// ---------------------------------------------------------------------------

pub fn preflight_wsl2(
    req: &Wsl2PreflightRequest,
    cancel: &Arc<AtomicBool>,
) -> Result<Wsl2BootstrapPreflightReport, Wsl2BootstrapError> {
    preflight_wsl2_with_driver(&SystemWsl2HostDriver, req, cancel)
}

pub fn preflight_wsl2_with_driver(
    driver: &dyn Wsl2HostDriver,
    req: &Wsl2PreflightRequest,
    cancel: &Arc<AtomicBool>,
) -> Result<Wsl2BootstrapPreflightReport, Wsl2BootstrapError> {
    if cancel.load(Ordering::Acquire) {
        return Err(Wsl2BootstrapError::Cancelled);
    }
    let distro = req
        .distro_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_WSL2_DISTRO_NAME);
    validate_eostage_managed_distro_name(distro)?;

    if !driver.is_windows_host() {
        return Ok(Wsl2BootstrapPreflightReport::unsupported_host(distro));
    }

    let status_res = driver.run_wsl(&["--status".to_owned()], WSL_CMD_TIMEOUT, cancel)?;
    let status_text = format!("{}\n{}", status_res.stdout, status_res.stderr);

    let (version_exit, version_output) = if status_res.exit_code == 0
        && insar_agent::wsl2_target::parse_wsl_status(&status_text)
            .kernel_semver
            .is_none()
    {
        let ver_res = driver.run_wsl(&["--version".to_owned()], WSL_CMD_TIMEOUT, cancel)?;
        (
            Some(ver_res.exit_code),
            Some(format!("{}\n{}", ver_res.stdout, ver_res.stderr)),
        )
    } else {
        (None, None)
    };

    let list_res = driver.run_wsl(
        &["--list".to_owned(), "--verbose".to_owned()],
        WSL_CMD_TIMEOUT,
        cancel,
    )?;
    let list_text = format!("{}\n{}", list_res.stdout, list_res.stderr);

    let host_report = evaluate_wsl2_preflight_raw(
        distro,
        &Wsl2PreflightRaw {
            status_exit: status_res.exit_code,
            status_output: status_text,
            version_exit,
            version_output,
            list_exit: list_res.exit_code,
            list_output: list_text,
        },
    );

    let mut blockers = host_report.blockers.clone();
    let mut warnings = host_report.warnings.clone();
    let mut sandbox_enforcement = "unavailable".to_owned();
    let mut bwrap_ro_verified = false;
    let mut wsl_conf_hardened = false;
    let mut ext4_free_gb = None;
    let mut gpu_available = false;
    let mut gpu_model = None;
    let mut detected_packages = BTreeMap::new();

    if host_report.available && host_report.distro_version == Some(2) {
        let probe_res = driver.run_wsl(
            &[
                "-d".to_owned(),
                distro.to_owned(),
                "-u".to_owned(),
                DEFAULT_WSL2_USER.to_owned(),
                "--exec".to_owned(),
                "/opt/eostage/bin/preflight_probe.sh".to_owned(),
            ],
            WSL_CMD_TIMEOUT,
            cancel,
        )?;
        let probe_json_raw = if probe_res.exit_code == 0 && !probe_res.stdout.trim().is_empty() {
            probe_res.stdout
        } else {
            let fallback = driver.run_wsl(
                &[
                    "-d".to_owned(),
                    distro.to_owned(),
                    "-u".to_owned(),
                    DEFAULT_WSL2_USER.to_owned(),
                    "--exec".to_owned(),
                    format!("{DEFAULT_WSL2_CONDA_ENV_DIR}/bin/python3"),
                    "-I".to_owned(),
                    "-s".to_owned(),
                    "-c".to_owned(),
                    INLINE_DISTRO_PREFLIGHT_PY.to_owned(),
                ],
                WSL_CMD_TIMEOUT,
                cancel,
            )?;
            if fallback.exit_code != 0 {
                blockers.push(format!(
                    "{WSL2_SANDBOX_UNAVAILABLE_CODE}: inside-distro preflight probe failed (exit={})",
                    fallback.exit_code
                ));
                String::new()
            } else {
                fallback.stdout
            }
        };

        if let Some(json_line) = probe_json_raw
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| l.starts_with('{') && l.ends_with('}'))
        {
            match serde_json::from_str::<Wsl2DistroProbeResult>(json_line) {
                Ok(probe) => {
                    bwrap_ro_verified = probe.bwrap_ro_verified;
                    wsl_conf_hardened = probe.wsl_conf_hardened;
                    ext4_free_gb = Some(probe.ext4_free_gb);
                    gpu_available = probe.gpu_available;
                    gpu_model = probe.gpu_model;

                    if let Some(ver) = probe.bwrap_version {
                        detected_packages.insert("bwrap".to_owned(), ver);
                    }
                    for (k, v) in probe.packages {
                        if let Some(ver) = v {
                            detected_packages.insert(k, ver);
                        }
                    }

                    if bwrap_ro_verified {
                        sandbox_enforcement = WSL2_SANDBOX_ENFORCEMENT_BWRAP.to_owned();
                    } else if req.allow_unconfined_fallback {
                        sandbox_enforcement = WSL2_SANDBOX_ENFORCEMENT_UNCONFINED.to_owned();
                        let err_detail = probe
                            .bwrap_error
                            .as_deref()
                            .unwrap_or("bwrap EROFS probe failed");
                        warnings.push(format!(
                            "{WSL2_SANDBOX_UNAVAILABLE_CODE}: {err_detail}; continuing in explicit {WSL2_SANDBOX_ENFORCEMENT_UNCONFINED} mode."
                        ));
                    } else {
                        let err_detail = probe
                            .bwrap_error
                            .as_deref()
                            .unwrap_or("bwrap EROFS probe failed");
                        blockers.push(format!(
                            "{WSL2_SANDBOX_UNAVAILABLE_CODE}: bwrap Zone-R read-only EROFS self-test failed ({err_detail})."
                        ));
                    }

                    if !wsl_conf_hardened {
                        blockers.push(format!(
                            "{WSL2_INTEROP_NOT_HARDENED_CODE}: /etc/wsl.conf must enforce [interop] enabled=false and appendWindowsPath=false."
                        ));
                    }
                    if !probe.ext4_free_gb.is_finite() || probe.ext4_free_gb < MIN_EXT4_FREE_GB {
                        blockers.push(format!(
                            "{WSL2_EXT4_LOW_DISK_CODE}: ext4 free space {:.1} GiB is below required {MIN_EXT4_FREE_GB:.0} GiB minimum.",
                            probe.ext4_free_gb
                        ));
                    }
                    if !detected_packages.contains_key("isce3") {
                        blockers.push(
                            "WSL2_PACKAGE_MISSING: python package 'isce3' not found in /opt/eostage-env"
                                .to_owned(),
                        );
                    }
                    if !detected_packages.contains_key("mintpy") {
                        blockers.push(
                            "WSL2_PACKAGE_MISSING: python package 'mintpy' not found in /opt/eostage-env"
                                .to_owned(),
                        );
                    }
                    if !gpu_available {
                        warnings.push(
                            "GPU passthrough (/dev/dxg + libcuda.so.1 + nvidia-smi) unavailable; falling back to CPU mode."
                                .to_owned(),
                        );
                    }
                }
                Err(err) => {
                    blockers.push(format!(
                        "{WSL2_SANDBOX_UNAVAILABLE_CODE}: failed to parse inside-distro preflight probe output ({err})"
                    ));
                }
            }
        } else if blockers.is_empty() {
            blockers.push(format!(
                "{WSL2_SANDBOX_UNAVAILABLE_CODE}: inside-distro preflight probe returned empty output"
            ));
        }
    }

    let available = blockers.is_empty();
    Ok(Wsl2BootstrapPreflightReport {
        available,
        host_supported: host_report.host_supported,
        target_distro: distro.to_owned(),
        distro_state: host_report.distro_state,
        distro_version: host_report.distro_version,
        sandbox_enforcement,
        bwrap_ro_verified,
        wsl_conf_hardened,
        ext4_free_gb,
        gpu_available,
        gpu_model,
        detected_packages,
        host_report,
        blockers,
        warnings,
    })
}

pub fn install_rootfs(
    req: &Wsl2InstallRequest,
    proxy_policy: ProxyPolicy,
    cancel: &Arc<AtomicBool>,
) -> Result<Wsl2InstallReceipt, Wsl2BootstrapError> {
    let contract = Wsl2RootfsContract::load_pinned()?;
    install_rootfs_with_driver(&SystemWsl2HostDriver, &contract, req, proxy_policy, cancel)
}

pub fn install_rootfs_with_driver(
    driver: &dyn Wsl2HostDriver,
    contract: &Wsl2RootfsContract,
    req: &Wsl2InstallRequest,
    proxy_policy: ProxyPolicy,
    cancel: &Arc<AtomicBool>,
) -> Result<Wsl2InstallReceipt, Wsl2BootstrapError> {
    if cancel.load(Ordering::Acquire) {
        return Err(Wsl2BootstrapError::Cancelled);
    }
    if !driver.is_windows_host() {
        return Err(Wsl2BootstrapError::RequiresWindowsHost);
    }
    contract.validate()?;
    validate_install_dir_path(&req.install_dir, driver.require_windows_drive_paths())?;

    let expected_sha256 = req
        .expected_sha256
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(contract.compressed_sha256.as_str());
    if !is_valid_sha256_hex(expected_sha256) {
        return Err(Wsl2BootstrapError::Sha256Unpinned(
            "mandatory 64-hex SHA-256 digest is missing or unpinned; refusing unverified rootfs import"
                .to_owned(),
        ));
    }

    let expected_tar_sha256 = req
        .expected_uncompressed_tar_sha256
        .as_deref()
        .or(contract.uncompressed_tar_sha256.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with("__"));
    if let Some(tar_sha) = expected_tar_sha256 {
        if !is_valid_sha256_hex(tar_sha) {
            return Err(Wsl2BootstrapError::InvalidRequest(
                "expected_uncompressed_tar_sha256 must be a valid 64-hex SHA-256 digest".to_owned(),
            ));
        }
    }

    let offline_import = req.offline_archive_path.is_some();
    let archive_ext = if let Some(ref offline_path) = req.offline_archive_path {
        let _size = validate_offline_archive_path(offline_path, contract.max_archive_bytes)?;
        archive_extension_tag(offline_path.to_string_lossy().as_ref())
    } else {
        let url = req
            .download_url
            .as_deref()
            .unwrap_or(contract.download_url.as_str());
        validate_pinned_download_url(url, &contract.allowed_https_origins)?;
        archive_extension_tag(url)
    };

    // Check existing distro BEFORE creating directories or downloading anything!
    let list_res = driver.run_wsl(
        &["--list".to_owned(), "--verbose".to_owned()],
        WSL_CMD_TIMEOUT,
        cancel,
    )?;
    let existing_distros = parse_wsl_list_verbose(&list_res.stdout);
    let already_exists = existing_distros
        .iter()
        .any(|d| d.name.eq_ignore_ascii_case(&contract.distro_name));
    if already_exists && !req.reinstall {
        return Err(Wsl2BootstrapError::DistroAlreadyExists(
            contract.distro_name.clone(),
        ));
    }

    // Check free disk space BEFORE creating directories or downloading anything!
    let free_gb = driver.free_disk_gb(&req.install_dir)?;
    if !free_gb.is_finite() || free_gb < contract.min_free_disk_gb {
        return Err(Wsl2BootstrapError::InsufficientDiskSpace {
            available_gb: free_gb,
            required_gb: contract.min_free_disk_gb,
        });
    }

    // Stage the temporary archive in the validated parent directory of `req.install_dir`
    // (same volume, strictly outside the distro's `BasePath`) so an in-place
    // `reinstall: true` (`wsl --unregister`) cannot wipe the staged archive before import.
    let stage_dir = req
        .install_dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| {
            Wsl2BootstrapError::SecurityRejected(
                "install_dir must have a valid parent directory".to_owned(),
            )
        })?;
    fs::create_dir_all(stage_dir).map_err(|e| Wsl2BootstrapError::Io(e.to_string()))?;
    reject_symlink_ancestors(stage_dir, "install_dir_parent")?;

    let tmp_archive = create_exclusive_tmp_path(stage_dir, archive_ext);
    let tmp_guard = TmpFileGuard::new(tmp_archive.clone());

    let (archive_bytes, actual_sha256) = if let Some(ref offline_path) = req.offline_archive_path {
        stage_local_archive_with_sha256(
            offline_path,
            &tmp_archive,
            contract.max_archive_bytes,
            cancel,
        )?
    } else {
        let url = req
            .download_url
            .as_deref()
            .unwrap_or(contract.download_url.as_str());
        driver.download_https_to_file(
            url,
            &contract.allowed_https_origins,
            &tmp_archive,
            contract.max_archive_bytes,
            proxy_policy,
            cancel,
        )?
    };

    if !actual_sha256.eq_ignore_ascii_case(expected_sha256) {
        drop(tmp_guard);
        return Err(Wsl2BootstrapError::Sha256Mismatch {
            expected: expected_sha256.to_ascii_lowercase(),
            actual: actual_sha256,
        });
    }

    if let Some(tar_sha) = expected_tar_sha256 {
        if archive_ext == "tar.gz" || archive_ext == "tgz" {
            verify_gzip_uncompressed_sha256(
                &tmp_archive,
                tar_sha,
                contract.max_archive_bytes.saturating_mul(4),
                cancel,
            )?;
        }
    }

    if already_exists && req.reinstall {
        let _ = driver.run_wsl(
            &["--terminate".to_owned(), contract.distro_name.clone()],
            WSL_CMD_TIMEOUT,
            cancel,
        );
        let unreg = driver.run_wsl(
            &["--unregister".to_owned(), contract.distro_name.clone()],
            WSL_CMD_TIMEOUT,
            cancel,
        )?;
        if unreg.exit_code != 0 {
            return Err(Wsl2BootstrapError::CommandFailed {
                exit_code: unreg.exit_code,
                stderr: redact_secrets_for_error(&unreg.stderr),
            });
        }
    }

    fs::create_dir_all(&req.install_dir).map_err(|e| Wsl2BootstrapError::Io(e.to_string()))?;
    reject_symlink_ancestors(&req.install_dir, "install_dir")?;

    let import_path = tmp_guard.path().ok_or_else(|| {
        Wsl2BootstrapError::Io("staged archive temp path missing before wsl --import".to_owned())
    })?;
    let import_res = driver.run_wsl(
        &[
            "--import".to_owned(),
            contract.distro_name.clone(),
            req.install_dir.to_string_lossy().into_owned(),
            import_path.to_string_lossy().into_owned(),
            "--version".to_owned(),
            "2".to_owned(),
        ],
        WSL_IMPORT_TIMEOUT,
        cancel,
    )?;
    // Always unlink staged temporary archive immediately after import completes or fails.
    drop(tmp_guard);

    if import_res.exit_code != 0 {
        return Err(Wsl2BootstrapError::CommandFailed {
            exit_code: import_res.exit_code,
            stderr: redact_secrets_for_error(&import_res.stderr),
        });
    }

    // Post-import verification: verify /etc/wsl.conf hardening and conda env packages.
    // On ANY verification failure, roll back the newly registered distro via
    // `wsl --terminate` + `wsl --unregister` so an unhardened/broken distro is never left behind.
    let verify_result: Result<BTreeMap<String, String>, Wsl2BootstrapError> = (|| {
        let conf_res = driver.run_wsl(
            &[
                "-d".to_owned(),
                contract.distro_name.clone(),
                "-u".to_owned(),
                contract.default_user.clone(),
                "--exec".to_owned(),
                "/bin/cat".to_owned(),
                "--".to_owned(),
                "/etc/wsl.conf".to_owned(),
            ],
            WSL_CMD_TIMEOUT,
            cancel,
        )?;
        if conf_res.exit_code != 0 {
            return Err(Wsl2BootstrapError::PostImportVerificationFailed(format!(
                "failed to read /etc/wsl.conf inside '{}' (exit={})",
                contract.distro_name, conf_res.exit_code
            )));
        }
        verify_wsl_conf_hardened(&conf_res.stdout)?;

        let conda_check = driver.run_wsl(
            &[
                "-d".to_owned(),
                contract.distro_name.clone(),
                "-u".to_owned(),
                contract.default_user.clone(),
                "--exec".to_owned(),
                format!(
                    "{}/bin/python3",
                    contract.conda_env_dir.trim_end_matches('/')
                ),
                "-I".to_owned(),
                "-s".to_owned(),
                "-c".to_owned(),
                "import json,isce3,mintpy;print(json.dumps({'isce3':getattr(isce3,'__version__','installed'),'mintpy':getattr(mintpy,'__version__','installed')}))".to_owned(),
            ],
            WSL_CMD_TIMEOUT,
            cancel,
        )?;
        if conda_check.exit_code != 0 {
            return Err(Wsl2BootstrapError::PostImportVerificationFailed(format!(
                "conda environment verification failed inside '{}' (exit={}): {}",
                contract.distro_name,
                conda_check.exit_code,
                redact_secrets_for_error(&conda_check.stderr)
            )));
        }
        let detected_packages: BTreeMap<String, String> = serde_json::from_str(
            conda_check
                .stdout
                .lines()
                .rev()
                .map(str::trim)
                .find(|l| l.starts_with('{'))
                .unwrap_or("{}"),
        )
        .unwrap_or_default();
        write_install_marker(&req.install_dir, &contract.distro_name)?;
        Ok(detected_packages)
    })();

    let detected_packages = match verify_result {
        Ok(pkgs) => pkgs,
        Err(verify_err) => {
            let noop_cancel = Arc::new(AtomicBool::new(false));
            let _ = driver.run_wsl(
                &["--terminate".to_owned(), contract.distro_name.clone()],
                WSL_CMD_TIMEOUT,
                &noop_cancel,
            );
            let _ = driver.run_wsl(
                &["--unregister".to_owned(), contract.distro_name.clone()],
                WSL_CMD_TIMEOUT,
                &noop_cancel,
            );
            return Err(verify_err);
        }
    };

    Ok(Wsl2InstallReceipt {
        distro_name: contract.distro_name.clone(),
        install_dir: req.install_dir.clone(),
        rootfs_version: contract.rootfs_version.clone(),
        verified_sha256: actual_sha256,
        archive_bytes,
        offline_import,
        reinstalled: already_exists && req.reinstall,
        wsl_conf_hardened: true,
        detected_packages,
    })
}

fn archive_extension_tag(path_or_url: &str) -> &'static str {
    let lower = path_or_url.to_ascii_lowercase();
    if lower.ends_with(".tar.gz") {
        "tar.gz"
    } else if lower.ends_with(".tgz") {
        "tgz"
    } else if lower.ends_with(".tar.zst") {
        "tar.zst"
    } else {
        "tar"
    }
}

pub fn cancel_run(
    runtime: &Wsl2BootstrapRuntimeState,
    req: &Wsl2CancelRequest,
) -> Result<Wsl2CancelReceipt, Wsl2BootstrapError> {
    cancel_run_with_driver(
        &SystemWsl2HostDriver,
        runtime,
        req,
        Wsl2CancelTimings::default(),
    )
}

pub fn cancel_run_with_driver(
    driver: &dyn Wsl2HostDriver,
    runtime: &Wsl2BootstrapRuntimeState,
    req: &Wsl2CancelRequest,
    timings: Wsl2CancelTimings,
) -> Result<Wsl2CancelReceipt, Wsl2BootstrapError> {
    let started = Instant::now();
    let run_id = req.run_id.trim();
    if run_id.is_empty()
        || run_id.len() > 96
        || run_id.starts_with('-')
        || !run_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(Wsl2BootstrapError::InvalidRequest(
            "run_id must be a safe strict identifier".to_owned(),
        ));
    }
    let distro = req
        .distro_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_WSL2_DISTRO_NAME);
    validate_eostage_managed_distro_name(distro)?;

    if let Some(ref zw_raw) = req.zone_w_run_dir {
        if !zw_raw.trim().is_empty() {
            validate_wsl2_ext4_zone_w_dir(zw_raw)?;
        }
    }

    let active_entry = runtime.mark_run_cancelled(run_id);
    if !driver.is_windows_host() {
        return Err(Wsl2BootstrapError::RequiresWindowsHost);
    }

    let noop_cancel = Arc::new(AtomicBool::new(false));
    let mut resolved_pgid = req
        .pgid
        .or_else(|| active_entry.as_ref().and_then(|e| e.pgid));

    if resolved_pgid.is_none() {
        let zw = req
            .zone_w_run_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{DEFAULT_WSL2_WORK_ROOT_POSIX}/runs/{run_id}"));
        validate_wsl2_ext4_zone_w_dir(&zw)?;
        let pgid_path = format!("{}/logs/local_{run_id}.pgid", zw.trim_end_matches('/'));
        if let Ok(out) = driver.run_wsl(
            &[
                "-d".to_owned(),
                distro.to_owned(),
                "-u".to_owned(),
                DEFAULT_WSL2_USER.to_owned(),
                "--exec".to_owned(),
                "/bin/cat".to_owned(),
                "--".to_owned(),
                pgid_path,
            ],
            WSL_CMD_TIMEOUT,
            &noop_cancel,
        ) {
            if out.exit_code == 0 {
                resolved_pgid = out.stdout.trim().parse::<u32>().ok().filter(|&pid| pid > 1);
            }
        }
    }

    let Some(pgid) = resolved_pgid.filter(|&p| p > 1) else {
        runtime.trigger_host_kill(run_id);
        runtime.unregister_run(run_id);
        return Ok(Wsl2CancelReceipt {
            run_id: run_id.to_owned(),
            distro_name: distro.to_owned(),
            pgid: None,
            sigterm_sent: false,
            sigkill_sent: false,
            distro_terminated: false,
            already_exited: true,
            elapsed_ms: started.elapsed().as_millis() as u64,
        });
    };

    let neg_pgid = format!("-{pgid}");
    let term_res = driver.run_wsl(
        &[
            "-d".to_owned(),
            distro.to_owned(),
            "-u".to_owned(),
            DEFAULT_WSL2_USER.to_owned(),
            "--exec".to_owned(),
            "/bin/kill".to_owned(),
            "-TERM".to_owned(),
            "--".to_owned(),
            neg_pgid.clone(),
        ],
        WSL_CMD_TIMEOUT,
        &noop_cancel,
    )?;
    if term_res.exit_code != 0 {
        runtime.trigger_host_kill(run_id);
        runtime.unregister_run(run_id);
        return Ok(Wsl2CancelReceipt {
            run_id: run_id.to_owned(),
            distro_name: distro.to_owned(),
            pgid: Some(pgid),
            sigterm_sent: true,
            sigkill_sent: false,
            distro_terminated: false,
            already_exited: true,
            elapsed_ms: started.elapsed().as_millis() as u64,
        });
    }

    if wait_until_pgid_gone(
        driver,
        distro,
        &neg_pgid,
        timings.sigterm_grace,
        timings.poll_interval,
        &noop_cancel,
    )? {
        runtime.trigger_host_kill(run_id);
        runtime.unregister_run(run_id);
        return Ok(Wsl2CancelReceipt {
            run_id: run_id.to_owned(),
            distro_name: distro.to_owned(),
            pgid: Some(pgid),
            sigterm_sent: true,
            sigkill_sent: false,
            distro_terminated: false,
            already_exited: false,
            elapsed_ms: started.elapsed().as_millis() as u64,
        });
    }

    let _ = driver.run_wsl(
        &[
            "-d".to_owned(),
            distro.to_owned(),
            "-u".to_owned(),
            DEFAULT_WSL2_USER.to_owned(),
            "--exec".to_owned(),
            "/bin/kill".to_owned(),
            "-KILL".to_owned(),
            "--".to_owned(),
            neg_pgid.clone(),
        ],
        WSL_CMD_TIMEOUT,
        &noop_cancel,
    )?;

    if wait_until_pgid_gone(
        driver,
        distro,
        &neg_pgid,
        timings.sigkill_grace,
        timings.poll_interval,
        &noop_cancel,
    )? {
        runtime.trigger_host_kill(run_id);
        runtime.unregister_run(run_id);
        return Ok(Wsl2CancelReceipt {
            run_id: run_id.to_owned(),
            distro_name: distro.to_owned(),
            pgid: Some(pgid),
            sigterm_sent: true,
            sigkill_sent: true,
            distro_terminated: false,
            already_exited: false,
            elapsed_ms: started.elapsed().as_millis() as u64,
        });
    }

    // Still unresponsive after 10s (SIGTERM 5s + SIGKILL 5s): escalate to `wsl --terminate`.
    let escalate = driver.run_wsl(
        &["--terminate".to_owned(), distro.to_owned()],
        WSL_CMD_TIMEOUT,
        &noop_cancel,
    )?;
    runtime.trigger_host_kill(run_id);
    runtime.unregister_run(run_id);
    if escalate.exit_code != 0 {
        return Err(Wsl2BootstrapError::CommandFailed {
            exit_code: escalate.exit_code,
            stderr: redact_secrets_for_error(&escalate.stderr),
        });
    }

    Ok(Wsl2CancelReceipt {
        run_id: run_id.to_owned(),
        distro_name: distro.to_owned(),
        pgid: Some(pgid),
        sigterm_sent: true,
        sigkill_sent: true,
        distro_terminated: true,
        already_exited: false,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

fn wait_until_pgid_gone(
    driver: &dyn Wsl2HostDriver,
    distro: &str,
    neg_pgid: &str,
    grace: Duration,
    poll_interval: Duration,
    cancel: &Arc<AtomicBool>,
) -> Result<bool, Wsl2BootstrapError> {
    let deadline = Instant::now() + grace;
    loop {
        let probe = driver.run_wsl(
            &[
                "-d".to_owned(),
                distro.to_owned(),
                "-u".to_owned(),
                DEFAULT_WSL2_USER.to_owned(),
                "--exec".to_owned(),
                "/bin/kill".to_owned(),
                "-0".to_owned(),
                "--".to_owned(),
                neg_pgid.to_owned(),
            ],
            WSL_CMD_TIMEOUT,
            cancel,
        )?;
        if probe.exit_code != 0 {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        driver.sleep(poll_interval);
    }
}

pub fn uninstall_rootfs(
    req: &Wsl2UninstallRequest,
    cancel: &Arc<AtomicBool>,
) -> Result<Wsl2UninstallReceipt, Wsl2BootstrapError> {
    uninstall_rootfs_with_driver(&SystemWsl2HostDriver, req, cancel)
}

pub fn uninstall_rootfs_with_driver(
    driver: &dyn Wsl2HostDriver,
    req: &Wsl2UninstallRequest,
    cancel: &Arc<AtomicBool>,
) -> Result<Wsl2UninstallReceipt, Wsl2BootstrapError> {
    if cancel.load(Ordering::Acquire) {
        return Err(Wsl2BootstrapError::Cancelled);
    }
    let distro = req
        .distro_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_WSL2_DISTRO_NAME);
    validate_eostage_managed_distro_name(distro)?;

    // Strict protection: NEVER allow unregistering user's personal distros (Ubuntu, Debian, etc.).
    if distro != DEFAULT_WSL2_DISTRO_NAME && !distro.starts_with("EOStage-") {
        return Err(Wsl2BootstrapError::UninstallForbiddenDistro(
            distro.to_owned(),
        ));
    }

    if let Some(ref install_dir) = req.install_dir {
        validate_install_dir_path(install_dir, driver.require_windows_drive_paths())?;
    }

    if !driver.is_windows_host() {
        return Err(Wsl2BootstrapError::RequiresWindowsHost);
    }

    let list_res = driver.run_wsl(
        &["--list".to_owned(), "--verbose".to_owned()],
        WSL_CMD_TIMEOUT,
        cancel,
    )?;
    let exists = parse_wsl_list_verbose(&list_res.stdout)
        .iter()
        .any(|d| d.name.eq_ignore_ascii_case(distro));

    let mut terminated = false;
    let mut unregistered = false;
    if exists {
        let term = driver.run_wsl(
            &["--terminate".to_owned(), distro.to_owned()],
            WSL_CMD_TIMEOUT,
            cancel,
        )?;
        terminated = term.exit_code == 0;

        let unreg = driver.run_wsl(
            &["--unregister".to_owned(), distro.to_owned()],
            WSL_CMD_TIMEOUT,
            cancel,
        )?;
        if unreg.exit_code != 0 {
            return Err(Wsl2BootstrapError::CommandFailed {
                exit_code: unreg.exit_code,
                stderr: redact_secrets_for_error(&unreg.stderr),
            });
        }
        unregistered = true;
    }

    let mut install_dir_removed = false;
    if let Some(ref install_dir) = req.install_dir {
        install_dir_removed = remove_verified_eostage_install_dir(install_dir, distro)?;
    }

    Ok(Wsl2UninstallReceipt {
        distro_name: distro.to_owned(),
        terminated,
        unregistered,
        install_dir_removed,
    })
}

fn normalize_install_dir_for_marker(install_dir: &Path) -> String {
    let canonical = fs::canonicalize(install_dir).unwrap_or_else(|_| install_dir.to_path_buf());
    let raw = canonical.to_string_lossy().into_owned();
    #[cfg(windows)]
    {
        raw.trim_end_matches(['\\', '/']).to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        let trimmed = raw.trim_end_matches('/');
        if trimmed.is_empty() {
            "/".to_owned()
        } else {
            trimmed.to_owned()
        }
    }
}

fn write_install_marker(install_dir: &Path, distro_name: &str) -> Result<(), Wsl2BootstrapError> {
    reject_symlink_ancestors(install_dir, "install_dir")?;
    let marker_path = install_dir.join(WSL2_INSTALL_MARKER_FILENAME);
    if let Ok(meta) = fs::symlink_metadata(&marker_path) {
        if is_symlink_or_reparse_point(&meta) || !meta.is_file() {
            return Err(Wsl2BootstrapError::SecurityRejected(
                "install marker path must be a regular non-symlink file".to_owned(),
            ));
        }
    }
    let marker = Wsl2InstallMarker {
        schema_version: 1,
        distro_name: distro_name.to_owned(),
        install_dir: normalize_install_dir_for_marker(install_dir),
    };
    let bytes = serde_json::to_vec_pretty(&marker)
        .map_err(|e| Wsl2BootstrapError::Io(format!("failed to serialize install marker: {e}")))?;
    let tmp = create_exclusive_tmp_path(install_dir, "marker.tmp");
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&tmp)
        .map_err(|e| Wsl2BootstrapError::Io(e.to_string()))?;
    if let Err(err) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(Wsl2BootstrapError::Io(err.to_string()));
    }
    drop(file);
    if let Err(err) = fs::rename(&tmp, &marker_path) {
        let _ = fs::remove_file(&tmp);
        return Err(Wsl2BootstrapError::Io(err.to_string()));
    }
    Ok(())
}

fn is_known_eostage_wsl2_install_artifact(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    lower == "ext4.vhdx"
        || lower.starts_with("ext4.vhdx.")
        || lower == WSL2_INSTALL_MARKER_FILENAME
        || lower.starts_with(".eostage_wsl2_")
}

/// Removes ONLY verified EOStage WSL2 installation artifacts from `install_dir`
/// after confirming `.eostage_wsl2_install_marker.json` matches `distro` and no
/// unexpected user files, subdirectories, symlinks, or NTFS junctions exist.
/// Never recursively wipes unverified directories!
fn remove_verified_eostage_install_dir(
    install_dir: &Path,
    distro: &str,
) -> Result<bool, Wsl2BootstrapError> {
    let meta = match fs::symlink_metadata(install_dir) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(Wsl2BootstrapError::Io(e.to_string())),
    };
    if is_symlink_or_reparse_point(&meta) {
        return Err(Wsl2BootstrapError::SecurityRejected(
            "install_dir must not be a symbolic link or NTFS junction".to_owned(),
        ));
    }
    if !meta.is_dir() {
        return Err(Wsl2BootstrapError::SecurityRejected(
            "install_dir is not a directory".to_owned(),
        ));
    }
    reject_symlink_ancestors(install_dir, "install_dir")?;

    let marker_path = install_dir.join(WSL2_INSTALL_MARKER_FILENAME);
    let marker_meta = fs::symlink_metadata(&marker_path).map_err(|_| {
        Wsl2BootstrapError::UninstallDirUnverified(format!(
            "refusing to delete '{}': missing EOStage install marker '{WSL2_INSTALL_MARKER_FILENAME}'",
            install_dir.display()
        ))
    })?;
    if is_symlink_or_reparse_point(&marker_meta) || !marker_meta.is_file() {
        return Err(Wsl2BootstrapError::UninstallDirUnverified(format!(
            "refusing to delete '{}': install marker is not a regular file",
            install_dir.display()
        )));
    }
    let marker_raw = fs::read_to_string(&marker_path).map_err(|e| {
        Wsl2BootstrapError::UninstallDirUnverified(format!(
            "refusing to delete '{}': unreadable install marker ({e})",
            install_dir.display()
        ))
    })?;
    let marker: Wsl2InstallMarker = serde_json::from_str(&marker_raw).map_err(|e| {
        Wsl2BootstrapError::UninstallDirUnverified(format!(
            "refusing to delete '{}': invalid install marker ({e})",
            install_dir.display()
        ))
    })?;
    let expected_norm_dir = normalize_install_dir_for_marker(install_dir);
    let marker_dir_matches = if cfg!(windows) {
        marker.install_dir.eq_ignore_ascii_case(&expected_norm_dir)
    } else {
        marker.install_dir == expected_norm_dir
    };
    if marker.schema_version != 1
        || !marker.distro_name.eq_ignore_ascii_case(distro)
        || !marker_dir_matches
    {
        return Err(Wsl2BootstrapError::UninstallDirUnverified(format!(
            "refusing to delete '{}': install marker does not match distro '{distro}' and directory",
            install_dir.display(),
        )));
    }

    // Pass 1 (fail-closed inspection): verify EVERY entry is a known regular
    // EOStage/WSL2 install artifact before deleting anything!
    let mut known_files = Vec::new();
    for entry_res in fs::read_dir(install_dir).map_err(|e| Wsl2BootstrapError::Io(e.to_string()))? {
        let entry = entry_res.map_err(|e| Wsl2BootstrapError::Io(e.to_string()))?;
        let p = entry.path();
        let em = fs::symlink_metadata(&p).map_err(|e| Wsl2BootstrapError::Io(e.to_string()))?;
        if is_symlink_or_reparse_point(&em) || !em.is_file() {
            return Err(Wsl2BootstrapError::UninstallDirUnverified(format!(
                "refusing to delete '{}': contains unexpected subdirectory, symlink, or NTFS junction '{}'",
                install_dir.display(),
                entry.file_name().to_string_lossy()
            )));
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_known_eostage_wsl2_install_artifact(&name) {
            return Err(Wsl2BootstrapError::UninstallDirUnverified(format!(
                "refusing to delete '{}': contains unrecognized user file '{name}'",
                install_dir.display()
            )));
        }
        known_files.push(p);
    }

    // Pass 2: remove ONLY the verified known artifact files, then remove the
    // directory via non-recursive `fs::remove_dir` strictly when empty.
    for file_path in known_files {
        fs::remove_file(&file_path).map_err(|e| Wsl2BootstrapError::Io(e.to_string()))?;
    }
    fs::remove_dir(install_dir).map_err(|e| Wsl2BootstrapError::Io(e.to_string()))?;
    Ok(true)
}

/// Builds a direct-argv WSL2 invocation using `setsid -w` so `wsl.exe --exec`
/// waits for `bwrap` and propagates its exit code, clears any stale
/// `local_<run_id>.{pgid,exit_status.json}` files, records the isolated
/// distro-level PGID (`$$`), and `exec`s `bwrap` without shell interpolation.
pub fn build_pgid_tracked_wsl_launch_argv(plan: &LocalWsl2Isce3Plan) -> Vec<String> {
    let mut argv = vec![
        "-d".to_owned(),
        plan.distro_name.clone(),
        "-u".to_owned(),
        plan.linux_user.clone(),
        "--exec".to_owned(),
        "/usr/bin/env".to_owned(),
        "setsid".to_owned(),
        "-w".to_owned(),
        "/bin/sh".to_owned(),
        "-c".to_owned(),
        "set -e; rm -f -- \"$1\" \"$2\"; printf '%s\\n' \"$$\" > \"$1\"; shift 2; exec \"$@\""
            .to_owned(),
        "eostage-wsl2-launch".to_owned(),
        plan.pgid_posix_path.clone(),
        plan.exit_status_posix_path.clone(),
    ];
    argv.extend(plan.bwrap_argv.iter().cloned());
    argv
}

/// Reconciles the ledger record when a background `LocalWsl2` `wsl.exe` process
/// exits (normal exit, crash before `trap EXIT`, OOM kill, or cancellation),
/// never overwriting an already-terminal ledger state.
pub fn reconcile_wsl2_process_exit(
    ledger: &SharedRemoteJobLedger,
    client_submission_token: &str,
    cancel_flag: &AtomicBool,
    run_result: Result<WslExecRawOutput, Wsl2BootstrapError>,
) {
    let cancelled = cancel_flag.load(Ordering::Acquire);
    let (new_state, exit_code, reason) = if cancelled {
        (
            ComputeJobState::Cancelled,
            None,
            "cancelled_wsl2_run".to_owned(),
        )
    } else {
        match run_result {
            Ok(out) if out.exit_code == 0 => (
                ComputeJobState::Succeeded,
                Some(0),
                "local_wsl2_process_exit_0".to_owned(),
            ),
            Ok(out) => (
                ComputeJobState::Failed,
                Some(out.exit_code),
                format!("local_wsl2_process_exit_{}", out.exit_code),
            ),
            Err(err) => (
                ComputeJobState::Failed,
                None,
                format!(
                    "local_wsl2_process_error: {}",
                    redact_secrets_for_error(&err.to_string())
                ),
            ),
        }
    };
    let _ = ledger
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .update_record_and_save(client_submission_token, |rec| {
            if rec.state.is_terminal() {
                return;
            }
            rec.state = new_state;
            rec.last_exit_code = exit_code;
            rec.last_reason = Some(reason);
            rec.updated_at_epoch_ms = now_epoch_ms();
        });
}

/// Launches a staged `LocalWsl2Isce3Plan` on Windows via `wsl.exe` inside a
/// detached background thread tracked by `Wsl2BootstrapRuntimeState`, reconciling
/// any crash/exit back into `SharedRemoteJobLedger` so jobs never remain stuck
/// in `Running`, and failing closed with `WSL2_REQUIRES_WINDOWS_HOST` on
/// non-Windows hosts.
pub fn launch_staged_wsl2_plan(
    runtime: &Wsl2BootstrapRuntimeState,
    ledger: SharedRemoteJobLedger,
    client_submission_token: String,
    run_id: &str,
    plan: &LocalWsl2Isce3Plan,
) -> Result<(), Wsl2BootstrapError> {
    if !cfg!(target_os = "windows") {
        return Err(Wsl2BootstrapError::RequiresWindowsHost);
    }
    let (cancel_flag, host_kill_flag) = runtime.register_run(run_id, &plan.distro_name, None);
    let launch_argv = build_pgid_tracked_wsl_launch_argv(plan);
    let runtime_clone = runtime.clone();
    let run_id_owned = run_id.to_owned();
    std::thread::Builder::new()
        .name(format!("eostage-wsl2-run-{run_id}"))
        .spawn(move || {
            let run_result = SystemWsl2HostDriver.run_wsl(
                &launch_argv,
                Duration::from_secs(86_400),
                &host_kill_flag,
            );
            reconcile_wsl2_process_exit(
                &ledger,
                &client_submission_token,
                &cancel_flag,
                run_result,
            );
            runtime_clone.unregister_run(&run_id_owned);
        })
        .map_err(|e| Wsl2BootstrapError::Io(e.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::collections::VecDeque;

    struct MockWsl2HostDriver {
        windows_host: bool,
        require_win_drive: bool,
        free_gb: f64,
        responses: Mutex<VecDeque<Result<WslExecRawOutput, Wsl2BootstrapError>>>,
        recorded_args: Mutex<Vec<Vec<String>>>,
        download_payload: Mutex<Option<Vec<u8>>>,
    }

    impl MockWsl2HostDriver {
        fn new_windows(free_gb: f64) -> Self {
            Self {
                windows_host: true,
                require_win_drive: false,
                free_gb,
                responses: Mutex::new(VecDeque::new()),
                recorded_args: Mutex::new(Vec::new()),
                download_payload: Mutex::new(None),
            }
        }

        fn push_ok(&self, stdout: &str) {
            self.responses
                .lock()
                .unwrap()
                .push_back(Ok(WslExecRawOutput {
                    exit_code: 0,
                    stdout: stdout.to_owned(),
                    stderr: String::new(),
                }));
        }

        fn push_exit(&self, exit_code: i32, stdout: &str, stderr: &str) {
            self.responses
                .lock()
                .unwrap()
                .push_back(Ok(WslExecRawOutput {
                    exit_code,
                    stdout: stdout.to_owned(),
                    stderr: stderr.to_owned(),
                }));
        }

        fn set_download_payload(&self, bytes: Vec<u8>) {
            *self.download_payload.lock().unwrap() = Some(bytes);
        }

        fn calls(&self) -> Vec<Vec<String>> {
            self.recorded_args.lock().unwrap().clone()
        }
    }

    impl Wsl2HostDriver for MockWsl2HostDriver {
        fn is_windows_host(&self) -> bool {
            self.windows_host
        }

        fn require_windows_drive_paths(&self) -> bool {
            self.require_win_drive
        }

        fn run_wsl(
            &self,
            args: &[String],
            _timeout: Duration,
            cancel: &Arc<AtomicBool>,
        ) -> Result<WslExecRawOutput, Wsl2BootstrapError> {
            if cancel.load(Ordering::Acquire) {
                return Err(Wsl2BootstrapError::Cancelled);
            }
            self.recorded_args.lock().unwrap().push(args.to_vec());
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| {
                    Ok(WslExecRawOutput {
                        exit_code: 0,
                        stdout: String::new(),
                        stderr: String::new(),
                    })
                })
        }

        fn free_disk_gb(&self, _dir: &Path) -> Result<f64, Wsl2BootstrapError> {
            Ok(self.free_gb)
        }

        fn download_https_to_file(
            &self,
            url: &str,
            allowed_origins: &[String],
            dest_tmp: &Path,
            max_bytes: u64,
            _proxy_policy: ProxyPolicy,
            cancel: &Arc<AtomicBool>,
        ) -> Result<(u64, String), Wsl2BootstrapError> {
            validate_pinned_download_url(url, allowed_origins)?;
            if cancel.load(Ordering::Acquire) {
                return Err(Wsl2BootstrapError::Cancelled);
            }
            let data = self
                .download_payload
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_default();
            if data.len() as u64 > max_bytes {
                return Err(Wsl2BootstrapError::ArchiveTooLarge {
                    actual: data.len() as u64,
                    limit: max_bytes,
                });
            }
            fs::write(dest_tmp, &data).map_err(|e| Wsl2BootstrapError::Io(e.to_string()))?;
            let mut h = Sha256::new();
            h.update(&data);
            Ok((data.len() as u64, format!("{:x}", h.finalize())))
        }

        fn sleep(&self, _dur: Duration) {}
    }

    fn sha256_of(bytes: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(bytes);
        format!("{:x}", h.finalize())
    }

    #[test]
    fn pinned_rootfs_contract_parses_and_validates_strictly() {
        let contract = Wsl2RootfsContract::load_pinned().unwrap();
        assert_eq!(contract.schema_version, 1);
        assert_eq!(contract.distro_name, "EOStage-ISCE3");
        assert_eq!(contract.default_user, "eostage");
        assert!(!contract.wsl_conf_policy.interop_enabled);
        assert!(!contract.wsl_conf_policy.append_windows_path);
        assert!(contract.expected_packages.contains_key("isce3"));
        assert!(contract.expected_packages.contains_key("mintpy"));
        assert!(contract.expected_packages.contains_key("bwrap"));
        assert!(validate_pinned_download_url(
            &contract.download_url,
            &contract.allowed_https_origins
        )
        .is_ok());

        // Reject HTTP, untrusted origin, traversal, and embedded credentials.
        assert!(validate_pinned_download_url(
            "http://github.com/hhanmj/EOStage/releases/download/v1/a.tar.gz",
            &contract.allowed_https_origins
        )
        .is_err());
        assert!(validate_pinned_download_url(
            "https://evil.example.com/a.tar.gz",
            &contract.allowed_https_origins
        )
        .is_err());
        assert!(validate_pinned_download_url(
            "https://user:pass@github.com/hhanmj/EOStage/releases/download/v1/a.tar.gz",
            &contract.allowed_https_origins
        )
        .is_err());
        assert!(validate_pinned_download_url(
            "https://github.com/hhanmj/EOStage/releases/download/../evil.tar.gz",
            &contract.allowed_https_origins
        )
        .is_err());
    }

    #[test]
    fn preflight_graceful_non_windows_and_bwrap_fail_closed_and_gpu_cpu_fallback() {
        let cancel = Arc::new(AtomicBool::new(false));
        let non_win = MockWsl2HostDriver {
            windows_host: false,
            require_win_drive: false,
            free_gb: 100.0,
            responses: Mutex::new(VecDeque::new()),
            recorded_args: Mutex::new(Vec::new()),
            download_payload: Mutex::new(None),
        };
        let rep = preflight_wsl2_with_driver(&non_win, &Wsl2PreflightRequest::default(), &cancel)
            .unwrap();
        assert!(!rep.available);
        assert!(!rep.host_supported);
        assert!(rep
            .blockers
            .iter()
            .any(|b| b.contains(WSL2_REQUIRES_WINDOWS_HOST_CODE)));

        // Windows host with bwrap EROFS verified and CPU fallback (no GPU).
        let win = MockWsl2HostDriver::new_windows(80.0);
        win.push_ok(
            "Default Distribution: Ubuntu\nDefault Version: 2\nKernel version: 5.15.146.1\n",
        );
        win.push_ok("  NAME             STATE           VERSION\n* Ubuntu           Stopped         2\n  EOStage-ISCE3    Running         2\n");
        win.push_ok(r#"{"bwrap_ro_verified":true,"bwrap_version":"bubblewrap 0.9.0","bwrap_error":null,"wsl_conf_hardened":true,"ext4_free_gb":42.5,"gpu_available":false,"gpu_model":null,"packages":{"isce3":"0.23.0","mintpy":"1.6.1"}}"#);
        let ok_rep =
            preflight_wsl2_with_driver(&win, &Wsl2PreflightRequest::default(), &cancel).unwrap();
        assert!(ok_rep.available);
        assert!(ok_rep.bwrap_ro_verified);
        assert_eq!(ok_rep.sandbox_enforcement, WSL2_SANDBOX_ENFORCEMENT_BWRAP);
        assert!(!ok_rep.gpu_available);
        assert!(ok_rep.warnings.iter().any(|w| w.contains("CPU mode")));
        assert_eq!(
            ok_rep.detected_packages.get("isce3").map(String::as_str),
            Some("0.23.0")
        );

        // Windows host where bwrap EROFS fails MUST fail closed with WSL2_SANDBOX_UNAVAILABLE!
        let win_no_bwrap = MockWsl2HostDriver::new_windows(80.0);
        win_no_bwrap.push_ok("Default Version: 2\nKernel version: 5.15.146.1\n");
        win_no_bwrap.push_ok("  NAME STATE VERSION\n  EOStage-ISCE3 Running 2\n");
        win_no_bwrap.push_ok(r#"{"bwrap_ro_verified":false,"bwrap_version":null,"bwrap_error":"userns denied","wsl_conf_hardened":true,"ext4_free_gb":42.5,"gpu_available":true,"gpu_model":"RTX 4090","packages":{"isce3":"0.23.0","mintpy":"1.6.1"}}"#);
        let blocked =
            preflight_wsl2_with_driver(&win_no_bwrap, &Wsl2PreflightRequest::default(), &cancel)
                .unwrap();
        assert!(!blocked.available);
        assert!(blocked
            .blockers
            .iter()
            .any(|b| b.contains(WSL2_SANDBOX_UNAVAILABLE_CODE)));

        // Explicit unconfined fallback records warning & wsl2_unconfined_warning.
        let win_unconf = MockWsl2HostDriver::new_windows(80.0);
        win_unconf.push_ok("Default Version: 2\nKernel version: 5.15.146.1\n");
        win_unconf.push_ok("  NAME STATE VERSION\n  EOStage-ISCE3 Running 2\n");
        win_unconf.push_ok(r#"{"bwrap_ro_verified":false,"bwrap_version":null,"bwrap_error":"userns denied","wsl_conf_hardened":true,"ext4_free_gb":42.5,"gpu_available":true,"gpu_model":"RTX 4090","packages":{"isce3":"0.23.0","mintpy":"1.6.1"}}"#);
        let unconf = preflight_wsl2_with_driver(
            &win_unconf,
            &Wsl2PreflightRequest {
                distro_name: None,
                allow_unconfined_fallback: true,
            },
            &cancel,
        )
        .unwrap();
        assert!(unconf.available);
        assert_eq!(
            unconf.sandbox_enforcement,
            WSL2_SANDBOX_ENFORCEMENT_UNCONFINED
        );
        assert!(unconf
            .warnings
            .iter()
            .any(|w| w.contains(WSL2_SANDBOX_UNCONFINED_MARKER)));
    }

    const WSL2_SANDBOX_UNCONFINED_MARKER: &str = "wsl2_unconfined_warning";

    #[test]
    fn install_verifies_sha256_cleans_tmp_on_mismatch_blocks_overwrite_and_imports_cleanly() {
        let tmp_root =
            std::env::temp_dir().join(format!("eostage_wsl2_inst_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_root);
        fs::create_dir_all(&tmp_root).unwrap();
        let install_dir = tmp_root.join("install");
        let archive_path = tmp_root.join("rootfs.tar.gz");

        // Create a real valid gzip archive so uncompressed tar SHA-256 verification also runs!
        let tar_bytes = b"EOSTAGE_SYNTHETIC_TAR_PAYLOAD_FOR_UNIT_TEST";
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(tar_bytes).unwrap();
        let gz_bytes = gz.finish().unwrap();
        fs::write(&archive_path, &gz_bytes).unwrap();
        let gz_sha = sha256_of(&gz_bytes);
        let tar_sha = sha256_of(tar_bytes);

        let contract = Wsl2RootfsContract::load_pinned().unwrap();
        let cancel = Arc::new(AtomicBool::new(false));

        // 1. Unpinned placeholder SHA-256 without override MUST fail closed before any side effects.
        let d1 = MockWsl2HostDriver::new_windows(50.0);
        let err = install_rootfs_with_driver(
            &d1,
            &contract,
            &Wsl2InstallRequest {
                install_dir: install_dir.clone(),
                offline_archive_path: Some(archive_path.clone()),
                download_url: None,
                expected_sha256: None,
                expected_uncompressed_tar_sha256: None,
                reinstall: false,
            },
            ProxyPolicy::Direct,
            &cancel,
        )
        .unwrap_err();
        assert_eq!(err.code(), WSL2_ROOTFS_SHA256_UNPINNED_CODE);
        assert!(!install_dir.exists());

        // 2. SHA-256 mismatch MUST clean `.tmp` (staged in parent dir) and abort before `wsl --import`!
        let d2 = MockWsl2HostDriver::new_windows(50.0);
        d2.push_ok("  NAME STATE VERSION\n* Ubuntu Stopped 2\n");
        let err_mm = install_rootfs_with_driver(
            &d2,
            &contract,
            &Wsl2InstallRequest {
                install_dir: install_dir.clone(),
                offline_archive_path: Some(archive_path.clone()),
                download_url: None,
                expected_sha256: Some("0".repeat(64)),
                expected_uncompressed_tar_sha256: None,
                reinstall: false,
            },
            ProxyPolicy::Direct,
            &cancel,
        )
        .unwrap_err();
        assert_eq!(err_mm.code(), WSL2_ROOTFS_SHA256_MISMATCH_CODE);
        assert!(!install_dir.exists());
        assert!(fs::read_dir(&tmp_root)
            .unwrap()
            .filter_map(Result::ok)
            .all(|e| !e
                .file_name()
                .to_string_lossy()
                .starts_with(".eostage_wsl2_")));
        assert!(d2
            .calls()
            .iter()
            .all(|c| !c.iter().any(|a| a == "--import")));

        // 3. Existing distro refused unless reinstall=true.
        let d3 = MockWsl2HostDriver::new_windows(50.0);
        d3.push_ok("  NAME STATE VERSION\n  EOStage-ISCE3 Stopped 2\n");
        let err_ex = install_rootfs_with_driver(
            &d3,
            &contract,
            &Wsl2InstallRequest {
                install_dir: install_dir.clone(),
                offline_archive_path: Some(archive_path.clone()),
                download_url: None,
                expected_sha256: Some(gz_sha.clone()),
                expected_uncompressed_tar_sha256: None,
                reinstall: false,
            },
            ProxyPolicy::Direct,
            &cancel,
        )
        .unwrap_err();
        assert_eq!(err_ex.code(), WSL2_DISTRO_ALREADY_EXISTS_CODE);

        // 4. Insufficient disk space refused before import.
        let d4 = MockWsl2HostDriver::new_windows(5.0);
        d4.push_ok("  NAME STATE VERSION\n* Ubuntu Stopped 2\n");
        let err_disk = install_rootfs_with_driver(
            &d4,
            &contract,
            &Wsl2InstallRequest {
                install_dir: install_dir.clone(),
                offline_archive_path: Some(archive_path.clone()),
                download_url: None,
                expected_sha256: Some(gz_sha.clone()),
                expected_uncompressed_tar_sha256: None,
                reinstall: false,
            },
            ProxyPolicy::Direct,
            &cancel,
        )
        .unwrap_err();
        assert_eq!(err_disk.code(), WSL2_INSUFFICIENT_DISK_SPACE_CODE);

        // 5. Happy path offline import verifies both compressed & uncompressed SHA-256,
        //    imports `--version 2`, verifies /etc/wsl.conf & conda env, and removes `.tmp`.
        let d5 = MockWsl2HostDriver::new_windows(80.0);
        d5.push_ok("  NAME STATE VERSION\n* Ubuntu Stopped 2\n");
        d5.push_ok(""); // wsl --import
        d5.push_ok("[user]\ndefault=eostage\n[interop]\nenabled=false\nappendWindowsPath=false\n");
        d5.push_ok(r#"{"isce3":"0.23.0","mintpy":"1.6.1"}"#);
        let receipt = install_rootfs_with_driver(
            &d5,
            &contract,
            &Wsl2InstallRequest {
                install_dir: install_dir.clone(),
                offline_archive_path: Some(archive_path.clone()),
                download_url: None,
                expected_sha256: Some(gz_sha.clone()),
                expected_uncompressed_tar_sha256: Some(tar_sha),
                reinstall: false,
            },
            ProxyPolicy::Direct,
            &cancel,
        )
        .unwrap();
        assert_eq!(receipt.distro_name, "EOStage-ISCE3");
        assert_eq!(receipt.verified_sha256, gz_sha);
        assert!(receipt.wsl_conf_hardened);
        assert!(receipt.offline_import);
        assert!(install_dir.join(WSL2_INSTALL_MARKER_FILENAME).is_file());
        assert!(fs::read_dir(&install_dir)
            .unwrap()
            .filter_map(Result::ok)
            .all(|e| e.file_name().to_string_lossy() == WSL2_INSTALL_MARKER_FILENAME));
        assert!(d5
            .calls()
            .iter()
            .any(|c| c.first().map(String::as_str) == Some("--import")
                && c.last().map(String::as_str) == Some("2")));

        // 6. Online pinned HTTPS download path works when SHA-256 matches.
        let d6 = MockWsl2HostDriver::new_windows(80.0);
        d6.set_download_payload(gz_bytes.clone());
        d6.push_ok("  NAME STATE VERSION\n* Ubuntu Stopped 2\n");
        d6.push_ok("");
        d6.push_ok("[interop]\nenabled=false\nappendWindowsPath=false\n");
        d6.push_ok(r#"{"isce3":"0.23.0","mintpy":"1.6.1"}"#);
        let dl_receipt = install_rootfs_with_driver(
            &d6,
            &contract,
            &Wsl2InstallRequest {
                install_dir: install_dir.clone(),
                offline_archive_path: None,
                download_url: None,
                expected_sha256: Some(gz_sha.clone()),
                expected_uncompressed_tar_sha256: None,
                reinstall: false,
            },
            ProxyPolicy::System,
            &cancel,
        )
        .unwrap();
        assert!(!dl_receipt.offline_import);

        // 7. Reinstall stages tmp_archive in install_dir's parent (outside BasePath) before --unregister.
        let d_reinst = MockWsl2HostDriver::new_windows(80.0);
        d_reinst.push_ok("  NAME STATE VERSION\n  EOStage-ISCE3 Stopped 2\n");
        d_reinst.push_ok(""); // --terminate
        d_reinst.push_ok(""); // --unregister
        d_reinst.push_ok(""); // --import
        d_reinst.push_ok("[interop]\nenabled=false\nappendWindowsPath=false\n");
        d_reinst.push_ok(r#"{"isce3":"0.23.0","mintpy":"1.6.1"}"#);
        let reinst_receipt = install_rootfs_with_driver(
            &d_reinst,
            &contract,
            &Wsl2InstallRequest {
                install_dir: install_dir.clone(),
                offline_archive_path: Some(archive_path.clone()),
                download_url: None,
                expected_sha256: Some(gz_sha.clone()),
                expected_uncompressed_tar_sha256: None,
                reinstall: true,
            },
            ProxyPolicy::Direct,
            &cancel,
        )
        .unwrap();
        assert!(reinst_receipt.reinstalled);
        let import_call = d_reinst
            .calls()
            .into_iter()
            .find(|c| c.first().map(String::as_str) == Some("--import"))
            .unwrap();
        let staged_path = PathBuf::from(&import_call[3]);
        assert_eq!(
            staged_path.parent(),
            Some(tmp_root.as_path()),
            "tmp_archive must be staged in parent of install_dir, outside BasePath"
        );

        // 8. Post-import verification failure rolls back the distro via --terminate + --unregister!
        let d_rb = MockWsl2HostDriver::new_windows(80.0);
        d_rb.push_ok("  NAME STATE VERSION\n* Ubuntu Stopped 2\n");
        d_rb.push_ok(""); // --import succeeds
        d_rb.push_ok("[interop]\nenabled=true\nappendWindowsPath=true\n"); // fails wsl.conf check!
        d_rb.push_ok(""); // rollback --terminate
        d_rb.push_ok(""); // rollback --unregister
        let rb_err = install_rootfs_with_driver(
            &d_rb,
            &contract,
            &Wsl2InstallRequest {
                install_dir: install_dir.clone(),
                offline_archive_path: Some(archive_path.clone()),
                download_url: None,
                expected_sha256: Some(gz_sha),
                expected_uncompressed_tar_sha256: None,
                reinstall: false,
            },
            ProxyPolicy::Direct,
            &cancel,
        )
        .unwrap_err();
        assert_eq!(rb_err.code(), "WSL2_POST_IMPORT_VERIFY_FAILED");
        let rb_calls = d_rb.calls();
        assert!(rb_calls
            .iter()
            .any(|c| c == &vec!["--terminate".to_owned(), "EOStage-ISCE3".to_owned()]));
        assert!(rb_calls
            .iter()
            .any(|c| c == &vec!["--unregister".to_owned(), "EOStage-ISCE3".to_owned()]));

        // 9. Symlink offline archive rejected!
        #[cfg(unix)]
        {
            let link = tmp_root.join("sym.tar.gz");
            std::os::unix::fs::symlink(&archive_path, &link).unwrap();
            let err_sym =
                validate_offline_archive_path(&link, contract.max_archive_bytes).unwrap_err();
            assert_eq!(err_sym.code(), "WSL2_SECURITY_REJECTED");
        }

        let _ = fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn cancel_escalates_sigterm_to_sigkill_to_wsl_terminate_and_uninstall_protects_user_distros() {
        let rt = Wsl2BootstrapRuntimeState::new();
        let fast = Wsl2CancelTimings {
            sigterm_grace: Duration::from_millis(1),
            sigkill_grace: Duration::from_millis(1),
            poll_interval: Duration::from_millis(1),
        };

        // 1. Clean SIGTERM exit.
        let d_term = MockWsl2HostDriver::new_windows(50.0);
        d_term.push_ok(""); // kill -TERM -- -4321
        d_term.push_exit(1, "", "No such process"); // kill -0 -> gone!
        let r1 = cancel_run_with_driver(
            &d_term,
            &rt,
            &Wsl2CancelRequest {
                run_id: "run_01".to_owned(),
                distro_name: None,
                pgid: Some(4321),
                zone_w_run_dir: None,
            },
            fast,
        )
        .unwrap();
        assert!(r1.sigterm_sent && !r1.sigkill_sent && !r1.distro_terminated);

        // 2. Escalate SIGTERM -> SIGKILL -> wsl --terminate EOStage-ISCE3 when hung.
        let d_hang = MockWsl2HostDriver::new_windows(50.0);
        // Every kill -0 returns 0 (still alive) until wsl --terminate!
        for _ in 0..32 {
            d_hang.push_ok("");
        }
        let r2 = cancel_run_with_driver(
            &d_hang,
            &rt,
            &Wsl2CancelRequest {
                run_id: "run_02".to_owned(),
                distro_name: None,
                pgid: Some(9876),
                zone_w_run_dir: None,
            },
            fast,
        )
        .unwrap();
        assert!(r2.sigterm_sent && r2.sigkill_sent && r2.distro_terminated);
        assert!(d_hang
            .calls()
            .iter()
            .any(|c| c == &vec!["--terminate".to_owned(), "EOStage-ISCE3".to_owned()]));

        // 3. Uninstall refuses user's personal distro (`Ubuntu`)!
        let cancel = Arc::new(AtomicBool::new(false));
        let d_un = MockWsl2HostDriver::new_windows(50.0);
        let err_user = uninstall_rootfs_with_driver(
            &d_un,
            &Wsl2UninstallRequest {
                distro_name: Some("Ubuntu".to_owned()),
                install_dir: None,
            },
            &cancel,
        )
        .unwrap_err();
        assert_eq!(err_user.code(), WSL2_UNINSTALL_FORBIDDEN_DISTRO_CODE);

        // 4. Uninstall EOStage-ISCE3 verifies install marker and removes ONLY known artifacts + empty dir.
        let tmp_dir =
            std::env::temp_dir().join(format!("eostage_wsl2_uninst_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();
        fs::write(tmp_dir.join("ext4.vhdx"), b"mock").unwrap();
        write_install_marker(&tmp_dir, "EOStage-ISCE3").unwrap();

        let d_ok = MockWsl2HostDriver::new_windows(50.0);
        d_ok.push_ok("  NAME STATE VERSION\n* Ubuntu Running 2\n  EOStage-ISCE3 Stopped 2\n");
        d_ok.push_ok(""); // --terminate
        d_ok.push_ok(""); // --unregister
        let un_rec = uninstall_rootfs_with_driver(
            &d_ok,
            &Wsl2UninstallRequest {
                distro_name: None,
                install_dir: Some(tmp_dir.clone()),
            },
            &cancel,
        )
        .unwrap();
        assert!(un_rec.terminated && un_rec.unregistered && un_rec.install_dir_removed);
        assert!(!tmp_dir.exists());

        // 5. Uninstall refuses unverified dir (missing marker, mismatched distro, or unrelated user files)
        //    leaving every user file 100% untouched!
        let user_dir =
            std::env::temp_dir().join(format!("eostage_wsl2_uninst_safe_{}", std::process::id()));
        let _ = fs::remove_dir_all(&user_dir);
        fs::create_dir_all(&user_dir).unwrap();
        let important_file = user_dir.join("important_thesis.docx");
        fs::write(&important_file, b"keep-me").unwrap();

        let d_missing = MockWsl2HostDriver::new_windows(50.0);
        d_missing.push_ok("  NAME STATE VERSION\n* Ubuntu Running 2\n");
        let err_missing = uninstall_rootfs_with_driver(
            &d_missing,
            &Wsl2UninstallRequest {
                distro_name: None,
                install_dir: Some(user_dir.clone()),
            },
            &cancel,
        )
        .unwrap_err();
        assert_eq!(err_missing.code(), WSL2_UNINSTALL_DIR_UNVERIFIED_CODE);
        assert_eq!(fs::read(&important_file).unwrap(), b"keep-me");

        // Even with a valid marker present, an unrelated user file blocks deletion!
        write_install_marker(&user_dir, "EOStage-ISCE3").unwrap();
        let d_extra = MockWsl2HostDriver::new_windows(50.0);
        d_extra.push_ok("  NAME STATE VERSION\n* Ubuntu Running 2\n");
        let err_extra = uninstall_rootfs_with_driver(
            &d_extra,
            &Wsl2UninstallRequest {
                distro_name: None,
                install_dir: Some(user_dir.clone()),
            },
            &cancel,
        )
        .unwrap_err();
        assert_eq!(err_extra.code(), WSL2_UNINSTALL_DIR_UNVERIFIED_CODE);
        assert_eq!(fs::read(&important_file).unwrap(), b"keep-me");

        // Mismatched distro_name in marker also blocks deletion!
        let _ = fs::remove_file(&important_file);
        write_install_marker(&user_dir, "EOStage-Other").unwrap();
        let d_mismatch = MockWsl2HostDriver::new_windows(50.0);
        d_mismatch.push_ok("  NAME STATE VERSION\n* Ubuntu Running 2\n");
        let err_mm = uninstall_rootfs_with_driver(
            &d_mismatch,
            &Wsl2UninstallRequest {
                distro_name: Some("EOStage-ISCE3".to_owned()),
                install_dir: Some(user_dir.clone()),
            },
            &cancel,
        )
        .unwrap_err();
        assert_eq!(err_mm.code(), WSL2_UNINSTALL_DIR_UNVERIFIED_CODE);
        assert!(user_dir.is_dir());

        // Marker copied from a different install_dir also blocks deletion!
        let forged = Wsl2InstallMarker {
            schema_version: 1,
            distro_name: "EOStage-ISCE3".to_owned(),
            install_dir: "/some/other/install_dir".to_owned(),
        };
        fs::write(
            user_dir.join(WSL2_INSTALL_MARKER_FILENAME),
            serde_json::to_vec(&forged).unwrap(),
        )
        .unwrap();
        let d_forged = MockWsl2HostDriver::new_windows(50.0);
        d_forged.push_ok("  NAME STATE VERSION\n* Ubuntu Running 2\n");
        let err_forged = uninstall_rootfs_with_driver(
            &d_forged,
            &Wsl2UninstallRequest {
                distro_name: Some("EOStage-ISCE3".to_owned()),
                install_dir: Some(user_dir.clone()),
            },
            &cancel,
        )
        .unwrap_err();
        assert_eq!(err_forged.code(), WSL2_UNINSTALL_DIR_UNVERIFIED_CODE);
        assert!(user_dir.is_dir());
        let _ = fs::remove_dir_all(&user_dir);
    }

    #[test]
    fn read_bounded_and_drain_to_eof_caps_capture_and_drains_large_streams_without_closing_pipe() {
        let total_len = MAX_WSL_CAPTURE_BYTES * 2 + 12345;
        let payload: Vec<u8> = (0..total_len).map(|i| (i % 251) as u8).collect();
        let mut cursor = io::Cursor::new(payload.clone());
        let captured = read_bounded_and_drain_to_eof(&mut cursor, MAX_WSL_CAPTURE_BYTES);
        assert_eq!(captured.len(), MAX_WSL_CAPTURE_BYTES);
        assert_eq!(captured.as_slice(), &payload[..MAX_WSL_CAPTURE_BYTES]);
        assert_eq!(
            cursor.position() as usize,
            total_len,
            "reader must drain full stream to EOF so writer never hits SIGPIPE/BrokenPipe"
        );
    }

    #[test]
    fn redact_secrets_strips_proxy_credentials_and_tokens() {
        let raw = "failed via http://alice:supersecretpass@127.0.0.1:7890/proxy Bearer eyJhbGciOi token=abc123xyz";
        let clean = redact_secrets_for_error(raw);
        assert!(!clean.contains("supersecretpass"));
        assert!(!clean.contains("eyJhbGciOi"));
        assert!(!clean.contains("abc123xyz"));
        assert!(clean.contains("http://<redacted>@127.0.0.1:7890/proxy"));
        assert!(clean.contains("Bearer <redacted>"));
        assert!(clean.contains("token=<redacted>"));
    }

    #[test]
    fn p0_2_setsid_wait_stale_sentinel_cleanup_decoupled_host_kill_and_crash_reconciliation() {
        use insar_agent::insar_engine_adapter::{GeneratedEnginePlan, InsarRemoteEngineKind};
        use insar_agent::remote_job_ledger::{RemoteJobLedger, RemoteJobRecord};

        let plan = LocalWsl2Isce3Plan {
            engine_plan: GeneratedEnginePlan {
                engine: InsarRemoteEngineKind::Isce3CompassNisar,
                plan_digest_sha256: "a".repeat(64),
                entry_sbatch_path: "/var/eostage/runs/r01/scripts/eostage_isce3.sh".to_owned(),
                files_to_upload: vec![],
                slurm_submit_argv: vec![],
                stage_chain_count: 1,
                estimated_disk_gb: 10.0,
                empirical_guardrails_applied: vec![],
                warnings: vec![],
            },
            distro_name: "EOStage-ISCE3".to_owned(),
            linux_user: "eostage".to_owned(),
            sandbox_enforcement: WSL2_SANDBOX_ENFORCEMENT_BWRAP.to_owned(),
            bwrap_argv: vec![
                "bwrap".to_owned(),
                "--unshare-net".to_owned(),
                "--".to_owned(),
                "/bin/bash".to_owned(),
            ],
            wsl_exec_argv: vec![],
            exit_status_posix_path: "/var/eostage/runs/r01/logs/local_r01.exit_status.json"
                .to_owned(),
            pgid_posix_path: "/var/eostage/runs/r01/logs/local_r01.pgid".to_owned(),
            zone_r_mounts: vec![],
            gpu_enabled: false,
        };

        // 1. Launch argv uses `setsid -w` and clears stale pgid + exit_status.json before exec.
        let argv = build_pgid_tracked_wsl_launch_argv(&plan);
        assert!(argv.windows(2).any(|w| w[0] == "setsid" && w[1] == "-w"));
        assert!(argv.iter().any(|a| a.contains("rm -f -- \"$1\" \"$2\"")));
        assert!(argv.contains(&plan.pgid_posix_path));
        assert!(argv.contains(&plan.exit_status_posix_path));

        // 2. mark_run_cancelled sets cancel_flag WITHOUT tripping host_kill_flag prematurely!
        let rt = Wsl2BootstrapRuntimeState::new();
        let (cancel_flag, host_kill_flag) = rt.register_run("r01", "EOStage-ISCE3", Some(2222));
        assert!(rt.is_run_active("r01"));
        let _ = rt.mark_run_cancelled("r01");
        assert!(cancel_flag.load(Ordering::Acquire));
        assert!(!host_kill_flag.load(Ordering::Acquire));
        rt.trigger_host_kill("r01");
        assert!(host_kill_flag.load(Ordering::Acquire));

        // 3. Crash reconciliation transitions non-terminal Running -> Failed without overwriting Cancelled.
        let tmp =
            std::env::temp_dir().join(format!("eostage_wsl2_crash_rec_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let ledger = Arc::new(Mutex::new(
            RemoteJobLedger::open(tmp.join("remote_jobs.v1.json")).unwrap(),
        ));
        let tok = RemoteJobLedger::compute_submission_token("p1", "r01", &"a".repeat(64));
        let rec: RemoteJobRecord = serde_json::from_str(&format!(
            r#"{{"client_submission_token":"{tok}","project_id":"p1","run_id":"r01","profile_id":"local-wsl2-isce3","plan_digest_sha256":"{}","slurm_job_name":"eo_wsl2_{tok}","slurm_job_id":"wsl2:r01","dependent_job_ids":[],"zone_w_run_dir":"/var/eostage/runs/r01","state":"running","created_at_epoch_ms":1000,"updated_at_epoch_ms":1000,"reconnect_history":[]}}"#,
            "a".repeat(64)
        ))
        .unwrap();
        ledger.lock().unwrap().upsert_and_save(rec).unwrap();

        let no_cancel = AtomicBool::new(false);
        reconcile_wsl2_process_exit(
            &ledger,
            &tok,
            &no_cancel,
            Ok(WslExecRawOutput {
                exit_code: 137,
                stdout: String::new(),
                stderr: "OOM killed".to_owned(),
            }),
        );
        let after_crash = ledger.lock().unwrap().get(&tok).cloned().unwrap();
        assert_eq!(after_crash.state, ComputeJobState::Failed);
        assert_eq!(after_crash.last_exit_code, Some(137));

        // Once terminal, subsequent exit reconciliation NEVER overwrites terminal state.
        reconcile_wsl2_process_exit(
            &ledger,
            &tok,
            &AtomicBool::new(true),
            Ok(WslExecRawOutput {
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
            }),
        );
        let still_failed = ledger.lock().unwrap().get(&tok).cloned().unwrap();
        assert_eq!(still_failed.state, ComputeJobState::Failed);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn p1_2_enforces_eostage_distro_isolation_and_validates_cancel_zone_w_run_dir() {
        let cancel = Arc::new(AtomicBool::new(false));
        let d = MockWsl2HostDriver::new_windows(50.0);
        let rt = Wsl2BootstrapRuntimeState::new();
        let fast = Wsl2CancelTimings {
            sigterm_grace: Duration::from_millis(1),
            sigkill_grace: Duration::from_millis(1),
            poll_interval: Duration::from_millis(1),
        };

        // Personal distro `Ubuntu` MUST be rejected in preflight & cancel!
        let pre_err = preflight_wsl2_with_driver(
            &d,
            &Wsl2PreflightRequest {
                distro_name: Some("Ubuntu".to_owned()),
                allow_unconfined_fallback: false,
            },
            &cancel,
        )
        .unwrap_err();
        assert_eq!(pre_err.code(), WSL2_UNINSTALL_FORBIDDEN_DISTRO_CODE);

        let can_err = cancel_run_with_driver(
            &d,
            &rt,
            &Wsl2CancelRequest {
                run_id: "run_01".to_owned(),
                distro_name: Some("Ubuntu".to_owned()),
                pgid: Some(1234),
                zone_w_run_dir: None,
            },
            fast,
        )
        .unwrap_err();
        assert_eq!(can_err.code(), WSL2_UNINSTALL_FORBIDDEN_DISTRO_CODE);

        // Traversal, DrvFS /mnt, and /dev zone_w_run_dir MUST be rejected in cancel!
        for bad_zw in [
            "/mnt/c/Users/alice",
            "/var/eostage/../etc",
            "/dev/null",
            "/proc/self",
        ] {
            let err = cancel_run_with_driver(
                &d,
                &rt,
                &Wsl2CancelRequest {
                    run_id: "run_01".to_owned(),
                    distro_name: Some("EOStage-ISCE3".to_owned()),
                    pgid: None,
                    zone_w_run_dir: Some(bad_zw.to_owned()),
                },
                fast,
            )
            .unwrap_err();
            assert_eq!(
                err.code(),
                "WSL2_SECURITY_REJECTED",
                "expected rejection for {bad_zw}"
            );
        }
        assert!(d.calls().is_empty(), "rejected calls must never invoke wsl");
    }

    #[test]
    fn p1_4_wsl_conf_rejects_commented_or_wrong_section_and_contract_matches_builder_schema() {
        // Commented-out or wrong-section flags MUST fail closed!
        assert!(verify_wsl_conf_hardened(
            "[automount]\nenabled=false\n[interop]\nenabled=true\n; appendWindowsPath=false\n"
        )
        .is_err());
        assert!(verify_wsl_conf_hardened(
            "[interop]\nenabled=false ; ok\n# appendWindowsPath=false\n"
        )
        .is_err());
        assert!(verify_wsl_conf_hardened(
            "[interop]\nenabled = false ; hardened\nappendWindowsPath = false # hardened\n"
        )
        .is_ok());

        // Pinned contract enforces min_wsl_kernel 5.15.0 matching Slice A MIN_WSL2_KERNEL_VERSION.
        let pinned = Wsl2RootfsContract::load_pinned().unwrap();
        assert_eq!(pinned.min_wsl_kernel, "5.15.0");

        // Exact manifest JSON shape emitted by scripts/build_wsl2_isce3_rootfs.sh parses cleanly!
        let builder_manifest = format!(
            r#"{{
              "schema_version": 1,
              "distro_name": "EOStage-ISCE3",
              "default_user": "eostage",
              "work_root_posix": "/var/eostage",
              "conda_env_dir": "/opt/eostage-env",
              "rootfs_version": "0.2.1",
              "arch": "x86_64",
              "archive_format": "tar.gz",
              "allowed_https_origins": ["https://github.com/hhanmj/EOStage/releases/download/"],
              "download_url_template": "https://github.com/hhanmj/EOStage/releases/download/wsl2-rootfs-v{{rootfs_version}}/eostage-isce3-rootfs-{{rootfs_version}}-{{arch}}.tar.gz",
              "download_url": "https://github.com/hhanmj/EOStage/releases/download/wsl2-rootfs-v0.2.1/eostage-isce3-rootfs-0.2.1-x86_64.tar.gz",
              "compressed_sha256": "{}",
              "uncompressed_tar_sha256": "{}",
              "max_archive_bytes": 6442450944,
              "min_free_disk_gb": 25.0,
              "min_wsl_kernel": "5.15.0",
              "recommended_gpu_wsl_kernel": "5.15.0",
              "expected_packages": {{
                "isce3": "0.23.0",
                "nisar": "0.14.0",
                "compass": "0.5.4",
                "dolphin": "0.28.0",
                "mintpy": "1.6.1",
                "snaphu": "2.0.7",
                "numpy": "1.26.4",
                "gdal": "3.9.2",
                "h5py": "3.11.0",
                "bwrap": "0.9.0"
              }},
              "wsl_conf_policy": {{
                "default_user": "eostage",
                "automount_enabled": true,
                "automount_options": "metadata,umask=22,fmask=11",
                "interop_enabled": false,
                "append_windows_path": false
              }}
            }}"#,
            "a".repeat(64),
            "b".repeat(64)
        );
        let parsed = Wsl2RootfsContract::parse_json(&builder_manifest).unwrap();
        assert_eq!(parsed.min_wsl_kernel, "5.15.0");
        assert!(parsed.expected_packages.contains_key("numpy"));
        assert!(parsed.expected_packages.contains_key("bwrap"));
    }
}
