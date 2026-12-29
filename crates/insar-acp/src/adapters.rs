//! Built-in local ACP adapter specifications and custom executable validation.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{strip_verbatim_prefix, AcpError, AcpResult};

pub const MAX_CUSTOM_EXECUTABLE_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpAdapterId {
    GeminiCli,
    ClaudeCode,
    CodexCli,
    OpenCode,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpAdapterSpec {
    pub id: AcpAdapterId,
    pub display_name: &'static str,
    pub binary_names: &'static [&'static str],
    pub fallback_cli_names: &'static [&'static str],
    pub default_args: &'static [&'static str],
    pub legacy_args: &'static [&'static str],
    pub npm_package: Option<&'static str>,
    pub install_hint: &'static str,
}

pub fn builtin_adapters() -> Vec<AcpAdapterSpec> {
    vec![
        AcpAdapterSpec {
            id: AcpAdapterId::GeminiCli,
            display_name: "Gemini CLI",
            binary_names: &["gemini"],
            fallback_cli_names: &[],
            default_args: &["--acp"],
            legacy_args: &["--experimental-acp"],
            npm_package: Some("@google/gemini-cli"),
            install_hint: "npm i -g @google/gemini-cli",
        },
        AcpAdapterSpec {
            id: AcpAdapterId::ClaudeCode,
            display_name: "Claude Code",
            binary_names: &["claude-agent-acp"],
            fallback_cli_names: &["claude"],
            default_args: &[],
            legacy_args: &[],
            npm_package: Some("@agentclientprotocol/claude-agent-acp"),
            install_hint: "npm i -g @agentclientprotocol/claude-agent-acp",
        },
        AcpAdapterSpec {
            id: AcpAdapterId::CodexCli,
            display_name: "Codex CLI",
            binary_names: &["codex-acp"],
            fallback_cli_names: &["codex"],
            default_args: &[],
            legacy_args: &[],
            npm_package: Some("@agentclientprotocol/codex-acp"),
            install_hint: "npm i -g @agentclientprotocol/codex-acp",
        },
        AcpAdapterSpec {
            id: AcpAdapterId::OpenCode,
            display_name: "OpenCode",
            binary_names: &["opencode"],
            fallback_cli_names: &[],
            default_args: &["acp"],
            legacy_args: &[],
            npm_package: Some("opencode-ai"),
            install_hint: "npm i -g opencode-ai",
        },
    ]
}

/// Strictly validates that an installation request targets one of the built-in
/// official adapter packages. Never returns caller-supplied strings; always
/// returns the static allowlisted `&'static str` package spec.
pub fn validate_installable_package(
    adapter_id: AcpAdapterId,
    requested_package: Option<&str>,
) -> AcpResult<&'static str> {
    if adapter_id == AcpAdapterId::Custom {
        return Err(AcpError::InvalidExecutable(
            "custom adapters cannot be auto-installed".to_owned(),
        ));
    }
    let spec = builtin_adapters()
        .into_iter()
        .find(|s| s.id == adapter_id)
        .ok_or_else(|| AcpError::InvalidExecutable(format!("unknown adapter '{adapter_id:?}'")))?;
    let allowed = spec.npm_package.ok_or_else(|| {
        AcpError::InvalidExecutable(format!(
            "adapter '{adapter_id:?}' does not have an installable npm package"
        ))
    })?;
    if let Some(raw) = requested_package {
        let trimmed = raw.trim();
        if trimmed != allowed {
            return Err(AcpError::InvalidExecutable(format!(
                "package '{raw}' is not in the built-in allowlist for '{adapter_id:?}'"
            )));
        }
    }
    Ok(allowed)
}

const DISALLOWED_EXACT_STEMS: &[&str] = &[
    "sh",
    "dash",
    "fish",
    "csh",
    "tcsh",
    "nu",
    "elvish",
    "env",
    "cmd",
    "powershell",
    "pwsh",
    "mshta",
    "rundll32",
    "wscript",
    "cscript",
    "osascript",
];

const DISALLOWED_PREFIX_STEMS: &[&str] = &["bash", "zsh", "ksh", "wsl"];

