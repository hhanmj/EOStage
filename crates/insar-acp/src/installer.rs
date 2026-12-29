//! Strictly allowlisted, shell-free 1-click installer for built-in ACP adapters.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::adapters::{validate_installable_package, AcpAdapterId};
use crate::discovery::{find_binary_in_dirs, find_npm_binary, resolve_windows_cmd_launch};
use crate::transport::redact_sensitive_text;
use crate::{strip_verbatim_prefix, AcpError, AcpResult};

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

#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub requested_package: Option<String>,
    pub timeout: Duration,
    pub search_dirs: Vec<PathBuf>,
    pub path_override: Option<OsString>,
    pub user_prefix_dir: Option<PathBuf>,
}

impl InstallOptions {
    pub fn with_search_dirs(search_dirs: Vec<PathBuf>, path_override: Option<OsString>) -> Self {
        Self {
            requested_package: None,
            timeout: DEFAULT_INSTALL_TIMEOUT,
            search_dirs,
            path_override,
            user_prefix_dir: default_user_npm_prefix(),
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
/// invoking a shell (`sh -c` or `cmd /c`).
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
            let cli_js = dir
                .join("node_modules")
                .join("npm")
                .join("bin")
                .join("npm-cli.js");
            if cli_js.is_file() {
                let colocated_node = dir.join("node.exe");
                let node_opt = if colocated_node.is_file() {
                    Some(strip_verbatim_prefix(&colocated_node))
                } else {
                    find_binary_in_dirs("node", search_dirs)
                };
                if let Some(node_exe) = node_opt {
                    return Ok((
                        node_exe,
                        vec![strip_verbatim_prefix(&cli_js).display().to_string()],
                    ));
                }
            }
        }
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

#[cfg(unix)]
fn kill_process_group(pgid: Option<i32>) {
    if let Some(pg) = pgid {
        if pg > 1 && pg != unsafe { libc::getpgrp() } {
            unsafe {
                libc::kill(-(pg as libc::pid_t), libc::SIGKILL);
            }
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
}

async fn run_npm_once<F>(
    inv: &NpmInvocation<'_>,
    on_progress: &mut F,
) -> AcpResult<(i32, String, String)>
where
    F: FnMut(InstallProgressEvent) + Send,
{
    let mut cmd = Command::new(inv.program);
    cmd.args(inv.prefix_args)
        .args(inv.npm_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(path) = inv.path_override {
        cmd.env("PATH", path);
    }
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

    let mut child = cmd.spawn().map_err(|e| {
        AcpError::InvalidExecutable(format!(
            "failed to spawn npm '{}': {e}",
            inv.program.display()
        ))
    })?;

    #[cfg(unix)]
    let pgid = child
        .id()
        .and_then(|p| i32::try_from(p).ok())
        .filter(|&p| p > 1 && p != unsafe { libc::getpgrp() });

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (tx, mut rx) = mpsc::channel::<(bool, String)>(128);

    let stdout_task = stdout.map(|s| {
        let tx_c = tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(s).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx_c.send((false, line)).await.is_err() {
                    break;
                }
            }
        })
    });
    let stderr_task = stderr.map(|s| {
        let tx_c = tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(s).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx_c.send((true, line)).await.is_err() {
                    break;
                }
            }
        })
    });
    drop(tx);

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
        child.wait().await
    };

    let status = match timeout(inv.wait_timeout, drain_fut).await {
        Ok(res) => res?,
        Err(_) => {
            #[cfg(unix)]
            kill_process_group(pgid);
            let _ = child.kill().await;
            let _ = child.wait().await;
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            return Err(AcpError::Timeout {
                operation: "npm install",
                timeout_ms: inv.wait_timeout.as_millis().min(u64::MAX as u128) as u64,
            });
        }
    };

    if let Some(t) = stdout_task {
        let _ = t.await;
    }
    if let Some(t) = stderr_task {
        let _ = t.await;
    }

    Ok((status.code().unwrap_or(-1), stdout_tail, stderr_tail))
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
    let npm_path = find_npm_binary(&options.search_dirs).ok_or_else(|| {
        AcpError::InvalidExecutable(
            "npm was not found in PATH or standard Node.js install locations".to_owned(),
        )
    })?;
    let (program, prefix_args) = resolve_npm_launch(&npm_path, &options.search_dirs)?;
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
    };
    let (code, stdout_tail, stderr_tail) = run_npm_once(&global_inv, &mut on_progress).await?;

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
            std::fs::create_dir_all(prefix_dir)?;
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
            };
            let (fb_code, fb_out, fb_err) = run_npm_once(&fb_inv, &mut on_progress).await?;
            let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
            let stage = if fb_code == 0 { "completed" } else { "failed" };
            on_progress(InstallProgressEvent {
                adapter_id,
                package_name: package_name.to_owned(),
                stage: stage.to_owned(),
                line: if fb_code == 0 {
                    format!("Installed {package_name} into {}.", prefix_dir.display())
                } else {
                    format!("npm install exited with code {fb_code}")
                },
                progress_pct: (fb_code == 0).then_some(100),
            });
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
    on_progress(InstallProgressEvent {
        adapter_id,
        package_name: package_name.to_owned(),
        stage: "failed".to_owned(),
        line: format!("npm install exited with code {code}"),
        progress_pct: None,
    });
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
}
