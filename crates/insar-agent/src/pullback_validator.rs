//! Lightweight pullback validator (`PullbackValidator`) enforcing TB-scale data gravity.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

pub const PULLBACK_MANIFEST_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_MAX_PULLBACK_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_QUICKLOOK_PNG_BYTES: u64 = 512 * 1024;
pub const MAX_QUICKLOOK_PNG_DIM: u32 = 2048;
pub const MAX_DERIVED_H5_BYTES: u64 = 128 * 1024 * 1024;
pub const MIN_PNG_BYTES: usize = 45;

const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
const DENYLIST_EXTS: &[&str] = &[
    "slc", "rslc", "cslc", "zip", "safe", "tar", "gz", "tgz", "bz2", "xz", "nc", "raw", "bin",
    "img",
];
const ALLOWLIST_EXTS: &[&str] = &[
    "json", "txt", "cfg", "yaml", "yml", "png", "tif", "tiff", "vrt", "csv", "log",
];
const ALLOWED_DERIVED_H5: &[&str] = &[
    "velocity.h5",
    "temporalcoherence.h5",
    "geo_velocity.h5",
    "geo_temporalcoherence.h5",
];
const WINDOWS_RESERVED_STEMS: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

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
        let suffixes: Vec<&str> = lower.split('.').skip(1).collect();
        let Some(&ext) = suffixes.last() else {
            return Err(E::DisallowedExtension(e.rel_path.clone()));
        };
        // Reject any denylisted suffix anywhere in compound filenames (e.g. `.slc.tif`, `.tar.gz.log`).
        if suffixes.iter().any(|s| DENYLIST_EXTS.contains(s)) {
            return Err(E::DisallowedExtension(e.rel_path.clone()));
        }
        // Reject intermediate HDF5 suffixes (e.g. `raw.h5.tif`).
        if suffixes[..suffixes.len() - 1]
            .iter()
            .any(|s| matches!(*s, "h5" | "he5" | "hdf5"))
        {
            return Err(E::DisallowedExtension(e.rel_path.clone()));
        }
        if matches!(ext, "h5" | "he5" | "hdf5") {
            if !(e.allow_derived_h5
                && ALLOWED_DERIVED_H5.contains(&lower.as_str())
                && e.byte_size <= MAX_DERIVED_H5_BYTES)
            {
                return Err(E::DisallowedExtension(e.rel_path.clone()));
            }
        } else if !ALLOWLIST_EXTS.contains(&ext) {
            return Err(E::DisallowedExtension(e.rel_path.clone()));
        }
        if ext == "png" || e.is_quicklook_png {
            if e.byte_size < MIN_PNG_BYTES as u64 {
                return Err(E::InvalidPng {
                    path: e.rel_path.clone(),
                    reason: format!("PNG byte_size {} < {MIN_PNG_BYTES}", e.byte_size),
                });
            }
            if e.byte_size > self.policy.max_quicklook_png_bytes {
                return Err(E::QuicklookPngTooLarge {
                    path: e.rel_path.clone(),
                    actual: e.byte_size,
                    limit: self.policy.max_quicklook_png_bytes,
                });
            }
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

    /// Verifies a pulled file under `root`, walking every intermediate directory
    /// component from `root` to reject intermediate symlinks.
    pub fn verify_pulled_file_under_root(
        &self,
        root: &Path,
        e: &PullbackFileEntry,
    ) -> Result<VerifiedPullbackFile, E> {
        self.validate_entry(e)?;
        let root_meta = fs::symlink_metadata(root).map_err(|err| E::Io(err.to_string()))?;
        if root_meta.file_type().is_symlink() {
            return Err(E::SymlinkRejected(root.display().to_string()));
        }
        let mut cur = root.to_path_buf();
        for seg in e.rel_path.split('/') {
            cur.push(seg);
            let m = fs::symlink_metadata(&cur).map_err(|err| E::Io(err.to_string()))?;
            if m.file_type().is_symlink() {
                return Err(E::SymlinkRejected(e.rel_path.clone()));
            }
        }
        self.verify_pulled_file(e, &cur)
    }

    pub fn verify_pulled_file(
        &self,
        e: &PullbackFileEntry,
        path: &Path,
    ) -> Result<VerifiedPullbackFile, E> {
        self.validate_entry(e)?;
        // Check intermediate directory components matching `e.rel_path` for symlinks.
        let depth = e.rel_path.split('/').count();
        let mut ancestor = Some(path);
        for _ in 0..depth {
            if let Some(p) = ancestor {
                let m = fs::symlink_metadata(p).map_err(|err| E::Io(err.to_string()))?;
                if m.file_type().is_symlink() {
                    return Err(E::SymlinkRejected(e.rel_path.clone()));
                }
                ancestor = p.parent();
            }
        }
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
        || rel.starts_with('/')
        || rel.ends_with('/')
        || rel.contains("//")
        || !rel
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'))
    {
        return Err(E::UnsafePath(
            rel.to_owned(),
            "unsafe, non-portable, or absolute path".to_owned(),
        ));
    }
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.starts_with('-') || seg.ends_with('.')
        {
            return Err(E::UnsafePath(
                rel.to_owned(),
                format!("invalid segment '{seg}'"),
            ));
        }
        let lower = seg.to_ascii_lowercase();
        let stem = lower.split('.').next().unwrap_or(&lower);
        if WINDOWS_RESERVED_STEMS.contains(&stem) {
            return Err(E::UnsafePath(
                rel.to_owned(),
                format!("Windows reserved device name '{seg}'"),
            ));
        }
        if lower.ends_with(".safe") {
            return Err(E::DisallowedExtension(rel.to_owned()));
        }
    }
    Ok(())
}

