//! Strictly allowlisted, shell-free 1-click installer for built-in ACP adapters.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::adapters::{validate_installable_package, AcpAdapterId};
use crate::discovery::{
    find_binary_in_dirs, find_node_binary, find_npm_binary, is_world_writable,
    resolve_windows_cmd_launch,
};
use crate::process::{spawn_acp_process, AcpChildGuard, AcpKillHandle, AcpProcessSpec};
use crate::transport::redact_sensitive_text;
use crate::{strip_verbatim_prefix, AcpError, AcpResult};

/// Structured error code marker emitted when Node.js / `npm` is missing from
/// PATH and standard Node.js install locations.
pub const ACP_NODE_RUNTIME_MISSING_CODE: &str = "ACP_NODE_RUNTIME_MISSING";

/// Returns `true` when an installer error indicates a missing Node.js / `npm` runtime.
pub fn is_node_runtime_missing_error(err: &AcpError) -> bool {
    match err {
        AcpError::InvalidExecutable(msg) => {
            msg.contains(ACP_NODE_RUNTIME_MISSING_CODE)
                || msg.contains("npm was not found in PATH or standard Node.js install locations")
                || msg.contains("node was not found in PATH or standard Node.js install locations")
                || msg.contains("node not found")
        }
        _ => false,
    }
}

pub const DEFAULT_INSTALL_TIMEOUT: Duration = Duration::from_secs(180);
pub const MIN_INSTALL_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_INSTALL_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_OUTPUT_TAIL_BYTES: usize = 8 * 1024;
const MAX_PROGRESS_LINE_CHARS: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallProgressEvent {
    pub adapter_id: AcpAdapterId,
    pub package_name: String,
    /// `"starting"` | `"installing"` | `"fallback_user_prefix"` | `"completed"` | `"failed"`
    pub stage: String,
    pub line: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress_pct: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallAdapterResult {
    pub adapter_id: AcpAdapterId,
    pub package_name: String,
    pub used_user_prefix: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix_dir: Option<PathBuf>,
    pub exit_code: i32,
    pub elapsed_ms: u64,
    pub stdout_tail: String,
    pub stderr_tail: String,
}

#[derive(Clone)]
pub struct InstallOptions {
    pub requested_package: Option<String>,
    pub timeout: Duration,
    pub search_dirs: Vec<PathBuf>,
    pub path_override: Option<OsString>,
    pub user_prefix_dir: Option<PathBuf>,
    /// Optional shared slot updated while an installer child process is alive
    /// so synchronous app shutdown (`shutdown_all`) can kill its process tree.
    pub kill_handle_slot: Option<Arc<StdMutex<Option<AcpKillHandle>>>>,
}

impl std::fmt::Debug for InstallOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstallOptions")
            .field("requested_package", &self.requested_package)
            .field("timeout", &self.timeout)
            .field("search_dirs", &self.search_dirs)
            .field("path_override", &self.path_override)
            .field("user_prefix_dir", &self.user_prefix_dir)
            .field("has_kill_handle_slot", &self.kill_handle_slot.is_some())
            .finish()
    }
}

impl InstallOptions {
    pub fn with_search_dirs(search_dirs: Vec<PathBuf>, path_override: Option<OsString>) -> Self {
        Self {
            requested_package: None,
            timeout: DEFAULT_INSTALL_TIMEOUT,
            search_dirs,
            path_override,
            user_prefix_dir: default_user_npm_prefix(),
            kill_handle_slot: None,
        }
    }
}

pub fn clamp_install_timeout(timeout_ms: Option<u64>) -> Duration {
    match timeout_ms {
        Some(ms) => Duration::from_millis(ms).clamp(MIN_INSTALL_TIMEOUT, MAX_INSTALL_TIMEOUT),
        None => DEFAULT_INSTALL_TIMEOUT,
    }
}

pub fn default_user_npm_prefix() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| PathBuf::from(h).join(".npm-global"))
}

/// Builds the fixed non-shell argv for `npm install -g`.
pub fn build_npm_install_args(package_name: &str, prefix_dir: Option<&Path>) -> Vec<String> {
    let mut args = vec![
        "install".to_owned(),
        "-g".to_owned(),
        "--no-fund".to_owned(),
        "--no-audit".to_owned(),
    ];
    if let Some(prefix) = prefix_dir {
        args.push("--prefix".to_owned());
        args.push(strip_verbatim_prefix(prefix).display().to_string());
    }
    args.push(package_name.to_owned());
    args
}