fn matches_shell_prefix(stem: &str, prefix: &str) -> bool {
    match stem.strip_prefix(prefix) {
        Some("") => true,
        Some(rest) => {
            rest.starts_with(['-', '.', '_'])
                || rest.as_bytes().first().is_some_and(u8::is_ascii_digit)
        }
        None => false,
    }
}

fn is_disallowed_shell_or_host(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    DISALLOWED_EXACT_STEMS.contains(&stem)
        || DISALLOWED_PREFIX_STEMS
            .iter()
            .any(|&p| matches_shell_prefix(stem, p))
}

fn is_inline_eval_flag(arg: &str) -> bool {
    let lower = arg.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "-c" | "-e" | "--eval" | "/c" | "-command" | "-encodedcommand" | "-enc"
    ) || lower.starts_with("--eval=")
        || lower.starts_with("-command=")
        || lower.starts_with("-encodedcommand=")
}

/// Validates a custom ACP executable and returns `(canonical_path, sha256_prefix_16)`.
pub fn validate_custom_executable(path: &Path, args: &[String]) -> AcpResult<(PathBuf, String)> {
    if !path.is_absolute() {
        return Err(AcpError::InvalidExecutable(
            "executable must be absolute".to_owned(),
        ));
    }
    for arg in args {
        if arg.contains('\0') {
            return Err(AcpError::InvalidExecutable(
                "args must not contain NUL".to_owned(),
            ));
        }
        if is_inline_eval_flag(arg) {
            return Err(AcpError::InvalidExecutable(format!(
                "inline eval flag '{arg}' disallowed"
            )));
        }
    }
    let canonical = strip_verbatim_prefix(
        &std::fs::canonicalize(path).map_err(|e| AcpError::InvalidExecutable(e.to_string()))?,
    );
    let meta =
        std::fs::metadata(&canonical).map_err(|e| AcpError::InvalidExecutable(e.to_string()))?;
    if !meta.is_file() {
        return Err(AcpError::InvalidExecutable(
            "executable must be a file".to_owned(),
        ));
    }
    if meta.len() > MAX_CUSTOM_EXECUTABLE_BYTES {
        return Err(AcpError::InvalidExecutable(format!(
            "executable size {} exceeds {} byte cap",
            meta.len(),
            MAX_CUSTOM_EXECUTABLE_BYTES
        )));
    }
    #[cfg(windows)]
    {
        let is_exe = canonical
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
        if !is_exe {
            return Err(AcpError::InvalidExecutable(
                "Windows custom executable must end in .exe".to_owned(),
            ));
        }
    }
    if let Some(name) = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| is_disallowed_shell_or_host(n))
    {
        return Err(AcpError::InvalidExecutable(format!(
            "shell or script host '{name}' disallowed"
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode();
        if mode & 0o002 != 0 {
            return Err(AcpError::InvalidExecutable(
                "executable is world-writable".to_owned(),
            ));
        }
        if mode & 0o111 == 0 {
            return Err(AcpError::InvalidExecutable(
                "file is not executable".to_owned(),
            ));
        }
        if let Some(parent) = canonical.parent() {
            let pmeta = std::fs::metadata(parent)
                .map_err(|e| AcpError::InvalidExecutable(e.to_string()))?;
            if pmeta.permissions().mode() & 0o002 != 0 {
                return Err(AcpError::InvalidExecutable(
                    "executable parent directory is world-writable".to_owned(),
                ));
            }
        }
    }
    let mut file = File::open(&canonical)?;
    let mut hasher = Sha256::new();
    let mut chunk = [0u8; 8192];
    let mut total_read = 0u64;
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        total_read = total_read.saturating_add(n as u64);
        if total_read > MAX_CUSTOM_EXECUTABLE_BYTES {
            return Err(AcpError::InvalidExecutable(
                "executable exceeded maximum hash size".to_owned(),
            ));
        }
        hasher.update(&chunk[..n]);
    }
    Ok((
        canonical,
        hex::encode(hasher.finalize()).chars().take(16).collect(),
    ))
}
