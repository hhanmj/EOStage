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

/// Computes SHA-256 hex digest of a file streamed in 64 KiB chunks while
/// polling an optional cooperative cancellation flag between reads.
pub fn sha256_file_cancellable(
    path: &Path,
    cancel_flag: Option<&AtomicBool>,
) -> Result<String, GeoComputeError> {
    use std::io::Read;
    let mut file = File::open(path)?;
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
}
