//! Controlled local scientific compute (`geo_compute`) contracts, security
//! validators, truncation receipt parity, numeric health summaries, and
//! host-owned append-only lineage hashing.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use thiserror::Error;
use zip::ZipArchive;

use crate::compute_target::EnvFingerprint;

pub const DEFAULT_GEO_COMPUTE_TIMEOUT_SEC: u64 = 300;
pub const MIN_GEO_COMPUTE_TIMEOUT_SEC: u64 = 5;
pub const MAX_GEO_COMPUTE_TIMEOUT_SEC: u64 = 1_800;
pub const MAX_GEO_COMPUTE_ARGS: usize = 32;
pub const MAX_GEO_COMPUTE_SCRIPT_BYTES: usize = 2 * 1024 * 1024;
pub const DEFAULT_MAX_SCRATCH_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2 GiB
pub const DEFAULT_MAX_SCRATCH_FILES: usize = 512;
/// Maximum size of a single pre-existing output file backed up before execution
/// so it can be restored if post-flight physics guard blocks an overwrite (16 MiB).
pub const MAX_QUARANTINE_BACKUP_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum cumulative bytes backed up in `.pre_run_backup` across a single run (64 MiB).
pub const MAX_QUARANTINE_BACKUP_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

/// Safe default worker memory limit in MiB (`4096 MiB`).
pub const DEFAULT_GEO_COMPUTE_MAX_MEMORY_MB: u64 = 4_096;
/// Lower bound for worker memory limit in MiB (`128 MiB`).
pub const MIN_GEO_COMPUTE_MAX_MEMORY_MB: u64 = 128;
/// Hard ceiling for worker memory limit in MiB (`16384 MiB`).
pub const MAX_GEO_COMPUTE_MAX_MEMORY_MB: u64 = 16_384;
/// Structured termination reason emitted when a worker exceeds its memory limit.
pub const MEMORY_LIMIT_EXCEEDED_REASON: &str = "MEMORY_LIMIT_EXCEEDED";
/// Canonical schema identifier for worker-emitted provenance sidecars.
pub const WORKER_LINEAGE_SIDECAR_SCHEMA: &str = "eostage.worker-lineage-sidecar.v1";
/// Canonical filename inside `EOSTAGE_OUTPUTS_DIR` for worker lineage handoff.
pub const WORKER_LINEAGE_SIDECAR_FILENAME: &str = ".eostage_lineage_sidecar.json";
/// Hard host-side size ceiling for `.eostage_lineage_sidecar.json` (1 MiB).
pub const MAX_WORKER_LINEAGE_SIDECAR_BYTES: u64 = 1024 * 1024;
const MAX_SIDECAR_INPUTS: usize = 256;
const MAX_SIDECAR_OUTPUTS: usize = 256;
const MAX_SIDECAR_CHECKS: usize = 512;
const MAX_SIDECAR_PARAM_KEYS: usize = 64;
const MAX_SIDECAR_PARAM_BYTES: usize = 32 * 1024;
const MAX_SIDECAR_STATS_BYTES: usize = 4 * 1024;

// OS ABI `O_NOFOLLOW` constants (no extra `libc` dependency in `insar-agent`).
#[cfg(all(
    target_os = "linux",
    any(
        target_arch = "arm",
        target_arch = "aarch64",
        target_arch = "m68k",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    )
))]
const UNIX_O_NOFOLLOW: i32 = 0x0000_8000;

#[cfg(all(
    target_os = "linux",
    not(any(
        target_arch = "arm",
        target_arch = "aarch64",
        target_arch = "m68k",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    ))
))]
const UNIX_O_NOFOLLOW: i32 = 0x0002_0000;

#[cfg(all(
    target_os = "android",
    any(target_arch = "arm", target_arch = "aarch64")
))]
const UNIX_O_NOFOLLOW: i32 = 0x0000_8000;

#[cfg(all(
    target_os = "android",
    any(target_arch = "x86", target_arch = "x86_64")
))]
const UNIX_O_NOFOLLOW: i32 = 0x0002_0000;

#[cfg(all(target_os = "android", target_arch = "riscv64"))]
const UNIX_O_NOFOLLOW: i32 = 0x0040_0000;

#[cfg(any(target_os = "solaris", target_os = "illumos"))]
const UNIX_O_NOFOLLOW: i32 = 0x0002_0000;

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd"
))]
const UNIX_O_NOFOLLOW: i32 = 0x0000_0100;

/// Hard zip-bomb bounds for inspecting archive outputs or inputs.
pub const MAX_ARCHIVE_UNCOMPRESSED_BYTES: u64 = 1024 * 1024 * 1024; // 1 GiB
pub const MAX_ARCHIVE_ENTRIES: usize = 10_000;

/// Kill switch environment variable to disable `geo_compute` registration.
pub const DISABLE_GEO_COMPUTE_ENV: &str = "EOSTAGE_DISABLE_GEO_COMPUTE";

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum GeoComputeError {
    #[error("invalid geo_compute input: {0}")]
    InvalidInput(String),
    #[error("security guard rejected value: {0}")]
    SecurityRejected(String),
    #[error("archive exceeds safety limits: {0}")]
    ArchiveLimitExceeded(String),
    #[error("lineage verification failed: {0}")]
    LineageCorrupt(String),
    #[error("io error: {0}")]
    Io(String),
}

impl From<std::io::Error> for GeoComputeError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

#[derive(Debug, Default, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GeoComputeInput {
    pub workspace_id: String,
    pub script_rel_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_name: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub input_mounts: Vec<String>,
    #[serde(default = "default_timeout_sec")]
    pub timeout_sec: u64,
    #[serde(default = "default_auto_inspect")]
    pub auto_inspect: bool,
    #[serde(default)]
    pub allow_constant_mask: bool,
    #[serde(default)]
    pub readonly_verify: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_memory_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

fn default_timeout_sec() -> u64 {
    DEFAULT_GEO_COMPUTE_TIMEOUT_SEC
}

fn default_auto_inspect() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeoComputeStatus {
    Succeeded,
    Failed,
    TimedOut,
    Cancelled,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeoComputeScriptInfo {
    pub rel_path: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeoComputeLogs {
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
    #[serde(default)]
    pub complete: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_log_rel_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeoComputeStats {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p2: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p50: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p98: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeoComputeHealthCheck {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crs: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shape: Vec<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dtype: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nodata: Option<f64>,
    pub valid_fraction: f64,
    pub nan_fraction: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<GeoComputeStats>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeoComputeQuicklook {
    pub artifact_id: String,
    pub png_rel_path: String,
    pub width: u32,
    pub height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bbox_wgs84: Option<[f64; 4]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeoComputeArtifact {
    pub rel_path: String,
    pub uri: String,
    pub kind: String,
    pub size_bytes: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint_strategy: Option<crate::lineage_fingerprint::FingerprintStrategy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health_check: Option<GeoComputeHealthCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quicklook: Option<GeoComputeQuicklook>,
}

/// Record of a dirty or associated output quarantined when post-flight physics
/// guard blocks a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuarantinedArtifact {
    pub original_rel_path: String,
    pub quarantined_rel_path: String,
    /// One of `"moved_new_output"`, `"overwritten_small_restored"`,
    /// `"overwritten_small_restore_failed"`, `"overwritten_large_unrestorable"`,
    /// `"deleted_small_restored"`, or `"deleted_small_restore_failed"`.
    pub action: String,
    #[serde(default)]
    pub restored_original: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeoComputeOutput {
    pub run_id: String,
    pub workspace_id: String,
    pub target_id: String,
    pub status: GeoComputeStatus,
    pub exit_code: i32,
    pub duration_ms: u64,
    pub script: GeoComputeScriptInfo,
    pub env_fingerprint: EnvFingerprint,
    pub logs: GeoComputeLogs,
    pub artifacts: Vec<GeoComputeArtifact>,
    pub lineage_entry_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physics_guard: Option<crate::physics_guard::PhysicsGuardReport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quarantined_artifacts: Vec<QuarantinedArtifact>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quarantine_diagnostics: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persistence_error: Option<String>,
}

impl GeoComputeOutput {
    /// Formats a compact observation summary for agent consumption.
    /// When `physics_guard` passed with zero findings, omits the physics-guard
    /// warning block completely to avoid noisy empty sections.
    pub fn compact_observation_summary(&self) -> String {
        let status_label = match self.status {
            GeoComputeStatus::Succeeded => "succeeded",
            GeoComputeStatus::Failed => "failed",
            GeoComputeStatus::TimedOut => "timed_out",
            GeoComputeStatus::Cancelled => "cancelled",
        };
        let mut lines = vec![format!(
            "geo_compute run={} status={} exit_code={} duration_ms={} artifacts={}",
            self.run_id,
            status_label,
            self.exit_code,
            self.duration_ms,
            self.artifacts.len()
        )];

        if let Some(pg) = &self.physics_guard {
            if !pg.passed || !pg.findings.is_empty() {
                let state = if pg.has_blocking() {
                    "blocked"
                } else if !pg.passed {
                    "failed"
                } else {
                    "warnings"
                };
                let rules = pg.rule_ids().join(", ");
                lines.push(format!(
                    "physics_guard: {} ({} findings: {})",
                    state,
                    pg.findings.len(),
                    rules
                ));
            }
        }

        if !self.quarantined_artifacts.is_empty() {
            let items: Vec<String> = self
                .quarantined_artifacts
                .iter()
                .map(|q| {
                    if q.restored_original {
                        format!(
                            "{} -> {} [restored]",
                            q.original_rel_path, q.quarantined_rel_path
                        )
                    } else {
                        format!("{} -> {}", q.original_rel_path, q.quarantined_rel_path)
                    }
                })
                .collect();
            lines.push(format!("quarantined: {}", items.join("; ")));
        }

        if !self.quarantine_diagnostics.is_empty() {
            lines.push(format!(
                "quarantine_diagnostics: {}",
                self.quarantine_diagnostics.join("; ")
            ));
        }

        if let Some(err) = &self.persistence_error {
            lines.push(format!("persistence_error: {err}"));
        }

        lines.join("\n")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineageInput {
    pub alias: String,
    pub uri: String,
    pub access: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LineageOutput {
    pub rel_path: String,
    pub sha256: String,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint_strategy: Option<crate::lineage_fingerprint::FingerprintStrategy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_fraction: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crs: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct LineageEntry {
    pub schema_version: u32,
    pub lineage_entry_id: String,
    pub run_id: String,
    pub workspace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub timestamp_utc: String,
    pub target_id: String,
    pub inputs: Vec<LineageInput>,
    pub script: GeoComputeScriptInfo,
    pub args: Vec<String>,
    pub env_fingerprint: EnvFingerprint,
    pub exit_code: i32,
    pub duration_ms: u64,
    pub outputs: Vec<LineageOutput>,
    pub prev_entry_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_runner_meta: Option<crate::script_artifact::CodeRunnerLineageMeta>,
}

/// JSON Schema describing the `geo_compute` tool input for model wire calls.
pub fn geo_compute_tool_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["workspace_id", "script_rel_path"],
        "properties": {
            "workspace_id": {
                "type": "string",
                "minLength": 1,
                "description": "Target workspace identifier."
            },
            "script_rel_path": {
                "type": "string",
                "minLength": 1,
                "description": "Relative Python path under workspace scripts/ or scratch/ (e.g. 'scripts/ndvi_diff.py'). Must not contain '..'."
            },
            "script_content": {
                "type": "string",
                "description": "Optional UTF-8 Python source. Atomically written in place to script_rel_path before execution."
            },
            "env_name": {
                "type": "string",
                "description": "Optional Conda/uv/venv environment name from detected toolchains."
            },
            "args": {
                "type": "array",
                "items": { "type": "string" },
                "maxItems": MAX_GEO_COMPUTE_ARGS
            },
            "input_mounts": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Workspace DataMount aliases to inject as read-only path map into EOSTAGE_MOUNTS_JSON."
            },
            "timeout_sec": {
                "type": "integer",
                "minimum": MIN_GEO_COMPUTE_TIMEOUT_SEC,
                "maximum": MAX_GEO_COMPUTE_TIMEOUT_SEC,
                "default": DEFAULT_GEO_COMPUTE_TIMEOUT_SEC
            },
            "auto_inspect": {
                "type": "boolean",
                "default": true,
                "description": "Run numeric health checks and quicklook inspection for new or modified outputs."
            },
            "allow_constant_mask": {
                "type": "boolean",
                "default": false,
                "description": "Set true when a uniform constant mask or single-class discrete raster output is scientifically expected (exempts CONSTANT_ARRAY from PHY-OPT-003 while still blocking ALL_NODATA and MISSING_CRS)."
            },
            "readonly_verify": {
                "type": "boolean",
                "default": false,
                "description": "Execute inside an isolated ephemeral read-only verification sandbox without writing workspace scripts, outputs, run logs, or lineage."
            },
            "max_memory_mb": {
                "type": "integer",
                "minimum": MIN_GEO_COMPUTE_MAX_MEMORY_MB,
                "maximum": MAX_GEO_COMPUTE_MAX_MEMORY_MB,
                "default": DEFAULT_GEO_COMPUTE_MAX_MEMORY_MB,
                "description": "Maximum resident memory budget in MiB for the local Geo-Python worker."
            },
            "target": {
                "type": "string",
                "enum": ["local"],
                "description": "Compute execution target (currently only 'local')."
            }
        }
    })
}

/// Validates a relative script path confined to `scripts/` or `scratch/`.
pub fn validate_script_rel_path(rel_path: &str) -> Result<String, GeoComputeError> {
    let trimmed = rel_path.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return Err(GeoComputeError::InvalidInput(
            "script_rel_path must be 1..=512 bytes".into(),
        ));
    }
    if trimmed.chars().any(char::is_control) || trimmed.contains('\\') {
        return Err(GeoComputeError::InvalidInput(
            "script_rel_path contains invalid characters or backslashes".into(),
        ));
    }
    if trimmed.starts_with('/') {
        return Err(GeoComputeError::InvalidInput(
            "script_rel_path must be relative to the workspace root".into(),
        ));
    }
    let path = Path::new(trimmed);
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_str().ok_or_else(|| {
                    GeoComputeError::InvalidInput("script_rel_path must be valid UTF-8".into())
                })?;
                if s.is_empty() {
                    return Err(GeoComputeError::InvalidInput(
                        "script_rel_path contains empty segment".into(),
                    ));
                }
                parts.push(s);
            }
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(GeoComputeError::SecurityRejected(
                    "script_rel_path must not contain traversal or root components".into(),
                ));
            }
        }
    }
    if parts.len() < 2 || !matches!(parts[0], "scripts" | "scratch") {
        return Err(GeoComputeError::SecurityRejected(
            "script_rel_path must reside inside scripts/ or scratch/".into(),
        ));
    }
    let filename = parts[parts.len() - 1];
    if !filename.ends_with(".py") || filename.starts_with('.') {
        return Err(GeoComputeError::InvalidInput(
            "script_rel_path must target a visible .py file".into(),
        ));
    }
    Ok(parts.join("/"))
}

/// Rejects GDAL virtual filesystem paths (`/vsi*`) and remote URL schemes in
/// script arguments.
pub fn reject_remote_or_vsi_arg(arg: &str) -> Result<(), GeoComputeError> {
    if arg.chars().any(char::is_control) {
        return Err(GeoComputeError::SecurityRejected(
            "script argument contains control characters".into(),
        ));
    }
    let lower = arg.trim().to_ascii_lowercase();
    if lower.contains("/vsicurl")
        || lower.contains("/vsis3")
        || lower.contains("/vsigs")
        || lower.contains("/vsiaz")
        || lower.contains("/vsihdfs")
        || lower.contains("/vsizip")
        || lower.contains("/vsioss")
        || lower.contains("/vsitar")
        || lower.starts_with("/vsi")
    {
        return Err(GeoComputeError::SecurityRejected(
            "GDAL /vsi* virtual filesystem paths are not allowed in geo_compute arguments".into(),
        ));
    }
    for scheme in [
        "http://", "https://", "ftp://", "s3://", "gs://", "az://", "file://", "ssh://",
    ] {
        if lower.contains(scheme) {
            return Err(GeoComputeError::SecurityRejected(
                "remote or file:// URLs are not allowed in geo_compute arguments; use input_mounts"
                    .into(),
            ));
        }
    }
    Ok(())
}

/// Returns `true` when an environment variable key must never be forwarded
/// into or injected by a `geo_compute` subprocess.
pub fn is_blocked_env_key(key: &str) -> bool {
    let upper = key.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return true;
    }
    const BLOCKED_PREFIXES: &[&str] = &[
        "EOSTAGE_",
        "EARTHDATA_",
        "CDSE_",
        "GEE_",
        "AWS_",
        "OPENAI_",
        "ANTHROPIC_",
        "AZURE_",
        "GCP_",
        "GEMINI_",
        "DYLD_",
        "LD_",
        "PYTHON",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "FTP_PROXY",
        "NO_PROXY",
    ];
    if BLOCKED_PREFIXES.iter().any(|p| upper.starts_with(p)) {
        return true;
    }
    matches!(
        upper.as_str(),
        "GOOGLE_APPLICATION_CREDENTIALS"
            | "NETRC"
            | "SSH_AUTH_SOCK"
            | "GIT_ASKPASS"
            | "TOKEN"
            | "API_KEY"
            | "SECRET_KEY"
    )
}

