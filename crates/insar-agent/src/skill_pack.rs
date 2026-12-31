//! Declarative EOStage skill pack manifest (`skill-pack.manifest.v1.json`),
//! canonical content-digest trust chain, strict allowlist-only file reader,
//! and independent default-deny tiered permission grant store.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::semver_gate::{
    evaluate_host_compatibility, HostCompatibility, SemVer, SKILL_PACK_API_VERSION_V1,
};

/// Supported declarative skill pack manifest schema version.
pub const SKILL_PACK_MANIFEST_SCHEMA_VERSION: u32 = 1;
/// Domain separation prefix for canonical skill pack content digests.
pub const CANONICAL_DIGEST_DOMAIN: &[u8] = b"eostage.skill-pack.canonical.v1\0";

/// Hard upper bounds enforcing fail-closed validation and resource safety.
pub const MAX_SKILL_PACK_MANIFEST_BYTES: usize = 256 * 1024;
pub const MAX_SKILL_PACK_FILES: usize = 64;
pub const MAX_SKILL_PACK_FILE_BYTES: u64 = 256 * 1024;
pub const MAX_SKILL_PACK_TOTAL_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_SKILL_PACK_MCP_TOOLS: usize = 64;
pub const MAX_SKILL_PACK_NAME_CHARS: usize = 128;
pub const MAX_SKILL_PACK_REL_PATH_BYTES: usize = 256;
pub const MIN_JOB_TTL_SECONDS: u64 = 60;
pub const MAX_JOB_TTL_SECONDS: u64 = 7_200;

/// Schema version for persisted `grants.json`.
pub const GRANT_STORE_SCHEMA_VERSION: u32 = 1;

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Typed fail-closed errors for skill pack validation, digests, file access,
/// and permission grant persistence.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SkillPackError {
    #[error("SKILL_PACK_MANIFEST_TOO_LARGE: {0}")]
    ManifestTooLarge(String),
    #[error("SKILL_PACK_DUPLICATE_JSON_KEY: {0}")]
    DuplicateJsonKey(String),
    #[error("SKILL_PACK_SCHEMA_INVALID: {0}")]
    SchemaInvalid(String),
    #[error("SKILL_PACK_INVALID_FILE_PATH: '{path}': {reason}")]
    InvalidFilePath { path: String, reason: String },
    #[error("SKILL_PACK_FILE_OUTSIDE_ALLOWLIST: '{path}' is not declared in manifest.files")]
    FileOutsideAllowlist { path: String },
    #[error("SKILL_PACK_SYMLINK_ESCAPE: symlink encountered while resolving '{path}'")]
    SymlinkEscape { path: String },
    #[error("SKILL_PACK_PATH_ESCAPE: '{path}' resolves outside pack root")]
    PathEscape { path: String },
    #[error("SKILL_PACK_NOT_A_REGULAR_FILE: '{path}' is not a regular file")]
    NotARegularFile { path: String },
    #[error(
        "SKILL_PACK_FILE_SIZE_MISMATCH: '{path}' expected {expected} bytes, got {actual} bytes"
    )]
    FileSizeMismatch {
        path: String,
        expected: u64,
        actual: u64,
    },
    #[error("SKILL_PACK_FILE_DIGEST_MISMATCH: '{path}' expected {expected}, got {actual}")]
    FileDigestMismatch {
        path: String,
        expected: String,
        actual: String,
    },
    #[error("SKILL_PACK_TRANSPORT_DIGEST_MISMATCH: expected {expected}, got {actual}")]
    TransportDigestMismatch { expected: String, actual: String },
    #[error("SKILL_PACK_DIGEST_MISMATCH: pack '{pack_id}' expected {expected}, got {actual}")]
    DigestMismatch {
        pack_id: String,
        expected: String,
        actual: String,
    },
    #[error("SKILL_PACK_GRANT_STORE_INVALID: {0}")]
    GrantStoreInvalid(String),
    #[error("SKILL_PACK_IO_ERROR: {0}")]
    Io(String),
}

/// Independent capability keys supported by EOStage skill packs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SkillPackCapability {
    #[serde(rename = "data.read")]
    DataRead,
    #[serde(rename = "task.commit")]
    TaskCommit,
    #[serde(rename = "script.run")]
    ScriptRun,
    #[serde(rename = "mcp.tools")]
    McpTools,
}

/// Independent default-deny permission set for a skill pack.
///
/// Every capability is toggled and enforced independently:
/// - `data.read`: read-only workspace/skill metadata and session-scoped result reads
/// - `task.commit`: state-mutating or disk-writing async jobs
/// - `script.run`: pack-referenced analysis script execution inside bounded runner
/// - `mcp.tools`: strictly opt-in MCP/ACP catalog tool exposure (decoupled from local read)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillPackPermissions {
    #[serde(rename = "data.read")]
    pub data_read: bool,
    #[serde(rename = "task.commit")]
    pub task_commit: bool,
    #[serde(rename = "script.run")]
    pub script_run: bool,
    #[serde(rename = "mcp.tools")]
    pub mcp_tools: bool,
}

impl SkillPackPermissions {
    /// Strict default-deny permission set (all capabilities disabled).
    pub const fn deny_all() -> Self {
        Self {
            data_read: false,
            task_commit: false,
            script_run: false,
            mcp_tools: false,
        }
    }

    /// Maximum ceiling where all four capabilities are permitted (e.g. permissive host policy).
    pub const fn allow_all() -> Self {
        Self {
            data_read: true,
            task_commit: true,
            script_run: true,
            mcp_tools: true,
        }
    }

    /// Read-only permission set (`data.read` only; all elevated capabilities denied).
    pub const fn read_only() -> Self {
        Self {
            data_read: true,
            task_commit: false,
            script_run: false,
            mcp_tools: false,
        }
    }

    /// Component-wise logical intersection (`self & other`).
    pub const fn intersect(self, other: Self) -> Self {
        Self {
            data_read: self.data_read && other.data_read,
            task_commit: self.task_commit && other.task_commit,
            script_run: self.script_run && other.script_run,
            mcp_tools: self.mcp_tools && other.mcp_tools,
        }
    }

    /// Effective runtime permissions: `manifest.permissions & user_grant & host_policy`.
    pub const fn effective(manifest: Self, user_grant: Self, host_policy: Self) -> Self {
        manifest.intersect(user_grant).intersect(host_policy)
    }

    /// Returns `true` if `cap` is enabled in this permission set.
    pub const fn has(self, cap: SkillPackCapability) -> bool {
        match cap {
            SkillPackCapability::DataRead => self.data_read,
            SkillPackCapability::TaskCommit => self.task_commit,
            SkillPackCapability::ScriptRun => self.script_run,
            SkillPackCapability::McpTools => self.mcp_tools,
        }
    }

    /// Return a copy with a single capability toggled independently.
    pub const fn with_capability(mut self, cap: SkillPackCapability, allowed: bool) -> Self {
        match cap {
            SkillPackCapability::DataRead => self.data_read = allowed,
            SkillPackCapability::TaskCommit => self.task_commit = allowed,
            SkillPackCapability::ScriptRun => self.script_run = allowed,
            SkillPackCapability::McpTools => self.mcp_tools = allowed,
        }
        self
    }

    /// Returns `true` if any elevated capability (`task.commit`, `script.run`, `mcp.tools`) is enabled.
    pub const fn allows_any_elevated(self) -> bool {
        self.task_commit || self.script_run || self.mcp_tools
    }
}

/// Kind of allowlisted file within a skill pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillPackFileKind {
    Entrypoint,
    Reference,
    Schema,
    Asset,
    Script,
    License,
}

/// One allowlisted file entry inside `skill-pack.manifest.v1.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillPackFileEntry {
    pub path: String,
    pub kind: SkillPackFileKind,
    pub sha256: String,
    pub size_bytes: u64,
}

/// Session and job lifetime bounds declared by a skill pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillPackLifetime {
    pub session_scoped_handles: bool,
    pub max_job_ttl_seconds: u64,
    pub cleanup_on_session_close: bool,
}

impl SkillPackLifetime {
    /// Returns `max_job_ttl_seconds` clamped strictly to `60..=7200` seconds.
    pub const fn clamped_max_job_ttl_seconds(&self) -> u64 {
        if self.max_job_ttl_seconds < MIN_JOB_TTL_SECONDS {
            MIN_JOB_TTL_SECONDS
        } else if self.max_job_ttl_seconds > MAX_JOB_TTL_SECONDS {
            MAX_JOB_TTL_SECONDS
        } else {
            self.max_job_ttl_seconds
        }
    }
}

/// MCP exposure mode for a skill pack.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpExposureMode {
    #[default]
    None,
    CatalogFirst,
}

/// Execution mode for an exposed skill pack MCP tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpExecutionMode {
    SyncRead,
    AsyncJob,
}

/// Confirmation tier for an exposed skill pack MCP tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpToolTier {
    Read,
    Disclose,
    Confirm,
}

/// Declarative specification of one MCP tool exposed by a skill pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillPackMcpToolSpec {
    pub tool_id: String,
    pub execution_mode: McpExecutionMode,
    pub tier: McpToolTier,
    pub schema_file: String,
}

/// Optional MCP tool exposure block inside `skill-pack.manifest.v1.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillPackMcpExposure {
    pub mode: McpExposureMode,
    #[serde(default)]
    pub tools: Vec<SkillPackMcpToolSpec>,
}

/// Declarative contract for `skill-pack.manifest.v1.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillPackManifestV1 {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub api_version: String,
    pub min_host_version: String,
    pub max_host_version_exclusive: String,
    pub permissions: SkillPackPermissions,
    pub files: Vec<SkillPackFileEntry>,
    pub lifetime: SkillPackLifetime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_exposure: Option<SkillPackMcpExposure>,
}

