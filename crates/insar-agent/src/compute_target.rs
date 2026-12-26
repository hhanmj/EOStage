//! Control Plane execution target protocol (`ComputeTarget`), canonical
//! `DataUri` data-gravity router, and pluggable target planners
//! (`LocalHost`, `RemoteSsh`, `SlurmHpc`, `CloudGee`).
//!
//! Defines both the synchronous execution boundary (`ComputeTarget`) used by
//! local compute backends and the Phase 3 dry-run planning, security
//! validation, command/script generation, status parsing, and data-gravity
//! routing layer for hybrid local, SSH, SLURM HPC, and cloud GEE targets.

use std::collections::BTreeMap;
use std::fmt;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{atomic::AtomicBool, Arc};

use serde::{de, Deserialize, Deserializer, Serialize};
use thiserror::Error;

use crate::data_uri::DataURI;
use crate::geo_compute::is_blocked_env_key;

const MAX_DATA_URI_BYTES: usize = 4096;
const MAX_IDENTIFIER_LEN: usize = 64;
const MAX_SSH_CONNECT_TIMEOUT_SEC: u32 = 120;
const LARGE_DATASET_GRAVITY_THRESHOLD_BYTES: u64 = 100 * 1024 * 1024 * 1024; // 100 GiB

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkPolicy {
    /// Default: scientific compute runs without external network access.
    #[default]
    Deny,
    /// Loopback access only (e.g., local tile or catalog proxy).
    AllowLocalhost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputeTargetKind {
    LocalHost,
    RemoteSsh,
    #[serde(alias = "remote_ssh_slurm")]
    SlurmHpc,
    CloudGee,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountBinding {
    pub alias: String,
    pub uri: DataURI,
    pub read_only: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvFingerprint {
    pub kind: String,
    pub name: String,
    pub python_version: String,
    #[serde(default)]
    pub key_packages: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputeExecutionRequest {
    pub run_id: String,
    pub workspace_id: String,
    pub script_path: DataURI,
    pub working_dir: DataURI,
    #[serde(default)]
    pub read_only_mounts: Vec<MountBinding>,
    pub scratch_outputs_dir: DataURI,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_profile: Option<String>,
    #[serde(default)]
    pub extra_args: Vec<String>,
    /// Non-sensitive parameters only; target implementations must reject
    /// credential or runtime-control keys.
    #[serde(default)]
    pub extra_env: BTreeMap<String, String>,
    #[serde(default)]
    pub network_policy: NetworkPolicy,
    pub timeout_ms: u64,
    pub max_scratch_bytes: u64,
    pub max_scratch_files: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputeExecutionResult {
    pub run_id: String,
    pub target_id: String,
    pub exit_code: i32,
    pub timed_out: bool,
    pub cancelled: bool,
    pub duration_ms: u64,
    pub stdout_dehydrated: String,
    pub stderr_dehydrated: String,
    pub env_fingerprint: EnvFingerprint,
    #[serde(default)]
    pub produced_artifacts: Vec<DataURI>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputeCapabilities {
    pub target_id: String,
    pub kind: ComputeTargetKind,
    pub supports_gpu: bool,
    pub supports_network_isolation: bool,
    pub supported_uri_schemes: Vec<String>,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ComputeTargetError {
    #[error("URI scheme '{0}' is not supported by this compute target")]
    UnsupportedUriScheme(String),
    #[error("compute target denied access to path: {0}")]
    AccessDenied(String),
    #[error("invalid compute execution request: {0}")]
    InvalidRequest(String),
    #[error("compute target environment unavailable: {0}")]
    EnvironmentUnavailable(String),
    #[error("compute execution failed: {0}")]
    ExecutionFailed(String),
    #[error("compute target is unavailable: {0}")]
    TargetUnavailable(String),
    #[error("security validation rejected input: {0}")]
    SecurityRejected(String),
    #[error("no eligible compute target matched requirements: {0}")]
    NoEligibleTarget(String),
}

/// Synchronous compute backend trait aligned with `insar-agent`'s sync engine.
/// Remote or cloud targets drive their own runtimes or blocking channels inside
/// their implementation.
pub trait ComputeTarget: Send + Sync {
    fn target_id(&self) -> &str;
    fn capabilities(&self) -> ComputeCapabilities;
    fn resolve_uri(&self, uri: &DataURI) -> Result<PathBuf, ComputeTargetError>;
    fn execute(
        &self,
        req: &ComputeExecutionRequest,
        cancel_flag: &Arc<AtomicBool>,
    ) -> Result<ComputeExecutionResult, ComputeTargetError>;
}

// ---------------------------------------------------------------------------
// Canonical Phase 3 DataUri Parser, Security Validator & Data-Gravity Router
// ---------------------------------------------------------------------------

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DataUriParseError {
    #[error("data URI is empty")]
    Empty,
    #[error("data URI exceeds maximum length of {MAX_DATA_URI_BYTES} bytes")]
    TooLong,
    #[error("data URI contains NUL byte")]
    NullByte,
    #[error("data URI contains control characters")]
    ControlCharacter,
    #[error("data URI contains unsafe path traversal segment '..'")]
    PathTraversal,
    #[error("data URI contains disallowed shell metacharacter")]
    ShellMetacharacter,
    #[error("data URI contains embedded credentials")]
    EmbeddedCredentials,
    #[error("data URI host is disallowed: {0}")]
    DisallowedHost(String),
    #[error("unsupported data URI scheme: {0}")]
    UnsupportedScheme(String),
    #[error("invalid data URI format: {0}")]
    InvalidFormat(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataLocality {
    CoLocatedReadOnly,
    SameHostMount,
    RemoteFetchRequired,
    CloudNative,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(tag = "scheme", rename_all = "snake_case")]
pub enum DataUri {
    Local {
        path: String,
    },
    Ssh {
        host: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        port: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user: Option<String>,
        path: String,
    },
    Slurm {
        cluster: String,
        path: String,
    },
    Gee {
        asset_id: String,
    },
    Stac {
        catalog: String,
        collection: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<String>,
    },
    S3 {
        bucket: String,
        key: String,
    },
    Blob {
        sha256: String,
    },
}

#[derive(Deserialize)]
#[serde(tag = "scheme", rename_all = "snake_case")]
enum RawPhase3DataUri {
    Local {
        path: String,
    },
    Ssh {
        host: String,
        #[serde(default)]
        port: Option<u16>,
        #[serde(default)]
        user: Option<String>,
        path: String,
    },
    Slurm {
        cluster: String,
        path: String,
    },
    Gee {
        asset_id: String,
    },
    Stac {
        catalog: String,
        collection: String,
        #[serde(default)]
        item: Option<String>,
    },
    S3 {
        bucket: String,
        key: String,
    },
    Blob {
        sha256: String,
    },
}

impl<'de> Deserialize<'de> for DataUri {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = RawPhase3DataUri::deserialize(deserializer)?;
        let uri = match raw {
            RawPhase3DataUri::Local { path } => Self::Local { path },
            RawPhase3DataUri::Ssh {
                host,
                port,
                user,
                path,
            } => Self::Ssh {
                host,
                port,
                user,
                path,
            },
            RawPhase3DataUri::Slurm { cluster, path } => Self::Slurm { cluster, path },
            RawPhase3DataUri::Gee { asset_id } => Self::Gee { asset_id },
            RawPhase3DataUri::Stac {
                catalog,
                collection,
                item,
            } => Self::Stac {
                catalog,
                collection,
                item,
            },
            RawPhase3DataUri::S3 { bucket, key } => Self::S3 { bucket, key },
            RawPhase3DataUri::Blob { sha256 } => Self::Blob {
                sha256: sha256.to_ascii_lowercase(),
            },
        };
        uri.validate().map_err(de::Error::custom)?;
        Ok(uri)
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn contains_shell_metachar(s: &str) -> bool {
    s.bytes()
        .any(|b| matches!(b, b';' | b'|' | b'&' | b'`' | b'$' | b'\n' | b'\r'))
}

fn reject_unsafe_raw_chars(raw: &str) -> Result<(), DataUriParseError> {
    if raw.contains('\0') {
        return Err(DataUriParseError::NullByte);
    }
    if raw.chars().any(char::is_control) {
        return Err(DataUriParseError::ControlCharacter);
    }
    if contains_shell_metachar(raw) {
        return Err(DataUriParseError::ShellMetacharacter);
    }
    // Check percent-encoded NUL, control chars, shell metachars, and path separators.
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                let decoded = (hi << 4) | lo;
                if decoded == 0 {
                    return Err(DataUriParseError::NullByte);
                }
                if decoded <= 0x1F || decoded == 0x7F {
                    return Err(DataUriParseError::ControlCharacter);
                }
                if matches!(decoded, b';' | b'|' | b'&' | b'`' | b'$') {
                    return Err(DataUriParseError::ShellMetacharacter);
                }
                if decoded == b'/' || decoded == b'\\' {
                    return Err(DataUriParseError::PathTraversal);
                }
                i += 3;
                continue;
            }
        }
        i += 1;
    }
    Ok(())
}

fn percent_decode_segment_strict(seg: &str) -> Result<String, DataUriParseError> {
    reject_unsafe_raw_chars(seg)?;
    let bytes = seg.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn reject_path_traversal(path: &str) -> Result<(), DataUriParseError> {
    reject_unsafe_raw_chars(path)?;
    for seg in path.split(['/', '\\']) {
        let decoded = percent_decode_segment_strict(seg)?;
        if decoded == ".." {
            return Err(DataUriParseError::PathTraversal);
        }
    }
    Ok(())
}

fn is_disallowed_remote_host(host: &str) -> bool {
    let trimmed = host.trim();
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    let lower = unbracketed.to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower == "0.0.0.0"
        || lower == "::"
        || lower == "::1"
    {
        return true;
    }
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => {
                v4.is_loopback() || v4.is_link_local() || v4.is_unspecified() || v4.is_broadcast()
            }
            IpAddr::V6(v6) => {
                let seg0 = v6.segments()[0];
                let is_link_local = (seg0 & 0xffc0) == 0xfe80;
                let is_v4_mapped_blocked = v6.to_ipv4_mapped().is_some_and(|v4| {
                    v4.is_loopback() || v4.is_link_local() || v4.is_unspecified()
                });
                v6.is_loopback() || v6.is_unspecified() || is_link_local || is_v4_mapped_blocked
            }
        };
    }
    // Catch shorthand IPv6 link-local notation with zone id (e.g. fe80::1%eth0).
    if lower.starts_with("fe80:") {
        return true;
    }
    false
}

fn is_valid_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 || host.starts_with('-') || host.starts_with('.') {
        return false;
    }
    if let Some(inner) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return inner.parse::<IpAddr>().is_ok();
    }
    host.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
}

fn is_valid_ssh_username(user: &str) -> bool {
    !user.is_empty()
        && user.len() <= MAX_IDENTIFIER_LEN
        && !user.starts_with('-')
        && user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_valid_strict_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_IDENTIFIER_LEN
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn validate_abs_posix_path(path: &str, label: &str) -> Result<(), DataUriParseError> {
    if path.is_empty() || !path.starts_with('/') {
        return Err(DataUriParseError::InvalidFormat(format!(
            "{label} must be an absolute POSIX path starting with '/'"
        )));
    }
    if path == "/" || path.starts_with("//") {
        return Err(DataUriParseError::InvalidFormat(format!(
            "{label} must not be root '/' or UNC '//'"
        )));
    }
    if path.contains('\\') {
        return Err(DataUriParseError::InvalidFormat(format!(
            "{label} must not contain backslashes"
        )));
    }
    reject_path_traversal(path)
}

impl DataUri {
    /// Parses and strictly validates a canonical Phase 3 `DataUri`.
    pub fn parse(raw: &str) -> Result<Self, DataUriParseError> {
        if raw.contains('\0') {
            return Err(DataUriParseError::NullByte);
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(DataUriParseError::Empty);
        }
        if trimmed.len() > MAX_DATA_URI_BYTES {
            return Err(DataUriParseError::TooLong);
        }
        reject_unsafe_raw_chars(trimmed)?;

        // Handle content-addressed blob scheme: `blob:sha256:<64-hex>`
        if let Some(rest) = trimmed
            .strip_prefix("blob:")
            .or_else(|| trimmed.strip_prefix("BLOB:"))
        {
            let Some(hex_part) = rest
                .strip_prefix("sha256:")
                .or_else(|| rest.strip_prefix("SHA256:"))
            else {
                return Err(DataUriParseError::InvalidFormat(
                    "blob URI must use 'blob:sha256:<64-hex>' format".to_owned(),
                ));
            };
            let uri = Self::Blob {
                sha256: hex_part.to_ascii_lowercase(),
            };
            uri.validate()?;
            return Ok(uri);
        }

        let Some((scheme_raw, rest)) = trimmed.split_once("://") else {
            return Err(DataUriParseError::InvalidFormat(
                "missing scheme separator '://'".to_owned(),
            ));
        };
        let scheme = scheme_raw.to_ascii_lowercase();
        let parsed = match scheme.as_str() {
            "local" => parse_local_uri(rest)?,
            "ssh" => parse_ssh_uri(rest)?,
            "slurm" => parse_slurm_uri(rest)?,
            "gee" => parse_gee_uri(rest)?,
            "stac" => parse_stac_uri(rest)?,
            "s3" => parse_s3_uri(rest)?,
            _ => return Err(DataUriParseError::UnsupportedScheme(scheme)),
        };
        parsed.validate()?;
        Ok(parsed)
    }

    /// Validates all security and structural invariants on an already-constructed
    /// or deserialized `DataUri`.
    pub fn validate(&self) -> Result<(), DataUriParseError> {
        match self {
            Self::Local { path } => {
                if path.len() > MAX_DATA_URI_BYTES {
                    return Err(DataUriParseError::TooLong);
                }
                if path.contains('@') {
                    return Err(DataUriParseError::EmbeddedCredentials);
                }
                validate_abs_posix_path(path, "local path")
            }
            Self::Ssh {
                host,
                port,
                user,
                path,
            } => {
                reject_unsafe_raw_chars(host)?;
                if host.contains('@') || (host.contains(':') && !host.starts_with('[')) {
                    return Err(DataUriParseError::EmbeddedCredentials);
                }
                if !is_valid_hostname(host) {
                    return Err(DataUriParseError::InvalidFormat(
                        "invalid ssh host".to_owned(),
                    ));
                }
                if is_disallowed_remote_host(host) {
                    return Err(DataUriParseError::DisallowedHost(host.clone()));
                }
                if *port == Some(0) {
                    return Err(DataUriParseError::InvalidFormat(
                        "ssh port must be in 1..=65535".to_owned(),
                    ));
                }
                if let Some(u) = user.as_deref() {
                    reject_unsafe_raw_chars(u)?;
                    if u.contains(':') {
                        return Err(DataUriParseError::EmbeddedCredentials);
                    }
                    if !is_valid_ssh_username(u) {
                        return Err(DataUriParseError::InvalidFormat(
                            "invalid ssh username".to_owned(),
                        ));
                    }
                }
                validate_abs_posix_path(path, "ssh remote path")
            }
            Self::Slurm { cluster, path } => {
                reject_unsafe_raw_chars(cluster)?;
                if cluster.contains('@') || cluster.contains(':') {
                    return Err(DataUriParseError::EmbeddedCredentials);
                }
                if !is_valid_strict_identifier(cluster) {
                    return Err(DataUriParseError::InvalidFormat(
                        "invalid slurm cluster name".to_owned(),
                    ));
                }
                if is_disallowed_remote_host(cluster) {
                    return Err(DataUriParseError::DisallowedHost(cluster.clone()));
                }
                validate_abs_posix_path(path, "slurm remote path")
            }
            Self::Gee { asset_id } => {
                reject_unsafe_raw_chars(asset_id)?;
                if asset_id.contains('@') {
                    return Err(DataUriParseError::EmbeddedCredentials);
                }
                let trimmed = asset_id.trim_matches('/');
                if trimmed.is_empty()
                    || trimmed.contains(char::is_whitespace)
                    || trimmed.contains('\\')
                {
                    return Err(DataUriParseError::InvalidFormat(
                        "invalid gee asset_id".to_owned(),
                    ));
                }
                reject_path_traversal(trimmed)
            }
            Self::Stac {
                catalog,
                collection,
                item,
            } => {
                reject_unsafe_raw_chars(catalog)?;
                reject_unsafe_raw_chars(collection)?;
                if catalog.contains('@') || catalog.contains(':') {
                    return Err(DataUriParseError::EmbeddedCredentials);
                }
                if !is_valid_hostname(catalog) {
                    return Err(DataUriParseError::InvalidFormat(
                        "invalid stac catalog host".to_owned(),
                    ));
                }
                if is_disallowed_remote_host(catalog) {
                    return Err(DataUriParseError::DisallowedHost(catalog.clone()));
                }
                if !is_valid_strict_identifier(collection) {
                    return Err(DataUriParseError::InvalidFormat(
                        "invalid stac collection".to_owned(),
                    ));
                }
                if let Some(it) = item.as_deref() {
                    reject_unsafe_raw_chars(it)?;
                    if it.is_empty() || it.contains('/') || it.contains('\\') || it == ".." {
                        return Err(DataUriParseError::InvalidFormat(
                            "invalid stac item".to_owned(),
                        ));
                    }
                    reject_path_traversal(it)?;
                }
                Ok(())
            }
            Self::S3 { bucket, key } => {
                reject_unsafe_raw_chars(bucket)?;
                reject_unsafe_raw_chars(key)?;
                if bucket.contains('@') || bucket.contains(':') {
                    return Err(DataUriParseError::EmbeddedCredentials);
                }
                if bucket.len() < 3
                    || bucket.len() > 63
                    || bucket.starts_with('-')
                    || bucket.ends_with('-')
                    || !bucket.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-')
                    })
                {
                    return Err(DataUriParseError::InvalidFormat(
                        "invalid s3 bucket name".to_owned(),
                    ));
                }
                if key.is_empty() || key.contains('\\') {
                    return Err(DataUriParseError::InvalidFormat(
                        "s3 key must be non-empty and use '/' separators".to_owned(),
                    ));
                }
                reject_path_traversal(key)
            }
            Self::Blob { sha256 } => {
                if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(DataUriParseError::InvalidFormat(
                        "blob sha256 digest must be exactly 64 hex characters".to_owned(),
                    ));
                }
                Ok(())
            }
        }
    }

    pub fn scheme(&self) -> &'static str {
        match self {
            Self::Local { .. } => "local",
            Self::Ssh { .. } => "ssh",
            Self::Slurm { .. } => "slurm",
            Self::Gee { .. } => "gee",
            Self::Stac { .. } => "stac",
            Self::S3 { .. } => "s3",
            Self::Blob { .. } => "blob",
        }
    }

    pub fn canonical_uri(&self) -> String {
        match self {
            Self::Local { path } => format!("local://{path}"),
            Self::Ssh {
                host,
                port,
                user,
                path,
            } => {
                let auth = match user.as_deref() {
                    Some(u) => format!("{u}@{host}"),
                    None => host.clone(),
                };
                match port {
                    Some(p) => format!("ssh://{auth}:{p}{path}"),
                    None => format!("ssh://{auth}{path}"),
                }
            }
            Self::Slurm { cluster, path } => format!("slurm://{cluster}{path}"),
            Self::Gee { asset_id } => format!("gee://{asset_id}"),
            Self::Stac {
                catalog,
                collection,
                item,
            } => match item.as_deref() {
                Some(it) => format!("stac://{catalog}/{collection}/{it}"),
                None => format!("stac://{catalog}/{collection}"),
            },
            Self::S3 { bucket, key } => format!("s3://{bucket}/{key}"),
            Self::Blob { sha256 } => format!("blob:sha256:{}", sha256.to_ascii_lowercase()),
        }
    }

    /// Evaluates data-gravity locality between this URI and a compute target kind.
    pub fn data_gravity_locality(&self, target: &ComputeTargetKind) -> DataLocality {
        self.data_gravity_locality_for_endpoint(*target, None)
    }

    /// Evaluates data-gravity locality taking an optional concrete endpoint
    /// identifier (SSH hostname or SLURM cluster name) into account.
    pub fn data_gravity_locality_for_endpoint(
        &self,
        target: ComputeTargetKind,
        endpoint_id: Option<&str>,
    ) -> DataLocality {
        match (self, target) {
            (Self::Local { .. }, ComputeTargetKind::LocalHost) => DataLocality::SameHostMount,
            (Self::Blob { .. }, ComputeTargetKind::LocalHost) => DataLocality::CoLocatedReadOnly,
            (Self::Ssh { host, .. }, ComputeTargetKind::RemoteSsh) => match endpoint_id {
                Some(ep) if !ep.eq_ignore_ascii_case(host) => DataLocality::RemoteFetchRequired,
                _ => DataLocality::CoLocatedReadOnly,
            },
            (Self::Slurm { cluster, .. }, ComputeTargetKind::SlurmHpc) => match endpoint_id {
                Some(ep) if !ep.eq_ignore_ascii_case(cluster) => DataLocality::RemoteFetchRequired,
                _ => DataLocality::CoLocatedReadOnly,
            },
            (
                Self::Gee { .. } | Self::Stac { .. } | Self::S3 { .. },
                ComputeTargetKind::CloudGee,
            ) => DataLocality::CloudNative,
            _ => DataLocality::RemoteFetchRequired,
        }
    }
}

impl fmt::Display for DataUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.canonical_uri())
    }
}

