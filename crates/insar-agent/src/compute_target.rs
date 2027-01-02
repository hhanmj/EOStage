//! Control Plane execution target protocol (`ComputeTarget`), canonical
//! `DataUri` data-gravity router, and pluggable target planners
//! (`LocalHost`, `LocalWsl2`, `RemoteSsh`, `SlurmHpc`, `CloudGee`).
//!
//! Defines both the synchronous execution boundary (`ComputeTarget`) used by
//! local compute backends and the Phase 3 dry-run planning, security
//! validation, command/script generation, status parsing, and data-gravity
//! routing layer for hybrid local, SSH, SLURM HPC, and cloud GEE targets.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;
use std::sync::{atomic::AtomicBool, Arc};

use serde::{de, Deserialize, Deserializer, Serialize};
use thiserror::Error;

use crate::data_uri::{DataURI, DataUriError};
use crate::geo_compute::is_blocked_env_key;
use crate::wsl2_target::{
    build_bwrap_sandbox_argv, is_valid_drvfs_subpath, paths_overlap, validate_bwrap_zone_r_source,
    validate_ext4_dir_path, validate_wsl2_distro_name, BwrapSandboxSpec, BwrapZoneRMount,
    Wsl2PathTranslator, DEFAULT_WSL2_CONDA_ENV_DIR, DEFAULT_WSL2_DISTRO_NAME,
    DEFAULT_WSL2_TARGET_ID, DEFAULT_WSL2_USER, DEFAULT_WSL2_WORK_ROOT_POSIX,
};

const MAX_DATA_URI_BYTES: usize = 4096;
const MAX_IDENTIFIER_LEN: usize = 64;
const MAX_SSH_CONNECT_TIMEOUT_SEC: u32 = 120;
const MAX_SLURM_WALLTIME_SEC: u64 = 365 * 86_400;
const MAX_JOB_ARGS: usize = 64;
const MAX_JOB_ARG_BYTES: usize = 4096;
const MAX_JOB_ENV_ENTRIES: usize = 64;
const MAX_JOB_ENV_VALUE_BYTES: usize = 8192;
const MAX_JOB_INPUT_MOUNTS: usize = 32;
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
    LocalWsl2,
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
            RawPhase3DataUri::Gee { asset_id } => Self::Gee {
                asset_id: asset_id.trim_matches('/').to_owned(),
            },
            RawPhase3DataUri::Stac {
                catalog,
                collection,
                item,
            } => Self::Stac {
                catalog,
                collection,
                item,
            },
            RawPhase3DataUri::S3 { bucket, key } => Self::S3 {
                bucket,
                key: key.trim_start_matches('/').to_owned(),
            },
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

pub(crate) fn contains_shell_metachar(s: &str) -> bool {
    s.bytes()
        .any(|b| matches!(b, b';' | b'|' | b'&' | b'`' | b'$' | b'\n' | b'\r'))
}

fn reject_unsafe_raw_chars(raw: &str) -> Result<(), DataUriParseError> {
    if raw.contains('\0') {
        return Err(DataUriParseError::NullByte);
    }
    if raw
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(DataUriParseError::ControlCharacter);
    }
    if contains_shell_metachar(raw) {
        return Err(DataUriParseError::ShellMetacharacter);
    }
    // Check percent-encoded NUL, control chars, shell metachars, and path separators first
    // so specific security error variants remain deterministic before rejecting generic '%'.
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
    if raw.contains('%') {
        let lower = raw.to_ascii_lowercase();
        if lower.contains("%2e%2e") || lower.contains(".%2e") || lower.contains("%2e.") {
            return Err(DataUriParseError::PathTraversal);
        }
        return Err(DataUriParseError::InvalidFormat(
            "percent-encoding is not permitted in DataUri".to_owned(),
        ));
    }
    if raw.contains('?') || raw.contains('#') {
        return Err(DataUriParseError::InvalidFormat(
            "query '?' and fragment '#' are not permitted in DataUri".to_owned(),
        ));
    }
    Ok(())
}

fn reject_path_traversal(path: &str) -> Result<(), DataUriParseError> {
    reject_unsafe_raw_chars(path)?;
    for seg in path.split(['/', '\\']) {
        if seg == ".." {
            return Err(DataUriParseError::PathTraversal);
        }
    }
    Ok(())
}

fn is_disallowed_ipv4(v4: Ipv4Addr, disallow_private: bool) -> bool {
    let octets = v4.octets();
    let is_cgnat = octets[0] == 100 && (octets[1] & 0xc0) == 64;
    let is_reserved_high = octets[0] >= 240;
    v4.is_loopback()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_multicast()
        || v4.is_documentation()
        || is_reserved_high
        || (disallow_private && (v4.is_private() || is_cgnat))
}

pub(crate) fn is_disallowed_remote_host(host: &str, disallow_private: bool) -> bool {
    let trimmed = host.trim();
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    let canonical = unbracketed.trim_end_matches('.');
    let lower = canonical.to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower == "0.0.0.0"
        || lower == "::"
        || lower == "::1"
    {
        return true;
    }
    if let Ok(ip) = canonical.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => is_disallowed_ipv4(v4, disallow_private),
            IpAddr::V6(v6) => {
                let segs = v6.segments();
                let is_link_local = (segs[0] & 0xffc0) == 0xfe80;
                let is_v4_mapped_blocked = v6
                    .to_ipv4_mapped()
                    .is_some_and(|v4| is_disallowed_ipv4(v4, disallow_private));
                // Block deprecated IPv4-compatible IPv6 (::w.x.y.z) and NAT64 (64:ff9b::/96).
                let is_v4_compatible =
                    segs[0..6] == [0, 0, 0, 0, 0, 0] && !(segs[6] == 0 && segs[7] <= 1);
                let is_nat64 = segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2..6] == [0, 0, 0, 0];
                let is_ula = disallow_private && (segs[0] & 0xfe00) == 0xfc00;
                v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_multicast()
                    || is_link_local
                    || is_v4_mapped_blocked
                    || is_v4_compatible
                    || is_nat64
                    || is_ula
            }
        };
    }
    // Catch shorthand IPv6 link-local notation with zone id (e.g. fe80::1%eth0).
    lower.starts_with("fe80:")
}

/// Validates an RFC 1123 hostname, canonical dotted-quad IPv4 literal, or
/// bracketed IPv6 literal. Rejects trailing dots and non-canonical numeric IPv4
/// forms (decimal, octal, hex, or 2-3 part shorthand).
pub(crate) fn is_valid_hostname(host: &str) -> bool {
    if host.is_empty()
        || host.len() > 253
        || host.starts_with('-')
        || host.ends_with('-')
        || host.starts_with('.')
        || host.ends_with('.')
    {
        return false;
    }
    if host.starts_with('[') || host.ends_with(']') {
        let Some(inner) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
            return false;
        };
        return inner.parse::<Ipv6Addr>().is_ok();
    }
    if host.parse::<Ipv4Addr>().is_ok() {
        return true;
    }
    let mut last_label = "";
    for label in host.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return false;
        }
        last_label = label;
    }
    // Valid DNS TLDs and canonical non-IP hostnames never end with a digit-led label;
    // this rejects non-canonical numeric IPv4 literals (decimal, octal, hex, 127.1, etc.).
    last_label
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic())
}