/// Validates a complete `GeoComputeInput` before any disk write or execution.
pub fn validate_geo_compute_input(input: &GeoComputeInput) -> Result<String, GeoComputeError> {
    let ws = input.workspace_id.trim();
    if ws.is_empty()
        || ws.len() > 128
        || ws.chars().any(char::is_control)
        || ws.contains('/')
        || ws.contains('\\')
        || ws.contains("..")
    {
        return Err(GeoComputeError::InvalidInput(
            "workspace_id is invalid".into(),
        ));
    }
    let normalized_script = validate_script_rel_path(&input.script_rel_path)?;
    if !matches!(input.target.as_deref(), None | Some("local")) {
        return Err(GeoComputeError::SecurityRejected(
            "geo_compute allows only local execution target".into(),
        ));
    }
    if input.readonly_verify && input.script_content.is_some() {
        return Err(GeoComputeError::SecurityRejected(
            "readonly_verify forbids inline script_content".into(),
        ));
    }
    if let Some(content) = input.script_content.as_deref() {
        if content.len() > MAX_GEO_COMPUTE_SCRIPT_BYTES {
            return Err(GeoComputeError::InvalidInput(
                "script_content exceeds 2 MiB limit".into(),
            ));
        }
        if content.contains('\0') {
            return Err(GeoComputeError::SecurityRejected(
                "script_content contains NUL byte".into(),
            ));
        }
    }
    if !(MIN_GEO_COMPUTE_TIMEOUT_SEC..=MAX_GEO_COMPUTE_TIMEOUT_SEC).contains(&input.timeout_sec) {
        return Err(GeoComputeError::InvalidInput(format!(
            "timeout_sec must be within {MIN_GEO_COMPUTE_TIMEOUT_SEC}..={MAX_GEO_COMPUTE_TIMEOUT_SEC}"
        )));
    }
    validate_max_memory_mb(input.max_memory_mb)?;
    if input.args.len() > MAX_GEO_COMPUTE_ARGS {
        return Err(GeoComputeError::InvalidInput(format!(
            "args must contain at most {MAX_GEO_COMPUTE_ARGS} entries"
        )));
    }
    for arg in &input.args {
        reject_remote_or_vsi_arg(arg)?;
    }
    for alias in &input.input_mounts {
        let trimmed = alias.trim();
        if trimmed.is_empty()
            || trimmed.len() > 64
            || !trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err(GeoComputeError::InvalidInput(format!(
                "invalid mount alias: '{alias}'"
            )));
        }
    }
    if let Some(env_name) = input.env_name.as_deref() {
        let trimmed = env_name.trim();
        if trimmed.len() > 128 || trimmed.chars().any(char::is_control) {
            return Err(GeoComputeError::InvalidInput("env_name is invalid".into()));
        }
    }
    Ok(normalized_script)
}

/// Runs deterministic 4-domain physics guard pre-flight checks on a
/// `geo_compute` input (combining inline `script_content` with optional caller
/// metadata such as AOI centroid, DEM vertical datum, SAR stack metadata, or
/// optical calibration flags).
pub fn preflight_geo_compute(
    input: &GeoComputeInput,
    extra_ctx: Option<&crate::physics_guard::PhysicsPreflightContext>,
) -> crate::physics_guard::PhysicsGuardReport {
    let mut ctx = extra_ctx.cloned().unwrap_or_default();
    if ctx.script_rel_path.is_none() {
        ctx.script_rel_path = Some(input.script_rel_path.clone());
    }
    if ctx.script_content.is_none() {
        ctx.script_content = input.script_content.clone();
    }
    crate::physics_guard::evaluate_preflight(&ctx)
}

fn is_discrete_mask_dtype(dtype: Option<&str>) -> bool {
    match dtype.map(|d| d.trim().to_ascii_lowercase()).as_deref() {
        None => true,
        Some(
            "bool" | "boolean" | "uint8" | "int8" | "uint16" | "int16" | "uint32" | "int32"
            | "byte",
        ) => true,
        Some(_) => false,
    }
}

/// Returns `true` when an artifact filename stem follows canonical binary,
/// QA, or discrete classification mask naming conventions where a uniform
/// constant raster (e.g. an all-clear cloud mask or single-class landcover
/// tile) is scientifically valid. Continuous science rasters such as
/// `ndvi.tif`, `ndvi_masked.tif`, or `dem.tif` return `false` so
/// `PHY-OPT-003` continues to block accidental constant outputs.
pub fn is_expected_constant_mask_artifact(art: &GeoComputeArtifact) -> bool {
    let Some(stem) = Path::new(&art.rel_path)
        .file_stem()
        .and_then(|s| s.to_str())
    else {
        return false;
    };
    let lower = stem.to_ascii_lowercase();
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .collect();
    if tokens.is_empty() {
        return false;
    }
    let has_canonical_mask_token = tokens.iter().any(|&tok| {
        matches!(
            tok,
            "mask"
                | "qa"
                | "qc"
                | "bqa"
                | "scl"
                | "class"
                | "classes"
                | "classification"
                | "landcover"
                | "worldcover"
                | "label"
                | "labels"
                | "binary"
        ) || (tok.ends_with("mask") && tok.len() > 4)
    });
    if has_canonical_mask_token {
        return true;
    }
    let has_valid_token = tokens
        .iter()
        .any(|&tok| matches!(tok, "valid" | "validity"));
    if has_valid_token {
        let dtype = art.health_check.as_ref().and_then(|hc| hc.dtype.as_deref());
        return tokens.len() == 1 || is_discrete_mask_dtype(dtype);
    }
    false
}

/// Runs deterministic post-flight physics guard checks across all produced
/// `geo_compute` artifacts that have numeric health summaries.
pub fn postflight_geo_compute(
    artifacts: &[GeoComputeArtifact],
) -> crate::physics_guard::PhysicsGuardReport {
    postflight_geo_compute_with_options(artifacts, false)
}

/// Runs deterministic post-flight physics guard checks across all produced
/// `geo_compute` artifacts, honoring both explicit `allow_constant_mask`
/// opt-in and canonical mask/classification artifact filename semantics.
pub fn postflight_geo_compute_with_options(
    artifacts: &[GeoComputeArtifact],
    allow_constant_mask: bool,
) -> crate::physics_guard::PhysicsGuardReport {
    let contexts: Vec<crate::physics_guard::PostflightArtifactContext> = artifacts
        .iter()
        .filter_map(|art| {
            art.health_check
                .as_ref()
                .map(|hc| crate::physics_guard::PostflightArtifactContext {
                    rel_path: art.rel_path.clone(),
                    health_check: hc.clone(),
                    vertical_datum: None,
                    is_cross_source_dem_diff: false,
                    is_constant_mask_expected: allow_constant_mask
                        || is_expected_constant_mask_artifact(art),
                    physical_quantity: None,
                    sar_mean_coherence: None,
                    sar_phase_closure_median_rad: None,
                    sar_phase_closure_valid_pixels: None,
                })
        })
        .collect();
    crate::physics_guard::evaluate_postflight(&contexts)
}

