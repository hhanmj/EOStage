//! Dockerless WSL2 local transport (`Wsl2LocalTransport`) implementing
//! `RemoteTransportExecutor`, plus a deterministic cross-platform
//! `MockWsl2Transport` test double.
//!
//! - On Windows (`#[cfg(target_os = "windows")]`), spawns
//!   `%SystemRoot%\System32\wsl.exe` directly via argv with `WSL_UTF8=1`,
//!   `CREATE_NO_WINDOW`, and defensive UTF-16LE/UTF-8 decoding.
//! - On macOS/Linux (`#[cfg(not(target_os = "windows"))]`), compiles cleanly
//!   with zero warnings and fails closed with `WSL2_REQUIRES_WINDOWS_HOST`.

use std::collections::{BTreeMap, VecDeque};
#[cfg(any(target_os = "windows", test))]
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
#[cfg(any(target_os = "windows", test))]
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::compute_target::{
    is_valid_ssh_username, validate_abs_posix_path, ComputeTargetKind, LocalWsl2Target,
};
use crate::remote_transport::{
    sha256_hex, validate_allowlisted_argv, validate_upload_mode, AllowedRemoteCommand,
    PulledArtifactReceipt, RecordedRemoteCall, RemoteCommandOutput, RemoteTransportExecutor,
    TransportError,
};
#[cfg(target_os = "windows")]
use crate::wsl2_target::parse_wsl_status;
use crate::wsl2_target::{
    decode_wsl_output, evaluate_wsl2_preflight_raw, is_drvfs_path, validate_ext4_dir_path,
    validate_wsl2_distro_name, Wsl2PreflightRaw, Wsl2PreflightReport, DEFAULT_WSL2_USER,
    DEFAULT_WSL2_WORK_ROOT_POSIX, WSL2_REQUIRES_WINDOWS_HOST_CODE,
};

use TransportError as TE;

#[cfg(target_os = "windows")]
const MAX_WSL_STDIO_BYTES: u64 = 256 * 1024;
#[cfg(target_os = "windows")]
const WSL_PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(10);

static WSL_ARTIFACT_TMP_NONCE: AtomicU64 = AtomicU64::new(1);

#[cfg(not(target_os = "windows"))]
const WSL2_NON_WINDOWS_BLOCKER: &str = "WSL2_REQUIRES_WINDOWS_HOST: LocalWSL2 is only supported on Windows 10/11 hosts. Use LocalHost (Linux) or RemoteSsh/SlurmHpc instead.";

/// Pure-stdlib Python 3 helper executed inside WSL2 (`--exec /usr/bin/env python3 -I -s -c`)
/// to read a single regular file artifact strictly beneath `work_root_posix`:
/// - Rejects any symlink anywhere in `work_root_posix` (`os.path.realpath` + `O_NOFOLLOW` walk)
/// - Rejects any symlink in intermediate directories or the target leaf (`O_DIRECTORY | O_NOFOLLOW`
///   via `dir_fd` per path component, plus `O_NONBLOCK` so FIFOs/devices never hang)
/// - Verifies `S_ISREG` and enforces `max_bytes` before and during streaming reads
pub const WSL2_SAFE_PULL_PY_SCRIPT: &str = r#"import errno,os,stat,sys
root_arg,rel_arg,max_b=sys.argv[1],sys.argv[2],int(sys.argv[3])
if not root_arg.startswith("/") or "\0" in root_arg or "\0" in rel_arg or max_b<0:
 sys.exit(2)
root_parts=[p for p in root_arg.split("/") if p]
if not root_parts or root_parts[0] in ("mnt","etc","proc","sys","dev","root","tmp","zone_w","zone_r") or root_parts[:2]==["var","tmp"]:
 sys.stderr.write("WSL2 pull rejected: disallowed work_root_posix\n")
 sys.exit(2)
if os.path.realpath(root_arg)!="/"+"/".join(root_parts):
 sys.stderr.write("WSL2 pull rejected: work_root_posix resolves through symlink\n")
 sys.exit(3)
rel_parts=[p for p in rel_arg.split("/") if p]
if not rel_parts or any(p in (".","..") for p in rel_parts):
 sys.exit(2)
o_dir=getattr(os,"O_DIRECTORY",0)
o_nf=os.O_NOFOLLOW
o_clo=getattr(os,"O_CLOEXEC",0)
o_nb=getattr(os,"O_NONBLOCK",0)
dir_fd=os.open("/",os.O_RDONLY|o_dir|o_clo)
try:
 for seg in root_parts:
  nxt=os.open(seg,os.O_RDONLY|o_dir|o_nf|o_clo,dir_fd=dir_fd)
  os.close(dir_fd)
  dir_fd=nxt
 for seg in rel_parts[:-1]:
  nxt=os.open(seg,os.O_RDONLY|o_dir|o_nf|o_clo,dir_fd=dir_fd)
  os.close(dir_fd)
  dir_fd=nxt
 leaf_fd=os.open(rel_parts[-1],os.O_RDONLY|o_nf|o_clo|o_nb,dir_fd=dir_fd)
except OSError as exc:
 if exc.errno==errno.ELOOP:
  sys.stderr.write("WSL2 pull rejected: symlink encountered (ELOOP)\n")
  sys.exit(3)
 if exc.errno==errno.ENOTDIR:
  sys.stderr.write("WSL2 pull rejected: non-directory ancestor\n")
  sys.exit(4)
 sys.stderr.write(f"WSL2 pull failed: {exc}\n")
 sys.exit(1)
finally:
 os.close(dir_fd)
try:
 st=os.fstat(leaf_fd)
 if not stat.S_ISREG(st.st_mode):
  sys.stderr.write("WSL2 pull rejected: target is not a regular file\n")
  sys.exit(4)
 if st.st_size>max_b:
  sys.stderr.write("WSL2 pull rejected: file exceeds max_bytes\n")
  sys.exit(5)
 out=sys.stdout.buffer
 total=0
 while True:
  chunk=os.read(leaf_fd,min(65536,max_b-total+1))
  if not chunk:
   break
  total+=len(chunk)
  if total>max_b:
   sys.stderr.write("WSL2 pull rejected: stream exceeded max_bytes\n")
   sys.exit(5)
  out.write(chunk)
 out.flush()
finally:
 os.close(leaf_fd)
"#;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wsl2TransportConfig {
    pub profile_id: String,
    pub distro_name: String,
    pub linux_user: String,
    pub work_root_posix: String,
}

