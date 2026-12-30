//! Unified Control Plane data addressing primitive (`DataURI`).

use std::fmt;
use std::path::PathBuf;

use serde::{de, Deserialize, Deserializer, Serialize};
use thiserror::Error;

const MAX_DATA_URI_LEN: usize = 4096;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DataUriError {
    #[error("data URI is empty")]
    Empty,
    #[error("data URI exceeds maximum allowed length of {MAX_DATA_URI_LEN} bytes")]
    TooLong,
    #[error("data URI contains control characters")]
    ControlCharacter,
    #[error("data URI contains percent-encoded control characters or path separators")]
    EncodedUnsafeCharacter,
    #[error("data URI is missing a scheme separator '://'")]
    MissingScheme,
    #[error("unsupported data URI scheme: {0}")]
    UnsupportedScheme(String),
    #[error("data URI contains unsafe path traversal segment '..'")]
    PathTraversal,
    #[error("invalid {scheme} data URI: {reason}")]
    Invalid {
        scheme: &'static str,
        reason: &'static str,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(tag = "scheme", rename_all = "snake_case")]
pub enum DataURI {
    File {
        path: PathBuf,
    },
    S3 {
        bucket: String,
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        endpoint: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        region: Option<String>,
    },
    Https {
        url: String,
    },
    Ssh {
        host: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        port: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user: Option<String>,
        remote_path: String,
    },
    Gee {
        asset_id: String,
    },
}

#[derive(Deserialize)]
#[serde(tag = "scheme", rename_all = "snake_case")]
enum RawDataUri {
    File {
        path: PathBuf,
    },
    S3 {
        bucket: String,
        key: String,
        #[serde(default)]
        endpoint: Option<String>,
        #[serde(default)]
        region: Option<String>,
    },
    Https {
        url: String,
    },
    Ssh {
        host: String,
        #[serde(default)]
        port: Option<u16>,
        #[serde(default)]
        user: Option<String>,
        remote_path: String,
    },
    Gee {
        asset_id: String,
    },
}

impl<'de> Deserialize<'de> for DataURI {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = RawDataUri::deserialize(deserializer)?;
        let uri = match raw {
            RawDataUri::File { path } => Self::File { path },
            RawDataUri::S3 {
                bucket,
                key,
                endpoint,
                region,
            } => Self::S3 {
                bucket,
                key,
                endpoint,
                region,
            },
            RawDataUri::Https { url } => Self::Https { url },
            RawDataUri::Ssh {
                host,
                port,
                user,
                remote_path,
            } => Self::Ssh {
                host,
                port,
                user,
                remote_path,
            },
            RawDataUri::Gee { asset_id } => Self::Gee { asset_id },
        };
        uri.validate().map_err(de::Error::custom)?;
        Ok(uri)
    }
}

impl DataURI {
    pub fn parse(raw: &str) -> Result<Self, DataUriError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(DataUriError::Empty);
        }
        if trimmed.len() > MAX_DATA_URI_LEN {
            return Err(DataUriError::TooLong);
        }
        if trimmed.chars().any(char::is_control) {
            return Err(DataUriError::ControlCharacter);
        }
        let Some((scheme_raw, rest)) = trimmed.split_once("://") else {
            return Err(DataUriError::MissingScheme);
        };
        let scheme = scheme_raw.to_ascii_lowercase();
        let parsed = match scheme.as_str() {
            "file" => parse_file(rest),
            "s3" => parse_s3(rest),
            "https" => parse_https(rest),
            "ssh" => parse_ssh(rest),
            "gee" => parse_gee(rest),
            _ => Err(DataUriError::UnsupportedScheme(scheme)),
        }?;
        parsed.validate()?;
        Ok(parsed)
    }

    /// Validates all structural and security invariants of a constructed or
    /// deserialized `DataURI`.
    pub fn validate(&self) -> Result<(), DataUriError> {
        match self {
            Self::File { path } => {
                let raw = path.to_string_lossy();
                if raw.trim().is_empty() {
                    return Err(DataUriError::Invalid {
                        scheme: "file",
                        reason: "path is empty",
                    });
                }
                if raw.len() > MAX_DATA_URI_LEN {
                    return Err(DataUriError::TooLong);
                }
                if raw.chars().any(char::is_control) {
                    return Err(DataUriError::ControlCharacter);
                }
                let stripped = strip_windows_verbatim_disk_prefix(&raw)?;
                let normalized = stripped.replace('\\', "/");
                if normalized.starts_with("//") {
                    return Err(DataUriError::Invalid {
                        scheme: "file",
                        reason: "UNC or remote authority paths are not allowed",
                    });
                }
                if normalized == "/" {
                    return Err(DataUriError::Invalid {
                        scheme: "file",
                        reason: "path is empty",
                    });
                }
                for seg in normalized.split('/') {
                    if seg == ".." {
                        return Err(DataUriError::PathTraversal);
                    }
                    if seg == "." {
                        return Err(DataUriError::Invalid {
                            scheme: "file",
                            reason: "relative '.' path segments are not allowed",
                        });
                    }
                }
                if !(normalized.starts_with('/') || is_windows_drive_path(&normalized)) {
                    return Err(DataUriError::Invalid {
                        scheme: "file",
                        reason: "file path must be absolute",
                    });
                }
                Ok(())
            }
            Self::S3 {
                bucket,
                key,
                endpoint,
                region,
            } => {
                if bucket.is_empty()
                    || bucket.contains('@')
                    || bucket.contains(':')
                    || bucket.contains(char::is_whitespace)
                    || bucket.chars().any(char::is_control)
                {
                    return Err(DataUriError::Invalid {
                        scheme: "s3",
                        reason: "bucket name is invalid",
                    });
                }
                reject_encoded_controls(bucket)?;
                if key.chars().any(char::is_control) {
                    return Err(DataUriError::ControlCharacter);
                }
                reject_encoded_and_traversal(key)?;
                if let Some(ep) = endpoint.as_deref() {
                    if ep.trim().is_empty() || ep.chars().any(char::is_control) {
                        return Err(DataUriError::Invalid {
                            scheme: "s3",
                            reason: "endpoint value is invalid",
                        });
                    }
                    reject_encoded_controls(ep)?;
                }
                if let Some(reg) = region.as_deref() {
                    if reg.trim().is_empty() || reg.chars().any(char::is_control) {
                        return Err(DataUriError::Invalid {
                            scheme: "s3",
                            reason: "region value is invalid",
                        });
                    }
                    reject_encoded_controls(reg)?;
                }
                Ok(())
            }
            Self::Https { url } => {
                if url.len() > MAX_DATA_URI_LEN {
                    return Err(DataUriError::TooLong);
                }
                if url.chars().any(char::is_control) {
                    return Err(DataUriError::ControlCharacter);
                }
                let Some((scheme_raw, rest)) = url.split_once("://") else {
                    return Err(DataUriError::Invalid {
                        scheme: "https",
                        reason: "URL must start with https://",
                    });
                };
                if !scheme_raw.eq_ignore_ascii_case("https") {
                    return Err(DataUriError::Invalid {
                        scheme: "https",
                        reason: "URL must use https scheme",
                    });
                }
                let _ = parse_https(rest)?;
                Ok(())
            }
            Self::Ssh {
                host,
                port,
                user,
                remote_path,
            } => {
                if !is_safe_ssh_host(host) {
                    return Err(DataUriError::Invalid {
                        scheme: "ssh",
                        reason: "host is invalid",
                    });
                }
                if let Some(u) = user.as_deref() {
                    if !is_safe_ssh_user(u) {
                        return Err(DataUriError::Invalid {
                            scheme: "ssh",
                            reason: "user name is invalid",
                        });
                    }
                }
                if *port == Some(0) {
                    return Err(DataUriError::Invalid {
                        scheme: "ssh",
                        reason: "port must be in 1..=65535",
                    });
                }
                if remote_path.trim().is_empty() || remote_path.chars().any(char::is_control) {
                    return Err(DataUriError::Invalid {
                        scheme: "ssh",
                        reason: "remote path is empty or invalid",
                    });
                }
                reject_encoded_and_traversal(remote_path)?;
                Ok(())
            }
            Self::Gee { asset_id } => {
                let trimmed = asset_id.trim_matches('/');
                if trimmed.is_empty()
                    || trimmed.contains(char::is_whitespace)
                    || trimmed.chars().any(char::is_control)
                {
                    return Err(DataUriError::Invalid {
                        scheme: "gee",
                        reason: "asset_id is empty or contains whitespace",
                    });
                }
                reject_encoded_and_traversal(trimmed)?;
                Ok(())
            }
        }
    }

    pub fn scheme(&self) -> &'static str {
        match self {
            Self::File { .. } => "file",
            Self::S3 { .. } => "s3",
            Self::Https { .. } => "https",
            Self::Ssh { .. } => "ssh",
            Self::Gee { .. } => "gee",
        }
    }

    pub fn is_local(&self) -> bool {
        matches!(self, Self::File { .. })
    }

    pub fn to_canonical_string(&self) -> String {
        match self {
            Self::File { path } => {
                let raw_lossy = path.to_string_lossy();
                let stripped =
                    strip_windows_verbatim_disk_prefix(&raw_lossy).unwrap_or(raw_lossy.as_ref());
                let raw = stripped.replace('\\', "/");
                let encoded = percent_encode_file_path(&raw);
                if encoded.starts_with('/') {
                    format!("file://{encoded}")
                } else {
                    format!("file:///{encoded}")
                }
            }
            Self::S3 {
                bucket,
                key,
                endpoint,
                region,
            } => {
                let trimmed_key = key.trim_start_matches('/');
                let mut out = if trimmed_key.is_empty() {
                    format!("s3://{bucket}/")
                } else {
                    format!("s3://{bucket}/{trimmed_key}")
                };
                let mut params = Vec::new();
                if let Some(ep) = endpoint.as_deref().filter(|s| !s.trim().is_empty()) {
                    params.push(format!("endpoint={ep}"));
                }
                if let Some(reg) = region.as_deref().filter(|s| !s.trim().is_empty()) {
                    params.push(format!("region={reg}"));
                }
                if !params.is_empty() {
                    out.push('?');
                    out.push_str(&params.join("&"));
                }
                out
            }
            Self::Https { url } => url.clone(),
            Self::Ssh {
                host,
                port,
                user,
                remote_path,
            } => {
                let path = if remote_path.starts_with('/') {
                    remote_path.clone()
                } else {
                    format!("/{remote_path}")
                };
                let auth = match user.as_deref().filter(|s| !s.trim().is_empty()) {
                    Some(u) => format!("{u}@{host}"),
                    None => host.clone(),
                };
                match port {
                    Some(p) => format!("ssh://{auth}:{p}{path}"),
                    None => format!("ssh://{auth}{path}"),
                }
            }
            Self::Gee { asset_id } => format!("gee://{}", asset_id.trim_start_matches('/')),
        }
    }
}