/// Validates a zip archive against zip-bomb limits (1 GiB uncompressed total,
/// 10,000 entries max, no path traversal entries).
pub fn inspect_zip_safety(path: &Path) -> Result<(usize, u64), GeoComputeError> {
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file).map_err(|err| {
        GeoComputeError::ArchiveLimitExceeded(format!("invalid zip archive: {err}"))
    })?;
    let entry_count = archive.len();
    if entry_count > MAX_ARCHIVE_ENTRIES {
        return Err(GeoComputeError::ArchiveLimitExceeded(format!(
            "archive contains {entry_count} entries, exceeding limit {MAX_ARCHIVE_ENTRIES}"
        )));
    }
    let mut total_uncompressed: u64 = 0;
    for i in 0..entry_count {
        let entry = archive.by_index(i).map_err(|err| {
            GeoComputeError::ArchiveLimitExceeded(format!("zip entry error: {err}"))
        })?;
        let name = entry.name().map_err(|err| {
            GeoComputeError::ArchiveLimitExceeded(format!("zip entry name error: {err}"))
        })?;
        if name.starts_with('/')
            || name.starts_with('\\')
            || name.split(['/', '\\']).any(|seg| seg == "..")
        {
            return Err(GeoComputeError::SecurityRejected(
                "archive contains unsafe path traversal entry".into(),
            ));
        }
        total_uncompressed = total_uncompressed.saturating_add(entry.size());
        if total_uncompressed > MAX_ARCHIVE_UNCOMPRESSED_BYTES {
            return Err(GeoComputeError::ArchiveLimitExceeded(format!(
                "archive uncompressed size exceeds {MAX_ARCHIVE_UNCOMPRESSED_BYTES} bytes"
            )));
        }
    }
    Ok((entry_count, total_uncompressed))
}

/// Enforces receipt parity after any output/log truncation:
/// when `was_truncated` is `true`, existing `complete` / `stdout_complete` /
/// `stderr_complete` booleans are forced to `false` and existing `truncated` /
/// `stdout_truncated` / `stderr_truncated` booleans are forced to `true`.
/// Never flips an existing `false` completeness flag back to `true`, and never
/// invents fields that were not present in the payload.
pub fn enforce_truncation_receipt_parity(payload: &mut Value, was_truncated: bool) {
    if !was_truncated {
        return;
    }
    if let Value::Object(map) = payload {
        for key in ["complete", "stdout_complete", "stderr_complete"] {
            if let Some(val) = map.get_mut(key) {
                if val.is_boolean() {
                    *val = Value::Bool(false);
                }
            }
        }
        for key in ["truncated", "stdout_truncated", "stderr_truncated"] {
            if let Some(val) = map.get_mut(key) {
                if val.is_boolean() {
                    *val = Value::Bool(true);
                }
            }
        }
        for nested in ["logs", "output", "result"] {
            if let Some(child) = map.get_mut(nested) {
                enforce_truncation_receipt_parity(child, true);
            }
        }
    }
}

/// Computes a scientific numeric health summary from raw samples while
/// strictly distinguishing `0.0` (valid value) from `nodata` / `NaN` / `Inf`.
pub fn summarize_numeric_samples(
    samples: &[f64],
    nodata: Option<f64>,
    crs: Option<String>,
    shape: Vec<usize>,
    dtype: Option<String>,
) -> GeoComputeHealthCheck {
    let total = samples.len();
    let mut nan_count = 0usize;
    let mut valid_values: Vec<f64> = Vec::with_capacity(total);

    for &v in samples {
        if v.is_nan() {
            nan_count += 1;
            continue;
        }
        if !v.is_finite() {
            continue;
        }
        let is_nodata = nodata.is_some_and(|nd| {
            if nd.is_nan() {
                false
            } else {
                (v - nd).abs() <= f64::EPSILON * nd.abs().max(1.0)
            }
        });
        if is_nodata {
            continue;
        }
        valid_values.push(v);
    }

    let valid_fraction = if total == 0 {
        0.0
    } else {
        valid_values.len() as f64 / total as f64
    };
    let nan_fraction = if total == 0 {
        0.0
    } else {
        nan_count as f64 / total as f64
    };

    let mut warnings = Vec::new();
    if crs.as_deref().is_none_or(|c| c.trim().is_empty()) {
        warnings.push("MISSING_CRS".to_owned());
    }

    let stats = if valid_values.is_empty() {
        warnings.push("ALL_NODATA".to_owned());
        None
    } else {
        valid_values.sort_by(|a, b| a.total_cmp(b));
        let pick = |q: f64| -> f64 {
            let idx = ((valid_values.len() - 1) as f64 * q).round() as usize;
            valid_values[idx.min(valid_values.len() - 1)]
        };
        let min = valid_values[0];
        let max = valid_values[valid_values.len() - 1];
        if (max - min).abs() == 0.0 {
            warnings.push("CONSTANT_ARRAY".to_owned());
        }
        Some(GeoComputeStats {
            min: Some(min),
            p2: Some(pick(0.02)),
            p50: Some(pick(0.50)),
            p98: Some(pick(0.98)),
            max: Some(max),
        })
    };

    GeoComputeHealthCheck {
        crs,
        shape,
        dtype,
        nodata,
        valid_fraction,
        nan_fraction,
        stats,
        warnings,
    }
}

/// Computes SHA-256 hex digest of a byte slice.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// Computes SHA-256 hex digest of a file streamed in fixed-size chunks.
pub fn sha256_file(path: &Path) -> Result<String, GeoComputeError> {
    sha256_file_cancellable(path, None)
}

/// Computes SHA-256 hex digest of an already-opened file handle streamed in
/// 64 KiB chunks while polling an optional cooperative cancellation flag.
pub fn sha256_opened_file_cancellable(
    file: &mut File,
    cancel_flag: Option<&AtomicBool>,
) -> Result<String, GeoComputeError> {
    use std::io::Read;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        if cancel_flag.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Err(GeoComputeError::Io(
                "cancelled during SHA-256 hashing".into(),
            ));
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Computes SHA-256 hex digest of a file streamed in 64 KiB chunks while
/// polling an optional cooperative cancellation flag between reads.
pub fn sha256_file_cancellable(
    path: &Path,
    cancel_flag: Option<&AtomicBool>,
) -> Result<String, GeoComputeError> {
    let mut file = File::open(path)?;
    sha256_opened_file_cancellable(&mut file, cancel_flag)
}

static LINEAGE_IN_PROCESS_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static MANIFEST_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct LineageAdvisoryLock {
    lock_path: PathBuf,
}

impl LineageAdvisoryLock {
    fn acquire(lineage_path: &Path) -> Result<Self, GeoComputeError> {
        let lock_path = lineage_path.with_extension("lock");
        let start = Instant::now();
        let timeout = Duration::from_secs(10);
        let stale_after = Duration::from_secs(30);
        loop {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut fh) => {
                    let _ = fh.write_all(format!("{}\n", std::process::id()).as_bytes());
                    return Ok(Self { lock_path });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    if let Ok(meta) = fs::metadata(&lock_path) {
                        if let Ok(modified) = meta.modified() {
                            if SystemTime::now()
                                .duration_since(modified)
                                .is_ok_and(|age| age > stale_after)
                            {
                                let _ = fs::remove_file(&lock_path);
                                continue;
                            }
                        }
                    }
                    if start.elapsed() >= timeout {
                        return Err(GeoComputeError::Io(format!(
                            "timed out waiting for lineage lock {}",
                            lock_path.display()
                        )));
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(err) => return Err(err.into()),
            }
        }
    }
}

impl Drop for LineageAdvisoryLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.lock_path);
    }
}

fn read_last_lineage_line_sha256(lineage_path: &Path) -> Result<String, GeoComputeError> {
    if !lineage_path.exists() {
        return Ok("0".repeat(64));
    }
    let file = File::open(lineage_path)?;
    let reader = BufReader::new(file);
    let mut last_line: Option<String> = None;
    for line in reader.lines() {
        let line = line?;
        if !line.trim().is_empty() {
            last_line = Some(line);
        }
    }
    Ok(match last_line {
        Some(line) => sha256_hex(line.as_bytes()),
        None => "0".repeat(64),
    })
}

/// Appends one canonical hash-chained lineage record to `.eostage/lineage.jsonl`
/// in host Rust using an in-process mutex + advisory lock file, a single atomic
/// line+newline `write_all`, and `sync_all()`.
pub fn append_lineage_entry(
    lineage_path: &Path,
    mut entry: LineageEntry,
) -> Result<LineageEntry, GeoComputeError> {
    if let Some(parent) = lineage_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mutex = LINEAGE_IN_PROCESS_LOCK.get_or_init(|| Mutex::new(()));
    let _in_proc_guard = mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _file_guard = LineageAdvisoryLock::acquire(lineage_path)?;

    let prev = read_last_lineage_line_sha256(lineage_path)?;
    entry.prev_entry_sha256 = prev;
    let mut buf = serde_json::to_vec(&entry)
        .map_err(|err| GeoComputeError::InvalidInput(format!("lineage serialize error: {err}")))?;
    buf.push(b'\n');
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(lineage_path)?;
    file.write_all(&buf)?;
    file.sync_all()?;
    Ok(entry)
}

/// Verifies the full SHA-256 hash chain of a `lineage.jsonl` file.
pub fn verify_lineage_chain(lineage_path: &Path) -> Result<usize, GeoComputeError> {
    let file = File::open(lineage_path)?;
    let reader = BufReader::new(file);
    let mut expected_prev = "0".repeat(64);
    let mut count = 0usize;
    for (idx, line_res) in reader.lines().enumerate() {
        let line = line_res?;
        if line.trim().is_empty() {
            continue;
        }
        let parsed: LineageEntry = serde_json::from_str(&line).map_err(|err| {
            GeoComputeError::LineageCorrupt(format!("line {} invalid JSON: {err}", idx + 1))
        })?;
        if parsed.prev_entry_sha256 != expected_prev {
            return Err(GeoComputeError::LineageCorrupt(format!(
                "hash chain mismatch at line {}",
                idx + 1
            )));
        }
        expected_prev = sha256_hex(line.as_bytes());
        count += 1;
    }
    Ok(count)
}

/// Atomically writes `run_manifest.json` inside the run directory.
pub fn write_run_manifest(run_dir: &Path, manifest: &Value) -> Result<PathBuf, GeoComputeError> {
    fs::create_dir_all(run_dir)?;
    let target = run_dir.join("run_manifest.json");
    let seq = MANIFEST_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = run_dir.join(format!(
        ".run_manifest.json.tmp-{}-{seq}",
        std::process::id()
    ));
    let bytes = serde_json::to_vec_pretty(manifest)
        .map_err(|err| GeoComputeError::InvalidInput(format!("manifest serialize error: {err}")))?;
    let mut file = OpenOptions::new().create_new(true).write(true).open(&tmp)?;
    let write_res = (|| -> std::io::Result<()> {
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    if let Err(err) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    Ok(target)
}

/// Builds a sanitized environment map containing only non-blocked entries.
pub fn filter_extra_env(
    extra: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, GeoComputeError> {
    let mut out = BTreeMap::new();
    for (k, v) in extra {
        if is_blocked_env_key(k) {
            return Err(GeoComputeError::SecurityRejected(format!(
                "environment variable '{k}' is blocked"
            )));
        }
        if v.chars().any(char::is_control) {
            return Err(GeoComputeError::SecurityRejected(format!(
                "environment variable '{k}' contains control characters"
            )));
        }
        out.insert(k.clone(), v.clone());
    }
    Ok(out)
}

/// Validates an optional worker memory budget in MiB.
/// Returns `DEFAULT_GEO_COMPUTE_MAX_MEMORY_MB` when omitted, and rejects
/// values outside `MIN_GEO_COMPUTE_MAX_MEMORY_MB..=MAX_GEO_COMPUTE_MAX_MEMORY_MB`.
pub fn validate_max_memory_mb(max_memory_mb: Option<u64>) -> Result<u64, GeoComputeError> {
    match max_memory_mb {
        None => Ok(DEFAULT_GEO_COMPUTE_MAX_MEMORY_MB),
        Some(mb)
            if (MIN_GEO_COMPUTE_MAX_MEMORY_MB..=MAX_GEO_COMPUTE_MAX_MEMORY_MB).contains(&mb) =>
        {
            Ok(mb)
        }
        Some(mb) => Err(GeoComputeError::InvalidInput(format!(
            "max_memory_mb ({mb}) must be within {MIN_GEO_COMPUTE_MAX_MEMORY_MB}..={MAX_GEO_COMPUTE_MAX_MEMORY_MB}"
        ))),
    }
}

/// Clamps an optional memory hint in MiB into safe host bounds.
pub fn clamp_max_memory_mb(max_memory_mb: Option<u64>) -> u64 {
    max_memory_mb
        .unwrap_or(DEFAULT_GEO_COMPUTE_MAX_MEMORY_MB)
        .clamp(MIN_GEO_COMPUTE_MAX_MEMORY_MB, MAX_GEO_COMPUTE_MAX_MEMORY_MB)
}

/// Structured outcome metadata describing abnormal worker termination
/// (for example `MEMORY_LIMIT_EXCEEDED`), emitted in `run_manifest.json`
/// and failure diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeoComputeTerminationMeta {
    pub reason: String,
    pub max_memory_mb: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_rss_bytes: Option<u64>,
    pub retry_hint: String,
}

/// Classifies a worker termination as `MEMORY_LIMIT_EXCEEDED` when either the
/// host memory watchdog tripped or observed RSS exceeded the configured budget.
pub fn classify_memory_limit_exceeded(
    watchdog_tripped: bool,
    max_memory_mb: u64,
    peak_rss_bytes: Option<u64>,
) -> Option<GeoComputeTerminationMeta> {
    let limit_bytes = max_memory_mb.saturating_mul(1024 * 1024);
    let rss_exceeded = peak_rss_bytes.is_some_and(|rss| rss > limit_bytes);
    if watchdog_tripped || rss_exceeded {
        Some(GeoComputeTerminationMeta {
            reason: MEMORY_LIMIT_EXCEEDED_REASON.to_owned(),
            max_memory_mb,
            peak_rss_bytes,
            retry_hint: "Reduce rasterio window or xarray chunk size, or increase max_memory_mb within host limits.".to_owned(),
        })
    } else {
        None
    }
}

/// Deserialized input record inside `eostage.worker-lineage-sidecar.v1`.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerLineageInput {
    #[serde(default, alias = "path")]
    pub rel_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertical_datum: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nodata: Option<f64>,
}

/// Deserialized output record inside `eostage.worker-lineage-sidecar.v1`.
/// `sha256` and `size_bytes` are treated strictly as untrusted claims and are
/// always re-computed independently by the host before merging into lineage.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerLineageOutput {
    #[serde(alias = "path")]
    pub rel_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertical_datum: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_fraction: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<Value>,
}

