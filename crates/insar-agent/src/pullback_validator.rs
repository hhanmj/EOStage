//! Lightweight pullback validator (`PullbackValidator`) enforcing TB-scale data gravity.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::compute_target::contains_shell_metachar;

pub const PULLBACK_MANIFEST_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_MAX_PULLBACK_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_QUICKLOOK_PNG_BYTES: u64 = 512 * 1024;
pub const MAX_QUICKLOOK_PNG_DIM: u32 = 2048;
pub const MAX_DERIVED_H5_BYTES: u64 = 128 * 1024 * 1024;

const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
const DENYLIST_EXTS: &[&str] = &[
    "slc", "rslc", "cslc", "zip", "safe", "tar", "gz", "tgz", "bz2", "xz", "nc", "raw", "bin",
    "img",
];
const ALLOWLIST_EXTS: &[&str] = &[
    "json", "txt", "cfg", "yaml", "yml", "png", "tif", "tiff", "vrt", "csv", "log",
];
const ALLOWED_DERIVED_H5: &[&str] = &["velocity.h5", "temporalcoherence.h5"];

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum PullbackValidationError {
    #[error("unsupported version {0}")]
    UnsupportedSchemaVersion(u32),
    #[error("unsafe path '{0}': {1}")]
    UnsafePath(String, String),
    #[error("disallowed extension: '{0}'")]
    DisallowedExtension(String),
    #[error("duplicate path: '{0}'")]
    DuplicatePath(String),
    #[error("invalid SHA-256: '{0}'")]
    InvalidSha256(String),
    #[error("total size {actual} exceeds cap {limit}")]
    TotalSizeCapExceeded { actual: u64, limit: u64 },
    #[error("PNG '{path}' size {actual} exceeds {limit}")]
    QuicklookPngTooLarge {
        path: String,
        actual: u64,
        limit: u64,
    },
    #[error("invalid PNG '{path}': {reason}")]
    InvalidPng { path: String, reason: String },
    #[error("symlink rejected: '{0}'")]
    SymlinkRejected(String),
    #[error("size mismatch '{path}': {expected} != {actual}")]
    SizeMismatch {
        path: String,
        expected: u64,
        actual: u64,
    },
    #[error("SHA-256 mismatch '{path}': {expected} != {actual}")]
    ChecksumMismatch {
        path: String,
        expected: String,
        actual: String,
    },
    #[error("I/O error: {0}")]
    Io(String),
}

