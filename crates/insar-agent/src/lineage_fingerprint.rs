//! Fast deterministic lineage fingerprinter for small artifacts, multi-GB
//! scenes (`sampled_sha256_v1`), and Sentinel-1 `.SAFE` directories
//! (`safe_manifest_sha256_v1`).

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::geo_compute::{sha256_file_cancellable, GeoComputeError};

/// Files at or below 64 MiB receive a full streaming SHA-256 digest.
pub const FULL_HASH_THRESHOLD_BYTES: u64 = 64 * 1024 * 1024;

/// Each sampled window (head, middle, tail) reads 1 MiB (3 MiB total I/O).
pub const SAMPLE_WINDOW_BYTES: usize = 1024 * 1024;

const SAMPLED_SHA256_V1_DOMAIN: &[u8] = b"eostage-sampled-v1\0";
const SAFE_MANIFEST_SHA256_V1_DOMAIN: &[u8] = b"eostage-safe-manifest-v1\0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FingerprintStrategy {
    Sha256Full,
    SampledSha256V1,
    SafeManifestSha256V1,
    RemoteEtag,
}

impl FingerprintStrategy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sha256Full => "sha256_full",
            Self::SampledSha256V1 => "sampled_sha256_v1",
            Self::SafeManifestSha256V1 => "safe_manifest_sha256_v1",
            Self::RemoteEtag => "remote_etag",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactFingerprint {
    pub strategy: FingerprintStrategy,
    pub digest: String,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_sha256_cached: Option<String>,
}

fn check_cancelled(cancel_flag: Option<&AtomicBool>) -> Result<(), GeoComputeError> {
    if cancel_flag.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(GeoComputeError::Io(
            "cancelled during lineage fingerprinting".into(),
        ));
    }
    Ok(())
}

/// Computes the appropriate deterministic lineage fingerprint for a file or
/// `.SAFE` directory:
/// - `.SAFE` directory -> `safe_manifest_sha256_v1`
/// - Regular file `<= 64 MiB` -> `sha256_full`
/// - Regular file `> 64 MiB` -> `sampled_sha256_v1`
pub fn fingerprint_artifact(path: &Path) -> Result<ArtifactFingerprint, GeoComputeError> {
    fingerprint_artifact_cancellable(path, None)
}

/// Cancellable variant of [`fingerprint_artifact`].
pub fn fingerprint_artifact_cancellable(
    path: &Path,
    cancel_flag: Option<&AtomicBool>,
) -> Result<ArtifactFingerprint, GeoComputeError> {
    check_cancelled(cancel_flag)?;
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(GeoComputeError::SecurityRejected(format!(
            "cannot fingerprint symlink: {}",
            path.display()
        )));
    }
    if meta.is_dir() {
        return fingerprint_safe_directory(path, cancel_flag);
    }
    if !meta.is_file() {
        return Err(GeoComputeError::InvalidInput(format!(
            "cannot fingerprint non-regular path: {}",
            path.display()
        )));
    }
    let size_bytes = meta.len();
    if size_bytes <= FULL_HASH_THRESHOLD_BYTES {
        let digest = sha256_file_cancellable(path, cancel_flag)?;
        Ok(ArtifactFingerprint {
            strategy: FingerprintStrategy::Sha256Full,
            digest: digest.clone(),
            size_bytes,
            full_sha256_cached: Some(digest),
        })
    } else {
        fingerprint_file_sampled(path, cancel_flag)
    }
}

/// Computes `sampled_sha256_v1` using the canonical 1 MiB head/middle/tail
/// windows plus the exact 64-bit little-endian file byte length.
pub fn fingerprint_file_sampled(
    path: &Path,
    cancel_flag: Option<&AtomicBool>,
) -> Result<ArtifactFingerprint, GeoComputeError> {
    fingerprint_file_sampled_with_window(path, SAMPLE_WINDOW_BYTES, cancel_flag)
}

