use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use insar_core::{
    plan_desktop_target, plan_sar_catalog_target as plan_core_sar_catalog_target, ContractError,
    DesktopProductFamily, DesktopProductLayout, DownloadLayout,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::disk_guard::{FreeSpaceProbe, VolumeSpace};
use crate::safe_promotion::{
    promote_verified_closed_artifact, PromotionError, PromotionOutcome, VerifiedClosedArtifact,
};
#[cfg(test)]
use crate::safe_promotion::{
    promote_verified_closed_with_failpoint_for_test, SafePromotionTestFailpoint,
};
use crate::{verify_file_checksum, ChecksumError, ExpectedChecksum};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilePreparation {
    SkipComplete { bytes: u64 },
    FinalizePart { bytes: u64 },
    Resume { offset: u64 },
    Restart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolvedPartContext {
    RecoveredAfterRestart,
    CurrentExecution,
}

#[derive(Debug, Error)]
pub enum DownloadFileError {
    #[error("下载目标路径无效")]
    InvalidTarget(#[source] ContractError),
    #[error("无法访问下载文件")]
    Filesystem(#[source] std::io::Error),
    #[error("下载文件大小校验失败")]
    IntegrityMismatch,
    #[error("下载文件准备状态无效")]
    InvalidPreparation,
    #[error("下载文件恢复状态需要人工处理")]
    RecoveryRequired,
    #[error("无法安全替换下载文件")]
    SafePromotionFailed,
    #[error("下载操作已取消")]
    Cancelled,
}

impl DownloadFileError {
    pub fn code(&self) -> &str {
        match self {
            Self::InvalidTarget(error) => &error.code,
            Self::IntegrityMismatch => "DL002",
            Self::Cancelled => "DL001",
            Self::Filesystem(_)
            | Self::InvalidPreparation
            | Self::RecoveryRequired
            | Self::SafePromotionFailed => "DL005",
        }
    }

    pub fn reason_zh(&self) -> &'static str {
        match self {
            Self::InvalidTarget(_) => "下载目标文件名或目录布局无效。",
            Self::Filesystem(_) => "无法读取或写入下载目录，请检查目录权限和磁盘状态。",
            Self::IntegrityMismatch => "下载文件大小与预期不一致，未生成最终文件。",
            Self::InvalidPreparation => "下载文件状态已变化，请重新检查后重试。",
            Self::RecoveryRequired => "下载文件恢复状态需要人工处理，已保留现有恢复证据。",
            Self::SafePromotionFailed => "无法安全替换下载文件，已保留可恢复文件。",
            Self::Cancelled => "下载已中断，已保留 .part 文件，可继续断点续传。",
        }
    }
}

impl From<std::io::Error> for DownloadFileError {
    fn from(error: std::io::Error) -> Self {
        Self::Filesystem(error)
    }
}

pub fn plan_download_target(
    output_root: &Path,
    layout: &DownloadLayout,
    file_name: &str,
) -> Result<PathBuf, DownloadFileError> {
    let (family, desktop_layout) = match layout {
        DownloadLayout::Direct => (DesktopProductFamily::Sentinel1, DesktopProductLayout::Flat),
        DownloadLayout::Sentinel1Slc => (
            DesktopProductFamily::Sentinel1,
            DesktopProductLayout::ProductSubdirectory,
        ),
        DownloadLayout::SentinelOrbitAuxPoeorb => (
            DesktopProductFamily::Orbit,
            DesktopProductLayout::ProductSubdirectory,
        ),
        DownloadLayout::SarDatasetProcessing => {
            return Err(DownloadFileError::InvalidTarget(
                ContractError::new(
                    "V3_INVALID_TARGET_PATH",
                    "generic SAR layout requires dataset metadata",
                    serde_json::Map::new(),
                )
                .expect("empty target-path context is safe"),
            ));
        }
    };
    plan_desktop_target(output_root, file_name, family, desktop_layout)
        .map_err(DownloadFileError::InvalidTarget)
}

pub fn plan_sar_catalog_target(
    output_root: &Path,
    dataset: &str,
    processing_level: &str,
    file_name: &str,
) -> Result<PathBuf, DownloadFileError> {
    plan_core_sar_catalog_target(output_root, dataset, processing_level, file_name)
        .map_err(DownloadFileError::InvalidTarget)
}

pub fn part_path(destination: &Path) -> PathBuf {
    let mut value = destination.as_os_str().to_os_string();
    value.push(".part");
    PathBuf::from(value)
}

/// Returns the verified completed byte count on disk for `destination`'s `.part` file,
/// reporting `total_segmented_written()` for pre-allocated segmented `.part` files.
pub fn part_completed_bytes(destination: &Path) -> u64 {
    let size = fs::metadata(part_path(destination))
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    if let Some(meta) = PartMetaCheckpoint::load(destination) {
        if let Some(seg) = meta.segmented.as_ref() {
            if meta.is_incomplete_segmented(size) {
                return meta.total_segmented_written();
            }
            if meta.is_segmented_complete() && meta.file_len == size && size > 0 {
                return size;
            }
            if size == 0 && seg.is_valid_partition() {
                return non_sparse_segmented_bytes_on_disk(destination, seg);
            }
            return 0;
        }
    }
    size
}

/// Sums verified on-disk bytes across `.part.seg-<start>` temp files for a non-sparse checkpoint.
pub(crate) fn non_sparse_segmented_bytes_on_disk(
    destination: &Path,
    seg: &SegmentedProgressMeta,
) -> u64 {
    seg.segments
        .iter()
        .map(|entry| {
            let max_len = entry.end.saturating_sub(entry.start);
            let disk_len = fs::metadata(segment_temp_part_path(destination, entry.start))
                .map(|m| m.len())
                .unwrap_or(0);
            entry.written.min(disk_len).min(max_len)
        })
        .sum()
}

/// Returns `true` when every segment temp file for a completed non-sparse checkpoint exists on disk
/// with at least `entry.end - entry.start` bytes.
pub(crate) fn all_non_sparse_segments_present(
    destination: &Path,
    seg: &SegmentedProgressMeta,
) -> bool {
    seg.is_valid_partition()
        && seg.segments.iter().all(|entry| {
            let expected = entry.end.saturating_sub(entry.start);
            fs::metadata(segment_temp_part_path(destination, entry.start))
                .is_ok_and(|m| m.is_file() && m.len() >= expected)
        })
}

fn has_any_non_sparse_segment_file(destination: &Path, seg: &SegmentedProgressMeta) -> bool {
    seg.is_valid_partition()
        && seg.segments.iter().any(|entry| {
            entry.written > 0 && segment_temp_part_path(destination, entry.start).exists()
        })
}

pub fn inspect_destination(
    destination: &Path,
    expected_size: Option<u64>,
) -> Result<FilePreparation, DownloadFileError> {
    if let Some(metadata) = optional_file_metadata(destination)? {
        let size = metadata.len();
        // Downloader D3: only a known expected size can prove an existing
        // file complete; an unknown size used to skip any file, even an empty
        // one.
        if expected_size == Some(size) {
            return Ok(FilePreparation::SkipComplete { bytes: size });
        }
    }

    let part = part_path(destination);
    let Some(metadata) = optional_file_metadata(&part)? else {
        cleanup_segment_temp_files(destination);
        PartMetaCheckpoint::clear(destination);
        return Ok(FilePreparation::Restart);
    };
    let size = metadata.len();
    let part_meta = PartMetaCheckpoint::load(destination);
    if let Some(meta) = part_meta.as_ref() {
        if let Some(seg) = meta.segmented.as_ref() {
            if meta.is_incomplete_segmented(size) {
                return Ok(FilePreparation::Resume {
                    offset: meta.total_segmented_written(),
                });
            }
            // Non-sparse sequential fallback keeps `.part` at 0 bytes while storing
            // segment bytes inside `.part.seg-<start>` files until final merge.
            if size == 0
                && expected_size.is_none_or(|expected| seg.total_length == expected)
                && (has_any_non_sparse_segment_file(destination, seg)
                    || (meta.is_segmented_complete()
                        && all_non_sparse_segments_present(destination, seg)))
            {
                return Ok(FilePreparation::Resume {
                    offset: non_sparse_segmented_bytes_on_disk(destination, seg),
                });
            }
            if !meta.is_segmented_complete() || meta.file_len != size {
                PartMetaCheckpoint::clear(destination);
                cleanup_segment_temp_files(destination);
                return Ok(FilePreparation::Restart);
            }
        }
    }
    match expected_size {
        Some(expected) if size == expected => Ok(FilePreparation::FinalizePart { bytes: size }),
        Some(expected) if size > expected => {
            fs::remove_file(part)?;
            PartMetaCheckpoint::clear(destination);
            Ok(FilePreparation::Restart)
        }
        _ if size > 0 => Ok(FilePreparation::Resume { offset: size }),
        _ => {
            PartMetaCheckpoint::clear(destination);
            Ok(FilePreparation::Restart)
        }
    }
}

/// Discards a `.part` whose recorded context cannot be trusted: the bytes and
/// the sidecar are removed so the transfer restarts from zero.
fn discard_unverified_part(destination: &Path) -> Result<(), DownloadFileError> {
    let part = part_path(destination);
    match fs::remove_file(&part) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(DownloadFileError::Filesystem(error)),
    }
    cleanup_segment_temp_files(destination);
    PartMetaCheckpoint::clear(destination);
    Ok(())
}

/// SHA-256 of the first `len` bytes of `path` (`len` is normally the file size).
fn sha256_of_prefix(path: &Path, len: u64) -> Result<String, DownloadFileError> {
    let mut file = File::open(path)?;
    let mut remaining = len;
    let mut digest = Sha256::new();
    let mut buffer = vec![0_u8; 1024 * 1024];
    while remaining > 0 {
        let limit = usize::try_from(remaining.min(buffer.len() as u64)).unwrap_or(buffer.len());
        let read = file.read(&mut buffer[..limit])?;
        if read == 0 {
            return Err(DownloadFileError::RecoveryRequired);
        }
        Sha256::update(&mut digest, &buffer[..read]);
        remaining -= read as u64;
    }
    let mut hex = String::with_capacity(64);
    for byte in digest.finalize() {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

/// Strict preparation for a recovered destination (checksum-verified resumable
/// downloads). A `.part` is only resumed or finalized when its recorded sidecar
/// proves it belongs to this transfer: matching URL digest, length, mtime,
/// remote size and Provider checksum, and either a matching streamed SHA-256 or
/// a Provider checksum that will verify the completed file. Anything else is
/// discarded and restarted; an unverified `.part` is never promoted.
pub fn inspect_destination_verified(
    destination: &Path,
    expected_size: Option<u64>,
    checksum: Option<&ExpectedChecksum>,
    url_sha256: &str,
) -> Result<FilePreparation, DownloadFileError> {
    if let Some(metadata) = optional_file_metadata(destination)? {
        let size = metadata.len();
        if expected_size.is_none_or(|expected| expected == size) {
            if let Some(checksum) = checksum {
                if verify_file_checksum(destination, checksum).is_ok() {
                    return Ok(FilePreparation::SkipComplete { bytes: size });
                }
            } else if expected_size == Some(size) {
                return Ok(FilePreparation::SkipComplete { bytes: size });
            }
        }
    }

    let part = part_path(destination);
    let Some(metadata) = optional_file_metadata(&part)? else {
        cleanup_segment_temp_files(destination);
        PartMetaCheckpoint::clear(destination);
        return Ok(FilePreparation::Restart);
    };
    let size = metadata.len();
    if size == 0 {
        // Check for a valid non-sparse sequential segmented resume sidecar before discarding.
        if let Some(meta) = PartMetaCheckpoint::load(destination) {
            let mtime_matches =
                file_mtime_tuple(&metadata) == Some((meta.mtime_secs, meta.mtime_nanos));
            let current_checksum =
                checksum.map(|c| (c.algorithm().name().to_owned(), c.value().to_owned()));
            let strong_validator = meta
                .etag
                .as_deref()
                .is_some_and(crate::resolved_part_checkpoint::strong_etag);
            let checksum_backed_lm_validator = checksum.is_some()
                && meta
                    .last_modified
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(crate::resolved_part_checkpoint::canonical_http_date);
            if mtime_matches
                && meta.file_len == 0
                && meta.url_sha256 == url_sha256
                && meta.expected_checksum == current_checksum
                && (strong_validator || checksum_backed_lm_validator)
                && meta.segmented.as_ref().is_some_and(|seg| {
                    expected_size.is_none_or(|e| seg.total_length == e)
                        && (has_any_non_sparse_segment_file(destination, seg)
                            || (meta.is_segmented_complete()
                                && all_non_sparse_segments_present(destination, seg)))
                })
                && (checksum.is_some() || meta.expected_size.is_some())
            {
                let offset = meta.segmented.as_ref().map_or(0, |seg| {
                    non_sparse_segmented_bytes_on_disk(destination, seg)
                });
                return Ok(FilePreparation::Resume { offset });
            }
        }
        discard_unverified_part(destination)?;
        return Ok(FilePreparation::Restart);
    }

    // The sidecar must exist and describe exactly this transfer.
    let Some(meta) = PartMetaCheckpoint::load(destination) else {
        discard_unverified_part(destination)?;
        return Ok(FilePreparation::Restart);
    };
    let mtime_matches = file_mtime_tuple(&metadata) == Some((meta.mtime_secs, meta.mtime_nanos));
    if meta.url_sha256 != url_sha256 || meta.file_len != size || !mtime_matches {
        discard_unverified_part(destination)?;
        return Ok(FilePreparation::Restart);
    }
    let segmented_meta = meta.segmented.as_ref();
    if let Some(seg) = segmented_meta {
        if !seg.is_valid_partition() {
            discard_unverified_part(destination)?;
            return Ok(FilePreparation::Restart);
        }
    }
    if meta.expected_size.is_some()
        && expected_size.is_some()
        && meta.expected_size != expected_size
    {
        discard_unverified_part(destination)?;
        return Ok(FilePreparation::Restart);
    }
    // The remote size can come from the request or from the sidecar: a
    // multi-asset granule carries no UI size, so the length learned from the
    // HTTP `Content-Length` was recorded in the sidecar at download start. A
    // full-length `.part` must be classified as complete either way, never as
    // a `Resume { offset: len }` that would trigger a 416 Range response.
    let effective_expected = expected_size.or(meta.expected_size);
    if effective_expected.is_some_and(|expected| size > expected) {
        discard_unverified_part(destination)?;
        return Ok(FilePreparation::Restart);
    }
    let current_checksum = checksum.map(|checksum| {
        (
            checksum.algorithm().name().to_owned(),
            checksum.value().to_owned(),
        )
    });
    if meta.expected_checksum != current_checksum {
        discard_unverified_part(destination)?;
        return Ok(FilePreparation::Restart);
    }

    if let Some(seg) = segmented_meta {
        if effective_expected.is_some_and(|expected| seg.total_length != expected) {
            discard_unverified_part(destination)?;
            return Ok(FilePreparation::Restart);
        }
        if meta.is_segmented_complete() && effective_expected == Some(size) {
            if let Some(checksum) = checksum {
                if verify_file_checksum(&part, checksum).is_ok() {
                    return Ok(FilePreparation::FinalizePart { bytes: size });
                }
                discard_unverified_part(destination)?;
                return Ok(FilePreparation::Restart);
            }
            if let Some(recorded) = meta.part_sha256.as_deref() {
                if sha256_of_prefix(&part, size).is_ok_and(|actual| actual == recorded) {
                    return Ok(FilePreparation::FinalizePart { bytes: size });
                }
                discard_unverified_part(destination)?;
                return Ok(FilePreparation::Restart);
            }
            let strong_validator = meta
                .etag
                .as_deref()
                .is_some_and(crate::resolved_part_checkpoint::strong_etag);
            if strong_validator && meta.expected_size == Some(size) {
                return Ok(FilePreparation::Resume { offset: size });
            }
            discard_unverified_part(destination)?;
            return Ok(FilePreparation::Restart);
        }
        let strong_validator = meta
            .etag
            .as_deref()
            .is_some_and(crate::resolved_part_checkpoint::strong_etag);
        let checksum_backed_lm_validator = checksum.is_some()
            && meta
                .last_modified
                .as_deref()
                .map(str::trim)
                .is_some_and(crate::resolved_part_checkpoint::canonical_http_date);
        if !(strong_validator || checksum_backed_lm_validator)
            || !meta.is_incomplete_segmented(size)
        {
            discard_unverified_part(destination)?;
            return Ok(FilePreparation::Restart);
        }
        if checksum.is_some() || meta.expected_size.is_some() {
            return Ok(FilePreparation::Resume {
                offset: meta.total_segmented_written(),
            });
        }
        discard_unverified_part(destination)?;
        return Ok(FilePreparation::Restart);
    }

    let recorded_stream_digest = meta.part_sha256.as_deref();
    if effective_expected == Some(size) {
        // A complete-length `.part` is only promoted when its bytes verify.
        if let Some(checksum) = checksum {
            if verify_file_checksum(&part, checksum).is_ok() {
                return Ok(FilePreparation::FinalizePart { bytes: size });
            }
            discard_unverified_part(destination)?;
            return Ok(FilePreparation::Restart);
        }
        if let Some(recorded) = recorded_stream_digest {
            if sha256_of_prefix(&part, size).is_ok_and(|actual| actual == recorded) {
                return Ok(FilePreparation::FinalizePart { bytes: size });
            }
        }
        discard_unverified_part(destination)?;
        return Ok(FilePreparation::Restart);
    }

    // Partial `.part`: a strict resume sends `If-Range` with the recorded
    // entity validator, so without a **strong** ETag the prefix can never be
    // proven to belong to the remote bytes: discard and restart from zero
    // instead of appending with an unprotected `Range` request.
    let strong_validator = meta
        .etag
        .as_deref()
        .is_some_and(crate::resolved_part_checkpoint::strong_etag);
    if !strong_validator {
        discard_unverified_part(destination)?;
        return Ok(FilePreparation::Restart);
    }

    // Resume only when the recorded stream digest matches the bytes actually
    // on disk, or when a Provider checksum will verify the completed file
    // before promotion.
    if let Some(recorded) = recorded_stream_digest {
        if sha256_of_prefix(&part, size).is_ok_and(|actual| actual == recorded) {
            return Ok(FilePreparation::Resume { offset: size });
        }
        discard_unverified_part(destination)?;
        return Ok(FilePreparation::Restart);
    }
    if checksum.is_some() {
        return Ok(FilePreparation::Resume { offset: size });
    }
    discard_unverified_part(destination)?;
    Ok(FilePreparation::Restart)
}

pub fn inspect_resolved_destination(
    destination: &Path,
    expected_size: Option<u64>,
    checksum: Option<&ExpectedChecksum>,
    part_context: ResolvedPartContext,
) -> Result<FilePreparation, DownloadFileError> {
    if let Some(metadata) = optional_file_metadata(destination)? {
        let size = metadata.len();
        if expected_size.is_some_and(|expected| expected != size) {
            return Err(DownloadFileError::IntegrityMismatch);
        }
        verify_resolved_checksum(destination, checksum)?;
        return Ok(FilePreparation::SkipComplete { bytes: size });
    }

    let part = part_path(destination);
    let Some(metadata) = optional_file_metadata(&part)? else {
        cleanup_segment_temp_files(destination);
        PartMetaCheckpoint::clear(destination);
        return Ok(FilePreparation::Restart);
    };
    let size = metadata.len();
    if size == 0 {
        if let Some(meta) = PartMetaCheckpoint::load(destination) {
            if let Some(seg) = meta.segmented.as_ref() {
                if expected_size.is_none_or(|expected| seg.total_length == expected)
                    && (has_any_non_sparse_segment_file(destination, seg)
                        || (meta.is_segmented_complete()
                            && all_non_sparse_segments_present(destination, seg)))
                {
                    let offset = non_sparse_segmented_bytes_on_disk(destination, seg);
                    return Ok(match (part_context, checksum.is_some()) {
                        (ResolvedPartContext::CurrentExecution, _)
                        | (ResolvedPartContext::RecoveredAfterRestart, true) => {
                            FilePreparation::Resume { offset }
                        }
                        (ResolvedPartContext::RecoveredAfterRestart, false) => {
                            PartMetaCheckpoint::clear(destination);
                            cleanup_segment_temp_files(destination);
                            FilePreparation::Restart
                        }
                    });
                }
            }
        }
        PartMetaCheckpoint::clear(destination);
        cleanup_segment_temp_files(destination);
        return Ok(FilePreparation::Restart);
    }
    if expected_size.is_some_and(|expected| size > expected) {
        return Err(DownloadFileError::IntegrityMismatch);
    }
    let part_meta = PartMetaCheckpoint::load(destination);
    if let Some(meta) = part_meta.as_ref() {
        if meta.segmented.is_some() {
            if meta.is_incomplete_segmented(size) {
                return Ok(match (part_context, checksum.is_some()) {
                    (ResolvedPartContext::CurrentExecution, _)
                    | (ResolvedPartContext::RecoveredAfterRestart, true) => {
                        FilePreparation::Resume {
                            offset: meta.total_segmented_written(),
                        }
                    }
                    (ResolvedPartContext::RecoveredAfterRestart, false) => FilePreparation::Restart,
                });
            }
            if !meta.is_segmented_complete() || meta.file_len != size {
                cleanup_segment_temp_files(destination);
                PartMetaCheckpoint::clear(destination);
                return Ok(FilePreparation::Restart);
            }
        }
    }
    if expected_size == Some(size) {
        if checksum.is_some() {
            verify_resolved_checksum(&part, checksum)?;
            return Ok(FilePreparation::FinalizePart { bytes: size });
        }
        return Ok(match part_context {
            ResolvedPartContext::CurrentExecution => FilePreparation::FinalizePart { bytes: size },
            ResolvedPartContext::RecoveredAfterRestart => FilePreparation::Restart,
        });
    }
    Ok(match (part_context, checksum.is_some()) {
        (ResolvedPartContext::CurrentExecution, _)
        | (ResolvedPartContext::RecoveredAfterRestart, true) => {
            FilePreparation::Resume { offset: size }
        }
        (ResolvedPartContext::RecoveredAfterRestart, false) => FilePreparation::Restart,
    })
}

fn verify_resolved_checksum(
    path: &Path,
    checksum: Option<&ExpectedChecksum>,
) -> Result<(), DownloadFileError> {
    let Some(checksum) = checksum else {
        return Ok(());
    };
    verify_file_checksum(path, checksum).map_err(|error| match error {
        ChecksumError::Io(error) => DownloadFileError::Filesystem(error),
        ChecksumError::UnsupportedAlgorithm
        | ChecksumError::InvalidValue
        | ChecksumError::Mismatch => DownloadFileError::IntegrityMismatch,
    })
}

pub fn open_part_for_transfer(
    destination: &Path,
    preparation: FilePreparation,
) -> Result<File, DownloadFileError> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    let part = part_path(destination);
    match preparation {
        FilePreparation::Resume { offset } => {
            let file = open_part_append_nofollow(&part)?;
            let metadata = guarded_file_metadata(&file)?;
            if metadata.len() != offset {
                return Err(DownloadFileError::InvalidPreparation);
            }
            Ok(file)
        }
        FilePreparation::Restart => {
            PartMetaCheckpoint::clear(destination);
            let mut file = open_part_restart_nofollow(&part, true)?;
            guarded_file_metadata(&file)?;
            file.set_len(0)?;
            file.seek(SeekFrom::Start(0))?;
            Ok(file)
        }
        FilePreparation::SkipComplete { .. } | FilePreparation::FinalizePart { .. } => {
            Err(DownloadFileError::InvalidPreparation)
        }
    }
}

pub fn finalize_part(
    destination: &Path,
    expected_size: Option<u64>,
) -> Result<u64, DownloadFileError> {
    finalize_part_cancellable(destination, expected_size, None)
}

pub(crate) fn finalize_part_cancellable(
    destination: &Path,
    expected_size: Option<u64>,
    cancelled: Option<&(dyn Fn() -> bool + Sync)>,
) -> Result<u64, DownloadFileError> {
    finalize_part_with(destination, expected_size, None, |artifact, target| {
        promote_verified_closed_artifact(artifact, target, cancelled)
    })
}

pub(crate) fn finalize_part_with_sha256_cancellable(
    destination: &Path,
    expected_size: Option<u64>,
    source_sha256: &str,
    cancelled: Option<&(dyn Fn() -> bool + Sync)>,
) -> Result<u64, DownloadFileError> {
    finalize_part_with(
        destination,
        expected_size,
        Some(source_sha256),
        |artifact, target| promote_verified_closed_artifact(artifact, target, cancelled),
    )
}

/// Runs finalization through the D4A1 qualification failpoint seam.
///
/// This is an integration-test-only adapter. Production always uses
/// finalize_part, which invokes the operating-system promotion primitive.
#[cfg(test)]
pub(crate) fn finalize_part_with_failpoint_for_test(
    destination: &Path,
    expected_size: Option<u64>,
    failpoint: SafePromotionTestFailpoint,
) -> Result<u64, DownloadFileError> {
    finalize_part_with(destination, expected_size, None, |artifact, target| {
        promote_verified_closed_with_failpoint_for_test(artifact, target, failpoint)
    })
}

fn finalize_part_with(
    destination: &Path,
    expected_size: Option<u64>,
    source_sha256: Option<&str>,
    promote: impl FnOnce(VerifiedClosedArtifact, &Path) -> Result<PromotionOutcome, PromotionError>,
) -> Result<u64, DownloadFileError> {
    let part = part_path(destination);
    let metadata = optional_file_metadata(&part)?.ok_or(DownloadFileError::InvalidPreparation)?;
    let size = metadata.len();
    if expected_size.is_some_and(|expected| expected != size) {
        return Err(DownloadFileError::IntegrityMismatch);
    }

    let artifact = match source_sha256 {
        Some(source_sha256) => {
            VerifiedClosedArtifact::after_streaming_integrity(part, size, source_sha256.to_owned())
        }
        None => VerifiedClosedArtifact::after_finalization_verification(part, size),
    }
    .map_err(|err| match err {
        PromotionError::Cancelled => DownloadFileError::Cancelled,
        PromotionError::RecoveryRequired => DownloadFileError::RecoveryRequired,
        _ => DownloadFileError::SafePromotionFailed,
    })?;
    match promote(artifact, destination) {
        Ok(PromotionOutcome::Installed | PromotionOutcome::InstalledWithBackupResidue) => {
            PartMetaCheckpoint::clear(destination);
            Ok(size)
        }
        Err(PromotionError::Cancelled) => Err(DownloadFileError::Cancelled),
        Err(PromotionError::RecoveryRequired) => Err(DownloadFileError::RecoveryRequired),
        Err(_) => Err(DownloadFileError::SafePromotionFailed),
    }
}

/// Reuse the transfer's no-follow and single-link checks for local recovery evidence.
pub(crate) fn open_checked_download_read(path: &Path) -> Result<File, DownloadFileError> {
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(DownloadFileError::RecoveryRequired);
        }
    }
    if metadata.file_type().is_symlink() {
        return Err(DownloadFileError::RecoveryRequired);
    }
    let file = open_download_file_nofollow(path)?;
    guarded_file_metadata(&file)?;
    Ok(file)
}

pub(crate) fn open_checked_download_write(path: &Path) -> Result<File, DownloadFileError> {
    let file = open_part_restart_nofollow(path, false)?;
    guarded_file_metadata(&file)?;
    Ok(file)
}

fn optional_file_metadata(path: &Path) -> Result<Option<fs::Metadata>, DownloadFileError> {
    match open_download_file_nofollow(path) {
        Ok(file) => guarded_file_metadata(&file).map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(DownloadFileError::Filesystem(error)),
    }
}

fn guarded_file_metadata(file: &File) -> Result<fs::Metadata, DownloadFileError> {
    let metadata = file.metadata()?;
    if !metadata.is_file() || file_link_count(file)? != 1 {
        return Err(DownloadFileError::Filesystem(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "download path is not a single-link regular file",
        )));
    }
    Ok(metadata)
}