fn parse_local_uri(rest: &str) -> Result<DataUri, DataUriParseError> {
    if rest.is_empty() {
        return Err(DataUriParseError::InvalidFormat(
            "local URI path is empty".to_owned(),
        ));
    }
    if rest.contains('@') {
        return Err(DataUriParseError::EmbeddedCredentials);
    }
    let path = if rest.starts_with('/') {
        rest.to_owned()
    } else if let Some(stripped) = rest.strip_prefix("localhost/") {
        format!("/{stripped}")
    } else {
        return Err(DataUriParseError::InvalidFormat(
            "local URI must use empty authority (e.g. local:///abs/path)".to_owned(),
        ));
    };
    Ok(DataUri::Local { path })
}

fn parse_ssh_uri(rest: &str) -> Result<DataUri, DataUriParseError> {
    let Some((authority, path_rest)) = rest.split_once('/') else {
        return Err(DataUriParseError::InvalidFormat(
            "ssh URI missing absolute remote path".to_owned(),
        ));
    };
    if authority.is_empty() {
        return Err(DataUriParseError::InvalidFormat(
            "ssh URI host is empty".to_owned(),
        ));
    }
    let (user, host_port) = match authority.split_once('@') {
        Some((u, hp)) => {
            if u.contains(':') {
                return Err(DataUriParseError::EmbeddedCredentials);
            }
            (Some(u.to_owned()), hp)
        }
        None => (None, authority),
    };
    let (host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) if !host_port.ends_with(']') => {
            let parsed_port = p.parse::<u16>().map_err(|_| {
                DataUriParseError::InvalidFormat("ssh port must be an integer 1..=65535".to_owned())
            })?;
            (h.to_owned(), Some(parsed_port))
        }
        _ => (host_port.to_owned(), None),
    };
    Ok(DataUri::Ssh {
        host,
        port,
        user,
        path: format!("/{path_rest}"),
    })
}

fn parse_slurm_uri(rest: &str) -> Result<DataUri, DataUriParseError> {
    let Some((cluster, path_rest)) = rest.split_once('/') else {
        return Err(DataUriParseError::InvalidFormat(
            "slurm URI missing absolute remote path".to_owned(),
        ));
    };
    if cluster.contains('@') || cluster.contains(':') {
        return Err(DataUriParseError::EmbeddedCredentials);
    }
    Ok(DataUri::Slurm {
        cluster: cluster.to_owned(),
        path: format!("/{path_rest}"),
    })
}

fn parse_gee_uri(rest: &str) -> Result<DataUri, DataUriParseError> {
    if rest.contains('@') {
        return Err(DataUriParseError::EmbeddedCredentials);
    }
    let asset_id = rest.trim_matches('/').to_owned();
    Ok(DataUri::Gee { asset_id })
}

fn parse_stac_uri(rest: &str) -> Result<DataUri, DataUriParseError> {
    let Some((catalog, tail)) = rest.split_once('/') else {
        return Err(DataUriParseError::InvalidFormat(
            "stac URI must include catalog and collection (stac://catalog/collection[/item])"
                .to_owned(),
        ));
    };
    if catalog.contains('@') || catalog.contains(':') {
        return Err(DataUriParseError::EmbeddedCredentials);
    }
    let (collection, item) = match tail.split_once('/') {
        Some((col, it)) if !it.is_empty() => (col.to_owned(), Some(it.to_owned())),
        Some((col, _)) => (col.to_owned(), None),
        None => (tail.to_owned(), None),
    };
    Ok(DataUri::Stac {
        catalog: catalog.to_owned(),
        collection,
        item,
    })
}

fn parse_s3_uri(rest: &str) -> Result<DataUri, DataUriParseError> {
    let Some((bucket, key)) = rest.split_once('/') else {
        return Err(DataUriParseError::InvalidFormat(
            "s3 URI must include bucket and key (s3://bucket/key)".to_owned(),
        ));
    };
    if bucket.contains('@') || bucket.contains(':') {
        return Err(DataUriParseError::EmbeddedCredentials);
    }
    Ok(DataUri::S3 {
        bucket: bucket.to_owned(),
        key: key.trim_start_matches('/').to_owned(),
    })
}