impl SkillPackManifestV1 {
    /// Parse and strictly validate a raw `skill-pack.manifest.v1.json` document.
    /// Rejects oversized payloads, duplicate JSON keys, unknown fields, and any
    /// schema/security invariant violation.
    pub fn parse_json(raw_json: &str) -> Result<Self, SkillPackError> {
        if raw_json.is_empty() {
            return Err(SkillPackError::SchemaInvalid(
                "skill pack manifest JSON is empty".to_owned(),
            ));
        }
        if raw_json.len() > MAX_SKILL_PACK_MANIFEST_BYTES {
            return Err(SkillPackError::ManifestTooLarge(format!(
                "manifest exceeds {MAX_SKILL_PACK_MANIFEST_BYTES} bytes"
            )));
        }
        reject_duplicate_json_keys(raw_json)?;
        let manifest: Self = serde_json::from_str(raw_json)
            .map_err(|e| SkillPackError::SchemaInvalid(format!("invalid manifest JSON: {e}")))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Fail-closed validation of all manifest schema, path, size, SemVer,
    /// lifetime, and MCP exposure invariants.
    pub fn validate(&self) -> Result<(), SkillPackError> {
        if self.schema_version != SKILL_PACK_MANIFEST_SCHEMA_VERSION {
            return Err(SkillPackError::SchemaInvalid(format!(
                "unsupported schema_version {} (expected {SKILL_PACK_MANIFEST_SCHEMA_VERSION})",
                self.schema_version
            )));
        }

        validate_skill_pack_id(&self.id, "id")?;
        validate_display_name(&self.name)?;

        if self.api_version != SKILL_PACK_API_VERSION_V1 {
            return Err(SkillPackError::SchemaInvalid(format!(
                "unsupported api_version '{}' (expected '{SKILL_PACK_API_VERSION_V1}')",
                self.api_version
            )));
        }

        let _pack_ver = SemVer::parse(&self.version)
            .map_err(|e| SkillPackError::SchemaInvalid(format!("invalid version: {e}")))?;
        let min_host = SemVer::parse(&self.min_host_version)
            .map_err(|e| SkillPackError::SchemaInvalid(format!("invalid min_host_version: {e}")))?;
        let max_host = SemVer::parse(&self.max_host_version_exclusive).map_err(|e| {
            SkillPackError::SchemaInvalid(format!("invalid max_host_version_exclusive: {e}"))
        })?;
        if min_host >= max_host {
            return Err(SkillPackError::SchemaInvalid(format!(
                "min_host_version ({min_host}) must be strictly less than max_host_version_exclusive ({max_host})"
            )));
        }

        if self.files.is_empty() {
            return Err(SkillPackError::SchemaInvalid(
                "files allowlist must not be empty".to_owned(),
            ));
        }
        if self.files.len() > MAX_SKILL_PACK_FILES {
            return Err(SkillPackError::SchemaInvalid(format!(
                "files allowlist exceeds cap of {MAX_SKILL_PACK_FILES} entries"
            )));
        }

        let mut total_bytes: u64 = 0;
        let mut prev_path: Option<&str> = None;
        let mut allowlisted_paths = BTreeSet::new();

        for entry in &self.files {
            validate_skill_pack_rel_path(&entry.path)?;
            if let Some(prev) = prev_path {
                if entry.path.as_str() == prev {
                    return Err(SkillPackError::SchemaInvalid(format!(
                        "duplicate file path '{}' in manifest.files",
                        entry.path
                    )));
                }
                if entry.path.as_str() < prev {
                    return Err(SkillPackError::SchemaInvalid(format!(
                        "manifest.files must be strictly sorted by UTF-8 byte order ('{}' after '{prev}')",
                        entry.path
                    )));
                }
            }
            prev_path = Some(&entry.path);
            validate_sha256_hex(&entry.sha256, &format!("files['{}'].sha256", entry.path))?;
            if entry.size_bytes > MAX_SKILL_PACK_FILE_BYTES {
                return Err(SkillPackError::SchemaInvalid(format!(
                    "file '{}' size {} exceeds per-file cap {MAX_SKILL_PACK_FILE_BYTES}",
                    entry.path, entry.size_bytes
                )));
            }
            total_bytes = total_bytes.checked_add(entry.size_bytes).ok_or_else(|| {
                SkillPackError::SchemaInvalid("total pack payload size overflow".to_owned())
            })?;
            if total_bytes > MAX_SKILL_PACK_TOTAL_BYTES {
                return Err(SkillPackError::SchemaInvalid(format!(
                    "total pack payload size {total_bytes} exceeds cap {MAX_SKILL_PACK_TOTAL_BYTES}"
                )));
            }
            allowlisted_paths.insert(entry.path.as_str());
        }

        if let Some(exposure) = &self.mcp_exposure {
            if exposure.tools.len() > MAX_SKILL_PACK_MCP_TOOLS {
                return Err(SkillPackError::SchemaInvalid(format!(
                    "mcp_exposure.tools exceeds cap of {MAX_SKILL_PACK_MCP_TOOLS}"
                )));
            }
            if exposure.mode == McpExposureMode::None && !exposure.tools.is_empty() {
                return Err(SkillPackError::SchemaInvalid(
                    "mcp_exposure.mode is 'none' but mcp_exposure.tools is non-empty".to_owned(),
                ));
            }
            if !exposure.tools.is_empty() {
                if !self.permissions.mcp_tools {
                    return Err(SkillPackError::SchemaInvalid(
                        "non-empty mcp_exposure.tools requires permissions['mcp.tools'] == true"
                            .to_owned(),
                    ));
                }
                if !self.lifetime.session_scoped_handles {
                    return Err(SkillPackError::SchemaInvalid(
                        "non-empty mcp_exposure.tools requires lifetime.session_scoped_handles == true"
                            .to_owned(),
                    ));
                }
            }

            let mut seen_tools = BTreeSet::new();
            for tool in &exposure.tools {
                validate_skill_pack_id(&tool.tool_id, "mcp_exposure.tools[].tool_id")?;
                if !seen_tools.insert(tool.tool_id.as_str()) {
                    return Err(SkillPackError::SchemaInvalid(format!(
                        "duplicate mcp_exposure tool_id '{}'",
                        tool.tool_id
                    )));
                }
                validate_skill_pack_rel_path(&tool.schema_file)?;
                if !allowlisted_paths.contains(tool.schema_file.as_str()) {
                    return Err(SkillPackError::SchemaInvalid(format!(
                        "mcp_exposure tool '{}' references schema_file '{}' not present in manifest.files",
                        tool.tool_id, tool.schema_file
                    )));
                }
            }
        }

        Ok(())
    }

    /// Evaluate whether this skill pack is compatible with `host_version`.
    pub fn evaluate_host_compatibility(&self, host_version: &str) -> HostCompatibility {
        evaluate_host_compatibility(
            &self.api_version,
            &self.min_host_version,
            &self.max_host_version_exclusive,
            host_version,
        )
    }

    /// Look up an exact allowlist entry by verbatim relative POSIX path.
    pub fn find_file_entry(&self, rel_path: &str) -> Option<&SkillPackFileEntry> {
        self.files.iter().find(|entry| entry.path == rel_path)
    }

    /// Returns `true` when this manifest declares at least one catalog-first MCP tool.
    pub fn declares_mcp_tools(&self) -> bool {
        self.mcp_exposure
            .as_ref()
            .is_some_and(|exp| exp.mode == McpExposureMode::CatalogFirst && !exp.tools.is_empty())
    }
}

/// Validate a stable identifier against `^[a-z0-9][a-z0-9._-]{2,95}$`.
pub fn validate_skill_pack_id(value: &str, field: &str) -> Result<(), SkillPackError> {
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return Err(SkillPackError::SchemaInvalid(format!("{field} is empty")));
    };
    let valid = (3..=96).contains(&value.len())
        && (first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes.all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        });
    if !valid {
        return Err(SkillPackError::SchemaInvalid(format!(
            "{field} must match ^[a-z0-9][a-z0-9._-]{{2,95}}$"
        )));
    }
    Ok(())
}

/// Validate a 64-character lowercase hex SHA-256 string.
pub fn validate_sha256_hex(value: &str, field: &str) -> Result<(), SkillPackError> {
    let valid = value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !valid {
        return Err(SkillPackError::SchemaInvalid(format!(
            "{field} must be 64 lowercase hexadecimal characters"
        )));
    }
    Ok(())
}

