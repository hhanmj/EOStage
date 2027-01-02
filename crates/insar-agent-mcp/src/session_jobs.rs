//! Session-scoped async job lifecycle and opaque result handle registry.
//!
//! Enforces strict per-session isolation (`SessionId`), monotonic job state
//! transitions (`queued -> running -> succeeded | failed | cancelled | timed_out`),
//! opaque handle minting (`job_<32hex>`, `res_<32hex>`), deterministic session
//! close tombstoning (`expired_result_handle`), `*_result` handle chaining,
//! single-pass SHA-256 + confinement re-verification on `read_result`, and
//! bounded quotas with TTL eviction.

use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::File;
use std::hash::{BuildHasher, Hasher};
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use insar_agent_model::privacy;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::output_confinement::{
    open_confined_file_readonly, verify_confined_existing_file, verify_session_output_root,
    ConfinedOutputTarget, RootDirIdentity,
};
use crate::recoverable_error::{McpErrorCode, StructuredMcpError};

/// Default upper bound on expired handle tombstones retained for deterministic
/// `expired_result_handle` errors after session shutdown or TTL expiry.
pub const DEFAULT_MAX_EXPIRED_TOMBSTONES: usize = 1024;

/// Default maximum bytes returned in a single `read_result` chunk (128 KiB).
pub const DEFAULT_MAX_READ_BYTES: usize = 131_072;

/// Default maximum file size streamed for SHA-256 verification (256 MiB).
pub const DEFAULT_MAX_FILE_DIGEST_BYTES: u64 = 256 * 1024 * 1024;

/// Maximum textual file size (1 MiB) permitted for full-document boundary
/// scrubbing prior to `(offset_bytes, max_bytes)` pagination. Textual files
/// larger than this bound fail closed rather than slicing unscrubbed raw bytes.
pub const MAX_TEXT_SCRUB_FILE_BYTES: u64 = 1024 * 1024;

static ID_SEQUENCE: AtomicU64 = AtomicU64::new(1);

/// Opaque session identifier scoping all jobs and result handles.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SessionId(String);

impl SessionId {
    /// Generates a fresh 128-bit unpredictable session identifier (`ses_<32hex>`).
    pub fn generate() -> Self {
        Self(format!("ses_{}", generate_hex_128()))
    }

    /// Validates an existing opaque session identifier.
    pub fn new(raw: impl Into<String>) -> Result<Self, StructuredMcpError> {
        let value = raw.into();
        if value.is_empty()
            || value.len() > 128
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
        {
            return Err(StructuredMcpError::invalid_param_type(
                "session_id",
                "non-empty ASCII session identifier (1..=128 chars)",
            ));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Lifecycle state of a session-scoped async job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
}

impl JobStatus {
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::Cancelled | Self::TimedOut
        )
    }
}

/// Action supported by the `job` meta-tool.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobAction {
    #[default]
    Status,
    Result,
    Cancel,
}

/// Encoding used for `ReadResultResponse::content`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultContentEncoding {
    Json,
    Utf8,
    Base64,
}

/// Terminal job output metadata carrying a session-scoped `result_id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobResultPayload {
    pub result_id: String,
    /// Relative confined display path (never an absolute host filesystem path).
    pub path: String,
    pub media_type: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub session_scoped: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<Value>,
}

/// Snapshot returned by `job(job_id, action)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobSnapshot {
    pub ok: bool,
    pub job_id: String,
    pub tool_id: String,
    pub status: JobStatus,
    pub progress_pct: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<JobResultPayload>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<StructuredMcpError>,
}

/// Strict handle-only `read_result` request (`additionalProperties: false`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadResultRequest {
    pub result_id: String,
    #[serde(default)]
    pub offset_bytes: u64,
    #[serde(default)]
    pub max_bytes: Option<usize>,
}

/// Bounded response returned by `read_result`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReadResultResponse {
    pub ok: bool,
    pub result_id: String,
    pub media_type: String,
    pub encoding: ResultContentEncoding,
    pub total_bytes: u64,
    pub offset_bytes: u64,
    pub bytes_returned: usize,
    pub truncated: bool,
    pub sha256: String,
    pub content: Value,
    pub metadata: JobResultPayload,
}

/// Verified handle resolved for `*_result` chaining between sequential tools.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedResultHandle {
    pub result_id: String,
    pub relative_path: String,
    pub confined_path: Option<PathBuf>,
    pub inline_value: Option<Value>,
    pub media_type: String,
    pub size_bytes: u64,
    pub sha256: String,
}

/// Quota and lifetime bounds for [`SessionJobRegistry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionJobConfig {
    pub max_jobs_per_session: usize,
    pub max_total_jobs: usize,
    pub max_handles_per_session: usize,
    pub max_total_handles: usize,
    pub max_expired_tombstones: usize,
    pub job_ttl: Duration,
    pub handle_ttl: Duration,
    pub max_read_bytes: usize,
    pub max_file_digest_bytes: u64,
}

impl Default for SessionJobConfig {
    fn default() -> Self {
        Self {
            max_jobs_per_session: 64,
            max_total_jobs: 512,
            max_handles_per_session: 128,
            max_total_handles: 1024,
            max_expired_tombstones: DEFAULT_MAX_EXPIRED_TOMBSTONES,
            job_ttl: Duration::from_secs(1800),
            handle_ttl: Duration::from_secs(1800),
            max_read_bytes: DEFAULT_MAX_READ_BYTES,
            max_file_digest_bytes: DEFAULT_MAX_FILE_DIGEST_BYTES,
        }
    }
}

#[derive(Debug, Clone)]
enum ResultBacking {
    File {
        canonical_root: PathBuf,
        root_identity: RootDirIdentity,
        relative_name: String,
    },
    Inline {
        bytes: Vec<u8>,
        value: Value,
    },
}

#[derive(Debug, Clone)]
struct ResultHandleRecord {
    owner_session: SessionId,
    payload: JobResultPayload,
    backing: ResultBacking,
    created_at: Instant,
}

#[derive(Debug, Clone)]
struct ExpiredTombstone {
    result_id: String,
    #[allow(dead_code)]
    closed_at: Instant,
}

#[derive(Debug, Clone)]
struct JobRecord {
    job_id: String,
    owner_session: SessionId,
    tool_id: String,
    status: JobStatus,
    progress_pct: u8,
    result: Option<JobResultPayload>,
    error: Option<StructuredMcpError>,
    cancel: CancellationToken,
    idempotency_key: Option<String>,
    updated_at: Instant,
}

impl JobRecord {
    fn to_snapshot(&self) -> JobSnapshot {
        JobSnapshot {
            ok: true,
            job_id: self.job_id.clone(),
            tool_id: self.tool_id.clone(),
            status: self.status,
            progress_pct: self.progress_pct,
            result: self.result.clone(),
            error: self.error.clone(),
        }
    }
}

#[derive(Debug, Clone)]
struct IdempotencyEntry {
    job_id: String,
    params_sha256: Option<String>,
}

#[derive(Debug, Default)]
struct RegistryState {
    jobs: HashMap<String, JobRecord>,
    idempotency: HashMap<(SessionId, String, String), IdempotencyEntry>,
    handles: HashMap<String, ResultHandleRecord>,
    expired_tombstones: VecDeque<ExpiredTombstone>,
    expired_index: HashMap<String, Instant>,
    reserved_outputs: HashSet<(PathBuf, String)>,
}

/// RAII reservation preventing concurrent sync/async tool executions from
/// racing on the same confined `(canonical_root, relative_name)` target.
#[derive(Debug)]
pub struct OutputReservation {
    registry: Arc<SessionJobRegistry>,
    canonical_root: PathBuf,
    relative_name: String,
}

impl Drop for OutputReservation {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.registry.state.lock() {
            guard
                .reserved_outputs
                .remove(&(self.canonical_root.clone(), self.relative_name.clone()));
        }
    }
}

/// Result of [`SessionJobRegistry::create_job`], indicating whether a brand-new
/// job was created or an existing idempotent job was returned.
#[derive(Debug, Clone)]
pub struct CreatedJob {
    pub job_id: String,
    pub cancel: CancellationToken,
    pub created: bool,
    pub snapshot: JobSnapshot,
}

/// Thread-safe session-scoped async job & result handle registry.
#[derive(Debug)]
pub struct SessionJobRegistry {
    config: SessionJobConfig,
    state: Mutex<RegistryState>,
}

impl Default for SessionJobRegistry {
    fn default() -> Self {
        Self::new(SessionJobConfig::default())
    }
}

impl SessionJobRegistry {
    pub fn new(config: SessionJobConfig) -> Self {
        Self {
            config,
            state: Mutex::new(RegistryState::default()),
        }
    }

    pub fn config(&self) -> SessionJobConfig {
        self.config
    }

    /// Pre-checks whether `session_id` has capacity to mint another result
    /// handle, running TTL eviction first so expired handles never block work.
    pub fn check_handle_quota(&self, session_id: &SessionId) -> Result<(), StructuredMcpError> {
        let now = Instant::now();
        let mut guard = self.lock_state()?;
        evict_expired_locked(&mut guard, self.config, now);
        enforce_handle_quotas(&guard, session_id, self.config)
    }

    /// Acquires an exclusive in-memory reservation for a confined output target
    /// while a sync/async tool executes, returning `OutputFileExists` immediately
    /// to concurrent writers targeting the same filename.
    pub fn reserve_output(
        self: &Arc<Self>,
        target: &ConfinedOutputTarget,
    ) -> Result<OutputReservation, StructuredMcpError> {
        let mut guard = self.lock_state()?;
        let key = (
            target.canonical_root().to_path_buf(),
            target.relative_name().to_owned(),
        );
        if !guard.reserved_outputs.insert(key.clone()) {
            return Err(StructuredMcpError::output_file_exists(
                target.relative_name(),
            ));
        }
        Ok(OutputReservation {
            registry: Arc::clone(self),
            canonical_root: key.0,
            relative_name: key.1,
        })
    }