// ---------------------------------------------------------------------------
// POSIX Single-Quote Escaping & Path Containment Helpers
// ---------------------------------------------------------------------------

/// Escapes a string as a single POSIX shell argument using single quotes.
/// Any embedded single quote `'` is replaced with `'\''`.
pub fn shell_single_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

fn posix_path_under_allowed_roots(path: &str, allowed_roots: &[String]) -> bool {
    allowed_roots.iter().any(|root| {
        let norm_root = root.trim_end_matches('/');
        if norm_root.is_empty() {
            return false;
        }
        path == norm_root
            || path
                .strip_prefix(norm_root)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

fn validate_allowed_remote_roots(roots: &[String]) -> Result<(), ComputeTargetError> {
    if roots.is_empty() {
        return Err(ComputeTargetError::InvalidRequest(
            "allowed_remote_roots must contain at least one root path".to_owned(),
        ));
    }
    for root in roots {
        validate_abs_posix_path(root, "allowed_remote_root")
            .map_err(|e| ComputeTargetError::SecurityRejected(e.to_string()))?;
    }
    Ok(())
}

fn validate_extra_env(
    env: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, ComputeTargetError> {
    let mut out = BTreeMap::new();
    for (k, v) in env {
        if is_blocked_env_key(k) {
            return Err(ComputeTargetError::SecurityRejected(format!(
                "environment variable '{k}' is blocked"
            )));
        }
        if !k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || k.starts_with(|c: char| c.is_ascii_digit())
        {
            return Err(ComputeTargetError::SecurityRejected(format!(
                "invalid environment variable key '{k}'"
            )));
        }
        if v.contains('\0') || v.chars().any(char::is_control) {
            return Err(ComputeTargetError::SecurityRejected(format!(
                "environment variable '{k}' contains control characters"
            )));
        }
        out.insert(k.clone(), v.clone());
    }
    Ok(out)
}

fn validate_job_args(args: &[String]) -> Result<(), ComputeTargetError> {
    for arg in args {
        if arg.contains('\0') || arg.chars().any(char::is_control) {
            return Err(ComputeTargetError::SecurityRejected(
                "job argument contains NUL or control characters".to_owned(),
            ));
        }
    }
    Ok(())
}

fn validate_mount_alias(alias: &str) -> Result<(), ComputeTargetError> {
    if !is_valid_strict_identifier(alias) {
        return Err(ComputeTargetError::InvalidRequest(format!(
            "invalid mount alias '{alias}'"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Phase 3 Job Spec, Capabilities, State & Dry-Run Execution Plan
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputeTargetCapabilities {
    pub target_id: String,
    pub kind: ComputeTargetKind,
    pub max_concurrency: u32,
    pub supports_read_only_mounts: bool,
    pub supports_gpu: bool,
    pub supports_network_isolation: bool,
    pub max_walltime_sec: u64,
    pub supported_uri_schemes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputeJobState {
    Pending,
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
}

impl ComputeJobState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::Cancelled | Self::TimedOut
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataMountSpec {
    pub alias: String,
    pub uri: DataUri,
    #[serde(default = "default_read_only")]
    pub read_only: bool,
}

fn default_read_only() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputeJobSpec {
    pub job_id: String,
    pub workspace_id: String,
    pub job_name: String,
    pub script_uri: DataUri,
    pub working_dir_uri: DataUri,
    pub output_dir_uri: DataUri,
    #[serde(default)]
    pub input_mounts: Vec<DataMountSpec>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_profile: Option<String>,
    #[serde(default)]
    pub network_policy: NetworkPolicy,
    pub walltime_sec: u64,
    #[serde(default = "default_cpus")]
    pub cpus: u32,
    #[serde(default = "default_memory_mb")]
    pub memory_mb: u64,
    #[serde(default)]
    pub gpus: u32,
}

fn default_cpus() -> u32 {
    1
}

fn default_memory_mb() -> u64 {
    2048
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ComputeJobRequirements {
    #[serde(default)]
    pub requires_gpu: bool,
    #[serde(default = "default_cpus")]
    pub min_cpus: u32,
    #[serde(default)]
    pub min_memory_mb: u64,
    #[serde(default)]
    pub estimated_walltime_sec: u64,
    #[serde(default)]
    pub require_network_isolation: bool,
    #[serde(default)]
    pub require_read_only_mounts: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_data_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataLocalityEntry {
    pub uri: String,
    pub locality: DataLocality,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputeExecutionPlan {
    pub job_id: String,
    pub target_id: String,
    pub target_kind: ComputeTargetKind,
    pub argv: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_script: Option<String>,
    #[serde(default)]
    pub env_vars: BTreeMap<String, String>,
    #[serde(default)]
    pub data_localities: Vec<DataLocalityEntry>,
    #[serde(default)]
    pub read_only_mount_checks: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub estimated_transfer_required: bool,
}

fn validate_common_job_spec(spec: &ComputeJobSpec) -> Result<(), ComputeTargetError> {
    if !is_valid_strict_identifier(&spec.job_id) {
        return Err(ComputeTargetError::InvalidRequest(
            "job_id must be 1..=64 safe ASCII characters".to_owned(),
        ));
    }
    if !is_valid_strict_identifier(&spec.workspace_id) {
        return Err(ComputeTargetError::InvalidRequest(
            "workspace_id must be 1..=64 safe ASCII characters".to_owned(),
        ));
    }
    if !is_valid_strict_identifier(&spec.job_name) {
        return Err(ComputeTargetError::SecurityRejected(
            "job_name must be 1..=64 ASCII alphanumeric/dot/underscore/hyphen characters"
                .to_owned(),
        ));
    }
    spec.script_uri
        .validate()
        .map_err(|e| ComputeTargetError::SecurityRejected(e.to_string()))?;
    spec.working_dir_uri
        .validate()
        .map_err(|e| ComputeTargetError::SecurityRejected(e.to_string()))?;
    spec.output_dir_uri
        .validate()
        .map_err(|e| ComputeTargetError::SecurityRejected(e.to_string()))?;
    if spec.walltime_sec == 0 {
        return Err(ComputeTargetError::InvalidRequest(
            "walltime_sec must be greater than zero".to_owned(),
        ));
    }
    if spec.cpus == 0 {
        return Err(ComputeTargetError::InvalidRequest(
            "cpus must be greater than zero".to_owned(),
        ));
    }
    validate_job_args(&spec.args)?;
    let _ = validate_extra_env(&spec.env)?;
    for m in &spec.input_mounts {
        validate_mount_alias(&m.alias)?;
        m.uri
            .validate()
            .map_err(|e| ComputeTargetError::SecurityRejected(e.to_string()))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 1. LocalHostTarget Planner
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalHostTarget {
    pub target_id: String,
    pub workspace_root: String,
    pub python_bin: String,
    pub max_concurrency: u32,
    pub supports_gpu: bool,
    pub max_walltime_sec: u64,
}

impl LocalHostTarget {
    pub fn validate(&self) -> Result<(), ComputeTargetError> {
        if !is_valid_strict_identifier(&self.target_id) {
            return Err(ComputeTargetError::InvalidRequest(
                "local target_id is invalid".to_owned(),
            ));
        }
        validate_abs_posix_path(&self.workspace_root, "workspace_root")
            .map_err(|e| ComputeTargetError::SecurityRejected(e.to_string()))?;
        validate_abs_posix_path(&self.python_bin, "python_bin")
            .map_err(|e| ComputeTargetError::SecurityRejected(e.to_string()))?;
        if self.max_concurrency == 0 || self.max_walltime_sec == 0 {
            return Err(ComputeTargetError::InvalidRequest(
                "max_concurrency and max_walltime_sec must be > 0".to_owned(),
            ));
        }
        Ok(())
    }

    pub fn capabilities(&self) -> ComputeTargetCapabilities {
        ComputeTargetCapabilities {
            target_id: self.target_id.clone(),
            kind: ComputeTargetKind::LocalHost,
            max_concurrency: self.max_concurrency,
            supports_read_only_mounts: true,
            supports_gpu: self.supports_gpu,
            supports_network_isolation: true,
            max_walltime_sec: self.max_walltime_sec,
            supported_uri_schemes: vec!["local".to_owned(), "blob".to_owned()],
            endpoint_id: None,
        }
    }

    pub fn plan_job(
        &self,
        spec: &ComputeJobSpec,
    ) -> Result<ComputeExecutionPlan, ComputeTargetError> {
        self.validate()?;
        validate_common_job_spec(spec)?;
        if spec.walltime_sec > self.max_walltime_sec {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "walltime_sec {} exceeds local target limit {}",
                spec.walltime_sec, self.max_walltime_sec
            )));
        }
        if spec.gpus > 0 && !self.supports_gpu {
            return Err(ComputeTargetError::InvalidRequest(
                "local target does not support GPU requests".to_owned(),
            ));
        }
        let DataUri::Local { path: script_path } = &spec.script_uri else {
            return Err(ComputeTargetError::UnsupportedUriScheme(
                spec.script_uri.scheme().to_owned(),
            ));
        };
        let DataUri::Local { path: work_dir } = &spec.working_dir_uri else {
            return Err(ComputeTargetError::UnsupportedUriScheme(
                spec.working_dir_uri.scheme().to_owned(),
            ));
        };
        let DataUri::Local { path: out_dir } = &spec.output_dir_uri else {
            return Err(ComputeTargetError::UnsupportedUriScheme(
                spec.output_dir_uri.scheme().to_owned(),
            ));
        };
        let roots = vec![self.workspace_root.clone()];
        if !posix_path_under_allowed_roots(script_path, &roots)
            || !posix_path_under_allowed_roots(work_dir, &roots)
            || !posix_path_under_allowed_roots(out_dir, &roots)
        {
            return Err(ComputeTargetError::AccessDenied(
                "script, working_dir, and output_dir must reside within workspace_root".to_owned(),
            ));
        }

        let mut env_vars = validate_extra_env(&spec.env)?;
        env_vars.insert("PROJ_NETWORK".to_owned(), "OFF".to_owned());
        env_vars.insert("EOSTAGE_WORKSPACE_SCRATCH".to_owned(), work_dir.clone());
        env_vars.insert("EOSTAGE_OUTPUTS_DIR".to_owned(), out_dir.clone());

        let mut mounts_map = BTreeMap::new();
        let mut localities = Vec::new();
        let mut ro_checks = Vec::new();
        let mut transfer_required = false;

        for m in &spec.input_mounts {
            let loc = m.uri.data_gravity_locality(&ComputeTargetKind::LocalHost);
            if loc == DataLocality::RemoteFetchRequired {
                transfer_required = true;
            }
            localities.push(DataLocalityEntry {
                uri: m.uri.canonical_uri(),
                locality: loc,
            });
            match &m.uri {
                DataUri::Local { path } => {
                    mounts_map.insert(m.alias.clone(), path.clone());
                    if m.read_only {
                        ro_checks.push(format!("verify_ro_mount:{}={}", m.alias, path));
                    }
                }
                DataUri::Blob { sha256 } => {
                    mounts_map.insert(m.alias.clone(), format!("blob:sha256:{sha256}"));
                    if m.read_only {
                        ro_checks.push(format!("verify_ro_blob:{}={}", m.alias, sha256));
                    }
                }
                other => {
                    return Err(ComputeTargetError::UnsupportedUriScheme(
                        other.scheme().to_owned(),
                    ));
                }
            }
        }
        let mounts_json = serde_json::to_string(&mounts_map)
            .map_err(|e| ComputeTargetError::InvalidRequest(e.to_string()))?;
        env_vars.insert("EOSTAGE_MOUNTS_JSON".to_owned(), mounts_json);

        let mut argv = vec![
            self.python_bin.clone(),
            "-I".to_owned(),
            "-s".to_owned(),
            script_path.clone(),
        ];
        argv.extend(spec.args.iter().cloned());

        Ok(ComputeExecutionPlan {
            job_id: spec.job_id.clone(),
            target_id: self.target_id.clone(),
            target_kind: ComputeTargetKind::LocalHost,
            argv,
            batch_script: None,
            env_vars,
            data_localities: localities,
            read_only_mount_checks: ro_checks,
            warnings: Vec::new(),
            estimated_transfer_required: transfer_required,
        })
    }
}

// ---------------------------------------------------------------------------
// 2. RemoteSshTarget Planner & Hardened Command Builder
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSshTarget {
    pub target_id: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub allowed_hosts: Vec<String>,
    pub allowed_ports: Vec<u16>,
    pub allowed_remote_roots: Vec<String>,
    pub python_bin: String,
    pub connect_timeout_sec: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_hosts_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_file: Option<String>,
    pub max_concurrency: u32,
    pub supports_gpu: bool,
    pub max_walltime_sec: u64,
}

impl RemoteSshTarget {
    pub fn validate(&self) -> Result<(), ComputeTargetError> {
        if !is_valid_strict_identifier(&self.target_id) {
            return Err(ComputeTargetError::InvalidRequest(
                "ssh target_id is invalid".to_owned(),
            ));
        }
        if !is_valid_hostname(&self.host) || is_disallowed_remote_host(&self.host) {
            return Err(ComputeTargetError::SecurityRejected(format!(
                "disallowed or invalid ssh host '{}'",
                self.host
            )));
        }
        if !self
            .allowed_hosts
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&self.host))
        {
            return Err(ComputeTargetError::SecurityRejected(format!(
                "ssh host '{}' is not in allowed_hosts",
                self.host
            )));
        }
        if self.port == 0 || !self.allowed_ports.contains(&self.port) {
            return Err(ComputeTargetError::SecurityRejected(format!(
                "ssh port {} is not in allowed_ports",
                self.port
            )));
        }
        if !is_valid_ssh_username(&self.user) {
            return Err(ComputeTargetError::SecurityRejected(format!(
                "invalid ssh user '{}'",
                self.user
            )));
        }
        validate_allowed_remote_roots(&self.allowed_remote_roots)?;
        validate_abs_posix_path(&self.python_bin, "remote python_bin")
            .map_err(|e| ComputeTargetError::SecurityRejected(e.to_string()))?;
        if self.connect_timeout_sec == 0 || self.connect_timeout_sec > MAX_SSH_CONNECT_TIMEOUT_SEC {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "connect_timeout_sec must be in 1..={MAX_SSH_CONNECT_TIMEOUT_SEC}"
            )));
        }
        if let Some(kh) = self.known_hosts_file.as_deref() {
            validate_abs_posix_path(kh, "known_hosts_file")
                .map_err(|e| ComputeTargetError::SecurityRejected(e.to_string()))?;
        }
        if let Some(id_file) = self.identity_file.as_deref() {
            validate_abs_posix_path(id_file, "identity_file")
                .map_err(|e| ComputeTargetError::SecurityRejected(e.to_string()))?;
        }
        if self.max_concurrency == 0 || self.max_walltime_sec == 0 {
            return Err(ComputeTargetError::InvalidRequest(
                "max_concurrency and max_walltime_sec must be > 0".to_owned(),
            ));
        }
        Ok(())
    }

    pub fn capabilities(&self) -> ComputeTargetCapabilities {
        ComputeTargetCapabilities {
            target_id: self.target_id.clone(),
            kind: ComputeTargetKind::RemoteSsh,
            max_concurrency: self.max_concurrency,
            supports_read_only_mounts: true,
            supports_gpu: self.supports_gpu,
            supports_network_isolation: false,
            max_walltime_sec: self.max_walltime_sec,
            supported_uri_schemes: vec!["ssh".to_owned()],
            endpoint_id: Some(self.host.clone()),
        }
    }

    fn extract_authorized_remote_path(&self, uri: &DataUri) -> Result<String, ComputeTargetError> {
        let DataUri::Ssh { host, path, .. } = uri else {
            return Err(ComputeTargetError::UnsupportedUriScheme(
                uri.scheme().to_owned(),
            ));
        };
        if !host.eq_ignore_ascii_case(&self.host) {
            return Err(ComputeTargetError::AccessDenied(format!(
                "ssh URI host '{host}' does not match target host '{}'",
                self.host
            )));
        }
        if !posix_path_under_allowed_roots(path, &self.allowed_remote_roots) {
            return Err(ComputeTargetError::AccessDenied(format!(
                "remote path '{path}' is outside allowed_remote_roots"
            )));
        }
        Ok(path.clone())
    }

    /// Builds a hardened dry-run SSH execution plan with POSIX single-quote
    /// escaping (`shell_single_quote`), strict OpenSSH safety options, and
    /// read-only mount verification. Never uses `sh -c` with interpolated strings.
    pub fn plan_job(
        &self,
        spec: &ComputeJobSpec,
    ) -> Result<ComputeExecutionPlan, ComputeTargetError> {
        self.validate()?;
        validate_common_job_spec(spec)?;
        if spec.walltime_sec > self.max_walltime_sec {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "walltime_sec {} exceeds ssh target limit {}",
                spec.walltime_sec, self.max_walltime_sec
            )));
        }
        if spec.gpus > 0 && !self.supports_gpu {
            return Err(ComputeTargetError::InvalidRequest(
                "remote ssh target does not support GPU requests".to_owned(),
            ));
        }

        let script_path = self.extract_authorized_remote_path(&spec.script_uri)?;
        let work_dir = self.extract_authorized_remote_path(&spec.working_dir_uri)?;
        let out_dir = self.extract_authorized_remote_path(&spec.output_dir_uri)?;

        let mut env_vars = validate_extra_env(&spec.env)?;
        env_vars.insert("PROJ_NETWORK".to_owned(), "OFF".to_owned());
        env_vars.insert("EOSTAGE_WORKSPACE_SCRATCH".to_owned(), work_dir.clone());
        env_vars.insert("EOSTAGE_OUTPUTS_DIR".to_owned(), out_dir.clone());

        let mut mounts_map = BTreeMap::new();
        let mut localities = Vec::new();
        let mut ro_checks = Vec::new();
        let mut transfer_required = false;

        for m in &spec.input_mounts {
            let loc = m
                .uri
                .data_gravity_locality_for_endpoint(ComputeTargetKind::RemoteSsh, Some(&self.host));
            if loc == DataLocality::RemoteFetchRequired {
                transfer_required = true;
            }
            localities.push(DataLocalityEntry {
                uri: m.uri.canonical_uri(),
                locality: loc,
            });
            let remote_mount = self.extract_authorized_remote_path(&m.uri)?;
            mounts_map.insert(m.alias.clone(), remote_mount.clone());
            if m.read_only {
                ro_checks.push(format!(
                    "test -r {} && test ! -w {}",
                    shell_single_quote(&remote_mount),
                    shell_single_quote(&remote_mount)
                ));
            }
        }
        let mounts_json = serde_json::to_string(&mounts_map)
            .map_err(|e| ComputeTargetError::InvalidRequest(e.to_string()))?;
        env_vars.insert("EOSTAGE_MOUNTS_JSON".to_owned(), mounts_json);
        env_vars.insert(
            "EOSTAGE_RO_MOUNT_VERIFIED".to_owned(),
            if ro_checks.is_empty() { "0" } else { "1" }.to_owned(),
        );

        let mut remote_tokens = Vec::new();
        remote_tokens.push("env".to_owned());
        remote_tokens.push("--".to_owned());
        for (k, v) in &env_vars {
            remote_tokens.push(format!("{k}={}", shell_single_quote(v)));
        }
        remote_tokens.push(shell_single_quote(&self.python_bin));
        remote_tokens.push("-I".to_owned());
        remote_tokens.push("-s".to_owned());
        remote_tokens.push(shell_single_quote(&script_path));
        for arg in &spec.args {
            remote_tokens.push(shell_single_quote(arg));
        }

        let remote_exec_line = if ro_checks.is_empty() {
            remote_tokens.join(" ")
        } else {
            format!("{} && {}", ro_checks.join(" && "), remote_tokens.join(" "))
        };

        let mut argv = vec![
            "ssh".to_owned(),
            "-o".to_owned(),
            "BatchMode=yes".to_owned(),
            "-o".to_owned(),
            "StrictHostKeyChecking=yes".to_owned(),
            "-o".to_owned(),
            format!("ConnectTimeout={}", self.connect_timeout_sec),
            "-o".to_owned(),
            "ServerAliveInterval=30".to_owned(),
            "-o".to_owned(),
            "ServerAliveCountMax=3".to_owned(),
            "-p".to_owned(),
            self.port.to_string(),
        ];
        if let Some(kh) = self.known_hosts_file.as_deref() {
            argv.push("-o".to_owned());
            argv.push(format!("UserKnownHostsFile={kh}"));
        }
        if let Some(id_file) = self.identity_file.as_deref() {
            argv.push("-i".to_owned());
            argv.push(id_file.to_owned());
        }
        argv.push("--".to_owned());
        argv.push(format!("{}@{}", self.user, self.host));
        argv.push(remote_exec_line);

        Ok(ComputeExecutionPlan {
            job_id: spec.job_id.clone(),
            target_id: self.target_id.clone(),
            target_kind: ComputeTargetKind::RemoteSsh,
            argv,
            batch_script: None,
            env_vars,
            data_localities: localities,
            read_only_mount_checks: ro_checks,
            warnings: Vec::new(),
            estimated_transfer_required: transfer_required,
        })
    }
}

// ---------------------------------------------------------------------------
// 3. SlurmTarget Batch Script Generator, Argv Builders & Status Parsers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SlurmJobOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qos: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlurmTarget {
    pub target_id: String,
    pub cluster_name: String,
    pub default_partition: String,
    pub allowed_partitions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_account: Option<String>,
    #[serde(default)]
    pub allowed_accounts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_qos: Option<String>,
    #[serde(default)]
    pub allowed_qos: Vec<String>,
    pub allowed_remote_roots: Vec<String>,
    pub python_bin: String,
    pub max_cpus: u32,
    pub max_memory_mb: u64,
    pub max_gpus: u32,
    pub max_walltime_sec: u64,
    pub max_concurrency: u32,
}

fn validate_slurm_token(value: &str, field: &str) -> Result<(), ComputeTargetError> {
    if value.is_empty()
        || value.len() > MAX_IDENTIFIER_LEN
        || value.starts_with('-')
        || value.contains('\n')
        || value.contains('\r')
        || value.contains('#')
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err(ComputeTargetError::SecurityRejected(format!(
            "invalid SLURM {field}: '{value}'"
        )));
    }
    Ok(())
}

/// Validates a SLURM job ID (digits, or `digits_digits` for array tasks).
pub fn validate_slurm_job_id(slurm_job_id: &str) -> Result<(), ComputeTargetError> {
    if slurm_job_id.is_empty() || slurm_job_id.len() > 32 {
        return Err(ComputeTargetError::SecurityRejected(
            "invalid SLURM job id length".to_owned(),
        ));
    }
    let valid = match slurm_job_id.split_once('_') {
        Some((base, idx)) => {
            !base.is_empty()
                && !idx.is_empty()
                && base.bytes().all(|b| b.is_ascii_digit())
                && idx.bytes().all(|b| b.is_ascii_digit())
        }
        None => slurm_job_id.bytes().all(|b| b.is_ascii_digit()),
    };
    if !valid {
        return Err(ComputeTargetError::SecurityRejected(format!(
            "invalid SLURM job id '{slurm_job_id}'"
        )));
    }
    Ok(())
}

fn format_slurm_walltime(walltime_sec: u64) -> String {
    let hours = walltime_sec / 3600;
    let minutes = (walltime_sec % 3600) / 60;
    let seconds = walltime_sec % 60;
    format!("{hours:02}:{minutes:02}:{seconds:02}")
}

impl SlurmTarget {
    pub fn validate(&self) -> Result<(), ComputeTargetError> {
        if !is_valid_strict_identifier(&self.target_id) {
            return Err(ComputeTargetError::InvalidRequest(
                "slurm target_id is invalid".to_owned(),
            ));
        }
        validate_slurm_token(&self.cluster_name, "cluster_name")?;
        validate_slurm_token(&self.default_partition, "default_partition")?;
        if self.allowed_partitions.is_empty() {
            return Err(ComputeTargetError::InvalidRequest(
                "allowed_partitions must not be empty".to_owned(),
            ));
        }
        for p in &self.allowed_partitions {
            validate_slurm_token(p, "allowed_partition")?;
        }
        if !self.allowed_partitions.contains(&self.default_partition) {
            return Err(ComputeTargetError::SecurityRejected(format!(
                "default_partition '{}' is not in allowed_partitions",
                self.default_partition
            )));
        }
        if let Some(acc) = self.default_account.as_deref() {
            validate_slurm_token(acc, "default_account")?;
            if !self.allowed_accounts.is_empty() && !self.allowed_accounts.iter().any(|a| a == acc)
            {
                return Err(ComputeTargetError::SecurityRejected(format!(
                    "default_account '{acc}' is not in allowed_accounts"
                )));
            }
        }
        for acc in &self.allowed_accounts {
            validate_slurm_token(acc, "allowed_account")?;
        }
        if let Some(qos) = self.default_qos.as_deref() {
            validate_slurm_token(qos, "default_qos")?;
            if !self.allowed_qos.is_empty() && !self.allowed_qos.iter().any(|q| q == qos) {
                return Err(ComputeTargetError::SecurityRejected(format!(
                    "default_qos '{qos}' is not in allowed_qos"
                )));
            }
        }
        for qos in &self.allowed_qos {
            validate_slurm_token(qos, "allowed_qos")?;
        }
        validate_allowed_remote_roots(&self.allowed_remote_roots)?;
        validate_abs_posix_path(&self.python_bin, "slurm python_bin")
            .map_err(|e| ComputeTargetError::SecurityRejected(e.to_string()))?;
        if self.max_cpus == 0
            || self.max_memory_mb < 128
            || self.max_walltime_sec == 0
            || self.max_concurrency == 0
        {
            return Err(ComputeTargetError::InvalidRequest(
                "slurm resource limits must be positive".to_owned(),
            ));
        }
        Ok(())
    }

    pub fn capabilities(&self) -> ComputeTargetCapabilities {
        ComputeTargetCapabilities {
            target_id: self.target_id.clone(),
            kind: ComputeTargetKind::SlurmHpc,
            max_concurrency: self.max_concurrency,
            supports_read_only_mounts: true,
            supports_gpu: self.max_gpus > 0,
            supports_network_isolation: true,
            max_walltime_sec: self.max_walltime_sec,
            supported_uri_schemes: vec!["slurm".to_owned()],
            endpoint_id: Some(self.cluster_name.clone()),
        }
    }

    fn extract_authorized_cluster_path(&self, uri: &DataUri) -> Result<String, ComputeTargetError> {
        let DataUri::Slurm { cluster, path } = uri else {
            return Err(ComputeTargetError::UnsupportedUriScheme(
                uri.scheme().to_owned(),
            ));
        };
        if !cluster.eq_ignore_ascii_case(&self.cluster_name) {
            return Err(ComputeTargetError::AccessDenied(format!(
                "slurm URI cluster '{cluster}' does not match target cluster '{}'",
                self.cluster_name
            )));
        }
        if !posix_path_under_allowed_roots(path, &self.allowed_remote_roots) {
            return Err(ComputeTargetError::AccessDenied(format!(
                "slurm path '{path}' is outside allowed_remote_roots"
            )));
        }
        Ok(path.clone())
    }

    pub fn plan_job(
        &self,
        spec: &ComputeJobSpec,
    ) -> Result<ComputeExecutionPlan, ComputeTargetError> {
        self.plan_job_with_overrides(spec, None)
    }

    pub fn plan_job_with_overrides(
        &self,
        spec: &ComputeJobSpec,
        overrides: Option<&SlurmJobOverrides>,
    ) -> Result<ComputeExecutionPlan, ComputeTargetError> {
        self.validate()?;
        validate_common_job_spec(spec)?;
        validate_slurm_token(&spec.job_name, "job_name")?;

        if spec.cpus > self.max_cpus {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "requested cpus {} exceeds limit {}",
                spec.cpus, self.max_cpus
            )));
        }
        if spec.memory_mb < 128 || spec.memory_mb > self.max_memory_mb {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "requested memory_mb {} outside 128..={}",
                spec.memory_mb, self.max_memory_mb
            )));
        }
        if spec.gpus > self.max_gpus {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "requested gpus {} exceeds limit {}",
                spec.gpus, self.max_gpus
            )));
        }
        if spec.walltime_sec > self.max_walltime_sec {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "requested walltime_sec {} exceeds limit {}",
                spec.walltime_sec, self.max_walltime_sec
            )));
        }

        let partition = overrides
            .and_then(|o| o.partition.as_deref())
            .unwrap_or(&self.default_partition);
        validate_slurm_token(partition, "partition")?;
        if !self.allowed_partitions.iter().any(|p| p == partition) {
            return Err(ComputeTargetError::SecurityRejected(format!(
                "partition '{partition}' is not in allowed_partitions"
            )));
        }

        let account = overrides
            .and_then(|o| o.account.as_deref())
            .or(self.default_account.as_deref());
        if let Some(acc) = account {
            validate_slurm_token(acc, "account")?;
            if !self.allowed_accounts.is_empty() && !self.allowed_accounts.iter().any(|a| a == acc)
            {
                return Err(ComputeTargetError::SecurityRejected(format!(
                    "account '{acc}' is not in allowed_accounts"
                )));
            }
        }

        let qos = overrides
            .and_then(|o| o.qos.as_deref())
            .or(self.default_qos.as_deref());
        if let Some(q) = qos {
            validate_slurm_token(q, "qos")?;
            if !self.allowed_qos.is_empty() && !self.allowed_qos.iter().any(|x| x == q) {
                return Err(ComputeTargetError::SecurityRejected(format!(
                    "qos '{q}' is not in allowed_qos"
                )));
            }
        }

        let script_path = self.extract_authorized_cluster_path(&spec.script_uri)?;
        let work_dir = self.extract_authorized_cluster_path(&spec.working_dir_uri)?;
        let out_dir = self.extract_authorized_cluster_path(&spec.output_dir_uri)?;

        let mut env_vars = validate_extra_env(&spec.env)?;
        env_vars.insert("PROJ_NETWORK".to_owned(), "OFF".to_owned());
        env_vars.insert("EOSTAGE_WORKSPACE_SCRATCH".to_owned(), work_dir.clone());
        env_vars.insert("EOSTAGE_OUTPUTS_DIR".to_owned(), out_dir.clone());

        let mut mounts_map = BTreeMap::new();
        let mut localities = Vec::new();
        let mut ro_checks = Vec::new();
        let mut transfer_required = false;

        for m in &spec.input_mounts {
            let loc = m.uri.data_gravity_locality_for_endpoint(
                ComputeTargetKind::SlurmHpc,
                Some(&self.cluster_name),
            );
            if loc == DataLocality::RemoteFetchRequired {
                transfer_required = true;
            }
            localities.push(DataLocalityEntry {
                uri: m.uri.canonical_uri(),
                locality: loc,
            });
            let cluster_mount = self.extract_authorized_cluster_path(&m.uri)?;
            mounts_map.insert(m.alias.clone(), cluster_mount.clone());
            if m.read_only {
                ro_checks.push(format!(
                    "test -r {} && test ! -w {}",
                    shell_single_quote(&cluster_mount),
                    shell_single_quote(&cluster_mount)
                ));
            }
        }
        let mounts_json = serde_json::to_string(&mounts_map)
            .map_err(|e| ComputeTargetError::InvalidRequest(e.to_string()))?;
        env_vars.insert("EOSTAGE_MOUNTS_JSON".to_owned(), mounts_json);

        let batch_script_path = format!("{work_dir}/{}.sbatch", spec.job_id);
        let stdout_log_path = format!("{out_dir}/{}.stdout.log", spec.job_id);
        let stderr_log_path = format!("{out_dir}/{}.stderr.log", spec.job_id);
        let exit_receipt_path = format!("{out_dir}/{}.exit_status.json", spec.job_id);

        let mut lines = Vec::new();
        lines.push("#!/usr/bin/env bash".to_owned());
        lines.push(format!("#SBATCH --job-name={}", spec.job_name));
        lines.push(format!("#SBATCH --partition={partition}"));
        if let Some(acc) = account {
            lines.push(format!("#SBATCH --account={acc}"));
        }
        if let Some(q) = qos {
            lines.push(format!("#SBATCH --qos={q}"));
        }
        lines.push(format!("#SBATCH --cpus-per-task={}", spec.cpus));
        lines.push(format!("#SBATCH --mem={}M", spec.memory_mb));
        if spec.gpus > 0 {
            lines.push(format!("#SBATCH --gres=gpu:{}", spec.gpus));
        }
        lines.push(format!(
            "#SBATCH --time={}",
            format_slurm_walltime(spec.walltime_sec)
        ));
        lines.push(format!("#SBATCH --output={stdout_log_path}"));
        lines.push(format!("#SBATCH --error={stderr_log_path}"));
        lines.push("#SBATCH --export=NONE".to_owned());
        lines.push(String::new());
        lines.push("set -euo pipefail".to_owned());
        lines.push(format!("cd {}", shell_single_quote(&work_dir)));
        for (k, v) in &env_vars {
            lines.push(format!("export {k}={}", shell_single_quote(v)));
        }
        for check in &ro_checks {
            lines.push(check.clone());
        }

        let mut cmd_parts = vec![
            shell_single_quote(&self.python_bin),
            "-I".to_owned(),
            "-s".to_owned(),
            shell_single_quote(&script_path),
        ];
        for arg in &spec.args {
            cmd_parts.push(shell_single_quote(arg));
        }
        lines.push("set +e".to_owned());
        lines.push(cmd_parts.join(" "));
        lines.push("EOSTAGE_EXIT_CODE=$?".to_owned());
        lines.push("set -e".to_owned());
        lines.push(format!(
            "printf '{{\"job_id\":\"%s\",\"slurm_job_id\":\"%s\",\"exit_code\":%d}}\\n' {} \"${{SLURM_JOB_ID:-unknown}}\" \"${{EOSTAGE_EXIT_CODE}}\" > {}",
            shell_single_quote(&spec.job_id),
            shell_single_quote(&exit_receipt_path)
        ));
        lines.push("exit \"${EOSTAGE_EXIT_CODE}\"".to_owned());
        lines.push(String::new());

        let batch_script = lines.join("\n");
        let argv = Self::build_sbatch_argv(&batch_script_path)?;

        Ok(ComputeExecutionPlan {
            job_id: spec.job_id.clone(),
            target_id: self.target_id.clone(),
            target_kind: ComputeTargetKind::SlurmHpc,
            argv,
            batch_script: Some(batch_script),
            env_vars,
            data_localities: localities,
            read_only_mount_checks: ro_checks,
            warnings: Vec::new(),
            estimated_transfer_required: transfer_required,
        })
    }

    pub fn build_sbatch_argv(batch_script_path: &str) -> Result<Vec<String>, ComputeTargetError> {
        validate_abs_posix_path(batch_script_path, "sbatch script path")
            .map_err(|e| ComputeTargetError::SecurityRejected(e.to_string()))?;
        Ok(vec![
            "sbatch".to_owned(),
            "--parsable".to_owned(),
            "--".to_owned(),
            batch_script_path.to_owned(),
        ])
    }

    pub fn build_squeue_argv(slurm_job_id: &str) -> Result<Vec<String>, ComputeTargetError> {
        validate_slurm_job_id(slurm_job_id)?;
        Ok(vec![
            "squeue".to_owned(),
            "--noheader".to_owned(),
            "--jobs".to_owned(),
            slurm_job_id.to_owned(),
            "--format=%i|%T|%M|%R".to_owned(),
        ])
    }

    pub fn build_sacct_argv(slurm_job_id: &str) -> Result<Vec<String>, ComputeTargetError> {
        validate_slurm_job_id(slurm_job_id)?;
        Ok(vec![
            "sacct".to_owned(),
            "--noheader".to_owned(),
            "--parsable2".to_owned(),
            "--jobs".to_owned(),
            slurm_job_id.to_owned(),
            "--format=JobID,State,ExitCode,Elapsed".to_owned(),
        ])
    }

    pub fn build_scancel_argv(slurm_job_id: &str) -> Result<Vec<String>, ComputeTargetError> {
        validate_slurm_job_id(slurm_job_id)?;
        Ok(vec![
            "scancel".to_owned(),
            "--".to_owned(),
            slurm_job_id.to_owned(),
        ])
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlurmJobStatusRecord {
    pub slurm_job_id: String,
    pub raw_state: String,
    pub state: ComputeJobState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
}

/// Maps raw SLURM state tokens (`PENDING`, `RUNNING`, `COMPLETED`, `CANCELLED+`,
/// `TIMEOUT`, `OUT_OF_MEMORY`, etc.) to canonical `ComputeJobState`.
pub fn parse_slurm_state(raw: &str) -> ComputeJobState {
    let token = raw
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_end_matches('+')
        .to_ascii_uppercase();
    match token.as_str() {
        "PENDING" | "PD" | "CONFIGURING" | "CF" | "REQUEUED" | "RQ" | "RESV_DEL_HOLD" | "RD" => {
            ComputeJobState::Queued
        }
        "RUNNING" | "R" | "COMPLETING" | "CG" | "STAGE_OUT" | "SO" | "SUSPENDED" | "S" => {
            ComputeJobState::Running
        }
        "COMPLETED" | "CD" => ComputeJobState::Succeeded,
        "CANCELLED" | "CA" => ComputeJobState::Cancelled,
        "TIMEOUT" | "TO" | "DEADLINE" | "DL" => ComputeJobState::TimedOut,
        "FAILED" | "F" | "NODE_FAIL" | "NF" | "OUT_OF_MEMORY" | "OOM" | "BOOT_FAIL" | "BF"
        | "PREEMPTED" | "PR" => ComputeJobState::Failed,
        _ => ComputeJobState::Pending,
    }
}

/// Parses pipe-delimited `squeue --noheader --format=%i|%T|%M|%R` output.
pub fn parse_squeue_output(stdout: &str) -> Vec<SlurmJobStatusRecord> {
    let mut records = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split('|').collect();
        if parts.len() < 2 {
            continue;
        }
        let job_id = parts[0].trim();
        let raw_state = parts[1].trim();
        if job_id.is_empty() || raw_state.is_empty() {
            continue;
        }
        let elapsed = parts
            .get(2)
            .copied()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let reason = parts
            .get(3)
            .copied()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        records.push(SlurmJobStatusRecord {
            slurm_job_id: job_id.to_owned(),
            raw_state: raw_state.to_owned(),
            state: parse_slurm_state(raw_state),
            elapsed,
            reason,
            exit_code: None,
            signal: None,
        });
    }
    records
}

