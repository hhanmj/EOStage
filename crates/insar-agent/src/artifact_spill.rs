//! Handle-first `ArtifactSpiller` and content-addressed `BlobStore` for
//! bounding tool outputs and externalizing inline Base64 binary payloads.
//!
//! Oversized tool outputs are spilled atomically under
//! `<workspace_root>/.eostage/cache/` (`logs/<run_id>/<seq>.log` and
//! `blobs/<hex[0..2]>/<hex>`) and replaced with compact handle references so
//! conversation history remains bounded while preserving full bounded read-back.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::history;

/// Default inline threshold (32 KiB) below which text stays verbatim.
pub const DEFAULT_INLINE_MAX_BYTES: usize = 32_768;
/// Default head preview budget (2 KiB) embedded in compact handle references.
pub const DEFAULT_PREVIEW_HEAD_BYTES: usize = 2_048;
/// Default tail preview budget (2 KiB) embedded in compact handle references.
pub const DEFAULT_PREVIEW_TAIL_BYTES: usize = 2_048;
/// Default maximum stored artifact log size (16 MiB).
pub const DEFAULT_ARTIFACT_MAX_BYTES: usize = 16 * 1024 * 1024;
/// Default preserved head budget (3 MiB) when rolling-tail truncation triggers.
pub const DEFAULT_ARTIFACT_HEAD_BYTES: usize = 3 * 1024 * 1024;
/// Default Base64 payload character threshold (1024 chars) for blob spillover.
pub const DEFAULT_BLOB_B64_THRESHOLD_CHARS: usize = 1_024;
/// Default maximum decoded blob size (16 MiB) for Base64/binary spillover.
pub const DEFAULT_MAX_BLOB_BYTES: usize = 16 * 1024 * 1024;
/// Default hard cap (64 KiB) for a single bounded handle range read.
pub const DEFAULT_MAX_READ_HANDLE_BYTES: usize = 65_536;

const MAX_RUN_ID_LEN: usize = 128;
const MAX_ITEM_ID_LEN: usize = 256;
const MAX_MIME_TYPE_LEN: usize = 128;
const MAX_NEXT_SEQ_PROBES: u64 = 10_000;
const TRUNCATION_MARKER: &str =
    "\n...[artifact truncated: middle bytes omitted; head and rolling tail preserved]...\n";

static TEMP_WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

fn default_max_blob_bytes() -> usize {
    DEFAULT_MAX_BLOB_BYTES
}

/// Errors returned by handle parsing, spillover writes, and bounded range reads.
#[derive(Debug, Error)]
pub enum ArtifactSpillError {
    #[error("invalid run_id: {0}")]
    InvalidRunId(String),
    #[error("invalid handle URI: {0}")]
    InvalidHandleUri(String),
    #[error("invalid MIME type: {0}")]
    InvalidMimeType(String),
    #[error("invalid base64 payload: {0}")]
    InvalidBase64(String),
    #[error("blob payload exceeds max_blob_bytes ({size} > {limit})")]
    BlobTooLarge { size: usize, limit: usize },
    #[error("unsupported handle scheme for range read: {0}")]
    UnsupportedHandleScheme(String),
    #[error("symlink escape rejected inside cache root: {0}")]
    SymlinkViolation(String),
    #[error("artifact not found: {0}")]
    NotFound(String),
    #[error("io error: {0}")]
    Io(#[from] io::Error),
}

/// Structured handle describing a spilled text log, content-addressed blob,
/// or STAC item artifact.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "scheme", rename_all = "snake_case")]
pub enum ArtifactHandle {
    LocalLog {
        run_id: String,
        seq: u64,
        bytes: u64,
        truncated: bool,
        head_preview: String,
        tail_preview: String,
    },
    Blob {
        sha256: String,
        mime_type: String,
        bytes: u64,
    },
    StacItem {
        item_id: String,
        stac_json_rel_path: String,
        bbox: [f64; 4],
        processing_level: String,
        valid_fraction: Option<f64>,
    },
}

impl ArtifactHandle {
    /// Returns the canonical URI for this artifact handle.
    pub fn uri(&self) -> String {
        match self {
            Self::LocalLog { run_id, seq, .. } => format!("local://{run_id}/{seq}.log"),
            Self::Blob { sha256, .. } => format!("blob:sha256:{sha256}"),
            Self::StacItem { item_id, .. } => format!("stac://{item_id}"),
        }
    }
}

/// Validated, parsed representation of an artifact handle URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedHandleUri {
    LocalLog { run_id: String, seq: u64 },
    Blob { sha256: String },
    StacItem { item_id: String },
}

impl ParsedHandleUri {
    /// Parses and strictly validates an artifact handle URI.
    ///
    /// Rejects traversal segments (`..`), path separators (`/` or `\`), NUL or
    /// control characters, uppercase or non-hex SHA-256 digests, non-numeric
    /// sequence numbers, and empty segments.
    pub fn parse(uri: &str) -> Result<Self, ArtifactSpillError> {
        if uri.is_empty() || uri.bytes().any(|b| b == 0) || uri.chars().any(char::is_control) {
            return Err(ArtifactSpillError::InvalidHandleUri(
                "URI is empty or contains control/NUL characters".to_owned(),
            ));
        }

        if let Some(rest) = uri.strip_prefix("local://") {
            let Some((run_id, file_name)) = rest.split_once('/') else {
                return Err(ArtifactSpillError::InvalidHandleUri(
                    "local URI must have form local://<run_id>/<seq>.log".to_owned(),
                ));
            };
            if file_name.contains('/') || file_name.contains('\\') {
                return Err(ArtifactSpillError::InvalidHandleUri(
                    "local URI must not contain nested path separators".to_owned(),
                ));
            }
            validate_run_id(run_id)
                .map_err(|err| ArtifactSpillError::InvalidHandleUri(err.to_string()))?;
            let Some(seq_str) = file_name.strip_suffix(".log") else {
                return Err(ArtifactSpillError::InvalidHandleUri(
                    "local URI leaf must end with .log".to_owned(),
                ));
            };
            if seq_str.is_empty() || !seq_str.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ArtifactSpillError::InvalidHandleUri(
                    "local URI sequence must be a non-empty unsigned integer".to_owned(),
                ));
            }
            let seq = seq_str.parse::<u64>().map_err(|_| {
                ArtifactSpillError::InvalidHandleUri("local URI sequence overflow".to_owned())
            })?;
            return Ok(Self::LocalLog {
                run_id: run_id.to_owned(),
                seq,
            });
        }

        if let Some(hex) = uri.strip_prefix("blob:sha256:") {
            if !is_valid_sha256_hex(hex) {
                return Err(ArtifactSpillError::InvalidHandleUri(
                    "blob URI digest must be 64 lowercase hex characters".to_owned(),
                ));
            }
            return Ok(Self::Blob {
                sha256: hex.to_owned(),
            });
        }

        if let Some(item_id) = uri.strip_prefix("stac://") {
            validate_safe_segment(item_id, MAX_ITEM_ID_LEN, "item_id")
                .map_err(ArtifactSpillError::InvalidHandleUri)?;
            return Ok(Self::StacItem {
                item_id: item_id.to_owned(),
            });
        }

        Err(ArtifactSpillError::InvalidHandleUri(
            "unsupported or malformed handle URI scheme".to_owned(),
        ))
    }

    /// Reconstructs the canonical URI string.
    pub fn uri(&self) -> String {
        match self {
            Self::LocalLog { run_id, seq } => format!("local://{run_id}/{seq}.log"),
            Self::Blob { sha256 } => format!("blob:sha256:{sha256}"),
            Self::StacItem { item_id } => format!("stac://{item_id}"),
        }
    }
}