impl fmt::Display for DataURI {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_canonical_string())
    }
}

const MAX_PERCENT_DECODE_SECURITY_ROUNDS: usize = 8;

/// Returns `true` for normalized absolute Windows drive paths (`C:/...`).
/// Rejects bare drives (`C:`) and drive-relative paths (`C:foo`).
fn is_windows_drive_path(normalized: &str) -> bool {
    let bytes = normalized.as_bytes();
    bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/'
}

/// Strips a Windows extended-length verbatim disk prefix (`\\?\C:\...`,
/// `//?/C:/...`) while rejecting bare volume devices (`\\?\C:`), verbatim UNC
/// (`\\?\UNC\...`), Win32 device namespace (`\\.\...`), NT Object Manager
/// (`\??\...`), non-disk verbatim prefixes, and standard UNC paths.
fn strip_windows_verbatim_disk_prefix(raw: &str) -> Result<&str, DataUriError> {
    if raw.starts_with(r"\??\") || raw.starts_with("/??/") {
        return Err(DataUriError::Invalid {
            scheme: "file",
            reason: "Windows device or verbatim namespace paths are not allowed",
        });
    }
    if let Some(rest) = raw
        .strip_prefix(r"\\?\")
        .or_else(|| raw.strip_prefix("//?/"))
    {
        let bytes = rest.as_bytes();
        if bytes.len() >= 4
            && bytes[..3].eq_ignore_ascii_case(b"UNC")
            && matches!(bytes[3], b'\\' | b'/')
        {
            return Err(DataUriError::Invalid {
                scheme: "file",
                reason: "UNC or remote authority paths are not allowed",
            });
        }
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/')
        {
            return Ok(rest);
        }
        return Err(DataUriError::Invalid {
            scheme: "file",
            reason: "Windows device or verbatim namespace paths are not allowed",
        });
    }
    if raw.starts_with(r"\\.\") || raw.starts_with("//./") {
        return Err(DataUriError::Invalid {
            scheme: "file",
            reason: "Windows device or verbatim namespace paths are not allowed",
        });
    }
    if raw.starts_with(r"\\") || raw.starts_with("//") {
        return Err(DataUriError::Invalid {
            scheme: "file",
            reason: "UNC or remote authority paths are not allowed",
        });
    }
    Ok(raw)
}

fn percent_encode_file_path(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '/' | '-' | '_' | '.' | '~' | ':') {
            out.push(ch);
        } else {
            let mut buf = [0u8; 4];
            for byte in ch.encode_utf8(&mut buf).bytes() {
                use std::fmt::Write as _;
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn reject_encoded_controls(input: &str) -> Result<(), DataUriError> {
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                let decoded = (hi << 4) | lo;
                if decoded <= 0x1F || decoded == 0x7F {
                    return Err(DataUriError::EncodedUnsafeCharacter);
                }
                i += 3;
                continue;
            }
        }
        i += 1;
    }
    Ok(())
}