/// Parses pipe-delimited `sacct --noheader --parsable2 --format=JobID,State,ExitCode,Elapsed`
/// output, preferring top-level job rows over `.batch`/`.extern` step rows.
pub fn parse_sacct_output(stdout: &str) -> Vec<SlurmJobStatusRecord> {
    let mut top_level = Vec::new();
    let mut step_rows = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split('|').collect();
        if parts.len() < 2 {
            continue;
        }
        let job_id = parts[0].trim();
        let raw_state = parts[1].trim();
        if job_id.is_empty() || raw_state.is_empty() {
            continue;
        }
        let (exit_code, signal) = parts
            .get(2)
            .and_then(|s| s.trim().split_once(':'))
            .map(|(ec, sig)| (ec.parse::<i32>().ok(), sig.parse::<i32>().ok()))
            .unwrap_or((None, None));
        let elapsed = parts
            .get(3)
            .copied()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let rec = SlurmJobStatusRecord {
            slurm_job_id: job_id.to_owned(),
            raw_state: raw_state.to_owned(),
            state: parse_slurm_state(raw_state),
            elapsed,
            reason: None,
            exit_code,
            signal,
        };
        if job_id.contains('.') {
            step_rows.push(rec);
        } else {
            top_level.push(rec);
        }
    }
    if !top_level.is_empty() {
        top_level
    } else {
        step_rows
    }
}