/// Configurable budgets and thresholds for artifact spillover and read-back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpilloverPolicy {
    pub inline_max_bytes: usize,
    pub preview_head_bytes: usize,
    pub preview_tail_bytes: usize,
    pub artifact_max_bytes: usize,
    pub artifact_head_bytes: usize,
    pub blob_b64_threshold_chars: usize,
    #[serde(default = "default_max_blob_bytes")]
    pub max_blob_bytes: usize,
    pub max_read_handle_bytes: usize,
}

impl Default for SpilloverPolicy {
    fn default() -> Self {
        Self {
            inline_max_bytes: DEFAULT_INLINE_MAX_BYTES,
            preview_head_bytes: DEFAULT_PREVIEW_HEAD_BYTES,
            preview_tail_bytes: DEFAULT_PREVIEW_TAIL_BYTES,
            artifact_max_bytes: DEFAULT_ARTIFACT_MAX_BYTES,
            artifact_head_bytes: DEFAULT_ARTIFACT_HEAD_BYTES,
            blob_b64_threshold_chars: DEFAULT_BLOB_B64_THRESHOLD_CHARS,
            max_blob_bytes: DEFAULT_MAX_BLOB_BYTES,
            max_read_handle_bytes: DEFAULT_MAX_READ_HANDLE_BYTES,
        }
    }
}

/// Result of evaluating a text output against [`SpilloverPolicy`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SpillOutcome {
    Inline(String),
    Spilled {
        handle: ArtifactHandle,
        compact_reference: String,
    },
}

/// Bounded byte/text slice returned by [`ArtifactSpiller::read_handle_range`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandleReadChunk {
    pub uri: String,
    pub offset_bytes: u64,
    pub next_offset_bytes: u64,
    pub total_bytes: u64,
    pub bytes: Vec<u8>,
    pub text: Option<String>,
    pub eof: bool,
}

/// Workspace-scoped, symlink-safe, atomic artifact spiller and blob store.
#[derive(Debug, Clone)]
pub struct ArtifactSpiller {
    workspace_root: PathBuf,
    policy: SpilloverPolicy,
}

impl ArtifactSpiller {
    /// Creates an `ArtifactSpiller` rooted at `<workspace_root>/.eostage/cache/`.
    pub fn new(workspace_root: PathBuf, policy: SpilloverPolicy) -> Self {
        Self {
            workspace_root,
            policy,
        }
    }