#[cfg(windows)]
fn open_download_file_nofollow(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;

    OpenOptions::new()
        .read(true)
        .share_mode(0x0000_0001 | 0x0000_0002 | 0x0000_0004)
        .custom_flags(0x0020_0000)
        .open(path)
}

#[cfg(windows)]
fn open_part_append_nofollow(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;

    OpenOptions::new()
        .read(true)
        .append(true)
        .share_mode(0x0000_0001)
        .custom_flags(0x0020_0000)
        .open(path)
}

#[cfg(windows)]
fn open_part_restart_nofollow(path: &Path, create: bool) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;

    OpenOptions::new()
        .create(create)
        .truncate(false)
        .read(true)
        .write(true)
        .share_mode(0x0000_0001)
        .custom_flags(0x0020_0000)
        .open(path)
}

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
fn open_download_file_nofollow(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    OpenOptions::new()
        .read(true)
        .custom_flags(download_o_nofollow())
        .open(path)
}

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
fn open_part_append_nofollow(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    OpenOptions::new()
        .read(true)
        .append(true)
        .custom_flags(download_o_nofollow())
        .open(path)
}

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
fn open_part_restart_nofollow(path: &Path, create: bool) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    OpenOptions::new()
        .create(create)
        .truncate(false)
        .read(true)
        .write(true)
        .custom_flags(download_o_nofollow())
        .open(path)
}