// ---------------------------------------------------------------------------
// 4. CloudGeeTarget Planner
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudGeeTarget {
    pub target_id: String,
    pub project_id: String,
    pub max_concurrency: u32,
    pub max_walltime_sec: u64,
}

impl CloudGeeTarget {
    pub fn validate(&self) -> Result<(), ComputeTargetError> {
        if !is_valid_strict_identifier(&self.target_id) {
            return Err(ComputeTargetError::InvalidRequest(
                "gee target_id is invalid".to_owned(),
            ));
        }
        if !is_valid_strict_identifier(&self.project_id) {
            return Err(ComputeTargetError::InvalidRequest(
                "gee project_id is invalid".to_owned(),
            ));
        }
        if self.max_concurrency == 0 || self.max_walltime_sec == 0 {
            return Err(ComputeTargetError::InvalidRequest(
                "max_concurrency and max_walltime_sec must be > 0".to_owned(),
            ));
        }
        Ok(())
    }

    pub fn capabilities(&self) -> ComputeTargetCapabilities {
        ComputeTargetCapabilities {
            target_id: self.target_id.clone(),
            kind: ComputeTargetKind::CloudGee,
            max_concurrency: self.max_concurrency,
            supports_read_only_mounts: true,
            supports_gpu: false,
            supports_network_isolation: false,
            max_walltime_sec: self.max_walltime_sec,
            supported_uri_schemes: vec!["gee".to_owned(), "stac".to_owned(), "s3".to_owned()],
            endpoint_id: Some(self.project_id.clone()),
        }
    }

