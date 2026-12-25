//! Pure-Rust content-addressed Zone W tree snapshots, touched-paths-only
//! rewind, and branch fork DAG.
//!
//! All state is stored strictly inside `<zone_w_root>/.eostage/snapshots/`:
//! - Content-addressed blobs: `.eostage/snapshots/objects/<sha256[0..2]>/<sha256>`
//! - Append-only session DAG ledger: `.eostage/snapshots/sessions/<session_id>.jsonl`
//! - Branch head registry: `.eostage/snapshots/branches/<session_id>.json`
//!
//! No external `git` binary is required, and external read-only mounts (Zone R)
//! are never inspected or modified.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::history;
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

static ATOMIC_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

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
    /// along the DAG path between the current head and the target checkpoint.
    ConversationAndFiles,
    /// Move the active branch head pointer without touching files on disk.
    ConversationOnly,
    /// Restore only `touched_paths` along the DAG path between the current head
    /// and the target checkpoint without moving the branch head pointer.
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
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    branch_summaries: BTreeMap<String, BranchSummaryEntry>,
}

/// Scrubs local paths/secrets via [`history::outbound_text`] and caps the
/// summary UTF-8-safely at [`MAX_BRANCH_SUMMARY_CHARS`] characters.
pub fn sanitize_branch_summary(raw: &str) -> String {
    let scrubbed = history::outbound_text(raw.trim());
    let trimmed = scrubbed.trim();
    if trimmed.chars().count() <= MAX_BRANCH_SUMMARY_CHARS {
        return trimmed.to_owned();
    }
    trimmed.chars().take(MAX_BRANCH_SUMMARY_CHARS).collect()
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
    /// DAG ledger, and advances the branch head pointer.
    pub fn capture_checkpoint(
        &self,
        req: CaptureCheckpointRequest,
    ) -> Result<CheckpointNode, CheckpointError> {
        validate_simple_id("session_id", &req.session_id)?;
        let branch_name = match req.branch_name.as_deref() {
            Some(raw) => {
                validate_branch_name(raw)?;
                raw.to_owned()
            }
            None => DEFAULT_BRANCH_NAME.to_owned(),
        };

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
            None => registry.branches.get(&branch_name).cloned(),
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

        let mut explicit_set: Option<BTreeSet<String>> = None;
        if let Some(raw_paths) = req.explicit_touched_paths {
            let mut validated = BTreeSet::new();
            for raw in raw_paths {
                let norm = normalize_relative_path(&raw)?;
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
            None => registry.branch_summaries.get(&branch_name).cloned(),
        };

        let lineage_head_sha256 = req
            .lineage_head_sha256
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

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
        registry.branches.insert(branch_name, checkpoint_id);
        self.save_branch_registry(&req.session_id, &registry)?;

        Ok(node)
    }

    /// Lists all checkpoints recorded for `session_id` in append order.
    pub fn list_checkpoints(
        &self,
        session_id: &str,
    ) -> Result<Vec<CheckpointNode>, CheckpointError> {
        validate_simple_id("session_id", session_id)?;
        self.load_session_nodes(session_id)
    }

    /// Lists all branch heads (`branch_name -> head_checkpoint_id`) for `session_id`.
    pub fn list_branches(
        &self,
        session_id: &str,
    ) -> Result<BTreeMap<String, String>, CheckpointError> {
        validate_simple_id("session_id", session_id)?;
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
        Ok(self
            .load_branch_registry(session_id)?
            .branch_summaries
            .remove(branch_name))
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
    /// along the DAG path between the current branch head and
    /// `req.target_checkpoint_id` (via their lowest common ancestor) are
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

        let (affected_touched_paths, unwound_nodes) = compute_affected_touched_paths(
            &req.session_id,
            &by_id,
            current_head_id.as_deref(),
            &req.target_checkpoint_id,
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
                    &affected_touched_paths,
                    &unwound_nodes,
                )?;
                registry
                    .branches
                    .insert(active_branch.clone(), req.target_checkpoint_id.clone());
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
                    &affected_touched_paths,
                    &unwound_nodes,
                )?;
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
                        &affected_touched_paths,
                        &unwound_nodes,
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

    fn snapshots_root(&self) -> PathBuf {
        self.zone_w_root
            .join(INTERNAL_EOSTAGE_DIR)
            .join("snapshots")
    }

    fn objects_dir(&self) -> PathBuf {
        self.snapshots_root().join("objects")
    }

    fn object_path(&self, sha256: &str) -> Result<PathBuf, CheckpointError> {
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(CheckpointError::CorruptObject(sha256.to_owned()));
        }
        let lower = sha256.to_ascii_lowercase();
        Ok(self.objects_dir().join(&lower[..2]).join(&lower))
    }

    fn session_ledger_path(&self, session_id: &str) -> PathBuf {
        self.snapshots_root()
            .join("sessions")
            .join(format!("{session_id}.jsonl"))
    }

    fn branch_registry_path(&self, session_id: &str) -> PathBuf {
        self.snapshots_root()
            .join("branches")
            .join(format!("{session_id}.json"))
    }

    fn is_ignored_top_dir(&self, name: &str) -> bool {
        name == INTERNAL_EOSTAGE_DIR || self.policy.ignored_top_dirs.iter().any(|d| d == name)
    }

    fn scan_and_store_zone_w(
        &self,
    ) -> Result<BTreeMap<String, CheckpointFileEntry>, CheckpointError> {
        let mut manifest = BTreeMap::new();
        if !self.zone_w_root.exists() {
            return Ok(manifest);
        }
        self.walk_zone_w_dir(
            &self.zone_w_root,
            "",
            &mut |rel_path, abs_path, bytes_len| {
                let entry = if bytes_len > self.policy.max_snapshot_file_bytes {
                    let sha256 = hash_large_file_sampled(abs_path, bytes_len)?;
                    CheckpointFileEntry {
                        sha256,
                        bytes: bytes_len,
                        stored_in_object_store: false,
                    }
                } else {
                    let data = fs::read(abs_path)?;
                    let sha256 = sha256_hex(&data);
                    self.store_object_if_absent(&sha256, &data)?;
                    CheckpointFileEntry {
                        sha256,
                        bytes: data.len() as u64,
                        stored_in_object_store: true,
                    }
                };
                manifest.insert(rel_path, entry);
                Ok(())
            },
        )?;
        Ok(manifest)
    }

    fn scan_zone_w_relative_paths(&self) -> Result<BTreeSet<String>, CheckpointError> {
        let mut paths = BTreeSet::new();
        if !self.zone_w_root.exists() {
            return Ok(paths);
        }
        self.walk_zone_w_dir(&self.zone_w_root, "", &mut |rel_path, _abs_path, _len| {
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
        F: FnMut(String, &Path, u64) -> Result<(), CheckpointError>,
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
            if rel_prefix.is_empty() && self.is_ignored_top_dir(name) {
                continue;
            }
            let rel_path = if rel_prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{rel_prefix}/{name}")
            };
            let path = entry.path();
            if file_type.is_dir() {
                self.walk_zone_w_dir(&path, &rel_path, visit_file)?;
            } else if file_type.is_file() {
                let normalized = normalize_relative_path(&rel_path)?;
                let meta = entry.metadata()?;
                visit_file(normalized, &path, meta.len())?;
            }
        }
        Ok(())
    }

    fn store_object_if_absent(&self, sha256: &str, bytes: &[u8]) -> Result<(), CheckpointError> {
        let path = self.object_path(sha256)?;
        if path.exists() {
            return Ok(());
        }
        write_file_atomic(&path, bytes)
    }

    fn read_object_verified(&self, sha256: &str) -> Result<Vec<u8>, CheckpointError> {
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
        let path = self.session_ledger_path(session_id);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let line = serde_json::to_string(node)?;
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        file.write_all(line.as_bytes())?;
        file.write_all(b"\n")?;
        file.flush()?;
        Ok(())
    }

    fn load_session_nodes(&self, session_id: &str) -> Result<Vec<CheckpointNode>, CheckpointError> {
        let path = self.session_ledger_path(session_id);
        if !path.exists() {
            return Ok(Vec::new());
        }
        let file = File::open(&path)?;
        let reader = BufReader::new(file);
        let mut nodes = Vec::new();
        for line_res in reader.lines() {
            let line = line_res?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            // Corruption-resilient parsing: skip truncated or malformed JSONL lines.
            if let Ok(node) = serde_json::from_str::<CheckpointNode>(trimmed) {
                nodes.push(node);
            }
        }
        validate_dag_invariants(session_id, &nodes)?;
        Ok(nodes)
    }

    fn load_branch_registry(&self, session_id: &str) -> Result<BranchRegistry, CheckpointError> {
        let path = self.branch_registry_path(session_id);
        if !path.exists() {
            return Ok(BranchRegistry::default());
        }
        let bytes = fs::read(&path)?;
        if bytes.is_empty() {
            return Ok(BranchRegistry::default());
        }
        let registry: BranchRegistry = serde_json::from_slice(&bytes)?;
        Ok(registry)
    }

    fn save_branch_registry(
        &self,
        session_id: &str,
        registry: &BranchRegistry,
    ) -> Result<(), CheckpointError> {
        let path = self.branch_registry_path(session_id);
        let bytes = serde_json::to_vec_pretty(registry)?;
        write_file_atomic(&path, &bytes)
    }

    fn apply_touched_paths_restore(
        &self,
        target_node: &CheckpointNode,
        affected_touched_paths: &BTreeSet<String>,
        unwound_nodes: &[&CheckpointNode],
    ) -> Result<RestoreOutcome, CheckpointError> {
        let mut restored_paths = Vec::new();
        let mut removed_paths = Vec::new();
        let mut skipped_large_paths = Vec::new();

        for rel_path in affected_touched_paths {
            let normalized = normalize_relative_path(rel_path)?;
            reject_symlinks_within_root(&self.zone_w_root, &normalized)?;
            let abs_path = self.zone_w_root.join(&normalized);

            match target_node.zone_w_manifest.get(&normalized) {
                Some(entry) if entry.stored_in_object_store => {
                    let bytes = self.read_object_verified(&entry.sha256)?;
                    write_file_atomic(&abs_path, &bytes)?;
                    restored_paths.push(normalized);
                }
                Some(_) => {
                    skipped_large_paths.push(normalized);
                }
                None => {
                    let unbacked_large = unwound_nodes.iter().any(|node| {
                        node.zone_w_manifest
                            .get(&normalized)
                            .is_some_and(|e| !e.stored_in_object_store)
                    });
                    if unbacked_large {
                        skipped_large_paths.push(normalized);
                    } else if let Ok(meta) = fs::symlink_metadata(&abs_path) {
                        if meta.file_type().is_symlink() {
                            return Err(CheckpointError::SymlinkRejected(normalized));
                        }
                        if meta.file_type().is_file() {
                            fs::remove_file(&abs_path)?;
                            clean_empty_parent_dirs(&self.zone_w_root, &abs_path);
                            removed_paths.push(normalized);
                        }
                    }
                }
            }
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
    if !raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(CheckpointError::InvalidIdentifier {
            kind,
            reason: "must contain only [A-Za-z0-9._-]",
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
        segments.push(seg);
    }
    if segments.first().copied() == Some(INTERNAL_EOSTAGE_DIR) {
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
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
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

fn compute_affected_touched_paths<'a>(
    session_id: &str,
    by_id: &HashMap<&'a str, &'a CheckpointNode>,
    current_head_id: Option<&str>,
    target_id: &str,
) -> Result<(BTreeSet<String>, Vec<&'a CheckpointNode>), CheckpointError> {
    let target_chain = ancestor_ids(session_id, by_id, target_id)?;
    let mut affected = BTreeSet::new();
    let mut unwound = Vec::new();

    let Some(head_id) = current_head_id else {
        for cid in &target_chain {
            if let Some(node) = by_id.get(cid) {
                affected.extend(node.touched_paths.iter().cloned());
            }
        }
        return Ok((affected, unwound));
    };

    if head_id == target_id {
        return Ok((affected, unwound));
    }

    let head_chain = ancestor_ids(session_id, by_id, head_id)?;
    let head_ancestors: HashSet<&str> = head_chain.iter().copied().collect();
    let lca = target_chain
        .iter()
        .copied()
        .find(|cid| head_ancestors.contains(cid));

    for cid in &head_chain {
        if Some(*cid) == lca {
            break;
        }
        if let Some(node) = by_id.get(cid).copied() {
            affected.extend(node.touched_paths.iter().cloned());
            unwound.push(node);
        }
    }

    for cid in &target_chain {
        if Some(*cid) == lca {
            break;
        }
        if let Some(node) = by_id.get(cid).copied() {
            affected.extend(node.touched_paths.iter().cloned());
        }
    }

    Ok((affected, unwound))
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

fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), CheckpointError> {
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
    let seq = ATOMIC_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));

    let write_res = (|| -> std::io::Result<()> {
        let mut tmp = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        tmp.write_all(bytes)?;
        tmp.sync_all()?;
        Ok(())
    })();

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
}