#[cfg(all(
    unix,
    not(any(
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
    ))
))]
fn open_download_file_nofollow(_path: &Path) -> std::io::Result<File> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "safe download file opening is unsupported on this Unix target",
    ))
}

#[cfg(all(
    unix,
    not(any(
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
    ))
))]
fn open_part_append_nofollow(path: &Path) -> std::io::Result<File> {
    open_download_file_nofollow(path)
}

#[cfg(all(
    unix,
    not(any(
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
    ))
))]
fn open_part_restart_nofollow(path: &Path, _create: bool) -> std::io::Result<File> {
    open_download_file_nofollow(path)
}

#[cfg(all(not(windows), not(unix)))]
fn open_download_file_nofollow(_path: &Path) -> std::io::Result<File> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "safe download file opening is unsupported",
    ))
}

#[cfg(all(not(windows), not(unix)))]
fn open_part_append_nofollow(_path: &Path) -> std::io::Result<File> {
    open_download_file_nofollow(_path)
}

#[cfg(all(not(windows), not(unix)))]
fn open_part_restart_nofollow(_path: &Path, _create: bool) -> std::io::Result<File> {
    open_download_file_nofollow(_path)
}

#[cfg(windows)]
fn file_link_count(file: &File) -> std::io::Result<u64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };

    let mut info = unsafe { std::mem::zeroed::<BY_HANDLE_FILE_INFORMATION>() };
    let succeeded = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) };
    if succeeded == 0 || info.dwFileAttributes & 0x0000_0400 != 0 {
        return Err(std::io::Error::other("unsafe download file identity"));
    }
    Ok(u64::from(info.nNumberOfLinks))
}

#[cfg(unix)]
fn file_link_count(file: &File) -> std::io::Result<u64> {
    use std::os::unix::fs::MetadataExt;

    Ok(file.metadata()?.nlink())
}

#[cfg(all(not(windows), not(unix)))]
fn file_link_count(_file: &File) -> std::io::Result<u64> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "download file identity is unsupported",
    ))
}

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
const fn download_o_nofollow() -> i32 {
    0x0000_8000
}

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
const fn download_o_nofollow() -> i32 {
    0x0002_0000
}

#[cfg(all(
    target_os = "android",
    any(target_arch = "arm", target_arch = "aarch64")
))]
const fn download_o_nofollow() -> i32 {
    0x0000_8000
}

#[cfg(all(
    target_os = "android",
    any(target_arch = "x86", target_arch = "x86_64")
))]
const fn download_o_nofollow() -> i32 {
    0x0002_0000
}

#[cfg(all(target_os = "android", target_arch = "riscv64"))]
const fn download_o_nofollow() -> i32 {
    0x0040_0000
}

#[cfg(any(target_os = "solaris", target_os = "illumos"))]
const fn download_o_nofollow() -> i32 {
    0x0002_0000
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd"
))]
const fn download_o_nofollow() -> i32 {
    0x0000_0100
}