fn validate_display_name(name: &str) -> Result<(), SkillPackError> {
    if name.is_empty() || name.trim() != name {
        return Err(SkillPackError::SchemaInvalid(
            "name must be non-empty without leading/trailing whitespace".to_owned(),
        ));
    }
    if name.chars().count() > MAX_SKILL_PACK_NAME_CHARS {
        return Err(SkillPackError::SchemaInvalid(format!(
            "name exceeds {MAX_SKILL_PACK_NAME_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(SkillPackError::SchemaInvalid(
            "name must not contain control characters".to_owned(),
        ));
    }
    Ok(())
}

/// Strict relative POSIX path validation for skill pack allowlist entries.
///
/// Rejects:
/// - empty or overly long paths (`> 256` bytes)
/// - leading/trailing `/`, empty segments (`//`), `\`, `:` (drive/ADS prefixes)
/// - `.` and `..` segments
/// - ASCII or Unicode control characters (including NUL)
/// - leading/trailing whitespace or trailing `.` on any segment
/// - Windows reserved DOS device names (`CON`, `PRN`, `AUX`, `NUL`, `CONIN$`,
///   `CONOUT$`, `COM1`..`COM9`, `LPT1`..`LPT9`, and superscript variants
///   `COM¹`/`COM²`/`COM³`/`LPT¹`/`LPT²`/`LPT³`) on every OS
pub fn validate_skill_pack_rel_path(path: &str) -> Result<(), SkillPackError> {
    let reject = |reason: &str| SkillPackError::InvalidFilePath {
        path: path.to_owned(),
        reason: reason.to_owned(),
    };

    if path.is_empty() {
        return Err(reject("path is empty"));
    }
    if path.len() > MAX_SKILL_PACK_REL_PATH_BYTES {
        return Err(reject("path exceeds maximum length"));
    }
    if path.starts_with('/') || path.ends_with('/') {
        return Err(reject(
            "path must be relative without leading or trailing '/'",
        ));
    }
    if path.contains('\\') {
        return Err(reject("backslash is disallowed in relative POSIX paths"));
    }
    if path.contains(':') {
        return Err(reject("colon is disallowed in relative POSIX paths"));
    }
    if path.chars().any(char::is_control) {
        return Err(reject("control characters are disallowed"));
    }

    for segment in path.split('/') {
        if segment.is_empty() {
            return Err(reject("empty path segment ('//') is disallowed"));
        }
        if segment == "." || segment == ".." {
            return Err(reject("dot traversal segments ('.' / '..') are disallowed"));
        }
        if segment.trim() != segment {
            return Err(reject(
                "leading or trailing whitespace in path segment is disallowed",
            ));
        }
        if segment.ends_with('.') {
            return Err(reject("trailing dot in path segment is disallowed"));
        }
        if is_windows_reserved_device_name(segment) {
            return Err(reject("Windows reserved device name is disallowed"));
        }
    }

    Ok(())
}

/// Cross-platform check for Windows reserved DOS device names, including
/// extensions (`CON.txt`), whitespace/dot padding before extension (`CON .txt`),
/// and superscript digits (`COM¹`, `COM²`, `COM³`, `LPT¹`, `LPT²`, `LPT³`).
pub fn is_windows_reserved_device_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment);
    let trimmed = stem.trim_end_matches(|c: char| c.is_whitespace() || c == '.');
    if trimmed.is_empty() {
        return false;
    }

    // Check ASCII-only reserved names case-insensitively.
    if trimmed.eq_ignore_ascii_case("CON")
        || trimmed.eq_ignore_ascii_case("PRN")
        || trimmed.eq_ignore_ascii_case("AUX")
        || trimmed.eq_ignore_ascii_case("NUL")
        || trimmed.eq_ignore_ascii_case("CONIN$")
        || trimmed.eq_ignore_ascii_case("CONOUT$")
    {
        return true;
    }

    // Check COM/LPT + single digit (1..=9 or superscript ¹/²/³).
    let mut chars = trimmed.chars();
    let (Some(c0), Some(c1), Some(c2), Some(c3), None) = (
        chars.next(),
        chars.next(),
        chars.next(),
        chars.next(),
        chars.next(),
    ) else {
        return false;
    };

    let prefix_com = c0.eq_ignore_ascii_case(&'c')
        && c1.eq_ignore_ascii_case(&'o')
        && c2.eq_ignore_ascii_case(&'m');
    let prefix_lpt = c0.eq_ignore_ascii_case(&'l')
        && c1.eq_ignore_ascii_case(&'p')
        && c2.eq_ignore_ascii_case(&'t');
    let is_device_digit = matches!(c3, '1'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}');

    (prefix_com || prefix_lpt) && is_device_digit
}

// ---------------------------------------------------------------------------
// Transport SHA-256 vs. Canonical Content Digest
// ---------------------------------------------------------------------------

/// Lowercase hexadecimal SHA-256 digest of raw bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    encode_hex_lower(&digest)
}