    /// Creates an `ArtifactSpiller` with [`SpilloverPolicy::default`].
    pub fn with_default_policy(workspace_root: PathBuf) -> Self {
        Self::new(workspace_root, SpilloverPolicy::default())
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    pub fn cache_root(&self) -> PathBuf {
        self.workspace_root.join(".eostage").join("cache")
    }

    pub fn policy(&self) -> &SpilloverPolicy {
        &self.policy
    }

    /// Returns `Inline(content)` when `content.len() <= policy.inline_max_bytes`;
    /// otherwise spills bounded text to `<workspace_root>/.eostage/cache/logs/<run_id>/<seq>.log`
    /// and returns a compact reference with outbound-scrubbed head and tail previews.
    pub fn spill_text_if_needed(
        &self,
        run_id: &str,
        seq: u64,
        content: &str,
    ) -> Result<SpillOutcome, ArtifactSpillError> {
        validate_run_id(run_id)?;
        if content.len() <= self.policy.inline_max_bytes {
            return Ok(SpillOutcome::Inline(content.to_owned()));
        }
        let (handle, compact_reference) = self.spill_text_always(run_id, seq, content)?;
        Ok(SpillOutcome::Spilled {
            handle,
            compact_reference,
        })
    }

    /// Spills text unconditionally to `logs/<run_id>/<seq>.log` (applying
    /// `artifact_max_bytes` rolling-tail truncation if needed) and returns both
    /// the [`ArtifactHandle`] and its formatted compact reference.
    pub fn spill_text_always(
        &self,
        run_id: &str,
        seq: u64,
        content: &str,
    ) -> Result<(ArtifactHandle, String), ArtifactSpillError> {
        validate_run_id(run_id)?;
        let (bounded, truncated) = bound_log_content(
            content,
            self.policy.artifact_max_bytes,
            self.policy.artifact_head_bytes,
        );

        let dir = self.ensure_safe_dir(&[".eostage", "cache", "logs", run_id])?;
        let leaf = format!("{seq}.log");
        let target = dir.join(&leaf);
        verify_leaf_not_symlink_or_dir(&target)?;
        write_atomic_file(&dir, &target, bounded.as_bytes())?;

        Ok(self.build_local_log_handle_and_ref(run_id, seq, content.len(), &bounded, truncated))
    }

    /// Atomically allocates the next unused `{seq}.log` inside
    /// `<workspace_root>/.eostage/cache/logs/<run_id>/` without ever
    /// overwriting an existing log artifact from online spillover or prior
    /// compaction passes.
    pub fn spill_text_next(
        &self,
        run_id: &str,
        content: &str,
    ) -> Result<(ArtifactHandle, String), ArtifactSpillError> {
        validate_run_id(run_id)?;
        let (bounded, truncated) = bound_log_content(
            content,
            self.policy.artifact_max_bytes,
            self.policy.artifact_head_bytes,
        );

        let dir = self.ensure_safe_dir(&[".eostage", "cache", "logs", run_id])?;
        let start_seq = next_available_log_seq(&dir)?;
        let seq = write_atomic_next_log(&dir, start_seq, bounded.as_bytes())?;

        Ok(self.build_local_log_handle_and_ref(run_id, seq, content.len(), &bounded, truncated))
    }

    fn build_local_log_handle_and_ref(
        &self,
        run_id: &str,
        seq: u64,
        original_len: usize,
        bounded: &str,
        truncated: bool,
    ) -> (ArtifactHandle, String) {
        let raw_head = slice_head_utf8(bounded, self.policy.preview_head_bytes);
        let raw_tail = slice_tail_utf8(bounded, self.policy.preview_tail_bytes);
        let head_preview = history::outbound_text(raw_head);
        let tail_preview = history::outbound_text(raw_tail);

        let handle = ArtifactHandle::LocalLog {
            run_id: run_id.to_owned(),
            seq,
            bytes: bounded.len() as u64,
            truncated,
            head_preview: head_preview.clone(),
            tail_preview: tail_preview.clone(),
        };
        let uri = handle.uri();
        let truncated_note = if truncated {
            format!(" (truncated from {original_len} bytes)")
        } else {
            String::new()
        };
        let compact_reference = format!(
            "[spilled artifact {uri} | {} bytes{truncated_note}]\n\
             --- head preview ---\n\
             {head_preview}\n\
             --- tail preview ---\n\
             {tail_preview}\n\
             --- read-back hint ---\n\
             Read bounded slices with offset_bytes and max_bytes <= {} bytes.",
            bounded.len(),
            self.policy.max_read_handle_bytes
        );

        (handle, compact_reference)
    }

    /// Stores raw bytes in the content-addressed blob store at
    /// `<workspace_root>/.eostage/cache/blobs/<hex[0..2]>/<hex>`.
    pub fn spill_blob_bytes(
        &self,
        mime_type: &str,
        bytes: &[u8],
    ) -> Result<ArtifactHandle, ArtifactSpillError> {
        if bytes.len() > self.policy.max_blob_bytes {
            return Err(ArtifactSpillError::BlobTooLarge {
                size: bytes.len(),
                limit: self.policy.max_blob_bytes,
            });
        }
        let normalized_mime = validate_mime_type(mime_type)?;
        let sha256 = sha256_hex_bytes(bytes);
        let prefix = &sha256[..2];

        let dir = self.ensure_safe_dir(&[".eostage", "cache", "blobs", prefix])?;
        let target = dir.join(&sha256);

        match fs::symlink_metadata(&target) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(ArtifactSpillError::SymlinkViolation(
                        target.display().to_string(),
                    ));
                }
                if !meta.is_file() {
                    return Err(ArtifactSpillError::Io(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "blob target path is not a regular file",
                    )));
                }
                // Content-addressed blob exists; rewrite atomically if its byte
                // length does not match (e.g., previously truncated on disk).
                if meta.len() != bytes.len() as u64 {
                    write_atomic_file(&dir, &target, bytes)?;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                write_atomic_file(&dir, &target, bytes)?;
            }
            Err(err) => return Err(ArtifactSpillError::Io(err)),
        }

        Ok(ArtifactHandle::Blob {
            sha256,
            mime_type: normalized_mime,
            bytes: bytes.len() as u64,
        })
    }

    /// Recursively walks `value`, decoding and spilling oversized Base64 image
    /// data URIs (`data:image/<fmt>;base64,<b64>`) and explicit `image_base64`
    /// or `base64` fields whose payload length exceeds
    /// `policy.blob_b64_threshold_chars`. Replaces matched strings in place
    /// with `blob:sha256:<hex>`.
    ///
    /// Invalid Base64 strings, payloads failing image magic-byte checks, or
    /// payloads exceeding `policy.max_blob_bytes` are left untouched in place
    /// for downstream text spillover rather than aborting traversal mid-mutation.
    pub fn externalize_base64_in_json(
        &self,
        value: &mut Value,
    ) -> Result<Vec<ArtifactHandle>, ArtifactSpillError> {
        let mut handles = Vec::new();
        self.externalize_json_inner(value, None, None, &mut handles)?;
        Ok(handles)
    }

    fn externalize_json_inner(
        &self,
        value: &mut Value,
        field_name: Option<&str>,
        sibling_mime: Option<&str>,
        handles: &mut Vec<ArtifactHandle>,
    ) -> Result<(), ArtifactSpillError> {
        match value {
            Value::String(s) => {
                if s.starts_with("blob:sha256:") {
                    return Ok(());
                }
                if let Some((mime, b64_payload)) = parse_image_data_uri(s) {
                    if b64_payload.len() > self.policy.blob_b64_threshold_chars {
                        let decoded =
                            match decode_base64_strict(b64_payload, self.policy.max_blob_bytes) {
                                Ok(bytes) => bytes,
                                Err(
                                    ArtifactSpillError::InvalidBase64(_)
                                    | ArtifactSpillError::BlobTooLarge { .. },
                                ) => return Ok(()),
                                Err(err) => return Err(err),
                            };
                        if !has_valid_image_magic(&decoded) {
                            return Ok(());
                        }
                        let handle = self.spill_blob_bytes(&mime, &decoded)?;
                        *s = handle.uri();
                        handles.push(handle);
                    }
                    return Ok(());
                }
                if let Some(key) = field_name {
                    if matches!(key, "image_base64" | "base64")
                        && s.len() > self.policy.blob_b64_threshold_chars
                    {
                        let mime = sibling_mime
                            .and_then(|m| validate_mime_type(m).ok())
                            .unwrap_or_else(|| {
                                if key == "image_base64" {
                                    "image/png".to_owned()
                                } else {
                                    "application/octet-stream".to_owned()
                                }
                            });
                        let decoded = match decode_base64_strict(s, self.policy.max_blob_bytes) {
                            Ok(bytes) => bytes,
                            Err(
                                ArtifactSpillError::InvalidBase64(_)
                                | ArtifactSpillError::BlobTooLarge { .. },
                            ) => return Ok(()),
                            Err(err) => return Err(err),
                        };
                        if key == "image_base64" && !has_valid_image_magic(&decoded) {
                            return Ok(());
                        }
                        let handle = self.spill_blob_bytes(&mime, &decoded)?;
                        *s = handle.uri();
                        handles.push(handle);
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.externalize_json_inner(item, None, None, handles)?;
                }
            }
            Value::Object(map) => {
                let obj_mime = map
                    .get("mime_type")
                    .or_else(|| map.get("mimeType"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                for (k, v) in map.iter_mut() {
                    self.externalize_json_inner(v, Some(k.as_str()), obj_mime.as_deref(), handles)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Reads a bounded byte range from a `local://` or `blob:sha256:` handle.
    ///
    /// `max_bytes` is strictly clamped to `policy.max_read_handle_bytes` (64 KiB
    /// by default) and reads via `Seek` + `Read::take` so large artifacts are
    /// never loaded wholly into memory. For `local://` text logs, pagination
    /// snaps non-EOF reads back to a UTF-8 character boundary so multi-byte
    /// CJK/emoji logs paginate losslessly with `text: Some(...)`.
    pub fn read_handle_range(
        &self,
        uri: &str,
        offset_bytes: u64,
        max_bytes: usize,
    ) -> Result<HandleReadChunk, ArtifactSpillError> {
        let parsed = ParsedHandleUri::parse(uri)?;
        let path = match &parsed {
            ParsedHandleUri::LocalLog { run_id, seq } => {
                let leaf = format!("{seq}.log");
                self.verify_existing_safe_path(&[".eostage", "cache", "logs", run_id, &leaf], uri)?
            }
            ParsedHandleUri::Blob { sha256 } => {
                let prefix = &sha256[..2];
                self.verify_existing_safe_path(
                    &[".eostage", "cache", "blobs", prefix, sha256],
                    uri,
                )?
            }
            ParsedHandleUri::StacItem { .. } => {
                return Err(ArtifactSpillError::UnsupportedHandleScheme(
                    "stac".to_owned(),
                ));
            }
        };

        let mut file = File::open(&path).map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                ArtifactSpillError::NotFound(uri.to_owned())
            } else {
                ArtifactSpillError::Io(err)
            }
        })?;
        let total_bytes = file.metadata()?.len();
        let effective_max = max_bytes.min(self.policy.max_read_handle_bytes);

        if offset_bytes >= total_bytes || effective_max == 0 {
            let clamped_offset = offset_bytes.min(total_bytes);
            return Ok(HandleReadChunk {
                uri: parsed.uri(),
                offset_bytes,
                next_offset_bytes: clamped_offset,
                total_bytes,
                bytes: Vec::new(),
                text: Some(String::new()),
                eof: offset_bytes >= total_bytes,
            });
        }

        file.seek(SeekFrom::Start(offset_bytes))?;
        let remaining = total_bytes.saturating_sub(offset_bytes);
        let to_read = (effective_max as u64).min(remaining) as usize;
        let mut bytes = Vec::with_capacity(to_read);
        file.take(to_read as u64).read_to_end(&mut bytes)?;

        let mut next_offset_bytes = offset_bytes.saturating_add(bytes.len() as u64);
        let mut eof = bytes.is_empty() || next_offset_bytes >= total_bytes;

        let text = match &parsed {
            ParsedHandleUri::LocalLog { .. } => {
                let allow_leading_continuation = offset_bytes > 0;
                if !eof {
                    let lead_skip = if allow_leading_continuation {
                        count_leading_utf8_continuation_bytes(&bytes)
                    } else {
                        0
                    };
                    if let Err(err) = std::str::from_utf8(&bytes[lead_skip..]) {
                        let aligned_len = lead_skip.saturating_add(err.valid_up_to());
                        if err.error_len().is_none() && aligned_len > 0 {
                            bytes.truncate(aligned_len);
                            next_offset_bytes = offset_bytes.saturating_add(bytes.len() as u64);
                            eof = bytes.is_empty() || next_offset_bytes >= total_bytes;
                        }
                    }
                }
                decode_log_chunk_utf8(&bytes, eof, allow_leading_continuation)
            }
            _ => String::from_utf8(bytes.clone()).ok(),
        };

        Ok(HandleReadChunk {
            uri: parsed.uri(),
            offset_bytes,
            next_offset_bytes,
            total_bytes,
            bytes,
            text,
            eof,
        })
    }

    /// Verifies via `lstat` that `workspace_root` itself is a non-symlink
    /// directory (while allowing OS ancestor symlinks such as `/tmp`).
    fn verify_workspace_root(&self) -> Result<(), ArtifactSpillError> {
        let meta = fs::symlink_metadata(&self.workspace_root)?;
        if meta.file_type().is_symlink() {
            return Err(ArtifactSpillError::SymlinkViolation(
                self.workspace_root.display().to_string(),
            ));
        }
        if !meta.is_dir() {
            return Err(ArtifactSpillError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "workspace_root is not a directory: {}",
                    self.workspace_root.display()
                ),
            )));
        }
        Ok(())
    }

    /// Walks relative components inside `workspace_root`, rejecting any symlink
    /// component while creating missing directories along the way.
    fn ensure_safe_dir(&self, rel_components: &[&str]) -> Result<PathBuf, ArtifactSpillError> {
        self.verify_workspace_root()?;
        let mut cur = self.workspace_root.clone();
        for comp in rel_components {
            cur.push(comp);
            match fs::symlink_metadata(&cur) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(ArtifactSpillError::SymlinkViolation(
                            cur.display().to_string(),
                        ));
                    }
                    if !meta.is_dir() {
                        return Err(ArtifactSpillError::Io(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!("cache path component is not a directory: {}", cur.display()),
                        )));
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    match fs::create_dir(&cur) {
                        Ok(()) => {}
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(e) => return Err(ArtifactSpillError::Io(e)),
                    }
                    let meta = fs::symlink_metadata(&cur)?;
                    if meta.file_type().is_symlink() {
                        return Err(ArtifactSpillError::SymlinkViolation(
                            cur.display().to_string(),
                        ));
                    }
                    if !meta.is_dir() {
                        return Err(ArtifactSpillError::Io(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!("cache path component is not a directory: {}", cur.display()),
                        )));
                    }
                }
                Err(err) => return Err(ArtifactSpillError::Io(err)),
            }
        }
        Ok(cur)
    }

    /// Verifies that every relative component inside `workspace_root` (including
    /// the leaf file) exists, is not a symlink, and the leaf is a regular file.
    fn verify_existing_safe_path(
        &self,
        rel_components: &[&str],
        uri: &str,
    ) -> Result<PathBuf, ArtifactSpillError> {
        self.verify_workspace_root()?;
        let mut cur = self.workspace_root.clone();
        let last_idx = rel_components.len().saturating_sub(1);
        for (idx, comp) in rel_components.iter().enumerate() {
            cur.push(comp);
            let meta = fs::symlink_metadata(&cur).map_err(|err| {
                if err.kind() == io::ErrorKind::NotFound {
                    ArtifactSpillError::NotFound(uri.to_owned())
                } else {
                    ArtifactSpillError::Io(err)
                }
            })?;
            if meta.file_type().is_symlink() {
                return Err(ArtifactSpillError::SymlinkViolation(
                    cur.display().to_string(),
                ));
            }
            if idx < last_idx {
                if !meta.is_dir() {
                    return Err(ArtifactSpillError::NotFound(uri.to_owned()));
                }
            } else if !meta.is_file() {
                return Err(ArtifactSpillError::Io(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "artifact handle does not resolve to a regular file",
                )));
            }
        }
        Ok(cur)
    }
}