/// Parameterized helper for `sampled_sha256_v1` supporting custom window sizes
/// in unit tests while keeping the exact domain prefix and framing contract.
pub fn fingerprint_file_sampled_with_window(
    path: &Path,
    window_bytes: usize,
    cancel_flag: Option<&AtomicBool>,
) -> Result<ArtifactFingerprint, GeoComputeError> {
    if window_bytes == 0 {
        return Err(GeoComputeError::InvalidInput(
            "sampled fingerprint window_bytes must be > 0".into(),
        ));
    }
    check_cancelled(cancel_flag)?;
    let link_meta = fs::symlink_metadata(path)?;
    if link_meta.file_type().is_symlink() {
        return Err(GeoComputeError::SecurityRejected(format!(
            "cannot fingerprint symlink: {}",
            path.display()
        )));
    }
    if !link_meta.is_file() {
        return Err(GeoComputeError::InvalidInput(format!(
            "cannot fingerprint non-regular path: {}",
            path.display()
        )));
    }
    let mut file = File::open(path)?;
    let size_bytes = file.metadata()?.len();

    let mut hasher = Sha256::new();
    hasher.update(SAMPLED_SHA256_V1_DOMAIN);
    hasher.update(size_bytes.to_le_bytes());

    let read_len = size_bytes.min(window_bytes as u64) as usize;
    if read_len > 0 {
        let read_len_u64 = read_len as u64;
        let head_offset = 0_u64;
        let mid_offset = (size_bytes / 2).min(size_bytes.saturating_sub(read_len_u64));
        let tail_offset = size_bytes.saturating_sub(read_len_u64);

        let mut buf = vec![0u8; read_len];
        for offset in [head_offset, mid_offset, tail_offset] {
            check_cancelled(cancel_flag)?;
            file.seek(SeekFrom::Start(offset))?;
            file.read_exact(&mut buf)?;
            hasher.update(&buf);
        }
    }

    Ok(ArtifactFingerprint {
        strategy: FingerprintStrategy::SampledSha256V1,
        digest: format!("{:x}", hasher.finalize()),
        size_bytes,
        full_sha256_cached: None,
    })
}