impl Wsl2TransportConfig {
    pub fn from_target(target: &LocalWsl2Target) -> Result<Self, TE> {
        target
            .validate()
            .map_err(|e| TE::InvalidConfig(e.to_string()))?;
        let cfg = Self {
            profile_id: target.id.clone(),
            distro_name: target.distro_name.clone(),
            linux_user: DEFAULT_WSL2_USER.to_owned(),
            work_root_posix: target.work_root_posix.clone(),
        };
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<(), TE> {
        if self.profile_id.is_empty()
            || self.profile_id.len() > 64
            || self.profile_id.starts_with('-')
            || !self
                .profile_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':'))
        {
            return Err(TE::InvalidConfig(format!(
                "invalid WSL2 profile_id '{}'",
                self.profile_id
            )));
        }
        validate_wsl2_distro_name(&self.distro_name)
            .map_err(|e| TE::SecurityRejected(e.to_string()))?;
        if !is_valid_ssh_username(&self.linux_user) {
            return Err(TE::SecurityRejected(format!(
                "invalid WSL2 linux_user '{}'",
                self.linux_user
            )));
        }
        validate_ext4_dir_path(&self.work_root_posix, "work_root_posix")
            .map_err(|e| TE::SecurityRejected(e.to_string()))?;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wsl2RuntimeCapabilities {
    pub target_id: String,
    pub available: bool,
    pub supports_gpu: bool,
    pub supports_dockerless_linux: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocker: Option<String>,
}

/// Resolves `%SystemRoot%\System32\wsl.exe` explicitly, rejecting relative or
/// non-system locations so untrusted `PATH` entries can never hijack `wsl.exe`.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn resolve_system_wsl_binary(system_root: Option<&OsStr>) -> Result<PathBuf, TE> {
    let raw_root = system_root
        .filter(|v| !v.is_empty())
        .ok_or_else(|| TE::Disconnected("SystemRoot environment variable is not set".to_owned()))?;
    let root_str = raw_root
        .to_str()
        .ok_or_else(|| TE::SecurityRejected("SystemRoot is not valid UTF-8".to_owned()))?;
    if root_str.contains('\0')
        || root_str.chars().any(char::is_control)
        || root_str.contains("..")
        || root_str.starts_with(r"\\")
        || root_str.starts_with("//")
    {
        return Err(TE::SecurityRejected(
            "SystemRoot contains unsafe characters, UNC prefix, or traversal".to_owned(),
        ));
    }
    let root_path = PathBuf::from(root_str);
    if !root_path.is_absolute() {
        return Err(TE::SecurityRejected(
            "SystemRoot must be an absolute path".to_owned(),
        ));
    }
    let candidate = root_path.join("System32").join("wsl.exe");
    if !candidate.is_file() {
        return Err(TE::Disconnected(format!(
            "WSL2_NOT_ENABLED: system wsl.exe not found at {}",
            candidate.display()
        )));
    }
    Ok(candidate)
}

fn write_artifact_atomically(local_dest: &Path, data: &[u8]) -> Result<(), TE> {
    if let Ok(meta) = fs::symlink_metadata(local_dest) {
        if meta.file_type().is_symlink() {
            return Err(TE::SecurityRejected(
                "local_dest must not be a symlink".to_owned(),
            ));
        }
    }
    if let Some(parent) = local_dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| TE::Io(e.to_string()))?;
        }
    }
    let nonce = WSL_ARTIFACT_TMP_NONCE.fetch_add(1, Ordering::Relaxed);
    let name = local_dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("artifact");
    let tmp = local_dest.with_file_name(format!(
        ".{name}.eostage-wsl.{}.{nonce}",
        std::process::id()
    ));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp).map_err(|e| TE::Io(e.to_string()))?;
    if let Err(err) = file.write_all(data).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(TE::Io(err.to_string()));
    }
    drop(file);
    if let Ok(meta) = fs::symlink_metadata(local_dest) {
        if meta.file_type().is_symlink() {
            let _ = fs::remove_file(&tmp);
            return Err(TE::SecurityRejected(
                "local_dest became a symlink before rename".to_owned(),
            ));
        }
    }
    if let Err(err) = fs::rename(&tmp, local_dest) {
        let _ = fs::remove_file(&tmp);
        return Err(TE::Io(err.to_string()));
    }
    Ok(())
}

fn validate_wsl2_work_root_path(
    remote_path: &str,
    work_root_posix: &str,
    label: &str,
) -> Result<(), TE> {
    validate_abs_posix_path(remote_path, label).map_err(|e| TE::SecurityRejected(e.to_string()))?;
    if is_drvfs_path(remote_path) {
        return Err(TE::SecurityRejected(format!(
            "WSL2 {label} refuses accessing DrvFS /mnt path '{remote_path}' (Zone-R protection)"
        )));
    }
    if !posix_path_under_root(remote_path, work_root_posix) {
        return Err(TE::SecurityRejected(format!(
            "WSL2 {label} path '{remote_path}' is outside work_root_posix '{work_root_posix}'"
        )));
    }
    Ok(())
}

fn validate_wsl2_upload_path(
    remote_path: &str,
    work_root_posix: &str,
    mode: u32,
) -> Result<(), TE> {
    validate_wsl2_work_root_path(remote_path, work_root_posix, "upload_text_file")?;
    validate_upload_mode(mode)
}

fn posix_path_under_root(path: &str, root: &str) -> bool {
    let norm_root = root.trim_end_matches('/');
    !norm_root.is_empty()
        && (path == norm_root
            || path
                .strip_prefix(norm_root)
                .is_some_and(|rest| rest.starts_with('/')))
}

#[derive(Debug, Clone)]
pub struct Wsl2LocalTransport {
    config: Wsl2TransportConfig,
}

impl Wsl2LocalTransport {
    pub fn new(config: Wsl2TransportConfig) -> Result<Self, TE> {
        config.validate()?;
        Ok(Self { config })
    }

    pub fn from_target(target: &LocalWsl2Target) -> Result<Self, TE> {
        Self::new(Wsl2TransportConfig::from_target(target)?)
    }

    pub fn config(&self) -> &Wsl2TransportConfig {
        &self.config
    }