    /// Looks up an existing job by `(session_id, tool_id, idempotency_key)` and
    /// verifies that `params_sha256` matches the original invocation.
    pub fn lookup_idempotent_job(
        &self,
        session_id: &SessionId,
        tool_id: &str,
        idempotency_key: &str,
        params_sha256: &str,
    ) -> Result<Option<JobSnapshot>, StructuredMcpError> {
        if idempotency_key.is_empty() {
            return Ok(None);
        }
        let now = Instant::now();
        let mut guard = self.lock_state()?;
        evict_expired_locked(&mut guard, self.config, now);

        let lookup = (
            session_id.clone(),
            tool_id.to_owned(),
            idempotency_key.to_owned(),
        );
        let Some(entry) = guard.idempotency.get(&lookup).cloned() else {
            return Ok(None);
        };
        let Some(existing) = guard.jobs.get(&entry.job_id) else {
            guard.idempotency.remove(&lookup);
            return Ok(None);
        };
        if let Some(stored_digest) = entry.params_sha256.as_deref() {
            if stored_digest != params_sha256 {
                return Err(StructuredMcpError::invalid_param_range(
                    "idempotency_key",
                    "idempotency_key was already used with different params",
                ));
            }
        }
        Ok(Some(existing.to_snapshot()))
    }

    /// Creates a new `Queued` job (or returns the existing `job_id` with
    /// `created = false` if an active/retained job in the same session matches
    /// `(tool_id, idempotency_key)`).
    pub fn create_job(
        &self,
        session_id: &SessionId,
        tool_id: &str,
        idempotency_key: Option<&str>,
    ) -> Result<CreatedJob, StructuredMcpError> {
        self.create_job_with_params_digest(session_id, tool_id, idempotency_key, None)
    }

    /// Creates a new `Queued` job with optional canonical `params_sha256`
    /// verification on idempotent replays.
    ///
    /// Enforces `max_jobs_per_session` and `max_total_jobs` strictly on active
    /// (non-terminal) jobs while evicting oldest terminal job records to keep
    /// retained memory strictly bounded.
    pub fn create_job_with_params_digest(
        &self,
        session_id: &SessionId,
        tool_id: &str,
        idempotency_key: Option<&str>,
        params_sha256: Option<&str>,
    ) -> Result<CreatedJob, StructuredMcpError> {
        let now = Instant::now();
        let mut guard = self.lock_state()?;
        evict_expired_locked(&mut guard, self.config, now);

        if let Some(key) = idempotency_key.filter(|k| !k.is_empty()) {
            let lookup = (session_id.clone(), tool_id.to_owned(), key.to_owned());
            if let Some(entry) = guard.idempotency.get(&lookup).cloned() {
                if let Some(existing) = guard.jobs.get(&entry.job_id) {
                    if let (Some(stored), Some(incoming)) =
                        (entry.params_sha256.as_deref(), params_sha256)
                    {
                        if stored != incoming {
                            return Err(StructuredMcpError::invalid_param_range(
                                "idempotency_key",
                                "idempotency_key was already used with different params",
                            ));
                        }
                    }
                    return Ok(CreatedJob {
                        job_id: existing.job_id.clone(),
                        cancel: existing.cancel.clone(),
                        created: false,
                        snapshot: existing.to_snapshot(),
                    });
                }
                guard.idempotency.remove(&lookup);
            }
        }

        let active_total = guard
            .jobs
            .values()
            .filter(|j| !j.status.is_terminal())
            .count();
        if active_total >= self.config.max_total_jobs {
            return Err(StructuredMcpError::quota_exceeded(format!(
                "Global active job limit ({}) reached.",
                self.config.max_total_jobs
            )));
        }
        let active_session = guard
            .jobs
            .values()
            .filter(|j| &j.owner_session == session_id && !j.status.is_terminal())
            .count();
        if active_session >= self.config.max_jobs_per_session {
            return Err(StructuredMcpError::quota_exceeded(format!(
                "Per-session active job limit ({}) reached.",
                self.config.max_jobs_per_session
            )));
        }

        // Keep total retained job records bounded by evicting oldest terminal jobs.
        while guard.jobs.len() >= self.config.max_total_jobs {
            if !evict_oldest_terminal_job(&mut guard, None) {
                break;
            }
        }
        while guard
            .jobs
            .values()
            .filter(|j| &j.owner_session == session_id)
            .count()
            >= self.config.max_jobs_per_session
        {
            if !evict_oldest_terminal_job(&mut guard, Some(session_id)) {
                break;
            }
        }

        let job_id = format!("job_{}", generate_hex_128());
        let cancel = CancellationToken::new();
        let record = JobRecord {
            job_id: job_id.clone(),
            owner_session: session_id.clone(),
            tool_id: tool_id.to_owned(),
            status: JobStatus::Queued,
            progress_pct: 0,
            result: None,
            error: None,
            cancel: cancel.clone(),
            idempotency_key: idempotency_key.filter(|k| !k.is_empty()).map(str::to_owned),
            updated_at: now,
        };
        let snapshot = record.to_snapshot();
        if let Some(key) = record.idempotency_key.clone() {
            guard.idempotency.insert(
                (session_id.clone(), tool_id.to_owned(), key),
                IdempotencyEntry {
                    job_id: job_id.clone(),
                    params_sha256: params_sha256.map(str::to_owned),
                },
            );
        }
        guard.jobs.insert(job_id.clone(), record);
        Ok(CreatedJob {
            job_id,
            cancel,
            created: true,
            snapshot,
        })
    }

    /// Transitions a `Queued` (or `Running`) job to `Running` with bounded progress.
    pub fn mark_running(
        &self,
        session_id: &SessionId,
        job_id: &str,
        progress_pct: u8,
    ) -> Result<JobSnapshot, StructuredMcpError> {
        let mut guard = self.lock_state()?;
        let job = lookup_owned_job_mut(&mut guard, session_id, job_id)?;
        if !job.status.is_terminal() {
            job.status = JobStatus::Running;
            job.progress_pct = progress_pct.min(99);
            job.updated_at = Instant::now();
        }
        Ok(job.to_snapshot())
    }

    /// Registers a verified confined file output as a session-scoped `result_id`.
    pub fn register_file_result(
        &self,
        session_id: &SessionId,
        target: &ConfinedOutputTarget,
        media_type: impl Into<String>,
        summary: Option<Value>,
    ) -> Result<JobResultPayload, StructuredMcpError> {
        let scrubbed_summary = scrub_optional_summary(summary)?;
        let canonical_root = verify_session_output_root(target.canonical_root())?;
        let root_identity = target.root_identity();
        let file = open_confined_file_readonly(
            &canonical_root,
            target.relative_name(),
            Some(root_identity),
        )?;
        let (size_bytes, sha256) = stream_hash_file(file, self.config.max_file_digest_bytes)?;

        let result_id = format!("res_{}", generate_hex_128());
        let display_path = format!("outputs/{}", target.relative_name());
        let payload = JobResultPayload {
            result_id: result_id.clone(),
            path: display_path,
            media_type: media_type.into(),
            size_bytes,
            sha256,
            session_scoped: true,
            summary: scrubbed_summary,
        };

        let now = Instant::now();
        let mut guard = self.lock_state()?;
        evict_expired_locked(&mut guard, self.config, now);
        enforce_handle_quotas(&guard, session_id, self.config)?;

        guard.handles.insert(
            result_id,
            ResultHandleRecord {
                owner_session: session_id.clone(),
                payload: payload.clone(),
                backing: ResultBacking::File {
                    canonical_root,
                    root_identity,
                    relative_name: target.relative_name().to_owned(),
                },
                created_at: now,
            },
        );
        Ok(payload)
    }

    /// Registers an in-memory JSON value as a session-scoped `result_id`.
    pub fn register_value_result(
        &self,
        session_id: &SessionId,
        label: &str,
        media_type: impl Into<String>,
        value: Value,
        summary: Option<Value>,
    ) -> Result<JobResultPayload, StructuredMcpError> {
        let scrubbed_summary = scrub_optional_summary(summary)?;
        let scrubbed = crate::scrub_boundary_value_untruncated(&value)?;
        let bytes = serde_json::to_vec(&scrubbed).map_err(|_| {
            StructuredMcpError::internal_execution_error("Failed to serialize result value.")
        })?;
        let size_bytes = u64::try_from(bytes.len()).map_err(|_| {
            StructuredMcpError::internal_execution_error("Result payload size overflow.")
        })?;
        if size_bytes > self.config.max_file_digest_bytes {
            return Err(StructuredMcpError::quota_exceeded(
                "Result payload exceeds maximum handle byte limit.",
            ));
        }
        let sha256 = sha256_hex(&bytes);
        let result_id = format!("res_{}", generate_hex_128());
        let safe_label = sanitize_display_label(label);
        let payload = JobResultPayload {
            result_id: result_id.clone(),
            path: format!("memory/{safe_label}"),
            media_type: media_type.into(),
            size_bytes,
            sha256,
            session_scoped: true,
            summary: scrubbed_summary,
        };

        let now = Instant::now();
        let mut guard = self.lock_state()?;
        evict_expired_locked(&mut guard, self.config, now);
        enforce_handle_quotas(&guard, session_id, self.config)?;

        guard.handles.insert(
            result_id,
            ResultHandleRecord {
                owner_session: session_id.clone(),
                payload: payload.clone(),
                backing: ResultBacking::Inline {
                    bytes,
                    value: scrubbed,
                },
                created_at: now,
            },
        );
        Ok(payload)
    }

    /// Completes a job with a verified confined file result, minting a `result_id`.
    pub fn complete_job_with_file(
        &self,
        session_id: &SessionId,
        job_id: &str,
        target: &ConfinedOutputTarget,
        media_type: impl Into<String>,
        summary: Option<Value>,
    ) -> Result<JobSnapshot, StructuredMcpError> {
        // Verify job ownership and non-terminal state before minting a handle.
        {
            let guard = self.lock_state()?;
            let job = lookup_owned_job(&guard, session_id, job_id)?;
            if job.status.is_terminal() {
                return Ok(job.to_snapshot());
            }
        }
        let payload = self.register_file_result(session_id, target, media_type, summary)?;
        let mut guard = self.lock_state()?;
        let minted_id = payload.result_id.clone();
        let job = match lookup_owned_job_mut(&mut guard, session_id, job_id) {
            Ok(job) => job,
            Err(err) => {
                // Session closed or job evicted concurrently; drop orphan handle.
                guard.handles.remove(&minted_id);
                return Err(err);
            }
        };
        if job.status.is_terminal() {
            let snap = job.to_snapshot();
            guard.handles.remove(&minted_id);
            return Ok(snap);
        }
        job.status = JobStatus::Succeeded;
        job.progress_pct = 100;
        job.result = Some(payload);
        job.error = None;
        job.updated_at = Instant::now();
        Ok(job.to_snapshot())
    }