/// Structured invariant check result inside `eostage.worker-lineage-sidecar.v1`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerLineageCheck {
    pub rule_id: String,
    pub status: String,
    #[serde(default)]
    pub detail: String,
}

/// Optional runtime summary emitted by `_eostage_common.py`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerLineageRuntime {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub python: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
}

/// Untrusted worker-emitted Zone-W provenance handoff sidecar matching
/// `eostage.worker-lineage-sidecar.v1`.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerLineageSidecar {
    pub schema_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<i64>,
    #[serde(
        default,
        alias = "timestamp_utc",
        skip_serializing_if = "Option::is_none"
    )]
    pub generated_at_utc: Option<String>,
    #[serde(default)]
    pub parameters: BTreeMap<String, Value>,
    #[serde(default)]
    pub inputs: Vec<WorkerLineageInput>,
    #[serde(default)]
    pub outputs: Vec<WorkerLineageOutput>,
    #[serde(default, alias = "qa_checks")]
    pub checks: Vec<WorkerLineageCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<WorkerLineageRuntime>,
    #[serde(default)]
    pub units: BTreeMap<String, String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Host-verified sidecar output with independently computed SHA-256 and size.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VerifiedSidecarOutput {
    pub rel_path: String,
    pub host_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_sha256: Option<String>,
    pub hash_mismatch: bool,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertical_datum: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_fraction: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<Value>,
}

/// Entry describing a sidecar output path that failed host validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectedSidecarOutput {
    pub rel_path: String,
    pub reason: String,
}

/// Result of host-side validation and SHA-256 re-hashing of a worker sidecar.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VerifiedSidecarReport {
    pub schema_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_at_utc: Option<String>,
    #[serde(default)]
    pub parameters: BTreeMap<String, Value>,
    #[serde(default)]
    pub inputs: Vec<WorkerLineageInput>,
    #[serde(default)]
    pub qa_checks: Vec<WorkerLineageCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<WorkerLineageRuntime>,
    #[serde(default)]
    pub units: BTreeMap<String, String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub verified_outputs: Vec<VerifiedSidecarOutput>,
    #[serde(default)]
    pub rejected_outputs: Vec<RejectedSidecarOutput>,
    pub hash_mismatches: usize,
}

fn sanitize_optional_meta_str(raw: Option<String>, max_len: usize) -> Option<String> {
    let trimmed = raw?.trim().to_owned();
    if trimmed.is_empty() || trimmed.len() > max_len || trimmed.chars().any(char::is_control) {
        return None;
    }
    Some(trimmed)
}

fn is_sensitive_param_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "token",
        "secret",
        "password",
        "passwd",
        "api_key",
        "apikey",
        "authorization",
        "cookie",
        "credential",
        "private_key",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn looks_like_secret_string(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    s.contains("AKIA")
        || s.contains("AIza")
        || s.contains("ghp_")
        || s.contains("gho_")
        || s.contains("sk-")
        || lower.starts_with("bearer ")
        || (lower.contains("://") && lower.contains('@'))
}

fn looks_like_host_abs_path(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    s.starts_with('/')
        || s.starts_with("\\\\")
        || lower.contains("/users/")
        || lower.contains("/home/")
        || lower.contains("/private/var/")
        || (s.len() >= 3
            && s.as_bytes()[0].is_ascii_alphabetic()
            && s.as_bytes()[1] == b':'
            && matches!(s.as_bytes()[2], b'\\' | b'/'))
}

fn sanitize_json_value(key_hint: Option<&str>, val: Value, depth: usize) -> Value {
    if key_hint.is_some_and(is_sensitive_param_key) {
        return Value::String("[REDACTED]".to_owned());
    }
    if depth >= 8 {
        return Value::Null;
    }
    match val {
        Value::Null | Value::Bool(_) | Value::Number(_) => val,
        Value::String(s) => {
            let cleaned: String = s.chars().filter(|c| !c.is_control()).take(512).collect();
            if looks_like_secret_string(&cleaned) {
                Value::String("[REDACTED]".to_owned())
            } else {
                Value::String(cleaned)
            }
        }
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .take(64)
                .map(|item| sanitize_json_value(None, item, depth + 1))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map.into_iter().take(MAX_SIDECAR_PARAM_KEYS) {
                let clean_k: String = k.chars().filter(|c| !c.is_control()).take(128).collect();
                if clean_k.is_empty() {
                    continue;
                }
                let clean_v = sanitize_json_value(Some(&clean_k), v, depth + 1);
                out.insert(clean_k, clean_v);
            }
            Value::Object(out)
        }
    }
}

fn sanitize_sidecar_parameters(
    raw: BTreeMap<String, Value>,
    qa_checks: &mut Vec<WorkerLineageCheck>,
) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    let mut truncated = raw.len() > MAX_SIDECAR_PARAM_KEYS;
    let mut running_bytes: usize = 2; // `{}`
    for (k, v) in raw.into_iter().take(MAX_SIDECAR_PARAM_KEYS) {
        let clean_k: String = k.chars().filter(|c| !c.is_control()).take(128).collect();
        if clean_k.is_empty() {
            continue;
        }
        let clean_v = sanitize_json_value(Some(&clean_k), v, 0);
        let entry_bytes = serde_json::to_vec(&clean_v)
            .map(|b| b.len() + clean_k.len() + 6)
            .unwrap_or(MAX_SIDECAR_PARAM_BYTES);
        if running_bytes.saturating_add(entry_bytes) > MAX_SIDECAR_PARAM_BYTES {
            truncated = true;
            break;
        }
        running_bytes = running_bytes.saturating_add(entry_bytes);
        out.insert(clean_k, clean_v);
    }
    if truncated {
        qa_checks.push(WorkerLineageCheck {
            rule_id: "SIDECAR-PARAMETERS-TRUNCATED".to_owned(),
            status: "warn".to_owned(),
            detail: format!(
                "sidecar parameters exceeded limit ({MAX_SIDECAR_PARAM_KEYS} keys / {MAX_SIDECAR_PARAM_BYTES} bytes) and were truncated"
            ),
        });
    }
    out
}

fn sanitize_sidecar_stats(raw: Option<Value>) -> Option<Value> {
    let val = raw?;
    let clean = sanitize_json_value(None, val, 4);
    let size = serde_json::to_vec(&clean)
        .map(|b| b.len())
        .unwrap_or(usize::MAX);
    (size <= MAX_SIDECAR_STATS_BYTES).then_some(clean)
}

fn sanitize_sidecar_input(inp: WorkerLineageInput) -> Option<WorkerLineageInput> {
    let rel_raw = sanitize_optional_meta_str(Some(inp.rel_path), 512)?;
    let rel_path = if looks_like_host_abs_path(&rel_raw)
        || looks_like_secret_string(&rel_raw)
        || rel_raw.contains("..")
    {
        Path::new(&rel_raw)
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned)
            .filter(|n| !n.is_empty() && n != "..")?
    } else {
        rel_raw
    };
    let sha256 = sanitize_optional_meta_str(inp.sha256, 128).map(|s| s.to_ascii_lowercase());
    let nodata = inp.nodata.filter(|v| v.is_finite());
    Some(WorkerLineageInput {
        rel_path,
        sha256,
        size_bytes: inp.size_bytes,
        crs: sanitize_optional_meta_str(inp.crs, 256),
        unit: sanitize_optional_meta_str(inp.unit, 64),
        vertical_datum: sanitize_optional_meta_str(inp.vertical_datum, 64),
        nodata,
    })
}

fn sanitize_sidecar_runtime(raw: Option<WorkerLineageRuntime>) -> Option<WorkerLineageRuntime> {
    let rt = raw?;
    let python = sanitize_optional_meta_str(rt.python, 64);
    let platform = sanitize_optional_meta_str(rt.platform, 64);
    if python.is_none() && platform.is_none() {
        return None;
    }
    Some(WorkerLineageRuntime { python, platform })
}

fn open_regular_file_nofollow(path: &Path) -> Result<(File, fs::Metadata), GeoComputeError> {
    let link_meta = fs::symlink_metadata(path)?;
    if link_meta.file_type().is_symlink() {
        return Err(GeoComputeError::SecurityRejected(
            "path must not be a symlink".into(),
        ));
    }
    if !link_meta.is_file() {
        return Err(GeoComputeError::SecurityRejected(
            "path must be a regular file".into(),
        ));
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_os = "solaris",
        target_os = "illumos",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "netbsd",
        target_os = "openbsd"
    ))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(UNIX_O_NOFOLLOW);
    }

    let file = opts.open(path).map_err(|err| {
        GeoComputeError::SecurityRejected(format!("failed safe nofollow open: {err}"))
    })?;
    let file_meta = file.metadata()?;
    if !file_meta.is_file() {
        return Err(GeoComputeError::SecurityRejected(
            "opened handle is not a regular file".into(),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if file_meta.dev() != link_meta.dev() || file_meta.ino() != link_meta.ino() {
            return Err(GeoComputeError::SecurityRejected(
                "file identity changed during open (TOCTOU rejected)".into(),
            ));
        }
    }
    Ok((file, file_meta))
}

fn verify_zone_w_root_no_symlinks(
    zone_w_root: &Path,
    workspace_root: &Path,
) -> Result<(PathBuf, PathBuf), GeoComputeError> {
    let ws_meta = fs::symlink_metadata(workspace_root)?;
    if ws_meta.file_type().is_symlink() || !ws_meta.is_dir() {
        return Err(GeoComputeError::SecurityRejected(
            "workspace_root must be a real non-symlink directory".into(),
        ));
    }
    let workspace_canon = fs::canonicalize(workspace_root)?;
    if let Ok(rel) = zone_w_root.strip_prefix(workspace_root) {
        let mut cur = workspace_canon.clone();
        for comp in rel.components() {
            if let Component::Normal(seg) = comp {
                cur.push(seg);
                let meta = fs::symlink_metadata(&cur).map_err(|err| {
                    GeoComputeError::SecurityRejected(format!(
                        "Zone-W root segment unreadable: {err}"
                    ))
                })?;
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(GeoComputeError::SecurityRejected(
                        "Zone-W root or ancestor must not be a symlink".into(),
                    ));
                }
            }
        }
        return Ok((cur, workspace_canon));
    }
    let zw_meta = fs::symlink_metadata(zone_w_root)?;
    if zw_meta.file_type().is_symlink() || !zw_meta.is_dir() {
        return Err(GeoComputeError::SecurityRejected(
            "Zone-W root must not be a symlink".into(),
        ));
    }
    let zone_w_canon = fs::canonicalize(zone_w_root)?;
    Ok((zone_w_canon, workspace_canon))
}