fn validate_png_header(rel: &str, bytes: &[u8], max_dim: u32) -> Result<(u32, u32), E> {
    if bytes.len() < MIN_PNG_BYTES
        || bytes[..8] != PNG_SIG
        || bytes[8..12] != 13u32.to_be_bytes()
        || &bytes[12..16] != b"IHDR"
        || bytes[bytes.len() - 12..bytes.len() - 8] != 0u32.to_be_bytes()
        || &bytes[bytes.len() - 8..bytes.len() - 4] != b"IEND"
    {
        return Err(E::InvalidPng {
            path: rel.to_owned(),
            reason: "invalid PNG/IHDR/IEND structure".to_owned(),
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
        let mut d = Vec::with_capacity(45);
        d.extend_from_slice(&PNG_SIG);
        d.extend_from_slice(&13u32.to_be_bytes());
        d.extend_from_slice(b"IHDR");
        d.extend_from_slice(&w.to_be_bytes());
        d.extend_from_slice(&h.to_be_bytes());
        d.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
        d.extend_from_slice(&0u32.to_be_bytes());
        d.extend_from_slice(b"IEND");
        d.extend_from_slice(&[0xAE, 0x42, 0x60, 0x82]);
        d
    }

    #[test]
    fn rejects_raw_sar_compound_exts_traversal_windows_reserved_and_oversized_totals() {
        let v = PullbackValidator::default();
        let s = "a".repeat(64);
        for bad in [
            "a.slc",
            "b.rslc",
            "c.zip",
            "S1A.SAFE/manifest.safe",
            "NISAR_L1_RSLC.h5",
            // P1-4: compound SAR/archive extensions
            "20260101.slc.tif",
            "burst.rslc.tif",
            "t042.cslc.tif",
            "raw.h5.tif",
            "stack.tar.gz.log",
        ] {
            assert!(
                matches!(
                    v.validate_entry(&entry(bad, 64, s.clone(), false, false)),
                    Err(E::DisallowedExtension(_))
                ),
                "expected DisallowedExtension for {bad}"
            );
        }
        assert!(v
            .validate_entry(&entry("velocity.h5", 1024, s.clone(), false, true))
            .is_ok());

        for bad in [
            "../work/a.json",
            "/etc/a.json",
            "C:/a.txt",
            "qc\\a.json",
            // P1-4: NTFS ADS, Windows reserved names, spaces, wildcards, percent-encoding
            "qc/report.txt:stream.json",
            "qc/NUL.json",
            "CON.png",
            "qc/com1.log",
            "qc/my file.json",
            "qc/*.tif",
            "qc/%2e%2e/a.json",
        ] {
            assert!(
                matches!(validate_pullback_rel_path(bad), Err(E::UnsafePath(_, _))),
                "expected UnsafePath for {bad}"
            );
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
    fn verifies_sha256_png_header_size_and_symlinks_including_intermediate_dirs() {
        let dir = std::env::temp_dir().join(format!("eostage_pb_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let v = PullbackValidator::default();
        let bytes = png(512, 256);
        assert_eq!(bytes.len(), 45);
        let p = dir.join("qc.png");
        fs::write(&p, &bytes).unwrap();
        let e = entry("qc.png", bytes.len() as u64, sha(&bytes), true, false);
        assert_eq!(
            v.verify_pulled_file_under_root(&dir, &e)
                .unwrap()
                .png_dimensions,
            Some((512, 256))
        );

        // P2-2: Reject truncated < 45-byte PNG and bogus IHDR length.
        assert!(matches!(
            v.validate_entry(&entry("tiny.png", 24, "b".repeat(64), true, false)),
            Err(E::InvalidPng { .. })
        ));
        let mut bad_ihdr = png(512, 256);
        bad_ihdr[8..12].copy_from_slice(&99u32.to_be_bytes());
        let bad_p = dir.join("bad_ihdr.png");
        fs::write(&bad_p, &bad_ihdr).unwrap();
        assert!(matches!(
            v.verify_pulled_file(
                &entry(
                    "bad_ihdr.png",
                    bad_ihdr.len() as u64,
                    sha(&bad_ihdr),
                    true,
                    false
                ),
                &bad_p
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

            // P1-4: Intermediate directory symlink rejected.
            let outside =
                std::env::temp_dir().join(format!("eostage_pb_out_{}", std::process::id()));
            let _ = fs::remove_dir_all(&outside);
            fs::create_dir_all(&outside).unwrap();
            fs::write(outside.join("qc.png"), &bytes).unwrap();
            let sub_link = dir.join("subdir");
            std::os::unix::fs::symlink(&outside, &sub_link).unwrap();
            let sub_e = entry(
                "subdir/qc.png",
                bytes.len() as u64,
                sha(&bytes),
                true,
                false,
            );
            assert!(matches!(
                v.verify_pulled_file_under_root(&dir, &sub_e),
                Err(E::SymlinkRejected(_))
            ));
            assert!(matches!(
                v.verify_pulled_file(&sub_e, &sub_link.join("qc.png")),
                Err(E::SymlinkRejected(_))
            ));
            let _ = fs::remove_dir_all(&outside);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn allows_geo_velocity_and_blocks_raw_slc() {
        let (v, d) = (PullbackValidator::default(), "a".repeat(64));
        let mk = |files| PullbackManifest {
            schema_version: PULLBACK_MANIFEST_SCHEMA_VERSION,
            run_id: "r".into(),
            files,
        };
        let ok = mk(vec![
            entry("derived/geo_velocity.h5", 4 << 20, d.clone(), false, true),
            entry(
                "derived/geo_temporalCoherence.h5",
                2 << 20,
                d.clone(),
                false,
                true,
            ),
            entry("qc/coherence_mean.png", 64 << 10, d.clone(), true, false),
        ]);
        assert_eq!(v.validate_manifest(&ok).unwrap(), (6 << 20) + (64 << 10));
        for f in [
            "a.slc",
            "a.rslc",
            "b.cslc",
            "s.safe",
            "derived/ifgramStack.h5",
        ] {
            assert!(matches!(
                v.validate_manifest(&mk(vec![entry(f, 1024, d.clone(), false, false)])),
                Err(E::DisallowedExtension(_))
            ));
        }
    }
}