/// 16 MiB sequential promotion buffer for transferring verified `.part` files from SSD staging.
pub const SSD_STAGING_COPY_BUFFER_BYTES: usize = 16 * 1024 * 1024;

/// Returns the `.part.meta.json` sidecar path associated with `destination`.
pub fn part_meta_path(destination: &Path) -> PathBuf {
    let mut os = OsString::from(part_path(destination).as_os_str());
    os.push(".meta.json");
    PathBuf::from(os)
}

/// Hashes a URL with SHA-256 so `.part.meta.json` never stores signed query parameters.
pub fn part_url_sha256(url: &str) -> String {
    let digest = Sha256::digest(url.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Canonicalizes presigned / time-limited download URLs before hashing so
/// mid-download token refreshes (Azure Blob SAS `st/se/sig`, AWS SigV4 `X-Amz-*`,
/// CloudFront `Expires/Policy/Signature/Key-Pair-Id`, GCS `X-Goog-*`) preserve
/// `.part.meta.json` identity while still distinguishing different assets/queries.
pub fn canonical_part_url_sha256(url: &str) -> String {
    let Ok(mut parsed) = reqwest::Url::parse(url) else {
        return part_url_sha256(url);
    };
    if !matches!(parsed.scheme(), "http" | "https") || parsed.query().is_none() {
        return part_url_sha256(url);
    }
    let pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let lower_keys: Vec<String> = pairs.iter().map(|(k, _)| k.to_ascii_lowercase()).collect();
    let host_lower = parsed
        .host_str()
        .map(|h| h.to_ascii_lowercase())
        .unwrap_or_default();

    let has_key = |needle: &str| lower_keys.iter().any(|k| k == needle);
    let is_azure_sas = host_lower.ends_with(".blob.core.windows.net")
        || (has_key("sig") && (has_key("se") || has_key("sv") || has_key("sr") || has_key("st")));
    let is_aws_sigv4 = lower_keys.iter().any(|k| k.starts_with("x-amz-"))
        || (has_key("awsaccesskeyid") && has_key("signature") && has_key("expires"));
    let is_cloudfront_signed =
        has_key("signature") && has_key("key-pair-id") && (has_key("expires") || has_key("policy"));
    let is_gcs_signed = lower_keys.iter().any(|k| k.starts_with("x-goog-"))
        || (has_key("googleaccessid") && has_key("signature") && has_key("expires"));

    if !is_azure_sas && !is_aws_sigv4 && !is_cloudfront_signed && !is_gcs_signed {
        return part_url_sha256(url);
    }

    let kept: Vec<(String, String)> = pairs
        .into_iter()
        .zip(lower_keys)
        .filter(|(_, lower)| {
            if is_azure_sas
                && matches!(
                    lower.as_str(),
                    "st" | "se"
                        | "sp"
                        | "sv"
                        | "sr"
                        | "sig"
                        | "skoid"
                        | "sktid"
                        | "skt"
                        | "ske"
                        | "sks"
                        | "skv"
                        | "si"
                        | "sip"
                        | "spr"
                        | "rsct"
                        | "rscd"
                        | "rsce"
                        | "rscl"
                        | "rscc"
                )
            {
                return false;
            }
            if is_aws_sigv4
                && (lower.starts_with("x-amz-")
                    || matches!(lower.as_str(), "awsaccesskeyid" | "signature" | "expires"))
            {
                return false;
            }
            if is_cloudfront_signed
                && matches!(
                    lower.as_str(),
                    "signature" | "key-pair-id" | "expires" | "policy"
                )
            {
                return false;
            }
            if is_gcs_signed
                && (lower.starts_with("x-goog-")
                    || matches!(lower.as_str(), "googleaccessid" | "signature" | "expires"))
            {
                return false;
            }
            true
        })
        .map(|(pair, _)| pair)
        .collect();

    parsed.set_fragment(None);
    if kept.is_empty() {
        parsed.set_query(None);
    } else {
        let mut serializer = parsed.query_pairs_mut();
        serializer.clear();
        for (k, v) in kept {
            serializer.append_pair(&k, &v);
        }
    }
    part_url_sha256(parsed.as_str())
}

/// Extracts `(secs, nanos)` modification timestamp from file metadata when available.
pub fn file_mtime_tuple(metadata: &fs::Metadata) -> Option<(u64, u32)> {
    let modified = metadata.modified().ok()?;
    let duration = modified.duration_since(UNIX_EPOCH).ok()?;
    Some((duration.as_secs(), duration.subsec_nanos()))
}

/// Byte progress of one segmented HTTP Range slice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentProgressEntry {
    pub start: u64,
    pub end: u64,
    pub written: u64,
}

impl SegmentProgressEntry {
    pub fn remaining(&self) -> u64 {
        self.end
            .saturating_sub(self.start.saturating_add(self.written))
    }

    pub fn next_offset(&self) -> u64 {
        self.start.saturating_add(self.written).min(self.end)
    }

    pub fn is_complete(&self) -> bool {
        self.start.saturating_add(self.written) >= self.end
    }
}

/// Segmented transfer bitmap / range progress stored inside `.part.meta.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentedProgressMeta {
    pub total_length: u64,
    pub segments: Vec<SegmentProgressEntry>,
}

impl SegmentedProgressMeta {
    /// Verifies that `segments` form a sorted-contiguous, non-overlapping partition of `[0, total_length)`
    /// with valid byte progress per entry.
    pub fn is_valid_partition(&self) -> bool {
        if self.total_length == 0 || self.segments.is_empty() {
            return false;
        }
        let mut sorted = self.segments.clone();
        sorted.sort_by_key(|seg| (seg.start, seg.end));
        let mut cursor = 0_u64;
        for seg in &sorted {
            if seg.start != cursor || seg.end <= seg.start || seg.written > seg.end - seg.start {
                return false;
            }
            cursor = seg.end;
        }
        cursor == self.total_length
    }
}

/// Fast-resume metadata checkpoint stored beside `.part` as `<destination>.part.meta.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartMetaCheckpoint {
    pub schema_version: u32,
    pub file_len: u64,
    pub mtime_secs: u64,
    pub mtime_nanos: u32,
    pub url_sha256: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub segmented: Option<SegmentedProgressMeta>,
    /// Remote total size the recorded transfer was committed to.
    #[serde(default)]
    pub expected_size: Option<u64>,
    /// Provider checksum (`algorithm`, lowercase hex `value`) the recorded
    /// transfer was verified against, when one was known at download start.
    #[serde(default)]
    pub expected_checksum: Option<(String, String)>,
    /// SHA-256 of the exact bytes the recorded transfer wrote into `.part`.
    #[serde(default)]
    pub part_sha256: Option<String>,
}

/// The verification context a `.part.meta.json` sidecar records at download
/// start so a later run can prove a recovered `.part` belongs to the same
/// verified transfer before resuming or promoting it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartVerificationContext {
    pub expected_size: Option<u64>,
    pub expected_checksum: Option<(String, String)>,
    pub part_sha256: Option<String>,
}

impl PartVerificationContext {
    /// Builds the context of an in-flight transfer from its expected size, the
    /// Provider checksum and (when the stream was hashed from byte zero) the
    /// running SHA-256 of the `.part` bytes written so far.
    pub fn for_transfer(
        expected_size: Option<u64>,
        checksum: Option<&ExpectedChecksum>,
        part_sha256: Option<String>,
    ) -> Self {
        Self {
            expected_size,
            expected_checksum: checksum.map(|checksum| {
                (
                    checksum.algorithm().name().to_owned(),
                    checksum.value().to_owned(),
                )
            }),
            part_sha256,
        }
    }
}

impl PartMetaCheckpoint {
    pub fn load(destination: &Path) -> Option<Self> {
        let raw = fs::read_to_string(part_meta_path(destination)).ok()?;
        let parsed: Self = serde_json::from_str(&raw).ok()?;
        (parsed.schema_version == 1).then_some(parsed)
    }

    pub fn save(&self, destination: &Path) -> Result<(), std::io::Error> {
        let path = part_meta_path(destination);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut temp_os = OsString::from(path.as_os_str());
        temp_os.push(".tmp");
        let temp_path = PathBuf::from(temp_os);
        let payload = serde_json::to_string(self)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&temp_path)?;
        file.write_all(payload.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp_path, &path)
    }

    pub fn clear(destination: &Path) {
        let _ = fs::remove_file(part_meta_path(destination));
    }

    /// Returns `true` when `.part` length, mtime, URL digest, and optional ETag match cleanly.
    pub fn matches_single_stream_resume(
        &self,
        part_metadata: &fs::Metadata,
        expected_part_len: u64,
        url_sha256: &str,
        etag: Option<&str>,
    ) -> bool {
        if self.segmented.is_some()
            || self.file_len != expected_part_len
            || part_metadata.len() != expected_part_len
            || self.url_sha256 != url_sha256
        {
            return false;
        }
        if file_mtime_tuple(part_metadata) != Some((self.mtime_secs, self.mtime_nanos)) {
            return false;
        }
        match (self.etag.as_deref(), etag) {
            (Some(saved), Some(current)) => saved == current,
            (None, None) => true,
            _ => false,
        }
    }

    pub fn total_segmented_written(&self) -> u64 {
        self.segmented.as_ref().map_or(0, |seg| {
            seg.segments
                .iter()
                .map(|entry| entry.written.min(entry.end.saturating_sub(entry.start)))
                .sum()
        })
    }

    pub fn is_incomplete_segmented(&self, part_len: u64) -> bool {
        let Some(seg) = &self.segmented else {
            return false;
        };
        seg.total_length == part_len
            && seg.is_valid_partition()
            && seg.segments.iter().any(|entry| !entry.is_complete())
    }

    pub fn is_segmented_complete(&self) -> bool {
        self.segmented.as_ref().is_some_and(|seg| {
            seg.is_valid_partition() && seg.segments.iter().all(SegmentProgressEntry::is_complete)
        })
    }
}

/// Builds and persists a `.part.meta.json` checkpoint that also records the
/// verification context (remote size, Provider checksum, streamed SHA-256).
pub fn save_part_meta_checkpoint_with_verification(
    destination: &Path,
    part_file: &File,
    url_sha256: &str,
    etag: Option<String>,
    last_modified: Option<String>,
    segmented: Option<SegmentedProgressMeta>,
    verification: &PartVerificationContext,
) -> Result<(), std::io::Error> {
    let metadata = part_file.metadata()?;
    let (mtime_secs, mtime_nanos) = file_mtime_tuple(&metadata).unwrap_or((0, 0));
    let checkpoint = PartMetaCheckpoint {
        schema_version: 1,
        file_len: metadata.len(),
        mtime_secs,
        mtime_nanos,
        url_sha256: url_sha256.to_owned(),
        etag,
        last_modified,
        segmented,
        expected_size: verification.expected_size,
        expected_checksum: verification.expected_checksum.clone(),
        part_sha256: verification.part_sha256.clone(),
    };
    checkpoint.save(destination)
}