    /// Completes a job with an in-memory JSON value result, minting a `result_id`.
    pub fn complete_job_with_value(
        &self,
        session_id: &SessionId,
        job_id: &str,
        label: &str,
        media_type: impl Into<String>,
        value: Value,
        summary: Option<Value>,
    ) -> Result<JobSnapshot, StructuredMcpError> {
        {
            let guard = self.lock_state()?;
            let job = lookup_owned_job(&guard, session_id, job_id)?;
            if job.status.is_terminal() {
                return Ok(job.to_snapshot());
            }
        }
        let payload = self.register_value_result(session_id, label, media_type, value, summary)?;
        let mut guard = self.lock_state()?;
        let minted_id = payload.result_id.clone();
        let job = match lookup_owned_job_mut(&mut guard, session_id, job_id) {
            Ok(job) => job,
            Err(err) => {
                guard.handles.remove(&minted_id);
                return Err(err);
            }
        };
        if job.status.is_terminal() {
            let snap = job.to_snapshot();
            guard.handles.remove(&minted_id);
            return Ok(snap);
        }
        job.status = JobStatus::Succeeded;
        job.progress_pct = 100;
        job.result = Some(payload);
        job.error = None;
        job.updated_at = Instant::now();
        Ok(job.to_snapshot())
    }

    /// Transitions a non-terminal job to `Failed`, `Cancelled`, or `TimedOut`.
    pub fn fail_job(
        &self,
        session_id: &SessionId,
        job_id: &str,
        error: StructuredMcpError,
    ) -> Result<JobSnapshot, StructuredMcpError> {
        let mut guard = self.lock_state()?;
        let job = lookup_owned_job_mut(&mut guard, session_id, job_id)?;
        if !job.status.is_terminal() {
            job.status = match error.code {
                McpErrorCode::JobTimeout => JobStatus::TimedOut,
                McpErrorCode::JobCancelled => JobStatus::Cancelled,
                _ => JobStatus::Failed,
            };
            job.error = Some(error);
            job.updated_at = Instant::now();
        }
        Ok(job.to_snapshot())
    }

    /// Queries or cancels a session-owned job (`action: status | result | cancel`).
    pub fn query_job(
        &self,
        session_id: &SessionId,
        job_id: &str,
        action: JobAction,
    ) -> Result<JobSnapshot, StructuredMcpError> {
        if !is_valid_job_id(job_id) {
            return Err(StructuredMcpError::job_not_found(job_id));
        }
        let now = Instant::now();
        let mut guard = self.lock_state()?;
        evict_expired_locked(&mut guard, self.config, now);

        let job = lookup_owned_job_mut(&mut guard, session_id, job_id)?;
        if action == JobAction::Cancel && !job.status.is_terminal() {
            job.cancel.cancel();
            job.status = JobStatus::Cancelled;
            job.error = Some(StructuredMcpError::job_cancelled(job_id));
            job.updated_at = now;
        }
        Ok(job.to_snapshot())
    }

    /// Reads bounded, integrity-verified content strictly by session-scoped `result_id`.
    ///
    /// Never accepts filesystem paths. Re-verifies non-symlink ancestry,
    /// directory confinement, and recorded SHA-256 digest in a single streaming
    /// pass before returning bounded, boundary-scrubbed content.
    pub fn read_result(
        &self,
        session_id: &SessionId,
        request: &ReadResultRequest,
    ) -> Result<ReadResultResponse, StructuredMcpError> {
        let max_bytes = match request.max_bytes {
            None => self.config.max_read_bytes,
            Some(0) => {
                return Err(StructuredMcpError::invalid_param_range(
                    "max_bytes",
                    "must be at least 1",
                ));
            }
            Some(n) if n > self.config.max_read_bytes => {
                return Err(StructuredMcpError::invalid_param_range(
                    "max_bytes",
                    &format!("must not exceed {} bytes", self.config.max_read_bytes),
                ));
            }
            Some(n) => n,
        };

        let record = self.lookup_handle_for_session(session_id, &request.result_id, "result_id")?;
        let (is_json, is_text) = classify_media_type(&record.payload.media_type);

        let (encoding, content, total_bytes, bytes_returned, truncated, actual_sha256) =
            match &record.backing {
                ResultBacking::File {
                    canonical_root,
                    root_identity,
                    relative_name,
                } => {
                    let file = open_confined_file_readonly(
                        canonical_root,
                        relative_name,
                        Some(*root_identity),
                    )
                    .map_err(|err| map_post_registration_file_error(err, "result_id"))?;

                    if is_text {
                        // Scrub and boundary-validate the FULL textual file BEFORE
                        // applying `(offset_bytes, max_bytes)` pagination so callers
                        // cannot skip past a sensitive marker (`token=`, `password=`,
                        // `Bearer `, URL query, or path prefix) to read raw secrets.
                        let text_limit =
                            MAX_TEXT_SCRUB_FILE_BYTES.min(self.config.max_file_digest_bytes);
                        let (full_bytes, actual_sha256) = read_full_text_and_verify_sha256(
                            file,
                            text_limit,
                            &record.payload.sha256,
                        )
                        .map_err(|err| map_post_registration_file_error(err, "result_id"))?;

                        let (encoding, content, total_bytes, bytes_returned, truncated) =
                            scrub_and_paginate_text_bytes(
                                is_json,
                                &full_bytes,
                                request.offset_bytes,
                                max_bytes,
                            )?;
                        (
                            encoding,
                            content,
                            total_bytes,
                            bytes_returned,
                            truncated,
                            actual_sha256,
                        )
                    } else {
                        let (slice, total_bytes, actual_sha256) =
                            read_binary_slice_and_verify_sha256(
                                file,
                                request.offset_bytes,
                                max_bytes,
                                self.config.max_file_digest_bytes,
                                &record.payload.sha256,
                            )
                            .map_err(|err| map_post_registration_file_error(err, "result_id"))?;
                        let bytes_returned = slice.len();
                        let end_pos = request
                            .offset_bytes
                            .saturating_add(u64::try_from(bytes_returned).unwrap_or(u64::MAX));
                        let truncated = end_pos < total_bytes;
                        (
                            ResultContentEncoding::Base64,
                            Value::String(encode_base64(&slice)),
                            total_bytes,
                            bytes_returned,
                            truncated,
                            actual_sha256,
                        )
                    }
                }
                ResultBacking::Inline { bytes, value } => {
                    let actual_sha256 = sha256_hex(bytes);
                    if actual_sha256 != record.payload.sha256 {
                        return Err(StructuredMcpError::digest_mismatch(
                            "In-memory result handle digest mismatch.",
                        )
                        .with_field("result_id"));
                    }
                    let total_bytes = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
                    if is_json && request.offset_bytes == 0 && bytes.len() <= max_bytes {
                        let scrubbed = crate::scrub_boundary_value_untruncated(value)?;
                        (
                            ResultContentEncoding::Json,
                            scrubbed,
                            total_bytes,
                            bytes.len(),
                            false,
                            actual_sha256,
                        )
                    } else if is_text {
                        let text = String::from_utf8_lossy(bytes);
                        let (slice_str, total, returned, truncated) =
                            slice_utf8_at_char_boundaries(&text, request.offset_bytes, max_bytes)?;
                        (
                            ResultContentEncoding::Utf8,
                            Value::String(slice_str.to_owned()),
                            total,
                            returned,
                            truncated,
                            actual_sha256,
                        )
                    } else {
                        let start = usize::try_from(request.offset_bytes)
                            .unwrap_or(bytes.len())
                            .min(bytes.len());
                        let end = start.saturating_add(max_bytes).min(bytes.len());
                        let slice = &bytes[start..end];
                        let truncated = end < bytes.len();
                        (
                            ResultContentEncoding::Base64,
                            Value::String(encode_base64(slice)),
                            total_bytes,
                            slice.len(),
                            truncated,
                            actual_sha256,
                        )
                    }
                }
            };

        Ok(ReadResultResponse {
            ok: true,
            result_id: record.payload.result_id.clone(),
            media_type: record.payload.media_type.clone(),
            encoding,
            total_bytes,
            offset_bytes: request.offset_bytes,
            bytes_returned,
            truncated,
            sha256: actual_sha256,
            content,
            metadata: record.payload,
        })
    }

    /// Resolves all `*_result` (and explicitly listed) handle parameters in `params`
    /// for sequential tool chaining, re-verifying ownership, confinement, and SHA-256.
    pub fn resolve_result_handles(
        &self,
        session_id: &SessionId,
        params: &Value,
        explicit_handle_params: &[String],
    ) -> Result<BTreeMap<String, ResolvedResultHandle>, StructuredMcpError> {
        self.resolve_result_handles_with_policy(session_id, params, explicit_handle_params, true)
    }

    /// Resolves handle parameters with an explicit `match_result_suffix` policy
    /// (`true` for native catalog tools, `false` for legacy flat MCP tools where
    /// only explicitly annotated handle parameters are resolved). `Value::Null`
    /// optional parameters are skipped cleanly.
    pub fn resolve_result_handles_with_policy(
        &self,
        session_id: &SessionId,
        params: &Value,
        explicit_handle_params: &[String],
        match_result_suffix: bool,
    ) -> Result<BTreeMap<String, ResolvedResultHandle>, StructuredMcpError> {
        let Some(obj) = params.as_object() else {
            return Ok(BTreeMap::new());
        };

        let mut resolved = BTreeMap::new();
        for (key, value) in obj {
            let is_handle_param = (match_result_suffix && key.ends_with("_result"))
                || explicit_handle_params.iter().any(|name| name == key);
            if !is_handle_param || value.is_null() {
                continue;
            }
            let Some(result_id) = value.as_str() else {
                return Err(StructuredMcpError::invalid_param_type(
                    key,
                    "session-scoped result_id string (res_<32hex>)",
                ));
            };
            let handle = self.resolve_single_handle(session_id, result_id, key)?;
            resolved.insert(key.clone(), handle);
        }
        Ok(resolved)
    }

