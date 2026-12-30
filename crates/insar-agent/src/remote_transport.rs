//! Hardened system OpenSSH transport (`RemoteTransportExecutor`, `OpenSshTransport`,
//! and deterministic `MockSshTransport` test double).

use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::compute_target::{
    contains_shell_metachar, is_disallowed_remote_host, is_valid_hostname, is_valid_ssh_username,
    is_valid_strict_identifier, shell_single_quote, validate_abs_posix_path, ComputeTargetKind,
};

const MAX_STDIO_BYTES: u64 = 256 * 1024;
static ARTIFACT_TMP_NONCE: AtomicU64 = AtomicU64::new(1);

pub const ALLOWED_PYTHON_PROBE_PACKAGES: &[&str] = &[
    "whirlwind",
    "tophu",
    "spurt",
    "snaphu",
    "isce",
    "dolphin",
    "isce3",
    "nisar",
    "compass",
];
pub const PYTHON_PKG_VERSION_PROBE_SCRIPT: &str = "import importlib,sys;p=sys.argv[1];mod=importlib.import_module(p);print(getattr(mod,'__version__',getattr(mod,'release_version','installed')))";

#[cfg(unix)]
static SOCKET_DIR_NONCE: AtomicU64 = AtomicU64::new(1);

#[cfg(unix)]
pub const MAX_UNIX_SUN_PATH_BYTES: usize = {
    #[cfg(target_os = "linux")]
    {
        108
    }
    #[cfg(not(target_os = "linux"))]
    {
        104
    }
};