/// Classified filesystem family for sparse-file and staging decisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilesystemKind {
    Apfs,
    Hfs,
    Ntfs,
    ReFs,
    Ext4,
    Xfs,
    Btrfs,
    F2fs,
    ExFat,
    Fat,
    Network,
    Other,
}

/// Detected capabilities of the volume hosting a download destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeCapabilities {
    pub kind: FilesystemKind,
    pub is_local: bool,
    pub supports_sparse: bool,
}

impl VolumeCapabilities {
    pub fn is_fast_sparse_local(self) -> bool {
        self.is_local && self.supports_sparse
    }
}

/// Active disk persistence strategy chosen for a download target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskStagingMode {
    /// Sparse-capable local volume using direct preallocated positional writes.
    DirectSparse,
    /// Non-sparse or slow target staged onto a sparse-capable local SSD first.
    AutoSsdStaging,
    /// Non-sparse target written via bounded-memory sequential segment temp files.
    SequentialExfatSafe,
}

/// Extra headroom floor (`4 GiB`) required on a local SSD before auto-staging a non-sparse target.
pub const EXFAT_STAGING_HEADROOM_FLOOR_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// Computes safe local SSD free space required to auto-stage `total_length` bytes (`1.5x + 4 GiB`).
pub fn required_ssd_staging_bytes(total_length: u64) -> u64 {
    total_length
        .saturating_add(total_length / 2)
        .saturating_add(EXFAT_STAGING_HEADROOM_FLOOR_BYTES)
}

/// Returns the nearest existing ancestor directory without following symlinks.
pub(crate) fn nearest_existing_ancestor(start: &Path) -> Option<PathBuf> {
    for candidate in start.ancestors() {
        let candidate = if candidate.as_os_str().is_empty() {
            Path::new(".")
        } else {
            candidate
        };
        match fs::symlink_metadata(candidate) {
            Ok(meta) => return meta.is_dir().then(|| candidate.to_path_buf()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        }
    }
    None
}

/// Pure macOS `statfs.f_fstypename` classifier so external ExFAT/FAT drives with
/// `MNT_LOCAL` are never treated as fast sparse local volumes.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) fn classify_macos_fstypename(name: &str, mnt_local: bool) -> VolumeCapabilities {
    let lower = name.trim().to_ascii_lowercase();
    match lower.as_str() {
        "apfs" => VolumeCapabilities {
            kind: FilesystemKind::Apfs,
            is_local: mnt_local,
            supports_sparse: mnt_local,
        },
        "hfs" => VolumeCapabilities {
            kind: FilesystemKind::Hfs,
            is_local: mnt_local,
            supports_sparse: mnt_local,
        },
        "exfat" => VolumeCapabilities {
            kind: FilesystemKind::ExFat,
            is_local: mnt_local,
            supports_sparse: false,
        },
        "msdos" | "fat" | "fat12" | "fat16" | "fat32" | "vfat" => VolumeCapabilities {
            kind: FilesystemKind::Fat,
            is_local: mnt_local,
            supports_sparse: false,
        },
        "smbfs" | "nfs" | "afpfs" | "webdav" | "cifs" => VolumeCapabilities {
            kind: FilesystemKind::Network,
            is_local: false,
            supports_sparse: false,
        },
        "ntfs" => VolumeCapabilities {
            kind: FilesystemKind::Ntfs,
            is_local: mnt_local,
            supports_sparse: false,
        },
        "tmpfs" => VolumeCapabilities {
            kind: FilesystemKind::Other,
            is_local: true,
            supports_sparse: true,
        },
        _ => VolumeCapabilities {
            kind: FilesystemKind::Other,
            is_local: mnt_local,
            supports_sparse: false,
        },
    }
}

/// Pure Windows `GetVolumeInformationW` filesystem name classifier.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn classify_windows_fsname(name: &str, is_remote: bool) -> VolumeCapabilities {
    if is_remote {
        return VolumeCapabilities {
            kind: FilesystemKind::Network,
            is_local: false,
            supports_sparse: false,
        };
    }
    let upper = name.trim().to_ascii_uppercase();
    match upper.as_str() {
        "NTFS" => VolumeCapabilities {
            kind: FilesystemKind::Ntfs,
            is_local: true,
            supports_sparse: true,
        },
        "REFS" => VolumeCapabilities {
            kind: FilesystemKind::ReFs,
            is_local: true,
            supports_sparse: true,
        },
        "EXFAT" => VolumeCapabilities {
            kind: FilesystemKind::ExFat,
            is_local: true,
            supports_sparse: false,
        },
        "FAT" | "FAT12" | "FAT16" | "FAT32" => VolumeCapabilities {
            kind: FilesystemKind::Fat,
            is_local: true,
            supports_sparse: false,
        },
        _ => VolumeCapabilities {
            kind: FilesystemKind::Other,
            is_local: true,
            supports_sparse: false,
        },
    }
}

/// Pure Linux `statfs.f_type` magic number classifier.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub(crate) fn classify_linux_fs_type(f_type: u64) -> VolumeCapabilities {
    const EXT4_SUPER_MAGIC: u64 = 0xef53;
    const BTRFS_SUPER_MAGIC: u64 = 0x9123_683e;
    const XFS_SUPER_MAGIC: u64 = 0x5846_5342;
    const F2FS_SUPER_MAGIC: u64 = 0xf2f5_2010;
    const ZFS_SUPER_MAGIC: u64 = 0x2fc1_2fc1;
    const TMPFS_MAGIC: u64 = 0x0102_1994;
    const OVERLAYFS_SUPER_MAGIC: u64 = 0x794c_7630;
    const EXFAT_SUPER_MAGIC: u64 = 0x2011_bab0;
    const MSDOS_SUPER_MAGIC: u64 = 0x4d44;
    const NFS_SUPER_MAGIC: u64 = 0x6969;
    const SMB_SUPER_MAGIC: u64 = 0x517b;
    const CIFS_SUPER_MAGIC: u64 = 0xff53_4d42;
    const SMB2_SUPER_MAGIC: u64 = 0xfe53_4d42;

    match f_type {
        EXT4_SUPER_MAGIC => VolumeCapabilities {
            kind: FilesystemKind::Ext4,
            is_local: true,
            supports_sparse: true,
        },
        XFS_SUPER_MAGIC => VolumeCapabilities {
            kind: FilesystemKind::Xfs,
            is_local: true,
            supports_sparse: true,
        },
        BTRFS_SUPER_MAGIC => VolumeCapabilities {
            kind: FilesystemKind::Btrfs,
            is_local: true,
            supports_sparse: true,
        },
        F2FS_SUPER_MAGIC => VolumeCapabilities {
            kind: FilesystemKind::F2fs,
            is_local: true,
            supports_sparse: true,
        },
        ZFS_SUPER_MAGIC | TMPFS_MAGIC | OVERLAYFS_SUPER_MAGIC => VolumeCapabilities {
            kind: FilesystemKind::Other,
            is_local: true,
            supports_sparse: true,
        },
        EXFAT_SUPER_MAGIC => VolumeCapabilities {
            kind: FilesystemKind::ExFat,
            is_local: true,
            supports_sparse: false,
        },
        MSDOS_SUPER_MAGIC => VolumeCapabilities {
            kind: FilesystemKind::Fat,
            is_local: true,
            supports_sparse: false,
        },
        NFS_SUPER_MAGIC | SMB_SUPER_MAGIC | CIFS_SUPER_MAGIC | SMB2_SUPER_MAGIC => {
            VolumeCapabilities {
                kind: FilesystemKind::Network,
                is_local: false,
                supports_sparse: false,
            }
        }
        _ => VolumeCapabilities {
            kind: FilesystemKind::Other,
            is_local: false,
            supports_sparse: false,
        },
    }
}

/// Probes the filesystem capabilities for `path` (falling back to the nearest existing ancestor).
pub fn probe_volume_capabilities(path: &Path) -> VolumeCapabilities {
    let target = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(path);
    let Some(existing) = nearest_existing_ancestor(target) else {
        return VolumeCapabilities {
            kind: FilesystemKind::Other,
            is_local: false,
            supports_sparse: false,
        };
    };
    probe_volume_capabilities_existing(&existing)
}

#[cfg(target_os = "macos")]
fn probe_volume_capabilities_existing(existing: &Path) -> VolumeCapabilities {
    use std::ffi::{CStr, CString};
    use std::os::unix::ffi::OsStrExt;
    let Ok(cpath) = CString::new(existing.as_os_str().as_bytes()) else {
        return VolumeCapabilities {
            kind: FilesystemKind::Other,
            is_local: false,
            supports_sparse: false,
        };
    };
    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: `cpath` is NUL-terminated and `statfs` initializes `info` on return 0.
    let info = unsafe {
        if libc::statfs(cpath.as_ptr(), info.as_mut_ptr()) != 0 {
            return VolumeCapabilities {
                kind: FilesystemKind::Other,
                is_local: false,
                supports_sparse: false,
            };
        }
        info.assume_init()
    };
    // SAFETY: `f_fstypename` is a NUL-terminated fixed C char array initialized by `statfs`.
    let fs_name = unsafe { CStr::from_ptr(info.f_fstypename.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    let mnt_local = info.f_flags & libc::MNT_LOCAL as u32 != 0;
    classify_macos_fstypename(&fs_name, mnt_local)
}

#[cfg(target_os = "linux")]
fn probe_volume_capabilities_existing(existing: &Path) -> VolumeCapabilities {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let Ok(cpath) = CString::new(existing.as_os_str().as_bytes()) else {
        return VolumeCapabilities {
            kind: FilesystemKind::Other,
            is_local: false,
            supports_sparse: false,
        };
    };
    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: `cpath` is NUL-terminated and `statfs` initializes `info` on return 0.
    let info = unsafe {
        if libc::statfs(cpath.as_ptr(), info.as_mut_ptr()) != 0 {
            return VolumeCapabilities {
                kind: FilesystemKind::Other,
                is_local: false,
                supports_sparse: false,
            };
        }
        info.assume_init()
    };
    classify_linux_fs_type(info.f_type as u64)
}

#[cfg(windows)]
fn probe_volume_capabilities_existing(existing: &Path) -> VolumeCapabilities {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Component;
    use windows_sys::Win32::Storage::FileSystem::{GetVolumeInformationW, GetVolumePathNameW};

    let is_remote = is_windows_remote_drive(existing);
    if is_remote {
        return classify_windows_fsname("", true);
    }
    let wide_existing = existing
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<u16>>();
    let mut vol_path_buf = vec![0_u16; 1024];
    // SAFETY: `wide_existing` is NUL-terminated and `vol_path_buf` capacity matches buffer length.
    let vol_ok = unsafe {
        GetVolumePathNameW(
            wide_existing.as_ptr(),
            vol_path_buf.as_mut_ptr(),
            vol_path_buf.len() as u32,
        )
    };
    let wide_root = if vol_ok != 0 {
        let len = vol_path_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(vol_path_buf.len());
        let mut root = vol_path_buf[..len].to_vec();
        root.push(0);
        root
    } else {
        let Some(Component::Prefix(prefix)) = existing.components().next() else {
            return VolumeCapabilities {
                kind: FilesystemKind::Other,
                is_local: true,
                supports_sparse: false,
            };
        };
        let mut root = prefix.as_os_str().to_owned();
        let text = root.to_string_lossy();
        if !(text.ends_with('\\') || text.ends_with('/')) {
            root.push("\\");
        }
        root.encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<u16>>()
    };
    let mut fs_name_buf = [0_u16; 64];
    // SAFETY: `wide_root` is NUL-terminated and `fs_name_buf` has capacity matching its length.
    let ok = unsafe {
        GetVolumeInformationW(
            wide_root.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            fs_name_buf.as_mut_ptr(),
            fs_name_buf.len() as u32,
        )
    };
    if ok == 0 {
        return VolumeCapabilities {
            kind: FilesystemKind::Other,
            is_local: true,
            supports_sparse: false,
        };
    }
    let len = fs_name_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(fs_name_buf.len());
    let fs_name = String::from_utf16_lossy(&fs_name_buf[..len]);
    classify_windows_fsname(&fs_name, false)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn probe_volume_capabilities_existing(_existing: &Path) -> VolumeCapabilities {
    VolumeCapabilities {
        kind: FilesystemKind::Other,
        is_local: false,
        supports_sparse: false,
    }
}

/// Attempts to mark `file` sparse on Windows and returns whether the kernel accepted it.
/// ExFAT and FAT32 return failure; callers MUST NOT treat failure as sparse-capable.
#[cfg(windows)]
fn set_sparse_file(file: &File) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_SPARSE;
    use windows_sys::Win32::System::IO::DeviceIoControl;

    let mut bytes_returned: u32 = 0;
    // SAFETY: `file` owns a valid open handle for the duration of the synchronous ioctl.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle() as _,
            FSCTL_SET_SPARSE,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
            &mut bytes_returned,
            std::ptr::null_mut(),
        )
    };
    ok != 0
}

