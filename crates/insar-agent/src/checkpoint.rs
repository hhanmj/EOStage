//! Pure-Rust content-addressed Zone W tree snapshots, touched-paths-only
//! rewind, and branch fork DAG.
//!
//! All state is stored strictly inside `<zone_w_root>/.eostage/snapshots/`:
//! - Content-addressed blobs: `.eostage/snapshots/objects/<sha256[0..2]>/<sha256>`
//! - Append-only session DAG ledger: `.eostage/snapshots/sessions/<session_id>.jsonl`
//! - Branch head registry: `.eostage/snapshots/branches/<session_id>.json`
//! - Advisory concurrency lock: `.eostage/snapshots/checkpoint.lock`
//!
//! No external `git` binary is required, and external read-only mounts (Zone R)
//! are never inspected or modified.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::history;
use crate::outbound;
use crate::session;

/// Default branch name for new sessions.
pub const DEFAULT_BRANCH_NAME: &str = "main";
/// Default maximum single-file size stored in the content-addressed object store (16 MiB).
pub const DEFAULT_MAX_SNAPSHOT_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Default maximum number of checkpoints allowed per session.
pub const DEFAULT_MAX_CHECKPOINTS_PER_SESSION: usize = 200;
/// Maximum character length for a persisted branch summary (~2,048 tokens).
pub const MAX_BRANCH_SUMMARY_CHARS: usize = 8_192;

const MAX_IDENT_BYTES: usize = 128;
const MAX_REL_PATH_BYTES: usize = 2_048;
const LARGE_FILE_SAMPLE_BYTES: usize = 64 * 1024;
const INTERNAL_EOSTAGE_DIR: &str = ".eostage";
const ATOMIC_TMP_PREFIX: &str = ".eostage_tmp_";
const MAX_ATOMIC_TMP_ATTEMPTS: usize = 64;
const PRE_SCRUB_SUMMARY_MAX_CHARS: usize = MAX_BRANCH_SUMMARY_CHARS * 4;
const LOCK_TIMEOUT: Duration = Duration::from_secs(10);

static ATOMIC_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);
static STORE_IN_PROCESS_LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();

/// Error returned by [`CheckpointStore`] operations.
#[derive(Debug, Error)]
pub enum CheckpointError {
    #[error("invalid {kind} identifier: {reason}")]
    InvalidIdentifier {
        kind: &'static str,
        reason: &'static str,
    },
    #[error("invalid Zone W relative path '{path}': {reason}")]
    InvalidPath { path: String, reason: &'static str },
    #[error("symlink rejected inside Zone W: {0}")]
    SymlinkRejected(String),
    #[error("checkpoint '{0}' not found in session '{1}'")]
    CheckpointNotFound(String, String),
    #[error("checkpoint '{0}' already exists in session '{1}'")]
    DuplicateCheckpointId(String, String),
    #[error("branch '{0}' already exists in session '{1}'")]
    BranchAlreadyExists(String, String),
    #[error("new_branch_name is required for fork_branch rewind mode")]
    MissingBranchName,
    #[error("session '{session_id}' reached maximum checkpoint limit ({limit})")]
    MaxCheckpointsReached { session_id: String, limit: usize },
    #[error("missing or corrupted object store blob for sha256 '{0}'")]
    CorruptObject(String),
    #[error("corrupt checkpoint DAG in session '{session_id}': {reason}")]
    CorruptDag { session_id: String, reason: String },
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Metadata receipt for a single Zone W file captured in a checkpoint.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckpointFileEntry {
    pub sha256: String,
    pub bytes: u64,
    /// `false` when the file exceeds `SnapshotPolicy::max_snapshot_file_bytes`
    /// so large raster/SLC outputs are recorded by receipt without duplicating
    /// gigabytes into `.eostage/snapshots/objects/`.
    pub stored_in_object_store: bool,
    /// Unix file permission bits (`mode & 0o777`) captured on Unix platforms
    /// so executable scripts retain their mode bits across rewinds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unix_mode: Option<u32>,
}

/// Bounded, outbound-scrubbed summary carried across a branch fork or switch.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BranchSummaryEntry {
    pub from_branch: String,
    pub from_checkpoint_id: String,
    pub summary_text: String,
}

/// A single immutable node in a session's checkpoint DAG.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckpointNode {
    pub checkpoint_id: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_checkpoint_id: Option<String>,
    pub branch_name: String,
    pub event_seq: u64,
    pub run_id: String,
    pub step_index: u64,
    #[serde(default)]
    pub zone_w_manifest: BTreeMap<String, CheckpointFileEntry>,
    #[serde(default)]
    pub touched_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lineage_head_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_summary: Option<BranchSummaryEntry>,
    pub created_at: String,
}

/// Rewind / branch navigation mode.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RewindMode {
    /// Move the active branch head pointer and restore only `touched_paths`
    /// along the DAG path between the current disk state and the target
    /// checkpoint.
    ConversationAndFiles,
    /// Move the active branch head pointer without touching files on disk.
    ConversationOnly,
    /// Restore only `touched_paths` along the DAG path between the current
    /// disk state and the target checkpoint without moving the branch head
    /// pointer.
    FilesOnly,
    /// Create a new named branch rooted at the target checkpoint without
    /// mutating the original branch, optionally materializing touched files.
    ForkBranch,
}

/// Snapshot size, retention, and directory-exclusion policy for a Zone W store.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotPolicy {
    pub max_snapshot_file_bytes: u64,
    pub max_checkpoints_per_session: usize,
    pub ignored_top_dirs: Vec<String>,
}

impl Default for SnapshotPolicy {
    fn default() -> Self {
        Self {
            max_snapshot_file_bytes: DEFAULT_MAX_SNAPSHOT_FILE_BYTES,
            max_checkpoints_per_session: DEFAULT_MAX_CHECKPOINTS_PER_SESSION,
            ignored_top_dirs: vec![
                INTERNAL_EOSTAGE_DIR.to_owned(),
                ".git".to_owned(),
                "node_modules".to_owned(),
                "__pycache__".to_owned(),
                ".venv".to_owned(),
            ],
        }
    }
}

/// Receipt returned after a rewind or branch fork operation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RewindReceipt {
    pub mode: RewindMode,
    pub target_checkpoint_id: String,
    pub active_branch: String,
    #[serde(default)]
    pub restored_paths: Vec<String>,
    #[serde(default)]
    pub removed_paths: Vec<String>,
    #[serde(default)]
    pub skipped_large_paths: Vec<String>,
    #[serde(default)]
    pub preserved_untracked_or_unrelated_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_summary: Option<BranchSummaryEntry>,
}

/// Input parameters for [`CheckpointStore::capture_checkpoint`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CaptureCheckpointRequest {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_checkpoint_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    pub event_seq: u64,
    pub run_id: String,
    pub step_index: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit_touched_paths: Option<Vec<String>>,
    #[serde(default)]
    pub union_explicit_with_manifest_diff: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lineage_head_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_summary: Option<BranchSummaryEntry>,
}

/// Input parameters for [`CheckpointStore::rewind`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RewindRequest {
    pub session_id: String,
    pub target_checkpoint_id: String,
    pub mode: RewindMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_branch_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_summary_text: Option<String>,
    #[serde(default)]
    pub materialize_files: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct BranchRegistry {
    #[serde(default)]
    branches: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    materialized_checkpoint_id: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    branch_summaries: BTreeMap<String, BranchSummaryEntry>,
}

/// Scrubs local paths/secrets via [`history::outbound_text`] and caps the
/// summary UTF-8-safely at [`MAX_BRANCH_SUMMARY_CHARS`] characters without
/// splitting a trailing `[local-reference]` redaction marker.
pub fn sanitize_branch_summary(raw: &str) -> String {
    let trimmed_raw = raw.trim();
    let bounded_raw: String = trimmed_raw
        .chars()
        .take(PRE_SCRUB_SUMMARY_MAX_CHARS)
        .collect();
    let scrubbed = history::outbound_text(&bounded_raw);
    let trimmed = scrubbed.trim();
    truncate_preserving_redaction_marker(trimmed, MAX_BRANCH_SUMMARY_CHARS)
}

fn truncate_preserving_redaction_marker(text: &str, max_chars: usize) -> String {
    let mut char_iter = text.char_indices();
    let Some((cut_byte, _)) = char_iter.nth(max_chars) else {
        return text.to_owned();
    };
    let mut end = cut_byte;
    let marker = outbound::TEXT_MARKER;
    if let Some(open_idx) = text[..cut_byte].rfind('[') {
        if text[open_idx..].starts_with(marker) && open_idx + marker.len() > cut_byte {
            end = open_idx;
        }
    }
    text[..end].trim_end().to_owned()
}

fn store_in_process_mutex(zone_w_root: &Path) -> Arc<Mutex<()>> {
    let key = fs::canonicalize(zone_w_root).unwrap_or_else(|_| zone_w_root.to_path_buf());
    let map_mutex = STORE_IN_PROCESS_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = map_mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(map.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
}

struct CheckpointAdvisoryLock {
    lock_file: File,
}

impl CheckpointAdvisoryLock {
    fn acquire(lock_path: &Path) -> Result<Self, CheckpointError> {
        Self::acquire_with_timeout(lock_path, LOCK_TIMEOUT)
    }

    fn acquire_with_timeout(lock_path: &Path, timeout: Duration) -> Result<Self, CheckpointError> {
        let start = Instant::now();
        let seq = ATOMIC_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let pid = std::process::id();
        let token = format!("{pid}-{nanos}-{seq}");

        loop {
            match fs::symlink_metadata(lock_path) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(CheckpointError::SymlinkRejected(
                            lock_path.display().to_string(),
                        ));
                    }
                    if !meta.file_type().is_file() {
                        return Err(CheckpointError::Io(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            format!(
                                "checkpoint lock path is not a regular file: {}",
                                lock_path.display()
                            ),
                        )));
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(CheckpointError::Io(err)),
            }

            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(lock_path)?;

            match file.try_lock() {
                Ok(()) => {
                    // Verify the directory entry still refers to this same regular file
                    // (guards against external unlink/replace or symlink swap between
                    // `open` and `try_lock`).
                    let path_meta = match fs::symlink_metadata(lock_path) {
                        Ok(meta) => meta,
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                            let _ = file.unlock();
                            drop(file);
                            if start.elapsed() >= timeout {
                                return Err(CheckpointError::Io(std::io::Error::new(
                                    std::io::ErrorKind::TimedOut,
                                    format!(
                                        "timed out waiting for checkpoint lock {}",
                                        lock_path.display()
                                    ),
                                )));
                            }
                            std::thread::sleep(Duration::from_millis(5));
                            continue;
                        }
                        Err(err) => {
                            let _ = file.unlock();
                            return Err(CheckpointError::Io(err));
                        }
                    };
                    if path_meta.file_type().is_symlink() {
                        let _ = file.unlock();
                        return Err(CheckpointError::SymlinkRejected(
                            lock_path.display().to_string(),
                        ));
                    }
                    if !path_meta.file_type().is_file() {
                        let _ = file.unlock();
                        return Err(CheckpointError::Io(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            format!(
                                "checkpoint lock path is not a regular file: {}",
                                lock_path.display()
                            ),
                        )));
                    }
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::MetadataExt;
                        let fd_meta = file.metadata()?;
                        if fd_meta.dev() != path_meta.dev() || fd_meta.ino() != path_meta.ino() {
                            let _ = file.unlock();
                            drop(file);
                            if start.elapsed() >= timeout {
                                return Err(CheckpointError::Io(std::io::Error::new(
                                    std::io::ErrorKind::TimedOut,
                                    format!(
                                        "timed out waiting for checkpoint lock {}",
                                        lock_path.display()
                                    ),
                                )));
                            }
                            std::thread::sleep(Duration::from_millis(5));
                            continue;
                        }
                    }

                    // Record holder PID and unique per-acquisition token while holding
                    // the OS exclusive lock.
                    let mut locked_file = file;
                    let _ = locked_file.set_len(0);
                    let _ = locked_file.seek(SeekFrom::Start(0));
                    let _ = locked_file.write_all(format!("pid={pid}\ntoken={token}\n").as_bytes());
                    let _ = locked_file.flush();
                    return Ok(Self {
                        lock_file: locked_file,
                    });
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    drop(file);
                    if start.elapsed() >= timeout {
                        return Err(CheckpointError::Io(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            format!(
                                "timed out waiting for checkpoint lock {}",
                                lock_path.display()
                            ),
                        )));
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(std::fs::TryLockError::Error(err)) => {
                    return Err(CheckpointError::Io(err));
                }
            }
        }
    }
}

impl Drop for CheckpointAdvisoryLock {
    fn drop(&mut self) {
        // Release the OS kernel lock without unlinking the persistent lock file.
        // The OS kernel automatically releases the lock on normal drop or abrupt
        // process crash, so live long-running scans are never evicted and Drop
        // can never delete another holder's lock file.
        let _ = self.lock_file.unlock();
    }
}

/// Pure-Rust content-addressed Zone W checkpoint store and branch DAG manager.
#[derive(Debug, Clone)]
pub struct CheckpointStore {
    zone_w_root: PathBuf,
    policy: SnapshotPolicy,
}

impl CheckpointStore {
    /// Creates a new store strictly scoped to `zone_w_root`.
    pub fn new(zone_w_root: PathBuf, policy: SnapshotPolicy) -> Self {
        Self {
            zone_w_root,
            policy,
        }
    }

    pub fn zone_w_root(&self) -> &Path {
        &self.zone_w_root
    }

    pub fn policy(&self) -> &SnapshotPolicy {
        &self.policy
    }

    /// Captures a Zone W snapshot, stores deduplicated objects for files within
    /// `max_snapshot_file_bytes`, appends a [`CheckpointNode`] to the session
    /// DAG ledger, and advances the branch head pointer and materialized disk
    /// checkpoint pointer.
    pub fn capture_checkpoint(
        &self,
        req: CaptureCheckpointRequest,
    ) -> Result<CheckpointNode, CheckpointError> {
        validate_simple_id("session_id", &req.session_id)?;
        validate_run_id(&req.run_id)?;
        let branch_name = match req.branch_name.as_deref() {
            Some(raw) => {
                validate_branch_name(raw)?;
                raw.to_owned()
            }
            None => DEFAULT_BRANCH_NAME.to_owned(),
        };
        let lineage_head_sha256 =
            validate_optional_sha256("lineage_head_sha256", req.lineage_head_sha256.as_deref())?;

        self.ensure_zone_w_root_ready()?;
        let in_proc_mutex = store_in_process_mutex(&self.zone_w_root);
        let _in_proc_guard = in_proc_mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _file_guard = self.acquire_advisory_lock()?;

        let existing_nodes = self.load_session_nodes(&req.session_id)?;
        if existing_nodes.len() >= self.policy.max_checkpoints_per_session {
            return Err(CheckpointError::MaxCheckpointsReached {
                session_id: req.session_id,
                limit: self.policy.max_checkpoints_per_session,
            });
        }
        let by_id: HashMap<&str, &CheckpointNode> = existing_nodes
            .iter()
            .map(|n| (n.checkpoint_id.as_str(), n))
            .collect();

        let mut registry = self.load_branch_registry(&req.session_id)?;

        let parent_checkpoint_id = match req.parent_checkpoint_id {
            Some(pid) => {
                validate_simple_id("parent_checkpoint_id", &pid)?;
                if !by_id.contains_key(pid.as_str()) {
                    return Err(CheckpointError::CheckpointNotFound(pid, req.session_id));
                }
                Some(pid)
            }
            None => match registry.branches.get(&branch_name).cloned() {
                Some(pid) => {
                    if !by_id.contains_key(pid.as_str()) {
                        return Err(CheckpointError::CorruptDag {
                            session_id: req.session_id,
                            reason: format!(
                                "branch '{branch_name}' head '{pid}' not found in session ledger"
                            ),
                        });
                    }
                    Some(pid)
                }
                None => None,
            },
        };

        let checkpoint_id = match req.checkpoint_id {
            Some(cid) => {
                validate_simple_id("checkpoint_id", &cid)?;
                if by_id.contains_key(cid.as_str()) {
                    return Err(CheckpointError::DuplicateCheckpointId(cid, req.session_id));
                }
                cid
            }
            None => next_checkpoint_id(&existing_nodes),
        };

        if parent_checkpoint_id.as_deref() == Some(checkpoint_id.as_str()) {
            return Err(CheckpointError::CorruptDag {
                session_id: req.session_id,
                reason: format!("self-referential parent checkpoint '{checkpoint_id}'"),
            });
        }

        let mut explicit_set: Option<BTreeSet<String>> = None;
        if let Some(raw_paths) = req.explicit_touched_paths {
            let mut validated = BTreeSet::new();
            for raw in raw_paths {
                let norm = self.validate_zone_w_rel_path(&raw)?;
                reject_symlinks_within_root(&self.zone_w_root, &norm)?;
                validated.insert(norm);
            }
            explicit_set = Some(validated);
        }

        let zone_w_manifest = self.scan_and_store_zone_w()?;

        let parent_manifest = parent_checkpoint_id
            .as_deref()
            .and_then(|pid| by_id.get(pid).copied())
            .map(|node| &node.zone_w_manifest);

        let touched_paths: Vec<String> = match explicit_set {
            Some(mut explicit) => {
                if req.union_explicit_with_manifest_diff {
                    explicit.extend(diff_manifests(parent_manifest, &zone_w_manifest));
                }
                explicit.into_iter().collect()
            }
            None => diff_manifests(parent_manifest, &zone_w_manifest)
                .into_iter()
                .collect(),
        };

        let branch_summary = match req.branch_summary {
            Some(entry) => Some(sanitize_branch_summary_entry(entry)?),
            None => match registry.branch_summaries.get(&branch_name).cloned() {
                Some(entry) => Some(sanitize_branch_summary_entry(entry)?),
                None => None,
            },
        };

        let node = CheckpointNode {
            checkpoint_id: checkpoint_id.clone(),
            session_id: req.session_id.clone(),
            parent_checkpoint_id,
            branch_name: branch_name.clone(),
            event_seq: req.event_seq,
            run_id: req.run_id,
            step_index: req.step_index,
            zone_w_manifest,
            touched_paths,
            lineage_head_sha256,
            branch_summary,
            created_at: session::rfc3339(SystemTime::now()),
        };

        self.append_session_node(&req.session_id, &node)?;
        registry.branches.insert(branch_name, checkpoint_id.clone());
        registry.materialized_checkpoint_id = Some(checkpoint_id);
        self.save_branch_registry(&req.session_id, &registry)?;

        Ok(node)
    }