    /// Returns static host-platform WSL2 runtime capability information without
    /// spawning subprocesses or panicking on non-Windows platforms.
    pub fn host_capabilities(&self) -> Wsl2RuntimeCapabilities {
        #[cfg(target_os = "windows")]
        {
            Wsl2RuntimeCapabilities {
                target_id: self.config.profile_id.clone(),
                available: true,
                supports_gpu: false,
                supports_dockerless_linux: true,
                blocker: None,
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            Wsl2RuntimeCapabilities {
                target_id: self.config.profile_id.clone(),
                available: false,
                supports_gpu: false,
                supports_dockerless_linux: false,
                blocker: Some(WSL2_NON_WINDOWS_BLOCKER.to_owned()),
            }
        }
    }

    /// Builds direct-argv `wsl.exe` arguments (`-d <distro> -u <user> --exec ...`)
    /// bypassing the Linux login shell completely.
    pub fn build_wsl_exec_argv(
        &self,
        kind: AllowedRemoteCommand,
        argv: &[String],
    ) -> Result<Vec<String>, TE> {
        self.config.validate()?;
        validate_allowlisted_argv(kind, argv)?;
        let mut out = Vec::with_capacity(argv.len() + 5);
        out.extend([
            "-d".to_owned(),
            self.config.distro_name.clone(),
            "-u".to_owned(),
            self.config.linux_user.clone(),
            "--exec".to_owned(),
        ]);
        out.extend(argv.iter().cloned());
        Ok(out)
    }

    /// Builds direct-argv `wsl.exe` arguments for atomic text file upload via
    /// positional shell parameters (`$1`, `$2`, `$3`) — zero string interpolation.
    pub fn build_wsl_upload_argv(&self, remote_path: &str, mode: u32) -> Result<Vec<String>, TE> {
        self.config.validate()?;
        validate_wsl2_upload_path(remote_path, &self.config.work_root_posix, mode)?;
        let tmp = format!("{remote_path}.eostage.tmp");
        Ok(vec![
            "-d".to_owned(),
            self.config.distro_name.clone(),
            "-u".to_owned(),
            self.config.linux_user.clone(),
            "--exec".to_owned(),
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "set -e; cat > \"$1\" && chmod \"$2\" \"$1\" && mv -f \"$1\" \"$3\"".to_owned(),
            "eostage-wsl-upload".to_owned(),
            tmp,
            format!("{mode:04o}"),
            remote_path.to_owned(),
        ])
    }

    /// Builds direct-argv `wsl.exe` arguments for symlink-proof artifact reads
    /// strictly confined under `self.config.work_root_posix`. Executes
    /// `/usr/bin/env python3 -I -s -c <WSL2_SAFE_PULL_PY_SCRIPT> <work_root> <rel_path> <max_bytes>`
    /// using per-component `O_NOFOLLOW | O_DIRECTORY` traversal via `dir_fd` so
    /// no symlink in `work_root_posix`, intermediate directories, or the target
    /// leaf can escape to `/mnt/...` or host/user files.
    pub fn build_wsl_pull_argv(
        &self,
        remote_path: &str,
        max_bytes: u64,
    ) -> Result<Vec<String>, TE> {
        self.config.validate()?;
        validate_wsl2_work_root_path(remote_path, &self.config.work_root_posix, "pull_artifact")?;
        let norm_root = self.config.work_root_posix.trim_end_matches('/');
        let rel = remote_path
            .strip_prefix(norm_root)
            .and_then(|s| s.strip_prefix('/'))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                TE::SecurityRejected(format!(
                    "WSL2 pull_artifact target '{remote_path}' must be a file beneath work_root_posix '{norm_root}'"
                ))
            })?;
        Ok(vec![
            "-d".to_owned(),
            self.config.distro_name.clone(),
            "-u".to_owned(),
            self.config.linux_user.clone(),
            "--exec".to_owned(),
            "/usr/bin/env".to_owned(),
            "python3".to_owned(),
            "-I".to_owned(),
            "-s".to_owned(),
            "-c".to_owned(),
            WSL2_SAFE_PULL_PY_SCRIPT.to_owned(),
            norm_root.to_owned(),
            rel.to_owned(),
            max_bytes.to_string(),
        ])
    }

    /// Runs WSL2 host & distro preflight. On non-Windows hosts, returns a
    /// structured fail-closed `Wsl2PreflightReport` with
    /// `WSL2_REQUIRES_WINDOWS_HOST` without panicking.
    pub fn preflight(&self, cancel: &Arc<AtomicBool>) -> Result<Wsl2PreflightReport, TE> {
        if cancel.load(Ordering::Acquire) {
            return Err(TE::Cancelled);
        }
        #[cfg(target_os = "windows")]
        {
            let (status_exit, status_bytes, status_err, _) = self.run_wsl_raw(
                &["--status".to_owned()],
                None,
                MAX_WSL_STDIO_BYTES,
                WSL_PREFLIGHT_TIMEOUT,
                cancel,
            )?;
            let status_text = format!(
                "{}\n{}",
                decode_wsl_output(&status_bytes),
                decode_wsl_output(&status_err)
            );
            // Modern packaged Microsoft Store WSL2 omits the kernel line from
            // `wsl --status` and emits it in `wsl --version` instead.
            let (version_exit, version_output) =
                if status_exit == 0 && parse_wsl_status(&status_text).kernel_semver.is_none() {
                    let (ver_exit, ver_bytes, ver_err, _) = self.run_wsl_raw(
                        &["--version".to_owned()],
                        None,
                        MAX_WSL_STDIO_BYTES,
                        WSL_PREFLIGHT_TIMEOUT,
                        cancel,
                    )?;
                    let ver_text = format!(
                        "{}\n{}",
                        decode_wsl_output(&ver_bytes),
                        decode_wsl_output(&ver_err)
                    );
                    (Some(ver_exit), Some(ver_text))
                } else {
                    (None, None)
                };
            let (list_exit, list_bytes, list_err, _) = self.run_wsl_raw(
                &["--list".to_owned(), "--verbose".to_owned()],
                None,
                MAX_WSL_STDIO_BYTES,
                WSL_PREFLIGHT_TIMEOUT,
                cancel,
            )?;
            let list_text = format!(
                "{}\n{}",
                decode_wsl_output(&list_bytes),
                decode_wsl_output(&list_err)
            );
            Ok(evaluate_wsl2_preflight_raw(
                &self.config.distro_name,
                &Wsl2PreflightRaw {
                    status_exit,
                    status_output: status_text,
                    version_exit,
                    version_output,
                    list_exit,
                    list_output: list_text,
                },
            ))
        }
        #[cfg(not(target_os = "windows"))]
        {
            Ok(Wsl2PreflightReport::unsupported_host(
                &self.config.distro_name,
            ))
        }
    }

    #[cfg(target_os = "windows")]
    fn resolve_wsl_binary(&self) -> Result<PathBuf, TE> {
        let sys_root = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("WINDIR"));
        resolve_system_wsl_binary(sys_root.as_deref())
    }

    #[cfg(target_os = "windows")]
    fn run_wsl_raw(
        &self,
        args: &[String],
        stdin_b: Option<&[u8]>,
        max_out: u64,
        timeout: Duration,
        cancel: &Arc<AtomicBool>,
    ) -> Result<(i32, Vec<u8>, Vec<u8>, u64), TE> {
        use std::io::Read;
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        use std::time::Instant;

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        if cancel.load(Ordering::Acquire) {
            return Err(TE::Cancelled);
        }
        let wsl_bin = self.resolve_wsl_binary()?;
        let started = Instant::now();
        let mut cmd = Command::new(&wsl_bin);
        cmd.env("WSL_UTF8", "1")
            .creation_flags(CREATE_NO_WINDOW)
            .args(args)
            .stdin(if stdin_b.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|e| TE::Io(e.to_string()))?;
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
                        let _ = s.take(MAX_WSL_STDIO_BYTES).read_to_end(&mut buf);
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
        Ok((code, out_b, err_b, started.elapsed().as_millis() as u64))
    }
}