/// Opens (or creates) `.part` with read/write no-follow flags and pre-allocates `total_length`
/// only when the underlying volume supports sparse files. Returns `(file, did_preallocate)`.
pub fn open_part_preallocated_for_segmented_with_caps(
    destination: &Path,
    total_length: u64,
    reset: bool,
    supports_sparse: bool,
) -> Result<(File, bool), DownloadFileError> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    let part = part_path(destination);
    let file = open_part_restart_nofollow(&part, true)?;
    let metadata = guarded_file_metadata(&file)?;
    #[allow(unused_mut)]
    let mut sparse_ok = supports_sparse;
    if total_length > 0 && sparse_ok {
        #[cfg(windows)]
        {
            sparse_ok = set_sparse_file(&file);
        }
    }
    if reset {
        PartMetaCheckpoint::clear(destination);
        file.set_len(0)?;
        if sparse_ok {
            file.set_len(total_length)?;
        }
    } else if sparse_ok && metadata.len() != total_length {
        file.set_len(total_length)?;
    }
    Ok((file, sparse_ok))
}

/// Opens (or creates) `.part` with read/write no-follow flags, probing volume sparse capability
/// so ExFAT/FAT32/network volumes never stall in synchronous zero-filling `set_len(total_length)`.
pub fn open_part_preallocated_for_segmented(
    destination: &Path,
    total_length: u64,
    reset: bool,
) -> Result<File, DownloadFileError> {
    let caps = probe_volume_capabilities(destination);
    let (file, _preallocated) = open_part_preallocated_for_segmented_with_caps(
        destination,
        total_length,
        reset,
        caps.supports_sparse,
    )?;
    Ok(file)
}

/// Returns the path of a sequential per-segment temp file keyed by immutable `seg_start` offset.
/// Keying by `seg_start` guarantees stability across work-stealing splits and resume sorting.
pub fn segment_temp_part_path(destination: &Path, seg_start: u64) -> PathBuf {
    let part = part_path(destination);
    let mut os = OsString::from(part.as_os_str());
    os.push(format!(".seg-{seg_start}"));
    PathBuf::from(os)
}

/// Removes temporary per-segment files created by the sequential non-sparse fallback.
pub fn cleanup_segment_temp_files(destination: &Path) {
    let part = part_path(destination);
    let Some(parent) = part.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return;
    };
    let Some(prefix_name) = part.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    let prefix = format!("{prefix_name}.seg-");
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(&prefix) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Sequentially merges completed per-segment temp files into `<destination>.part` using a
/// bounded `8 MiB` buffer so ExFAT/FAT32 volumes receive strictly sequential writes without
/// ever calling `set_len(total_length)` or buffering the whole file in RAM.
pub fn merge_segment_temp_files_sequential(
    destination: &Path,
    segments: &[SegmentProgressEntry],
    total_length: u64,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<(), DownloadFileError> {
    const MERGE_BUFFER_BYTES: usize = 8 * 1024 * 1024;
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut sorted: Vec<&SegmentProgressEntry> = segments.iter().collect();
    sorted.sort_by_key(|seg| (seg.start, seg.end));
    let mut cursor = 0_u64;
    for seg in &sorted {
        if seg.start != cursor || seg.end <= seg.start || !seg.is_complete() {
            return Err(DownloadFileError::IntegrityMismatch);
        }
        cursor = seg.end;
    }
    if cursor != total_length {
        return Err(DownloadFileError::IntegrityMismatch);
    }

    let part = part_path(destination);
    let target_file = open_part_restart_nofollow(&part, true)?;
    guarded_file_metadata(&target_file)?;
    target_file.set_len(0)?;
    let mut writer = BufWriter::with_capacity(MERGE_BUFFER_BYTES, target_file);
    let mut buf = vec![0_u8; MERGE_BUFFER_BYTES];

    for seg in sorted {
        let expected_len = seg.end - seg.start;
        let seg_path = segment_temp_part_path(destination, seg.start);
        let mut reader = open_checked_download_read(&seg_path)?;
        let mut remaining = expected_len;
        while remaining > 0 {
            if is_cancelled() {
                // Truncate the in-progress merge file to 0 bytes while preserving `.part`
                // and `.part.seg-*` and refreshing checkpoint metadata (length + mtime)
                // so the next strict resume merges locally without re-downloading.
                let _ = writer.flush();
                if writer.get_ref().set_len(0).is_ok() {
                    let _ = writer.get_ref().sync_data();
                    if let (Some(mut meta), Ok(metadata)) = (
                        PartMetaCheckpoint::load(destination),
                        guarded_file_metadata(writer.get_ref()),
                    ) {
                        if let Some((mtime_secs, mtime_nanos)) = file_mtime_tuple(&metadata) {
                            meta.file_len = metadata.len();
                            meta.mtime_secs = mtime_secs;
                            meta.mtime_nanos = mtime_nanos;
                            let _ = meta.save(destination);
                        }
                    }
                }
                drop(writer);
                return Err(DownloadFileError::Cancelled);
            }
            let to_read = remaining.min(buf.len() as u64) as usize;
            let n = match reader.read(&mut buf[..to_read]) {
                Ok(0) => {
                    drop(writer);
                    let _ = fs::remove_file(&part);
                    return Err(DownloadFileError::IntegrityMismatch);
                }
                Ok(n) => n,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    drop(writer);
                    let _ = fs::remove_file(&part);
                    return Err(DownloadFileError::Filesystem(err));
                }
            };
            writer.write_all(&buf[..n])?;
            remaining -= n as u64;
        }
    }
    writer.flush()?;
    writer.get_ref().sync_data()?;
    drop(writer);
    cleanup_segment_temp_files(destination);
    Ok(())
}

/// Cross-platform positional file write helper used by concurrent HTTP Range segment workers.
pub fn write_all_at(file: &File, mut buf: &[u8], mut offset: u64) -> Result<(), std::io::Error> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        while !buf.is_empty() {
            match file.write_at(buf, offset) {
                Ok(0) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "failed to write whole positional buffer",
                    ));
                }
                Ok(written) => {
                    buf = &buf[written..];
                    offset = offset.checked_add(written as u64).ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "positional write offset overflow",
                        )
                    })?;
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        while !buf.is_empty() {
            match file.seek_write(buf, offset) {
                Ok(0) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "failed to write whole positional buffer",
                    ));
                }
                Ok(written) => {
                    buf = &buf[written..];
                    offset = offset.checked_add(written as u64).ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "positional write offset overflow",
                        )
                    })?;
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }
}

/// Cross-platform positional exact-read helper used for resume overlap verification.
pub fn read_exact_at(
    file: &File,
    mut buf: &mut [u8],
    mut offset: u64,
) -> Result<(), std::io::Error> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        while !buf.is_empty() {
            match file.read_at(buf, offset) {
                Ok(0) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "unexpected EOF during positional read",
                    ));
                }
                Ok(read_bytes) => {
                    buf = &mut buf[read_bytes..];
                    offset = offset.checked_add(read_bytes as u64).ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "positional read offset overflow",
                        )
                    })?;
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        while !buf.is_empty() {
            match file.seek_read(buf, offset) {
                Ok(0) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "unexpected EOF during positional read",
                    ));
                }
                Ok(read_bytes) => {
                    buf = &mut buf[read_bytes..];
                    offset = offset.checked_add(read_bytes as u64).ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "positional read offset overflow",
                        )
                    })?;
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }
    #[cfg(all(not(unix), not(windows)))]
    {
        let _ = (file, buf, offset);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "positional read is unsupported on this target",
        ))
    }
}

/// Opens or creates a sequential per-segment temp file with no-follow / hard-link guards.
pub(crate) fn open_segment_temp_file_nofollow(path: &Path) -> Result<File, DownloadFileError> {
    let file = open_part_restart_nofollow(path, true)?;
    let _ = guarded_file_metadata(&file)?;
    Ok(file)
}

/// Checks available space inside `staging_dir` via [`FreeSpaceProbe`].
pub fn check_ssd_staging_space(
    probe: &dyn FreeSpaceProbe,
    staging_dir: &Path,
    required_bytes: u64,
) -> Result<Option<VolumeSpace>, DownloadFileError> {
    fs::create_dir_all(staging_dir)?;
    let Some(space) = probe.volume_space(staging_dir) else {
        return Ok(None);
    };
    let floor = required_bytes.max(1);
    if space.free_bytes < floor {
        return Err(DownloadFileError::Filesystem(std::io::Error::other(
            format!(
                "insufficient SSD staging free space: free={} required={}",
                space.free_bytes, floor
            ),
        )));
    }
    Ok(Some(space))
}

/// Computes an isolated staging destination path inside `staging_dir` for `destination`.
pub fn staging_target_path(staging_dir: &Path, destination: &Path) -> PathBuf {
    let digest = Sha256::digest(destination.to_string_lossy().as_bytes());
    let mut prefix = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut prefix, "{byte:02x}");
    }
    let leaf = destination
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("artifact.bin");
    staging_dir
        .join(".eostage-staging")
        .join(format!("{prefix}-{leaf}"))
}