    /// Resolves and verifies one `result_id` owned by `session_id`.
    pub fn resolve_single_handle(
        &self,
        session_id: &SessionId,
        result_id: &str,
        field: &str,
    ) -> Result<ResolvedResultHandle, StructuredMcpError> {
        let record = self.lookup_handle_for_session(session_id, result_id, field)?;
        match &record.backing {
            ResultBacking::File {
                canonical_root,
                root_identity,
                relative_name,
            } => {
                let file = open_confined_file_readonly(
                    canonical_root,
                    relative_name,
                    Some(*root_identity),
                )
                .map_err(|err| map_post_registration_file_error(err, field))?;
                let (_size, actual_sha256) =
                    stream_hash_file(file, self.config.max_file_digest_bytes)
                        .map_err(|err| map_post_registration_file_error(err, field))?;
                if actual_sha256 != record.payload.sha256 {
                    return Err(StructuredMcpError::digest_mismatch(
                        "Chained result file content changed after creation.",
                    )
                    .with_field(field));
                }
                let canonical_file = verify_confined_existing_file(canonical_root, relative_name)
                    .map_err(|err| map_post_registration_file_error(err, field))?;
                Ok(ResolvedResultHandle {
                    result_id: record.payload.result_id,
                    relative_path: record.payload.path,
                    confined_path: Some(canonical_file),
                    inline_value: None,
                    media_type: record.payload.media_type,
                    size_bytes: record.payload.size_bytes,
                    sha256: record.payload.sha256,
                })
            }
            ResultBacking::Inline { bytes, value } => {
                let actual_sha256 = sha256_hex(bytes);
                if actual_sha256 != record.payload.sha256 {
                    return Err(StructuredMcpError::digest_mismatch(
                        "Chained in-memory result digest mismatch.",
                    )
                    .with_field(field));
                }
                Ok(ResolvedResultHandle {
                    result_id: record.payload.result_id,
                    relative_path: record.payload.path,
                    confined_path: None,
                    inline_value: Some(value.clone()),
                    media_type: record.payload.media_type,
                    size_bytes: record.payload.size_bytes,
                    sha256: record.payload.sha256,
                })
            }
        }
    }

    /// Atomically closes `session_id`: cancels in-flight jobs, removes session jobs,
    /// and tombstones all active result handles so subsequent lookups return
    /// `expired_result_handle` (`recoverable: true`).
    pub fn close_session(&self, session_id: &SessionId) -> Result<usize, StructuredMcpError> {
        let now = Instant::now();
        let mut guard = self.lock_state()?;

        let mut cancelled_jobs = 0usize;
        let session_job_ids: Vec<String> = guard
            .jobs
            .iter()
            .filter(|(_, job)| &job.owner_session == session_id)
            .map(|(id, _)| id.clone())
            .collect();
        for job_id in session_job_ids {
            if let Some(job) = guard.jobs.remove(&job_id) {
                if !job.status.is_terminal() {
                    job.cancel.cancel();
                    cancelled_jobs += 1;
                }
            }
        }
        guard.idempotency.retain(|(sid, _, _), _| sid != session_id);

        let session_handle_ids: Vec<String> = guard
            .handles
            .iter()
            .filter(|(_, rec)| &rec.owner_session == session_id)
            .map(|(id, _)| id.clone())
            .collect();
        for handle_id in session_handle_ids {
            guard.handles.remove(&handle_id);
            record_tombstone(
                &mut guard,
                self.config.max_expired_tombstones,
                handle_id,
                now,
            );
        }

        Ok(cancelled_jobs)
    }

    /// Runs TTL eviction immediately using the current monotonic clock.
    pub fn evict_expired(&self) -> Result<(), StructuredMcpError> {
        self.evict_expired_at(Instant::now())
    }

    /// Runs TTL eviction against an explicit timestamp (useful for deterministic testing).
    pub fn evict_expired_at(&self, now: Instant) -> Result<(), StructuredMcpError> {
        let mut guard = self.lock_state()?;
        evict_expired_locked(&mut guard, self.config, now);
        Ok(())
    }

    fn lookup_handle_for_session(
        &self,
        session_id: &SessionId,
        result_id: &str,
        field: &str,
    ) -> Result<ResultHandleRecord, StructuredMcpError> {
        if !is_valid_result_id(result_id) {
            return Err(StructuredMcpError::unknown_result_handle(field));
        }

        let now = Instant::now();
        let mut guard = self.lock_state()?;
        evict_expired_locked(&mut guard, self.config, now);

        if let Some(record) = guard.handles.get(result_id) {
            if &record.owner_session == session_id {
                return Ok(record.clone());
            }
            // Never leak existence of another active session's handle.
            return Err(StructuredMcpError::unknown_result_handle(field));
        }

        if guard.expired_index.contains_key(result_id) {
            return Err(StructuredMcpError::expired_result_handle(result_id).with_field(field));
        }

        Err(StructuredMcpError::unknown_result_handle(field))
    }

    fn lock_state(&self) -> Result<std::sync::MutexGuard<'_, RegistryState>, StructuredMcpError> {
        self.state.lock().map_err(|_| {
            StructuredMcpError::internal_execution_error("Session job registry lock poisoned.")
        })
    }
}

/// Validates raw JSON arguments for the `read_result` meta-tool, strictly
/// enforcing `additionalProperties: false` (rejecting raw `path` fields).
pub fn parse_read_result_request(raw: &Value) -> Result<ReadResultRequest, StructuredMcpError> {
    let Some(obj) = raw.as_object() else {
        return Err(StructuredMcpError::invalid_param_type(
            "arguments",
            "JSON object",
        ));
    };

    const ALLOWED_READ_RESULT_FIELDS: &[&str] = &["max_bytes", "offset_bytes", "result_id"];
    for key in obj.keys() {
        if !ALLOWED_READ_RESULT_FIELDS.contains(&key.as_str()) {
            let allowed: Vec<String> = ALLOWED_READ_RESULT_FIELDS
                .iter()
                .map(|s| (*s).to_owned())
                .collect();
            return Err(StructuredMcpError::unknown_param_with_allowed(
                key, &allowed,
            ));
        }
    }

    let result_id = match obj.get("result_id") {
        None | Some(Value::Null) => {
            return Err(StructuredMcpError::missing_required_param("result_id"));
        }
        Some(Value::String(s)) => s.clone(),
        Some(_) => {
            return Err(StructuredMcpError::invalid_param_type(
                "result_id",
                "string",
            ));
        }
    };

    let offset_bytes = match obj.get("offset_bytes") {
        None | Some(Value::Null) => 0,
        Some(v) => v.as_u64().ok_or_else(|| {
            StructuredMcpError::invalid_param_type("offset_bytes", "non-negative integer")
        })?,
    };

    let max_bytes = match obj.get("max_bytes") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let n = v.as_u64().ok_or_else(|| {
                StructuredMcpError::invalid_param_type("max_bytes", "positive integer")
            })?;
            let converted = usize::try_from(n).map_err(|_| {
                StructuredMcpError::invalid_param_range("max_bytes", "value exceeds platform limit")
            })?;
            Some(converted)
        }
    };

    Ok(ReadResultRequest {
        result_id,
        offset_bytes,
        max_bytes,
    })
}

/// Returns `true` iff `id` matches `^job_[0-9a-f]{32}$`.
pub fn is_valid_job_id(id: &str) -> bool {
    id.strip_prefix("job_")
        .is_some_and(|hex| hex.len() == 32 && hex.bytes().all(is_lower_hex))
}

/// Returns `true` iff `id` matches `^res_[0-9a-f]{32}$`.
pub fn is_valid_result_id(id: &str) -> bool {
    id.strip_prefix("res_")
        .is_some_and(|hex| hex.len() == 32 && hex.bytes().all(is_lower_hex))
}

fn is_lower_hex(b: u8) -> bool {
    matches!(b, b'0'..=b'9' | b'a'..=b'f')
}

fn lookup_owned_job<'a>(
    state: &'a RegistryState,
    session_id: &SessionId,
    job_id: &str,
) -> Result<&'a JobRecord, StructuredMcpError> {
    match state.jobs.get(job_id) {
        Some(job) if &job.owner_session == session_id => Ok(job),
        _ => Err(StructuredMcpError::job_not_found(job_id)),
    }
}

fn lookup_owned_job_mut<'a>(
    state: &'a mut RegistryState,
    session_id: &SessionId,
    job_id: &str,
) -> Result<&'a mut JobRecord, StructuredMcpError> {
    match state.jobs.get_mut(job_id) {
        Some(job) if &job.owner_session == session_id => Ok(job),
        _ => Err(StructuredMcpError::job_not_found(job_id)),
    }
}

fn enforce_handle_quotas(
    state: &RegistryState,
    session_id: &SessionId,
    config: SessionJobConfig,
) -> Result<(), StructuredMcpError> {
    if state.handles.len() >= config.max_total_handles {
        return Err(StructuredMcpError::quota_exceeded(format!(
            "Global active result handle limit ({}) reached.",
            config.max_total_handles
        )));
    }
    let session_handles = state
        .handles
        .values()
        .filter(|h| &h.owner_session == session_id)
        .count();
    if session_handles >= config.max_handles_per_session {
        return Err(StructuredMcpError::quota_exceeded(format!(
            "Per-session active result handle limit ({}) reached.",
            config.max_handles_per_session
        )));
    }
    Ok(())
}

fn record_tombstone(
    state: &mut RegistryState,
    max_tombstones: usize,
    result_id: String,
    closed_at: Instant,
) {
    if max_tombstones == 0 {
        return;
    }
    if state.expired_index.contains_key(&result_id) {
        return;
    }
    while state.expired_tombstones.len() >= max_tombstones {
        if let Some(evicted) = state.expired_tombstones.pop_front() {
            state.expired_index.remove(&evicted.result_id);
        }
    }
    state.expired_index.insert(result_id.clone(), closed_at);
    state.expired_tombstones.push_back(ExpiredTombstone {
        result_id,
        closed_at,
    });
}