    /// Lists all checkpoints recorded for `session_id` in append order.
    pub fn list_checkpoints(
        &self,
        session_id: &str,
    ) -> Result<Vec<CheckpointNode>, CheckpointError> {
        validate_simple_id("session_id", session_id)?;
        if !self.verify_zone_w_root(true)? {
            return Ok(Vec::new());
        }
        self.load_session_nodes(session_id)
    }

    /// Lists all branch heads (`branch_name -> head_checkpoint_id`) for `session_id`.
    pub fn list_branches(
        &self,
        session_id: &str,
    ) -> Result<BTreeMap<String, String>, CheckpointError> {
        validate_simple_id("session_id", session_id)?;
        if !self.verify_zone_w_root(true)? {
            return Ok(BTreeMap::new());
        }
        Ok(self.load_branch_registry(session_id)?.branches)
    }

    /// Returns the stored branch summary for `branch_name`, if any.
    pub fn branch_summary(
        &self,
        session_id: &str,
        branch_name: &str,
    ) -> Result<Option<BranchSummaryEntry>, CheckpointError> {
        validate_simple_id("session_id", session_id)?;
        validate_branch_name(branch_name)?;
        if !self.verify_zone_w_root(true)? {
            return Ok(None);
        }
        match self
            .load_branch_registry(session_id)?
            .branch_summaries
            .remove(branch_name)
        {
            Some(entry) => Ok(Some(sanitize_branch_summary_entry(entry)?)),
            None => Ok(None),
        }
    }

    /// Returns the ancestor chain starting at `checkpoint_id` and walking back
    /// through `parent_checkpoint_id` to the root checkpoint.
    pub fn ancestors(
        &self,
        session_id: &str,
        checkpoint_id: &str,
    ) -> Result<Vec<CheckpointNode>, CheckpointError> {
        validate_simple_id("session_id", session_id)?;
        validate_simple_id("checkpoint_id", checkpoint_id)?;
        if !self.verify_zone_w_root(true)? {
            return Err(CheckpointError::CheckpointNotFound(
                checkpoint_id.to_owned(),
                session_id.to_owned(),
            ));
        }
        let nodes = self.load_session_nodes(session_id)?;
        let by_id: HashMap<&str, &CheckpointNode> = nodes
            .iter()
            .map(|n| (n.checkpoint_id.as_str(), n))
            .collect();
        if !by_id.contains_key(checkpoint_id) {
            return Err(CheckpointError::CheckpointNotFound(
                checkpoint_id.to_owned(),
                session_id.to_owned(),
            ));
        }

        let mut chain = Vec::new();
        let mut seen = HashSet::new();
        let mut cursor = Some(checkpoint_id);
        while let Some(cid) = cursor {
            if !seen.insert(cid) {
                return Err(CheckpointError::CorruptDag {
                    session_id: session_id.to_owned(),
                    reason: format!("cycle detected at checkpoint '{cid}'"),
                });
            }
            let node = by_id
                .get(cid)
                .copied()
                .ok_or_else(|| CheckpointError::CorruptDag {
                    session_id: session_id.to_owned(),
                    reason: format!("dangling parent checkpoint '{cid}'"),
                })?;
            chain.push(node.clone());
            cursor = node.parent_checkpoint_id.as_deref();
        }
        Ok(chain)
    }

    /// Returns all direct children of `checkpoint_id` in append order.
    pub fn children(
        &self,
        session_id: &str,
        checkpoint_id: &str,
    ) -> Result<Vec<CheckpointNode>, CheckpointError> {
        validate_simple_id("session_id", session_id)?;
        validate_simple_id("checkpoint_id", checkpoint_id)?;
        if !self.verify_zone_w_root(true)? {
            return Err(CheckpointError::CheckpointNotFound(
                checkpoint_id.to_owned(),
                session_id.to_owned(),
            ));
        }
        let nodes = self.load_session_nodes(session_id)?;
        if !nodes.iter().any(|n| n.checkpoint_id == checkpoint_id) {
            return Err(CheckpointError::CheckpointNotFound(
                checkpoint_id.to_owned(),
                session_id.to_owned(),
            ));
        }
        Ok(nodes
            .into_iter()
            .filter(|n| n.parent_checkpoint_id.as_deref() == Some(checkpoint_id))
            .collect())
    }

    /// Performs a rewind or branch fork according to `req.mode`.
    ///
    /// For file-restoring modes, only paths in the union of `touched_paths`
    /// along the DAG path between the currently materialized disk checkpoint
    /// and `req.target_checkpoint_id` (via their lowest common ancestor) are
    /// restored or removed. Any unrelated or manually edited Zone W files
    /// outside that scope are preserved intact.
    pub fn rewind(&self, req: RewindRequest) -> Result<RewindReceipt, CheckpointError> {
        validate_simple_id("session_id", &req.session_id)?;
        validate_simple_id("target_checkpoint_id", &req.target_checkpoint_id)?;

        let active_branch = match req.active_branch.as_deref() {
            Some(raw) => {
                validate_branch_name(raw)?;
                raw.to_owned()
            }
            None => DEFAULT_BRANCH_NAME.to_owned(),
        };

        self.ensure_zone_w_root_ready()?;
        let in_proc_mutex = store_in_process_mutex(&self.zone_w_root);
        let _in_proc_guard = in_proc_mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _file_guard = self.acquire_advisory_lock()?;

        let nodes = self.load_session_nodes(&req.session_id)?;
        let by_id: HashMap<&str, &CheckpointNode> = nodes
            .iter()
            .map(|n| (n.checkpoint_id.as_str(), n))
            .collect();

        let target_node = by_id
            .get(req.target_checkpoint_id.as_str())
            .copied()
            .ok_or_else(|| {
                CheckpointError::CheckpointNotFound(
                    req.target_checkpoint_id.clone(),
                    req.session_id.clone(),
                )
            })?;

        let mut registry = self.load_branch_registry(&req.session_id)?;
        let current_head_id = registry.branches.get(&active_branch).cloned();
        if let Some(ref hid) = current_head_id {
            if !by_id.contains_key(hid.as_str()) {
                return Err(CheckpointError::CorruptDag {
                    session_id: req.session_id,
                    reason: format!(
                        "branch '{active_branch}' head '{hid}' not found in session ledger"
                    ),
                });
            }
        }
        if let Some(ref mid) = registry.materialized_checkpoint_id {
            if !by_id.contains_key(mid.as_str()) {
                return Err(CheckpointError::CorruptDag {
                    session_id: req.session_id,
                    reason: format!("materialized checkpoint '{mid}' not found in session ledger"),
                });
            }
        }

        let disk_head_id = registry
            .materialized_checkpoint_id
            .as_deref()
            .or(current_head_id.as_deref());

        let include_target_touched_when_same = matches!(
            req.mode,
            RewindMode::ConversationAndFiles | RewindMode::FilesOnly
        ) || (req.mode == RewindMode::ForkBranch
            && req.materialize_files);

        let plan = compute_transition_plan(
            &req.session_id,
            &by_id,
            disk_head_id,
            &req.target_checkpoint_id,
            include_target_touched_when_same,
        )?;

        match req.mode {
            RewindMode::ConversationOnly => {
                registry
                    .branches
                    .insert(active_branch.clone(), req.target_checkpoint_id.clone());
                self.save_branch_registry(&req.session_id, &registry)?;
                Ok(RewindReceipt {
                    mode: req.mode,
                    target_checkpoint_id: req.target_checkpoint_id,
                    active_branch,
                    restored_paths: Vec::new(),
                    removed_paths: Vec::new(),
                    skipped_large_paths: Vec::new(),
                    preserved_untracked_or_unrelated_paths: Vec::new(),
                    branch_summary: None,
                })
            }
            RewindMode::ConversationAndFiles => {
                let outcome = self.apply_touched_paths_restore(
                    target_node,
                    &plan.affected_touched_paths,
                    &plan.transition_nodes,
                )?;
                registry
                    .branches
                    .insert(active_branch.clone(), req.target_checkpoint_id.clone());
                registry.materialized_checkpoint_id = Some(req.target_checkpoint_id.clone());
                self.save_branch_registry(&req.session_id, &registry)?;
                Ok(RewindReceipt {
                    mode: req.mode,
                    target_checkpoint_id: req.target_checkpoint_id,
                    active_branch,
                    restored_paths: outcome.restored_paths,
                    removed_paths: outcome.removed_paths,
                    skipped_large_paths: outcome.skipped_large_paths,
                    preserved_untracked_or_unrelated_paths: outcome
                        .preserved_untracked_or_unrelated_paths,
                    branch_summary: None,
                })
            }
            RewindMode::FilesOnly => {
                let outcome = self.apply_touched_paths_restore(
                    target_node,
                    &plan.affected_touched_paths,
                    &plan.transition_nodes,
                )?;
                registry.materialized_checkpoint_id = Some(req.target_checkpoint_id.clone());
                self.save_branch_registry(&req.session_id, &registry)?;
                Ok(RewindReceipt {
                    mode: req.mode,
                    target_checkpoint_id: req.target_checkpoint_id,
                    active_branch,
                    restored_paths: outcome.restored_paths,
                    removed_paths: outcome.removed_paths,
                    skipped_large_paths: outcome.skipped_large_paths,
                    preserved_untracked_or_unrelated_paths: outcome
                        .preserved_untracked_or_unrelated_paths,
                    branch_summary: None,
                })
            }
            RewindMode::ForkBranch => {
                let new_branch = req
                    .new_branch_name
                    .ok_or(CheckpointError::MissingBranchName)?;
                validate_branch_name(&new_branch)?;
                if registry.branches.contains_key(&new_branch) {
                    return Err(CheckpointError::BranchAlreadyExists(
                        new_branch,
                        req.session_id,
                    ));
                }

                let outcome = if req.materialize_files {
                    self.apply_touched_paths_restore(
                        target_node,
                        &plan.affected_touched_paths,
                        &plan.transition_nodes,
                    )?
                } else {
                    RestoreOutcome::default()
                };

                let summary_entry = req.branch_summary_text.map(|raw| BranchSummaryEntry {
                    from_branch: active_branch.clone(),
                    from_checkpoint_id: current_head_id
                        .clone()
                        .unwrap_or_else(|| req.target_checkpoint_id.clone()),
                    summary_text: sanitize_branch_summary(&raw),
                });

                registry
                    .branches
                    .insert(new_branch.clone(), req.target_checkpoint_id.clone());
                if req.materialize_files {
                    registry.materialized_checkpoint_id = Some(req.target_checkpoint_id.clone());
                }
                if let Some(ref entry) = summary_entry {
                    registry
                        .branch_summaries
                        .insert(new_branch.clone(), entry.clone());
                }
                self.save_branch_registry(&req.session_id, &registry)?;

                Ok(RewindReceipt {
                    mode: req.mode,
                    target_checkpoint_id: req.target_checkpoint_id,
                    active_branch: new_branch,
                    restored_paths: outcome.restored_paths,
                    removed_paths: outcome.removed_paths,
                    skipped_large_paths: outcome.skipped_large_paths,
                    preserved_untracked_or_unrelated_paths: outcome
                        .preserved_untracked_or_unrelated_paths,
                    branch_summary: summary_entry,
                })
            }
        }
    }