/// Encode 32 raw bytes as 64 lowercase hexadecimal ASCII characters.
pub fn encode_hex_lower(bytes: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Constant-time byte-slice equality (no early exit on mismatching content).
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Compute the transfer-only SHA-256 digest over raw archive bytes.
///
/// This digest is strictly for download/transfer verification before extraction
/// and MUST NEVER be used as the runtime trust identity of an installed pack.
pub fn compute_transport_sha256(archive_bytes: &[u8]) -> String {
    sha256_hex(archive_bytes)
}

/// Verify raw archive bytes against an expected lowercase hex `transport_sha256`.
pub fn verify_transport_sha256(
    archive_bytes: &[u8],
    expected_sha256: &str,
) -> Result<String, SkillPackError> {
    validate_sha256_hex(expected_sha256, "transport_sha256")?;
    let actual = compute_transport_sha256(archive_bytes);
    if !constant_time_eq(actual.as_bytes(), expected_sha256.as_bytes()) {
        return Err(SkillPackError::TransportDigestMismatch {
            expected: expected_sha256.to_owned(),
            actual,
        });
    }
    Ok(actual)
}

/// Serialize a validated `SkillPackManifestV1` into deterministic compact
/// canonical JSON bytes (sorted object keys recursively, compact layout).
pub fn serialize_canonical_manifest_json(
    manifest: &SkillPackManifestV1,
) -> Result<Vec<u8>, SkillPackError> {
    manifest.validate()?;
    let value = serde_json::to_value(manifest).map_err(|e| {
        SkillPackError::SchemaInvalid(format!("failed to serialize canonical manifest: {e}"))
    })?;
    let canonical = canonicalize_json_value(value);
    serde_json::to_vec(&canonical).map_err(|e| {
        SkillPackError::SchemaInvalid(format!("failed to encode canonical manifest JSON: {e}"))
    })
}

fn canonicalize_json_value(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<String, Value> = map
                .into_iter()
                .map(|(k, v)| (k, canonicalize_json_value(v)))
                .collect();
            let mut out = Map::with_capacity(sorted.len());
            for (k, v) in sorted {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(items) => {
            Value::Array(items.into_iter().map(canonicalize_json_value).collect())
        }
        other => other,
    }
}

/// Strictly read an allowlisted file inside `pack_root`:
/// 1. Verifies `rel_path` is present verbatim in `manifest.files` (`FileOutsideAllowlist`).
/// 2. Validates `rel_path` against strict POSIX relative path rules.
/// 3. Verifies `pack_root` itself is a real non-symlink directory, walks every
///    relative path component via `symlink_metadata` (zero symlinks at any depth),
///    and confirms canonical containment inside `pack_root`.
/// 4. Enforces bounded read (`<= MAX_SKILL_PACK_FILE_BYTES`), exact `size_bytes`,
///    and exact per-file `sha256`.
pub fn read_allowlisted_file_strict(
    pack_root: &Path,
    manifest: &SkillPackManifestV1,
    rel_path: &str,
) -> Result<Vec<u8>, SkillPackError> {
    validate_skill_pack_rel_path(rel_path)?;
    let entry =
        manifest
            .find_file_entry(rel_path)
            .ok_or_else(|| SkillPackError::FileOutsideAllowlist {
                path: rel_path.to_owned(),
            })?;
    let bytes = read_confined_pack_file_strict(pack_root, &entry.path, entry.size_bytes)?;
    let actual_sha = sha256_hex(&bytes);
    if !constant_time_eq(actual_sha.as_bytes(), entry.sha256.as_bytes()) {
        return Err(SkillPackError::FileDigestMismatch {
            path: entry.path.clone(),
            expected: entry.sha256.clone(),
            actual: actual_sha,
        });
    }
    Ok(bytes)
}

/// Low-level strict confined file reader for a validated pack-relative path
/// with exact expected size verification, component-by-component symlink
/// rejection, post-open ancestor/inode TOCTOU checks, and canonical root containment.
pub fn read_confined_pack_file_strict(
    pack_root: &Path,
    rel_path: &str,
    expected_size: u64,
) -> Result<Vec<u8>, SkillPackError> {
    validate_skill_pack_rel_path(rel_path)?;
    if expected_size > MAX_SKILL_PACK_FILE_BYTES {
        return Err(SkillPackError::SchemaInvalid(format!(
            "expected size {expected_size} for '{rel_path}' exceeds cap {MAX_SKILL_PACK_FILE_BYTES}"
        )));
    }

    let (cursor, pre_leaf_meta) = walk_confined_pack_file(pack_root, rel_path)?;

    let file = OpenOptions::new().read(true).open(&cursor).map_err(|e| {
        SkillPackError::Io(format!("failed to open allowlisted file '{rel_path}': {e}"))
    })?;
    let opened_meta = file.metadata().map_err(|e| {
        SkillPackError::Io(format!(
            "failed to read metadata for allowlisted file '{rel_path}': {e}"
        ))
    })?;
    if !opened_meta.file_type().is_file() {
        return Err(SkillPackError::NotARegularFile {
            path: rel_path.to_owned(),
        });
    }
    if opened_meta.len() != expected_size {
        return Err(SkillPackError::FileSizeMismatch {
            path: rel_path.to_owned(),
            expected: expected_size,
            actual: opened_meta.len(),
        });
    }

    // Re-walk pack_root and every relative component post-open to catch
    // intermediate directory or leaf symlink swaps during open().
    let (_post_cursor, post_leaf_meta) = walk_confined_pack_file(pack_root, rel_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let pre_id = (pre_leaf_meta.dev(), pre_leaf_meta.ino());
        let opened_id = (opened_meta.dev(), opened_meta.ino());
        let post_id = (post_leaf_meta.dev(), post_leaf_meta.ino());
        if pre_id != opened_id || opened_id != post_id {
            return Err(SkillPackError::SymlinkEscape {
                path: rel_path.to_owned(),
            });
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (&pre_leaf_meta, &post_leaf_meta);
    }

    // Bounded read: at most expected_size + 1 bytes (and never above MAX_SKILL_PACK_FILE_BYTES + 1).
    let read_cap = expected_size
        .min(MAX_SKILL_PACK_FILE_BYTES)
        .saturating_add(1);
    let mut buf = Vec::with_capacity(usize::try_from(expected_size).unwrap_or(0));
    file.take(read_cap).read_to_end(&mut buf).map_err(|e| {
        SkillPackError::Io(format!("failed to read allowlisted file '{rel_path}': {e}"))
    })?;

    let actual_size = u64::try_from(buf.len()).unwrap_or(u64::MAX);
    if actual_size != expected_size {
        return Err(SkillPackError::FileSizeMismatch {
            path: rel_path.to_owned(),
            expected: expected_size,
            actual: actual_size,
        });
    }

    Ok(buf)
}

fn walk_confined_pack_file(
    pack_root: &Path,
    rel_path: &str,
) -> Result<(PathBuf, fs::Metadata), SkillPackError> {
    let root_meta = fs::symlink_metadata(pack_root).map_err(|e| {
        SkillPackError::Io(format!(
            "failed to stat pack root '{}': {e}",
            pack_root.display()
        ))
    })?;
    if root_meta.file_type().is_symlink() {
        return Err(SkillPackError::SymlinkEscape {
            path: rel_path.to_owned(),
        });
    }
    if !root_meta.file_type().is_dir() {
        return Err(SkillPackError::Io(format!(
            "pack root '{}' is not a directory",
            pack_root.display()
        )));
    }

    let canonical_root = fs::canonicalize(pack_root).map_err(|e| {
        SkillPackError::Io(format!(
            "failed to canonicalize pack root '{}': {e}",
            pack_root.display()
        ))
    })?;

    let segments: Vec<&str> = rel_path.split('/').collect();
    let mut cursor = canonical_root.clone();
    let mut leaf_meta = None;
    for (idx, seg) in segments.iter().enumerate() {
        cursor.push(seg);
        let meta = fs::symlink_metadata(&cursor).map_err(|e| {
            SkillPackError::Io(format!("failed to stat allowlisted path '{rel_path}': {e}"))
        })?;
        if meta.file_type().is_symlink() {
            return Err(SkillPackError::SymlinkEscape {
                path: rel_path.to_owned(),
            });
        }
        let is_last = idx + 1 == segments.len();
        if is_last {
            if !meta.file_type().is_file() {
                return Err(SkillPackError::NotARegularFile {
                    path: rel_path.to_owned(),
                });
            }
            leaf_meta = Some(meta);
        } else if !meta.file_type().is_dir() {
            return Err(SkillPackError::InvalidFilePath {
                path: rel_path.to_owned(),
                reason: format!("intermediate component '{seg}' is not a directory"),
            });
        }
    }

    let canonical_target = fs::canonicalize(&cursor).map_err(|e| {
        SkillPackError::Io(format!(
            "failed to canonicalize allowlisted file '{rel_path}': {e}"
        ))
    })?;
    if !canonical_target.starts_with(&canonical_root) {
        return Err(SkillPackError::PathEscape {
            path: rel_path.to_owned(),
        });
    }

    let leaf_meta = leaf_meta.ok_or_else(|| SkillPackError::InvalidFilePath {
        path: rel_path.to_owned(),
        reason: "empty relative path".to_owned(),
    })?;
    Ok((cursor, leaf_meta))
}

/// Compute the deterministic canonical content digest over the normalized
/// manifest and every allowlisted file in sorted POSIX path order.
///
/// Re-verifies every file's allowlist membership, symlink safety, exact size,
/// and per-file SHA-256 before finalizing the digest.
pub fn compute_canonical_content_digest(
    manifest: &SkillPackManifestV1,
    pack_root: &Path,
) -> Result<[u8; 32], SkillPackError> {
    let canonical_manifest_bytes = serialize_canonical_manifest_json(manifest)?;

    let mut hasher = Sha256::new();
    hasher.update(CANONICAL_DIGEST_DOMAIN);
    hasher.update(b"manifest\0");
    hasher.update((canonical_manifest_bytes.len() as u64).to_be_bytes());
    hasher.update(&canonical_manifest_bytes);

    for entry in &manifest.files {
        let bytes = read_allowlisted_file_strict(pack_root, manifest, &entry.path)?;
        hasher.update(b"file\0");
        hasher.update((entry.path.len() as u64).to_be_bytes());
        hasher.update(entry.path.as_bytes());
        hasher.update((bytes.len() as u64).to_be_bytes());
        hasher.update(&bytes);
    }

    Ok(hasher.finalize().into())
}

/// Compute the lowercase hex canonical content digest for an on-disk pack.
pub fn compute_canonical_content_digest_hex(
    manifest: &SkillPackManifestV1,
    pack_root: &Path,
) -> Result<String, SkillPackError> {
    let digest = compute_canonical_content_digest(manifest, pack_root)?;
    Ok(encode_hex_lower(&digest))
}

/// Verify an on-disk skill pack against an expected canonical content digest.
pub fn verify_pack_content_digest(
    manifest: &SkillPackManifestV1,
    pack_root: &Path,
    expected_digest_hex: &str,
) -> Result<String, SkillPackError> {
    validate_sha256_hex(expected_digest_hex, "expected_content_digest")?;
    let actual = compute_canonical_content_digest_hex(manifest, pack_root)?;
    if !constant_time_eq(actual.as_bytes(), expected_digest_hex.as_bytes()) {
        return Err(SkillPackError::DigestMismatch {
            pack_id: manifest.id.clone(),
            expected: expected_digest_hex.to_owned(),
            actual,
        });
    }
    Ok(actual)
}

// ---------------------------------------------------------------------------
// Digest-Bound Tiered Permission Grant Store
// ---------------------------------------------------------------------------

/// Persisted grant entry strictly bound to `(pack_id, canonical_content_digest)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillPackGrantRecord {
    pub pack_id: String,
    pub canonical_content_digest: String,
    pub enabled_for_local_read: bool,
    pub user_grant: SkillPackPermissions,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SkillPackGrantStoreFile {
    schema_version: u32,
    #[serde(default)]
    pinned_digests: BTreeMap<String, String>,
    #[serde(default)]
    grants: BTreeMap<String, SkillPackGrantRecord>,
}

/// Atomic, digest-bound local permission grant store (`grants.json`).
///
/// Key security invariants:
/// 1. Every capability defaults strictly to deny (`false`).
/// 2. Enabling a pack for local reading (`enable_local_read`) NEVER auto-grants
///    `mcp.tools`, `task.commit`, or `script.run`.
/// 3. Grants are keyed strictly by `(pack_id, canonical_content_digest)`. Any
///    canonical digest change revokes elevated permissions back to default-deny
///    until explicitly re-approved for the new digest.
/// 4. Effective permissions are always the intersection
///    `manifest.permissions & user_grant & host_policy`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillPackGrantStore {
    pinned_digests: BTreeMap<String, String>,
    grants: BTreeMap<String, SkillPackGrantRecord>,
}

impl SkillPackGrantStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn grant_key(pack_id: &str, canonical_content_digest: &str) -> String {
        format!("{pack_id}@{canonical_content_digest}")
    }

    /// Load a grant store from disk. Missing files initialize an empty
    /// default-deny store; symlinks, duplicate JSON keys, or corrupt files fail closed.
    pub fn load_from_path(path: &Path) -> Result<Self, SkillPackError> {
        reject_symlink_parent(path)?;
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::new()),
            Err(err) => {
                return Err(SkillPackError::Io(format!(
                    "failed to stat grant store '{}': {err}",
                    path.display()
                )));
            }
        };
        if meta.file_type().is_symlink() {
            return Err(SkillPackError::SymlinkEscape {
                path: path.display().to_string(),
            });
        }
        if !meta.file_type().is_file() {
            return Err(SkillPackError::GrantStoreInvalid(
                "grant store path is not a regular file".to_owned(),
            ));
        }

        let file = OpenOptions::new().read(true).open(path).map_err(|e| {
            SkillPackError::Io(format!(
                "failed to open grant store '{}': {e}",
                path.display()
            ))
        })?;
        let mut raw = Vec::new();
        let cap = u64::try_from(MAX_SKILL_PACK_MANIFEST_BYTES)
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        file.take(cap).read_to_end(&mut raw).map_err(|e| {
            SkillPackError::Io(format!(
                "failed to read grant store '{}': {e}",
                path.display()
            ))
        })?;
        if raw.len() > MAX_SKILL_PACK_MANIFEST_BYTES {
            return Err(SkillPackError::GrantStoreInvalid(format!(
                "grant store exceeds {MAX_SKILL_PACK_MANIFEST_BYTES} bytes"
            )));
        }

        let text = std::str::from_utf8(&raw).map_err(|_| {
            SkillPackError::GrantStoreInvalid("grant store is not valid UTF-8".to_owned())
        })?;
        reject_duplicate_json_keys(text)?;

        let parsed: SkillPackGrantStoreFile = serde_json::from_str(text).map_err(|e| {
            SkillPackError::GrantStoreInvalid(format!("invalid grant store JSON: {e}"))
        })?;
        if parsed.schema_version != GRANT_STORE_SCHEMA_VERSION {
            return Err(SkillPackError::GrantStoreInvalid(format!(
                "unsupported grant store schema_version {}",
                parsed.schema_version
            )));
        }

        for (pack_id, digest) in &parsed.pinned_digests {
            validate_skill_pack_id(pack_id, "pinned_digests key")?;
            validate_sha256_hex(digest, "pinned_digests value")?;
        }
        for (key, rec) in &parsed.grants {
            validate_skill_pack_id(&rec.pack_id, "grants[].pack_id")?;
            validate_sha256_hex(
                &rec.canonical_content_digest,
                "grants[].canonical_content_digest",
            )?;
            let expected_key = Self::grant_key(&rec.pack_id, &rec.canonical_content_digest);
            if key != &expected_key {
                return Err(SkillPackError::GrantStoreInvalid(format!(
                    "grant map key '{key}' does not match expected '{expected_key}'"
                )));
            }
            if parsed.pinned_digests.get(&rec.pack_id) != Some(&rec.canonical_content_digest) {
                return Err(SkillPackError::GrantStoreInvalid(format!(
                    "grant record '{key}' is not backed by active pinned_digests entry for '{}'",
                    rec.pack_id
                )));
            }
            if rec.enabled_for_local_read != rec.user_grant.data_read {
                return Err(SkillPackError::GrantStoreInvalid(format!(
                    "grant record '{key}' has inconsistent enabled_for_local_read vs user_grant['data.read']"
                )));
            }
        }

        Ok(Self {
            pinned_digests: parsed.pinned_digests,
            grants: parsed.grants,
        })
    }

    /// Persist the grant store atomically via a unique sibling temp file,
    /// `sync_all()`, and rename.
    pub fn save_atomic(&self, path: &Path) -> Result<(), SkillPackError> {
        let payload = SkillPackGrantStoreFile {
            schema_version: GRANT_STORE_SCHEMA_VERSION,
            pinned_digests: self.pinned_digests.clone(),
            grants: self.grants.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&payload).map_err(|e| {
            SkillPackError::GrantStoreInvalid(format!("failed to serialize grant store: {e}"))
        })?;
        write_bytes_atomic(path, &bytes)
    }

    /// Return the currently pinned digest for `pack_id`, if any.
    pub fn pinned_digest(&self, pack_id: &str) -> Option<&str> {
        self.pinned_digests.get(pack_id).map(String::as_str)
    }

    /// Verify that an observed canonical digest matches the pinned digest for
    /// `pack_id` (if pinned). Fails closed with `DigestMismatch` on drift.
    pub fn verify_pinned_digest(
        &self,
        pack_id: &str,
        observed_digest: &str,
    ) -> Result<(), SkillPackError> {
        validate_skill_pack_id(pack_id, "pack_id")?;
        validate_sha256_hex(observed_digest, "observed_digest")?;
        if let Some(pinned) = self.pinned_digests.get(pack_id) {
            if !constant_time_eq(pinned.as_bytes(), observed_digest.as_bytes()) {
                return Err(SkillPackError::DigestMismatch {
                    pack_id: pack_id.to_owned(),
                    expected: pinned.clone(),
                    actual: observed_digest.to_owned(),
                });
            }
        }
        Ok(())
    }

    /// Enable a pack for local reading only (`data.read = true`), pinning its
    /// `canonical_content_digest`. NEVER auto-grants `mcp.tools`, `task.commit`,
    /// or `script.run`.
    pub fn enable_local_read(
        &mut self,
        pack_id: &str,
        canonical_content_digest: &str,
    ) -> Result<&SkillPackGrantRecord, SkillPackError> {
        validate_skill_pack_id(pack_id, "pack_id")?;
        validate_sha256_hex(canonical_content_digest, "canonical_content_digest")?;

        // If the pinned digest changed, purge prior digests' grants for this pack
        // so stale elevated permissions cannot persist across updates.
        if let Some(prev) = self.pinned_digests.get(pack_id) {
            if prev != canonical_content_digest {
                self.revoke_all_grants_for_pack(pack_id);
            }
        }
        self.pinned_digests
            .insert(pack_id.to_owned(), canonical_content_digest.to_owned());

        let key = Self::grant_key(pack_id, canonical_content_digest);
        let record = self
            .grants
            .entry(key)
            .or_insert_with(|| SkillPackGrantRecord {
                pack_id: pack_id.to_owned(),
                canonical_content_digest: canonical_content_digest.to_owned(),
                enabled_for_local_read: false,
                user_grant: SkillPackPermissions::deny_all(),
            });
        record.enabled_for_local_read = true;
        record.user_grant.data_read = true;
        Ok(record)
    }

    /// Acknowledge a legitimate pack upgrade to `new_canonical_content_digest`.
    /// Updates the pinned digest and revokes all prior grants for `pack_id`,
    /// returning every permission (including `mcp.tools`, `task.commit`,
    /// `script.run`) to strict default-deny until re-approved for the new digest.
    pub fn acknowledge_pack_update(
        &mut self,
        pack_id: &str,
        new_canonical_content_digest: &str,
    ) -> Result<(), SkillPackError> {
        validate_skill_pack_id(pack_id, "pack_id")?;
        validate_sha256_hex(new_canonical_content_digest, "new_canonical_content_digest")?;
        let digest_changed = self
            .pinned_digests
            .get(pack_id)
            .is_some_and(|prev| prev != new_canonical_content_digest);
        if digest_changed {
            self.revoke_all_grants_for_pack(pack_id);
        }
        self.pinned_digests
            .insert(pack_id.to_owned(), new_canonical_content_digest.to_owned());
        Ok(())
    }

    /// Independently toggle one capability for `(pack_id, canonical_content_digest)`.
    pub fn set_permission(
        &mut self,
        pack_id: &str,
        canonical_content_digest: &str,
        capability: SkillPackCapability,
        allowed: bool,
    ) -> Result<&SkillPackGrantRecord, SkillPackError> {
        validate_skill_pack_id(pack_id, "pack_id")?;
        validate_sha256_hex(canonical_content_digest, "canonical_content_digest")?;

        if let Some(prev) = self.pinned_digests.get(pack_id) {
            if prev != canonical_content_digest {
                self.revoke_all_grants_for_pack(pack_id);
            }
        }
        self.pinned_digests
            .insert(pack_id.to_owned(), canonical_content_digest.to_owned());

        let key = Self::grant_key(pack_id, canonical_content_digest);
        let record = self
            .grants
            .entry(key)
            .or_insert_with(|| SkillPackGrantRecord {
                pack_id: pack_id.to_owned(),
                canonical_content_digest: canonical_content_digest.to_owned(),
                enabled_for_local_read: false,
                user_grant: SkillPackPermissions::deny_all(),
            });
        record.user_grant = record.user_grant.with_capability(capability, allowed);
        record.enabled_for_local_read = record.user_grant.data_read;
        Ok(record)
    }

    /// Remove all grant records associated with `pack_id` across all digests.
    pub fn revoke_all_grants_for_pack(&mut self, pack_id: &str) {
        self.grants.retain(|_, rec| rec.pack_id != pack_id);
    }

    /// Look up raw user grants strictly for `(pack_id, canonical_content_digest)`.
    /// Returns `SkillPackPermissions::deny_all()` unless `canonical_content_digest`
    /// matches the active `pinned_digests` entry for `pack_id`.
    pub fn user_grant_for(
        &self,
        pack_id: &str,
        canonical_content_digest: &str,
    ) -> SkillPackPermissions {
        if self.pinned_digests.get(pack_id).map(String::as_str) != Some(canonical_content_digest) {
            return SkillPackPermissions::deny_all();
        }
        let key = Self::grant_key(pack_id, canonical_content_digest);
        self.grants
            .get(&key)
            .map(|rec| rec.user_grant)
            .unwrap_or_else(SkillPackPermissions::deny_all)
    }

    /// Compute effective runtime permissions for `(manifest, canonical_content_digest)`
    /// as `manifest.permissions & user_grant & host_policy`.
    pub fn effective_permissions(
        &self,
        manifest: &SkillPackManifestV1,
        canonical_content_digest: &str,
        host_policy: SkillPackPermissions,
    ) -> SkillPackPermissions {
        let user_grant = self.user_grant_for(&manifest.id, canonical_content_digest);
        SkillPackPermissions::effective(manifest.permissions, user_grant, host_policy)
    }

    /// Re-compute canonical content digest on disk, verify against pinned digest
    /// (failing closed with `DigestMismatch` on drift), and return the effective
    /// permission intersection.
    pub fn effective_permissions_verified(
        &self,
        manifest: &SkillPackManifestV1,
        pack_root: &Path,
        host_policy: SkillPackPermissions,
    ) -> Result<(String, SkillPackPermissions), SkillPackError> {
        let observed_digest = compute_canonical_content_digest_hex(manifest, pack_root)?;
        self.verify_pinned_digest(&manifest.id, &observed_digest)?;
        let effective = self.effective_permissions(manifest, &observed_digest, host_policy);
        Ok((observed_digest, effective))
    }

    /// Returns `true` iff `manifest` declares catalog-first MCP tools AND the
    /// effective intersection grants `mcp.tools`.
    pub fn can_expose_mcp_tools(
        &self,
        manifest: &SkillPackManifestV1,
        canonical_content_digest: &str,
        host_policy: SkillPackPermissions,
    ) -> bool {
        manifest.declares_mcp_tools()
            && self
                .effective_permissions(manifest, canonical_content_digest, host_policy)
                .mcp_tools
    }
}