pub(crate) fn is_valid_ssh_username(user: &str) -> bool {
    !user.is_empty()
        && user.len() <= MAX_IDENTIFIER_LEN
        && !user.starts_with('-')
        && user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(crate) fn is_valid_strict_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_IDENTIFIER_LEN
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(crate) fn validate_abs_posix_path(path: &str, label: &str) -> Result<(), DataUriParseError> {
    reject_path_traversal(path)?;
    if path.is_empty() || !path.starts_with('/') {
        return Err(DataUriParseError::InvalidFormat(format!(
            "{label} must be an absolute POSIX path starting with '/'"
        )));
    }
    if path == "/" || path.contains("//") {
        return Err(DataUriParseError::InvalidFormat(format!(
            "{label} must not be root '/' or contain '//'"
        )));
    }
    if path.contains('\\') {
        return Err(DataUriParseError::InvalidFormat(format!(
            "{label} must not contain backslashes"
        )));
    }
    if !path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'))
    {
        return Err(DataUriParseError::InvalidFormat(format!(
            "{label} contains characters outside [A-Za-z0-9._/-]"
        )));
    }
    for seg in path[1..].split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.starts_with('-') {
            return Err(DataUriParseError::InvalidFormat(format!(
                "{label} contains invalid path segment '{seg}'"
            )));
        }
    }
    Ok(())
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
                if host.contains('@')
                    || (host.contains(':') && !(host.starts_with('[') && host.ends_with(']')))
                {
                    return Err(DataUriParseError::EmbeddedCredentials);
                }
                if !is_valid_hostname(host) {
                    return Err(DataUriParseError::InvalidFormat(
                        "invalid ssh host".to_owned(),
                    ));
                }
                if is_disallowed_remote_host(host, false) {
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
                if is_disallowed_remote_host(cluster, false) {
                    return Err(DataUriParseError::DisallowedHost(cluster.clone()));
                }
                validate_abs_posix_path(path, "slurm remote path")
            }
            Self::Gee { asset_id } => {
                reject_unsafe_raw_chars(asset_id)?;
                if asset_id.contains('@') {
                    return Err(DataUriParseError::EmbeddedCredentials);
                }
                if asset_id.is_empty()
                    || asset_id.starts_with('/')
                    || asset_id.ends_with('/')
                    || asset_id.contains("//")
                    || asset_id.contains(char::is_whitespace)
                    || asset_id.contains('\\')
                {
                    return Err(DataUriParseError::InvalidFormat(
                        "invalid gee asset_id".to_owned(),
                    ));
                }
                reject_path_traversal(asset_id)
            }
            Self::Stac {
                catalog,
                collection,
                item,
            } => {
                reject_unsafe_raw_chars(catalog)?;
                reject_unsafe_raw_chars(collection)?;
                if catalog.contains('@')
                    || (catalog.contains(':')
                        && !(catalog.starts_with('[') && catalog.ends_with(']')))
                {
                    return Err(DataUriParseError::EmbeddedCredentials);
                }
                if !is_valid_hostname(catalog) {
                    return Err(DataUriParseError::InvalidFormat(
                        "invalid stac catalog host".to_owned(),
                    ));
                }
                if is_disallowed_remote_host(catalog, true) {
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
                if key.is_empty()
                    || key.starts_with('/')
                    || key.contains("//")
                    || key.contains('\\')
                {
                    return Err(DataUriParseError::InvalidFormat(
                        "s3 key must be non-empty, normalized, and use '/' separators".to_owned(),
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

    /// Returns `true` for remote/cloud archive schemes that carry TB-scale
    /// data-gravity weight, as opposed to small stageable local/blob inputs.
    pub fn is_archive_gravity_scheme(&self) -> bool {
        matches!(
            self,
            Self::Slurm { .. }
                | Self::Ssh { .. }
                | Self::S3 { .. }
                | Self::Gee { .. }
                | Self::Stac { .. }
        )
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
            (Self::Local { .. } | Self::Blob { .. }, ComputeTargetKind::LocalWsl2) => {
                DataLocality::CoLocatedReadOnly
            }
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

impl TryFrom<&DataURI> for DataUri {
    type Error = DataUriParseError;

    fn try_from(uri: &DataURI) -> Result<Self, Self::Error> {
        let converted = match uri {
            DataURI::File { path } => {
                let path_str = path.to_str().ok_or_else(|| {
                    DataUriParseError::InvalidFormat("file path is not valid UTF-8".to_owned())
                })?;
                Self::Local {
                    path: path_str.to_owned(),
                }
            }
            DataURI::S3 {
                bucket,
                key,
                region,
                endpoint,
            } => {
                if endpoint.is_some() || region.is_some() {
                    return Err(DataUriParseError::InvalidFormat(
                        "cannot convert DataURI::S3 with custom endpoint or region without losing storage identity".to_owned(),
                    ));
                }
                Self::S3 {
                    bucket: bucket.clone(),
                    key: key.trim_start_matches('/').to_owned(),
                }
            }
            DataURI::Ssh {
                host,
                port,
                user,
                remote_path,
            } => Self::Ssh {
                host: host.clone(),
                port: *port,
                user: user.clone(),
                path: remote_path.clone(),
            },
            DataURI::Gee { asset_id } => Self::Gee {
                asset_id: asset_id.trim_matches('/').to_owned(),
            },
            DataURI::Https { .. } => {
                return Err(DataUriParseError::UnsupportedScheme("https".to_owned()));
            }
        };
        converted.validate()?;
        Ok(converted)
    }
}

impl TryFrom<&DataUri> for DataURI {
    type Error = DataUriError;

    fn try_from(uri: &DataUri) -> Result<Self, Self::Error> {
        uri.validate().map_err(|_| DataUriError::Invalid {
            scheme: uri.scheme(),
            reason: "failed Phase 3 DataUri validation",
        })?;
        let converted = match uri {
            DataUri::Local { path } => Self::File {
                path: PathBuf::from(path),
            },
            DataUri::S3 { bucket, key } => Self::S3 {
                bucket: bucket.clone(),
                key: key.clone(),
                endpoint: None,
                region: None,
            },
            DataUri::Ssh {
                host,
                port,
                user,
                path,
            } => Self::Ssh {
                host: host.clone(),
                port: *port,
                user: user.clone(),
                remote_path: path.clone(),
            },
            DataUri::Gee { asset_id } => Self::Gee {
                asset_id: asset_id.clone(),
            },
            DataUri::Slurm { .. } | DataUri::Stac { .. } | DataUri::Blob { .. } => {
                return Err(DataUriError::UnsupportedScheme(uri.scheme().to_owned()));
            }
        };
        converted.validate()?;
        Ok(converted)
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
    if catalog.contains('@')
        || (catalog.contains(':') && !(catalog.starts_with('[') && catalog.ends_with(']')))
    {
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

pub(crate) fn is_blocked_runtime_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "PATH"
            | "HOME"
            | "USER"
            | "LOGNAME"
            | "SHELL"
            | "TMPDIR"
            | "TMP"
            | "TEMP"
            | "IFS"
            | "CDPATH"
            | "ENV"
            | "SHELLOPTS"
            | "PROMPT_COMMAND"
            | "ZDOTDIR"
    ) || [
        "BASH",
        "GLIBC_",
        "SLURM_",
        "SBATCH_",
        "SQUEUE_",
        "SACCT_",
        "SRUN_",
        "SSH_",
        "GIT_",
        "SSL_",
        "CURL_",
        "REQUESTS_",
        "CPL_",
        "GDAL_",
        "PROJ_",
    ]
    .iter()
    .any(|prefix| upper.starts_with(prefix))
}

fn validate_extra_env(
    env: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, ComputeTargetError> {
    if env.len() > MAX_JOB_ENV_ENTRIES {
        return Err(ComputeTargetError::InvalidRequest(format!(
            "env entry count {} exceeds maximum {MAX_JOB_ENV_ENTRIES}",
            env.len()
        )));
    }
    let mut out = BTreeMap::new();
    for (k, v) in env {
        if k.is_empty() {
            return Err(ComputeTargetError::SecurityRejected(
                "environment variable key must not be empty".to_owned(),
            ));
        }
        if is_blocked_env_key(k) || is_blocked_runtime_env_key(k) {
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
        if v.len() > MAX_JOB_ENV_VALUE_BYTES {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "environment variable '{k}' exceeds {MAX_JOB_ENV_VALUE_BYTES} bytes"
            )));
        }
        if v.contains('\0')
            || v.chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        {
            return Err(ComputeTargetError::SecurityRejected(format!(
                "environment variable '{k}' contains control characters"
            )));
        }
        out.insert(k.clone(), v.clone());
    }
    Ok(out)
}

fn validate_job_args(args: &[String]) -> Result<(), ComputeTargetError> {
    if args.len() > MAX_JOB_ARGS {
        return Err(ComputeTargetError::InvalidRequest(format!(
            "job argument count {} exceeds maximum {MAX_JOB_ARGS}",
            args.len()
        )));
    }
    for arg in args {
        if arg.len() > MAX_JOB_ARG_BYTES {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "job argument length exceeds maximum {MAX_JOB_ARG_BYTES} bytes"
            )));
        }
        if arg.contains('\0')
            || arg
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        {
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cpus: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_memory_mb: Option<u64>,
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
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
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
    if spec.memory_mb == 0 {
        return Err(ComputeTargetError::InvalidRequest(
            "memory_mb must be greater than zero".to_owned(),
        ));
    }
    validate_job_args(&spec.args)?;
    let _ = validate_extra_env(&spec.env)?;
    if spec.input_mounts.len() > MAX_JOB_INPUT_MOUNTS {
        return Err(ComputeTargetError::InvalidRequest(format!(
            "input_mounts count {} exceeds maximum {MAX_JOB_INPUT_MOUNTS}",
            spec.input_mounts.len()
        )));
    }
    let mut seen_aliases = BTreeSet::new();
    for m in &spec.input_mounts {
        validate_mount_alias(&m.alias)?;
        if !seen_aliases.insert(m.alias.as_str()) {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "duplicate input mount alias '{}'",
                m.alias
            )));
        }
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
#[serde(deny_unknown_fields)]
pub struct LocalHostTarget {
    pub target_id: String,
    pub workspace_root: String,
    pub python_bin: String,
    pub max_concurrency: u32,
    pub supports_gpu: bool,
    pub max_walltime_sec: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cpus: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_memory_mb: Option<u64>,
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
        if self.max_cpus == Some(0) || self.max_memory_mb == Some(0) {
            return Err(ComputeTargetError::InvalidRequest(
                "max_cpus and max_memory_mb must be > 0 when set".to_owned(),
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
            max_cpus: self.max_cpus,
            max_memory_mb: self.max_memory_mb,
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
        if let Some(limit) = self.max_cpus {
            if spec.cpus > limit {
                return Err(ComputeTargetError::InvalidRequest(format!(
                    "requested cpus {} exceeds local target limit {limit}",
                    spec.cpus
                )));
            }
        }
        if let Some(limit) = self.max_memory_mb {
            if spec.memory_mb > limit {
                return Err(ComputeTargetError::InvalidRequest(format!(
                    "requested memory_mb {} exceeds local target limit {limit}",
                    spec.memory_mb
                )));
            }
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
            working_dir: Some(work_dir.clone()),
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
// 1b. LocalWsl2Target Planner (Dockerless Windows ISCE3 / Linux Sandbox)
// ---------------------------------------------------------------------------

fn default_wsl2_target_id() -> String {
    DEFAULT_WSL2_TARGET_ID.to_owned()
}

fn default_wsl2_distro_name() -> String {
    DEFAULT_WSL2_DISTRO_NAME.to_owned()
}

fn default_wsl2_work_root_posix() -> String {
    DEFAULT_WSL2_WORK_ROOT_POSIX.to_owned()
}

fn default_wsl2_conda_env_dir() -> String {
    DEFAULT_WSL2_CONDA_ENV_DIR.to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalWsl2Target {
    #[serde(default = "default_wsl2_target_id")]
    pub id: String,
    #[serde(default = "default_wsl2_distro_name")]
    pub distro_name: String,
    pub install_dir_win: PathBuf,
    #[serde(default = "default_wsl2_work_root_posix")]
    pub work_root_posix: String,
    #[serde(default = "default_wsl2_conda_env_dir")]
    pub conda_env_dir: String,
    #[serde(default)]
    pub gpu_enabled: bool,
    #[serde(default)]
    pub network_policy: NetworkPolicy,
}

impl LocalWsl2Target {
    pub const DEFAULT_MAX_CONCURRENCY: u32 = 2;
    pub const DEFAULT_MAX_WALLTIME_SEC: u64 = 86_400;
    pub const DEFAULT_MAX_CPUS: u32 = 16;
    pub const DEFAULT_MAX_MEMORY_MB: u64 = 32_768;

    pub fn validate(&self) -> Result<(), ComputeTargetError> {
        if self.id.is_empty()
            || self.id.len() > MAX_IDENTIFIER_LEN
            || self.id.starts_with('-')
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':'))
        {
            return Err(ComputeTargetError::InvalidRequest(
                "local_wsl2 id must be 1..=64 safe ASCII characters".to_owned(),
            ));
        }
        validate_wsl2_distro_name(&self.distro_name)
            .map_err(|e| ComputeTargetError::SecurityRejected(e.to_string()))?;

        let install_str = self.install_dir_win.to_str().ok_or_else(|| {
            ComputeTargetError::SecurityRejected("install_dir_win must be valid UTF-8".to_owned())
        })?;
        let drvfs = Wsl2PathTranslator::windows_to_drvfs(install_str)
            .map_err(|e| ComputeTargetError::SecurityRejected(e.to_string()))?;
        if !is_valid_drvfs_subpath(&drvfs) {
            return Err(ComputeTargetError::SecurityRejected(
                "install_dir_win must be a concrete subdirectory beneath a Windows drive root"
                    .to_owned(),
            ));
        }

        validate_ext4_dir_path(&self.work_root_posix, "work_root_posix")
            .map_err(|e| ComputeTargetError::SecurityRejected(e.to_string()))?;
        validate_ext4_dir_path(&self.conda_env_dir, "conda_env_dir")
            .map_err(|e| ComputeTargetError::SecurityRejected(e.to_string()))?;
        if paths_overlap(&self.work_root_posix, &self.conda_env_dir) {
            return Err(ComputeTargetError::SecurityRejected(
                "work_root_posix and conda_env_dir must be disjoint directories".to_owned(),
            ));
        }
        if self.network_policy != NetworkPolicy::Deny {
            return Err(ComputeTargetError::SecurityRejected(
                "LocalWsl2Target requires NetworkPolicy::Deny (--unshare-net); loopback-only network namespace isolation (AllowLocalhost) is not yet supported".to_owned(),
            ));
        }

        Ok(())
    }

    pub fn capabilities(&self) -> ComputeTargetCapabilities {
        ComputeTargetCapabilities {
            target_id: self.id.clone(),
            kind: ComputeTargetKind::LocalWsl2,
            max_concurrency: Self::DEFAULT_MAX_CONCURRENCY,
            supports_read_only_mounts: true,
            supports_gpu: self.gpu_enabled,
            supports_network_isolation: true,
            max_walltime_sec: Self::DEFAULT_MAX_WALLTIME_SEC,
            max_cpus: Some(Self::DEFAULT_MAX_CPUS),
            max_memory_mb: Some(Self::DEFAULT_MAX_MEMORY_MB),
            supported_uri_schemes: vec!["local".to_owned(), "blob".to_owned()],
            endpoint_id: Some(self.distro_name.clone()),
        }
    }

    pub fn plan_job(
        &self,
        spec: &ComputeJobSpec,
    ) -> Result<ComputeExecutionPlan, ComputeTargetError> {
        self.validate()?;
        validate_common_job_spec(spec)?;

        if spec.walltime_sec > Self::DEFAULT_MAX_WALLTIME_SEC {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "walltime_sec {} exceeds LocalWsl2 limit {}",
                spec.walltime_sec,
                Self::DEFAULT_MAX_WALLTIME_SEC
            )));
        }
        if spec.cpus > Self::DEFAULT_MAX_CPUS {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "requested cpus {} exceeds LocalWsl2 limit {}",
                spec.cpus,
                Self::DEFAULT_MAX_CPUS
            )));
        }
        if spec.memory_mb > Self::DEFAULT_MAX_MEMORY_MB {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "requested memory_mb {} exceeds LocalWsl2 limit {}",
                spec.memory_mb,
                Self::DEFAULT_MAX_MEMORY_MB
            )));
        }
        if spec.gpus > 0 && !self.gpu_enabled {
            return Err(ComputeTargetError::InvalidRequest(
                "LocalWsl2 target does not have GPU passthrough enabled".to_owned(),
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
        let work_roots = std::slice::from_ref(&self.work_root_posix);
        if !posix_path_under_allowed_roots(script_path, work_roots)
            || !posix_path_under_allowed_roots(work_dir, work_roots)
            || !posix_path_under_allowed_roots(out_dir, work_roots)
        {
            return Err(ComputeTargetError::AccessDenied(
                "script, working_dir, and output_dir must reside within LocalWsl2 work_root_posix"
                    .to_owned(),
            ));
        }

        let norm_root = self.work_root_posix.trim_end_matches('/');
        let map_to_zone_w = |p: &str| -> String {
            let rel = p
                .strip_prefix(norm_root)
                .unwrap_or("")
                .trim_start_matches('/');
            if rel.is_empty() {
                "/zone_w".to_owned()
            } else {
                format!("/zone_w/{rel}")
            }
        };
        let work_subdir_rel = work_dir
            .strip_prefix(norm_root)
            .unwrap_or("")
            .trim_start_matches('/')
            .to_owned();
        let sandbox_script = map_to_zone_w(script_path);
        let sandbox_work = map_to_zone_w(work_dir);
        let sandbox_out = map_to_zone_w(out_dir);

        let user_env = validate_extra_env(&spec.env)?;
        let mut mounts_map = BTreeMap::new();
        let mut localities = Vec::new();
        let mut ro_checks = Vec::new();
        let mut zone_r_mounts = Vec::new();
        let mut transfer_required = false;

        for m in &spec.input_mounts {
            let loc = match &m.uri {
                DataUri::Local { path }
                    if is_valid_drvfs_subpath(path)
                        || posix_path_under_allowed_roots(path, work_roots) =>
                {
                    DataLocality::CoLocatedReadOnly
                }
                DataUri::Blob { .. } => DataLocality::CoLocatedReadOnly,
                _ => DataLocality::RemoteFetchRequired,
            };
            if loc == DataLocality::RemoteFetchRequired {
                transfer_required = true;
            }
            localities.push(DataLocalityEntry {
                uri: m.uri.canonical_uri(),
                locality: loc,
            });
            match &m.uri {
                DataUri::Local { path } => {
                    if !m.read_only {
                        return Err(ComputeTargetError::SecurityRejected(format!(
                            "LocalWsl2 input mount '{path}' must be read_only=true to enforce Zone-R immutability"
                        )));
                    }
                    if paths_overlap(path, &self.work_root_posix) {
                        return Err(ComputeTargetError::SecurityRejected(format!(
                            "LocalWsl2 Zone-R input mount '{path}' must not overlap writable work_root_posix '{}'",
                            self.work_root_posix
                        )));
                    }
                    if paths_overlap(path, &self.conda_env_dir) {
                        return Err(ComputeTargetError::SecurityRejected(format!(
                            "LocalWsl2 Zone-R input mount '{path}' must not overlap conda_env_dir '{}'",
                            self.conda_env_dir
                        )));
                    }
                    validate_bwrap_zone_r_source(path)
                        .map_err(|e| ComputeTargetError::SecurityRejected(e.to_string()))?;
                    zone_r_mounts.push(BwrapZoneRMount {
                        mount_id: m.alias.clone(),
                        host_wsl_path: path.clone(),
                    });
                    ro_checks.push(format!(
                        "bwrap_ro_bind:{}={}->/zone_r/{}",
                        m.alias, path, m.alias
                    ));
                    mounts_map.insert(m.alias.clone(), format!("/zone_r/{}", m.alias));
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

        if spec.network_policy != NetworkPolicy::Deny {
            return Err(ComputeTargetError::SecurityRejected(
                "LocalWsl2Target requires NetworkPolicy::Deny (--unshare-net); loopback-only network namespace isolation (AllowLocalhost) is not yet supported".to_owned(),
            ));
        }

        let python_bin = format!("{}/bin/python3", self.conda_env_dir.trim_end_matches('/'));
        let mut command_argv = vec![python_bin, "-I".to_owned(), "-s".to_owned(), sandbox_script];
        command_argv.extend(spec.args.iter().cloned());

        let bwrap_argv = build_bwrap_sandbox_argv(&BwrapSandboxSpec {
            zone_r_mounts,
            zone_w_ext4_path: self.work_root_posix.clone(),
            conda_env_dir: self.conda_env_dir.clone(),
            work_subdir_rel,
            gpu_enabled: self.gpu_enabled && spec.gpus > 0,
            network_policy: NetworkPolicy::Deny,
            workspace_scratch_dir: Some(sandbox_work.clone()),
            outputs_dir: Some(sandbox_out.clone()),
            mounts_json: Some(mounts_json.clone()),
            extra_env: user_env.clone(),
            command_argv,
        })
        .map_err(|e| ComputeTargetError::SecurityRejected(e.to_string()))?;

        let mut argv = vec![
            "wsl.exe".to_owned(),
            "-d".to_owned(),
            self.distro_name.clone(),
            "-u".to_owned(),
            DEFAULT_WSL2_USER.to_owned(),
            "--exec".to_owned(),
        ];
        argv.extend(bwrap_argv);

        let mut env_vars = user_env;
        env_vars.insert("EOSTAGE_WORKSPACE_SCRATCH".to_owned(), sandbox_work.clone());
        env_vars.insert("EOSTAGE_OUTPUTS_DIR".to_owned(), sandbox_out);
        env_vars.insert("EOSTAGE_MOUNTS_JSON".to_owned(), mounts_json);
        env_vars.insert("PROJ_NETWORK".to_owned(), "OFF".to_owned());
        env_vars.insert("NO_PROXY".to_owned(), "*".to_owned());
        env_vars.insert(
            "CPL_VSIL_CURL_ALLOWED_EXTENSIONS".to_owned(),
            "NONE".to_owned(),
        );

        Ok(ComputeExecutionPlan {
            job_id: spec.job_id.clone(),
            target_id: self.id.clone(),
            target_kind: ComputeTargetKind::LocalWsl2,
            working_dir: Some(sandbox_work),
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
#[serde(deny_unknown_fields)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cpus: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_memory_mb: Option<u64>,
}

impl RemoteSshTarget {
    pub fn validate(&self) -> Result<(), ComputeTargetError> {
        if !is_valid_strict_identifier(&self.target_id) {
            return Err(ComputeTargetError::InvalidRequest(
                "ssh target_id is invalid".to_owned(),
            ));
        }
        if !is_valid_hostname(&self.host) || is_disallowed_remote_host(&self.host, false) {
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
            if kh == "/dev/null" {
                return Err(ComputeTargetError::SecurityRejected(
                    "known_hosts_file must not be /dev/null".to_owned(),
                ));
            }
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
        if self.max_cpus == Some(0) || self.max_memory_mb == Some(0) {
            return Err(ComputeTargetError::InvalidRequest(
                "max_cpus and max_memory_mb must be > 0 when set".to_owned(),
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
            max_cpus: self.max_cpus,
            max_memory_mb: self.max_memory_mb,
            supported_uri_schemes: vec!["ssh".to_owned()],
            endpoint_id: Some(self.host.clone()),
        }
    }

    fn matches_ssh_authority(&self, host: &str, port: Option<u16>, user: Option<&str>) -> bool {
        host.eq_ignore_ascii_case(&self.host)
            && port.is_none_or(|p| p == self.port)
            && user.is_none_or(|u| u == self.user)
    }

    fn extract_authorized_remote_path(&self, uri: &DataUri) -> Result<String, ComputeTargetError> {
        let DataUri::Ssh {
            host,
            port,
            user,
            path,
        } = uri
        else {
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
        if let Some(uri_port) = port {
            if *uri_port != self.port {
                return Err(ComputeTargetError::AccessDenied(format!(
                    "ssh URI port {uri_port} does not match target port {}",
                    self.port
                )));
            }
        }
        if let Some(uri_user) = user {
            if uri_user != &self.user {
                return Err(ComputeTargetError::AccessDenied(format!(
                    "ssh URI user '{uri_user}' does not match target user '{}'",
                    self.user
                )));
            }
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
        if let Some(limit) = self.max_cpus {
            if spec.cpus > limit {
                return Err(ComputeTargetError::InvalidRequest(format!(
                    "requested cpus {} exceeds ssh target limit {limit}",
                    spec.cpus
                )));
            }
        }
        if let Some(limit) = self.max_memory_mb {
            if spec.memory_mb > limit {
                return Err(ComputeTargetError::InvalidRequest(format!(
                    "requested memory_mb {} exceeds ssh target limit {limit}",
                    spec.memory_mb
                )));
            }
        }
        if spec.gpus > 0 && !self.supports_gpu {
            return Err(ComputeTargetError::InvalidRequest(
                "remote ssh target does not support GPU requests".to_owned(),
            ));
        }
        for arg in &spec.args {
            if arg.contains('!') || arg.contains('\\') {
                return Err(ComputeTargetError::SecurityRejected(
                    "ssh job arguments must not contain non-POSIX shell hazard characters '!' or '\\'"
                        .to_owned(),
                ));
            }
        }
        for (k, v) in &spec.env {
            if v.contains('!') || v.contains('\\') {
                return Err(ComputeTargetError::SecurityRejected(format!(
                    "ssh env '{k}' must not contain non-POSIX shell hazard characters '!' or '\\'"
                )));
            }
        }

        let script_path = self.extract_authorized_remote_path(&spec.script_uri)?;
        let work_dir = self.extract_authorized_remote_path(&spec.working_dir_uri)?;
        let out_dir = self.extract_authorized_remote_path(&spec.output_dir_uri)?;

        let mut env_vars = validate_extra_env(&spec.env)?;
        env_vars.insert("PROJ_NETWORK".to_owned(), "OFF".to_owned());
        env_vars.insert("NO_PROXY".to_owned(), "*".to_owned());
        env_vars.insert(
            "CPL_VSIL_CURL_ALLOWED_EXTENSIONS".to_owned(),
            "NONE".to_owned(),
        );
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

        let cd_prefix = format!("cd -- {}", shell_single_quote(&work_dir));
        let remote_exec_line = if ro_checks.is_empty() {
            format!("{cd_prefix} && {}", remote_tokens.join(" "))
        } else {
            format!(
                "{cd_prefix} && {} && {}",
                ro_checks.join(" && "),
                remote_tokens.join(" ")
            )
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

        let mut warnings = Vec::new();
        if spec.network_policy == NetworkPolicy::Deny {
            warnings.push(
                "RemoteSshTarget does not enforce OS-level network isolation (supports_network_isolation=false); PROJ_NETWORK=OFF, NO_PROXY=*, and CPL_VSIL_CURL_ALLOWED_EXTENSIONS=NONE are set as best-effort guardrails."
                    .to_owned(),
            );
        }

        Ok(ComputeExecutionPlan {
            job_id: spec.job_id.clone(),
            target_id: self.target_id.clone(),
            target_kind: ComputeTargetKind::RemoteSsh,
            working_dir: Some(work_dir),
            argv,
            batch_script: None,
            env_vars,
            data_localities: localities,
            read_only_mount_checks: ro_checks,
            warnings,
            estimated_transfer_required: transfer_required,
        })
    }
}

// ---------------------------------------------------------------------------
// 3. SlurmTarget Batch Script Generator, Argv Builders & Status Parsers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlurmJobOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qos: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
        if self.max_walltime_sec > MAX_SLURM_WALLTIME_SEC {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "max_walltime_sec {} exceeds maximum {MAX_SLURM_WALLTIME_SEC}",
                self.max_walltime_sec
            )));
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
            supports_network_isolation: false,
            max_walltime_sec: self.max_walltime_sec,
            max_cpus: Some(self.max_cpus),
            max_memory_mb: Some(self.max_memory_mb),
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
        env_vars.insert("NO_PROXY".to_owned(), "*".to_owned());
        env_vars.insert(
            "CPL_VSIL_CURL_ALLOWED_EXTENSIONS".to_owned(),
            "NONE".to_owned(),
        );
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
        lines.push("EOSTAGE_RAW_SLURM_JOB_ID=\"${SLURM_JOB_ID:-unknown}\"".to_owned());
        lines.push(
            "if [[ \"${EOSTAGE_RAW_SLURM_JOB_ID}\" =~ ^[0-9]+(_[0-9]+)?$ ]]; then EOSTAGE_SLURM_JOB_ID=\"${EOSTAGE_RAW_SLURM_JOB_ID}\"; else EOSTAGE_SLURM_JOB_ID=\"unknown\"; fi"
                .to_owned(),
        );
        lines.push(format!("cd -- {}", shell_single_quote(&work_dir)));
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
            "printf '{{\"job_id\":\"%s\",\"slurm_job_id\":\"%s\",\"exit_code\":%d}}\\n' {} \"${{EOSTAGE_SLURM_JOB_ID}}\" \"${{EOSTAGE_EXIT_CODE}}\" > {}",
            shell_single_quote(&spec.job_id),
            shell_single_quote(&exit_receipt_path)
        ));
        lines.push("exit \"${EOSTAGE_EXIT_CODE}\"".to_owned());
        lines.push(String::new());

        let batch_script = lines.join("\n");
        let argv = Self::build_sbatch_argv(&batch_script_path)?;

        let mut warnings = Vec::new();
        if spec.network_policy == NetworkPolicy::Deny {
            warnings.push(
                "SlurmTarget does not enforce OS-level network isolation (supports_network_isolation=false); PROJ_NETWORK=OFF, NO_PROXY=*, and CPL_VSIL_CURL_ALLOWED_EXTENSIONS=NONE are set as best-effort guardrails."
                    .to_owned(),
            );
        }

        Ok(ComputeExecutionPlan {
            job_id: spec.job_id.clone(),
            target_id: self.target_id.clone(),
            target_kind: ComputeTargetKind::SlurmHpc,
            working_dir: Some(work_dir),
            argv,
            batch_script: Some(batch_script),
            env_vars,
            data_localities: localities,
            read_only_mount_checks: ro_checks,
            warnings,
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
        "PENDING" | "PD" | "CONFIGURING" | "CF" | "REQUEUED" | "RQ" | "REQUEUE_FED" | "RF"
        | "REQUEUE_HOLD" | "RH" | "RESV_DEL_HOLD" | "RD" | "SPECIAL_EXIT" | "SE" => {
            ComputeJobState::Queued
        }
        "RUNNING" | "R" | "COMPLETING" | "CG" | "STAGE_OUT" | "SO" | "SUSPENDED" | "S"
        | "STOPPED" | "ST" | "SIGNALING" | "SI" | "RESIZING" | "RS" => ComputeJobState::Running,
        "COMPLETED" | "CD" => ComputeJobState::Succeeded,
        "CANCELLED" | "CA" | "REVOKED" | "RV" => ComputeJobState::Cancelled,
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
        let parts: Vec<&str> = trimmed.splitn(4, '|').collect();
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
        let parts: Vec<&str> = trimmed.splitn(4, '|').collect();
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
#[serde(deny_unknown_fields)]
pub struct CloudGeeTarget {
    pub target_id: String,
    pub project_id: String,
    pub max_concurrency: u32,
    pub max_walltime_sec: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cpus: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_memory_mb: Option<u64>,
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
        if self.max_cpus == Some(0) || self.max_memory_mb == Some(0) {
            return Err(ComputeTargetError::InvalidRequest(
                "max_cpus and max_memory_mb must be > 0 when set".to_owned(),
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
            max_cpus: self.max_cpus,
            max_memory_mb: self.max_memory_mb,
            supported_uri_schemes: vec!["gee".to_owned(), "stac".to_owned(), "s3".to_owned()],
            endpoint_id: Some(self.project_id.clone()),
        }
    }

    fn ensure_cloud_uri(uri: &DataUri) -> Result<(), ComputeTargetError> {
        match uri {
            DataUri::Gee { .. } | DataUri::Stac { .. } | DataUri::S3 { .. } => Ok(()),
            other => Err(ComputeTargetError::UnsupportedUriScheme(
                other.scheme().to_owned(),
            )),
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
        if let Some(limit) = self.max_cpus {
            if spec.cpus > limit {
                return Err(ComputeTargetError::InvalidRequest(format!(
                    "requested cpus {} exceeds CloudGee limit {limit}",
                    spec.cpus
                )));
            }
        }
        if let Some(limit) = self.max_memory_mb {
            if spec.memory_mb > limit {
                return Err(ComputeTargetError::InvalidRequest(format!(
                    "requested memory_mb {} exceeds CloudGee limit {limit}",
                    spec.memory_mb
                )));
            }
        }
        if spec.gpus > 0 {
            return Err(ComputeTargetError::InvalidRequest(
                "CloudGee target does not support GPU requests".to_owned(),
            ));
        }
        Self::ensure_cloud_uri(&spec.script_uri)?;
        Self::ensure_cloud_uri(&spec.working_dir_uri)?;
        Self::ensure_cloud_uri(&spec.output_dir_uri)?;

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
            Self::ensure_cloud_uri(&m.uri)?;
            asset_bindings.insert(m.alias.clone(), m.uri.canonical_uri());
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
        if !spec.args.is_empty() {
            argv.push("--".to_owned());
            argv.extend(spec.args.iter().cloned());
        }

        let mut warnings = Vec::new();
        if spec.network_policy == NetworkPolicy::Deny {
            warnings.push(
                "CloudGeeTarget executes in managed cloud infrastructure and does not enforce OS-level network isolation (supports_network_isolation=false)."
                    .to_owned(),
            );
        }

        Ok(ComputeExecutionPlan {
            job_id: spec.job_id.clone(),
            target_id: self.target_id.clone(),
            target_kind: ComputeTargetKind::CloudGee,
            working_dir: Some(spec.working_dir_uri.canonical_uri()),
            argv,
            batch_script: None,
            env_vars,
            data_localities: localities,
            read_only_mount_checks: Vec::new(),
            warnings,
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
    LocalWsl2(LocalWsl2Target),
    RemoteSsh(RemoteSshTarget),
    SlurmHpc(SlurmTarget),
    CloudGee(CloudGeeTarget),
}

impl RegisteredComputeTarget {
    pub fn target_id(&self) -> &str {
        match self {
            Self::LocalHost(t) => &t.target_id,
            Self::LocalWsl2(t) => &t.id,
            Self::RemoteSsh(t) => &t.target_id,
            Self::SlurmHpc(t) => &t.target_id,
            Self::CloudGee(t) => &t.target_id,
        }
    }

    pub fn validate(&self) -> Result<(), ComputeTargetError> {
        match self {
            Self::LocalHost(t) => t.validate(),
            Self::LocalWsl2(t) => t.validate(),
            Self::RemoteSsh(t) => t.validate(),
            Self::SlurmHpc(t) => t.validate(),
            Self::CloudGee(t) => t.validate(),
        }
    }

    pub fn capabilities(&self) -> ComputeTargetCapabilities {
        match self {
            Self::LocalHost(t) => t.capabilities(),
            Self::LocalWsl2(t) => t.capabilities(),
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
            Self::LocalWsl2(t) => t.plan_job(spec),
            Self::RemoteSsh(t) => t.plan_job(spec),
            Self::SlurmHpc(t) => t.plan_job(spec),
            Self::CloudGee(t) => t.plan_job(spec),
        }
    }

    /// Evaluates concrete URI locality against this target, verifying both
    /// endpoint identity and `workspace_root` / `allowed_remote_roots` containment.
    pub fn uri_locality(&self, uri: &DataUri) -> DataLocality {
        match (self, uri) {
            (Self::LocalHost(t), DataUri::Local { path }) => {
                if posix_path_under_allowed_roots(path, std::slice::from_ref(&t.workspace_root)) {
                    DataLocality::SameHostMount
                } else {
                    DataLocality::RemoteFetchRequired
                }
            }
            (Self::LocalHost(_), DataUri::Blob { .. }) => DataLocality::CoLocatedReadOnly,
            (Self::LocalWsl2(t), DataUri::Local { path }) => {
                if is_valid_drvfs_subpath(path)
                    || posix_path_under_allowed_roots(
                        path,
                        std::slice::from_ref(&t.work_root_posix),
                    )
                {
                    DataLocality::CoLocatedReadOnly
                } else {
                    DataLocality::RemoteFetchRequired
                }
            }
            (Self::LocalWsl2(_), DataUri::Blob { .. }) => DataLocality::CoLocatedReadOnly,
            (
                Self::RemoteSsh(t),
                DataUri::Ssh {
                    host,
                    port,
                    user,
                    path,
                },
            ) => {
                if t.matches_ssh_authority(host, *port, user.as_deref())
                    && posix_path_under_allowed_roots(path, &t.allowed_remote_roots)
                {
                    DataLocality::CoLocatedReadOnly
                } else {
                    DataLocality::RemoteFetchRequired
                }
            }
            (Self::SlurmHpc(t), DataUri::Slurm { cluster, path }) => {
                if cluster.eq_ignore_ascii_case(&t.cluster_name)
                    && posix_path_under_allowed_roots(path, &t.allowed_remote_roots)
                {
                    DataLocality::CoLocatedReadOnly
                } else {
                    DataLocality::RemoteFetchRequired
                }
            }
            (
                Self::CloudGee(_),
                DataUri::Gee { .. } | DataUri::Stac { .. } | DataUri::S3 { .. },
            ) => DataLocality::CloudNative,
            _ => DataLocality::RemoteFetchRequired,
        }
    }

    pub fn satisfies_requirements(&self, req: &ComputeJobRequirements) -> bool {
        self.check_requirements(req).is_ok()
    }

    pub fn check_requirements(
        &self,
        req: &ComputeJobRequirements,
    ) -> Result<(), ComputeTargetError> {
        let caps = self.capabilities();
        if req.requires_gpu && !caps.supports_gpu {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "target '{}' does not support GPU requirement",
                caps.target_id
            )));
        }
        if req.require_network_isolation && !caps.supports_network_isolation {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "target '{}' does not support mandatory network isolation",
                caps.target_id
            )));
        }
        if req.require_read_only_mounts && !caps.supports_read_only_mounts {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "target '{}' does not support read-only mounts",
                caps.target_id
            )));
        }
        if req.estimated_walltime_sec > caps.max_walltime_sec {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "target '{}' max_walltime_sec {} is below required {}",
                caps.target_id, caps.max_walltime_sec, req.estimated_walltime_sec
            )));
        }
        if req.min_cpus > 0 {
            match caps.max_cpus {
                Some(max_cpus) if req.min_cpus > max_cpus => {
                    return Err(ComputeTargetError::InvalidRequest(format!(
                        "target '{}' max_cpus {max_cpus} is below required {}",
                        caps.target_id, req.min_cpus
                    )));
                }
                None if req.min_cpus > 1 => {
                    return Err(ComputeTargetError::InvalidRequest(format!(
                        "target '{}' does not advertise capacity for {} CPUs",
                        caps.target_id, req.min_cpus
                    )));
                }
                _ => {}
            }
        }
        if req.min_memory_mb > 0 {
            match caps.max_memory_mb {
                Some(max_memory_mb) if req.min_memory_mb > max_memory_mb => {
                    return Err(ComputeTargetError::InvalidRequest(format!(
                        "target '{}' max_memory_mb {max_memory_mb} is below required {}",
                        caps.target_id, req.min_memory_mb
                    )));
                }
                None => {
                    return Err(ComputeTargetError::InvalidRequest(format!(
                        "target '{}' does not advertise memory capacity for {} MB",
                        caps.target_id, req.min_memory_mb
                    )));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostOsKind {
    Windows,
    #[default]
    Linux,
    MacOs,
}

impl HostOsKind {
    pub fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            Self::Linux
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetSelectionContext {
    #[serde(default)]
    pub host_os: HostOsKind,
    #[serde(default)]
    pub requires_linux_engine: bool,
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
    /// and job requirements, strictly respecting data gravity: weights archive
    /// schemes (`Slurm`/`Ssh`/`S3`/`Gee`/`Stac`) over small stageable `Local`/`Blob`
    /// files, verifies allowed-root containment, and excludes `LocalHost` /
    /// `LocalWsl2` when `estimated_data_bytes >= 100 GiB` would require pulling
    /// a remote archive.
    pub fn recommend_target(
        &self,
        uris: &[DataUri],
        requirements: &ComputeJobRequirements,
    ) -> Result<TargetRecommendation, ComputeTargetError> {
        self.select_target_inner(uris, requirements, None)
    }

    /// Selects the best registered compute target with platform & engine-OS
    /// awareness (`TargetSelectionContext`), routing Windows Linux-engine jobs
    /// with local NTFS/DrvFS inputs directly to `LocalWsl2` with
    /// `DataLocality::CoLocatedReadOnly` (zero upload) while excluding
    /// `LocalWsl2` on non-Windows hosts.
    pub fn select_target(
        &self,
        uris: &[DataUri],
        requirements: &ComputeJobRequirements,
        context: &TargetSelectionContext,
    ) -> Result<TargetRecommendation, ComputeTargetError> {
        self.select_target_inner(uris, requirements, Some(context))
    }

    fn select_target_inner(
        &self,
        uris: &[DataUri],
        requirements: &ComputeJobRequirements,
        context: Option<&TargetSelectionContext>,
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

        let effective_host_os = context.map_or_else(HostOsKind::current, |c| c.host_os);
        let requires_linux_engine = context.is_some_and(|c| c.requires_linux_engine);

        let eligible: Vec<&RegisteredComputeTarget> = self
            .targets
            .values()
            .filter(|t| {
                if !t.satisfies_requirements(requirements) {
                    return false;
                }
                match t {
                    RegisteredComputeTarget::LocalWsl2(_)
                        if effective_host_os != HostOsKind::Windows =>
                    {
                        return false;
                    }
                    RegisteredComputeTarget::LocalHost(_)
                        if requires_linux_engine && effective_host_os != HostOsKind::Linux =>
                    {
                        return false;
                    }
                    _ => {}
                }
                true
            })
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
            let mut remote_archive_fetch_count = 0usize;

            for uri in uris {
                let loc = target.uri_locality(uri);
                match loc {
                    DataLocality::CoLocatedReadOnly => {
                        // When a Linux engine is not requested, never let LocalWsl2
                        // outscore an eligible co-located LocalHost (SameHostMount = +100).
                        if caps.kind == ComputeTargetKind::LocalWsl2 && !requires_linux_engine {
                            score += 95;
                        } else {
                            score += 120;
                        }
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
                        if uri.is_archive_gravity_scheme() {
                            // Heavy archive-gravity penalty for moving remote/cloud archives.
                            let penalty = if is_large_dataset { 2_000 } else { 500 };
                            score -= penalty;
                            remote_archive_fetch_count += 1;
                        } else {
                            // Small stageable local/blob files carry only a minor staging cost.
                            score -= 25;
                        }
                        remote_fetch_count += 1;
                    }
                }
                localities.push(DataLocalityEntry {
                    uri: uri.canonical_uri(),
                    locality: loc,
                });
            }

            // Never pull 100+ GiB remote/cloud archives onto a local laptop or WSL2 VM.
            if is_large_dataset
                && matches!(
                    caps.kind,
                    ComputeTargetKind::LocalHost | ComputeTargetKind::LocalWsl2
                )
                && remote_archive_fetch_count > 0
            {
                continue;
            }

            // Tie-breaker: when no URIs are provided, prefer local host (or LocalWsl2 on
            // Windows Linux-engine runs) for low latency.
            if uris.is_empty()
                && (caps.kind == ComputeTargetKind::LocalHost
                    || (caps.kind == ComputeTargetKind::LocalWsl2
                        && context.is_some_and(|c| c.requires_linux_engine)))
            {
                score += 10;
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
            ComputeTargetError::NoEligibleTarget(
                "no eligible compute target satisfies data-gravity and resource constraints"
                    .to_owned(),
            )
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
            max_cpus: Some(8),
            max_memory_mb: Some(32_768),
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
            max_cpus: Some(32),
            max_memory_mb: Some(131_072),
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
            max_cpus: None,
            max_memory_mb: None,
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

    #[test]
    fn p0_1_posix_path_charset_env_blocklist_and_slurm_job_id_sanitization() {
        // Strict POSIX path character policy on Local, Ssh, Slurm URIs.
        for bad_uri in [
            "local:///work/space path/run.py",
            "local:///work/quote'path/run.py",
            "local:///work/hash#path/run.py",
            "local:///work/pct%20path/run.py",
            "local:///work//double/run.py",
            "local:///work/./dot/run.py",
            "local:///work/-flag/run.py",
            "ssh://hpc.example.edu/data/space file.tif",
            "ssh://hpc.example.edu/data/-opt/file.tif",
            "slurm://earth-hpc/gpfs/dir#SBATCH/run.py",
            "slurm://earth-hpc/gpfs/-leading/run.py",
        ] {
            assert!(
                DataUri::parse(bad_uri).is_err(),
                "expected strict POSIX path rejection for {bad_uri}"
            );
        }

        // Strict POSIX path policy on target config fields.
        let mut bad_local = sample_local_target();
        bad_local.python_bin = "/opt/my env/python3".to_owned();
        assert!(matches!(
            bad_local.validate(),
            Err(ComputeTargetError::SecurityRejected(_))
        ));

        let mut bad_ssh = sample_ssh_target();
        bad_ssh.identity_file = Some("/home/user/-key".to_owned());
        assert!(matches!(
            bad_ssh.validate(),
            Err(ComputeTargetError::SecurityRejected(_))
        ));

        let mut bad_slurm = sample_slurm_target();
        bad_slurm.allowed_remote_roots = vec!["/gpfs/sar archive".to_owned()];
        assert!(matches!(
            bad_slurm.validate(),
            Err(ComputeTargetError::SecurityRejected(_))
        ));

        // Runtime / shell / TLS / GDAL / PROJ / SSH / SLURM env keys must be blocked.
        for blocked_key in [
            "PATH",
            "HOME",
            "USER",
            "LOGNAME",
            "SHELL",
            "TMPDIR",
            "TMP",
            "TEMP",
            "IFS",
            "CDPATH",
            "ENV",
            "BASH_ENV",
            "SHELLOPTS",
            "PROMPT_COMMAND",
            "ZDOTDIR",
            "GLIBC_TUNABLES",
            "SLURM_JOB_ID",
            "SBATCH_EXPORT",
            "SQUEUE_FORMAT",
            "SACCT_FORMAT",
            "SRUN_CPUS_PER_TASK",
            "SSH_ASKPASS",
            "GIT_SSH_COMMAND",
            "SSL_CERT_FILE",
            "CURL_CA_BUNDLE",
            "REQUESTS_CA_BUNDLE",
            "CPL_VSIL_CURL_ALLOWED_EXTENSIONS",
            "GDAL_DATA",
            "PROJ_LIB",
        ] {
            let env = BTreeMap::from([(blocked_key.to_owned(), "override".to_owned())]);
            assert!(
                matches!(
                    validate_extra_env(&env),
                    Err(ComputeTargetError::SecurityRejected(_))
                ),
                "expected runtime env key '{blocked_key}' to be blocked"
            );
        }

        // SlurmTarget snapshots & sanitizes SLURM_JOB_ID before any `export` statements.
        let slurm = sample_slurm_target();
        let spec = ComputeJobSpec {
            job_id: "job-slurm-sanitize".to_owned(),
            workspace_id: "ws-nisar".to_owned(),
            job_name: "sanitize_check".to_owned(),
            script_uri: DataUri::parse("slurm://earth-hpc/gpfs/scratch/run.py").unwrap(),
            working_dir_uri: DataUri::parse("slurm://earth-hpc/gpfs/scratch/work").unwrap(),
            output_dir_uri: DataUri::parse("slurm://earth-hpc/gpfs/scratch/out").unwrap(),
            input_mounts: vec![],
            args: vec![],
            env: BTreeMap::from([("SAR_TRACK".to_owned(), "042".to_owned())]),
            env_profile: None,
            network_policy: NetworkPolicy::Deny,
            walltime_sec: 600,
            cpus: 4,
            memory_mb: 8_192,
            gpus: 0,
        };
        let plan = slurm.plan_job(&spec).expect("valid slurm plan");
        let script = plan.batch_script.as_deref().unwrap();
        let snap_pos = script
            .find("EOSTAGE_RAW_SLURM_JOB_ID=\"${SLURM_JOB_ID:-unknown}\"")
            .expect("SLURM_JOB_ID snapshot present");
        let regex_pos = script
            .find("^[0-9]+(_[0-9]+)?$")
            .expect("SLURM_JOB_ID sanitization regex present");
        let first_export_pos = script.find("\nexport ").expect("export lines present");
        assert!(snap_pos < regex_pos);
        assert!(regex_pos < first_export_pos);
        assert!(script.contains("\"${EOSTAGE_SLURM_JOB_ID}\""));
        assert!(!script.contains("printf '{\"job_id\":\"%s\",\"slurm_job_id\":\"%s\",\"exit_code\":%d}\\n' 'job-slurm-sanitize' \"${SLURM_JOB_ID"));
    }

    #[test]
    fn p0_2_tb_scale_gravity_root_containment_resource_bounds_and_honest_isolation() {
        let mut reg = ComputeTargetRegistry::new();
        reg.register(RegisteredComputeTarget::LocalHost(sample_local_target()))
            .unwrap();
        reg.register(RegisteredComputeTarget::RemoteSsh(sample_ssh_target()))
            .unwrap();
        reg.register(RegisteredComputeTarget::SlurmHpc(sample_slurm_target()))
            .unwrap();
        reg.register(RegisteredComputeTarget::CloudGee(sample_gee_target()))
            .unwrap();

        // 1 SLURM archive URI + 2 small stageable local/blob URIs on a 2 TiB dataset
        // must still route to SlurmHpc rather than LocalHost.
        let mixed_uris = vec![
            DataUri::parse("slurm://earth-hpc/gpfs/sar_archive/nisar_stack").unwrap(),
            DataUri::parse("local:///work/insar-ws/scripts/run.py").unwrap(),
            DataUri::parse(&format!("blob:sha256:{}", "b".repeat(64))).unwrap(),
        ];
        let rec = reg
            .recommend_target(
                &mixed_uris,
                &ComputeJobRequirements {
                    estimated_data_bytes: Some(2 * 1024 * 1024 * 1024 * 1024),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(rec.target_id, "hpc-slurm");
        assert_eq!(rec.target_kind, ComputeTargetKind::SlurmHpc);

        // When only LocalHost is registered and a 100+ GiB remote archive would need
        // RemoteFetchRequired, LocalHost must be excluded (NoEligibleTarget).
        let mut local_only = ComputeTargetRegistry::new();
        local_only
            .register(RegisteredComputeTarget::LocalHost(sample_local_target()))
            .unwrap();
        let remote_archive =
            vec![DataUri::parse("slurm://earth-hpc/gpfs/sar_archive/track042").unwrap()];
        assert!(matches!(
            local_only.recommend_target(
                &remote_archive,
                &ComputeJobRequirements {
                    estimated_data_bytes: Some(200 * 1024 * 1024 * 1024),
                    ..Default::default()
                },
            ),
            Err(ComputeTargetError::NoEligibleTarget(_))
        ));

        // Root containment inside RegisteredComputeTarget::uri_locality.
        let slurm_reg = RegisteredComputeTarget::SlurmHpc(sample_slurm_target());
        let inside_slurm = DataUri::parse("slurm://earth-hpc/gpfs/sar_archive/a.tif").unwrap();
        let outside_slurm = DataUri::parse("slurm://earth-hpc/etc/passwd").unwrap();
        assert_eq!(
            slurm_reg.uri_locality(&inside_slurm),
            DataLocality::CoLocatedReadOnly
        );
        assert_eq!(
            slurm_reg.uri_locality(&outside_slurm),
            DataLocality::RemoteFetchRequired
        );

        let local_reg = RegisteredComputeTarget::LocalHost(sample_local_target());
        let outside_local = DataUri::parse("local:///tmp/outside/scene.tif").unwrap();
        assert_eq!(
            local_reg.uri_locality(&outside_local),
            DataLocality::RemoteFetchRequired
        );

        // max_cpus / max_memory_mb filtering in recommend_target.
        let high_cpu_rec = reg
            .recommend_target(
                &[],
                &ComputeJobRequirements {
                    min_cpus: 48,
                    min_memory_mb: 200_000,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(high_cpu_rec.target_id, "hpc-slurm");

        // Honest SlurmTarget network isolation + guardrail env vars + warnings.
        let slurm = sample_slurm_target();
        assert!(!slurm.capabilities().supports_network_isolation);
        let slurm_spec = ComputeJobSpec {
            job_id: "job-iso-slurm".to_owned(),
            workspace_id: "ws-01".to_owned(),
            job_name: "iso_test".to_owned(),
            script_uri: DataUri::parse("slurm://earth-hpc/gpfs/scratch/run.py").unwrap(),
            working_dir_uri: DataUri::parse("slurm://earth-hpc/gpfs/scratch/work").unwrap(),
            output_dir_uri: DataUri::parse("slurm://earth-hpc/gpfs/scratch/out").unwrap(),
            input_mounts: vec![],
            args: vec![],
            env: BTreeMap::new(),
            env_profile: None,
            network_policy: NetworkPolicy::Deny,
            walltime_sec: 300,
            cpus: 2,
            memory_mb: 4_096,
            gpus: 0,
        };
        let slurm_plan = slurm.plan_job(&slurm_spec).unwrap();
        assert_eq!(
            slurm_plan.env_vars.get("NO_PROXY").map(String::as_str),
            Some("*")
        );
        assert_eq!(
            slurm_plan
                .env_vars
                .get("CPL_VSIL_CURL_ALLOWED_EXTENSIONS")
                .map(String::as_str),
            Some("NONE")
        );
        assert!(
            slurm_plan
                .warnings
                .iter()
                .any(|w| w.contains("supports_network_isolation=false")),
            "expected explicit network isolation warning on SlurmTarget"
        );

        // require_network_isolation == true must exclude SlurmTarget and select LocalHost.
        let iso_rec = reg
            .recommend_target(
                &[],
                &ComputeJobRequirements {
                    require_network_isolation: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(iso_rec.target_id, "local-laptop");
    }

    #[test]
    fn p1_1_data_uri_host_filter_percent_encoding_and_deserialize_parity() {
        // Trailing dot and non-canonical numeric IPv4 literals rejected.
        for bad in [
            "ssh://hpc.example.edu./data/x",
            "stac://catalog.example.org./col",
            "ssh://2130706433/data/x",
            "ssh://0177.0.0.1/data/x",
            "ssh://0x7f.0.0.1/data/x",
            "ssh://127.1/data/x",
            "stac://2130706433/col",
        ] {
            assert!(
                DataUri::parse(bad).is_err(),
                "expected invalid/non-canonical host rejection for {bad}"
            );
        }

        // IPv4-compatible IPv6, NAT64, multicast, and STAC private/CGNAT/ULA hosts rejected.
        for disallowed in [
            "ssh://[::127.0.0.1]/data/x",
            "ssh://[64:ff9b::127.0.0.1]/data/x",
            "ssh://224.0.0.1/data/x",
            "ssh://[ff02::1]/data/x",
            "stac://10.0.0.5/col",
            "stac://192.168.1.10/col",
            "stac://100.64.0.1/col",
            "stac://[fd00::1]/col",
        ] {
            assert!(
                matches!(
                    DataUri::parse(disallowed),
                    Err(DataUriParseError::DisallowedHost(_))
                ),
                "expected DisallowedHost for {disallowed}"
            );
        }

        // Private LAN IPv4 remains allowed for SSH compute nodes.
        assert!(DataUri::parse("ssh://10.10.0.5/data/sar").is_ok());

        // Reject %, ?, #, U+2028, U+2029 across schemes.
        for bad in [
            "s3://copernicus-dem/tiles/a%20b.tif",
            "s3://copernicus-dem/tiles/a.tif?sig=1",
            "s3://copernicus-dem/tiles/a.tif#frag",
            "gee://COPERNICUS/S2\u{2028}SR",
            "gee://COPERNICUS/S2\u{2029}SR",
        ] {
            assert!(
                DataUri::parse(bad).is_err(),
                "expected special-char rejection for {bad}"
            );
        }

        // Deserialize applies identical slash normalization as DataUri::parse and validates.
        let de_gee: DataUri =
            serde_json::from_str(r#"{"scheme":"gee","asset_id":"/COPERNICUS/S2_SR/"}"#).unwrap();
        assert_eq!(de_gee, DataUri::parse("gee:///COPERNICUS/S2_SR/").unwrap());
        let de_s3: DataUri = serde_json::from_str(
            r#"{"scheme":"s3","bucket":"copernicus-dem","key":"/tiles/a.tif"}"#,
        )
        .unwrap();
        assert_eq!(
            de_s3,
            DataUri::parse("s3://copernicus-dem//tiles/a.tif").unwrap()
        );
        assert!(serde_json::from_str::<DataUri>(
            r#"{"scheme":"stac","catalog":"10.0.0.1","collection":"s2"}"#
        )
        .is_err());
    }

    #[test]
    fn p1_2_ssh_cd_shell_hazards_known_hosts_gee_and_job_spec_bounds() {
        let ssh = sample_ssh_target();
        let base_ssh_spec = ComputeJobSpec {
            job_id: "job-ssh-p12".to_owned(),
            workspace_id: "ws-01".to_owned(),
            job_name: "ssh_p12".to_owned(),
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
            input_mounts: vec![],
            args: vec!["--mode".to_owned(), "fast".to_owned()],
            env: BTreeMap::new(),
            env_profile: None,
            network_policy: NetworkPolicy::Deny,
            walltime_sec: 600,
            cpus: 2,
            memory_mb: 4_096,
            gpus: 0,
        };
        let plan = ssh.plan_job(&base_ssh_spec).unwrap();
        assert_eq!(plan.working_dir.as_deref(), Some("/scratch/eostage/work"));
        let remote_cmd = plan.argv.last().unwrap();
        assert!(remote_cmd.starts_with("cd -- '/scratch/eostage/work' && "));
        assert_eq!(plan.env_vars.get("NO_PROXY").map(String::as_str), Some("*"));
        assert_eq!(
            plan.env_vars
                .get("CPL_VSIL_CURL_ALLOWED_EXTENSIONS")
                .map(String::as_str),
            Some("NONE")
        );
        assert!(!plan.warnings.is_empty());

        // Non-POSIX shell hazards ('!' and '\\') rejected on RemoteSshTarget.
        let mut bang_arg = base_ssh_spec.clone();
        bang_arg.args = vec!["hello!world".to_owned()];
        assert!(matches!(
            ssh.plan_job(&bang_arg),
            Err(ComputeTargetError::SecurityRejected(_))
        ));
        let mut slash_env = base_ssh_spec.clone();
        slash_env
            .env
            .insert("SAFE_KEY".to_owned(), r"a\b".to_owned());
        assert!(matches!(
            ssh.plan_job(&slash_env),
            Err(ComputeTargetError::SecurityRejected(_))
        ));

        // known_hosts_file rejects /dev/null and spaces.
        let mut devnull_ssh = sample_ssh_target();
        devnull_ssh.known_hosts_file = Some("/dev/null".to_owned());
        assert!(matches!(
            devnull_ssh.validate(),
            Err(ComputeTargetError::SecurityRejected(_))
        ));

        // CloudGeeTarget validates URI schemes and inserts "--" before spec.args.
        let gee = sample_gee_target();
        let gee_spec = ComputeJobSpec {
            job_id: "job-gee-01".to_owned(),
            workspace_id: "ws-01".to_owned(),
            job_name: "gee_ndvi".to_owned(),
            script_uri: DataUri::parse("gee://projects/eo/scripts/ndvi").unwrap(),
            working_dir_uri: DataUri::parse("s3://eo-bucket/work").unwrap(),
            output_dir_uri: DataUri::parse("s3://eo-bucket/out").unwrap(),
            input_mounts: vec![],
            args: vec!["--scale".to_owned(), "10".to_owned()],
            env: BTreeMap::new(),
            env_profile: None,
            network_policy: NetworkPolicy::Deny,
            walltime_sec: 300,
            cpus: 1,
            memory_mb: 1_024,
            gpus: 0,
        };
        let gee_plan = gee.plan_job(&gee_spec).unwrap();
        assert_eq!(gee_plan.working_dir.as_deref(), Some("s3://eo-bucket/work"));
        let sep_idx = gee_plan.argv.iter().position(|a| a == "--").unwrap();
        assert_eq!(&gee_plan.argv[sep_idx + 1..], &["--scale", "10"]);
        assert!(!gee_plan.warnings.is_empty());

        let mut bad_gee_uri = gee_spec;
        bad_gee_uri.script_uri = DataUri::parse("local:///work/insar-ws/run.py").unwrap();
        assert!(matches!(
            gee.plan_job(&bad_gee_uri),
            Err(ComputeTargetError::UnsupportedUriScheme(_))
        ));

        // ComputeJobSpec bounds: memory_mb == 0, args count/len, env count/len, mounts count/duplicate.
        let mut zero_mem = base_ssh_spec.clone();
        zero_mem.memory_mb = 0;
        assert!(matches!(
            ssh.plan_job(&zero_mem),
            Err(ComputeTargetError::InvalidRequest(_))
        ));

        let mut too_many_args = base_ssh_spec.clone();
        too_many_args.args = vec!["x".to_owned(); MAX_JOB_ARGS + 1];
        assert!(matches!(
            ssh.plan_job(&too_many_args),
            Err(ComputeTargetError::InvalidRequest(_))
        ));

        let mut dup_mount = base_ssh_spec;
        let mount_uri =
            DataUri::parse("ssh://researcher@gpu01.geolab.example.edu:2222/data/sar_archive/t42")
                .unwrap();
        dup_mount.input_mounts = vec![
            DataMountSpec {
                alias: "sar".to_owned(),
                uri: mount_uri.clone(),
                read_only: true,
            },
            DataMountSpec {
                alias: "sar".to_owned(),
                uri: mount_uri,
                read_only: true,
            },
        ];
        assert!(matches!(
            ssh.plan_job(&dup_mount),
            Err(ComputeTargetError::InvalidRequest(_))
        ));
    }

    #[test]
    fn p1_4_compute_spec_serde_denies_unknown_fields() {
        assert!(serde_json::from_str::<DataMountSpec>(
            r#"{"alias":"a","uri":{"scheme":"local","path":"/work/a"},"read_only":true,"extra":1}"#
        )
        .is_err());
        assert!(serde_json::from_str::<ComputeJobRequirements>(
            r#"{"requires_gpu":false,"unknown_flag":true}"#
        )
        .is_err());
        assert!(serde_json::from_str::<SlurmJobOverrides>(
            r#"{"partition":"geo-gpu","extra_sbatch":"--nodelist=root"}"#
        )
        .is_err());
    }

    #[test]
    fn p2_1_slurm_extended_states_splitn_and_walltime_cap() {
        assert_eq!(parse_slurm_state("REVOKED"), ComputeJobState::Cancelled);
        assert_eq!(parse_slurm_state("RV"), ComputeJobState::Cancelled);
        assert_eq!(parse_slurm_state("REQUEUE_FED"), ComputeJobState::Queued);
        assert_eq!(parse_slurm_state("RF"), ComputeJobState::Queued);
        assert_eq!(parse_slurm_state("REQUEUE_HOLD"), ComputeJobState::Queued);
        assert_eq!(parse_slurm_state("RH"), ComputeJobState::Queued);
        assert_eq!(parse_slurm_state("SPECIAL_EXIT"), ComputeJobState::Queued);
        assert_eq!(parse_slurm_state("SE"), ComputeJobState::Queued);
        assert_eq!(parse_slurm_state("STOPPED"), ComputeJobState::Running);
        assert_eq!(parse_slurm_state("ST"), ComputeJobState::Running);
        assert_eq!(parse_slurm_state("SIGNALING"), ComputeJobState::Running);
        assert_eq!(parse_slurm_state("SI"), ComputeJobState::Running);
        assert_eq!(parse_slurm_state("RESIZING"), ComputeJobState::Running);
        assert_eq!(parse_slurm_state("RS"), ComputeJobState::Running);

        // splitn(4, '|') preserves pipe characters inside the reason field.
        let sq = parse_squeue_output("2001|PENDING|0:00|QOSMaxJobs|detail|extra\n");
        assert_eq!(sq.len(), 1);
        assert_eq!(sq[0].reason.as_deref(), Some("QOSMaxJobs|detail|extra"));

        let mut bad_walltime = sample_slurm_target();
        bad_walltime.max_walltime_sec = MAX_SLURM_WALLTIME_SEC + 1;
        assert!(matches!(
            bad_walltime.validate(),
            Err(ComputeTargetError::InvalidRequest(_))
        ));
    }

    #[test]
    fn p2_2_data_uri_try_from_conversions() {
        let local_old = DataURI::parse("file:///work/insar-ws/scene.tif").unwrap();
        let local_new = DataUri::try_from(&local_old).unwrap();
        assert_eq!(
            local_new,
            DataUri::parse("local:///work/insar-ws/scene.tif").unwrap()
        );
        let local_back = DataURI::try_from(&local_new).unwrap();
        assert_eq!(local_back, local_old);

        let s3_old = DataURI::parse("s3://copernicus-dem-30m/tiles/n37e036.tif").unwrap();
        let s3_new = DataUri::try_from(&s3_old).unwrap();
        assert_eq!(
            s3_new,
            DataUri::parse("s3://copernicus-dem-30m/tiles/n37e036.tif").unwrap()
        );
        assert_eq!(DataURI::try_from(&s3_new).unwrap(), s3_old);

        let gee_old = DataURI::parse("gee://COPERNICUS/S2_SR_HARMONIZED").unwrap();
        let gee_new = DataUri::try_from(&gee_old).unwrap();
        assert_eq!(DataURI::try_from(&gee_new).unwrap(), gee_old);

        let https_old = DataURI::parse(concat!("https", "://example.org/data.tif")).unwrap();
        assert!(matches!(
            DataUri::try_from(&https_old),
            Err(DataUriParseError::UnsupportedScheme(_))
        ));

        let slurm_new = DataUri::parse("slurm://earth-hpc/gpfs/sar_archive/a.tif").unwrap();
        assert!(matches!(
            DataURI::try_from(&slurm_new),
            Err(DataUriError::UnsupportedScheme(_))
        ));

        // Reject lossy DataURI::S3 conversion when custom endpoint or region is present.
        let s3_with_endpoint = DataURI::S3 {
            bucket: "copernicus-dem-30m".to_owned(),
            key: "tiles/n37e036.tif".to_owned(),
            region: None,
            endpoint: Some("https://minio.lab.example".to_owned()),
        };
        assert!(matches!(
            DataUri::try_from(&s3_with_endpoint),
            Err(DataUriParseError::InvalidFormat(_))
        ));
        let s3_with_region = DataURI::S3 {
            bucket: "copernicus-dem-30m".to_owned(),
            key: "tiles/n37e036.tif".to_owned(),
            region: Some("eu-central-1".to_owned()),
            endpoint: None,
        };
        assert!(matches!(
            DataUri::try_from(&s3_with_region),
            Err(DataUriParseError::InvalidFormat(_))
        ));
    }

    #[test]
    fn codex_p2_ssh_authority_validates_port_and_user_in_plan_and_locality() {
        let ssh = RemoteSshTarget {
            target_id: "lab-gpu".to_owned(),
            host: "gpu01.geo.lab".to_owned(),
            port: 22,
            user: "insar".to_owned(),
            python_bin: "/opt/conda/bin/python".to_owned(),
            allowed_hosts: vec!["gpu01.geo.lab".to_owned()],
            allowed_ports: vec![22],
            allowed_remote_roots: vec!["/data/sar".to_owned()],
            known_hosts_file: Some("/etc/ssh/ssh_known_hosts".to_owned()),
            identity_file: None,
            max_concurrency: 2,
            supports_gpu: true,
            max_walltime_sec: 3600,
            connect_timeout_sec: 15,
            max_cpus: Some(16),
            max_memory_mb: Some(65536),
        };
        let registered = RegisteredComputeTarget::RemoteSsh(ssh.clone());

        let matching = DataUri::parse("ssh://insar@gpu01.geo.lab:22/data/sar/a.tif").unwrap();
        let implicit_match = DataUri::parse("ssh://gpu01.geo.lab/data/sar/a.tif").unwrap();
        let wrong_port = DataUri::parse("ssh://insar@gpu01.geo.lab:2222/data/sar/a.tif").unwrap();
        let wrong_user = DataUri::parse("ssh://other@gpu01.geo.lab:22/data/sar/a.tif").unwrap();

        assert_eq!(
            registered.uri_locality(&matching),
            DataLocality::CoLocatedReadOnly
        );
        assert_eq!(
            registered.uri_locality(&implicit_match),
            DataLocality::CoLocatedReadOnly
        );
        assert_eq!(
            registered.uri_locality(&wrong_port),
            DataLocality::RemoteFetchRequired
        );
        assert_eq!(
            registered.uri_locality(&wrong_user),
            DataLocality::RemoteFetchRequired
        );

        assert!(ssh.extract_authorized_remote_path(&matching).is_ok());
        assert!(ssh.extract_authorized_remote_path(&implicit_match).is_ok());
        assert!(matches!(
            ssh.extract_authorized_remote_path(&wrong_port),
            Err(ComputeTargetError::AccessDenied(_))
        ));
        assert!(matches!(
            ssh.extract_authorized_remote_path(&wrong_user),
            Err(ComputeTargetError::AccessDenied(_))
        ));
    }

    fn sample_wsl2_target() -> LocalWsl2Target {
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

    #[test]
    fn local_wsl2_target_serde_roundtrip_deny_unknown_fields_and_validation() {
        let target = sample_wsl2_target();
        assert!(target.validate().is_ok());

        // Serde roundtrip for ComputeTargetKind::LocalWsl2, LocalWsl2Target, RegisteredComputeTarget
        assert_eq!(
            serde_json::to_string(&ComputeTargetKind::LocalWsl2).unwrap(),
            "\"local_wsl2\""
        );
        assert_eq!(
            serde_json::from_str::<ComputeTargetKind>("\"local_wsl2\"").unwrap(),
            ComputeTargetKind::LocalWsl2
        );

        let encoded = serde_json::to_string(&target).unwrap();
        let decoded: LocalWsl2Target = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, target);

        let reg_val = RegisteredComputeTarget::LocalWsl2(target.clone());
        let reg_json = serde_json::to_string(&reg_val).unwrap();
        assert!(reg_json.contains("\"type\":\"local_wsl2\""));
        let reg_decoded: RegisteredComputeTarget = serde_json::from_str(&reg_json).unwrap();
        assert_eq!(reg_decoded, reg_val);

        // Defaults populate network_policy=Deny, distro_name, work_root_posix, conda_env_dir
        let minimal: LocalWsl2Target =
            serde_json::from_str(r#"{"install_dir_win":"D:\\EOStage-WSL2\\EOStage-ISCE3"}"#)
                .unwrap();
        assert_eq!(minimal.id, DEFAULT_WSL2_TARGET_ID);
        assert_eq!(minimal.distro_name, DEFAULT_WSL2_DISTRO_NAME);
        assert_eq!(minimal.work_root_posix, DEFAULT_WSL2_WORK_ROOT_POSIX);
        assert_eq!(minimal.conda_env_dir, DEFAULT_WSL2_CONDA_ENV_DIR);
        assert_eq!(minimal.network_policy, NetworkPolicy::Deny);
        assert!(!minimal.gpu_enabled);

        // deny_unknown_fields rejects unexpected keys
        assert!(serde_json::from_str::<LocalWsl2Target>(
            r#"{"install_dir_win":"D:\\EOStage-WSL2\\EOStage-ISCE3","extra_flag":true}"#
        )
        .is_err());

        // Distro name validation
        for bad_distro in [
            "",
            "-d",
            "..",
            "EOStage/ISCE3",
            "bad distro",
            &"a".repeat(65),
        ] {
            let mut bad = target.clone();
            bad.distro_name = bad_distro.to_owned();
            assert!(
                matches!(bad.validate(), Err(ComputeTargetError::SecurityRejected(_))),
                "expected distro rejection for '{bad_distro}'"
            );
        }

        // install_dir_win rejects UNC, traversal, drive root
        for bad_dir in [
            r"\\evil\share\wsl",
            r"D:\EOStage\..\escape",
            r"D:\",
            "relative/path",
        ] {
            let mut bad = target.clone();
            bad.install_dir_win = PathBuf::from(bad_dir);
            assert!(
                matches!(bad.validate(), Err(ComputeTargetError::SecurityRejected(_))),
                "expected install_dir_win rejection for '{bad_dir}'"
            );
        }

        // work_root_posix and conda_env_dir must live on ext4 outside /mnt, /tmp, system & sandbox roots, and be disjoint
        for bad_work in ["/mnt/d/work", "/tmp/work", "/etc", "/zone_w", "/zone_r/x"] {
            let mut bad = target.clone();
            bad.work_root_posix = bad_work.to_owned();
            assert!(
                matches!(bad.validate(), Err(ComputeTargetError::SecurityRejected(_))),
                "expected work_root_posix rejection for '{bad_work}'"
            );
        }
        let mut overlapping_conda = target.clone();
        overlapping_conda.conda_env_dir = "/var/eostage/conda".to_owned();
        assert!(matches!(
            overlapping_conda.validate(),
            Err(ComputeTargetError::SecurityRejected(_))
        ));

        // PR #304 P2: AllowLocalhost fails closed on LocalWsl2Target::validate()
        let mut allow_localhost_target = target;
        allow_localhost_target.network_policy = NetworkPolicy::AllowLocalhost;
        assert!(matches!(
            allow_localhost_target.validate(),
            Err(ComputeTargetError::SecurityRejected(_))
        ));
    }

    #[test]
    fn local_wsl2_registry_select_target_data_gravity_and_plan_job() {
        let mut reg = ComputeTargetRegistry::new();
        reg.register(RegisteredComputeTarget::LocalHost(sample_local_target()))
            .unwrap();
        reg.register(RegisteredComputeTarget::LocalWsl2(sample_wsl2_target()))
            .unwrap();
        reg.register(RegisteredComputeTarget::RemoteSsh(sample_ssh_target()))
            .unwrap();
        reg.register(RegisteredComputeTarget::SlurmHpc(sample_slurm_target()))
            .unwrap();
        reg.register(RegisteredComputeTarget::CloudGee(sample_gee_target()))
            .unwrap();

        // Windows + Linux scientific engine + local NTFS DrvFS data -> routes to LocalWsl2 with zero upload!
        let drvfs_uris = vec![DataUri::parse("local:///mnt/d/SAR/NISAR_RSLC/frame_042").unwrap()];
        let win_linux_ctx = TargetSelectionContext {
            host_os: HostOsKind::Windows,
            requires_linux_engine: true,
        };
        let rec = reg
            .select_target(
                &drvfs_uris,
                &ComputeJobRequirements {
                    requires_gpu: true,
                    require_network_isolation: true,
                    require_read_only_mounts: true,
                    ..Default::default()
                },
                &win_linux_ctx,
            )
            .unwrap();
        assert_eq!(rec.target_id, DEFAULT_WSL2_TARGET_ID);
        assert_eq!(rec.target_kind, ComputeTargetKind::LocalWsl2);
        assert!(!rec.estimated_transfer_required);
        assert_eq!(rec.localities[0].locality, DataLocality::CoLocatedReadOnly);

        // macOS + Linux engine -> excludes LocalWsl2 and LocalHost, routes to RemoteSsh/SlurmHpc
        let mac_linux_ctx = TargetSelectionContext {
            host_os: HostOsKind::MacOs,
            requires_linux_engine: true,
        };
        let slurm_uris = vec![DataUri::parse("slurm://earth-hpc/gpfs/sar_archive/s1").unwrap()];
        let mac_rec = reg
            .select_target(
                &slurm_uris,
                &ComputeJobRequirements::default(),
                &mac_linux_ctx,
            )
            .unwrap();
        assert_eq!(mac_rec.target_kind, ComputeTargetKind::SlurmHpc);

        // 2 TiB remote SLURM archive on Windows still routes to SlurmHpc, never pulling to LocalWsl2!
        let tb_rec = reg
            .select_target(
                &slurm_uris,
                &ComputeJobRequirements {
                    estimated_data_bytes: Some(2 * 1024 * 1024 * 1024 * 1024),
                    ..Default::default()
                },
                &win_linux_ctx,
            )
            .unwrap();
        assert_eq!(tb_rec.target_kind, ComputeTargetKind::SlurmHpc);

        // LocalWsl2Target::plan_job builds a bwrap-wrapped wsl.exe argv with RO Zone-R bind
        let wsl_spec = ComputeJobSpec {
            job_id: "job-wsl2-01".to_owned(),
            workspace_id: "ws-nisar".to_owned(),
            job_name: "isce3_nisar".to_owned(),
            script_uri: DataUri::parse("local:///var/eostage/runs/r01/scripts/run.py").unwrap(),
            working_dir_uri: DataUri::parse("local:///var/eostage/runs/r01/work").unwrap(),
            output_dir_uri: DataUri::parse("local:///var/eostage/runs/r01/qc").unwrap(),
            input_mounts: vec![DataMountSpec {
                alias: "slc".to_owned(),
                uri: DataUri::parse("local:///mnt/d/SAR/NISAR_RSLC/frame_042").unwrap(),
                read_only: true,
            }],
            args: vec!["--freq".to_owned(), "A".to_owned()],
            env: BTreeMap::new(),
            env_profile: None,
            network_policy: NetworkPolicy::Deny,
            walltime_sec: 3_600,
            cpus: 4,
            memory_mb: 8_192,
            gpus: 1,
        };
        let plan = reg.plan_job(DEFAULT_WSL2_TARGET_ID, &wsl_spec).unwrap();
        assert_eq!(plan.target_kind, ComputeTargetKind::LocalWsl2);
        assert_eq!(plan.argv[0], "wsl.exe");
        assert!(plan.argv.contains(&"bwrap".to_owned()));
        assert!(plan.argv.contains(&"--unshare-net".to_owned()));
        assert!(plan.argv.contains(&"/dev/dxg".to_owned()));
        assert!(!plan.argv.iter().any(|a| a == "/mnt"));
        assert!(!plan.estimated_transfer_required);

        // Non-read-only DrvFS Zone-R mount MUST be rejected (Zone-R immutability).
        let mut rw_drvfs = wsl_spec.clone();
        rw_drvfs.input_mounts[0].read_only = false;
        assert!(matches!(
            reg.plan_job(DEFAULT_WSL2_TARGET_ID, &rw_drvfs),
            Err(ComputeTargetError::SecurityRejected(_))
        ));

        // P1-1: read_only: true input mount overlapping writable work_root_posix MUST be rejected
        // rather than silently mapped into writable /zone_w.
        let mut zone_w_input = wsl_spec.clone();
        zone_w_input.input_mounts = vec![DataMountSpec {
            alias: "ro_in_work".to_owned(),
            uri: DataUri::parse("local:///var/eostage/runs/r01/inputs/scene.h5").unwrap(),
            read_only: true,
        }];
        assert!(matches!(
            reg.plan_job(DEFAULT_WSL2_TARGET_ID, &zone_w_input),
            Err(ComputeTargetError::SecurityRejected(_))
        ));

        // PR #304 P2: AllowLocalhost in ComputeJobSpec MUST fail closed on LocalWsl2Target::plan_job
        let mut allow_localhost_spec = wsl_spec.clone();
        allow_localhost_spec.network_policy = NetworkPolicy::AllowLocalhost;
        assert!(matches!(
            reg.plan_job(DEFAULT_WSL2_TARGET_ID, &allow_localhost_spec),
            Err(ComputeTargetError::SecurityRejected(_))
        ));

        // Script outside work_root_posix MUST be rejected as AccessDenied.
        let mut outside_script = wsl_spec;
        outside_script.script_uri = DataUri::parse("local:///etc/evil.py").unwrap();
        assert!(matches!(
            reg.plan_job(DEFAULT_WSL2_TARGET_ID, &outside_script),
            Err(ComputeTargetError::AccessDenied(_))
        ));

        // Linux host + Linux engine still selects LocalHost (excludes LocalWsl2).
        let linux_ctx = TargetSelectionContext {
            host_os: HostOsKind::Linux,
            requires_linux_engine: true,
        };
        let linux_local = vec![DataUri::parse("local:///work/insar-ws/raw/scene.tif").unwrap()];
        let linux_rec = reg
            .select_target(&linux_local, &ComputeJobRequirements::default(), &linux_ctx)
            .unwrap();
        assert_eq!(linux_rec.target_kind, ComputeTargetKind::LocalHost);

        // P2-3: On Windows with !requires_linux_engine, eligible co-located LocalHost beats LocalWsl2.
        let mut co_reg = ComputeTargetRegistry::new();
        let mut win_local = sample_local_target();
        win_local.workspace_root = "/mnt/d/SAR".to_owned();
        co_reg
            .register(RegisteredComputeTarget::LocalHost(win_local))
            .unwrap();
        co_reg
            .register(RegisteredComputeTarget::LocalWsl2(sample_wsl2_target()))
            .unwrap();
        let win_non_linux_ctx = TargetSelectionContext {
            host_os: HostOsKind::Windows,
            requires_linux_engine: false,
        };
        let win_non_linux_rec = co_reg
            .select_target(
                &drvfs_uris,
                &ComputeJobRequirements::default(),
                &win_non_linux_ctx,
            )
            .unwrap();
        assert_eq!(win_non_linux_rec.target_kind, ComputeTargetKind::LocalHost);

        // P2-3: recommend_target excludes LocalWsl2 on non-Windows hosts even when co-registered.
        #[cfg(not(target_os = "windows"))]
        {
            let mut wsl_only_reg = ComputeTargetRegistry::new();
            wsl_only_reg
                .register(RegisteredComputeTarget::LocalWsl2(sample_wsl2_target()))
                .unwrap();
            assert!(matches!(
                wsl_only_reg.recommend_target(&drvfs_uris, &ComputeJobRequirements::default()),
                Err(ComputeTargetError::NoEligibleTarget(_))
            ));
        }
    }
}