    fn verify_zone_w_root(&self, allow_missing: bool) -> Result<bool, CheckpointError> {
        match fs::symlink_metadata(&self.zone_w_root) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(CheckpointError::SymlinkRejected(
                        self.zone_w_root.display().to_string(),
                    ));
                }
                if !meta.file_type().is_dir() {
                    return Err(CheckpointError::Io(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "zone_w_root is not a directory",
                    )));
                }
                Ok(true)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound && allow_missing => Ok(false),
            Err(err) => Err(CheckpointError::Io(err)),
        }
    }

    fn ensure_zone_w_root_ready(&self) -> Result<(), CheckpointError> {
        if !self.verify_zone_w_root(true)? {
            fs::create_dir_all(&self.zone_w_root)?;
            self.verify_zone_w_root(false)?;
        }
        Ok(())
    }

    fn verify_internal_path_no_symlinks(&self, rel_path: &str) -> Result<(), CheckpointError> {
        self.verify_zone_w_root(false)?;
        reject_symlinks_within_root(&self.zone_w_root, rel_path)
    }

    fn acquire_advisory_lock(&self) -> Result<CheckpointAdvisoryLock, CheckpointError> {
        let rel_lock = format!("{INTERNAL_EOSTAGE_DIR}/snapshots/checkpoint.lock");
        self.verify_internal_path_no_symlinks(&rel_lock)?;
        fs::create_dir_all(self.snapshots_root())?;
        self.verify_internal_path_no_symlinks(&rel_lock)?;
        let lock_path = self.snapshots_root().join("checkpoint.lock");
        CheckpointAdvisoryLock::acquire(&lock_path)
    }

    fn snapshots_root(&self) -> PathBuf {
        self.zone_w_root
            .join(INTERNAL_EOSTAGE_DIR)
            .join("snapshots")
    }

    fn objects_dir(&self) -> PathBuf {
        self.snapshots_root().join("objects")
    }

    fn object_rel_path(&self, sha256: &str) -> Result<String, CheckpointError> {
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(CheckpointError::CorruptObject(sha256.to_owned()));
        }
        let lower = sha256.to_ascii_lowercase();
        Ok(format!(
            "{INTERNAL_EOSTAGE_DIR}/snapshots/objects/{}/{}",
            &lower[..2],
            lower
        ))
    }

    fn object_path(&self, sha256: &str) -> Result<PathBuf, CheckpointError> {
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(CheckpointError::CorruptObject(sha256.to_owned()));
        }
        let lower = sha256.to_ascii_lowercase();
        Ok(self.objects_dir().join(&lower[..2]).join(&lower))
    }

    fn session_ledger_rel_path(session_id: &str) -> String {
        format!("{INTERNAL_EOSTAGE_DIR}/snapshots/sessions/{session_id}.jsonl")
    }

    fn session_ledger_path(&self, session_id: &str) -> PathBuf {
        self.snapshots_root()
            .join("sessions")
            .join(format!("{session_id}.jsonl"))
    }

    fn branch_registry_rel_path(session_id: &str) -> String {
        format!("{INTERNAL_EOSTAGE_DIR}/snapshots/branches/{session_id}.json")
    }

    fn branch_registry_path(&self, session_id: &str) -> PathBuf {
        self.snapshots_root()
            .join("branches")
            .join(format!("{session_id}.json"))
    }

    fn is_ignored_top_dir(&self, name: &str) -> bool {
        name.eq_ignore_ascii_case(INTERNAL_EOSTAGE_DIR)
            || self
                .policy
                .ignored_top_dirs
                .iter()
                .any(|d| d.eq_ignore_ascii_case(name))
    }

    fn validate_zone_w_rel_path(&self, raw: &str) -> Result<String, CheckpointError> {
        let normalized = normalize_relative_path(raw)?;
        let first = normalized.split('/').next().unwrap_or("");
        if self.is_ignored_top_dir(first) {
            return Err(CheckpointError::InvalidPath {
                path: raw.to_owned(),
                reason: "path resides under an ignored or reserved top-level directory",
            });
        }
        Ok(normalized)
    }

    fn scan_and_store_zone_w(
        &self,
    ) -> Result<BTreeMap<String, CheckpointFileEntry>, CheckpointError> {
        let mut manifest = BTreeMap::new();
        if !self.verify_zone_w_root(true)? {
            return Ok(manifest);
        }
        self.walk_zone_w_dir(&self.zone_w_root, "", &mut |rel_path, abs_path, meta| {
            let bytes_len = meta.len();
            let unix_mode = capture_unix_mode(meta);
            let entry = if bytes_len > self.policy.max_snapshot_file_bytes {
                let sha256 = hash_large_file_sampled(abs_path, bytes_len)?;
                CheckpointFileEntry {
                    sha256,
                    bytes: bytes_len,
                    stored_in_object_store: false,
                    unix_mode,
                }
            } else {
                let data = fs::read(abs_path)?;
                let sha256 = sha256_hex(&data);
                self.store_object_if_absent(&sha256, &data)?;
                CheckpointFileEntry {
                    sha256,
                    bytes: data.len() as u64,
                    stored_in_object_store: true,
                    unix_mode,
                }
            };
            manifest.insert(rel_path, entry);
            Ok(())
        })?;
        Ok(manifest)
    }

    fn scan_zone_w_relative_paths(&self) -> Result<BTreeSet<String>, CheckpointError> {
        let mut paths = BTreeSet::new();
        if !self.verify_zone_w_root(true)? {
            return Ok(paths);
        }
        self.walk_zone_w_dir(&self.zone_w_root, "", &mut |rel_path, _abs_path, _meta| {
            paths.insert(rel_path);
            Ok(())
        })?;
        Ok(paths)
    }

    fn walk_zone_w_dir<F>(
        &self,
        dir: &Path,
        rel_prefix: &str,
        visit_file: &mut F,
    ) -> Result<(), CheckpointError>
    where
        F: FnMut(String, &Path, &fs::Metadata) -> Result<(), CheckpointError>,
    {
        let mut entries: Vec<fs::DirEntry> = Vec::new();
        for entry in fs::read_dir(dir)? {
            entries.push(entry?);
        }
        entries.sort_by_key(|e| e.file_name());

        for entry in entries {
            let file_type = entry.file_type()?;
            if file_type.is_symlink() {
                continue;
            }
            let name_os = entry.file_name();
            let Some(name) = name_os.to_str() else {
                continue;
            };
            if file_type.is_file() && name.starts_with(ATOMIC_TMP_PREFIX) {
                continue;
            }
            if rel_prefix.is_empty() && self.is_ignored_top_dir(name) {
                continue;
            }
            let rel_path = if rel_prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{rel_prefix}/{name}")
            };
            if name.contains('\\') {
                return Err(CheckpointError::InvalidPath {
                    path: rel_path,
                    reason: "directory entry name contains literal backslash",
                });
            }
            let path = entry.path();
            if file_type.is_dir() {
                self.walk_zone_w_dir(&path, &rel_path, visit_file)?;
            } else if file_type.is_file() {
                let normalized = self.validate_zone_w_rel_path(&rel_path)?;
                let meta = entry.metadata()?;
                visit_file(normalized, &path, &meta)?;
            }
        }
        Ok(())
    }

    fn store_object_if_absent(&self, sha256: &str, bytes: &[u8]) -> Result<(), CheckpointError> {
        let rel = self.object_rel_path(sha256)?;
        self.verify_internal_path_no_symlinks(&rel)?;
        let path = self.object_path(sha256)?;
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(CheckpointError::SymlinkRejected(rel));
                }
                return Ok(());
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(CheckpointError::Io(err)),
        }
        write_file_atomic(&path, bytes, None)
    }

    fn read_object_verified(&self, sha256: &str) -> Result<Vec<u8>, CheckpointError> {
        let rel = self.object_rel_path(sha256)?;
        self.verify_internal_path_no_symlinks(&rel)?;
        let path = self.object_path(sha256)?;
        let bytes =
            fs::read(&path).map_err(|_| CheckpointError::CorruptObject(sha256.to_owned()))?;
        let actual = sha256_hex(&bytes);
        if !actual.eq_ignore_ascii_case(sha256) {
            return Err(CheckpointError::CorruptObject(sha256.to_owned()));
        }
        Ok(bytes)
    }

    fn append_session_node(
        &self,
        session_id: &str,
        node: &CheckpointNode,
    ) -> Result<(), CheckpointError> {
        let rel = Self::session_ledger_rel_path(session_id);
        self.verify_internal_path_no_symlinks(&rel)?;
        let path = self.session_ledger_path(session_id);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        self.verify_internal_path_no_symlinks(&rel)?;

        let mut payload = serde_json::to_vec(node)?;
        payload.push(b'\n');

        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)?;

        let existing_len = file.metadata()?.len();
        if existing_len > 0 {
            let mut raw = Vec::with_capacity(usize::try_from(existing_len).unwrap_or(0));
            file.seek(SeekFrom::Start(0))?;
            file.read_to_end(&mut raw)?;

            if let Some(truncate_to) = compute_crash_tail_truncate_offset(&raw) {
                file.set_len(truncate_to)?;
                file.sync_all()?;
            } else if raw.last().copied() != Some(b'\n') {
                let mut prefixed = Vec::with_capacity(payload.len() + 1);
                prefixed.push(b'\n');
                prefixed.extend_from_slice(&payload);
                payload = prefixed;
            }
        }

        file.seek(SeekFrom::End(0))?;
        file.write_all(&payload)?;
        file.sync_all()?;
        Ok(())
    }

    fn load_session_nodes(&self, session_id: &str) -> Result<Vec<CheckpointNode>, CheckpointError> {
        let rel = Self::session_ledger_rel_path(session_id);
        self.verify_internal_path_no_symlinks(&rel)?;
        let path = self.session_ledger_path(session_id);
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(CheckpointError::SymlinkRejected(rel));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(CheckpointError::Io(err)),
        }

        let raw = fs::read(&path)?;
        let non_empty_lines: Vec<(usize, &[u8])> = raw
            .split(|&b| b == b'\n')
            .enumerate()
            .filter_map(|(idx, line)| {
                let trimmed = trim_ascii_line_whitespace(line);
                if trimmed.is_empty() {
                    None
                } else {
                    Some((idx + 1, trimmed))
                }
            })
            .collect();

        let mut nodes = Vec::with_capacity(non_empty_lines.len());
        for (pos, (line_no, line_bytes)) in non_empty_lines.iter().enumerate() {
            let is_last = pos + 1 == non_empty_lines.len();
            let line_str = match std::str::from_utf8(line_bytes) {
                Ok(s) => s,
                Err(err) => {
                    if is_last {
                        // Crash-resilient parsing: tolerate a mid-UTF-8 truncated final tail line.
                        continue;
                    }
                    return Err(CheckpointError::CorruptDag {
                        session_id: session_id.to_owned(),
                        reason: format!("invalid UTF-8 JSONL at line {line_no}: {err}"),
                    });
                }
            };
            match serde_json::from_str::<CheckpointNode>(line_str) {
                Ok(mut node) => {
                    self.validate_loaded_node(session_id, &mut node)?;
                    nodes.push(node);
                }
                Err(err) => {
                    if is_last {
                        // Crash-resilient parsing: tolerate a truncated/malformed final tail line.
                        continue;
                    }
                    return Err(CheckpointError::CorruptDag {
                        session_id: session_id.to_owned(),
                        reason: format!("malformed JSONL at line {line_no}: {err}"),
                    });
                }
            }
        }
        validate_dag_invariants(session_id, &nodes)?;
        Ok(nodes)
    }

    fn validate_loaded_node(
        &self,
        expected_session_id: &str,
        node: &mut CheckpointNode,
    ) -> Result<(), CheckpointError> {
        if node.session_id != expected_session_id {
            return Err(CheckpointError::CorruptDag {
                session_id: expected_session_id.to_owned(),
                reason: format!(
                    "node '{}' has mismatched session_id '{}'",
                    node.checkpoint_id, node.session_id
                ),
            });
        }
        validate_simple_id("checkpoint_id", &node.checkpoint_id).map_err(|err| {
            CheckpointError::CorruptDag {
                session_id: expected_session_id.to_owned(),
                reason: err.to_string(),
            }
        })?;
        if let Some(pid) = node.parent_checkpoint_id.as_deref() {
            validate_simple_id("parent_checkpoint_id", pid).map_err(|err| {
                CheckpointError::CorruptDag {
                    session_id: expected_session_id.to_owned(),
                    reason: err.to_string(),
                }
            })?;
        }
        validate_branch_name(&node.branch_name).map_err(|err| CheckpointError::CorruptDag {
            session_id: expected_session_id.to_owned(),
            reason: err.to_string(),
        })?;
        validate_run_id(&node.run_id).map_err(|err| CheckpointError::CorruptDag {
            session_id: expected_session_id.to_owned(),
            reason: err.to_string(),
        })?;
        node.lineage_head_sha256 =
            validate_optional_sha256("lineage_head_sha256", node.lineage_head_sha256.as_deref())
                .map_err(|err| CheckpointError::CorruptDag {
                    session_id: expected_session_id.to_owned(),
                    reason: err.to_string(),
                })?;

        for (path, entry) in &node.zone_w_manifest {
            let norm =
                self.validate_zone_w_rel_path(path)
                    .map_err(|err| CheckpointError::CorruptDag {
                        session_id: expected_session_id.to_owned(),
                        reason: err.to_string(),
                    })?;
            if norm != *path {
                return Err(CheckpointError::CorruptDag {
                    session_id: expected_session_id.to_owned(),
                    reason: format!("non-canonical manifest path '{path}'"),
                });
            }
            if !is_valid_sha256_hex(&entry.sha256) {
                return Err(CheckpointError::CorruptDag {
                    session_id: expected_session_id.to_owned(),
                    reason: format!("invalid sha256 for manifest path '{path}'"),
                });
            }
            if let Some(mode) = entry.unix_mode {
                if mode > 0o777 {
                    return Err(CheckpointError::CorruptDag {
                        session_id: expected_session_id.to_owned(),
                        reason: format!("invalid unix_mode '{mode:#o}' for manifest path '{path}'"),
                    });
                }
            }
        }
        for path in &node.touched_paths {
            let norm =
                self.validate_zone_w_rel_path(path)
                    .map_err(|err| CheckpointError::CorruptDag {
                        session_id: expected_session_id.to_owned(),
                        reason: err.to_string(),
                    })?;
            if norm != *path {
                return Err(CheckpointError::CorruptDag {
                    session_id: expected_session_id.to_owned(),
                    reason: format!("non-canonical touched path '{path}'"),
                });
            }
        }
        if let Some(summary) = node.branch_summary.take() {
            let sanitized = sanitize_branch_summary_entry(summary).map_err(|err| {
                CheckpointError::CorruptDag {
                    session_id: expected_session_id.to_owned(),
                    reason: err.to_string(),
                }
            })?;
            node.branch_summary = Some(sanitized);
        }
        Ok(())
    }

    fn load_branch_registry(&self, session_id: &str) -> Result<BranchRegistry, CheckpointError> {
        let rel = Self::branch_registry_rel_path(session_id);
        self.verify_internal_path_no_symlinks(&rel)?;
        let path = self.branch_registry_path(session_id);
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(CheckpointError::SymlinkRejected(rel));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(BranchRegistry::default());
            }
            Err(err) => return Err(CheckpointError::Io(err)),
        }
        let bytes = fs::read(&path)?;
        if bytes.is_empty() {
            return Ok(BranchRegistry::default());
        }
        let mut registry: BranchRegistry = serde_json::from_slice(&bytes)?;
        for (branch, head_id) in &registry.branches {
            validate_branch_name(branch).map_err(|err| CheckpointError::CorruptDag {
                session_id: session_id.to_owned(),
                reason: err.to_string(),
            })?;
            validate_simple_id("checkpoint_id", head_id).map_err(|err| {
                CheckpointError::CorruptDag {
                    session_id: session_id.to_owned(),
                    reason: err.to_string(),
                }
            })?;
        }
        if let Some(ref mid) = registry.materialized_checkpoint_id {
            validate_simple_id("materialized_checkpoint_id", mid).map_err(|err| {
                CheckpointError::CorruptDag {
                    session_id: session_id.to_owned(),
                    reason: err.to_string(),
                }
            })?;
        }
        let mut sanitized_summaries = BTreeMap::new();
        for (branch, entry) in registry.branch_summaries {
            validate_branch_name(&branch).map_err(|err| CheckpointError::CorruptDag {
                session_id: session_id.to_owned(),
                reason: err.to_string(),
            })?;
            let clean = sanitize_branch_summary_entry(entry).map_err(|err| {
                CheckpointError::CorruptDag {
                    session_id: session_id.to_owned(),
                    reason: err.to_string(),
                }
            })?;
            sanitized_summaries.insert(branch, clean);
        }
        registry.branch_summaries = sanitized_summaries;
        Ok(registry)
    }

    fn save_branch_registry(
        &self,
        session_id: &str,
        registry: &BranchRegistry,
    ) -> Result<(), CheckpointError> {
        let rel = Self::branch_registry_rel_path(session_id);
        self.verify_internal_path_no_symlinks(&rel)?;
        let path = self.branch_registry_path(session_id);
        let bytes = serde_json::to_vec_pretty(registry)?;
        write_file_atomic(&path, &bytes, None)
    }

    fn apply_touched_paths_restore(
        &self,
        target_node: &CheckpointNode,
        affected_touched_paths: &BTreeSet<String>,
        transition_nodes: &[&CheckpointNode],
    ) -> Result<RestoreOutcome, CheckpointError> {
        self.verify_zone_w_root(false)?;

        // Phase 0 (Read-Only Preflight): validate all affected paths, check
        // symlinks, pre-load & SHA-256 verify all required object blobs, and
        // verify file/directory transition feasibility before mutating disk.
        struct PlannedRestore {
            rel_path: String,
            abs_path: PathBuf,
            bytes: Vec<u8>,
            unix_mode: Option<u32>,
        }
        struct PlannedRemoval {
            rel_path: String,
            abs_path: PathBuf,
        }

        let mut planned_restores: Vec<PlannedRestore> = Vec::new();
        let mut planned_removals: Vec<PlannedRemoval> = Vec::new();
        let mut skipped_large_paths: Vec<String> = Vec::new();
        let mut remove_set: HashSet<String> = HashSet::new();
        let mut restore_set: HashSet<String> = HashSet::new();

        for rel_path in affected_touched_paths {
            let normalized = self.validate_zone_w_rel_path(rel_path)?;
            reject_symlinks_within_root(&self.zone_w_root, &normalized)?;
            let abs_path = self.zone_w_root.join(&normalized);

            let live_meta = match fs::symlink_metadata(&abs_path) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(CheckpointError::SymlinkRejected(normalized));
                    }
                    Some(meta)
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
                {
                    None
                }
                Err(err) => return Err(CheckpointError::Io(err)),
            };
            let live_exists = live_meta.is_some();
            let recorded_unbacked = transition_nodes.iter().any(|node| {
                node.zone_w_manifest
                    .get(&normalized)
                    .is_some_and(|e| !e.stored_in_object_store)
            });
            let live_exceeds_limit = live_meta.as_ref().is_some_and(|m| {
                m.file_type().is_file() && m.len() > self.policy.max_snapshot_file_bytes
            });
            let live_is_backed_small_file = recorded_unbacked
                && live_meta.as_ref().is_some_and(|m| {
                    m.file_type().is_file() && m.len() <= self.policy.max_snapshot_file_bytes
                })
                && fs::read(&abs_path).ok().is_some_and(|bytes| {
                    let live_sha = sha256_hex(&bytes);
                    self.read_object_verified(&live_sha).is_ok()
                });
            let effective_recorded_unbacked = recorded_unbacked && !live_is_backed_small_file;

            match target_node.zone_w_manifest.get(&normalized) {
                Some(entry) if entry.stored_in_object_store => {
                    let bytes = self.read_object_verified(&entry.sha256)?;
                    let already_matches_target = live_meta.as_ref().is_some_and(|m| {
                        m.file_type().is_file()
                            && m.len() == bytes.len() as u64
                            && fs::read(&abs_path).ok().as_deref() == Some(bytes.as_slice())
                    });
                    let unbacked_large = (effective_recorded_unbacked && live_exists)
                        || (live_exceeds_limit && !already_matches_target);
                    if unbacked_large {
                        skipped_large_paths.push(normalized);
                    } else {
                        let effective_unix_mode = entry.unix_mode.or_else(|| {
                            live_meta
                                .as_ref()
                                .filter(|m| m.file_type().is_file())
                                .and_then(capture_unix_mode)
                        });
                        restore_set.insert(normalized.clone());
                        planned_restores.push(PlannedRestore {
                            rel_path: normalized,
                            abs_path,
                            bytes,
                            unix_mode: effective_unix_mode,
                        });
                    }
                }
                Some(_) => {
                    skipped_large_paths.push(normalized);
                }
                None => {
                    let unbacked_large =
                        (effective_recorded_unbacked && live_exists) || live_exceeds_limit;
                    if unbacked_large {
                        if live_exists {
                            skipped_large_paths.push(normalized);
                        }
                    } else if live_meta.as_ref().is_some_and(|m| m.file_type().is_file()) {
                        remove_set.insert(normalized.clone());
                        planned_removals.push(PlannedRemoval {
                            rel_path: normalized,
                            abs_path,
                        });
                    }
                }
            }
        }

        // Preflight conflict feasibility checks (read-only).
        for restore in &planned_restores {
            // 1. Target file path is currently a directory: every file under it
            //    must be scheduled for removal in Phase 1 (and zero symlinks).
            if let Ok(meta) = fs::symlink_metadata(&restore.abs_path) {
                if meta.file_type().is_symlink() {
                    return Err(CheckpointError::SymlinkRejected(restore.rel_path.clone()));
                }
                if meta.file_type().is_dir() {
                    check_dir_fully_removable(&restore.abs_path, &restore.rel_path, &remove_set)?;
                }
            }

            // 2. Any ancestor segment of target file is currently a regular
            //    file (or another planned restore): it must be scheduled for
            //    removal in Phase 1.
            let segments: Vec<&str> = restore.rel_path.split('/').collect();
            for depth in 1..segments.len() {
                let prefix = segments[..depth].join("/");
                if restore_set.contains(&prefix) {
                    return Err(CheckpointError::Io(std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        format!(
                            "conflicting target restore paths '{prefix}' and '{}'",
                            restore.rel_path
                        ),
                    )));
                }
                let prefix_abs = self.zone_w_root.join(&prefix);
                if let Ok(meta) = fs::symlink_metadata(&prefix_abs) {
                    if meta.file_type().is_symlink() {
                        return Err(CheckpointError::SymlinkRejected(prefix));
                    }
                    if meta.file_type().is_file() && !remove_set.contains(&prefix) {
                        return Err(CheckpointError::Io(std::io::Error::new(
                            std::io::ErrorKind::AlreadyExists,
                            format!(
                                "cannot create parent directory '{prefix}' for '{}' because a preserved file exists there",
                                restore.rel_path
                            ),
                        )));
                    }
                }
            }
        }

        // Phase 1 (Removals — deepest segment depth / reverse lex order first).
        planned_removals.sort_by(|a, b| {
            let depth_a = a.rel_path.split('/').count();
            let depth_b = b.rel_path.split('/').count();
            (Reverse(depth_a), Reverse(a.rel_path.as_str()))
                .cmp(&(Reverse(depth_b), Reverse(b.rel_path.as_str())))
        });

        let mut removed_paths = Vec::with_capacity(planned_removals.len());
        for removal in planned_removals {
            reject_symlinks_within_root(&self.zone_w_root, &removal.rel_path)?;
            if let Ok(meta) = fs::symlink_metadata(&removal.abs_path) {
                if meta.file_type().is_symlink() {
                    return Err(CheckpointError::SymlinkRejected(removal.rel_path));
                }
                if meta.file_type().is_file() {
                    fs::remove_file(&removal.abs_path)?;
                    clean_empty_parent_dirs(&self.zone_w_root, &removal.abs_path);
                    removed_paths.push(removal.rel_path);
                }
            }
        }
        removed_paths.sort();

        // Clear any now-empty directory trees occupying planned restore file paths
        // (verified free of preserved files and symlinks during Phase 0).
        for restore in &planned_restores {
            if let Ok(meta) = fs::symlink_metadata(&restore.abs_path) {
                if meta.file_type().is_dir() {
                    remove_verified_empty_dir_tree(&restore.abs_path)?;
                }
            }
        }

        // Phase 2 (Restores): atomically materialize target files.
        let mut restored_paths = Vec::with_capacity(planned_restores.len());
        for restore in planned_restores {
            reject_symlinks_within_root(&self.zone_w_root, &restore.rel_path)?;
            write_file_atomic(&restore.abs_path, &restore.bytes, restore.unix_mode)?;
            restored_paths.push(restore.rel_path);
        }

        let current_paths = self.scan_zone_w_relative_paths()?;
        let preserved_untracked_or_unrelated_paths = current_paths
            .into_iter()
            .filter(|p| !affected_touched_paths.contains(p))
            .collect();

        Ok(RestoreOutcome {
            restored_paths,
            removed_paths,
            skipped_large_paths,
            preserved_untracked_or_unrelated_paths,
        })
    }
}