/// Validates a sidecar-declared output path relative to Zone-W (`outputs_dir`),
/// rejecting traversal, absolute paths, remote/VSI prefixes, Zone-F targets,
/// and the sidecar file itself.
pub fn validate_sidecar_output_rel_path(raw: &str) -> Result<String, GeoComputeError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return Err(GeoComputeError::InvalidInput(
            "sidecar output rel_path must be 1..=512 bytes".into(),
        ));
    }
    if trimmed.chars().any(char::is_control) || trimmed.contains('\\') {
        return Err(GeoComputeError::SecurityRejected(
            "sidecar output rel_path contains control characters or backslashes".into(),
        ));
    }
    if trimmed.starts_with('/') {
        return Err(GeoComputeError::SecurityRejected(
            "sidecar output rel_path must be relative to Zone-W".into(),
        ));
    }
    reject_remote_or_vsi_arg(trimmed)?;
    let path = Path::new(trimmed);
    let mut parts: Vec<&str> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_str().ok_or_else(|| {
                    GeoComputeError::InvalidInput(
                        "sidecar output rel_path must be valid UTF-8".into(),
                    )
                })?;
                if s.is_empty() {
                    return Err(GeoComputeError::InvalidInput(
                        "sidecar output rel_path contains empty segment".into(),
                    ));
                }
                parts.push(s);
            }
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(GeoComputeError::SecurityRejected(
                    "sidecar output rel_path must not contain traversal or root components".into(),
                ));
            }
        }
    }
    if parts.is_empty() {
        return Err(GeoComputeError::InvalidInput(
            "sidecar output rel_path is empty".into(),
        ));
    }
    // Reject Zone-F metadata directories and the sidecar handoff file itself.
    if parts
        .iter()
        .any(|p| p.eq_ignore_ascii_case(".eostage") || p.eq_ignore_ascii_case(".runs"))
    {
        return Err(GeoComputeError::SecurityRejected(
            "sidecar output rel_path targets forbidden Zone-F metadata".into(),
        ));
    }
    if parts
        .last()
        .is_some_and(|p| *p == WORKER_LINEAGE_SIDECAR_FILENAME)
    {
        return Err(GeoComputeError::SecurityRejected(
            "sidecar output rel_path cannot reference the sidecar file itself".into(),
        ));
    }
    // Normalize optional Zone-W prefixes (`scratch/outputs/` or `outputs/`) so
    // paths resolve strictly inside `zone_w_root` (`EOSTAGE_OUTPUTS_DIR`).
    let stripped = if parts.len() >= 3 && parts[0] == "scratch" && parts[1] == "outputs" {
        &parts[2..]
    } else if parts.len() >= 2 && parts[0] == "outputs" {
        &parts[1..]
    } else {
        &parts[..]
    };
    Ok(stripped.join("/"))
}

fn verify_no_symlink_components(base: &Path, rel_posix: &str) -> Result<PathBuf, GeoComputeError> {
    let mut cur = base.to_path_buf();
    for seg in rel_posix.split('/') {
        cur.push(seg);
        let meta = fs::symlink_metadata(&cur).map_err(|err| {
            GeoComputeError::InvalidInput(format!("sidecar output missing or unreadable: {err}"))
        })?;
        if meta.file_type().is_symlink() {
            return Err(GeoComputeError::SecurityRejected(format!(
                "sidecar output path contains symlink component '{seg}'"
            )));
        }
    }
    Ok(cur)
}