/// Validates `run_id` strictly: `[A-Za-z0-9._-]`, length `1..=128`, no `..`,
/// and not `.` or `..`.
pub fn validate_run_id(run_id: &str) -> Result<(), ArtifactSpillError> {
    validate_safe_segment(run_id, MAX_RUN_ID_LEN, "run_id")
        .map_err(ArtifactSpillError::InvalidRunId)
}

fn validate_safe_segment(seg: &str, max_len: usize, label: &str) -> Result<(), String> {
    if seg.is_empty() || seg.len() > max_len {
        return Err(format!("{label} length must be in 1..={max_len}"));
    }
    if seg == "." || seg == ".." || seg.contains("..") {
        return Err(format!("{label} must not be '.' or contain '..'"));
    }
    if !seg
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(format!(
            "{label} may only contain ASCII letters, digits, '.', '_', or '-'"
        ));
    }
    Ok(())
}

fn is_valid_sha256_hex(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn validate_mime_type(raw: &str) -> Result<String, ArtifactSpillError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_MIME_TYPE_LEN {
        return Err(ArtifactSpillError::InvalidMimeType(
            "MIME type is empty or exceeds maximum length".to_owned(),
        ));
    }
    let Some((major, minor)) = trimmed.split_once('/') else {
        return Err(ArtifactSpillError::InvalidMimeType(
            "MIME type must have form <type>/<subtype>".to_owned(),
        ));
    };
    if major.is_empty() || minor.is_empty() || minor.contains('/') {
        return Err(ArtifactSpillError::InvalidMimeType(
            "MIME type has empty or nested segments".to_owned(),
        ));
    }
    let valid_token = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-' | b'_'))
    };
    if !valid_token(major) || !valid_token(minor) {
        return Err(ArtifactSpillError::InvalidMimeType(
            "MIME type contains disallowed characters".to_owned(),
        ));
    }
    Ok(format!(
        "{}/{}",
        major.to_ascii_lowercase(),
        minor.to_ascii_lowercase()
    ))
}

fn parse_image_data_uri(s: &str) -> Option<(String, &str)> {
    let rest = s.strip_prefix("data:")?;
    let (header, payload) = rest.split_once(',')?;
    let mime_raw = header.strip_suffix(";base64")?;
    let lower_mime = mime_raw.to_ascii_lowercase();
    if !lower_mime.starts_with("image/") {
        return None;
    }
    let normalized = validate_mime_type(&lower_mime).ok()?;
    Some((normalized, payload))
}

fn has_valid_image_magic(bytes: &[u8]) -> bool {
    // PNG
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return true;
    }
    // JPEG
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return true;
    }
    // WebP
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return true;
    }
    // GIF
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return true;
    }
    // TIFF (little-endian or big-endian, standard or BigTIFF)
    if bytes.starts_with(&[b'I', b'I', 0x2A, 0x00])
        || bytes.starts_with(&[b'M', b'M', 0x00, 0x2A])
        || bytes.starts_with(&[b'I', b'I', 0x2B, 0x00])
        || bytes.starts_with(&[b'M', b'M', 0x00, 0x2B])
    {
        return true;
    }
    // BMP
    if bytes.len() >= 14 && bytes.starts_with(b"BM") {
        return true;
    }
    false
}

fn is_b64_mime_whitespace(b: u8) -> bool {
    matches!(b, b'\r' | b'\n' | b' ' | b'\t')
}

fn decode_base64_strict(
    input: &str,
    max_decoded_bytes: usize,
) -> Result<Vec<u8>, ArtifactSpillError> {
    let mut non_ws_len = 0usize;
    let mut has_ws = false;
    let mut trailing_pad = 0usize;
    for &b in input.as_bytes() {
        if is_b64_mime_whitespace(b) {
            has_ws = true;
            continue;
        }
        non_ws_len += 1;
        if b == b'=' {
            trailing_pad += 1;
        } else {
            trailing_pad = 0;
        }
    }

    if non_ws_len == 0 {
        return Err(ArtifactSpillError::InvalidBase64(
            "base64 payload is empty".to_owned(),
        ));
    }
    if !non_ws_len.is_multiple_of(4) {
        return Err(ArtifactSpillError::InvalidBase64(
            "base64 payload length must be a multiple of 4".to_owned(),
        ));
    }

    let estimated_decoded = (non_ws_len / 4)
        .saturating_mul(3)
        .saturating_sub(trailing_pad.min(2));
    if estimated_decoded > max_decoded_bytes {
        return Err(ArtifactSpillError::BlobTooLarge {
            size: estimated_decoded,
            limit: max_decoded_bytes,
        });
    }

    let decoded = if has_ws {
        let mut cleaned = Vec::with_capacity(non_ws_len);
        for &b in input.as_bytes() {
            if !is_b64_mime_whitespace(b) {
                cleaned.push(b);
            }
        }
        base64::engine::general_purpose::STANDARD
            .decode(&cleaned)
            .map_err(|err| ArtifactSpillError::InvalidBase64(err.to_string()))?
    } else {
        base64::engine::general_purpose::STANDARD
            .decode(input)
            .map_err(|err| ArtifactSpillError::InvalidBase64(err.to_string()))?
    };

    if decoded.len() > max_decoded_bytes {
        return Err(ArtifactSpillError::BlobTooLarge {
            size: decoded.len(),
            limit: max_decoded_bytes,
        });
    }
    Ok(decoded)
}