#[derive(Default)]
struct RestoreOutcome {
    restored_paths: Vec<String>,
    removed_paths: Vec<String>,
    skipped_large_paths: Vec<String>,
    preserved_untracked_or_unrelated_paths: Vec<String>,
}

struct TransitionPlan<'a> {
    affected_touched_paths: BTreeSet<String>,
    transition_nodes: Vec<&'a CheckpointNode>,
}

fn check_dir_fully_removable(
    dir_abs: &Path,
    dir_rel: &str,
    remove_set: &HashSet<String>,
) -> Result<(), CheckpointError> {
    for entry in fs::read_dir(dir_abs)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name_os = entry.file_name();
        let name = name_os.to_str().ok_or_else(|| {
            CheckpointError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "non-UTF-8 entry inside conflicting directory",
            ))
        })?;
        let child_rel = format!("{dir_rel}/{name}");
        if file_type.is_symlink() {
            return Err(CheckpointError::SymlinkRejected(child_rel));
        }
        if file_type.is_dir() {
            check_dir_fully_removable(&entry.path(), &child_rel, remove_set)?;
        } else if file_type.is_file() {
            if name.starts_with(ATOMIC_TMP_PREFIX) {
                continue;
            }
            if !remove_set.contains(&child_rel) {
                return Err(CheckpointError::Io(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!(
                        "cannot replace directory '{dir_rel}' with file because preserved file '{child_rel}' exists inside it"
                    ),
                )));
            }
        } else {
            return Err(CheckpointError::Io(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("cannot replace directory '{dir_rel}' containing non-regular entry '{child_rel}'"),
            )));
        }
    }
    Ok(())
}

fn remove_verified_empty_dir_tree(dir_abs: &Path) -> Result<(), CheckpointError> {
    for entry in fs::read_dir(dir_abs)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            return Err(CheckpointError::SymlinkRejected(
                entry.path().display().to_string(),
            ));
        }
        if file_type.is_dir() {
            remove_verified_empty_dir_tree(&entry.path())?;
        } else if file_type.is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(ATOMIC_TMP_PREFIX))
        {
            fs::remove_file(entry.path())?;
        }
    }
    fs::remove_dir(dir_abs)?;
    Ok(())
}

fn trim_ascii_line_whitespace(mut bytes: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = bytes.split_first() {
        if matches!(first, b' ' | b'\t' | b'\r') {
            bytes = rest;
        } else {
            break;
        }
    }
    while let Some((&last, rest)) = bytes.split_last() {
        if matches!(last, b' ' | b'\t' | b'\r') {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

/// Inspects an existing JSONL ledger buffer before appending.
/// Returns `Some(offset)` when the trailing final line is truncated or
/// malformed and should be truncated back to `offset` before appending.
fn compute_crash_tail_truncate_offset(raw: &[u8]) -> Option<u64> {
    if raw.is_empty() {
        return None;
    }
    if raw.last().copied() != Some(b'\n') {
        let last_nl = raw.iter().rposition(|&b| b == b'\n');
        let start = last_nl.map_or(0, |i| i + 1);
        let tail = &raw[start..];
        let valid_complete = std::str::from_utf8(tail)
            .ok()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| serde_json::from_str::<CheckpointNode>(s).ok())
            .is_some();
        if !valid_complete {
            return Some(start as u64);
        }
        return None;
    }

    // File ends with '\n': verify whether the final non-empty line is malformed.
    let mut end = raw.len();
    while end > 0 && matches!(raw[end - 1], b'\n' | b'\r' | b' ' | b'\t') {
        end -= 1;
    }
    if end == 0 {
        return None;
    }
    let prev_nl = raw[..end].iter().rposition(|&b| b == b'\n');
    let start = prev_nl.map_or(0, |i| i + 1);
    let last_line = &raw[start..end];
    let valid_last = std::str::from_utf8(last_line)
        .ok()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| serde_json::from_str::<CheckpointNode>(s).ok())
        .is_some();
    if !valid_last {
        Some(start as u64)
    } else {
        None
    }
}

fn is_windows_reserved_device_name(segment: &str) -> bool {
    let stem = segment
        .split('.')
        .next()
        .unwrap_or(segment)
        .trim_end_matches(' ');
    if stem.eq_ignore_ascii_case("CON")
        || stem.eq_ignore_ascii_case("PRN")
        || stem.eq_ignore_ascii_case("AUX")
        || stem.eq_ignore_ascii_case("NUL")
    {
        return true;
    }
    let bytes = stem.as_bytes();
    if bytes.len() == 4 {
        let prefix_ok =
            bytes[..3].eq_ignore_ascii_case(b"COM") || bytes[..3].eq_ignore_ascii_case(b"LPT");
        if prefix_ok && (b'1'..=b'9').contains(&bytes[3]) {
            return true;
        }
    }
    false
}

fn is_valid_sha256_hex(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

fn validate_run_id(raw: &str) -> Result<(), CheckpointError> {
    if raw.is_empty() {
        return Err(CheckpointError::InvalidIdentifier {
            kind: "run_id",
            reason: "must not be empty",
        });
    }
    if raw.len() > MAX_IDENT_BYTES {
        return Err(CheckpointError::InvalidIdentifier {
            kind: "run_id",
            reason: "exceeds maximum length",
        });
    }
    if raw.chars().any(char::is_control) {
        return Err(CheckpointError::InvalidIdentifier {
            kind: "run_id",
            reason: "must not contain control characters",
        });
    }
    Ok(())
}

fn validate_optional_sha256(
    kind: &'static str,
    raw: Option<&str>,
) -> Result<Option<String>, CheckpointError> {
    let Some(val) = raw else {
        return Ok(None);
    };
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !is_valid_sha256_hex(trimmed) {
        return Err(CheckpointError::InvalidIdentifier {
            kind,
            reason: "must be a 64-character hexadecimal SHA-256 digest",
        });
    }
    Ok(Some(trimmed.to_ascii_lowercase()))
}

fn validate_simple_id(kind: &'static str, raw: &str) -> Result<(), CheckpointError> {
    if raw.is_empty() {
        return Err(CheckpointError::InvalidIdentifier {
            kind,
            reason: "must not be empty",
        });
    }
    if raw.len() > MAX_IDENT_BYTES {
        return Err(CheckpointError::InvalidIdentifier {
            kind,
            reason: "exceeds maximum length",
        });
    }
    if raw == "." || raw == ".." || raw.contains("..") {
        return Err(CheckpointError::InvalidIdentifier {
            kind,
            reason: "must not contain path traversal segments",
        });
    }
    if raw.ends_with('.') {
        return Err(CheckpointError::InvalidIdentifier {
            kind,
            reason: "must not end with '.'",
        });
    }
    if !raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(CheckpointError::InvalidIdentifier {
            kind,
            reason: "must contain only [A-Za-z0-9._-]",
        });
    }
    if is_windows_reserved_device_name(raw) {
        return Err(CheckpointError::InvalidIdentifier {
            kind,
            reason: "must not be a reserved Windows device name",
        });
    }
    Ok(())
}

fn validate_branch_name(raw: &str) -> Result<(), CheckpointError> {
    if raw.is_empty() {
        return Err(CheckpointError::InvalidIdentifier {
            kind: "branch_name",
            reason: "must not be empty",
        });
    }
    if raw.len() > MAX_IDENT_BYTES {
        return Err(CheckpointError::InvalidIdentifier {
            kind: "branch_name",
            reason: "exceeds maximum length",
        });
    }
    if raw.starts_with('/') || raw.ends_with('/') {
        return Err(CheckpointError::InvalidIdentifier {
            kind: "branch_name",
            reason: "must not start or end with '/'",
        });
    }
    if raw.contains("..") {
        return Err(CheckpointError::InvalidIdentifier {
            kind: "branch_name",
            reason: "must not contain '..'",
        });
    }
    if !raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'))
    {
        return Err(CheckpointError::InvalidIdentifier {
            kind: "branch_name",
            reason: "must contain only [A-Za-z0-9._/-]",
        });
    }
    for segment in raw.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(CheckpointError::InvalidIdentifier {
                kind: "branch_name",
                reason: "contains empty or dot segment",
            });
        }
        if segment.ends_with('.') {
            return Err(CheckpointError::InvalidIdentifier {
                kind: "branch_name",
                reason: "segment must not end with '.'",
            });
        }
        if is_windows_reserved_device_name(segment) {
            return Err(CheckpointError::InvalidIdentifier {
                kind: "branch_name",
                reason: "segment must not be a reserved Windows device name",
            });
        }
    }
    Ok(())
}