impl RemoteTransportExecutor for Wsl2LocalTransport {
    fn target_kind(&self) -> ComputeTargetKind {
        ComputeTargetKind::LocalWsl2
    }

    fn profile_id(&self) -> &str {
        &self.config.profile_id
    }

    fn ensure_connected(&self, cancel: &Arc<AtomicBool>) -> Result<(), TE> {
        let report = self.preflight(cancel)?;
        if report.available {
            Ok(())
        } else {
            let reason = if report.blockers.is_empty() {
                format!("{WSL2_REQUIRES_WINDOWS_HOST_CODE}: WSL2 target is unavailable")
            } else {
                report.blockers.join("; ")
            };
            Err(TE::Disconnected(reason))
        }
    }

    fn exec_allowlisted(
        &self,
        kind: AllowedRemoteCommand,
        argv: &[String],
        timeout: Duration,
        cancel: &Arc<AtomicBool>,
    ) -> Result<RemoteCommandOutput, TE> {
        if cancel.load(Ordering::Acquire) {
            return Err(TE::Cancelled);
        }
        let wsl_argv = self.build_wsl_exec_argv(kind, argv)?;
        #[cfg(target_os = "windows")]
        {
            let (exit_code, out_b, err_b, duration_ms) =
                self.run_wsl_raw(&wsl_argv, None, MAX_WSL_STDIO_BYTES, timeout, cancel)?;
            Ok(RemoteCommandOutput {
                exit_code,
                stdout: decode_wsl_output(&out_b),
                stderr: decode_wsl_output(&err_b),
                duration_ms,
                transport_used: ComputeTargetKind::LocalWsl2,
            })
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (wsl_argv, timeout);
            Err(TE::Disconnected(WSL2_NON_WINDOWS_BLOCKER.to_owned()))
        }
    }

    fn upload_text_file(
        &self,
        remote_path: &str,
        content: &str,
        mode: u32,
        cancel: &Arc<AtomicBool>,
    ) -> Result<String, TE> {
        if cancel.load(Ordering::Acquire) {
            return Err(TE::Cancelled);
        }
        let wsl_argv = self.build_wsl_upload_argv(remote_path, mode)?;
        #[cfg(target_os = "windows")]
        {
            let (exit_code, _, err_b, _) = self.run_wsl_raw(
                &wsl_argv,
                Some(content.as_bytes()),
                MAX_WSL_STDIO_BYTES,
                Duration::from_secs(30),
                cancel,
            )?;
            if exit_code != 0 {
                return Err(TE::CommandFailed {
                    exit_code,
                    stderr: decode_wsl_output(&err_b),
                });
            }
            Ok(sha256_hex(content.as_bytes()))
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (wsl_argv, content);
            Err(TE::Disconnected(WSL2_NON_WINDOWS_BLOCKER.to_owned()))
        }
    }

    fn pull_artifact(
        &self,
        remote_path: &str,
        local_dest: &Path,
        max_bytes: u64,
        cancel: &Arc<AtomicBool>,
    ) -> Result<PulledArtifactReceipt, TE> {
        if cancel.load(Ordering::Acquire) {
            return Err(TE::Cancelled);
        }
        if let Ok(meta) = fs::symlink_metadata(local_dest) {
            if meta.file_type().is_symlink() {
                return Err(TE::SecurityRejected(
                    "local_dest must not be a symlink".to_owned(),
                ));
            }
        }
        let wsl_argv = self.build_wsl_pull_argv(remote_path, max_bytes)?;
        #[cfg(target_os = "windows")]
        {
            let (exit_code, buf, err_b, _) =
                self.run_wsl_raw(&wsl_argv, None, max_bytes, Duration::from_secs(60), cancel)?;
            if exit_code != 0 {
                let stderr = decode_wsl_output(&err_b);
                if exit_code == 5 {
                    return Err(TE::SizeLimitExceeded {
                        actual: max_bytes.saturating_add(1),
                        limit: max_bytes,
                    });
                }
                if matches!(exit_code, 2..=4) || stderr.contains("ELOOP") {
                    return Err(TE::SecurityRejected(stderr));
                }
                return Err(TE::CommandFailed { exit_code, stderr });
            }
            write_artifact_atomically(local_dest, &buf)?;
            Ok(PulledArtifactReceipt {
                remote_abs_path: remote_path.to_owned(),
                local_dest_path: local_dest.to_path_buf(),
                bytes_written: buf.len() as u64,
                sha256: sha256_hex(&buf),
            })
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = wsl_argv;
            Err(TE::Disconnected(WSL2_NON_WINDOWS_BLOCKER.to_owned()))
        }
    }

    fn close(&self) -> Result<(), TE> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Cross-Platform Deterministic `MockWsl2Transport`
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct MockWsl2State {
    raw_status_exit: i32,
    raw_status_bytes: Option<Vec<u8>>,
    raw_version_exit: Option<i32>,
    raw_version_bytes: Option<Vec<u8>>,
    raw_list_exit: i32,
    raw_list_bytes: Option<Vec<u8>>,
    connect_responses: VecDeque<Result<(), TE>>,
    exec_responses: VecDeque<Result<RemoteCommandOutput, TE>>,
    recorded_calls: Vec<RecordedRemoteCall>,
    uploaded_files: BTreeMap<String, (String, u32)>,
    remote_files: BTreeMap<String, Vec<u8>>,
}

#[derive(Debug)]
pub struct MockWsl2Transport {
    profile_id: String,
    distro_name: String,
    work_root_posix: String,
    state: Mutex<MockWsl2State>,
}

impl MockWsl2Transport {
    pub fn new(profile_id: impl Into<String>, distro_name: impl Into<String>) -> Self {
        Self {
            profile_id: profile_id.into(),
            distro_name: distro_name.into(),
            work_root_posix: DEFAULT_WSL2_WORK_ROOT_POSIX.to_owned(),
            state: Mutex::new(MockWsl2State::default()),
        }
    }

    pub fn with_work_root(
        profile_id: impl Into<String>,
        distro_name: impl Into<String>,
        work_root_posix: impl Into<String>,
    ) -> Result<Self, TE> {
        let work_root_posix = work_root_posix.into();
        validate_ext4_dir_path(&work_root_posix, "work_root_posix")
            .map_err(|e| TE::SecurityRejected(e.to_string()))?;
        Ok(Self {
            profile_id: profile_id.into(),
            distro_name: distro_name.into(),
            work_root_posix,
            state: Mutex::new(MockWsl2State::default()),
        })
    }

    pub fn set_raw_preflight_outputs(&self, status_bytes: Vec<u8>, list_bytes: Vec<u8>) {
        self.set_raw_preflight_results(0, status_bytes, 0, list_bytes);
    }