/// Decodes a single `file://` URI path segment strictly:
/// - Every `%` must introduce two valid ASCII hex digits.
/// - Encoded control bytes (`<= 0x1F`, `0x7F`) and encoded path separators (`/` / `\`) are rejected.
/// - Decoded byte sequences must be valid UTF-8 (no lossy replacement).
/// - Any Unicode control character or `".."` traversal segment is rejected.
fn strict_percent_decode_file_segment(seg: &str) -> Result<String, DataUriError> {
    let bytes = seg.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(DataUriError::Invalid {
                    scheme: "file",
                    reason: "malformed percent-encoding escape",
                });
            }
            let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) else {
                return Err(DataUriError::Invalid {
                    scheme: "file",
                    reason: "malformed percent-encoding escape",
                });
            };
            let decoded = (hi << 4) | lo;
            if decoded <= 0x1F || decoded == 0x7F || decoded == b'/' || decoded == b'\\' {
                return Err(DataUriError::EncodedUnsafeCharacter);
            }
            out.push(decoded);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8(out).map_err(|_| DataUriError::Invalid {
        scheme: "file",
        reason: "percent-decoded path is not valid UTF-8",
    })?;
    if decoded.chars().any(char::is_control) {
        return Err(DataUriError::ControlCharacter);
    }
    if decoded == ".." {
        return Err(DataUriError::PathTraversal);
    }
    if decoded == "." {
        return Err(DataUriError::Invalid {
            scheme: "file",
            reason: "relative '.' path segments are not allowed",
        });
    }
    Ok(decoded)
}

