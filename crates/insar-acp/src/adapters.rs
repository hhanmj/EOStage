//! Built-in local ACP adapter specifications and custom executable validation.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{AcpError, AcpResult};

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
            install_hint: "npm i -g @google/gemini-cli",
        },
        AcpAdapterSpec {
            id: AcpAdapterId::ClaudeCode,
            display_name: "Claude Code",
            binary_names: &["claude-agent-acp"],
            fallback_cli_names: &["claude"],
            default_args: &[],
            legacy_args: &[],
            install_hint: "npm i -g @agentclientprotocol/claude-agent-acp",
        },
        AcpAdapterSpec {
            id: AcpAdapterId::CodexCli,
            display_name: "Codex CLI",
            binary_names: &["codex-acp"],
            fallback_cli_names: &["codex"],
            default_args: &[],
            legacy_args: &[],
            install_hint: "npm i -g @agentclientprotocol/codex-acp",
        },
        AcpAdapterSpec {
            id: AcpAdapterId::OpenCode,
            display_name: "OpenCode",
            binary_names: &["opencode"],
            fallback_cli_names: &[],
            default_args: &["acp"],
            legacy_args: &[],
            install_hint: "https://opencode.ai/docs",
        },
    ]
}

const DISALLOWED_SHELLS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "fish",
    "cmd",
    "cmd.exe",
    "powershell",
    "powershell.exe",
    "pwsh",
    "pwsh.exe",
];

/// Validates a custom ACP executable and returns `(canonical_path, sha256_prefix_16)`.
pub fn validate_custom_executable(path: &Path, args: &[String]) -> AcpResult<(PathBuf, String)> {
    if !path.is_absolute() {
        return Err(AcpError::InvalidExecutable(
            "executable must be absolute".to_owned(),
        ));
    }
    if args.iter().any(|a| a.contains('\0')) {
        return Err(AcpError::InvalidExecutable(
            "args must not contain NUL".to_owned(),
        ));
    }
    let canonical =
        std::fs::canonicalize(path).map_err(|e| AcpError::InvalidExecutable(e.to_string()))?;
    let meta =
        std::fs::metadata(&canonical).map_err(|e| AcpError::InvalidExecutable(e.to_string()))?;
    if !meta.is_file() {
        return Err(AcpError::InvalidExecutable(
            "executable must be a file".to_owned(),
        ));
    }
    if let Some(name) = canonical.file_name().and_then(|n| n.to_str()) {
        let lower = name.to_ascii_lowercase();
        if DISALLOWED_SHELLS.iter().any(|&s| s == lower) {
            return Err(AcpError::InvalidExecutable(format!(
                "shell '{name}' disallowed"
            )));
        }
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
    }
    let mut file = File::open(&canonical)?;
    let mut hasher = Sha256::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        hasher.update(&chunk[..n]);
    }
    Ok((
        canonical,
        hex::encode(hasher.finalize()).chars().take(16).collect(),
    ))
}