fn count_leading_utf8_continuation_bytes(bytes: &[u8]) -> usize {
    let mut lead_skip = 0usize;
    while lead_skip < bytes.len()
        && lead_skip < 3
        && (bytes[lead_skip] & 0b1100_0000) == 0b1000_0000
    {
        lead_skip += 1;
    }
    lead_skip
}

fn decode_log_chunk_utf8(
    bytes: &[u8],
    eof: bool,
    allow_leading_continuation: bool,
) -> Option<String> {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return Some(s.to_owned());
    }
    let lead_skip = if allow_leading_continuation {
        count_leading_utf8_continuation_bytes(bytes)
    } else {
        0
    };
    let slice = &bytes[lead_skip..];
    match std::str::from_utf8(slice) {
        Ok(s) => Some(s.to_owned()),
        Err(err)
            if !eof
                && err.error_len().is_none()
                && slice.len().saturating_sub(err.valid_up_to()) <= 3 =>
        {
            std::str::from_utf8(&slice[..err.valid_up_to()])
                .ok()
                .map(str::to_owned)
        }
        Err(_) => None,
    }
}

fn sha256_hex_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn verify_leaf_not_symlink_or_dir(target: &Path) -> Result<(), ArtifactSpillError> {
    match fs::symlink_metadata(target) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(ArtifactSpillError::SymlinkViolation(
                    target.display().to_string(),
                ));
            }
            if !meta.is_file() {
                return Err(ArtifactSpillError::Io(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "artifact target path is not a regular file",
                )));
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(ArtifactSpillError::Io(err)),
    }
}

fn next_available_log_seq(dir: &Path) -> Result<u64, ArtifactSpillError> {
    let mut max_seq: u64 = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Some(seq_str) = name_str.strip_suffix(".log") else {
            continue;
        };
        if !seq_str.is_empty() && seq_str.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(seq) = seq_str.parse::<u64>() {
                if seq > max_seq {
                    max_seq = seq;
                }
            }
        }
    }
    Ok(max_seq.saturating_add(1).max(1))
}

fn write_atomic_next_log(
    dir: &Path,
    start_seq: u64,
    payload: &[u8],
) -> Result<u64, ArtifactSpillError> {
    let temp_seq = TEMP_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let temp_path = dir.join(format!(".next.log.tmp-{pid}-{temp_seq}"));

    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temp_path)?;
    let write_res = (|| -> io::Result<()> {
        file.write_all(payload)?;
        file.flush()?;
        Ok(())
    })();
    drop(file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(ArtifactSpillError::Io(err));
    }

    let mut seq = start_seq.max(1);
    for _ in 0..MAX_NEXT_SEQ_PROBES {
        let target = dir.join(format!("{seq}.log"));
        match fs::hard_link(&temp_path, &target) {
            Ok(()) => {
                let _ = fs::remove_file(&temp_path);
                return Ok(seq);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                seq = seq.saturating_add(1);
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::Unsupported | io::ErrorKind::PermissionDenied
                ) || err.raw_os_error() == Some(1) =>
            {
                match OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(&target)
                {
                    Ok(mut direct) => {
                        let res = (|| -> io::Result<()> {
                            direct.write_all(payload)?;
                            direct.flush()?;
                            Ok(())
                        })();
                        drop(direct);
                        let _ = fs::remove_file(&temp_path);
                        if let Err(io_err) = res {
                            let _ = fs::remove_file(&target);
                            return Err(ArtifactSpillError::Io(io_err));
                        }
                        return Ok(seq);
                    }
                    Err(open_err) if open_err.kind() == io::ErrorKind::AlreadyExists => {
                        seq = seq.saturating_add(1);
                    }
                    Err(open_err) => {
                        let _ = fs::remove_file(&temp_path);
                        return Err(ArtifactSpillError::Io(open_err));
                    }
                }
            }
            Err(err) => {
                let _ = fs::remove_file(&temp_path);
                return Err(ArtifactSpillError::Io(err));
            }
        }
    }

    let _ = fs::remove_file(&temp_path);
    Err(ArtifactSpillError::Io(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "exhausted log sequence allocation attempts",
    )))
}

fn write_atomic_file(dir: &Path, target: &Path, payload: &[u8]) -> Result<(), ArtifactSpillError> {
    let seq = TEMP_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let leaf = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("artifact");
    let temp_path = dir.join(format!(".{leaf}.tmp-{pid}-{seq}"));

    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temp_path)?;
    let write_res = (|| -> io::Result<()> {
        file.write_all(payload)?;
        file.flush()?;
        Ok(())
    })();
    drop(file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(ArtifactSpillError::Io(err));
    }

    if let Err(err) = fs::rename(&temp_path, target) {
        let _ = fs::remove_file(&temp_path);
        return Err(ArtifactSpillError::Io(err));
    }
    Ok(())
}