/// Detects permission errors that warrant falling back to `~/.npm-global`.
pub fn is_permission_install_error(stderr: &str, stdout: &str) -> bool {
    let combined = format!("{stderr}\n{stdout}").to_ascii_lowercase();
    combined.contains("eacces")
        || combined.contains("eperm")
        || combined.contains("permission denied")
        || combined.contains("access is denied")
}

/// Resolves `npm` to a direct executable launch `(program, prefix_args)` without
/// invoking a shell (`sh -c` or `cmd /c`). Fails closed for unresolvable `.cmd`/`.bat` shims.
pub fn resolve_npm_launch(
    npm_path: &Path,
    search_dirs: &[PathBuf],
) -> AcpResult<(PathBuf, Vec<String>)> {
    let clean = strip_verbatim_prefix(npm_path);
    let is_cmd = clean
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    if is_cmd {
        if let Ok(pair) = resolve_windows_cmd_launch(&clean, &[], search_dirs) {
            return Ok(pair);
        }
        if let Some(dir) = clean.parent() {
            let nm_dir = dir.join("node_modules");
            let cli_js = nm_dir.join("npm").join("bin").join("npm-cli.js");
            if let (Ok(canon_nm), Ok(canon_cli)) = (
                std::fs::canonicalize(&nm_dir).map(|p| strip_verbatim_prefix(&p)),
                std::fs::canonicalize(&cli_js).map(|p| strip_verbatim_prefix(&p)),
            ) {
                if canon_cli.starts_with(&canon_nm)
                    && canon_cli.is_file()
                    && !is_world_writable(&canon_cli)
                {
                    let colocated_node = dir.join("node.exe");
                    let node_opt =
                        if colocated_node.is_file() && !is_world_writable(&colocated_node) {
                            Some(strip_verbatim_prefix(&colocated_node))
                        } else {
                            find_binary_in_dirs("node", search_dirs)
                        };
                    if let Some(node_exe) = node_opt {
                        if !is_world_writable(&node_exe) {
                            return Ok((node_exe, vec![canon_cli.display().to_string()]));
                        }
                    }
                }
            }
        }
        return Err(AcpError::InvalidExecutable(format!(
            "cannot resolve npm shim '{}' to a direct node + npm-cli.js launch without invoking a shell",
            clean.display()
        )));
    }
    Ok((clean, Vec::new()))
}

fn append_tail(buf: &mut String, line: &str) {
    if !buf.is_empty() {
        buf.push('\n');
    }
    buf.push_str(line);
    if buf.len() > MAX_OUTPUT_TAIL_BYTES {
        let mut cut = buf.len() - MAX_OUTPUT_TAIL_BYTES;
        while cut < buf.len() && !buf.is_char_boundary(cut) {
            cut += 1;
        }
        buf.drain(..cut);
    }
}

fn truncate_line(line: &str) -> String {
    let redacted = redact_sensitive_text(line);
    if redacted.chars().count() <= MAX_PROGRESS_LINE_CHARS {
        redacted
    } else {
        let truncated: String = redacted.chars().take(MAX_PROGRESS_LINE_CHARS).collect();
        format!("{truncated}...")
    }
}

struct InstallerProcessGuard {
    child: AcpChildGuard,
    stdout_task: Option<JoinHandle<()>>,
    stderr_task: Option<JoinHandle<()>>,
    kill_handle_slot: Option<Arc<StdMutex<Option<AcpKillHandle>>>>,
    finished: bool,
}

impl InstallerProcessGuard {
    fn new(
        child: AcpChildGuard,
        stdout_task: Option<JoinHandle<()>>,
        stderr_task: Option<JoinHandle<()>>,
        kill_handle_slot: Option<Arc<StdMutex<Option<AcpKillHandle>>>>,
    ) -> Self {
        if let Some(slot) = kill_handle_slot.as_ref() {
            *slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(child.kill_handle());
        }
        Self {
            child,
            stdout_task,
            stderr_task,
            kill_handle_slot,
            finished: false,
        }
    }