/// Computes deterministic `safe_manifest_sha256_v1` over a `.SAFE` directory:
/// - Rejects symlinks inside the `.SAFE` tree.
/// - Requires `manifest.safe` at the directory root and hashes its full content.
/// - Hashes all sorted POSIX relative paths + file sizes.
/// - Hashes `annotation/*.xml` in full and `measurement/*.tif(f)` using the
///   size-adaptive fast fingerprinter (`sha256_full` or `sampled_sha256_v1`).
pub fn fingerprint_safe_directory(
    safe_dir: &Path,
    cancel_flag: Option<&AtomicBool>,
) -> Result<ArtifactFingerprint, GeoComputeError> {
    check_cancelled(cancel_flag)?;
    let dir_meta = fs::symlink_metadata(safe_dir)?;
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return Err(GeoComputeError::SecurityRejected(
            "SAFE target must be a real directory (not a symlink)".into(),
        ));
    }

    let manifest_path = safe_dir.join("manifest.safe");
    let manifest_meta = fs::symlink_metadata(&manifest_path).map_err(|_| {
        GeoComputeError::InvalidInput("SAFE directory is missing manifest.safe".into())
    })?;
    if manifest_meta.file_type().is_symlink() || !manifest_meta.is_file() {
        return Err(GeoComputeError::SecurityRejected(
            "manifest.safe must be a regular file".into(),
        ));
    }

    let mut entries: BTreeMap<String, (PathBuf, u64)> = BTreeMap::new();
    let mut stack = vec![safe_dir.to_path_buf()];
    let mut total_bytes: u64 = 0;

    while let Some(dir) = stack.pop() {
        check_cancelled(cancel_flag)?;
        let mut children: Vec<PathBuf> = fs::read_dir(&dir)?
            .map(|entry_res| entry_res.map(|entry| entry.path()))
            .collect::<Result<Vec<_>, _>>()?;
        children.sort();
        for child in children {
            let meta = fs::symlink_metadata(&child)?;
            if meta.file_type().is_symlink() {
                return Err(GeoComputeError::SecurityRejected(format!(
                    "SAFE directory contains forbidden symlink: {}",
                    child.display()
                )));
            }
            if meta.is_dir() {
                stack.push(child);
            } else if meta.is_file() {
                let rel = child
                    .strip_prefix(safe_dir)
                    .map_err(|err| GeoComputeError::Io(err.to_string()))?
                    .to_string_lossy()
                    .replace('\\', "/");
                let len = meta.len();
                total_bytes = total_bytes.saturating_add(len);
                entries.insert(rel, (child, len));
            }
        }
    }

    let manifest_sha = sha256_file_cancellable(&manifest_path, cancel_flag)?;
    let mut hasher = Sha256::new();
    hasher.update(SAFE_MANIFEST_SHA256_V1_DOMAIN);
    hasher.update(manifest_sha.as_bytes());
    hasher.update(b"\0");

    for (rel, (abs_path, size_bytes)) in &entries {
        check_cancelled(cancel_flag)?;
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        hasher.update(size_bytes.to_le_bytes());

        let lower = rel.to_ascii_lowercase();
        if lower.starts_with("annotation/") && lower.ends_with(".xml") {
            let xml_sha = sha256_file_cancellable(abs_path, cancel_flag)?;
            hasher.update(b"xml:");
            hasher.update(xml_sha.as_bytes());
        } else if lower.starts_with("measurement/")
            && (lower.ends_with(".tiff") || lower.ends_with(".tif"))
        {
            let fp = fingerprint_artifact_cancellable(abs_path, cancel_flag)?;
            hasher.update(b"meas:");
            hasher.update(fp.strategy.as_str().as_bytes());
            hasher.update(b":");
            hasher.update(fp.digest.as_bytes());
        }
        hasher.update(b"\0");
    }

    Ok(ArtifactFingerprint {
        strategy: FingerprintStrategy::SafeManifestSha256V1,
        digest: format!("{:x}", hasher.finalize()),
        size_bytes: total_bytes,
        full_sha256_cached: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::AtomicU64;

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "eostage-fp-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn small_file_uses_sha256_full_and_matches_streaming_hash() {
        let dir = temp_dir("small");
        let file = dir.join("scene_meta.json");
        fs::write(&file, b"{\"band\":\"VV\"}").unwrap();

        let fp = fingerprint_artifact(&file).unwrap();
        assert_eq!(fp.strategy, FingerprintStrategy::Sha256Full);
        assert_eq!(fp.size_bytes, 13);
        assert_eq!(fp.digest, crate::geo_compute::sha256_file(&file).unwrap());
        assert_eq!(fp.full_sha256_cached.as_deref(), Some(fp.digest.as_str()));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sampled_sha256_v1_is_deterministic_length_sensitive_and_detects_head_mid_tail_tampering() {
        let dir = temp_dir("sampled");
        let path = dir.join("large_scene.bin");

        // Create a 65 MiB file (> 64 MiB threshold) via set_len + targeted writes
        // so it uses minimal disk blocks while exercising the real 1 MiB windows.
        let size: u64 = FULL_HASH_THRESHOLD_BYTES + 1024 * 1024;
        {
            let mut f = File::create(&path).unwrap();
            f.set_len(size).unwrap();
            f.seek(SeekFrom::Start(0)).unwrap();
            f.write_all(b"HEAD-MARKER").unwrap();
            f.seek(SeekFrom::Start(size / 2 + 16)).unwrap();
            f.write_all(b"MID-MARKER").unwrap();
            f.seek(SeekFrom::Start(size - 16)).unwrap();
            f.write_all(b"TAIL-MARKER").unwrap();
            f.sync_all().unwrap();
        }

        let fp1 = fingerprint_artifact(&path).unwrap();
        let fp2 = fingerprint_artifact(&path).unwrap();
        assert_eq!(fp1.strategy, FingerprintStrategy::SampledSha256V1);
        assert_eq!(fp1.size_bytes, size);
        assert_eq!(fp1.digest, fp2.digest);
        assert_eq!(fp1.digest.len(), 64);

        // 1. Head tamper detection
        {
            let mut f = fs::OpenOptions::new().write(true).open(&path).unwrap();
            f.seek(SeekFrom::Start(4)).unwrap();
            f.write_all(b"X").unwrap();
        }
        let fp_head = fingerprint_artifact(&path).unwrap();
        assert_ne!(fp_head.digest, fp1.digest);

        // Restore head
        {
            let mut f = fs::OpenOptions::new().write(true).open(&path).unwrap();
            f.seek(SeekFrom::Start(4)).unwrap();
            f.write_all(b"-").unwrap();
        }
        assert_eq!(fingerprint_artifact(&path).unwrap().digest, fp1.digest);

        // 2. Middle tamper detection
        {
            let mut f = fs::OpenOptions::new().write(true).open(&path).unwrap();
            f.seek(SeekFrom::Start(size / 2 + 16)).unwrap();
            f.write_all(b"Z").unwrap();
        }
        let fp_mid = fingerprint_artifact(&path).unwrap();
        assert_ne!(fp_mid.digest, fp1.digest);

        // Restore middle
        {
            let mut f = fs::OpenOptions::new().write(true).open(&path).unwrap();
            f.seek(SeekFrom::Start(size / 2 + 16)).unwrap();
            f.write_all(b"M").unwrap();
        }
        assert_eq!(fingerprint_artifact(&path).unwrap().digest, fp1.digest);

        // 3. Tail tamper detection
        {
            let mut f = fs::OpenOptions::new().write(true).open(&path).unwrap();
            f.seek(SeekFrom::Start(size - 16)).unwrap();
            f.write_all(b"Q").unwrap();
        }
        let fp_tail = fingerprint_artifact(&path).unwrap();
        assert_ne!(fp_tail.digest, fp1.digest);

        // 4. Byte-length sensitivity (same zero bytes at head/mid/tail, different length)
        let len_a = dir.join("zeros_a.bin");
        let len_b = dir.join("zeros_b.bin");
        File::create(&len_a)
            .unwrap()
            .set_len(FULL_HASH_THRESHOLD_BYTES + 4096)
            .unwrap();
        File::create(&len_b)
            .unwrap()
            .set_len(FULL_HASH_THRESHOLD_BYTES + 8192)
            .unwrap();
        let fp_a = fingerprint_artifact(&len_a).unwrap();
        let fp_b = fingerprint_artifact(&len_b).unwrap();
        assert_ne!(fp_a.digest, fp_b.digest);

        // 5. Cooperative cancellation
        let cancelled = AtomicBool::new(true);
        assert!(fingerprint_artifact_cancellable(&path, Some(&cancelled)).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn safe_manifest_sha256_v1_is_deterministic_and_detects_manifest_and_measurement_tampering() {
        let dir = temp_dir("safe");
        let safe = dir.join("S1A_IW_SLC__1SDV_TEST.SAFE");
        fs::create_dir_all(safe.join("annotation")).unwrap();
        fs::create_dir_all(safe.join("measurement")).unwrap();
        fs::write(safe.join("manifest.safe"), b"<xfdu:XFDU>v1</xfdu:XFDU>").unwrap();
        fs::write(
            safe.join("annotation/s1a-iw1-slc-vv.xml"),
            b"<product><numberOfSamples>2048</numberOfSamples></product>",
        )
        .unwrap();
        fs::write(
            safe.join("measurement/s1a-iw1-slc-vv.tiff"),
            b"TIFF-DATA-V1",
        )
        .unwrap();

        let fp1 = fingerprint_artifact(&safe).unwrap();
        let fp2 = fingerprint_artifact(&safe).unwrap();
        assert_eq!(fp1.strategy, FingerprintStrategy::SafeManifestSha256V1);
        assert_eq!(fp1.digest, fp2.digest);
        assert!(fp1.size_bytes > 0);

        // Tamper manifest.safe
        fs::write(safe.join("manifest.safe"), b"<xfdu:XFDU>v2</xfdu:XFDU>").unwrap();
        let fp_manifest = fingerprint_artifact(&safe).unwrap();
        assert_ne!(fp_manifest.digest, fp1.digest);

        // Restore manifest, tamper measurement TIFF
        fs::write(safe.join("manifest.safe"), b"<xfdu:XFDU>v1</xfdu:XFDU>").unwrap();
        fs::write(
            safe.join("measurement/s1a-iw1-slc-vv.tiff"),
            b"TIFF-DATA-V2",
        )
        .unwrap();
        let fp_meas = fingerprint_artifact(&safe).unwrap();
        assert_ne!(fp_meas.digest, fp1.digest);

        // Missing manifest.safe must error
        let broken_safe = dir.join("BROKEN.SAFE");
        fs::create_dir_all(&broken_safe).unwrap();
        assert!(fingerprint_artifact(&broken_safe).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_file_and_directory_symlinks_fail_closed() {
        let dir = temp_dir("symlink-reject");
        let real_file = dir.join("real.tif");
        fs::write(&real_file, b"real raster bytes").unwrap();
        let file_link = dir.join("link.tif");
        std::os::unix::fs::symlink(&real_file, &file_link).unwrap();

        let err_artifact = fingerprint_artifact_cancellable(&file_link, None).unwrap_err();
        assert!(matches!(err_artifact, GeoComputeError::SecurityRejected(_)));

        let err_sampled = fingerprint_file_sampled_with_window(&file_link, 16, None).unwrap_err();
        assert!(matches!(err_sampled, GeoComputeError::SecurityRejected(_)));

        let safe = dir.join("S1A_LINK.SAFE");
        fs::create_dir_all(safe.join("measurement")).unwrap();
        fs::write(safe.join("manifest.safe"), b"<xfdu/>").unwrap();
        std::os::unix::fs::symlink(&real_file, safe.join("measurement/s1a.tiff")).unwrap();
        let err_safe = fingerprint_safe_directory(&safe, None).unwrap_err();
        assert!(matches!(err_safe, GeoComputeError::SecurityRejected(_)));

        let _ = fs::remove_dir_all(&dir);
    }
}