/// Safely reads, validates, and independently SHA-256 re-hashes a worker-emitted
/// `.eostage_lineage_sidecar.json` confined strictly to `zone_w_root`.
/// Never trusts worker-supplied SHA-256 digests or file sizes.
pub fn parse_and_verify_worker_lineage_sidecar(
    sidecar_path: &Path,
    zone_w_root: &Path,
    workspace_root: &Path,
    cancel_flag: Option<&AtomicBool>,
) -> Result<VerifiedSidecarReport, GeoComputeError> {
    use std::io::Read;

    let (zone_w_canon, workspace_canon) =
        verify_zone_w_root_no_symlinks(zone_w_root, workspace_root)?;

    // Ensure sidecar path itself and every component below zone_w_root are non-symlinks.
    let sidecar_parent_raw = sidecar_path.parent().ok_or_else(|| {
        GeoComputeError::SecurityRejected("lineage sidecar has no parent directory".into())
    })?;
    let sidecar_parent_canon = if let Ok(rel_dir) = sidecar_parent_raw.strip_prefix(zone_w_root) {
        if rel_dir.as_os_str().is_empty() {
            zone_w_canon.clone()
        } else {
            let rel_str = rel_dir.to_string_lossy().replace('\\', "/");
            let walked_dir = verify_no_symlink_components(&zone_w_canon, &rel_str)?;
            fs::canonicalize(&walked_dir)?
        }
    } else if sidecar_parent_raw == zone_w_canon {
        zone_w_canon.clone()
    } else {
        let p_meta = fs::symlink_metadata(sidecar_parent_raw)?;
        if p_meta.file_type().is_symlink() || !p_meta.is_dir() {
            return Err(GeoComputeError::SecurityRejected(
                "lineage sidecar parent must not be a symlink".into(),
            ));
        }
        let canon = fs::canonicalize(sidecar_parent_raw)?;
        if !canon.starts_with(&zone_w_canon) {
            return Err(GeoComputeError::SecurityRejected(
                "lineage sidecar escapes Zone-W root".into(),
            ));
        }
        canon
    };
    if !sidecar_parent_canon.starts_with(&zone_w_canon) {
        return Err(GeoComputeError::SecurityRejected(
            "lineage sidecar escapes Zone-W root".into(),
        ));
    }

    let (file, sidecar_meta) = open_regular_file_nofollow(sidecar_path)?;
    if sidecar_meta.len() > MAX_WORKER_LINEAGE_SIDECAR_BYTES {
        return Err(GeoComputeError::InvalidInput(format!(
            "lineage sidecar exceeds {MAX_WORKER_LINEAGE_SIDECAR_BYTES} byte limit"
        )));
    }

    let mut raw_bytes = Vec::new();
    file.take(MAX_WORKER_LINEAGE_SIDECAR_BYTES.saturating_add(1))
        .read_to_end(&mut raw_bytes)?;
    if raw_bytes.len() as u64 > MAX_WORKER_LINEAGE_SIDECAR_BYTES {
        return Err(GeoComputeError::InvalidInput(format!(
            "lineage sidecar grew beyond {MAX_WORKER_LINEAGE_SIDECAR_BYTES} byte limit"
        )));
    }

    let sidecar: WorkerLineageSidecar = serde_json::from_slice(&raw_bytes).map_err(|err| {
        GeoComputeError::InvalidInput(format!("invalid lineage sidecar JSON: {err}"))
    })?;
    if sidecar.schema_version != WORKER_LINEAGE_SIDECAR_SCHEMA {
        return Err(GeoComputeError::InvalidInput(format!(
            "unsupported lineage sidecar schema_version '{}', expected '{WORKER_LINEAGE_SIDECAR_SCHEMA}'",
            sidecar.schema_version
        )));
    }
    if sidecar.inputs.len() > MAX_SIDECAR_INPUTS {
        return Err(GeoComputeError::InvalidInput(format!(
            "lineage sidecar inputs exceed limit {MAX_SIDECAR_INPUTS}"
        )));
    }
    if sidecar.outputs.len() > MAX_SIDECAR_OUTPUTS {
        return Err(GeoComputeError::InvalidInput(format!(
            "lineage sidecar outputs exceed limit {MAX_SIDECAR_OUTPUTS}"
        )));
    }
    if sidecar.checks.len() > MAX_SIDECAR_CHECKS {
        return Err(GeoComputeError::InvalidInput(format!(
            "lineage sidecar checks exceed limit {MAX_SIDECAR_CHECKS}"
        )));
    }

    let mut qa_checks: Vec<WorkerLineageCheck> = sidecar
        .checks
        .into_iter()
        .filter_map(|c| {
            let rule_id = sanitize_optional_meta_str(Some(c.rule_id), 64)?;
            let status = sanitize_optional_meta_str(Some(c.status), 32)?;
            let detail = c
                .detail
                .chars()
                .filter(|ch| !ch.is_control())
                .take(512)
                .collect::<String>();
            Some(WorkerLineageCheck {
                rule_id,
                status,
                detail,
            })
        })
        .collect();
    let parameters = sanitize_sidecar_parameters(sidecar.parameters, &mut qa_checks);
    let inputs: Vec<WorkerLineageInput> = sidecar
        .inputs
        .into_iter()
        .filter_map(sanitize_sidecar_input)
        .collect();
    let runtime = sanitize_sidecar_runtime(sidecar.runtime);
    let generated_at_utc = sanitize_optional_meta_str(sidecar.generated_at_utc, 64);

    let mut verified_outputs = Vec::new();
    let mut rejected_outputs = Vec::new();
    let mut hash_mismatches = 0usize;

    for out in sidecar.outputs {
        let rel_inside_zone_w = match validate_sidecar_output_rel_path(&out.rel_path) {
            Ok(p) => p,
            Err(err) => {
                rejected_outputs.push(RejectedSidecarOutput {
                    rel_path: out.rel_path.chars().take(128).collect(),
                    reason: err.to_string(),
                });
                continue;
            }
        };

        // For sidecars inside a subdirectory (e.g. `--out-dir scratch/outputs/run1`),
        // resolve paths relative to the sidecar's own parent first, falling back to
        // `zone_w_canon` if the sidecar recorded a Zone-W-relative path.
        let walked = match verify_no_symlink_components(&sidecar_parent_canon, &rel_inside_zone_w) {
            Ok(p) => p,
            Err(parent_err) if sidecar_parent_canon != zone_w_canon => {
                match verify_no_symlink_components(&zone_w_canon, &rel_inside_zone_w) {
                    Ok(p) => p,
                    Err(_) => {
                        rejected_outputs.push(RejectedSidecarOutput {
                            rel_path: rel_inside_zone_w,
                            reason: parent_err.to_string(),
                        });
                        continue;
                    }
                }
            }
            Err(err) => {
                rejected_outputs.push(RejectedSidecarOutput {
                    rel_path: rel_inside_zone_w,
                    reason: err.to_string(),
                });
                continue;
            }
        };

        let candidate_canon = match fs::canonicalize(&walked) {
            Ok(c) => c,
            Err(err) => {
                rejected_outputs.push(RejectedSidecarOutput {
                    rel_path: rel_inside_zone_w,
                    reason: format!("sidecar output canonicalize failed: {err}"),
                });
                continue;
            }
        };
        if !candidate_canon.starts_with(&zone_w_canon) {
            rejected_outputs.push(RejectedSidecarOutput {
                rel_path: rel_inside_zone_w,
                reason: "sidecar output escaped Zone-W confinement".into(),
            });
            continue;
        }
        if candidate_canon.components().any(|c| {
            c.as_os_str().to_str().is_some_and(|s| {
                s.eq_ignore_ascii_case(".eostage") || s.eq_ignore_ascii_case(".runs")
            })
        }) {
            rejected_outputs.push(RejectedSidecarOutput {
                rel_path: rel_inside_zone_w,
                reason: "sidecar output targets forbidden Zone-F path".into(),
            });
            continue;
        }

        let (mut out_file, meta) = match open_regular_file_nofollow(&walked) {
            Ok(pair) => pair,
            Err(err) => {
                rejected_outputs.push(RejectedSidecarOutput {
                    rel_path: rel_inside_zone_w,
                    reason: err.to_string(),
                });
                continue;
            }
        };

        let host_sha256 = sha256_opened_file_cancellable(&mut out_file, cancel_flag)?;
        let worker_sha256 =
            sanitize_optional_meta_str(out.sha256, 128).map(|s| s.to_ascii_lowercase());
        let hash_mismatch = worker_sha256
            .as_deref()
            .is_some_and(|claimed| claimed != host_sha256.as_str());

        let canonical_rel_path = candidate_canon
            .strip_prefix(&workspace_canon)
            .or_else(|_| candidate_canon.strip_prefix(&zone_w_canon))
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or(rel_inside_zone_w);

        if hash_mismatch {
            hash_mismatches = hash_mismatches.saturating_add(1);
            qa_checks.push(WorkerLineageCheck {
                rule_id: "SIDECAR-SHA256-MISMATCH".to_owned(),
                status: "tamper_detected".to_owned(),
                detail: format!(
                    "worker-claimed sha256 for '{canonical_rel_path}' did not match host digest; host sha256 enforced"
                ),
            });
        }

        let valid_fraction = out
            .valid_fraction
            .filter(|v| v.is_finite() && (0.0..=1.0).contains(v));
        let stats = sanitize_sidecar_stats(out.stats);

        verified_outputs.push(VerifiedSidecarOutput {
            rel_path: canonical_rel_path,
            host_sha256,
            worker_sha256,
            hash_mismatch,
            size_bytes: meta.len(),
            role: sanitize_optional_meta_str(out.role, 64),
            crs: sanitize_optional_meta_str(out.crs, 256),
            unit: sanitize_optional_meta_str(out.unit, 64),
            vertical_datum: sanitize_optional_meta_str(out.vertical_datum, 64),
            valid_fraction,
            stats,
        });
    }

    let units = sidecar
        .units
        .into_iter()
        .filter_map(|(k, v)| {
            let clean_k = sanitize_optional_meta_str(Some(k), 128)?;
            let clean_v = sanitize_optional_meta_str(Some(v), 64)?;
            Some((clean_k, clean_v))
        })
        .collect();
    let warnings = sidecar
        .warnings
        .into_iter()
        .filter_map(|w| sanitize_optional_meta_str(Some(w), 256))
        .take(64)
        .collect();

    Ok(VerifiedSidecarReport {
        schema_version: sidecar.schema_version,
        skill_id: sanitize_optional_meta_str(sidecar.skill_id, 128),
        skill_version: sanitize_optional_meta_str(sidecar.skill_version, 64),
        seed: sidecar.seed,
        generated_at_utc,
        parameters,
        inputs,
        qa_checks,
        runtime,
        units,
        warnings,
        verified_outputs,
        rejected_outputs,
        hash_mismatches,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "eostage-geocompute-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn validates_script_paths_args_and_env_keys() {
        assert_eq!(
            validate_script_rel_path("scripts/ndvi_diff.py").unwrap(),
            "scripts/ndvi_diff.py"
        );
        assert_eq!(
            validate_script_rel_path("scratch/sub/fix.py").unwrap(),
            "scratch/sub/fix.py"
        );
        assert!(validate_script_rel_path("../escape.py").is_err());
        assert!(validate_script_rel_path("scripts/../escape.py").is_err());
        assert!(validate_script_rel_path("/abs/path.py").is_err());
        assert!(validate_script_rel_path("data/not_allowed.py").is_err());
        assert!(validate_script_rel_path("scripts/run.sh").is_err());

        assert!(reject_remote_or_vsi_arg("--threshold").is_ok());
        assert!(reject_remote_or_vsi_arg("/vsicurl/https://example.org/a.tif").is_err());
        assert!(reject_remote_or_vsi_arg("/vsis3/bucket/key").is_err());
        assert!(reject_remote_or_vsi_arg("https://example.org/a.tif").is_err());

        assert!(is_blocked_env_key("EOSTAGE_SECRET"));
        assert!(is_blocked_env_key("EARTHDATA_TOKEN"));
        assert!(is_blocked_env_key("AWS_SECRET_ACCESS_KEY"));
        assert!(is_blocked_env_key("GOOGLE_APPLICATION_CREDENTIALS"));
        assert!(is_blocked_env_key("HTTPS_PROXY"));
        assert!(is_blocked_env_key("PYTHONPATH"));
        assert!(!is_blocked_env_key("BAND_INDEX"));

        let bad_input = GeoComputeInput {
            workspace_id: "ws-1".into(),
            script_rel_path: "scripts/test.py".into(),
            script_content: None,
            env_name: None,
            args: vec!["/vsicurl/https://example.org/x.tif".into()],
            input_mounts: vec![],
            timeout_sec: 60,
            auto_inspect: true,
            allow_constant_mask: false,
            readonly_verify: false,
            max_memory_mb: None,
            target: None,
        };
        assert!(validate_geo_compute_input(&bad_input).is_err());

        let readonly_with_content = GeoComputeInput {
            workspace_id: "ws-1".into(),
            script_rel_path: "scripts/verify.py".into(),
            script_content: Some("print(1)".into()),
            env_name: None,
            args: vec![],
            input_mounts: vec![],
            timeout_sec: 60,
            auto_inspect: false,
            allow_constant_mask: false,
            readonly_verify: true,
            max_memory_mb: None,
            target: Some("local".into()),
        };
        assert!(validate_geo_compute_input(&readonly_with_content).is_err());

        let remote_target = GeoComputeInput {
            workspace_id: "ws-1".into(),
            script_rel_path: "scripts/verify.py".into(),
            script_content: None,
            env_name: None,
            args: vec![],
            input_mounts: vec![],
            timeout_sec: 60,
            auto_inspect: false,
            allow_constant_mask: false,
            readonly_verify: true,
            max_memory_mb: None,
            target: Some("remote".into()),
        };
        assert!(validate_geo_compute_input(&remote_target).is_err());

        let valid_readonly = GeoComputeInput {
            workspace_id: "ws-1".into(),
            script_rel_path: "scripts/verify.py".into(),
            script_content: None,
            env_name: None,
            args: vec!["--check".into()],
            input_mounts: vec!["raw".into()],
            timeout_sec: 60,
            auto_inspect: false,
            allow_constant_mask: false,
            readonly_verify: true,
            max_memory_mb: None,
            target: Some("local".into()),
        };
        assert_eq!(
            validate_geo_compute_input(&valid_readonly).unwrap(),
            "scripts/verify.py"
        );
    }

    #[test]
    fn enforces_zip_bomb_entry_and_size_safety() {
        let dir = temp_dir("zip");
        let safe_zip = dir.join("safe.zip");
        {
            let file = File::create(&safe_zip).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            zw.start_file("ok.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"hello world").unwrap();
            zw.finish().unwrap();
        }
        let (entries, size) = inspect_zip_safety(&safe_zip).unwrap();
        assert_eq!(entries, 1);
        assert_eq!(size, 11);

        let traversal_zip = dir.join("traversal.zip");
        {
            let file = File::create(&traversal_zip).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            zw.start_file("../escape.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"bad").unwrap();
            zw.finish().unwrap();
        }
        assert!(inspect_zip_safety(&traversal_zip).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn truncation_receipt_parity_never_leaves_complete_true() {
        let mut payload = json!({
            "complete": true,
            "truncated": false,
            "logs": {
                "stdout": "truncated...",
                "stdout_complete": true,
                "stdout_truncated": false,
                "complete": true,
                "truncated": false
            }
        });
        enforce_truncation_receipt_parity(&mut payload, true);
        assert_eq!(payload["complete"], json!(false));
        assert_eq!(payload["truncated"], json!(true));
        assert_eq!(payload["logs"]["stdout_complete"], json!(false));
        assert_eq!(payload["logs"]["stdout_truncated"], json!(true));
        assert_eq!(payload["logs"]["complete"], json!(false));
        assert_eq!(payload["logs"]["truncated"], json!(true));

        // When not truncated, existing false flags must stay false.
        let mut already_incomplete = json!({
            "complete": false,
            "truncated": true
        });
        enforce_truncation_receipt_parity(&mut already_incomplete, false);
        assert_eq!(already_incomplete["complete"], json!(false));
        assert_eq!(already_incomplete["truncated"], json!(true));
    }

    #[test]
    fn numeric_health_check_distinguishes_zero_from_nodata() {
        let zeros = [0.0, 0.0, 0.0, 0.0];
        let health_zero = summarize_numeric_samples(
            &zeros,
            Some(-9999.0),
            Some("EPSG:4326".into()),
            vec![1, 2, 2],
            Some("float32".into()),
        );
        assert_eq!(health_zero.valid_fraction, 1.0);
        assert_eq!(health_zero.nan_fraction, 0.0);
        assert_eq!(health_zero.warnings, vec!["CONSTANT_ARRAY".to_owned()]);
        assert_eq!(health_zero.stats.unwrap().p50, Some(0.0));

        let mixed = [-9999.0, 0.0, 1.0, f64::NAN];
        let health_mixed =
            summarize_numeric_samples(&mixed, Some(-9999.0), None, vec![1, 2, 2], None);
        assert_eq!(health_mixed.valid_fraction, 0.5);
        assert_eq!(health_mixed.nan_fraction, 0.25);
        assert!(health_mixed.warnings.contains(&"MISSING_CRS".to_owned()));
        assert!(!health_mixed.warnings.contains(&"ALL_NODATA".to_owned()));

        let all_nd = [-9999.0, -9999.0, f64::NAN];
        let health_nd = summarize_numeric_samples(
            &all_nd,
            Some(-9999.0),
            Some("EPSG:32649".into()),
            vec![1, 1, 3],
            None,
        );
        assert_eq!(health_nd.valid_fraction, 0.0);
        assert!(health_nd.warnings.contains(&"ALL_NODATA".to_owned()));
    }

    #[test]
    fn lineage_hash_chain_verifies_and_detects_tampering() {
        let dir = temp_dir("lineage");
        let lineage_path = dir.join(".eostage").join("lineage.jsonl");
        let sample = |id: &str, run_id: &str| LineageEntry {
            schema_version: 1,
            lineage_entry_id: id.into(),
            run_id: run_id.into(),
            workspace_id: "ws-1".into(),
            session_id: Some("sess-1".into()),
            timestamp_utc: "2026-12-24T00:00:00Z".into(),
            target_id: "local".into(),
            inputs: vec![LineageInput {
                alias: "raw".into(),
                uri: "file:///mnt/raw".into(),
                access: "read_only_mount".into(),
            }],
            script: GeoComputeScriptInfo {
                rel_path: "scripts/calc.py".into(),
                sha256: "a".repeat(64),
            },
            args: vec!["--band".into(), "1".into()],
            env_fingerprint: EnvFingerprint::default(),
            exit_code: 0,
            duration_ms: 42,
            outputs: vec![],
            ..Default::default()
        };

        let e1 = append_lineage_entry(&lineage_path, sample("lin-1", "run-1")).unwrap();
        assert_eq!(e1.prev_entry_sha256, "0".repeat(64));
        let e2 = append_lineage_entry(&lineage_path, sample("lin-2", "run-2")).unwrap();
        assert_ne!(e2.prev_entry_sha256, "0".repeat(64));
        assert_eq!(verify_lineage_chain(&lineage_path).unwrap(), 2);

        // Tamper first line and verify chain detection fails closed.
        let original = fs::read_to_string(&lineage_path).unwrap();
        let tampered = original.replacen("run-1", "run-tampered", 1);
        fs::write(&lineage_path, tampered).unwrap();
        assert!(verify_lineage_chain(&lineage_path).is_err());

        let manifest_path = write_run_manifest(
            &dir.join("scratch/.runs/run-1"),
            &json!({"run_id": "run-1"}),
        )
        .unwrap();
        assert!(manifest_path.is_file());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_lineage_appends_preserve_valid_hash_chain() {
        let dir = temp_dir("lineage-concurrent");
        let lineage_path = dir.join(".eostage").join("lineage.jsonl");
        let mut handles = Vec::new();
        for idx in 0..8usize {
            let p = lineage_path.clone();
            handles.push(std::thread::spawn(move || {
                for sub in 0..4usize {
                    let entry = LineageEntry {
                        schema_version: 1,
                        lineage_entry_id: format!("lin-{idx}-{sub}"),
                        run_id: format!("run-{idx}-{sub}"),
                        workspace_id: "ws-conc".into(),
                        session_id: None,
                        timestamp_utc: "2026-12-24T00:00:00Z".into(),
                        target_id: "local".into(),
                        inputs: vec![],
                        script: GeoComputeScriptInfo {
                            rel_path: "scripts/c.py".into(),
                            sha256: "b".repeat(64),
                        },
                        args: vec![],
                        env_fingerprint: EnvFingerprint::default(),
                        exit_code: 0,
                        duration_ms: 1,
                        outputs: vec![],
                        ..Default::default()
                    };
                    append_lineage_entry(&p, entry).expect("concurrent append ok");
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(verify_lineage_chain(&lineage_path).unwrap(), 32);

        let sample_file = dir.join("sample.bin");
        fs::write(&sample_file, vec![42u8; 1024]).unwrap();
        let cancelled = AtomicBool::new(true);
        assert!(sha256_file_cancellable(&sample_file, Some(&cancelled)).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn geo_compute_preflight_and_postflight_physics_guard_wire_cleanly() {
        let blocked_input = GeoComputeInput {
            workspace_id: "ws-phy".into(),
            script_rel_path: "scripts/bad.py".into(),
            script_content: Some("import pickle\n".into()),
            env_name: None,
            args: vec![],
            input_mounts: vec![],
            timeout_sec: 60,
            auto_inspect: true,
            allow_constant_mask: false,
            readonly_verify: false,
            max_memory_mb: None,
            target: None,
        };
        let pre = preflight_geo_compute(&blocked_input, None);
        assert!(pre.has_blocking());
        assert!(pre.rule_ids().contains(&"PHY-OPT-004".to_owned()));

        let clean_input = GeoComputeInput {
            workspace_id: "ws-phy".into(),
            script_rel_path: "scripts/good.py".into(),
            script_content: Some("print('ok')\n".into()),
            env_name: None,
            args: vec![],
            input_mounts: vec![],
            timeout_sec: 60,
            auto_inspect: true,
            allow_constant_mask: false,
            readonly_verify: false,
            max_memory_mb: None,
            target: None,
        };
        let pre_ok = preflight_geo_compute(&clean_input, None);
        assert!(pre_ok.passed);

        let bad_artifact = GeoComputeArtifact {
            rel_path: "scratch/outputs/empty.tif".into(),
            uri: "file:///ws/scratch/outputs/empty.tif".into(),
            kind: "geotiff".into(),
            size_bytes: 128,
            sha256: "a".repeat(64),
            fingerprint_strategy: Some(crate::lineage_fingerprint::FingerprintStrategy::Sha256Full),
            health_check: Some(summarize_numeric_samples(
                &[-9999.0, -9999.0],
                Some(-9999.0),
                None,
                vec![1, 1, 2],
                Some("float32".into()),
            )),
            quicklook: None,
        };
        let post = postflight_geo_compute(&[bad_artifact]);
        assert!(post.has_blocking());
        assert!(post.rule_ids().contains(&"PHY-CRS-003".to_owned()));
        assert!(post.rule_ids().contains(&"PHY-OPT-003".to_owned()));
    }

    #[test]
    fn postflight_allows_constant_mask_and_opt_in_while_blocking_constant_science_rasters() {
        let make_constant = |rel_path: &str, val: f64, dtype: &str| GeoComputeArtifact {
            rel_path: rel_path.to_owned(),
            uri: format!("file:///ws/{rel_path}"),
            kind: "geotiff".into(),
            size_bytes: 256,
            sha256: "c".repeat(64),
            fingerprint_strategy: Some(crate::lineage_fingerprint::FingerprintStrategy::Sha256Full),
            health_check: Some(summarize_numeric_samples(
                &[val, val, val, val],
                Some(255.0),
                Some("EPSG:32649".into()),
                vec![1, 2, 2],
                Some(dtype.to_owned()),
            )),
            quicklook: None,
        };

        // Canonical mask/classification/QA rasters pass postflight when uniform.
        for path in [
            "scratch/outputs/cloud_mask.tif",
            "scratch/outputs/water_mask.tif",
            "scratch/outputs/qa_pixel.tif",
            "scratch/outputs/landcover_class.tif",
            "scratch/outputs/valid_pixels.tif",
            "scratch/outputs/flood_binary.tif",
        ] {
            let mask_art = make_constant(path, 0.0, "uint8");
            let rep = postflight_geo_compute(&[mask_art]);
            assert!(
                rep.passed && rep.findings.is_empty(),
                "expected mask {path} to pass postflight, got {rep:?}"
            );
        }

        // Non-mask science rasters (including masked continuous products) are still blocked by PHY-OPT-003.
        for path in [
            "scratch/outputs/ndvi.tif",
            "scratch/outputs/ndvi_masked.tif",
            "scratch/outputs/dem.tif",
        ] {
            let sci_art = make_constant(path, 0.42, "float32");
            let rep = postflight_geo_compute(&[sci_art]);
            assert!(
                rep.has_blocking() && rep.rule_ids().contains(&"PHY-OPT-003".to_owned()),
                "expected constant science raster {path} to be blocked by PHY-OPT-003, got {rep:?}"
            );
        }

        // Explicit opt-in allows a custom-named uniform raster through postflight...
        let custom_art = make_constant("scratch/outputs/region_id.tif", 1.0, "uint8");
        assert!(postflight_geo_compute(std::slice::from_ref(&custom_art)).has_blocking());
        let opt_in_rep =
            postflight_geo_compute_with_options(std::slice::from_ref(&custom_art), true);
        assert!(opt_in_rep.passed, "{opt_in_rep:?}");

        // ...while ALL_NODATA and MISSING_CRS remain blocked even with opt-in.
        let all_nodata_mask = GeoComputeArtifact {
            rel_path: "scratch/outputs/cloud_mask.tif".into(),
            uri: "file:///ws/scratch/outputs/cloud_mask.tif".into(),
            kind: "geotiff".into(),
            size_bytes: 128,
            sha256: "d".repeat(64),
            fingerprint_strategy: Some(crate::lineage_fingerprint::FingerprintStrategy::Sha256Full),
            health_check: Some(summarize_numeric_samples(
                &[255.0, 255.0],
                Some(255.0),
                None,
                vec![1, 1, 2],
                Some("uint8".into()),
            )),
            quicklook: None,
        };
        let blocked_nodata = postflight_geo_compute_with_options(&[all_nodata_mask], true);
        assert!(blocked_nodata.has_blocking());
        assert!(blocked_nodata
            .rule_ids()
            .contains(&"PHY-CRS-003".to_owned()));
        assert!(blocked_nodata
            .rule_ids()
            .contains(&"PHY-OPT-003".to_owned()));

        // Verify optional JSON deserialization backwards compatibility.
        let default_parsed: GeoComputeInput = serde_json::from_value(json!({
            "workspace_id": "ws-1",
            "script_rel_path": "scripts/mask.py"
        }))
        .unwrap();
        assert!(!default_parsed.allow_constant_mask);
        let opt_in_parsed: GeoComputeInput = serde_json::from_value(json!({
            "workspace_id": "ws-1",
            "script_rel_path": "scripts/mask.py",
            "allow_constant_mask": true
        }))
        .unwrap();
        assert!(opt_in_parsed.allow_constant_mask);
    }

    #[test]
    fn lineage_entry_backward_compat_deserializes_legacy_jsonl_and_chains_code_runner_meta() {
        let dir = temp_dir("lineage-legacy-compat");
        let path = dir.join(".eostage").join("lineage.jsonl");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let legacy = json!({"schema_version":1,"lineage_entry_id":"lin-1","run_id":"run-1","workspace_id":"ws-1","timestamp_utc":"2026-12-20T00:00:00Z","target_id":"local","inputs":[],"script":{"rel_path":"old.py","sha256":"a".repeat(64)},"args":[],"env_fingerprint":EnvFingerprint::default(),"exit_code":0,"duration_ms":10,"outputs":[],"prev_entry_sha256":"0".repeat(64)}).to_string();
        fs::write(&path, format!("{legacy}\n")).unwrap();
        let mut next: LineageEntry = serde_json::from_str(&legacy).unwrap();
        assert!(next.code_runner_meta.is_none() && verify_lineage_chain(&path).unwrap() == 1);
        next.lineage_entry_id = "lin-2".into();
        next.prev_entry_sha256.clear();
        next.code_runner_meta = Some(serde_json::from_value(json!({"script_id":"ndvi","script_version":1,"compute_target":{"kind":"cloud_gee","language":"python","bbox":[117.0,31.0,118.0,32.0]},"source_kind":"gee_cloud","approval_id":"gee-appr-1"})).unwrap());
        let app = append_lineage_entry(&path, next).unwrap();
        assert_eq!(
            (app.prev_entry_sha256, verify_lineage_chain(&path).unwrap()),
            (sha256_hex(legacy.as_bytes()), 2)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validates_and_clamps_max_memory_mb_and_classifies_memory_limit_exceeded() {
        assert_eq!(
            validate_max_memory_mb(None).unwrap(),
            DEFAULT_GEO_COMPUTE_MAX_MEMORY_MB
        );
        assert_eq!(
            validate_max_memory_mb(Some(MIN_GEO_COMPUTE_MAX_MEMORY_MB)).unwrap(),
            MIN_GEO_COMPUTE_MAX_MEMORY_MB
        );
        assert_eq!(
            validate_max_memory_mb(Some(MAX_GEO_COMPUTE_MAX_MEMORY_MB)).unwrap(),
            MAX_GEO_COMPUTE_MAX_MEMORY_MB
        );
        assert!(validate_max_memory_mb(Some(0)).is_err());
        assert!(validate_max_memory_mb(Some(MIN_GEO_COMPUTE_MAX_MEMORY_MB - 1)).is_err());
        assert!(validate_max_memory_mb(Some(MAX_GEO_COMPUTE_MAX_MEMORY_MB + 1)).is_err());

        assert_eq!(clamp_max_memory_mb(None), DEFAULT_GEO_COMPUTE_MAX_MEMORY_MB);
        assert_eq!(clamp_max_memory_mb(Some(16)), MIN_GEO_COMPUTE_MAX_MEMORY_MB);
        assert_eq!(
            clamp_max_memory_mb(Some(999_999)),
            MAX_GEO_COMPUTE_MAX_MEMORY_MB
        );

        let backward_compat: GeoComputeInput = serde_json::from_value(json!({
            "workspace_id": "ws-mem",
            "script_rel_path": "scripts/run.py"
        }))
        .unwrap();
        assert_eq!(backward_compat.max_memory_mb, None);
        assert!(validate_geo_compute_input(&backward_compat).is_ok());

        let invalid_mem: GeoComputeInput = serde_json::from_value(json!({
            "workspace_id": "ws-mem",
            "script_rel_path": "scripts/run.py",
            "max_memory_mb": 64
        }))
        .unwrap();
        assert!(validate_geo_compute_input(&invalid_mem).is_err());

        let schema = geo_compute_tool_schema();
        assert_eq!(
            schema["properties"]["max_memory_mb"]["default"],
            json!(DEFAULT_GEO_COMPUTE_MAX_MEMORY_MB)
        );
        assert_eq!(
            schema["properties"]["max_memory_mb"]["maximum"],
            json!(MAX_GEO_COMPUTE_MAX_MEMORY_MB)
        );

        assert!(classify_memory_limit_exceeded(false, 256, Some(200 * 1024 * 1024)).is_none());
        let tripped = classify_memory_limit_exceeded(true, 256, Some(260 * 1024 * 1024)).unwrap();
        assert_eq!(tripped.reason, MEMORY_LIMIT_EXCEEDED_REASON);
        assert_eq!(tripped.max_memory_mb, 256);
        assert_eq!(tripped.peak_rss_bytes, Some(260 * 1024 * 1024));
        let rss_only = classify_memory_limit_exceeded(false, 256, Some(257 * 1024 * 1024)).unwrap();
        assert_eq!(rss_only.reason, MEMORY_LIMIT_EXCEEDED_REASON);
    }

    #[test]
    fn worker_lineage_sidecar_verifies_schema_rehashes_and_rejects_tampering_and_escapes() {
        let dir = temp_dir("sidecar-verify");
        let ws = dir.join("ws");
        let outputs = ws.join("scratch/outputs");
        fs::create_dir_all(&outputs).unwrap();
        let outside = dir.join("outside.txt");
        fs::write(&outside, b"outside-secret").unwrap();

        let good_file = outputs.join("opgd_results.json");
        fs::write(&good_file, br#"{"q":0.75}"#).unwrap();
        let good_hash = sha256_file(&good_file).unwrap();

        let tampered_file = outputs.join("delta_ndvi.tif");
        fs::write(&tampered_file, b"real-raster-bytes").unwrap();
        let real_tampered_hash = sha256_file(&tampered_file).unwrap();
        let fake_hash = "f".repeat(64);

        #[cfg(unix)]
        let symlink_name = "escape_link.tif";
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, outputs.join(symlink_name)).unwrap();

        let sidecar_outputs = vec![
            json!({
                "rel_path": "opgd_results.json",
                "role": "results",
                "sha256": good_hash,
                "size_bytes": 12,
                "crs": "EPSG:32650",
                "unit": "dimensionless",
                "valid_fraction": 1.0
            }),
            json!({
                "rel_path": "outputs/delta_ndvi.tif",
                "role": "change_map",
                "sha256": fake_hash,
                "size_bytes": 999999,
                "unit": "index",
                "valid_fraction": 1.5
            }),
            json!({
                "rel_path": "../secret.txt",
                "sha256": good_hash
            }),
            json!({
                "rel_path": ".eostage/lineage.jsonl",
                "sha256": good_hash
            }),
            json!({
                "rel_path": WORKER_LINEAGE_SIDECAR_FILENAME
            }),
            json!({
                "rel_path": "/etc/passwd"
            }),
            #[cfg(unix)]
            json!({
                "rel_path": symlink_name,
                "sha256": good_hash
            }),
        ];

        let sidecar_path = outputs.join(WORKER_LINEAGE_SIDECAR_FILENAME);
        let payload = json!({
            "schema_version": WORKER_LINEAGE_SIDECAR_SCHEMA,
            "skill_id": "geodetector-opgd",
            "skill_version": "0.2.0",
            "seed": 42,
            "parameters": {"k_min": 3, "k_max": 8},
            "inputs": [{"rel_path": "raw/dem.tif", "crs": "EPSG:4326"}],
            "outputs": sidecar_outputs,
            "qa_checks": [{"rule_id": "PHY-CRS-001", "status": "passed", "detail": "projected"}],
            "units": {"q": "dimensionless"},
            "warnings": []
        });
        fs::write(&sidecar_path, serde_json::to_vec(&payload).unwrap()).unwrap();

        let report =
            parse_and_verify_worker_lineage_sidecar(&sidecar_path, &outputs, &ws, None).unwrap();
        assert_eq!(report.schema_version, WORKER_LINEAGE_SIDECAR_SCHEMA);
        assert_eq!(report.skill_id.as_deref(), Some("geodetector-opgd"));
        assert_eq!(report.seed, Some(42));
        assert_eq!(report.verified_outputs.len(), 2);
        assert_eq!(report.hash_mismatches, 1);

        let good_out = report
            .verified_outputs
            .iter()
            .find(|o| o.rel_path.ends_with("opgd_results.json"))
            .unwrap();
        assert_eq!(good_out.host_sha256, good_hash);
        assert!(!good_out.hash_mismatch);
        assert_eq!(good_out.valid_fraction, Some(1.0));

        let tampered_out = report
            .verified_outputs
            .iter()
            .find(|o| o.rel_path.ends_with("delta_ndvi.tif"))
            .unwrap();
        assert_eq!(tampered_out.host_sha256, real_tampered_hash);
        assert_ne!(tampered_out.host_sha256, fake_hash);
        assert!(tampered_out.hash_mismatch);
        assert_eq!(tampered_out.size_bytes, b"real-raster-bytes".len() as u64);
        assert_eq!(tampered_out.valid_fraction, None);
        assert!(report
            .qa_checks
            .iter()
            .any(|c| c.rule_id == "SIDECAR-SHA256-MISMATCH"));

        #[cfg(unix)]
        assert_eq!(report.rejected_outputs.len(), 5);
        #[cfg(not(unix))]
        assert_eq!(report.rejected_outputs.len(), 4);

        // Wrong schema version fails closed.
        let bad_schema_path = outputs.join("bad_schema.json");
        fs::write(
            &bad_schema_path,
            serde_json::to_vec(&json!({"schema_version": "unknown.v99"})).unwrap(),
        )
        .unwrap();
        assert!(
            parse_and_verify_worker_lineage_sidecar(&bad_schema_path, &outputs, &ws, None).is_err()
        );

        // Oversized sidecar (> 1 MiB) fails closed.
        let huge_path = outputs.join("huge.json");
        fs::write(
            &huge_path,
            vec![b' '; (MAX_WORKER_LINEAGE_SIDECAR_BYTES + 1) as usize],
        )
        .unwrap();
        assert!(parse_and_verify_worker_lineage_sidecar(&huge_path, &outputs, &ws, None).is_err());

        // Symlinked sidecar itself fails closed.
        #[cfg(unix)]
        {
            let sym_sidecar = outputs.join("sym_sidecar.json");
            std::os::unix::fs::symlink(&outside, &sym_sidecar).unwrap();
            assert!(
                parse_and_verify_worker_lineage_sidecar(&sym_sidecar, &outputs, &ws, None).is_err()
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sidecar_supports_s2_parity_redacts_parameters_and_rejects_symlinked_zone_w_root() {
        let dir = temp_dir("sidecar-r2-parity");
        let ws = dir.join("ws");
        let sub_out = ws.join("scratch/outputs/opgd_run");
        fs::create_dir_all(&sub_out).unwrap();

        let res_file = sub_out.join("opgd_results.json");
        fs::write(&res_file, br#"{"q":0.75}"#).unwrap();
        let res_hash = sha256_file(&res_file).unwrap();

        let mut params = serde_json::Map::new();
        params.insert("k_max".to_owned(), json!(8));
        params.insert("api_token".to_owned(), json!("sk-should-redact-12345"));
        params.insert("a_note".to_owned(), json!("ok\u{0000}\u{0007}line"));
        for idx in 0..70 {
            params.insert(format!("extra_{idx:02}"), json!(idx));
        }

        let sidecar_path = sub_out.join(WORKER_LINEAGE_SIDECAR_FILENAME);
        let payload = json!({
            "schema_version": WORKER_LINEAGE_SIDECAR_SCHEMA,
            "generated_at_utc": "2026-12-31T00:00:00Z",
            "skill_id": "geodetector-opgd",
            "skill_version": "0.2.0",
            "seed": -42,
            "parameters": params,
            "inputs": [{
                "rel_path": "/Users/alice/private/dem.tif",
                "sha256": res_hash,
                "size_bytes": 100,
                "crs": "EPSG:4326",
                "unit": "m"
            }],
            "outputs": [{
                "rel_path": "opgd_results.json",
                "role": "results",
                "sha256": res_hash,
                "size_bytes": 10,
                "stats": {"min": 0.0, "max": 1.0}
            }],
            "qa_checks": [{"rule_id": "PHY-CRS-001", "status": "passed", "detail": "ok"}],
            "runtime": {"python": "3.11.9", "platform": "Darwin"}
        });
        fs::write(&sidecar_path, serde_json::to_vec(&payload).unwrap()).unwrap();

        let outputs_root = ws.join("scratch/outputs");
        let report =
            parse_and_verify_worker_lineage_sidecar(&sidecar_path, &outputs_root, &ws, None)
                .unwrap();
        assert_eq!(report.seed, Some(-42));
        assert_eq!(
            report.generated_at_utc.as_deref(),
            Some("2026-12-31T00:00:00Z")
        );
        assert_eq!(report.inputs.len(), 1);
        assert_eq!(report.inputs[0].rel_path, "dem.tif");
        assert_eq!(
            report.runtime.as_ref().and_then(|r| r.python.as_deref()),
            Some("3.11.9")
        );
        assert_eq!(report.verified_outputs.len(), 1);
        assert_eq!(
            report.verified_outputs[0].stats,
            Some(json!({"min": 0.0, "max": 1.0}))
        );
        assert!(report.parameters.len() <= MAX_SIDECAR_PARAM_KEYS);
        assert_eq!(
            report.parameters.get("api_token"),
            Some(&json!("[REDACTED]"))
        );
        assert_eq!(report.parameters.get("a_note"), Some(&json!("okline")));
        assert!(report
            .qa_checks
            .iter()
            .any(|c| c.rule_id == "SIDECAR-PARAMETERS-TRUNCATED"));

        // Symlinked zone_w_root (`scratch/outputs` replaced with symlink) must be rejected.
        #[cfg(unix)]
        {
            let real_dir = dir.join("real_outside_dir");
            fs::create_dir_all(&real_dir).unwrap();
            let ws_sym = dir.join("ws_sym");
            fs::create_dir_all(ws_sym.join("scratch")).unwrap();
            let sym_outputs = ws_sym.join("scratch/outputs");
            std::os::unix::fs::symlink(&real_dir, &sym_outputs).unwrap();
            let sym_sc = real_dir.join(WORKER_LINEAGE_SIDECAR_FILENAME);
            fs::write(&sym_sc, serde_json::to_vec(&payload).unwrap()).unwrap();
            assert!(
                parse_and_verify_worker_lineage_sidecar(&sym_sc, &sym_outputs, &ws_sym, None)
                    .is_err()
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn geo_compute_output_backward_compat_and_compact_observation_summary() {
        // Legacy JSON without quarantined_artifacts / quarantine_diagnostics / persistence_error
        // must deserialize cleanly with default empty values.
        let legacy_val = json!({
            "run_id": "gc_legacy_1",
            "workspace_id": "ws-1",
            "target_id": "local",
            "status": "succeeded",
            "exit_code": 0,
            "duration_ms": 55,
            "script": { "rel_path": "scripts/ok.py", "sha256": "a".repeat(64) },
            "env_fingerprint": EnvFingerprint::default(),
            "logs": {
                "stdout": "done\n",
                "stderr": "",
                "truncated": false,
                "complete": true
            },
            "artifacts": [],
            "lineage_entry_id": "lin_1",
            "physics_guard": {
                "passed": true,
                "highest_severity": null,
                "findings": []
            }
        });
        let parsed: GeoComputeOutput =
            serde_json::from_value(legacy_val).expect("legacy GeoComputeOutput deserializes");
        assert!(parsed.quarantined_artifacts.is_empty());
        assert!(parsed.quarantine_diagnostics.is_empty());
        assert!(parsed.persistence_error.is_none());

        // Re-serialization skips empty optional fields to keep JSON backward-compatible.
        let encoded = serde_json::to_value(&parsed).unwrap();
        assert!(encoded.get("quarantined_artifacts").is_none());
        assert!(encoded.get("quarantine_diagnostics").is_none());
        assert!(encoded.get("persistence_error").is_none());

        // Passing physics_guard with 0 findings produces a compact single-line summary
        // without an empty physics_guard warning block.
        let compact_ok = parsed.compact_observation_summary();
        assert_eq!(compact_ok.lines().count(), 1);
        assert!(compact_ok.contains("status=succeeded"));
        assert!(!compact_ok.contains("physics_guard"));
        assert!(!compact_ok.contains("quarantined"));

        // Blocked run with findings + quarantined artifacts + diagnostics surfaces them concisely.
        let mut blocked = parsed;
        blocked.status = GeoComputeStatus::Failed;
        blocked.lineage_entry_id.clear();
        blocked.physics_guard = Some(postflight_geo_compute(&[GeoComputeArtifact {
            rel_path: "scratch/outputs/bad.tif".into(),
            uri: "file:///ws/scratch/outputs/bad.tif".into(),
            kind: "geotiff".into(),
            size_bytes: 64,
            sha256: "b".repeat(64),
            fingerprint_strategy: None,
            health_check: Some(summarize_numeric_samples(
                &[1.0, 2.0],
                None,
                None,
                vec![1, 1, 2],
                Some("float32".into()),
            )),
            quicklook: None,
        }]));
        blocked.quarantined_artifacts.push(QuarantinedArtifact {
            original_rel_path: "scratch/outputs/bad.tif".into(),
            quarantined_rel_path: "scratch/.runs/gc_legacy_1/quarantine/outputs/bad.tif".into(),
            action: "moved_new_output".into(),
            restored_original: false,
        });
        let compact_blocked = blocked.compact_observation_summary();
        assert!(compact_blocked.contains("physics_guard: blocked"));
        assert!(compact_blocked.contains("PHY-CRS-003"));
        assert!(compact_blocked.contains(
            "scratch/outputs/bad.tif -> scratch/.runs/gc_legacy_1/quarantine/outputs/bad.tif"
        ));
    }
}
