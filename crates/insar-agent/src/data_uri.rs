//! Unified Control Plane data addressing primitive (`DataURI`).

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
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

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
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
        match scheme.as_str() {
            "file" => parse_file(rest),
            "s3" => parse_s3(rest),
            "https" => parse_https(rest),
            "ssh" => parse_ssh(rest),
            "gee" => parse_gee(rest),
            _ => Err(DataUriError::UnsupportedScheme(scheme)),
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
                let raw = path.to_string_lossy().replace('\\', "/");
                if raw.starts_with('/') {
                    format!("file://{raw}")
                } else {
                    format!("file:///{raw}")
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

fn reject_traversal(path: &str) -> Result<(), DataUriError> {
    if path.split(['/', '\\']).any(|seg| seg == "..") {
        return Err(DataUriError::PathTraversal);
    }
    Ok(())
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
    if path_str == "/" || path_str.trim().is_empty() {
        return Err(DataUriError::Invalid {
            scheme: "file",
            reason: "path is empty",
        });
    }
    let normalized = path_str.replace('\\', "/");
    reject_traversal(&normalized)?;
    // Strip leading slash before Windows drive letters like `/C:/data/...`.
    let bytes = normalized.as_bytes();
    let final_path = if bytes.len() >= 4
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
        && bytes[3] == b'/'
    {
        PathBuf::from(&normalized[1..])
    } else {
        PathBuf::from(&normalized)
    };
    Ok(DataURI::File { path: final_path })
}

fn parse_s3(rest: &str) -> Result<DataURI, DataUriError> {
    let (main, query) = match rest.split_once('?') {
        Some((m, q)) => (m, Some(q)),
        None => (rest, None),
    };
    let main = main.split('#').next().unwrap_or(main);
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
    reject_traversal(key)?;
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
    reject_traversal(path_part)?;
    Ok(DataURI::Https {
        url: format!("https://{rest}"),
    })
}

fn parse_ssh(rest: &str) -> Result<DataURI, DataUriError> {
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
    reject_traversal(&remote_path)?;
    let (user, host_port) = match authority.split_once('@') {
        Some((u, hp)) => {
            if u.trim().is_empty() || u.contains(char::is_whitespace) {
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
    if host.trim().is_empty() || host.contains(char::is_whitespace) {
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
    reject_traversal(trimmed)?;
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

        let s3 = DataURI::parse("s3://copernicus-dem-30m/tile.tif?region=eu-central-1").unwrap();
        assert!(!s3.is_local());
        assert_eq!(
            s3.to_canonical_string(),
            "s3://copernicus-dem-30m/tile.tif?region=eu-central-1"
        );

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

        let gee = DataURI::parse("gee://COPERNICUS/S2_SR_HARMONIZED").unwrap();
        assert!(!gee.is_local());
        assert_eq!(
            gee.to_canonical_string(),
            "gee://COPERNICUS/S2_SR_HARMONIZED"
        );
    }

    #[test]
    fn rejects_invalid_and_traversal_uris() {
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
            DataURI::parse("s3://bucket/a/../secret"),
            Err(DataUriError::PathTraversal)
        );
        assert_eq!(
            DataURI::parse("https://example.org/a/../b"),
            Err(DataUriError::PathTraversal)
        );
        assert_eq!(
            DataURI::parse("ssh://host.example.org/a/../b"),
            Err(DataUriError::PathTraversal)
        );
        assert_eq!(
            DataURI::parse("gee://project/../secret"),
            Err(DataUriError::PathTraversal)
        );
        assert!(DataURI::parse("file://remote-host/share/file").is_err());
        assert!(DataURI::parse("ssh://host.example.org:0/tmp/x").is_err());
        assert!(DataURI::parse("ssh://host.example.org").is_err());
    }

    #[test]
    fn serde_roundtrip_preserves_variant_and_fields() {
        let uri = DataURI::S3 {
            bucket: "dem-bucket".to_owned(),
            key: "cog/dem.tif".to_owned(),
            endpoint: Some("https://s3.example.org".to_owned()),
            region: Some("us-west-2".to_owned()),
        };
        let json = serde_json::to_string(&uri).unwrap();
        let back: DataURI = serde_json::from_str(&json).unwrap();
        assert_eq!(uri, back);
    }
}