fn normalize_relative_path(raw: &str) -> Result<String, CheckpointError> {
    if raw.is_empty() {
        return Err(CheckpointError::InvalidPath {
            path: raw.to_owned(),
            reason: "path is empty",
        });
    }
    if raw.len() > MAX_REL_PATH_BYTES {
        return Err(CheckpointError::InvalidPath {
            path: raw.chars().take(64).collect(),
            reason: "path exceeds maximum length",
        });
    }
    if raw.chars().any(char::is_control) {
        return Err(CheckpointError::InvalidPath {
            path: raw.to_owned(),
            reason: "path contains control characters",
        });
    }
    let replaced = raw.replace('\\', "/");
    if replaced.starts_with('/') {
        return Err(CheckpointError::InvalidPath {
            path: raw.to_owned(),
            reason: "absolute paths are not allowed",
        });
    }
    let bytes = replaced.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(CheckpointError::InvalidPath {
            path: raw.to_owned(),
            reason: "drive-prefixed paths are not allowed",
        });
    }
    let mut segments = Vec::new();
    for seg in replaced.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(CheckpointError::InvalidPath {
                path: raw.to_owned(),
                reason: "path contains empty, '.', or '..' segment",
            });
        }
        if seg.ends_with(' ') || seg.ends_with('.') {
            return Err(CheckpointError::InvalidPath {
                path: raw.to_owned(),
                reason: "path segment must not end with trailing space or dot",
            });
        }
        if is_windows_reserved_device_name(seg) {
            return Err(CheckpointError::InvalidPath {
                path: raw.to_owned(),
                reason: "path segment must not be a reserved Windows device name",
            });
        }
        segments.push(seg);
    }
    if segments
        .first()
        .is_some_and(|first| first.eq_ignore_ascii_case(INTERNAL_EOSTAGE_DIR))
    {
        return Err(CheckpointError::InvalidPath {
            path: raw.to_owned(),
            reason: "internal .eostage directory is reserved",
        });
    }
    Ok(segments.join("/"))
}

fn reject_symlinks_within_root(zone_w_root: &Path, rel_path: &str) -> Result<(), CheckpointError> {
    let mut cursor = zone_w_root.to_path_buf();
    for segment in rel_path.split('/') {
        cursor.push(segment);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(CheckpointError::SymlinkRejected(rel_path.to_owned()));
                }
                if !meta.file_type().is_dir() {
                    break;
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                break;
            }
            Err(err) => return Err(CheckpointError::Io(err)),
        }
    }
    Ok(())
}

fn sanitize_branch_summary_entry(
    entry: BranchSummaryEntry,
) -> Result<BranchSummaryEntry, CheckpointError> {
    validate_branch_name(&entry.from_branch)?;
    validate_simple_id("from_checkpoint_id", &entry.from_checkpoint_id)?;
    Ok(BranchSummaryEntry {
        from_branch: entry.from_branch,
        from_checkpoint_id: entry.from_checkpoint_id,
        summary_text: sanitize_branch_summary(&entry.summary_text),
    })
}

fn next_checkpoint_id(existing: &[CheckpointNode]) -> String {
    let existing_ids: HashSet<&str> = existing.iter().map(|n| n.checkpoint_id.as_str()).collect();
    let mut counter = existing.len() + 1;
    loop {
        let candidate = format!("cp_{counter:06}");
        if !existing_ids.contains(candidate.as_str()) {
            return candidate;
        }
        counter += 1;
    }
}

fn diff_manifests(
    parent: Option<&BTreeMap<String, CheckpointFileEntry>>,
    current: &BTreeMap<String, CheckpointFileEntry>,
) -> BTreeSet<String> {
    let mut changed = BTreeSet::new();
    match parent {
        None => {
            for path in current.keys() {
                changed.insert(path.clone());
            }
        }
        Some(prev) => {
            for (path, entry) in current {
                if prev.get(path) != Some(entry) {
                    changed.insert(path.clone());
                }
            }
            for path in prev.keys() {
                if !current.contains_key(path) {
                    changed.insert(path.clone());
                }
            }
        }
    }
    changed
}

fn validate_dag_invariants(
    session_id: &str,
    nodes: &[CheckpointNode],
) -> Result<(), CheckpointError> {
    let mut by_id: HashMap<&str, &CheckpointNode> = HashMap::with_capacity(nodes.len());
    for node in nodes {
        if by_id.insert(node.checkpoint_id.as_str(), node).is_some() {
            return Err(CheckpointError::CorruptDag {
                session_id: session_id.to_owned(),
                reason: format!("duplicate checkpoint_id '{}'", node.checkpoint_id),
            });
        }
    }
    for node in nodes {
        if let Some(pid) = node.parent_checkpoint_id.as_deref() {
            if !by_id.contains_key(pid) {
                return Err(CheckpointError::CorruptDag {
                    session_id: session_id.to_owned(),
                    reason: format!(
                        "checkpoint '{}' references missing parent '{}'",
                        node.checkpoint_id, pid
                    ),
                });
            }
        }
    }
    for node in nodes {
        let mut seen = HashSet::new();
        let mut cursor = Some(node.checkpoint_id.as_str());
        while let Some(cid) = cursor {
            if !seen.insert(cid) {
                return Err(CheckpointError::CorruptDag {
                    session_id: session_id.to_owned(),
                    reason: format!("cycle detected at checkpoint '{cid}'"),
                });
            }
            cursor = by_id
                .get(cid)
                .and_then(|n| n.parent_checkpoint_id.as_deref());
        }
    }
    Ok(())
}

fn ancestor_ids<'a>(
    session_id: &str,
    by_id: &HashMap<&'a str, &'a CheckpointNode>,
    start_id: &str,
) -> Result<Vec<&'a str>, CheckpointError> {
    let mut chain = Vec::new();
    let mut seen = HashSet::new();
    let mut cursor: Option<&str> = Some(start_id);
    while let Some(cid) = cursor {
        let node = by_id
            .get(cid)
            .copied()
            .ok_or_else(|| CheckpointError::CorruptDag {
                session_id: session_id.to_owned(),
                reason: format!("dangling parent checkpoint '{cid}'"),
            })?;
        let canonical_id = node.checkpoint_id.as_str();
        if !seen.insert(canonical_id) {
            return Err(CheckpointError::CorruptDag {
                session_id: session_id.to_owned(),
                reason: format!("cycle detected at checkpoint '{canonical_id}'"),
            });
        }
        chain.push(canonical_id);
        cursor = node.parent_checkpoint_id.as_deref();
    }
    Ok(chain)
}

fn compute_transition_plan<'a>(
    session_id: &str,
    by_id: &HashMap<&'a str, &'a CheckpointNode>,
    disk_head_id: Option<&str>,
    target_id: &str,
    include_target_touched_when_same: bool,
) -> Result<TransitionPlan<'a>, CheckpointError> {
    let target_chain = ancestor_ids(session_id, by_id, target_id)?;
    let mut affected = BTreeSet::new();
    let mut transition_nodes = Vec::new();
    let mut seen_nodes: HashSet<&str> = HashSet::new();

    let mut push_transition_node = |node: &'a CheckpointNode| {
        if seen_nodes.insert(node.checkpoint_id.as_str()) {
            transition_nodes.push(node);
        }
    };

    let Some(head_id) = disk_head_id else {
        for cid in &target_chain {
            if let Some(node) = by_id.get(cid).copied() {
                affected.extend(node.touched_paths.iter().cloned());
                push_transition_node(node);
            }
        }
        return Ok(TransitionPlan {
            affected_touched_paths: affected,
            transition_nodes,
        });
    };

    if head_id == target_id {
        if include_target_touched_when_same {
            if let Some(node) = by_id.get(target_id).copied() {
                affected.extend(node.touched_paths.iter().cloned());
                push_transition_node(node);
            }
        }
        return Ok(TransitionPlan {
            affected_touched_paths: affected,
            transition_nodes,
        });
    }

    let head_chain = ancestor_ids(session_id, by_id, head_id)?;
    let head_ancestors: HashSet<&str> = head_chain.iter().copied().collect();
    let lca = target_chain
        .iter()
        .copied()
        .find(|cid| head_ancestors.contains(cid));

    for cid in &head_chain {
        if let Some(node) = by_id.get(cid).copied() {
            push_transition_node(node);
            if Some(*cid) == lca {
                break;
            }
            affected.extend(node.touched_paths.iter().cloned());
        }
    }

    for cid in &target_chain {
        if let Some(node) = by_id.get(cid).copied() {
            push_transition_node(node);
            if Some(*cid) == lca {
                break;
            }
            affected.extend(node.touched_paths.iter().cloned());
        }
    }

    Ok(TransitionPlan {
        affected_touched_paths: affected,
        transition_nodes,
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn hash_large_file_sampled(path: &Path, total_bytes: u64) -> Result<String, CheckpointError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    hasher.update(b"eostage-large-sample-v1\0");
    hasher.update(total_bytes.to_le_bytes());

    let sample_len = usize::try_from(total_bytes.min(LARGE_FILE_SAMPLE_BYTES as u64))
        .unwrap_or(LARGE_FILE_SAMPLE_BYTES);
    let mut buf = vec![0u8; sample_len];

    // Head sample.
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut buf)?;
    hasher.update(&buf);

    // Mid sample.
    if total_bytes > sample_len as u64 {
        let mid_offset = (total_bytes / 2).saturating_sub((sample_len as u64) / 2);
        file.seek(SeekFrom::Start(mid_offset))?;
        file.read_exact(&mut buf)?;
        hasher.update(&buf);

        // Tail sample.
        let tail_offset = total_bytes.saturating_sub(sample_len as u64);
        file.seek(SeekFrom::Start(tail_offset))?;
        file.read_exact(&mut buf)?;
        hasher.update(&buf);
    }

    Ok(format!("{:x}", hasher.finalize()))
}

fn capture_unix_mode(meta: &fs::Metadata) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(meta.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

fn write_file_atomic(
    target: &Path,
    bytes: &[u8],
    unix_mode: Option<u32>,
) -> Result<(), CheckpointError> {
    let parent = target.parent().ok_or_else(|| {
        CheckpointError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "target file has no parent directory",
        ))
    })?;
    fs::create_dir_all(parent)?;

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let short_hash = &sha256_hex(file_name.as_bytes())[..16];
    let pid = std::process::id();

    let mut created_tmp: Option<(PathBuf, File)> = None;
    for _ in 0..MAX_ATOMIC_TMP_ATTEMPTS {
        let seq = ATOMIC_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!("{ATOMIC_TMP_PREFIX}{short_hash}.{pid}.{seq}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(fh) => {
                created_tmp = Some((candidate, fh));
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(CheckpointError::Io(err)),
        }
    }

    let (tmp_path, mut tmp_file) = created_tmp.ok_or_else(|| {
        CheckpointError::Io(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "failed to allocate unique atomic temp file",
        ))
    })?;

    let write_res = (|| -> std::io::Result<()> {
        tmp_file.write_all(bytes)?;
        #[cfg(unix)]
        if let Some(mode) = unix_mode {
            use std::os::unix::fs::PermissionsExt;
            tmp_file.set_permissions(fs::Permissions::from_mode(mode & 0o777))?;
        }
        #[cfg(not(unix))]
        let _ = unix_mode;
        tmp_file.sync_all()?;
        Ok(())
    })();
    drop(tmp_file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(CheckpointError::Io(err));
    }

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(CheckpointError::Io(err));
    }

    Ok(())
}