    pub fn plan_job(
        &self,
        spec: &ComputeJobSpec,
    ) -> Result<ComputeExecutionPlan, ComputeTargetError> {
        self.validate()?;
        validate_common_job_spec(spec)?;
        if spec.walltime_sec > self.max_walltime_sec {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "walltime_sec {} exceeds CloudGee limit {}",
                spec.walltime_sec, self.max_walltime_sec
            )));
        }
        if spec.gpus > 0 {
            return Err(ComputeTargetError::InvalidRequest(
                "CloudGee target does not support GPU requests".to_owned(),
            ));
        }

        let mut env_vars = validate_extra_env(&spec.env)?;
        env_vars.insert("EOSTAGE_GEE_PROJECT".to_owned(), self.project_id.clone());

        let mut localities = Vec::new();
        let mut transfer_required = false;
        let mut asset_bindings = BTreeMap::new();
        for m in &spec.input_mounts {
            let loc = m.uri.data_gravity_locality(&ComputeTargetKind::CloudGee);
            if loc == DataLocality::RemoteFetchRequired {
                transfer_required = true;
            }
            localities.push(DataLocalityEntry {
                uri: m.uri.canonical_uri(),
                locality: loc,
            });
            match &m.uri {
                DataUri::Gee { .. } | DataUri::Stac { .. } | DataUri::S3 { .. } => {
                    asset_bindings.insert(m.alias.clone(), m.uri.canonical_uri());
                }
                other => {
                    return Err(ComputeTargetError::UnsupportedUriScheme(
                        other.scheme().to_owned(),
                    ));
                }
            }
        }
        let bindings_json = serde_json::to_string(&asset_bindings)
            .map_err(|e| ComputeTargetError::InvalidRequest(e.to_string()))?;
        env_vars.insert("EOSTAGE_CLOUD_ASSETS_JSON".to_owned(), bindings_json);

        let mut argv = vec![
            "gee-runner".to_owned(),
            "--project".to_owned(),
            self.project_id.clone(),
            "--script".to_owned(),
            spec.script_uri.canonical_uri(),
        ];
        argv.extend(spec.args.iter().cloned());

        Ok(ComputeExecutionPlan {
            job_id: spec.job_id.clone(),
            target_id: self.target_id.clone(),
            target_kind: ComputeTargetKind::CloudGee,
            argv,
            batch_script: None,
            env_vars,
            data_localities: localities,
            read_only_mount_checks: Vec::new(),
            warnings: Vec::new(),
            estimated_transfer_required: transfer_required,
        })
    }
}

// ---------------------------------------------------------------------------
// 5. ComputeTargetRegistry & Data-Gravity Routing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RegisteredComputeTarget {
    LocalHost(LocalHostTarget),
    RemoteSsh(RemoteSshTarget),
    SlurmHpc(SlurmTarget),
    CloudGee(CloudGeeTarget),
}

impl RegisteredComputeTarget {
    pub fn target_id(&self) -> &str {
        match self {
            Self::LocalHost(t) => &t.target_id,
            Self::RemoteSsh(t) => &t.target_id,
            Self::SlurmHpc(t) => &t.target_id,
            Self::CloudGee(t) => &t.target_id,
        }
    }

    pub fn validate(&self) -> Result<(), ComputeTargetError> {
        match self {
            Self::LocalHost(t) => t.validate(),
            Self::RemoteSsh(t) => t.validate(),
            Self::SlurmHpc(t) => t.validate(),
            Self::CloudGee(t) => t.validate(),
        }
    }

    pub fn capabilities(&self) -> ComputeTargetCapabilities {
        match self {
            Self::LocalHost(t) => t.capabilities(),
            Self::RemoteSsh(t) => t.capabilities(),
            Self::SlurmHpc(t) => t.capabilities(),
            Self::CloudGee(t) => t.capabilities(),
        }
    }

    pub fn plan_job(
        &self,
        spec: &ComputeJobSpec,
    ) -> Result<ComputeExecutionPlan, ComputeTargetError> {
        match self {
            Self::LocalHost(t) => t.plan_job(spec),
            Self::RemoteSsh(t) => t.plan_job(spec),
            Self::SlurmHpc(t) => t.plan_job(spec),
            Self::CloudGee(t) => t.plan_job(spec),
        }
    }