fn evict_expired_locked(state: &mut RegistryState, config: SessionJobConfig, now: Instant) {
    let expired_handle_ids: Vec<String> = state
        .handles
        .iter()
        .filter(|(_, rec)| now.saturating_duration_since(rec.created_at) >= config.handle_ttl)
        .map(|(id, _)| id.clone())
        .collect();
    for id in expired_handle_ids {
        state.handles.remove(&id);
        record_tombstone(state, config.max_expired_tombstones, id, now);
    }

    let expired_job_ids: Vec<String> = state
        .jobs
        .iter()
        .filter(|(_, job)| now.saturating_duration_since(job.updated_at) >= config.job_ttl)
        .map(|(id, _)| id.clone())
        .collect();
    for id in expired_job_ids {
        if let Some(job) = state.jobs.remove(&id) {
            if !job.status.is_terminal() {
                job.cancel.cancel();
            }
            if let Some(key) = job.idempotency_key {
                state
                    .idempotency
                    .remove(&(job.owner_session, job.tool_id, key));
            }
        }
    }
}

fn scrub_optional_summary(summary: Option<Value>) -> Result<Option<Value>, StructuredMcpError> {
    match summary {
        None => Ok(None),
        Some(value) => crate::scrub_boundary_result_value(&value).map(Some),
    }
}

fn stream_hash_file(
    mut file: File,
    max_file_bytes: u64,
) -> Result<(u64, String), StructuredMcpError> {
    let mut hasher = Sha256Hasher::new();
    let mut buf = [0u8; 32_768];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf).map_err(|_| {
            StructuredMcpError::internal_execution_error("Failed reading confined result file.")
        })?;
        if n == 0 {
            break;
        }
        let chunk_len = u64::try_from(n).unwrap_or(u64::MAX);
        total = total.checked_add(chunk_len).ok_or_else(|| {
            StructuredMcpError::quota_exceeded("Result file size counter overflow.")
        })?;
        if total > max_file_bytes {
            return Err(StructuredMcpError::quota_exceeded(format!(
                "Result file exceeds maximum verifiable size ({max_file_bytes} bytes)."
            )));
        }
        hasher.update(&buf[..n]);
    }
    Ok((total, hasher.finalize_hex()))
}

fn read_full_text_and_verify_sha256(
    mut file: File,
    max_text_bytes: u64,
    expected_sha256: &str,
) -> Result<(Vec<u8>, String), StructuredMcpError> {
    let mut hasher = Sha256Hasher::new();
    let mut buf = [0u8; 32_768];
    let mut full = Vec::new();
    let mut total = 0u64;

    loop {
        let n = file.read(&mut buf).map_err(|_| {
            StructuredMcpError::internal_execution_error("Failed reading confined result file.")
        })?;
        if n == 0 {
            break;
        }
        let chunk_len = u64::try_from(n).unwrap_or(u64::MAX);
        total = total.checked_add(chunk_len).ok_or_else(|| {
            StructuredMcpError::quota_exceeded("Result file size counter overflow.")
        })?;
        if total > max_text_bytes {
            return Err(StructuredMcpError::quota_exceeded(format!(
                "Textual result file exceeds maximum safe full-scrub size ({max_text_bytes} bytes)."
            )));
        }
        hasher.update(&buf[..n]);
        full.extend_from_slice(&buf[..n]);
    }

    let actual_sha256 = hasher.finalize_hex();
    if actual_sha256 != expected_sha256 {
        return Err(StructuredMcpError::digest_mismatch(
            "Confined result file digest no longer matches recorded SHA-256.",
        ));
    }

    Ok((full, actual_sha256))
}

fn read_binary_slice_and_verify_sha256(
    mut file: File,
    offset_bytes: u64,
    max_bytes: usize,
    max_file_bytes: u64,
    expected_sha256: &str,
) -> Result<(Vec<u8>, u64, String), StructuredMcpError> {
    let mut hasher = Sha256Hasher::new();
    let mut buf = [0u8; 32_768];
    let mut slice = Vec::with_capacity(max_bytes.min(32_768));
    let slice_end = offset_bytes.saturating_add(u64::try_from(max_bytes).unwrap_or(u64::MAX));
    let mut total = 0u64;

    loop {
        let n = file.read(&mut buf).map_err(|_| {
            StructuredMcpError::internal_execution_error("Failed reading confined result file.")
        })?;
        if n == 0 {
            break;
        }
        let chunk_len = u64::try_from(n).unwrap_or(u64::MAX);
        let chunk_start = total;
        let chunk_end = total.checked_add(chunk_len).ok_or_else(|| {
            StructuredMcpError::quota_exceeded("Result file size counter overflow.")
        })?;
        if chunk_end > max_file_bytes {
            return Err(StructuredMcpError::quota_exceeded(format!(
                "Result file exceeds maximum verifiable size ({max_file_bytes} bytes)."
            )));
        }

        hasher.update(&buf[..n]);

        if chunk_end > offset_bytes && chunk_start < slice_end {
            let take_start = usize::try_from(offset_bytes.saturating_sub(chunk_start)).unwrap_or(n);
            let take_end =
                usize::try_from(slice_end.min(chunk_end).saturating_sub(chunk_start)).unwrap_or(n);
            if take_start < take_end && take_end <= n {
                slice.extend_from_slice(&buf[take_start..take_end]);
            }
        }

        total = chunk_end;
    }

    let actual_sha256 = hasher.finalize_hex();
    if actual_sha256 != expected_sha256 {
        return Err(StructuredMcpError::digest_mismatch(
            "Confined result file digest no longer matches recorded SHA-256.",
        ));
    }

    Ok((slice, total, actual_sha256))
}

fn evict_oldest_terminal_job(
    state: &mut RegistryState,
    session_filter: Option<&SessionId>,
) -> bool {
    let oldest = state
        .jobs
        .iter()
        .filter(|(_, job)| {
            job.status.is_terminal() && session_filter.is_none_or(|sid| &job.owner_session == sid)
        })
        .min_by_key(|(_, job)| job.updated_at)
        .map(|(id, _)| id.clone());
    let Some(evict_id) = oldest else {
        return false;
    };
    if let Some(job) = state.jobs.remove(&evict_id) {
        if let Some(key) = job.idempotency_key {
            state
                .idempotency
                .remove(&(job.owner_session, job.tool_id, key));
        }
        return true;
    }
    false
}

fn map_post_registration_file_error(err: StructuredMcpError, field: &str) -> StructuredMcpError {
    if err.code == McpErrorCode::OutputPathConfined {
        return StructuredMcpError::new(McpErrorCode::FileOutsideAllowlist, err.message)
            .with_field(field);
    }
    err.with_field(field)
}

fn classify_media_type(media_type: &str) -> (bool, bool) {
    let essence = media_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let is_json = essence == "application/json" || essence.ends_with("+json");
    let is_text = essence.starts_with("text/")
        || is_json
        || essence.ends_with("+xml")
        || matches!(
            essence.as_str(),
            "application/xml"
                | "application/yaml"
                | "application/x-yaml"
                | "application/x-ndjson"
                | "application/ndjson"
                | "application/csv"
                | "image/svg+xml"
        );
    (is_json, is_text)
}

/// Scrubs an entire textual document without tripping `privacy::scrub_text`'s
/// 131,072-char single-call cap, then enforces boundary safety over the whole
/// sanitized output BEFORE any pagination slicing occurs.
fn scrub_full_text_document(full_text: &str) -> Result<String, StructuredMcpError> {
    const PRIVACY_SINGLE_CALL_MAX_CHARS: usize = 131_072;
    const LINE_BATCH_TARGET_CHARS: usize = 65_536;

    let scrubbed = if full_text.chars().count() <= PRIVACY_SINGLE_CALL_MAX_CHARS {
        privacy::scrub_text(full_text)
    } else {
        let mut out = String::with_capacity(full_text.len());
        let mut batch = String::new();
        let mut batch_chars = 0usize;
        for line in full_text.split_inclusive('\n') {
            let line_chars = line.chars().count();
            if line_chars > PRIVACY_SINGLE_CALL_MAX_CHARS {
                return Err(StructuredMcpError::quota_exceeded(
                    "Textual result line exceeds maximum safe single-line scrub length.",
                ));
            }
            if batch_chars > 0 && batch_chars + line_chars > LINE_BATCH_TARGET_CHARS {
                out.push_str(&privacy::scrub_text(&batch));
                batch.clear();
                batch_chars = 0;
            }
            batch.push_str(line);
            batch_chars += line_chars;
        }
        if !batch.is_empty() {
            out.push_str(&privacy::scrub_text(&batch));
        }
        out
    };

    if !crate::is_safe_boundary_value(&Value::String(scrubbed.clone()), false, false, true) {
        return Err(StructuredMcpError::permission_denied(
            "MCP result payload contains unsafe boundary content that cannot be redacted.",
        ));
    }
    Ok(scrubbed)
}

fn slice_utf8_at_char_boundaries(
    text: &str,
    offset_bytes: u64,
    max_bytes: usize,
) -> Result<(&str, u64, usize, bool), StructuredMcpError> {
    let bytes = text.as_bytes();
    let total_bytes = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let mut start = usize::try_from(offset_bytes)
        .unwrap_or(bytes.len())
        .min(bytes.len());
    while start < bytes.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    let mut end = start.saturating_add(max_bytes).min(bytes.len());
    while end > start && !text.is_char_boundary(end) {
        end -= 1;
    }
    if end == start && start < bytes.len() {
        return Err(StructuredMcpError::invalid_param_range(
            "max_bytes",
            "max_bytes is smaller than the next UTF-8 character",
        ));
    }
    let slice_str = &text[start..end];
    let bytes_returned = slice_str.len();
    let truncated = end < bytes.len();
    Ok((slice_str, total_bytes, bytes_returned, truncated))
}