/// Heuristic slow-volume check identifying network shares, UNC paths, Windows
/// mapped remote drives (`DRIVE_REMOTE`), non-sparse filesystems (ExFAT/FAT32),
/// and external mount points.
pub fn is_slow_target_volume(destination: &Path) -> bool {
    let raw = destination.to_string_lossy();
    if classify_slow_target_volume(&raw, cfg!(target_os = "macos"), || {
        is_windows_remote_drive(destination)
    }) {
        return true;
    }
    let target = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(destination);
    if let Some(existing) = nearest_existing_ancestor(target) {
        let caps = probe_volume_capabilities_existing(&existing);
        if !caps.is_fast_sparse_local() {
            return true;
        }
    }
    false
}

pub(crate) fn classify_slow_target_volume(
    raw: &str,
    is_macos: bool,
    is_remote_drive: impl FnOnce() -> bool,
) -> bool {
    if raw.starts_with("\\\\") || raw.starts_with("//") {
        return true;
    }
    let lower = raw.to_ascii_lowercase();
    let is_mount_prefix = lower.starts_with("/mnt/")
        || lower.starts_with("/media/")
        || lower.starts_with("/net/")
        || lower.starts_with("/smb/")
        || lower.starts_with("/cifs/");
    if is_mount_prefix || (is_macos && lower.starts_with("/volumes/")) {
        return true;
    }
    is_remote_drive()
}

#[cfg(windows)]
fn is_windows_remote_drive(destination: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Component;
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

    // WinBase.h DRIVE_REMOTE = 4 (not re-exported by windows-sys 0.61 Storage::FileSystem).
    const WIN32_DRIVE_REMOTE: u32 = 4;

    let Some(Component::Prefix(prefix)) = destination.components().next() else {
        return false;
    };
    let mut root = prefix.as_os_str().to_owned();
    let needs_sep = {
        let text = root.to_string_lossy();
        !(text.ends_with('\\') || text.ends_with('/'))
    };
    if needs_sep {
        root.push("\\");
    }
    let wide = root
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<u16>>();
    // SAFETY: `wide` is a NUL-terminated UTF-16 root path that outlives the call.
    unsafe { GetDriveTypeW(wide.as_ptr()) == WIN32_DRIVE_REMOTE }
}

#[cfg(not(windows))]
fn is_windows_remote_drive(_destination: &Path) -> bool {
    false
}

/// Sequentially copies the verified `.part` under `staged_destination` into `final_destination`'s
/// `.part` using a `16 MiB` buffer, atomically promotes `final_destination`, then removes staged files.
pub fn promote_staged_part_to_destination(
    staged_destination: &Path,
    final_destination: &Path,
    expected_size: Option<u64>,
    source_sha256: Option<&str>,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<u64, DownloadFileError> {
    if let Some(parent) = final_destination.parent() {
        fs::create_dir_all(parent)?;
    }
    let staged_part = part_path(staged_destination);
    let mut reader = BufReader::with_capacity(
        SSD_STAGING_COPY_BUFFER_BYTES,
        open_checked_download_read(&staged_part)?,
    );
    let target_part = part_path(final_destination);
    let target_file = open_part_restart_nofollow(&target_part, true)?;
    guarded_file_metadata(&target_file)?;
    target_file.set_len(0)?;
    let mut writer = BufWriter::with_capacity(SSD_STAGING_COPY_BUFFER_BYTES, target_file);
    let mut copy_buf = vec![0_u8; SSD_STAGING_COPY_BUFFER_BYTES];
    loop {
        if is_cancelled() {
            drop(writer);
            let _ = fs::remove_file(&target_part);
            return Err(DownloadFileError::Cancelled);
        }
        let n = match reader.read(&mut copy_buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                drop(writer);
                let _ = fs::remove_file(&target_part);
                return Err(DownloadFileError::Filesystem(err));
            }
        };
        if let Err(err) = writer.write_all(&copy_buf[..n]) {
            drop(writer);
            let _ = fs::remove_file(&target_part);
            return Err(DownloadFileError::Filesystem(err));
        }
    }
    writer.flush()?;
    writer.get_ref().sync_data()?;
    drop(writer);
    drop(reader);

    let promoted = match source_sha256 {
        Some(sha) => finalize_part_with_sha256_cancellable(
            final_destination,
            expected_size,
            sha,
            Some(is_cancelled),
        )?,
        None => finalize_part_cancellable(final_destination, expected_size, Some(is_cancelled))?,
    };

    let _ = fs::remove_file(&staged_part);
    PartMetaCheckpoint::clear(staged_destination);
    Ok(promoted)
}

#[cfg(test)]
mod promotion_mapping_tests {
    use super::*;
    use crate::safe_promotion::{
        promotion_backup_path_for_qualification_test, SafePromotionTestFailpoint,
    };
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(label: &str) -> Self {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "insar-file-core-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn promotion_failure_preserves_previous_destination_and_part() {
        let temp = TempRoot::new("failure");
        let destination = temp.0.join("scene.zip");
        let part = part_path(&destination);
        fs::write(&destination, b"previous-valid").unwrap();
        fs::write(&part, b"verified-new").unwrap();
        let error = finalize_part_with_failpoint_for_test(
            &destination,
            Some(12),
            SafePromotionTestFailpoint::FailBeforeInstall,
        )
        .unwrap_err();
        assert_eq!(error.code(), "DL005");
        assert_eq!(fs::read(&destination).unwrap(), b"previous-valid");
        assert_eq!(fs::read(&part).unwrap(), b"verified-new");
    }

    #[test]
    fn backup_residue_and_recovery_required_preserve_survivors() {
        let temp = TempRoot::new("residue");
        let destination = temp.0.join("scene.zip");
        let part = part_path(&destination);
        fs::write(&destination, b"previous-valid").unwrap();
        fs::write(&part, b"verified-new").unwrap();
        assert_eq!(
            finalize_part_with_failpoint_for_test(
                &destination,
                Some(12),
                SafePromotionTestFailpoint::InstallThenFailBackupCleanup,
            )
            .unwrap(),
            12
        );
        let backup = promotion_backup_path_for_qualification_test(&destination);
        assert_eq!(fs::read(&backup).unwrap(), b"previous-valid");

        let destination = temp.0.join("recovery.zip");
        let part = part_path(&destination);
        fs::write(&destination, b"previous-valid").unwrap();
        fs::write(&part, b"verified-new").unwrap();
        assert!(finalize_part_with_failpoint_for_test(
            &destination,
            Some(12),
            SafePromotionTestFailpoint::MoveDestinationToBackupThenRestoreFails,
        )
        .is_err());
        // Windows moved the destination to the backup; Linux linked it, so
        // the name keeps its previous contents.
        if cfg!(windows) {
            assert!(!destination.exists());
        } else {
            assert_eq!(fs::read(&destination).unwrap(), b"previous-valid");
        }
        assert_eq!(fs::read(&part).unwrap(), b"verified-new");
        assert_eq!(
            fs::read(promotion_backup_path_for_qualification_test(&destination)).unwrap(),
            b"previous-valid"
        );
    }

    #[test]
    fn classify_slow_target_volume_detects_unc_and_windows_remote_drives() {
        assert!(classify_slow_target_volume(
            r"\\server\share\honghe",
            false,
            || false
        ));
        assert!(classify_slow_target_volume(
            "//server/share/honghe",
            false,
            || false
        ));
        assert!(classify_slow_target_volume(
            r"Z:\Student\Master\HMJ\SBAS\safe_test\honghe",
            false,
            || true
        ));
        assert!(!classify_slow_target_volume(
            r"C:\data\honghe",
            false,
            || { false }
        ));
        assert!(classify_slow_target_volume(
            "/mnt/nas/honghe",
            false,
            || { false }
        ));
        let macos_mount = ["", "Volumes", "sample", "data"].join("/");
        assert!(classify_slow_target_volume(&macos_mount, true, || false));
        assert!(!classify_slow_target_volume(&macos_mount, false, || false));
    }

    #[test]
    fn cross_platform_filesystem_classifiers_flag_exfat_and_fat_non_sparse() {
        // macOS external ExFAT USB drive sets MNT_LOCAL=true, must NOT be treated as sparse local!
        let mac_exfat = classify_macos_fstypename("exfat", true);
        assert_eq!(mac_exfat.kind, FilesystemKind::ExFat);
        assert!(!mac_exfat.supports_sparse);
        assert!(!mac_exfat.is_fast_sparse_local());

        let mac_fat = classify_macos_fstypename("msdos", true);
        assert_eq!(mac_fat.kind, FilesystemKind::Fat);
        assert!(!mac_fat.supports_sparse);

        let mac_apfs = classify_macos_fstypename("apfs", true);
        assert_eq!(mac_apfs.kind, FilesystemKind::Apfs);
        assert!(mac_apfs.supports_sparse);
        assert!(mac_apfs.is_fast_sparse_local());

        let mac_hfs = classify_macos_fstypename("hfs", true);
        assert_eq!(mac_hfs.kind, FilesystemKind::Hfs);
        assert!(mac_hfs.supports_sparse);

        let mac_smb = classify_macos_fstypename("smbfs", false);
        assert_eq!(mac_smb.kind, FilesystemKind::Network);
        assert!(!mac_smb.supports_sparse);

        // Windows filesystem classifier.
        assert!(classify_windows_fsname("NTFS", false).supports_sparse);
        assert!(classify_windows_fsname("ReFS", false).supports_sparse);
        assert!(!classify_windows_fsname("exFAT", false).supports_sparse);
        assert!(!classify_windows_fsname("FAT32", false).supports_sparse);
        assert!(!classify_windows_fsname("NTFS", true).supports_sparse);

        // Linux statfs f_type magic classifier.
        assert!(classify_linux_fs_type(0xef53).supports_sparse); // EXT4
        assert!(classify_linux_fs_type(0x5846_5342).supports_sparse); // XFS
        assert!(!classify_linux_fs_type(0x2011_bab0).supports_sparse); // EXFAT_SUPER_MAGIC
        assert!(!classify_linux_fs_type(0x4d44).supports_sparse); // MSDOS_SUPER_MAGIC
        assert!(!classify_linux_fs_type(0x6969).supports_sparse); // NFS_SUPER_MAGIC
    }

    #[test]
    fn required_ssd_staging_bytes_enforces_1_5x_plus_4gib_floor() {
        let two_gib = 2 * 1024 * 1024 * 1024_u64;
        assert_eq!(
            required_ssd_staging_bytes(two_gib),
            3 * 1024 * 1024 * 1024 + EXFAT_STAGING_HEADROOM_FLOOR_BYTES
        );
        assert_eq!(
            required_ssd_staging_bytes(0),
            EXFAT_STAGING_HEADROOM_FLOOR_BYTES
        );
    }