    fn satisfies_requirements(&self, req: &ComputeJobRequirements) -> bool {
        let caps = self.capabilities();
        if req.requires_gpu && !caps.supports_gpu {
            return false;
        }
        if req.require_network_isolation && !caps.supports_network_isolation {
            return false;
        }
        if req.require_read_only_mounts && !caps.supports_read_only_mounts {
            return false;
        }
        if req.estimated_walltime_sec > caps.max_walltime_sec {
            return false;
        }
        if let Self::SlurmHpc(slurm) = self {
            if req.min_cpus > slurm.max_cpus || req.min_memory_mb > slurm.max_memory_mb {
                return false;
            }
        }
        true
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetRecommendation {
    pub target_id: String,
    pub target_kind: ComputeTargetKind,
    pub score: i64,
    pub localities: Vec<DataLocalityEntry>,
    pub estimated_transfer_required: bool,
    pub rationale: String,
}

#[derive(Debug, Clone, Default)]
pub struct ComputeTargetRegistry {
    targets: BTreeMap<String, RegisteredComputeTarget>,
}

impl ComputeTargetRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, target: RegisteredComputeTarget) -> Result<(), ComputeTargetError> {
        target.validate()?;
        let id = target.target_id().to_owned();
        if self.targets.contains_key(&id) {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "compute target '{id}' is already registered"
            )));
        }
        self.targets.insert(id, target);
        Ok(())
    }

    pub fn unregister(&mut self, target_id: &str) -> bool {
        self.targets.remove(target_id).is_some()
    }

    pub fn get(&self, target_id: &str) -> Option<&RegisteredComputeTarget> {
        self.targets.get(target_id)
    }

    pub fn list_capabilities(&self) -> Vec<ComputeTargetCapabilities> {
        self.targets
            .values()
            .map(RegisteredComputeTarget::capabilities)
            .collect()
    }

    pub fn plan_job(
        &self,
        target_id: &str,
        spec: &ComputeJobSpec,
    ) -> Result<ComputeExecutionPlan, ComputeTargetError> {
        let target = self
            .targets
            .get(target_id)
            .ok_or_else(|| ComputeTargetError::TargetUnavailable(target_id.to_owned()))?;
        target.plan_job(spec)
    }

    /// Recommends the best registered compute target for a set of input URIs
    /// and job requirements, strictly respecting data gravity: never recommends
    /// pulling TB-scale remote archives to a local laptop when a co-located
    /// SSH/SLURM or cloud-native target satisfies the requirements.
    pub fn recommend_target(
        &self,
        uris: &[DataUri],
        requirements: &ComputeJobRequirements,
    ) -> Result<TargetRecommendation, ComputeTargetError> {
        if self.targets.is_empty() {
            return Err(ComputeTargetError::NoEligibleTarget(
                "no compute targets registered".to_owned(),
            ));
        }
        for uri in uris {
            uri.validate()
                .map_err(|e| ComputeTargetError::SecurityRejected(e.to_string()))?;
        }

        let eligible: Vec<&RegisteredComputeTarget> = self
            .targets
            .values()
            .filter(|t| t.satisfies_requirements(requirements))
            .collect();
        if eligible.is_empty() {
            return Err(ComputeTargetError::NoEligibleTarget(
                "no registered target satisfies GPU/walltime/isolation/resource requirements"
                    .to_owned(),
            ));
        }

        let is_large_dataset = requirements
            .estimated_data_bytes
            .is_some_and(|b| b >= LARGE_DATASET_GRAVITY_THRESHOLD_BYTES);

        let mut best: Option<TargetRecommendation> = None;

        for target in eligible {
            let caps = target.capabilities();
            let mut score: i64 = 0;
            let mut localities = Vec::with_capacity(uris.len());
            let mut colocated_count = 0usize;
            let mut remote_fetch_count = 0usize;

            for uri in uris {
                let loc =
                    uri.data_gravity_locality_for_endpoint(caps.kind, caps.endpoint_id.as_deref());
                match loc {
                    DataLocality::CoLocatedReadOnly => {
                        score += 120;
                        colocated_count += 1;
                    }
                    DataLocality::CloudNative => {
                        score += 110;
                        colocated_count += 1;
                    }
                    DataLocality::SameHostMount => {
                        score += 100;
                        colocated_count += 1;
                    }
                    DataLocality::RemoteFetchRequired => {
                        // Heavy penalty for moving large remote archives across hosts.
                        let penalty = if is_large_dataset { 1_000 } else { 150 };
                        score -= penalty;
                        remote_fetch_count += 1;
                    }
                }
                localities.push(DataLocalityEntry {
                    uri: uri.canonical_uri(),
                    locality: loc,
                });
            }

            // Tie-breaker: when no URIs are provided, prefer local host for low latency.
            if uris.is_empty() && caps.kind == ComputeTargetKind::LocalHost {
                score += 10;
            }
            // Extra penalty if attempting to pull large remote datasets onto a local laptop.
            if is_large_dataset
                && caps.kind == ComputeTargetKind::LocalHost
                && remote_fetch_count > 0
            {
                score -= 5_000;
            }

            let estimated_transfer_required = remote_fetch_count > 0;
            let rationale = if colocated_count > 0 && remote_fetch_count == 0 {
                format!(
                    "all {colocated_count} input URI(s) are co-located or cloud-native on '{}'",
                    caps.target_id
                )
            } else if uris.is_empty() {
                format!("selected '{}' based on capability match", caps.target_id)
            } else {
                format!(
                    "selected '{}' ({colocated_count} local/co-located, {remote_fetch_count} remote fetch)",
                    caps.target_id
                )
            };

            let candidate = TargetRecommendation {
                target_id: caps.target_id,
                target_kind: caps.kind,
                score,
                localities,
                estimated_transfer_required,
                rationale,
            };

            let replace = match &best {
                None => true,
                Some(current) => {
                    candidate.score > current.score
                        || (candidate.score == current.score
                            && candidate.target_id < current.target_id)
                }
            };
            if replace {
                best = Some(candidate);
            }
        }

        best.ok_or_else(|| {
            ComputeTargetError::NoEligibleTarget("unable to select a compute target".to_owned())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StubTarget;

    impl ComputeTarget for StubTarget {
        fn target_id(&self) -> &str {
            "stub-local"
        }

        fn capabilities(&self) -> ComputeCapabilities {
            ComputeCapabilities {
                target_id: "stub-local".to_owned(),
                kind: ComputeTargetKind::LocalHost,
                supports_gpu: false,
                supports_network_isolation: true,
                supported_uri_schemes: vec!["file".to_owned()],
            }
        }

        fn resolve_uri(&self, uri: &DataURI) -> Result<PathBuf, ComputeTargetError> {
            match uri {
                DataURI::File { path } => Ok(path.clone()),
                other => Err(ComputeTargetError::UnsupportedUriScheme(
                    other.scheme().to_owned(),
                )),
            }
        }

        fn execute(
            &self,
            req: &ComputeExecutionRequest,
            cancel_flag: &Arc<AtomicBool>,
        ) -> Result<ComputeExecutionResult, ComputeTargetError> {
            let cancelled = cancel_flag.load(std::sync::atomic::Ordering::Acquire);
            Ok(ComputeExecutionResult {
                run_id: req.run_id.clone(),
                target_id: self.target_id().to_owned(),
                exit_code: if cancelled { 130 } else { 0 },
                timed_out: false,
                cancelled,
                duration_ms: 12,
                stdout_dehydrated: "ok".to_owned(),
                stderr_dehydrated: String::new(),
                env_fingerprint: EnvFingerprint {
                    kind: "venv".to_owned(),
                    name: "py311".to_owned(),
                    python_version: "3.11.9".to_owned(),
                    key_packages: BTreeMap::from([("numpy".to_owned(), "2.0.0".to_owned())]),
                },
                produced_artifacts: vec![req.scratch_outputs_dir.clone()],
            })
        }
    }

    fn sample_local_target() -> LocalHostTarget {
        LocalHostTarget {
            target_id: "local-laptop".to_owned(),
            workspace_root: "/work/insar-ws".to_owned(),
            python_bin: "/opt/conda/bin/python3".to_owned(),
            max_concurrency: 2,
            supports_gpu: false,
            max_walltime_sec: 3_600,
        }
    }

    fn sample_ssh_target() -> RemoteSshTarget {
        RemoteSshTarget {
            target_id: "lab-gpu-01".to_owned(),
            host: "gpu01.geolab.example.edu".to_owned(),
            port: 2222,
            user: "researcher".to_owned(),
            allowed_hosts: vec!["gpu01.geolab.example.edu".to_owned()],
            allowed_ports: vec![22, 2222],
            allowed_remote_roots: vec![
                "/data/sar_archive".to_owned(),
                "/scratch/eostage".to_owned(),
            ],
            python_bin: "/opt/miniforge3/envs/insar/bin/python3".to_owned(),
            connect_timeout_sec: 15,
            known_hosts_file: Some("/etc/ssh/known_hosts".to_owned()),
            identity_file: None,
            max_concurrency: 4,
            supports_gpu: true,
            max_walltime_sec: 86_400,
        }
    }

    fn sample_slurm_target() -> SlurmTarget {
        SlurmTarget {
            target_id: "hpc-slurm".to_owned(),
            cluster_name: "earth-hpc".to_owned(),
            default_partition: "geo-gpu".to_owned(),
            allowed_partitions: vec!["geo-cpu".to_owned(), "geo-gpu".to_owned()],
            default_account: Some("insar_pi".to_owned()),
            allowed_accounts: vec!["insar_pi".to_owned()],
            default_qos: Some("normal".to_owned()),
            allowed_qos: vec!["normal".to_owned(), "priority".to_owned()],
            allowed_remote_roots: vec!["/gpfs/sar_archive".to_owned(), "/gpfs/scratch".to_owned()],
            python_bin: "/apps/conda/envs/mintpy/bin/python3".to_owned(),
            max_cpus: 64,
            max_memory_mb: 262_144,
            max_gpus: 4,
            max_walltime_sec: 172_800,
            max_concurrency: 32,
        }
    }

    fn sample_gee_target() -> CloudGeeTarget {
        CloudGeeTarget {
            target_id: "cloud-gee".to_owned(),
            project_id: "eo-research-proj".to_owned(),
            max_concurrency: 16,
            max_walltime_sec: 7_200,
        }
    }

    #[test]
    fn compute_target_trait_is_object_safe_and_roundtrips_json() {
        let target: Arc<dyn ComputeTarget> = Arc::new(StubTarget);
        assert_eq!(target.target_id(), "stub-local");
        assert_eq!(target.capabilities().kind, ComputeTargetKind::LocalHost);

        let req = ComputeExecutionRequest {
            run_id: "run_1".to_owned(),
            workspace_id: "workspace-default".to_owned(),
            script_path: DataURI::parse("file:///ws/scripts/calc.py").unwrap(),
            working_dir: DataURI::parse("file:///ws/scratch").unwrap(),
            read_only_mounts: vec![MountBinding {
                alias: "raw_s1".to_owned(),
                uri: DataURI::parse("file:///mnt/raw_s1").unwrap(),
                read_only: true,
            }],
            scratch_outputs_dir: DataURI::parse("file:///ws/scratch/outputs").unwrap(),
            env_profile: Some("geo".to_owned()),
            extra_args: vec!["--band".to_owned(), "1".to_owned()],
            extra_env: BTreeMap::new(),
            network_policy: NetworkPolicy::Deny,
            timeout_ms: 60_000,
            max_scratch_bytes: 1024 * 1024,
            max_scratch_files: 64,
        };
        let encoded_req = serde_json::to_string(&req).unwrap();
        let decoded_req: ComputeExecutionRequest = serde_json::from_str(&encoded_req).unwrap();
        assert_eq!(req, decoded_req);

        let cancel = Arc::new(AtomicBool::new(false));
        let result = target.execute(&decoded_req, &cancel).unwrap();
        assert_eq!(result.exit_code, 0);
        assert!(!result.cancelled);

        let encoded_res = serde_json::to_string(&result).unwrap();
        let decoded_res: ComputeExecutionResult = serde_json::from_str(&encoded_res).unwrap();
        assert_eq!(result, decoded_res);

        let remote_uri = DataURI::parse("gee://COPERNICUS/S2_SR").unwrap();
        assert_eq!(
            target.resolve_uri(&remote_uri),
            Err(ComputeTargetError::UnsupportedUriScheme("gee".to_owned()))
        );
    }

    #[test]
    fn data_uri_parses_all_seven_canonical_schemes_and_computes_locality() {
        let local = DataUri::parse("local:///data/insar/s1_stack").unwrap();
        assert_eq!(local.canonical_uri(), "local:///data/insar/s1_stack");
        assert_eq!(
            local.data_gravity_locality(&ComputeTargetKind::LocalHost),
            DataLocality::SameHostMount
        );
        assert_eq!(
            local.data_gravity_locality(&ComputeTargetKind::SlurmHpc),
            DataLocality::RemoteFetchRequired
        );

        let ssh =
            DataUri::parse("ssh://researcher@gpu01.geolab.example.edu:2222/data/sar").unwrap();
        assert_eq!(
            ssh.canonical_uri(),
            "ssh://researcher@gpu01.geolab.example.edu:2222/data/sar"
        );
        assert_eq!(
            ssh.data_gravity_locality(&ComputeTargetKind::RemoteSsh),
            DataLocality::CoLocatedReadOnly
        );
        assert_eq!(
            ssh.data_gravity_locality(&ComputeTargetKind::LocalHost),
            DataLocality::RemoteFetchRequired
        );

        let slurm = DataUri::parse("slurm://earth-hpc/gpfs/sar_archive/track042").unwrap();
        assert_eq!(
            slurm.canonical_uri(),
            "slurm://earth-hpc/gpfs/sar_archive/track042"
        );
        assert_eq!(
            slurm.data_gravity_locality(&ComputeTargetKind::SlurmHpc),
            DataLocality::CoLocatedReadOnly
        );

        let gee = DataUri::parse("gee://COPERNICUS/S2_SR_HARMONIZED").unwrap();
        assert_eq!(gee.canonical_uri(), "gee://COPERNICUS/S2_SR_HARMONIZED");
        assert_eq!(
            gee.data_gravity_locality(&ComputeTargetKind::CloudGee),
            DataLocality::CloudNative
        );

        let stac = DataUri::parse("stac://catalog.example.org/sentinel-2-l2a/S2A_36SYF").unwrap();
        assert_eq!(
            stac.canonical_uri(),
            "stac://catalog.example.org/sentinel-2-l2a/S2A_36SYF"
        );
        assert_eq!(
            stac.data_gravity_locality(&ComputeTargetKind::CloudGee),
            DataLocality::CloudNative
        );

        let s3 = DataUri::parse("s3://copernicus-dem-30m/tiles/n37e036.tif").unwrap();
        assert_eq!(
            s3.canonical_uri(),
            "s3://copernicus-dem-30m/tiles/n37e036.tif"
        );
        assert_eq!(
            s3.data_gravity_locality(&ComputeTargetKind::CloudGee),
            DataLocality::CloudNative
        );

        let digest = "a".repeat(64);
        let blob = DataUri::parse(&format!("blob:sha256:{}", digest.to_ascii_uppercase())).unwrap();
        assert_eq!(blob.canonical_uri(), format!("blob:sha256:{digest}"));
        assert_eq!(
            blob.data_gravity_locality(&ComputeTargetKind::LocalHost),
            DataLocality::CoLocatedReadOnly
        );
    }

    #[test]
    fn data_uri_rejects_security_violations() {
        // NUL and control characters
        assert_eq!(
            DataUri::parse("local:///data/a\0b"),
            Err(DataUriParseError::NullByte)
        );
        assert_eq!(
            DataUri::parse("local:///data/a\nb"),
            Err(DataUriParseError::ControlCharacter)
        );
        assert_eq!(
            DataUri::parse("local:///data/a\rb"),
            Err(DataUriParseError::ControlCharacter)
        );
        assert_eq!(
            DataUri::parse("local:///data/a%00b"),
            Err(DataUriParseError::NullByte)
        );

        // Path traversal (literal and percent-encoded)
        assert_eq!(
            DataUri::parse("local:///data/../etc/passwd"),
            Err(DataUriParseError::PathTraversal)
        );
        assert_eq!(
            DataUri::parse("ssh://hpc.example.edu/data/%2e%2e/secret"),
            Err(DataUriParseError::PathTraversal)
        );
        assert_eq!(
            DataUri::parse("slurm://earth-hpc/gpfs/..%2fsecret"),
            Err(DataUriParseError::PathTraversal)
        );

        // Shell metacharacters
        for bad in [
            "local:///data/a;id",
            "local:///data/a|cat",
            "local:///data/a&bg",
            "local:///data/`id`",
            "local:///data/$(id)",
            "ssh://hpc.example.edu/data/x;rm",
        ] {
            assert_eq!(
                DataUri::parse(bad),
                Err(DataUriParseError::ShellMetacharacter),
                "expected shell metachar rejection for {bad}"
            );
        }

        // Embedded credentials
        assert_eq!(
            DataUri::parse("ssh://alice:secret@hpc.example.edu/data/sar"),
            Err(DataUriParseError::EmbeddedCredentials)
        );
        assert_eq!(
            DataUri::parse("s3://user:pass@bucket/key"),
            Err(DataUriParseError::EmbeddedCredentials)
        );

        // Loopback and link-local hosts disallowed for remote targets
        for disallowed in [
            "ssh://127.0.0.1/data/x",
            "ssh://localhost/data/x",
            "ssh://[::1]/data/x",
            "ssh://169.254.1.2/data/x",
            "ssh://[fe80::1]/data/x",
            "stac://127.0.0.1/col/item",
            "slurm://localhost/gpfs/data",
        ] {
            assert!(
                matches!(
                    DataUri::parse(disallowed),
                    Err(DataUriParseError::DisallowedHost(_))
                ),
                "expected DisallowedHost for {disallowed}"
            );
        }

        // Invalid blob digest length/charset
        assert!(DataUri::parse("blob:sha256:abcd").is_err());
        assert!(DataUri::parse(&format!("blob:sha256:{}", "z".repeat(64))).is_err());
    }

    #[test]
    fn remote_ssh_target_builds_hardened_single_quoted_argv_without_sh_c() {
        let target = sample_ssh_target();
        let spec = ComputeJobSpec {
            job_id: "job-ssh-01".to_owned(),
            workspace_id: "ws-turkey".to_owned(),
            job_name: "s1_unw_check".to_owned(),
            script_uri: DataUri::parse(
                "ssh://researcher@gpu01.geolab.example.edu:2222/scratch/eostage/run.py",
            )
            .unwrap(),
            working_dir_uri: DataUri::parse(
                "ssh://researcher@gpu01.geolab.example.edu:2222/scratch/eostage/work",
            )
            .unwrap(),
            output_dir_uri: DataUri::parse(
                "ssh://researcher@gpu01.geolab.example.edu:2222/scratch/eostage/out",
            )
            .unwrap(),
            input_mounts: vec![DataMountSpec {
                alias: "raw_sar".to_owned(),
                uri: DataUri::parse(
                    "ssh://researcher@gpu01.geolab.example.edu:2222/data/sar_archive/track42",
                )
                .unwrap(),
                read_only: true,
            }],
            args: vec!["--label".to_owned(), "O'Brien $(whoami); id".to_owned()],
            env: BTreeMap::from([("BAND_IDX".to_owned(), "1".to_owned())]),
            env_profile: Some("insar".to_owned()),
            network_policy: NetworkPolicy::Deny,
            walltime_sec: 1_800,
            cpus: 4,
            memory_mb: 16_384,
            gpus: 1,
        };

        let plan = target.plan_job(&spec).expect("valid ssh plan");
        assert_eq!(plan.argv[0], "ssh");
        assert!(plan.argv.contains(&"BatchMode=yes".to_owned()));
        assert!(plan.argv.contains(&"StrictHostKeyChecking=yes".to_owned()));
        assert!(plan.argv.contains(&"ConnectTimeout=15".to_owned()));
        assert!(!plan.argv.iter().any(|a| a == "sh" || a == "-c"));
        let remote_cmd = plan.argv.last().unwrap();
        assert!(!remote_cmd.contains("sh -c"));
        // Single-quote escaping neutralizes embedded apostrophe and shell syntax.
        assert!(remote_cmd.contains("'O'\\''Brien $(whoami); id'"));
        assert!(remote_cmd.contains("test -r '/data/sar_archive/track42'"));
        assert!(!plan.estimated_transfer_required);

        // Rejects path outside allowed_remote_roots
        let mut outside = spec.clone();
        outside.script_uri =
            DataUri::parse("ssh://researcher@gpu01.geolab.example.edu:2222/etc/evil.py").unwrap();
        assert!(matches!(
            target.plan_job(&outside),
            Err(ComputeTargetError::AccessDenied(_))
        ));

        // Rejects blocked credential env vars
        let mut bad_env = spec;
        bad_env
            .env
            .insert("AWS_SECRET_ACCESS_KEY".to_owned(), "secret".to_owned());
        assert!(matches!(
            target.plan_job(&bad_env),
            Err(ComputeTargetError::SecurityRejected(_))
        ));
    }

    #[test]
    fn slurm_target_generates_deterministic_sbatch_and_blocks_directive_injection() {
        let target = sample_slurm_target();
        let spec = ComputeJobSpec {
            job_id: "job-slurm-01".to_owned(),
            workspace_id: "ws-nisar".to_owned(),
            job_name: "mintpy_sbas".to_owned(),
            script_uri: DataUri::parse("slurm://earth-hpc/gpfs/scratch/run_mintpy.py").unwrap(),
            working_dir_uri: DataUri::parse("slurm://earth-hpc/gpfs/scratch/work").unwrap(),
            output_dir_uri: DataUri::parse("slurm://earth-hpc/gpfs/scratch/out").unwrap(),
            input_mounts: vec![DataMountSpec {
                alias: "nisar_l2".to_owned(),
                uri: DataUri::parse("slurm://earth-hpc/gpfs/sar_archive/nisar_rslc").unwrap(),
                read_only: true,
            }],
            args: vec!["--coherence".to_owned(), "0.65".to_owned()],
            env: BTreeMap::new(),
            env_profile: Some("mintpy".to_owned()),
            network_policy: NetworkPolicy::Deny,
            walltime_sec: 7_265,
            cpus: 16,
            memory_mb: 65_536,
            gpus: 1,
        };

        let plan = target.plan_job(&spec).expect("valid slurm plan");
        assert_eq!(
            plan.argv,
            vec![
                "sbatch",
                "--parsable",
                "--",
                "/gpfs/scratch/work/job-slurm-01.sbatch"
            ]
        );
        let script = plan.batch_script.as_deref().unwrap();
        assert!(script.contains("#SBATCH --job-name=mintpy_sbas\n"));
        assert!(script.contains("#SBATCH --partition=geo-gpu\n"));
        assert!(script.contains("#SBATCH --account=insar_pi\n"));
        assert!(script.contains("#SBATCH --qos=normal\n"));
        assert!(script.contains("#SBATCH --cpus-per-task=16\n"));
        assert!(script.contains("#SBATCH --mem=65536M\n"));
        assert!(script.contains("#SBATCH --gres=gpu:1\n"));
        assert!(script.contains("#SBATCH --time=02:01:05\n"));
        assert!(script.contains("#SBATCH --export=NONE\n"));
        assert!(script.contains("test -r '/gpfs/sar_archive/nisar_rslc'"));
        assert!(script.contains("EOSTAGE_EXIT_CODE=$?"));
        assert!(script.contains("job-slurm-01.exit_status.json"));

        // Reject #SBATCH newline directive injection in job_name and partition overrides.
        let mut injected_name = spec.clone();
        injected_name.job_name = "ok\n#SBATCH --partition=root".to_owned();
        assert!(matches!(
            target.plan_job(&injected_name),
            Err(ComputeTargetError::SecurityRejected(_))
        ));

        let injected_override = SlurmJobOverrides {
            partition: Some("geo-gpu\n#SBATCH --nodelist=admin".to_owned()),
            account: None,
            qos: None,
        };
        assert!(matches!(
            target.plan_job_with_overrides(&spec, Some(&injected_override)),
            Err(ComputeTargetError::SecurityRejected(_))
        ));

        // Argv builders validate SLURM job IDs strictly.
        assert_eq!(
            SlurmTarget::build_squeue_argv("123456").unwrap(),
            vec![
                "squeue",
                "--noheader",
                "--jobs",
                "123456",
                "--format=%i|%T|%M|%R"
            ]
        );
        assert_eq!(
            SlurmTarget::build_scancel_argv("123456_4").unwrap(),
            vec!["scancel", "--", "123456_4"]
        );
        assert!(SlurmTarget::build_scancel_argv("123456;rm -rf /").is_err());
    }

    #[test]
    fn slurm_status_parsers_handle_squeue_and_sacct_outputs() {
        let squeue_out = "\
1048576|PENDING|0:00|Resources
1048577|RUNNING|12:34|None
1048578|COMPLETING|01:05:10|None
";
        let sq = parse_squeue_output(squeue_out);
        assert_eq!(sq.len(), 3);
        assert_eq!(sq[0].state, ComputeJobState::Queued);
        assert_eq!(sq[0].reason.as_deref(), Some("Resources"));
        assert_eq!(sq[1].state, ComputeJobState::Running);
        assert_eq!(sq[2].state, ComputeJobState::Running);

        let sacct_out = "\
1048576|COMPLETED|0:0|00:45:12
1048576.batch|COMPLETED|0:0|00:45:12
1048577|OUT_OF_MEMORY|0:9|00:10:02
1048578|TIMEOUT|0:15|02:00:00
1048579|CANCELLED by 1000|0:0|00:03:00
";
        let sa = parse_sacct_output(sacct_out);
        assert_eq!(sa.len(), 4);
        assert_eq!(sa[0].slurm_job_id, "1048576");
        assert_eq!(sa[0].state, ComputeJobState::Succeeded);
        assert_eq!(sa[0].exit_code, Some(0));
        assert_eq!(sa[1].state, ComputeJobState::Failed);
        assert_eq!(sa[1].signal, Some(9));
        assert_eq!(sa[2].state, ComputeJobState::TimedOut);
        assert_eq!(sa[3].state, ComputeJobState::Cancelled);
    }

    #[test]
    fn registry_respects_tb_scale_data_gravity_routing() {
        let mut reg = ComputeTargetRegistry::new();
        reg.register(RegisteredComputeTarget::LocalHost(sample_local_target()))
            .unwrap();
        reg.register(RegisteredComputeTarget::RemoteSsh(sample_ssh_target()))
            .unwrap();
        reg.register(RegisteredComputeTarget::SlurmHpc(sample_slurm_target()))
            .unwrap();
        reg.register(RegisteredComputeTarget::CloudGee(sample_gee_target()))
            .unwrap();

        // 2 TB SLURM archive must route to SlurmHpc, NEVER LocalHost.
        let slurm_uris = vec![
            DataUri::parse("slurm://earth-hpc/gpfs/sar_archive/s1_2015_2026").unwrap(),
            DataUri::parse("slurm://earth-hpc/gpfs/sar_archive/dem_glo30").unwrap(),
        ];
        let tb_req = ComputeJobRequirements {
            requires_gpu: false,
            min_cpus: 8,
            min_memory_mb: 32_768,
            estimated_walltime_sec: 1_800,
            require_network_isolation: false,
            require_read_only_mounts: true,
            estimated_data_bytes: Some(2 * 1024 * 1024 * 1024 * 1024), // 2 TiB
        };
        let rec_slurm = reg.recommend_target(&slurm_uris, &tb_req).unwrap();
        assert_eq!(rec_slurm.target_id, "hpc-slurm");
        assert_eq!(rec_slurm.target_kind, ComputeTargetKind::SlurmHpc);
        assert!(!rec_slurm.estimated_transfer_required);

        // 500 GiB SSH archive on gpu01 must route to lab-gpu-01, NEVER LocalHost.
        let ssh_uris = vec![DataUri::parse(
            "ssh://researcher@gpu01.geolab.example.edu:2222/data/sar_archive/t42",
        )
        .unwrap()];
        let rec_ssh = reg
            .recommend_target(
                &ssh_uris,
                &ComputeJobRequirements {
                    requires_gpu: true,
                    estimated_walltime_sec: 3_600,
                    estimated_data_bytes: Some(500 * 1024 * 1024 * 1024),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(rec_ssh.target_id, "lab-gpu-01");
        assert_eq!(rec_ssh.target_kind, ComputeTargetKind::RemoteSsh);
        assert!(!rec_ssh.estimated_transfer_required);

        // GEE + STAC inputs route to CloudGee.
        let cloud_uris = vec![
            DataUri::parse("gee://COPERNICUS/S2_SR_HARMONIZED").unwrap(),
            DataUri::parse("stac://catalog.example.org/sentinel-2-l2a").unwrap(),
        ];
        let rec_gee = reg
            .recommend_target(&cloud_uris, &ComputeJobRequirements::default())
            .unwrap();
        assert_eq!(rec_gee.target_id, "cloud-gee");
        assert_eq!(rec_gee.target_kind, ComputeTargetKind::CloudGee);
        assert!(!rec_gee.estimated_transfer_required);

        // Local inputs route to LocalHost.
        let local_uris = vec![DataUri::parse("local:///work/insar-ws/raw/scene.tif").unwrap()];
        let rec_local = reg
            .recommend_target(&local_uris, &ComputeJobRequirements::default())
            .unwrap();
        assert_eq!(rec_local.target_id, "local-laptop");
        assert_eq!(rec_local.target_kind, ComputeTargetKind::LocalHost);
        assert!(!rec_local.estimated_transfer_required);
    }
}