fn scrub_and_paginate_text_bytes(
    is_json: bool,
    full_bytes: &[u8],
    offset_bytes: u64,
    max_bytes: usize,
) -> Result<(ResultContentEncoding, Value, u64, usize, bool), StructuredMcpError> {
    if is_json {
        if let Ok(parsed) = serde_json::from_slice::<Value>(full_bytes) {
            let scrubbed_val = crate::scrub_boundary_value_untruncated(&parsed)?;
            let serialized = serde_json::to_string(&scrubbed_val).map_err(|_| {
                StructuredMcpError::internal_execution_error(
                    "Failed to serialize scrubbed JSON result.",
                )
            })?;
            let total_bytes = u64::try_from(serialized.len()).unwrap_or(u64::MAX);
            if offset_bytes == 0 && serialized.len() <= max_bytes {
                return Ok((
                    ResultContentEncoding::Json,
                    scrubbed_val,
                    total_bytes,
                    serialized.len(),
                    false,
                ));
            }
            let (slice_str, total, returned, truncated) =
                slice_utf8_at_char_boundaries(&serialized, offset_bytes, max_bytes)?;
            return Ok((
                ResultContentEncoding::Utf8,
                Value::String(slice_str.to_owned()),
                total,
                returned,
                truncated,
            ));
        }
    }

    let full_text = String::from_utf8_lossy(full_bytes);
    let scrubbed_full = scrub_full_text_document(&full_text)?;
    let (slice_str, total, returned, truncated) =
        slice_utf8_at_char_boundaries(&scrubbed_full, offset_bytes, max_bytes)?;
    Ok((
        ResultContentEncoding::Utf8,
        Value::String(slice_str.to_owned()),
        total,
        returned,
        truncated,
    ))
}

fn sanitize_display_label(label: &str) -> String {
    let cleaned: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "result.json".to_owned()
    } else {
        cleaned
    }
}

/// Generates 128 bits of unpredictable lowercase hex using OS entropy mixed
/// through SHA-256 (zero external crates, zero `unsafe`).
fn generate_hex_128() -> String {
    let mut hasher = Sha256Hasher::new();
    hasher.update(b"eostage.mcp.id.v1\0");

    #[cfg(unix)]
    if let Ok(mut urandom) = File::open("/dev/urandom") {
        let mut os_bytes = [0u8; 32];
        if urandom.read_exact(&mut os_bytes).is_ok() {
            hasher.update(&os_bytes);
        }
    }

    // Mix four fresh std RandomState seeds (backed by OS CSPRNG on Windows & Unix).
    for salt in 0u64..4 {
        let state = RandomState::new();
        let mut h = state.build_hasher();
        h.write_u64(salt);
        hasher.update(&h.finish().to_be_bytes());
    }

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    hasher.update(&nanos.to_be_bytes());
    hasher.update(&std::process::id().to_be_bytes());
    let seq = ID_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    hasher.update(&seq.to_be_bytes());

    let digest = hasher.finalize();
    bytes_to_lower_hex(&digest[..16])
}

/// Computes the lowercase hex SHA-256 digest of `data` (pure Rust FIPS 180-4).
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256Hasher::new();
    hasher.update(data);
    hasher.finalize_hex()
}

/// Pure-Rust streaming FIPS 180-4 SHA-256 hasher (zero external dependencies).
#[derive(Debug, Clone)]
pub(crate) struct Sha256Hasher {
    state: [u32; 8],
    buffer: [u8; 64],
    buf_len: usize,
    total_bits: u64,
}

const SHA256_H0: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

impl Sha256Hasher {
    pub(crate) fn new() -> Self {
        Self {
            state: SHA256_H0,
            buffer: [0u8; 64],
            buf_len: 0,
            total_bits: 0,
        }
    }

    pub(crate) fn update(&mut self, mut input: &[u8]) {
        let bits = (input.len() as u64).wrapping_mul(8);
        self.total_bits = self.total_bits.wrapping_add(bits);

        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(input.len());
            self.buffer[self.buf_len..self.buf_len + take].copy_from_slice(&input[..take]);
            self.buf_len += take;
            input = &input[take..];
            if self.buf_len == 64 {
                let block = self.buffer;
                compress_sha256_block(&mut self.state, &block);
                self.buf_len = 0;
            }
        }