fn clean_empty_parent_dirs(zone_w_root: &Path, removed_file: &Path) {
    let mut cur = removed_file.parent();
    while let Some(dir) = cur {
        if dir == zone_w_root || !dir.starts_with(zone_w_root) {
            break;
        }
        if let Ok(meta) = fs::symlink_metadata(dir) {
            if meta.file_type().is_symlink() {
                break;
            }
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        cur = dir.parent();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempZoneW {
        root: PathBuf,
    }

    impl TempZoneW {
        fn new(label: &str) -> Self {
            let seq = ATOMIC_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir()
                .join(format!("eostage_p2c_{label}_{}_{seq}", std::process::id()));
            fs::create_dir_all(&root).unwrap();
            Self { root }
        }

        fn write(&self, rel: &str, content: &[u8]) {
            let full = self.root.join(rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(full, content).unwrap();
        }

        fn read_string(&self, rel: &str) -> String {
            fs::read_to_string(self.root.join(rel)).unwrap()
        }

        fn exists(&self, rel: &str) -> bool {
            self.root.join(rel).exists()
        }
    }

    impl Drop for TempZoneW {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn base_req(session_id: &str, seq: u64) -> CaptureCheckpointRequest {
        CaptureCheckpointRequest {
            session_id: session_id.to_owned(),
            checkpoint_id: None,
            parent_checkpoint_id: None,
            branch_name: None,
            event_seq: seq,
            run_id: format!("run_{seq}"),
            step_index: seq,
            explicit_touched_paths: None,
            union_explicit_with_manifest_diff: false,
            lineage_head_sha256: None,
            branch_summary: None,
        }
    }

    #[test]
    fn linear_capture_and_conversation_and_files_rewind_restores_and_deletes() {
        let zone = TempZoneW::new("linear");
        let store = CheckpointStore::new(zone.root.clone(), SnapshotPolicy::default());

        zone.write("scripts/process.py", b"print('v1')\n");
        let cp1 = store
            .capture_checkpoint(base_req("sess_linear", 1))
            .unwrap();
        assert_eq!(cp1.branch_name, "main");
        assert_eq!(cp1.parent_checkpoint_id, None);
        assert_eq!(cp1.touched_paths, vec!["scripts/process.py".to_owned()]);

        zone.write("scripts/process.py", b"print('v2')\n");
        zone.write("outputs/extra/temp.csv", b"a,b\n1,2\n");
        let cp2 = store
            .capture_checkpoint(base_req("sess_linear", 2))
            .unwrap();
        assert_eq!(
            cp2.parent_checkpoint_id.as_deref(),
            Some(cp1.checkpoint_id.as_str())
        );
        assert_eq!(
            cp2.touched_paths,
            vec![
                "outputs/extra/temp.csv".to_owned(),
                "scripts/process.py".to_owned()
            ]
        );

        let receipt = store
            .rewind(RewindRequest {
                session_id: "sess_linear".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();

        assert_eq!(receipt.mode, RewindMode::ConversationAndFiles);
        assert_eq!(receipt.active_branch, "main");
        assert_eq!(
            receipt.restored_paths,
            vec!["scripts/process.py".to_owned()]
        );
        assert_eq!(
            receipt.removed_paths,
            vec!["outputs/extra/temp.csv".to_owned()]
        );
        assert_eq!(zone.read_string("scripts/process.py"), "print('v1')\n");
        assert!(!zone.exists("outputs/extra/temp.csv"));
        assert!(!zone.exists("outputs/extra"));
        assert!(!zone.exists("outputs"));

        let branches = store.list_branches("sess_linear").unwrap();
        assert_eq!(branches.get("main"), Some(&cp1.checkpoint_id));
    }

    #[test]
    fn touched_paths_only_rewind_preserves_manual_user_edits() {
        let zone = TempZoneW::new("touched_only");
        let store = CheckpointStore::new(zone.root.clone(), SnapshotPolicy::default());

        zone.write("process.py", b"version = 1\n");
        zone.write("notes.md", b"initial notes\n");
        let cp1 = store
            .capture_checkpoint(base_req("sess_preserve", 1))
            .unwrap();

        // User manually edits notes.md outside the Agent step.
        zone.write("notes.md", b"initial notes\nuser manual edit!\n");
        zone.write("manual_scratch.txt", b"do not clobber\n");

        // Agent modifies only process.py in checkpoint 2.
        zone.write("process.py", b"version = 2\n");
        let mut req2 = base_req("sess_preserve", 2);
        req2.explicit_touched_paths = Some(vec!["process.py".to_owned()]);
        let cp2 = store.capture_checkpoint(req2).unwrap();
        assert_eq!(cp2.touched_paths, vec!["process.py".to_owned()]);

        let receipt = store
            .rewind(RewindRequest {
                session_id: "sess_preserve".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();

        assert_eq!(receipt.restored_paths, vec!["process.py".to_owned()]);
        assert!(receipt.removed_paths.is_empty());
        assert_eq!(zone.read_string("process.py"), "version = 1\n");
        // Both manual user edits and untracked user files remain 100% intact.
        assert_eq!(
            zone.read_string("notes.md"),
            "initial notes\nuser manual edit!\n"
        );
        assert_eq!(zone.read_string("manual_scratch.txt"), "do not clobber\n");
        assert!(receipt
            .preserved_untracked_or_unrelated_paths
            .contains(&"notes.md".to_owned()));
        assert!(receipt
            .preserved_untracked_or_unrelated_paths
            .contains(&"manual_scratch.txt".to_owned()));
    }

    #[test]
    fn conversation_only_and_files_only_modes_respect_boundaries() {
        let zone = TempZoneW::new("conv_files_modes");
        let store = CheckpointStore::new(zone.root.clone(), SnapshotPolicy::default());

        zone.write("model.py", b"alpha = 0.1\n");
        let cp1 = store.capture_checkpoint(base_req("sess_modes", 1)).unwrap();

        zone.write("model.py", b"alpha = 0.9\n");
        let cp2 = store.capture_checkpoint(base_req("sess_modes", 2)).unwrap();

        // FilesOnly: restores disk, keeps branch head at cp2.
        let files_receipt = store
            .rewind(RewindRequest {
                session_id: "sess_modes".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::FilesOnly,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert_eq!(files_receipt.restored_paths, vec!["model.py".to_owned()]);
        assert_eq!(zone.read_string("model.py"), "alpha = 0.1\n");
        assert_eq!(
            store.list_branches("sess_modes").unwrap().get("main"),
            Some(&cp2.checkpoint_id)
        );

        // Mutate disk back to v2 and test ConversationOnly: moves branch head, leaves disk untouched.
        zone.write("model.py", b"alpha = 0.9\n");
        let conv_receipt = store
            .rewind(RewindRequest {
                session_id: "sess_modes".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ConversationOnly,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert!(conv_receipt.restored_paths.is_empty());
        assert!(conv_receipt.removed_paths.is_empty());
        assert_eq!(zone.read_string("model.py"), "alpha = 0.9\n");
        assert_eq!(
            store.list_branches("sess_modes").unwrap().get("main"),
            Some(&cp1.checkpoint_id)
        );
    }

    #[test]
    fn fork_branch_dag_queries_summary_scrubbing_and_cross_branch_lca_rewind() {
        let zone = TempZoneW::new("fork_dag");
        let store = CheckpointStore::new(zone.root.clone(), SnapshotPolicy::default());

        zone.write("shared.py", b"shared = 1\n");
        let cp1 = store.capture_checkpoint(base_req("sess_dag", 1)).unwrap();

        // Advance main branch to cp2_main.
        zone.write("main_only.py", b"main = 2\n");
        zone.write("shared.py", b"shared = 2\n");
        let cp2_main = store.capture_checkpoint(base_req("sess_dag", 2)).unwrap();

        // Fork exp/alt from cp1 with an oversized summary containing a local path and token.
        let long_summary = format!(
            "Switched from /mnt/private/secret.txt with Bearer tok_secret_123456 {}",
            "a".repeat(MAX_BRANCH_SUMMARY_CHARS + 512)
        );
        let fork_receipt = store
            .rewind(RewindRequest {
                session_id: "sess_dag".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ForkBranch,
                active_branch: Some("main".to_owned()),
                new_branch_name: Some("exp/alt".to_owned()),
                branch_summary_text: Some(long_summary),
                materialize_files: true,
            })
            .unwrap();

        assert_eq!(fork_receipt.active_branch, "exp/alt");
        assert_eq!(zone.read_string("shared.py"), "shared = 1\n");
        assert!(!zone.exists("main_only.py"));

        // Duplicate branch name must be rejected.
        let dup_err = store
            .rewind(RewindRequest {
                session_id: "sess_dag".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ForkBranch,
                active_branch: Some("main".to_owned()),
                new_branch_name: Some("exp/alt".to_owned()),
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap_err();
        assert!(matches!(
            dup_err,
            CheckpointError::BranchAlreadyExists(_, _)
        ));

        let summary = fork_receipt.branch_summary.as_ref().unwrap();
        assert_eq!(summary.from_branch, "main");
        assert_eq!(summary.from_checkpoint_id, cp2_main.checkpoint_id);
        assert!(summary.summary_text.chars().count() <= MAX_BRANCH_SUMMARY_CHARS);
        assert!(!summary.summary_text.contains("/mnt/private/secret.txt"));
        assert!(!summary.summary_text.contains("tok_secret_123456"));

        // Capture a checkpoint on exp/alt.
        zone.write("alt_only.py", b"alt = 3\n");
        zone.write("shared.py", b"shared = 3\n");
        let mut req_alt = base_req("sess_dag", 3);
        req_alt.branch_name = Some("exp/alt".to_owned());
        let cp2_alt = store.capture_checkpoint(req_alt).unwrap();
        assert_eq!(
            cp2_alt.parent_checkpoint_id.as_deref(),
            Some(cp1.checkpoint_id.as_str())
        );
        assert!(cp2_alt.branch_summary.is_some());

        // Verify DAG queries: list_branches, ancestors, children.
        let branches = store.list_branches("sess_dag").unwrap();
        assert_eq!(branches.get("main"), Some(&cp2_main.checkpoint_id));
        assert_eq!(branches.get("exp/alt"), Some(&cp2_alt.checkpoint_id));

        let children = store.children("sess_dag", &cp1.checkpoint_id).unwrap();
        let child_ids: Vec<&str> = children.iter().map(|n| n.checkpoint_id.as_str()).collect();
        assert_eq!(
            child_ids,
            vec![
                cp2_main.checkpoint_id.as_str(),
                cp2_alt.checkpoint_id.as_str()
            ]
        );

        let anc = store.ancestors("sess_dag", &cp2_alt.checkpoint_id).unwrap();
        let anc_ids: Vec<&str> = anc.iter().map(|n| n.checkpoint_id.as_str()).collect();
        assert_eq!(
            anc_ids,
            vec![cp2_alt.checkpoint_id.as_str(), cp1.checkpoint_id.as_str()]
        );

        // Cross-branch LCA rewind from exp/alt head (cp2_alt) to main head (cp2_main).
        zone.write("unrelated.md", b"keep me\n");
        let cross_receipt = store
            .rewind(RewindRequest {
                session_id: "sess_dag".to_owned(),
                target_checkpoint_id: cp2_main.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: Some("exp/alt".to_owned()),
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();

        assert_eq!(zone.read_string("shared.py"), "shared = 2\n");
        assert_eq!(zone.read_string("main_only.py"), "main = 2\n");
        assert!(!zone.exists("alt_only.py"));
        assert_eq!(zone.read_string("unrelated.md"), "keep me\n");
        assert!(cross_receipt
            .removed_paths
            .contains(&"alt_only.py".to_owned()));
        assert!(cross_receipt
            .restored_paths
            .contains(&"main_only.py".to_owned()));
        assert!(cross_receipt
            .restored_paths
            .contains(&"shared.py".to_owned()));
        assert!(cross_receipt
            .preserved_untracked_or_unrelated_paths
            .contains(&"unrelated.md".to_owned()));
    }

    #[test]
    fn large_files_are_recorded_without_duplication_and_skipped_on_rewind() {
        let zone = TempZoneW::new("large_file");
        let policy = SnapshotPolicy {
            max_snapshot_file_bytes: 128,
            ..SnapshotPolicy::default()
        };
        let store = CheckpointStore::new(zone.root.clone(), policy);

        let large_v1 = vec![b'A'; 512];
        zone.write("rasters/scene.tif", &large_v1);
        zone.write("small.txt", b"small-v1");
        let cp1 = store.capture_checkpoint(base_req("sess_large", 1)).unwrap();

        let large_entry = cp1.zone_w_manifest.get("rasters/scene.tif").unwrap();
        assert!(!large_entry.stored_in_object_store);
        assert_eq!(large_entry.bytes, 512);
        // Verify large blob was NOT copied into .eostage/snapshots/objects/.
        let obj_path = store.object_path(&large_entry.sha256).unwrap();
        assert!(!obj_path.exists());

        let small_entry = cp1.zone_w_manifest.get("small.txt").unwrap();
        assert!(small_entry.stored_in_object_store);
        assert!(store.object_path(&small_entry.sha256).unwrap().exists());

        // Modify both files in cp2, then rewind to cp1.
        let large_v2 = vec![b'B'; 512];
        zone.write("rasters/scene.tif", &large_v2);
        zone.write("small.txt", b"small-v2");
        let _cp2 = store.capture_checkpoint(base_req("sess_large", 2)).unwrap();

        let receipt = store
            .rewind(RewindRequest {
                session_id: "sess_large".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();

        assert_eq!(receipt.restored_paths, vec!["small.txt".to_owned()]);
        assert_eq!(
            receipt.skipped_large_paths,
            vec!["rasters/scene.tif".to_owned()]
        );
        assert!(receipt.removed_paths.is_empty());
        assert_eq!(zone.read_string("small.txt"), "small-v1");
        // Large file was neither deleted nor corrupted.
        assert_eq!(
            fs::read(zone.root.join("rasters/scene.tif")).unwrap(),
            large_v2
        );
    }

    #[test]
    fn security_rejects_traversal_invalid_ids_symlinks_and_ignores_eostage() {
        let zone = TempZoneW::new("security");
        let store = CheckpointStore::new(zone.root.clone(), SnapshotPolicy::default());

        // Invalid session_id / branch_name.
        assert!(matches!(
            store.capture_checkpoint(base_req("../escape", 1)),
            Err(CheckpointError::InvalidIdentifier {
                kind: "session_id",
                ..
            })
        ));
        assert!(matches!(
            store.capture_checkpoint(base_req("sess/bad", 1)),
            Err(CheckpointError::InvalidIdentifier {
                kind: "session_id",
                ..
            })
        ));
        let mut bad_branch = base_req("sess_sec", 1);
        bad_branch.branch_name = Some("/leading".to_owned());
        assert!(matches!(
            store.capture_checkpoint(bad_branch),
            Err(CheckpointError::InvalidIdentifier {
                kind: "branch_name",
                ..
            })
        ));
        let mut bad_branch_dots = base_req("sess_sec", 1);
        bad_branch_dots.branch_name = Some("a/../b".to_owned());
        assert!(matches!(
            store.capture_checkpoint(bad_branch_dots),
            Err(CheckpointError::InvalidIdentifier {
                kind: "branch_name",
                ..
            })
        ));

        // Path traversal in explicit_touched_paths.
        let mut traversal_req = base_req("sess_sec", 1);
        traversal_req.explicit_touched_paths = Some(vec!["../escape.txt".to_owned()]);
        assert!(matches!(
            store.capture_checkpoint(traversal_req),
            Err(CheckpointError::InvalidPath { .. })
        ));

        let mut internal_req = base_req("sess_sec", 1);
        internal_req.explicit_touched_paths = Some(vec![".eostage/snapshots/x".to_owned()]);
        assert!(matches!(
            store.capture_checkpoint(internal_req),
            Err(CheckpointError::InvalidPath { .. })
        ));

        // .eostage directory is always ignored during Zone W scan.
        zone.write(".eostage/lineage.jsonl", b"{\"seq\":1}\n");
        zone.write("valid.txt", b"ok");
        let cp1 = store.capture_checkpoint(base_req("sess_sec", 1)).unwrap();
        assert!(cp1.zone_w_manifest.contains_key("valid.txt"));
        assert!(!cp1
            .zone_w_manifest
            .keys()
            .any(|k| k.starts_with(".eostage")));

        // Symlink inside Zone W is skipped on scan and rejected in explicit_touched_paths.
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = TempZoneW::new("outside_target");
            outside.write("secret.txt", b"external");
            symlink(
                outside.root.join("secret.txt"),
                zone.root.join("link_to_outside.txt"),
            )
            .unwrap();

            let cp2 = store.capture_checkpoint(base_req("sess_sec", 2)).unwrap();
            assert!(!cp2.zone_w_manifest.contains_key("link_to_outside.txt"));

            let mut sym_req = base_req("sess_sec", 3);
            sym_req.explicit_touched_paths = Some(vec!["link_to_outside.txt".to_owned()]);
            assert!(matches!(
                store.capture_checkpoint(sym_req),
                Err(CheckpointError::SymlinkRejected(_))
            ));
        }
    }

    #[test]
    fn case_insensitive_eostage_ignored_dirs_trailing_dots_and_internal_symlinks_rejected() {
        let zone = TempZoneW::new("p0_confinement");
        let store = CheckpointStore::new(zone.root.clone(), SnapshotPolicy::default());

        for bad_path in [
            ".EOSTAGE/lineage.jsonl",
            ".EoStage/workspace.toml",
            ".eostage./lineage.jsonl",
            ".eostage /lineage.jsonl",
            "dir /file.txt",
            "dir/file.txt.",
            ".git/config",
            ".GIT/HEAD",
            ".venv/bin/python",
            "NODE_MODULES/pkg/index.js",
        ] {
            let mut req = base_req("sess_p0", 1);
            req.explicit_touched_paths = Some(vec![bad_path.to_owned()]);
            assert!(
                matches!(
                    store.capture_checkpoint(req),
                    Err(CheckpointError::InvalidPath { .. })
                ),
                "expected InvalidPath for '{bad_path}'"
            );
        }

        // Symlinked zone_w_root and symlinked internal .eostage/snapshots paths are rejected.
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;

            let real_dir = TempZoneW::new("p0_real_root");
            let sym_parent = TempZoneW::new("p0_sym_parent");
            let sym_root = sym_parent.root.join("zone_link");
            symlink(&real_dir.root, &sym_root).unwrap();
            let sym_store = CheckpointStore::new(sym_root, SnapshotPolicy::default());
            assert!(matches!(
                sym_store.capture_checkpoint(base_req("sess_sym_root", 1)),
                Err(CheckpointError::SymlinkRejected(_))
            ));
            assert!(matches!(
                sym_store.list_checkpoints("sess_sym_root"),
                Err(CheckpointError::SymlinkRejected(_))
            ));

            let zone_internal = TempZoneW::new("p0_internal_sym");
            let outside = TempZoneW::new("p0_outside");
            symlink(&outside.root, zone_internal.root.join(".eostage")).unwrap();
            let internal_store =
                CheckpointStore::new(zone_internal.root.clone(), SnapshotPolicy::default());
            assert!(matches!(
                internal_store.capture_checkpoint(base_req("sess_int_sym", 1)),
                Err(CheckpointError::SymlinkRejected(_))
            ));
        }
    }

    #[test]
    fn materialized_checkpoint_id_fixes_multimode_and_cross_branch_checkout() {
        let zone = TempZoneW::new("p1_materialized");
        let store = CheckpointStore::new(zone.root.clone(), SnapshotPolicy::default());

        zone.write("a.py", b"v1\n");
        let cp1 = store.capture_checkpoint(base_req("sess_mat", 1)).unwrap();

        zone.write("a.py", b"v2\n");
        zone.write("b.py", b"only_in_cp2\n");
        let cp2 = store.capture_checkpoint(base_req("sess_mat", 2)).unwrap();

        // 1. ConversationOnly -> FilesOnly: disk stays at cp2 during ConversationOnly,
        //    then FilesOnly to cp1 actually reverts a.py and removes b.py.
        store
            .rewind(RewindRequest {
                session_id: "sess_mat".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ConversationOnly,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert_eq!(zone.read_string("a.py"), "v2\n");
        assert!(zone.exists("b.py"));

        let r1 = store
            .rewind(RewindRequest {
                session_id: "sess_mat".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::FilesOnly,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert_eq!(zone.read_string("a.py"), "v1\n");
        assert!(!zone.exists("b.py"));
        assert!(r1.restored_paths.contains(&"a.py".to_owned()));
        assert!(r1.removed_paths.contains(&"b.py".to_owned()));

        // 2. FilesOnly -> FilesOnly (re-apply cp2 from cp1, then revert uncommitted edit at cp2).
        let r2 = store
            .rewind(RewindRequest {
                session_id: "sess_mat".to_owned(),
                target_checkpoint_id: cp2.checkpoint_id.clone(),
                mode: RewindMode::FilesOnly,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert_eq!(zone.read_string("a.py"), "v2\n");
        assert_eq!(zone.read_string("b.py"), "only_in_cp2\n");
        assert!(r2.restored_paths.contains(&"a.py".to_owned()));
        assert!(r2.restored_paths.contains(&"b.py".to_owned()));

        // Uncommitted edit to cp2's touched file while disk_head == target == cp2.
        zone.write("a.py", b"dirty_uncommitted\n");
        store
            .rewind(RewindRequest {
                session_id: "sess_mat".to_owned(),
                target_checkpoint_id: cp2.checkpoint_id.clone(),
                mode: RewindMode::FilesOnly,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert_eq!(zone.read_string("a.py"), "v2\n");

        // 3. ForkBranch { materialize_files: false } keeps disk at cp2; subsequent
        //    ConversationAndFiles on exp/alt to cp1 properly removes b.py and reverts a.py.
        store
            .rewind(RewindRequest {
                session_id: "sess_mat".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ForkBranch,
                active_branch: Some("main".to_owned()),
                new_branch_name: Some("exp/alt".to_owned()),
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert_eq!(zone.read_string("a.py"), "v2\n");
        assert!(zone.exists("b.py"));

        store
            .rewind(RewindRequest {
                session_id: "sess_mat".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: Some("exp/alt".to_owned()),
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert_eq!(zone.read_string("a.py"), "v1\n");
        assert!(!zone.exists("b.py"));

        // 4. Cross-branch checkout: capture cp2_alt on exp/alt, switch disk to main@cp2,
        //    then check out existing branch head exp/alt@cp2_alt with active_branch = exp/alt.
        zone.write("a.py", b"alt_v2\n");
        zone.write("alt.py", b"only_in_alt\n");
        let mut alt_req = base_req("sess_mat", 3);
        alt_req.branch_name = Some("exp/alt".to_owned());
        let cp2_alt = store.capture_checkpoint(alt_req).unwrap();

        // Switch to main@cp2.
        store
            .rewind(RewindRequest {
                session_id: "sess_mat".to_owned(),
                target_checkpoint_id: cp2.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: Some("main".to_owned()),
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert_eq!(zone.read_string("a.py"), "v2\n");
        assert!(zone.exists("b.py"));
        assert!(!zone.exists("alt.py"));

        // Check out exp/alt@cp2_alt directly using active_branch = exp/alt.
        let checkout = store
            .rewind(RewindRequest {
                session_id: "sess_mat".to_owned(),
                target_checkpoint_id: cp2_alt.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: Some("exp/alt".to_owned()),
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert_eq!(zone.read_string("a.py"), "alt_v2\n");
        assert!(zone.exists("alt.py"));
        assert!(!zone.exists("b.py"));
        assert!(checkout.restored_paths.contains(&"alt.py".to_owned()));
        assert!(checkout.removed_paths.contains(&"b.py".to_owned()));
    }

    #[test]
    fn unbacked_large_files_never_deleted_on_forward_jump_or_overwritten_by_small_target() {
        let zone = TempZoneW::new("p1_large_guard");
        let policy = SnapshotPolicy {
            max_snapshot_file_bytes: 128,
            ..SnapshotPolicy::default()
        };
        let store = CheckpointStore::new(zone.root.clone(), policy);

        // Case 1: Forward jump cp1(large) -> cp2(deleted) must preserve the large file.
        let large_bytes = vec![b'L'; 512];
        zone.write("rasters/ifg.tif", &large_bytes);
        zone.write("meta.txt", b"m1");
        let cp1 = store.capture_checkpoint(base_req("sess_lg1", 1)).unwrap();

        fs::remove_file(zone.root.join("rasters/ifg.tif")).unwrap();
        zone.write("meta.txt", b"m2");
        let cp2 = store.capture_checkpoint(base_req("sess_lg1", 2)).unwrap();

        // Simulate disk at cp1 with the large file present, then forward-jump to cp2.
        store
            .rewind(RewindRequest {
                session_id: "sess_lg1".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        zone.write("rasters/ifg.tif", &large_bytes);

        let forward = store
            .rewind(RewindRequest {
                session_id: "sess_lg1".to_owned(),
                target_checkpoint_id: cp2.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert_eq!(
            fs::read(zone.root.join("rasters/ifg.tif")).unwrap(),
            large_bytes
        );
        assert!(forward
            .skipped_large_paths
            .contains(&"rasters/ifg.tif".to_owned()));
        assert!(!forward
            .removed_paths
            .contains(&"rasters/ifg.tif".to_owned()));
        assert_eq!(zone.read_string("meta.txt"), "m2");

        // Case 2: Rewind cp2(large) -> cp1(small) must NOT overwrite the large file.
        let zone2 = TempZoneW::new("p1_large_overwrite");
        let store2 = CheckpointStore::new(
            zone2.root.clone(),
            SnapshotPolicy {
                max_snapshot_file_bytes: 128,
                ..SnapshotPolicy::default()
            },
        );
        zone2.write("rasters/scene.tif", b"small-preview");
        let s_cp1 = store2.capture_checkpoint(base_req("sess_lg2", 1)).unwrap();

        let full_raster = vec![b'R'; 512];
        zone2.write("rasters/scene.tif", &full_raster);
        let _s_cp2 = store2.capture_checkpoint(base_req("sess_lg2", 2)).unwrap();

        let back = store2
            .rewind(RewindRequest {
                session_id: "sess_lg2".to_owned(),
                target_checkpoint_id: s_cp1.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert_eq!(
            fs::read(zone2.root.join("rasters/scene.tif")).unwrap(),
            full_raster
        );
        assert!(back
            .skipped_large_paths
            .contains(&"rasters/scene.tif".to_owned()));
        assert!(!back
            .restored_paths
            .contains(&"rasters/scene.tif".to_owned()));
    }

    #[test]
    fn three_phase_restore_handles_file_dir_transitions_and_preflight_atomicity() {
        let zone = TempZoneW::new("p1_three_phase");
        let store = CheckpointStore::new(zone.root.clone(), SnapshotPolicy::default());

        // Start with regular file "foo".
        zone.write("foo", b"regular-file-v1");
        zone.write("keep.txt", b"v1");
        let cp1 = store.capture_checkpoint(base_req("sess_tp", 1)).unwrap();

        // Replace file "foo" with directory "foo/bar.txt".
        fs::remove_file(zone.root.join("foo")).unwrap();
        zone.write("foo/bar.txt", b"nested-v2");
        zone.write("keep.txt", b"v2");
        let cp2 = store.capture_checkpoint(base_req("sess_tp", 2)).unwrap();

        // Direction 1: foo/bar.txt -> foo (previously crashed with EISDIR).
        let to_file = store
            .rewind(RewindRequest {
                session_id: "sess_tp".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert!(zone.root.join("foo").is_file());
        assert_eq!(zone.read_string("foo"), "regular-file-v1");
        assert!(!zone.exists("foo/bar.txt"));
        assert!(to_file.removed_paths.contains(&"foo/bar.txt".to_owned()));
        assert!(to_file.restored_paths.contains(&"foo".to_owned()));

        // Direction 2: foo -> foo/bar.txt.
        let to_dir = store
            .rewind(RewindRequest {
                session_id: "sess_tp".to_owned(),
                target_checkpoint_id: cp2.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert!(zone.root.join("foo").is_dir());
        assert_eq!(zone.read_string("foo/bar.txt"), "nested-v2");
        assert!(to_dir.removed_paths.contains(&"foo".to_owned()));
        assert!(to_dir.restored_paths.contains(&"foo/bar.txt".to_owned()));

        // Preflight atomicity: corrupt one object blob from cp1 and verify rewind
        // fails in Phase 0 leaving ALL Zone W files 100% untouched.
        let keep_sha = &cp1.zone_w_manifest.get("keep.txt").unwrap().sha256;
        let obj_path = store.object_path(keep_sha).unwrap();
        fs::write(&obj_path, b"corrupted-bytes").unwrap();

        let err = store
            .rewind(RewindRequest {
                session_id: "sess_tp".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap_err();
        assert!(matches!(err, CheckpointError::CorruptObject(_)));
        assert_eq!(zone.read_string("keep.txt"), "v2");
        assert_eq!(zone.read_string("foo/bar.txt"), "nested-v2");
    }

    #[test]
    fn crash_tail_jsonl_heals_on_append_and_mid_file_corruption_fails_closed() {
        let zone = TempZoneW::new("p1_crash_tail");
        let store = CheckpointStore::new(zone.root.clone(), SnapshotPolicy::default());

        zone.write("work.py", b"v1\n");
        let cp1 = store.capture_checkpoint(base_req("sess_crash", 1)).unwrap();

        // Simulate crash leaving an unterminated partial JSONL tail without '\n'.
        let ledger_path = store.session_ledger_path("sess_crash");
        {
            let mut fh = OpenOptions::new().append(true).open(&ledger_path).unwrap();
            fh.write_all(b"{\"checkpoint_id\":\"cp_partial_truncated\"")
                .unwrap();
        }

        // Next capture heals the truncated tail cleanly instead of concatenating.
        zone.write("work.py", b"v2\n");
        let cp2 = store.capture_checkpoint(base_req("sess_crash", 2)).unwrap();
        assert_eq!(
            cp2.parent_checkpoint_id.as_deref(),
            Some(cp1.checkpoint_id.as_str())
        );
        assert_ne!(cp2.checkpoint_id, cp1.checkpoint_id);

        // Subsequent capture and rewind work cleanly with zero CorruptDag.
        let nodes = store.list_checkpoints("sess_crash").unwrap();
        assert_eq!(nodes.len(), 2);
        store
            .rewind(RewindRequest {
                session_id: "sess_crash".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert_eq!(zone.read_string("work.py"), "v1\n");

        // Mid-file malformed JSONL line must fail closed with CorruptDag.
        let valid_content = fs::read_to_string(&ledger_path).unwrap();
        let mut lines: Vec<&str> = valid_content.lines().collect();
        assert_eq!(lines.len(), 2);
        lines.insert(1, "{corrupt_mid_line");
        fs::write(&ledger_path, format!("{}\n", lines.join("\n"))).unwrap();
        assert!(matches!(
            store.list_checkpoints("sess_crash"),
            Err(CheckpointError::CorruptDag { .. })
        ));
    }

    #[test]
    fn concurrent_captures_produce_unique_ids_and_valid_dag_and_long_filenames_work() {
        let zone = TempZoneW::new("p1_concurrent");
        let store = CheckpointStore::new(zone.root.clone(), SnapshotPolicy::default());

        // Long filename near NAME_MAX (240 bytes) must succeed via bounded atomic temp name.
        let long_name = format!("{}.txt", "x".repeat(236));
        zone.write(&long_name, b"long-name-content");
        let cp_long = store
            .capture_checkpoint(base_req("sess_longname", 1))
            .unwrap();
        assert!(cp_long.zone_w_manifest.contains_key(&long_name));

        // 6 threads capturing concurrently into the same session.
        let mut handles = Vec::new();
        for t in 0..6usize {
            let store_clone = store.clone();
            handles.push(std::thread::spawn(move || {
                for step in 0..3u64 {
                    let mut req = base_req("sess_conc", (t as u64) * 10 + step);
                    req.run_id = format!("run_t{t}_s{step}");
                    store_clone.capture_checkpoint(req).unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        let nodes = store.list_checkpoints("sess_conc").unwrap();
        assert_eq!(nodes.len(), 18);
        let unique_ids: HashSet<&str> = nodes.iter().map(|n| n.checkpoint_id.as_str()).collect();
        assert_eq!(unique_ids.len(), 18);
    }

    #[test]
    fn deserialization_validation_and_branch_summary_hardening() {
        let zone = TempZoneW::new("p2_deser_summary");
        let store = CheckpointStore::new(zone.root.clone(), SnapshotPolicy::default());

        // Invalid run_id (control char) and invalid lineage_head_sha256 rejected on capture.
        let mut bad_run = base_req("sess_p2", 1);
        bad_run.run_id = "run\nbad".to_owned();
        assert!(matches!(
            store.capture_checkpoint(bad_run),
            Err(CheckpointError::InvalidIdentifier { kind: "run_id", .. })
        ));

        let mut bad_sha = base_req("sess_p2", 1);
        bad_sha.lineage_head_sha256 = Some("not-a-64-hex-sha".to_owned());
        assert!(matches!(
            store.capture_checkpoint(bad_sha),
            Err(CheckpointError::InvalidIdentifier {
                kind: "lineage_head_sha256",
                ..
            })
        ));

        // Capture a valid checkpoint and inject an unscrubbed summary into branches/<session>.json.
        zone.write("a.txt", b"ok");
        let cp1 = store.capture_checkpoint(base_req("sess_p2", 1)).unwrap();
        let reg_path = store.branch_registry_path("sess_p2");
        let raw_reg = serde_json::json!({
            "branches": { "main": cp1.checkpoint_id, "exp/raw": cp1.checkpoint_id },
            "materialized_checkpoint_id": cp1.checkpoint_id,
            "branch_summaries": {
                "exp/raw": {
                    "from_branch": "main",
                    "from_checkpoint_id": cp1.checkpoint_id,
                    "summary_text": "Loaded from /mnt/secret/private.tif with Bearer secret_tok_999"
                }
            }
        });
        fs::write(&reg_path, serde_json::to_vec_pretty(&raw_reg).unwrap()).unwrap();

        // branch_summary() must scrub raw disk text on load.
        let loaded_summary = store.branch_summary("sess_p2", "exp/raw").unwrap().unwrap();
        assert!(!loaded_summary
            .summary_text
            .contains("/mnt/secret/private.tif"));
        assert!(!loaded_summary.summary_text.contains("secret_tok_999"));

        // Truncation must never split a trailing [local-reference] token.
        let prefix = "x".repeat(MAX_BRANCH_SUMMARY_CHARS - 5);
        let tricky = format!("{prefix} /mnt/private/path/file.tif trailing");
        let sanitized = sanitize_branch_summary(&tricky);
        assert!(sanitized.chars().count() <= MAX_BRANCH_SUMMARY_CHARS);
        assert!(!sanitized.ends_with("[local"));
        assert!(!sanitized.ends_with("[local-ref"));
    }

    #[test]
    fn cross_platform_windows_reserved_names_and_unix_backslash_rejected() {
        let zone = TempZoneW::new("p2_xplat");
        let store = CheckpointStore::new(zone.root.clone(), SnapshotPolicy::default());

        // Windows reserved DOS device names rejected in session_id, branch_name, and paths.
        for reserved in [
            "CON",
            "prn",
            "Aux",
            "NUL",
            "COM1",
            "com9",
            "LPT1",
            "lpt9",
            "NUL.jsonl",
        ] {
            assert!(
                matches!(
                    store.capture_checkpoint(base_req(reserved, 1)),
                    Err(CheckpointError::InvalidIdentifier {
                        kind: "session_id",
                        ..
                    })
                ),
                "expected InvalidIdentifier for session_id '{reserved}'"
            );
            let mut breq = base_req("sess_xp", 1);
            breq.branch_name = Some(format!("exp/{reserved}"));
            assert!(
                matches!(
                    store.capture_checkpoint(breq),
                    Err(CheckpointError::InvalidIdentifier {
                        kind: "branch_name",
                        ..
                    })
                ),
                "expected InvalidIdentifier for branch_name 'exp/{reserved}'"
            );
            let mut preq = base_req("sess_xp", 1);
            preq.explicit_touched_paths = Some(vec![format!("outputs/{reserved}.txt")]);
            assert!(
                matches!(
                    store.capture_checkpoint(preq),
                    Err(CheckpointError::InvalidPath { .. })
                ),
                "expected InvalidPath for 'outputs/{reserved}.txt'"
            );
        }

        // Literal backslash in a Unix filename must be rejected instead of rewritten to '/'.
        #[cfg(unix)]
        {
            zone.write("a\\b.txt", b"backslash-name");
            assert!(matches!(
                store.capture_checkpoint(base_req("sess_xp_bs", 1)),
                Err(CheckpointError::InvalidPath { .. })
            ));
        }
    }

    #[test]
    fn non_ascii_four_byte_utf8_stems_capture_and_rewind_without_panic() {
        let zone = TempZoneW::new("r2_p1_utf8_stems");
        let store = CheckpointStore::new(zone.root.clone(), SnapshotPolicy::default());

        let names = ["Δφ.tif", "1期.tif", "A区.geojson", "🌍.geojson"];
        for (idx, name) in names.iter().enumerate() {
            assert!(!is_windows_reserved_device_name(name));
            zone.write(name, format!("v1-{idx}").as_bytes());
        }
        zone.write("1期/Δφ.tif", b"nested-phase-v1");

        let cp1 = store.capture_checkpoint(base_req("sess_utf8", 1)).unwrap();
        for name in &names {
            assert!(cp1.zone_w_manifest.contains_key(*name));
        }
        assert!(cp1.zone_w_manifest.contains_key("1期/Δφ.tif"));

        for (idx, name) in names.iter().enumerate() {
            zone.write(name, format!("v2-{idx}").as_bytes());
        }
        fs::remove_file(zone.root.join("1期/Δφ.tif")).unwrap();
        let _cp2 = store.capture_checkpoint(base_req("sess_utf8", 2)).unwrap();

        let receipt = store
            .rewind(RewindRequest {
                session_id: "sess_utf8".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert_eq!(receipt.restored_paths.len(), names.len() + 1);
        for (idx, name) in names.iter().enumerate() {
            assert_eq!(zone.read_string(name), format!("v1-{idx}"));
        }
        assert_eq!(zone.read_string("1期/Δφ.tif"), "nested-phase-v1");
    }

    #[test]
    fn switching_small_backed_versions_across_intermediate_large_file_restores_and_removes() {
        let zone = TempZoneW::new("r2_p2_small_across_large");
        let policy = SnapshotPolicy {
            max_snapshot_file_bytes: 128,
            ..SnapshotPolicy::default()
        };
        let store = CheckpointStore::new(zone.root.clone(), policy);

        // cp1 (LCA): oversized unbacked file.
        let large_bytes = vec![b'L'; 512];
        zone.write("rasters/out.tif", &large_bytes);
        let cp1 = store
            .capture_checkpoint(base_req("sess_across_lg", 1))
            .unwrap();
        assert!(!cp1.zone_w_manifest["rasters/out.tif"].stored_in_object_store);

        // cp2_main: clipped to a small backed COG on main.
        zone.write("rasters/out.tif", b"small-main-cog");
        let cp2_main = store
            .capture_checkpoint(base_req("sess_across_lg", 2))
            .unwrap();
        assert!(cp2_main.zone_w_manifest["rasters/out.tif"].stored_in_object_store);

        // Fork exp/alt from cp1 (without materializing) and capture another small backed COG.
        store
            .rewind(RewindRequest {
                session_id: "sess_across_lg".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ForkBranch,
                active_branch: Some("main".to_owned()),
                new_branch_name: Some("exp/alt".to_owned()),
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        zone.write("rasters/out.tif", b"small-alt-cog");
        let mut alt_req = base_req("sess_across_lg", 3);
        alt_req.branch_name = Some("exp/alt".to_owned());
        let cp2_alt = store.capture_checkpoint(alt_req).unwrap();
        assert!(cp2_alt.zone_w_manifest["rasters/out.tif"].stored_in_object_store);

        // Switch disk from exp/alt@cp2_alt -> main@cp2_main across cp1 (unbacked large LCA).
        // Live file on disk is small & backed in objects/, so restore must succeed cleanly.
        let to_main = store
            .rewind(RewindRequest {
                session_id: "sess_across_lg".to_owned(),
                target_checkpoint_id: cp2_main.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: Some("main".to_owned()),
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert_eq!(zone.read_string("rasters/out.tif"), "small-main-cog");
        assert!(to_main
            .restored_paths
            .contains(&"rasters/out.tif".to_owned()));
        assert!(to_main.skipped_large_paths.is_empty());

        // Fork exp/del from cp1 where rasters/out.tif is deleted.
        store
            .rewind(RewindRequest {
                session_id: "sess_across_lg".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ForkBranch,
                active_branch: Some("main".to_owned()),
                new_branch_name: Some("exp/del".to_owned()),
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        fs::remove_file(zone.root.join("rasters/out.tif")).unwrap();
        let mut del_req = base_req("sess_across_lg", 4);
        del_req.branch_name = Some("exp/del".to_owned());
        let cp2_del = store.capture_checkpoint(del_req).unwrap();
        assert!(!cp2_del.zone_w_manifest.contains_key("rasters/out.tif"));

        // Re-materialize main@cp2_main (small backed file on disk), then switch to exp/del@cp2_del.
        store
            .rewind(RewindRequest {
                session_id: "sess_across_lg".to_owned(),
                target_checkpoint_id: cp2_main.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: Some("main".to_owned()),
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert_eq!(zone.read_string("rasters/out.tif"), "small-main-cog");

        let to_del = store
            .rewind(RewindRequest {
                session_id: "sess_across_lg".to_owned(),
                target_checkpoint_id: cp2_del.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: Some("exp/del".to_owned()),
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert!(!zone.exists("rasters/out.tif"));
        assert!(to_del.removed_paths.contains(&"rasters/out.tif".to_owned()));
        assert!(to_del.skipped_large_paths.is_empty());
    }

    #[test]
    fn directory_to_file_restore_unlinks_leftover_atomic_tmp_files() {
        let zone = TempZoneW::new("r2_p2_dir_tmp_cleanup");
        let store = CheckpointStore::new(zone.root.clone(), SnapshotPolicy::default());

        zone.write("foo", b"regular-file-v1");
        let cp1 = store.capture_checkpoint(base_req("sess_dtmp", 1)).unwrap();

        fs::remove_file(zone.root.join("foo")).unwrap();
        zone.write("foo/bar.txt", b"nested-v2");
        zone.write("foo/sub/baz.txt", b"deep-v2");
        let _cp2 = store.capture_checkpoint(base_req("sess_dtmp", 2)).unwrap();

        // Simulate leftover atomic temp files inside the directory tree that is
        // about to transition back to a regular file.
        zone.write("foo/.eostage_tmp_orphan1.1234.1", b"tmp1");
        zone.write("foo/sub/.eostage_tmp_orphan2.1234.2", b"tmp2");

        let receipt = store
            .rewind(RewindRequest {
                session_id: "sess_dtmp".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert!(zone.root.join("foo").is_file());
        assert_eq!(zone.read_string("foo"), "regular-file-v1");
        assert!(receipt.restored_paths.contains(&"foo".to_owned()));
        assert!(receipt.removed_paths.contains(&"foo/bar.txt".to_owned()));
        assert!(receipt
            .removed_paths
            .contains(&"foo/sub/baz.txt".to_owned()));
    }

    #[test]
    fn mid_utf8_crash_tail_heals_on_load_and_capture_while_mid_file_invalid_utf8_fails_closed() {
        let zone = TempZoneW::new("r2_p2_utf8_tail");
        let store = CheckpointStore::new(zone.root.clone(), SnapshotPolicy::default());

        zone.write("scene.py", b"v1\n");
        let cp1 = store
            .capture_checkpoint(base_req("sess_utf8_tail", 1))
            .unwrap();

        // Append a truncated 2-byte prefix ([0xE4, 0xB8]) of 3-byte CJK character '中'
        // ([0xE4, 0xB8, 0xAD]) at EOF without '\n'.
        let ledger_path = store.session_ledger_path("sess_utf8_tail");
        {
            let mut fh = OpenOptions::new().append(true).open(&ledger_path).unwrap();
            let mut truncated =
                b"{\"checkpoint_id\":\"cp_trunc\",\"branch_summary\":{\"summary_text\":\"".to_vec();
            truncated.extend_from_slice(&[0xE4, 0xB8]);
            fh.write_all(&truncated).unwrap();
        }

        // load_session_nodes (via list_checkpoints) must tolerate the truncated mid-UTF-8 tail.
        let loaded = store.list_checkpoints("sess_utf8_tail").unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].checkpoint_id, cp1.checkpoint_id);

        // Next capture_checkpoint heals the truncated tail via truncate + append.
        zone.write("scene.py", b"v2\n");
        let cp2 = store
            .capture_checkpoint(base_req("sess_utf8_tail", 2))
            .unwrap();
        assert_eq!(
            cp2.parent_checkpoint_id.as_deref(),
            Some(cp1.checkpoint_id.as_str())
        );
        let healed_nodes = store.list_checkpoints("sess_utf8_tail").unwrap();
        assert_eq!(healed_nodes.len(), 2);
        assert!(fs::read_to_string(&ledger_path).is_ok());

        // Mid-file invalid UTF-8 on a non-final line must fail closed with CorruptDag.
        let raw_valid = fs::read(&ledger_path).unwrap();
        let first_nl = raw_valid.iter().position(|&b| b == b'\n').unwrap();
        let mut corrupted = Vec::new();
        corrupted.extend_from_slice(&raw_valid[..=first_nl]);
        corrupted.extend_from_slice(b"{\"bad_utf8\":\"");
        corrupted.extend_from_slice(&[0xE4, 0xB8]);
        corrupted.extend_from_slice(b"\"}\n");
        corrupted.extend_from_slice(&raw_valid[first_nl + 1..]);
        fs::write(&ledger_path, &corrupted).unwrap();

        assert!(matches!(
            store.list_checkpoints("sess_utf8_tail"),
            Err(CheckpointError::CorruptDag { .. })
        ));
    }

    #[test]
    fn advisory_lock_is_os_backed_never_evicts_live_holder_and_drop_preserves_replacement_lock() {
        let zone = TempZoneW::new("codex_p1_lock_ownership");
        let lock_path = zone.root.join("checkpoint.lock");

        // 1. Acquire OS-backed lock and verify PID + unique token are written.
        let mut guard1 =
            CheckpointAdvisoryLock::acquire_with_timeout(&lock_path, Duration::from_millis(200))
                .unwrap();
        let mut guard1_text = String::new();
        guard1.lock_file.seek(SeekFrom::Start(0)).unwrap();
        guard1.lock_file.read_to_string(&mut guard1_text).unwrap();
        let expected_pid_line = format!("pid={}", std::process::id());
        assert!(guard1_text.lines().any(|l| l == expected_pid_line));
        let token1 = guard1_text
            .lines()
            .find_map(|l| l.strip_prefix("token="))
            .unwrap()
            .to_owned();
        assert!(!token1.is_empty());

        // 2. Backdate the lock file mtime by > 30s while guard1 is still alive;
        //    a second acquisition MUST block/timeout rather than evicting guard1.
        let stale_time = SystemTime::now() - Duration::from_secs(120);
        guard1.lock_file.set_modified(stale_time).unwrap();

        let err =
            CheckpointAdvisoryLock::acquire_with_timeout(&lock_path, Duration::from_millis(80))
                .err()
                .expect("live OS-backed lock must not be evicted even when mtime > 30s");
        match err {
            CheckpointError::Io(io_err) => {
                assert_eq!(io_err.kind(), std::io::ErrorKind::TimedOut);
            }
            other => panic!("expected Io(TimedOut), got {other:?}"),
        }

        // 3. Releasing guard1 allows a new acquisition with a distinct token.
        drop(guard1);
        let mut guard2 =
            CheckpointAdvisoryLock::acquire_with_timeout(&lock_path, Duration::from_millis(200))
                .unwrap();
        let mut guard2_text = String::new();
        guard2.lock_file.seek(SeekFrom::Start(0)).unwrap();
        guard2.lock_file.read_to_string(&mut guard2_text).unwrap();
        let token2 = guard2_text
            .lines()
            .find_map(|l| l.strip_prefix("token="))
            .unwrap()
            .to_owned();
        assert_ne!(token1, token2);
        drop(guard2);

        // 4. On Unix, if an external actor replaces the lock file at `lock_path`
        //    with a different token while guard3 is held, dropping guard3 MUST NOT
        //    delete or overwrite the replacement lock file.
        #[cfg(unix)]
        {
            let guard3 = CheckpointAdvisoryLock::acquire_with_timeout(
                &lock_path,
                Duration::from_millis(200),
            )
            .unwrap();
            let replacement = "pid=999999\ntoken=external-replacement-token\n";
            fs::remove_file(&lock_path).unwrap();
            fs::write(&lock_path, replacement).unwrap();
            drop(guard3);

            assert!(lock_path.exists());
            assert_eq!(fs::read_to_string(&lock_path).unwrap(), replacement);
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_executable_permissions_preserved_across_rewind_and_chmod_changes() {
        use std::os::unix::fs::PermissionsExt;

        let zone = TempZoneW::new("codex_p2_unix_exec_mode");
        let store = CheckpointStore::new(zone.root.clone(), SnapshotPolicy::default());

        zone.write("scripts/run.sh", b"#!/bin/sh\necho v1\n");
        let script_path = zone.root.join("scripts/run.sh");
        fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755)).unwrap();

        zone.write("notes.txt", b"plain text\n");
        let notes_path = zone.root.join("notes.txt");
        fs::set_permissions(&notes_path, fs::Permissions::from_mode(0o644)).unwrap();

        let cp1 = store
            .capture_checkpoint(base_req("sess_unix_mode", 1))
            .unwrap();
        assert_eq!(cp1.zone_w_manifest["scripts/run.sh"].unix_mode, Some(0o755));
        assert_eq!(cp1.zone_w_manifest["notes.txt"].unix_mode, Some(0o644));

        // Case 1: Deleted executable script in cp2 restores with exact 0o755 on rewind to cp1.
        fs::remove_file(&script_path).unwrap();
        let _cp2 = store
            .capture_checkpoint(base_req("sess_unix_mode", 2))
            .unwrap();
        store
            .rewind(RewindRequest {
                session_id: "sess_unix_mode".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert_eq!(zone.read_string("scripts/run.sh"), "#!/bin/sh\necho v1\n");
        let restored_mode = fs::metadata(&script_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(restored_mode, 0o755);
        assert_ne!(restored_mode & 0o111, 0);

        // Case 2: Modified content + stripped executable bit (0o644) restores to 0o755 on rewind.
        zone.write("scripts/run.sh", b"#!/bin/sh\necho v2\n");
        fs::set_permissions(&script_path, fs::Permissions::from_mode(0o644)).unwrap();
        let cp3 = store
            .capture_checkpoint(base_req("sess_unix_mode", 3))
            .unwrap();
        assert_eq!(cp3.zone_w_manifest["scripts/run.sh"].unix_mode, Some(0o644));
        store
            .rewind(RewindRequest {
                session_id: "sess_unix_mode".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert_eq!(zone.read_string("scripts/run.sh"), "#!/bin/sh\necho v1\n");
        assert_eq!(
            fs::metadata(&script_path).unwrap().permissions().mode() & 0o777,
            0o755
        );

        // Case 3: Chmod-only change (identical bytes, 0o755 -> 0o644) is tracked in touched_paths
        //         and restored to 0o755 on rewind.
        fs::set_permissions(&script_path, fs::Permissions::from_mode(0o644)).unwrap();
        let cp4 = store
            .capture_checkpoint(base_req("sess_unix_mode", 4))
            .unwrap();
        assert!(cp4.touched_paths.contains(&"scripts/run.sh".to_owned()));
        store
            .rewind(RewindRequest {
                session_id: "sess_unix_mode".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::ConversationAndFiles,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert_eq!(
            fs::metadata(&script_path).unwrap().permissions().mode() & 0o777,
            0o755
        );

        // Case 4: Same-checkpoint FilesOnly restore when live content already matches preserves 0o755.
        store
            .rewind(RewindRequest {
                session_id: "sess_unix_mode".to_owned(),
                target_checkpoint_id: cp1.checkpoint_id.clone(),
                mode: RewindMode::FilesOnly,
                active_branch: None,
                new_branch_name: None,
                branch_summary_text: None,
                materialize_files: false,
            })
            .unwrap();
        assert_eq!(
            fs::metadata(&script_path).unwrap().permissions().mode() & 0o777,
            0o755
        );

        // Case 5: Legacy manifest entry without `unix_mode` deserializes cleanly, while
        //         tampered special bits (e.g., setuid 0o4755) are rejected on load.
        let legacy_json = r#"{"sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","bytes":10,"stored_in_object_store":true}"#;
        let legacy_entry: CheckpointFileEntry = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(legacy_entry.unix_mode, None);

        let ledger_path = store.session_ledger_path("sess_unix_mode");
        let raw_ledger = fs::read_to_string(&ledger_path).unwrap();
        let tampered = raw_ledger.replacen("\"unix_mode\":493", "\"unix_mode\":2541", 1);
        assert_ne!(tampered, raw_ledger);
        fs::write(&ledger_path, tampered).unwrap();
        assert!(matches!(
            store.list_checkpoints("sess_unix_mode"),
            Err(CheckpointError::CorruptDag { .. })
        ));
    }
}