use PullbackValidationError as E;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PullbackFileEntry {
    pub rel_path: String,
    pub byte_size: u64,
    pub sha256: String,
    #[serde(default)]
    pub is_quicklook_png: bool,
    #[serde(default)]
    pub allow_derived_h5: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PullbackManifest {
    pub schema_version: u32,
    pub run_id: String,
    pub files: Vec<PullbackFileEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PullbackPolicy {
    pub max_total_bytes: u64,
    pub max_quicklook_png_bytes: u64,
    pub max_quicklook_png_dim: u32,
}

impl Default for PullbackPolicy {
    fn default() -> Self {
        Self {
            max_total_bytes: DEFAULT_MAX_PULLBACK_BYTES,
            max_quicklook_png_bytes: MAX_QUICKLOOK_PNG_BYTES,
            max_quicklook_png_dim: MAX_QUICKLOOK_PNG_DIM,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPullbackFile {
    pub rel_path: String,
    pub byte_size: u64,
    pub sha256: String,
    pub png_dimensions: Option<(u32, u32)>,
}

#[derive(Debug, Clone, Default)]
pub struct PullbackValidator {
    policy: PullbackPolicy,
}

impl PullbackValidator {
    pub fn new(policy: PullbackPolicy) -> Self {
        Self { policy }
    }
    pub fn policy(&self) -> PullbackPolicy {
        self.policy
    }

    pub fn validate_entry(&self, e: &PullbackFileEntry) -> Result<(), E> {
        validate_pullback_rel_path(&e.rel_path)?;
        if e.sha256.len() != 64 || !e.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(E::InvalidSha256(e.rel_path.clone()));
        }
        let name = e.rel_path.rsplit('/').next().unwrap_or(&e.rel_path);
        let lower = name.to_ascii_lowercase();
        let ext = name
            .rsplit_once('.')
            .map(|(_, x)| x.to_ascii_lowercase())
            .unwrap_or_default();
        if DENYLIST_EXTS.contains(&ext.as_str()) {
            return Err(E::DisallowedExtension(e.rel_path.clone()));
        }
        if matches!(ext.as_str(), "h5" | "he5" | "hdf5") {
            if !(e.allow_derived_h5
                && ALLOWED_DERIVED_H5.contains(&lower.as_str())
                && e.byte_size <= MAX_DERIVED_H5_BYTES)
            {
                return Err(E::DisallowedExtension(e.rel_path.clone()));
            }
        } else if !ALLOWLIST_EXTS.contains(&ext.as_str()) {
            return Err(E::DisallowedExtension(e.rel_path.clone()));
        }
        if (ext == "png" || e.is_quicklook_png) && e.byte_size > self.policy.max_quicklook_png_bytes
        {
            return Err(E::QuicklookPngTooLarge {
                path: e.rel_path.clone(),
                actual: e.byte_size,
                limit: self.policy.max_quicklook_png_bytes,
            });
        }
        Ok(())
    }

    pub fn validate_manifest(&self, m: &PullbackManifest) -> Result<u64, E> {
        if m.schema_version != PULLBACK_MANIFEST_SCHEMA_VERSION {
            return Err(E::UnsupportedSchemaVersion(m.schema_version));
        }
        let mut seen = BTreeSet::new();
        let mut total = 0u64;
        for e in &m.files {
            self.validate_entry(e)?;
            if !seen.insert(e.rel_path.as_str()) {
                return Err(E::DuplicatePath(e.rel_path.clone()));
            }
            total = total
                .checked_add(e.byte_size)
                .ok_or(E::TotalSizeCapExceeded {
                    actual: u64::MAX,
                    limit: self.policy.max_total_bytes,
                })?;
            if total > self.policy.max_total_bytes {
                return Err(E::TotalSizeCapExceeded {
                    actual: total,
                    limit: self.policy.max_total_bytes,
                });
            }
        }
        Ok(total)
    }

    pub fn verify_pulled_file(
        &self,
        e: &PullbackFileEntry,
        path: &Path,
    ) -> Result<VerifiedPullbackFile, E> {
        self.validate_entry(e)?;
        let meta = fs::symlink_metadata(path).map_err(|err| E::Io(err.to_string()))?;
        if meta.file_type().is_symlink() {
            return Err(E::SymlinkRejected(e.rel_path.clone()));
        }
        if !meta.is_file() {
            return Err(E::UnsafePath(e.rel_path.clone(), "not a file".to_owned()));
        }
        let actual_size = meta.len();
        if actual_size > self.policy.max_total_bytes {
            return Err(E::TotalSizeCapExceeded {
                actual: actual_size,
                limit: self.policy.max_total_bytes,
            });
        }
        if actual_size != e.byte_size {
            return Err(E::SizeMismatch {
                path: e.rel_path.clone(),
                expected: e.byte_size,
                actual: actual_size,
            });
        }
        let bytes = fs::read(path).map_err(|err| E::Io(err.to_string()))?;
        let mut h = Sha256::new();
        h.update(&bytes);
        let actual_sha = format!("{:x}", h.finalize());
        if !actual_sha.eq_ignore_ascii_case(&e.sha256) {
            return Err(E::ChecksumMismatch {
                path: e.rel_path.clone(),
                expected: e.sha256.to_ascii_lowercase(),
                actual: actual_sha,
            });
        }
        let is_png = e.is_quicklook_png || e.rel_path.to_ascii_lowercase().ends_with(".png");
        let png_dimensions = if is_png {
            if bytes.len() as u64 > self.policy.max_quicklook_png_bytes {
                return Err(E::QuicklookPngTooLarge {
                    path: e.rel_path.clone(),
                    actual: bytes.len() as u64,
                    limit: self.policy.max_quicklook_png_bytes,
                });
            }
            Some(validate_png_header(
                &e.rel_path,
                &bytes,
                self.policy.max_quicklook_png_dim,
            )?)
        } else {
            None
        };
        Ok(VerifiedPullbackFile {
            rel_path: e.rel_path.clone(),
            byte_size: actual_size,
            sha256: actual_sha,
            png_dimensions,
        })
    }
}

pub fn validate_pullback_rel_path(rel: &str) -> Result<(), E> {
    if rel.is_empty()
        || rel.starts_with(['/', '\\'])
        || rel.contains(['\\', '\0'])
        || rel.contains("//")
        || rel.chars().any(char::is_control)
        || contains_shell_metachar(rel)
        || (rel.len() >= 2 && rel.as_bytes()[1] == b':')
    {
        return Err(E::UnsafePath(
            rel.to_owned(),
            "unsafe or absolute path".to_owned(),
        ));
    }
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.starts_with('-') {
            return Err(E::UnsafePath(
                rel.to_owned(),
                format!("invalid segment '{seg}'"),
            ));
        }
        if seg.to_ascii_lowercase().ends_with(".safe") {
            return Err(E::DisallowedExtension(rel.to_owned()));
        }
    }
    Ok(())
}

fn validate_png_header(rel: &str, bytes: &[u8], max_dim: u32) -> Result<(u32, u32), E> {
    if bytes.len() < 24 || bytes[..8] != PNG_SIG || &bytes[12..16] != b"IHDR" {
        return Err(E::InvalidPng {
            path: rel.to_owned(),
            reason: "invalid PNG/IHDR".to_owned(),
        });
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if w == 0 || h == 0 || w > max_dim || h > max_dim {
        return Err(E::InvalidPng {
            path: rel.to_owned(),
            reason: format!("{w}x{h} out of bounds"),
        });
    }
    Ok((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(b: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(b);
        format!("{:x}", h.finalize())
    }
    fn entry(rel: &str, size: u64, digest: String, png: bool, h5: bool) -> PullbackFileEntry {
        PullbackFileEntry {
            rel_path: rel.to_owned(),
            byte_size: size,
            sha256: digest,
            is_quicklook_png: png,
            allow_derived_h5: h5,
        }
    }
    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut d = Vec::with_capacity(33);
        d.extend_from_slice(&PNG_SIG);
        d.extend_from_slice(&13u32.to_be_bytes());
        d.extend_from_slice(b"IHDR");
        d.extend_from_slice(&w.to_be_bytes());
        d.extend_from_slice(&h.to_be_bytes());
        d.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
        d
    }

    #[test]
    fn rejects_raw_sar_traversal_and_oversized_totals() {
        let v = PullbackValidator::default();
        let s = "a".repeat(64);
        for bad in [
            "a.slc",
            "b.rslc",
            "c.zip",
            "S1A.SAFE/manifest.safe",
            "NISAR_L1_RSLC.h5",
        ] {
            assert!(matches!(
                v.validate_entry(&entry(bad, 64, s.clone(), false, false)),
                Err(E::DisallowedExtension(_))
            ));
        }
        assert!(v
            .validate_entry(&entry("velocity.h5", 1024, s.clone(), false, true))
            .is_ok());
        for bad in ["../work/a.json", "/etc/a.json", "C:/a.txt", "qc\\a.json"] {
            assert!(matches!(
                validate_pullback_rel_path(bad),
                Err(E::UnsafePath(_, _))
            ));
        }
        let big = PullbackManifest {
            schema_version: 1,
            run_id: "r1".to_owned(),
            files: vec![
                entry("a.tif", 200 * 1024 * 1024, s.clone(), false, false),
                entry("b.tif", 100 * 1024 * 1024, s, false, false),
            ],
        };
        assert!(matches!(
            v.validate_manifest(&big),
            Err(E::TotalSizeCapExceeded { .. })
        ));
    }

    #[test]
    fn verifies_sha256_png_header_size_and_symlinks() {
        let dir = std::env::temp_dir().join(format!("eostage_pb_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let v = PullbackValidator::default();
        let bytes = png(512, 256);
        let p = dir.join("qc.png");
        fs::write(&p, &bytes).unwrap();
        let e = entry("qc.png", bytes.len() as u64, sha(&bytes), true, false);
        assert_eq!(
            v.verify_pulled_file(&e, &p).unwrap().png_dimensions,
            Some((512, 256))
        );
        let bad = dir.join("bad.png");
        fs::write(&bad, b"not-a-valid-png-header-bytes").unwrap();
        assert!(matches!(
            v.verify_pulled_file(
                &entry(
                    "bad.png",
                    28,
                    sha(b"not-a-valid-png-header-bytes"),
                    true,
                    false
                ),
                &bad
            ),
            Err(E::InvalidPng { .. })
        ));
        assert!(matches!(
            v.validate_entry(&entry(
                "huge.png",
                MAX_QUICKLOOK_PNG_BYTES + 1,
                "b".repeat(64),
                true,
                false
            )),
            Err(E::QuicklookPngTooLarge { .. })
        ));
        #[cfg(unix)]
        {
            let link = dir.join("link.png");
            std::os::unix::fs::symlink(&p, &link).unwrap();
            assert!(matches!(
                v.verify_pulled_file(&e, &link),
                Err(E::SymlinkRejected(_))
            ));
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