        while input.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&input[..64]);
            compress_sha256_block(&mut self.state, &block);
            input = &input[64..];
        }

        if !input.is_empty() {
            self.buffer[..input.len()].copy_from_slice(input);
            self.buf_len = input.len();
        }
    }

    pub(crate) fn finalize(mut self) -> [u8; 32] {
        self.buffer[self.buf_len] = 0x80;
        self.buf_len += 1;

        if self.buf_len > 56 {
            for b in &mut self.buffer[self.buf_len..64] {
                *b = 0;
            }
            let block = self.buffer;
            compress_sha256_block(&mut self.state, &block);
            self.buf_len = 0;
        }

        for b in &mut self.buffer[self.buf_len..56] {
            *b = 0;
        }
        self.buffer[56..64].copy_from_slice(&self.total_bits.to_be_bytes());
        let block = self.buffer;
        compress_sha256_block(&mut self.state, &block);

        let mut out = [0u8; 32];
        for (idx, word) in self.state.iter().enumerate() {
            out[idx * 4..idx * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    pub(crate) fn finalize_hex(self) -> String {
        let digest = self.finalize();
        bytes_to_lower_hex(&digest)
    }
}

fn compress_sha256_block(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for i in 0..16 {
        w[i] = u32::from_be_bytes([
            block[i * 4],
            block[i * 4 + 1],
            block[i * 4 + 2],
            block[i * 4 + 3],
        ]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;

    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }

    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

fn bytes_to_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
        i += 3;
    }
    match input.len() - i {
        1 => {
            let n = (input[i] as u32) << 16;
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

/// Helper to build a JSON object summarizing resolved handles for tests or adapters.
pub fn summarize_resolved_handles(handles: &BTreeMap<String, ResolvedResultHandle>) -> Value {
    let mut map = Map::new();
    for (param, handle) in handles {
        map.insert(
            param.clone(),
            serde_json::json!({
                "result_id": handle.result_id,
                "path": handle.relative_path,
                "media_type": handle.media_type,
                "size_bytes": handle.size_bytes,
                "sha256": handle.sha256,
            }),
        );
    }
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output_confinement::create_confined_output_file;
    use serde_json::json;
    use std::fs;
    use std::io::Write;
    use std::path::Path;

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "eostage_mcp_jobs_{label}_{}_{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("create temp test dir");
            let canonical = fs::canonicalize(&dir).expect("canonicalize temp test dir");
            Self { path: canonical }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn sha256_matches_nist_fips_180_4_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        let million_a = vec![b'a'; 1_000_000];
        assert_eq!(
            sha256_hex(&million_a),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn read_result_rejects_paths_and_foreign_sessions() {
        let root = TempDirGuard::new("t4");
        let registry = SessionJobRegistry::default();
        let session_a = SessionId::generate();
        let session_b = SessionId::generate();

        // Raw `path` property must be rejected by strict schema parsing and serde.
        let path_err = parse_read_result_request(&json!({
            "path": "/etc/passwd"
        }))
        .expect_err("raw path key must be rejected");
        assert_eq!(path_err.code, McpErrorCode::UnknownParam);
        assert_eq!(path_err.field.as_deref(), Some("path"));

        assert!(serde_json::from_value::<ReadResultRequest>(json!({
            "result_id": "res_00000000000000000000000000000000",
            "path": "/etc/passwd"
        }))
        .is_err());

        // Raw path passed inside `result_id` must also be rejected.
        let raw_id_err = registry
            .read_result(
                &session_a,
                &ReadResultRequest {
                    result_id: "/etc/passwd".into(),
                    offset_bytes: 0,
                    max_bytes: Some(1024),
                },
            )
            .expect_err("raw path in result_id must be rejected");
        assert_eq!(raw_id_err.code, McpErrorCode::UnknownResultHandle);

        // Create a real confined file result owned by session A.
        let mut created = create_confined_output_file(root.path(), "coh.json", &[".json"])
            .expect("create confined output");
        created
            .file_mut()
            .write_all(br#"{"coherence_mean":0.78,"bands":1}"#)
            .expect("write result");
        let target = created.target().clone();
        drop(created);

        let payload = registry
            .register_file_result(&session_a, &target, "application/json", None)
            .expect("register file result");
        assert!(is_valid_result_id(&payload.result_id));
        assert!(payload.session_scoped);
        assert_eq!(payload.path, "outputs/coh.json");

        // Owner session reads successfully.
        let ok = registry
            .read_result(
                &session_a,
                &ReadResultRequest {
                    result_id: payload.result_id.clone(),
                    offset_bytes: 0,
                    max_bytes: Some(1024),
                },
            )
            .expect("owner session reads result");
        assert!(ok.ok);
        assert_eq!(ok.encoding, ResultContentEncoding::Json);
        assert_eq!(ok.content["coherence_mean"], json!(0.78));

        // Foreign session B must receive UnknownResultHandle (no cross-session leak).
        let foreign_err = registry
            .read_result(
                &session_b,
                &ReadResultRequest {
                    result_id: payload.result_id.clone(),
                    offset_bytes: 0,
                    max_bytes: Some(1024),
                },
            )
            .expect_err("foreign session must not read session A handle");
        assert_eq!(foreign_err.code, McpErrorCode::UnknownResultHandle);

        // Tampering with the on-disk file must fail closed with DigestMismatch (non-recoverable).
        fs::write(
            target.target_path(),
            br#"{"coherence_mean":0.99,"tampered":true}"#,
        )
        .expect("tamper file");
        let tamper_err = registry
            .read_result(
                &session_a,
                &ReadResultRequest {
                    result_id: payload.result_id,
                    offset_bytes: 0,
                    max_bytes: Some(1024),
                },
            )
            .expect_err("tampered file must fail SHA-256 verification");
        assert_eq!(tamper_err.code, McpErrorCode::DigestMismatch);
        assert!(!tamper_err.recoverable);
    }

    #[test]
    fn closed_session_returns_expired_result_handle() {
        let root = TempDirGuard::new("t5");
        let registry = SessionJobRegistry::default();
        let session_a = SessionId::generate();

        let created_job = registry
            .create_job(&session_a, "insar.coherence_filter", Some("step-1"))
            .expect("create job");
        assert!(created_job.created);
        assert!(is_valid_job_id(&created_job.job_id));
        assert!(!created_job.cancel.is_cancelled());
        let job_id = created_job.job_id;

        let mut created = create_confined_output_file(root.path(), "step1.tif", &[".tif"])
            .expect("create output");
        created
            .file_mut()
            .write_all(b"\x49\x49\x2a\x00dummy-tiff")
            .expect("write tiff bytes");
        let target = created.target().clone();
        drop(created);

        let snap = registry
            .complete_job_with_file(&session_a, &job_id, &target, "image/tiff", None)
            .expect("complete job");
        assert_eq!(snap.status, JobStatus::Succeeded);
        let result_id = snap
            .result
            .as_ref()
            .expect("result payload")
            .result_id
            .clone();

        // Also create an in-flight job to confirm close_session cancels it.
        let running_job = registry
            .create_job(&session_a, "insar.unwrap", None)
            .expect("create running job");
        let cancelled = registry.close_session(&session_a).expect("close session");
        assert_eq!(cancelled, 1);
        assert!(running_job.cancel.is_cancelled());

        // Subsequent read_result returns ExpiredResultHandle (recoverable: true).
        let read_err = registry
            .read_result(
                &session_a,
                &ReadResultRequest {
                    result_id: result_id.clone(),
                    offset_bytes: 0,
                    max_bytes: Some(256),
                },
            )
            .expect_err("closed session handle must expire");
        assert_eq!(read_err.code, McpErrorCode::ExpiredResultHandle);
        assert!(read_err.recoverable);

        // Chaining via *_result after session close also returns ExpiredResultHandle.
        let chain_err = registry
            .resolve_result_handles(&session_a, &json!({"input_result": result_id}), &[])
            .expect_err("chaining expired handle must fail");
        assert_eq!(chain_err.code, McpErrorCode::ExpiredResultHandle);
        assert!(chain_err.recoverable);
    }

    #[test]
    fn enforces_quotas_ttl_eviction_and_chaining() {
        let config = SessionJobConfig {
            max_jobs_per_session: 2,
            max_total_jobs: 3,
            max_handles_per_session: 2,
            max_total_handles: 3,
            max_expired_tombstones: 4,
            job_ttl: Duration::from_secs(10),
            handle_ttl: Duration::from_secs(10),
            ..SessionJobConfig::default()
        };
        let registry = SessionJobRegistry::new(config);
        let session = SessionId::generate();

        let j1 = registry
            .create_job(&session, "tool.a", Some("idem-1"))
            .expect("job 1");
        assert!(j1.created);
        // Idempotent repeat returns the exact same job_id without consuming quota.
        let j1_dup = registry
            .create_job(&session, "tool.a", Some("idem-1"))
            .expect("idempotent repeat");
        assert!(!j1_dup.created);
        assert_eq!(j1.job_id, j1_dup.job_id);

        let j2 = registry
            .create_job(&session, "tool.b", None)
            .expect("job 2");
        let quota_err = registry
            .create_job(&session, "tool.c", None)
            .expect_err("third job must exceed per-session quota");
        assert_eq!(quota_err.code, McpErrorCode::QuotaExceeded);
        assert!(!quota_err.recoverable);

        // Cancel j2 and verify status.
        let cancelled = registry
            .query_job(&session, &j2.job_id, JobAction::Cancel)
            .expect("cancel j2");
        assert_eq!(cancelled.status, JobStatus::Cancelled);

        // Register inline handle and resolve via *_result chaining.
        let res1 = registry
            .register_value_result(
                &session,
                "scene_stats.json",
                "application/json",
                json!({"scenes": 4}),
                None,
            )
            .expect("handle 1");
        let resolved = registry
            .resolve_result_handles(&session, &json!({"input_result": res1.result_id}), &[])
            .expect("resolve chained handle");
        assert_eq!(resolved["input_result"].result_id, res1.result_id);
        assert_eq!(
            resolved["input_result"].inline_value,
            Some(json!({"scenes": 4}))
        );

        // Advance time past TTL -> handle moves to tombstones and returns ExpiredResultHandle.
        registry
            .evict_expired_at(Instant::now() + Duration::from_secs(30))
            .expect("evict expired");
        let ttl_err = registry
            .read_result(
                &session,
                &ReadResultRequest {
                    result_id: res1.result_id,
                    offset_bytes: 0,
                    max_bytes: None,
                },
            )
            .expect_err("TTL-evicted handle must expire");
        assert_eq!(ttl_err.code, McpErrorCode::ExpiredResultHandle);
    }

    #[test]
    fn binary_file_read_result_supports_offset_and_base64() {
        let root = TempDirGuard::new("binary");
        let registry = SessionJobRegistry::default();
        let session = SessionId::generate();

        let mut created = create_confined_output_file(root.path(), "dem.tif", &[".tif"])
            .expect("create binary file");
        let raw_bytes: Vec<u8> = (0u8..=255).collect();
        created.file_mut().write_all(&raw_bytes).expect("write");
        let target = created.target().clone();
        drop(created);

        let payload = registry
            .register_file_result(&session, &target, "image/tiff", None)
            .expect("register binary");

        let chunk = registry
            .read_result(
                &session,
                &ReadResultRequest {
                    result_id: payload.result_id,
                    offset_bytes: 10,
                    max_bytes: Some(16),
                },
            )
            .expect("read binary slice");
        assert_eq!(chunk.encoding, ResultContentEncoding::Base64);
        assert_eq!(chunk.total_bytes, 256);
        assert_eq!(chunk.offset_bytes, 10);
        assert_eq!(chunk.bytes_returned, 16);
        assert!(chunk.truncated);
        assert_eq!(
            chunk.content,
            Value::String(encode_base64(&raw_bytes[10..26]))
        );
    }

    #[test]
    fn p1_1_read_result_scrubs_mime_params_utf8_splits_and_preserves_over_16kib() {
        let root = TempDirGuard::new("p1_1");
        let registry = SessionJobRegistry::default();
        let session = SessionId::generate();

        // 1. MIME with `; charset=utf-8` + multi-byte UTF-8 split across chunk boundary
        //    must NEVER fall back to unscrubbed Base64, must scrub secrets, and must
        //    align `bytes_returned` so sequential pagination loses zero bytes.
        let mut created = create_confined_output_file(root.path(), "note.txt", &[".txt"])
            .expect("create text output");
        // 4 ASCII bytes + 3-byte UTF-8 char ('中') + safe ASCII text + another 3-byte char.
        let text_payload = "abcd中efghij文kl";
        created
            .file_mut()
            .write_all(text_payload.as_bytes())
            .expect("write utf8 text");
        let target = created.target().clone();
        drop(created);

        let handle = registry
            .register_file_result(&session, &target, "text/plain; charset=utf-8", None)
            .expect("register text/plain; charset=utf-8");

        // Request 5 bytes: lands inside the 3-byte '中' (bytes 4..7).
        let chunk1 = registry
            .read_result(
                &session,
                &ReadResultRequest {
                    result_id: handle.result_id.clone(),
                    offset_bytes: 0,
                    max_bytes: Some(5),
                },
            )
            .expect("chunk1 aligned cleanly");
        assert_eq!(chunk1.encoding, ResultContentEncoding::Utf8);
        assert_eq!(chunk1.content, json!("abcd"));
        assert_eq!(chunk1.bytes_returned, 4);
        assert!(chunk1.truncated);

        // Next page starts at offset = 4 and reads the full multi-byte '中' cleanly.
        let chunk2 = registry
            .read_result(
                &session,
                &ReadResultRequest {
                    result_id: handle.result_id.clone(),
                    offset_bytes: chunk1.bytes_returned as u64,
                    max_bytes: Some(64),
                },
            )
            .expect("chunk2 reads remainder");
        assert_eq!(chunk2.encoding, ResultContentEncoding::Utf8);
        assert_eq!(chunk2.content, json!("中efghij文kl"));
        assert!(!chunk2.truncated);

        // 2. Textual `application/json; charset=utf-8` file with >16 KiB (~40 KiB)
        //    must NOT be silently truncated to 16 KiB.
        let big_str = "s".repeat(40_960);
        let big_json = json!({ "payload": big_str, "count": 40_960 });
        let mut created_big = create_confined_output_file(root.path(), "big.json", &[".json"])
            .expect("create big json");
        created_big
            .file_mut()
            .write_all(big_json.to_string().as_bytes())
            .expect("write big json");
        let big_target = created_big.target().clone();
        drop(created_big);

        let big_handle = registry
            .register_file_result(
                &session,
                &big_target,
                "application/json; charset=utf-8",
                None,
            )
            .expect("register big json");

        let read_big = registry
            .read_result(
                &session,
                &ReadResultRequest {
                    result_id: big_handle.result_id,
                    offset_bytes: 0,
                    max_bytes: Some(131_072),
                },
            )
            .expect("read 40 KiB JSON without silent truncation");
        assert_eq!(read_big.encoding, ResultContentEncoding::Json);
        assert!(!read_big.truncated);
        assert_eq!(read_big.content["count"], json!(40_960));
        assert_eq!(
            read_big.content["payload"].as_str().map(str::len),
            Some(40_960)
        );

        // 3. Inline value >16 KiB (~32 KiB) must also be preserved untruncated in `read_result`.
        let inline_big = json!({ "data": "z".repeat(32_768) });
        let inline_handle = registry
            .register_value_result(
                &session,
                "inline_big.json",
                "application/json",
                inline_big,
                None,
            )
            .expect("register 32 KiB inline value");
        let read_inline = registry
            .read_result(
                &session,
                &ReadResultRequest {
                    result_id: inline_handle.result_id,
                    offset_bytes: 0,
                    max_bytes: Some(131_072),
                },
            )
            .expect("read 32 KiB inline value");
        assert_eq!(read_inline.encoding, ResultContentEncoding::Json);
        assert!(!read_inline.truncated);
        assert_eq!(
            read_inline.content["data"].as_str().map(str::len),
            Some(32_768)
        );

        // 4. Textual XML/YAML with secret split near UTF-8 boundary must scrub, never leak Base64.
        let mut created_xml = create_confined_output_file(root.path(), "meta.xml", &[".xml"])
            .expect("create xml output");
        created_xml
            .file_mut()
            .write_all("<a>Bearer fakeSecretToken999中</a>".as_bytes())
            .expect("write xml");
        let xml_target = created_xml.target().clone();
        drop(created_xml);

        let xml_handle = registry
            .register_file_result(
                &session,
                &xml_target,
                "application/xml; charset=utf-8",
                None,
            )
            .expect("register xml");
        let xml_err = registry
            .read_result(
                &session,
                &ReadResultRequest {
                    result_id: xml_handle.result_id,
                    offset_bytes: 0,
                    max_bytes: Some(28),
                },
            )
            .expect_err("xml with Bearer token split near UTF-8 boundary must fail closed");
        assert_eq!(xml_err.code, McpErrorCode::PermissionDenied);
        assert!(!xml_err.recoverable);
        assert!(!xml_err
            .to_json_value()
            .to_string()
            .contains("fakeSecretToken999"));

        // 5. Textual XML with a scrubbable URL query credential split near UTF-8 boundary
        //    is scrubbed cleanly and returned as UTF-8 (never Base64).
        let mut created_xml2 = create_confined_output_file(root.path(), "meta2.xml", &[".xml"])
            .expect("create xml2 output");
        created_xml2
            .file_mut()
            .write_all("<a> https://example.invalid/f?token=fake-secret 中</a>".as_bytes())
            .expect("write xml2");
        let xml2_target = created_xml2.target().clone();
        drop(created_xml2);

        let xml2_handle = registry
            .register_file_result(
                &session,
                &xml2_target,
                "application/xml; charset=utf-8",
                None,
            )
            .expect("register xml2");
        let xml2_read = registry
            .read_result(
                &session,
                &ReadResultRequest {
                    result_id: xml2_handle.result_id,
                    offset_bytes: 0,
                    max_bytes: Some(48),
                },
            )
            .expect("xml2 scrubbed cleanly");
        assert_eq!(xml2_read.encoding, ResultContentEncoding::Utf8);
        assert!(!xml2_read.content.to_string().contains("fake-secret"));
    }

    #[test]
    fn p1_2_post_creation_symlink_swap_is_non_recoverable() {
        let root = TempDirGuard::new("p1_2");
        let registry = SessionJobRegistry::default();
        let session = SessionId::generate();

        let mut created = create_confined_output_file(root.path(), "artifact.json", &[".json"])
            .expect("create artifact");
        created
            .file_mut()
            .write_all(br#"{"status":"ok"}"#)
            .expect("write artifact");
        let target = created.target().clone();
        drop(created);

        let payload = registry
            .register_file_result(&session, &target, "application/json", None)
            .expect("register artifact");

        // Replace backing file with a directory (cross-platform) or symlink (Unix).
        fs::remove_file(target.target_path()).expect("remove original");
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = TempDirGuard::new("p1_2_outside");
            let decoy = outside.path().join("decoy.json");
            fs::write(&decoy, br#"{"status":"ok"}"#).expect("write decoy");
            symlink(&decoy, target.target_path()).expect("swap symlink");
        }
        #[cfg(not(unix))]
        {
            fs::create_dir(target.target_path()).expect("swap directory");
        }

        let read_err = registry
            .read_result(
                &session,
                &ReadResultRequest {
                    result_id: payload.result_id.clone(),
                    offset_bytes: 0,
                    max_bytes: Some(1024),
                },
            )
            .expect_err("swapped backing file must fail");
        assert_eq!(read_err.code, McpErrorCode::FileOutsideAllowlist);
        assert!(!read_err.recoverable);
        assert_eq!(read_err.field.as_deref(), Some("result_id"));

        let chain_err = registry
            .resolve_single_handle(&session, &payload.result_id, "input_result")
            .expect_err("chained handle with swapped backing file must fail");
        assert_eq!(chain_err.code, McpErrorCode::FileOutsideAllowlist);
        assert!(!chain_err.recoverable);
        assert_eq!(chain_err.field.as_deref(), Some("input_result"));
    }

    #[test]
    fn p2_1_sequential_completed_jobs_never_brick_active_job_quota() {
        let registry = SessionJobRegistry::new(SessionJobConfig {
            max_jobs_per_session: 64,
            max_total_jobs: 64,
            max_handles_per_session: 128,
            max_total_handles: 128,
            ..SessionJobConfig::default()
        });
        let session = SessionId::generate();

        // Run 80 sequential short jobs (> 64 limit); each finishes before the next starts.
        for idx in 0..80usize {
            let job = registry
                .create_job(&session, "insar.quick", None)
                .expect("sequential job must not trip active quota");
            let snap = registry
                .complete_job_with_value(
                    &session,
                    &job.job_id,
                    &format!("step_{idx}.json"),
                    "application/json",
                    json!({ "step": idx }),
                    None,
                )
                .expect("complete sequential job");
            assert_eq!(snap.status, JobStatus::Succeeded);
        }
    }

    #[test]
    fn text_file_is_scrubbed_before_offset_pagination_and_enforces_size_bound() {
        let root = TempDirGuard::new("full_scrub_before_offset");
        let registry = SessionJobRegistry::default();
        let session = SessionId::generate();

        // 1. Reading at `offset_bytes: 6` right after `token=` must NEVER leak the raw secret.
        let marker = format!("{}={}", "token", "sample_secret_value");
        let mut created = create_confined_output_file(root.path(), "creds.txt", &[".txt"])
            .expect("create text file");
        created
            .file_mut()
            .write_all(marker.as_bytes())
            .expect("write marker");
        let target = created.target().clone();
        drop(created);

        let payload = registry
            .register_file_result(&session, &target, "text/plain", None)
            .expect("register creds.txt");
        let offset_res = registry.read_result(
            &session,
            &ReadResultRequest {
                result_id: payload.result_id,
                offset_bytes: 6,
                max_bytes: Some(64),
            },
        );
        match offset_res {
            Ok(resp) => {
                assert!(
                    !resp.content.to_string().contains("sample_secret_value"),
                    "secret value must never leak unredacted at offset 6"
                );
            }
            Err(err) => {
                assert_eq!(err.code, McpErrorCode::PermissionDenied);
                assert!(!err.recoverable);
                assert!(!err
                    .to_json_value()
                    .to_string()
                    .contains("sample_secret_value"));
            }
        }

        // 2. Scrubbable URL query credential read at offset past `?token=` must still be scrubbed.
        let url_line = format!(
            "https://example.invalid/f?{}={} safe_tail",
            "token", "sample_secret_value"
        );
        let mut created_url =
            create_confined_output_file(root.path(), "url.txt", &[".txt"]).expect("create url.txt");
        created_url
            .file_mut()
            .write_all(url_line.as_bytes())
            .expect("write url line");
        let url_target = created_url.target().clone();
        drop(created_url);

        let url_payload = registry
            .register_file_result(&session, &url_target, "text/plain", None)
            .expect("register url.txt");
        let url_read = registry
            .read_result(
                &session,
                &ReadResultRequest {
                    result_id: url_payload.result_id,
                    offset_bytes: 20,
                    max_bytes: Some(64),
                },
            )
            .expect("scrubbed url text reads cleanly");
        assert_eq!(url_read.encoding, ResultContentEncoding::Utf8);
        assert!(
            !url_read.content.to_string().contains("sample_secret_value"),
            "URL credential must be scrubbed over full text before slicing"
        );

        // 3. Textual file exceeding MAX_TEXT_SCRUB_FILE_BYTES fails closed with QuotaExceeded.
        let mut created_huge = create_confined_output_file(root.path(), "huge.txt", &[".txt"])
            .expect("create huge.txt");
        let oversize = vec![b'a'; (MAX_TEXT_SCRUB_FILE_BYTES as usize) + 32];
        created_huge
            .file_mut()
            .write_all(&oversize)
            .expect("write huge text");
        let huge_target = created_huge.target().clone();
        drop(created_huge);

        let huge_payload = registry
            .register_file_result(&session, &huge_target, "text/plain", None)
            .expect("register huge.txt");
        let huge_err = registry
            .read_result(
                &session,
                &ReadResultRequest {
                    result_id: huge_payload.result_id,
                    offset_bytes: 0,
                    max_bytes: Some(64),
                },
            )
            .expect_err("oversized textual file must fail closed rather than slicing unscrubbed");
        assert_eq!(huge_err.code, McpErrorCode::QuotaExceeded);
        assert!(!huge_err.recoverable);
    }

    #[test]
    fn summary_metadata_is_scrubbed_and_validated_for_file_and_value_results() {
        let root = TempDirGuard::new("summary_scrub");
        let registry = SessionJobRegistry::default();
        let session = SessionId::generate();

        let sensitive_key = format!("{}_{}", "api", "key");
        let secret_val = format!("{}_{}", "sample", "summary_val_99");
        let mut summary_map = Map::new();
        summary_map.insert(sensitive_key.clone(), Value::String(secret_val.clone()));
        summary_map.insert("bands".into(), json!(2));
        let sensitive_summary = Value::Object(summary_map);

        // 1. Value-backed registration redacts sensitive summary key before storage.
        let val_payload = registry
            .register_value_result(
                &session,
                "stats.json",
                "application/json",
                json!({"ok": true}),
                Some(sensitive_summary.clone()),
            )
            .expect("register value with redactable summary");
        let stored_val_summary = val_payload.summary.expect("summary present");
        assert_eq!(stored_val_summary[&sensitive_key], json!("[redacted]"));
        assert_eq!(stored_val_summary["bands"], json!(2));
        assert!(!stored_val_summary.to_string().contains(&secret_val));

        let val_read = registry
            .read_result(
                &session,
                &ReadResultRequest {
                    result_id: val_payload.result_id,
                    offset_bytes: 0,
                    max_bytes: Some(1024),
                },
            )
            .expect("read_result preserves redacted summary");
        assert!(!val_read
            .metadata
            .summary
            .expect("metadata summary")
            .to_string()
            .contains(&secret_val));

        // 2. File-backed registration redacts sensitive summary key before storage.
        let mut created = create_confined_output_file(root.path(), "out.json", &[".json"])
            .expect("create out.json");
        created
            .file_mut()
            .write_all(br#"{"bands":2}"#)
            .expect("write out.json");
        let target = created.target().clone();
        drop(created);

        let file_payload = registry
            .register_file_result(
                &session,
                &target,
                "application/json",
                Some(sensitive_summary),
            )
            .expect("register file with redactable summary");
        let stored_file_summary = file_payload.summary.expect("file summary present");
        assert_eq!(stored_file_summary[&sensitive_key], json!("[redacted]"));
        assert!(!stored_file_summary.to_string().contains(&secret_val));

        // 3. Unredactable summary (raw Bearer marker in value) fails closed on registration.
        let unsafe_summary = json!({
            "note": format!("{} {}", "Bearer", "sample_unredactable_99")
        });
        let err = registry
            .register_file_result(&session, &target, "application/json", Some(unsafe_summary))
            .expect_err("unredactable summary must fail closed");
        assert_eq!(err.code, McpErrorCode::PermissionDenied);
        assert!(!err.recoverable);
    }
}