    #[test]
    fn non_sparse_open_skips_set_len_and_sequential_merge_reconstructs_exact_bytes() {
        let temp = TempRoot::new("non-sparse-seq");
        let dest = temp.0.join("archive.bin");
        let total = 300_u64;
        let (file, did_preallocate) =
            open_part_preallocated_for_segmented_with_caps(&dest, total, true, false).unwrap();
        assert!(!did_preallocate);
        assert_eq!(file.metadata().unwrap().len(), 0);
        drop(file);

        let segs = vec![
            SegmentProgressEntry {
                start: 100,
                end: 200,
                written: 100,
            },
            SegmentProgressEntry {
                start: 0,
                end: 100,
                written: 100,
            },
            SegmentProgressEntry {
                start: 200,
                end: 300,
                written: 100,
            },
        ];
        fs::write(segment_temp_part_path(&dest, 0), vec![0xAA; 100]).unwrap();
        fs::write(segment_temp_part_path(&dest, 100), vec![0xBB; 100]).unwrap();
        fs::write(segment_temp_part_path(&dest, 200), vec![0xCC; 100]).unwrap();

        merge_segment_temp_files_sequential(&dest, &segs, total, &|| false).unwrap();
        let merged = fs::read(part_path(&dest)).unwrap();
        assert_eq!(merged.len(), 300);
        assert!(merged[0..100].iter().all(|&b| b == 0xAA));
        assert!(merged[100..200].iter().all(|&b| b == 0xBB));
        assert!(merged[200..300].iter().all(|&b| b == 0xCC));
        assert!(!segment_temp_part_path(&dest, 0).exists());
        assert!(!segment_temp_part_path(&dest, 100).exists());
        assert!(!segment_temp_part_path(&dest, 200).exists());
    }

    #[test]
    fn cancelling_sequential_merge_refreshes_checkpoint_mtime_for_strict_resume() {
        let temp = std::env::temp_dir().join(format!(
            "insar-merge-cancel-checkpoint-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();
        let dest = temp.join("strict_non_sparse.nc");
        let seg0 = vec![0x11_u8; 100];
        let seg1 = vec![0x22_u8; 200];
        let mut full = Vec::with_capacity(300);
        full.extend_from_slice(&seg0);
        full.extend_from_slice(&seg1);
        let total = full.len() as u64;

        let mut hasher = Sha256::new();
        Sha256::update(&mut hasher, &full);
        let expected_sha = format!("{:x}", hasher.finalize());
        let checksum = ExpectedChecksum::new("sha256", &expected_sha).unwrap();
        let url_sha = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

        let segs = vec![
            SegmentProgressEntry {
                start: 0,
                end: 100,
                written: 100,
            },
            SegmentProgressEntry {
                start: 100,
                end: 300,
                written: 200,
            },
        ];
        fs::write(segment_temp_part_path(&dest, 0), &seg0).unwrap();
        fs::write(segment_temp_part_path(&dest, 100), &seg1).unwrap();
        let p_path = part_path(&dest);
        fs::write(&p_path, b"").unwrap();
        let old_mtime_secs = 1_700_000_000_u64;
        let old_meta = PartMetaCheckpoint {
            schema_version: 1,
            file_len: 0,
            mtime_secs: old_mtime_secs,
            mtime_nanos: 0,
            url_sha256: url_sha.to_owned(),
            etag: Some("\"strong-etag-v1\"".to_owned()),
            last_modified: None,
            segmented: Some(SegmentedProgressMeta {
                total_length: total,
                segments: segs.clone(),
            }),
            expected_size: Some(total),
            expected_checksum: Some(("sha256".to_owned(), expected_sha)),
            part_sha256: None,
        };
        old_meta.save(&dest).unwrap();

        // Cancel during merge after open/truncate updates `.part`'s mtime.
        let cancel_err = merge_segment_temp_files_sequential(&dest, &segs, total, &|| true);
        assert!(matches!(cancel_err, Err(DownloadFileError::Cancelled)));

        let disk_meta = fs::metadata(&p_path).unwrap();
        assert_eq!(disk_meta.len(), 0);
        let refreshed = PartMetaCheckpoint::load(&dest).expect("checkpoint must stay preserved");
        assert_eq!(refreshed.file_len, 0);
        assert_eq!(
            Some((refreshed.mtime_secs, refreshed.mtime_nanos)),
            file_mtime_tuple(&disk_meta)
        );
        assert_ne!(
            refreshed.mtime_secs, old_mtime_secs,
            "checkpoint mtime must refresh to match the truncated .part file"
        );
        assert!(segment_temp_part_path(&dest, 0).exists());
        assert!(segment_temp_part_path(&dest, 100).exists());

        // Strict inspection must resume locally instead of discarding segments.
        assert_eq!(
            inspect_destination_verified(&dest, Some(total), Some(&checksum), url_sha).unwrap(),
            FilePreparation::Resume { offset: total }
        );
        assert_eq!(
            inspect_resolved_destination(
                &dest,
                Some(total),
                Some(&checksum),
                ResolvedPartContext::CurrentExecution,
            )
            .unwrap(),
            FilePreparation::Resume { offset: total }
        );
        assert_eq!(
            inspect_resolved_destination(
                &dest,
                Some(total),
                Some(&checksum),
                ResolvedPartContext::RecoveredAfterRestart,
            )
            .unwrap(),
            FilePreparation::Resume { offset: total }
        );

        // Next uncancelled merge completes cleanly from the preserved segments.
        merge_segment_temp_files_sequential(&dest, &segs, total, &|| false).unwrap();
        assert_eq!(fs::read(&p_path).unwrap(), full);
        assert!(!segment_temp_part_path(&dest, 0).exists());
        assert!(!segment_temp_part_path(&dest, 100).exists());
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn canonical_part_url_sha256_strips_volatile_presigned_params_and_preserves_asset_queries() {
        let sas_a = "https://sentinel1euwest.blob.core.windows.net/s1-grd/scene.tif?st=2026-01-01T00%3A00%3A00Z&se=2026-01-01T01%3A00%3A00Z&sp=r&sv=2024-01-01&sr=b&sig=OLD_SIG_AAA";
        let sas_b = "https://sentinel1euwest.blob.core.windows.net/s1-grd/scene.tif?st=2026-01-01T02%3A00%3A00Z&se=2026-01-01T03%3A00%3A00Z&sp=r&sv=2024-01-01&sr=b&sig=NEW_SIG_BBB";
        let sas_other = "https://sentinel1euwest.blob.core.windows.net/s1-grd/other.tif?st=2026-01-01T02%3A00%3A00Z&se=2026-01-01T03%3A00%3A00Z&sp=r&sv=2024-01-01&sr=b&sig=NEW_SIG_BBB";
        assert_eq!(
            canonical_part_url_sha256(sas_a),
            canonical_part_url_sha256(sas_b)
        );
        assert_ne!(
            canonical_part_url_sha256(sas_a),
            canonical_part_url_sha256(sas_other)
        );

        let aws_a = "https://usgs-landsat.s3.us-west-2.amazonaws.com/c2/scene.tar?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Date=20260101T000000Z&X-Amz-Expires=3600&X-Amz-Signature=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let aws_b = "https://usgs-landsat.s3.us-west-2.amazonaws.com/c2/scene.tar?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Date=20260101T010000Z&X-Amz-Expires=7200&X-Amz-Signature=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        assert_eq!(
            canonical_part_url_sha256(aws_a),
            canonical_part_url_sha256(aws_b)
        );

        let cf_a = "https://dy4owt9f80bz7.cloudfront.net/sds/NISAR.h5?Expires=1700000000&Signature=sigA&Key-Pair-Id=K1";
        let cf_b = "https://dy4owt9f80bz7.cloudfront.net/sds/NISAR.h5?Expires=1800000000&Signature=sigB&Key-Pair-Id=K2";
        assert_eq!(
            canonical_part_url_sha256(cf_a),
            canonical_part_url_sha256(cf_b)
        );

        // Non-presigned query parameters that identify the asset must never be stripped.
        let bhoonidhi_a =
            "https://bhoonidhi-api.nrsc.gov.in/download?id=SCENE_A&collection=NISAR_SSAR_RSLC";
        let bhoonidhi_b =
            "https://bhoonidhi-api.nrsc.gov.in/download?id=SCENE_B&collection=NISAR_SSAR_RSLC";
        assert_ne!(
            canonical_part_url_sha256(bhoonidhi_a),
            canonical_part_url_sha256(bhoonidhi_b)
        );
        assert_eq!(
            canonical_part_url_sha256(bhoonidhi_a),
            part_url_sha256(bhoonidhi_a)
        );
    }

    #[test]
    fn inspect_destination_verified_resumes_checksum_backed_segmented_part_with_last_modified() {
        let temp = std::env::temp_dir().join(format!(
            "insar-verified-lm-seg-resume-{}",
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&temp).unwrap();
        let dest = temp.join("scene.tif");
        let p_path = part_path(&dest);
        let total = 200_u64;
        fs::write(&p_path, vec![0_u8; total as usize]).unwrap();
        let disk_meta = fs::metadata(&p_path).unwrap();
        let (mtime_secs, mtime_nanos) = file_mtime_tuple(&disk_meta).unwrap();
        let url_sha = canonical_part_url_sha256("https://example.org/scene.tif");
        let checksum_hex = "a".repeat(64);
        let checksum = ExpectedChecksum::new("sha256", &checksum_hex).unwrap();

        let meta = PartMetaCheckpoint {
            schema_version: 1,
            file_len: total,
            mtime_secs,
            mtime_nanos,
            url_sha256: url_sha.clone(),
            etag: None,
            last_modified: Some("Wed, 21 Oct 2025 07:28:00 GMT".to_owned()),
            segmented: Some(SegmentedProgressMeta {
                total_length: total,
                segments: vec![
                    SegmentProgressEntry {
                        start: 0,
                        end: 100,
                        written: 100,
                    },
                    SegmentProgressEntry {
                        start: 100,
                        end: 200,
                        written: 0,
                    },
                ],
            }),
            expected_size: Some(total),
            expected_checksum: Some(("sha256".to_owned(), checksum_hex)),
            part_sha256: None,
        };
        meta.save(&dest).unwrap();

        // Checksum-backed segmented `.part` with canonical Last-Modified resumes cleanly.
        assert_eq!(
            inspect_destination_verified(&dest, Some(total), Some(&checksum), &url_sha).unwrap(),
            FilePreparation::Resume { offset: 100 }
        );

        // Without checksum, a Last-Modified-only strict `.part` still restarts (fail closed).
        let mut no_ck_meta = meta;
        no_ck_meta.expected_checksum = None;
        no_ck_meta.save(&dest).unwrap();
        assert_eq!(
            inspect_destination_verified(&dest, Some(total), None, &url_sha).unwrap(),
            FilePreparation::Restart
        );
        let _ = fs::remove_dir_all(&temp);
    }
}