    fn clear_slot(&self) {
        if let Some(slot) = self.kill_handle_slot.as_ref() {
            *slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }
    }

    async fn terminate_and_abort(&mut self) {
        self.clear_slot();
        if let Some(t) = self.stdout_task.take() {
            t.abort();
        }
        if let Some(t) = self.stderr_task.take() {
            t.abort();
        }
        if !self.finished {
            self.child.terminate_gracefully().await;
            self.finished = true;
        }
    }

    async fn finish_readers(&mut self) {
        if let Some(t) = self.stdout_task.take() {
            let _ = t.await;
        }
        if let Some(t) = self.stderr_task.take() {
            let _ = t.await;
        }
        self.clear_slot();
        self.finished = true;
    }
}

impl Drop for InstallerProcessGuard {
    fn drop(&mut self) {
        self.clear_slot();
        if let Some(t) = self.stdout_task.take() {
            t.abort();
        }
        if let Some(t) = self.stderr_task.take() {
            t.abort();
        }
        if !self.finished {
            self.child.terminate_immediately();
            self.finished = true;
        }
    }
}

struct NpmInvocation<'a> {
    program: &'a Path,
    prefix_args: &'a [String],
    npm_args: &'a [String],
    path_override: Option<&'a OsString>,
    adapter_id: AcpAdapterId,
    package_name: &'a str,
    stage: &'a str,
    wait_timeout: Duration,
    kill_handle_slot: Option<&'a Arc<StdMutex<Option<AcpKillHandle>>>>,
}

async fn run_npm_once<F>(
    inv: &NpmInvocation<'_>,
    on_progress: &mut F,
) -> AcpResult<(i32, String, String)>
where
    F: FnMut(InstallProgressEvent) + Send,
{
    let mut full_args = Vec::with_capacity(inv.prefix_args.len() + inv.npm_args.len());
    full_args.extend(inv.prefix_args.iter().cloned());
    full_args.extend(inv.npm_args.iter().cloned());

    let mut proc_spec = AcpProcessSpec::new(inv.program.to_path_buf(), full_args);
    proc_spec.path_override = inv.path_override.cloned();
    // Reuses process.rs isolation: Unix process_group(0) + Windows Job Object + CREATE_NO_WINDOW.
    let mut child = spawn_acp_process(&proc_spec).map_err(|e| {
        AcpError::InvalidExecutable(format!(
            "failed to spawn npm '{}': {e}",
            inv.program.display()
        ))
    })?;
    let (stdin, stdout, stderr) = child.take_stdio()?;
    drop(stdin);

    let (tx, mut rx) = mpsc::channel::<(bool, String)>(128);
    let tx_out = tx.clone();
    let stdout_task = Some(tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if tx_out.send((false, line)).await.is_err() {
                break;
            }
        }
    }));
    let tx_err = tx.clone();
    let stderr_task = Some(tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if tx_err.send((true, line)).await.is_err() {
                break;
            }
        }
    }));
    drop(tx);

    let mut guard = InstallerProcessGuard::new(
        child,
        stdout_task,
        stderr_task,
        inv.kill_handle_slot.cloned(),
    );

    let mut stdout_tail = String::new();
    let mut stderr_tail = String::new();
    let drain_fut = async {
        while let Some((is_err, raw_line)) = rx.recv().await {
            let safe_line = truncate_line(&raw_line);
            if is_err {
                append_tail(&mut stderr_tail, &safe_line);
            } else {
                append_tail(&mut stdout_tail, &safe_line);
            }
            if !safe_line.trim().is_empty() {
                on_progress(InstallProgressEvent {
                    adapter_id: inv.adapter_id,
                    package_name: inv.package_name.to_owned(),
                    stage: inv.stage.to_owned(),
                    line: safe_line,
                    progress_pct: None,
                });
            }
        }
        guard.child.wait_status().await
    };

    let status = match timeout(inv.wait_timeout, drain_fut).await {
        Ok(res) => res?,
        Err(_) => {
            guard.terminate_and_abort().await;
            return Err(AcpError::Timeout {
                operation: "npm install",
                timeout_ms: inv.wait_timeout.as_millis().min(u64::MAX as u128) as u64,
            });
        }
    };

    guard.finish_readers().await;
    Ok((status.code().unwrap_or(-1), stdout_tail, stderr_tail))
}