/// Security-only secondary percent-decoder for inspecting already-decoded
/// `file://` URI segments against double/multi-encoded traversal (`%252e%252e`),
/// separators (`%252f`, `%255c`), and NUL (`%2500`), without false-positiving
/// on legal filenames containing literal `%` + hex (e.g., `slope_10%0dB.tif`).
fn decode_valid_percent_escapes_secondary_once(seg: &str) -> Result<(String, bool), DataUriError> {
    let bytes = seg.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut changed = false;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                let decoded = (hi << 4) | lo;
                if decoded == 0x00 || decoded == b'/' || decoded == b'\\' {
                    return Err(DataUriError::EncodedUnsafeCharacter);
                }
                out.push(decoded);
                changed = true;
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    Ok((String::from_utf8_lossy(&out).into_owned(), changed))
}

fn reject_double_encoded_file_segment(decoded_seg: &str) -> Result<(), DataUriError> {
    let mut current = decoded_seg.to_owned();
    for _ in 0..MAX_PERCENT_DECODE_SECURITY_ROUNDS {
        let (next, changed) = decode_valid_percent_escapes_secondary_once(&current)?;
        if next == ".." {
            return Err(DataUriError::PathTraversal);
        }
        if next == "." {
            return Err(DataUriError::Invalid {
                scheme: "file",
                reason: "relative '.' path segments are not allowed",
            });
        }
        if !changed {
            return Ok(());
        }
        current = next;
    }
    Err(DataUriError::EncodedUnsafeCharacter)
}

/// Security-only single-pass lenient percent-decoder for nested/double-encoded
/// traversal and unsafe-byte inspection. Literal `%` not followed by two hex
/// digits is preserved so valid decoded filenames like `report_100%.tif` pass.
fn decode_valid_percent_escapes_once(seg: &str) -> Result<(String, bool), DataUriError> {
    let bytes = seg.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut changed = false;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                let decoded = (hi << 4) | lo;
                if decoded <= 0x1F || decoded == 0x7F || decoded == b'/' || decoded == b'\\' {
                    return Err(DataUriError::EncodedUnsafeCharacter);
                }
                out.push(decoded);
                changed = true;
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    Ok((String::from_utf8_lossy(&out).into_owned(), changed))
}

fn reject_encoded_and_traversal_segment(seg: &str) -> Result<(), DataUriError> {
    if seg == ".." {
        return Err(DataUriError::PathTraversal);
    }
    let mut current = seg.to_owned();
    for _ in 0..MAX_PERCENT_DECODE_SECURITY_ROUNDS {
        let (next, changed) = decode_valid_percent_escapes_once(&current)?;
        if next == ".." {
            return Err(DataUriError::PathTraversal);
        }
        if !changed {
            return Ok(());
        }
        current = next;
    }
    Err(DataUriError::EncodedUnsafeCharacter)
}

fn reject_encoded_and_traversal(path: &str) -> Result<(), DataUriError> {
    reject_encoded_controls(path)?;
    for seg in path.split(['/', '\\']) {
        reject_encoded_and_traversal_segment(seg)?;
    }
    Ok(())
}