/// Returns the largest byte index `<= max_bytes` that lies on a UTF-8 char boundary.
pub fn floor_utf8_boundary(s: &str, max_bytes: usize) -> usize {
    if max_bytes >= s.len() {
        return s.len();
    }
    let mut idx = max_bytes;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Returns the smallest byte index `>= min_bytes` that lies on a UTF-8 char boundary.
pub fn ceil_utf8_boundary(s: &str, min_bytes: usize) -> usize {
    if min_bytes >= s.len() {
        return s.len();
    }
    let mut idx = min_bytes;
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

/// Returns a UTF-8 prefix of `s` with byte length `<= max_bytes`.
pub fn slice_head_utf8(s: &str, max_bytes: usize) -> &str {
    &s[..floor_utf8_boundary(s, max_bytes)]
}

/// Returns a UTF-8 suffix of `s` with byte length `<= max_bytes`.
pub fn slice_tail_utf8(s: &str, max_bytes: usize) -> &str {
    if max_bytes >= s.len() {
        return s;
    }
    let start = ceil_utf8_boundary(s, s.len().saturating_sub(max_bytes));
    &s[start..]
}

/// Bounds `content` to at most `max_bytes`, preserving up to `head_bytes` from
/// the start and filling the remaining budget with a rolling tail separated by
/// a clear UTF-8 truncation marker.
fn bound_log_content(content: &str, max_bytes: usize, head_bytes: usize) -> (String, bool) {
    if content.len() <= max_bytes {
        return (content.to_owned(), false);
    }
    if max_bytes == 0 {
        return (String::new(), true);
    }
    if max_bytes <= TRUNCATION_MARKER.len() {
        return (slice_head_utf8(content, max_bytes).to_owned(), true);
    }
    let usable = max_bytes - TRUNCATION_MARKER.len();
    let head_budget = head_bytes.min(usable);
    let tail_budget = usable.saturating_sub(head_budget);
    let head = slice_head_utf8(content, head_budget);
    let tail = slice_tail_utf8(&content[head.len()..], tail_budget);
    let mut out = String::with_capacity(head.len() + TRUNCATION_MARKER.len() + tail.len());
    out.push_str(head);
    out.push_str(TRUNCATION_MARKER);
    out.push_str(tail);
    (out, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_workspace(label: &str) -> PathBuf {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "eostage-artifact-spill-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn inline_vs_spill_boundary_at_32768_and_32769_bytes() {
        let ws = temp_workspace("boundary");
        let spiller = ArtifactSpiller::with_default_policy(ws.clone());

        let exact_inline = "a".repeat(32_768);
        let res_inline = spiller
            .spill_text_if_needed("run-01", 1, &exact_inline)
            .unwrap();
        assert_eq!(res_inline, SpillOutcome::Inline(exact_inline));
        assert!(!ws.join(".eostage/cache/logs/run-01/1.log").exists());

        let one_over = format!("HEAD-{}TAIL", "b".repeat(32_760));
        assert_eq!(one_over.len(), 32_769);
        let res_spilled = spiller
            .spill_text_if_needed("run-01", 2, &one_over)
            .unwrap();
        match res_spilled {
            SpillOutcome::Spilled {
                handle,
                compact_reference,
            } => {
                assert_eq!(handle.uri(), "local://run-01/2.log");
                match &handle {
                    ArtifactHandle::LocalLog {
                        run_id,
                        seq,
                        bytes,
                        truncated,
                        head_preview,
                        tail_preview,
                    } => {
                        assert_eq!(run_id, "run-01");
                        assert_eq!(*seq, 2);
                        assert_eq!(*bytes, 32_769);
                        assert!(!truncated);
                        assert!(head_preview.starts_with("HEAD-"));
                        assert!(tail_preview.ends_with("TAIL"));
                    }
                    other => panic!("expected LocalLog handle, got {other:?}"),
                }
                assert!(compact_reference.contains("local://run-01/2.log"));
                assert!(compact_reference.contains("32769 bytes"));
                assert!(ws.join(".eostage/cache/logs/run-01/2.log").is_file());
            }
            SpillOutcome::Inline(_) => panic!("expected spilled outcome for 32769 bytes"),
        }

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn utf8_boundary_slicing_handles_cjk_and_emoji_without_panicking() {
        let ws = temp_workspace("utf8");
        let policy = SpilloverPolicy {
            inline_max_bytes: 32,
            preview_head_bytes: 11,
            preview_tail_bytes: 11,
            artifact_max_bytes: 256,
            artifact_head_bytes: 61,
            ..SpilloverPolicy::default()
        };
        let spiller = ArtifactSpiller::new(ws.clone(), policy);

        // Mix 3-byte CJK ideographs and 4-byte emoji so odd byte offsets land mid-codepoint.
        let payload = "🛰️遥感干涉图处理结果🔥".repeat(40);
        let outcome = spiller
            .spill_text_if_needed("run-utf8", 7, &payload)
            .unwrap();
        match outcome {
            SpillOutcome::Spilled { handle, .. } => match handle {
                ArtifactHandle::LocalLog {
                    truncated,
                    bytes,
                    head_preview,
                    tail_preview,
                    ..
                } => {
                    assert!(truncated);
                    assert!(bytes <= 256);
                    assert!(head_preview.len() <= 11);
                    assert!(tail_preview.len() <= 11);
                }
                other => panic!("expected LocalLog, got {other:?}"),
            },
            SpillOutcome::Inline(_) => panic!("expected spill"),
        }

        // Direct boundary checks on 4-byte emoji.
        assert_eq!(slice_head_utf8("🛰️abc", 2), "");
        assert_eq!(slice_tail_utf8("abc🛰️", 2), "");

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn rolling_tail_truncation_bounds_artifacts_over_16_mib() {
        let ws = temp_workspace("rolling-16mib");
        let spiller = ArtifactSpiller::with_default_policy(ws.clone());

        let total_len = 17 * 1024 * 1024;
        let head_tag = "HEAD-MARKER-START:";
        let tail_tag = ":TAIL-MARKER-END";
        let mut big = String::with_capacity(total_len);
        big.push_str(head_tag);
        big.push_str(&"x".repeat(total_len - head_tag.len() - tail_tag.len()));
        big.push_str(tail_tag);
        assert_eq!(big.len(), total_len);

        let outcome = spiller.spill_text_if_needed("run-big", 1, &big).unwrap();
        let uri = match outcome {
            SpillOutcome::Spilled { handle, .. } => match &handle {
                ArtifactHandle::LocalLog {
                    bytes,
                    truncated,
                    head_preview,
                    tail_preview,
                    ..
                } => {
                    assert!(*truncated);
                    assert!(*bytes <= DEFAULT_ARTIFACT_MAX_BYTES as u64);
                    assert!(head_preview.starts_with(head_tag));
                    assert!(tail_preview.ends_with(tail_tag));
                    handle.uri()
                }
                other => panic!("expected LocalLog, got {other:?}"),
            },
            SpillOutcome::Inline(_) => panic!("expected spill for 17 MiB input"),
        };

        // Verify the truncation marker sits right after the 3 MiB head boundary.
        let around_head = spiller
            .read_handle_range(&uri, (DEFAULT_ARTIFACT_HEAD_BYTES - 16) as u64, 256)
            .unwrap();
        let around_text = around_head.text.unwrap();
        assert!(around_text.contains("artifact truncated"));

        // Verify the rolling tail ends with the original tail marker.
        let tail_start = around_head.total_bytes - tail_tag.len() as u64;
        let tail_chunk = spiller
            .read_handle_range(&uri, tail_start, tail_tag.len())
            .unwrap();
        assert_eq!(tail_chunk.text.as_deref(), Some(tail_tag));
        assert!(tail_chunk.eof);

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn base64_image_externalization_threshold_and_deduplication() {
        let ws = temp_workspace("b64");
        let spiller = ArtifactSpiller::with_default_policy(ws.clone());

        let small_bytes = vec![0x89, b'P', b'N', b'G', 1, 2, 3, 4];
        let small_b64 = base64::engine::general_purpose::STANDARD.encode(&small_bytes);
        assert!(small_b64.len() <= DEFAULT_BLOB_B64_THRESHOLD_CHARS);

        let mut large_bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        large_bytes.resize(900, 0xAB); // 1200 base64 chars (> 1024)
        let large_b64 = base64::engine::general_purpose::STANDARD.encode(&large_bytes);
        assert!(large_b64.len() > DEFAULT_BLOB_B64_THRESHOLD_CHARS);

        let data_uri_small = format!("data:image/png;base64,{small_b64}");
        let data_uri_large = format!("data:image/png;base64,{large_b64}");

        let mut doc = json!({
            "small_uri": data_uri_small,
            "large_uri": data_uri_large,
            "duplicate_uri": data_uri_large,
            "nested": {
                "mime_type": "image/jpeg",
                "image_base64": large_b64,
                "small_raw": {
                    "base64": small_b64
                }
            }
        });

        let handles = spiller.externalize_base64_in_json(&mut doc).unwrap();
        assert_eq!(handles.len(), 3);
        // Small payloads remain inline untouched.
        assert_eq!(doc["small_uri"], json!(data_uri_small));
        assert_eq!(doc["nested"]["small_raw"]["base64"], json!(small_b64));

        // Large payloads were replaced with identical content-addressed blob URIs.
        let expected_sha = sha256_hex_bytes(&large_bytes);
        let expected_uri = format!("blob:sha256:{expected_sha}");
        assert_eq!(doc["large_uri"], json!(expected_uri));
        assert_eq!(doc["duplicate_uri"], json!(expected_uri));
        assert_eq!(doc["nested"]["image_base64"], json!(expected_uri));

        // Only one deduplicated blob file exists on disk.
        let blob_path = ws
            .join(".eostage/cache/blobs")
            .join(&expected_sha[..2])
            .join(&expected_sha);
        assert!(blob_path.is_file());
        assert_eq!(fs::read(&blob_path).unwrap(), large_bytes);

        // Idempotent on second pass.
        let second = spiller.externalize_base64_in_json(&mut doc).unwrap();
        assert!(second.is_empty());

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn read_handle_range_clamps_to_64kib_and_paginates_cleanly() {
        let ws = temp_workspace("range-read");
        let spiller = ArtifactSpiller::with_default_policy(ws.clone());

        let payload: Vec<u8> = (0..150_000usize).map(|i| b'A' + (i % 26) as u8).collect();
        let text = String::from_utf8(payload.clone()).unwrap();
        let outcome = spiller.spill_text_if_needed("run-page", 3, &text).unwrap();
        let uri = match outcome {
            SpillOutcome::Spilled { handle, .. } => handle.uri(),
            SpillOutcome::Inline(_) => panic!("expected spill"),
        };

        // Requesting 1 MiB must be hard-clamped to 64 KiB.
        let chunk1 = spiller.read_handle_range(&uri, 0, 1_048_576).unwrap();
        assert_eq!(chunk1.bytes.len(), DEFAULT_MAX_READ_HANDLE_BYTES);
        assert_eq!(chunk1.offset_bytes, 0);
        assert_eq!(chunk1.next_offset_bytes, 65_536);
        assert_eq!(chunk1.total_bytes, 150_000);
        assert!(!chunk1.eof);

        let chunk2 = spiller
            .read_handle_range(&uri, chunk1.next_offset_bytes, 1_048_576)
            .unwrap();
        assert_eq!(chunk2.bytes.len(), DEFAULT_MAX_READ_HANDLE_BYTES);
        assert_eq!(chunk2.next_offset_bytes, 131_072);
        assert!(!chunk2.eof);

        let chunk3 = spiller
            .read_handle_range(&uri, chunk2.next_offset_bytes, 1_048_576)
            .unwrap();
        assert_eq!(chunk3.bytes.len(), 150_000 - 131_072);
        assert_eq!(chunk3.next_offset_bytes, 150_000);
        assert!(chunk3.eof);

        let mut reassembled = Vec::new();
        reassembled.extend_from_slice(&chunk1.bytes);
        reassembled.extend_from_slice(&chunk2.bytes);
        reassembled.extend_from_slice(&chunk3.bytes);
        assert_eq!(reassembled, payload);

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn security_rejects_traversal_malformed_hex_and_cache_symlink_escape() {
        // URI validation rejects traversal, uppercase/non-hex, NUL, and bad segments.
        for bad_uri in [
            "",
            "local://../escape/1.log",
            "local://run..1/1.log",
            "local://./1.log",
            "local://run/sub/1.log",
            "local://run\\evil/1.log",
            "local://run/abc.log",
            "local://run/1.txt",
            "local://run/\0.log",
            "blob:sha256:ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef0123456789",
            "blob:sha256:short",
            "blob:sha256:zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            "stac://../secret",
            "stac://a/b",
            "file:///etc/passwd",
        ] {
            assert!(
                ParsedHandleUri::parse(bad_uri).is_err(),
                "expected URI rejection for {bad_uri:?}"
            );
        }

        // Valid URIs parse cleanly.
        assert_eq!(
            ParsedHandleUri::parse("local://run_2026-01.a/42.log").unwrap(),
            ParsedHandleUri::LocalLog {
                run_id: "run_2026-01.a".to_owned(),
                seq: 42
            }
        );
        let valid_sha = "0123456789abcdef".repeat(4);
        assert_eq!(
            ParsedHandleUri::parse(&format!("blob:sha256:{valid_sha}")).unwrap(),
            ParsedHandleUri::Blob { sha256: valid_sha }
        );
        assert_eq!(
            ParsedHandleUri::parse("stac://S1A_IW_SLC_20260101").unwrap(),
            ParsedHandleUri::StacItem {
                item_id: "S1A_IW_SLC_20260101".to_owned()
            }
        );

        // Symlink escape inside `<workspace_root>/.eostage/cache` must be rejected.
        let ws = temp_workspace("symlink");
        let outside = temp_workspace("outside");
        fs::write(outside.join("1.log"), b"secret outside content").unwrap();
        let logs_dir = ws.join(".eostage/cache/logs");
        fs::create_dir_all(&logs_dir).unwrap();

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, logs_dir.join("evil-run")).unwrap();
            let spiller = ArtifactSpiller::with_default_policy(ws.clone());

            let read_err = spiller
                .read_handle_range("local://evil-run/1.log", 0, 1024)
                .unwrap_err();
            assert!(matches!(read_err, ArtifactSpillError::SymlinkViolation(_)));

            let write_err = spiller
                .spill_text_if_needed("evil-run", 2, &"z".repeat(40_000))
                .unwrap_err();
            assert!(matches!(write_err, ArtifactSpillError::SymlinkViolation(_)));
            assert!(!outside.join("2.log").exists());
        }

        let _ = fs::remove_dir_all(&ws);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn spilled_references_and_externalized_blobs_survive_outbound_and_safe_value() {
        use insar_agent_model::Message;

        let ws = temp_workspace("wire-gate");
        let spiller = ArtifactSpiller::with_default_policy(ws.clone());

        let big_log = format!("START-LOG\n{}END-LOG", "log-entry-line\n".repeat(3_000));
        let compact_ref = match spiller
            .spill_text_if_needed("run-wire", 1, &big_log)
            .unwrap()
        {
            SpillOutcome::Spilled {
                compact_reference, ..
            } => compact_reference,
            SpillOutcome::Inline(_) => panic!("expected spill"),
        };

        let mut png_bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png_bytes.resize(1_024, 0x42);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
        let mut tool_json = json!({
            "summary": compact_ref,
            "quicklook": format!("data:image/png;base64,{b64}"),
        });
        let handles = spiller.externalize_base64_in_json(&mut tool_json).unwrap();
        assert_eq!(handles.len(), 1);
        let blob_uri = handles[0].uri();

        let msgs = vec![
            Message {
                role: "assistant".into(),
                content: format!("Spilled output: {compact_ref}\nBlob: {blob_uri}"),
            },
            Message {
                role: "tool".into(),
                content: json!({"id": "call-wire", "result": tool_json}).to_string(),
            },
        ];
        let outbound_msgs = crate::outbound::messages(&msgs);
        assert!(outbound_msgs[0].content.contains("local://run-wire/1.log"));
        assert!(outbound_msgs[0].content.contains(&blob_uri));
        assert!(!outbound_msgs[0]
            .content
            .contains(crate::outbound::TEXT_MARKER));
        assert!(outbound_msgs[1].content.contains("local://run-wire/1.log"));
        assert!(outbound_msgs[1].content.contains(&blob_uri));
        assert!(!outbound_msgs[1]
            .content
            .contains(crate::outbound::VALUE_MARKER));

        for m in &outbound_msgs {
            assert_eq!(
                crate::run::safe_value(&json!(m.content)).expect("must pass safe_value"),
                json!(m.content)
            );
        }

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn spill_text_next_allocates_monotonic_collision_free_sequences() {
        let ws = temp_workspace("next-seq");
        let spiller = ArtifactSpiller::with_default_policy(ws.clone());

        // Online spill writes seq=1.
        let (h1, _) = spiller.spill_text_always("run-seq", 1, "online-1").unwrap();
        assert_eq!(h1.uri(), "local://run-seq/1.log");

        // Subsequent spill_text_next calls allocate 2 and 3 without overwriting 1.
        let (h2, _) = spiller.spill_text_next("run-seq", "pass1-entry").unwrap();
        let (h3, _) = spiller.spill_text_next("run-seq", "pass2-entry").unwrap();
        assert_eq!(h2.uri(), "local://run-seq/2.log");
        assert_eq!(h3.uri(), "local://run-seq/3.log");

        assert_eq!(
            spiller
                .read_handle_range(&h1.uri(), 0, 1024)
                .unwrap()
                .text
                .as_deref(),
            Some("online-1")
        );
        assert_eq!(
            spiller
                .read_handle_range(&h2.uri(), 0, 1024)
                .unwrap()
                .text
                .as_deref(),
            Some("pass1-entry")
        );
        assert_eq!(
            spiller
                .read_handle_range(&h3.uri(), 0, 1024)
                .unwrap()
                .text
                .as_deref(),
            Some("pass2-entry")
        );

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn read_handle_range_paginates_150kb_cjk_and_emoji_losslessly_and_handles_mid_codepoint_offsets(
    ) {
        let ws = temp_workspace("utf8-pagination");
        let spiller = ArtifactSpiller::with_default_policy(ws.clone());

        // 3-byte CJK + 4-byte emoji + ASCII repeated to >150 KB.
        let unit = "🛰️遥感干涉图处理结果🔥OK!";
        let mut payload = String::with_capacity(160_000);
        while payload.len() < 155_000 {
            payload.push_str(unit);
        }
        let (handle, _) = spiller.spill_text_next("run-utf8-page", &payload).unwrap();
        let uri = handle.uri();

        let mut offset = 0u64;
        let mut reassembled = String::new();
        let mut pages = 0usize;
        loop {
            let chunk = spiller.read_handle_range(&uri, offset, 65_536).unwrap();
            let text = chunk
                .text
                .expect("every sequential LocalLog page must decode to valid UTF-8");
            reassembled.push_str(&text);
            pages += 1;
            if chunk.eof {
                break;
            }
            assert!(chunk.next_offset_bytes > offset);
            offset = chunk.next_offset_bytes;
            assert!(pages < 10, "pagination did not converge");
        }
        assert!(pages >= 3);
        assert_eq!(reassembled, payload);

        // Arbitrary mid-codepoint offset (byte 1 inside 4-byte emoji) still yields text: Some(...).
        let mid_chunk = spiller.read_handle_range(&uri, 1, 128).unwrap();
        assert!(mid_chunk.text.is_some());
        assert!(!mid_chunk.text.as_deref().unwrap_or_default().is_empty());

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn read_handle_range_aligns_offsets_after_leading_continuation_bytes_and_never_stalls() {
        let ws = temp_workspace("utf8-mid-start-align");
        let spiller = ArtifactSpiller::with_default_policy(ws.clone());

        // Three 4-byte emojis (12 bytes total). Starting at offset 1 with max_bytes = 5
        // lands inside the first emoji and splits the second emoji at the chunk tail.
        let (handle, _) = spiller.spill_text_next("run-emoji", "😀😀😀").unwrap();
        let uri = handle.uri();

        let mut offset = 1u64;
        let mut reassembled = String::new();
        let mut pages = 0usize;
        loop {
            let chunk = spiller.read_handle_range(&uri, offset, 5).unwrap();
            let text = chunk
                .text
                .expect("LocalLog chunks must decode cleanly after skipping partial lead bytes");
            reassembled.push_str(&text);
            pages += 1;
            if chunk.eof {
                assert_eq!(chunk.next_offset_bytes, 12);
                break;
            }
            assert!(
                chunk.next_offset_bytes > offset,
                "pagination must make strictly positive progress"
            );
            offset = chunk.next_offset_bytes;
            assert!(pages < 10, "pagination did not converge");
        }
        assert_eq!(pages, 3);
        assert_eq!(reassembled, "😀😀");

        // Guard: max_bytes < 4 (cannot fit a 4-byte emoji) must still make strictly positive
        // progress and reach EOF cleanly without stalling at offset 0.
        let (single_handle, _) = spiller.spill_text_next("run-emoji-tiny", "😀").unwrap();
        let single_uri = single_handle.uri();

        let mut tiny_offset = 0u64;
        let mut tiny_pages = 0usize;
        loop {
            let chunk = spiller
                .read_handle_range(&single_uri, tiny_offset, 2)
                .unwrap();
            tiny_pages += 1;
            assert!(
                chunk.next_offset_bytes > tiny_offset,
                "max_bytes = 2 on 4-byte emoji must still advance offset"
            );
            if chunk.eof {
                assert_eq!(chunk.next_offset_bytes, 4);
                break;
            }
            tiny_offset = chunk.next_offset_bytes;
            assert!(tiny_pages < 5, "tiny-window pagination did not converge");
        }
        assert_eq!(tiny_pages, 2);

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn base64_externalization_tolerates_mime_whitespace_enforces_max_blob_bytes_and_skips_invalid_inputs(
    ) {
        let ws = temp_workspace("b64-hardening");
        let policy = SpilloverPolicy {
            blob_b64_threshold_chars: 64,
            max_blob_bytes: 2_048,
            ..SpilloverPolicy::default()
        };
        let spiller = ArtifactSpiller::new(ws.clone(), policy);

        // Valid PNG wrapped with RFC 2045 CRLF line breaks.
        let mut valid_png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        valid_png.resize(300, 0x33);
        let raw_b64 = base64::engine::general_purpose::STANDARD.encode(&valid_png);
        let wrapped_b64 = raw_b64
            .as_bytes()
            .chunks(76)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect::<Vec<_>>()
            .join("\r\n");

        // Oversized PNG exceeding max_blob_bytes (2048).
        let mut oversized_png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        oversized_png.resize(3_000, 0x55);
        let oversized_b64 = base64::engine::general_purpose::STANDARD.encode(&oversized_png);
        assert!(matches!(
            spiller.spill_blob_bytes("image/png", &oversized_png),
            Err(ArtifactSpillError::BlobTooLarge {
                size: 3_000,
                limit: 2_048
            })
        ));

        // Non-image bytes masquerading as image_base64.
        let fake_image_b64 = base64::engine::general_purpose::STANDARD.encode(vec![0x11u8; 200]);
        // Invalid base64 string.
        let invalid_b64 = format!("not-valid-base64!!!{}", "@".repeat(100));

        let mut doc = json!({
            "wrapped_valid": format!("data:image/png;base64,{wrapped_b64}"),
            "oversized": {
                "image_base64": oversized_b64
            },
            "bad_magic": {
                "image_base64": fake_image_b64
            },
            "broken": {
                "base64": invalid_b64
            }
        });

        let handles = spiller.externalize_base64_in_json(&mut doc).unwrap();
        assert_eq!(handles.len(), 1);
        assert_eq!(doc["wrapped_valid"], json!(handles[0].uri()));
        // Invalid, oversized, and non-image strings are left untouched instead of aborting.
        assert_eq!(doc["oversized"]["image_base64"], json!(oversized_b64));
        assert_eq!(doc["bad_magic"]["image_base64"], json!(fake_image_b64));
        assert_eq!(doc["broken"]["base64"], json!(invalid_b64));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn security_rejects_symlink_workspace_root_and_rewrites_truncated_blobs() {
        let ws = temp_workspace("ws-root-check");
        let spiller = ArtifactSpiller::with_default_policy(ws.clone());

        // Truncated existing blob is repaired atomically on next spill_blob_bytes.
        let payload = b"coherent-blob-payload-bytes";
        let handle = spiller
            .spill_blob_bytes("application/octet-stream", payload)
            .unwrap();
        let sha = match &handle {
            ArtifactHandle::Blob { sha256, .. } => sha256.clone(),
            other => panic!("expected Blob handle, got {other:?}"),
        };
        let blob_path = ws.join(".eostage/cache/blobs").join(&sha[..2]).join(&sha);
        fs::write(&blob_path, b"short").unwrap();
        assert_eq!(fs::metadata(&blob_path).unwrap().len(), 5);

        let repaired = spiller
            .spill_blob_bytes("application/octet-stream", payload)
            .unwrap();
        assert_eq!(repaired.uri(), handle.uri());
        assert_eq!(fs::read(&blob_path).unwrap(), payload);

        #[cfg(unix)]
        {
            let link_parent = temp_workspace("ws-symlink-parent");
            let link_ws = link_parent.join("symlink-ws");
            std::os::unix::fs::symlink(&ws, &link_ws).unwrap();
            let bad_spiller = ArtifactSpiller::with_default_policy(link_ws);
            let err = bad_spiller
                .spill_text_next("run-root", "hello")
                .unwrap_err();
            assert!(matches!(err, ArtifactSpillError::SymlinkViolation(_)));
            let read_err = bad_spiller
                .read_handle_range(&handle.uri(), 0, 64)
                .unwrap_err();
            assert!(matches!(read_err, ArtifactSpillError::SymlinkViolation(_)));
            let _ = fs::remove_dir_all(&link_parent);
        }

        let _ = fs::remove_dir_all(&ws);
    }
}