fn emit_failed<F: FnMut(InstallProgressEvent)>(
    on_progress: &mut F,
    adapter_id: AcpAdapterId,
    package_name: &str,
    message: &str,
) {
    on_progress(InstallProgressEvent {
        adapter_id,
        package_name: package_name.to_owned(),
        stage: "failed".to_owned(),
        line: truncate_line(message),
        progress_pct: None,
    });
}

/// Installs an allowlisted built-in ACP adapter package via `npm install -g`
/// without invoking a shell, with automatic user-prefix (`~/.npm-global`)
/// fallback on permission errors.
pub async fn install_builtin_adapter<F>(
    adapter_id: AcpAdapterId,
    options: &InstallOptions,
    mut on_progress: F,
) -> AcpResult<InstallAdapterResult>
where
    F: FnMut(InstallProgressEvent) + Send,
{
    let package_name =
        validate_installable_package(adapter_id, options.requested_package.as_deref())?;
    let npm_path = match find_npm_binary(&options.search_dirs) {
        Some(p) => p,
        None => {
            let msg = format!(
                "{ACP_NODE_RUNTIME_MISSING_CODE}: npm was not found in PATH or standard Node.js install locations"
            );
            emit_failed(&mut on_progress, adapter_id, package_name, &msg);
            return Err(AcpError::InvalidExecutable(msg));
        }
    };
    let colocated_node_exists = npm_path
        .parent()
        .is_some_and(|dir| find_node_binary(&[dir.to_path_buf()]).is_some());
    if !colocated_node_exists && find_node_binary(&options.search_dirs).is_none() {
        let msg = format!(
            "{ACP_NODE_RUNTIME_MISSING_CODE}: node was not found in PATH or standard Node.js install locations"
        );
        emit_failed(&mut on_progress, adapter_id, package_name, &msg);
        return Err(AcpError::InvalidExecutable(msg));
    }
    let (program, prefix_args) = match resolve_npm_launch(&npm_path, &options.search_dirs) {
        Ok(pair) => pair,
        Err(e) => {
            emit_failed(&mut on_progress, adapter_id, package_name, &e.to_string());
            return Err(e);
        }
    };
    let clamped_timeout = options
        .timeout
        .clamp(MIN_INSTALL_TIMEOUT, MAX_INSTALL_TIMEOUT);
    let started = Instant::now();

    on_progress(InstallProgressEvent {
        adapter_id,
        package_name: package_name.to_owned(),
        stage: "starting".to_owned(),
        line: format!("Installing {package_name} via npm..."),
        progress_pct: Some(5),
    });

    let global_args = build_npm_install_args(package_name, None);
    let global_inv = NpmInvocation {
        program: &program,
        prefix_args: &prefix_args,
        npm_args: &global_args,
        path_override: options.path_override.as_ref(),
        adapter_id,
        package_name,
        stage: "installing",
        wait_timeout: clamped_timeout,
        kill_handle_slot: options.kill_handle_slot.as_ref(),
    };
    let (code, stdout_tail, stderr_tail) = match run_npm_once(&global_inv, &mut on_progress).await {
        Ok(res) => res,
        Err(e) => {
            emit_failed(&mut on_progress, adapter_id, package_name, &e.to_string());
            return Err(e);
        }
    };

    if code == 0 {
        let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        on_progress(InstallProgressEvent {
            adapter_id,
            package_name: package_name.to_owned(),
            stage: "completed".to_owned(),
            line: format!("Installed {package_name}."),
            progress_pct: Some(100),
        });
        return Ok(InstallAdapterResult {
            adapter_id,
            package_name: package_name.to_owned(),
            used_user_prefix: false,
            prefix_dir: None,
            exit_code: 0,
            elapsed_ms,
            stdout_tail,
            stderr_tail,
        });
    }

    if is_permission_install_error(&stderr_tail, &stdout_tail) {
        if let Some(prefix_dir) = options.user_prefix_dir.as_ref() {
            if let Err(e) = std::fs::create_dir_all(prefix_dir) {
                emit_failed(
                    &mut on_progress,
                    adapter_id,
                    package_name,
                    &format!(
                        "failed to create user prefix '{}': {e}",
                        prefix_dir.display()
                    ),
                );
                return Err(AcpError::Io(e));
            }
            on_progress(InstallProgressEvent {
                adapter_id,
                package_name: package_name.to_owned(),
                stage: "fallback_user_prefix".to_owned(),
                line: format!(
                    "Global npm install lacked permissions; retrying with user prefix {}",
                    prefix_dir.display()
                ),
                progress_pct: Some(25),
            });
            let remaining = clamped_timeout
                .saturating_sub(started.elapsed())
                .max(MIN_INSTALL_TIMEOUT);
            let fallback_args = build_npm_install_args(package_name, Some(prefix_dir));
            let fb_inv = NpmInvocation {
                program: &program,
                prefix_args: &prefix_args,
                npm_args: &fallback_args,
                path_override: options.path_override.as_ref(),
                adapter_id,
                package_name,
                stage: "fallback_user_prefix",
                wait_timeout: remaining,
                kill_handle_slot: options.kill_handle_slot.as_ref(),
            };
            let (fb_code, fb_out, fb_err) = match run_npm_once(&fb_inv, &mut on_progress).await {
                Ok(res) => res,
                Err(e) => {
                    emit_failed(&mut on_progress, adapter_id, package_name, &e.to_string());
                    return Err(e);
                }
            };
            let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
            if fb_code == 0 {
                on_progress(InstallProgressEvent {
                    adapter_id,
                    package_name: package_name.to_owned(),
                    stage: "completed".to_owned(),
                    line: format!("Installed {package_name} into {}.", prefix_dir.display()),
                    progress_pct: Some(100),
                });
            } else {
                emit_failed(
                    &mut on_progress,
                    adapter_id,
                    package_name,
                    &format!("npm install exited with code {fb_code}"),
                );
            }
            return Ok(InstallAdapterResult {
                adapter_id,
                package_name: package_name.to_owned(),
                used_user_prefix: true,
                prefix_dir: Some(strip_verbatim_prefix(prefix_dir)),
                exit_code: fb_code,
                elapsed_ms,
                stdout_tail: fb_out,
                stderr_tail: fb_err,
            });
        }
    }

    let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    emit_failed(
        &mut on_progress,
        adapter_id,
        package_name,
        &format!("npm install exited with code {code}"),
    );
    Ok(InstallAdapterResult {
        adapter_id,
        package_name: package_name.to_owned(),
        used_user_prefix: false,
        prefix_dir: None,
        exit_code: code,
        elapsed_ms,
        stdout_tail,
        stderr_tail,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_accepts_only_exact_builtin_packages() {
        assert_eq!(
            validate_installable_package(AcpAdapterId::GeminiCli, None).unwrap(),
            "@google/gemini-cli"
        );
        assert_eq!(
            validate_installable_package(
                AcpAdapterId::ClaudeCode,
                Some("@agentclientprotocol/claude-agent-acp")
            )
            .unwrap(),
            "@agentclientprotocol/claude-agent-acp"
        );
        assert_eq!(
            validate_installable_package(AcpAdapterId::CodexCli, None).unwrap(),
            "@agentclientprotocol/codex-acp"
        );
        assert_eq!(
            validate_installable_package(AcpAdapterId::OpenCode, Some("opencode-ai")).unwrap(),
            "opencode-ai"
        );

        // Reject custom adapter, wrong adapter package, arbitrary packages, and shell metacharacters.
        for (id, pkg) in [
            (AcpAdapterId::Custom, None),
            (AcpAdapterId::Custom, Some("@google/gemini-cli")),
            (
                AcpAdapterId::GeminiCli,
                Some("@agentclientprotocol/codex-acp"),
            ),
            (AcpAdapterId::GeminiCli, Some("evil-pkg")),
            (
                AcpAdapterId::GeminiCli,
                Some("@google/gemini-cli; rm -rf /"),
            ),
            (
                AcpAdapterId::ClaudeCode,
                Some("@agentclientprotocol/claude-agent-acp && id"),
            ),
            (AcpAdapterId::CodexCli, Some("$(whoami)")),
            (AcpAdapterId::OpenCode, Some("`id`")),
            (
                AcpAdapterId::OpenCode,
                Some("--registry=https://evil.example"),
            ),
        ] {
            assert!(
                validate_installable_package(id, pkg).is_err(),
                "expected rejection for ({id:?}, {pkg:?})"
            );
        }
    }

    #[test]
    fn resolve_npm_launch_fails_closed_for_unresolvable_cmd_or_bat() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let cmd_path = tmp.path().join("npm.cmd");
        let bat_path = tmp.path().join("npm.bat");
        std::fs::write(&cmd_path, "@echo off\r\necho custom wrapper\r\n").unwrap();
        std::fs::write(&bat_path, "@echo off\r\necho custom wrapper\r\n").unwrap();

        assert!(resolve_npm_launch(&cmd_path, &[]).is_err());
        assert!(resolve_npm_launch(&bat_path, &[]).is_err());
    }

    #[test]
    fn resolve_npm_launch_resolves_confined_npm_cli_js_fallback() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let cmd_path = tmp.path().join("npm.cmd");
        let cli_dir = tmp.path().join("node_modules/npm/bin");
        std::fs::create_dir_all(&cli_dir).unwrap();
        let cli_js = cli_dir.join("npm-cli.js");
        std::fs::write(&cli_js, "// mock npm\n").unwrap();
        let node_exe = tmp.path().join("node.exe");
        std::fs::write(&node_exe, "mock node").unwrap();
        // Modern npm.cmd format where quoted SET doesn't start token with `%~dp0\`
        std::fs::write(
            &cmd_path,
            "@ECHO off\r\nSET \"NPM_CLI_JS=%~dp0\\node_modules\\npm\\bin\\npm-cli.js\"\r\n",
        )
        .unwrap();

        let (prog, args) = resolve_npm_launch(&cmd_path, &[]).expect("fallback resolves");
        assert_eq!(prog, strip_verbatim_prefix(&node_exe));
        assert_eq!(
            args,
            vec![
                strip_verbatim_prefix(&std::fs::canonicalize(&cli_js).unwrap())
                    .display()
                    .to_string()
            ]
        );
    }

    #[test]
    fn npm_argv_builder_uses_fixed_non_shell_arguments() {
        assert_eq!(
            build_npm_install_args("@google/gemini-cli", None),
            vec![
                "install",
                "-g",
                "--no-fund",
                "--no-audit",
                "@google/gemini-cli"
            ]
        );
        let prefix = Path::new("/tmp/custom-npm-prefix");
        assert_eq!(
            build_npm_install_args("opencode-ai", Some(prefix)),
            vec![
                "install",
                "-g",
                "--no-fund",
                "--no-audit",
                "--prefix",
                "/tmp/custom-npm-prefix",
                "opencode-ai",
            ]
        );
    }

    #[test]
    fn permission_error_detection_matches_unix_and_windows_errors() {
        assert!(is_permission_install_error("npm ERR! code EACCES", ""));
        assert!(is_permission_install_error(
            "",
            "EPERM: operation not permitted"
        ));
        assert!(is_permission_install_error("Permission denied", ""));
        assert!(is_permission_install_error("Access is denied.", ""));
        assert!(!is_permission_install_error("ETIMEDOUT registry", ""));
    }

    #[test]
    fn timeout_clamping_bounds_install_duration() {
        assert_eq!(clamp_install_timeout(None), DEFAULT_INSTALL_TIMEOUT);
        assert_eq!(clamp_install_timeout(Some(100)), MIN_INSTALL_TIMEOUT);
        assert_eq!(
            clamp_install_timeout(Some(999_999_999)),
            MAX_INSTALL_TIMEOUT
        );
        assert_eq!(clamp_install_timeout(Some(45_000)), Duration::from_secs(45));
    }

    #[tokio::test]
    async fn install_builtin_adapter_reports_node_runtime_missing_when_npm_absent() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let opts = InstallOptions::with_search_dirs(vec![tmp.path().to_path_buf()], None);
        let mut events = Vec::new();
        let err = install_builtin_adapter(AcpAdapterId::GeminiCli, &opts, |ev| events.push(ev))
            .await
            .expect_err("missing npm must fail closed");
        assert!(
            is_node_runtime_missing_error(&err),
            "expected node runtime missing classification, got: {err}"
        );
        assert!(err.to_string().contains(ACP_NODE_RUNTIME_MISSING_CODE));
        assert!(events.iter().any(|ev| ev.stage == "failed"));
    }
}