/// OpenSSH `muxserver_listen` expands `%C` (40 hex chars) and appends a
/// `.XXXXXXXXXXXXXXXX` (17 chars) bind suffix plus trailing NUL byte.
#[cfg(unix)]
pub fn max_expanded_control_path_len(dir: &Path) -> Option<usize> {
    dir.to_str().map(|s| s.len() + "/s-".len() + 40 + 17 + 1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SshHostKeyPolicy {
    #[default]
    StrictYes,
    AcceptNew,
}

impl SshHostKeyPolicy {
    pub fn as_ssh_option(self) -> &'static str {
        match self {
            Self::StrictYes => "yes",
            Self::AcceptNew => "accept-new",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum SshAuthConfig {
    SshAgent,
    IdentityFile {
        identity_file: PathBuf,
        #[serde(default = "default_true")]
        identities_only: bool,
    },
}

fn default_true() -> bool {
    true
}
fn default_persist() -> u64 {
    300
}
fn default_alive_int() -> u64 {
    30
}
fn default_alive_max() -> u8 {
    3
}
fn default_port() -> u16 {
    22
}
fn default_timeout() -> u64 {
    15
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlMasterConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_persist")]
    pub persist_secs: u64,
    #[serde(default = "default_alive_int")]
    pub server_alive_interval_secs: u64,
    #[serde(default = "default_alive_max")]
    pub server_alive_count_max: u8,
}

impl Default for ControlMasterConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            persist_secs: 300,
            server_alive_interval_secs: 30,
            server_alive_count_max: 3,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SshConnectionProfile {
    pub profile_id: String,
    pub display_name: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub user: String,
    pub auth: SshAuthConfig,
    #[serde(default)]
    pub host_key_policy: SshHostKeyPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_hosts_file: Option<PathBuf>,
    #[serde(default)]
    pub control_master: ControlMasterConfig,
    #[serde(default = "default_timeout")]
    pub connect_timeout_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_jump: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllowedRemoteCommand {
    PreflightProbe,
    PrepareZoneWRunDir,
    SlurmSbatch,
    SlurmSqueue,
    SlurmSacct,
    SlurmScancel,
    ReadBoundedArtifact,
    ChecksumPullbackManifest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteCommandOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u64,
    pub transport_used: ComputeTargetKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PulledArtifactReceipt {
    pub remote_abs_path: String,
    pub local_dest_path: PathBuf,
    pub bytes_written: u64,
    pub sha256: String,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TransportError {
    #[error("security rejected: {0}")]
    SecurityRejected(String),
    #[error("invalid config: {0}")]
    InvalidConfig(String),
    #[error("command not allowed: {0}")]
    CommandNotAllowed(String),
    #[error("disconnected: {0}")]
    Disconnected(String),
    #[error("timed out after {0} ms")]
    Timeout(u64),
    #[error("cancelled")]
    Cancelled,
    #[error("size limit exceeded ({actual} > {limit})")]
    SizeLimitExceeded { actual: u64, limit: u64 },
    #[error("command failed (exit={exit_code}): {stderr}")]
    CommandFailed { exit_code: i32, stderr: String },
    #[error("I/O error: {0}")]
    Io(String),
}

use TransportError as TE;

pub trait RemoteTransportExecutor: Send + Sync {
    fn target_kind(&self) -> ComputeTargetKind;
    fn profile_id(&self) -> &str;
    fn ensure_connected(&self, cancel: &Arc<AtomicBool>) -> Result<(), TE>;
    fn exec_allowlisted(
        &self,
        kind: AllowedRemoteCommand,
        argv: &[String],
        timeout: Duration,
        cancel: &Arc<AtomicBool>,
    ) -> Result<RemoteCommandOutput, TE>;
    fn upload_text_file(
        &self,
        remote_path: &str,
        content: &str,
        mode: u32,
        cancel: &Arc<AtomicBool>,
    ) -> Result<String, TE>;
    fn pull_artifact(
        &self,
        remote_path: &str,
        local_dest: &Path,
        max_bytes: u64,
        cancel: &Arc<AtomicBool>,
    ) -> Result<PulledArtifactReceipt, TE>;
    fn close(&self) -> Result<(), TE>;
}

/// Validates upload permissions using a strict POSIX bitmask:
/// only 0o000..=0o777, owner-readable (`0o400`), and never group/world-writable (`0o022`).
pub fn validate_upload_mode(mode: u32) -> Result<(), TE> {
    if (mode & !0o777) != 0 || (mode & 0o022) != 0 || (mode & 0o400) == 0 {
        return Err(TE::SecurityRejected(format!(
            "invalid or overly permissive posix_mode: {mode:#o}"
        )));
    }
    Ok(())
}

fn check_local_path(path: &Path, label: &str) -> Result<String, TE> {
    let raw = path
        .to_str()
        .ok_or_else(|| TE::SecurityRejected(format!("{label} non-UTF-8")))?;
    let has_redundant_sep =
        raw.contains("//") || raw.strip_prefix(r"\\").unwrap_or(raw).contains(r"\\");
    if raw.is_empty()
        || raw.starts_with(r"\\.\")
        || raw.starts_with(r"\\?\")
        || raw.contains(['\0', '!', '"', '%'])
        || raw.chars().any(char::is_control)
        || contains_shell_metachar(raw)
        || !path.is_absolute()
        || has_redundant_sep
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err(TE::SecurityRejected(format!("unsafe {label}")));
    }
    Ok(raw.to_owned())
}

fn is_null_device_path(path: &Path, raw: &str) -> bool {
    let norm = raw.replace('\\', "/").to_ascii_lowercase();
    if norm == "/dev/null" {
        return true;
    }
    if let Some(last) = norm.rsplit('/').next() {
        let stem = last.split('.').next().unwrap_or(last);
        if stem == "nul" {
            return true;
        }
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let stem = name.split('.').next().unwrap_or(name).to_ascii_lowercase();
        if stem == "nul" {
            return true;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(m), Ok(dev_null)) = (fs::metadata(path), fs::metadata("/dev/null")) {
            if m.dev() == dev_null.dev() && m.ino() == dev_null.ino() {
                return true;
            }
        }
    }
    false
}

fn check_proxy_jump(pj: &str) -> Result<(), TE> {
    if pj.is_empty()
        || pj.len() > 256
        || pj.starts_with('-')
        || pj.chars().any(|c| c.is_control() || c.is_whitespace())
        || contains_shell_metachar(pj)
        || pj.bytes().any(|b| b"'\"\\!<>()*?".contains(&b))
    {
        return Err(TE::SecurityRejected("unsafe proxy_jump".to_owned()));
    }
    for hop in pj.split(',') {
        let (u, hp) = hop
            .split_once('@')
            .map_or((None, hop), |(u, r)| (Some(u), r));
        if u.is_some_and(|u| !is_valid_ssh_username(u)) {
            return Err(TE::SecurityRejected("invalid proxy_jump user".to_owned()));
        }
        let (host, port) = match hp.rsplit_once(':') {
            Some((h, p)) if !hp.ends_with(']') => (h, Some(p)),
            _ => (hp, None),
        };
        if !is_valid_hostname(host)
            || is_disallowed_remote_host(host, false)
            || port.is_some_and(|p| p.parse::<u16>().map_or(true, |v| v == 0))
        {
            return Err(TE::SecurityRejected(
                "disallowed proxy_jump host/port".to_owned(),
            ));
        }
    }
    Ok(())
}

impl SshConnectionProfile {
    pub fn validate(&self) -> Result<(), TE> {
        if !is_valid_strict_identifier(&self.profile_id)
            || self.connect_timeout_secs == 0
            || self.connect_timeout_secs > 120
            || self.control_master.server_alive_interval_secs == 0
            || self.control_master.server_alive_count_max == 0
        {
            return Err(TE::InvalidConfig(
                "invalid profile_id or timeouts".to_owned(),
            ));
        }
        if !is_valid_hostname(&self.host)
            || is_disallowed_remote_host(&self.host, false)
            || self.port == 0
            || !is_valid_ssh_username(&self.user)
        {
            return Err(TE::SecurityRejected(
                "invalid SSH host/port/user".to_owned(),
            ));
        }
        if let Some(kh) = &self.known_hosts_file {
            let s = check_local_path(kh, "known_hosts_file")?;
            if is_null_device_path(kh, &s) {
                return Err(TE::SecurityRejected(
                    "known_hosts_file cannot be /dev/null or NUL".to_owned(),
                ));
            }
        }
        if let SshAuthConfig::IdentityFile { identity_file, .. } = &self.auth {
            let _ = check_local_path(identity_file, "identity_file")?;
            #[cfg(unix)]
            if let Ok(m) = fs::metadata(identity_file) {
                use std::os::unix::fs::PermissionsExt;
                if m.permissions().mode() & 0o077 != 0 {
                    return Err(TE::SecurityRejected(
                        "identity_file permissions too open".to_owned(),
                    ));
                }
            }
        }
        if let Some(pj) = self.proxy_jump.as_deref() {
            check_proxy_jump(pj)?;
        }
        Ok(())
    }
}

fn validate_paths_after_separator(argv: &[String], sep_idx: usize, label: &str) -> Result<(), TE> {
    let paths = &argv[sep_idx + 1..];
    if paths.is_empty() {
        return Err(TE::CommandNotAllowed(format!(
            "{label} requires at least one path after '--'"
        )));
    }
    for p in paths {
        validate_abs_posix_path(p, label).map_err(|e| TE::SecurityRejected(e.to_string()))?;
    }
    Ok(())
}

pub(crate) fn is_untrusted_temp_posix_path(path: &str) -> bool {
    let norm = path.trim_end_matches('/');
    ["/tmp", "/var/tmp", "/dev/shm"]
        .iter()
        .any(|p| norm == *p || norm.starts_with(&format!("{p}/")))
}

fn looks_like_openssh_transport_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    [
        "ssh:",
        "kex_exchange_identification",
        "connection",
        "permission denied",
        "host key verification failed",
    ]
    .iter()
    .any(|m| lower.contains(m))
}

pub fn validate_allowlisted_argv(kind: AllowedRemoteCommand, argv: &[String]) -> Result<(), TE> {
    if argv.is_empty() || argv.len() > 64 {
        return Err(TE::CommandNotAllowed("invalid argv length".to_owned()));
    }
    if argv.iter().any(|a| {
        a.len() > 4096
            || a.contains(['\0', '!', '\\'])
            || a.chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    }) {
        return Err(TE::SecurityRejected(
            "unsafe char in remote_argv".to_owned(),
        ));
    }
    let bin = argv[0].as_str();
    match kind {
        AllowedRemoteCommand::PreflightProbe => match bin {
            "uname" => {
                let ok = argv.len() == 1
                    || (argv.len() == 2 && matches!(argv[1].as_str(), "-a" | "-s" | "-m" | "-r"));
                if !ok {
                    return Err(TE::CommandNotAllowed("unsafe uname probe args".to_owned()));
                }
            }
            "which" => {
                if argv.len() != 2 || !is_valid_strict_identifier(&argv[1]) {
                    return Err(TE::CommandNotAllowed("unsafe which probe args".to_owned()));
                }
            }
            "test" => {
                if argv.len() != 3
                    || !matches!(argv[1].as_str(), "-d" | "-f" | "-r" | "-w" | "-x" | "-e")
                {
                    return Err(TE::CommandNotAllowed("unsafe test probe args".to_owned()));
                }
                validate_abs_posix_path(&argv[2], "test")
                    .map_err(|e| TE::SecurityRejected(e.to_string()))?;
            }
            "df" => {
                let Some(sep) = argv.iter().position(|a| a == "--") else {
                    return Err(TE::CommandNotAllowed(
                        "df probe requires '--' before path".to_owned(),
                    ));
                };
                if !argv[1..sep]
                    .iter()
                    .all(|f| matches!(f.as_str(), "-Pk" | "-k" | "-B1" | "-P"))
                {
                    return Err(TE::CommandNotAllowed("unsafe df probe flags".to_owned()));
                }
                validate_paths_after_separator(argv, sep, "df")?;
            }
            "nvidia-smi" => {
                let ok = argv.len() == 1
                    || argv[1..].iter().all(|f| {
                        f.starts_with("--query-gpu=")
                            || f.starts_with("--format=")
                            || f == "--list-gpus"
                    });
                if !ok {
                    return Err(TE::CommandNotAllowed(
                        "unsafe nvidia-smi probe flags".to_owned(),
                    ));
                }
            }
            "dolphin" => {
                if argv.len() != 2 || argv[1] != "--version" {
                    return Err(TE::CommandNotAllowed(
                        "dolphin probe restricted to --version".to_owned(),
                    ));
                }
            }
            b if b == "multi_look" || b.ends_with("/multi_look") => {
                if b != "multi_look" {
                    validate_abs_posix_path(b, "multi_look")
                        .map_err(|e| TE::SecurityRejected(e.to_string()))?;
                    if is_untrusted_temp_posix_path(b) {
                        return Err(TE::SecurityRejected(
                            "multi_look probe disallowed under /tmp, /var/tmp, or /dev/shm"
                                .to_owned(),
                        ));
                    }
                }
                if argv.len() != 1 {
                    return Err(TE::CommandNotAllowed(
                        "multi_look license probe restricted to zero arguments".to_owned(),
                    ));
                }
            }
            "python3" => {
                let ok = match argv.len() {
                    2 => matches!(argv[1].as_str(), "--version" | "-V"),
                    4 => {
                        (argv[1] == "-m"
                            && is_valid_strict_identifier(&argv[2])
                            && argv[3] == "--version")
                            || (argv[1] == "-c"
                                && argv[2] == PYTHON_PKG_VERSION_PROBE_SCRIPT
                                && ALLOWED_PYTHON_PROBE_PACKAGES.contains(&argv[3].as_str()))
                    }
                    _ => false,
                };
                if !ok {
                    return Err(TE::CommandNotAllowed(
                        "python3 probe restricted to read-only --version or allowlisted package checks"
                            .to_owned(),
                    ));
                }
            }
            _ => {
                return Err(TE::CommandNotAllowed(format!(
                    "'{bin}' blocked for {kind:?}"
                )));
            }
        },
        AllowedRemoteCommand::PrepareZoneWRunDir => {
            if bin != "mkdir" {
                return Err(TE::CommandNotAllowed(format!(
                    "'{bin}' blocked for {kind:?}"
                )));
            }
            let Some(sep) = argv.iter().position(|a| a == "--") else {
                return Err(TE::CommandNotAllowed(
                    "mkdir requires '--' before path".to_owned(),
                ));
            };
            if !argv[1..sep].iter().all(|f| f == "-p") {
                return Err(TE::CommandNotAllowed("unsafe mkdir flags".to_owned()));
            }
            validate_paths_after_separator(argv, sep, "mkdir")?;
        }
        AllowedRemoteCommand::ReadBoundedArtifact => {
            if !matches!(bin, "cat" | "head" | "tail") {
                return Err(TE::CommandNotAllowed(format!(
                    "'{bin}' blocked for {kind:?}"
                )));
            }
            let Some(sep) = argv.iter().position(|a| a == "--") else {
                return Err(TE::CommandNotAllowed(format!(
                    "'{bin}' requires '--' before path"
                )));
            };
            let flags = &argv[1..sep];
            if bin == "cat" {
                if !flags.is_empty() {
                    return Err(TE::CommandNotAllowed("cat flags not allowed".to_owned()));
                }
            } else {
                let ok = flags.is_empty()
                    || (flags.len() == 2
                        && matches!(flags[0].as_str(), "-n" | "-c")
                        && !flags[1].is_empty()
                        && flags[1].bytes().all(|b| b.is_ascii_digit()));
                if !ok {
                    return Err(TE::CommandNotAllowed(format!("unsafe {bin} flags")));
                }
            }
            validate_paths_after_separator(argv, sep, bin)?;
        }
        AllowedRemoteCommand::ChecksumPullbackManifest => {
            if !matches!(bin, "sha256sum" | "shasum") {
                return Err(TE::CommandNotAllowed(format!(
                    "'{bin}' blocked for {kind:?}"
                )));
            }
            let Some(sep) = argv.iter().position(|a| a == "--") else {
                return Err(TE::CommandNotAllowed(format!(
                    "'{bin}' requires '--' before path"
                )));
            };
            let flags = &argv[1..sep];
            let ok = match bin {
                "sha256sum" => flags.is_empty(),
                "shasum" => flags == ["-a", "256"],
                _ => false,
            };
            if !ok {
                return Err(TE::CommandNotAllowed(format!("unsafe {bin} flags")));
            }
            validate_paths_after_separator(argv, sep, bin)?;
        }
        AllowedRemoteCommand::SlurmSbatch => {
            if bin != "sbatch" {
                return Err(TE::CommandNotAllowed(format!(
                    "'{bin}' blocked for {kind:?}"
                )));
            }
        }
        AllowedRemoteCommand::SlurmSqueue => {
            if bin != "squeue" {
                return Err(TE::CommandNotAllowed(format!(
                    "'{bin}' blocked for {kind:?}"
                )));
            }
        }
        AllowedRemoteCommand::SlurmSacct => {
            if bin != "sacct" {
                return Err(TE::CommandNotAllowed(format!(
                    "'{bin}' blocked for {kind:?}"
                )));
            }
        }
        AllowedRemoteCommand::SlurmScancel => {
            if bin != "scancel" {
                return Err(TE::CommandNotAllowed(format!(
                    "'{bin}' blocked for {kind:?}"
                )));
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn generate_short_control_socket_dir() -> Option<PathBuf> {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nonce = SOCKET_DIR_NONCE.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seed = format!("eostage-cm:{}:{nanos}:{nonce}", std::process::id());
    let tag = &sha256_hex(seed.as_bytes())[..12];
    let dir = PathBuf::from(format!("/tmp/eo-{tag}"));
    if max_expanded_control_path_len(&dir).is_some_and(|len| len <= MAX_UNIX_SUN_PATH_BYTES) {
        Some(dir)
    } else {
        None
    }
}

#[cfg(unix)]
fn ensure_safe_socket_dir(dir: &Path, created: &Mutex<bool>) -> Result<(), TE> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let mut guard = created.lock().unwrap();
    if !*guard {
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        // Fail closed if path already exists (prevents /tmp pre-creation / symlink races).
        builder.create(dir).map_err(|e| TE::Io(e.to_string()))?;
        *guard = true;
    }
    let meta = fs::symlink_metadata(dir).map_err(|e| TE::Io(e.to_string()))?;
    if !meta.is_dir()
        || meta.file_type().is_symlink()
        || (meta.permissions().mode() & 0o777) != 0o700
    {
        return Err(TE::SecurityRejected(
            "control socket dir failed ownership/mode/symlink verification".to_owned(),
        ));
    }
    Ok(())
}

fn write_artifact_atomically(local_dest: &Path, data: &[u8]) -> Result<(), TE> {
    if let Ok(meta) = fs::symlink_metadata(local_dest) {
        if meta.file_type().is_symlink() {
            return Err(TE::SecurityRejected(
                "local_dest must not be a symlink".to_owned(),
            ));
        }
    }
    if let Some(p) = local_dest.parent() {
        if !p.as_os_str().is_empty() {
            fs::create_dir_all(p).map_err(|e| TE::Io(e.to_string()))?;
        }
    }
    let nonce = ARTIFACT_TMP_NONCE.fetch_add(1, Ordering::Relaxed);
    let name = local_dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("artifact");
    let tmp = local_dest.with_file_name(format!(".{name}.eostage.{}.{nonce}", std::process::id()));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp).map_err(|e| TE::Io(e.to_string()))?;
    if let Err(e) = f.write_all(data).and_then(|()| f.sync_all()) {
        drop(f);
        let _ = fs::remove_file(&tmp);
        return Err(TE::Io(e.to_string()));
    }
    drop(f);
    if let Ok(meta) = fs::symlink_metadata(local_dest) {
        if meta.file_type().is_symlink() {
            let _ = fs::remove_file(&tmp);
            return Err(TE::SecurityRejected(
                "local_dest became a symlink before rename".to_owned(),
            ));
        }
    }
    if let Err(e) = fs::rename(&tmp, local_dest) {
        let _ = fs::remove_file(&tmp);
        return Err(TE::Io(e.to_string()));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct OpenSshTransport {
    profile: SshConnectionProfile,
    target_kind: ComputeTargetKind,
    ssh_binary: PathBuf,
    #[cfg(unix)]
    control_socket_dir: Option<PathBuf>,
    #[cfg(unix)]
    socket_dir_created: Arc<Mutex<bool>>,
}

#[allow(dead_code)]
fn resolve_windows_ssh_binary(path_var: Option<&OsStr>, windir: Option<&OsStr>) -> PathBuf {
    if let Some(raw_path) = path_var {
        for dir in std::env::split_paths(raw_path) {
            if dir.as_os_str().is_empty() || !dir.is_absolute() {
                continue;
            }
            let cand = dir.join("ssh.exe");
            if cand.is_file() {
                return cand;
            }
        }
    }
    if let Some(win_root) = windir.filter(|v| !v.is_empty()) {
        let openssh = PathBuf::from(win_root)
            .join("System32")
            .join("OpenSSH")
            .join("ssh.exe");
        if openssh.is_file() {
            return openssh;
        }
    }
    PathBuf::from("ssh.exe")
}

fn default_ssh_binary() -> PathBuf {
    #[cfg(windows)]
    {
        resolve_windows_ssh_binary(
            std::env::var_os("PATH").as_deref(),
            std::env::var_os("WINDIR")
                .or_else(|| std::env::var_os("SYSTEMROOT"))
                .as_deref(),
        )
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("ssh")
    }
}

#[cfg(any(target_os = "linux", test))]
const SSH_APPIMAGE_SCRUB_REMOVE_KEYS: &[&str] = &[
    "GDK_BACKEND",
    "GTK_THEME",
    "GTK_PATH",
    "GTK_EXE_PREFIX",
    "GTK_DATA_PREFIX",
    "GTK_IM_MODULE_FILE",
    "GDK_PIXBUF_MODULE_FILE",
    "GDK_PIXBUF_MODULEDIR",
    "GI_TYPELIB_PATH",
    "GIO_EXTRA_MODULES",
    "GSETTINGS_SCHEMA_DIR",
    "GST_PLUGIN_SYSTEM_PATH",
    "GST_PLUGIN_SYSTEM_PATH_1_0",
    "QT_PLUGIN_PATH",
    "PYTHONHOME",
    "PYTHONPATH",
    "PERLLIB",
];

#[cfg(any(target_os = "linux", test))]
fn compute_ssh_appimage_env_scrub(
    env: &std::collections::BTreeMap<String, String>,
) -> (Vec<String>, Vec<(String, String)>) {
    let has_appimage = env
        .get("APPIMAGE")
        .is_some_and(|value| !value.trim().is_empty());
    let appdir = env
        .get("APPDIR")
        .map(|value| value.trim().trim_end_matches('/'))
        .filter(|value| !value.is_empty());
    if !has_appimage && appdir.is_none() {
        return (Vec::new(), Vec::new());
    }
    let mut remove_keys: Vec<String> = SSH_APPIMAGE_SCRUB_REMOVE_KEYS
        .iter()
        .map(|k| (*k).to_string())
        .collect();
    let mut set_vars = Vec::new();
    if let Some(appdir_prefix) = appdir {
        for key in ["LD_LIBRARY_PATH", "XDG_DATA_DIRS", "PATH"] {
            if let Some(raw) = env.get(key) {
                let mut kept = Vec::new();
                let mut stripped = false;
                for seg in raw.split(':') {
                    if seg.is_empty() {
                        continue;
                    }
                    let norm = seg.trim_end_matches('/');
                    if norm == appdir_prefix
                        || norm
                            .strip_prefix(appdir_prefix)
                            .is_some_and(|rest| rest.starts_with('/'))
                    {
                        stripped = true;
                    } else {
                        kept.push(seg);
                    }
                }
                if stripped {
                    if kept.is_empty() {
                        remove_keys.push(key.to_string());
                    } else {
                        set_vars.push((key.to_string(), kept.join(":")));
                    }
                }
            }
        }
    }
    (remove_keys, set_vars)
}

#[cfg(target_os = "linux")]
fn scrub_linux_appimage_env_for_ssh(cmd: &mut Command) {
    let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    let (remove_keys, set_vars) = compute_ssh_appimage_env_scrub(&env);
    for key in remove_keys {
        cmd.env_remove(key);
    }
    for (key, value) in set_vars {
        cmd.env(key, value);
    }
}

fn apply_windows_no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

impl OpenSshTransport {
    pub fn new(profile: SshConnectionProfile, target_kind: ComputeTargetKind) -> Result<Self, TE> {
        profile.validate()?;
        #[cfg(unix)]
        let control_socket_dir = if profile.control_master.enabled {
            generate_short_control_socket_dir()
        } else {
            None
        };
        Ok(Self {
            profile,
            target_kind,
            ssh_binary: default_ssh_binary(),
            #[cfg(unix)]
            control_socket_dir,
            #[cfg(unix)]
            socket_dir_created: Arc::new(Mutex::new(false)),
        })
    }

    pub fn uses_control_master(&self) -> bool {
        #[cfg(unix)]
        {
            self.profile.control_master.enabled && self.control_socket_dir.is_some()
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    #[cfg(unix)]
    pub fn control_socket_dir(&self) -> Option<&Path> {
        self.control_socket_dir.as_deref()
    }

    pub fn build_base_ssh_args(&self) -> Result<Vec<String>, TE> {
        fn push_opt(args: &mut Vec<String>, val: String) {
            args.push("-o".to_owned());
            args.push(val);
        }

        self.profile.validate()?;
        let mut args = Vec::with_capacity(34);
        for o in [
            "BatchMode=yes",
            "PasswordAuthentication=no",
            "KbdInteractiveAuthentication=no",
            "ChallengeResponseAuthentication=no",
            "PreferredAuthentications=publickey",
            "ForwardAgent=no",
            "ForwardX11=no",
            "ClearAllForwardings=yes",
            "PermitLocalCommand=no",
        ] {
            push_opt(&mut args, o.to_owned());
        }
        push_opt(
            &mut args,
            format!(
                "StrictHostKeyChecking={}",
                self.profile.host_key_policy.as_ssh_option()
            ),
        );
        push_opt(
            &mut args,
            format!("ConnectTimeout={}", self.profile.connect_timeout_secs),
        );
        push_opt(
            &mut args,
            format!(
                "ServerAliveInterval={}",
                self.profile.control_master.server_alive_interval_secs
            ),
        );
        push_opt(
            &mut args,
            format!(
                "ServerAliveCountMax={}",
                self.profile.control_master.server_alive_count_max
            ),
        );
        if let Some(kh) = &self.profile.known_hosts_file {
            push_opt(
                &mut args,
                format!(
                    "UserKnownHostsFile=\"{}\"",
                    check_local_path(kh, "known_hosts_file")?
                ),
            );
        }
        if let SshAuthConfig::IdentityFile {
            identity_file,
            identities_only,
        } = &self.profile.auth
        {
            args.extend([
                "-i".to_owned(),
                check_local_path(identity_file, "identity_file")?,
            ]);
            if *identities_only {
                push_opt(&mut args, "IdentitiesOnly=yes".to_owned());
            }
        }
        if let Some(pj) = self.profile.proxy_jump.as_deref() {
            args.extend(["-J".to_owned(), pj.to_owned()]);
        }
        #[cfg(unix)]
        if self.profile.control_master.enabled {
            if let Some(dir) = &self.control_socket_dir {
                if max_expanded_control_path_len(dir)
                    .is_some_and(|len| len <= MAX_UNIX_SUN_PATH_BYTES)
                {
                    let persist = self.profile.control_master.persist_secs.clamp(60, 1_800);
                    let cp = dir.join("s-%C");
                    let cp_s = cp
                        .to_str()
                        .ok_or_else(|| TE::InvalidConfig("non-UTF-8 socket".to_owned()))?;
                    push_opt(&mut args, "ControlMaster=auto".to_owned());
                    push_opt(&mut args, format!("ControlPath={cp_s}"));
                    push_opt(&mut args, format!("ControlPersist={persist}s"));
                }
            }
        }
        args.extend(["-p".to_owned(), self.profile.port.to_string()]);
        Ok(args)
    }

    pub fn build_exec_argv(
        &self,
        kind: AllowedRemoteCommand,
        argv: &[String],
    ) -> Result<Vec<String>, TE> {
        validate_allowlisted_argv(kind, argv)?;
        let mut args = self.build_base_ssh_args()?;
        let cmd = argv
            .iter()
            .map(|t| shell_single_quote(t))
            .collect::<Vec<_>>()
            .join(" ");
        args.extend(["--".to_owned(), self.target_addr(), cmd]);
        Ok(args)
    }

    fn target_addr(&self) -> String {
        format!("{}@{}", self.profile.user, self.profile.host)
    }

    fn run_ssh_raw(
        &self,
        args: &[String],
        stdin_b: Option<&[u8]>,
        max_out: u64,
        timeout: Duration,
        cancel: &Arc<AtomicBool>,
    ) -> Result<(i32, Vec<u8>, String, u64), TE> {
        if cancel.load(Ordering::Acquire) {
            return Err(TE::Cancelled);
        }
        #[cfg(unix)]
        if self.uses_control_master() {
            if let Some(dir) = &self.control_socket_dir {
                ensure_safe_socket_dir(dir, &self.socket_dir_created)?;
            }
        }
        let started = Instant::now();
        let mut cmd = Command::new(&self.ssh_binary);
        apply_windows_no_window(&mut cmd);
        #[cfg(target_os = "linux")]
        scrub_linux_appimage_env_for_ssh(&mut cmd);
        let mut child = cmd
            .args(args)
            .stdin(if stdin_b.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| TE::Io(e.to_string()))?;

        let child_stdin = child.stdin.take();
        let child_stdout = child.stdout.take();
        let child_stderr = child.stderr.take();
        let out_cap = max_out.saturating_add(1);

        let wait_and_drain: Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), TE> =
            std::thread::scope(|scope| {
                let out_handle = scope.spawn(move || {
                    let mut buf = Vec::new();
                    if let Some(s) = child_stdout {
                        let _ = s.take(out_cap).read_to_end(&mut buf);
                    }
                    buf
                });
                let err_handle = scope.spawn(move || {
                    let mut buf = Vec::new();
                    if let Some(s) = child_stderr {
                        let _ = s.take(MAX_STDIO_BYTES).read_to_end(&mut buf);
                    }
                    buf
                });
                let in_handle = if let (Some(mut s), Some(bytes)) = (child_stdin, stdin_b) {
                    Some(scope.spawn(move || {
                        let _ = s.write_all(bytes);
                        drop(s);
                    }))
                } else {
                    None
                };

                let status_res = loop {
                    if cancel.load(Ordering::Acquire) {
                        let _ = child.kill();
                        let _ = child.wait();
                        break Err(TE::Cancelled);
                    }
                    match child.try_wait() {
                        Ok(Some(st)) => break Ok(st),
                        Ok(None) if started.elapsed() >= timeout => {
                            let _ = child.kill();
                            let _ = child.wait();
                            break Err(TE::Timeout(timeout.as_millis() as u64));
                        }
                        Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                        Err(e) => {
                            let _ = child.kill();
                            let _ = child.wait();
                            break Err(TE::Io(e.to_string()));
                        }
                    }
                };

                if let Some(h) = in_handle {
                    let _ = h.join();
                }
                let out_b = out_handle.join().unwrap_or_default();
                let err_b = err_handle.join().unwrap_or_default();
                status_res.map(|st| (st, out_b, err_b))
            });

        let (st, out_b, err_b) = wait_and_drain?;
        if out_b.len() as u64 > max_out {
            return Err(TE::SizeLimitExceeded {
                actual: out_b.len() as u64,
                limit: max_out,
            });
        }
        let code = st.code().unwrap_or(-1);
        let stderr = String::from_utf8_lossy(&err_b).into_owned();
        if code == 255 && (out_b.is_empty() || looks_like_openssh_transport_error(&stderr)) {
            return Err(TE::Disconnected(stderr));
        }
        Ok((code, out_b, stderr, started.elapsed().as_millis() as u64))
    }
}

impl RemoteTransportExecutor for OpenSshTransport {
    fn target_kind(&self) -> ComputeTargetKind {
        self.target_kind
    }
    fn profile_id(&self) -> &str {
        &self.profile.profile_id
    }

    fn ensure_connected(&self, cancel: &Arc<AtomicBool>) -> Result<(), TE> {
        if cancel.load(Ordering::Acquire) {
            return Err(TE::Cancelled);
        }
        #[cfg(unix)]
        if self.uses_control_master() {
            let t = Duration::from_secs(self.profile.connect_timeout_secs);
            let mut chk = self.build_base_ssh_args()?;
            chk.extend([
                "-O".to_owned(),
                "check".to_owned(),
                "--".to_owned(),
                self.target_addr(),
            ]);
            if self
                .run_ssh_raw(&chk, None, MAX_STDIO_BYTES, t, cancel)
                .is_ok_and(|r| r.0 == 0)
            {
                return Ok(());
            }
            let mut open = self.build_base_ssh_args()?;
            open.extend([
                "-N".to_owned(),
                "-f".to_owned(),
                "--".to_owned(),
                self.target_addr(),
            ]);
            let (code, _, stderr, _) = self.run_ssh_raw(&open, None, MAX_STDIO_BYTES, t, cancel)?;
            if code != 0 {
                return Err(TE::Disconnected(stderr));
            }
        }
        Ok(())
    }

    fn exec_allowlisted(
        &self,
        kind: AllowedRemoteCommand,
        argv: &[String],
        timeout: Duration,
        cancel: &Arc<AtomicBool>,
    ) -> Result<RemoteCommandOutput, TE> {
        let (exit_code, out_b, stderr, duration_ms) = self.run_ssh_raw(
            &self.build_exec_argv(kind, argv)?,
            None,
            MAX_STDIO_BYTES,
            timeout,
            cancel,
        )?;
        Ok(RemoteCommandOutput {
            exit_code,
            stdout: String::from_utf8_lossy(&out_b).into_owned(),
            stderr,
            duration_ms,
            transport_used: self.target_kind,
        })
    }

    fn upload_text_file(
        &self,
        remote_path: &str,
        content: &str,
        mode: u32,
        cancel: &Arc<AtomicBool>,
    ) -> Result<String, TE> {
        validate_abs_posix_path(remote_path, "upload")
            .map_err(|e| TE::SecurityRejected(e.to_string()))?;
        validate_upload_mode(mode)?;
        let tmp = format!("{remote_path}.eostage.tmp");
        let cmd = format!(
            "cat > {} && chmod {:04o} {} && mv -f {} {}",
            shell_single_quote(&tmp),
            mode,
            shell_single_quote(&tmp),
            shell_single_quote(&tmp),
            shell_single_quote(remote_path)
        );
        let mut args = self.build_base_ssh_args()?;
        args.extend(["--".to_owned(), self.target_addr(), cmd]);
        let (code, _, stderr, _) = self.run_ssh_raw(
            &args,
            Some(content.as_bytes()),
            MAX_STDIO_BYTES,
            Duration::from_secs(30),
            cancel,
        )?;
        if code != 0 {
            return Err(TE::CommandFailed {
                exit_code: code,
                stderr,
            });
        }
        Ok(sha256_hex(content.as_bytes()))
    }

    fn pull_artifact(
        &self,
        remote_path: &str,
        local_dest: &Path,
        max_bytes: u64,
        cancel: &Arc<AtomicBool>,
    ) -> Result<PulledArtifactReceipt, TE> {
        validate_abs_posix_path(remote_path, "pull")
            .map_err(|e| TE::SecurityRejected(e.to_string()))?;
        if let Ok(meta) = fs::symlink_metadata(local_dest) {
            if meta.file_type().is_symlink() {
                return Err(TE::SecurityRejected(
                    "local_dest must not be a symlink".to_owned(),
                ));
            }
        }
        let args = self.build_exec_argv(
            AllowedRemoteCommand::ReadBoundedArtifact,
            &["cat".to_owned(), "--".to_owned(), remote_path.to_owned()],
        )?;
        let (code, buf, stderr, _) =
            self.run_ssh_raw(&args, None, max_bytes, Duration::from_secs(60), cancel)?;
        if code != 0 {
            return Err(TE::CommandFailed {
                exit_code: code,
                stderr,
            });
        }
        write_artifact_atomically(local_dest, &buf)?;
        Ok(PulledArtifactReceipt {
            remote_abs_path: remote_path.to_owned(),
            local_dest_path: local_dest.to_path_buf(),
            bytes_written: buf.len() as u64,
            sha256: sha256_hex(&buf),
        })
    }

    fn close(&self) -> Result<(), TE> {
        #[cfg(unix)]
        if self.uses_control_master() {
            if let Ok(mut args) = self.build_base_ssh_args() {
                args.extend([
                    "-O".to_owned(),
                    "exit".to_owned(),
                    "--".to_owned(),
                    self.target_addr(),
                ]);
                let mut exit_cmd = Command::new(&self.ssh_binary);
                apply_windows_no_window(&mut exit_cmd);
                let _ = exit_cmd
                    .args(&args)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            let mut guard = self.socket_dir_created.lock().unwrap();
            if *guard {
                if let Some(dir) = &self.control_socket_dir {
                    let _ = fs::remove_dir(dir);
                }
                *guard = false;
            }
        }
        Ok(())
    }
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedRemoteCall {
    pub kind: AllowedRemoteCommand,
    pub argv: Vec<String>,
}

#[derive(Debug, Default)]
struct MockSshState {
    connect_responses: VecDeque<Result<(), TE>>,
    exec_responses: VecDeque<Result<RemoteCommandOutput, TE>>,
    recorded_calls: Vec<RecordedRemoteCall>,
    uploaded_files: BTreeMap<String, (String, u32)>,
    remote_files: BTreeMap<String, Vec<u8>>,
}

#[derive(Debug)]
pub struct MockSshTransport {
    profile_id: String,
    target_kind: ComputeTargetKind,
    state: Mutex<MockSshState>,
}

impl MockSshTransport {
    pub fn new(profile_id: impl Into<String>, target_kind: ComputeTargetKind) -> Self {
        Self {
            profile_id: profile_id.into(),
            target_kind,
            state: Mutex::new(MockSshState::default()),
        }
    }
    pub fn push_connect_result(&self, res: Result<(), TE>) {
        self.state.lock().unwrap().connect_responses.push_back(res);
    }
    pub fn push_exec_result(&self, res: Result<RemoteCommandOutput, TE>) {
        self.state.lock().unwrap().exec_responses.push_back(res);
    }
    pub fn push_exec_stdout(&self, stdout: impl Into<String>) {
        self.push_exec_result(Ok(RemoteCommandOutput {
            exit_code: 0,
            stdout: stdout.into(),
            stderr: String::new(),
            duration_ms: 5,
            transport_used: self.target_kind,
        }));
    }
    pub fn seed_remote_file(&self, path: impl Into<String>, bytes: Vec<u8>) {
        self.state
            .lock()
            .unwrap()
            .remote_files
            .insert(path.into(), bytes);
    }
    pub fn recorded_calls(&self) -> Vec<RecordedRemoteCall> {
        self.state.lock().unwrap().recorded_calls.clone()
    }
    pub fn uploaded_files(&self) -> BTreeMap<String, (String, u32)> {
        self.state.lock().unwrap().uploaded_files.clone()
    }
}

impl RemoteTransportExecutor for MockSshTransport {
    fn target_kind(&self) -> ComputeTargetKind {
        self.target_kind
    }
    fn profile_id(&self) -> &str {
        &self.profile_id
    }
    fn ensure_connected(&self, cancel: &Arc<AtomicBool>) -> Result<(), TE> {
        if cancel.load(Ordering::Acquire) {
            return Err(TE::Cancelled);
        }
        self.state
            .lock()
            .unwrap()
            .connect_responses
            .pop_front()
            .unwrap_or(Ok(()))
    }
    fn exec_allowlisted(
        &self,
        kind: AllowedRemoteCommand,
        argv: &[String],
        _t: Duration,
        cancel: &Arc<AtomicBool>,
    ) -> Result<RemoteCommandOutput, TE> {
        if cancel.load(Ordering::Acquire) {
            return Err(TE::Cancelled);
        }
        validate_allowlisted_argv(kind, argv)?;
        let mut st = self.state.lock().unwrap();
        st.recorded_calls.push(RecordedRemoteCall {
            kind,
            argv: argv.to_vec(),
        });
        st.exec_responses
            .pop_front()
            .unwrap_or_else(|| Err(TE::Io(format!("no mock for {kind:?}"))))
    }
    fn upload_text_file(
        &self,
        path: &str,
        content: &str,
        mode: u32,
        cancel: &Arc<AtomicBool>,
    ) -> Result<String, TE> {
        if cancel.load(Ordering::Acquire) {
            return Err(TE::Cancelled);
        }
        validate_abs_posix_path(path, "upload").map_err(|e| TE::SecurityRejected(e.to_string()))?;
        validate_upload_mode(mode)?;
        self.state
            .lock()
            .unwrap()
            .uploaded_files
            .insert(path.to_owned(), (content.to_owned(), mode));
        Ok(sha256_hex(content.as_bytes()))
    }
    fn pull_artifact(
        &self,
        path: &str,
        dest: &Path,
        max_bytes: u64,
        cancel: &Arc<AtomicBool>,
    ) -> Result<PulledArtifactReceipt, TE> {
        if cancel.load(Ordering::Acquire) {
            return Err(TE::Cancelled);
        }
        validate_abs_posix_path(path, "pull").map_err(|e| TE::SecurityRejected(e.to_string()))?;
        let data = self
            .state
            .lock()
            .unwrap()
            .remote_files
            .get(path)
            .cloned()
            .ok_or_else(|| TE::CommandFailed {
                exit_code: 1,
                stderr: format!("missing {path}"),
            })?;
        if data.len() as u64 > max_bytes {
            return Err(TE::SizeLimitExceeded {
                actual: data.len() as u64,
                limit: max_bytes,
            });
        }
        write_artifact_atomically(dest, &data)?;
        Ok(PulledArtifactReceipt {
            remote_abs_path: path.to_owned(),
            local_dest_path: dest.to_path_buf(),
            bytes_written: data.len() as u64,
            sha256: sha256_hex(&data),
        })
    }
    fn close(&self) -> Result<(), TE> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn platform_known_hosts() -> PathBuf {
        #[cfg(unix)]
        {
            PathBuf::from("/etc/ssh/ssh_known_hosts")
        }
        #[cfg(windows)]
        {
            PathBuf::from(r"C:\ProgramData\ssh\ssh_known_hosts")
        }
    }

    fn profile() -> SshConnectionProfile {
        SshConnectionProfile {
            profile_id: "hpc-01".to_owned(),
            display_name: "Earth HPC".to_owned(),
            host: "login01.earth-hpc.example.edu".to_owned(),
            port: 2222,
            user: "insar_user".to_owned(),
            auth: SshAuthConfig::SshAgent,
            host_key_policy: SshHostKeyPolicy::StrictYes,
            known_hosts_file: Some(platform_known_hosts()),
            control_master: ControlMasterConfig::default(),
            connect_timeout_secs: 15,
            proxy_jump: Some("jump@bastion.example.edu:22".to_owned()),
        }
    }

    #[test]
    fn hardened_ssh_argv_and_security_rejections() {
        let t = OpenSshTransport::new(profile(), ComputeTargetKind::SlurmHpc).unwrap();
        let argv = t
            .build_exec_argv(
                AllowedRemoteCommand::SlurmSqueue,
                &["squeue".to_owned(), "--noheader".to_owned()],
            )
            .unwrap();
        let kh_expected = format!(
            "UserKnownHostsFile=\"{}\"",
            platform_known_hosts().to_str().unwrap()
        );
        for f in [
            "BatchMode=yes",
            "PasswordAuthentication=no",
            "KbdInteractiveAuthentication=no",
            "PreferredAuthentications=publickey",
            "ForwardAgent=no",
            "PermitLocalCommand=no",
            "StrictHostKeyChecking=yes",
            kh_expected.as_str(),
        ] {
            assert!(argv.iter().any(|a| a == f), "missing {f}");
        }
        #[cfg(unix)]
        {
            assert!(argv.iter().any(|a| a == "ControlMaster=auto"));
            let dir = t.control_socket_dir().expect("short unix socket dir");
            let expanded = max_expanded_control_path_len(dir).unwrap();
            assert!(
                expanded <= 104,
                "ControlPath expanded len {expanded} exceeds macOS 104-byte sun_path limit"
            );
        }
        #[cfg(not(unix))]
        assert!(!argv.iter().any(|a| a.starts_with("ControlMaster=")));

        assert!(serde_json::from_str::<SshHostKeyPolicy>("\"no\"").is_err());
        assert!(
            serde_json::from_str::<SshAuthConfig>(r#"{"mode":"password","password":"x"}"#).is_err()
        );

        // P1-1: Reject /dev/null, non-canonical variants, quotes, %, and Windows NUL.
        #[cfg(unix)]
        for bad_kh in [
            "/dev/null",
            "/dev/./null",
            "/dev//null",
            "/tmp/has\"quote",
            "/tmp/%h_known_hosts",
        ] {
            let mut kh = profile();
            kh.known_hosts_file = Some(PathBuf::from(bad_kh));
            assert!(
                matches!(kh.validate(), Err(TE::SecurityRejected(_))),
                "expected rejection for {bad_kh}"
            );
        }
        #[cfg(windows)]
        for bad_kh in [
            r"C:\NUL",
            r"C:/nul",
            r"C:\dir\nul.txt",
            r"C:\a%h\kh",
            r"\\.\NUL",
            r"\\?\C:\known_hosts",
        ] {
            let mut kh = profile();
            kh.known_hosts_file = Some(PathBuf::from(bad_kh));
            assert!(
                matches!(kh.validate(), Err(TE::SecurityRejected(_))),
                "expected rejection for {bad_kh}"
            );
        }
        // Cross-platform check for Windows device/verbatim prefixes and NUL stem detection.
        for bad_win in [r"\\.\NUL", r"\\?\C:\known_hosts"] {
            assert!(matches!(
                check_local_path(Path::new(bad_win), "known_hosts_file"),
                Err(TE::SecurityRejected(_))
            ));
        }
        assert!(is_null_device_path(Path::new(r"\\.\NUL"), r"\\.\NUL"));

        for bad in [
            "bastion.example.edu;id",
            "-oProxyCommand=evil",
            "127.0.0.1",
            "user@localhost:22",
        ] {
            let mut p = profile();
            p.proxy_jump = Some(bad.to_owned());
            assert!(matches!(p.validate(), Err(TE::SecurityRejected(_))));
        }

        // P0-4: Strict allowlist validation for python3 -c, mkdir/cat/sha256sum paths, and upload mode.
        assert!(matches!(
            validate_allowlisted_argv(
                AllowedRemoteCommand::SlurmSbatch,
                &["bash".to_owned(), "-c".to_owned(), "id".to_owned()]
            ),
            Err(TE::CommandNotAllowed(_))
        ));
        assert!(matches!(
            validate_allowlisted_argv(
                AllowedRemoteCommand::PreflightProbe,
                &[
                    "python3".to_owned(),
                    "-c".to_owned(),
                    "import os; os.system('id')".to_owned()
                ]
            ),
            Err(TE::CommandNotAllowed(_))
        ));
        assert!(validate_allowlisted_argv(
            AllowedRemoteCommand::PreflightProbe,
            &["python3".to_owned(), "--version".to_owned()]
        )
        .is_ok());
        assert!(validate_allowlisted_argv(
            AllowedRemoteCommand::PreflightProbe,
            &[
                "python3".to_owned(),
                "-c".to_owned(),
                PYTHON_PKG_VERSION_PROBE_SCRIPT.to_owned(),
                "whirlwind".to_owned()
            ]
        )
        .is_ok());
        assert!(matches!(
            validate_allowlisted_argv(
                AllowedRemoteCommand::PreflightProbe,
                &[
                    "python3".to_owned(),
                    "-c".to_owned(),
                    PYTHON_PKG_VERSION_PROBE_SCRIPT.to_owned(),
                    "os".to_owned()
                ]
            ),
            Err(TE::CommandNotAllowed(_))
        ));
        assert!(validate_allowlisted_argv(
            AllowedRemoteCommand::PreflightProbe,
            &["dolphin".to_owned(), "--version".to_owned()]
        )
        .is_ok());
        assert!(matches!(
            validate_allowlisted_argv(
                AllowedRemoteCommand::ReadBoundedArtifact,
                &["cat".to_owned(), "/etc/passwd".to_owned()]
            ),
            Err(TE::CommandNotAllowed(_))
        ));
        assert!(matches!(
            validate_allowlisted_argv(
                AllowedRemoteCommand::PrepareZoneWRunDir,
                &[
                    "mkdir".to_owned(),
                    "-p".to_owned(),
                    "--".to_owned(),
                    "relative/dir".to_owned()
                ]
            ),
            Err(TE::SecurityRejected(_))
        ));
        for bad_mode in [0o666, 0o622, 0o722, 0o733, 0o000, 0o4755] {
            assert!(
                matches!(validate_upload_mode(bad_mode), Err(TE::SecurityRejected(_))),
                "expected upload mode {bad_mode:#o} rejection"
            );
        }
        for good_mode in [0o400, 0o600, 0o644, 0o700, 0o755] {
            assert!(validate_upload_mode(good_mode).is_ok());
        }
        let mock = MockSshTransport::new("hpc-01", ComputeTargetKind::SlurmHpc);
        let cancel = Arc::new(AtomicBool::new(false));
        assert!(matches!(
            mock.upload_text_file("/scratch/job.sbatch", "x", 0o666, &cancel),
            Err(TE::SecurityRejected(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn p0_1_run_ssh_raw_drains_large_stdout_without_deadlock_and_p0_2_fails_closed_on_existing_dir()
    {
        // P0-1: Spawn a real subprocess writing 192 KiB (> OS pipe buffer) to stdout.
        let mut p = profile();
        p.control_master.enabled = false;
        let mut t = OpenSshTransport::new(p, ComputeTargetKind::SlurmHpc).unwrap();
        t.ssh_binary = PathBuf::from("/bin/sh");
        let cancel = Arc::new(AtomicBool::new(false));
        let args = vec![
            "-c".to_owned(),
            "dd if=/dev/zero bs=1024 count=192 2>/dev/null".to_owned(),
        ];
        let (code, out, _err, _ms) = t
            .run_ssh_raw(&args, None, 256 * 1024, Duration::from_secs(5), &cancel)
            .expect("must drain 192 KiB without pipe deadlock");
        assert_eq!(code, 0);
        assert_eq!(out.len(), 192 * 1024);

        // P0-2 & R2-P2-1: ensure_safe_socket_dir fails closed on pre-existing directory
        // and serializes creation via Mutex<bool>.
        let pre = PathBuf::from(format!("/tmp/eo-preexist-{}", std::process::id()));
        let _ = fs::remove_dir_all(&pre);
        fs::create_dir(&pre).unwrap();
        let created = Mutex::new(false);
        assert!(ensure_safe_socket_dir(&pre, &created).is_err());
        let _ = fs::remove_dir_all(&pre);
    }

    #[cfg(unix)]
    #[test]
    fn p1_4_pull_artifact_rejects_preexisting_destination_symlink() {
        let dir = std::env::temp_dir().join(format!("eostage_pull_sym_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("victim.txt");
        fs::write(&target, b"original").unwrap();
        let link = dir.join("dest.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let mock = MockSshTransport::new("hpc-01", ComputeTargetKind::SlurmHpc);
        mock.seed_remote_file("/scratch/qc/report.txt", b"overwritten".to_vec());
        let cancel = Arc::new(AtomicBool::new(false));
        assert!(matches!(
            mock.pull_artifact("/scratch/qc/report.txt", &link, 1024, &cancel),
            Err(TE::SecurityRejected(_))
        ));
        assert_eq!(fs::read(&target).unwrap(), b"original");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn r1_p1_1_multi_look_probe_rejects_untrusted_temp_dirs() {
        assert!(validate_allowlisted_argv(
            AllowedRemoteCommand::PreflightProbe,
            &["/opt/gamma/ISP/bin/multi_look".to_owned()]
        )
        .is_ok());
        for bad in [
            "/tmp/multi_look",
            "/tmp/payload/bin/multi_look",
            "/var/tmp/multi_look",
            "/dev/shm/x/multi_look",
        ] {
            assert!(
                matches!(
                    validate_allowlisted_argv(
                        AllowedRemoteCommand::PreflightProbe,
                        &[bad.to_owned()]
                    ),
                    Err(TE::SecurityRejected(_))
                ),
                "expected SecurityRejected for {bad}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn r1_p0_2_run_ssh_raw_distinguishes_remote_exit_255_with_stdout_from_ssh_disconnect() {
        let mut p = profile();
        p.control_master.enabled = false;
        let mut t = OpenSshTransport::new(p, ComputeTargetKind::SlurmHpc).unwrap();
        t.ssh_binary = PathBuf::from("/bin/sh");
        let cancel = Arc::new(AtomicBool::new(false));

        // Remote GAMMA multi_look printing usage to stdout then exiting -1 (255) must pass through.
        let ok_args = vec![
            "-c".to_owned(),
            "printf '*** multi_look (GAMMA Remote Sensing) usage: multi_look ***\n'; exit 255"
                .to_owned(),
        ];
        let (code, out, _err, _ms) = t
            .run_ssh_raw(&ok_args, None, 4096, Duration::from_secs(5), &cancel)
            .expect("remote exit 255 with stdout and clean stderr must not be Disconnected");
        assert_eq!(code, 255);
        assert!(String::from_utf8_lossy(&out).contains("multi_look"));

        // OpenSSH transport error on stderr with exit 255 must still fail as Disconnected.
        let err_args = vec![
            "-c".to_owned(),
            "printf 'ssh: connect to host x: Connection refused\n' >&2; exit 255".to_owned(),
        ];
        assert!(matches!(
            t.run_ssh_raw(&err_args, None, 4096, Duration::from_secs(5), &cancel),
            Err(TE::Disconnected(_))
        ));
    }

    #[test]
    fn resolve_windows_ssh_binary_prefers_path_then_system32_openssh_then_fallback() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "eostage-win-ssh-resolve-{}-{nonce}",
            std::process::id()
        ));
        let path_dir = root.join("custom_bin");
        let windir = root.join("Windows");
        let openssh_dir = windir.join("System32").join("OpenSSH");
        fs::create_dir_all(&path_dir).unwrap();
        fs::create_dir_all(&openssh_dir).unwrap();

        // 1. Bare fallback when neither PATH nor System32\OpenSSH contains ssh.exe
        assert_eq!(
            resolve_windows_ssh_binary(Some(path_dir.as_os_str()), Some(windir.as_os_str())),
            PathBuf::from("ssh.exe")
        );

        // 2. Falls back to %WINDIR%\System32\OpenSSH\ssh.exe when present
        let sys_ssh = openssh_dir.join("ssh.exe");
        fs::write(&sys_ssh, b"MZ-openssh").unwrap();
        assert_eq!(
            resolve_windows_ssh_binary(Some(path_dir.as_os_str()), Some(windir.as_os_str())),
            sys_ssh
        );

        // 3. Prefers ssh.exe on PATH when present
        let path_ssh = path_dir.join("ssh.exe");
        fs::write(&path_ssh, b"MZ-path-ssh").unwrap();
        assert_eq!(
            resolve_windows_ssh_binary(Some(path_dir.as_os_str()), Some(windir.as_os_str())),
            path_ssh
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ssh_appimage_scrub_strips_ld_library_path_and_path_without_touching_clean_host() {
        let mut clean = std::collections::BTreeMap::new();
        clean.insert("PATH".to_string(), "/usr/local/bin:/usr/bin".to_string());
        let (rem_clean, set_clean) = compute_ssh_appimage_env_scrub(&clean);
        assert!(rem_clean.is_empty());
        assert!(set_clean.is_empty());

        let mut env = std::collections::BTreeMap::new();
        env.insert("APPIMAGE".to_string(), "/opt/EOStage.AppImage".to_string());
        env.insert("APPDIR".to_string(), "/tmp/.mount_EOStagSSH".to_string());
        env.insert(
            "LD_LIBRARY_PATH".to_string(),
            "/tmp/.mount_EOStagSSH/usr/lib:/opt/host/lib".to_string(),
        );
        env.insert(
            "PATH".to_string(),
            "/tmp/.mount_EOStagSSH/usr/bin:/usr/bin".to_string(),
        );
        let (rem, set) = compute_ssh_appimage_env_scrub(&env);
        assert!(rem.iter().any(|k| k == "GTK_PATH"));
        assert!(rem.iter().any(|k| k == "PYTHONPATH"));
        assert_eq!(
            set,
            vec![
                ("LD_LIBRARY_PATH".to_string(), "/opt/host/lib".to_string()),
                ("PATH".to_string(), "/usr/bin".to_string()),
            ]
        );
    }
}