// ---------------------------------------------------------------------------
// Shared Crash-Safe Atomic File Write & Duplicate JSON Key Scanner
// ---------------------------------------------------------------------------

pub(crate) fn reject_symlink_parent(path: &Path) -> Result<(), SkillPackError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            match fs::symlink_metadata(parent) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(SkillPackError::SymlinkEscape {
                            path: parent.display().to_string(),
                        });
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(SkillPackError::Io(format!(
                        "failed to stat parent directory '{}': {err}",
                        parent.display()
                    )));
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), SkillPackError> {
    let parent = path.parent().ok_or_else(|| {
        SkillPackError::Io(format!("path '{}' has no parent directory", path.display()))
    })?;
    reject_symlink_parent(path)?;
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent).map_err(|e| {
            SkillPackError::Io(format!(
                "failed to create directory '{}': {e}",
                parent.display()
            ))
        })?;
        reject_symlink_parent(path)?;
    }

    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(SkillPackError::SymlinkEscape {
                path: path.display().to_string(),
            });
        }
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| SkillPackError::Io(format!("invalid file name '{}'", path.display())))?;
    let pid = std::process::id();

    let mut tmp_path: Option<PathBuf> = None;
    let mut tmp_file = None;
    for _ in 0..32 {
        let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{file_name}.tmp.{pid}.{seq}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => {
                tmp_path = Some(candidate);
                tmp_file = Some(file);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(SkillPackError::Io(format!(
                    "failed to create temp file '{}': {err}",
                    candidate.display()
                )));
            }
        }
    }

    let (Some(tmp_path), Some(mut file)) = (tmp_path, tmp_file) else {
        return Err(SkillPackError::Io(
            "failed to allocate unique temporary file for atomic write".to_owned(),
        ));
    };

    let write_res = (|| -> std::io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(SkillPackError::Io(format!(
            "failed to write temp file '{}': {err}",
            tmp_path.display()
        )));
    }

    if let Err(err) = replace_file_atomic(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(SkillPackError::Io(format!(
            "failed to atomically replace '{}': {err}",
            path.display()
        )));
    }

    Ok(())
}

fn replace_file_atomic(tmp_path: &Path, dest_path: &Path) -> std::io::Result<()> {
    fs::rename(tmp_path, dest_path)
}