fn is_safe_ssh_user(user: &str) -> bool {
    !user.is_empty()
        && !user.starts_with('-')
        && user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_safe_ssh_host(host: &str) -> bool {
    if host.is_empty() || host.starts_with('-') {
        return false;
    }
    if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        return !inner.is_empty()
            && inner
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.'));
    }
    host.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn parse_file(rest: &str) -> Result<DataURI, DataUriError> {
    if rest.is_empty() {
        return Err(DataUriError::Invalid {
            scheme: "file",
            reason: "path is empty",
        });
    }
    let path_str = if let Some(stripped) = rest.strip_prefix("localhost/") {
        format!("/{stripped}")
    } else if rest.starts_with('/') {
        rest.to_owned()
    } else {
        return Err(DataUriError::Invalid {
            scheme: "file",
            reason: "must use an empty or localhost authority (e.g. file:///path)",
        });
    };
    let normalized = path_str.replace('\\', "/");
    if normalized.starts_with("//") {
        return Err(DataUriError::Invalid {
            scheme: "file",
            reason: "UNC or remote authority paths are not allowed",
        });
    }
    if normalized == "/" || normalized.trim().is_empty() {
        return Err(DataUriError::Invalid {
            scheme: "file",
            reason: "path is empty",
        });
    }
    let mut decoded_segments = Vec::new();
    for seg in normalized.split('/') {
        let decoded = strict_percent_decode_file_segment(seg)?;
        reject_double_encoded_file_segment(&decoded)?;
        decoded_segments.push(decoded);
    }
    let decoded_path = decoded_segments.join("/");
    if decoded_path.starts_with("//") {
        return Err(DataUriError::Invalid {
            scheme: "file",
            reason: "UNC or remote authority paths are not allowed",
        });
    }
    if decoded_path == "/" || decoded_path.trim().is_empty() {
        return Err(DataUriError::Invalid {
            scheme: "file",
            reason: "path is empty",
        });
    }
    // Normalize Windows drive roots like `/C:` -> `C:/` and `/C:/data/...` -> `C:/data/...`
    // after percent-decoding so both `/C:/...` and `/C%3A/...` resolve consistently.
    let bytes = decoded_path.as_bytes();
    let final_path = if bytes.len() == 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
    {
        PathBuf::from(format!("{}/", &decoded_path[1..]))
    } else if bytes.len() >= 4
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
        && bytes[3] == b'/'
    {
        PathBuf::from(&decoded_path[1..])
    } else {
        PathBuf::from(&decoded_path)
    };
    Ok(DataURI::File { path: final_path })
}

fn parse_s3(rest: &str) -> Result<DataURI, DataUriError> {
    reject_encoded_controls(rest)?;
    // Strip #fragment before splitting ?query so fragments never pollute query values.
    let without_frag = rest.split('#').next().unwrap_or(rest);
    let (main, query) = match without_frag.split_once('?') {
        Some((m, q)) => (m, Some(q)),
        None => (without_frag, None),
    };
    let (bucket, key) = match main.split_once('/') {
        Some((b, k)) => (b, k),
        None => (main, ""),
    };
    if bucket.is_empty()
        || bucket.contains('@')
        || bucket.contains(':')
        || bucket.contains(char::is_whitespace)
    {
        return Err(DataUriError::Invalid {
            scheme: "s3",
            reason: "bucket name is invalid",
        });
    }
    reject_encoded_and_traversal(key)?;
    let mut endpoint: Option<String> = None;
    let mut region: Option<String> = None;
    if let Some(q) = query {
        for pair in q.split('&').filter(|p| !p.is_empty()) {
            let Some((k, v)) = pair.split_once('=') else {
                return Err(DataUriError::Invalid {
                    scheme: "s3",
                    reason: "query parameter must be key=value",
                });
            };
            if v.trim().is_empty() {
                return Err(DataUriError::Invalid {
                    scheme: "s3",
                    reason: "query parameter value is empty",
                });
            }
            match k {
                "endpoint" => endpoint = Some(v.to_owned()),
                "region" => region = Some(v.to_owned()),
                _ => {}
            }
        }
    }
    Ok(DataURI::S3 {
        bucket: bucket.to_owned(),
        key: key.trim_start_matches('/').to_owned(),
        endpoint,
        region,
    })
}

fn parse_https(rest: &str) -> Result<DataURI, DataUriError> {
    if rest.is_empty() {
        return Err(DataUriError::Invalid {
            scheme: "https",
            reason: "URL host is empty",
        });
    }
    reject_encoded_controls(rest)?;
    let without_frag = rest.split('#').next().unwrap_or(rest);
    let before_query = without_frag.split('?').next().unwrap_or(without_frag);
    let (authority, path_part) = match before_query.split_once('/') {
        Some((a, p)) => (a, p),
        None => (before_query, ""),
    };
    if authority.is_empty() || authority.contains(char::is_whitespace) {
        return Err(DataUriError::Invalid {
            scheme: "https",
            reason: "URL host is invalid",
        });
    }
    reject_encoded_and_traversal(path_part)?;
    Ok(DataURI::Https {
        url: format!("https://{rest}"),
    })
}

fn parse_ssh(rest: &str) -> Result<DataURI, DataUriError> {
    reject_encoded_controls(rest)?;
    let Some((authority, raw_path)) = rest.split_once('/') else {
        return Err(DataUriError::Invalid {
            scheme: "ssh",
            reason: "remote path is missing",
        });
    };
    if raw_path.trim().is_empty() {
        return Err(DataUriError::Invalid {
            scheme: "ssh",
            reason: "remote path is empty",
        });
    }
    let remote_path = format!("/{raw_path}");
    reject_encoded_and_traversal(&remote_path)?;
    let (user, host_port) = match authority.split_once('@') {
        Some((u, hp)) => {
            if !is_safe_ssh_user(u) {
                return Err(DataUriError::Invalid {
                    scheme: "ssh",
                    reason: "user name is invalid",
                });
            }
            (Some(u.to_owned()), hp)
        }
        None => (None, authority),
    };
    let (host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) if !host_port.ends_with(']') => {
            let parsed = p.parse::<u16>().map_err(|_| DataUriError::Invalid {
                scheme: "ssh",
                reason: "port must be a valid integer",
            })?;
            if parsed == 0 {
                return Err(DataUriError::Invalid {
                    scheme: "ssh",
                    reason: "port must be in 1..=65535",
                });
            }
            (h, Some(parsed))
        }
        _ => (host_port, None),
    };
    if !is_safe_ssh_host(host) {
        return Err(DataUriError::Invalid {
            scheme: "ssh",
            reason: "host is invalid",
        });
    }
    Ok(DataURI::Ssh {
        host: host.to_owned(),
        port,
        user,
        remote_path,
    })
}