    pub fn set_raw_preflight_results(
        &self,
        status_exit: i32,
        status_bytes: Vec<u8>,
        list_exit: i32,
        list_bytes: Vec<u8>,
    ) {
        let mut st = self.state.lock().unwrap();
        st.raw_status_exit = status_exit;
        st.raw_status_bytes = Some(status_bytes);
        st.raw_version_exit = None;
        st.raw_version_bytes = None;
        st.raw_list_exit = list_exit;
        st.raw_list_bytes = Some(list_bytes);
    }

    pub fn set_raw_version_output(&self, version_exit: i32, version_bytes: Vec<u8>) {
        let mut st = self.state.lock().unwrap();
        st.raw_version_exit = Some(version_exit);
        st.raw_version_bytes = Some(version_bytes);
    }

    pub fn preflight(&self, cancel: &Arc<AtomicBool>) -> Result<Wsl2PreflightReport, TE> {
        if cancel.load(Ordering::Acquire) {
            return Err(TE::Cancelled);
        }
        let st = self.state.lock().unwrap();
        let status_text = st
            .raw_status_bytes
            .as_deref()
            .map(decode_wsl_output)
            .unwrap_or_default();
        let version_output = st.raw_version_bytes.as_deref().map(decode_wsl_output);
        let list_text = st
            .raw_list_bytes
            .as_deref()
            .map(decode_wsl_output)
            .unwrap_or_default();
        Ok(evaluate_wsl2_preflight_raw(
            &self.distro_name,
            &Wsl2PreflightRaw {
                status_exit: st.raw_status_exit,
                status_output: status_text,
                version_exit: st.raw_version_exit,
                version_output,
                list_exit: st.raw_list_exit,
                list_output: list_text,
            },
        ))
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
            duration_ms: 4,
            transport_used: ComputeTargetKind::LocalWsl2,
        }));
    }

    /// Simulates raw UTF-16LE/UTF-8 bytes returned by `wsl.exe` for an
    /// allowlisted exec call, decoding them via `decode_wsl_output`.
    pub fn push_exec_raw_bytes(&self, exit_code: i32, stdout_bytes: &[u8], stderr_bytes: &[u8]) {
        self.push_exec_result(Ok(RemoteCommandOutput {
            exit_code,
            stdout: decode_wsl_output(stdout_bytes),
            stderr: decode_wsl_output(stderr_bytes),
            duration_ms: 4,
            transport_used: ComputeTargetKind::LocalWsl2,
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

impl RemoteTransportExecutor for MockWsl2Transport {
    fn target_kind(&self) -> ComputeTargetKind {
        ComputeTargetKind::LocalWsl2
    }

    fn profile_id(&self) -> &str {
        &self.profile_id
    }

    fn ensure_connected(&self, cancel: &Arc<AtomicBool>) -> Result<(), TE> {
        if cancel.load(Ordering::Acquire) {
            return Err(TE::Cancelled);
        }
        let queued = self.state.lock().unwrap().connect_responses.pop_front();
        if let Some(res) = queued {
            return res;
        }
        let has_preflight = {
            let st = self.state.lock().unwrap();
            st.raw_status_bytes.is_some() || st.raw_list_bytes.is_some()
        };
        if has_preflight {
            let report = self.preflight(cancel)?;
            if !report.available {
                return Err(TE::Disconnected(report.blockers.join("; ")));
            }
        }
        Ok(())
    }

    fn exec_allowlisted(
        &self,
        kind: AllowedRemoteCommand,
        argv: &[String],
        _timeout: Duration,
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
            .unwrap_or_else(|| Err(TE::Io(format!("no mock WSL2 response for {kind:?}"))))
    }

    fn upload_text_file(
        &self,
        remote_path: &str,
        content: &str,
        mode: u32,
        cancel: &Arc<AtomicBool>,
    ) -> Result<String, TE> {
        if cancel.load(Ordering::Acquire) {
            return Err(TE::Cancelled);
        }
        validate_wsl2_upload_path(remote_path, &self.work_root_posix, mode)?;
        self.state
            .lock()
            .unwrap()
            .uploaded_files
            .insert(remote_path.to_owned(), (content.to_owned(), mode));
        Ok(sha256_hex(content.as_bytes()))
    }

    fn pull_artifact(
        &self,
        remote_path: &str,
        local_dest: &Path,
        max_bytes: u64,
        cancel: &Arc<AtomicBool>,
    ) -> Result<PulledArtifactReceipt, TE> {
        if cancel.load(Ordering::Acquire) {
            return Err(TE::Cancelled);
        }
        validate_wsl2_work_root_path(remote_path, &self.work_root_posix, "pull_artifact")?;
        if remote_path.trim_end_matches('/') == self.work_root_posix.trim_end_matches('/') {
            return Err(TE::SecurityRejected(
                "WSL2 pull_artifact target must be a file beneath work_root_posix".to_owned(),
            ));
        }
        let data = self
            .state
            .lock()
            .unwrap()
            .remote_files
            .get(remote_path)
            .cloned()
            .ok_or_else(|| TE::CommandFailed {
                exit_code: 1,
                stderr: format!("missing {remote_path}"),
            })?;
        if data.len() as u64 > max_bytes {
            return Err(TE::SizeLimitExceeded {
                actual: data.len() as u64,
                limit: max_bytes,
            });
        }
        write_artifact_atomically(local_dest, &data)?;
        Ok(PulledArtifactReceipt {
            remote_abs_path: remote_path.to_owned(),
            local_dest_path: local_dest.to_path_buf(),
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
    use crate::compute_target::NetworkPolicy;
    use crate::wsl2_target::{
        DEFAULT_WSL2_CONDA_ENV_DIR, DEFAULT_WSL2_DISTRO_NAME, DEFAULT_WSL2_TARGET_ID,
        DEFAULT_WSL2_WORK_ROOT_POSIX, WSL2_DISTRO_NOT_INSTALLED_CODE,
    };

    fn sample_target() -> LocalWsl2Target {
        LocalWsl2Target {
            id: DEFAULT_WSL2_TARGET_ID.to_owned(),
            distro_name: DEFAULT_WSL2_DISTRO_NAME.to_owned(),
            install_dir_win: PathBuf::from(r"D:\EOStage-WSL2\EOStage-ISCE3"),
            work_root_posix: DEFAULT_WSL2_WORK_ROOT_POSIX.to_owned(),
            conda_env_dir: DEFAULT_WSL2_CONDA_ENV_DIR.to_owned(),
            gpu_enabled: true,
            network_policy: NetworkPolicy::Deny,
        }
    }

    fn encode_utf16le(s: &str, with_bom: bool) -> Vec<u8> {
        let mut out = Vec::new();
        if with_bom {
            out.extend_from_slice(&[0xFF, 0xFE]);
        }
        for u in s.encode_utf16() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out
    }

    #[test]
    fn wsl2_transport_builds_direct_exec_and_positional_upload_argvs() {
        let tx = Wsl2LocalTransport::from_target(&sample_target()).unwrap();
        assert_eq!(tx.target_kind(), ComputeTargetKind::LocalWsl2);
        assert_eq!(tx.profile_id(), DEFAULT_WSL2_TARGET_ID);

        let argv = tx
            .build_wsl_exec_argv(
                AllowedRemoteCommand::PreflightProbe,
                &["python3".to_owned(), "--version".to_owned()],
            )
            .unwrap();
        assert_eq!(
            argv,
            vec![
                "-d",
                "EOStage-ISCE3",
                "-u",
                "eostage",
                "--exec",
                "python3",
                "--version"
            ]
        );

        // Disallowed command blocked before execution
        assert!(matches!(
            tx.build_wsl_exec_argv(
                AllowedRemoteCommand::PreflightProbe,
                &["bash".to_owned(), "-c".to_owned(), "id".to_owned()]
            ),
            Err(TE::CommandNotAllowed(_))
        ));

        // Upload argv uses positional args and refuses DrvFS /mnt writes
        let up = tx
            .build_wsl_upload_argv("/var/eostage/runs/r01/scripts/run.sh", 0o700)
            .unwrap();
        assert_eq!(up[4], "--exec");
        assert_eq!(up[9], "/var/eostage/runs/r01/scripts/run.sh.eostage.tmp");
        assert_eq!(up[10], "0700");
        assert_eq!(up[11], "/var/eostage/runs/r01/scripts/run.sh");

        assert!(matches!(
            tx.build_wsl_upload_argv("/mnt/d/SAR/raw.h5", 0o600),
            Err(TE::SecurityRejected(_))
        ));
        assert!(matches!(
            tx.build_wsl_upload_argv("/etc/wsl.conf", 0o600),
            Err(TE::SecurityRejected(_))
        ));
        assert!(matches!(
            tx.build_wsl_upload_argv("/var/eostage/runs/r01/scripts/run.sh", 0o666),
            Err(TE::SecurityRejected(_))
        ));

        // P1-1: Wsl2TransportConfig rejects system, temp, DrvFS, and virtual sandbox dirs
        for bad_work_root in ["/etc", "/tmp/wsl", "/mnt/d/work", "/zone_w", "/zone_r/data"] {
            let bad_cfg = Wsl2TransportConfig {
                profile_id: DEFAULT_WSL2_TARGET_ID.to_owned(),
                distro_name: DEFAULT_WSL2_DISTRO_NAME.to_owned(),
                linux_user: DEFAULT_WSL2_USER.to_owned(),
                work_root_posix: bad_work_root.to_owned(),
            };
            assert!(
                matches!(bad_cfg.validate(), Err(TE::SecurityRejected(_))),
                "expected Wsl2TransportConfig rejection for work_root_posix '{bad_work_root}'"
            );
        }

        // PR #304 P1: build_wsl_pull_argv uses O_NOFOLLOW python3 helper with direct argv (zero cat/shell interpolation)
        let pull_argv = tx
            .build_wsl_pull_argv("/var/eostage/runs/r01/qc/report.json", 4096)
            .unwrap();
        assert_eq!(pull_argv[4], "--exec");
        assert_eq!(pull_argv[5], "/usr/bin/env");
        assert_eq!(pull_argv[6], "python3");
        assert_eq!(pull_argv[7], "-I");
        assert_eq!(pull_argv[8], "-s");
        assert_eq!(pull_argv[9], "-c");
        assert!(pull_argv[10].contains("O_NOFOLLOW"));
        assert!(pull_argv[10].contains("os.path.realpath"));
        assert!(pull_argv[10].contains("S_ISREG"));
        assert_eq!(pull_argv[11], "/var/eostage");
        assert_eq!(pull_argv[12], "runs/r01/qc/report.json");
        assert_eq!(pull_argv[13], "4096");
        assert!(!pull_argv.iter().any(|a| a == "cat"));

        // Reject root itself, DrvFS /mnt, traversal, and outside paths
        for bad_pull in [
            "/var/eostage",
            "/mnt/d/SAR/secret.h5",
            "/var/eostage/runs/../etc/passwd",
            "/etc/passwd",
        ] {
            assert!(
                matches!(
                    tx.build_wsl_pull_argv(bad_pull, 1024),
                    Err(TE::SecurityRejected(_))
                ),
                "expected build_wsl_pull_argv rejection for '{bad_pull}'"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn wsl2_safe_pull_helper_blocks_leaf_and_ancestor_symlinks_in_real_os_kernel() {
        use std::process::Command;

        struct CleanupDir(PathBuf);
        impl Drop for CleanupDir {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp_canon =
            fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
        let parent_base = if temp_canon.starts_with("/tmp") || temp_canon.starts_with("/var/tmp") {
            std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join(".cache"))
                .unwrap_or(temp_canon)
        } else {
            temp_canon
        };
        let base = parent_base.join(format!(
            "eostage-wsl-pull-py-{}-{nonce}",
            std::process::id()
        ));
        let _cleanup = CleanupDir(base.clone());
        let work_root_raw = base.join("work_root");
        let outside_dir_raw = base.join("outside_secret");
        fs::create_dir_all(work_root_raw.join("runs/r01/qc")).unwrap();
        fs::create_dir_all(&outside_dir_raw).unwrap();

        let work_root = fs::canonicalize(&work_root_raw).unwrap();
        let outside_dir = fs::canonicalize(&outside_dir_raw).unwrap();
        let work_root_str = work_root.to_str().unwrap();

        let ok_file = work_root.join("runs/r01/qc/report.json");
        fs::write(&ok_file, b"{\"status\":\"ok\"}").unwrap();
        let secret_file = outside_dir.join("id_rsa");
        fs::write(&secret_file, b"TOP-SECRET-KEY").unwrap();

        // 1. Leaf symlink inside work_root pointing outside -> rejected by O_NOFOLLOW
        let leaf_link = work_root.join("runs/r01/qc/leak.json");
        std::os::unix::fs::symlink(&secret_file, &leaf_link).unwrap();

        // 2. Intermediate directory symlink inside work_root pointing outside -> rejected by O_DIRECTORY | O_NOFOLLOW
        let dir_link = work_root.join("runs/r01/escaped_dir");
        std::os::unix::fs::symlink(&outside_dir, &dir_link).unwrap();

        // 3. Symlinked work_root itself -> rejected by realpath + O_NOFOLLOW
        let root_link_raw = base.join("symlink_root");
        std::os::unix::fs::symlink(&work_root, &root_link_raw).unwrap();
        let root_link_str = format!(
            "{}/symlink_root",
            fs::canonicalize(&base).unwrap().to_str().unwrap()
        );

        let run_helper = |root: &str, rel: &str, max_b: &str| {
            Command::new("/usr/bin/env")
                .args([
                    "python3",
                    "-I",
                    "-s",
                    "-c",
                    WSL2_SAFE_PULL_PY_SCRIPT,
                    root,
                    rel,
                    max_b,
                ])
                .output()
                .expect("python3 available for Unix pull helper test")
        };

        // Valid regular file succeeds with exact bytes
        let ok_out = run_helper(work_root_str, "runs/r01/qc/report.json", "1024");
        assert!(
            ok_out.status.success(),
            "expected valid pull to succeed, stderr={}",
            String::from_utf8_lossy(&ok_out.stderr)
        );
        assert_eq!(ok_out.stdout, b"{\"status\":\"ok\"}");

        // Oversized regular file fails closed with exit 5 and empty stdout
        let big_out = run_helper(work_root_str, "runs/r01/qc/report.json", "4");
        assert_eq!(big_out.status.code(), Some(5));
        assert!(big_out.stdout.is_empty());

        // Directory target fails closed (not S_ISREG, exit 4)
        let dir_out = run_helper(work_root_str, "runs/r01/qc", "1024");
        assert_eq!(dir_out.status.code(), Some(4));
        assert!(dir_out.stdout.is_empty());

        // Leaf symlink escape fails closed with exit 3 (ELOOP) and empty stdout
        let leaf_out = run_helper(work_root_str, "runs/r01/qc/leak.json", "1024");
        assert_eq!(leaf_out.status.code(), Some(3));
        assert!(leaf_out.stdout.is_empty());

        // Intermediate directory symlink escape fails closed with exit 3 (Linux ELOOP)
        // or exit 4 (macOS/BSD ENOTDIR on O_DIRECTORY|O_NOFOLLOW), both mapped to SecurityRejected.
        let ancestor_out = run_helper(work_root_str, "runs/r01/escaped_dir/id_rsa", "1024");
        assert!(
            matches!(ancestor_out.status.code(), Some(3 | 4)),
            "expected exit 3 or 4, got {:?}, stderr={}",
            ancestor_out.status.code(),
            String::from_utf8_lossy(&ancestor_out.stderr)
        );
        assert!(ancestor_out.stdout.is_empty());

        // Symlinked work_root fails closed with exit 3 and empty stdout
        let root_sym_out = run_helper(&root_link_str, "runs/r01/qc/report.json", "1024");
        assert_eq!(root_sym_out.status.code(), Some(3));
        assert!(root_sym_out.stdout.is_empty());

        // Disallowed /mnt and /tmp roots fail closed with exit 2
        for bad_root in ["/mnt/d/SAR", "/tmp/eostage"] {
            let bad_out = run_helper(bad_root, "report.json", "1024");
            assert_eq!(bad_out.status.code(), Some(2));
            assert!(bad_out.stdout.is_empty());
        }
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn wsl2_local_transport_fails_closed_gracefully_on_non_windows() {
        let tx = Wsl2LocalTransport::from_target(&sample_target()).unwrap();
        let caps = tx.host_capabilities();
        assert!(!caps.available);
        assert!(!caps.supports_gpu);
        assert!(!caps.supports_dockerless_linux);
        assert!(caps
            .blocker
            .as_deref()
            .unwrap()
            .contains(WSL2_REQUIRES_WINDOWS_HOST_CODE));

        let cancel = Arc::new(AtomicBool::new(false));
        let report = tx
            .preflight(&cancel)
            .expect("non-Windows preflight returns Ok report without panicking");
        assert!(!report.available);
        assert!(!report.host_supported);
        assert!(report
            .blockers
            .iter()
            .any(|b| b.contains(WSL2_REQUIRES_WINDOWS_HOST_CODE)));

        let err = tx.ensure_connected(&cancel).unwrap_err();
        assert!(
            matches!(err, TE::Disconnected(ref msg) if msg.contains(WSL2_REQUIRES_WINDOWS_HOST_CODE))
        );

        let exec_err = tx
            .exec_allowlisted(
                AllowedRemoteCommand::PreflightProbe,
                &["uname".to_owned(), "-r".to_owned()],
                Duration::from_secs(5),
                &cancel,
            )
            .unwrap_err();
        assert!(
            matches!(exec_err, TE::Disconnected(ref msg) if msg.contains(WSL2_REQUIRES_WINDOWS_HOST_CODE))
        );

        // Security validation still fires before host-OS check (zero side effects before rejection).
        let sec_err = tx
            .upload_text_file("/mnt/d/SAR/tamper.h5", "bad", 0o600, &cancel)
            .unwrap_err();
        assert!(matches!(sec_err, TE::SecurityRejected(_)));

        // P1-2: pull_artifact rejects DrvFS /mnt and paths outside work_root_posix before host-OS check.
        let dummy_dest = Path::new("/tmp/eostage-nonexistent-pull-check.json");
        for forbidden_pull in [
            "/mnt/c/Users/alice/secret.txt",
            "/etc/passwd",
            "/etc/wsl.conf",
        ] {
            let pull_err = tx
                .pull_artifact(forbidden_pull, dummy_dest, 1024, &cancel)
                .unwrap_err();
            assert!(
                matches!(pull_err, TE::SecurityRejected(_)),
                "expected SecurityRejected for pull_artifact('{forbidden_pull}')"
            );
        }
        assert!(tx.close().is_ok());
    }

    #[test]
    fn resolve_system_wsl_binary_requires_system32_wsl_exe_and_blocks_traversal() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "eostage-wsl-bin-test-{}-{nonce}",
            std::process::id()
        ));
        let sys32 = root.join("System32");
        fs::create_dir_all(&sys32).unwrap();

        // Missing wsl.exe fails closed
        assert!(matches!(
            resolve_system_wsl_binary(Some(root.as_os_str())),
            Err(TE::Disconnected(_))
        ));

        // Traversal, UNC, and relative SystemRoot rejected
        for bad_root in [
            "/tmp/../Windows",
            r"\\evil\share\Windows",
            "relative/Windows",
        ] {
            assert!(
                matches!(
                    resolve_system_wsl_binary(Some(OsStr::new(bad_root))),
                    Err(TE::SecurityRejected(_))
                ),
                "expected SystemRoot rejection for {bad_root}"
            );
        }

        // Present System32/wsl.exe succeeds
        let wsl_exe = sys32.join("wsl.exe");
        fs::write(&wsl_exe, b"MZ-wsl").unwrap();
        assert_eq!(
            resolve_system_wsl_binary(Some(root.as_os_str())).unwrap(),
            wsl_exe
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mock_wsl2_transport_contract_roundtrip_and_utf16le_preflight() {
        let mock = MockWsl2Transport::new("local_wsl2:EOStage-ISCE3", "EOStage-ISCE3");
        let cancel = Arc::new(AtomicBool::new(false));

        let status_raw = encode_utf16le(
            "Default Version: 2\r\nKernel version: 5.15.153.1-2\r\n",
            true,
        );
        let list_raw = encode_utf16le(
            "  NAME STATE VERSION\r\n* Ubuntu Running 2\r\n  EOStage-ISCE3 Stopped 2\r\n",
            false,
        );
        mock.set_raw_preflight_outputs(status_raw, list_raw);
        assert!(mock.ensure_connected(&cancel).is_ok());

        mock.push_exec_raw_bytes(0, &encode_utf16le("Python 3.11.9\r\n", false), &[]);
        let out = mock
            .exec_allowlisted(
                AllowedRemoteCommand::PreflightProbe,
                &["python3".to_owned(), "--version".to_owned()],
                Duration::from_secs(5),
                &cancel,
            )
            .unwrap();
        assert_eq!(out.transport_used, ComputeTargetKind::LocalWsl2);
        assert_eq!(out.stdout.trim(), "Python 3.11.9");
        assert_eq!(mock.recorded_calls().len(), 1);

        // Upload valid script to ext4, reject DrvFS /mnt upload
        let digest = mock
            .upload_text_file(
                "/var/eostage/runs/r01/run.sh",
                "#!/bin/sh\n",
                0o700,
                &cancel,
            )
            .unwrap();
        assert_eq!(digest, sha256_hex(b"#!/bin/sh\n"));
        assert!(matches!(
            mock.upload_text_file("/mnt/d/SAR/x.sh", "bad", 0o700, &cancel),
            Err(TE::SecurityRejected(_))
        ));

        // Pull artifact atomically and verify SHA-256 + size cap
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp_dir =
            std::env::temp_dir().join(format!("eostage-wsl-pull-{}-{nonce}", std::process::id()));
        let dest = tmp_dir.join("qc.json");
        mock.seed_remote_file(
            "/var/eostage/runs/r01/qc/qc.json",
            b"{\"ok\":true}".to_vec(),
        );
        let receipt = mock
            .pull_artifact("/var/eostage/runs/r01/qc/qc.json", &dest, 1024, &cancel)
            .unwrap();
        assert_eq!(receipt.bytes_written, 11);
        assert_eq!(receipt.sha256, sha256_hex(b"{\"ok\":true}"));
        assert_eq!(fs::read(&dest).unwrap(), b"{\"ok\":true}");

        assert!(matches!(
            mock.pull_artifact("/var/eostage/runs/r01/qc/qc.json", &dest, 4, &cancel),
            Err(TE::SizeLimitExceeded {
                actual: 11,
                limit: 4
            })
        ));

        // P1-2: MockWsl2Transport::pull_artifact rejects DrvFS /mnt and paths outside work_root_posix
        mock.seed_remote_file("/mnt/c/Users/alice/secret.txt", b"host-secret".to_vec());
        mock.seed_remote_file("/etc/passwd", b"root:x:0:0".to_vec());
        for forbidden_pull in ["/mnt/c/Users/alice/secret.txt", "/etc/passwd"] {
            assert!(
                matches!(
                    mock.pull_artifact(forbidden_pull, &dest, 1024, &cancel),
                    Err(TE::SecurityRejected(_))
                ),
                "expected MockWsl2Transport SecurityRejected for pull_artifact('{forbidden_pull}')"
            );
        }

        // P1-3: Non-zero wsl.exe exit code fails ensure_connected even with empty/unknown stderr
        let mock_nz = MockWsl2Transport::new("local_wsl2:EOStage-ISCE3", "EOStage-ISCE3");
        mock_nz.set_raw_preflight_results(
            1,
            b"Default Version: 2\nKernel version: 5.15.153.1\n".to_vec(),
            0,
            b"  NAME STATE VERSION\n  EOStage-ISCE3 Stopped 2\n".to_vec(),
        );
        assert!(matches!(
            mock_nz.ensure_connected(&cancel),
            Err(TE::Disconnected(ref s)) if s.contains("WSL2_NOT_ENABLED")
        ));

        // PR #304 P1: Store WSL2 where `wsl --status` omits kernel version and `wsl --version` supplies it
        let mock_store = MockWsl2Transport::new("local_wsl2:EOStage-ISCE3", "EOStage-ISCE3");
        mock_store.set_raw_preflight_outputs(
            encode_utf16le(
                "Default Distribution: Ubuntu\r\nDefault Version: 2\r\n",
                true,
            ),
            encode_utf16le(
                "  NAME STATE VERSION\r\n  EOStage-ISCE3 Stopped 2\r\n",
                false,
            ),
        );
        mock_store.set_raw_version_output(
            0,
            encode_utf16le(
                "WSL version: 2.3.26.0\r\nKernel version: 5.15.153.1-2\r\n",
                false,
            ),
        );
        let store_report = mock_store.preflight(&cancel).unwrap();
        assert!(
            store_report.available,
            "blockers: {:?}",
            store_report.blockers
        );
        assert!(mock_store.ensure_connected(&cancel).is_ok());

        // Missing distro preflight fails ensure_connected cleanly
        let mock_missing = MockWsl2Transport::new("local_wsl2:EOStage-ISCE3", "EOStage-ISCE3");
        mock_missing.set_raw_preflight_outputs(
            b"Default Version: 2\nKernel version: 5.15.153.1\n".to_vec(),
            b"  NAME STATE VERSION\n* Ubuntu Running 2\n".to_vec(),
        );
        let missing_err = mock_missing.ensure_connected(&cancel).unwrap_err();
        assert!(
            matches!(missing_err, TE::Disconnected(ref s) if s.contains(WSL2_DISTRO_NOT_INSTALLED_CODE))
        );

        // Cancelled flag short-circuits immediately
        let cancelled = Arc::new(AtomicBool::new(true));
        assert_eq!(mock.ensure_connected(&cancelled), Err(TE::Cancelled));
        assert_eq!(
            mock.upload_text_file("/var/eostage/runs/r01/a.sh", "x", 0o600, &cancelled),
            Err(TE::Cancelled)
        );
        assert_eq!(
            mock.pull_artifact("/var/eostage/runs/r01/qc/qc.json", &dest, 1024, &cancelled),
            Err(TE::Cancelled)
        );

        // Symlink local_dest rejection on pull_artifact preserves target untouched
        #[cfg(unix)]
        {
            let victim = tmp_dir.join("victim.txt");
            fs::write(&victim, b"untouched").unwrap();
            let link = tmp_dir.join("dest_link.txt");
            std::os::unix::fs::symlink(&victim, &link).unwrap();
            assert!(matches!(
                mock.pull_artifact("/var/eostage/runs/r01/qc/qc.json", &link, 1024, &cancel),
                Err(TE::SecurityRejected(_))
            ));
            assert_eq!(fs::read(&victim).unwrap(), b"untouched");
        }

        // Trait-object polymorphism via Arc<dyn RemoteTransportExecutor>
        let dyn_tx: Arc<dyn RemoteTransportExecutor> = Arc::new(mock);
        assert_eq!(dyn_tx.target_kind(), ComputeTargetKind::LocalWsl2);
        assert_eq!(dyn_tx.profile_id(), "local_wsl2:EOStage-ISCE3");
        assert!(dyn_tx.close().is_ok());

        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