/// Fail-closed RFC 8259 JSON duplicate-key scanner (bounded nesting depth 32,
/// full JSON string unescaping so `\uXXXX` aliases are caught as duplicates).
pub(crate) fn reject_duplicate_json_keys(input: &str) -> Result<(), SkillPackError> {
    struct Scanner<'a> {
        bytes: &'a [u8],
        pos: usize,
    }

    impl<'a> Scanner<'a> {
        fn skip_ws(&mut self) {
            while self.pos < self.bytes.len()
                && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n')
            {
                self.pos += 1;
            }
        }

        fn scan_value(&mut self, depth: usize) -> Result<(), SkillPackError> {
            if depth > 32 {
                return Err(SkillPackError::SchemaInvalid(
                    "JSON nesting depth exceeds limit".to_owned(),
                ));
            }
            self.skip_ws();
            let Some(&b) = self.bytes.get(self.pos) else {
                return Err(SkillPackError::SchemaInvalid(
                    "unexpected end of JSON".to_owned(),
                ));
            };
            match b {
                b'{' => self.scan_object(depth + 1),
                b'[' => self.scan_array(depth + 1),
                b'"' => {
                    let _ = self.scan_string()?;
                    Ok(())
                }
                _ => {
                    while self.pos < self.bytes.len()
                        && !matches!(
                            self.bytes[self.pos],
                            b',' | b']' | b'}' | b' ' | b'\t' | b'\r' | b'\n'
                        )
                    {
                        self.pos += 1;
                    }
                    Ok(())
                }
            }
        }

        fn scan_object(&mut self, depth: usize) -> Result<(), SkillPackError> {
            self.pos += 1; // '{'
            self.skip_ws();
            if self.bytes.get(self.pos) == Some(&b'}') {
                self.pos += 1;
                return Ok(());
            }
            let mut seen = HashSet::new();
            loop {
                self.skip_ws();
                if self.bytes.get(self.pos) != Some(&b'"') {
                    return Err(SkillPackError::SchemaInvalid(
                        "expected JSON object key".to_owned(),
                    ));
                }
                let key = self.scan_string()?;
                if !seen.insert(key.clone()) {
                    return Err(SkillPackError::DuplicateJsonKey(format!(
                        "duplicate JSON key '{key}'"
                    )));
                }
                self.skip_ws();
                if self.bytes.get(self.pos) != Some(&b':') {
                    return Err(SkillPackError::SchemaInvalid(
                        "expected ':' in JSON object".to_owned(),
                    ));
                }
                self.pos += 1;
                self.scan_value(depth)?;
                self.skip_ws();
                match self.bytes.get(self.pos) {
                    Some(b',') => self.pos += 1,
                    Some(b'}') => {
                        self.pos += 1;
                        return Ok(());
                    }
                    _ => {
                        return Err(SkillPackError::SchemaInvalid(
                            "expected ',' or '}' in JSON object".to_owned(),
                        ));
                    }
                }
            }
        }

        fn scan_array(&mut self, depth: usize) -> Result<(), SkillPackError> {
            self.pos += 1; // '['
            self.skip_ws();
            if self.bytes.get(self.pos) == Some(&b']') {
                self.pos += 1;
                return Ok(());
            }
            loop {
                self.scan_value(depth)?;
                self.skip_ws();
                match self.bytes.get(self.pos) {
                    Some(b',') => self.pos += 1,
                    Some(b']') => {
                        self.pos += 1;
                        return Ok(());
                    }
                    _ => {
                        return Err(SkillPackError::SchemaInvalid(
                            "expected ',' or ']' in JSON array".to_owned(),
                        ));
                    }
                }
            }
        }

        fn scan_string(&mut self) -> Result<String, SkillPackError> {
            let start = self.pos;
            self.pos += 1; // '"'
            while self.pos < self.bytes.len() {
                match self.bytes[self.pos] {
                    b'\\' => self.pos = self.pos.saturating_add(2),
                    b'"' => {
                        self.pos += 1;
                        let slice =
                            std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| {
                                SkillPackError::SchemaInvalid("invalid UTF-8 string".to_owned())
                            })?;
                        return serde_json::from_str::<String>(slice).map_err(|e| {
                            SkillPackError::SchemaInvalid(format!(
                                "invalid JSON string escape: {e}"
                            ))
                        });
                    }
                    _ => self.pos += 1,
                }
            }
            Err(SkillPackError::SchemaInvalid(
                "unterminated JSON string".to_owned(),
            ))
        }
    }

    let mut scanner = Scanner {
        bytes: input.as_bytes(),
        pos: 0,
    };
    scanner.scan_value(0)?;
    scanner.skip_ws();
    if scanner.pos != scanner.bytes.len() {
        return Err(SkillPackError::SchemaInvalid(
            "trailing non-whitespace bytes after JSON document".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, DateTime as ZipDateTime, ZipArchive, ZipWriter};

    fn make_temp_dir(label: &str) -> PathBuf {
        let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "eostage_skill_pack_test_{label}_{}_{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    fn write_fixture_pack(
        pack_root: &Path,
        files: &[(&str, SkillPackFileKind, &[u8])],
        permissions: SkillPackPermissions,
        mcp_exposure: Option<SkillPackMcpExposure>,
    ) -> SkillPackManifestV1 {
        let mut entries = Vec::new();
        for (rel, kind, content) in files {
            let target = pack_root.join(rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).expect("create parent dir");
            }
            fs::write(&target, content).expect("write fixture file");
            entries.push(SkillPackFileEntry {
                path: (*rel).to_owned(),
                kind: *kind,
                sha256: sha256_hex(content),
                size_bytes: content.len() as u64,
            });
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));

        let manifest = SkillPackManifestV1 {
            schema_version: SKILL_PACK_MANIFEST_SCHEMA_VERSION,
            id: "eostage.sar.coherence-qa".to_owned(),
            name: "SAR Coherence QA".to_owned(),
            version: "1.0.0".to_owned(),
            api_version: SKILL_PACK_API_VERSION_V1.to_owned(),
            min_host_version: "0.2.0".to_owned(),
            max_host_version_exclusive: "0.3.0".to_owned(),
            permissions,
            files: entries,
            lifetime: SkillPackLifetime {
                session_scoped_handles: true,
                max_job_ttl_seconds: 1800,
                cleanup_on_session_close: true,
            },
            mcp_exposure,
        };
        manifest.validate().expect("valid fixture manifest");
        manifest
    }

    fn build_zip_bytes(
        entries: &[(&str, &[u8])],
        compression: CompressionMethod,
        year: u16,
    ) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut cursor);
            let dt = ZipDateTime::from_date_and_time(year, 1, 2, 3, 4, 6).expect("zip datetime");
            let opts = SimpleFileOptions::default()
                .compression_method(compression)
                .last_modified_time(dt);
            for (name, bytes) in entries {
                writer.start_file(*name, opts).expect("start zip file");
                writer.write_all(bytes).expect("write zip entry");
            }
            writer.finish().expect("finish zip");
        }
        cursor.into_inner()
    }

    fn extract_zip_to_dir(zip_bytes: &[u8], dest: &Path) {
        let mut archive = ZipArchive::new(Cursor::new(zip_bytes)).expect("open zip");
        for idx in 0..archive.len() {
            let mut entry = archive.by_index(idx).expect("zip entry");
            let entry_name = entry.name().expect("zip entry name").into_owned();
            let out_path = dest.join(entry_name);
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).expect("create parent");
            }
            let mut buf = Vec::new();
            entry.read_to_end(&mut buf).expect("read zip entry");
            fs::write(out_path, buf).expect("write extracted file");
        }
    }

    // Threat T6: Archive repack invariance + single-byte tamper detection.
    #[test]
    fn canonical_digest_invariant_across_archive_repack_and_detects_tamper() {
        let tmp = make_temp_dir("t6_repack");
        let dir_a = tmp.join("extract_a");
        let dir_b = tmp.join("extract_b");
        fs::create_dir_all(&dir_a).expect("dir_a");
        fs::create_dir_all(&dir_b).expect("dir_b");

        let skill_md = b"# SAR Coherence QA\nVerify coherence thresholds.\n";
        let ref_md = b"Phase unwrapping threshold: 0.35\n";

        let manifest = write_fixture_pack(
            &dir_a,
            &[
                ("SKILL.md", SkillPackFileKind::Entrypoint, skill_md),
                (
                    "references/thresholds.md",
                    SkillPackFileKind::Reference,
                    ref_md,
                ),
            ],
            SkillPackPermissions::read_only(),
            None,
        );
        let manifest_json = serde_json::to_vec_pretty(&manifest).expect("serialize manifest json");

        // Build two distinct archives with different timestamps, compression, and entry order.
        let zip_a = build_zip_bytes(
            &[
                ("skill-pack.manifest.v1.json", &manifest_json),
                ("SKILL.md", skill_md),
                ("references/thresholds.md", ref_md),
            ],
            CompressionMethod::Stored,
            2025,
        );
        let zip_b = build_zip_bytes(
            &[
                ("references/thresholds.md", ref_md),
                ("SKILL.md", skill_md),
                ("skill-pack.manifest.v1.json", &manifest_json),
            ],
            CompressionMethod::Deflated,
            2026,
        );

        let transport_a = compute_transport_sha256(&zip_a);
        let transport_b = compute_transport_sha256(&zip_b);
        assert_ne!(
            transport_a, transport_b,
            "repacked archives must have distinct transport_sha256"
        );
        assert!(verify_transport_sha256(&zip_a, &transport_a).is_ok());
        assert!(matches!(
            verify_transport_sha256(&zip_b, &transport_a),
            Err(SkillPackError::TransportDigestMismatch { .. })
        ));

        // Extract archive B into a clean directory and confirm canonical content digest matches A.
        extract_zip_to_dir(&zip_b, &dir_b);
        let digest_a = compute_canonical_content_digest_hex(&manifest, &dir_a).expect("digest_a");
        let digest_b = compute_canonical_content_digest_hex(&manifest, &dir_b).expect("digest_b");
        assert_eq!(
            digest_a, digest_b,
            "canonical content digest must be identical across repacked archives"
        );
        assert!(verify_pack_content_digest(&manifest, &dir_b, &digest_a).is_ok());

        // Single-byte tamper in allowlisted file is caught fail-closed.
        let mut tampered_ref = ref_md.to_vec();
        tampered_ref[0] ^= 0x01;
        fs::write(dir_b.join("references/thresholds.md"), &tampered_ref)
            .expect("write tampered file");
        assert!(matches!(
            compute_canonical_content_digest_hex(&manifest, &dir_b),
            Err(SkillPackError::FileDigestMismatch { .. })
        ));

        // Manifest metadata tamper changes canonical content digest and fails verification.
        let mut modified_manifest = manifest.clone();
        modified_manifest.name = "SAR Coherence QA Tampered".to_owned();
        let modified_digest = compute_canonical_content_digest_hex(&modified_manifest, &dir_a)
            .expect("modified digest");
        assert_ne!(digest_a, modified_digest);
        assert!(matches!(
            verify_pack_content_digest(&modified_manifest, &dir_a, &digest_a),
            Err(SkillPackError::DigestMismatch { .. })
        ));

        let _ = fs::remove_dir_all(&tmp);
    }

    // Threat T7: Unlisted sibling file, traversal, Windows reserved names, and symlink escape.
    #[test]
    fn rejects_unlisted_file_and_symlink_escape() {
        let tmp = make_temp_dir("t7_allowlist_symlink");
        let pack_root = tmp.join("pack");
        let outside_dir = tmp.join("outside");
        fs::create_dir_all(&pack_root).expect("pack_root");
        fs::create_dir_all(&outside_dir).expect("outside_dir");

        let skill_md = b"# Safe skill\n";
        let manifest = write_fixture_pack(
            &pack_root,
            &[("SKILL.md", SkillPackFileKind::Entrypoint, skill_md)],
            SkillPackPermissions::read_only(),
            None,
        );

        // Unlisted sibling file inside pack directory is rejected.
        fs::write(pack_root.join(".env"), b"placeholder=alice\n").expect("write sibling");
        assert!(matches!(
            read_allowlisted_file_strict(&pack_root, &manifest, ".env"),
            Err(SkillPackError::FileOutsideAllowlist { .. })
        ));

        // Path traversal, separators, Windows reserved names (incl. superscripts & trailing dots/spaces).
        let bad_paths = [
            "",
            "/etc/passwd",
            "../outside/secret.txt",
            "references/../SKILL.md",
            "references\\notes.md",
            "SKILL.md:ads",
            "references//notes.md",
            "references/notes.md/",
            "references/ trailing.md",
            "references/trailing.md ",
            "references/trailing.",
            "references/CON..md",
            "CON",
            "con.md",
            "NUL.txt",
            "PRN",
            "AUX",
            "COM1.md",
            "lpt9.json",
            "references/COM\u{00B9}.md",
            "references/COM\u{00B2}.txt",
            "references/LPT\u{00B3}.json",
            "references/CON .md",
            "bad\0null.md",
        ];
        for bad in bad_paths {
            assert!(
                validate_skill_pack_rel_path(bad).is_err(),
                "expected path '{bad}' to be rejected"
            );
        }

        // Symlink escape test (Unix).
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;

            let outside_secret = outside_dir.join("alice_secret.txt");
            fs::write(&outside_secret, b"outside-alice-payload").expect("write outside");

            // Case 1: Allowlisted file itself is replaced with a symlink to outside file.
            let link_file = pack_root.join("linked.md");
            symlink(&outside_secret, &link_file).expect("create file symlink");
            let mut manifest_with_link = manifest.clone();
            manifest_with_link.files.push(SkillPackFileEntry {
                path: "linked.md".to_owned(),
                kind: SkillPackFileKind::Reference,
                sha256: sha256_hex(b"outside-alice-payload"),
                size_bytes: b"outside-alice-payload".len() as u64,
            });
            manifest_with_link.files.sort_by(|a, b| a.path.cmp(&b.path));

            assert!(matches!(
                read_allowlisted_file_strict(&pack_root, &manifest_with_link, "linked.md"),
                Err(SkillPackError::SymlinkEscape { .. })
            ));

            // Case 2: Intermediate directory is a symlink pointing outside pack_root.
            let nested_outside = outside_dir.join("nested.md");
            fs::write(&nested_outside, b"nested-payload").expect("write nested");
            symlink(&outside_dir, pack_root.join("refs")).expect("create dir symlink");
            let mut manifest_with_dir_link = manifest.clone();
            manifest_with_dir_link.files.push(SkillPackFileEntry {
                path: "refs/nested.md".to_owned(),
                kind: SkillPackFileKind::Reference,
                sha256: sha256_hex(b"nested-payload"),
                size_bytes: b"nested-payload".len() as u64,
            });
            manifest_with_dir_link
                .files
                .sort_by(|a, b| a.path.cmp(&b.path));

            assert!(matches!(
                read_allowlisted_file_strict(&pack_root, &manifest_with_dir_link, "refs/nested.md"),
                Err(SkillPackError::SymlinkEscape { .. })
            ));
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    // Threat T8: Digest change revokes elevated permissions back to default-deny.
    #[test]
    fn digest_change_revokes_and_denies_escalated_permissions() {
        let tmp = make_temp_dir("t8_digest_revocation");
        let pack_root = tmp.join("pack");
        let grants_path = tmp.join("grants.json");
        fs::create_dir_all(&pack_root).expect("pack_root");

        let schema_bytes = br#"{"type":"object","additionalProperties":false}"#;
        let manifest_v1 = write_fixture_pack(
            &pack_root,
            &[
                ("SKILL.md", SkillPackFileKind::Entrypoint, b"# v1.0\n"),
                (
                    "schemas/check.json",
                    SkillPackFileKind::Schema,
                    schema_bytes,
                ),
            ],
            SkillPackPermissions {
                data_read: true,
                task_commit: true,
                script_run: false,
                mcp_tools: true,
            },
            Some(SkillPackMcpExposure {
                mode: McpExposureMode::CatalogFirst,
                tools: vec![SkillPackMcpToolSpec {
                    tool_id: "coherence.check_thresholds".to_owned(),
                    execution_mode: McpExecutionMode::SyncRead,
                    tier: McpToolTier::Read,
                    schema_file: "schemas/check.json".to_owned(),
                }],
            }),
        );
        let digest_v1 =
            compute_canonical_content_digest_hex(&manifest_v1, &pack_root).expect("digest v1");

        let mut store = SkillPackGrantStore::new();
        store
            .enable_local_read(&manifest_v1.id, &digest_v1)
            .expect("enable local read");
        store
            .set_permission(
                &manifest_v1.id,
                &digest_v1,
                SkillPackCapability::TaskCommit,
                true,
            )
            .expect("grant task.commit");
        store
            .set_permission(
                &manifest_v1.id,
                &digest_v1,
                SkillPackCapability::McpTools,
                true,
            )
            .expect("grant mcp.tools");
        store.save_atomic(&grants_path).expect("save grants");

        // Reload from disk and confirm effective intersection works for v1 digest.
        let mut reloaded =
            SkillPackGrantStore::load_from_path(&grants_path).expect("reload grants");
        let (verified_digest, eff_v1) = reloaded
            .effective_permissions_verified(
                &manifest_v1,
                &pack_root,
                SkillPackPermissions::allow_all(),
            )
            .expect("verified v1");
        assert_eq!(verified_digest, digest_v1);
        assert!(eff_v1.data_read);
        assert!(eff_v1.task_commit);
        assert!(!eff_v1.script_run); // manifest did not declare script.run
        assert!(eff_v1.mcp_tools);

        // Pack updates to v1.1 adding script.run and updated SKILL.md.
        let manifest_v2 = write_fixture_pack(
            &pack_root,
            &[
                (
                    "SKILL.md",
                    SkillPackFileKind::Entrypoint,
                    b"# v1.1 escalated\n",
                ),
                (
                    "schemas/check.json",
                    SkillPackFileKind::Schema,
                    schema_bytes,
                ),
            ],
            SkillPackPermissions::allow_all(),
            manifest_v1.mcp_exposure.clone(),
        );
        let digest_v2 =
            compute_canonical_content_digest_hex(&manifest_v2, &pack_root).expect("digest v2");
        assert_ne!(digest_v1, digest_v2);

        // Unacknowledged load fails closed with DigestMismatch (quarantine).
        assert!(matches!(
            reloaded.effective_permissions_verified(
                &manifest_v2,
                &pack_root,
                SkillPackPermissions::allow_all(),
            ),
            Err(SkillPackError::DigestMismatch { .. })
        ));

        // Even after acknowledging the upgrade, all permissions revert to default-deny.
        reloaded
            .acknowledge_pack_update(&manifest_v2.id, &digest_v2)
            .expect("acknowledge upgrade");
        let (_, eff_v2) = reloaded
            .effective_permissions_verified(
                &manifest_v2,
                &pack_root,
                SkillPackPermissions::allow_all(),
            )
            .expect("verified v2");
        assert_eq!(eff_v2, SkillPackPermissions::deny_all());
        assert!(!reloaded.can_expose_mcp_tools(
            &manifest_v2,
            &digest_v2,
            SkillPackPermissions::allow_all()
        ));

        let _ = fs::remove_dir_all(&tmp);
    }

    // Threat T9: Enabling local skill reading NEVER auto-grants mcp.tools.
    #[test]
    fn mcp_tools_requires_independent_opt_in() {
        let tmp = make_temp_dir("t9_mcp_opt_in");
        let pack_root = tmp.join("pack");
        fs::create_dir_all(&pack_root).expect("pack_root");

        let schema_bytes = br#"{"type":"object"}"#;
        let manifest = write_fixture_pack(
            &pack_root,
            &[
                (
                    "SKILL.md",
                    SkillPackFileKind::Entrypoint,
                    b"# Local guidance\n",
                ),
                ("schemas/tool.json", SkillPackFileKind::Schema, schema_bytes),
            ],
            SkillPackPermissions {
                data_read: true,
                task_commit: false,
                script_run: false,
                mcp_tools: true,
            },
            Some(SkillPackMcpExposure {
                mode: McpExposureMode::CatalogFirst,
                tools: vec![SkillPackMcpToolSpec {
                    tool_id: "coherence.check_thresholds".to_owned(),
                    execution_mode: McpExecutionMode::SyncRead,
                    tier: McpToolTier::Read,
                    schema_file: "schemas/tool.json".to_owned(),
                }],
            }),
        );
        let digest = compute_canonical_content_digest_hex(&manifest, &pack_root).expect("digest");

        let mut store = SkillPackGrantStore::new();
        // Default state: everything denied.
        assert_eq!(
            store.effective_permissions(&manifest, &digest, SkillPackPermissions::allow_all()),
            SkillPackPermissions::deny_all()
        );
        assert!(!store.can_expose_mcp_tools(&manifest, &digest, SkillPackPermissions::allow_all()));

        // Enabling local reading grants ONLY data.read; mcp.tools remains denied!
        store
            .enable_local_read(&manifest.id, &digest)
            .expect("enable local read");
        let eff_after_read =
            store.effective_permissions(&manifest, &digest, SkillPackPermissions::allow_all());
        assert!(eff_after_read.data_read);
        assert!(!eff_after_read.mcp_tools);
        assert!(!eff_after_read.task_commit);
        assert!(!eff_after_read.script_run);
        assert!(!store.can_expose_mcp_tools(&manifest, &digest, SkillPackPermissions::allow_all()));

        // Explicit mcp.tools opt-in grants exposure ONLY if host policy also allows it.
        store
            .set_permission(&manifest.id, &digest, SkillPackCapability::McpTools, true)
            .expect("explicit opt-in");
        assert!(store.can_expose_mcp_tools(&manifest, &digest, SkillPackPermissions::allow_all()));
        assert!(!store.can_expose_mcp_tools(&manifest, &digest, SkillPackPermissions::read_only()));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn manifest_validation_enforces_schema_mcp_and_lifetime_invariants() {
        let valid_sha = sha256_hex(b"hello");
        let base_manifest = SkillPackManifestV1 {
            schema_version: 1,
            id: "eostage.sar.valid-pack".to_owned(),
            name: "Valid Pack".to_owned(),
            version: "1.0.0".to_owned(),
            api_version: SKILL_PACK_API_VERSION_V1.to_owned(),
            min_host_version: "0.2.0".to_owned(),
            max_host_version_exclusive: "0.3.0".to_owned(),
            permissions: SkillPackPermissions {
                data_read: true,
                task_commit: false,
                script_run: false,
                mcp_tools: true,
            },
            files: vec![
                SkillPackFileEntry {
                    path: "SKILL.md".to_owned(),
                    kind: SkillPackFileKind::Entrypoint,
                    sha256: valid_sha.clone(),
                    size_bytes: 5,
                },
                SkillPackFileEntry {
                    path: "schemas/t.json".to_owned(),
                    kind: SkillPackFileKind::Schema,
                    sha256: valid_sha,
                    size_bytes: 5,
                },
            ],
            lifetime: SkillPackLifetime {
                session_scoped_handles: true,
                max_job_ttl_seconds: 10,
                cleanup_on_session_close: true,
            },
            mcp_exposure: Some(SkillPackMcpExposure {
                mode: McpExposureMode::CatalogFirst,
                tools: vec![SkillPackMcpToolSpec {
                    tool_id: "sar.inspect".to_owned(),
                    execution_mode: McpExecutionMode::SyncRead,
                    tier: McpToolTier::Read,
                    schema_file: "schemas/t.json".to_owned(),
                }],
            }),
        };
        assert!(base_manifest.validate().is_ok());
        assert_eq!(base_manifest.lifetime.clamped_max_job_ttl_seconds(), 60);

        let mut high_ttl = base_manifest.clone();
        high_ttl.lifetime.max_job_ttl_seconds = 99_999;
        assert_eq!(high_ttl.lifetime.clamped_max_job_ttl_seconds(), 7200);

        // Non-empty mcp_exposure.tools without permissions["mcp.tools"] == true fails closed.
        let mut missing_mcp_perm = base_manifest.clone();
        missing_mcp_perm.permissions.mcp_tools = false;
        assert!(missing_mcp_perm.validate().is_err());

        // Non-empty mcp_exposure.tools without session_scoped_handles == true fails closed.
        let mut missing_session_scope = base_manifest.clone();
        missing_session_scope.lifetime.session_scoped_handles = false;
        assert!(missing_session_scope.validate().is_err());

        // schema_file missing from manifest.files fails closed.
        let mut unlisted_schema = base_manifest.clone();
        unlisted_schema.files.pop();
        assert!(unlisted_schema.validate().is_err());

        // Unsorted files fail closed.
        let mut unsorted_files = base_manifest.clone();
        unsorted_files.files.reverse();
        assert!(unsorted_files.validate().is_err());

        // Unknown JSON fields and duplicate JSON keys fail closed.
        let json_with_unknown = r#"{"schema_version":1,"id":"eostage.test.pack","name":"Test","version":"1.0.0","api_version":"eostage.skill-pack.v1","min_host_version":"0.2.0","max_host_version_exclusive":"0.3.0","permissions":{"data.read":true,"task.commit":false,"script.run":false,"mcp.tools":false},"files":[{"path":"SKILL.md","kind":"entrypoint","sha256":"2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824","size_bytes":5}],"lifetime":{"session_scoped_handles":true,"max_job_ttl_seconds":300,"cleanup_on_session_close":true},"unexpected_field":123}"#;
        assert!(SkillPackManifestV1::parse_json(json_with_unknown).is_err());

        let json_with_dup = r#"{"schema_version":1,"schema_version":1,"id":"eostage.test.pack"}"#;
        assert!(matches!(
            SkillPackManifestV1::parse_json(json_with_dup),
            Err(SkillPackError::DuplicateJsonKey(_))
        ));

        let json_with_unicode_dup = r#"{"id":"a","\u0069d":"b"}"#;
        assert!(matches!(
            reject_duplicate_json_keys(json_with_unicode_dup),
            Err(SkillPackError::DuplicateJsonKey(_))
        ));
    }

    // Regression P1-4: Enforce active pinned_digests backing & enabled_for_local_read sync.
    #[test]
    fn grant_store_enforces_active_pin_backing_and_local_read_sync() {
        let tmp = make_temp_dir("p1_4_grant_pin_sync");
        let grants_path = tmp.join("grants.json");
        let pack_id = "eostage.sar.coherence-qa";
        let digest_a = "a".repeat(64);
        let digest_b = "b".repeat(64);

        // 1. Unpinned grant record in grants.json fails closed on load.
        let unpinned_json = format!(
            r#"{{
              "schema_version": 1,
              "pinned_digests": {{}},
              "grants": {{
                "{pack_id}@{digest_a}": {{
                  "pack_id": "{pack_id}",
                  "canonical_content_digest": "{digest_a}",
                  "enabled_for_local_read": true,
                  "user_grant": {{
                    "data.read": true,
                    "task.commit": true,
                    "script.run": false,
                    "mcp.tools": true
                  }}
                }}
              }}
            }}"#
        );
        fs::write(&grants_path, unpinned_json).expect("write unpinned grants");
        assert!(matches!(
            SkillPackGrantStore::load_from_path(&grants_path),
            Err(SkillPackError::GrantStoreInvalid(_))
        ));

        // 2. Grant record pinned to a different digest fails closed on load.
        let mismatched_pin_json = format!(
            r#"{{
              "schema_version": 1,
              "pinned_digests": {{ "{pack_id}": "{digest_b}" }},
              "grants": {{
                "{pack_id}@{digest_a}": {{
                  "pack_id": "{pack_id}",
                  "canonical_content_digest": "{digest_a}",
                  "enabled_for_local_read": true,
                  "user_grant": {{
                    "data.read": true,
                    "task.commit": false,
                    "script.run": false,
                    "mcp.tools": false
                  }}
                }}
              }}
            }}"#
        );
        fs::write(&grants_path, mismatched_pin_json).expect("write mismatched pin grants");
        assert!(matches!(
            SkillPackGrantStore::load_from_path(&grants_path),
            Err(SkillPackError::GrantStoreInvalid(_))
        ));

        // 3. Desynchronized enabled_for_local_read vs user_grant["data.read"] fails closed.
        let desync_json = format!(
            r#"{{
              "schema_version": 1,
              "pinned_digests": {{ "{pack_id}": "{digest_a}" }},
              "grants": {{
                "{pack_id}@{digest_a}": {{
                  "pack_id": "{pack_id}",
                  "canonical_content_digest": "{digest_a}",
                  "enabled_for_local_read": true,
                  "user_grant": {{
                    "data.read": false,
                    "task.commit": false,
                    "script.run": false,
                    "mcp.tools": false
                  }}
                }}
              }}
            }}"#
        );
        fs::write(&grants_path, desync_json).expect("write desync grants");
        assert!(matches!(
            SkillPackGrantStore::load_from_path(&grants_path),
            Err(SkillPackError::GrantStoreInvalid(_))
        ));

        // 4. set_permission keeps enabled_for_local_read strictly synced across toggle & reload,
        //    and user_grant_for returns deny_all() for any non-pinned digest.
        let mut store = SkillPackGrantStore::new();
        let rec_granted = store
            .set_permission(pack_id, &digest_a, SkillPackCapability::DataRead, true)
            .expect("grant data.read");
        assert!(rec_granted.enabled_for_local_read);
        assert!(rec_granted.user_grant.data_read);
        assert_eq!(
            store.user_grant_for(pack_id, &digest_b),
            SkillPackPermissions::deny_all()
        );
        assert!(store.user_grant_for(pack_id, &digest_a).data_read);

        let rec_revoked = store
            .set_permission(pack_id, &digest_a, SkillPackCapability::DataRead, false)
            .expect("revoke data.read");
        assert!(!rec_revoked.enabled_for_local_read);
        assert!(!rec_revoked.user_grant.data_read);
        store.save_atomic(&grants_path).expect("save synced store");
        let reloaded = SkillPackGrantStore::load_from_path(&grants_path).expect("reload synced");
        assert_eq!(
            reloaded.user_grant_for(pack_id, &digest_a),
            SkillPackPermissions::deny_all()
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    // Regression P2-1: Symlinked parent directories rejected for atomic write & grant load.
    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_parent_directory_for_grant_store_and_atomic_write() {
        use std::os::unix::fs::symlink;

        let tmp = make_temp_dir("p2_1_symlink_parent");
        let real_dir = tmp.join("real_dir");
        let link_dir = tmp.join("link_dir");
        fs::create_dir_all(&real_dir).expect("create real_dir");
        symlink(&real_dir, &link_dir).expect("create parent symlink");

        let linked_grants = link_dir.join("grants.json");
        let store = SkillPackGrantStore::new();
        assert!(matches!(
            store.save_atomic(&linked_grants),
            Err(SkillPackError::SymlinkEscape { .. })
        ));
        assert!(matches!(
            SkillPackGrantStore::load_from_path(&linked_grants),
            Err(SkillPackError::SymlinkEscape { .. })
        ));

        let _ = fs::remove_dir_all(&tmp);
    }
}