fn parse_gee(rest: &str) -> Result<DataURI, DataUriError> {
    let trimmed = rest.trim_matches('/');
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return Err(DataUriError::Invalid {
            scheme: "gee",
            reason: "asset_id is empty or contains whitespace",
        });
    }
    reject_encoded_and_traversal(trimmed)?;
    Ok(DataURI::Gee {
        asset_id: trimmed.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_canonicalizes_all_supported_schemes() {
        let f = DataURI::parse("file:///mnt/archive/sentinel1_iw").unwrap();
        assert!(f.is_local());
        assert_eq!(f.scheme(), "file");
        assert_eq!(f.to_canonical_string(), "file:///mnt/archive/sentinel1_iw");

        let win = DataURI::parse("FILE:///D:/datasets/scene.tif").unwrap();
        assert!(win.is_local());
        assert_eq!(win.to_canonical_string(), "file:///D:/datasets/scene.tif");

        let win_root = DataURI::parse("file:///C:").unwrap();
        assert_eq!(win_root.to_canonical_string(), "file:///C:/");

        let s3 =
            DataURI::parse("s3://copernicus-dem-30m/tile.tif?region=eu-central-1#frag").unwrap();
        assert!(!s3.is_local());
        assert_eq!(
            s3.to_canonical_string(),
            "s3://copernicus-dem-30m/tile.tif?region=eu-central-1"
        );
        match s3 {
            DataURI::S3 { region, .. } => assert_eq!(region.as_deref(), Some("eu-central-1")),
            _ => unreachable!(),
        }

        let https = DataURI::parse("HTTPS://example.org/data/scene.cog.tif").unwrap();
        assert!(!https.is_local());
        assert_eq!(
            https.to_canonical_string(),
            "https://example.org/data/scene.cog.tif"
        );

        let ssh = DataURI::parse("ssh://researcher@hpc.example.org:2222/scratch/run1").unwrap();
        assert!(!ssh.is_local());
        assert_eq!(
            ssh.to_canonical_string(),
            "ssh://researcher@hpc.example.org:2222/scratch/run1"
        );

        let ipv6_ssh = DataURI::parse("ssh://user@[::1]:22/scratch/run1").unwrap();
        assert_eq!(
            ipv6_ssh.to_canonical_string(),
            "ssh://user@[::1]:22/scratch/run1"
        );

        let gee = DataURI::parse("gee://COPERNICUS/S2_SR_HARMONIZED").unwrap();
        assert!(!gee.is_local());
        assert_eq!(
            gee.to_canonical_string(),
            "gee://COPERNICUS/S2_SR_HARMONIZED"
        );
    }

    #[test]
    fn rejects_invalid_encoded_unc_ssh_injection_and_traversal_uris() {
        assert_eq!(DataURI::parse(""), Err(DataUriError::Empty));
        assert_eq!(DataURI::parse("   "), Err(DataUriError::Empty));
        assert_eq!(
            DataURI::parse("file:///a\nb"),
            Err(DataUriError::ControlCharacter)
        );
        assert_eq!(
            DataURI::parse("/plain/local/path"),
            Err(DataUriError::MissingScheme)
        );
        assert!(matches!(
            DataURI::parse("ftp://example.org/file"),
            Err(DataUriError::UnsupportedScheme(_))
        ));
        assert_eq!(
            DataURI::parse("file:///safe/../etc/passwd"),
            Err(DataUriError::PathTraversal)
        );
        assert_eq!(
            DataURI::parse("file:///safe/%2e%2e/etc/passwd"),
            Err(DataUriError::PathTraversal)
        );
        assert_eq!(
            DataURI::parse("file:///safe/%2E%2E/etc/passwd"),
            Err(DataUriError::PathTraversal)
        );
        assert_eq!(
            DataURI::parse("file:///safe/.%2e/etc/passwd"),
            Err(DataUriError::PathTraversal)
        );
        assert_eq!(
            DataURI::parse("file:///safe/%2e./etc/passwd"),
            Err(DataUriError::PathTraversal)
        );
        assert_eq!(
            DataURI::parse("file:///safe/..%2fetc/passwd"),
            Err(DataUriError::EncodedUnsafeCharacter)
        );
        assert_eq!(
            DataURI::parse("file:///safe/..%5cetc/passwd"),
            Err(DataUriError::EncodedUnsafeCharacter)
        );
        assert_eq!(
            DataURI::parse("file:///safe/file%00.tif"),
            Err(DataUriError::EncodedUnsafeCharacter)
        );
        assert_eq!(
            DataURI::parse("s3://bucket/a/%2e%2e/secret"),
            Err(DataUriError::PathTraversal)
        );
        assert_eq!(
            DataURI::parse("https://example.org/a/%2e%2e/b"),
            Err(DataUriError::PathTraversal)
        );
        assert_eq!(
            DataURI::parse("ssh://host.example.org/a/%2e%2e/b"),
            Err(DataUriError::PathTraversal)
        );
        assert_eq!(
            DataURI::parse("gee://project/%2e%2e/secret"),
            Err(DataUriError::PathTraversal)
        );
        assert!(DataURI::parse("file://remote-host/share/file").is_err());
        assert!(DataURI::parse("file:////remote-host/share/a.tif").is_err());
        assert!(DataURI::parse("file://localhost//remote-host/share/a.tif").is_err());
        assert!(DataURI::parse("ssh://host.example.org:0/tmp/x").is_err());
        assert!(DataURI::parse("ssh://host.example.org").is_err());
        assert!(DataURI::parse("ssh://-oProxyCommand=id@host.example.org/tmp/x").is_err());
        assert!(DataURI::parse("ssh://-oProxyCommand=id/tmp/x").is_err());
    }

    #[test]
    fn serde_deserialize_enforces_same_invariants_as_parse() {
        let uri = DataURI::S3 {
            bucket: "dem-bucket".to_owned(),
            key: "cog/dem.tif".to_owned(),
            endpoint: Some("https://s3.example.org".to_owned()),
            region: Some("us-west-2".to_owned()),
        };
        let json = serde_json::to_string(&uri).unwrap();
        let back: DataURI = serde_json::from_str(&json).unwrap();
        assert_eq!(uri, back);

        assert!(serde_json::from_str::<DataURI>(
            r#"{"scheme":"file","path":"../../../etc/passwd"}"#
        )
        .is_err());
        assert!(
            serde_json::from_str::<DataURI>(r#"{"scheme":"file","path":"foo/bar.tif"}"#).is_err()
        );
        assert!(
            serde_json::from_str::<DataURI>(r#"{"scheme":"file","path":"C:rel.tif"}"#).is_err()
        );
        assert!(serde_json::from_str::<DataURI>(r#"{"scheme":"file","path":"/"}"#).is_err());
        assert!(
            serde_json::from_str::<DataURI>(r#"{"scheme":"file","path":"/a/./b.tif"}"#).is_err()
        );
        assert!(
            serde_json::from_str::<DataURI>(r#"{"scheme":"file","path":"/a/../b.tif"}"#).is_err()
        );
        assert!(serde_json::from_str::<DataURI>(
            r#"{"scheme":"file","path":"//evil/share/a.tif"}"#
        )
        .is_err());
        assert!(serde_json::from_str::<DataURI>(
            r#"{"scheme":"https","url":"http://example.org/plain"}"#
        )
        .is_err());
        assert!(serde_json::from_str::<DataURI>(
            r#"{"scheme":"ssh","host":"-oProxyCommand=x","remote_path":"/tmp/a"}"#
        )
        .is_err());
    }

    #[test]
    fn decodes_and_roundtrips_cjk_space_special_and_windows_file_uris() {
        let unix_path = PathBuf::from(
            "/mnt/researcher/武汉 沉降/林芝滑坡研究区/My EO Research/data#1?v=2_100%.tif",
        );
        let uri = DataURI::File {
            path: unix_path.clone(),
        };
        let canonical = uri.to_canonical_string();
        assert!(
            canonical
                .starts_with("file:///mnt/researcher/%E6%AD%A6%E6%B1%89%20%E6%B2%89%E9%99%8D/"),
            "expected RFC 8089 percent-encoded URI, got {canonical}"
        );
        assert!(canonical.contains("%231%3Fv%3D2_100%25.tif"));

        let parsed = DataURI::parse(&canonical).expect("percent-encoded CJK/space URI must parse");
        assert_eq!(parsed, DataURI::File { path: unix_path });
        assert_eq!(parsed.to_canonical_string(), canonical);

        // Unencoded legacy v47 file:// URI containing raw CJK & spaces still parses
        // cleanly and canonicalizes to the percent-encoded form.
        let legacy_unencoded =
            DataURI::parse("file:///mnt/researcher/武汉 沉降/林芝滑坡研究区").unwrap();
        assert_eq!(
            legacy_unencoded,
            DataURI::File {
                path: PathBuf::from("/mnt/researcher/武汉 沉降/林芝滑坡研究区"),
            }
        );
        assert_eq!(
            legacy_unencoded.to_canonical_string(),
            "file:///mnt/researcher/%E6%AD%A6%E6%B1%89%20%E6%B2%89%E9%99%8D/%E6%9E%97%E8%8A%9D%E6%BB%91%E5%9D%A1%E7%A0%94%E7%A9%B6%E5%8C%BA"
        );

        // Windows drive letters (both literal `:` and percent-encoded `%3A`) with CJK + spaces.
        let win_uri = DataURI::File {
            path: PathBuf::from(r"C:\科研\武汉 2026\My EO Research"),
        };
        let win_canonical = win_uri.to_canonical_string();
        assert_eq!(
            win_canonical,
            "file:///C:/%E7%A7%91%E7%A0%94/%E6%AD%A6%E6%B1%89%202026/My%20EO%20Research"
        );
        let win_parsed = DataURI::parse(&win_canonical).unwrap();
        assert_eq!(
            win_parsed,
            DataURI::File {
                path: PathBuf::from("C:/科研/武汉 2026/My EO Research"),
            }
        );
        let win_encoded_colon =
            DataURI::parse("file:///C%3A/%E7%A7%91%E7%A0%94/%E6%AD%A6%E6%B1%89%202026").unwrap();
        assert_eq!(
            win_encoded_colon,
            DataURI::File {
                path: PathBuf::from("C:/科研/武汉 2026"),
            }
        );
        assert_eq!(
            DataURI::parse("file:///C%3A").unwrap(),
            DataURI::File {
                path: PathBuf::from("C:/"),
            }
        );

        // Real filesystem round-trip with CJK and space directory names.
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp_root = std::env::temp_dir().join(format!(
            "eostage-data-uri-cjk-{}-{nonce}",
            std::process::id()
        ));
        let real_dir = temp_root.join("林芝滑坡研究区").join("My EO Research");
        std::fs::create_dir_all(&real_dir).unwrap();
        let real_uri = DataURI::File {
            path: real_dir.clone(),
        };
        let encoded_real = real_uri.to_canonical_string();
        let DataURI::File { path: decoded_real } = DataURI::parse(&encoded_real).unwrap() else {
            unreachable!();
        };
        assert!(
            decoded_real.is_dir(),
            "decoded CJK/space PathBuf must exist on disk: {}",
            decoded_real.display()
        );
        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn rejects_double_encoded_traversal_malformed_percent_and_invalid_utf8_in_file_uris() {
        assert_eq!(
            DataURI::parse("file:///safe/%252e%252e/etc/passwd"),
            Err(DataUriError::PathTraversal)
        );
        assert_eq!(
            DataURI::parse("file:///safe/%25252e%25252e/etc/passwd"),
            Err(DataUriError::PathTraversal)
        );
        assert_eq!(
            DataURI::parse("file:///safe/%252fetc/passwd"),
            Err(DataUriError::EncodedUnsafeCharacter)
        );
        assert_eq!(
            DataURI::parse("file:///safe/%255cetc/passwd"),
            Err(DataUriError::EncodedUnsafeCharacter)
        );
        assert_eq!(
            DataURI::parse("file:///safe/%2500.tif"),
            Err(DataUriError::EncodedUnsafeCharacter)
        );
        assert!(matches!(
            DataURI::parse("file:///safe/bad%2.tif"),
            Err(DataUriError::Invalid { scheme: "file", .. })
        ));
        assert!(matches!(
            DataURI::parse("file:///safe/bad%ZZ.tif"),
            Err(DataUriError::Invalid { scheme: "file", .. })
        ));
        assert!(matches!(
            DataURI::parse("file:///safe/trailing%"),
            Err(DataUriError::Invalid { scheme: "file", .. })
        ));
        assert!(matches!(
            DataURI::parse("file:///safe/%FF%FE.tif"),
            Err(DataUriError::Invalid { scheme: "file", .. })
        ));
        assert!(matches!(
            DataURI::parse("file:///safe/%C0%AF.tif"),
            Err(DataUriError::Invalid { scheme: "file", .. })
        ));
    }

    #[test]
    fn strips_windows_verbatim_disk_prefix_and_rejects_unc_and_device_paths() {
        let verbatim_cjk = DataURI::File {
            path: PathBuf::from(r"\\?\C:\科研\成都 2026\scene#1.tif"),
        };
        assert!(verbatim_cjk.validate().is_ok());
        let canonical = verbatim_cjk.to_canonical_string();
        assert_eq!(
            canonical,
            "file:///C:/%E7%A7%91%E7%A0%94/%E6%88%90%E9%83%BD%202026/scene%231.tif"
        );
        let parsed = DataURI::parse(&canonical).expect("canonical verbatim URI must parse");
        assert_eq!(
            parsed,
            DataURI::File {
                path: PathBuf::from("C:/科研/成都 2026/scene#1.tif"),
            }
        );

        let slash_verbatim = DataURI::File {
            path: PathBuf::from("//?/D:/data/dem.tif"),
        };
        assert!(slash_verbatim.validate().is_ok());
        assert_eq!(
            slash_verbatim.to_canonical_string(),
            "file:///D:/data/dem.tif"
        );

        for bad in [
            r"\\?\UNC\fileserver\share\scene.tif",
            r"\\?\unc\fileserver\share\scene.tif",
            r"//?/UNC/fileserver/share/scene.tif",
            r"\\.\PhysicalDrive0",
            r"//./PhysicalDrive0",
            r"\\?\C:",
            r"\\?\C:relative.tif",
            r"\??\UNC\fileserver\share\scene.tif",
            r"\\?\Volume{12345678-1234-1234-1234-1234567890ab}\scene.tif",
            r"\\fileserver\share\scene.tif",
            r"//fileserver/share/scene.tif",
        ] {
            let uri = DataURI::File {
                path: PathBuf::from(bad),
            };
            assert!(
                uri.validate().is_err(),
                "must reject UNC/device path in DataURI::File: {bad}"
            );
        }
    }

    #[test]
    fn roundtrips_literal_percent_hex_filenames_and_rejects_relative_or_dot_paths() {
        for literal_path in [
            "/mnt/data/slope_10%0dB.tif",
            "/mnt/data/tile_5%1f.tif",
            "/mnt/data/err_5%09.tif",
            "C:/data/slope_10%0dB.tif",
        ] {
            let uri = DataURI::File {
                path: PathBuf::from(literal_path),
            };
            uri.validate().unwrap_or_else(|e| {
                panic!("literal % filename must validate ({literal_path}): {e}")
            });
            let canonical = uri.to_canonical_string();
            assert!(
                canonical.contains("%25"),
                "canonical file URI must percent-encode literal '%': {canonical}"
            );
            let reparsed = DataURI::parse(&canonical)
                .unwrap_or_else(|e| panic!("canonical URI must reparse ({canonical}): {e}"));
            assert_eq!(reparsed, uri);
            assert_eq!(reparsed.to_canonical_string(), canonical);
        }

        // Single-encoded CR/control chars in raw file:// URIs must still be rejected.
        assert_eq!(
            DataURI::parse("file:///mnt/data/slope_10%0dB.tif"),
            Err(DataUriError::EncodedUnsafeCharacter)
        );
        // Dot segments in file:// URIs must be rejected.
        assert!(DataURI::parse("file:///safe/./etc/passwd").is_err());
        assert!(DataURI::parse("file:///safe/%2e/etc/passwd").is_err());
        assert!(DataURI::parse("file:///safe/%252e/etc/passwd").is_err());

        // Non-absolute / bare-root / dot-segment OS paths must fail validate().
        for bad_path in [
            "foo/bar.tif",
            "C:rel.tif",
            "C:",
            "/",
            "/a/./b.tif",
            "/a/../b.tif",
        ] {
            let uri = DataURI::File {
                path: PathBuf::from(bad_path),
            };
            assert!(
                uri.validate().is_err(),
                "DataURI::validate must reject {bad_path}"
            );
        }
    }
}
