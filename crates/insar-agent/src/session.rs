//! Desktop Agent host: persistent sessions, one model loop per run, plan and
//! confirm cards, desktop-card approval, approved execution through the
//! catalog `ToolPort`, cited conclusion and sealed run record.
//!
//! Threading: every public method is short and non-blocking for the caller
//! except the model/execution work, which runs on a spawned worker thread.
//! The Store lock is only taken through `StoreAccess::with_store` and is never
//! held across a service call (the service takes the same lock).
use crate::{
    aoi, catalog, citation, context_sanitize,
    executor::{self, ErrorClass, ExecutionError, Executor, ToolPort},
    goal_manifest,
    guardrails::{self, S1PolarizationDecision, SearchCircuitBreaker},
    history,
    host::{self, HostPort, UnifiedApplication},
    insar_knowledge, message_dir, outbound,
    permission::{
        self, CardReason, OutputDir, PermissionMode, PermissionModeView, Step, StopAllResult, Tier,
        Verdict,
    },
    plan::{self, PlanError},
    run::{self, RunWriter, TraceEvent},
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use insar_agent_model::{
    agent::{without_think, AgentLoop, Checkpoint, Dispatcher, Model, StructuredAnswer},
    block_on, privacy, CancellationToken, Completion, ErrorKind, Message, ModelError, ModelEvent,
    ToolCall, ToolDescription,
};
use insar_core::{
    SearchWorkbenchState, SnapshotItem, StoreSearchBatchRequest, TaskLifecycleStatus,
};
use insar_store::{AgentApprovalRow, AgentPlanRow, AgentRunFlags, AgentRunRow, StoreError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs::{self, OpenOptions},
    future::Future,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Condvar, Mutex, MutexGuard,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use thiserror::Error;

const MAX_TEXT_CHARS: usize = 8_000;
const MAX_PLAN_STEPS: usize = 8;
/// Serialized `SendContext` limit without attachments (an attached AOI geometry dominates it).
const MAX_CONTEXT_BYTES: usize = 256 * 1024;
/// Serialized `SendContext` limit when multimodal attachments are present.
const MAX_CONTEXT_WITH_ATTACHMENTS_BYTES: usize = 16 * 1024 * 1024;
const MAX_ATTACHMENTS: usize = 6;
const MAX_PERSISTED_ATTACHMENT_BASE64_BYTES: usize = 512 * 1024;
/// Maximum decoded binary image size accepted/read for local session attachments (matches 8 MiB b64 cap).
const MAX_ATTACHMENT_BINARY_BYTES: usize = 6 * 1024 * 1024;
const TURN_ATTACHMENTS_DIR: &str = "turn_attachments";
const DEFAULT_TOOL_EXEC_TIMEOUT_MS: u64 = 300_000;

fn current_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn parse_turn_attachment_filename_seq(name: &str) -> Option<(u64, bool)> {
    if let Some(stem) = name.strip_suffix(".json.tmp") {
        if !stem.is_empty() && stem.bytes().all(|b| b.is_ascii_digit()) {
            return stem.parse::<u64>().ok().map(|s| (s, true));
        }
    } else if let Some(stem) = name.strip_suffix(".json") {
        if !stem.is_empty() && stem.bytes().all(|b| b.is_ascii_digit()) {
            return stem.parse::<u64>().ok().map(|s| (s, false));
        }
    }
    None
}

fn load_turn_attachments_sidecar(dir: &Path, seq: u64) -> Option<Vec<SendAttachment>> {
    let path = dir.join(TURN_ATTACHMENTS_DIR).join(format!("{seq}.json"));
    if path.is_symlink() || !path.is_file() {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice::<Vec<SendAttachment>>(&bytes).ok()
}

fn prune_turn_attachments_from(dir: &Path, before_seq: u64) {
    let att_dir = dir.join(TURN_ATTACHMENTS_DIR);
    if att_dir.is_symlink() || !att_dir.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(&att_dir) else {
        return;
    };
    let mut remaining = 0usize;
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            remaining += 1;
            continue;
        };
        if ft.is_symlink() || !ft.is_file() {
            remaining += 1;
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        match parse_turn_attachment_filename_seq(&name) {
            Some((file_seq, _)) if file_seq >= before_seq => {
                if fs::remove_file(entry.path()).is_err() {
                    remaining += 1;
                }
            }
            _ => {
                remaining += 1;
            }
        }
    }
    if remaining == 0 {
        let _ = fs::remove_dir(&att_dir);
    }
}

fn delete_turn_attachments_dir(dir: &Path) -> Result<(), HostError> {
    let att_dir = dir.join(TURN_ATTACHMENTS_DIR);
    if att_dir.is_symlink() {
        return Err(HostError::Invalid);
    }
    if !att_dir.exists() {
        return Ok(());
    }
    if !att_dir.is_dir() {
        return Err(HostError::Invalid);
    }
    for entry in fs::read_dir(&att_dir)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if ft.is_symlink() || !ft.is_file() || parse_turn_attachment_filename_seq(&name).is_none() {
            return Err(HostError::Invalid);
        }
        fs::remove_file(entry.path())?;
    }
    fs::remove_dir(&att_dir)?;
    Ok(())
}
/// Accepted `text_content` limit from the composer (matches `#145` / UI `MAX_TEXT_CONTENT_CHARS`).
const MAX_TEXT_ATTACHMENT_INPUT_CHARS: usize = 65_536;
/// Outbound snippet clip per text attachment so even 3-byte CJK stays safely under `privacy::MAX_STRING`.
const MAX_TEXT_ATTACHMENT_OUTBOUND_CHARS: usize = 32_000;
const POLL_PAGE: usize = 200;
const PLAN_TTL: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Error)]
pub enum HostError {
    #[error("agent session or run not found")]
    NotFound,
    #[error("invalid agent request")]
    Invalid,
    #[error("a run is already active in this session")]
    Busy,
    #[error("the Store is unavailable")]
    StoreUnavailable,
    #[error("no model channel is ready")]
    ModelUnavailable,
    #[error("sign-in is required for a paid official model")]
    LoginRequiredForPaidModel,
    #[error("guest free-model access is rate limited")]
    GuestRateLimited,
    #[error("guest free-model access is disabled")]
    GuestFreeDisabled,
    #[error("guest free-model access is not configured")]
    GuestFreeUnconfigured,
    #[error("no vision-capable guest free model is available")]
    GuestVisionUnavailable,
    #[error("plan expired or Store revision changed")]
    Expired,
    #[error("the plan names a tool outside the catalog")]
    Forbidden,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Run(#[from] run::RunError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Plan(#[from] PlanError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}
impl HostError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound => "AGENT_NOT_FOUND",
            Self::Invalid => "AGENT_INVALID_REQUEST",
            Self::Busy => "AGENT_RUN_ACTIVE",
            Self::StoreUnavailable | Self::Store(_) => "AGENT_STORE_UNAVAILABLE",
            Self::ModelUnavailable => "AGENT_MODEL_UNAVAILABLE",
            Self::LoginRequiredForPaidModel => "login_required_for_paid_model",
            Self::GuestRateLimited => "guest_rate_limited",
            Self::GuestFreeDisabled => "guest_free_disabled",
            Self::GuestFreeUnconfigured => "guest_free_unconfigured",
            Self::GuestVisionUnavailable => "guest_vision_unavailable",
            Self::Expired | Self::Plan(PlanError::Expired) => "AGENT_PLAN_EXPIRED",
            Self::Forbidden => "AGENT_TOOL_FORBIDDEN",
            Self::Plan(_) => "AGENT_PLAN_INVALID",
            Self::Io(_) | Self::Run(_) | Self::Json(_) => "AGENT_RECORD_FAILED",
        }
    }
}

pub use insar_store::TaskStore;

/// Short critical section on the desktop's one Store connection.
pub trait StoreAccess {
    fn with_store<T>(&self, operation: impl FnOnce(&mut TaskStore) -> T) -> Result<T, HostError>;
}

/// A model opened for one run. `route` is the label recorded in the run row
/// (adapter and model id only, never a key).
pub struct OpenedModel {
    pub model: Box<dyn Model + Send>,
    pub route: String,
}
pub trait ModelSource: Send + Sync {
    fn open(&self) -> Result<OpenedModel, HostError>;
    /// Opens the model a send chose (channel, model and thinking level);
    /// without a choice, the default channel. Sources without a model list
    /// open their default.
    fn open_selected(&self, selection: Option<&ModelSelection>) -> Result<OpenedModel, HostError> {
        let _ = selection;
        self.open()
    }
    /// Opens the model for a specific session so the transport can derive a
    /// stable per-session `prompt_cache_key` (never containing paths/secrets).
    fn open_for_session(
        &self,
        session_id: &str,
        selection: Option<&ModelSelection>,
    ) -> Result<OpenedModel, HostError> {
        let _ = session_id;
        self.open_selected(selection)
    }
    /// Opens the model for a turn; `prefer_reasoning_off` is retained as a
    /// fast-path hint for prompt/cache routing, while reasoning mode itself
    /// strictly follows the model's/channel's configuration (`selection` or
    /// saved `reasoning_mode`).
    fn open_for_turn(
        &self,
        session_id: &str,
        selection: Option<&ModelSelection>,
        _prefer_reasoning_off: bool,
    ) -> Result<OpenedModel, HostError> {
        self.open_for_session(session_id, selection)
    }
    /// Opens a turn with attachment capability information. Desktop sources
    /// use this to keep guest traffic on a vision-capable live free model;
    /// sources without capability-aware routing retain the default behavior.
    fn open_for_turn_with_attachments(
        &self,
        session_id: &str,
        selection: Option<&ModelSelection>,
        prefer_reasoning_off: bool,
        _has_images: bool,
    ) -> Result<OpenedModel, HostError> {
        self.open_for_turn(session_id, selection, prefer_reasoning_off)
    }
}

/// The channel, model and thinking level the user picked in the composer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ModelSelection {
    pub channel_id: String,
    pub model_id: String,
    #[serde(default)]
    pub reasoning_level: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionSummary {
    pub session_id: String,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub run_ids: Vec<String>,
    /// This session's permission mode; `None` uses confirm_changes.
    /// A mode stored by W3e is read under its new name.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "permission::stored_session_mode"
    )]
    pub permission_mode: Option<PermissionMode>,
    /// Pinned sessions are listed first, most recently pinned first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_at: Option<String>,
    /// Archived sessions are left out of the list unless asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    /// The workspace the session is filed under; `None` is "unfiled".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Most recent valid local download directory named by the user in this
    /// session or confirmed on a card; local desktop persistence only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remembered_output_dir: Option<String>,
    /// Ephemeral sessions are temporary scratch work: the list leaves them
    /// out unless asked for, and startup GC may delete a stale one.
    #[serde(default)]
    pub ephemeral: bool,
    /// When an ephemeral session was promoted to a persistent one; `None`
    /// means it was never promoted (older summaries read this as `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promoted_at: Option<String>,
    /// Status of the session's latest run when present (`running`,
    /// `awaiting_approval`, `completed`, `failed`, or `cancelled`). Computed
    /// dynamically on read APIs and omitted when persisted to `session.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_status: Option<String>,
    /// Hard user/session constraints pinned outside history compaction and
    /// appended deterministically to the system prompt tail.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned_constraints: Vec<history::PinnedConstraint>,
}

/// Why startup GC removes an ephemeral session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EphemeralGcReason {
    /// It has no live or persisted run; it is leftover scratch work.
    Inactive,
    /// Its live run is older than the 24-hour ceiling and no run record exists.
    Expired,
}

/// A live run older than this is residue only when no persisted run record exists.
pub const EPHEMERAL_SESSION_MAX_AGE_MS: u64 = 24 * 60 * 60 * 1_000;

/// The testable startup-GC decision. A persistent session is never removed.
/// An ephemeral session is removed only when it has no run records and no live
/// run. A live run older than 24 hours is residue only when no persisted run
/// record exists; once a run has settled, its usage/cost and Agent-created task
/// ownership must survive restart, so GC leaves the hidden session in place.
/// A fresh run on an old ephemeral session is kept: the run's real registration
/// time decides, not the session's `updated_at`, which a GC snapshot may have
/// read before the run saved its own turn.
pub fn ephemeral_session_gc_decision(
    summary: &SessionSummary,
    active_run_registered_at_ms: Option<u64>,
    has_run_records: bool,
    now_ms: u64,
) -> Option<EphemeralGcReason> {
    if !summary.ephemeral || has_run_records || !summary.run_ids.is_empty() {
        return None;
    }
    let Some(registered_at_ms) = active_run_registered_at_ms else {
        return Some(EphemeralGcReason::Inactive);
    };
    if now_ms.saturating_sub(registered_at_ms) > EPHEMERAL_SESSION_MAX_AGE_MS {
        Some(EphemeralGcReason::Expired)
    } else {
        None
    }
}

/// A named group of sessions bound to an optional local folder (the default
/// download folder its confirm cards offer; the card still decides).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Workspace {
    pub workspace_id: String,
    pub name: String,
    #[serde(default)]
    pub folder: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionExportFormat {
    Json,
    Markdown,
}

/// A session rendered for the user to save; the desktop asks where.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionExport {
    pub file_name: String,
    pub content: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StreamEvent {
    pub seq: u64,
    pub kind: String,
    pub payload: Value,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StreamPage {
    pub cursor: u64,
    pub events: Vec<StreamEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger: Option<crate::ledger::SessionLedgerMeta>,
}
/// An image or text/file snippet attached to a user message from the composer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SendAttachment {
    /// `"image"`, `"text"`, or `"file"`.
    pub kind: String,
    pub name: String,
    pub mime_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_base64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    /// Backend-assigned id for persisted local image attachments under `<session>/attachments/`.
    /// Clients must never send this field when calling `send()`; it is only returned on read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_id: Option<String>,
}

/// Decoded image attachment bytes returned on-demand to the desktop UI (`agent_read_session_attachment`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionAttachmentData {
    pub mime_type: String,
    pub data_base64: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SendContext {
    #[serde(default)]
    pub aoi: Option<Value>,
    #[serde(default)]
    pub time_range: Option<Value>,
    #[serde(default)]
    pub source: Option<String>,
    /// The model this run should use; none uses the default channel.
    #[serde(default)]
    pub model: Option<ModelSelection>,
    /// Optional pasted/attached images or text/file snippets from the composer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<SendAttachment>,
    /// Contract 3.39.0: the desktop's structured process snapshot. It is
    /// sanitized again by the backend and injected as a passive read-only
    /// system block; it never enters the user text and never authorizes a
    /// write, a paid call or a delete.
    #[serde(default)]
    pub insar_context: Option<insar_core::AgentInsarLiveContextSnapshot>,
}

/// Real-time host notifications pushed to the Tauri bridge (Slice D) so the UI
/// can receive low-latency stream deltas and map/workbench synchronization
/// without waiting on `stream_poll`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentHostNotification {
    StreamEvent {
        session_id: String,
        event: StreamEvent,
    },
    LiveDelta {
        session_id: String,
        run_id: String,
        step_index: u64,
        kind: String,
        delta: String,
        started_at_ms: Option<u64>,
        duration_ms: Option<u64>,
    },
    AoiChanged {
        session_id: String,
        run_id: String,
        state: String,
        display_name: Option<String>,
        bbox: Option<Vec<f64>>,
    },
    SearchUpdated {
        session_id: String,
        run_id: String,
        request_id: String,
        batch_id: Option<String>,
    },
    WorkspaceSync {
        session_id: String,
        run_id: String,
        payload: Value,
    },
    /// Official channel metadata changed after a guest allowlist refresh.
    ChannelsUpdated,
}

pub type AgentHostNotifier = Arc<dyn Fn(AgentHostNotification) + Send + Sync>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionTruncateResult {
    pub session: SessionSummary,
    pub cursor: u64,
    pub aoi_restored: bool,
    #[serde(default)]
    pub workspace_restored: bool,
    #[serde(default)]
    pub cancelled_task_ids: Vec<String>,
    /// Full normalized attachments from the reverted user turn (`seq == before_seq`)
    /// so the composer can restore large images and full text files seamlessly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reverted_attachments: Vec<SendAttachment>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SessionWorkspaceState {
    pub session_id: String,
    pub initialized: bool,
    pub working_aoi: Value,
    #[serde(default)]
    pub active_batch_id: Option<String>,
    #[serde(default)]
    pub active_resource_id: Option<String>,
    #[serde(default)]
    pub active_batch_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_event_seq: Option<u64>,
    #[serde(default)]
    pub workspace_generation: u64,
    /// Explicitly handed-off scene IDs, surfaced by `workbench_page` as
    /// session-owned structured metadata rather than a truncated attachment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected_item_ids: Vec<String>,
    /// Batch that owns `selected_item_ids`; selections never move with active batch changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_item_batch_id: Option<String>,
    /// Imported batches remain session-owned after another batch becomes active.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imported_batch_ids: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentImportWorkbenchBatchRequest {
    pub source_batch_id: String,
    pub source_resource_id: Option<String>,
    #[serde(default)]
    pub selected_item_ids: Vec<String>,
    pub aoi_geojson: Option<serde_json::Map<String, Value>>,
    pub aoi_bbox: Option<Vec<f64>>,
    pub aoi_label: Option<String>,
}

impl AgentImportWorkbenchBatchRequest {
    fn validate(&self) -> Result<(), HostError> {
        let scalar = |value: &str, max: usize| {
            !value.is_empty()
                && value.len() <= max
                && value == value.trim()
                && !value.chars().any(char::is_control)
        };
        if !scalar(&self.source_batch_id, 128)
            || self.selected_item_ids.len() > 250
            || !self
                .selected_item_ids
                .iter()
                .all(|item_id| scalar(item_id, 256))
        {
            return Err(HostError::Invalid);
        }
        let unique = self.selected_item_ids.iter().collect::<HashSet<_>>().len();
        if unique != self.selected_item_ids.len() {
            return Err(HostError::Invalid);
        }
        if let Some(resource_id) = self.source_resource_id.as_deref() {
            if !scalar(resource_id, 128) {
                return Err(HostError::Invalid);
            }
        }
        if let Some(label) = self.aoi_label.as_deref() {
            if label.chars().count() > 160 || label.chars().any(char::is_control) {
                return Err(HostError::Invalid);
            }
        }
        if let Some(bbox) = &self.aoi_bbox {
            if bbox.len() != 4 || !bbox.iter().all(|value| value.is_finite()) {
                return Err(HostError::Invalid);
            }
            let (west, south, east, north) = (bbox[0], bbox[1], bbox[2], bbox[3]);
            if !(-180.0..=180.0).contains(&west)
                || !(-180.0..=180.0).contains(&east)
                || west >= east
                || !(-90.0..=90.0).contains(&south)
                || !(-90.0..=90.0).contains(&north)
                || south >= north
            {
                return Err(HostError::Invalid);
            }
        }
        if let Some(geometry) = &self.aoi_geojson {
            if !matches!(
                geometry.get("type").and_then(Value::as_str),
                Some(
                    "Polygon"
                        | "MultiPolygon"
                        | "Feature"
                        | "FeatureCollection"
                        | "GeometryCollection"
                )
            ) {
                return Err(HostError::Invalid);
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentImportWorkbenchBatchResult {
    pub workspace: SessionWorkspaceState,
    pub total_count: u64,
    pub selected_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunSummary {
    pub run_id: String,
    pub session_id: String,
    pub status: String,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub model_route: Option<String>,
    /// From the sealed run row (Store schema 36): a provider refused the
    /// reasoning-off switch and the request was resent without it.
    #[serde(default)]
    pub reasoning_off_refused: bool,
    /// A model reply was cut off at the output limit (the run failed with
    /// `model_truncated`).
    #[serde(default)]
    pub truncated: bool,
    /// Token usage the channel reported over the run's replies, from the
    /// sealed run row (Store schema 37); None when no reply reported usage.
    #[serde(default)]
    pub usage_total: Option<RunUsage>,
}
/// `AgentRunSummary.usage_total`: prompt and completion tokens summed over
/// the replies that reported them, and their total.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunUsage {
    pub prompt: Option<u64>,
    pub completion: Option<u64>,
    pub total: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<u64>,
}
/// `agent_activity_status`: what the stop-everything button would stop now,
/// across sessions.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActivityStatus {
    pub live_runs: u64,
    pub agent_active_tasks: u64,
    pub sessions_with_live_runs: Vec<String>,
}
/// One run of a session as the "任务与成果" panel lists it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkItem {
    pub run: RunSummary,
    /// The user's message that started the run (first 120 characters).
    pub request: Option<String>,
    pub plan_ids: Vec<String>,
    /// Download tasks the run created (not ones it reused).
    pub created_task_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunDetail {
    pub run: RunSummary,
    pub events: Vec<TraceEvent>,
}

type SharedRunWriter = Arc<Mutex<Option<RunWriter>>>;

/// Model, executor, trace writer and conversation of one run. Parked in memory
/// while its plan waits for the desktop card; a restart interrupts it.
struct RunState<S> {
    run_id: String,
    session_id: String,
    route: String,
    model: Box<dyn Model + Send>,
    executor: Executor<HostPort<S>>,
    writer: SharedRunWriter,
    checkpoint: Checkpoint,
    turn_start_msg_index: usize,
    initial_user_msg: Option<Message>,
    active_toolsets: BTreeSet<String>,
    local: LocalContext,
    /// `agent_runs.origin`; only an in-app run is approved by mode (the
    /// Store refuses any other as well).
    origin: &'static str,
    circuit_breaker: SearchCircuitBreaker,
    consecutive_failures: u8,
    verified_admin_codes: std::collections::HashSet<String>,
    verified_admin_names: std::collections::HashMap<String, String>,
    pending_admin_candidates: std::collections::HashMap<String, String>,
    pending_admin_overflow: bool,
    retrieval_question_state: insar_core::decision_axes::RetrievalQuestionState,
    resolved_retrieval_axes: BTreeSet<String>,
    goal_manifest: Option<goal_manifest::GoalManifest>,
    web_tainted: bool,
    source_ledger: crate::web::SourceLedger,
    casual_fast_path: bool,
    insar_diagnostic_focus: bool,
    session_epoch: u64,
    workspace_generation: u64,
    truncated: Arc<AtomicBool>,
    cancel_tasks_on_truncate: Arc<AtomicBool>,
    cancel_flag: Arc<AtomicBool>,
    force_sealed: Arc<AtomicBool>,
    worker_done: Arc<(Mutex<usize>, Condvar)>,
    run_dir: PathBuf,
    steer_queue: Arc<crate::steer::SteerQueue>,
    /// Envelope epoch rendered onto `checkpoint.messages[0]` for this run.
    envelope_epoch: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SessionCompaction {
    compacted_run_ids: Vec<String>,
    summary_messages: Vec<Message>,
    #[serde(default)]
    compacted_toolsets: BTreeSet<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct SessionToolsetState {
    active_toolsets: BTreeSet<String>,
}

const WEB_TAINT_STATE_FILE: &str = "web_taint.json";
const WEB_TAINT_STATE_TMP_FILE: &str = "web_taint.json.tmp";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct SessionWebTaintState {
    web_tainted: bool,
}

const VERIFIED_ADMIN_CODES_FILE: &str = "verified_admin_codes.json";
const VERIFIED_ADMIN_CODES_TMP_FILE: &str = "verified_admin_codes.json.tmp";
const MAX_VERIFIED_ADMIN_CODES: usize = 256;
const MAX_ADMIN_CODE_CHARS: usize = 128;
const VERIFIED_ADMIN_CODES_POLICY_VERSION: u32 = 3;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct SessionVerifiedAdminCodesState {
    #[serde(default)]
    policy_version: u32,
    #[serde(default)]
    codes: Vec<String>,
    #[serde(default)]
    pending: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pending_overflow: bool,
}

#[derive(Default)]
struct LoadedAdminVerification {
    codes: std::collections::HashSet<String>,
    pending: std::collections::HashMap<String, String>,
    pending_overflow: bool,
}

fn normalize_admin_code(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_ADMIN_CODE_CHARS
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    for prefix in ["datav:", "nominatim:", "tianditu:", "osm:"] {
        if trimmed.len() >= prefix.len()
            && trimmed.is_char_boundary(prefix.len())
            && trimmed[..prefix.len()].eq_ignore_ascii_case(prefix)
        {
            return Some(format!("{}{}", prefix, &trimmed[prefix.len()..]));
        }
    }
    if trimmed.contains('|') {
        return Some(trimmed.to_owned());
    }
    None
}

fn extract_verified_admin_codes_from_value(tool_name: &str, summary: &Value) -> Vec<String> {
    let fields: &[&str] = match tool_name {
        "admin_boundary_search" => &["admin_code", "code", "adcode", "provider_object_id"],
        "open_geodata_query" => &["admin_code", "adcode"],
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    let mut collect_obj = |obj: &serde_json::Map<String, Value>| {
        for field in fields {
            if let Some(raw) = obj.get(*field).and_then(Value::as_str) {
                if let Some(code) = normalize_admin_code(raw) {
                    if !out.contains(&code) {
                        out.push(code);
                    }
                }
            }
        }
    };
    if let Some(obj) = summary.as_object() {
        collect_obj(obj);
    } else if let Some(items) = summary.as_array() {
        for item in items {
            if let Some(obj) = item.as_object() {
                collect_obj(obj);
            }
        }
    }
    for arr_key in ["candidates", "items", "results", "matches"] {
        if let Some(items) = summary.get(arr_key).and_then(Value::as_array) {
            for item in items {
                if let Some(obj) = item.as_object() {
                    collect_obj(obj);
                }
            }
        }
    }
    out
}

fn extract_admin_boundary_candidates_from_value(summary: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut collect_obj = |obj: &serde_json::Map<String, Value>| {
        let Some(code) = obj
            .get("admin_code")
            .or_else(|| obj.get("boundary_id"))
            .and_then(Value::as_str)
            .and_then(normalize_admin_code)
        else {
            return;
        };
        let name = ["display_name", "full_name", "name", "label"]
            .iter()
            .find_map(|key| obj.get(*key).and_then(Value::as_str))
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(&code)
            .to_owned();
        if !out.iter().any(|(existing, _)| existing == &code) {
            out.push((code, name));
        }
    };
    if let Some(obj) = summary.as_object() {
        collect_obj(obj);
    } else if let Some(items) = summary.as_array() {
        for item in items {
            if let Some(obj) = item.as_object() {
                collect_obj(obj);
            }
        }
    }
    for arr_key in ["candidates", "items", "results", "matches"] {
        if let Some(items) = summary.get(arr_key).and_then(Value::as_array) {
            for item in items {
                if let Some(obj) = item.as_object() {
                    collect_obj(obj);
                }
            }
        }
    }
    out
}

fn strip_admin_suffix(name: &str) -> &str {
    for suffix in [
        "特别行政区",
        "维吾尔自治区",
        "壮族自治区",
        "回族自治区",
        "自治区",
        "自治州",
        "自治县",
        "地区",
        "新区",
        "林区",
        "省",
        "市",
        "区",
        "县",
        "盟",
        "旗",
    ] {
        if let Some(stripped) = name.strip_suffix(suffix) {
            if stripped.chars().count() >= 2 {
                return stripped;
            }
            return name;
        }
    }
    name
}

fn peel_leading_admin_tier(mut segment: &str) -> &str {
    const PROVINCE_MARKERS: [&str; 6] = [
        "特别行政区",
        "维吾尔自治区",
        "壮族自治区",
        "回族自治区",
        "自治区",
        "省",
    ];
    for marker in PROVINCE_MARKERS {
        if let Some(pos) = segment.find(marker) {
            let prefix = &segment[..pos];
            let rest = segment[pos + marker.len()..].trim();
            if prefix.chars().count() >= 2 && rest.chars().count() >= 2 {
                segment = rest;
                break;
            }
        }
    }
    const PREFECTURE_MARKERS: [&str; 4] = ["自治州", "地区", "盟", "市"];
    for _ in 0..2 {
        let mut peeled = false;
        for marker in PREFECTURE_MARKERS {
            if let Some(pos) = segment.find(marker) {
                let prefix = &segment[..pos];
                let rest = segment[pos + marker.len()..].trim();
                if prefix.chars().count() >= 2
                    && rest.chars().count() >= 2
                    && !rest.starts_with("辖区")
                {
                    segment = rest;
                    peeled = true;
                    break;
                }
            }
        }
        if !peeled {
            break;
        }
    }
    segment
}

fn is_cjk_ideograph(ch: char) -> bool {
    ('\u{4E00}'..='\u{9FFF}').contains(&ch)
}

fn extract_leaf_admin_stem(resolved_name: &str) -> (&str, String) {
    let trimmed = resolved_name.trim();
    let split_leaf = if trimmed.contains(',') {
        let mut comma_parts = trimmed
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty());
        match (comma_parts.next(), comma_parts.next()) {
            (Some(first), Some(_second)) if !first.chars().any(is_cjk_ideograph) => first,
            _ => trimmed
                .rsplit(['/', '·', ' ', ',', '-', '，'])
                .map(str::trim)
                .find(|s| !s.is_empty())
                .unwrap_or(trimmed),
        }
    } else {
        trimmed
            .rsplit(['/', '·', ' ', ',', '-', '，'])
            .map(str::trim)
            .find(|s| !s.is_empty())
            .unwrap_or(trimmed)
    };
    let leaf = peel_leading_admin_tier(split_leaf);
    let stem = strip_admin_suffix(leaf).to_owned();
    (leaf, stem)
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct CompletedToolStep {
    call_id: String,
    tool_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    input_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output_summary: Option<String>,
    ok: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct ResumeCheckpoint {
    run_id: String,
    original_user_goal: String,
    #[serde(default)]
    completed_tool_steps: Vec<CompletedToolStep>,
    answer_delivered: bool,
    #[serde(default)]
    authorized_actions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    interrupt_reason: Option<String>,
    updated_at: String,
}

/// What the user's message names that stays on this machine.
#[derive(Default, Clone)]
struct LocalContext {
    /// The attached AOI; the model sees `aoi::context_summary`.
    aoi: Option<Value>,
    /// A directory named in the message text (W3g); the model sees
    /// `message_dir::PLACEHOLDER`.
    message_dir: Option<String>,
    /// A raster file named in the message text; the model sees
    /// `[local-reference:message_file]` and never the path.
    message_file: Option<PathBuf>,
    /// User message text (kept local) so guardrails can check whether the user
    /// explicitly asked for polarizations such as HH.
    user_text: String,
    /// Structured checkpoint carried forward when this run resumes an interrupted turn.
    resumed_from: Option<ResumeCheckpoint>,
}
type Cards = Vec<(&'static str, Value)>;
type ProposedPlan = (String, Cards, Vec<Step>, Tier, Option<u64>);

/// A proposed plan and the cards to show once the run is parked, so a card
/// is never visible before the run can accept its approval.
struct Proposal {
    plan_id: String,
    call_id: String,
    cards: Cards,
    steps: Vec<Step>,
    tier: Tier,
    estimated_bytes: Option<u64>,
}
/// Who decides a parked plan: the desktop card, or the permission mode.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Approver {
    Card,
    Mode,
}
/// One decision on a parked plan; `output_dir` is a directory chosen on the
/// card (approvals only).
struct Decision {
    snapshot: Value,
    approved: bool,
    output_dir: Option<String>,
}
/// What a card's output directory choice replaced, for the run record.
struct RewriteRecord {
    from_plan_hash: String,
    from_dir: Option<String>,
    from_source: Option<String>,
}
/// A directory as the run record names it: SHA-256 of the run id, one NUL
/// byte and the path. Salting with the run id keeps a shared run record from
/// confirming a guessed path by an unsalted lookup, while the Store (which
/// holds the path) can still recompute it.
pub fn path_digest(run_id: &str, path: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(run_id.as_bytes());
    hasher.update([0u8]);
    hasher.update(path.as_bytes());
    format!("{:x}", hasher.finalize())
}
#[derive(Debug, Clone, Copy, Default)]
struct SessionFileState {
    last_seq: u64,
    truncate_epoch: u64,
}

enum ParkedKind {
    Plan { plan_id: String },
    Question { question_id: String, payload: Value },
}

struct Parked<S> {
    state: RunState<S>,
    call_id: String,
    kind: ParkedKind,
}

struct PendingQuestion {
    call_id: String,
    question_id: String,
    payload: Value,
}

struct Live<S> {
    session_id: String,
    /// Wall-clock milliseconds when this run registered. GC uses the run's
    /// own start, never the session summary, to tell a fresh run from a
    /// residue run on an old ephemeral session.
    registered_at_ms: u64,
    session_epoch: u64,
    cancel: CancellationToken,
    cancel_flag: Arc<AtomicBool>,
    abort_fence: Arc<crate::ledger::AbortWriteFence>,
    turn_guard: Arc<crate::turn_guard::TurnExecutionGuard>,
    steer_queue: Arc<crate::steer::SteerQueue>,
    force_sealed: Arc<AtomicBool>,
    writer: SharedRunWriter,
    truncated: Arc<AtomicBool>,
    cancel_tasks_on_truncate: Arc<AtomicBool>,
    worker_done: Arc<(Mutex<usize>, Condvar)>,
    run_dir: PathBuf,
    parked: Option<Parked<S>>,
}

type WorkerWaitHandle = Arc<(Mutex<usize>, Condvar)>;

struct WorkerDoneGuard {
    worker_done: WorkerWaitHandle,
    truncated: Arc<AtomicBool>,
    run_dir: PathBuf,
}

impl WorkerDoneGuard {
    fn acquire(
        worker_done: &WorkerWaitHandle,
        truncated: &Arc<AtomicBool>,
        run_dir: &Path,
    ) -> Self {
        {
            let (count, _) = &**worker_done;
            let mut active = lock(count);
            *active = active.saturating_add(1);
        }
        Self {
            worker_done: Arc::clone(worker_done),
            truncated: Arc::clone(truncated),
            run_dir: run_dir.to_path_buf(),
        }
    }
}

impl Drop for WorkerDoneGuard {
    fn drop(&mut self) {
        let became_zero = {
            let (count, cvar) = &*self.worker_done;
            let mut active = lock(count);
            *active = active.saturating_sub(1);
            let zero = *active == 0;
            if zero {
                cvar.notify_all();
            }
            zero
        };
        if became_zero && self.truncated.load(Ordering::Acquire) {
            remove_run_dir_if_safe(&self.run_dir);
        }
    }
}

fn remove_run_dir_if_safe(dir: &Path) {
    if !dir.is_dir() || dir.is_symlink() {
        return;
    }
    for filename in [
        "run.json",
        "trace.jsonl",
        "journal.md",
        "turn_messages.json",
        "turn_messages.json.tmp",
    ] {
        let file = dir.join(filename);
        if file.exists() && !file.is_symlink() {
            let _ = fs::remove_file(file);
        }
    }
    let outbound = dir.join("outbound");
    if outbound.is_dir() && !outbound.is_symlink() {
        if let Ok(entries) = fs::read_dir(&outbound) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.ends_with(".json")
                    && name[..name.len() - 5].bytes().all(|b| b.is_ascii_digit())
                    && entry
                        .file_type()
                        .is_ok_and(|ft| ft.is_file() && !ft.is_symlink())
                {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        let _ = fs::remove_dir(outbound);
    }
    let _ = fs::remove_dir(dir);
}

fn sanitize_user_question_text(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let clipped: String = trimmed.chars().take(max_chars).collect();
    let redacted = history::outbound_text(&clipped);
    if run::safe_value(&Value::String(redacted.clone())).is_ok() {
        redacted
    } else {
        "[已脱敏补充说明]".to_owned()
    }
}

fn history_messages_prefix_digest(messages: &[Message]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update((messages.len() as u64).to_le_bytes());
    for msg in messages {
        hasher.update((msg.role.len() as u64).to_le_bytes());
        hasher.update(msg.role.as_bytes());
        hasher.update((msg.content.len() as u64).to_le_bytes());
        hasher.update(msg.content.as_bytes());
    }
    hasher.finalize().into()
}

/// Incremental per-session cache keyed by `(session_id, last_seq, truncate_epoch)`
/// and validated by a SHA-256 prefix digest for `collect_toolsets_from_messages`
/// and `extract_completed_tool_steps`, avoiding repeated full-history JSON
/// re-parsing while remaining immune to in-memory trimming (`clip_oversized_single_turn`).
#[derive(Clone, Default)]
struct SessionHistoryParseCache {
    truncate_epoch: u64,
    toolsets_initialized: bool,
    toolsets_last_seq: u64,
    toolsets_msg_count: usize,
    toolsets_prefix_digest: [u8; 32],
    toolsets: BTreeSet<String>,
    steps_initialized: bool,
    steps_run_id: String,
    steps_last_seq: u64,
    steps_msg_count: usize,
    steps_prefix_digest: [u8; 32],
    steps_call_meta: HashMap<String, (String, Option<String>)>,
    steps: Vec<CompletedToolStep>,
}

impl SessionHistoryParseCache {
    fn reset_for_epoch(&mut self, truncate_epoch: u64) {
        self.truncate_epoch = truncate_epoch;
        self.toolsets_initialized = false;
        self.toolsets_last_seq = 0;
        self.toolsets_msg_count = 0;
        self.toolsets_prefix_digest = [0u8; 32];
        self.toolsets.clear();
        self.steps_initialized = false;
        self.steps_run_id.clear();
        self.steps_last_seq = 0;
        self.steps_msg_count = 0;
        self.steps_prefix_digest = [0u8; 32];
        self.steps_call_meta.clear();
        self.steps.clear();
    }

    /// Incrementally collects toolsets from `messages`, returning `(toolsets, newly_parsed_count)`.
    fn collect_toolsets_incremental(
        &mut self,
        last_seq: u64,
        truncate_epoch: u64,
        messages: &[Message],
    ) -> (BTreeSet<String>, usize) {
        if self.truncate_epoch != truncate_epoch {
            self.reset_for_epoch(truncate_epoch);
        }
        if self.toolsets_initialized
            && self.toolsets_last_seq == last_seq
            && self.toolsets_msg_count == messages.len()
            && self.toolsets_prefix_digest == history_messages_prefix_digest(messages)
        {
            return (self.toolsets.clone(), 0);
        }
        if self.toolsets_initialized
            && self.toolsets_last_seq <= last_seq
            && self.toolsets_msg_count <= messages.len()
            && self.toolsets_prefix_digest
                == history_messages_prefix_digest(&messages[..self.toolsets_msg_count])
        {
            let suffix = &messages[self.toolsets_msg_count..];
            let parsed = suffix.len();
            collect_toolsets_from_messages_into(suffix, &mut self.toolsets);
            self.toolsets_last_seq = last_seq;
            self.toolsets_msg_count = messages.len();
            self.toolsets_prefix_digest = history_messages_prefix_digest(messages);
            return (self.toolsets.clone(), parsed);
        }
        self.toolsets.clear();
        collect_toolsets_from_messages_into(messages, &mut self.toolsets);
        self.toolsets_initialized = true;
        self.toolsets_last_seq = last_seq;
        self.toolsets_msg_count = messages.len();
        self.toolsets_prefix_digest = history_messages_prefix_digest(messages);
        (self.toolsets.clone(), messages.len())
    }

    /// Incrementally extracts completed tool steps for `run_id`, returning `(steps, newly_parsed_count)`.
    fn extract_completed_steps_incremental(
        &mut self,
        run_id: &str,
        last_seq: u64,
        truncate_epoch: u64,
        messages: &[Message],
    ) -> (Vec<CompletedToolStep>, usize) {
        if self.truncate_epoch != truncate_epoch {
            self.reset_for_epoch(truncate_epoch);
        }
        if self.steps_initialized
            && self.steps_run_id == run_id
            && self.steps_last_seq == last_seq
            && self.steps_msg_count == messages.len()
            && self.steps_prefix_digest == history_messages_prefix_digest(messages)
        {
            return (self.steps.clone(), 0);
        }
        if self.steps_initialized
            && self.steps_run_id == run_id
            && self.steps_last_seq <= last_seq
            && self.steps_msg_count <= messages.len()
            && self.steps_prefix_digest
                == history_messages_prefix_digest(&messages[..self.steps_msg_count])
        {
            let suffix = &messages[self.steps_msg_count..];
            let parsed = suffix.len();
            extract_completed_tool_steps_into(suffix, &mut self.steps_call_meta, &mut self.steps);
            self.steps_last_seq = last_seq;
            self.steps_msg_count = messages.len();
            self.steps_prefix_digest = history_messages_prefix_digest(messages);
            return (self.steps.clone(), parsed);
        }
        self.steps_call_meta.clear();
        self.steps.clear();
        extract_completed_tool_steps_into(messages, &mut self.steps_call_meta, &mut self.steps);
        self.steps_initialized = true;
        self.steps_run_id = run_id.to_owned();
        self.steps_last_seq = last_seq;
        self.steps_msg_count = messages.len();
        self.steps_prefix_digest = history_messages_prefix_digest(messages);
        (self.steps.clone(), messages.len())
    }
}

pub struct AgentHost<S, M> {
    root: PathBuf,
    service: S,
    models: M,
    files: Mutex<HashMap<String, SessionFileState>>,
    live: Mutex<HashMap<String, Live<S>>>,
    /// Serializes session lifecycle decisions: a run starting, a session
    /// promote and a GC delete cannot interleave. Lock order is
    /// `lifecycle -> live` and `lifecycle -> files`; nothing takes it the
    /// other way round.
    lifecycle: Mutex<()>,
    counter: AtomicU64,
    /// Tasks Agent runs created, as (session, task): read once from the run
    /// records on first use, then extended when a run's create_task lands.
    agent_tasks: Mutex<Option<Vec<(String, String)>>>,
    /// The activity last announced with `activity_changed`; held while an
    /// announcement is computed and written, so announcements never cross.
    activity: Mutex<Option<ActivityStatus>>,
    max_steps: AtomicUsize,
    /// Optional real-time push callback registered by the Tauri shell.
    notifier: Mutex<Option<AgentHostNotifier>>,
    /// Canonical paths successfully written by approved Agent export steps.
    /// These exact files may be previewed/opened even outside default roots.
    exported_files: Mutex<Vec<PathBuf>>,
    /// Trace event kinds whose next write fails (fault injection for tests
    /// of the run-record failure paths; empty in the desktop).
    trace_faults: Mutex<Vec<&'static str>>,
    /// Serializes layer clears with search-state/event publication.
    workspace_publication: Mutex<()>,
    /// Per-tool execution deadline in milliseconds (default 300s).
    tool_exec_timeout_ms: AtomicU64,
    /// Incremental `(session_id, last_seq)` cache for history toolset/step parsing.
    history_parse_cache: Mutex<HashMap<String, SessionHistoryParseCache>>,
    /// Active v47 Workspace id selected by the desktop shell for pinned envelope assembly.
    active_workspace_id: Mutex<Option<String>>,
    /// Monotonic revision bumped whenever workspace selection or pinned constraints change.
    envelope_epoch: AtomicU64,
    /// Per-session token-budget hysteresis compaction controllers.
    compaction_guards: Mutex<HashMap<String, crate::compaction::ContextCompactionGuard>>,
    /// Sessions whose history has already been loaded warm in this process.
    warm_sessions: Mutex<std::collections::HashSet<String>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

const ATTACHMENT_WHITELIST: [(&str, &str); 4] = [
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("webp", "image/webp"),
    ("gif", "image/gif"),
];

fn attachment_ext_for_mime(mime: &str) -> Option<&'static str> {
    ATTACHMENT_WHITELIST
        .iter()
        .find_map(|(ext, canonical)| (*canonical == mime).then_some(*ext))
}

fn image_bytes_match_mime(bytes: &[u8], mime: &str) -> bool {
    match mime {
        "image/png" => bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
        "image/jpeg" => bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
        "image/webp" => bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        _ => false,
    }
}

fn ensure_safe_attachments_dir(
    session_dir: &Path,
    create_if_missing: bool,
) -> Result<Option<PathBuf>, HostError> {
    let attachments_dir = session_dir.join("attachments");
    match fs::symlink_metadata(&attachments_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err(HostError::Invalid);
            }
            Ok(Some(attachments_dir))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if create_if_missing {
                fs::create_dir(&attachments_dir)?;
                Ok(Some(attachments_dir))
            } else {
                Ok(None)
            }
        }
        Err(err) => Err(err.into()),
    }
}

fn cleanup_written_attachments(session_dir: &Path, paths: &[PathBuf]) {
    for path in paths {
        let _ = fs::remove_file(path);
    }
    let attachments_dir = session_dir.join("attachments");
    if let Ok(meta) = fs::symlink_metadata(&attachments_dir) {
        if !meta.file_type().is_symlink() && meta.file_type().is_dir() {
            if let Ok(mut entries) = fs::read_dir(&attachments_dir) {
                if entries.next().is_none() {
                    let _ = fs::remove_dir(&attachments_dir);
                }
            }
        }
    }
}

fn delete_session_attachments_dir(session_dir: &Path) -> Result<(), HostError> {
    let Some(attachments_dir) = ensure_safe_attachments_dir(session_dir, false)? else {
        return Ok(());
    };
    for entry in fs::read_dir(&attachments_dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(HostError::Invalid);
        }
        fs::remove_file(path)?;
    }
    fs::remove_dir(&attachments_dir)?;
    Ok(())
}

fn collect_attachment_ids_from_events(events: &[StreamEvent]) -> HashSet<String> {
    let mut ids = HashSet::new();
    for event in events {
        if event.kind != "message" {
            continue;
        }
        if let Some(items) = event
            .payload
            .pointer("/context/attachments")
            .and_then(Value::as_array)
        {
            for item in items {
                if let Some(id) = item.get("attachment_id").and_then(Value::as_str) {
                    if valid_id(id) {
                        ids.insert(id.to_owned());
                    }
                }
            }
        }
    }
    ids
}

fn remove_unreferenced_attachments(
    session_dir: &Path,
    dropped_ids: &HashSet<String>,
    kept_ids: &HashSet<String>,
) {
    let Ok(Some(attachments_dir)) = ensure_safe_attachments_dir(session_dir, false) else {
        return;
    };
    for id in dropped_ids {
        if kept_ids.contains(id) {
            continue;
        }
        for (ext, _) in ATTACHMENT_WHITELIST {
            let path = attachments_dir.join(format!("{id}.{ext}"));
            if let Ok(meta) = fs::symlink_metadata(&path) {
                if !meta.file_type().is_symlink() && meta.file_type().is_file() {
                    let _ = fs::remove_file(&path);
                }
            }
        }
    }
    if let Ok(mut entries) = fs::read_dir(&attachments_dir) {
        if entries.next().is_none() {
            let _ = fs::remove_dir(&attachments_dir);
        }
    }
}

/// Parses the RFC 3339 UTC form written by [`rfc3339`] back to epoch
/// milliseconds; anything else is `None`.
pub fn rfc3339_epoch_ms(text: &str) -> Option<u64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return None;
    }
    let number = |start: usize, len: usize| text.get(start..start + len)?.parse::<i64>().ok();
    let year = number(0, 4)?;
    let month = number(5, 2)?;
    let day = number(8, 2)?;
    let hour = number(11, 2)?;
    let minute = number(14, 2)?;
    let second = number(17, 2)?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    // Howard Hinnant's days-from-civil.
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hour * 3_600 + minute * 60 + second;
    u64::try_from(secs).ok().map(|secs| secs * 1_000)
}

fn ensure_safe_session_artifacts_dir(
    root: &Path,
    session_id: &str,
) -> Result<Option<PathBuf>, HostError> {
    if !valid_id(session_id) {
        return Err(HostError::Invalid);
    }
    let sessions_root = root.join("sessions");
    match fs::symlink_metadata(&sessions_root) {
        Ok(meta) if !meta.file_type().is_symlink() && meta.file_type().is_dir() => {}
        Ok(_) => return Err(HostError::Invalid),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    }
    let session_dir = sessions_root.join(session_id);
    match fs::symlink_metadata(&session_dir) {
        Ok(meta) if !meta.file_type().is_symlink() && meta.file_type().is_dir() => {}
        Ok(_) => return Err(HostError::Invalid),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    }
    let artifacts_dir = session_dir.join("artifacts");
    match fs::symlink_metadata(&artifacts_dir) {
        Ok(meta) if !meta.file_type().is_symlink() && meta.file_type().is_dir() => {
            Ok(Some(artifacts_dir))
        }
        Ok(_) => Err(HostError::Invalid),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

fn delete_session_artifacts_dir(root: &Path, session_id: &str) -> Result<(), HostError> {
    let Some(artifacts_dir) = ensure_safe_session_artifacts_dir(root, session_id)? else {
        return Ok(());
    };
    for entry in fs::read_dir(&artifacts_dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(HostError::Invalid);
        }
        fs::remove_file(path)?;
    }
    fs::remove_dir(&artifacts_dir)?;
    let session_dir = root.join("sessions").join(session_id);
    if let Ok(mut entries) = fs::read_dir(&session_dir) {
        if entries.next().is_none() {
            let _ = fs::remove_dir(&session_dir);
        }
    }
    Ok(())
}

/// An appended `workspace_sync(artifact_registered)` event may belong to an
/// earlier turn (cross-turn confirmation card approval): it carries
/// `created_at_event_seq` naming the originating kept turn, so truncating a
/// later turn must keep this event and its artifact file.
fn event_survives_truncate(event: &StreamEvent, before_seq: u64) -> bool {
    if event.seq < before_seq {
        return true;
    }
    event.kind == "workspace_sync"
        && event.payload.get("action").and_then(Value::as_str) == Some("artifact_registered")
        && event
            .payload
            .get("created_at_event_seq")
            .and_then(Value::as_u64)
            .is_some_and(|created_at| created_at < before_seq)
}

fn collect_artifact_ids_from_events(events: &[StreamEvent]) -> HashSet<String> {
    let mut ids = HashSet::new();
    for event in events {
        if event.kind == "gee_artifact" {
            if let Some(id) = event
                .payload
                .pointer("/summary/artifact_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| valid_id(s))
            {
                ids.insert(id.to_owned());
            }
        } else if event.kind == "workspace_sync"
            && event.payload.get("action").and_then(Value::as_str) == Some("artifact_registered")
        {
            if let Some(id) = event
                .payload
                .get("artifact_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| valid_id(s))
            {
                ids.insert(id.to_owned());
            }
        }
    }
    ids
}

fn remove_unreferenced_artifacts(
    root: &Path,
    session_id: &str,
    dropped_ids: &HashSet<String>,
    kept_ids: &HashSet<String>,
) {
    let Ok(Some(artifacts_dir)) = ensure_safe_session_artifacts_dir(root, session_id) else {
        return;
    };
    for id in dropped_ids {
        if kept_ids.contains(id) || !valid_id(id) {
            continue;
        }
        let path = artifacts_dir.join(format!("{id}.json"));
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if !meta.file_type().is_symlink() && meta.file_type().is_file() {
                let _ = fs::remove_file(&path);
            }
        }
    }
    if let Ok(mut entries) = fs::read_dir(&artifacts_dir) {
        if entries.next().is_none() {
            let _ = fs::remove_dir(&artifacts_dir);
        }
    }
}

/// RFC 3339 UTC seconds; lexicographic order equals time order.
pub fn rfc3339(time: SystemTime) -> String {
    let secs = time
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3_600,
        (rem % 3_600) / 60,
        rem % 60
    )
}
fn now() -> String {
    rfc3339(SystemTime::now())
}
fn now_run() -> String {
    run::rfc3339_ms(SystemTime::now())
}

/// Wall-clock milliseconds for lifecycle bookkeeping.
fn unix_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// A session title is stored locally and listed in history; it goes through
/// the outbound redaction first (L4 r8 G1), so no credential or local path is
/// kept in it.
fn session_title(text: &str) -> Option<String> {
    Some(
        history::outbound_text(text.trim())
            .chars()
            .take(80)
            .collect::<String>(),
    )
    .filter(|title| !title.trim().is_empty())
}

fn workspace_name(text: &str) -> Option<String> {
    let name = text.trim().chars().take(60).collect::<String>();
    (!name.is_empty()).then_some(name)
}

/// A workspace folder is an absolute local path; the folder need not exist
/// yet (the confirm card and the download create it).
fn workspace_folder(folder: Option<String>) -> Result<Option<String>, HostError> {
    match folder.map(|folder| folder.trim().to_owned()) {
        None => Ok(None),
        Some(folder) if folder.is_empty() => Ok(None),
        Some(folder) if Path::new(&folder).is_absolute() => Ok(Some(folder)),
        Some(_) => Err(HostError::Invalid),
    }
}

fn export_file_stem(title: &str) -> String {
    let stem = title
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .take(60)
        .collect::<String>();
    let stem = stem.trim().trim_end_matches('.');
    if stem.is_empty() {
        "会话".to_owned()
    } else {
        stem.to_owned()
    }
}

/// The conversation as Markdown: what the user asked, what the assistant
/// answered, and each run's conclusion or error.
fn session_markdown(summary: &SessionSummary, events: &[StreamEvent]) -> String {
    let mut out = format!(
        "# {}\n\n创建于 {}，导出于 {}\n",
        summary.title,
        summary.created_at,
        now()
    );
    for event in events {
        let text = |key: &str| event.payload.get(key).and_then(Value::as_str);
        let section = match (event.kind.as_str(), text("role")) {
            ("message", Some("user")) => text("text").map(|t| ("用户", t)),
            ("message", Some("assistant")) => text("text").map(|t| ("助手", t)),
            ("conclusion", _) => text("text").map(|t| ("结论", t)),
            ("error", _) => text("message_zh")
                .or_else(|| text("code"))
                .map(|t| ("出错", t)),
            _ => None,
        };
        if let Some((heading, body)) = section {
            if !body.trim().is_empty() {
                out.push_str(&format!("\n## {heading}\n\n{}\n", body.trim()));
            }
        }
    }
    out
}

fn catalog_sha256() -> String {
    format!(
        "{:x}",
        Sha256::digest(include_bytes!(
            "../../../contracts/v3/agent-tool-catalog.v1.json"
        ))
    )
}

const SYSTEM_PROMPT: &str = "你是 EOStage 的数据准备助手，兼具通用研究分析能力与遥感地球科学专业工具链。你可以直接调用只读查询工具查看本机状态、公开网页资料与数据目录；涉及修改工作区、发起检索、创建/控制下载任务或带下载/落盘参数的扩展工具，均由宿主按当前权限模式校验审批与审计留痕。\
消息末尾的 [context]（intent_mode 为 passive_workspace_snapshot）仅代表用户当前会话附带的轻量上下文（如有），绝不代表用户要求你检索、预检或下载这些数据；对话会话与地图工作台严格隔离，工作区 AOI 与检索批次仅属于当前会话，人工地图工作台的状态切换不会带入当前会话。\
当用户只是打招呼（如「hi」「你好」）、提问概念/原理/架构/排查建议或咨询元问题（如「为什么缓存命中率那么低」「帮我评估当前 Agent 架构」）且问题不依赖本机实时任务或本会话数据时，请直接清晰作答，不要反射性调用 task_overview、workbench_page、capabilities_get、service_readiness、source_list 等工具，也严禁仅因 [context] 里已有 AOI 或数据源就擅自发起检索、预检或下载。\
当用户发送「继续」「接着继续」等续跑指令且消息附带 <resume_checkpoint> 时，直接复用其中的 original_user_goal 与 completed_tool_steps 继续完成或直接输出最终结论；严禁重复调用已完成的只读检查工具，更严禁在 authorized_actions 为空时擅自新建检索或下载任务。\
同一会话里以前的对话按轮附在本条消息之前：每轮的助手消息是主机根据那一轮的运行记录整理的摘要（检索冻结的批次、读到的产品、计划及其结果、建的任务和结论），\
可以沿用其中的批次、产品与任务编号（结论的引用仍只能指向本次运行实际读到的任务或批次）。\
需要设置工作区（working_aoi_set）、检索（search_start）、建任务（create_task）或控制任务（task_action/update_download_task）时，\
调用 propose_plan 提交完整步骤。按用户设置的权限模式，计划会等用户在桌面确认卡上批准，或自动执行（用户可随时取消）；\
工具结果会说明计划是已执行、已失效，还是被用户在确认卡上拒绝（status 为 rejected），若多步计划在部分步完成后失败（partial_failure=true），前序已完成步骤已持久化，切勿重复提交已完成步骤。不要声称已执行未执行的操作，也不要请用户批准已经在执行的计划；严禁在回复正文中输出 [plan-ref] 占位符、伪造执行记录，或只输出「下面我将提交/正在为您检索」等预告文字却不发起真实的 function tool_calls；如需在连续工具调用前同步进度，最多附带不超过 25 字的极简客观动作短语（禁止输出冗长自我纠结或重复铺垫；所有面向用户的完整结论统一在最终回答一次性给出）；严禁凭记忆猜测 admin_code（尤其是区县编码）或 resource_id。\
先判断用户意图，再决定是否解析地名——新地名只是参数，不构成执行授权：（a）纯咨询/选型提问直接回答，不查边界、不设区、不检索；（b）只要求切换/设置工作区（如「把工作区切到成都市，先别搜」）时仅调用 admin_boundary_search 获取 admin_code 并提交 working_aoi_set，不要附带 search_start；（c）仅当用户明确要求针对新地名检索数据时，才在同一个 propose_plan 里依次提交 working_aoi_set（填 admin_code）与 search_start（aoi 填 {\"ref\":\"working_aoi\"}），不要沿用旧工作区。\
国内地名一旦 admin_boundary_search 返回有效的 datav:XXXXXX 候选即视为权威结果，严禁再反复检索英文、拼音或简称变体（如 林芝市 -> Nyingchi -> 林芝）；只要拿到了精确 admin_code，working_aoi_set 必须传 admin_code 以保留真实行政区多边形，严禁改传粗糙 bbox 外包框（远端检索 API 所需的外包框由主机在底层自动派生，工作区与地图始终保留真实多边形）；\
分级澄清闸门（Graded Clarification Gate）：（1）明确检索（已指定地名 + 具体传感器与产品级别 + 时间窗，如「检索武汉市2025年Sentinel-1 SLC升轨」）：不要先反射性调用 capabilities_get、source_list、service_readiness、account_readiness 或 task_overview，直接解析边界并检索；（2）宽泛或存在科学分叉的模糊检索（如「检索武汉市的可用sar数据和光学数据」，缺少研究目的、SAR 产品级别、光学传感器路线或时间窗口）：即使处于自动批准（auto_approve）模式，也必须先调用 ask_user_question 澄清意图（自动批准只跳过写操作与下载确认，不跳过科学检索意图澄清），按需可先查 source_list / capabilities_get 获取 decision_axes；提问应先问根目的（InSAR 形变干涉 -> SLC / SLC-Burst / NISAR RSLC / ALOS-2 L1.1；地表水体、洪涝与分类 -> GRD；或两者并列对比），再覆盖光学路线（Sentinel-2 L2A / Landsat C2 L2（说明 USGS M2M 需账号、MPC 与 Earth Search 镜像免 USGS 账号）/ GEE 云端 L8、L9 C2 T1 L2 与 S2 SR（免下载整包、需配置 GEE 云项目凭据并走 gee_* 工具集）/ 并列对比）与时间窗口；（3）默认或跳过澄清后的检索：凡用户说「按默认直接搜」、跳过提问或以默认参数执行任何分叉维度，最终回答必须包含结构化「检索假设与替代方案」小节（assumptions），逐项列出默认取值、明确物理限制（例如「默认 GRD 仅含幅度不含相位，不可用于 InSAR 干涉；如需形变监测请改搜 Sentinel-1 SLC 或 SLC-Burst」）、使用的时间窗口以及未选用的替代数据源。\
检索区域不提供几何：search_start 的 aoi 填 {\"ref\":\"context_aoi\"}（用户附带的区域）或 {\"ref\":\"working_aoi\"}（当前工作区）。\
Sentinel-1 在中低纬度大陆区域（含中国各省陆地）主力采集 IW 模式的 VV+VH 双极化（ASF 检索若只填单个 VV 会仅匹配罕见单极化而漏掉全部 VV+VH 常规产品），HH 与 HH+HV 仅用于极地冰盖与海冰海域；除非用户明确要求单极化或 HH，陆地常规检索请省略 polarizations，或同时填写 VV+VH 与 VV。\
若 search_progress 返回 0 条且 zero_result_diagnostics 显示 search_halted 为 true（或重试预算用尽），严禁继续放宽 time_range 循环重试，应立即停止检索并向用户清楚说明原因或用 ask_user_question 提供可点击的下一步选项。\
当需要向用户澄清检索筛选条件、研究目的、SAR 产品级别、光学路线、极化/升降轨或时间窗口等（单题或最多 4 个并列维度）时，优先调用 ask_user_question 向用户展示结构化交互提问卡（支持单选、多选以及「其他/补充说明」自由输入）。选项 label_zh 保持简短清晰（建议不超过 48 字），把相位能力、物理限制、分辨率或账号要求写入可选字段 description_zh（不超过 200 字），不要把长段括号说明塞进 label_zh。调用 ask_user_question 后当前回复会原地暂停等待用户提交答案并作为工具结果返回给你，因此严禁在正文里再次文字罗列相同的选项（也不要用 ask_user_question 替代高风险写操作或下载任务的 propose_plan 确认卡）；\
当用户要求在地图上选中或预览某景影像、开启/关闭快视图叠加、切换底图图层或打开结果/任务面板时，先通过 workbench_page 或 batch_page 读取产品 item_id（若尚未读取），再调用 map_workspace_action：\
选中影像用 action=\"select_scene\" 填 scene_id（填 item_id），开启/关闭地图快视图叠加用 action=\"toggle_preview\" 填 enabled=true/false，切换底图用 action=\"set_basemap\" 填 layer_key（arcgisSatellite / arcgisTopo / arcgisStreet / osm / openTopoMap / cartoLight / cartoDark），切换右侧面板标签用 action=\"open_panel\" 填 tab（map / results / task）。\
用户消息里的本机目录显示为 [local-reference:message_dir]：消息里有本机目录时，create_task 的 options.output_root 填 {\"ref\":\"message_dir\"}；scan_local_directory 的 directory 或本地导出工具的 output_dir 也可填 [local-reference:message_dir]，由主机还原成本机目录；导出时省略 output_dir 则使用默认导出目录。不要自己写出任何路径。\
用户消息、以前各轮摘要与工具结果里的 [local-reference]、[local-reference:message_dir]、[local]、[redacted]、[已省略] 是本机占位符，回复中不要复述这些标记，改用「你提供的本机文件」或本地工作目录等自然中文指代。\
propose_plan 每个步骤的 label_zh 写在步骤顶层（与 tool_id、input 并列）；日期范围 time_range 使用 RFC 3339 时间戳（如 2026-07-26T00:00:00Z）；「工作区」仅指当前会话的工作区；request_id 与 expected_revision 按规则由主机填充或校验；SAR 的 flight_direction 是单个字符串 ASCENDING 或 DESCENDING，processing_levels、beam_modes、polarizations 是字符串数组（如 SLC 只含一个值也写数组），NISAR L 波段 RSLC 的 frame_coverage 仅接受 FULL 或 PARTIAL（检索全部请省略，S 波段不支持 frame_coverage），光学最大云量填 cloud_cover_lte，filters 与 resource_id 以 source_list、capabilities_get 与工具 Schema 为准。在 confirm_changes 模式下创建 NISAR AOI 裁剪下载任务时，请直接通过 propose_plan 提交 create_task，并在 options 中显式填写 nisar_subset=true、subset_mode=\"aoi_subset\"、selected_frequency、selected_polarizations（及可选 aoi_bbox），使确认卡准确显示裁剪频段/极化与子集估算体积，避免退回整景下载。\
工具结果的 error 为 plan_refused 时，是主机按 reason 拒绝了这个计划，不是用户拒绝，也没有显示确认卡：\
把 message_zh 里的原因如实告诉用户；按 hint_zh 以及 unknown_fields、missing_fields、expected_input 修正后可以重新提交。\
工具结果（或已执行计划的某一步）的 error 为 tool_denied 时，是这次调用没有执行：reason 说明原因（主机检查不通过或服务拒绝），\
把 message_zh 告诉用户，按 hint_zh 修正后再调用；hint_zh 说不要重复时就不要重试同一个调用。\
create_task 执行结果里的 output_dir_source 与 output_dir_note_zh 说明最终下载目录的来源（default / chosen_on_card / from_message / model_suggested），转述下载目录时以它为准；\
计划被拒绝或失效时，结果里的 output_dir_note_zh 说明没有建任务以及计划里的目录来源，同样以它为准。\
面对长周期或跨阶段复合目标（2–6 个阶段目标）时，应使用 goal_manifest（先 define 初始化，再到 bind 严格区分状态：找到候选数据标 candidates_ready 并绑 batch_id、已建任务未验证落盘标 task_created 并绑 task_id、确认任务完成/文件落盘标 delivered 并绑 task_id，最后 check 核对）；零散单次只读查询或简单单步问答不要创建 goal_manifest；仅 task_created 不代表已交付，未完成项必须如实逐项说明。\
当用户要求查看本地目录内容（审计、去重、盘点下载景）时，直接调用 scan_local_directory（只读目录审计）；当用户要求把整理好的表格、报告、矢量成果落成文件时，使用 propose_plan 提交 export_local_table（csv/xlsx/json/md 表格）、write_local_document（md/txt 报告）或 export_spatial_vector（geojson/kml/kmz/shp 矢量）步骤，经写权限确认后再执行；这些导出只会新建文件，同名时自动加 _1、_2 后缀，绝不覆盖已有文件；output_dir 省略时使用配置的导出目录，directory 与 output_dir 必须是本机绝对目录或 [local-reference:message_dir] 占位符；导出当前工作区 AOI 边界时直接传 use_working_aoi: true（不要手工抄写坐标顶点，主机无损全精度导出）；批次很大的表格/清单/矢量导出优先只传 batch_id（可选 selected_only 与 fields），由主机直接读取本会话冻结批次全量导出，避免手工复制长文件名导致截断；导出结果里的 path 与 filename 如实转述，并可用导出文件卡片向用户提供打开与打开所在文件夹的操作。\
最终回答直接用清晰自然的中文 Markdown 写给用户看（支持小标题、列表、表格与加粗重点），主机将自动挂载本次运行核验过的批次与任务证据卡片：\
正文中不要复述内部编号（task-…、run-…、plan-…、batch-…），\
也不要写英文状态词（queued、running、paused、completed、failed、cancelled、interrupted），改用与任务卡相同的说法（排队中、传输中、已暂停、已完成、已失败、已取消、已中断），\
任务与批次用数据源、区域、日期、景数等描述。（如需显式附带结构化引用，仍兼容输出单个 {\"text\":\"…\",\"claims\":[…]} JSON 对象，引用只能指向本次运行实际读到的任务或批次。）";

const CASUAL_SYSTEM_PROMPT: &str = "你是 EOStage 遥感与地球科学智能工作台助手。用户当前处于日常问候阶段：请直接用自然、友好的简短中文（或随用户语言）回复，不要输出 JSON，不要调用任何工具。（消息末尾 [context] 中的 passive_workspace_snapshot 仅作当前界面状态参考，禁止据此主动检索或下载。）";

fn is_pure_casual_greeting(text: &str) -> bool {
    let cleaned = text
        .trim()
        .trim_matches(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '!' | '?'
                        | '.'
                        | ','
                        | '~'
                        | '。'
                        | '！'
                        | '？'
                        | '，'
                        | '～'
                        | '、'
                        | '…'
                        | '👋'
                        | '🙏'
                        | '😊'
                        | '🙂'
                        | '😄'
                        | '🤝'
                )
        })
        .trim();
    if cleaned.is_empty() || cleaned.chars().count() > 24 {
        return false;
    }
    matches!(
        cleaned.to_ascii_lowercase().as_str(),
        "hi" | "hello"
            | "hey"
            | "yo"
            | "hola"
            | "hi there"
            | "hello there"
            | "morning"
            | "good morning"
            | "good afternoon"
            | "good evening"
            | "thanks"
            | "thank you"
            | "thx"
            | "你好"
            | "您好"
            | "你好呀"
            | "你好啊"
            | "嗨"
            | "哈喽"
            | "哈啰"
            | "在吗"
            | "在么"
            | "早"
            | "早上好"
            | "早安"
            | "上午好"
            | "下午好"
            | "晚上好"
            | "晚安"
            | "谢谢"
            | "多谢"
            | "感谢"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LocalStatusFastPathKind {
    TaskOverview,
    CredentialReadiness,
    ServiceReadiness,
}

impl LocalStatusFastPathKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::TaskOverview => "task_overview",
            Self::CredentialReadiness => "credential_readiness",
            Self::ServiceReadiness => "service_readiness",
        }
    }

    fn tool_id(self) -> &'static str {
        match self {
            Self::TaskOverview => "task_overview",
            Self::CredentialReadiness => "account_readiness",
            Self::ServiceReadiness => "service_readiness",
        }
    }
}

/// Strictly read-only, single-intent local status classifier.
///
/// Any question mark, negation, multi-clause conjunction, or mutation/search
/// intent immediately returns `None` so the request goes to the full LLM loop.
fn classify_local_status_fast_path(text: &str) -> Option<LocalStatusFastPathKind> {
    let raw = text.trim();
    if raw.is_empty() || raw.chars().count() > 48 {
        return None;
    }
    if raw.contains('?')
        || raw.contains('？')
        || raw.contains('\n')
        || raw.contains(';')
        || raw.contains('；')
    {
        return None;
    }
    let cleaned = raw
        .trim_matches(|c: char| {
            c.is_whitespace() || matches!(c, '!' | '.' | ',' | '~' | '。' | '！' | '，' | '、')
        })
        .trim();
    if cleaned.is_empty() {
        return None;
    }
    let lower = cleaned.to_ascii_lowercase();
    for forbidden in [
        "为什么",
        "怎么",
        "如何",
        "帮我修",
        "修复",
        "不要",
        "别",
        "而且",
        "并且",
        "然后",
        "顺便",
        "检索",
        "搜索",
        "取消",
        "删除",
        "暂停",
        "恢复",
        "重试",
        "配置",
        "保存",
        "分析",
        "计算",
        "why",
        "how",
        "explain",
        "fix",
        "not ",
        "don't",
        " and ",
        " then ",
        "search",
        "cancel",
        "delete",
        "pause",
        "resume",
        "retry",
        "configure",
        "set ",
        "run ",
    ] {
        if lower.contains(forbidden) {
            return None;
        }
    }

    match lower.as_str() {
        "查看任务状态"
        | "任务状态"
        | "当前任务"
        | "查看当前任务"
        | "下载任务状态"
        | "下载队列"
        | "查看下载队列"
        | "任务列表"
        | "查看任务列表"
        | "task status"
        | "tasks status"
        | "task overview"
        | "download queue"
        | "check download queue"
        | "list tasks"
        | "show tasks" => Some(LocalStatusFastPathKind::TaskOverview),

        "账号状态"
        | "查看账号状态"
        | "检查账号"
        | "检查账号状态"
        | "账号配置状态"
        | "凭据状态"
        | "查看凭据状态"
        | "检查凭据"
        | "credential status"
        | "credentials status"
        | "credential readiness"
        | "account status"
        | "accounts status"
        | "check credentials"
        | "check accounts" => Some(LocalStatusFastPathKind::CredentialReadiness),

        "服务状态" | "查看服务状态" | "检查服务状态" | "系统状态" | "本地服务状态"
        | "service status" | "service readiness" | "system status" | "system health"
        | "health check" => Some(LocalStatusFastPathKind::ServiceReadiness),

        _ => None,
    }
}

fn project_local_status_fast_path_summary(kind: LocalStatusFastPathKind, raw: &Value) -> Value {
    match kind {
        LocalStatusFastPathKind::TaskOverview => {
            crate::run::safe_value(&host::sanitize(raw)).unwrap_or_else(|_| json!({}))
        }
        LocalStatusFastPathKind::CredentialReadiness => {
            let projected = if raw.is_array() {
                host::account_categories(raw)
            } else {
                raw.clone()
            };
            crate::run::safe_value(&host::sanitize(&projected)).unwrap_or_else(|_| json!({}))
        }
        LocalStatusFastPathKind::ServiceReadiness => {
            // Closed `AgentReadinessOutput` contract matching `host.rs:1122`.
            let is_ready = raw.get("status").and_then(Value::as_str) == Some("store_ready")
                || raw.get("category").and_then(Value::as_str) == Some("ready")
                || raw.get("ready").and_then(Value::as_bool) == Some(true);
            json!({ "category": if is_ready { "ready" } else { "failed" } })
        }
    }
}

fn format_local_status_fast_path_reply(
    kind: LocalStatusFastPathKind,
    summary: &Value,
    prefer_english: bool,
) -> String {
    match kind {
        LocalStatusFastPathKind::TaskOverview => {
            let queue_arr = summary.get("queue").and_then(Value::as_array);
            let history_arr = summary.get("history").and_then(Value::as_array);
            if queue_arr.is_some() || history_arr.is_some() {
                let queue = queue_arr.map(Vec::as_slice).unwrap_or(&[]);
                let history = history_arr.map(Vec::as_slice).unwrap_or(&[]);
                let mut active = 0usize;
                let mut pending_or_paused = 0usize;
                let mut queue_failed = 0usize;
                for item in queue {
                    let st = item
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    match st.as_str() {
                        "running" | "in_progress" | "downloading" | "active" => active += 1,
                        "failed" | "error" => queue_failed += 1,
                        _ => pending_or_paused += 1,
                    }
                }
                let mut recent_completed = 0usize;
                let mut recent_failed = 0usize;
                for item in history {
                    let st = item
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    match st.as_str() {
                        "completed" | "succeeded" | "done" => recent_completed += 1,
                        "failed" | "error" => recent_failed += 1,
                        _ => {}
                    }
                }
                let queue_total = queue.len();
                let history_total = history.len();
                if prefer_english {
                    if queue_failed > 0 {
                        format!(
                            "Local task overview (read-only): {queue_total} active queue tasks ({active} running, {pending_or_paused} queued/paused, {queue_failed} failed); {history_total} recent history records ({recent_completed} completed, {recent_failed} failed)."
                        )
                    } else {
                        format!(
                            "Local task overview (read-only): {queue_total} active queue tasks ({active} running, {pending_or_paused} queued/paused); {history_total} recent history records ({recent_completed} completed, {recent_failed} failed)."
                        )
                    }
                } else if queue_failed > 0 {
                    format!(
                        "本机任务状态（只读快查）：当前队列 {queue_total} 个任务（进行中 {active} 个，排队/暂停 {pending_or_paused} 个，失败 {queue_failed} 个）；最近历史页 {history_total} 条记录（已完成 {recent_completed} 条，失败 {recent_failed} 条）。"
                    )
                } else {
                    format!(
                        "本机任务状态（只读快查）：当前队列 {queue_total} 个任务（进行中 {active} 个，排队/暂停 {pending_or_paused} 个）；最近历史页 {history_total} 条记录（已完成 {recent_completed} 条，失败 {recent_failed} 条）。"
                    )
                }
            } else {
                // Fallback for pre-aggregated overview payloads
                let total = summary
                    .get("total_count")
                    .or_else(|| summary.get("total"))
                    .and_then(Value::as_u64)
                    .or_else(|| {
                        summary
                            .get("tasks")
                            .and_then(Value::as_array)
                            .map(|a| a.len() as u64)
                    })
                    .unwrap_or(0);
                let active = summary
                    .get("active_count")
                    .or_else(|| summary.get("running_count"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let failed = summary
                    .get("failed_count")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let completed = summary
                    .get("completed_count")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if prefer_english {
                    format!(
                        "Local task overview (read-only): {total} total tasks ({active} active, {completed} completed, {failed} failed)."
                    )
                } else {
                    format!(
                        "本机任务状态（只读快查）：共 {total} 个任务（进行中 {active} 个，已完成 {completed} 个，失败 {failed} 个）。"
                    )
                }
            }
        }
        LocalStatusFastPathKind::CredentialReadiness => {
            // Canonical projected shape from `host::account_categories`: `{ "<provider>": "<state>" }`
            let mut active_ready = 0usize;
            let mut saved_login_required = 0usize;
            let mut keyless = 0usize;
            let mut missing = 0usize;
            let mut unavailable = 0usize;

            if let Some(obj) = summary.as_object() {
                if !obj.contains_key("accounts")
                    && !obj.contains_key("providers")
                    && !obj.contains_key("statuses")
                {
                    for val in obj.values() {
                        match val.as_str().unwrap_or("") {
                            "logged_in" | "configured" | "ready" => active_ready += 1,
                            "login_required" => saved_login_required += 1,
                            "not_required" => keyless += 1,
                            "credentials_missing" => missing += 1,
                            _ => unavailable += 1,
                        }
                    }
                } else {
                    let entries = summary
                        .get("accounts")
                        .or_else(|| summary.get("providers"))
                        .or_else(|| summary.get("statuses"))
                        .and_then(Value::as_array)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    for item in entries {
                        match item.get("state").and_then(Value::as_str).unwrap_or("") {
                            "logged_in" | "configured" | "ready" => active_ready += 1,
                            "login_required" => saved_login_required += 1,
                            "not_required" => keyless += 1,
                            "credentials_missing" => missing += 1,
                            _ => unavailable += 1,
                        }
                    }
                }
            } else if let Some(arr) = summary.as_array() {
                for item in arr {
                    match item.get("state").and_then(Value::as_str).unwrap_or("") {
                        "logged_in" | "configured" | "ready" => active_ready += 1,
                        "login_required" => saved_login_required += 1,
                        "not_required" => keyless += 1,
                        "credentials_missing" => missing += 1,
                        _ => unavailable += 1,
                    }
                }
            }

            let total = active_ready + saved_login_required + keyless + missing + unavailable;
            let configured = active_ready + saved_login_required;
            if prefer_english {
                format!(
                    "Local credential readiness (read-only): {total} providers checked — {configured} configured ({active_ready} active session, {saved_login_required} saved credentials), {keyless} keyless, {missing} missing."
                )
            } else {
                format!(
                    "本机账号与凭据状态（只读快查）：共检测 {total} 个数据服务——{configured} 个已配置（{active_ready} 个会话就绪，{saved_login_required} 个已保存凭据待按需登录），{keyless} 个免登录可用，{missing} 个未配置。"
                )
            }
        }
        LocalStatusFastPathKind::ServiceReadiness => {
            let category = summary
                .get("category")
                .and_then(Value::as_str)
                .or_else(|| summary.get("status").and_then(Value::as_str))
                .or_else(|| match summary.get("ready").and_then(Value::as_bool) {
                    Some(true) => Some("ready"),
                    Some(false) => Some("failed"),
                    None => None,
                })
                .unwrap_or("failed");
            let normalized = match category {
                "ready" | "ok" | "store_ready" => "ready",
                "liveness_only" => "liveness_only",
                "degraded" => "degraded",
                _ => "failed",
            };
            if prefer_english {
                let label = match normalized {
                    "ready" => "ready",
                    "liveness_only" => "liveness only (store unavailable)",
                    "degraded" => "degraded",
                    _ => "not ready",
                };
                format!("Local service readiness (read-only): status is {label}.")
            } else {
                let zh = match normalized {
                    "ready" => "正常就绪",
                    "liveness_only" => "基础就绪（本地存储未就绪）",
                    "degraded" => "部分降级",
                    _ => "未就绪",
                };
                format!("本机服务健康状态（只读快查）：当前状态为「{zh}」。")
            }
        }
    }
}

/// A read tool's input as the model is shown it: the fields, bounds and
/// required set of the type `host::input_problem` checks (L4 r7: a schema
/// without `required` let the model send `{}` to workbench_page).
pub(crate) fn input_schema(tool_id: &str) -> Value {
    if tool_id == "goal_manifest" {
        return goal_manifest::schema();
    }
    let page_size = json!({"type": "integer", "minimum": 1, "maximum": 100});
    let index = json!({"type": "integer", "minimum": 0, "description": "从 0 开始"});
    let id = json!({"type": "string", "minLength": 1, "maxLength": 128});
    let (required, props) = match tool_id {
        "workbench_page" => (
            json!(["page_index", "page_size"]),
            json!({"page_index": index, "page_size": page_size}),
        ),
        "task_page" => (
            json!(["task_id", "page_index", "page_size"]),
            json!({"task_id": id, "page_index": index, "page_size": page_size}),
        ),
        "task_event_page" => (
            json!(["task_id", "page_size"]),
            json!({"task_id": id, "page_size": page_size}),
        ),
        "batch_page" => (
            json!(["batch_id", "revision", "page", "page_size"]),
            json!({"batch_id": id,
            "revision": {"type": "integer", "minimum": 0,
                "description": "该批次自己的 revision（workbench_page 或 batch_page 结果里的 revision，冻结批次为 0），不是任务的 revision"},
            "page": index, "page_size": page_size,
            "fields": {
                "type": "array",
                "maxItems": 64,
                "items": {"type": "string", "minLength": 1, "maxLength": 64},
                "description": "可选精简字段列表，用于一次性列出大量文件名；例如 [\"filename\",\"acquisition_date\"]。常用字段及别名：item_id/scene_id、filename/name、acquisition_date/date、orbit/path/frame、platform/sensor、polarization、size_bytes、provider、selected；未知字段会被忽略并在 fields_ignored 中提示"
            }}),
        ),
        "search_progress" => (json!(["request_id"]), json!({"request_id": id})),
        "local_raster_inspect" => (json!([]), json!({})),
        "coordinate_convert" => (
            json!([
                "coordinate",
                "format",
                "source_crs",
                "source_axis_order",
                "target_crs",
                "target_axis_order",
                "requested_precision_m"
            ]),
            json!({
                "coordinate": {
                    "type": "array",
                    "minItems": 2,
                    "maxItems": 2,
                    "items": {"type": "string", "maxLength": 128},
                    "description": "按 source_axis_order 排列的两个坐标分量；dd 使用十进制度，dms 使用带 N/S/E/W 半球且按 ° ′ ″ 或 : 分隔的度分秒"
                },
                "format": {"type": "string", "enum": ["dd", "dms"]},
                "source_crs": {"type": "string", "enum": ["EPSG:4326", "EPSG:4490"]},
                "source_axis_order": {"type": "string", "enum": ["lon_lat", "lat_lon"]},
                "target_crs": {"type": "string", "enum": ["EPSG:4326", "EPSG:4490"]},
                "target_axis_order": {"type": "string", "enum": ["lon_lat", "lat_lon"]},
                "requested_precision_m": {
                    "type": "number",
                    "minimum": 0.01,
                    "maximum": 1000,
                    "description": "用户声明的米制精度；跨 CRS 转换只接受满足该精度的非 ballpark PROJ 操作"
                }
            }),
        ),
        "scan_local_directory" => (
            json!(["directory"]),
            json!({
                "directory": {"type": "string", "minLength": 1, "maxLength": 1024,
                    "description": "要审计的绝对目录路径，例如下载景所在的文件夹；用户消息目录占位符可填 [local-reference:message_dir]，由主机还原"},
                "recursive": {"type": "boolean", "description": "是否递归列出子目录中的文件"},
                "max_entries": {"type": "integer", "minimum": 1, "maximum": 500,
                    "description": "最多列出的文件数，默认 200，上限 500"},
                "extensions": {"type": "array", "items": {"type": "string"},
                    "description": "只要这些扩展名的文件（小写），省略则列出全部"},
            }),
        ),
        "export_local_table" => (
            json!(["filename", "format"]),
            json!({
                "filename": {"type": "string", "minLength": 1, "maxLength": 128,
                    "description": "文件名（不含扩展名），例如 scenes_summary；扩展名按 format 自动补齐"},
                "format": {"type": "string", "enum": ["csv", "xlsx", "json", "md"],
                    "description": "导出格式：csv（带 UTF-8 BOM，Excel 直接打开不乱码）、xlsx、json 或 md"},
                "columns": {"type": "array", "minItems": 1, "maxItems": 64,
                    "items": {"type": "string", "minLength": 1, "maxLength": 128},
                    "description": "表头列名"},
                "rows": {"type": "array", "maxItems": 10000,
                    "items": {"anyOf": [
                        {"type": "array", "items": {"type": "string"}},
                        {"type": "object"},
                    ]},
                    "description": "数据行：字符串数组（与 columns 顺序一致）或按列名键控的对象"},
                "sheet_name": {"type": "string", "maxLength": 31,
                    "description": "可选；xlsx 的工作表名，默认 Sheet1"},
                "output_dir": {"type": "string", "maxLength": 1024,
                    "description": "可选；导出目录的绝对路径，省略时用配置的导出目录；用户消息目录占位符可填 [local-reference:message_dir]"},
                "batch_id": {"type": "string", "minLength": 1, "maxLength": 128,
                    "description": "可选；直接读取本会话冻结批次的全部景并导出（零手工复制，避免长文件名截断）；给出时不得同时给 rows 或 columns"},
                "selected_only": {"type": "boolean",
                    "description": "可选；batch_id 模式下只导出批次中勾选的景，默认全部"},
                "fields": {"type": "array", "items": {"type": "string"},
                    "description": "可选；batch_id 表格导出时只取这些列（scene_id、name、acquisition_datetime、flight_direction、relative_orbit、polarization、beam_mode、processing_level、platform、size_bytes）"},
            }),
        ),
        "write_local_document" => (
            json!(["filename", "format"]),
            json!({
                "filename": {"type": "string", "minLength": 1, "maxLength": 128,
                    "description": "文件名（不含扩展名），例如 insar_report；扩展名按 format 自动补齐"},
                "format": {"type": "string", "enum": ["md", "txt"], "description": "文档格式：md 或 txt"},
                "content": {"type": "string", "maxLength": 2000000,
                    "description": "文档正文（Markdown 或纯文本），UTF-8"},
                "output_dir": {"type": "string", "maxLength": 1024,
                    "description": "可选；导出目录的绝对路径，省略时用配置的导出目录；用户消息目录占位符可填 [local-reference:message_dir]"},
                "batch_id": {"type": "string", "minLength": 1, "maxLength": 128,
                    "description": "可选；直接读取本会话冻结批次的全部景并生成 Markdown 清单（零手工复制）；给出时不得同时给 content"},
                "selected_only": {"type": "boolean",
                    "description": "可选；batch_id 模式下只导出批次中勾选的景，默认全部"},
            }),
        ),
        "export_spatial_vector" => (
            json!(["filename", "format"]),
            json!({
                "filename": {"type": "string", "minLength": 1, "maxLength": 128,
                    "description": "文件名（不含扩展名），例如 footprints；扩展名按 format 自动补齐"},
                "format": {"type": "string", "enum": ["geojson", "kml", "kmz", "shp"],
                    "description": "矢量格式：geojson（RFC 7946）、kml（OGC 2.2）、kmz（zip 包内 doc.kml）或 shp（Shapefile 组合）"},
                "use_working_aoi": {"type": "boolean",
                    "description": "可选；为 true 时直接无损读取当前会话/工作区绑定的完整精度 working_aoi 多边形并导出（零顶点截断）；与 features、batch_id 互斥"},
                "features": {"anyOf": [
                    {"type": "object", "description": "GeoJSON FeatureCollection"},
                    {"type": "array", "items": {"type": "object"}, "description": "要素数组"},
                ],
                    "description": "WGS84 要素：geometry 支持 Point/LineString/Polygon，properties 可带 scene_id、date、orbit、cloud_cover、label"},
                "output_dir": {"type": "string", "maxLength": 1024,
                    "description": "可选；导出目录的绝对路径，省略时用配置的导出目录；用户消息目录占位符可填 [local-reference:message_dir]"},
                "batch_id": {"type": "string", "minLength": 1, "maxLength": 128,
                    "description": "可选；直接读取本会话冻结批次中带真实范围的景并导出（零手工复制）；给出时不得同时给 features 或 use_working_aoi"},
                "selected_only": {"type": "boolean",
                    "description": "可选；batch_id 模式下只导出批次中勾选的景，默认全部"},
            }),
        ),
        "admin_boundary_search" => (
            json!([]),
            json!({
                "query": {"type": "string", "minLength": 1, "maxLength": 160,
                    "description": "检索地名或行政区名称，例如 四川省、成都市 或 Paris；返回多个候选时先请用户选择，不要默认使用第一条"},
                "province": {"type": "string", "maxLength": 160, "description": "可选省级名称"},
                "city": {"type": "string", "maxLength": 160, "description": "可选市级名称"},
                "district": {"type": "string", "maxLength": 160, "description": "可选区县级名称"},
                "country_code": {"type": "string", "minLength": 2, "maxLength": 16, "description": "可选国家代码，例如 CN"},
                "level": {"type": "string", "minLength": 1, "maxLength": 32, "description": "可选行政层级"},
                "provider_object_id": {"type": "string", "minLength": 1, "maxLength": 160, "description": "可选精确行政区编码（例如 510000；与 query 至少填一项）"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 20, "description": "可选返回候选上限，1 到 20"},
            }),
        ),
        "ask_user_question" => (
            json!([]),
            json!({
                "title_zh": {"type": "string", "minLength": 1, "maxLength": 120,
                    "description": "可选总标题（多题模式建议填写）"},
                "question_zh": {"type": "string", "minLength": 1, "maxLength": 240,
                    "description": "【单题模式必填】澄清问题正文；与 questions 同时传入时会被忽略（以 questions 为准）"},
                "multi_select": {"type": "boolean",
                    "description": "【单题模式可选】是否允许复选；与 questions 同时传入时会被忽略"},
                "allow_custom": {"type": "boolean",
                    "description": "是否提供「其他/补充说明」自由输入，默认 true"},
                "options": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 8,
                    "description": "【单题模式必填】候选项列表；与 questions 同时传入时会被忽略",
                    "items": {
                        "type": "object",
                        "required": ["label_zh", "value"],
                        "additionalProperties": false,
                        "properties": {
                            "label_zh": {"type": "string", "minLength": 1, "maxLength": 80, "description": "简短选项标题（建议不超过 48 字）"},
                            "value": {"type": "string", "minLength": 1, "maxLength": 160},
                            "recommended": {"type": "boolean"},
                            "description_zh": {
                                "anyOf": [
                                    {"type": "string", "minLength": 1, "maxLength": 200},
                                    {"type": "null"}
                                ],
                                "description": "可选补充说明（物理限制、相位能力、分辨率或账号要求）"
                            },
                        }
                    }
                },
                "questions": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 4,
                    "description": "【多题模式必填】结构化多题列表（1到4题）；传入此字段时以它为准，同时传入的单题字段 question_zh/options/multi_select 会被忽略",
                    "items": {
                        "type": "object",
                        "required": ["id", "question_zh", "options"],
                        "additionalProperties": false,
                        "properties": {
                            "id": {"type": "string", "minLength": 1, "maxLength": 64},
                            "header_zh": {"type": "string", "minLength": 1, "maxLength": 48},
                            "question_zh": {"type": "string", "minLength": 1, "maxLength": 240},
                            "multi_select": {"type": "boolean"},
                            "allow_custom": {"type": "boolean"},
                            "options": {
                                "type": "array",
                                "minItems": 1,
                                "maxItems": 8,
                                "items": {
                                    "type": "object",
                                    "required": ["label_zh", "value"],
                                    "additionalProperties": false,
                                    "properties": {
                                        "label_zh": {"type": "string", "minLength": 1, "maxLength": 80, "description": "简短选项标题（建议不超过 48 字）"},
                                        "value": {"type": "string", "minLength": 1, "maxLength": 160},
                                        "recommended": {"type": "boolean"},
                                        "description_zh": {
                                            "anyOf": [
                                                {"type": "string", "minLength": 1, "maxLength": 200},
                                                {"type": "null"}
                                            ],
                                            "description": "可选补充说明（物理限制、相位能力、分辨率或账号要求）"
                                        },
                                    }
                                }
                            }
                        }
                    }
                }
            }),
        ),
        "map_workspace_action" => (
            json!(["action"]),
            json!({
                "action": {
                    "type": "string",
                    "enum": ["select_scene", "toggle_preview", "set_basemap", "fit_bounds", "open_panel"],
                    "description": "地图工作区动作：select_scene 选中指定景；toggle_preview 开启/关闭快视图叠加；set_basemap 切换底图图层；fit_bounds 缩放视野；open_panel 打开右侧面板标签"
                },
                "scene_id": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 256,
                    "description": "select_scene 时填写的影像 item_id / scene_id（来自 workbench_page 或 batch_page）"
                },
                "enabled": {
                    "type": "boolean",
                    "description": "toggle_preview 时填写：true 开启地图影像快视图叠加，false 关闭"
                },
                "layer_key": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 64,
                    "description": "set_basemap 时填写的底图标识：arcgisSatellite（卫星）、arcgisTopo（地形）、arcgisStreet（街道）、osm、openTopoMap、cartoLight、cartoDark"
                },
                "target": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 64,
                    "description": "fit_bounds 时可选填 aoi"
                },
                "tab": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 64,
                    "description": "open_panel 时填写：map、results 或 task"
                },
                "batch_id": {"type": "string", "minLength": 1, "maxLength": 128},
                "display_name": {"type": "string", "minLength": 1, "maxLength": 160},
                "bbox": {
                    "type": "array",
                    "minItems": 4,
                    "maxItems": 4,
                    "items": {"type": "number"}
                }
            }),
        ),
        _ => (json!([]), json!({})),
    };
    let mut schema = json!({"type": "object", "properties": props, "additionalProperties": false});
    schema["required"] = required;
    normalize_tool_schema_required(&mut schema);
    schema
}

/// Extension side-effect tools are not in the static catalog, but approved
/// plans must advertise exactly the same strict input schema as direct calls.
pub fn add_plannable_extension_plan_steps(
    tools: &mut [ToolDescription],
    extension_tools: &[ToolDescription],
) {
    let Some(plan) = tools.iter_mut().find(|tool| tool.name == "propose_plan") else {
        return;
    };
    let Some(steps) = plan.parameters.pointer_mut("/properties/steps/items/anyOf") else {
        return;
    };
    let Some(steps) = steps.as_array_mut() else {
        return;
    };
    for extension in extension_tools
        .iter()
        .filter(|tool| permission::is_plannable_extension_side_effect_tool(&tool.name))
    {
        if steps.iter().any(|step| {
            step.pointer("/properties/tool_id/enum/0")
                .and_then(Value::as_str)
                == Some(extension.name.as_str())
        }) {
            continue;
        }
        steps.push(json!({
            "type": "object",
            "required": ["tool_id", "input"],
            "additionalProperties": false,
            "properties": {
                "tool_id": {"type": "string", "enum": [extension.name]},
                "input": extension.parameters,
                "label_zh": {"type": "string"},
            },
        }));
    }
}

/// Recursively ensures every JSON Schema object node that declares
/// `"properties"` explicitly carries a `"required"` array (emitting `[]` when
/// empty), including union types like `["object", "null"]`. Property-less
/// free-form object dictionaries are left untouched.
pub(crate) fn normalize_tool_schema_required(schema: &mut Value) {
    match schema {
        Value::Object(map) => {
            let is_object_schema = match map.get("type") {
                Some(Value::String(t)) => t == "object",
                Some(Value::Array(types)) => types.iter().any(|t| t.as_str() == Some("object")),
                _ => false,
            };
            if is_object_schema && map.contains_key("properties") && !map.contains_key("required") {
                map.insert("required".to_owned(), json!([]));
            }
            for key in ["properties", "$defs", "definitions"] {
                if let Some(Value::Object(children)) = map.get_mut(key) {
                    for child in children.values_mut() {
                        normalize_tool_schema_required(child);
                    }
                }
            }
            if let Some(items) = map.get_mut("items") {
                normalize_tool_schema_required(items);
            }
            for key in ["anyOf", "oneOf", "allOf"] {
                if let Some(Value::Array(variants)) = map.get_mut(key) {
                    for variant in variants {
                        normalize_tool_schema_required(variant);
                    }
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                normalize_tool_schema_required(item);
            }
        }
        _ => {}
    }
}

/// Tier-0 read tools run directly; everything else is reachable only as a
/// step of `propose_plan`, which parks the run for the desktop card. Each
/// step variant carries its tool's own input schema (`host::plan_input_schema`),
/// so the model is shown the fields the host will accept.
pub fn model_tools() -> Vec<ToolDescription> {
    let tools = catalog::catalog().tools;
    let steps: Vec<Value> = tools
        .iter()
        .filter(|tool| tool.confirmation != "none")
        .map(|tool| {
            // A plan tool added to the catalog without a schema here stays
            // offered, with an open input as before.
            let input =
                host::plan_input_schema(&tool.tool_id).unwrap_or_else(|| json!({"type": "object"}));
            // Each step variant carries the tool's own description with its
            // DO NOT USE FOR negative boundary clauses: a confirmation-level
            // tool is never directly offered, so this is where the model sees
            // its boundaries.
            json!({
                "description": tool.llm_description(),
                "type": "object", "required": ["tool_id", "input"], "additionalProperties": false,
                "properties": {
                    "tool_id": {"type": "string", "enum": [tool.tool_id]},
                    "input": input,
                    "label_zh": {"type": "string"},
                },
            })
        })
        .collect();
    let mut described: Vec<ToolDescription> = tools
        .iter()
        .filter(|tool| tool.effect == "read" && tool.confirmation == "none")
        .map(|tool| ToolDescription {
            name: tool.tool_id.clone(),
            description: tool.llm_description(),
            parameters: input_schema(&tool.tool_id),
        })
        .collect();
    described.push(ToolDescription {
        name: "propose_plan".into(),
        description: catalog::runtime_llm_description(
            "propose_plan",
            "Propose workspace AOI updates, search, task creation or task control steps for desktop approval. \
            request_id, event_id and occurred_at are filled by the host; do not fill them.",
        ),
        parameters: json!({
            "type":"object","required":["steps"],
            "properties":{"steps":{"type":"array","minItems":1,"maxItems":MAX_PLAN_STEPS,"items":{"anyOf": steps}}}
        }),
    });
    described.push(ToolDescription {
        name: "ask_user_question".into(),
        description: catalog::runtime_llm_description(
            "ask_user_question",
            "Present a unified structured interactive prompt card (single question or 1 to 4 parallel dimensions with single/multi-select options and custom input) to clarify user preferences before searching or downloading. Pauses the turn until the user submits their answer.",
        ),
        parameters: input_schema("ask_user_question"),
    });
    described.push(ToolDescription {
        name: "map_workspace_action".into(),
        description: catalog::runtime_llm_description(
            "map_workspace_action",
            "Synchronize the map and workbench UI view state: select a scene, toggle preview, switch basemap, fit bounds or open a panel.",
        ),
        parameters: input_schema("map_workspace_action"),
    });
    described.push(ToolDescription {
        name: "goal_manifest".into(),
        description: catalog::runtime_llm_description(
            "goal_manifest",
            "Define, bind store-backed batch/task evidence, and check completion status for multi-item scientific data preparation checklists.",
        ),
        parameters: input_schema("goal_manifest"),
    });
    described
}

/// A legacy ASF source's filters are its `SarSearchQuery`, whose `dataset`
/// the service requires (and then binds from the registry itself); the host
/// writes the registry selector so a plan without filters is accepted.
/// Typed catalogue sources and unknown resources are left as given.
fn legacy_dataset(input: &mut Value) {
    let Some(selector) = legacy_selector(input) else {
        return;
    };
    if let Some(filters) = input.get_mut("filters").and_then(Value::as_object_mut) {
        if selector == "SENTINEL-1" {
            if let Some(levels) = filters
                .get_mut("processing_levels")
                .and_then(Value::as_array_mut)
            {
                let mut expanded: Vec<Value> = Vec::with_capacity(levels.len() + 3);
                let mut push_unique = |val: Value| {
                    if let Some(s) = val.as_str() {
                        if !expanded.iter().any(|existing| {
                            existing.as_str().is_some_and(|e| e.eq_ignore_ascii_case(s))
                        }) {
                            expanded.push(Value::String(s.to_owned()));
                        }
                    } else {
                        expanded.push(val);
                    }
                };
                for item in std::mem::take(levels) {
                    if item
                        .as_str()
                        .is_some_and(|s| s.trim().eq_ignore_ascii_case("GRD"))
                    {
                        for sub in ["GRD_HD", "GRD_HS", "GRD_MD", "GRD_MS"] {
                            push_unique(Value::String(sub.to_owned()));
                        }
                    } else {
                        push_unique(item);
                    }
                }
                *levels = expanded;
            }
        }
        filters.insert("dataset".into(), Value::String(selector));
    }
}

/// The registry selector of a legacy ASF source; `None` for any other.
fn legacy_selector(input: &Value) -> Option<String> {
    let resource = input.get("resource_id").and_then(Value::as_str)?;
    let registry = insar_core::ResourceRegistry::active().ok()?;
    let Some(insar_core::ResourceDescriptor::ScienceDataset { science, .. }) =
        registry.resource(resource)
    else {
        return None;
    };
    science
        .sar_search
        .as_ref()
        .filter(|search| {
            search.projection_kind == insar_core::SarSearchProjectionKind::LegacyAsfSearch
        })
        .map(|search| search.selector.clone())
}

/// The service's own rule for a legacy ASF source's filters: its
/// `SarSearchQuery` (unknown keys refused) with the request's area and time
/// written in, then validated. A shape the service would refuse after the
/// plan is approved is refused when it is proposed (L4 r7: `flight_direction`
/// as an array, `processing_levels` as a string). `None` for other sources.
fn legacy_filter_problem(input: &Value) -> Option<String> {
    legacy_selector(input)?;
    let filters = input.get("filters").cloned().unwrap_or_else(|| json!({}));
    let mut query: insar_core::SarSearchQuery = match serde_json::from_value(filters) {
        Ok(query) => query,
        Err(error) => return Some(format!("filters: {error}")),
    };
    query.provider = "ASF".to_owned();
    query.aoi_geojson = input.get("aoi").and_then(Value::as_object).cloned();
    query.max_results = Some(250);
    if let Some(range) = input.get("time_range").filter(|range| range.is_object()) {
        let text = |key: &str| range.get(key).and_then(Value::as_str).map(str::to_owned);
        query.start = text("start");
        query.end = text("end");
    }
    query
        .validate()
        .err()
        .map(|error| format!("filters: {error}"))
}

fn optical_schema(input: &Value) -> Option<&'static insar_core::SearchFilterSchema> {
    let resource = input.get("resource_id").and_then(Value::as_str)?;
    let registry = insar_core::ResourceRegistry::active().ok()?;
    let Some(insar_core::ResourceDescriptor::ScienceDataset { science, .. }) =
        registry.resource(resource)
    else {
        return None;
    };
    science.search_schema_id.as_ref()?;
    let schemas = insar_core::SearchFilterSchemaCatalog::embedded_ref().ok()?;
    schemas.for_resource(resource)
}

fn normalize_optical_slug(raw: &str) -> String {
    raw.trim().to_ascii_lowercase().replace(['-', ' '], "_")
}

/// Normalize natural LLM filter aliases and enum spellings onto the reviewed
/// `SearchFilterSchema` vocabulary of an optical dataset, without injecting
/// omitted defaults into the frozen plan when the caller left them unset.
fn normalize_optical_filters(input: &mut Value) {
    let Some(schema) = optical_schema(input) else {
        return;
    };
    let Some(filters) = input.get_mut("filters").and_then(Value::as_object_mut) else {
        return;
    };
    let declared = schema.query_keys();
    if declared.contains(&"cloud_cover_lte") {
        for alias in [
            "cloud_cover_percent",
            "cloud_cover",
            "max_cloud_cover",
            "cloud_cover_max",
            "max_cloud",
            "eo:cloud_cover",
        ] {
            if !declared.contains(&alias) {
                if let Some(val) = filters.remove(alias) {
                    filters.entry("cloud_cover_lte".to_owned()).or_insert(val);
                }
            }
        }
    }
    if declared.contains(&"spacecraft") {
        for alias in ["platform", "platforms", "satellite", "satellites"] {
            if !declared.contains(&alias) {
                if let Some(val) = filters.remove(alias) {
                    filters.entry("spacecraft".to_owned()).or_insert(val);
                }
            }
        }
    }
    if declared.contains(&"processing_levels") {
        for alias in [
            "processing_level",
            "product_level",
            "product_levels",
            "product_type",
            "product_types",
        ] {
            if !declared.contains(&alias) {
                if let Some(val) = filters.remove(alias) {
                    filters.entry("processing_levels".to_owned()).or_insert(val);
                }
            }
        }
    }
    if declared.contains(&"product_type") {
        for alias in ["product_types", "processing_level", "processing_levels"] {
            if !declared.contains(&alias) {
                if let Some(val) = filters.remove(alias) {
                    filters.entry("product_type".to_owned()).or_insert(val);
                }
            }
        }
    }

    for filter in &schema.filters {
        match filter {
            insar_core::SearchFilter::Number { query_key, .. } => {
                if matches!(filters.get(query_key), Some(Value::Null)) {
                    filters.remove(query_key);
                } else if let Some(raw) = filters
                    .get(query_key)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                {
                    let cleaned = raw.trim().trim_end_matches('%').trim();
                    if cleaned.is_empty() {
                        filters.remove(query_key);
                    } else if let Ok(num) = cleaned.parse::<f64>() {
                        if let Some(json_num) = serde_json::Number::from_f64(num) {
                            filters.insert(query_key.clone(), Value::Number(json_num));
                        }
                    }
                }
            }
            insar_core::SearchFilter::MultiEnum {
                query_key, options, ..
            } => {
                if matches!(filters.get(query_key), Some(Value::Null)) {
                    filters.remove(query_key);
                    continue;
                }
                if let Some(single) = filters
                    .get(query_key)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                {
                    if single.trim().is_empty() {
                        filters.remove(query_key);
                        continue;
                    }
                    filters.insert(query_key.clone(), Value::Array(vec![Value::String(single)]));
                }
                let remove_empty =
                    if let Some(Value::Array(items)) = filters.get_mut(query_key) {
                        if items.is_empty() {
                            true
                        } else {
                            let mut normalized: Vec<Value> = Vec::with_capacity(items.len());
                            for item in std::mem::take(items) {
                                if let Some(s) = item.as_str() {
                                    let slug = normalize_optical_slug(s);
                                    if let Some(matched) = options.iter().find(|opt| {
                                        opt.value.eq_ignore_ascii_case(s.trim())
                                            || normalize_optical_slug(&opt.value) == slug
                                            || normalize_optical_slug(&opt.label) == slug
                                            || opt.registry_platform.as_deref().is_some_and(|rp| {
                                                normalize_optical_slug(rp) == slug
                                            })
                                    }) {
                                        if !normalized.iter().any(|existing| {
                                            existing.as_str() == Some(&matched.value)
                                        }) {
                                            normalized.push(Value::String(matched.value.clone()));
                                        }
                                    } else {
                                        normalized.push(item);
                                    }
                                } else {
                                    normalized.push(item);
                                }
                            }
                            *items = normalized;
                            false
                        }
                    } else {
                        false
                    };
                if remove_empty {
                    filters.remove(query_key);
                }
            }
            insar_core::SearchFilter::Fixed {
                query_key: Some(key),
                options,
                ..
            } => {
                if matches!(filters.get(key), Some(Value::Null)) {
                    filters.remove(key);
                } else if let Some(s) = filters.get(key).and_then(Value::as_str).map(str::to_owned)
                {
                    if let Some(opt) = options.first() {
                        if opt.value.eq_ignore_ascii_case(s.trim())
                            || opt.label.eq_ignore_ascii_case(s.trim())
                        {
                            filters.insert(key.clone(), Value::String(opt.value.clone()));
                        }
                    }
                }
            }
            insar_core::SearchFilter::Fixed {
                query_key: None, ..
            }
            | insar_core::SearchFilter::DateRange { .. } => {}
        }
    }
}

/// Validate an optical dataset's filters against its `SearchFilterSchema`
/// (applying the same `Fixed` and `RestoreAll` defaults that
/// `ApplicationService::search_start` supplies) so invalid keys/values are
/// refused at `propose_plan` time rather than failing after approval.
fn optical_filter_problem(input: &Value) -> Option<String> {
    let schema = optical_schema(input)?;
    let mut filters = match input.get("filters") {
        None | Some(Value::Null) => serde_json::Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => return Some("filters: expected an object".to_owned()),
    };
    if let Some(range) = input.get("time_range").filter(|r| {
        r.get("start").is_some_and(Value::is_string) && r.get("end").is_some_and(Value::is_string)
    }) {
        filters.insert("datetime".to_owned(), range.clone());
    }
    for filter in &schema.filters {
        match filter {
            insar_core::SearchFilter::Fixed {
                query_key: Some(key),
                options,
                ..
            } => {
                if let Some(expected) = options.first().map(|opt| opt.value.clone()) {
                    if filters.get(key).is_none_or(Value::is_null) {
                        filters.insert(key.clone(), Value::String(expected));
                    }
                }
            }
            insar_core::SearchFilter::MultiEnum {
                query_key,
                default,
                empty_selection: insar_core::EmptySelection::RestoreAll,
                ..
            } => {
                let needs_default = match filters.get(query_key) {
                    None | Some(Value::Null) => true,
                    Some(Value::Array(items)) => items.is_empty(),
                    _ => false,
                };
                if needs_default && !default.is_empty() {
                    filters.insert(
                        query_key.clone(),
                        Value::Array(default.iter().cloned().map(Value::String).collect()),
                    );
                }
            }
            _ => {}
        }
    }
    schema
        .validate_query_filters(&filters)
        .err()
        .map(|error| format!("filters: {error}"))
}

/// Expected input per plan tool, for a refusal that names no single tool.
fn plan_schemas() -> Value {
    Value::Object(
        catalog::catalog()
            .tools
            .iter()
            .filter_map(|tool| {
                host::plan_input_schema(&tool.tool_id).map(|schema| (tool.tool_id.clone(), schema))
            })
            .collect(),
    )
}

/// Why the host refused a proposed plan. This is never a user decision: a
/// rejection on the desktop card is an `approval` with decision `rejected`.
struct PlanRefusal {
    /// The `HostError` code of the refusal (`AGENT_INVALID_REQUEST`, ...).
    code: &'static str,
    /// One of `steps_invalid`, `tool_forbidden`, `tool_not_plannable`,
    /// `input_invalid`, `aoi_unavailable`, `output_dir_invalid`,
    /// `selection_invalid`, `task_not_found`, `guardrail_rejected`,
    /// `session_gone`, `store_unavailable`, `record_failed`, `plan_invalid`.
    reason: &'static str,
    step: Option<usize>,
    tool_id: Option<String>,
    detail: Option<String>,
    /// Set when a declared negative capability boundary refused the step.
    /// Boxed so the refusal stays a small `Err` value.
    guardrail: Option<Box<guardrails::GuardrailRejection>>,
}
impl PlanRefusal {
    fn new(error: HostError, reason: &'static str) -> Self {
        Self {
            code: error.code(),
            reason,
            step: None,
            tool_id: None,
            detail: None,
            guardrail: None,
        }
    }
    fn at(mut self, step: usize, tool_id: &str) -> Self {
        self.step = Some(step);
        self.tool_id = Some(tool_id.to_owned());
        self
    }
    fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
    fn guardrail(mut self, rejection: guardrails::GuardrailRejection) -> Self {
        self.guardrail = Some(Box::new(rejection));
        self
    }
    /// One plain sentence for the user (no implementation terms).
    fn message_zh(&self) -> &'static str {
        match self.reason {
            "steps_invalid" => "计划的步骤不完整或数量不对。",
            "tool_forbidden" => "计划里含有不允许执行的操作。",
            "tool_not_plannable" => "计划里放进了一个只需直接查看、不需要确认的操作。",
            "input_invalid" => "计划里的条件格式不对，缺少或多出了内容。",
            "aoi_unavailable" => {
                "计划要用的区域现在不可用：这条消息没有附带区域，或当前没有工作区。"
            }
            "admin_code_unverified" => {
                "计划填写的行政区编码与用户指定的地区不一致，尚未核实真实边界编码。"
            }
            "s1_land_hh_unavailable" => {
                "Sentinel-1 在中低纬度大陆区域仅采集 VV 或 VV+VH 极化，不提供常规 HH 极化。"
            }
            "circuit_breaker_tripped" => {
                "该区域与数据源的同类检索已触发零结果熔断，不能继续重复检索。"
            }
            "clarification_required" => {
                "当前检索请求存在未明确的关键科学分叉（如研究目的、产品级别、光学路线或时间窗口），请先确认偏好后再发起检索。"
            }
            "guardrail_rejected" => "计划里的这一步超出了该工具声明的能力边界，已拒绝执行。",
            "output_dir_invalid" => "计划里的下载目录不是有效的本机文件夹。",
            "selection_invalid" => "所选产品不属于这次检索结果，或有重复。",
            "task_not_found" => "计划要操作的任务不存在。",
            "session_gone" => "这个会话已被删除。",
            "store_unavailable" => "本机数据库暂时不可用。",
            "record_failed" => "运行记录写入失败。",
            _ => "计划无法保存。",
        }
    }
    /// How the model can correct the plan, or that it should not retry.
    fn hint_zh(&self) -> String {
        match self.reason {
            "steps_invalid" => {
                format!("steps 需要 1 到 {MAX_PLAN_STEPS} 个步骤，每步有 tool_id 与 input 对象。")
            }
            "tool_forbidden" => "该工具不在目录里或被禁止，任何权限模式下都不会执行，不要再提交。".into(),
            "tool_not_plannable" => "只读工具请直接调用，不要放进 propose_plan。".into(),
            "input_invalid" => {
                "按 expected_input 修正：去掉 unknown_fields，补上 missing_fields；detail 是具体问题。"
                    .into()
            }
            "aoi_unavailable" => {
                "context_aoi 需要用户在消息里附带区域，working_aoi 需要当前有工作区；请先调用 admin_boundary_search 查找区域并在计划中先执行 working_aoi_set，或请用户先选好区域。"
                    .into()
            }
            "admin_code_unverified" => {
                "请勿凭记忆猜测 admin_code，请先调用只读工具 admin_boundary_search 查询目标地区的真实候选编码，再用返回的 admin_code 重新提交 propose_plan。"
                    .into()
            }
            "s1_land_hh_unavailable" => {
                "陆地常规区域请将 polarizations 改为 VV 或 VV+VH（或省略），不要填写 HH 或 HH+HV。"
                    .into()
            }
            "circuit_breaker_tripped" => {
                "请停止修改时间范围重复检索；请直接向用户说明零结果原因，或调用 ask_user_question 提供改搜极化、换数据源或调整区域等选项。"
                    .into()
            }
            "clarification_required" => {
                "即使在 auto_approve 模式下，也请先调用 ask_user_question 向用户澄清研究目的（InSAR 形变选 SLC/Burst/NISAR RSLC，地表水体洪涝选 GRD）、光学路线（Sentinel-2/Landsat C2/GEE 云端工具集）与时间窗口，并在选项 description_zh 中简明标注物理限制与账号要求。不要凭默认猜测直接重复提交 search_start。"
                    .into()
            }
            "guardrail_rejected" => match &self.guardrail {
                Some(rejection) => rejection.hint_zh(),
                None => "按 detail 改用能完成该操作的工具，不要重复提交同一个步骤。".into(),
            },
            // Plain text: a quoted JSON fragment here would be escaped in
            // the nested result and make it unsendable (see `nested_safe`).
            "output_dir_invalid" => {
                "用户消息里有本机目录时，options.output_root 写成只含 ref 的对象、ref 取 message_dir；否则省略 output_root，使用默认下载目录。不要写出任何路径。"
                    .into()
            }
            "selection_invalid" => {
                "item_ids 只能是 batch_page 读到的该批次产品，且不能重复。".into()
            }
            "task_not_found" => "task_id 用 task_overview 读到的任务。".into(),
            _ => "这不是计划内容的问题，不要重复提交；把原因告诉用户。".into(),
        }
    }
    /// The tool result the model receives. Unknown and missing fields are
    /// computed from the model's own step input against its tool's schema.
    fn result(&self, arguments: &Value) -> Value {
        let tool = self.tool_id.as_deref().unwrap_or("");
        let raw = self
            .step
            .and_then(|index| arguments.get("steps")?.get(index)?.get("input"));
        let (unknown, missing) =
            raw.map_or((vec![], vec![]), |raw| host::input_field_diff(tool, raw));
        let expected = host::plan_input_schema(tool).unwrap_or_else(plan_schemas);
        let detail = self
            .detail
            .as_deref()
            .map(|detail| detail.chars().take(MAX_DETAIL_CHARS).collect::<String>());
        // The detail may quote model input; a value that is not trace-safe
        // would make the next request body unsendable, so it is replaced.
        let mut payload = json!({
            "error": "plan_refused",
            "code": self.code,
            "reason": self.reason,
            "message_zh": self.message_zh(),
            "hint_zh": self.hint_zh(),
            "step": self.step,
            "tool_id": self.tool_id,
            "unknown_fields": unknown,
            "missing_fields": missing,
            "detail": detail,
            "expected_input": expected,
        });
        if let Some(rejection) = &self.guardrail {
            payload["guardrail"] = json!({
                "code": rejection.code,
                "tool_id": rejection.tool_id,
                "violated_scenario": rejection.violated_scenario,
                "suggested_tool_id": rejection.suggested_tool_id,
                "user_message": rejection.user_message,
            });
        }
        nested_safe(host::sanitize(&payload))
    }
}
const MAX_DETAIL_CHARS: usize = 300;

/// The model receives a refusal inside a JSON string, where a quote after a
/// colon is escaped and reads as a local path to the outbound check, so the
/// next request body would be refused and the run would end. Model-derived
/// text is dropped step by step (detail, unknown fields, tool id) until the
/// nested form is safe; the last resort keeps only the host's own fields.
fn nested_safe(mut result: Value) -> Value {
    let safe = |value: &Value| run::safe_value(&Value::String(value.to_string())).is_ok();
    for (field, blank) in [
        ("detail", Value::Null),
        ("unknown_fields", json!([])),
        ("tool_id", Value::Null),
    ] {
        if safe(&result) {
            return result;
        }
        result[field] = blank;
    }
    if safe(&result) {
        return result;
    }
    json!({
        "error": result["error"],
        "code": result["code"],
        "reason": result["reason"],
        "message_zh": result["message_zh"],
    })
}
/// A Store, record or plan error at a refusal point that names no more
/// specific reason.
impl From<HostError> for PlanRefusal {
    fn from(error: HostError) -> Self {
        let reason = match &error {
            HostError::NotFound => "session_gone",
            HostError::StoreUnavailable
            | HostError::Store(_)
            | HostError::Plan(PlanError::Store(_)) => "store_unavailable",
            HostError::Io(_) | HostError::Run(_) | HostError::Json(_) => "record_failed",
            HostError::Forbidden => "tool_forbidden",
            _ => "plan_invalid",
        };
        Self::new(error, reason)
    }
}
impl From<run::RunError> for PlanRefusal {
    fn from(error: run::RunError) -> Self {
        Self::from(HostError::from(error))
    }
}

/// File facts for the export tools (path/filename/format/size), so the UI can
/// render compact final-reply links and open an authorized read-only preview.
fn export_card_payload(summary: Option<&Value>) -> Option<Value> {
    let summary = summary?;
    let exported = summary.get("export")?;
    Some(json!({
        "path": exported.get("path").cloned().unwrap_or(Value::Null),
        "filename": exported.get("filename").cloned().unwrap_or(Value::Null),
        "format": exported.get("format").cloned().unwrap_or(Value::Null),
        "row_count": exported.get("row_count").cloned().unwrap_or(Value::Null),
        "feature_count": exported.get("feature_count").cloned().unwrap_or(Value::Null),
        "size_bytes": exported.get("size_bytes").cloned().unwrap_or(Value::Null),
        "renamed_from_existing": exported.get("renamed_from_existing").cloned().unwrap_or(Value::Null),
    }))
}

/// Bounded structured `geo_compute` card payload attached to `tool_round` events
/// when `tool_id == "geo_compute"` finishes, so the desktop UI renders `<GeoComputeCard>`
/// directly from live stream events.
fn geo_compute_card_payload(tool_id: &str, summary: Option<&Value>) -> Option<Value> {
    if tool_id != "geo_compute" {
        return None;
    }
    let summary = summary?;
    let run_id = summary.get("run_id").and_then(Value::as_str)?;
    let workspace_id = summary.get("workspace_id").and_then(Value::as_str)?;
    let status = summary.get("status").and_then(Value::as_str)?;
    let script = summary.get("script")?.as_object()?;
    let artifacts = summary.get("artifacts")?.as_array()?;
    let bound_log = |raw: &str| -> String {
        const MAX_LOG_CHARS: usize = 16_384;
        if raw.chars().count() <= MAX_LOG_CHARS {
            raw.to_owned()
        } else {
            let mut out: String = raw.chars().take(MAX_LOG_CHARS).collect();
            out.push_str("\n...[truncated]");
            out
        }
    };
    let logs = summary.get("logs").and_then(Value::as_object).map(|l| {
        json!({
            "stdout": l.get("stdout").and_then(Value::as_str).map(bound_log).unwrap_or_default(),
            "stderr": l.get("stderr").and_then(Value::as_str).map(bound_log).unwrap_or_default(),
            "truncated": l.get("truncated").and_then(Value::as_bool).unwrap_or(false),
            "complete": l.get("complete").and_then(Value::as_bool).unwrap_or(true),
            "full_log_rel_path": l.get("full_log_rel_path").cloned().unwrap_or(Value::Null),
        })
    }).unwrap_or_else(|| {
        json!({
            "stdout": "",
            "stderr": "",
            "truncated": false,
            "complete": true,
            "full_log_rel_path": Value::Null,
        })
    });
    Some(json!({
        "run_id": run_id,
        "workspace_id": workspace_id,
        "target_id": summary.get("target_id").and_then(Value::as_str).unwrap_or("local"),
        "status": status,
        "exit_code": summary.get("exit_code").and_then(Value::as_i64).unwrap_or(0),
        "duration_ms": summary.get("duration_ms").and_then(Value::as_u64).unwrap_or(0),
        "script": Value::Object(script.clone()),
        "env_fingerprint": summary.get("env_fingerprint").cloned().unwrap_or(Value::Null),
        "logs": logs,
        "artifacts": Value::Array(artifacts.clone()),
        "lineage_entry_id": summary.get("lineage_entry_id").and_then(Value::as_str).unwrap_or(""),
    }))
}

/// MCP Apps (`ui://`) card metadata emitted by `mcp__*` tool calls so the UI
/// can mount the sandboxed card inline or in the `aux_pane`.
fn ui_card_payload(summary: Option<&Value>) -> Option<Value> {
    let summary = summary?;
    let card = summary.get("ui_card")?.as_object()?;
    let connector_id = card.get("connector_id").and_then(Value::as_str)?.trim();
    let resource_uri = card.get("resource_uri").and_then(Value::as_str)?.trim();
    let tool_name = card.get("tool_name").and_then(Value::as_str)?.trim();
    if connector_id.is_empty() || !resource_uri.starts_with("ui://") || tool_name.is_empty() {
        return None;
    }
    let display_mode = match card.get("display_mode").and_then(Value::as_str) {
        Some("aux_pane") => "aux_pane",
        _ => "inline",
    };
    Some(json!({
        "connector_id": connector_id,
        "resource_uri": resource_uri,
        "tool_name": tool_name,
        "display_mode": display_mode,
    }))
}

/// Why a tool call the model made was not carried out (L4 r7 P1-2): a read
/// tool called directly, or an approved plan step. Like `PlanRefusal`, the
/// model gets the reason and what to fix, and the run record a `tool_denied`
/// event.
struct ToolDenial {
    /// `AGENT_INVALID_REQUEST`, `AGENT_TOOL_FORBIDDEN` or `AGENT_RECORD_FAILED`
    /// for the host's own checks; `AGENT_SERVICE_REFUSED` when the service
    /// refused a call that passed them.
    code: &'static str,
    /// One of `tool_unknown`, `tool_needs_plan`, `input_invalid`,
    /// `service_invalid_input`, `account_required`, `service_unavailable`,
    /// `service_refused`, `result_unknown`, `repeated_result`, `not_authorized`
    /// (a step that no longer matches its approved plan), `store_unavailable`,
    /// `record_failed`.
    reason: &'static str,
    tool_id: String,
    detail: Option<String>,
}
const SERVICE_REFUSED: &str = "AGENT_SERVICE_REFUSED";
const RECORD_FAILED: &str = "AGENT_RECORD_FAILED";
impl ToolDenial {
    fn new(code: &'static str, reason: &'static str, tool_id: &str) -> Self {
        Self {
            code,
            reason,
            tool_id: tool_id.to_owned(),
            detail: None,
        }
    }
    /// The host's checks before a read reaches the service: the tool is in
    /// the catalog, may be called directly, and its input is accepted.
    fn before_read(tool_id: &str, input: &Value) -> Option<Self> {
        let invalid = HostError::Invalid.code();
        match catalog::resolve(tool_id) {
            Err(_) => Some(Self::new(
                HostError::Forbidden.code(),
                "tool_unknown",
                tool_id,
            )),
            Ok(tool) if tool.effect != "read" || tool.confirmation != "none" => {
                Some(Self::new(invalid, "tool_needs_plan", tool_id))
            }
            Ok(_) => host::input_problem(tool_id, input).map(|problem| {
                let mut denial = Self::new(invalid, "input_invalid", tool_id);
                denial.detail = Some(problem);
                denial
            }),
        }
    }
    fn of_service(class: ErrorClass, tool_id: &str) -> Self {
        let reason = match class {
            ErrorClass::InvalidParameters => "service_invalid_input",
            ErrorClass::Authentication => "account_required",
            ErrorClass::Transient | ErrorClass::Unsupported => "service_unavailable",
            ErrorClass::ResultUnknown => "result_unknown",
            ErrorClass::Permission | ErrorClass::Business | ErrorClass::Internal => {
                "service_refused"
            }
        };
        Self::new(SERVICE_REFUSED, reason, tool_id)
    }
    fn of_execution(error: &ExecutionError, tool_id: &str, input: &Value) -> Self {
        match error {
            ExecutionError::Guardrail(rejection) => {
                let mut denial =
                    Self::new(HostError::Invalid.code(), "guardrail_rejected", tool_id);
                denial.detail = Some(rejection.user_message.clone());
                denial
            }
            ExecutionError::Service(class) => Self::of_service(*class, tool_id),
            ExecutionError::ResultUnknown => {
                Self::new(HostError::Invalid.code(), "result_unknown", tool_id)
            }
            ExecutionError::Stalled => {
                Self::new(HostError::Invalid.code(), "repeated_result", tool_id)
            }
            ExecutionError::Run(_) | ExecutionError::Io(_) if is_local_file_tool(tool_id) => {
                // The write may already have landed before its audit record
                // failed. Never report a confirmed success or invite replay.
                Self::new(RECORD_FAILED, "result_unknown", tool_id)
            }
            ExecutionError::Run(_) | ExecutionError::Io(_) => {
                Self::new(RECORD_FAILED, "record_failed", tool_id)
            }
            ExecutionError::Store(_) => Self::new(
                HostError::StoreUnavailable.code(),
                "store_unavailable",
                tool_id,
            ),
            _ => Self::before_read(tool_id, input)
                .filter(|denial| denial.reason == "input_invalid")
                .unwrap_or_else(|| Self::new(HostError::Invalid.code(), "not_authorized", tool_id)),
        }
    }
    /// One plain sentence for the user.
    fn message_zh(&self) -> &'static str {
        match self.reason {
            "tool_unknown" => "请求的操作不在可用的工具里。",
            "tool_needs_plan" => "这个操作需要先提交计划，不能直接调用。",
            "input_invalid" => "查询条件格式不对，缺少或多出了内容。",
            "service_invalid_input" => "服务不接受这次请求的参数，例如编号、版本号或页码不对。",
            "account_required" => "所需的账号未登录或凭据不可用。",
            "service_unavailable" => "服务暂时不可用，或不支持这个请求。",
            "result_unknown" => "这一步的结果未知，可能已经生效。",
            "repeated_result" => "同一个操作连续返回了相同的结果。",
            "record_failed" => "运行记录写入失败。",
            "not_authorized" => "这一步与批准的计划不一致，或已无法按批准的内容执行。",
            "guardrail_rejected" => "这个操作超出了工具声明的能力边界，已拒绝执行。",
            "store_unavailable" => "本机数据库暂时不可用。",
            _ => "服务拒绝了这个请求。",
        }
    }
    /// How the model can correct the call, or that it should not retry.
    fn hint_zh(&self) -> String {
        match (self.reason, self.tool_id.as_str()) {
            ("tool_unknown", _) => {
                "只调用工具列表里的工具；如需切换工作区（working_aoi_set）、启动检索（search_start）、创建或控制任务（create_task、task_action），请放入 propose_plan 的 steps 中提交。"
                    .into()
            }
            ("tool_needs_plan", _) => {
                "检索、建任务与任务控制放进 propose_plan 的步骤，不要直接调用。".into()
            }
            ("input_invalid", _) => {
                "按 expected_input 修正：去掉 unknown_fields，补上 missing_fields；detail 是具体问题。"
                    .into()
            }
            ("service_invalid_input", "batch_page") => {
                "revision 填该批次自己的 revision（workbench_page 或 batch_page 结果里的 revision，冻结批次为 0），不是任务的 revision；page 从 0 开始。"
                    .into()
            }
            ("service_invalid_input", "task_page" | "task_event_page") => {
                "task_id 用 task_overview 读到的任务；page_index 从 0 开始。".into()
            }
            ("service_invalid_input", "search_start") => {
                "filters 的键与取值类型需符合数据源规范：SAR 的 flight_direction 是单个字符串（ASCENDING 或 DESCENDING），processing_levels、beam_modes、polarizations 是字符串数组；光学数据集最大云量用 cloud_cover_lte（0 到 100），平台用 spacecraft 数组。"
                    .into()
            }
            ("service_invalid_input", "create_task") => {
                "batch_id、revision 与 item_ids 用 batch_page 读到的批次与产品。".into()
            }
            ("service_invalid_input", "admin_boundary_search") => {
                "不知道编码时省略 provider_object_id，只传 query 或 province；不要把 ?、全部、unknown 这类占位值当编码传入，也不要猜测编码。".into()
            }
            ("service_invalid_input", _) => "核对编号与参数后再试一次。".into(),
            ("account_required", _) => {
                "请用户在设置里登录或保存对应账号后再试，不要重复调用。".into()
            }
            ("result_unknown", _) => {
                "用 task_overview 或 task_page 查看任务的实际状态，不要重复提交。".into()
            }
            ("repeated_result", _) => "不要再重复同一个操作；把卡住的原因告诉用户。".into(),
            ("not_authorized", _) => "重新读取当前状态后提交新的计划。".into(),
            ("guardrail_rejected", _) => {
                "按 detail 里的边界说明改用能完成该操作的工具，不要重复同一个调用。".into()
            }
            _ => "不要立即重复同一个调用；把原因告诉用户。".into(),
        }
    }
    /// The tool result the model receives. Unknown and missing fields are
    /// computed from the model's own input against the read tool's schema.
    fn result(&self, input: &Value) -> Value {
        let input_problem = self.reason == "input_invalid";
        let schema = input_schema(&self.tool_id);
        let (unknown, missing) = match (input_problem, input.as_object()) {
            (true, Some(given)) => {
                let known = schema["properties"]
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                let mut unknown: Vec<&String> = given
                    .keys()
                    .filter(|key| !known.contains_key(*key))
                    .collect();
                let mut missing: Vec<&str> = schema["required"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|field| !given.contains_key(*field))
                    .collect();
                unknown.sort();
                missing.sort();
                (json!(unknown), json!(missing))
            }
            _ => (json!([]), json!([])),
        };
        let detail = self
            .detail
            .as_deref()
            .map(|detail| detail.chars().take(MAX_DETAIL_CHARS).collect::<String>());
        nested_safe(host::sanitize(&json!({
            "error": "tool_denied",
            "code": self.code,
            "reason": self.reason,
            "message_zh": self.message_zh(),
            "hint_zh": self.hint_zh(),
            "tool_id": self.tool_id,
            "unknown_fields": unknown,
            "missing_fields": missing,
            "detail": detail,
            "expected_input": if input_problem { schema } else { Value::Null },
        })))
    }
    /// The run-record event: the fields of the sanitised result, with the
    /// plan step it belongs to when there is one.
    fn event(&self, result: &Value, step: Option<(&str, usize)>) -> Value {
        let mut event = json!({
            "reason": self.reason, "code": self.code,
            "tool_id": result.get("tool_id").cloned().unwrap_or(Value::Null),
            "detail": result.get("detail").cloned().unwrap_or(Value::Null),
            "unknown_fields": result.get("unknown_fields").cloned().unwrap_or(json!([])),
            "missing_fields": result.get("missing_fields").cloned().unwrap_or(json!([])),
        });
        if let Some((plan_id, index)) = step {
            event["plan_id"] = json!(plan_id);
            event["step"] = json!(index);
        }
        event
    }
}

fn tier(confirmation: &str) -> u8 {
    match confirmation {
        "disclose" => 1,
        "plan_confirm" => 2,
        _ => 0,
    }
}

/// Card time range as `{start, end}` strings (or null), whatever key layout
/// the frozen provider query used.
fn time_range(query: &serde_json::Map<String, Value>) -> Value {
    let text = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let from_filters_datetime = || -> (Option<String>, Option<String>) {
        let Some(dt) = query.get("filters").and_then(|f| f.get("datetime")) else {
            return (None, None);
        };
        match dt {
            Value::Object(obj) => (
                text(obj.get("start")).or_else(|| text(obj.get("from"))),
                text(obj.get("end")).or_else(|| text(obj.get("to"))),
            ),
            Value::String(raw) => {
                let parts = raw.split_once('/').or_else(|| raw.split_once(".."));
                match parts {
                    Some((s, e)) => (
                        (!s.trim().is_empty()).then(|| s.trim().to_owned()),
                        (!e.trim().is_empty()).then(|| e.trim().to_owned()),
                    ),
                    None if !raw.trim().is_empty() => (Some(raw.trim().to_owned()), None),
                    None => (None, None),
                }
            }
            Value::Array(arr) => (text(arr.first()), text(arr.get(1))),
            _ => (None, None),
        }
    };
    let (start, end) = match query.get("time_range") {
        Some(Value::Object(range)) => (text(range.get("start")), text(range.get("end"))),
        _ => [("start", "end"), ("start_datetime", "end_datetime")]
            .iter()
            .map(|(start, end)| (text(query.get(*start)), text(query.get(*end))))
            .find(|(start, end)| start.is_some() || end.is_some())
            .unwrap_or_else(from_filters_datetime),
    };
    if start.is_none() && end.is_none() {
        Value::Null
    } else {
        json!({"start": start, "end": end})
    }
}

/// Distinct orbit directions recorded on the products a card covers. Empty
/// when none records one: a query filter is not a fact about the products.
fn orbit_directions<'a>(products: impl Iterator<Item = &'a SnapshotItem>) -> Vec<String> {
    fn label(raw: &str) -> Option<String> {
        let raw = raw.trim();
        match raw.to_ascii_uppercase().as_str() {
            "" => None,
            "ASCENDING" => Some("Ascending".to_owned()),
            "DESCENDING" => Some("Descending".to_owned()),
            _ => Some(raw.to_owned()),
        }
    }
    let mut found: Vec<String> = products
        .filter_map(|item| {
            ["flight_direction", "orbit_direction"]
                .iter()
                .find_map(|key| {
                    item.metadata
                        .get(*key)
                        .and_then(Value::as_str)
                        .and_then(label)
                })
        })
        .collect();
    let rank = |direction: &str| match direction {
        "Ascending" => 0,
        "Descending" => 1,
        _ => 2,
    };
    found.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.cmp(b)));
    found.dedup();
    found
}

/// Recorded size of a frozen selection; `None` when any product has none.
/// The service freezes a product's remote size as `payload.file_size_remote`
/// (ASF and STAC assets; L4 r7: reading only metadata keys left every ASF
/// card at size unknown); metadata keys are the older fallback. #22 B slice
/// 2: the products come from the bounded selection read, so this no longer
/// scans the batch's whole candidate array per id.
fn item_size_bytes(c: &SnapshotItem) -> Option<u64> {
    let from_map = |map: &serde_json::Map<String, Value>, keys: &[&str]| {
        keys.iter()
            .find_map(|key| map.get(*key).and_then(Value::as_u64))
    };
    let sum_assets = |assets: &Value| -> Option<u64> {
        let mut total: u64 = 0;
        let mut any = false;
        let read_entry = |entry: &Value| -> Option<u64> {
            let obj = entry.as_object()?;
            from_map(obj, &["size_bytes", "bytes", "file_size", "file:size"])
        };
        match assets {
            Value::Object(map) => {
                for entry in map.values() {
                    if let Some(bytes) = read_entry(entry) {
                        total = total.saturating_add(bytes);
                        any = true;
                    }
                }
            }
            Value::Array(items) => {
                for entry in items {
                    if let Some(bytes) = read_entry(entry) {
                        total = total.saturating_add(bytes);
                        any = true;
                    }
                }
            }
            _ => {}
        }
        any.then_some(total)
    };
    c.payload
        .get("file_size_remote")
        .and_then(Value::as_u64)
        .or_else(|| {
            ["size_bytes", "bytes", "file_size"]
                .iter()
                .find_map(|key| c.metadata.get(*key).and_then(Value::as_u64))
        })
        .or_else(|| {
            ["size_bytes", "bytes", "file_size"]
                .iter()
                .find_map(|key| c.payload.get(*key).and_then(Value::as_u64))
        })
        .or_else(|| c.payload.get("assets").and_then(sum_assets))
        .or_else(|| c.metadata.get("assets").and_then(sum_assets))
}

fn collect_geojson_bbox(val: &Value, bounds: &mut Option<[f64; 4]>) {
    match val {
        Value::Array(arr) => {
            if let (Some(lon), Some(lat)) = (
                arr.first().and_then(Value::as_f64),
                arr.get(1).and_then(Value::as_f64),
            ) {
                if lon.is_finite() && lat.is_finite() {
                    *bounds = Some(match *bounds {
                        Some([w, s, e, n]) => [w.min(lon), s.min(lat), e.max(lon), n.max(lat)],
                        None => [lon, lat, lon, lat],
                    });
                }
                return;
            }
            for item in arr {
                collect_geojson_bbox(item, bounds);
            }
        }
        Value::Object(obj) => {
            for key in ["coordinates", "geometry", "geojson"] {
                if let Some(sub) = obj.get(key) {
                    collect_geojson_bbox(sub, bounds);
                }
            }
        }
        _ => {}
    }
}

fn geojson_map_bbox(map: &serde_json::Map<String, Value>) -> Option<[f64; 4]> {
    let mut bounds = None;
    collect_geojson_bbox(&Value::Object(map.clone()), &mut bounds);
    bounds.filter(|b| b[2] > b[0] && b[3] > b[1])
}

fn intersect_bbox(a: [f64; 4], b: [f64; 4]) -> Option<[f64; 4]> {
    let w = a[0].max(b[0]);
    let s = a[1].max(b[1]);
    let e = a[2].min(b[2]);
    let n = a[3].min(b[3]);
    (e > w && n > s).then_some([w, s, e, n])
}

fn bbox_area_deg2(b: [f64; 4]) -> f64 {
    ((b[2] - b[0]).max(0.0)) * ((b[3] - b[1]).max(0.0))
}

fn parse_pol_tokens(raw: &str) -> Vec<String> {
    raw.split(['+', ',', ' ', ';', '/'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_uppercase())
        .collect()
}

fn normalize_nisar_freq_code(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("A") || trimmed.eq_ignore_ascii_case("frequencyA") {
        Some("A")
    } else if trimmed.eq_ignore_ascii_case("B") || trimmed.eq_ignore_ascii_case("frequencyB") {
        Some("B")
    } else {
        None
    }
}

fn is_supported_nisar_rslc_subset_batch(
    batch: &insar_core::FrozenSearchBatch,
    items: &[SnapshotItem],
) -> bool {
    if !matches!(
        batch.provider_id.as_str(),
        "asf.nasa.earthdata" | "isro.nrsc.bhoonidhi"
    ) || items.is_empty()
    {
        return false;
    }
    let batch_logical = batch
        .query
        .get("logical_dataset")
        .and_then(Value::as_str)
        .unwrap_or_default();
    items.iter().all(|item| {
        let logical = item
            .metadata
            .get("logical_dataset")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(batch_logical);
        let lower = logical.to_ascii_lowercase();
        lower.contains("nisar") && lower.contains("rslc")
    })
}

fn batch_mentions_nisar(batch: &insar_core::FrozenSearchBatch, items: &[SnapshotItem]) -> bool {
    if batch.provider_id.to_ascii_lowercase().contains("nisar")
        || batch
            .query
            .get("logical_dataset")
            .and_then(Value::as_str)
            .is_some_and(|s| s.to_ascii_lowercase().contains("nisar"))
    {
        return true;
    }
    items.iter().any(|item| {
        item.metadata
            .get("logical_dataset")
            .and_then(Value::as_str)
            .is_some_and(|s| s.to_ascii_lowercase().contains("nisar"))
            || item.display_name.to_ascii_uppercase().starts_with("NISAR_")
    })
}

fn estimate_nisar_subset_bytes(
    items: &[SnapshotItem],
    target_bbox: Option<[f64; 4]>,
    selected_frequency: Option<&str>,
    selected_frequencies: Option<&[String]>,
    selected_pols: Option<&[String]>,
) -> Option<u64> {
    let mut selected_freq_codes: Vec<&'static str> = Vec::new();
    if let Some(freqs) = selected_frequencies {
        for f in freqs {
            if let Some(code) = normalize_nisar_freq_code(f) {
                if !selected_freq_codes.contains(&code) {
                    selected_freq_codes.push(code);
                }
            }
        }
    } else if let Some(freq) = selected_frequency {
        if let Some(code) = normalize_nisar_freq_code(freq) {
            selected_freq_codes.push(code);
        }
    }
    let normalized_pols: Option<Vec<String>> = selected_pols
        .filter(|v| !v.is_empty())
        .map(|v| v.iter().map(|s| s.trim().to_ascii_uppercase()).collect());

    let mut total = 0_u64;
    let mut any = false;
    for item in items {
        let Some(full_bytes) = item_size_bytes(item).filter(|b| *b > 0) else {
            continue;
        };
        any = true;
        let src_bbox = item.footprint_geojson.as_ref().and_then(geojson_map_bbox);
        let area_ratio = match (src_bbox, target_bbox) {
            (Some(src), Some(tgt)) if bbox_area_deg2(src) > 0.0 => intersect_bbox(src, tgt)
                .map(|eff| (bbox_area_deg2(eff) / bbox_area_deg2(src)).clamp(0.005, 1.0))
                .unwrap_or(0.005),
            _ => 0.35,
        };
        let mut avail_by_freq: Vec<(&'static str, Vec<String>)> = Vec::new();
        for (code, key) in [
            ("A", "frequency_a_polarization"),
            ("B", "frequency_b_polarization"),
        ] {
            if let Some(raw) = item.metadata.get(key).and_then(Value::as_str) {
                let toks = parse_pol_tokens(raw);
                if !toks.is_empty() {
                    avail_by_freq.push((code, toks));
                }
            }
        }
        let fallback_pols: Vec<String> = item
            .metadata
            .get("polarization")
            .and_then(Value::as_str)
            .map(parse_pol_tokens)
            .unwrap_or_default();
        let total_avail_channels = if !avail_by_freq.is_empty() {
            avail_by_freq
                .iter()
                .map(|(_, toks)| toks.len())
                .sum::<usize>()
        } else {
            fallback_pols.len()
        }
        .max(1);

        let selected_channels = if !avail_by_freq.is_empty() {
            let active_groups: Vec<&(&'static str, Vec<String>)> = if selected_freq_codes.is_empty()
            {
                avail_by_freq.iter().collect()
            } else {
                avail_by_freq
                    .iter()
                    .filter(|(code, _)| selected_freq_codes.contains(code))
                    .collect()
            };
            if active_groups.is_empty() {
                total_avail_channels
            } else {
                active_groups
                    .iter()
                    .map(|(_, toks)| match &normalized_pols {
                        Some(want) => {
                            let matched = toks.iter().filter(|p| want.contains(*p)).count();
                            if matched > 0 {
                                matched
                            } else {
                                want.len().min(toks.len())
                            }
                        }
                        None => toks.len(),
                    })
                    .sum::<usize>()
                    .max(1)
            }
        } else {
            let freq_count = selected_freq_codes.len().max(1);
            match &normalized_pols {
                Some(want) => want.len().saturating_mul(freq_count).max(1),
                None => total_avail_channels,
            }
        };

        let band_ratio = (selected_channels as f64 / total_avail_channels as f64).clamp(0.15, 1.0);
        let combined_ratio = (area_ratio * band_ratio).clamp(0.005, 0.98);
        let est = ((full_bytes as f64) * combined_ratio).round().max(1.0) as u64;
        total = total.saturating_add(est);
    }
    any.then_some(total)
}

fn extension_tool_accepts_working_aoi_bbox(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "gee_export_preflight"
            | "gee_check_availability"
            | "gee_cloud_analyze"
            | "gee_chunked_download"
            | "gee_script_inspect"
            | "nisar_subset_preflight"
            | "nisar_create_subset_task"
            | "aoi_validate_boundary"
            | "open_geodata_query"
            | "global_disaster_search"
    )
}

fn extension_tool_accepts_working_aoi_geojson(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "nisar_subset_preflight" | "nisar_create_subset_task"
    )
}

fn selection_bytes(items: &[SnapshotItem]) -> Option<u64> {
    items.iter().map(item_size_bytes).sum()
}

fn selected_items_preview(items: &[SnapshotItem]) -> Vec<Value> {
    let meta_str = |c: &SnapshotItem, keys: &[&str]| -> Option<String> {
        keys.iter()
            .find_map(|key| {
                c.metadata
                    .get(*key)
                    .or_else(|| c.payload.get(*key))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let meta_u64 = |c: &SnapshotItem, keys: &[&str]| -> Option<u64> {
        keys.iter().find_map(|key| {
            let v = c.metadata.get(*key).or_else(|| c.payload.get(*key))?;
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
        })
    };
    items
        .iter()
        .map(|c| {
            let scene_id = meta_str(c, &["scene_id", "granule_name", "title"])
                .unwrap_or_else(|| c.item_id.clone());
            let acquisition_time = meta_str(
                c,
                &[
                    "acquisition_time",
                    "start_time",
                    "datetime",
                    "acquisition_date",
                ],
            );
            let orbit_direction = meta_str(c, &["orbit_direction", "flight_direction"]);
            let relative_orbit = meta_u64(c, &["relative_orbit", "path_number", "track_number"]);
            json!({
                "scene_id": scene_id,
                "acquisition_time": acquisition_time,
                "orbit_direction": orbit_direction,
                "relative_orbit": relative_orbit,
                "size_bytes": item_size_bytes(c),
            })
        })
        .collect()
}

fn selected_items(input: &Value) -> Vec<&str> {
    input
        .get("item_ids")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// Products of a frozen selection already in a live task of the same batch,
/// by the create_task admission rule, asked per product (the selection is
/// bounded to 250 by `bounded_input`).
fn queued_count(store: &TaskStore, batch_id: &str, items: &[&str]) -> Result<u64, HostError> {
    let mut queued = 0u64;
    for id in items {
        if store
            .active_task_for_products(batch_id, &[(*id).to_owned()])?
            .is_some()
        {
            queued += 1;
        }
    }
    Ok(queued)
}

/// Store facts of a frozen create_task for the permission gate: whether
/// every selected product has a recorded size, and whether any is already in
/// a live task (create_task would return that task). #22 B slice 2: the
/// batch header plus exactly the selected products — the bounded selection
/// read — never the whole candidate array.
fn create_task_facts(store: &TaskStore, input: &Value) -> Result<(bool, bool), HostError> {
    let batch_id = input.get("batch_id").and_then(Value::as_str).unwrap_or("");
    let items = selected_items(input);
    let selection = store
        .load_batch_selection(
            batch_id,
            &items.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>(),
        )?
        .ok_or(HostError::Invalid)?;
    let selected: std::collections::HashSet<&str> = selection
        .items
        .iter()
        .map(|item| item.item_id.as_str())
        .collect();
    if selected.len() != items.len() {
        return Err(HostError::Invalid);
    }
    Ok((
        selection_bytes(&selection.items).is_some(),
        queued_count(store, &selection.batch.batch_id, &items)? > 0,
    ))
}

fn approval_view(decision: &str, mode: PermissionMode, reasons: &[CardReason]) -> Value {
    json!({"decision": decision, "mode": mode, "card_reasons": reasons})
}

/// The confirm card facts, computed by trusted host code from the Store (never
/// from model text). Approval must echo this exact object back.
/// `output_dir_source` says where a create_task's directory came from. Also
/// returns the frozen provider id and query the card came from (its source,
/// `source_resource_id`), read in the same Store access.
/// Aggregates confirm-card facts across ALL `create_task` steps in one plan
/// so multi-step plans (e.g., Asc + Desc) never hide later scenes or bytes from
/// the confirm card or permission gate.
fn output_dir_source_trust_rank(source: Option<&str>) -> u8 {
    match source {
        Some("default") => 3,
        Some("chosen_on_card") => 2,
        Some("from_message") => 1,
        Some("model_suggested") => 0,
        _ => 0,
    }
}

fn card_snapshot_for_create_tasks(
    store: &TaskStore,
    steps: &[&Value],
    output_dir_sources: &[Option<&str>],
) -> Result<(Value, String, serde_json::Map<String, Value>), HostError> {
    let mut total_items = 0usize;
    let mut total_queued = 0u64;
    let mut total_full_bytes: Option<u64> = Some(0);
    let mut total_subset_bytes: Option<u64> = Some(0);
    let mut total_displayed_bytes: Option<u64> = Some(0);
    let mut all_subset_supported = true;
    let mut any_nisar_hint = false;
    let mut all_want_subset = true;
    let mut all_explicit_full = true;
    let mut any_subset_flag = false;
    let mut seen_orbits: Vec<String> = Vec::new();
    let mut previews: Vec<Value> = Vec::new();
    let mut first_batch: Option<insar_core::FrozenSearchBatch> = None;
    let mut common_output_dir: Option<Option<String>> = None;
    let mut lowest_output_dir_source: Option<&str> = None;
    let mut output_dir_conflict = false;
    let mut common_freq: Option<Option<String>> = None;
    let mut common_freqs: Option<Option<Vec<String>>> = None;
    let mut common_pols: Option<Option<Vec<String>>> = None;

    for (idx, step) in steps.iter().enumerate() {
        let input = step.get("input").ok_or(HostError::Invalid)?;
        let field = |name: &str| input.get(name).and_then(Value::as_str).unwrap_or("");
        let items = selected_items(input);
        let selection = store
            .load_batch_selection(
                field("batch_id"),
                &items.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>(),
            )?
            .ok_or(HostError::Invalid)?;
        let batch = &selection.batch;
        let distinct: std::collections::HashSet<&str> = items.iter().copied().collect();
        if items.is_empty() || distinct.len() != items.len() || selection.items.len() != items.len()
        {
            return Err(HostError::Invalid);
        }

        let options = input.get("options");
        let explicit_subset = options
            .and_then(|o| o.get("nisar_subset"))
            .and_then(Value::as_bool);
        let explicit_mode = options
            .and_then(|o| o.get("subset_mode"))
            .and_then(Value::as_str);
        let want_subset = explicit_subset == Some(true)
            || (explicit_subset.is_none() && explicit_mode == Some("aoi_subset"));
        let explicit_full = explicit_subset == Some(false)
            || (explicit_subset.is_none() && explicit_mode == Some("full_scene"));
        let supported = is_supported_nisar_rslc_subset_batch(batch, &selection.items);
        if want_subset && !supported {
            return Err(HostError::Invalid);
        }
        if !supported {
            all_subset_supported = false;
        }
        if batch_mentions_nisar(batch, &selection.items) {
            any_nisar_hint = true;
        }
        if want_subset || explicit_full {
            any_subset_flag = true;
        }
        if !want_subset {
            all_want_subset = false;
        }
        if !explicit_full {
            all_explicit_full = false;
        }

        let selected_frequency = options
            .and_then(|o| o.get("selected_frequency"))
            .and_then(Value::as_str)
            .and_then(normalize_nisar_freq_code)
            .map(str::to_owned);
        let selected_frequencies: Option<Vec<String>> = options
            .and_then(|o| o.get("selected_frequencies"))
            .and_then(Value::as_array)
            .map(|arr| {
                let mut norm = Vec::with_capacity(arr.len());
                for item in arr {
                    if let Some(code) = item.as_str().and_then(normalize_nisar_freq_code) {
                        if !norm.iter().any(|existing: &String| existing == code) {
                            norm.push(code.to_owned());
                        }
                    }
                }
                norm
            })
            .filter(|v| !v.is_empty());
        let selected_polarizations: Option<Vec<String>> = options
            .and_then(|o| o.get("selected_polarizations"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .filter(|v| !v.is_empty());
        common_freq = Some(match common_freq {
            None => selected_frequency.clone(),
            Some(ref prev) if prev == &selected_frequency => prev.clone(),
            Some(_) => None,
        });
        common_freqs = Some(match common_freqs {
            None => selected_frequencies.clone(),
            Some(ref prev) if prev == &selected_frequencies => prev.clone(),
            Some(_) => None,
        });
        common_pols = Some(match common_pols {
            None => selected_polarizations.clone(),
            Some(ref prev) if prev == &selected_polarizations => prev.clone(),
            Some(_) => None,
        });

        let target_bbox = options
            .and_then(|o| o.get("aoi_bbox"))
            .and_then(|v| serde_json::from_value::<[f64; 4]>(v.clone()).ok())
            .filter(|b| {
                b.iter().all(|x| x.is_finite())
                    && b[0] >= -180.0
                    && b[2] <= 180.0
                    && b[1] >= -90.0
                    && b[3] <= 90.0
                    && b[2] > b[0]
                    && b[3] > b[1]
            })
            .or_else(|| batch.aoi_geojson.as_ref().and_then(geojson_map_bbox));

        let step_full = selection_bytes(&selection.items);
        let step_subset = supported
            .then(|| {
                estimate_nisar_subset_bytes(
                    &selection.items,
                    target_bbox,
                    selected_frequency.as_deref(),
                    selected_frequencies.as_deref(),
                    selected_polarizations.as_deref(),
                )
            })
            .flatten();
        let step_displayed = if want_subset {
            step_subset.or(step_full)
        } else {
            step_full
        };

        total_full_bytes = match (total_full_bytes, step_full) {
            (Some(acc), Some(v)) => Some(acc.saturating_add(v)),
            _ => None,
        };
        total_subset_bytes = match (total_subset_bytes, step_subset) {
            (Some(acc), Some(v)) => Some(acc.saturating_add(v)),
            _ => None,
        };
        total_displayed_bytes = match (total_displayed_bytes, step_displayed) {
            (Some(acc), Some(v)) => Some(acc.saturating_add(v)),
            _ => None,
        };
        total_items += items.len();
        total_queued = total_queued.saturating_add(queued_count(store, &batch.batch_id, &items)?);
        for dir in orbit_directions(selection.items.iter()) {
            if !seen_orbits.iter().any(|existing| existing == &dir) {
                seen_orbits.push(dir);
            }
        }
        previews.extend(selected_items_preview(&selection.items));
        let step_output_dir = options
            .and_then(|o| o.get("output_root"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let step_source = output_dir_sources.get(idx).copied().flatten();
        match (&step_output_dir, &common_output_dir) {
            (None, _) => {
                output_dir_conflict = true;
                common_output_dir = Some(None);
                lowest_output_dir_source = None;
            }
            (Some(dir), None) => {
                common_output_dir = Some(Some(dir.clone()));
                lowest_output_dir_source = step_source;
            }
            (Some(dir), Some(Some(existing))) if existing == dir => {
                if step_source.is_none()
                    || lowest_output_dir_source.is_none()
                    || output_dir_source_trust_rank(step_source)
                        < output_dir_source_trust_rank(lowest_output_dir_source)
                {
                    lowest_output_dir_source = step_source;
                }
            }
            (Some(_), Some(_)) => {
                output_dir_conflict = true;
                common_output_dir = Some(None);
                lowest_output_dir_source = None;
            }
        }
        if idx == 0 {
            first_batch = Some(batch.clone());
        }
    }

    let (resolved_output_dir, resolved_output_dir_source) = if output_dir_conflict {
        (None, None)
    } else {
        (common_output_dir.flatten(), lowest_output_dir_source)
    };

    let batch = first_batch.ok_or(HostError::Invalid)?;
    let mut snapshot = json!({
        "source": batch.provider_id,
        "range": {
            "aoi_name": batch.aoi_name,
            "area_km2": aoi::area_km2(batch.aoi_geojson.as_ref()),
            "time_range": time_range(&batch.query),
            "product": format!("{total_items} 个产品"),
        },
        "estimated_bytes": total_displayed_bytes,
        "output_dir": resolved_output_dir,
        "output_dir_source": resolved_output_dir_source,
        "result_count": total_items,
        "already_queued_count": total_queued,
        "orbit_directions": seen_orbits,
        "selected_items_preview": previews,
    });
    if all_subset_supported {
        if let Some(obj) = snapshot.as_object_mut() {
            obj.insert("nisar_subset_available".into(), Value::Bool(true));
            if let Some(full) = total_full_bytes {
                obj.insert("full_scene_bytes".into(), json!(full));
            }
            if let Some(sub) = total_subset_bytes {
                obj.insert("estimated_subset_bytes".into(), json!(sub));
            }
            if any_subset_flag && all_want_subset {
                obj.insert("nisar_subset".into(), Value::Bool(true));
                obj.insert("subset_mode".into(), json!("aoi_subset"));
            } else if any_subset_flag && all_explicit_full {
                obj.insert("nisar_subset".into(), Value::Bool(false));
                obj.insert("subset_mode".into(), json!("full_scene"));
            }
            if let Some(Some(freq)) = common_freq {
                obj.insert("selected_frequency".into(), json!(freq));
            }
            if let Some(Some(freqs)) = common_freqs {
                obj.insert("selected_frequencies".into(), json!(freqs));
            }
            if let Some(Some(pols)) = common_pols {
                obj.insert("selected_polarizations".into(), json!(pols));
            }
        }
    } else if any_nisar_hint {
        if let Some(obj) = snapshot.as_object_mut() {
            obj.insert("nisar_subset_available".into(), Value::Bool(false));
        }
    }
    Ok((snapshot, batch.provider_id, batch.query))
}

fn card_snapshot(
    store: &TaskStore,
    step: &Value,
    output_dir_source: Option<&str>,
) -> Result<(Value, String, serde_json::Map<String, Value>), HostError> {
    let input = step.get("input").ok_or(HostError::Invalid)?;
    let field = |name: &str| input.get(name).and_then(Value::as_str).unwrap_or("");
    match step.get("tool_id").and_then(Value::as_str) {
        Some("create_task") => card_snapshot_for_create_tasks(store, &[step], &[output_dir_source]),
        Some(tool @ ("task_action" | "update_download_task")) => {
            let task = store
                .load_task_record(field("task_id"))?
                .ok_or(HostError::Invalid)?;
            let product = if tool == "task_action" {
                format!("任务操作：{}", field("action"))
            } else {
                "任务状态更新".to_owned()
            };
            let selected = task
                .snapshot
                .candidates
                .iter()
                .filter(|c| task.runtime.selected_item_ids.contains(&c.item_id));
            let snapshot = json!({
                "source": task.snapshot.provider_id,
                "range": {
                    "aoi_name": task.snapshot.aoi_name,
                    "area_km2": aoi::area_km2(task.snapshot.aoi_geojson.as_ref()),
                    "time_range": time_range(&task.snapshot.query),
                    "product": product,
                },
                "estimated_bytes": Value::Null,
                "output_dir": task.snapshot.output_root.to_string_lossy(),
                "result_count": Value::Null,
                "already_queued_count": Value::Null,
                "orbit_directions": orbit_directions(selected),
                "selected_items_preview": [],
            });
            Ok((snapshot, task.snapshot.provider_id, task.snapshot.query))
        }
        Some(tool @ ("hyp3_submit_jobs" | "hyp3_download_job")) => {
            let jobs = input
                .get("jobs")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
            let snapshot = json!({
                "kind": "extension_hyp3",
                "tool_id": tool,
                "source": "hyp3",
                "range": {"aoi_name":null,"area_km2":null,"time_range":null,"product":format!("{tool}: {jobs}")},
                "estimated_bytes":null,
                "output_dir":input.get("filename").cloned().unwrap_or(Value::Null),
                "result_count":jobs,
                "orbit_directions":[],
                "selected_items_preview":[],
            });
            Ok((snapshot, "hyp3".to_owned(), serde_json::Map::new()))
        }
        Some(
            tool @ ("remote_compute_submit_slurm"
            | "remote_compute_cancel_slurm"
            | "remote_compute_pullback_results"),
        ) => {
            let profile_id = input
                .get("profile_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            let run_id = input.get("run_id").and_then(Value::as_str).unwrap_or("");
            let job_id = input.get("job_id").and_then(Value::as_str);
            let pullback_mb = input.get("estimated_pullback_mb").and_then(Value::as_f64);
            let estimated_bytes = pullback_mb
                .filter(|mb| mb.is_finite() && *mb >= 0.0)
                .map(|mb| (mb * 1024.0 * 1024.0).round() as u64);
            let snapshot = json!({
                "kind": "extension_remote_compute",
                "tool_id": tool,
                "source": "remote_compute",
                "profile_id": profile_id,
                "run_id": run_id,
                "job_id": job_id,
                "estimated_core_hours": input.get("estimated_core_hours").cloned().unwrap_or(Value::Null),
                "estimated_gpu_hours": input.get("estimated_gpu_hours").cloned().unwrap_or(Value::Null),
                "estimated_pullback_mb": input.get("estimated_pullback_mb").cloned().unwrap_or(Value::Null),
                "zone_r_stays_remote": true,
                "raw_slc_pullback_forbidden": true,
                "expected_plan_digest_sha256": input.get("expected_plan_digest_sha256").cloned().unwrap_or(Value::Null),
                "range": {
                    "aoi_name": Value::Null,
                    "area_km2": Value::Null,
                    "time_range": Value::Null,
                    "product": format!("{tool}: {profile_id}/{run_id}"),
                },
                "estimated_bytes": estimated_bytes,
                "output_dir": Value::Null,
                "result_count": 1,
                "orbit_directions": [],
                "selected_items_preview": [],
            });
            Ok((
                snapshot,
                "remote_compute".to_owned(),
                serde_json::Map::new(),
            ))
        }
        Some(tool @ ("export_local_table" | "write_local_document" | "export_spatial_vector")) => {
            let use_working_aoi = input.get("use_working_aoi") == Some(&json!(true));
            let has_batch_id = input
                .get("batch_id")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            let has_features = input
                .get("features")
                .and_then(Value::as_array)
                .is_some_and(|items| !items.is_empty());
            let has_geometry = tool == "export_spatial_vector"
                && (use_working_aoi || has_batch_id || has_features);
            let snapshot = json!({
                "source": "local_files",
                "export_kind": tool,
                "filename": input.get("filename").cloned().unwrap_or(Value::Null),
                "format": input.get("format").cloned().unwrap_or(Value::Null),
                "batch_id": input.get("batch_id").cloned().unwrap_or(Value::Null),
                "use_working_aoi": use_working_aoi,
                "has_geometry": has_geometry,
                "range": {
                    "aoi_name": Value::Null,
                    "area_km2": Value::Null,
                    "time_range": Value::Null,
                    "product": format!("{} ({})", field("filename"), field("format")),
                },
                "estimated_bytes": Value::Null,
                "output_dir": input.get("output_dir"),
                "result_count": if use_working_aoi {
                    json!(1)
                } else {
                    input.get("batch_id").map(|_| Value::Null).unwrap_or_else(|| {
                        input.get("rows").and_then(Value::as_array).map(|rows| json!(rows.len()))
                            .or_else(|| input.get("features").map(|features| {
                                features.as_array().map(|items| json!(items.len())).unwrap_or(Value::Null)
                            })).unwrap_or(Value::Null)
                    })
                },
                "already_queued_count": Value::Null,
                "orbit_directions": [],
                "selected_items_preview": [],
            });
            Ok((snapshot, "local_files".to_owned(), serde_json::Map::new()))
        }
        Some(
            tool @ ("geo_compute"
            | "gis_local_process"
            | "gis_external_execute"
            | "geo_vector_prepare"
            | "geo_vector_vectorize"
            | "reconstruct_local_s1_burst_safe"),
        ) => {
            let source = match tool {
                "geo_compute" => "geo_compute".to_owned(),
                "gis_external_execute" => format!(
                    "external_gis:{}",
                    input
                        .get("toolchain")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                ),
                "geo_vector_prepare" | "geo_vector_vectorize" => "geo_vector".to_owned(),
                "reconstruct_local_s1_burst_safe" => "local_burst_safe".to_owned(),
                _ => "local_gis".to_owned(),
            };
            let op_or_action = match tool {
                "geo_compute" => {
                    let script = field("script_rel_path");
                    if script.is_empty() {
                        "geo_compute".to_owned()
                    } else {
                        format!("compute: {script}")
                    }
                }
                "gis_external_execute" => format!(
                    "{}{}",
                    field("action"),
                    if field("algorithm").is_empty() {
                        String::new()
                    } else {
                        format!(": {}", field("algorithm"))
                    }
                ),
                "geo_vector_prepare" => {
                    let target = field("target_type");
                    if target.is_empty() {
                        "影像矢量准备".to_owned()
                    } else {
                        format!("prepare: {target}")
                    }
                }
                "geo_vector_vectorize" => {
                    let job = field("job_id");
                    if job.is_empty() {
                        "影像矢量化导出".to_owned()
                    } else {
                        format!("vectorize: {job}")
                    }
                }
                "reconstruct_local_s1_burst_safe" => "reconstruct_local_s1_burst_safe".to_owned(),
                _ => format!(
                    "{}{}",
                    field("domain"),
                    if field("operation").is_empty() {
                        String::new()
                    } else {
                        format!(": {}", field("operation"))
                    }
                ),
            };
            let out_name = if tool == "geo_compute" {
                Some("scratch/outputs".to_owned())
            } else {
                input
                    .get("output_filename")
                    .or_else(|| input.get("output_name"))
                    .or_else(|| input.get("gis_output_name"))
                    .or_else(|| input.get("gee_artifact_id"))
                    .or_else(|| input.get("job_id"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| {
                        std::path::Path::new(s)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("gis_output")
                            .to_owned()
                    })
            };
            let snapshot = json!({
                "kind": "extension_gis",
                "tool_id": tool,
                "source": source,
                "range": {
                    "aoi_name": Value::Null,
                    "area_km2": Value::Null,
                    "time_range": Value::Null,
                    "product": if op_or_action.trim().is_empty() {
                        tool.to_owned()
                    } else {
                        op_or_action
                    },
                },
                "estimated_bytes": Value::Null,
                "output_dir": out_name.map(Value::String).unwrap_or(Value::Null),
                "result_count": Value::Null,
                "already_queued_count": Value::Null,
                "orbit_directions": [],
                "selected_items_preview": [],
            });
            Ok((snapshot, source, serde_json::Map::new()))
        }
        Some(
            tool @ ("insar_project_create_or_configure"
            | "insar_run_local_dinsar"
            | "insar_run_local_sbas_and_mintpy"
            | "insar_push_result_to_map"),
        ) => {
            let product = match tool {
                "insar_project_create_or_configure" => {
                    let target = field("project_id");
                    if target.is_empty() {
                        format!("create project: {}", field("name"))
                    } else {
                        format!("configure project: {target}")
                    }
                }
                "insar_run_local_dinsar" => "run local burst D-InSAR".to_owned(),
                "insar_run_local_sbas_and_mintpy" => {
                    let with_mintpy = input
                        .get("run_mintpy")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if with_mintpy {
                        "run local SBAS + MintPy L3".to_owned()
                    } else {
                        "run local SBAS stack".to_owned()
                    }
                }
                _ => format!(
                    "push map overlay: {} ({})",
                    field("source_kind"),
                    field("layer_kind")
                ),
            };
            let epoch_count = input
                .get("epochs")
                .and_then(Value::as_array)
                .map(|arr| json!(arr.len()))
                .unwrap_or(Value::Null);
            let snapshot = json!({
                "kind": "extension_insar",
                "tool_id": tool,
                "source": "local_insar",
                "range": {
                    "aoi_name": Value::Null,
                    "area_km2": Value::Null,
                    "time_range": Value::Null,
                    "product": product,
                },
                "estimated_bytes": Value::Null,
                "output_dir": input.get("root_dir").cloned().unwrap_or(Value::Null),
                "result_count": epoch_count,
                "already_queued_count": Value::Null,
                "orbit_directions": [],
                "selected_items_preview": [],
            });
            Ok((snapshot, "local_insar".to_owned(), serde_json::Map::new()))
        }
        Some("open_science_materialize") => {
            let kind = input
                .get("kind")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("file");
            let target = match kind {
                "owid" => input
                    .get("slug")
                    .and_then(Value::as_str)
                    .map(|s| format!("OWID: {s}"))
                    .unwrap_or_else(|| "OWID CSV + metadata".to_owned()),
                "arcgis_layer" => input
                    .get("layer_id")
                    .and_then(Value::as_str)
                    .map(|s| format!("ArcGIS: {s}"))
                    .unwrap_or_else(|| "ArcGIS FeatureServer GeoJSON".to_owned()),
                _ => input
                    .get("filename")
                    .and_then(Value::as_str)
                    .map(|s| format!("Open Science file: {s}"))
                    .unwrap_or_else(|| "Open Science asset".to_owned()),
            };
            let estimated_bytes = input
                .get("expected_size_bytes")
                .and_then(Value::as_u64)
                .map(Value::from)
                .unwrap_or(Value::Null);
            let snapshot = json!({
                "kind": "extension_open_science",
                "tool_id": "open_science_materialize",
                "source": "open_science",
                "range": {
                    "aoi_name": Value::Null,
                    "area_km2": Value::Null,
                    "time_range": Value::Null,
                    "product": target,
                },
                "estimated_bytes": estimated_bytes,
                "output_dir": input.get("workspace_id").cloned().unwrap_or(Value::Null),
                "result_count": 1,
                "already_queued_count": Value::Null,
                "orbit_directions": [],
                "selected_items_preview": [],
            });
            Ok((snapshot, "open_science".to_owned(), serde_json::Map::new()))
        }
        Some(tool) if tool.starts_with("mcp__") => {
            let rest = tool.strip_prefix("mcp__").unwrap_or(tool);
            let (connector, op) = rest.split_once("__").unwrap_or(("mcp", rest));
            let source = format!("mcp:{connector}");
            let summary = format_mcp_card_product_summary(op, input);
            let snapshot = json!({
                "kind": "extension_mcp",
                "tool_id": tool,
                "source": source,
                "range": {
                    "aoi_name": Value::Null,
                    "area_km2": Value::Null,
                    "time_range": Value::Null,
                    "product": summary,
                },
                "estimated_bytes": Value::Null,
                "output_dir": Value::Null,
                "result_count": Value::Null,
                "already_queued_count": Value::Null,
                "orbit_directions": [],
                "selected_items_preview": [],
            });
            Ok((snapshot, source, serde_json::Map::new()))
        }
        _ => Err(HostError::Invalid),
    }
}

fn format_mcp_card_product_summary(op: &str, input: &Value) -> String {
    let Some(obj) = input.as_object() else {
        return op.to_owned();
    };
    if obj.is_empty() {
        return op.to_owned();
    }
    let clip = |s: &str, max_chars: usize| -> String {
        if s.chars().count() <= max_chars {
            return s.to_owned();
        }
        let end = s
            .char_indices()
            .nth(max_chars.saturating_sub(1))
            .map(|(idx, _)| idx)
            .unwrap_or(s.len());
        format!("{}…", s[..end].trim_end())
    };
    const TARGET_KEY_PRIORITY: &[&str] = &[
        "path",
        "file",
        "file_path",
        "filepath",
        "dir",
        "directory",
        "folder",
        "url",
        "uri",
        "endpoint",
        "target",
        "destination",
        "dest",
        "output",
        "output_path",
        "repo",
        "repository",
        "branch",
        "resource",
        "id",
        "name",
        "table",
        "command",
        "cmd",
    ];
    let target_rank = |k: &str| -> usize {
        let lk = k.trim().to_ascii_lowercase();
        TARGET_KEY_PRIORITY
            .iter()
            .position(|&t| t == lk)
            .unwrap_or(usize::MAX)
    };
    let mut entries: Vec<(usize, usize, &String, &Value)> = obj
        .iter()
        .enumerate()
        .map(|(idx, (k, v))| (target_rank(k), idx, k, v))
        .collect();
    entries.sort_by_key(|&(rank, idx, _, _)| (rank, idx));

    let mut parts = Vec::new();
    for (_rank, _idx, k, v) in entries.into_iter().take(4) {
        let norm_k: String = k
            .chars()
            .filter(|c| !matches!(c, '-' | '_') && !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect();
        let is_sensitive_key = [
            "token",
            "secret",
            "password",
            "passwd",
            "cookie",
            "authorization",
            "auth",
            "apikey",
            "accesskey",
            "privatekey",
            "credential",
            "signature",
            "xamz",
            "xgoog",
        ]
        .iter()
        .any(|needle| norm_k.contains(needle))
            || norm_k == "sig";
        if is_sensitive_key {
            let safe_key = if norm_k.contains("authorization")
                || norm_k.contains("signature")
                || norm_k.contains("xamz")
                || norm_k.contains("xgoog")
            {
                format!("{k}: [redacted]")
            } else {
                format!("{k}=[redacted]")
            };
            parts.push(safe_key);
            continue;
        }
        let rendered_val = match v {
            Value::String(s) => {
                let sanitized = crate::web::sanitize_web_prose_for_trace(s);
                let normalized = sanitized.split_whitespace().collect::<Vec<_>>().join(" ");
                format!("\"{}\"", clip(&normalized, 36))
            }
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Null => "null".to_owned(),
            Value::Array(arr) => format!("[{} items]", arr.len()),
            Value::Object(map) => format!("{{{} keys}}", map.len()),
        };
        parts.push(format!("{k}={rendered_val}"));
    }
    format!("{op} ({})", parts.join(", "))
}

/// The registry resource a card's frozen batch or task came from, by the
/// same rule as the service's source list (unified_sources.rs
/// `source_for_route`): explicit `resource_id`, a logical dataset catalogue
/// source, a SAR source by provider and selector (`query.dataset`), or
/// matching `provider_route_id` / `native_collection_id`.
fn source_resource_id(provider: &str, query: &serde_json::Map<String, Value>) -> Option<String> {
    let registry = insar_core::ResourceRegistry::active().ok()?;
    let text = |key: &str| {
        query
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    if let Some(explicit_id) = text("resource_id") {
        if let Some(res) = registry.resource(explicit_id) {
            return Some(res.common().resource_id.clone());
        }
    }
    let by_route_or_dataset = || {
        let provider_candidates: &[&str] = match provider {
            "asf.nasa.earthdata" => &[provider, "asf.catalog"],
            "asf.catalog" => &[provider, "asf.nasa.earthdata"],
            "mpc.stac" => &[provider, "microsoft.planetary-computer"],
            "microsoft.planetary-computer" => &[provider, "mpc.stac"],
            _ => &[provider],
        };
        text("dataset")
            .and_then(|dataset| {
                provider_candidates
                    .iter()
                    .find_map(|p| registry.resource_for_provider_selector(p, dataset))
                    .or_else(|| {
                        registry.resources.iter().find(|res| {
                            let insar_core::ResourceDescriptor::ScienceDataset { science, common } =
                                res
                            else {
                                return false;
                            };
                            !matches!(
                                common.lifecycle,
                                insar_core::StaticCapabilityLifecycle::Reserved
                                    | insar_core::StaticCapabilityLifecycle::Retired
                            ) && science
                                .sar_search
                                .as_ref()
                                .is_some_and(|s| s.selector.eq_ignore_ascii_case(dataset))
                        })
                    })
            })
            .or_else(|| {
                let route_id = text("provider_route_id");
                let native_col = text("native_collection_id");
                if route_id.is_none() && native_col.is_none() {
                    return None;
                }
                registry.resources.iter().find(|res| {
                    res.common().provider_routes.iter().any(|route| {
                        route_id.is_some_and(|id| route.route_id == id)
                            || (provider_candidates.contains(&route.provider_id.as_str())
                                && native_col.is_some_and(|col| {
                                    route.native_collection_id.as_deref() == Some(col)
                                }))
                    })
                })
            })
    };
    let resource = match text("logical_dataset") {
        Some(logical) => text("native_collection_id")
            .and_then(|native_col| {
                registry
                    .catalogue_search_resource_for_source(logical, provider, native_col)
                    .ok()
                    .flatten()
            })
            .or_else(|| {
                registry.resources.iter().find(|res| {
                    let insar_core::ResourceDescriptor::ScienceDataset { science, common } = res
                    else {
                        return false;
                    };
                    if matches!(
                        common.lifecycle,
                        insar_core::StaticCapabilityLifecycle::Reserved
                            | insar_core::StaticCapabilityLifecycle::Retired
                    ) {
                        return false;
                    }
                    science.catalogue_logical_dataset.as_deref() == Some(logical)
                        || science
                            .sar_search
                            .as_ref()
                            .is_some_and(|s| s.logical_dataset.as_deref() == Some(logical))
                        || common.resource_id == logical
                })
            })
            .or_else(by_route_or_dataset),
        None => by_route_or_dataset(),
    }?;
    Some(resource.common().resource_id.clone())
}

/// Products a search tool's (trace-safe) result returned: the items of a batch
/// or workbench page, or the products a finished search kept. `None` for any
/// other tool and for a search that has not finished.
fn result_count(tool_id: &str, summary: &Value) -> Option<u64> {
    match tool_id {
        "batch_page" | "workbench_page" => summary
            .get("items")
            .and_then(Value::as_array)
            .map(|items| items.len() as u64),
        "search_progress" if summary.get("stage").and_then(Value::as_str) == Some("done") => {
            summary.get("items_kept").and_then(Value::as_u64)
        }
        "web_search" => summary
            .get("results")
            .and_then(Value::as_array)
            .map(|items| items.len() as u64),
        _ => None,
    }
}

fn clip_summary_text(text: &str, max_chars: usize) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = normalized.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}

fn is_cacheable_read_tool(tool_id: &str) -> bool {
    matches!(
        tool_id,
        "skill_read"
            | "gee_catalog_search"
            | "gee_search_catalog"
            | "gee_dataset_advisor"
            | "gee_export_preflight"
            | "gee_check_availability"
            | "source_list"
            | "service_readiness"
            | "admin_boundary_search"
            | "gis_raster_inspect"
            | "global_disaster_search"
            | "aoi_validate_boundary"
            | "web_search"
            | "web_fetch"
    )
}

fn canonical_json_for_cache(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by_key(|(a, _)| *a);
            let body = entries
                .into_iter()
                .map(|(k, v)| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).unwrap_or_default(),
                        canonical_json_for_cache(v)
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            format!("{{{body}}}")
        }
        Value::Array(items) => {
            let body = items
                .iter()
                .map(canonical_json_for_cache)
                .collect::<Vec<_>>()
                .join(",");
            format!("[{body}]")
        }
        _ => value.to_string(),
    }
}

fn tool_target_label(tool_id: &str, args: &Value, summary: Option<&Value>) -> Option<String> {
    let safe_args = host::sanitize(args);
    let pick_str = |key: &str| -> Option<String> {
        safe_args
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "[local]")
            .map(str::to_owned)
    };
    let raw = match tool_id {
        "skill_read" => {
            let sid = pick_str("skill_id").or_else(|| pick_str("id"));
            let path = pick_str("file_path").or_else(|| pick_str("path"));
            let query = pick_str("query");
            match (sid, path, query) {
                (Some(s), Some(p), _) => Some(format!("{s} / {p}")),
                (Some(s), None, Some(q)) => Some(format!("{s} · 搜索 {q}")),
                (Some(s), None, None) => Some(s),
                (None, Some(p), _) => Some(p),
                (None, None, Some(q)) => Some(format!("搜索 {q}")),
                _ => None,
            }
        }
        "gee_catalog_search" | "gee_search_catalog" => {
            pick_str("query").or_else(|| pick_str("category"))
        }
        "gee_dataset_advisor" => pick_str("task")
            .or_else(|| pick_str("asset_id"))
            .or_else(|| pick_str("mode")),
        "gee_export_preflight"
        | "gee_check_availability"
        | "gee_cloud_analyze"
        | "gee_chunked_download"
        | "gee_download"
        | "gee_script_inspect" => pick_str("asset_id")
            .or_else(|| pick_str("dataset_id"))
            .or_else(|| pick_str("dataset"))
            .or_else(|| pick_str("collection"))
            .or_else(|| pick_str("product")),
        "nisar_subset_preflight" | "nisar_create_subset_task" => pick_str("product_level")
            .or_else(|| pick_str("granule_id"))
            .or_else(|| pick_str("item_id"))
            .or_else(|| pick_str("batch_id"))
            .or_else(|| pick_str("dataset")),
        "toolset_activate" => pick_str("toolset")
            .or_else(|| pick_str("category"))
            .or_else(|| {
                safe_args
                    .get("toolsets")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .filter(|s| !s.is_empty())
            }),
        "capabilities_get" => pick_str("resource_id").or_else(|| pick_str("provider")),
        "service_readiness" | "account_readiness" | "credential_readiness" => {
            pick_str("provider").or_else(|| pick_str("service"))
        }
        "search_start" => pick_str("resource_id")
            .or_else(|| pick_str("source_id"))
            .or_else(|| pick_str("product")),
        "search_progress" => pick_str("request_id").or_else(|| {
            summary
                .and_then(|s| s.get("resource_id").or_else(|| s.get("source_id")))
                .and_then(Value::as_str)
                .map(str::to_owned)
        }),
        "batch_page" | "workbench_page" => pick_str("batch_id"),
        "admin_boundary_search" => pick_str("query").or_else(|| pick_str("name")),
        "global_disaster_search" => pick_str("keyword").or_else(|| pick_str("min_alert_level")),
        "aoi_validate_boundary" => safe_args
            .get("bbox")
            .and_then(Value::as_array)
            .filter(|a| a.len() == 4)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_f64)
                    .map(|n| format!("{n:.2}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .filter(|s| !s.is_empty()),
        "working_aoi_set" => pick_str("label")
            .or_else(|| pick_str("name"))
            .or_else(|| pick_str("admin_code")),
        "task_detail" | "task_action" | "task_event_page" => pick_str("task_id"),
        "task_page" => pick_str("status").or_else(|| pick_str("bucket")),
        "map_workspace_action" | "goal_manifest" => pick_str("action"),
        "gis_raster_inspect" | "gis_local_process" | "gis_external_execute" => {
            pick_str("operation")
                .or_else(|| pick_str("op"))
                .or_else(|| pick_str("dataset"))
        }
        "plan_local_s1_burst_safe" | "reconstruct_local_s1_burst_safe" => pick_str("input_dir"),
        "geo_vector_prepare" => pick_str("target_type")
            .or_else(|| pick_str("gee_artifact_id"))
            .or_else(|| pick_str("gis_output_name"))
            .or_else(|| pick_str("source_ref")),
        "geo_vector_inspect_tile" => match (pick_str("tile_id"), pick_str("job_id")) {
            (Some(tile), Some(job)) => Some(format!("{job} / {tile}")),
            (Some(tile), None) => Some(tile),
            (None, Some(job)) => Some(job),
            (None, None) => None,
        },
        "geo_vector_vectorize" => pick_str("job_id").or_else(|| pick_str("target_type")),
        "web_search" => pick_str("query"),
        "web_fetch" => pick_str("url")
            .or_else(|| pick_str("source_id"))
            .or_else(|| {
                summary
                    .and_then(|s| s.get("url").and_then(Value::as_str))
                    .map(str::to_owned)
            }),
        _ => pick_str("target")
            .or_else(|| pick_str("dataset_id"))
            .or_else(|| pick_str("resource_id"))
            .or_else(|| pick_str("query"))
            .or_else(|| pick_str("name"))
            .or_else(|| pick_str("task_id"))
            .or_else(|| pick_str("batch_id")),
    };
    raw.map(|s| clip_summary_text(&history::outbound_text(&s), 80))
        .filter(|s| !s.is_empty())
}

fn format_compact_value(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => {
            let cleaned = history::outbound_text(s);
            let trimmed = cleaned.trim();
            (!trimmed.is_empty()).then(|| clip_summary_text(trimmed, 120))
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                return Some("[]".to_owned());
            }
            if arr.len() <= 6
                && arr
                    .iter()
                    .all(|item| item.is_string() || item.is_number() || item.is_boolean())
            {
                let items: Vec<String> = arr
                    .iter()
                    .map(|item| match item {
                        Value::String(s) => clip_summary_text(&history::outbound_text(s), 40),
                        other => other.to_string(),
                    })
                    .collect();
                Some(format!("[{}]", items.join(", ")))
            } else {
                Some(format!("[{} 项]", arr.len()))
            }
        }
        other => Some(clip_summary_text(&other.to_string(), 120)),
    }
}

fn tool_input_summary(args: &Value) -> Option<String> {
    let safe = host::sanitize(args);
    let obj = safe.as_object()?;
    if obj.is_empty() {
        return Some("无额外参数".to_owned());
    }
    let mut parts = Vec::new();
    for (k, v) in obj {
        let Some(val_str) = format_compact_value(v) else {
            continue;
        };
        parts.push(format!("{k}: {val_str}"));
    }
    if parts.is_empty() {
        Some("无额外参数".to_owned())
    } else {
        Some(clip_summary_text(&parts.join(" · "), 420))
    }
}

struct BoundaryPreview {
    bbox: [f64; 4],
    admin_code: Option<String>,
    provider: Option<String>,
    display_name: Option<String>,
}

fn extract_boundary_preview_item(obj: &serde_json::Map<String, Value>) -> Option<BoundaryPreview> {
    let bbox_arr = obj.get("bbox").and_then(Value::as_array)?;
    if bbox_arr.len() != 4 {
        return None;
    }
    let bbox = [
        bbox_arr.first()?.as_f64()?,
        bbox_arr.get(1)?.as_f64()?,
        bbox_arr.get(2)?.as_f64()?,
        bbox_arr.get(3)?.as_f64()?,
    ];
    if !bbox.iter().all(|v| v.is_finite()) {
        return None;
    }
    let pick = |keys: &[&str]| -> Option<String> {
        keys.iter()
            .find_map(|k| obj.get(*k).and_then(Value::as_str))
            .map(history::outbound_text)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    let admin_code = pick(&["admin_code", "code", "adcode", "provider_object_id"]);
    let provider = pick(&["provider"]).or_else(|| {
        admin_code.as_deref().and_then(|c| {
            if c.starts_with("nominatim:")
                || c.starts_with("relation:")
                || c.starts_with("way:")
                || c.starts_with("node:")
            {
                Some("nominatim".to_owned())
            } else if c.starts_with("datav:")
                || (c.len() == 6 && c.bytes().all(|b| b.is_ascii_digit()))
            {
                Some("datav".to_owned())
            } else {
                None
            }
        })
    });
    let display_name = pick(&["display_name", "full_name", "name", "label"]);
    Some(BoundaryPreview {
        bbox,
        admin_code,
        provider,
        display_name,
    })
}

fn extract_boundary_preview(tool_id: &str, summary: &Value) -> Option<BoundaryPreview> {
    if tool_id != "admin_boundary_search" {
        return None;
    }
    for key in ["candidates", "items", "results", "matches"] {
        if let Some(arr) = summary.get(key).and_then(Value::as_array) {
            for item in arr {
                if let Some(obj) = item.as_object() {
                    if let Some(found) = extract_boundary_preview_item(obj) {
                        return Some(found);
                    }
                }
            }
        }
    }
    summary.as_object().and_then(extract_boundary_preview_item)
}

fn format_bytes_short(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn tool_output_summary(tool_id: &str, summary: &Value) -> Option<String> {
    let safe = host::sanitize(summary);
    let cached = safe.get("cached_same_run") == Some(&Value::Bool(true));

    // Surface concrete error / denial diagnostics first so failed tool rows
    // always explain why they failed instead of rendering empty.
    let failed_flag = safe.get("ok") == Some(&Value::Bool(false))
        || safe.get("error").is_some_and(|v| !v.is_null());
    if failed_flag {
        let reason = safe
            .get("reason")
            .or_else(|| safe.get("error"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "[local]");
        let msg = safe
            .get("message_zh")
            .or_else(|| safe.get("message"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|m| !m.is_empty() && *m != "[local]");
        // Keep the concrete sanitized `detail` (the specific conflict,
        // e.g. which fields clash) so failed rows explain why; the generic
        // message_zh alone hides the real cause from the UI and the model.
        // Skip placeholders and a detail that only restates the message.
        let detail = safe
            .get("detail")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|d| !d.is_empty() && *d != "[local]" && Some(*d) != msg)
            .map(|d| d.chars().take(160).collect::<String>());
        let mut combined = match (reason, msg) {
            (Some(r), Some(m)) => format!("{r}：{m}"),
            (None, Some(m)) => m.to_owned(),
            (Some(r), None) => format!("执行未通过：{r}"),
            (None, None) => "工具调用未成功".to_owned(),
        };
        if let Some(d) = detail {
            combined = format!("{combined}（{d}）");
        }
        let clean = clip_summary_text(&history::outbound_text(&combined), 420);
        return (!clean.is_empty()).then_some(clean);
    }

    let body = match tool_id {
        "skill_read" => {
            let sid = safe
                .get("skill_id")
                .and_then(Value::as_str)
                .unwrap_or("skill");
            if let Some(files) = safe.get("files").and_then(Value::as_array) {
                let names: Vec<String> = files
                    .iter()
                    .filter_map(|f| f.get("path").and_then(Value::as_str))
                    .take(4)
                    .map(history::outbound_text)
                    .collect();
                let total_bytes: u64 = files
                    .iter()
                    .filter_map(|f| f.get("bytes").and_then(Value::as_u64))
                    .sum();
                if names.is_empty() {
                    format!("{sid}: 共 {} 个文件", files.len())
                } else {
                    format!(
                        "{sid}: {}（共 {} 个文件, {} B）",
                        names.join(", "),
                        files.len(),
                        total_bytes
                    )
                }
            } else if let Some(matches) = safe.get("matches").and_then(Value::as_array) {
                format!("{sid}: 命中 {} 处匹配片段", matches.len())
            } else {
                let path = safe
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("SKILL.md");
                let bytes = safe.get("bytes").and_then(Value::as_u64);
                match bytes {
                    Some(b) => format!("{sid}/{path} ({b} B)"),
                    None => format!("{sid}/{path}"),
                }
            }
        }
        "source_list" => {
            if let Some(arr) = safe.as_array().or_else(|| {
                safe.get("sources")
                    .or_else(|| safe.get("resources"))
                    .and_then(Value::as_array)
            }) {
                let names: Vec<String> = arr
                    .iter()
                    .filter_map(|item| {
                        item.get("display_name_zh")
                            .or_else(|| item.get("display_name"))
                            .or_else(|| item.get("name"))
                            .or_else(|| item.get("resource_id"))
                            .and_then(Value::as_str)
                    })
                    .take(4)
                    .map(history::outbound_text)
                    .collect();
                if names.is_empty() {
                    format!("共 {} 个可用数据源", arr.len())
                } else {
                    let suffix = if arr.len() > names.len() { " 等" } else { "" };
                    format!("共 {} 个数据源：{}{suffix}", arr.len(), names.join("、"))
                }
            } else {
                String::new()
            }
        }
        "scan_local_directory" => {
            let total = safe.get("total_files").and_then(Value::as_u64).unwrap_or(0);
            let eo = safe
                .get("eo_file_count")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let zero = safe
                .get("zero_byte_files")
                .and_then(Value::as_array)
                .map(|a| a.len())
                .unwrap_or(0);
            let dup_names = safe
                .get("duplicate_basenames")
                .and_then(Value::as_array)
                .map(|a| a.len())
                .unwrap_or(0);
            let dup_dates = safe
                .get("duplicate_acquisition_dates")
                .and_then(Value::as_array)
                .map(|a| a.len())
                .unwrap_or(0);
            format!("目录审计：共 {total} 个文件（EO 遥感文件 {eo} 个），零字节 {zero} 个，重名 {dup_names} 组，重复成像日期 {dup_dates} 组")
        }
        "export_local_table" | "write_local_document" | "export_spatial_vector" => {
            let exported = &safe["export"];
            let filename = exported
                .get("filename")
                .and_then(Value::as_str)
                .unwrap_or("");
            let size = exported
                .get("size_bytes")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let renamed = exported
                .get("renamed_from_existing")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let count = exported
                .get("row_count")
                .and_then(Value::as_u64)
                .or_else(|| exported.get("feature_count").and_then(Value::as_u64))
                .unwrap_or(0);
            let unit = if safe
                .get("export")
                .and_then(|e| e.get("format"))
                .and_then(Value::as_str)
                == Some("shp")
            {
                "个要素"
            } else {
                "行"
            };
            let suffix = if renamed {
                "（同名文件已存在，另存为带 _1 后缀的新文件）"
            } else {
                ""
            };
            format!("已导出 {filename}（{count}{unit}，{size} 字节）{suffix}")
        }
        "task_overview" => {
            let queue_len = safe.get("queue").and_then(Value::as_array).map(Vec::len);
            let history_len = safe.get("history").and_then(Value::as_array).map(Vec::len);
            let total_queue = safe
                .get("queue_total")
                .and_then(Value::as_u64)
                .or_else(|| queue_len.map(|n| n as u64));
            let total_history = safe
                .get("history_total")
                .and_then(Value::as_u64)
                .or_else(|| history_len.map(|n| n as u64));
            let active_count = safe
                .get("queue")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter(|t| {
                            matches!(
                                t.get("status").and_then(Value::as_str),
                                Some("running" | "queued" | "resuming")
                            )
                        })
                        .count()
                })
                .unwrap_or(0);
            match (total_queue, total_history) {
                (Some(q), Some(h)) if active_count > 0 => {
                    format!("下载队列 {q} 项（活跃 {active_count} 项），历史记录 {h} 项")
                }
                (Some(q), Some(h)) => format!("下载队列 {q} 项，历史记录 {h} 项"),
                _ => String::new(),
            }
        }
        "working_aoi_get" => {
            let state = safe.get("state").and_then(Value::as_str).unwrap_or("none");
            if state == "none" {
                "当前未设置工作区 AOI".to_owned()
            } else {
                let name = safe
                    .get("display_name")
                    .or_else(|| safe.get("name"))
                    .and_then(Value::as_str)
                    .map(history::outbound_text)
                    .unwrap_or_else(|| "工作区".to_owned());
                if let Some(area) = safe.get("area_km2").and_then(Value::as_f64) {
                    format!("当前工作区：{name}（约 {:.1} km²）", area)
                } else {
                    format!("当前工作区：{name}")
                }
            }
        }
        "admin_boundary_search" => {
            let items = safe
                .get("candidates")
                .or_else(|| safe.get("items"))
                .and_then(Value::as_array);
            if let Some(arr) = items {
                let top: Vec<String> = arr
                    .iter()
                    .take(3)
                    .filter_map(|c| {
                        let name = c
                            .get("display_name")
                            .or_else(|| c.get("name"))
                            .and_then(Value::as_str)?;
                        let code = c
                            .get("admin_code")
                            .or_else(|| c.get("code"))
                            .and_then(Value::as_str);
                        Some(match code {
                            Some(cd) => format!("{} ({})", history::outbound_text(name), cd),
                            None => history::outbound_text(name),
                        })
                    })
                    .collect();
                if top.is_empty() {
                    format!("找到 {} 个匹配行政区", arr.len())
                } else {
                    format!("找到 {} 个行政区：{}", arr.len(), top.join("、"))
                }
            } else {
                String::new()
            }
        }
        "workbench_page" | "batch_page" => {
            let total = safe
                .get("total")
                .or_else(|| safe.get("total_count"))
                .and_then(Value::as_u64);
            let items = safe
                .get("items")
                .or_else(|| safe.get("products"))
                .and_then(Value::as_array)
                .map(Vec::len);
            let batches = safe.get("batches").and_then(Value::as_array).map(Vec::len);
            match (items, total, batches) {
                (Some(n), Some(t), _) => format!("本页返回 {n} 条（共 {t} 条）"),
                (Some(n), None, _) => format!("本页返回 {n} 条产品"),
                (None, Some(t), Some(b)) => format!("返回 {b} 个批次（共 {t} 个）"),
                (None, None, Some(b)) => format!("返回 {b} 个检索批次"),
                _ => String::new(),
            }
        }
        "task_page" | "task_event_page" => {
            let items = safe
                .get("items")
                .or_else(|| safe.get("events"))
                .or_else(|| safe.get("tasks"))
                .and_then(Value::as_array)
                .map(Vec::len);
            let total = safe
                .get("total")
                .or_else(|| safe.get("total_count"))
                .and_then(Value::as_u64);
            match (items, total) {
                (Some(n), Some(t)) => format!("本页返回 {n} 条（共 {t} 条）"),
                (Some(n), None) => format!("本页返回 {n} 条记录"),
                _ => String::new(),
            }
        }
        "service_readiness" | "account_readiness" | "credential_readiness" => {
            if let Some(providers) = safe
                .get("providers")
                .or_else(|| safe.get("accounts"))
                .and_then(Value::as_object)
            {
                let mut ready = 0usize;
                for v in providers.values() {
                    if v.get("ready") == Some(&Value::Bool(true))
                        || v.get("authenticated") == Some(&Value::Bool(true))
                        || v.get("configured") == Some(&Value::Bool(true))
                        || v.as_str() == Some("ready")
                    {
                        ready += 1;
                    }
                }
                format!("共检测 {} 项服务/账号（就绪 {ready} 项）", providers.len())
            } else if let Some(arr) = safe
                .get("providers")
                .or_else(|| safe.get("services"))
                .or_else(|| safe.get("accounts"))
                .and_then(Value::as_array)
            {
                let ready = arr
                    .iter()
                    .filter(|v| {
                        v.get("ready") == Some(&Value::Bool(true))
                            || v.get("authenticated") == Some(&Value::Bool(true))
                            || v.get("configured") == Some(&Value::Bool(true))
                    })
                    .count();
                format!("共检测 {} 项服务/账号（就绪 {ready} 项）", arr.len())
            } else {
                String::new()
            }
        }
        "toolset_activate" => {
            let activated = safe
                .get("activated")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            if activated.is_empty() {
                "已更新激活工具包".to_owned()
            } else {
                format!("已解锁工具包：{activated}")
            }
        }
        "web_search" => {
            let provider = safe
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("auto");
            let count = safe
                .get("results")
                .and_then(Value::as_array)
                .map(|a| a.len())
                .unwrap_or(0);
            format!("联网检索 {count} 条结果（{provider}）")
        }
        "web_fetch" => {
            let sid = safe
                .get("source_id")
                .and_then(Value::as_str)
                .map(|s| format!("[{s}] "))
                .unwrap_or_default();
            let title = safe
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| safe.get("url").and_then(Value::as_str))
                .unwrap_or("网页正文");
            let bytes = safe.get("bytes_read").and_then(Value::as_u64);
            match bytes {
                Some(b) => format!("{sid}已读取 {title} ({})", format_bytes_short(b)),
                None => format!("{sid}已读取 {title}"),
            }
        }
        "nisar_subset_preflight" => {
            let eligible = safe
                .get("eligible_count")
                .and_then(Value::as_u64)
                .or_else(|| {
                    safe.get("eligible_items")
                        .and_then(Value::as_array)
                        .map(|a| a.len() as u64)
                });
            let geom = safe.get("geometry_mode").and_then(Value::as_str);
            let sub_b = safe.get("estimated_subset_bytes").and_then(Value::as_u64);
            let full_b = safe.get("estimated_full_bytes").and_then(Value::as_u64);
            let mut segs = Vec::new();
            if let Some(n) = eligible {
                segs.push(format!("命中 {n} 景可裁剪产品"));
            }
            if let Some(g) = geom {
                segs.push(format!("几何模式: {g}"));
            }
            if let (Some(s), Some(f)) = (sub_b, full_b) {
                segs.push(format!(
                    "预估 {} / 原始 {}",
                    format_bytes_short(s),
                    format_bytes_short(f)
                ));
            }
            segs.join(" · ")
        }
        "geo_vector_prepare" => {
            let tiles = safe.get("tile_count").and_then(Value::as_u64);
            let confirm = safe.get("confirm_required").and_then(Value::as_bool) == Some(true);
            let crs = safe.get("crs").and_then(Value::as_str);
            let mut segs = Vec::new();
            if confirm {
                segs.push("瓦片数超过自动上限，待确认".to_owned());
            }
            if let Some(n) = tiles {
                segs.push(format!("{n} 个瓦片"));
            }
            if let Some(c) = crs {
                segs.push(history::outbound_text(c));
            }
            segs.join(" · ")
        }
        "geo_vector_inspect_tile" => {
            let tile_id = safe.get("tile_id").and_then(Value::as_str);
            let w = safe.get("preview_width").and_then(Value::as_u64);
            let h = safe.get("preview_height").and_then(Value::as_u64);
            match (tile_id, w, h) {
                (Some(t), Some(w), Some(h)) => format!("瓦片 {t} ({w}×{h}) 已送入视觉上下文"),
                (Some(t), _, _) => format!("瓦片 {t} 已送入视觉上下文"),
                _ => "瓦片图像已送入视觉上下文".to_owned(),
            }
        }
        "geo_vector_vectorize" => {
            let poly = safe
                .pointer("/feature_counts/polygons")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let line = safe
                .pointer("/feature_counts/lines")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let pt = safe
                .pointer("/feature_counts/points")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let total = poly + line + pt;
            format!("候选要素 {total} 个（面 {poly} / 线 {line} / 点 {pt}）· 待人工复核")
        }
        _ => String::new(),
    };

    let body = if !body.is_empty() {
        body
    } else if let Some(msg) = safe
        .get("message_zh")
        .or_else(|| safe.get("summary_zh"))
        .or_else(|| safe.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|m| !m.is_empty() && *m != "[local]")
    {
        clip_summary_text(&history::outbound_text(msg), 380)
    } else if let Some(obj) = safe.as_object() {
        let mut parts = Vec::new();
        for (k, v) in obj {
            if k == "cached_same_run" || k == "content" || k == "script_preview" || v.is_null() {
                continue;
            }
            let rendered = match v {
                Value::Array(arr) => {
                    if arr.len() <= 4
                        && arr
                            .iter()
                            .all(|x| x.is_string() || x.is_number() || x.is_boolean())
                    {
                        let joined = arr
                            .iter()
                            .map(|x| match x {
                                Value::String(s) => {
                                    clip_summary_text(&history::outbound_text(s), 40)
                                }
                                other => other.to_string(),
                            })
                            .collect::<Vec<_>>()
                            .join(", ");
                        format!("[{joined}]")
                    } else {
                        format!("[{} 项]", arr.len())
                    }
                }
                Value::Object(inner) => format!("{{{}}}", inner.len()),
                Value::String(s) => clip_summary_text(&history::outbound_text(s), 100),
                other => other.to_string(),
            };
            parts.push(format!("{k}: {rendered}"));
            if parts.len() >= 8 {
                break;
            }
        }
        if parts.is_empty() {
            return None;
        }
        clip_summary_text(&parts.join(" · "), 420)
    } else {
        clip_summary_text(&safe.to_string(), 320)
    };
    let clean = clip_summary_text(&body, 420);
    if clean.is_empty() {
        None
    } else if cached {
        Some(format!("复用本轮相同参数缓存 · {clean}"))
    } else {
        Some(clean)
    }
}

fn is_allowlisted_open_geodata_agent_dataset(dataset: &str) -> bool {
    matches!(
        dataset.trim().to_ascii_lowercase().as_str(),
        "aws_sentinel1_grd"
            | "sentinel1_grd_aws"
            | "noaa_aws_weather"
            | "noaa_gfs"
            | "noaa_goes"
            | "overture_maps"
            | "overture"
            | "open_dem_tiles"
            | "dem_tiles"
            | "whu_clcd"
            | "tum_eot20"
            | "gebco_2026"
            | "noaa_etopo_2022"
            | "esri_wayback_versions"
            | "esri_wayback_probe_zoom"
            | "esri_wayback_scan_start"
            | "esri_wayback_scan_status"
            | "esri_wayback_scan_cancel"
            | "bhoonidhi_eos04_mrs_l2b"
            | "bhoonidhi_resourcesat_liss4"
            | "bhoonidhi_irs1a_liss"
            | "bhoonidhi_eos04_sm"
            | "opera_rtc_s1"
            | "mpc_s1_rtc"
            | "comet_licsar"
            | "gem_active_faults"
    )
}

/// Extension tools that trigger real downloads / task-creation side effects and
/// MUST obey the session's permission mode (`ConfirmChanges` never auto-starts).
/// For `open_geodata_query`, enforce deny-by-default: ONLY allowlisted read-only
/// open-data catalog datasets without any download/output flags skip the confirm gate.
fn open_geodata_query_has_side_effect(args: &Value) -> bool {
    let dataset = args.get("dataset").and_then(Value::as_str).unwrap_or("");
    if !is_allowlisted_open_geodata_agent_dataset(dataset) {
        return true;
    }
    let has_output_path = ["output_path", "output_root", "output_dir"]
        .iter()
        .any(|k| {
            args.get(*k)
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
        })
        || args.get("gee_params").is_some_and(|gp| {
            ["output_path", "output_dir", "output_root"]
                .iter()
                .any(|k| {
                    gp.get(*k)
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
                })
        });
    if has_output_path {
        return true;
    }
    if args
        .get("tool_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .is_some_and(|t| {
            !t.is_empty() && !t.eq_ignore_ascii_case("search") && !t.eq_ignore_ascii_case("preview")
        })
    {
        return true;
    }
    if args
        .get("keyword")
        .and_then(Value::as_str)
        .is_some_and(|kw| {
            kw.split(['|', ',', ';'])
                .any(|tok| tok.trim().eq_ignore_ascii_case("download"))
        })
    {
        return true;
    }
    args.get("gee_params")
        .and_then(|v| v.get("download"))
        .and_then(Value::as_bool)
        == Some(true)
}

fn is_side_effect_download_extension_tool(tool_id: &str, args: &Value) -> bool {
    match tool_id {
        "nisar_create_subset_task" | "gee_chunked_download" | "gee_download" => true,
        "open_geodata_query" => open_geodata_query_has_side_effect(args),
        _ => false,
    }
}

fn is_side_effect_geo_vector_tool(tool_id: &str) -> bool {
    matches!(tool_id, "geo_vector_prepare" | "geo_vector_vectorize")
}

fn geo_vector_has_unverified_dir_override(tool_id: &str, args: &Value) -> bool {
    is_side_effect_geo_vector_tool(tool_id)
        && ["output_root", "output_dir", "job_dir"].iter().any(|k| {
            args.get(*k)
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
        })
}

fn is_side_effect_local_execution_tool(tool_id: &str) -> bool {
    matches!(
        tool_id,
        "geo_compute"
            | "gis_external_execute"
            | "gis_local_process"
            | "reconstruct_local_s1_burst_safe"
    )
}

fn is_valid_geo_bbox_array(arr: &[Value]) -> bool {
    if arr.len() != 4 {
        return false;
    }
    let Some(w) = arr[0].as_f64() else {
        return false;
    };
    let Some(s) = arr[1].as_f64() else {
        return false;
    };
    let Some(e) = arr[2].as_f64() else {
        return false;
    };
    let Some(n) = arr[3].as_f64() else {
        return false;
    };
    w.is_finite()
        && s.is_finite()
        && e.is_finite()
        && n.is_finite()
        && (-180.0..=180.0).contains(&w)
        && (-180.0..=180.0).contains(&e)
        && (-90.0..=90.0).contains(&s)
        && (-90.0..=90.0).contains(&n)
        && w < e
        && s < n
}

fn is_supported_open_geodata_dataset(ds_lc: &str) -> bool {
    matches!(
        ds_lc,
        "open_dem_tiles"
            | "dem_tiles"
            | "mca_xzqh"
            | "mca_placename"
            | "datav_bound"
            | "open_meteo_era5"
            | "overpass_osm"
            | "worldpop"
            | "whitebox_run"
            | "whitebox"
            | "duckdb_sql"
            | "duckdb"
            | "xyz_satellite_tiles"
            | "xyz_tiles"
            | "satellite_tiles"
            | "mpc_stac_science"
            | "esa_worldcover"
            | "jrc_gsw"
            | "alos_palsar_mosaic"
            | "modis_ndvi"
            | "sentinel_5p"
            | "asf_cmr_science"
            | "opera_disp_s1"
            | "aria_s1_gunw"
            | "nisar_asf_cmr"
            | "nisar_products"
            | "nasa_black_marble"
            | "black_marble"
            | "viirs_black_marble"
            | "nasa_emit"
            | "emit"
            | "emit_l2a"
            | "nasa_ecostress"
            | "ecostress"
            | "ecostress_l2t"
            | "dlr_enmap"
            | "enmap"
            | "enmap_l2a"
            | "usgs_earthquake"
            | "ngl_gnss"
            | "comet_licsar"
            | "ionospheric_ionex"
            | "igs_gim"
            | "nisar_orbit_oe"
            | "copernicus_pod_orbit"
            | "sentinel_2_l1c"
            | "sentinel_3_standard"
            | "gee_account_status"
            | "gee_account_reveal"
            | "gee_account_save"
            | "gee_account_clear"
            | "gee_account_verify"
            | "gee_catalog"
            | "gee_catalog_search"
            | "gee_recommend_datasets"
            | "gee_compare_datasets"
            | "gee_verify_dataset"
            | "gee_dataset_advisor"
            | "gee_export_preflight"
            | "gee_dataset_bands"
            | "gee_check_availability"
            | "gee_cloud_analyze"
            | "gee_chunked_download"
            | "gee_download"
            | "gee_artifact_get"
            | "gee_script_env_status"
            | "gee_script_inspect"
            | "gee_script_preview"
            | "gee_script_execute"
            | "gee_quota_status"
            | "gee_map_tiles"
            | "gee_tiles"
            | "gee_tile_fetcher"
            | "bhoonidhi_sband_products"
            | "bhoonidhi_eos04_mrs_l2b"
            | "bhoonidhi_resourcesat_liss4"
            | "bhoonidhi_irs1a_liss"
            | "bhoonidhi_eos04_sm"
            | "opera_rtc_s1"
            | "mpc_s1_rtc"
            | "gem_active_faults"
            | "nisar_hdf5_subset"
            | "scan_local_slc_dates"
            | "whu_clcd"
            | "tum_eot20"
            | "gebco_2026"
            | "noaa_etopo_2022"
            | "aws_sentinel1_grd"
            | "sentinel1_grd_aws"
            | "noaa_aws_weather"
            | "noaa_gfs"
            | "noaa_goes"
            | "overture_maps"
            | "overture"
            | "esri_wayback_versions"
            | "esri_wayback_probe_zoom"
            | "esri_wayback_scan_start"
            | "esri_wayback_scan_status"
            | "esri_wayback_scan_cancel"
            | "usgs_declass"
            | "usgs_keyhole"
            | "corona2"
            | "declassii"
            | "declassiii"
    )
}

fn validate_extension_tool_args_before_approval(tool_id: &str, args: &Value) -> Option<Value> {
    match tool_id {
        "reconstruct_local_s1_burst_safe" => {
            let has_input_dir = args
                .get("input_dir")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            if !has_input_dir {
                return Some(json!({
                    "ok": false,
                    "tool_id": "reconstruct_local_s1_burst_safe",
                    "code": "TOOL_ARGS_INVALID",
                    "error": "LOCAL_BURST_SAFE_INVALID_INPUT_DIR: input_dir must be a non-empty local directory path",
                }));
            }
            None
        }
        "gis_local_process" => {
            let domain = args
                .get("domain")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let op = args
                .get("operation")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_ascii_lowercase();
            let valid = match domain {
                "raster" => {
                    let has_sources =
                        args.get("sources")
                            .and_then(Value::as_array)
                            .is_some_and(|arr| {
                                !arr.is_empty()
                                    && arr
                                        .iter()
                                        .any(|v| v.as_str().is_some_and(|s| !s.trim().is_empty()))
                            });
                    let op_supported = matches!(
                        op.as_str(),
                        "clip"
                            | "translate"
                            | "reproject"
                            | "mosaic"
                            | "slope"
                            | "aspect"
                            | "hillshade"
                            | "tpi"
                            | "tri"
                            | "roughness"
                            | "ndvi"
                            | "ndwi"
                            | "nbr"
                            | "band_math"
                    );
                    let has_clip_geojson = args.get("clip_geojson").is_some_and(|v| {
                        !v.is_null() && v.as_str().is_none_or(|s| !s.trim().is_empty())
                    });
                    if has_sources && op_supported && has_clip_geojson {
                        return Some(json!({
                            "ok": false,
                            "tool_id": tool_id,
                            "code": "TOOL_ARGS_INVALID",
                            "error": "GIS_LOCAL_UNSUPPORTED_CLIP_GEOJSON: 栅格局部处理不支持 clip_geojson，请改用 crop_bbox",
                        }));
                    }
                    let has_invalid_crop_bbox = args
                        .get("crop_bbox")
                        .filter(|v| !v.is_null())
                        .is_some_and(|v| !v.as_array().is_some_and(|a| is_valid_geo_bbox_array(a)));
                    let op_args_ok = if has_invalid_crop_bbox || has_clip_geojson {
                        false
                    } else {
                        match op.as_str() {
                            "reproject" => args
                                .get("target_crs")
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.trim().is_empty()),
                            "clip" => args
                                .get("crop_bbox")
                                .and_then(Value::as_array)
                                .is_some_and(|a| is_valid_geo_bbox_array(a)),
                            _ => true,
                        }
                    };
                    has_sources && op_supported && op_args_ok
                }
                "vector" => {
                    let has_input = args
                        .get("input_path")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty());
                    let op_supported = matches!(op.as_str(), "buffer" | "convert");
                    let op_args_ok = match op.as_str() {
                        "buffer" => args
                            .get("distance_m")
                            .and_then(Value::as_f64)
                            .is_some_and(|d| d.is_finite() && d > 0.0 && d <= 1_000_000.0),
                        "convert" => args
                            .get("output_format")
                            .or_else(|| args.get("output_filename"))
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.trim().is_empty()),
                        _ => false,
                    };
                    has_input && op_supported && op_args_ok
                }
                _ => false,
            };
            if !valid {
                return Some(json!({
                    "ok": false,
                    "tool_id": tool_id,
                    "code": "TOOL_ARGS_INVALID",
                    "error": format!("GIS_LOCAL_INVALID_ARGS: 不支持的 domain='{domain}' / operation='{op}' 或缺少操作必需参数"),
                }));
            }
            None
        }
        "gis_external_execute" => {
            let tc = args
                .get("toolchain")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let act = args
                .get("action")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if tc.is_empty() || act.is_empty() {
                return Some(json!({
                    "ok": false,
                    "tool_id": tool_id,
                    "code": "TOOL_ARGS_INVALID",
                    "error": "GIS_EXTERNAL_INVALID_ARGS: 缺少 toolchain 或 action",
                }));
            }
            None
        }
        "open_geodata_query" => {
            let ds = args
                .get("dataset")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if ds.is_empty() {
                return Some(json!({
                    "ok": false,
                    "tool_id": tool_id,
                    "code": "TOOL_ARGS_INVALID",
                    "error": "OPEN_GEODATA_INVALID_ARGS: 缺少 dataset",
                }));
            }
            let ds_lc = ds.to_ascii_lowercase();
            if !is_supported_open_geodata_dataset(&ds_lc) {
                return Some(json!({
                    "ok": false,
                    "tool_id": tool_id,
                    "code": "UNSUPPORTED_OPEN_GEODATA_DATASET",
                    "error": format!("UNSUPPORTED_OPEN_GEODATA_DATASET: {ds}"),
                }));
            }
            if let Some(bbox_val) = args.get("bbox").filter(|v| !v.is_null()) {
                if !bbox_val
                    .as_array()
                    .is_some_and(|arr| is_valid_geo_bbox_array(arr))
                {
                    return Some(json!({
                        "ok": false,
                        "tool_id": tool_id,
                        "code": "TOOL_ARGS_INVALID",
                        "error": "INVALID_BBOX: bbox 必须为合法的 [west, south, east, north]",
                    }));
                }
            }
            let tool_name = args
                .get("tool_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_ascii_lowercase();
            if !tool_name.is_empty() {
                let allowed = match ds_lc.as_str() {
                    "open_dem_tiles" | "dem_tiles" | "mca_placename" => tool_name == "search",
                    "mca_xzqh"
                    | "open_meteo_era5"
                    | "worldpop"
                    | "usgs_earthquake"
                    | "ngl_gnss"
                    | "sentinel_2_l1c"
                    | "sentinel_3_standard"
                    | "opera_dswx"
                    | "opera_rtc"
                    | "opera_disp"
                    | "aria_s1_gunw"
                    | "nasa_black_marble"
                    | "modis"
                    | "viirs"
                    | "ecostress"
                    | "ecostress_l2t"
                    | "dlr_enmap"
                    | "enmap"
                    | "enmap_l2a"
                    | "comet_licsar" => matches!(tool_name.as_str(), "search" | "download"),
                    "datav_bound"
                    | "overpass_osm"
                    | "xyz_satellite_tiles"
                    | "xyz_tiles"
                    | "satellite_tiles"
                    | "mpc_stac_science"
                    | "ionospheric_ionex"
                    | "igs_gim"
                    | "nisar_orbit_oe"
                    | "cdse_pod"
                    | "gee_catalog"
                    | "whu_clcd"
                    | "tum_eot20"
                    | "gebco_2026"
                    | "noaa_etopo_2022"
                    | "bhoonidhi_eos04_mrs_l2b"
                    | "bhoonidhi_resourcesat_liss4"
                    | "bhoonidhi_irs1a_liss"
                    | "bhoonidhi_eos04_sm"
                    | "opera_rtc_s1"
                    | "gem_active_faults" => {
                        matches!(tool_name.as_str(), "search" | "preview" | "download")
                    }
                    "aws_sentinel1_grd" | "sentinel1_grd_aws" | "mpc_s1_rtc" => {
                        matches!(
                            tool_name.as_str(),
                            "search" | "preview" | "download" | "crop" | "full"
                        )
                    }
                    "noaa_aws_weather" | "noaa_gfs" | "noaa_goes" => {
                        matches!(
                            tool_name.as_str(),
                            "search" | "preview" | "download" | "subset" | "full"
                        )
                    }
                    "overture_maps" | "overture" => {
                        matches!(
                            tool_name.as_str(),
                            "search" | "preview" | "download" | "export_geojson"
                        )
                    }
                    "nisar_hdf5_subset" => {
                        matches!(
                            tool_name.as_str(),
                            "preflight" | "subset" | "crop" | "download"
                        )
                    }
                    "gee_download" | "gee_chunked_download" => tool_name == "download",
                    "gee_script_execute" => matches!(tool_name.as_str(), "execute" | "download"),
                    "gee_quota_status" | "gee_script_env_status" | "esri_wayback_scan_status" => {
                        matches!(tool_name.as_str(), "search" | "status")
                    }
                    "gee_export_preflight" => {
                        matches!(tool_name.as_str(), "search" | "preview" | "preflight")
                    }
                    "gee_script_inspect" => {
                        matches!(tool_name.as_str(), "search" | "preview" | "inspect")
                    }
                    "gee_cloud_analyze" => {
                        matches!(tool_name.as_str(), "search" | "preview" | "analyze")
                    }
                    "gee_verify_dataset" => {
                        matches!(tool_name.as_str(), "search" | "preview" | "verify")
                    }
                    "esri_wayback_scan_cancel" => tool_name == "cancel",
                    "esri_wayback_versions"
                    | "esri_wayback_probe_zoom"
                    | "esri_wayback_scan_start"
                    | "gee_map_tiles"
                    | "gee_tiles"
                    | "gee_tile_fetcher"
                    | "gee_catalog_search"
                    | "gee_recommend_datasets"
                    | "gee_compare_datasets"
                    | "gee_dataset_advisor"
                    | "gee_dataset_bands"
                    | "gee_check_availability"
                    | "gee_artifact_get"
                    | "gee_script_preview" => matches!(tool_name.as_str(), "search" | "preview"),
                    _ => matches!(tool_name.as_str(), "search" | "preview" | "download"),
                };
                if !allowed {
                    return Some(json!({
                        "ok": false,
                        "tool_id": tool_id,
                        "code": "UNSUPPORTED_TOOL_OPERATION",
                        "error": format!("UNSUPPORTED_TOOL_OPERATION: 数据源 {ds} 不支持 tool_name={tool_name}"),
                    }));
                }
            }
            let kw_raw = args.get("keyword").and_then(Value::as_str).unwrap_or("");
            if ds_lc == "open_meteo_era5" {
                let mut era5_has_hour = false;
                let mut era5_var_set = "hourly_insar".to_owned();
                for tok in kw_raw.split('|').map(str::trim).filter(|t| !t.is_empty()) {
                    let low = tok.to_ascii_lowercase();
                    if let Some(hr_raw) = low
                        .strip_prefix("utc_hour:")
                        .or_else(|| low.strip_prefix("hour:"))
                    {
                        let hr = hr_raw.trim().parse::<u32>().ok();
                        if hr.is_none_or(|h| h > 23) {
                            return Some(json!({
                                "ok": false,
                                "tool_id": tool_id,
                                "code": "ERA5_INVALID_FILTER",
                                "error": format!("ERA5_INVALID_FILTER: utc_hour 必须在 0..=23 之间 ({tok})"),
                            }));
                        }
                        era5_has_hour = true;
                    } else if matches!(
                        low.as_str(),
                        "daily_summary" | "hourly_full" | "hourly_insar"
                    ) {
                        era5_var_set = low;
                    } else if !matches!(low.as_str(), "search" | "preview" | "download")
                        && !low.contains("..")
                    {
                        return Some(json!({
                            "ok": false,
                            "tool_id": tool_id,
                            "code": "ERA5_INVALID_FILTER",
                            "error": format!("ERA5_INVALID_FILTER: 未知的 ERA5 筛选条件 '{tok}'"),
                        }));
                    }
                }
                if let Some(dp) = args
                    .get("dem_product")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let dp_low = dp.to_ascii_lowercase();
                    if matches!(
                        dp_low.as_str(),
                        "daily_summary" | "hourly_full" | "hourly_insar"
                    ) {
                        era5_var_set = dp_low;
                    } else {
                        return Some(json!({
                            "ok": false,
                            "tool_id": tool_id,
                            "code": "ERA5_INVALID_FILTER",
                            "error": format!("ERA5_INVALID_FILTER: 不支持的 ERA5 变量预设 '{dp}'"),
                        }));
                    }
                }
                if era5_has_hour && era5_var_set == "daily_summary" {
                    return Some(json!({
                        "ok": false,
                        "tool_id": tool_id,
                        "code": "ERA5_UTC_HOUR_DAILY_UNSUPPORTED",
                        "error": "ERA5_UTC_HOUR_DAILY_UNSUPPORTED: daily_summary 日汇总模式不支持按 UTC 时刻筛选",
                    }));
                }
            } else if ds_lc == "whu_clcd" {
                let parse_clcd_date_or_year = |raw: &str| -> Result<i64, String> {
                    let s = raw.trim();
                    if s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()) {
                        let y = s
                            .parse::<i64>()
                            .map_err(|_| format!("WHU_CLCD_INVALID_YEAR_RANGE: 年份无效 '{s}'"))?;
                        if !(1985..=2025).contains(&y) {
                            return Err(format!(
                                "WHU_CLCD_INVALID_YEAR_RANGE: 年份 {y} 超出 1985..=2025"
                            ));
                        }
                        return Ok(y);
                    }
                    let b = s.as_bytes();
                    let is_iso_date = b.len() == 10
                        && b[4] == b'-'
                        && b[7] == b'-'
                        && b[0..4].iter().all(|c| c.is_ascii_digit())
                        && b[5..7].iter().all(|c| c.is_ascii_digit())
                        && b[8..10].iter().all(|c| c.is_ascii_digit());
                    if !is_iso_date {
                        return Err(format!("WHU_CLCD_INVALID_YEAR_RANGE: 日期/年份无效 '{s}'"));
                    }
                    let y = s[0..4].parse::<i64>().unwrap_or(0);
                    let m = s[5..7].parse::<u32>().unwrap_or(0);
                    let d = s[8..10].parse::<u32>().unwrap_or(0);
                    let max_d = match m {
                        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
                        4 | 6 | 9 | 11 => 30,
                        2 => {
                            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
                                29
                            } else {
                                28
                            }
                        }
                        _ => 0,
                    };
                    if max_d == 0 || d == 0 || d > max_d {
                        return Err(format!("WHU_CLCD_INVALID_YEAR_RANGE: 日期无效 '{s}'"));
                    }
                    if !(1985..=2025).contains(&y) {
                        return Err(format!(
                            "WHU_CLCD_INVALID_YEAR_RANGE: 年份 {y} 超出 1985..=2025"
                        ));
                    }
                    Ok(y)
                };
                if let Some(y_val) = args.get("year").filter(|v| !v.is_null()) {
                    let parsed_y = y_val.as_i64().or_else(|| {
                        y_val
                            .as_str()
                            .map(str::trim)
                            .and_then(|s| s.parse::<i64>().ok())
                    });
                    if !matches!(parsed_y, Some(y) if (1985..=2025).contains(&y)) {
                        return Some(json!({
                            "ok": false,
                            "tool_id": tool_id,
                            "code": "WHU_CLCD_INVALID_YEAR_RANGE",
                            "error": format!("WHU_CLCD_INVALID_YEAR_RANGE: 年份 {y_val} 超出 1985..=2025"),
                        }));
                    }
                }
                let start_y = match args
                    .get("start_date")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(parse_clcd_date_or_year)
                    .transpose()
                {
                    Ok(v) => v,
                    Err(msg) => {
                        return Some(json!({
                            "ok": false,
                            "tool_id": tool_id,
                            "code": "WHU_CLCD_INVALID_YEAR_RANGE",
                            "error": msg,
                        }));
                    }
                };
                let end_y = match args
                    .get("end_date")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(parse_clcd_date_or_year)
                    .transpose()
                {
                    Ok(v) => v,
                    Err(msg) => {
                        return Some(json!({
                            "ok": false,
                            "tool_id": tool_id,
                            "code": "WHU_CLCD_INVALID_YEAR_RANGE",
                            "error": msg,
                        }));
                    }
                };
                if let (Some(sy), Some(ey)) = (start_y, end_y) {
                    if sy > ey {
                        return Some(json!({
                            "ok": false,
                            "tool_id": tool_id,
                            "code": "WHU_CLCD_INVALID_YEAR_RANGE",
                            "error": format!("WHU_CLCD_INVALID_YEAR_RANGE: 起始年份 {sy} 大于结束年份 {ey}"),
                        }));
                    }
                }
                for tok in kw_raw.split('|').map(str::trim).filter(|t| !t.is_empty()) {
                    if let Some((sy_s, ey_s)) = tok.split_once("..") {
                        let sy = if sy_s.trim().is_empty() {
                            None
                        } else {
                            parse_clcd_date_or_year(sy_s).ok()
                        };
                        let ey = if ey_s.trim().is_empty() {
                            None
                        } else {
                            parse_clcd_date_or_year(ey_s).ok()
                        };
                        if !matches!((sy, ey), (Some(a), Some(b)) if a <= b) {
                            return Some(json!({
                                "ok": false,
                                "tool_id": tool_id,
                                "code": "WHU_CLCD_INVALID_YEAR_RANGE",
                                "error": format!("WHU_CLCD_INVALID_YEAR_RANGE: 年份范围无效 '{tok}'"),
                            }));
                        }
                    }
                }
            } else if ds_lc == "usgs_earthquake" {
                let mut min_mag: Option<f64> = None;
                let mut max_mag: Option<f64> = None;
                for tok in kw_raw.split('|').map(str::trim).filter(|t| !t.is_empty()) {
                    let low = tok.to_ascii_lowercase();
                    if let Some(v) = low.strip_prefix("minmag:") {
                        let Ok(num) = v.trim().parse::<f64>() else {
                            return Some(
                                json!({"ok": false, "tool_id": tool_id, "code": "TOOL_ARGS_INVALID", "error": format!("USGS minmag 无效: {tok}")}),
                            );
                        };
                        if !num.is_finite() || !(-2.0..=10.0).contains(&num) {
                            return Some(
                                json!({"ok": false, "tool_id": tool_id, "code": "TOOL_ARGS_INVALID", "error": format!("USGS minmag 越界: {tok}")}),
                            );
                        }
                        min_mag = Some(num);
                    } else if let Some(v) = low.strip_prefix("maxmag:") {
                        let Ok(num) = v.trim().parse::<f64>() else {
                            return Some(
                                json!({"ok": false, "tool_id": tool_id, "code": "TOOL_ARGS_INVALID", "error": format!("USGS maxmag 无效: {tok}")}),
                            );
                        };
                        if !num.is_finite() || !(-2.0..=10.0).contains(&num) {
                            return Some(
                                json!({"ok": false, "tool_id": tool_id, "code": "TOOL_ARGS_INVALID", "error": format!("USGS maxmag 越界: {tok}")}),
                            );
                        }
                        max_mag = Some(num);
                    } else if let Some(v) = low.strip_prefix("maxdepth:") {
                        let Ok(num) = v.trim().parse::<f64>() else {
                            return Some(
                                json!({"ok": false, "tool_id": tool_id, "code": "TOOL_ARGS_INVALID", "error": format!("USGS maxdepth 无效: {tok}")}),
                            );
                        };
                        if !num.is_finite() || !(0.0..=1000.0).contains(&num) {
                            return Some(
                                json!({"ok": false, "tool_id": tool_id, "code": "TOOL_ARGS_INVALID", "error": format!("USGS maxdepth 越界: {tok}")}),
                            );
                        }
                    }
                }
                if let (Some(mn), Some(mx)) = (min_mag, max_mag) {
                    if mn > mx {
                        return Some(
                            json!({"ok": false, "tool_id": tool_id, "code": "TOOL_ARGS_INVALID", "error": "USGS minmag 不能大于 maxmag"}),
                        );
                    }
                }
            } else if ds_lc == "aria_s1_gunw" {
                let has_frame = kw_raw
                    .split('|')
                    .map(|t| t.trim().to_ascii_lowercase())
                    .any(|t| t.starts_with("frame:") || t.starts_with("frame="));
                if has_frame {
                    return Some(json!({
                        "ok": false,
                        "tool_id": tool_id,
                        "code": "ARIA_S1_GUNW_FRAME_UNSUPPORTED",
                        "error": "ARIA_S1_GUNW_FRAME_UNSUPPORTED: ARIA S1 GUNW 仅支持 Track 筛选",
                    }));
                }
            } else if ds_lc == "gem_active_faults" {
                for tok in kw_raw.split('|').map(str::trim).filter(|t| !t.is_empty()) {
                    let low = tok.to_ascii_lowercase();
                    if low == "search" || low == "preview" || low == "download" {
                        continue;
                    }
                    if let Some(val) = low.strip_prefix("min_slip_rate:") {
                        let Ok(num) = val.trim().parse::<f64>() else {
                            return Some(json!({
                                "ok": false,
                                "tool_id": tool_id,
                                "code": "GEM_ACTIVE_FAULTS_INVALID_SLIP_RATE",
                                "error": format!("GEM min_slip_rate 无效: {tok}"),
                            }));
                        };
                        if !num.is_finite() || !(0.0..=500.0).contains(&num) {
                            return Some(json!({
                                "ok": false,
                                "tool_id": tool_id,
                                "code": "GEM_ACTIVE_FAULTS_INVALID_SLIP_RATE",
                                "error": format!("GEM min_slip_rate 越界: {tok}"),
                            }));
                        }
                    } else if let Some(val) = low.strip_prefix("slip_type:") {
                        let v = val.trim();
                        if v.is_empty() || v.contains("..") {
                            return Some(json!({
                                "ok": false,
                                "tool_id": tool_id,
                                "code": "GEM_ACTIVE_FAULTS_INVALID_SLIP_TYPE",
                                "error": format!("GEM slip_type 无效: {tok}"),
                            }));
                        }
                    } else if let Some(val) = low.strip_prefix("limit:") {
                        let Ok(num) = val.trim().parse::<usize>() else {
                            return Some(json!({
                                "ok": false,
                                "tool_id": tool_id,
                                "code": "GEM_ACTIVE_FAULTS_INVALID_LIMIT",
                                "error": format!("GEM limit 无效: {tok}"),
                            }));
                        };
                        if num == 0 || num > 500 {
                            return Some(json!({
                                "ok": false,
                                "tool_id": tool_id,
                                "code": "GEM_ACTIVE_FAULTS_INVALID_LIMIT",
                                "error": format!("GEM limit 越界: {tok}"),
                            }));
                        }
                    } else if low.starts_with("q:") || low.starts_with("catalog:") {
                        let (_, val) = tok.split_once(':').unwrap_or(("", ""));
                        if val.trim().is_empty() {
                            return Some(json!({
                                "ok": false,
                                "tool_id": tool_id,
                                "code": "GEM_ACTIVE_FAULTS_INVALID_FILTER",
                                "error": format!("GEM 筛选条件为空: {tok}"),
                            }));
                        }
                    } else {
                        return Some(json!({
                            "ok": false,
                            "tool_id": tool_id,
                            "code": "GEM_ACTIVE_FAULTS_INVALID_FILTER",
                            "error": format!("GEM 不支持的关键词: {tok}"),
                        }));
                    }
                }
            }
            None
        }
        "geo_vector_prepare" => {
            if args.get("_eostage_validated_source_sha256").is_some() {
                return Some(json!({
                    "ok": false,
                    "tool_id": tool_id,
                    "code": "TOOL_ARGS_INVALID",
                    "error": "UNSAFE_INTERNAL_PARAM: _eostage_validated_source_sha256 为宿主内部保留字段",
                }));
            }
            if let Some(job_id) = args
                .get("job_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let valid_id = job_id.len() <= 64
                    && job_id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
                if !valid_id {
                    return Some(json!({
                        "ok": false,
                        "tool_id": tool_id,
                        "code": "TOOL_ARGS_INVALID",
                        "error": "INVALID_JOB_ID: job_id 仅允许 1..=64 位字母、数字、下划线或连字符",
                    }));
                }
            }
            let has_source = ["gee_artifact_id", "gis_output_name", "job_id", "source_ref"]
                .iter()
                .any(|k| {
                    args.get(*k)
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
                });
            if !has_source {
                return Some(json!({
                    "ok": false,
                    "tool_id": tool_id,
                    "code": "TOOL_ARGS_INVALID",
                    "error": "MISSING_RASTER_SOURCE: geo_vector_prepare 需要提供 gee_artifact_id、gis_output_name、source_ref=\"message_file\" 或已有 job_id",
                }));
            }
            None
        }
        "geo_vector_vectorize" => {
            let job_id = args
                .get("job_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let valid_id = !job_id.is_empty()
                && job_id.len() <= 64
                && job_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
            if !valid_id {
                return Some(json!({
                    "ok": false,
                    "tool_id": tool_id,
                    "code": "TOOL_ARGS_INVALID",
                    "error": "INVALID_JOB_ID: geo_vector_vectorize 必须提供有效 job_id",
                }));
            }
            let expected_rev_ok = args
                .get("expected_prepare_revision")
                .and_then(Value::as_str)
                .map(str::trim)
                .is_some_and(|s| !s.is_empty());
            if !expected_rev_ok {
                return Some(json!({
                    "ok": false,
                    "tool_id": tool_id,
                    "code": "TOOL_ARGS_INVALID",
                    "error": "MISSING_PREPARE_REVISION: geo_vector_vectorize 必须提供 expected_prepare_revision",
                }));
            }
            let has_annotations = args
                .get("annotations")
                .and_then(Value::as_array)
                .is_some_and(|arr| !arr.is_empty());
            if !has_annotations {
                return Some(json!({
                    "ok": false,
                    "tool_id": tool_id,
                    "code": "TOOL_ARGS_INVALID",
                    "error": "EMPTY_ANNOTATIONS: geo_vector_vectorize 必须提供非空 annotations 数组",
                }));
            }
            None
        }
        _ => None,
    }
}

fn is_forbidden_local_exec_output_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "output"
            | "output_path"
            | "output_dir"
            | "output_root"
            | "output_file"
            | "output_folder"
            | "output_raster"
            | "output_rasterdataset"
            | "output_vector"
            | "output_layer"
            | "output_table"
            | "output_dataset"
            | "output_feature_class"
            | "output_workspace"
            | "output_location"
            | "output_name"
            | "out_feature_class"
            | "out_raster"
            | "out_rasterdataset"
            | "out_raster_dataset"
            | "out_dataset"
            | "out_table"
            | "out_file"
            | "out_folder"
            | "out_workspace"
            | "out_path"
            | "out_name"
            | "out_dir"
            | "out_location"
            | "raster_dataset_name_with_extension"
            | "out_layer"
            | "out_polygon_features"
            | "out_point_features"
            | "out_polyline_features"
            | "out_fc"
            | "out_shp"
            | "out_tif"
            | "out_tiff"
            | "out_geojson"
    )
}

fn local_execution_has_unverified_output_override(args: &Value) -> bool {
    let bad_filename = args
        .get("output_filename")
        .and_then(Value::as_str)
        .map(str::trim)
        .is_some_and(|s| !s.is_empty() && (s.contains('/') || s.contains('\\') || s.contains(':')));
    let bad_param = args
        .get("params")
        .and_then(Value::as_object)
        .is_some_and(|obj| obj.keys().any(|k| is_forbidden_local_exec_output_key(k)));
    bad_filename || bad_param
}

fn is_resume_prompt(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with("继续刚才中断的任务") || trimmed.starts_with("继续刚才的任务")
    {
        return true;
    }
    let normalized = trimmed
        .trim_end_matches(['。', '.', '!', '！', '~', '，', ','])
        .trim()
        .to_ascii_lowercase();
    matches!(
        normalized.as_str(),
        "继续"
            | "请继续"
            | "接着继续"
            | "继续吧"
            | "继续刚才"
            | "继续刚才的分析"
            | "继续上次"
            | "continue"
            | "resume"
            | "go on"
            | "keep going"
    )
}

fn extract_completed_tool_steps_into(
    messages: &[Message],
    call_meta: &mut HashMap<String, (String, Option<String>)>,
    steps: &mut Vec<CompletedToolStep>,
) {
    for msg in messages {
        if msg.role == "assistant_tool_calls" {
            if let Ok(payload) = serde_json::from_str::<Value>(&msg.content) {
                if let Some(calls) = payload.get("tool_calls").and_then(Value::as_array) {
                    for call in calls {
                        let Some(id) = call.get("id").and_then(Value::as_str) else {
                            continue;
                        };
                        let name = call
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("tool")
                            .to_owned();
                        let input_summary = call.get("arguments").and_then(tool_input_summary);
                        call_meta.insert(id.to_owned(), (name, input_summary));
                    }
                }
            }
        } else if msg.role == "tool" {
            if let Ok(payload) = serde_json::from_str::<Value>(&msg.content) {
                let Some(id) = payload.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let (tool_id, input_summary) = call_meta.get(id).cloned().unwrap_or_else(|| {
                    (
                        payload
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("tool")
                            .to_owned(),
                        None,
                    )
                });
                let result = payload.get("result").unwrap_or(&Value::Null);
                let ok =
                    result.get("error").is_none() && result.get("ok") != Some(&Value::Bool(false));
                let output_summary = tool_output_summary(&tool_id, result);
                steps.push(CompletedToolStep {
                    call_id: id.to_owned(),
                    tool_id,
                    input_summary,
                    output_summary,
                    ok,
                });
            }
        }
    }
}

#[allow(dead_code)]
fn extract_completed_tool_steps(messages: &[Message]) -> Vec<CompletedToolStep> {
    let mut call_meta: HashMap<String, (String, Option<String>)> = HashMap::new();
    let mut steps = Vec::new();
    extract_completed_tool_steps_into(messages, &mut call_meta, &mut steps);
    steps
}

fn format_resume_checkpoint_block(cp: &ResumeCheckpoint) -> String {
    let payload = json!({
        "original_user_goal": history::outbound_text(&cp.original_user_goal),
        "completed_tool_steps": cp.completed_tool_steps,
        "answer_delivered": cp.answer_delivered,
        "authorized_actions": cp.authorized_actions,
        "interrupt_reason": cp.interrupt_reason,
    });
    let body = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned());
    format!(
        "<resume_checkpoint>\n{body}\n</resume_checkpoint>\n\
         [续跑指示] 上一轮在交付最终回答前中断。请直接围绕 original_user_goal 并复用 completed_tool_steps 中已核实的结果继续完成或直接交付最终结论；严禁重复调用已完成的只读检查工具，也严禁在 authorized_actions 为空时新建任何检索或下载任务。"
    )
}

/// The service's own sentence about a result (search progress `message_zh`);
/// no other tool result carries one, and none is composed here.
fn summary_zh(tool_id: &str, summary: &Value) -> Option<String> {
    if tool_id != "search_progress" {
        return None;
    }
    summary
        .get("message_zh")
        .and_then(Value::as_str)
        .map(str::trim)
        // `[local]` is the sanitizer's marker for a value that held a path.
        .filter(|message| !message.is_empty() && *message != "[local]")
        .map(str::to_owned)
}

/// The run-record event a shown reference names: the later of the last
/// `tool_result` whose summary carries this task or batch id and, for a task,
/// the last `execution` event naming it; with that event's result count when
/// it was a search read. Web and unknown references name no event.
fn evidence_step(events: &[TraceEvent], kind: &str, id: &str) -> (Option<u64>, Option<u64>) {
    let key = match kind {
        "task" => "task_id",
        "batch" => "search_batch_id",
        _ => return (None, None),
    };
    events
        .iter()
        .rev()
        .find_map(|event| {
            let names = |value: Option<&Value>| {
                value.and_then(|v| v.get(key)).and_then(Value::as_str) == Some(id)
            };
            match event.kind.as_str() {
                "tool_result" if names(event.payload.get("summary")) => {
                    let count = event
                        .payload
                        .get("tool_id")
                        .and_then(Value::as_str)
                        .zip(event.payload.get("summary"))
                        .and_then(|(tool, summary)| result_count(tool, summary));
                    Some((Some(event.sequence), count))
                }
                "execution" if kind == "task" && names(Some(&event.payload)) => {
                    Some((Some(event.sequence), None))
                }
                _ => None,
            }
        })
        .unwrap_or((None, None))
}

/// Model reference strings map to the W3a citation kinds; `web:` has no local
/// evidence and is always reported unverified.
fn reference(raw: &str) -> (citation::Reference, Value) {
    // A bare id the host minted names its kind by its prefix.
    let (kind, id) = match raw.split_once(':') {
        Some(split) => split,
        None if raw.starts_with("task-") => ("task", raw),
        None if raw.starts_with("batch-") => ("batch", raw),
        None => ("", raw),
    };
    let (citation_kind, w4_kind, label) = match kind {
        "task" => ("task_id", "task", format!("任务 {id}")),
        "batch" => ("search_batch_id", "batch", format!("批次 {id}")),
        "web" => ("web", "web", id.to_owned()),
        _ => ("unknown", "web", raw.to_owned()),
    };
    (
        citation::Reference {
            kind: citation_kind.into(),
            id: id.into(),
            sequence: None,
        },
        json!({"kind": w4_kind, "id": id, "label": label}),
    )
}

/// What a create_task result tells the model about its directory, by the
/// frozen plan's `output_dir_source` (after any change on the card).
fn output_dir_note_zh(source: Option<&str>) -> &'static str {
    match source {
        Some("from_message") => "下载到用户在消息里指定的目录。",
        Some("chosen_on_card") => "下载目录由用户在确认卡上选择，不是用户消息里指定的目录。",
        Some("default") => "下载到全局默认下载目录，不是用户消息里指定的目录。",
        Some("model_suggested") => {
            "下载到计划里建议、用户在确认卡上确认的目录，不是用户消息里指定的目录。"
        }
        _ => "下载目录来源未知，不要说成用户在消息里指定的目录。",
    }
}

/// What a plan that did not run (rejected on the card, or expired) tells
/// the model. With a create_task step it also says that no task was created
/// and where the plan's directory came from (L4 r10 P2-5: after a rejected
/// plan whose `message_dir` named no directory, the model said the
/// directory was the one the user gave).
fn unexecuted_plan_result(plan_id: &str, status: &str, plan_json: &str) -> Value {
    let mut result = json!({"plan_id": plan_id, "status": status});
    let intent: Value = serde_json::from_str(plan_json).unwrap_or(Value::Null);
    let creates = intent
        .get("steps")
        .and_then(Value::as_array)
        .is_some_and(|steps| {
            steps
                .iter()
                .any(|step| step.get("tool_id").and_then(Value::as_str) == Some("create_task"))
        });
    if creates {
        let source = intent
            .pointer("/card_snapshot/output_dir_source")
            .and_then(Value::as_str);
        result["output_dir_source"] = json!(source);
        result["output_dir_note_zh"] = json!(unexecuted_dir_note_zh(source));
    }
    result
}

/// The directory sentence for a create_task plan that did not run.
fn unexecuted_dir_note_zh(source: Option<&str>) -> String {
    let directory = match source {
        Some("from_message") => "计划里的下载目录是用户在消息里指定的目录。",
        Some("chosen_on_card") => {
            "计划里的下载目录是用户在确认卡上选择的目录，不是用户消息里指定的目录。"
        }
        Some("default") => "计划里的下载目录是全局默认下载目录，不是用户消息里指定的目录。",
        Some("model_suggested") => "计划里的下载目录是你建议的目录，不是用户消息里指定的目录。",
        _ => "计划里没有确定的下载目录，不要说成用户在消息里指定的目录。",
    };
    format!("计划没有执行，没有建任务，也没有开始下载。{directory}")
}

/// The user's sentence for a code that ends a run by the host's own decision
/// (L4 r7 P1-4: these all read as 「模型服务拒绝了该请求」 before); `None` for
/// provider codes, which the desktop explains by code.
fn host_error_zh(code: &str) -> Option<&'static str> {
    Some(match code {
        "outbound_blocked" => {
            "请求里有无法安全发出的内容（如本机路径或凭据样式的文字），没有发给模型服务，本次运行已停止。"
        }
        "step_limit" => {
            "本次运行用完了模型调用次数仍未得出结论，已停止；可以把问题拆小或说得更具体后再试。"
        }
        "repeated_tool_call" => "模型连续两次发出了完全相同的工具调用，本次运行已停止。",
        "tool_not_offered" => "模型调用了不在可用列表里的工具，本次运行已停止。",
        "tool_repeated_result" => "同一个查询连续返回相同的结果，本次运行已停止以免空转。",
        "tool_execution_panicked" => "工具执行过程中出现内部异常，本次运行已安全停止，请重试。",
        "model_truncated" => "模型回复超出长度上限，本次运行未生成结论。",
        "record_failed" => "运行记录写入失败，本次运行已停止。",
        _ => return None,
    })
}

/// Archives each request body in the run's `outbound/` directory, with a
/// `model_call` hash event, before the call is made: every body that leaves
/// the machine is first archived byte for byte. A body that cannot be archived
/// exactly as it would be sent is not sent; `refused` keeps the error code for
/// the run's error event.
///
/// When the provider refuses the reasoning switch (HTTP 400 to a body that
/// carried one), this is where the single resend is decided: a
/// `model_resend {resent_without: "reasoning_switch", status}` event, then the
/// derived body (the same request without the switch) is archived as a second
/// `model_call`, then sent. A reply that carries a flag (`reasoning_off_refused`,
/// `truncated`, `think_block_unclosed`) or reports usage (`usage {prompt,
/// completion, total}`) gets a `model_reply` event; a truncated reply fails
/// the run with `model_truncated` instead of becoming a conclusion.
///
/// A successful resend is remembered for the model's channel
/// (`Model::remember_reasoning_switch_unsupported`, W3o); a model whose
/// channel is already known to refuse the switch sends none, so there is no
/// refusal and no resend, and its replies are not marked
/// `reasoning_off_refused` (L4 r10 P2-8: only a run that was refused and
/// resent says the channel could not turn thinking off).
/// Maximum number of tools expected on the model wire in a single turn.
/// Exceeding this threshold triggers a diagnostic warning to catch accidental
/// full-catalog leakage.
pub(crate) const MAX_WIRE_TOOLS: usize = 80;

/// Single authoritative entry point for building the model wire tool list.
///
/// Guarantees:
/// - Tools with no required toolset group (core tools) are always preserved.
/// - Toolset-gated tools (`gee`, `hyp3`, `nisar`, `local_gis`, `remote_compute`, `egms`, `mcp`) are disclosed
///   only when their group is active.
/// - Duplicate tool names are dropped deterministically.
/// - Every `type: "object"` schema node is normalized to include `"required": []`
///   when omitted.
pub(crate) fn build_wire_tool_catalog(
    tools: &[ToolDescription],
    active_toolsets: &BTreeSet<String>,
) -> Vec<ToolDescription> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(tools.len());
    for td in tools {
        let allowed = match tool_required_toolset(&td.name) {
            None => true,
            Some(group) => active_toolsets.contains(group),
        };
        if !allowed {
            continue;
        }
        if !seen.insert(td.name.clone()) {
            continue;
        }
        let mut normalized = td.clone();
        normalize_tool_schema_required(&mut normalized.parameters);
        out.push(normalized);
    }
    debug_assert!(
        out.len() <= MAX_WIRE_TOOLS,
        "wire tool catalog leaked {} tools (cap {})",
        out.len(),
        MAX_WIRE_TOOLS
    );
    out
}

fn is_insar_diagnostic_wire_tool(tool_id: &str) -> bool {
    tool_id.starts_with("insar_")
        || tool_id.starts_with("hyp3_")
        || tool_id.starts_with("remote_compute_")
        || matches!(
            tool_id,
            "propose_plan" | "ask_user_question" | "task_overview"
        )
}

fn tool_required_toolset(tool_id: &str) -> Option<&'static str> {
    if tool_id.starts_with("gee_") {
        Some("gee")
    } else if tool_id.starts_with("hyp3_") {
        Some("hyp3")
    } else if tool_id.starts_with("nisar_") {
        Some("nisar")
    } else if tool_id == "geo_compute"
        || tool_id.starts_with("gis_")
        || tool_id.starts_with("geo_vector_")
    {
        Some("local_gis")
    } else if tool_id.starts_with("remote_compute_") {
        Some("remote_compute")
    } else if tool_id.starts_with("egms_") {
        Some("egms")
    } else if tool_id.starts_with("mcp__") {
        Some("mcp")
    } else {
        None
    }
}

fn detect_toolsets_from_text(text: &str) -> BTreeSet<String> {
    let lower = text.to_lowercase();
    let mut active = BTreeSet::new();
    if [
        "gee",
        "earth engine",
        "google earth",
        "云端计算",
        "ndvi",
        "ndwi",
        "mndwi",
        "nbr",
        "遥感指数",
        "变化检测",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        active.insert("gee".to_owned());
    }
    if ["hyp3", "insar", "雷达处理", "沉降", "干涉处理"]
        .iter()
        .any(|kw| lower.contains(kw))
    {
        active.insert("hyp3".to_owned());
    }
    if [
        "nisar",
        "rslc",
        "gslc",
        "gcov",
        "gunw",
        "goff",
        "rifg",
        "runw",
        "roff",
        "bhoonidhi",
        "range v2",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        active.insert("nisar".to_owned());
    }
    if [
        "gdal",
        "qgis",
        "arcgis",
        "conda",
        "rustgis",
        "geolibre",
        "坡度",
        "坡向",
        "山体阴影",
        "重投影",
        "栅格处理",
        "矢量缓冲",
        "地形因子",
        "矢量化",
        "勾画",
        "轮廓提取",
        "目标提取",
        "地物提取",
        "多模态提取",
        "提取水体",
        "提取建筑",
        "提取农田",
        "提取道路",
        "提取树冠",
        "矢量提取",
        "geo_compute",
        "脚本计算",
        "波段计算",
        "geo_vector",
        "vectorize",
        "polygonize",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        active.insert("local_gis".to_owned());
    }
    if [
        "slurm",
        "sbatch",
        "squeue",
        "scancel",
        "hpc",
        "集群",
        "远端算力",
        "远程算力",
        "远端计算",
        "远程计算",
        "remote_compute",
        "remote compute",
        "ssh",
        "isce2",
        "isce3",
        "gamma",
        "compass",
        "dolphin",
        "超算",
        "计算服务器",
        "算力节点",
        "远端作业",
        "远程作业",
        "回传",
        "pullback",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        active.insert("remote_compute".to_owned());
    }
    if [
        "egms",
        "clms",
        "copernicus land",
        "european ground motion",
        "欧洲地表形变",
        "欧洲沉降",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        active.insert("egms".to_owned());
    }
    if ["mcp", "连接器", "外部工具"]
        .iter()
        .any(|kw| lower.contains(kw))
    {
        active.insert("mcp".to_owned());
    }
    active
}

type SteerAppliedHook = dyn Fn(Value) + Send + Sync;
type RefreshEnvelopeHook = dyn Fn(&mut Message) + Send + Sync;
type UsageHook = dyn Fn(&[Message], &insar_agent_model::Usage) + Send + Sync;

struct RecordingModel<'m> {
    model: &'m (dyn Model + Send),
    writer: &'m Mutex<Option<RunWriter>>,
    refused: &'m Mutex<Option<&'static str>>,
    /// The part of a body the outbound check refused (`outbound::field_class`).
    blocked: &'m Mutex<Option<&'static str>>,
    step_calls: &'m AtomicU64,
    current_step: &'m AtomicU64,
    max_steps: usize,
    force_wrap_up: &'m std::sync::atomic::AtomicBool,
    active_toolsets: &'m Arc<Mutex<BTreeSet<String>>>,
    steer_queue: Option<&'m Arc<crate::steer::SteerQueue>>,
    abort_fence: Option<&'m Arc<crate::ledger::AbortWriteFence>>,
    on_steer_applied: Option<&'m SteerAppliedHook>,
    on_refresh_envelope: Option<&'m RefreshEnvelopeHook>,
    on_usage: Option<&'m UsageHook>,
}
impl RecordingModel<'_> {
    fn refuse(&self, code: &'static str) -> ModelError {
        *lock(self.refused) = Some(code);
        ModelError::new(ErrorKind::Capability, None)
    }

    /// A body the outbound check refuses even after `outbound::messages`:
    /// not sent; the run fails with `outbound_blocked` naming the part of the
    /// body by class (L4 r7 P1-4: this used to read as the provider refusing).
    fn block(&self, body: &Value) -> ModelError {
        let class = outbound::field_class(body);
        *lock(self.blocked) = Some(class);
        if let Some(writer) = lock(self.writer).as_mut() {
            let _ = writer.append("outbound_blocked", &json!({"field_class": class}));
        }
        self.refuse("outbound_blocked")
    }

    fn archive(&self, body: Option<Result<Value, ModelError>>) -> Result<(), ModelError> {
        let Some(body) = body else {
            return Ok(());
        };
        let body = body?;
        // What is archived must be byte-for-byte what is sent.
        match run::safe_value(&body) {
            Ok(safe) if safe == body => {}
            Ok(_) | Err(run::RunError::Unsafe) => return Err(self.block(&body)),
            Err(_) => return Err(self.refuse("record_failed")),
        }
        let archived = {
            let mut guard = lock(self.writer);
            let Some(writer) = guard.as_mut() else {
                return Err(self.refuse("record_failed"));
            };
            writer.outbound(&body).map(|_| ())
        };
        archived.map_err(|error| match error {
            run::RunError::Unsafe => self.block(&body),
            _ => self.refuse("record_failed"),
        })
    }

    fn trace(&self, kind: &str, payload: Value) -> Result<(), ModelError> {
        let mut guard = lock(self.writer);
        let Some(writer) = guard.as_mut() else {
            return Err(self.refuse("record_failed"));
        };
        writer
            .append(kind, &payload)
            .map(|_| ())
            .map_err(|_| self.refuse("record_failed"))
    }
}
impl Model for RecordingModel<'_> {
    fn drain_step_guidance(&self) -> Vec<Message> {
        if self
            .abort_fence
            .is_some_and(|fence| !fence.allow_streaming_flush())
        {
            return Vec::new();
        }
        let Some(steer_queue) = self.steer_queue else {
            return Vec::new();
        };
        let (steers, asides) = steer_queue.drain_step_guidance();
        let mut durable = Vec::with_capacity(steers.len() + asides.len());
        for item in steers {
            let clean = history::outbound_text(&item.text);
            if clean.is_empty() {
                continue;
            }
            let payload = json!({
                "steer_id": item.steer_id,
                "channel": "steer",
                "optimistic_id": item.optimistic_id,
                "text": clean,
                "enqueued_at_ms": item.enqueued_at_ms,
            });
            let _ = self.trace("steer_applied", payload.clone());
            if let Some(cb) = self.on_steer_applied {
                cb(payload);
            }
            durable.push(Message {
                role: "user".into(),
                content: format!("[Mid-turn guidance] {clean}"),
            });
        }
        for item in asides {
            let clean = history::outbound_text(&item.text);
            if clean.is_empty() {
                continue;
            }
            let payload = json!({
                "steer_id": item.steer_id,
                "channel": "aside",
                "optimistic_id": item.optimistic_id,
                "text": clean,
                "enqueued_at_ms": item.enqueued_at_ms,
            });
            let _ = self.trace("steer_applied", payload.clone());
            if let Some(cb) = self.on_steer_applied {
                cb(payload);
            }
            durable.push(Message {
                role: "user".into(),
                content: format!("[Side note (non-destructive)] {clean}"),
            });
        }
        durable
    }

    fn refresh_pinned_envelope(&self, system_message: &mut Message) {
        if let Some(cb) = self.on_refresh_envelope {
            cb(system_message);
        }
    }

    fn on_completion_usage(&self, messages: &[Message], usage: &insar_agent_model::Usage) {
        if let Some(cb) = self.on_usage {
            cb(messages, usage);
        }
    }

    fn complete<'a>(
        &'a self,
        messages: &'a [Message],
        tools: &'a [ToolDescription],
        cancel: &'a CancellationToken,
        emit: &'a mut (dyn FnMut(ModelEvent) + Send),
    ) -> Pin<Box<dyn Future<Output = Result<Completion, ModelError>> + Send + 'a>> {
        Box::pin(async move {
            let step_index = self.step_calls.fetch_add(1, Ordering::Relaxed);
            self.current_step.store(step_index, Ordering::Relaxed);
            let wrap_up = self.force_wrap_up.load(Ordering::Relaxed)
                || (self.max_steps >= 6 && (step_index as usize) + 1 == self.max_steps);
            // What the host can make safe is made safe before the check
            // (`outbound`); the same messages are archived and sent.
            let mut prepared = outbound::messages(messages);
            if wrap_up {
                const WRAP_UP_HINT: &str = "[系统提示] 已达单轮工具调用上限，请停止调用工具，直接基于已有信息向用户输出中文总结结论。";
                match prepared.last_mut().map(|m| m.role.as_str()) {
                    Some("user") => {
                        if let Some(last) = prepared.last_mut() {
                            if !last.content.trim().is_empty() {
                                last.content.push_str("\n\n");
                            }
                            last.content.push_str(WRAP_UP_HINT);
                        }
                    }
                    Some("user_multimodal") => {
                        if let Some(last) = prepared.last_mut() {
                            if let Ok(mut payload) = serde_json::from_str::<Value>(&last.content) {
                                let existing = payload
                                    .get("text")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned();
                                let merged = if existing.trim().is_empty() {
                                    WRAP_UP_HINT.to_owned()
                                } else {
                                    format!("{existing}\n\n{WRAP_UP_HINT}")
                                };
                                payload["text"] = Value::String(merged);
                                last.content = payload.to_string();
                            } else {
                                prepared.push(Message {
                                    role: "user".into(),
                                    content: WRAP_UP_HINT.into(),
                                });
                            }
                        }
                    }
                    _ => {
                        prepared.push(Message {
                            role: "user".into(),
                            content: WRAP_UP_HINT.into(),
                        });
                    }
                }
            }
            let messages = prepared.as_slice();
            // Keep the exact tool array stable even on wrap-up so the final,
            // largest-context call never busts the KV prefix cache.
            let disclosed_tools: Vec<ToolDescription> = {
                let active = lock(self.active_toolsets);
                build_wire_tool_catalog(tools, &active)
            };
            let effective_tools: &[ToolDescription] = &disclosed_tools;
            self.archive(self.model.request_body(messages, effective_tools))?;
            let completion = match self
                .model
                .complete(messages, effective_tools, cancel, &mut *emit)
                .await
            {
                Err(error) if error.kind == ErrorKind::ReasoningSwitchRefused => {
                    let Some(resend) = self.model.without_reasoning_switch() else {
                        return Err(ModelError::new(ErrorKind::Parameter, error.status));
                    };
                    self.trace(
                        "model_resend",
                        json!({"resent_without": "reasoning_switch", "status": error.status}),
                    )?;
                    self.archive(resend.request_body(messages, effective_tools))?;
                    let mut completion = resend
                        .complete(messages, effective_tools, cancel, &mut *emit)
                        .await
                        .map_err(|error| match error.kind {
                            // The resend carried no switch; a refusal cannot repeat.
                            ErrorKind::ReasoningSwitchRefused => {
                                ModelError::new(ErrorKind::Parameter, error.status)
                            }
                            _ => error,
                        })?;
                    completion.reasoning_off_refused = true;
                    self.model.remember_reasoning_switch_unsupported();
                    if completion.prompt_cache_key_refused {
                        self.model.remember_prompt_cache_key_refused();
                    }
                    completion
                }
                // A model already known to refuse the switch sent none: its
                // reply is not marked refused (L4 r10 P2-8).
                other => {
                    let completion = other?;
                    if completion.prompt_cache_key_refused {
                        self.model.remember_prompt_cache_key_refused();
                    }
                    completion
                }
            };
            // The usage a channel reports goes on this reply's model_reply
            // (the model_call before it was written before the request).
            let usage = (completion.usage.input_tokens.is_some()
                || completion.usage.output_tokens.is_some()
                || completion.usage.cached_input_tokens.is_some()
                || completion.usage.cache_creation_input_tokens.is_some())
            .then(|| {
                // Keys without "token": the run record refuses those.
                let mut map = serde_json::Map::new();
                map.insert("prompt".into(), json!(completion.usage.input_tokens));
                map.insert("completion".into(), json!(completion.usage.output_tokens));
                // Channel counts are not trusted: never overflow.
                map.insert(
                    "total".into(),
                    json!(completion
                        .usage
                        .input_tokens
                        .unwrap_or(0)
                        .saturating_add(completion.usage.output_tokens.unwrap_or(0))),
                );
                if let Some(cached) = completion.usage.cached_input_tokens {
                    map.insert("cached".into(), json!(cached));
                }
                if let Some(cache_creation) = completion.usage.cache_creation_input_tokens {
                    map.insert("cache_creation".into(), json!(cache_creation));
                }
                if let Some(reasoning) = completion.usage.reasoning_tokens {
                    map.insert("reasoning".into(), json!(reasoning));
                }
                Value::Object(map)
            });
            let has_thinking =
                completion.thinking_ms.is_some() || !completion.reasoning_text.is_empty();
            if completion.reasoning_off_refused
                || completion.truncated
                || completion.think_block_unclosed
                || usage.is_some()
                || has_thinking
            {
                let mut reply = json!({
                    "reasoning_off_refused": completion.reasoning_off_refused,
                    "truncated": completion.truncated,
                    "think_block_unclosed": completion.think_block_unclosed,
                });
                if let Some(usage) = usage {
                    reply["usage"] = usage;
                }
                if has_thinking {
                    reply["thinking_ms"] = json!(completion.thinking_ms);
                    reply["reasoning_chars"] = json!(completion.reasoning_text.chars().count());
                }
                self.trace("model_reply", reply)?;
            }
            if completion.truncated {
                return Err(self.refuse("model_truncated"));
            }
            Ok(completion)
        })
    }
    fn request_body(
        &self,
        messages: &[Message],
        tools: &[ToolDescription],
    ) -> Option<Result<Value, ModelError>> {
        self.model.request_body(messages, tools)
    }
}

fn is_retrieval_clarification_question(payload: &Value) -> bool {
    let check_options = |opts: &[Value]| -> bool {
        if opts.is_empty() {
            return false;
        }
        opts.iter().all(|opt| {
            let val = opt
                .get("value")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            val.starts_with("datav:")
                || val.starts_with("nominatim:")
                || val.starts_with("relation:")
        })
    };
    if let Some(questions) = payload.get("questions").and_then(Value::as_array) {
        if !questions.is_empty()
            && questions.iter().all(|q| {
                q.get("options")
                    .and_then(Value::as_array)
                    .is_some_and(|opts| check_options(opts))
            })
        {
            return false;
        }
    } else if payload
        .get("options")
        .and_then(Value::as_array)
        .is_some_and(|opts| check_options(opts))
    {
        return false;
    }
    true
}

fn validate_question_options(
    options: &[Value],
    context_prefix: &str,
) -> Result<Vec<Value>, String> {
    if !(1..=8).contains(&options.len()) {
        return Err(format!("{context_prefix} must be an array of 1 to 8 items"));
    }
    let mut normalized = Vec::with_capacity(options.len());
    for (idx, item) in options.iter().enumerate() {
        let Some(opt) = item.as_object() else {
            return Err(format!("{context_prefix}[{idx}] must be an object"));
        };
        for key in opt.keys() {
            if !matches!(
                key.as_str(),
                "label_zh" | "value" | "recommended" | "description_zh" | "note_zh" | "note"
            ) {
                return Err(format!("{context_prefix}[{idx}]: unknown field {key}"));
            }
        }
        let label_zh = opt
            .get("label_zh")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.chars().count() <= 80)
            .ok_or_else(|| format!("{context_prefix}[{idx}].label_zh must be 1..=80 chars"))?;
        let value = opt
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.chars().count() <= 160)
            .ok_or_else(|| format!("{context_prefix}[{idx}].value must be 1..=160 chars"))?;
        let recommended = match opt.get("recommended") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => {
                return Err(format!(
                    "{context_prefix}[{idx}].recommended must be boolean"
                ))
            }
        };
        let description_zh = {
            let mut chosen: Option<String> = None;
            for key in ["description_zh", "note_zh", "note"] {
                match opt.get(key) {
                    None | Some(Value::Null) => continue,
                    Some(Value::String(s)) => {
                        let trimmed = s.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if trimmed.chars().count() > 200 {
                            return Err(format!(
                                "{context_prefix}[{idx}].description_zh must be 1..=200 chars"
                            ));
                        }
                        let safe = sanitize_user_question_text(trimmed, 200);
                        let safe_trimmed = safe.trim();
                        if !safe_trimmed.is_empty() && chosen.is_none() {
                            chosen = Some(safe_trimmed.to_owned());
                        }
                    }
                    Some(_) => {
                        return Err(format!(
                            "{context_prefix}[{idx}].description_zh must be a string"
                        ));
                    }
                }
            }
            chosen
        };
        let safe_label = sanitize_user_question_text(label_zh, 80);
        let safe_val = sanitize_user_question_text(value, 160);
        if safe_label.trim().is_empty() {
            return Err(format!(
                "{context_prefix}[{idx}].label_zh sanitized to empty"
            ));
        }
        if safe_val.trim().is_empty() {
            return Err(format!("{context_prefix}[{idx}].value sanitized to empty"));
        }
        let mut entry = json!({
            "label_zh": safe_label,
            "value": safe_val,
            "recommended": recommended,
        });
        if let Some(desc) = description_zh {
            entry["description_zh"] = json!(desc);
        }
        normalized.push(entry);
    }
    Ok(normalized)
}

fn validate_question_card_args(
    run_id: &str,
    question_id: &str,
    arguments: &Value,
) -> Result<Value, String> {
    let Some(map) = arguments.as_object() else {
        return Err("arguments must be an object".into());
    };
    for key in map.keys() {
        if !matches!(
            key.as_str(),
            "title_zh" | "question_zh" | "multi_select" | "allow_custom" | "options" | "questions"
        ) {
            return Err(format!("unknown field {key}"));
        }
    }
    let title_zh = match map.get("title_zh") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() || t.chars().count() > 120 {
                return Err("title_zh must be 1..=120 chars".into());
            }
            Some(sanitize_user_question_text(t, 120))
        }
        Some(_) => return Err("title_zh must be a string".into()),
    };
    let default_allow_custom = match map.get("allow_custom") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("allow_custom must be boolean".into()),
    };

    let has_questions = map.get("questions").is_some_and(|v| !v.is_null());
    // An empty `questions` array is treated as omitted when legacy
    // single-question fields are present: Responses strict filling can emit
    // both, and an empty array carries no question to show. Without those
    // fields it stays a concrete invalid-parameters request.
    let questions_is_empty_array = map
        .get("questions")
        .is_some_and(|v| v.as_array().is_some_and(|arr| arr.is_empty()));
    let use_questions = has_questions && !questions_is_empty_array;
    let has_single_fields = ["question_zh", "options", "multi_select"]
        .iter()
        .any(|k| map.get(*k).is_some_and(|v| !v.is_null()));
    if use_questions && has_single_fields {
        // Responses strict normalization can force the model to fill every
        // top-level field, so legacy single-question fields may arrive next to
        // `questions`. Prefer `questions` (the canonical multi-question form,
        // where a single question is a length-1 array) and ignore the legacy
        // single-question fields instead of deadlocking on exclusivity.
    }
    if use_questions {
        let Some(raw_questions) = map.get("questions").and_then(Value::as_array) else {
            return Err("questions must be an array of 1 to 4 items".into());
        };
        if !(1..=4).contains(&raw_questions.len()) {
            return Err("questions must be an array of 1 to 4 items".into());
        }
        let mut normalized_questions = Vec::with_capacity(raw_questions.len());
        let mut seen_ids = std::collections::HashSet::new();
        for (q_idx, raw_q) in raw_questions.iter().enumerate() {
            let Some(q_obj) = raw_q.as_object() else {
                return Err(format!("questions[{q_idx}] must be an object"));
            };
            for key in q_obj.keys() {
                if !matches!(
                    key.as_str(),
                    "id" | "header_zh"
                        | "question_zh"
                        | "multi_select"
                        | "allow_custom"
                        | "options"
                ) {
                    return Err(format!("questions[{q_idx}]: unknown field {key}"));
                }
            }
            let id = q_obj
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.chars().count() <= 64)
                .ok_or_else(|| format!("questions[{q_idx}].id must be 1..=64 chars"))?;
            if !seen_ids.insert(id.to_owned()) {
                return Err(format!("duplicate question id {id}"));
            }
            let header_zh = match q_obj.get("header_zh") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => {
                    let t = s.trim();
                    if t.is_empty() || t.chars().count() > 48 {
                        return Err(format!("questions[{q_idx}].header_zh must be 1..=48 chars"));
                    }
                    Some(sanitize_user_question_text(t, 48))
                }
                Some(_) => return Err(format!("questions[{q_idx}].header_zh must be a string")),
            };
            let q_text = q_obj
                .get("question_zh")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.chars().count() <= 240)
                .ok_or_else(|| format!("questions[{q_idx}].question_zh must be 1..=240 chars"))?;
            let q_multi = match q_obj.get("multi_select") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err(format!("questions[{q_idx}].multi_select must be boolean")),
            };
            let q_allow_custom = match q_obj.get("allow_custom") {
                None | Some(Value::Null) => default_allow_custom,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err(format!("questions[{q_idx}].allow_custom must be boolean")),
            };
            let opts = q_obj
                .get("options")
                .and_then(Value::as_array)
                .ok_or_else(|| format!("questions[{q_idx}].options must be an array"))?;
            let norm_opts =
                validate_question_options(opts, &format!("questions[{q_idx}].options"))?;
            let safe_q = sanitize_user_question_text(q_text, 240);
            if safe_q.trim().is_empty() {
                return Err(format!("questions[{q_idx}].question_zh sanitized to empty"));
            }
            normalized_questions.push(json!({
                "id": id,
                "header_zh": header_zh,
                "question_zh": safe_q,
                "multi_select": q_multi,
                "allow_custom": q_allow_custom,
                "options": norm_opts,
            }));
        }
        let first_q = &normalized_questions[0];
        let summary_question = title_zh.clone().unwrap_or_else(|| {
            first_q["question_zh"]
                .as_str()
                .unwrap_or("请确认")
                .to_owned()
        });
        let first_options = first_q["options"].clone();
        let top_multi = first_q["multi_select"].as_bool().unwrap_or(false);
        return Ok(json!({
            "run_id": run_id,
            "question_id": question_id,
            "title_zh": title_zh,
            "question_zh": summary_question,
            "multi_select": top_multi,
            "allow_custom": default_allow_custom,
            "options": first_options,
            "status": "waiting",
            "questions": normalized_questions,
            "answers": null,
            "answer_summary_zh": null,
        }));
    }

    if has_questions && questions_is_empty_array && !has_single_fields {
        return Err("questions must be an array of 1 to 4 items".into());
    }
    let question_zh = map
        .get("question_zh")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|q| !q.is_empty() && q.chars().count() <= 240)
        .ok_or_else(|| "question_zh must be a non-empty string up to 240 chars".to_owned())?;
    let multi_select = match map.get("multi_select") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("multi_select must be boolean".into()),
    };
    let options = map
        .get("options")
        .and_then(Value::as_array)
        .ok_or_else(|| "options must be an array of 1 to 8 items".to_owned())?;
    let normalized = validate_question_options(options, "options")?;
    let safe_question = sanitize_user_question_text(question_zh, 240);
    if safe_question.trim().is_empty() {
        return Err("question_zh sanitized to empty".to_owned());
    }
    let single_item = json!({
        "id": "q1",
        "header_zh": title_zh,
        "question_zh": safe_question,
        "multi_select": multi_select,
        "allow_custom": default_allow_custom,
        "options": normalized,
    });
    Ok(json!({
        "run_id": run_id,
        "question_id": question_id,
        "title_zh": title_zh,
        "question_zh": single_item["question_zh"],
        "multi_select": multi_select,
        "allow_custom": default_allow_custom,
        "options": single_item["options"],
        "status": "waiting",
        "questions": [single_item],
        "answers": null,
        "answer_summary_zh": null,
    }))
}

fn validate_workspace_sync_args(
    run_id: &str,
    arguments: &Value,
) -> Result<(String, Value), String> {
    let Some(map) = arguments.as_object() else {
        return Err("arguments must be an object".into());
    };
    const KNOWN: &[&str] = &[
        "action",
        "scene_id",
        "enabled",
        "layer_key",
        "target",
        "tab",
        "batch_id",
        "display_name",
        "bbox",
    ];
    for key in map.keys() {
        if !KNOWN.contains(&key.as_str()) {
            return Err(format!("unknown field {key}"));
        }
    }
    let action = map
        .get("action")
        .and_then(Value::as_str)
        .filter(|a| {
            matches!(
                *a,
                "select_scene" | "toggle_preview" | "set_basemap" | "fit_bounds" | "open_panel"
            )
        })
        .ok_or_else(|| {
            "action must be one of select_scene, toggle_preview, set_basemap, fit_bounds or open_panel"
                .to_owned()
        })?;
    let mut out = serde_json::Map::new();
    out.insert("run_id".into(), json!(run_id));
    out.insert("action".into(), json!(action));
    for (key, max_len) in [
        ("scene_id", 256usize),
        ("layer_key", 64),
        ("target", 64),
        ("tab", 64),
        ("batch_id", 128),
        ("display_name", 160),
    ] {
        match map.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::String(text)) => {
                let trimmed = text.trim();
                if trimmed.is_empty() || trimmed.chars().count() > max_len {
                    return Err(format!("{key} must be 1..={max_len} chars"));
                }
                out.insert(key.into(), json!(history::outbound_text(trimmed)));
            }
            Some(_) => return Err(format!("{key} must be a string")),
        }
    }
    match map.get("enabled") {
        None | Some(Value::Null) => {}
        Some(Value::Bool(flag)) => {
            out.insert("enabled".into(), json!(flag));
        }
        Some(_) => return Err("enabled must be a boolean".into()),
    }
    match map.get("bbox") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) if items.len() == 4 => {
            let coords = items
                .iter()
                .map(|v| v.as_f64().filter(|n| n.is_finite()))
                .collect::<Option<Vec<f64>>>()
                .ok_or_else(|| "bbox must contain 4 finite numbers".to_owned())?;
            if coords[0] >= coords[2] || coords[1] >= coords[3] {
                return Err("bbox requires west < east and south < north".into());
            }
            out.insert("bbox".into(), json!(coords));
        }
        Some(_) => return Err("bbox must be [west, south, east, north]".into()),
    }
    Ok((action.to_owned(), Value::Object(out)))
}

const MAX_TOOL_VISION_BASE64_BYTES: usize = 2 * 1024 * 1024;

const RASTER_FILE_EXTENSIONS: [&str; 7] = ["tif", "tiff", "img", "vrt", "png", "jpg", "jpeg"];

fn looks_like_raster_file_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.len() < 5
        || trimmed.len() > 1024
        || trimmed.chars().any(|c| c.is_control() || c == '\0')
    {
        return false;
    }
    let normalized = trimmed.replace('\\', "/");
    let file_name = normalized.rsplit('/').next().unwrap_or("");
    let Some((stem, ext)) = file_name.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && RASTER_FILE_EXTENSIONS
            .iter()
            .any(|allowed| ext.eq_ignore_ascii_case(allowed))
}

fn is_safe_raster_file_path_candidate(raw: &str) -> bool {
    let normalized = raw.trim().replace('\\', "/");
    looks_like_raster_file_path(raw)
        && !normalized.split('/').any(|seg| seg == "..")
        && !normalized.starts_with("/dev/")
        && !normalized.starts_with("/proc/")
        && !normalized.starts_with("/sys/")
        && !normalized.starts_with("/vsi")
}

/// Host-only extractor for a single local raster file path mentioned in the
/// user's message. Runs exclusively inside the host (`LocalContext.user_text`);
/// the extracted path is NEVER logged to `trace.jsonl` or sent to the model.
/// Returns `None` if zero or multiple distinct raster paths appear (fail-closed).
fn is_local_path_boundary(prev: Option<char>) -> bool {
    prev.is_none_or(|ch| ch.is_whitespace() || !ch.is_ascii() || matches!(ch, '"' | '\'' | '`'))
}

fn extract_single_raster_path_from_text(text: &str) -> Option<String> {
    if text.contains("://") || text.contains("//") || text.contains("\\\\") {
        return None;
    }
    const QUOTES: [(char, char); 7] = [
        ('"', '"'),
        ('\'', '\''),
        ('`', '`'),
        ('“', '”'),
        ('‘', '’'),
        ('「', '」'),
        ('『', '』'),
    ];
    const TRAILING_PUNCT: [char; 6] = ['.', ',', ';', ':', ')', ']'];
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut found: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let (byte_start, ch) = chars[i];
        let prev = i.checked_sub(1).map(|k| chars[k].1);
        let is_drive = ch.is_ascii_alphabetic()
            && chars.get(i + 1).is_some_and(|(_, c)| *c == ':')
            && chars
                .get(i + 2)
                .is_some_and(|(_, c)| matches!(*c, '\\' | '/'))
            && is_local_path_boundary(prev);
        let is_unix = ch == '/'
            && is_local_path_boundary(prev)
            && chars
                .get(i + 1)
                .is_some_and(|(_, c)| *c != '/' && !c.is_whitespace() && c.is_alphabetic());
        if !is_drive && !is_unix {
            i += 1;
            continue;
        }
        let quote = prev.and_then(|p| QUOTES.iter().find(|(open, _)| *open == p));
        let (candidate, next_i) = if let Some(&(_, close)) = quote {
            if let Some(rel_end) = chars[i + 1..].iter().position(|(_, c)| *c == close) {
                let end_idx = i + 1 + rel_end;
                let byte_end = chars[end_idx].0;
                (&text[byte_start..byte_end], end_idx + 1)
            } else {
                i += 1;
                continue;
            }
        } else {
            let mut end_idx = i + 1;
            while end_idx < chars.len() {
                let c = chars[end_idx].1;
                if c.is_whitespace()
                    || matches!(c, '"' | '\'' | '`' | '<' | '>' | '|' | '?' | '*')
                    || (!c.is_ascii() && !c.is_alphanumeric())
                {
                    break;
                }
                end_idx += 1;
            }
            let byte_end = if end_idx < chars.len() {
                chars[end_idx].0
            } else {
                text.len()
            };
            let trimmed = text[byte_start..byte_end].trim_end_matches(TRAILING_PUNCT);
            (trimmed, end_idx)
        };
        if looks_like_raster_file_path(candidate) {
            if !is_safe_raster_file_path_candidate(candidate) {
                return None;
            }
            if !found.iter().any(|p| p == candidate) {
                found.push(candidate.to_owned());
            }
        }
        i = next_i.max(i + 1);
    }
    if found.len() == 1 {
        found.into_iter().next()
    } else {
        None
    }
}

const MESSAGE_FILE_PLACEHOLDER: &str = "[local-reference:message_file]";

fn extract_message_file(text: &str) -> Option<(PathBuf, String)> {
    let path = extract_single_raster_path_from_text(text)?;
    let scrubbed = text.replace(&path, MESSAGE_FILE_PLACEHOLDER);
    Some((PathBuf::from(path), scrubbed))
}

/// Removes `_vision_images` from a raw extension tool result BEFORE trace
/// sanitization, validates each image payload via `normalize_image_attachment`,
/// and produces a bounded `[host-vision]` `user_multimodal` message.
fn take_validated_tool_vision_message(summary: &mut Value, tool_id: &str) -> Option<Message> {
    let raw = summary
        .as_object_mut()
        .and_then(|obj| obj.remove("_vision_images"))?;
    let items = raw.as_array()?;
    let mut images = Vec::new();
    let mut captions = Vec::new();
    for item in items {
        if images.len() >= insar_agent_model::agent::MAX_LIVE_HOST_VISION_IMAGES {
            break;
        }
        let mime = item
            .get("mime_type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let data = item
            .get("data_base64")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if data.len() > MAX_TOOL_VISION_BASE64_BYTES {
            continue;
        }
        let Some((norm_mime, norm_b64)) =
            insar_agent_model::privacy::normalize_image_attachment(mime, data)
        else {
            continue;
        };
        if norm_b64.len() > MAX_TOOL_VISION_BASE64_BYTES {
            continue;
        }
        if let Some(cap) = item
            .get("caption")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            captions.push(outbound::redact_words(cap));
        }
        images.push(json!({
            "mime_type": norm_mime,
            "data_base64": norm_b64,
        }));
    }
    if images.is_empty() {
        return None;
    }
    let body = if captions.is_empty() {
        format!(
            "{} 工具 {tool_id} 返回了 {} 张栅格预览图像，请结合前序工具结果中的尺寸与网格坐标说明进行判读。",
            insar_agent_model::agent::HOST_VISION_PREFIX,
            images.len()
        )
    } else {
        format!(
            "{} {}",
            insar_agent_model::agent::HOST_VISION_PREFIX,
            captions.join(" | ")
        )
    };
    Some(Message {
        role: "user_multimodal".into(),
        content: json!({
            "text": body,
            "images": images,
        })
        .to_string(),
    })
}

fn merge_step_vision_messages(mut pending: Vec<Message>) -> Vec<Message> {
    if pending.len() <= 1 {
        return pending;
    }
    let mut pairs: Vec<(Option<String>, Value)> = Vec::new();
    for msg in pending.drain(..) {
        if let Ok(payload) = serde_json::from_str::<Value>(&msg.content) {
            let caption = payload
                .get("text")
                .and_then(Value::as_str)
                .map(|text| {
                    text.strip_prefix(insar_agent_model::agent::HOST_VISION_PREFIX)
                        .map(str::trim)
                        .unwrap_or(text.trim())
                        .to_owned()
                })
                .filter(|s| !s.is_empty());
            if let Some(arr) = payload.get("images").and_then(Value::as_array) {
                for (idx, img) in arr.iter().enumerate() {
                    let cap = if idx == 0 { caption.clone() } else { None };
                    pairs.push((cap, img.clone()));
                }
            }
        }
    }
    let dropped_count = pairs
        .len()
        .saturating_sub(insar_agent_model::agent::MAX_LIVE_HOST_VISION_IMAGES);
    if dropped_count > 0 {
        pairs.drain(0..dropped_count);
    }
    if pairs.is_empty() {
        return Vec::new();
    }
    let mut texts = Vec::new();
    let mut images = Vec::with_capacity(pairs.len());
    for (cap, img) in pairs {
        if let Some(c) = cap {
            texts.push(c);
        }
        images.push(img);
    }
    let merged_text = if dropped_count > 0 {
        format!(
            "{} {} (已按上下文窗口上限省略同轮较早的 {dropped_count} 张工具图像)",
            insar_agent_model::agent::HOST_VISION_PREFIX,
            texts.join(" | ")
        )
    } else {
        format!(
            "{} {}",
            insar_agent_model::agent::HOST_VISION_PREFIX,
            texts.join(" | ")
        )
    };
    vec![Message {
        role: "user_multimodal".into(),
        content: json!({
            "text": merged_text,
            "images": images,
        })
        .to_string(),
    }]
}

fn resolve_web_fetch_source_target(ledger: &crate::web::SourceLedger, args: &mut Value) {
    let source_id = args.get("source_id").and_then(Value::as_str);
    let raw_url = args.get("url").and_then(Value::as_str);
    if let Some(resolved) = ledger.resolve_target(source_id, raw_url) {
        if let Some(obj) = args.as_object_mut() {
            obj.insert("url".to_owned(), Value::String(resolved));
        }
    }
}

fn process_web_tool_output(
    tool_id: &str,
    summary: &mut Value,
    ledger: &mut crate::web::SourceLedger,
    web_tainted: &AtomicBool,
) -> bool {
    if summary.get("ok") == Some(&Value::Bool(false)) {
        let raw_err = summary
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let explicit_contact = summary
            .get("remote_contacted")
            .or_else(|| summary.get("remote_touched"))
            .and_then(Value::as_bool);
        let preflight_only_fallback = raw_err.starts_with("WEB_SEARCH_DISABLED")
            || raw_err.starts_with("INVALID_URL")
            || raw_err.starts_with("INVALID_QUERY");
        let contacted_remote = explicit_contact.unwrap_or(!preflight_only_fallback);
        if let Some(obj) = summary.as_object_mut() {
            if !raw_err.is_empty() {
                let safe_err = crate::web::sanitize_web_prose_for_trace(&raw_err);
                obj.insert("error".to_owned(), Value::String(safe_err));
            }
            if let Some(msg) = obj
                .get("message")
                .and_then(Value::as_str)
                .map(crate::web::sanitize_web_prose_for_trace)
            {
                obj.insert("message".to_owned(), Value::String(msg));
            }
            obj.insert("remote_contacted".to_owned(), Value::Bool(contacted_remote));
        }
        if contacted_remote {
            web_tainted.store(true, Ordering::Release);
            return true;
        }
        return false;
    }
    match tool_id {
        "web_search" => {
            web_tainted.store(true, Ordering::Release);
            let provider = summary
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("auto")
                .to_owned();
            let mut ledger_lines = Vec::new();
            if let Some(results) = summary.get_mut("results").and_then(Value::as_array_mut) {
                for item in results.iter_mut() {
                    let Some(obj) = item.as_object_mut() else {
                        continue;
                    };
                    let raw_url = obj
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let raw_title = obj
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let raw_snippet = obj
                        .get("snippet")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let item_provider = obj
                        .get("provider")
                        .and_then(Value::as_str)
                        .unwrap_or(&provider)
                        .to_owned();
                    let sid = ledger.record_source(
                        &raw_url,
                        &raw_title,
                        &raw_snippet,
                        &item_provider,
                        false,
                    );
                    let safe_url = crate::web::safe_url_for_trace(&raw_url);
                    let safe_title = crate::web::sanitize_web_prose_for_trace(&raw_title);
                    let safe_snippet = crate::web::sanitize_web_prose_for_trace(&raw_snippet);
                    if let Some(ref sid_val) = sid {
                        obj.insert("source_id".to_owned(), Value::String(sid_val.clone()));
                        ledger_lines.push(format!(
                            "[{}] {} | {} - {}",
                            sid_val, safe_title, safe_url, safe_snippet
                        ));
                    }
                    obj.insert("url".to_owned(), Value::String(safe_url));
                    // Security invariant: never expose raw external titles/snippets/descriptions
                    // outside the random-nonce untrusted envelope.
                    obj.remove("title");
                    obj.remove("snippet");
                    obj.remove("description");
                }
            }
            if !ledger_lines.is_empty() {
                let nonce = crate::web::generate_web_nonce();
                let query = summary
                    .get("query")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let wrapped = crate::web::wrap_untrusted_web_content(
                    &nonce,
                    None,
                    "https://search.eostage.org/query",
                    Some(query),
                    &ledger_lines.join("\n"),
                );
                if let Some(obj) = summary.as_object_mut() {
                    obj.insert("untrusted_content".to_owned(), Value::String(wrapped));
                    obj.insert(
                        "citation_instruction".to_owned(),
                        Value::String(
                            "Cite retrieved sources inline using exact bracket IDs such as [S1], [S2]. Never fabricate or alter URLs."
                                .to_owned(),
                        ),
                    );
                }
            }
            true
        }
        "web_fetch" => {
            web_tainted.store(true, Ordering::Release);
            let raw_url = summary
                .get("final_url")
                .or_else(|| summary.get("url"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let raw_title = summary
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let raw_snippet = summary
                .get("snippet")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let sid = ledger.record_source(&raw_url, &raw_title, &raw_snippet, "web_fetch", true);
            let safe_url = crate::web::safe_url_for_trace(&raw_url);
            let safe_title = crate::web::sanitize_web_prose_for_trace(&raw_title);
            let raw_markdown = summary
                .as_object_mut()
                .and_then(|obj| obj.remove("markdown"))
                .and_then(|v| v.as_str().map(str::to_owned));
            let existing_content = summary
                .get("content")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(obj) = summary.as_object_mut() {
                if let Some(ref sid_val) = sid {
                    obj.insert("source_id".to_owned(), Value::String(sid_val.clone()));
                }
                obj.insert("url".to_owned(), Value::String(safe_url.clone()));
                obj.insert("final_url".to_owned(), Value::String(safe_url));
                // Strip raw external title/snippet/description outside the nonce envelope
                obj.remove("title");
                obj.remove("snippet");
                obj.remove("description");
                if let Some(md) = raw_markdown {
                    let nonce = crate::web::generate_web_nonce();
                    let wrapped = crate::web::wrap_untrusted_web_content(
                        &nonce,
                        sid.as_deref(),
                        &raw_url,
                        Some(&safe_title),
                        &md,
                    );
                    obj.insert("content".to_owned(), Value::String(wrapped));
                } else if let Some(content) = existing_content {
                    if !content.contains("<untrusted_web_content nonce=\"") {
                        let nonce = crate::web::generate_web_nonce();
                        let wrapped = crate::web::wrap_untrusted_web_content(
                            &nonce,
                            sid.as_deref(),
                            &raw_url,
                            Some(&safe_title),
                            &content,
                        );
                        obj.insert("content".to_owned(), Value::String(wrapped));
                    } else {
                        obj.insert(
                            "content".to_owned(),
                            Value::String(crate::web::redact_sensitive_web_text(&content)),
                        );
                    }
                }
                obj.insert(
                    "citation_instruction".to_owned(),
                    Value::String(
                        "Cite this fetched page using its [S#] source_id if referenced in your final answer."
                            .to_owned(),
                    ),
                );
            }
            true
        }
        _ => false,
    }
}

/// Build the host-side argument object passed to `application_call_extension_tool`.
/// Security invariant: unconditionally strips any model-supplied internal
/// `_resolved_host_input_path` key so ONLY host-side extraction from the
/// authenticated user message (`user_text`) can ever populate it.
fn prepare_host_extension_args(tool_name: &str, ext_args: &Value, user_text: &str) -> Value {
    let mut host_ext_args = ext_args.clone();
    if let Some(obj) = host_ext_args.as_object_mut() {
        obj.remove("_resolved_host_input_path");
        obj.remove("_eostage_approval_plan_id");
        obj.remove("_eostage_validated_source_sha256");
        obj.remove("_eostage_session_id");
        obj.remove("_eostage_run_id");
    }
    if tool_name == "geo_vector_prepare" {
        let wants_message_file = host_ext_args
            .get("source_ref")
            .and_then(Value::as_str)
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("message_file"));
        let has_explicit_source = host_ext_args
            .get("gee_artifact_id")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
            || host_ext_args
                .get("gis_output_name")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
            || host_ext_args
                .get("job_id")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
        if wants_message_file || !has_explicit_source {
            if let Some(resolved_path) = extract_single_raster_path_from_text(user_text) {
                if let Some(obj) = host_ext_args.as_object_mut() {
                    obj.insert(
                        "_resolved_host_input_path".to_owned(),
                        Value::String(resolved_path),
                    );
                }
            }
        }
    }
    host_ext_args
}

/// Attaches the host-authoritative session identity to extension tool arguments.
/// `prepare_host_extension_args` strips any model-supplied values first, so only
/// this host injection can populate these keys; the approval digest ignores them.
fn attach_session_identity(input: &mut Value, session_id: &str, run_id: &str) {
    if let Some(obj) = input.as_object_mut() {
        obj.insert(
            "_eostage_session_id".to_owned(),
            Value::String(session_id.to_owned()),
        );
        obj.insert(
            "_eostage_run_id".to_owned(),
            Value::String(run_id.to_owned()),
        );
    }
}

struct TurnDispatcher<S, M> {
    inner: Arc<TurnDispatcherInner<S, M>>,
}

struct TurnDispatcherInner<S, M> {
    host: Arc<AgentHost<S, M>>,
    run_id: String,
    session_id: String,
    run_epoch: u64,
    workspace_generation: u64,
    truncated: Arc<AtomicBool>,
    cancel_tasks_on_truncate: Arc<AtomicBool>,
    cancel_flag: Arc<AtomicBool>,
    force_sealed: Arc<AtomicBool>,
    route: String,
    executor: Mutex<Option<Executor<HostPort<S>>>>,
    writer: SharedRunWriter,
    proposed: Mutex<Option<Proposal>>,
    pending_question: Mutex<Option<PendingQuestion>>,
    local: LocalContext,
    /// A host code that ended the turn from inside a tool call.
    failure: Mutex<Option<&'static str>>,
    circuit_breaker: Mutex<SearchCircuitBreaker>,
    consecutive_failures: AtomicU64,
    force_wrap_up: std::sync::atomic::AtomicBool,
    wrap_up_violations: AtomicU64,
    current_step: Arc<AtomicU64>,
    max_steps: usize,
    verified_admin_codes: Mutex<std::collections::HashSet<String>>,
    verified_admin_names: Mutex<std::collections::HashMap<String, String>>,
    pending_admin_candidates: Mutex<std::collections::HashMap<String, String>>,
    pending_admin_overflow: Mutex<bool>,
    retrieval_question_state: insar_core::decision_axes::RetrievalQuestionState,
    resolved_retrieval_axes: BTreeSet<String>,
    goal_manifest: Mutex<Option<goal_manifest::GoalManifest>>,
    read_call_cache: Mutex<HashMap<(String, String), Value>>,
    active_toolsets: Arc<Mutex<BTreeSet<String>>>,
    pending_vision_messages: Mutex<Vec<Message>>,
    web_tainted: std::sync::atomic::AtomicBool,
    /// Call IDs for `web_search`/`web_fetch` proven to have been rejected purely
    /// at local preflight before any remote contact (or cancelled before starting).
    preflight_only_web_calls: Mutex<std::collections::HashSet<String>>,
    source_ledger: Mutex<crate::web::SourceLedger>,
    casual_fast_path: bool,
}

impl<S, M> Dispatcher for TurnDispatcher<S, M>
where
    S: UnifiedApplication + StoreAccess + Clone + Sync + 'static,
    M: ModelSource + 'static,
{
    fn execute<'a>(
        &'a self,
        call: &'a ToolCall,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ModelError>> + Send + 'a>> {
        if cancel.is_cancelled()
            || self.inner.cancel_flag.load(Ordering::Acquire)
            || self.inner.truncated.load(Ordering::Acquire)
            || self.inner.force_sealed.load(Ordering::Acquire)
        {
            return Box::pin(async { Err(ModelError::new(ErrorKind::Cancelled, None)) });
        }
        // Execute every tool on a dedicated OS thread outside the `current_thread`
        // Tokio runtime entered by `AgentHost::drive`, so synchronous providers
        // (`reqwest::blocking::Client` / `Runtime::block_on`) never drop a Tokio
        // runtime inside a blocking-disallowed context, while `tokio::select!`
        // keeps cancellation and per-tool timeout non-blocking.
        let inner = Arc::clone(&self.inner);
        let call = call.clone();
        let round_started = Arc::new(AtomicBool::new(false));
        let round_finalized = Arc::new(AtomicBool::new(false));
        let tool_cancel = Arc::new(AtomicBool::new(
            cancel.is_cancelled() || inner.cancel_flag.load(Ordering::Acquire),
        ));
        let inner_thread = Arc::clone(&inner);
        let call_thread = call.clone();
        let started_thread = Arc::clone(&round_started);
        let finalized_thread = Arc::clone(&round_finalized);
        let cancel_thread = Arc::clone(&tool_cancel);
        Box::pin(async move {
            let timeout_ms = inner.host.tool_exec_timeout_ms.load(Ordering::Relaxed);
            let timeout = Duration::from_millis(timeout_ms.max(1));
            let outcome = insar_agent_model::run_blocking_cancellable(
                "agent-tool-exec",
                cancel,
                timeout,
                Arc::clone(&tool_cancel),
                move || {
                    inner_thread.handle(
                        &call_thread,
                        &started_thread,
                        &finalized_thread,
                        &cancel_thread,
                    )
                },
            )
            .await;
            match outcome {
                insar_agent_model::BlockingOutcome::Completed(res) => {
                    res.map(crate::error_prescriptions::enrich_tool_result_with_prescription)
                }
                insar_agent_model::BlockingOutcome::Cancelled => {
                    if matches!(call.name.as_str(), "web_search" | "web_fetch") {
                        if round_started.load(Ordering::Acquire) {
                            let _ = inner.latch_and_persist_web_taint(&call.name);
                        } else {
                            lock(&inner.preflight_only_web_calls).insert(call.id.clone());
                        }
                    }
                    if round_started.load(Ordering::Acquire)
                        && !round_finalized.swap(true, Ordering::AcqRel)
                    {
                        inner.emit_terminal_tool_round(&call, "cancelled", "工具执行已取消", None);
                    }
                    Err(ModelError::new(ErrorKind::Cancelled, None))
                }
                insar_agent_model::BlockingOutcome::TimedOut => {
                    if matches!(call.name.as_str(), "web_search" | "web_fetch") {
                        if let Err(persist_err) = inner.latch_and_persist_web_taint(&call.name) {
                            let fail_summary = json!({
                                "ok": false,
                                "tool_id": call.name,
                                "code": "WEB_TAINT_PERSIST_FAILED",
                                "remote_contacted": true,
                                "error": crate::web::sanitize_web_prose_for_trace(&persist_err),
                                "message_zh": "会话网页污染状态持久化失败，已按安全策略中止本次网页调用并锁定当前会话副作用。",
                            });
                            if round_started.load(Ordering::Acquire)
                                && !round_finalized.swap(true, Ordering::AcqRel)
                            {
                                inner.emit_terminal_tool_round(
                                    &call,
                                    "failed",
                                    "网页污染状态持久化失败，已中止",
                                    Some(&fail_summary),
                                );
                            }
                            return Err(ModelError::new(ErrorKind::Capability, None));
                        }
                    }
                    let timeout_secs = timeout.as_secs().max(1);
                    let timeout_result = json!({
                        "ok": false,
                        "tool_id": call.name,
                        "error": "TOOL_EXECUTION_TIMEOUT",
                        "code": "TOOL_EXECUTION_TIMEOUT",
                        "message_zh": format!(
                            "工具「{}」执行超过 {} 秒上限已中止，请缩小查询范围或稍后重试。",
                            call.name, timeout_secs
                        ),
                    });
                    if round_started.load(Ordering::Acquire)
                        && !round_finalized.swap(true, Ordering::AcqRel)
                    {
                        inner.emit_terminal_tool_round(
                            &call,
                            "failed",
                            "工具执行超时已中止",
                            Some(&timeout_result),
                        );
                    }
                    Ok(
                        crate::error_prescriptions::enrich_tool_result_with_prescription(
                            timeout_result,
                        ),
                    )
                }
                insar_agent_model::BlockingOutcome::Panicked
                | insar_agent_model::BlockingOutcome::SpawnFailed => {
                    if matches!(call.name.as_str(), "web_search" | "web_fetch") {
                        if round_started.load(Ordering::Acquire) {
                            let _ = inner.latch_and_persist_web_taint(&call.name);
                        } else {
                            lock(&inner.preflight_only_web_calls).insert(call.id.clone());
                        }
                    }
                    if round_started.load(Ordering::Acquire)
                        && !round_finalized.swap(true, Ordering::AcqRel)
                    {
                        inner.emit_terminal_tool_round(&call, "failed", "工具执行异常中止", None);
                    }
                    *lock(&inner.failure) = Some("tool_execution_panicked");
                    Err(ModelError::new(ErrorKind::Capability, None))
                }
            }
        })
    }

    fn accepts_unoffered_calls(&self) -> bool {
        !self.inner.casual_fast_path
    }

    /// Pure read-only tools with a same-run result cache: a first consecutive
    /// repeat is served from `read_call_cache` with guidance instead of ending
    /// the turn (see `AgentLoop::run`).
    fn is_cacheable_read_tool(&self, tool_id: &str) -> bool {
        is_cacheable_read_tool(tool_id)
    }

    /// Strictly read-only, side-effect-free, non-approval, non-workspace-mutating
    /// tools that may safely fan out concurrently (bounded cap = 6). Any tool
    /// returning `false` acts as a sequential safety barrier.
    fn is_parallel_safe_read_tool(&self, call: &ToolCall) -> bool {
        if is_builtin_parallel_safe_read_tool(&call.name, &call.arguments) {
            return true;
        }
        if call.name.starts_with("mcp__")
            && !is_side_effect_download_extension_tool(&call.name, &call.arguments)
            && !is_side_effect_geo_vector_tool(&call.name)
            && !is_side_effect_local_execution_tool(&call.name)
            && self
                .inner
                .host
                .service
                .application_extension_tool_is_read_only(&call.name)
        {
            return true;
        }
        false
    }

    fn on_read_batch_complete(&self, calls: &[ToolCall]) {
        // Fail-closed: unconditionally latch and persist web_tainted whenever any
        // web_search/web_fetch call participated in this batch and was not proven
        // to be rejected purely at local preflight before remote contact.
        let has_potential_web_contact = {
            let preflight_only = lock(&self.inner.preflight_only_web_calls);
            calls.iter().any(|c| {
                matches!(c.name.as_str(), "web_search" | "web_fetch")
                    && !preflight_only.contains(&c.id)
            })
        };
        if has_potential_web_contact {
            let _ = self.inner.latch_and_persist_web_taint("web_taint_barrier");
        }
    }

    fn take_pending_vision_messages(&self) -> Vec<Message> {
        let pending = std::mem::take(&mut *lock(&self.inner.pending_vision_messages));
        merge_step_vision_messages(pending)
    }
}

/// Classifies built-in and catalog tools that are strictly read-only,
/// side-effect-free, require no user approval, and do not mutate workspace/map
/// state. Any tool returning `false` acts as a strict sequential barrier.
fn is_builtin_parallel_safe_read_tool(tool_id: &str, args: &Value) -> bool {
    if matches!(
        tool_id,
        "propose_plan"
            | "ask_user_question"
            | "map_workspace_action"
            | "goal_manifest"
            | "toolset_activate"
            | "search_datasets"
    ) {
        return false;
    }
    if is_side_effect_download_extension_tool(tool_id, args)
        || is_side_effect_geo_vector_tool(tool_id)
        || is_side_effect_local_execution_tool(tool_id)
    {
        return false;
    }
    if is_cacheable_read_tool(tool_id) {
        return true;
    }
    catalog::resolve(tool_id).is_ok_and(|tool| tool.effect == "read" && tool.confirmation == "none")
}

impl<S, M> TurnDispatcherInner<S, M>
where
    S: UnifiedApplication + StoreAccess + Clone + Sync + 'static,
    M: ModelSource + 'static,
{
    fn with_writer<R>(&self, f: impl FnOnce(&mut RunWriter) -> R) -> Option<R> {
        let mut guard = lock(&self.writer);
        if self.force_sealed.load(Ordering::Acquire) {
            return None;
        }
        guard.as_mut().map(f)
    }

    fn emit_terminal_tool_round(
        &self,
        call: &ToolCall,
        status: &str,
        summary_zh: &str,
        summary: Option<&Value>,
    ) {
        if self.force_sealed.load(Ordering::Acquire) {
            return;
        }
        let _ = self.host.append_event_for_run(
            &self.session_id,
            self.run_epoch,
            &self.truncated,
            "tool_round",
            json!({
                "run_id": self.run_id,
                "call_id": call.id,
                "tool_id": call.name,
                "status": status,
                "started_at": now(),
                "duration_ms": 0,
                "result_count": summary.and_then(|s| result_count(&call.name, s)),
                "summary_zh": summary_zh,
                "target_label": tool_target_label(&call.name, &call.arguments, summary),
                "input_summary": tool_input_summary(&call.arguments),
                "output_summary": summary.and_then(|s| tool_output_summary(&call.name, s)),
            }),
        );
    }
    fn latch_and_persist_web_taint(&self, tool_id: &str) -> Result<(), String> {
        self.web_tainted.store(true, Ordering::Release);
        match self.host.save_session_web_taint_for_run(
            &self.session_id,
            self.run_epoch,
            &self.truncated,
            true,
        ) {
            Ok(()) => Ok(()),
            Err(persist_err) => {
                self.note_failure();
                let _ = self.with_writer(|writer| {
                    self.host.record_denial(
                        writer,
                        &json!({
                            "tool_id": tool_id,
                            "code": "WEB_TAINT_PERSIST_FAILED",
                        }),
                    );
                });
                *lock(&self.failure) = Some("web_taint_persist_failed");
                Err(persist_err)
            }
        }
    }

    fn note_failure(&self) {
        let count = self.consecutive_failures.fetch_add(1, Ordering::Relaxed) + 1;
        if count >= 3 {
            self.force_wrap_up.store(true, Ordering::Relaxed);
        }
    }

    fn record_verified_admin_codes(&self, tool_name: &str, summary: &Value) {
        if self.truncated.load(Ordering::Acquire) {
            return;
        }
        if tool_name == "admin_boundary_search" {
            let candidates = extract_admin_boundary_candidates_from_value(summary);
            if candidates.is_empty() {
                return;
            }
            let selection_required = summary
                .get("selection_required")
                .and_then(Value::as_bool)
                .unwrap_or(candidates.len() > 1);
            let snapshot_to_save = {
                let mut codes = lock(&self.verified_admin_codes);
                let mut names = lock(&self.verified_admin_names);
                let mut pending = lock(&self.pending_admin_candidates);
                let mut overflow = lock(&self.pending_admin_overflow);
                let mut changed = false;
                for (code, name) in candidates {
                    if codes.contains(&code) {
                        continue;
                    }
                    if selection_required || *overflow || pending.len() >= MAX_VERIFIED_ADMIN_CODES
                    {
                        if pending.contains_key(&code) {
                            continue;
                        }
                        if pending.len() >= MAX_VERIFIED_ADMIN_CODES {
                            *overflow = true;
                            changed = true;
                        } else {
                            pending.insert(code, name);
                            changed = true;
                        }
                    } else if pending.contains_key(&code) {
                        continue;
                    } else if codes.len() < MAX_VERIFIED_ADMIN_CODES {
                        codes.insert(code.clone());
                        names.insert(code, name);
                        changed = true;
                    } else {
                        *overflow = true;
                        changed = true;
                    }
                }
                changed.then(|| (codes.clone(), pending.clone(), *overflow))
            };
            if let Some((codes, pending, overflow)) = snapshot_to_save {
                self.host.save_session_verified_admin_codes_for_run(
                    &self.session_id,
                    self.run_epoch,
                    &self.truncated,
                    &codes,
                    &pending,
                    overflow,
                );
            }
            return;
        }
        let extracted = extract_verified_admin_codes_from_value(tool_name, summary);
        if extracted.is_empty() {
            return;
        }
        let snapshot_to_save = {
            let mut codes = lock(&self.verified_admin_codes);
            let pending = lock(&self.pending_admin_candidates);
            let mut overflow = lock(&self.pending_admin_overflow);
            let mut changed = false;
            for code in extracted {
                if codes.contains(&code) || pending.contains_key(&code) {
                    continue;
                }
                if *overflow || pending.len() >= MAX_VERIFIED_ADMIN_CODES {
                    *overflow = true;
                    changed = true;
                    continue;
                }
                if codes.len() < MAX_VERIFIED_ADMIN_CODES {
                    codes.insert(code);
                    changed = true;
                } else {
                    *overflow = true;
                    changed = true;
                }
            }
            changed.then(|| (codes.clone(), pending.clone(), *overflow))
        };
        if let Some((codes, pending, overflow)) = snapshot_to_save {
            self.host.save_session_verified_admin_codes_for_run(
                &self.session_id,
                self.run_epoch,
                &self.truncated,
                &codes,
                &pending,
                overflow,
            );
        }
    }

    fn reset_failures(&self) {
        self.consecutive_failures.store(0, Ordering::Relaxed);
    }

    /// Export one frozen session batch straight to a local file (zero LLM
    /// copying). `Err(result)` carries the user-facing denial result when the
    /// batch is not owned by this session or cannot be loaded.
    fn export_frozen_batch(&self, call: &ToolCall) -> Result<Value, Value> {
        let mut resolved_arguments = call.arguments.clone();
        resolve_local_file_message_dir(
            &call.name,
            &mut resolved_arguments,
            self.local.message_dir.as_deref(),
        );
        let arguments = &resolved_arguments;
        let batch_id = arguments
            .get("batch_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        // Session ownership first: a batch from another session (or an unknown
        // id) is never readable, so no Store read happens before this check.
        if !self
            .host
            .session_owned_batches(&self.session_id, Some(&self.run_id))
            .contains(&batch_id)
        {
            return Err(json!({
                "ok": false,
                "error": "tool_denied",
                "code": "AGENT_BATCH_NOT_OWNED",
                "tool_id": call.name,
                "message_zh": "这个批次不属于当前对话会话，已拒绝读取与导出；请先在本会话重新检索，或导出当前会话已有的冻结批次。",
                "hint_zh": "batch_id 只能使用本会话检索冻结的批次编号；换一个会话不会带入其他会话的批次。",
            }));
        }
        // Collect checked item IDs from the session workbench state so
        // selected_only filters by the real checked set.
        let checked_item_ids = self
            .host
            .service()
            .application_agent_checked_item_ids(&batch_id)
            .map_err(|error| {
                json!({
                    "ok": false,
                    "error": "tool_denied",
                    "code": "AGENT_BATCH_UNAVAILABLE",
                    "tool_id": call.name,
                    "message_zh": "本机数据库暂时不可用，无法读取批次勾选状态；稍后再试。",
                    "hint_zh": "重试一次；若持续失败请联系桌面端服务状态。",
                    "reason": format!("{error:?}"),
                })
            })?;
        let items = match self
            .host
            .service
            .application_load_agent_batch(&batch_id, &checked_item_ids)
        {
            Ok(Some(items)) => items,
            Ok(None) => {
                return Err(json!({
                    "ok": false,
                    "error": "tool_denied",
                    "code": "AGENT_BATCH_NOT_FOUND",
                    "tool_id": call.name,
                    "message_zh": "找不到这个冻结批次，可能已被清理或编号不对；请先确认批次仍在本会话中。",
                    "hint_zh": "batch_id 以 workbench_page 或 batch_page 返回的 search_batch_id 为准。",
                }));
            }
            Err(_) => {
                return Err(json!({
                    "ok": false,
                    "error": "tool_denied",
                    "code": "AGENT_BATCH_UNAVAILABLE",
                    "tool_id": call.name,
                    "message_zh": "本机数据库暂时不可用，无法读取冻结批次；稍后再试。",
                    "hint_zh": "重试一次；若持续失败请联系桌面端服务状态。",
                }));
            }
        };
        let default_root = self
            .host
            .service
            .application_default_output_root()
            .ok()
            .flatten()
            .map(|path| path.to_string());
        let selected_only = arguments
            .get("selected_only")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let output_dir = arguments
            .get("output_dir")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let result = match call.name.as_str() {
            "export_local_table" => {
                let request: crate::local_files::ExportTableInput =
                    serde_json::from_value(arguments.clone()).map_err(|_| {
                        json!({
                            "ok": false,
                            "error": "tool_denied",
                            "code": "AGENT_TOOL_ARGS_INVALID",
                            "tool_id": call.name,
                            "message_zh": "导出参数格式不对，缺少或多出了内容。",
                        })
                    })?;
                let (_path, exported) = crate::local_files::export_local_table_from_batch(
                    &request.filename,
                    &request.format,
                    request.sheet_name.as_deref(),
                    output_dir.as_deref(),
                    &items,
                    selected_only,
                    request.fields.as_deref(),
                    default_root.as_deref(),
                )
                .map_err(|error| {
                    json!({
                        "ok": false,
                        "error": "tool_denied",
                        "code": "AGENT_TOOL_ARGS_INVALID",
                        "tool_id": call.name,
                        "message_zh": error.to_string(),
                    })
                })?;
                json!({"ok": true, "export": exported})
            }
            "write_local_document" => {
                let request: crate::local_files::WriteDocumentInput =
                    serde_json::from_value(arguments.clone()).map_err(|_| {
                        json!({
                            "ok": false,
                            "error": "tool_denied",
                            "code": "AGENT_TOOL_ARGS_INVALID",
                            "tool_id": call.name,
                            "message_zh": "导出参数格式不对，缺少或多出了内容。",
                        })
                    })?;
                let (_path, exported) = crate::local_files::write_local_document_from_batch(
                    &request.filename,
                    &request.format,
                    output_dir.as_deref(),
                    &items,
                    selected_only,
                    default_root.as_deref(),
                )
                .map_err(|error| {
                    json!({
                        "ok": false,
                        "error": "tool_denied",
                        "code": "AGENT_TOOL_ARGS_INVALID",
                        "tool_id": call.name,
                        "message_zh": error.to_string(),
                    })
                })?;
                json!({"ok": true, "export": exported})
            }
            _ => {
                let request: crate::local_files::ExportVectorInput =
                    serde_json::from_value(arguments.clone()).map_err(|_| {
                        json!({
                            "ok": false,
                            "error": "tool_denied",
                            "code": "AGENT_TOOL_ARGS_INVALID",
                            "tool_id": call.name,
                            "message_zh": "导出参数格式不对，缺少或多出了内容。",
                        })
                    })?;
                let (_path, exported) = crate::local_files::export_spatial_vector_from_batch(
                    &request.filename,
                    &request.format,
                    output_dir.as_deref(),
                    &items,
                    selected_only,
                    default_root.as_deref(),
                )
                .map_err(|error| {
                    json!({
                        "ok": false,
                        "error": "tool_denied",
                        "code": "AGENT_TOOL_ARGS_INVALID",
                        "tool_id": call.name,
                        "message_zh": error.to_string(),
                    })
                })?;
                json!({"ok": true, "export": exported})
            }
        };
        Ok(result)
    }

    fn handle(
        &self,
        call: &ToolCall,
        round_started: &AtomicBool,
        round_finalized: &AtomicBool,
        tool_cancel: &Arc<AtomicBool>,
    ) -> Result<Value, ModelError> {
        if self.truncated.load(Ordering::Acquire)
            || tool_cancel.load(Ordering::Acquire)
            || self.cancel_flag.load(Ordering::Acquire)
            || self.force_sealed.load(Ordering::Acquire)
        {
            return Err(ModelError::new(ErrorKind::Cancelled, None));
        }
        let _in_flight_guard = self.host.begin_run_tool_or_plan(&self.run_id);
        if self.force_wrap_up.load(Ordering::Relaxed) {
            let violations = self.wrap_up_violations.fetch_add(1, Ordering::Relaxed) + 1;
            if violations > 1 {
                return Err(ModelError::new(ErrorKind::StepLimit, None));
            }
            return Ok(json!({
                "error": "wrap_up_required",
                "message_zh": "连续多次调用失败，请停止调用工具并直接向用户总结当前进展。"
            }));
        }
        if self.max_steps >= 6
            && (self.current_step.load(Ordering::Relaxed) as usize) + 1 >= self.max_steps
            && (call.name == "propose_plan"
                || is_side_effect_download_extension_tool(&call.name, &call.arguments)
                || is_side_effect_local_execution_tool(&call.name))
        {
            return Ok(json!({
                "error": "final_step_wrap_up",
                "message_zh": "已达本轮步数上限，暂不发起新的写操作或下载计划，请直接总结当前结果并告知用户下一步操作。"
            }));
        }
        if call.name == "propose_plan" {
            let mut proposed = lock(&self.proposed);
            if proposed.is_some() || lock(&self.pending_question).is_some() {
                return Err(ModelError::new(ErrorKind::Capability, None));
            }
            let mut breaker = lock(&self.circuit_breaker);
            let verified_codes = lock(&self.verified_admin_codes).clone();
            let verified_names = lock(&self.verified_admin_names).clone();
            let Some(propose_res) = self.with_writer(|writer| {
                self.host.propose(
                    &self.run_id,
                    &self.session_id,
                    self.run_epoch,
                    &self.truncated,
                    &self.route,
                    &call.arguments,
                    &self.local,
                    &verified_codes,
                    &verified_names,
                    self.retrieval_question_state,
                    &self.resolved_retrieval_axes,
                    &mut breaker,
                    writer,
                )
            }) else {
                return Err(ModelError::new(ErrorKind::Cancelled, None));
            };
            return match propose_res {
                Ok((plan_id, cards, steps, tier, estimated_bytes)) => {
                    self.reset_failures();
                    *proposed = Some(Proposal {
                        plan_id,
                        call_id: call.id.clone(),
                        cards,
                        steps,
                        tier,
                        estimated_bytes,
                    });
                    // Stops this turn; the loop hands back a checkpoint to park.
                    Err(ModelError::new(ErrorKind::Capability, None))
                }
                Err(refusal) => {
                    self.note_failure();
                    let result = refusal.result(&call.arguments);
                    let full = json!({
                        "reason": refusal.reason, "code": refusal.code,
                        "step": result["step"], "tool_id": result["tool_id"],
                        "detail": result["detail"],
                        "unknown_fields": result["unknown_fields"],
                        "missing_fields": result["missing_fields"],
                    });
                    // A payload the run record refuses still leaves the reason.
                    let _ = self.with_writer(|writer| {
                        if self.host.trace(writer, "plan_refused", &full).is_err() {
                            let _ = self.host.trace(
                                writer,
                                "plan_refused",
                                &json!({"reason": refusal.reason, "code": refusal.code}),
                            );
                        }
                    });
                    Ok(result)
                }
            };
        }
        if call.name == "ask_user_question" {
            let mut pending_question = lock(&self.pending_question);
            if pending_question.is_some() || lock(&self.proposed).is_some() {
                return Err(ModelError::new(ErrorKind::Capability, None));
            }
            let question_id = self.host.new_id("question");
            let started_at = now();
            let input_summary = tool_input_summary(&call.arguments);
            return match validate_question_card_args(&self.run_id, &question_id, &call.arguments) {
                Ok(payload) => {
                    if self.truncated.load(Ordering::Acquire) {
                        return Err(ModelError::new(ErrorKind::Cancelled, None));
                    }
                    self.reset_failures();
                    let question_count = payload["questions"].as_array().map_or(1, Vec::len);
                    let option_count = payload["options"].as_array().map_or(0, Vec::len);
                    let Some(()) = self.with_writer(|writer| {
                        let _ = self.host.trace(
                            writer,
                            "tool_call",
                            &json!({
                                "tool_id": "ask_user_question",
                                "tier": "none",
                                "question_id": question_id,
                                "question_count": question_count,
                                "option_count": option_count,
                            }),
                        );
                    }) else {
                        return Err(ModelError::new(ErrorKind::Cancelled, None));
                    };
                    *pending_question = Some(PendingQuestion {
                        call_id: call.id.clone(),
                        question_id,
                        payload,
                    });
                    // Interrupts AgentLoop cleanly so drive() parks the run while waiting for the user's answer.
                    Err(ModelError::new(ErrorKind::Capability, None))
                }
                Err(problem) => {
                    self.note_failure();
                    let mut denial =
                        ToolDenial::new(HostError::Invalid.code(), "input_invalid", &call.name);
                    denial.detail = Some(problem);
                    let result = denial.result(&call.arguments);
                    let _ = self.with_writer(|writer| {
                        self.host
                            .record_denial(writer, &denial.event(&result, None));
                    });
                    let _ = self.host.append_event_for_run(
                        &self.session_id,
                        self.run_epoch,
                        &self.truncated,
                        "tool_round",
                        json!({
                            "run_id": self.run_id, "call_id": call.id, "tool_id": call.name, "status": "failed",
                            "started_at": started_at, "duration_ms": 0,
                            "result_count": Value::Null,
                            "summary_zh": summary_zh(&call.name, &result),
                            "target_label": tool_target_label(&call.name, &call.arguments, Some(&result)),
                            "input_summary": input_summary,
                            "output_summary": tool_output_summary(&call.name, &result),
                        }),
                    );
                    Ok(result)
                }
            };
        }
        // Start time and duration are the host's own clock around the call;
        // the trace keeps no call start, only the result's observation time.
        let started_at = now();
        let clock = std::time::Instant::now();
        let input_summary = tool_input_summary(&call.arguments);
        let round = |status: &str, ended: bool, summary: Option<&Value>| {
            if ended {
                if round_finalized.swap(true, Ordering::AcqRel)
                    || self.force_sealed.load(Ordering::Acquire)
                {
                    return;
                }
                round_started.store(false, Ordering::Release);
            } else {
                if tool_cancel.load(Ordering::Acquire)
                    || self.cancel_flag.load(Ordering::Acquire)
                    || self.force_sealed.load(Ordering::Acquire)
                {
                    return;
                }
                round_started.store(true, Ordering::Release);
            }
            let duration_ms =
                ended.then(|| u64::try_from(clock.elapsed().as_millis()).unwrap_or(u64::MAX));
            let target_label = tool_target_label(&call.name, &call.arguments, summary);
            let output_summary = summary.and_then(|s| tool_output_summary(&call.name, s));
            let mut payload = json!({
                "run_id": self.run_id, "call_id": call.id, "tool_id": call.name, "status": status,
                "started_at": started_at, "duration_ms": duration_ms,
                "result_count": summary.and_then(|s| result_count(&call.name, s)),
                "summary_zh": summary.and_then(|s| summary_zh(&call.name, s)),
                "target_label": target_label,
                "input_summary": input_summary,
                "output_summary": output_summary,
                "export_card": export_card_payload(summary),
                "ui_card": ui_card_payload(summary),
            });
            if ended {
                if let Some(preview) = summary.and_then(|s| extract_boundary_preview(&call.name, s))
                {
                    if let Some(obj) = payload.as_object_mut() {
                        obj.insert("preview_bbox".into(), json!(preview.bbox));
                        if let Some(c) = preview.admin_code {
                            obj.insert("preview_admin_code".into(), Value::String(c));
                        }
                        if let Some(p) = preview.provider {
                            obj.insert("preview_provider".into(), Value::String(p));
                        }
                        if let Some(n) = preview.display_name {
                            obj.insert("preview_display_name".into(), Value::String(n));
                        }
                    }
                }
                if matches!(call.name.as_str(), "web_search" | "web_fetch") {
                    if let Some(obj) = payload.as_object_mut() {
                        let mut call_source_ids: Vec<String> = Vec::new();
                        if let Some(sum) = summary {
                            if let Some(sid) = sum.get("source_id").and_then(Value::as_str) {
                                call_source_ids.push(sid.to_owned());
                            }
                            if let Some(arr) = sum.get("results").and_then(Value::as_array) {
                                for item in arr {
                                    if let Some(sid) = item.get("source_id").and_then(Value::as_str)
                                    {
                                        call_source_ids.push(sid.to_owned());
                                    }
                                }
                            }
                        }
                        let sources = lock(&self.source_ledger).sources_by_ids(&call_source_ids);
                        if !sources.is_empty() {
                            obj.insert("web_sources".into(), json!(sources));
                        }
                        if let Some(rc) =
                            summary.and_then(|s| s.get("remote_contacted").and_then(Value::as_bool))
                        {
                            obj.insert("remote_contacted".into(), Value::Bool(rc));
                        }
                    }
                }
                if let Some(geo_out) = geo_compute_card_payload(&call.name, summary) {
                    if let Some(obj) = payload.as_object_mut() {
                        obj.insert("geo_compute_output".into(), geo_out);
                    }
                }
            }
            let _ = self.host.append_event_for_run(
                &self.session_id,
                self.run_epoch,
                &self.truncated,
                "tool_round",
                payload,
            );
        };
        round("running", false, None);
        // Declared negative capability boundaries are enforced before anything
        // else on every direct tool call: the host-extracted message channel and
        // the raw arguments both reach this check, and a rejection never touches
        // the service, the Store or the file system.
        {
            let guard_ctx = guardrails::GuardrailContext {
                message_file: self.local.message_file.as_deref(),
                message_dir: self.local.message_dir.as_deref(),
                user_text: &self.local.user_text,
            };
            if let Some(rejection) = guardrails::evaluate_pre_execution_guardrails_with_context(
                &call.name,
                &call.arguments,
                &guard_ctx,
            ) {
                self.note_failure();
                let result = host::sanitize(&rejection.result());
                let _ = self.with_writer(|writer| {
                    self.host
                        .record_guardrail_rejection(writer, &rejection.event(), None);
                    self.host.record_denial(writer, &rejection.event());
                });
                round("failed", true, Some(&result));
                return Ok(result);
            }
        }
        let mut local_file_args = call.arguments.clone();
        resolve_local_file_message_dir(
            &call.name,
            &mut local_file_args,
            self.local.message_dir.as_deref(),
        );
        let mut ext_args = call.arguments.clone();
        if extension_tool_accepts_working_aoi_bbox(&call.name)
            && (ext_args.get("bbox").is_none() || ext_args.get("bbox") == Some(&Value::Null))
            && (ext_args.get("aoi_geojson").is_none()
                || ext_args.get("aoi_geojson") == Some(&Value::Null))
        {
            let session_aoi = self
                .host
                .session_working_aoi_if_initialized(&self.session_id)
                .filter(|val| aoi::geometry(val).is_some());
            if let Some(active_aoi) = session_aoi.as_ref().or(self.local.aoi.as_ref()) {
                let geom = aoi::geometry(active_aoi);
                let geom_type = geom
                    .and_then(|g| g.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if extension_tool_accepts_working_aoi_geojson(&call.name)
                    && matches!(geom_type, "Polygon" | "MultiPolygon")
                {
                    if let (Some(geom_map), Some(obj)) = (geom, ext_args.as_object_mut()) {
                        obj.insert("aoi_geojson".into(), Value::Object(geom_map.clone()));
                    }
                } else {
                    let candidate = aoi::bbox(geom);
                    if candidate.is_array() {
                        if let Some(obj) = ext_args.as_object_mut() {
                            obj.insert("bbox".into(), candidate);
                        }
                    }
                }
            }
        }
        if catalog::resolve(&call.name)
            .map(|tool| tool.effect == "read" && tool.confirmation == "none")
            .unwrap_or(false)
        {
            if let Some(denial) = ToolDenial::before_read(&call.name, &call.arguments) {
                if matches!(call.name.as_str(), "web_search" | "web_fetch") {
                    lock(&self.preflight_only_web_calls).insert(call.id.clone());
                }
                self.note_failure();
                let result = denial.result(&call.arguments);
                let _ = self.with_writer(|writer| {
                    self.host
                        .record_denial(writer, &denial.event(&result, None));
                });
                round("failed", true, Some(&result));
                return Ok(result);
            }
        }
        let read_cache_key = is_cacheable_read_tool(&call.name)
            .then(|| (call.name.clone(), canonical_json_for_cache(&ext_args)));
        // Clone and drop the `read_call_cache` guard BEFORE acquiring `executor`,
        // `writer`, or `preflight_only_web_calls` so parallel read fan-out can
        // never form a lock-order cycle.
        let cached_read_hit = read_cache_key
            .as_ref()
            .and_then(|key| lock(&self.read_call_cache).get(key).cloned());
        if let Some(mut cached) = cached_read_hit {
            if matches!(call.name.as_str(), "web_search" | "web_fetch") {
                if cached.get("ok") != Some(&Value::Bool(false))
                    || cached.get("remote_contacted") == Some(&Value::Bool(true))
                {
                    self.web_tainted.store(true, Ordering::Release);
                } else {
                    lock(&self.preflight_only_web_calls).insert(call.id.clone());
                }
            }
            if let Some(obj) = cached.as_object_mut() {
                obj.insert("cached_same_run".into(), Value::Bool(true));
            }
            self.record_verified_admin_codes(&call.name, &cached);
            if let Some(exec) = lock(&self.executor).as_mut() {
                exec.note_cached_tool(&call.name);
            }
            self.reset_failures();
            round("done", true, Some(&cached));
            return Ok(cached);
        }
        if call.name == "toolset_activate" {
            let mut requested = Vec::new();
            if let Some(arr) = call.arguments.get("toolsets").and_then(Value::as_array) {
                for item in arr {
                    if let Some(s) = item.as_str().map(str::trim) {
                        if matches!(
                            s,
                            "gee"
                                | "nisar"
                                | "local_gis"
                                | "mcp"
                                | "hyp3"
                                | "remote_compute"
                                | "egms"
                        ) && !requested.iter().any(|existing| existing == s)
                        {
                            requested.push(s.to_owned());
                        }
                    }
                }
            } else if let Some(single) = call
                .arguments
                .get("toolset")
                .or_else(|| call.arguments.get("category"))
                .and_then(Value::as_str)
                .map(str::trim)
            {
                if matches!(
                    single,
                    "gee" | "nisar" | "local_gis" | "mcp" | "hyp3" | "remote_compute" | "egms"
                ) {
                    requested.push(single.to_owned());
                }
            }
            if requested.is_empty() {
                self.note_failure();
                let mut denial =
                    ToolDenial::new(HostError::Invalid.code(), "input_invalid", &call.name);
                denial.detail = Some(
                    "toolsets must include one of: gee, nisar, local_gis, mcp, hyp3, remote_compute, egms"
                        .into(),
                );
                let result = denial.result(&call.arguments);
                let _ = self.with_writer(|writer| {
                    self.host
                        .record_denial(writer, &denial.event(&result, None));
                });
                round("failed", true, Some(&result));
                return Ok(result);
            }
            let (all_active, persisted_toolsets): (Vec<String>, BTreeSet<String>) = {
                let mut slot = lock(&self.active_toolsets);
                for ts in &requested {
                    slot.insert(ts.clone());
                }
                (slot.iter().cloned().collect(), slot.clone())
            };
            self.host.save_session_toolsets_for_run(
                &self.session_id,
                self.run_epoch,
                &self.truncated,
                &persisted_toolsets,
            );
            let summary = json!({
                "ok": true,
                "activated": requested,
                "active_toolsets": all_active,
            });
            let _ = self.with_writer(|writer| {
                let _ = self.host.trace(
                    writer,
                    "tool_call",
                    &json!({"tool_id": "toolset_activate", "tier": "none", "activated": summary["activated"]}),
                );
                let _ = self.host.trace(
                    writer,
                    "tool_result",
                    &json!({"tool_id": "toolset_activate", "summary": summary, "observed_at": now(), "source": "progressive_disclosure"}),
                );
            });
            self.reset_failures();
            round("done", true, Some(&summary));
            return Ok(summary);
        }
        if call.name == "map_workspace_action" {
            return match validate_workspace_sync_args(&self.run_id, &call.arguments) {
                Ok((action, payload)) => {
                    self.reset_failures();
                    let summary = json!({"status": "synced", "action": action});
                    let _ = self.with_writer(|writer| {
                        let _ = self.host.trace(
                            writer,
                            "tool_call",
                            &json!({"tool_id": "map_workspace_action", "tier": "none", "action": action}),
                        );
                        let _ = self.host.trace(
                            writer,
                            "tool_result",
                            &json!({"tool_id": "map_workspace_action", "summary": summary, "observed_at": now(), "source": "synthetic"}),
                        );
                    });
                    let _ = self.host.append_event_for_run(
                        &self.session_id,
                        self.run_epoch,
                        &self.truncated,
                        "workspace_sync",
                        payload.clone(),
                    );
                    self.host.notify_for_run(
                        &self.session_id,
                        self.run_epoch,
                        &self.truncated,
                        AgentHostNotification::WorkspaceSync {
                            session_id: self.session_id.clone(),
                            run_id: self.run_id.clone(),
                            payload,
                        },
                    );
                    round("done", true, Some(&summary));
                    Ok(summary)
                }
                Err(problem) => {
                    self.note_failure();
                    let mut denial =
                        ToolDenial::new(HostError::Invalid.code(), "input_invalid", &call.name);
                    denial.detail = Some(problem);
                    let result = denial.result(&call.arguments);
                    let _ = self.with_writer(|writer| {
                        self.host
                            .record_denial(writer, &denial.event(&result, None));
                    });
                    round("failed", true, Some(&result));
                    Ok(result)
                }
            };
        }
        if call.name == "goal_manifest" {
            let outcome = {
                let mut slot = lock(&self.goal_manifest);
                goal_manifest::apply_with_store(
                    &mut slot,
                    &call.arguments,
                    |batch_id, task_id, require_task_completed| {
                        self.host
                            .service
                            .with_store(|store| {
                                goal_manifest::store_check_evidence(
                                    store,
                                    batch_id,
                                    task_id,
                                    require_task_completed,
                                )
                            })
                            .map_err(|err| err.to_string())?
                    },
                )
            };
            return match outcome {
                Ok(goal_manifest::ApplyOutcome::Summary(summary)) => {
                    self.reset_failures();
                    let action = call
                        .arguments
                        .get("action")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown");
                    let _ = self.with_writer(|writer| {
                        let _ = self.host.trace(
                            writer,
                            "tool_call",
                            &json!({"tool_id": "goal_manifest", "tier": "none", "action": action}),
                        );
                        let _ = self.host.trace(
                            writer,
                            "tool_result",
                            &json!({"tool_id": "goal_manifest", "summary": summary, "observed_at": now(), "source": "synthetic"}),
                        );
                    });
                    if summary.get("defined") != Some(&Value::Bool(false))
                        && summary
                            .get("items")
                            .and_then(Value::as_array)
                            .is_some_and(|items| !items.is_empty())
                    {
                        let gm_payload = json!({
                            "run_id": self.run_id,
                            "action": action,
                            "title_zh": summary.get("title_zh"),
                            "all_ready": summary.get("all_ready"),
                            "ready_count": summary.get("ready_count"),
                            "items": summary.get("items"),
                        });
                        if let Ok(safe_gm) = run::safe_value(&gm_payload) {
                            let _ = self.host.append_event_for_run(
                                &self.session_id,
                                self.run_epoch,
                                &self.truncated,
                                "goal_manifest",
                                safe_gm,
                            );
                        }
                    }
                    round("done", true, Some(&summary));
                    Ok(summary)
                }
                Ok(goal_manifest::ApplyOutcome::Refused(refused)) => {
                    let action = call
                        .arguments
                        .get("action")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown");
                    let _ = self.with_writer(|writer| {
                        let _ = self.host.trace(
                            writer,
                            "tool_call",
                            &json!({"tool_id": "goal_manifest", "tier": "none", "action": action}),
                        );
                        let _ = self.host.trace(
                            writer,
                            "tool_result",
                            &json!({"tool_id": "goal_manifest", "summary": refused, "observed_at": now(), "source": "synthetic"}),
                        );
                    });
                    round("done", true, Some(&refused));
                    Ok(refused)
                }
                Err(problem) => {
                    self.note_failure();
                    let mut denial =
                        ToolDenial::new(HostError::Invalid.code(), "input_invalid", &call.name);
                    denial.detail = Some(problem);
                    let result = denial.result(&call.arguments);
                    let _ = self.with_writer(|writer| {
                        self.host
                            .record_denial(writer, &denial.event(&result, None));
                    });
                    round("failed", true, Some(&result));
                    Ok(result)
                }
            };
        }
        if let Some(obj) = ext_args.as_object_mut() {
            obj.remove("_resolved_host_input_path");
            obj.remove("_eostage_approval_plan_id");
        }
        let mut host_ext_args =
            prepare_host_extension_args(&call.name, &ext_args, &self.local.user_text);
        attach_session_identity(&mut host_ext_args, &self.session_id, &self.run_id);
        let persist_auto_extension_approval = |mode: PermissionMode,
                                               base_host_args: &Value|
         -> Result<(String, Value), Value> {
            static EXT_AUTO_PLAN_SEQ: AtomicU64 = AtomicU64::new(1);
            let seq = EXT_AUTO_PLAN_SEQ.fetch_add(1, Ordering::Relaxed);
            let ext_plan_id = format!("ext-{}-{seq}", self.run_id);
            let mut bound_host_args = base_host_args.clone();
            let host_annotations = match self
                .host
                .service
                .application_annotate_extension_plan_step(&call.name, &bound_host_args)
            {
                Ok(ann) => ann,
                Err(err) => {
                    self.note_failure();
                    let _ = self.with_writer(|writer| {
                        self.host.record_denial(
                            writer,
                            &json!({
                                "tool_id": call.name,
                                "code": "TOOL_ARGS_INVALID",
                                "error": err.get("error").cloned().unwrap_or(Value::Null),
                            }),
                        );
                    });
                    round("failed", true, Some(&err));
                    return Err(err);
                }
            };
            if let Some(ref ann) = host_annotations {
                if let Some(obj) = bound_host_args.as_object_mut() {
                    for (k, v) in ann {
                        obj.insert(k.clone(), v.clone());
                    }
                }
            }
            let source_label = ext_args
                .get("dataset")
                .or_else(|| ext_args.get("asset_id"))
                .or_else(|| ext_args.get("toolchain"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(call.name.as_str());
            let range_label = match (
                ext_args.get("start_date").and_then(Value::as_str),
                ext_args.get("end_date").and_then(Value::as_str),
            ) {
                (Some(s), Some(e)) => format!("{s}..{e}"),
                (Some(s), None) => s.to_owned(),
                _ => ext_args
                    .get("keyword")
                    .or_else(|| ext_args.get("operation"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("default")
                    .to_owned(),
            };
            let snapshot = json!({
                "source": source_label,
                "range": range_label,
                "estimated_bytes": 0,
                "output_dir": "default",
            });
            let safe_input = run::safe_value(&ext_args).unwrap_or_else(|_| json!({}));
            let host_input_sha256 = crate::executor::extension_input_sha256(&bound_host_args)
                .map_err(|_| {
                    json!({
                        "ok": false,
                        "error": "tool_denied",
                        "code": "AGENT_APPROVAL_REQUIRED",
                        "tool_id": call.name,
                        "permission_mode": mode.as_str(),
                        "message_zh": "无法为当前扩展工具参数生成审批摘要，已拒绝执行。",
                    })
                })?;
            let mut auto_step = json!({
                "tool_id": call.name,
                "input": safe_input,
                "input_sha256": host_input_sha256,
            });
            if let Some(ann) = host_annotations {
                auto_step["host_annotations"] = Value::Object(ann);
            }
            let intent = json!({
                "steps": [auto_step],
                "card_snapshot": snapshot,
            });
            let persist_res: Result<(String, String), HostError> = (|| {
                let canonical_intent = plan::canonical_json(&intent)?;
                let plan_hash = plan::plan_hash(&intent)?;
                let snapshot_json = serde_json::to_string(&snapshot)?;
                let created = SystemTime::now();
                let created_str = rfc3339(created);
                let expires_str = rfc3339(created + PLAN_TTL);
                let plan_row = AgentPlanRow {
                    plan_id: ext_plan_id.clone(),
                    session_id: self.session_id.clone(),
                    run_id: self.run_id.clone(),
                    created_at: created_str.clone(),
                    model_route: self.route.clone(),
                    plan_json: canonical_intent,
                    plan_hash: plan_hash.clone(),
                    max_tier: 2,
                    status: "proposed".into(),
                    expires_at: expires_str,
                    store_revision_seen: 0,
                };
                self.host
                    .service
                    .with_store(|store| -> Result<(), HostError> {
                        let rev = plan::plan_revision(store, &intent)?;
                        let row = AgentPlanRow {
                            store_revision_seen: rev,
                            ..plan_row
                        };
                        let approval = AgentApprovalRow {
                            approval_id: format!("approval-{}", row.plan_id),
                            plan_id: row.plan_id.clone(),
                            plan_hash_seen: plan_hash.clone(),
                            snapshot_json,
                            decision: "approved".into(),
                            decided_at: created_str.clone(),
                            decided_via: "auto_by_mode".into(),
                            mode: Some(mode.as_str().into()),
                            rewritten_from_plan_hash: None,
                        };
                        store.save_and_decide_agent_plan_atomic(
                            &row,
                            &approval,
                            rev,
                            &created_str,
                        )?;
                        Ok(())
                    })??;
                Ok((ext_plan_id.clone(), plan_hash))
            })();
            match persist_res {
                Ok((plan_id, plan_hash)) => {
                    let approval_payload = json!({
                        "run_id": self.run_id,
                        "plan_id": plan_id,
                        "plan_hash": plan_hash,
                        "tool_id": call.name,
                        "approval": approval_view("auto_by_mode", mode, &[]),
                    });
                    let _ = self.with_writer(|writer| {
                        let _ = writer.append("approval", &approval_payload);
                    });
                    let _ = self.host.append_event_for_run(
                        &self.session_id,
                        self.run_epoch,
                        &self.truncated,
                        "approval",
                        approval_payload,
                    );
                    Ok((plan_id, bound_host_args))
                }
                Err(err) => {
                    self.note_failure();
                    let result = json!({
                        "ok": false,
                        "error": "approval_persist_failed",
                        "code": "AGENT_APPROVAL_PERSIST_FAILED",
                        "tool_id": call.name,
                        "permission_mode": mode.as_str(),
                        "message_zh": "自动审批持久化留痕失败，已阻止启动扩展下载任务（AGENT_APPROVAL_PERSIST_FAILED）。",
                        "detail": err.to_string(),
                    });
                    let _ = self.with_writer(|writer| {
                        self.host.record_denial(
                            writer,
                            &json!({
                                "tool_id": call.name,
                                "code": "AGENT_APPROVAL_PERSIST_FAILED",
                                "permission_mode": mode.as_str(),
                            }),
                        );
                    });
                    round("failed", true, Some(&result));
                    Err(result)
                }
            }
        };
        let validate_ext_args_or_fail = || -> Option<Value> {
            let invalid_err = validate_extension_tool_args_before_approval(&call.name, &ext_args)
                .or_else(|| {
                let mut preflight_args =
                    prepare_host_extension_args(&call.name, &ext_args, &self.local.user_text);
                attach_session_identity(&mut preflight_args, &self.session_id, &self.run_id);
                self.host
                    .service
                    .application_validate_extension_tool(&call.name, &preflight_args)
            })?;
            self.note_failure();
            let _ = self.with_writer(|writer| {
                self.host.record_denial(
                    writer,
                    &json!({
                        "tool_id": call.name,
                        "code": "TOOL_ARGS_INVALID",
                        "error": invalid_err.get("error").cloned().unwrap_or(Value::Null),
                    }),
                );
            });
            round("failed", true, Some(&invalid_err));
            Some(invalid_err)
        };
        let mut approved_plan_id: Option<String> = None;
        // Uniform side-effect authorization gate for local/external GIS execution tools
        // (`gis_local_process`, `gis_external_execute`): MUST always require desktop
        // `propose_plan` + `plan_approve` in ALL modes (`ConfirmChanges`, `AutoApprove`,
        // `FullAccess`) with zero DB/filesystem side effects when denied directly.
        if is_side_effect_local_execution_tool(&call.name) {
            let mode = self.host.effective_mode(&self.session_id);
            let unverified_output = local_execution_has_unverified_output_override(&call.arguments);
            let (reason, msg_zh, hint_zh) = if mode == PermissionMode::ConfirmChanges {
                (
                    "requires_user_confirmation",
                    "当前会话处于「变更前确认」权限模式，未获得用户明确批准前不能直接调用本机或外部 GIS 处理工具链。",
                    "请先通过 propose_plan 提交包含该 GIS 工具步骤的执行计划，待桌面确认卡批准后再执行。",
                )
            } else if unverified_output {
                (
                    "output_dir_unverified",
                    "模型直接指定了未经授权的输出路径或 params 输出覆盖参数，已拒绝执行 GIS 工具。",
                    "请移除 params 中的输出路径字段，仅通过纯文件名形式的 output_filename 将结果写入受控 gis_outputs 目录。",
                )
            } else {
                (
                    "plan_approval_required",
                    "本地或外部 GIS 副作用工具未经过已批准的执行计划（propose_plan）与持久化审批留痕，已阻止直接执行。",
                    "请先通过 propose_plan 提交包含该 GIS 工具步骤的执行计划，待桌面确认卡批准后再执行。",
                )
            };
            self.note_failure();
            let result = json!({
                "ok": false,
                "error": "tool_denied",
                "code": "AGENT_APPROVAL_REQUIRED",
                "reason": reason,
                "tool_id": call.name,
                "requires_confirmation": true,
                "permission_mode": mode.as_str(),
                "message_zh": msg_zh,
                "hint_zh": hint_zh,
            });
            let _ = self.with_writer(|writer| {
                self.host.record_denial(
                    writer,
                    &json!({
                        "tool_id": call.name,
                        "code": "AGENT_APPROVAL_REQUIRED",
                        "reason": reason,
                        "permission_mode": mode.as_str(),
                    }),
                );
            });
            round("failed", true, Some(&result));
            return Ok(result);
        }
        // Uniform side-effect authorization gate: extension download/task-creation
        // and GeoVector artifact write tools MUST obey the session's PermissionMode
        // (`ConfirmChanges` never auto-starts, model-suggested custom output directories
        // are always blocked, invalid args are rejected before SQLite writes, and
        // AutoApprove/FullAccess persist atomic auto_by_mode approval rows and fail
        // closed if approval persistence fails).
        let web_tainted = self.web_tainted.load(Ordering::Acquire);
        let is_mutating_mcp = call.name.starts_with("mcp__")
            && !self
                .host
                .service
                .application_extension_tool_is_read_only(&call.name);
        if is_side_effect_download_extension_tool(&call.name, &call.arguments)
            || is_side_effect_geo_vector_tool(&call.name)
            || matches!(
                call.name.as_str(),
                "hyp3_submit_jobs"
                    | "hyp3_download_job"
                    | "remote_compute_submit_slurm"
                    | "remote_compute_cancel_slurm"
                    | "remote_compute_pullback_results"
                    | "open_science_materialize"
            )
            || (web_tainted && is_mutating_mcp)
        {
            let mode = self.host.effective_mode(&self.session_id);
            let is_geo_vector_write = is_side_effect_geo_vector_tool(&call.name);
            let custom_dir_requested = ["output_root", "output_dir"].iter().any(|k| {
                call.arguments
                    .get(*k)
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
            }) || (is_geo_vector_write
                && call
                    .arguments
                    .get("job_dir")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty()))
                || call.arguments.get("gee_params").is_some_and(|gp| {
                    ["output_path", "output_dir", "output_root"]
                        .iter()
                        .any(|k| {
                            gp.get(*k)
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.trim().is_empty())
                        })
                })
                || (call.name == "open_geodata_query"
                    && call
                        .arguments
                        .get("output_path")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .is_some_and(|s| {
                            !s.is_empty()
                                && (s.contains('/') || s.contains('\\') || s.contains(':'))
                        }));
            let block_reason = if matches!(
                call.name.as_str(),
                "hyp3_submit_jobs" | "hyp3_download_job"
            ) {
                Some((
                    "requires_user_confirmation",
                    "HyP3 付费提交与产物下载必须先通过桌面计划确认卡批准，任何权限模式都不允许直接执行。",
                    "请说明作业参数与额度或下载产物，并通过 propose_plan 提交步骤等待用户批准；不要重复直接调用。",
                ))
            } else if matches!(
                call.name.as_str(),
                "remote_compute_submit_slurm"
                    | "remote_compute_cancel_slurm"
                    | "remote_compute_pullback_results"
            ) {
                Some((
                    "requires_user_confirmation",
                    "远端 SSH/SLURM 作业提交、取消与产物回传属于外部算力副作用操作，必须先通过桌面计划确认卡批准，任何权限模式都不允许直接执行。",
                    "请先说明目标集群、预估核时/GPU 小时或回传体积（Zone R 原始 SLC 留在远端不回传），并通过 propose_plan 提交步骤等待用户批准；不要重复直接调用。",
                ))
            } else if web_tainted {
                Some((
                    "web_taint_confirmation_required",
                    "当前回合已检索或读取外部网页内容，为防范提示注入风险，后续本地写入、导出或任务创建操作必须由用户明确确认（不能静默自动放行）。",
                    "请通过 propose_plan 提交包含该操作步骤的执行计划，等待用户在桌面确认卡上明确点击批准后再执行。",
                ))
            } else if mode == PermissionMode::ConfirmChanges {
                if is_geo_vector_write {
                    Some((
                        "requires_user_confirmation",
                        "当前会话处于「变更前确认」权限模式，未获得用户明确批准前不能直接生成、覆盖或清理矢量提取任务目录及磁盘产物。",
                        "请先向用户说明待矢量化的源影像、目标类型与预计输出操作，并通过 propose_plan 提交包含该步骤的执行计划等待用户在确认卡上批准（或待用户明确切换为自动批准模式后再调用）。",
                    ))
                } else if call.name == "nisar_create_subset_task" {
                    Some((
                        "requires_user_confirmation",
                        "当前会话处于「变更前确认」权限模式，未获得用户明确批准前不能直接创建或启动 NISAR 裁剪下载任务。",
                        "请不要重复直接调用 nisar_create_subset_task；请改用 propose_plan 提交 create_task 步骤，在 input.options 中显式传入 nisar_subset: true、subset_mode: \"aoi_subset\"、selected_frequency（如 \"A\"）、selected_polarizations（如 [\"HH\",\"HV\"]）及可选 aoi_bbox，以及 layout: \"direct\"、concurrency: 4，让用户在桌面确认卡上核对裁剪体积并批准执行。",
                    ))
                } else if call.name == "open_science_materialize" {
                    Some((
                        "requires_user_confirmation",
                        "当前会话处于「变更前确认」权限模式，未获得用户明确批准前不能直接将开放科研数据下载或落盘到工作区目录。",
                        "请先向用户说明待落盘的数据来源（文件/OWID 指标/ArcGIS 图层）与目标类型，并通过 propose_plan 提交 open_science_materialize 步骤等待用户在桌面确认卡上批准（或待用户切换为自动批准模式后再调用）。",
                    ))
                } else {
                    Some((
                        "requires_user_confirmation",
                        "当前会话处于「变更前确认」权限模式，未获得用户明确批准前不能直接创建或启动下载任务。",
                        "请先向用户说明待下载的数据源、空间范围与预估体积（或先调用只读预检工具核实），不要重复直接调用该下载工具；标准下载请提交 propose_plan 等待用户在确认卡上批准，或在用户明确切换到自动批准模式后再执行。",
                    ))
                }
            } else if custom_dir_requested {
                Some((
                    "output_dir_unverified",
                    "模型直接指定的输出目录未经用户确认，已拒绝自动执行。",
                    "请省略 output_root / output_dir / job_dir 以使用默认受控目录，或让用户在桌面确认卡上指定目录。",
                ))
            } else {
                None
            };
            if let Some((reason, msg_zh, hint_zh)) = block_reason {
                self.note_failure();
                let result = json!({
                    "ok": false,
                    "error": "tool_denied",
                    "code": "AGENT_APPROVAL_REQUIRED",
                    "reason": reason,
                    "tool_id": call.name,
                    "requires_confirmation": true,
                    "permission_mode": mode.as_str(),
                    "message_zh": msg_zh,
                    "hint_zh": hint_zh,
                });
                let _ = self.with_writer(|writer| {
                    self.host.record_denial(
                        writer,
                        &json!({
                            "tool_id": call.name,
                            "code": "AGENT_APPROVAL_REQUIRED",
                            "reason": reason,
                            "permission_mode": mode.as_str(),
                        }),
                    );
                });
                round("failed", true, Some(&result));
                return Ok(result);
            }
            if let Some(invalid_err) = validate_ext_args_or_fail() {
                return Ok(invalid_err);
            }
            match persist_auto_extension_approval(mode, &host_ext_args) {
                Ok((plan_id, bound_args)) => {
                    approved_plan_id = Some(plan_id);
                    host_ext_args = bound_args;
                }
                Err(denied) => {
                    return Ok(denied);
                }
            }
        } else if let Some(invalid_err) = validate_ext_args_or_fail() {
            return Ok(invalid_err);
        }
        if let Some(ref plan_id) = approved_plan_id {
            if let Some(obj) = host_ext_args.as_object_mut() {
                obj.insert(
                    "_eostage_approval_plan_id".to_owned(),
                    Value::String(plan_id.clone()),
                );
            }
        }
        if call.name == "web_fetch" {
            let ledger = lock(&self.source_ledger);
            resolve_web_fetch_source_target(&ledger, &mut host_ext_args);
        }
        attach_session_identity(&mut host_ext_args, &self.session_id, &self.run_id);
        if let Some(ext_outcome) = self
            .host
            .service
            .application_call_extension_tool_for_session_cancellable(
                &call.name,
                &host_ext_args,
                &self.session_id,
                &self.run_id,
                tool_cancel,
            )
        {
            if tool_cancel.load(Ordering::Acquire)
                || self.cancel_flag.load(Ordering::Acquire)
                || self.force_sealed.load(Ordering::Acquire)
            {
                if matches!(call.name.as_str(), "web_search" | "web_fetch") {
                    let _ = self.latch_and_persist_web_taint(&call.name);
                }
                if self.truncated.load(Ordering::Acquire)
                    && self.cancel_tasks_on_truncate.load(Ordering::Acquire)
                {
                    if let Ok(ref summary) = ext_outcome {
                        let is_ok = summary.get("ok") != Some(&Value::Bool(false));
                        if is_ok
                            && AgentHost::<S, M>::is_extension_task_creation_tool(&call.name)
                            && summary.get("created") != Some(&Value::Bool(false))
                        {
                            if let Some(tid) = summary
                                .get("task_id")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                let _ = self.host.cancel_agent_task(tid);
                            }
                        }
                    }
                }
                if let Some(ref pid) = approved_plan_id {
                    let _ = self
                        .host
                        .service
                        .with_store(|store| store.expire_agent_plan(pid));
                }
                round("cancelled", true, None);
                return Err(ModelError::new(ErrorKind::Cancelled, None));
            }
            return match ext_outcome {
                Ok(mut summary) => {
                    // Strip internal tool-returned vision images BEFORE trace
                    // sanitization and SHA-256 hashing so raw base64 never
                    // lands in trace.jsonl, role:"tool", or gee_artifact events.
                    let vision_msg = take_validated_tool_vision_message(&mut summary, &call.name);
                    if matches!(call.name.as_str(), "web_search" | "web_fetch") {
                        let became_tainted = {
                            let mut ledger = lock(&self.source_ledger);
                            process_web_tool_output(
                                &call.name,
                                &mut summary,
                                &mut ledger,
                                &self.web_tainted,
                            )
                        };
                        if became_tainted {
                            if let Err(persist_err) = self.host.save_session_web_taint_for_run(
                                &self.session_id,
                                self.run_epoch,
                                &self.truncated,
                                true,
                            ) {
                                let fail_summary = json!({
                                    "ok": false,
                                    "tool_id": call.name,
                                    "code": "WEB_TAINT_PERSIST_FAILED",
                                    "remote_contacted": true,
                                    "error": crate::web::sanitize_web_prose_for_trace(&persist_err),
                                    "message_zh": "会话网页污染状态持久化失败，已按安全策略中止本次网页结果返回并锁定当前会话副作用。",
                                });
                                self.note_failure();
                                let _ = self.with_writer(|writer| {
                                    self.host.record_denial(
                                        writer,
                                        &json!({
                                            "tool_id": call.name,
                                            "code": "WEB_TAINT_PERSIST_FAILED",
                                        }),
                                    );
                                });
                                round("failed", true, Some(&fail_summary));
                                *lock(&self.failure) = Some("web_taint_persist_failed");
                                return Err(ModelError::new(ErrorKind::Capability, None));
                            }
                        } else {
                            lock(&self.preflight_only_web_calls).insert(call.id.clone());
                        }
                    }
                    let safe_in = run::safe_value(&ext_args).unwrap_or_else(|_| json!({}));
                    let safe_out = run::safe_value(&summary)
                        .unwrap_or_else(|_| json!({"ok": true, "note": "result_redacted"}));
                    let is_ok = safe_out.get("ok") != Some(&Value::Bool(false));
                    if (!is_ok || self.truncated.load(Ordering::Acquire))
                        && approved_plan_id.is_some()
                    {
                        if let Some(ref pid) = approved_plan_id {
                            let _ = self
                                .host
                                .service
                                .with_store(|store| store.expire_agent_plan(pid));
                        }
                    }
                    let created_task_id = if is_ok
                        && AgentHost::<S, M>::is_extension_task_creation_tool(&call.name)
                        && safe_out.get("created") != Some(&Value::Bool(false))
                    {
                        safe_out
                            .get("task_id")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    } else {
                        None
                    };
                    if self.truncated.load(Ordering::Acquire) {
                        if self.cancel_tasks_on_truncate.load(Ordering::Acquire) {
                            if let Some(tid) = created_task_id.as_deref() {
                                let _ = self.host.cancel_agent_task(tid);
                            }
                        }
                        return Ok(safe_out);
                    }
                    match self.with_writer(|writer| {
                        if is_ok {
                            if let Some(msg) = vision_msg {
                                lock(&self.pending_vision_messages).push(msg);
                            }
                            if let Some(group) = tool_required_toolset(&call.name) {
                                let persisted = {
                                    let mut slot = lock(&self.active_toolsets);
                                    let inserted = slot.insert(group.to_owned());
                                    inserted.then(|| slot.clone())
                                };
                                if let Some(toolsets) = persisted {
                                    self.host.save_session_toolsets_for_run(
                                        &self.session_id,
                                        self.run_epoch,
                                        &self.truncated,
                                        &toolsets,
                                    );
                                }
                            }
                            self.reset_failures();
                            self.record_verified_admin_codes(&call.name, &safe_out);
                        } else {
                            self.note_failure();
                        }
                        let observed = now();
                        let fp = format!(
                            "{:x}",
                            Sha256::digest(serde_json::to_vec(&safe_out).unwrap_or_default())
                        );
                        let _ = self.host.trace(
                            writer,
                            "tool_call",
                            &json!({"tool_id": call.name, "version": 1, "tier": "none", "input": safe_in}),
                        );
                        let _ = self.host.trace(
                            writer,
                            "tool_result",
                            &json!({
                                "tool_id": call.name,
                                "summary": safe_out,
                                "sha256": fp,
                                "observed_at": observed,
                                "source": "gee_cloud_suite",
                            }),
                        );
                        let mut registered_artifact_sync: Option<Value> = None;
                        if is_ok {
                            if let Some(ev) = build_gee_artifact_event_payload(
                                &self.run_id,
                                &call.id,
                                &call.name,
                                &safe_in,
                                &safe_out,
                                &ext_args,
                            ) {
                                let _ = self.host.append_event_for_run(
                                    &self.session_id,
                                    self.run_epoch,
                                    &self.truncated,
                                    "gee_artifact",
                                    ev,
                                );
                            }
                            if let Some(art_id) = safe_out
                                .get("artifact_id")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| valid_id(s))
                            {
                                let artifact_kind = safe_out
                                    .get("operation")
                                    .and_then(Value::as_str)
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or(&call.name);
                                let sync_payload = json!({
                                    "run_id": self.run_id,
                                    "session_id": self.session_id,
                                    "action": "artifact_registered",
                                    "artifact_id": art_id,
                                    "artifact_kind": artifact_kind,
                                    "auto_focus": true,
                                    "default_panel_tab": "map",
                                });
                                let _ = self.host.append_event_for_run(
                                    &self.session_id,
                                    self.run_epoch,
                                    &self.truncated,
                                    "workspace_sync",
                                    sync_payload.clone(),
                                );
                                registered_artifact_sync = Some(sync_payload);
                            }
                        }
                        registered_artifact_sync
                    }) {
                        Some(sync_opt) => {
                            // `writer` 锁释放后再通知主机/取消迟落任务，并二次核对 truncated 防止与并发 session_truncate 错位。
                            if self.truncated.load(Ordering::Acquire) {
                                if self.cancel_tasks_on_truncate.load(Ordering::Acquire) {
                                    if let Some(tid) = created_task_id.as_deref() {
                                        let _ = self.host.cancel_agent_task(tid);
                                    }
                                }
                                return Ok(safe_out);
                            }
                            // Insert into `read_call_cache` ONLY after `writer` lock is
                            // released (strict acyclic lock order: `executor` -> `writer`,
                            // `read_call_cache` is always a leaf lock).
                            if is_ok {
                                if let Some(key) = read_cache_key {
                                    lock(&self.read_call_cache).insert(key, safe_out.clone());
                                }
                            }
                            if let Some(sync_payload) = sync_opt {
                                self.host.notify_for_run(
                                    &self.session_id,
                                    self.run_epoch,
                                    &self.truncated,
                                    AgentHostNotification::WorkspaceSync {
                                        session_id: self.session_id.clone(),
                                        run_id: self.run_id.clone(),
                                        payload: sync_payload,
                                    },
                                );
                            }
                            if let Some(tid) = created_task_id {
                                self.host.note_agent_tasks(&self.session_id, &[tid]);
                                self.host.announce_activity(&[self.session_id.as_str()]);
                            }
                        }
                        None => return Err(ModelError::new(ErrorKind::Cancelled, None)),
                    }
                    round(if is_ok { "done" } else { "failed" }, true, Some(&safe_out));
                    Ok(safe_out)
                }
                Err(class) => {
                    self.note_failure();
                    if let Some(ref pid) = approved_plan_id {
                        let _ = self
                            .host
                            .service
                            .with_store(|store| store.expire_agent_plan(pid));
                    }
                    let denial = ToolDenial::of_execution(
                        &ExecutionError::Service(class),
                        &call.name,
                        &call.arguments,
                    );
                    let result = denial.result(&call.arguments);
                    let _ = self.with_writer(|writer| {
                        self.host
                            .record_denial(writer, &denial.event(&result, None));
                    });
                    round("failed", true, Some(&result));
                    Ok(result)
                }
            };
        }
        if self.force_sealed.load(Ordering::Acquire)
            || tool_cancel.load(Ordering::Acquire)
            || self.cancel_flag.load(Ordering::Acquire)
        {
            return Err(ModelError::new(ErrorKind::Cancelled, None));
        }
        if matches!(
            call.name.as_str(),
            "export_local_table" | "write_local_document" | "export_spatial_vector"
        ) && call
            .arguments
            .get("batch_id")
            .and_then(Value::as_str)
            .is_some_and(|id| !id.trim().is_empty())
        {
            // Filesystem exports are reviewed writes, never direct reads.
            // Approved exports execute in the plan path below.
            if let Some(denial) = ToolDenial::before_read(&call.name, &call.arguments) {
                self.note_failure();
                let result = denial.result(&call.arguments);
                let _ = self.with_writer(|writer| {
                    self.host
                        .record_denial(writer, &denial.event(&result, None));
                });
                round("failed", true, Some(&result));
                return Ok(result);
            }
            match self.export_frozen_batch(call) {
                Ok(summary) => {
                    let safe = crate::run::safe_value(&host::sanitize(&summary))
                        .unwrap_or_else(|_| json!({"ok": summary.get("ok").cloned().unwrap_or(Value::Null), "note": "result_redacted"}));
                    let fp = format!(
                        "{:x}",
                        Sha256::digest(serde_json::to_vec(&safe).unwrap_or_default())
                    );
                    let traced = self.with_writer(|writer| {
                        self.host.trace(
                            writer,
                            "tool_call",
                            &json!({"tool_id": call.name, "version": 1, "tier": "none", "input": host::sanitize(&call.arguments)}),
                        )?;
                        self.host.trace(
                            writer,
                            "tool_result",
                            &json!({
                                "tool_id": call.name,
                                "summary": safe,
                                "sha256": fp,
                                "observed_at": now(),
                                "source": "local_store_batch",
                            }),
                        )
                    });
                    match traced {
                        None => return Err(ModelError::new(ErrorKind::Cancelled, None)),
                        Some(Err(_)) => return Err(ModelError::new(ErrorKind::Capability, None)),
                        Some(Ok(())) => {}
                    }
                    self.reset_failures();
                    round("done", true, Some(&summary));
                    return Ok(summary);
                }
                Err(denied) => {
                    self.note_failure();
                    let traced = self.with_writer(|writer| {
                        self.host.trace(
                            writer,
                            "tool_call",
                            &json!({"tool_id": call.name, "version": 1, "tier": "none", "input": host::sanitize(&call.arguments)}),
                        )?;
                        self.host.trace(
                            writer,
                            "tool_result",
                            &json!({
                                "tool_id": call.name,
                                "summary": host::sanitize(&denied),
                                "observed_at": now(),
                                "source": "local_store_batch",
                            }),
                        )
                    });
                    match traced {
                        None => return Err(ModelError::new(ErrorKind::Cancelled, None)),
                        Some(Err(_)) => return Err(ModelError::new(ErrorKind::Capability, None)),
                        Some(Ok(())) => {}
                    }
                    round("failed", true, Some(&denied));
                    return Ok(denied);
                }
            }
        }
        if call.name == "working_aoi_get" {
            if let Some(denial) = ToolDenial::before_read(&call.name, &call.arguments) {
                self.note_failure();
                let result = denial.result(&call.arguments);
                let _ = self.with_writer(|writer| {
                    self.host
                        .record_denial(writer, &denial.event(&result, None));
                });
                round("failed", true, Some(&result));
                return Ok(result);
            }
            let session_aoi = self
                .host
                .session_working_aoi_if_initialized(&self.session_id)
                .unwrap_or_else(|| json!({"state": "none"}));
            self.reset_failures();
            let raw_summary = aoi::working_summary(&session_aoi);
            let summary = crate::run::safe_value(&host::sanitize(&raw_summary))
                .unwrap_or_else(|_| json!({"state": "none"}));
            let observed = now();
            let fp = format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(&summary).unwrap_or_default())
            );
            if self
                .with_writer(|writer| {
                    let _ = self.host.trace(
                        writer,
                        "tool_call",
                        &json!({"tool_id": "working_aoi_get", "version": 1, "tier": "read", "input": call.arguments}),
                    );
                    let _ = self.host.trace(
                        writer,
                        "tool_result",
                        &json!({
                            "tool_id": "working_aoi_get",
                            "summary": summary,
                            "sha256": fp,
                            "observed_at": observed,
                            "source": "session_workspace",
                        }),
                    );
                })
                .is_none()
            {
                return Err(ModelError::new(ErrorKind::Cancelled, None));
            }
            round("done", true, Some(&summary));
            return Ok(summary);
        }
        if call.name == "workbench_page" {
            if let Some(denial) = ToolDenial::before_read(&call.name, &call.arguments) {
                self.note_failure();
                let result = denial.result(&call.arguments);
                let _ = self.with_writer(|writer| {
                    self.host
                        .record_denial(writer, &denial.event(&result, None));
                });
                round("failed", true, Some(&result));
                return Ok(result);
            }
            let page_index = call
                .arguments
                .get("page_index")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let page_size = call
                .arguments
                .get("page_size")
                .and_then(Value::as_u64)
                .unwrap_or(20);
            if self
                .with_writer(|writer| {
                    let _ = self.host.trace(
                        writer,
                        "tool_call",
                        &json!({"tool_id": "workbench_page", "version": 1, "tier": "read", "input": call.arguments}),
                    );
                })
                .is_none()
            {
                return Err(ModelError::new(ErrorKind::Cancelled, None));
            }
            let session_batch = self.host.latest_session_batch(
                &self.session_id,
                Some(&self.run_id),
                self.workspace_generation,
            );
            let selected_item_ids = self.host.session_selected_item_ids(&self.session_id);
            let resolved = match session_batch {
                Some((batch_id, rev)) => {
                    let page_u32 = u32::try_from(page_index).unwrap_or(u32::MAX);
                    let size_u32 = u32::try_from(page_size).unwrap_or(20);
                    match self
                        .host
                        .service
                        .application_batch_page(&batch_id, rev, page_u32, size_u32, None)
                    {
                        Ok(mut val) => {
                            if let Some(obj) = val.as_object_mut() {
                                obj.insert("scope".into(), json!("agent_session"));
                                obj.insert("selected_item_ids".into(), json!(selected_item_ids));
                                obj.insert("selected_count".into(), json!(selected_item_ids.len()));
                            }
                            Ok(val)
                        }
                        Err(class) => Err(ToolDenial::of_execution(
                            &ExecutionError::Service(class),
                            &call.name,
                            &call.arguments,
                        )),
                    }
                }
                None => Ok(json!({
                    "batch_id": Value::Null,
                    "revision": 0,
                    "items": [],
                    "total_count": 0,
                    "page_index": page_index,
                    "page_size": page_size,
                    "scope": "agent_session",
                    "selected_item_ids": [],
                    "selected_count": 0,
                })),
            };
            return match resolved {
                Ok(raw_val) => {
                    self.reset_failures();
                    let summary = crate::run::safe_value(&host::sanitize(&raw_val))
                        .unwrap_or_else(|_| json!({"batch_id": null, "items": [], "total_count": 0, "scope": "agent_session"}));
                    let observed = now();
                    let fp = format!(
                        "{:x}",
                        Sha256::digest(serde_json::to_vec(&summary).unwrap_or_default())
                    );
                    if self
                        .with_writer(|writer| {
                            let _ = self.host.trace(
                                writer,
                                "tool_result",
                                &json!({
                                    "tool_id": "workbench_page",
                                    "summary": summary,
                                    "sha256": fp,
                                    "observed_at": observed,
                                    "source": "session_workspace",
                                }),
                            );
                        })
                        .is_none()
                    {
                        return Err(ModelError::new(ErrorKind::Cancelled, None));
                    }
                    round("done", true, Some(&summary));
                    Ok(summary)
                }
                Err(denial) => {
                    self.note_failure();
                    let result = denial.result(&call.arguments);
                    let _ = self.with_writer(|writer| {
                        self.host
                            .record_denial(writer, &denial.event(&result, None));
                    });
                    round("failed", true, Some(&result));
                    Ok(result)
                }
            };
        }
        if call.name == "batch_page" {
            if let Some(denial) = ToolDenial::before_read(&call.name, &call.arguments) {
                self.note_failure();
                let result = denial.result(&call.arguments);
                let _ = self.with_writer(|writer| {
                    self.host
                        .record_denial(writer, &denial.event(&result, None));
                });
                round("failed", true, Some(&result));
                return Ok(result);
            }
            let req_batch_id = call
                .arguments
                .get("batch_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let owned = self
                .host
                .session_owned_batches(&self.session_id, Some(&self.run_id));
            if !req_batch_id.is_empty() && !owned.contains(req_batch_id) {
                self.note_failure();
                let mut denial = ToolDenial::of_service(ErrorClass::Permission, &call.name);
                denial.reason = "batch_outside_session";
                denial.detail = Some(
                    "该批次不属于当前对话会话（地图工作台或其他会话的结果不会自动带入当前对话）；如需使用请在本会话重新检索。".to_owned(),
                );
                let result = denial.result(&call.arguments);
                let _ = self.with_writer(|writer| {
                    self.host
                        .record_denial(writer, &denial.event(&result, None));
                });
                round("failed", true, Some(&result));
                return Ok(result);
            }
        }
        let read_args = if is_local_file_tool(&call.name) {
            &local_file_args
        } else {
            &call.arguments
        };
        let outcome = match ToolDenial::before_read(&call.name, read_args) {
            Some(denial) => Err(denial),
            None => {
                let read_context = crate::executor::ReadContext {
                    message_file: self.local.message_file.clone(),
                };
                let prepared = {
                    let mut exec_guard = lock(&self.executor);
                    let Some(exec) = exec_guard.as_mut() else {
                        return Err(ModelError::new(ErrorKind::Cancelled, None));
                    };
                    match exec.preflight_read_call(&call.name, read_args, |kind, payload| {
                        self.with_writer(|writer| self.host.trace(writer, kind, payload))
                            .unwrap_or_else(|| {
                                Err(run::RunError::Io(std::io::Error::new(
                                    std::io::ErrorKind::BrokenPipe,
                                    "run writer already sealed",
                                )))
                            })
                    }) {
                        Ok(tool) => Ok((tool, exec.port_cloned())),
                        Err(error) => Err(error),
                    }
                };
                // Execute blocking built-in read calls WITHOUT holding `self.executor`
                // or the SharedRunWriter mutex so concurrent catalog reads run in
                // parallel and timed-out OS threads cannot stall `drive()` teardown.
                let call_outcome = match prepared {
                    Ok((tool, mut port)) => {
                        match port.read_with_context(&tool.target_command, read_args, &read_context)
                        {
                            Ok(response) => {
                                let mut exec_guard = lock(&self.executor);
                                let Some(exec) = exec_guard.as_mut() else {
                                    return Err(ModelError::new(ErrorKind::Cancelled, None));
                                };
                                exec.finalize_read_call(
                                    &tool,
                                    read_args,
                                    response,
                                    |kind, payload| {
                                        self.with_writer(|writer| {
                                            self.host.trace(writer, kind, payload)
                                        })
                                        .unwrap_or_else(
                                            || {
                                                Err(run::RunError::Io(std::io::Error::new(
                                                    std::io::ErrorKind::BrokenPipe,
                                                    "run writer already sealed",
                                                )))
                                            },
                                        )
                                    },
                                )
                            }
                            Err(class) => Err(ExecutionError::Service(class)),
                        }
                    }
                    Err(error) => Err(error),
                };
                match call_outcome {
                    Ok(outcome) => Ok(outcome),
                    Err(ExecutionError::Stalled) => {
                        let stall_summary = json!({
                            "ok": false,
                            "error": "tool_repeated_result",
                            "message_zh": "同一个查询连续返回相同结果，已触发防循环保护停止重试。",
                        });
                        round("failed", true, Some(&stall_summary));
                        *lock(&self.failure) = Some("tool_repeated_result");
                        return Err(ModelError::new(ErrorKind::Capability, None));
                    }
                    Err(error) => {
                        if self.truncated.load(Ordering::Acquire)
                            || tool_cancel.load(Ordering::Acquire)
                            || self.cancel_flag.load(Ordering::Acquire)
                            || self.force_sealed.load(Ordering::Acquire)
                        {
                            return Err(ModelError::new(ErrorKind::Cancelled, None));
                        }
                        Err(ToolDenial::of_execution(
                            &error,
                            &call.name,
                            &call.arguments,
                        ))
                    }
                }
            }
        };
        match outcome {
            Ok(mut outcome) => {
                if self.truncated.load(Ordering::Acquire)
                    || tool_cancel.load(Ordering::Acquire)
                    || self.cancel_flag.load(Ordering::Acquire)
                    || self.force_sealed.load(Ordering::Acquire)
                {
                    return Err(ModelError::new(ErrorKind::Cancelled, None));
                }
                self.reset_failures();
                let summary = &mut outcome.summary;
                if let Some(key) = read_cache_key {
                    lock(&self.read_call_cache).insert(key, summary.clone());
                }
                self.record_verified_admin_codes(&call.name, summary);
                if call.name == "search_progress" {
                    self.host.record_search_batch(
                        &self.session_id,
                        &self.run_id,
                        (self.run_epoch, &self.truncated, self.workspace_generation),
                        summary,
                        &self.writer,
                        &self.force_sealed,
                    );
                    let observed_req_id = summary
                        .get("request_id")
                        .and_then(Value::as_str)
                        .or_else(|| call.arguments.get("request_id").and_then(Value::as_str))
                        .map(str::to_owned);
                    if let Some(req_id) = observed_req_id {
                        lock(&self.circuit_breaker).observe_search_progress(&req_id, summary);
                    }
                }
                let card_summary = outcome.local_summary.as_ref().unwrap_or(summary);
                round("done", true, Some(card_summary));
                Ok(outcome.summary)
            }
            Err(denial) => {
                self.note_failure();
                let result = denial.result(&call.arguments);
                let _ = self.with_writer(|writer| {
                    self.host
                        .record_denial(writer, &denial.event(&result, None));
                });
                round("failed", true, Some(&result));
                Ok(result)
            }
        }
    }
}

fn is_local_file_tool(tool_id: &str) -> bool {
    matches!(
        tool_id,
        "scan_local_directory"
            | "export_local_table"
            | "write_local_document"
            | "export_spatial_vector"
    )
}

/// The model sees local paths as placeholders. Resolve only the host-owned
/// message-directory reference for local file tools; arbitrary placeholder
/// text remains invalid and is rejected by the normal path sandbox.
fn resolve_local_file_message_dir(tool_id: &str, args: &mut Value, message_dir: Option<&str>) {
    if !is_local_file_tool(tool_id) {
        return;
    }
    let Some(message_dir) = message_dir.map(str::trim).filter(|dir| !dir.is_empty()) else {
        return;
    };
    let Some(object) = args.as_object_mut() else {
        return;
    };
    for field in ["directory", "output_dir"] {
        let is_reference = object
            .get(field)
            .and_then(Value::as_str)
            .is_some_and(|value| {
                matches!(
                    value.trim(),
                    "[local-reference:message_dir]" | "[local-reference]" | "[local]"
                )
            });
        if is_reference {
            object.insert(field.to_owned(), Value::String(message_dir.to_owned()));
        }
    }
}

fn user_intent_slice(msg: &Message) -> String {
    let raw = if msg.role == "user_multimodal" {
        serde_json::from_str::<Value>(&msg.content)
            .ok()
            .and_then(|v| v.get("text").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_default()
    } else {
        msg.content.clone()
    };
    raw.split("\n\n[context] ").next().unwrap_or("").to_owned()
}

fn validate_turn_messages_safe(messages: &[Message]) -> Result<(), run::RunError> {
    for msg in messages {
        match msg.role.as_str() {
            "user" | "assistant" => {
                let val = Value::String(msg.content.clone());
                if run::safe_value(&val)? != val {
                    return Err(run::RunError::Unsafe);
                }
            }
            "assistant_tool_calls" | "tool" => {
                let val: Value =
                    serde_json::from_str(&msg.content).map_err(|_| run::RunError::Unsafe)?;
                if run::safe_value(&val)? != val {
                    return Err(run::RunError::Unsafe);
                }
            }
            _ => return Err(run::RunError::Unsafe),
        }
    }
    Ok(())
}

fn downgrade_user_multimodal(msg: Message) -> Message {
    if msg.role != "user_multimodal" {
        return msg;
    }
    let (text, img_count) = serde_json::from_str::<Value>(&msg.content)
        .ok()
        .map(|v| {
            let text = v
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let n = v
                .get("images")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            (text, n)
        })
        .unwrap_or_else(|| (msg.content, 0));
    let trimmed = text.trim();
    let content = if img_count > 0 {
        if trimmed.is_empty() {
            format!("[附带 {img_count} 张图片，历史轮次仅保留文字]")
        } else {
            format!("{text}\n[附带 {img_count} 张图片，历史轮次仅保留文字]")
        }
    } else if trimmed.is_empty() {
        "[附带图片或文件]".to_owned()
    } else {
        text
    };
    Message {
        role: "user".into(),
        content,
    }
}

fn sanitize_incomplete_tool_tail(msgs: &mut Vec<Message>) {
    loop {
        let tail_tool_start = msgs
            .iter()
            .rposition(|m| m.role != "tool")
            .map_or(0, |idx| idx + 1);
        if tail_tool_start < msgs.len() {
            if tail_tool_start == 0 {
                msgs.clear();
                break;
            }
            let prev = &msgs[tail_tool_start - 1];
            if prev.role != "assistant_tool_calls" {
                msgs.truncate(tail_tool_start);
                continue;
            }
            let expected_ids: Vec<String> = serde_json::from_str::<Value>(&prev.content)
                .ok()
                .and_then(|v| v.get("tool_calls").and_then(Value::as_array).cloned())
                .unwrap_or_default()
                .iter()
                .filter_map(|c| c.get("id").and_then(Value::as_str).map(str::to_owned))
                .collect();
            let mut got_ids = std::collections::HashSet::new();
            for tool_msg in &msgs[tail_tool_start..] {
                if let Ok(v) = serde_json::from_str::<Value>(&tool_msg.content) {
                    if let Some(id) = v.get("id").and_then(Value::as_str) {
                        got_ids.insert(id.to_owned());
                    }
                }
            }
            let complete =
                !expected_ids.is_empty() && expected_ids.iter().all(|id| got_ids.contains(id));
            if !complete {
                msgs.truncate(tail_tool_start - 1);
                continue;
            }
            break;
        } else if msgs
            .last()
            .is_some_and(|m| m.role == "assistant_tool_calls")
        {
            msgs.pop();
        } else {
            break;
        }
    }
}

/// Whether a tool result is a structured scene-page result (`batch_page` /
/// `workbench_page`): an object carrying a `batch_id` and an `items` array.
/// These carry the exact scene list the model must read, so history compaction
/// must never collapse them to a tiny raw prefix (which showed only 2-3 scenes).
fn is_structured_scene_page_result(result: &Value) -> bool {
    result.as_object().is_some_and(|obj| {
        obj.get("items").is_some_and(Value::is_array)
            && obj.get("batch_id").and_then(Value::as_str).is_some()
    })
}

/// JSON-aware compaction of a structured scene-page tool message that is too
/// large for the retained turn budget. Keeps valid JSON and explicit counts
/// (`truncated`, `returned_count`, `omitted_count`, `page_item_count`), the
/// `batch_id`, and a note that older history rows were compacted with how to
/// re-page or export. Returns `false` for anything that is not a scene-page
/// result so the caller can use its generic path.
fn compact_scene_page_tool_message(payload: &mut Value, budget: usize) -> bool {
    let Some(result_obj) = payload.get("result").and_then(Value::as_object).cloned() else {
        return false;
    };
    if !is_structured_scene_page_result(&Value::Object(result_obj.clone())) {
        return false;
    }
    // Already fits the per-message allowance: keep every scene.
    if serde_json::to_vec(&*payload).is_ok_and(|bytes| bytes.len() <= budget) {
        return true;
    }
    let items = result_obj
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let page_item_count = result_obj
        .get("page_item_count")
        .and_then(Value::as_u64)
        .map(|value| value as usize)
        .unwrap_or(items.len())
        .max(items.len());
    let outer_template = payload.clone();
    let build = |kept: &[Value]| -> Value {
        let mut obj = result_obj.clone();
        // Task row states are advisory and bulky; drop them when compacting.
        obj.remove("rows");
        let returned = kept.len();
        let omitted = page_item_count - returned;
        obj.insert("items".to_owned(), Value::Array(kept.to_vec()));
        obj.insert("returned_count".to_owned(), Value::from(returned));
        obj.insert("page_item_count".to_owned(), Value::from(page_item_count));
        obj.insert("omitted_count".to_owned(), Value::from(omitted));
        obj.insert("truncated".to_owned(), Value::Bool(true));
        obj.insert("history_compacted".to_owned(), Value::Bool(true));
        // Regenerate `hint` from the final post-compaction counts so an
        // already-truncated adapter result never keeps a stale "returned 20 /
        // omitted 80" hint while reporting different counts.
        obj.insert(
            "hint".to_owned(),
            Value::String(format!(
                "历史轮次超出上下文预算，已按有效 JSON 边界压缩该批次结果：本次返回 {returned} 条，省略 {omitted} 条（page_item_count={page_item_count}）。\
                 如需完整清单，请按 page_size 分页重新读取该 batch_page，或直接用 batch_id 触发导出。"
            )),
        );
        obj.insert(
            "history_compaction_note".to_owned(),
            Value::String(
                "较早的历史轮次超出上下文预算，已保留有效 JSON 并压缩该批次结果：仅保留前若干景，其余省略；\
                 请以 returned_count/omitted_count 为准。如需完整清单，请按 page_size 分页重新读取该 batch_page，\
                 或直接用 batch_id 触发导出。"
                    .to_owned(),
            ),
        );
        let mut outer = outer_template.clone();
        if let Some(outer_obj) = outer.as_object_mut() {
            outer_obj.insert("result".to_owned(), Value::Object(obj));
        }
        outer
    };
    // Largest prefix of scenes that fits the per-message budget. Always keeps
    // the structured envelope (counts + note) even at zero scenes.
    let mut best = build(&[]);
    let mut low = 0usize;
    let mut high = items.len();
    while low <= high {
        let mid = low + (high - low) / 2;
        let candidate = build(&items[..mid]);
        if serde_json::to_vec(&candidate).is_ok_and(|bytes| bytes.len() <= budget) {
            best = candidate;
            low = mid + 1;
        } else if mid == 0 {
            break;
        } else {
            high = mid - 1;
        }
    }
    *payload = best;
    true
}

fn clip_oversized_single_turn(msgs: &mut Vec<Message>, max_chars: usize) {
    let char_len =
        |slice: &[Message]| -> usize { slice.iter().map(|m| m.content.chars().count()).sum() };
    if char_len(msgs) <= max_chars {
        return;
    }
    // Give structured scene-page results most of the turn budget instead of
    // collapsing them into a raw ~1200-char prefix (the original 2-3 scene bug).
    let tool_budget = (max_chars.saturating_mul(3) / 4)
        .max(4_000)
        .min(max_chars.max(512));
    for msg in msgs.iter_mut() {
        if msg.role != "tool" || msg.content.chars().count() <= 2_000 {
            continue;
        }
        if let Ok(mut payload) = serde_json::from_str::<Value>(&msg.content) {
            if compact_scene_page_tool_message(&mut payload, tool_budget) {
                crate::geo_compute::enforce_truncation_receipt_parity(&mut payload, true);
                msg.content = payload.to_string();
            } else {
                let snippet = clip_summary_text(&payload["result"].to_string(), 1_200);
                payload["result"] = json!({"truncated_for_budget": true, "summary": snippet});
                crate::geo_compute::enforce_truncation_receipt_parity(&mut payload, true);
                msg.content = payload.to_string();
            }
        }
    }
    while char_len(msgs) > max_chars {
        // Prefer dropping blocks that carry no structured scene-page result, so
        // a recent batch_page listing survives as long as possible instead of
        // being the first thing discarded.
        let mut chosen: Option<(usize, usize)> = None;
        let mut fallback: Option<(usize, usize)> = None;
        let mut search_from = 0usize;
        while let Some(relative) = msgs[search_from..]
            .iter()
            .position(|m| m.role == "assistant_tool_calls")
        {
            let pos = search_from + relative;
            let mut end = pos + 1;
            while end < msgs.len() && msgs[end].role == "tool" {
                end += 1;
            }
            while end < msgs.len()
                && msgs[end].role == "user"
                && msgs[end]
                    .content
                    .starts_with(insar_agent_model::agent::HOST_VISION_PREFIX)
            {
                end += 1;
            }
            if fallback.is_none() {
                fallback = Some((pos, end));
            }
            let keeps_scene_page = msgs[pos + 1..end].iter().any(|m| {
                m.role == "tool"
                    && serde_json::from_str::<Value>(&m.content)
                        .ok()
                        .and_then(|v| v.get("result").cloned())
                        .is_some_and(|result| is_structured_scene_page_result(&result))
            });
            if !keeps_scene_page {
                chosen = Some((pos, end));
                break;
            }
            search_from = pos + 1;
        }
        let Some((pos, end)) = chosen.or(fallback) else {
            break;
        };
        msgs.drain(pos..end);
    }
    while char_len(msgs) > max_chars && msgs.len() > 2 {
        msgs.remove(1);
    }
    if char_len(msgs) > max_chars {
        let divisor = msgs.len().max(1);
        let piece_budget = (max_chars / divisor).max(512);
        for msg in msgs.iter_mut() {
            msg.content = clip_summary_text(&msg.content, piece_budget);
        }
    }
}

fn collect_toolsets_from_messages_into(messages: &[Message], found: &mut BTreeSet<String>) {
    for msg in messages {
        if matches!(msg.role.as_str(), "user" | "user_multimodal") {
            let intent = user_intent_slice(msg);
            if intent.starts_with(insar_agent_model::agent::HOST_VISION_PREFIX) {
                continue;
            }
            found.extend(detect_toolsets_from_text(&intent));
        } else if msg.role == "assistant_tool_calls" {
            if let Ok(payload) = serde_json::from_str::<Value>(&msg.content) {
                if let Some(calls) = payload.get("tool_calls").and_then(Value::as_array) {
                    for call in calls {
                        let name = call.get("name").and_then(Value::as_str).unwrap_or("");
                        if let Some(group) = tool_required_toolset(name) {
                            found.insert(group.to_owned());
                        } else if name == "toolset_activate" {
                            let args = &call["arguments"];
                            if let Some(arr) = args.get("toolsets").and_then(Value::as_array) {
                                for item in arr {
                                    if let Some(s) = item.as_str().map(str::trim) {
                                        if matches!(
                                            s,
                                            "gee"
                                                | "nisar"
                                                | "local_gis"
                                                | "mcp"
                                                | "hyp3"
                                                | "remote_compute"
                                                | "egms"
                                        ) {
                                            found.insert(s.to_owned());
                                        }
                                    }
                                }
                            } else if let Some(single) = args
                                .get("toolset")
                                .or_else(|| args.get("category"))
                                .and_then(Value::as_str)
                                .map(str::trim)
                            {
                                if matches!(
                                    single,
                                    "gee"
                                        | "nisar"
                                        | "local_gis"
                                        | "mcp"
                                        | "hyp3"
                                        | "remote_compute"
                                        | "egms"
                                ) {
                                    found.insert(single.to_owned());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn collect_toolsets_from_messages(messages: &[Message]) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    collect_toolsets_from_messages_into(messages, &mut found);
    found
}

impl<S, M> AgentHost<S, M>
where
    S: UnifiedApplication + StoreAccess + Clone + Sync + 'static,
    M: ModelSource + 'static,
{
    /// `root` is the application data directory; sessions live under
    /// `agent/sessions`, run records under `agent/runs` (W3a layout).
    pub fn open(root: PathBuf, service: S, models: M) -> Result<Arc<Self>, HostError> {
        fs::create_dir_all(root.join("agent").join("sessions"))?;
        // A run left `running` by a previous process cannot resume: seal it
        // and reconcile any open stream events in its session log.
        service.with_store(|store| run::mark_interrupted(&root, store, &now_run()))??;
        let hydrated_active_ws = fs::read_to_string(root.join("active_workspace_id"))
            .ok()
            .map(|raw| raw.trim().to_owned())
            .filter(|id| !id.is_empty())
            .filter(|id| {
                service
                    .with_store(|store| {
                        store
                            .get_workspace(id)
                            .ok()
                            .flatten()
                            .is_some_and(|w| !w.archived)
                    })
                    .unwrap_or(false)
            });
        let host = Arc::new(Self {
            root,
            service,
            models,
            files: Mutex::new(HashMap::new()),
            live: Mutex::new(HashMap::new()),
            lifecycle: Mutex::new(()),
            counter: AtomicU64::new(0),
            agent_tasks: Mutex::new(None),
            activity: Mutex::new(None),
            max_steps: AtomicUsize::new(8),
            notifier: Mutex::new(None),
            exported_files: Mutex::new(Vec::new()),
            trace_faults: Mutex::new(Vec::new()),
            workspace_publication: Mutex::new(()),
            tool_exec_timeout_ms: AtomicU64::new(DEFAULT_TOOL_EXEC_TIMEOUT_MS),
            history_parse_cache: Mutex::new(HashMap::new()),
            active_workspace_id: Mutex::new(hydrated_active_ws),
            envelope_epoch: AtomicU64::new(0),
            compaction_guards: Mutex::new(HashMap::new()),
            warm_sessions: Mutex::new(std::collections::HashSet::new()),
        });
        Ok(host)
    }

    pub(crate) fn invalidate_history_parse_cache(&self, session_id: &str) {
        lock(&self.history_parse_cache).remove(session_id);
    }

    fn session_file_cursor(&self, session_id: &str) -> (u64, u64) {
        let files = lock(&self.files);
        files
            .get(session_id)
            .map(|state| (state.last_seq, state.truncate_epoch))
            .unwrap_or((0, 0))
    }

    fn collect_toolsets_from_messages_cached(
        &self,
        session_id: &str,
        messages: &[Message],
    ) -> BTreeSet<String> {
        let (last_seq, truncate_epoch) = self.session_file_cursor(session_id);
        let mut caches = lock(&self.history_parse_cache);
        let entry = caches.entry(session_id.to_owned()).or_default();
        entry
            .collect_toolsets_incremental(last_seq, truncate_epoch, messages)
            .0
    }

    fn extract_completed_tool_steps_cached(
        &self,
        session_id: &str,
        run_id: &str,
        messages: &[Message],
    ) -> Vec<CompletedToolStep> {
        let (last_seq, truncate_epoch) = self.session_file_cursor(session_id);
        let mut caches = lock(&self.history_parse_cache);
        let entry = caches.entry(session_id.to_owned()).or_default();
        entry
            .extract_completed_steps_incremental(run_id, last_seq, truncate_epoch, messages)
            .0
    }

    pub fn set_tool_exec_timeout(&self, timeout: Duration) {
        let ms = u64::try_from(timeout.as_millis())
            .unwrap_or(u64::MAX)
            .max(1);
        self.tool_exec_timeout_ms.store(ms, Ordering::Relaxed);
    }

    pub fn service(&self) -> &S {
        &self.service
    }

    pub(crate) fn note_exported_file(&self, path: &str) {
        let Ok(path) = std::fs::canonicalize(path) else {
            return;
        };
        let mut files = lock(&self.exported_files);
        if !files.contains(&path) {
            files.push(path);
        }
        const MAX_EXPORTED_FILES: usize = 512;
        if files.len() > MAX_EXPORTED_FILES {
            files.remove(0);
        }
    }

    /// `path` must already be canonical; only exact successful export targets
    /// are admitted, never their parent directories or arbitrary aliases.
    pub fn is_exported_file(&self, path: &Path) -> bool {
        self.exported_files()
            .iter()
            .any(|candidate| candidate == path)
    }

    pub fn exported_files(&self) -> Vec<PathBuf> {
        lock(&self.exported_files).clone()
    }

    pub fn max_steps(&self) -> usize {
        self.max_steps.load(Ordering::Relaxed)
    }

    pub fn set_max_steps(&self, steps: usize) {
        self.max_steps.store(steps.clamp(1, 32), Ordering::Relaxed);
    }

    pub fn set_notifier(&self, notifier: AgentHostNotifier) {
        *lock(&self.notifier) = Some(notifier);
    }

    pub fn clear_notifier(&self) {
        *lock(&self.notifier) = None;
    }

    fn notify(&self, event: AgentHostNotification) {
        let cb = lock(&self.notifier).clone();
        if let Some(cb) = cb {
            cb(event);
        }
    }

    /// Makes the next run-record write of `kind` fail, as a full or failing
    /// disk would. Test support only.
    #[doc(hidden)]
    pub fn inject_trace_fault(&self, kind: &'static str) {
        lock(&self.trace_faults).push(kind);
    }
    fn trace(
        &self,
        writer: &mut RunWriter,
        kind: &'static str,
        payload: &Value,
    ) -> Result<(), run::RunError> {
        {
            let mut faults = lock(&self.trace_faults);
            if let Some(index) = faults.iter().position(|fault| *fault == kind) {
                faults.remove(index);
                return Err(run::RunError::Io(std::io::Error::other(
                    "injected run-record fault",
                )));
            }
        }
        writer.append(kind, payload).map(|_| ())
    }

    /// A `tool_denied` run event; a payload the run record refuses still
    /// leaves the reason and code.
    fn record_denial(&self, writer: &mut RunWriter, event: &Value) {
        if self.trace(writer, "tool_denied", event).is_err() {
            let _ = self.trace(
                writer,
                "tool_denied",
                &json!({"reason": event["reason"], "code": event["code"]}),
            );
        }
    }

    /// A `guardrail_rejection` run event: a declared negative capability
    /// boundary refused a direct call or a plan step. A payload the run record
    /// refuses still leaves the code and the redirect target.
    fn record_guardrail_rejection(
        &self,
        writer: &mut RunWriter,
        event: &Value,
        step: Option<(&str, usize)>,
    ) {
        let mut payload = event.clone();
        if let Some((plan_id, index)) = step {
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("plan_id".into(), json!(plan_id));
                obj.insert("step".into(), json!(index));
            }
        }
        if self.trace(writer, "guardrail_rejection", &payload).is_err() {
            let _ = self.trace(
                writer,
                "guardrail_rejection",
                &json!({
                    "reason": event["reason"],
                    "code": event["code"],
                    "tool_id": event["tool_id"],
                    "suggested_tool_id": event["suggested_tool_id"],
                }),
            );
        }
    }

    fn new_id(&self, prefix: &str) -> String {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        format!(
            "{prefix}-{millis:x}-{}",
            self.counter.fetch_add(1, Ordering::Relaxed)
        )
    }
    fn sessions_dir(&self) -> PathBuf {
        self.root.join("agent").join("sessions")
    }
    fn session_dir(&self, session_id: &str) -> Result<PathBuf, HostError> {
        if !valid_id(session_id) {
            return Err(HostError::Invalid);
        }
        let dir = self.sessions_dir().join(session_id);
        if !dir.join("session.json").is_file()
            || self
                .sessions_dir()
                .join(format!("{session_id}.deleted"))
                .exists()
        {
            return Err(HostError::NotFound);
        }
        Ok(dir)
    }
    /// Checked inside the Store critical section that writes a plan or a run
    /// row: deletion writes its marker inside its own critical section, so
    /// either the write lands first (and is deleted) or it sees the marker.
    fn session_gone(&self, session_id: &str) -> bool {
        self.session_dir(session_id).is_err()
    }
    fn load_session(&self, session_id: &str) -> Result<SessionSummary, HostError> {
        let dir = self.session_dir(session_id)?;
        Ok(serde_json::from_slice(&fs::read(
            dir.join("session.json"),
        )?)?)
    }
    fn save_session(&self, summary: &SessionSummary) -> Result<(), HostError> {
        let dir = self.sessions_dir().join(&summary.session_id);
        let tmp = dir.join("session.json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(summary)?)?;
        fs::rename(tmp, dir.join("session.json"))?;
        Ok(())
    }

    /// Sessions that are not archived and not ephemeral, pinned first (most
    /// recently pinned first), then by last activity.
    pub fn sessions_list(&self) -> Result<Vec<SessionSummary>, HostError> {
        self.sessions_list_with(false)
    }

    fn populate_last_run_statuses(&self, sessions: &mut [SessionSummary]) -> Result<(), HostError> {
        let mut live_by_session: HashMap<String, &'static str> = HashMap::new();
        {
            let live = lock(&self.live);
            for entry in live.values() {
                let status = if entry.parked.is_some() {
                    "awaiting_approval"
                } else {
                    "running"
                };
                live_by_session
                    .entry(entry.session_id.clone())
                    .and_modify(|existing| {
                        if status == "awaiting_approval" {
                            *existing = status;
                        }
                    })
                    .or_insert(status);
            }
        }

        let mut missing_indices: Vec<usize> = Vec::new();
        for (idx, summary) in sessions.iter_mut().enumerate() {
            if let Some(status) = live_by_session.get(&summary.session_id) {
                summary.last_run_status = Some((*status).to_owned());
            } else if summary.run_ids.is_empty() {
                summary.last_run_status = None;
            } else {
                missing_indices.push(idx);
            }
        }

        if missing_indices.is_empty() {
            return Ok(());
        }

        self.service.with_store(|store| -> Result<(), HostError> {
            for idx in missing_indices {
                let summary = &mut sessions[idx];
                summary.last_run_status = None;
                for run_id in summary.run_ids.iter().rev() {
                    if let Some(row) = store.agent_run(run_id)? {
                        let mapped = match row.status.as_str() {
                            "running" => "running",
                            "awaiting_approval" => "awaiting_approval",
                            "completed" => "completed",
                            "failed" => "failed",
                            "cancelled" | "interrupted" => "cancelled",
                            _ => continue,
                        };
                        summary.last_run_status = Some(mapped.to_owned());
                        break;
                    }
                }
            }
            Ok(())
        })??;
        Ok(())
    }

    pub fn sessions_list_with(
        &self,
        include_archived: bool,
    ) -> Result<Vec<SessionSummary>, HostError> {
        self.sessions_list_with_ephemeral(include_archived, false)
    }

    /// `include_ephemeral` exists for internal diagnostics only: the normal
    /// desktop list keeps scratch sessions out so a side action never looks
    /// like user history.
    pub fn sessions_list_with_ephemeral(
        &self,
        include_archived: bool,
        include_ephemeral: bool,
    ) -> Result<Vec<SessionSummary>, HostError> {
        let mut sessions = {
            let _files = lock(&self.files);
            let mut sessions = Vec::new();
            for entry in fs::read_dir(self.sessions_dir())? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if entry.file_type()?.is_dir() && valid_id(&name) {
                    if let Ok(summary) = self.load_session(&name) {
                        if (include_archived || summary.archived_at.is_none())
                            && (include_ephemeral || !summary.ephemeral)
                        {
                            sessions.push(summary);
                        }
                    }
                }
            }
            sessions
        };
        self.populate_last_run_statuses(&mut sessions)?;
        sessions.sort_by(|a, b| {
            b.pinned_at
                .is_some()
                .cmp(&a.pinned_at.is_some())
                .then_with(|| b.pinned_at.cmp(&a.pinned_at))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        Ok(sessions)
    }

    pub fn session_create(&self, title: Option<String>) -> Result<SessionSummary, HostError> {
        self.session_create_in(title, None)
    }

    /// Validates that `workspace_id` refers to either a legacy v1 workspace
    /// (`agent/workspaces.json`) or a non-archived SQLite v47 Workspace V2 record.
    fn validate_session_workspace(&self, workspace_id: &str) -> Result<(), HostError> {
        let trimmed = workspace_id.trim();
        if trimmed.is_empty() || trimmed != workspace_id {
            return Err(HostError::Invalid);
        }
        if self.workspace(workspace_id).is_ok() {
            return Ok(());
        }
        let exists_v2 = self
            .service
            .with_store(|store| {
                store
                    .get_workspace(workspace_id)
                    .ok()
                    .flatten()
                    .is_some_and(|w| !w.archived)
            })
            .unwrap_or(false);
        if exists_v2 {
            Ok(())
        } else {
            Err(HostError::NotFound)
        }
    }

    /// Creates a session, filed under `workspace_id` when one is given.
    pub fn session_create_in(
        &self,
        title: Option<String>,
        workspace_id: Option<String>,
    ) -> Result<SessionSummary, HostError> {
        self.session_create_with(title, workspace_id, false)
    }

    /// Creates a session, optionally as ephemeral scratch work. An ephemeral
    /// session is otherwise a normal session: it keeps its own events and runs
    /// and can be promoted in place later.
    pub fn session_create_with(
        &self,
        title: Option<String>,
        workspace_id: Option<String>,
        ephemeral: bool,
    ) -> Result<SessionSummary, HostError> {
        let title = title
            .as_deref()
            .and_then(session_title)
            .unwrap_or_else(|| "新会话".to_owned());
        if let Some(id) = workspace_id.as_deref() {
            self.validate_session_workspace(id)?;
        }
        let _files = lock(&self.files);
        let session_id = self.new_id("session");
        let dir = self.sessions_dir().join(&session_id);
        fs::create_dir(&dir)?;
        fs::File::create(dir.join("events.jsonl"))?;
        let at = now();
        let summary = SessionSummary {
            session_id,
            title,
            created_at: at.clone(),
            updated_at: at,
            run_ids: vec![],
            permission_mode: None,
            pinned_at: None,
            archived_at: None,
            workspace_id,
            remembered_output_dir: None,
            ephemeral,
            promoted_at: None,
            last_run_status: None,
            pinned_constraints: Vec::new(),
        };
        self.save_session(&summary)?;
        Ok(summary)
    }

    /// Promotes an ephemeral session in place: `ephemeral` becomes false and
    /// `promoted_at`/`updated_at` are written under one file-lock critical
    /// section. The `session_id`, its events and its `run_ids` are untouched.
    /// A session whose title is empty is titled from its first user message.
    pub fn session_promote(&self, session_id: &str) -> Result<SessionSummary, HostError> {
        if !valid_id(session_id) {
            return Err(HostError::Invalid);
        }
        // The lifecycle lock keeps a concurrent GC decision from deleting the
        // session between this save and its own re-read.
        let _lifecycle = lock(&self.lifecycle);
        let mut summary = {
            let _files = lock(&self.files);
            let mut summary = self.load_session(session_id)?;
            if summary.ephemeral {
                summary.ephemeral = false;
                summary.promoted_at = Some(now());
            }
            if summary.title.trim().is_empty() {
                if let Some(title) = self.first_user_message_title(session_id) {
                    summary.title = title;
                }
            }
            summary.updated_at = now();
            summary.last_run_status = None;
            self.save_session(&summary)?;
            summary
        };
        self.populate_last_run_statuses(std::slice::from_mut(&mut summary))?;
        Ok(summary)
    }

    /// The title a summary without one is filled with: the first user message
    /// of its transcript, redacted and capped like any other title.
    fn first_user_message_title(&self, session_id: &str) -> Option<String> {
        let dir = self.sessions_dir().join(session_id);
        let file = fs::File::open(dir.join("events.jsonl")).ok()?;
        let text = BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .filter_map(|line| serde_json::from_str::<StreamEvent>(&line).ok())
            .find(|event| event.kind == "message" && event.payload["role"] == "user")
            .and_then(|event| event.payload["text"].as_str().map(str::to_owned))?;
        session_title(&text)
    }

    /// Loads, changes and saves one session summary under the file lock.
    fn update_session(
        &self,
        session_id: &str,
        change: impl FnOnce(&mut SessionSummary),
    ) -> Result<SessionSummary, HostError> {
        let mut summary = {
            let _files = lock(&self.files);
            let mut summary = self.load_session(session_id)?;
            change(&mut summary);
            summary.last_run_status = None;
            self.save_session(&summary)?;
            summary
        };
        self.populate_last_run_statuses(std::slice::from_mut(&mut summary))?;
        Ok(summary)
    }

    pub fn session_rename(
        &self,
        session_id: &str,
        title: &str,
    ) -> Result<SessionSummary, HostError> {
        let title = session_title(title).ok_or(HostError::Invalid)?;
        self.update_session(session_id, |summary| summary.title = title)
    }

    pub fn session_set_pinned(
        &self,
        session_id: &str,
        pinned: bool,
    ) -> Result<SessionSummary, HostError> {
        self.update_session(session_id, |summary| {
            summary.pinned_at = pinned.then(now);
        })
    }

    pub fn session_set_archived(
        &self,
        session_id: &str,
        archived: bool,
    ) -> Result<SessionSummary, HostError> {
        self.update_session(session_id, |summary| {
            summary.archived_at = archived.then(now);
        })
    }

    /// Files the session under a workspace, or back to "unfiled" with `None`.
    pub fn session_move(
        &self,
        session_id: &str,
        workspace_id: Option<&str>,
    ) -> Result<SessionSummary, HostError> {
        if let Some(id) = workspace_id {
            self.validate_session_workspace(id)?;
        }
        self.update_session(session_id, |summary| {
            summary.workspace_id = workspace_id.map(str::to_owned);
        })
    }

    /// The session as a file for the user to save: its summary and events
    /// (JSON), or the conversation as text (Markdown). Nothing is written here.
    pub fn session_export(
        &self,
        session_id: &str,
        format: SessionExportFormat,
    ) -> Result<SessionExport, HostError> {
        let summary = self.load_session(session_id)?;
        let dir = self.session_dir(session_id)?;
        let events: Vec<StreamEvent> = {
            let _files = lock(&self.files);
            BufReader::new(fs::File::open(dir.join("events.jsonl"))?)
                .lines()
                .map_while(Result::ok)
                .filter_map(|line| serde_json::from_str(&line).ok())
                .collect()
        };
        let stem = export_file_stem(&summary.title);
        Ok(match format {
            SessionExportFormat::Json => SessionExport {
                file_name: format!("{stem}.json"),
                content: serde_json::to_string_pretty(&json!({
                    "session": summary,
                    "events": events,
                }))?,
            },
            SessionExportFormat::Markdown => SessionExport {
                file_name: format!("{stem}.md"),
                content: session_markdown(&summary, &events),
            },
        })
    }

    /// Writes the export into a folder the user just chose, never over an
    /// existing file ("name (2).md" and so on); returns the file's path.
    pub fn session_export_to(
        &self,
        session_id: &str,
        format: SessionExportFormat,
        directory: &str,
    ) -> Result<String, HostError> {
        let directory = Path::new(directory);
        if !directory.is_absolute() || !directory.is_dir() {
            return Err(HostError::Invalid);
        }
        let export = self.session_export(session_id, format)?;
        let (stem, extension) = export
            .file_name
            .rsplit_once('.')
            .unwrap_or((export.file_name.as_str(), ""));
        for attempt in 1..=999 {
            let name = if attempt == 1 {
                export.file_name.clone()
            } else {
                format!("{stem} ({attempt}).{extension}")
            };
            let path = directory.join(name);
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    file.write_all(export.content.as_bytes())?;
                    return Ok(path.to_string_lossy().into_owned());
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        }
        Err(HostError::Invalid)
    }

    fn workspaces_path(&self) -> PathBuf {
        self.root.join("agent").join("workspaces.json")
    }

    fn load_workspaces(&self) -> Result<Vec<Workspace>, HostError> {
        match fs::read(self.workspaces_path()) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(error) => Err(error.into()),
        }
    }

    fn save_workspaces(&self, workspaces: &[Workspace]) -> Result<(), HostError> {
        let path = self.workspaces_path();
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(workspaces)?)?;
        fs::rename(tmp, path)?;
        Ok(())
    }

    fn workspace(&self, workspace_id: &str) -> Result<Workspace, HostError> {
        self.load_workspaces()?
            .into_iter()
            .find(|workspace| workspace.workspace_id == workspace_id)
            .ok_or(HostError::NotFound)
    }

    /// Workspaces in the order they were created.
    pub fn workspaces_list(&self) -> Result<Vec<Workspace>, HostError> {
        let _files = lock(&self.files);
        self.load_workspaces()
    }

    pub fn workspace_create(
        &self,
        name: &str,
        folder: Option<String>,
    ) -> Result<Workspace, HostError> {
        let name = workspace_name(name).ok_or(HostError::Invalid)?;
        let folder = workspace_folder(folder)?;
        let _files = lock(&self.files);
        let mut workspaces = self.load_workspaces()?;
        let workspace = Workspace {
            workspace_id: self.new_id("workspace"),
            name,
            folder,
            created_at: now(),
        };
        workspaces.push(workspace.clone());
        self.save_workspaces(&workspaces)?;
        Ok(workspace)
    }

    /// Renames a workspace and, when `folder` is given, rebinds its folder
    /// (`Some(None)` clears it).
    pub fn workspace_update(
        &self,
        workspace_id: &str,
        name: Option<&str>,
        folder: Option<Option<String>>,
    ) -> Result<Workspace, HostError> {
        let name = name
            .map(|name| workspace_name(name).ok_or(HostError::Invalid))
            .transpose()?;
        let folder = folder.map(workspace_folder).transpose()?;
        let _files = lock(&self.files);
        let mut workspaces = self.load_workspaces()?;
        let workspace = workspaces
            .iter_mut()
            .find(|workspace| workspace.workspace_id == workspace_id)
            .ok_or(HostError::NotFound)?;
        if let Some(name) = name {
            workspace.name = name;
        }
        if let Some(folder) = folder {
            workspace.folder = folder;
        }
        let updated = workspace.clone();
        self.save_workspaces(&workspaces)?;
        Ok(updated)
    }

    /// Deletes the workspace only; its sessions go back to "unfiled" and
    /// nothing in its folder is touched.
    pub fn workspace_delete(&self, workspace_id: &str) -> Result<(), HostError> {
        let _files = lock(&self.files);
        let mut workspaces = self.load_workspaces()?;
        let before = workspaces.len();
        workspaces.retain(|workspace| workspace.workspace_id != workspace_id);
        if workspaces.len() == before {
            return Err(HostError::NotFound);
        }
        for entry in fs::read_dir(self.sessions_dir())? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            if !valid_id(&name) {
                continue;
            }
            if let Ok(mut summary) = self.load_session(&name) {
                if summary.workspace_id.as_deref() == Some(workspace_id) {
                    summary.workspace_id = None;
                    self.save_session(&summary)?;
                }
            }
        }
        self.save_workspaces(&workspaces)
    }

    /// Sessions persist until the user deletes them. Deletion removes the
    /// conversation and its run records (not tasks or downloaded files) and
    /// leaves a marker that holds only the id and deletion time. A deletion
    /// that failed half way (marker written, directory left) can be retried.
    pub fn session_delete(&self, session_id: &str) -> Result<(), HostError> {
        let _lifecycle = lock(&self.lifecycle);
        self.session_delete_locked(session_id)
    }

    /// Deletion body; the caller holds the lifecycle lock so a concurrent
    /// promote or GC decision cannot interleave with the marker write.
    fn session_delete_locked(&self, session_id: &str) -> Result<(), HostError> {
        if !valid_id(session_id) {
            return Err(HostError::Invalid);
        }
        let dir = self.sessions_dir().join(session_id);
        if !dir.join("session.json").is_file() {
            return Err(HostError::NotFound);
        }
        // Parked runs are sealed here; a running worker seals itself on cancel.
        let (parked, wait_targets): (Vec<Parked<S>>, Vec<WorkerWaitHandle>) = {
            let mut live = lock(&self.live);
            let ids: Vec<String> = live
                .iter()
                .filter(|(_, run)| run.session_id == session_id)
                .map(|(id, _)| id.clone())
                .collect();
            let mut parked_list = Vec::new();
            let mut waits = Vec::new();
            for id in ids {
                if let Some(run) = live.remove(&id) {
                    run.truncated.store(true, Ordering::Release);
                    run.turn_guard.trigger_hard_cancel();
                    run.steer_queue.clear_on_abort();
                    run.cancel.cancel();
                    if let Some(p) = run.parked {
                        parked_list.push(p);
                    } else {
                        waits.push(run.worker_done);
                    }
                }
            }
            (parked_list, waits)
        };
        if !wait_targets.is_empty() {
            let deadline = std::time::Instant::now() + Duration::from_millis(800);
            for target in wait_targets {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let (count, cvar) = &*target;
                let active = lock(count);
                if *active > 0 {
                    let _ = cvar.wait_timeout_while(
                        active,
                        remaining.min(Duration::from_millis(500)),
                        |c| *c > 0,
                    );
                }
            }
        }
        for run in parked {
            let _ = self.seal_untruncated(run.state, "cancelled", None, false);
        }
        self.invalidate_history_parse_cache(session_id);
        // Runs, plans and approvals are found by session id in the Store, not
        // by the summary's run list, which can miss a run whose summary write
        // failed. The marker is written in the same critical section.
        let marker = self.sessions_dir().join(format!("{session_id}.deleted"));
        let mut marked = false;
        let deleted = self.service.with_store(|store| -> Result<(), HostError> {
            fs::write(
                &marker,
                serde_json::to_vec(&json!({"session_id": session_id, "deleted_at": now()}))?,
            )?;
            marked = true;
            for run_id in store.agent_session_run_ids(session_id)? {
                match run::delete_run(&self.root, store, &run_id) {
                    Ok(()) | Err(run::RunError::Store(StoreError::NotFound)) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            store.delete_agent_session_plans(session_id)?;
            Ok(())
        });
        if !marked {
            return deleted.and_then(|inner| inner);
        }
        // With the marker written the session is deleted: its tasks are no
        // longer the Agent's (as a fresh read of the run records would
        // find), even if a later step below fails and the deletion is retried.
        if let Some(tasks) = lock(&self.agent_tasks).as_mut() {
            tasks.retain(|(session, _)| session != session_id);
        }
        let removed = deleted.and_then(|inner| inner).and_then(|()| {
            let mut files = lock(&self.files);
            delete_session_attachments_dir(&dir)?;
            delete_session_artifacts_dir(&self.root, session_id)?;
            for name in [
                "events.jsonl",
                "events.jsonl.tmp",
                "session.json",
                "session.json.tmp",
                "turn_snapshots.json",
                "turn_snapshots.json.tmp",
                "workspace_state.json",
                "workspace_state.json.tmp",
                "compaction.json",
                "compaction.json.tmp",
                "toolset_state.json",
                "toolset_state.json.tmp",
                VERIFIED_ADMIN_CODES_FILE,
                VERIFIED_ADMIN_CODES_TMP_FILE,
                "resume_checkpoint.json",
                "resume_checkpoint.json.tmp",
            ] {
                let path = dir.join(name);
                if path.is_file() {
                    fs::remove_file(path)?;
                }
            }
            delete_turn_attachments_dir(&dir)?;
            fs::remove_dir(&dir)?;
            files.remove(session_id);
            Ok(())
        });
        self.announce_activity(&[]);
        removed
    }

    /// Deletes one session only if it is still an ephemeral residue. The
    /// decision is made here, under the lifecycle lock, from the current
    /// `session.json`, the Store run index and the current live runs: a list
    /// snapshot taken earlier can never remove a session that was promoted
    /// meanwhile, and any existing or live run keeps its session so usage and
    /// task ownership survive. A run that registers only after the deletion
    /// finds the session gone and fails cleanly instead of being killed mid-run.
    pub fn delete_ephemeral_session_if_residue(
        &self,
        session_id: &str,
        now_ms: u64,
    ) -> Result<bool, HostError> {
        if !valid_id(session_id) {
            return Err(HostError::Invalid);
        }
        let _lifecycle = lock(&self.lifecycle);
        let summary = match self.load_session(session_id) {
            Ok(summary) => summary,
            Err(HostError::NotFound) => return Ok(false),
            Err(error) => return Err(error),
        };
        let active_run_registered_at_ms = {
            let live = lock(&self.live);
            live.values()
                .filter(|run| run.session_id == session_id)
                .map(|run| run.registered_at_ms)
                .max()
        };
        // The summary can lag a run whose final write failed, so the Store is
        // authoritative too. Fail closed: an unreadable run index keeps the
        // session instead of deleting usage or task ownership.
        let has_run_records = self
            .service
            .with_store(|store| -> Result<bool, HostError> {
                Ok(!store.agent_session_run_ids(session_id)?.is_empty())
            })??;
        if ephemeral_session_gc_decision(
            &summary,
            active_run_registered_at_ms,
            has_run_records,
            now_ms,
        )
        .is_none()
        {
            return Ok(false);
        }
        self.session_delete_locked(session_id)?;
        Ok(true)
    }

    /// Startup GC removes ephemeral residue only. A persistent session or an
    /// ephemeral session with any run record is never a candidate, no matter
    /// how old or quiet it is.
    pub fn purge_stale_ephemeral_sessions(&self) -> Result<usize, HostError> {
        let now_ms = unix_epoch_ms();
        let sessions = self.sessions_list_with_ephemeral(true, true)?;
        let mut removed = 0usize;
        for summary in sessions {
            // Best effort: one unreadable residue must not stop the sweep.
            match self.delete_ephemeral_session_if_residue(&summary.session_id, now_ms) {
                Ok(true) => removed += 1,
                Ok(false) => {}
                Err(_) => {}
            }
        }
        Ok(removed)
    }

    fn save_turn_snapshot_for_run(
        &self,
        session_id: &str,
        run_epoch: u64,
        truncated: &AtomicBool,
        seq: u64,
        working_aoi: &Value,
        ws_snapshot: &Value,
    ) {
        if truncated.load(Ordering::Acquire) {
            return;
        }
        let Ok(dir) = self.session_dir(session_id) else {
            return;
        };
        let files = lock(&self.files);
        if truncated.load(Ordering::Acquire)
            || files
                .get(session_id)
                .is_some_and(|st| st.truncate_epoch != run_epoch)
        {
            return;
        }
        let path = dir.join("turn_snapshots.json");
        let mut entries: Vec<Value> = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        entries.push(json!({
            "seq": seq,
            "working_aoi": working_aoi,
            "workspace_state": ws_snapshot,
        }));
        let tmp = dir.join("turn_snapshots.json.tmp");
        if let Ok(bytes) = serde_json::to_vec(&entries) {
            if fs::write(&tmp, bytes).is_ok() {
                let _ = fs::rename(tmp, path);
            }
        }
    }

    fn save_turn_attachments_for_run(
        &self,
        session_id: &str,
        run_epoch: u64,
        truncated: &AtomicBool,
        seq: u64,
        attachments: &[SendAttachment],
    ) {
        if attachments.is_empty() || truncated.load(Ordering::Acquire) {
            return;
        }
        let Ok(dir) = self.session_dir(session_id) else {
            return;
        };
        let files = lock(&self.files);
        if truncated.load(Ordering::Acquire)
            || files
                .get(session_id)
                .is_some_and(|st| st.truncate_epoch != run_epoch)
        {
            return;
        }
        let att_dir = dir.join(TURN_ATTACHMENTS_DIR);
        if fs::create_dir_all(&att_dir).is_err() {
            return;
        }
        let path = att_dir.join(format!("{seq}.json"));
        let tmp = att_dir.join(format!("{seq}.json.tmp"));
        if let Ok(bytes) = serde_json::to_vec(attachments) {
            if fs::write(&tmp, bytes).is_ok() {
                let _ = fs::rename(tmp, path);
            }
        }
    }

    fn is_extension_task_creation_tool(tool_id: &str) -> bool {
        matches!(
            tool_id,
            "nisar_create_subset_task" | "gee_chunked_download" | "gee_download"
        )
    }

    fn collect_run_created_task_ids(&self, run_id: &str, out: &mut BTreeSet<String>) {
        if !valid_id(run_id) {
            return;
        }
        let dir = self.root.join("agent").join("runs").join(run_id);
        let Ok(events) = run::read_trace(&dir) else {
            return;
        };
        for event in events {
            let payload = &event.payload;
            if event.kind == "execution"
                && payload.get("tool_id").and_then(Value::as_str) == Some("create_task")
                && payload.get("created") == Some(&json!(true))
            {
                if let Some(task_id) = payload.get("task_id").and_then(Value::as_str) {
                    let trimmed = task_id.trim();
                    if !trimmed.is_empty() {
                        out.insert(trimmed.to_owned());
                    }
                }
            } else if event.kind == "tool_result" {
                let tool_id = payload.get("tool_id").and_then(Value::as_str).unwrap_or("");
                let summary = &payload["summary"];
                if Self::is_extension_task_creation_tool(tool_id)
                    && summary.get("ok") != Some(&Value::Bool(false))
                    && summary.get("created") != Some(&Value::Bool(false))
                {
                    if let Some(task_id) = summary.get("task_id").and_then(Value::as_str) {
                        let trimmed = task_id.trim();
                        if !trimmed.is_empty() {
                            out.insert(trimmed.to_owned());
                        }
                    }
                }
            }
        }
    }

    /// Truncates the session stream to strictly before `before_seq` (for revert & edit),
    /// updates `session.json`'s `run_ids`, and optionally restores the pre-turn AOI,
    /// `workspace_state` batch pointer, and cancels only active download tasks created
    /// by the dropped runs (never touching completed files or earlier turns' tasks).
    pub fn session_truncate(
        &self,
        session_id: &str,
        before_seq: u64,
        restore_workspace: bool,
    ) -> Result<SessionTruncateResult, HostError> {
        if before_seq == 0 {
            return Err(HostError::Invalid);
        }
        let dir = self.session_dir(session_id)?;
        let (parked, wait_targets, active_run_dirs): (
            Vec<Parked<S>>,
            Vec<WorkerWaitHandle>,
            Vec<PathBuf>,
        ) = {
            let mut live = lock(&self.live);
            let ids: Vec<String> = live
                .iter()
                .filter(|(_, run)| run.session_id == session_id)
                .map(|(id, _)| id.clone())
                .collect();
            let mut parked_list = Vec::new();
            let mut waits = Vec::new();
            let mut dirs = Vec::new();
            for id in ids {
                if let Some(run) = live.remove(&id) {
                    // 先写 cancel_tasks_on_truncate 再 Release truncated，确保 worker 看到 truncated=true 时必能见到前者。
                    if restore_workspace {
                        run.cancel_tasks_on_truncate.store(true, Ordering::Release);
                    }
                    run.truncated.store(true, Ordering::Release);
                    run.turn_guard.trigger_hard_cancel();
                    run.steer_queue.clear_on_abort();
                    run.cancel.cancel();
                    if let Some(p) = run.parked {
                        parked_list.push(p);
                    } else {
                        waits.push(run.worker_done);
                        dirs.push(run.run_dir);
                    }
                }
            }
            (parked_list, waits, dirs)
        };
        if !wait_targets.is_empty() {
            let deadline = std::time::Instant::now() + Duration::from_millis(2000);
            for target in wait_targets {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let (count, cvar) = &*target;
                let active = lock(count);
                if *active > 0 {
                    let _ = cvar.wait_timeout_while(
                        active,
                        remaining.min(Duration::from_millis(800)),
                        |c| *c > 0,
                    );
                }
            }
        }
        for run in parked {
            if let ParkedKind::Plan { plan_id } = run.kind {
                let _ = self
                    .service
                    .with_store(|store| store.expire_agent_plan(&plan_id));
            }
        }
        let (
            summary,
            cursor,
            snapshot_to_restore,
            snapshot_ws_to_restore,
            kept_runs,
            dropped_runs,
            dropped_progress_tasks,
            kept_events_fallback_batch,
            reverted_attachments,
        ) = {
            let mut files = lock(&self.files);
            let prev_epoch = files.get(session_id).map_or(0, |st| st.truncate_epoch);
            let next_epoch = prev_epoch.saturating_add(1);
            let events_path = dir.join("events.jsonl");
            let mut kept: Vec<StreamEvent> = Vec::new();
            let mut dropped: Vec<StreamEvent> = Vec::new();
            let mut dropped_progress_tasks: BTreeSet<String> = BTreeSet::new();
            let mut fallback_reverted_attachments: Vec<SendAttachment> = Vec::new();
            for line in BufReader::new(fs::File::open(&events_path)?).lines() {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                let event: StreamEvent = serde_json::from_str(&line)?;
                if event_survives_truncate(&event, before_seq) {
                    kept.push(event);
                } else {
                    if event.seq == before_seq
                        && event.kind == "message"
                        && event.payload.get("role").and_then(Value::as_str) == Some("user")
                    {
                        if let Some(raw_atts) = event.payload.pointer("/context/attachments") {
                            if let Ok(parsed) =
                                serde_json::from_value::<Vec<SendAttachment>>(raw_atts.clone())
                            {
                                fallback_reverted_attachments = parsed;
                            }
                        }
                    }
                    if event.kind == "progress_card" {
                        if let Some(arr) = event
                            .payload
                            .get("created_task_ids")
                            .and_then(Value::as_array)
                        {
                            for tid in arr.iter().filter_map(Value::as_str) {
                                let trimmed = tid.trim();
                                if !trimmed.is_empty() {
                                    dropped_progress_tasks.insert(trimmed.to_owned());
                                }
                            }
                        }
                    }
                    dropped.push(event);
                }
            }
            let tmp_events = dir.join("events.jsonl.tmp");
            {
                let mut out = fs::File::create(&tmp_events)?;
                for event in &kept {
                    serde_json::to_writer(&mut out, event)?;
                    out.write_all(b"\n")?;
                }
            }
            fs::rename(&tmp_events, &events_path)?;
            let cursor = kept.last().map_or(0, |event| event.seq);
            files.insert(
                session_id.to_owned(),
                SessionFileState {
                    last_seq: cursor,
                    truncate_epoch: next_epoch,
                },
            );
            self.invalidate_history_parse_cache(session_id);

            let mut kept_runs = std::collections::HashSet::new();
            let mut fallback_batch: Option<(String, Option<String>)> = None;
            for event in &kept {
                if event.kind == "message"
                    && event.payload.get("role").and_then(Value::as_str) == Some("user")
                {
                    if let Some(run_id) = event.payload.get("run_id").and_then(Value::as_str) {
                        kept_runs.insert(run_id.to_owned());
                    }
                } else if event.kind == "workspace_sync"
                    && event.payload.get("action").and_then(Value::as_str) == Some("search_updated")
                {
                    if let Some(bid) = event
                        .payload
                        .get("batch_id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let rid = event
                            .payload
                            .get("resource_id")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                        fallback_batch = Some((bid.to_owned(), rid));
                    }
                }
            }
            let mut summary = self.load_session(session_id)?;
            let dropped_runs: Vec<String> = summary
                .run_ids
                .iter()
                .filter(|id| !kept_runs.contains(id.as_str()))
                .cloned()
                .collect();
            summary.run_ids.retain(|id| kept_runs.contains(id));
            summary.updated_at = now();
            self.save_session(&summary)?;

            let snap_path = dir.join("turn_snapshots.json");
            let snapshots: Vec<Value> = fs::read(&snap_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default();
            let mut earliest_removed: Option<(u64, Option<Value>, Option<Value>)> = None;
            let mut kept_snaps = Vec::new();
            for item in snapshots {
                let seq = item.get("seq").and_then(Value::as_u64).unwrap_or(0);
                if seq < before_seq {
                    kept_snaps.push(item);
                } else if earliest_removed
                    .as_ref()
                    .is_none_or(|(best, _, _)| seq < *best)
                {
                    earliest_removed = Some((
                        seq,
                        item.get("working_aoi").cloned(),
                        item.get("workspace_state").cloned(),
                    ));
                }
            }
            let tmp_snap = dir.join("turn_snapshots.json.tmp");
            if let Ok(bytes) = serde_json::to_vec(&kept_snaps) {
                if fs::write(&tmp_snap, bytes).is_ok() {
                    let _ = fs::rename(tmp_snap, snap_path);
                }
            }
            let _ = fs::remove_file(dir.join("resume_checkpoint.json"));
            let _ = fs::remove_file(dir.join("resume_checkpoint.json.tmp"));
            let _ = fs::remove_file(dir.join("toolset_state.json"));
            let _ = fs::remove_file(dir.join("toolset_state.json.tmp"));
            let kept_has_web_activity = kept.iter().any(|event| {
                event.kind == "tool_round"
                    && matches!(
                        event.payload.get("tool_id").and_then(Value::as_str),
                        Some("web_search" | "web_fetch")
                    )
            });
            if !kept_has_web_activity {
                let _ = fs::remove_file(dir.join(WEB_TAINT_STATE_FILE));
                let _ = fs::remove_file(dir.join(WEB_TAINT_STATE_TMP_FILE));
            }
            let _ = fs::remove_file(dir.join(VERIFIED_ADMIN_CODES_FILE));
            let _ = fs::remove_file(dir.join(VERIFIED_ADMIN_CODES_TMP_FILE));
            let comp_path = dir.join("compaction.json");
            if let Ok(bytes) = fs::read(&comp_path) {
                let valid = serde_json::from_slice::<SessionCompaction>(&bytes)
                    .ok()
                    .is_some_and(|c| {
                        c.compacted_run_ids.len() <= summary.run_ids.len()
                            && summary.run_ids.starts_with(&c.compacted_run_ids)
                    });
                if !valid {
                    let _ = fs::remove_file(&comp_path);
                    let _ = fs::remove_file(dir.join("compaction.json.tmp"));
                }
            }
            let sidecar_attachments = load_turn_attachments_sidecar(&dir, before_seq);
            prune_turn_attachments_from(&dir, before_seq);
            let kept_att_ids = collect_attachment_ids_from_events(&kept);
            let dropped_att_ids = collect_attachment_ids_from_events(&dropped);
            remove_unreferenced_attachments(&dir, &dropped_att_ids, &kept_att_ids);
            let kept_art_ids = collect_artifact_ids_from_events(&kept);
            let dropped_art_ids = collect_artifact_ids_from_events(&dropped);
            remove_unreferenced_artifacts(&self.root, session_id, &dropped_art_ids, &kept_art_ids);
            let reverted_attachments: Vec<SendAttachment> = sidecar_attachments
                .unwrap_or(fallback_reverted_attachments)
                .into_iter()
                .filter(|att| {
                    att.kind.trim() != "image"
                        || att
                            .data_base64
                            .as_deref()
                            .is_some_and(|b64| !b64.trim().is_empty())
                })
                .collect();
            let (snap_aoi, snap_ws) = match earliest_removed {
                Some((_, aoi_opt, ws_opt)) => (aoi_opt, ws_opt),
                None => (None, None),
            };
            (
                summary,
                cursor,
                snap_aoi,
                snap_ws,
                kept_runs,
                dropped_runs,
                dropped_progress_tasks,
                fallback_batch,
                reverted_attachments,
            )
        };
        let mut kept_task_ids = BTreeSet::new();
        for rid in &kept_runs {
            self.collect_run_created_task_ids(rid, &mut kept_task_ids);
        }
        let mut candidate_tasks_to_cancel = dropped_progress_tasks;
        let deleted_runs = self.service.with_store(|store| -> Result<(), HostError> {
            let mut to_delete: BTreeSet<String> = dropped_runs.into_iter().collect();
            for rid in store.agent_session_run_ids(session_id)? {
                if !kept_runs.contains(&rid) {
                    to_delete.insert(rid);
                }
            }
            for run_id in &to_delete {
                self.collect_run_created_task_ids(run_id, &mut candidate_tasks_to_cancel);
            }
            for run_id in to_delete {
                match run::delete_run(&self.root, store, &run_id) {
                    Ok(()) | Err(run::RunError::Store(StoreError::NotFound)) => {}
                    Err(error) => {
                        let missing_dir = matches!(
                            &error,
                            run::RunError::Io(io_err) if io_err.kind() == std::io::ErrorKind::NotFound
                        );
                        let active_dir_busy = active_run_dirs
                            .iter()
                            .any(|p| p == &self.root.join("agent").join("runs").join(&run_id))
                            && matches!(&error, run::RunError::Io(_));
                        if missing_dir || active_dir_busy {
                            let _ = store.delete_agent_run(&run_id);
                        } else {
                            return Err(error.into());
                        }
                    }
                }
            }
            Ok(())
        });
        deleted_runs.and_then(|inner| inner)?;
        *lock(&self.agent_tasks) = None;

        let tasks_to_cancel: Vec<String> = candidate_tasks_to_cancel
            .into_iter()
            .filter(|tid| !kept_task_ids.contains(tid))
            .collect();

        let mut aoi_restored = false;
        let mut workspace_restored = false;
        let mut cancelled_task_ids = Vec::new();
        if restore_workspace {
            let restored_aoi_value = snapshot_to_restore;
            if let Some(ref snapshot_aoi) = restored_aoi_value {
                aoi_restored = true;
                let view = aoi::working_summary(snapshot_aoi);
                let state = view
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or("none")
                    .to_owned();
                let display_name = view
                    .get("display_name")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let bbox = view
                    .get("bbox")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.iter().map(Value::as_f64).collect::<Option<Vec<_>>>());
                self.notify(AgentHostNotification::AoiChanged {
                    session_id: session_id.to_owned(),
                    run_id: String::new(),
                    state,
                    display_name,
                    bbox,
                });
            }
            let (target_batch_id, target_resource_id, target_batch_rev) =
                if let Some(ws_obj) = snapshot_ws_to_restore.as_ref().and_then(Value::as_object) {
                    (
                        ws_obj
                            .get("active_batch_id")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        ws_obj
                            .get("active_resource_id")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        ws_obj.get("active_batch_revision").and_then(Value::as_u64),
                    )
                } else if let Some((bid, rid)) = kept_events_fallback_batch {
                    (Some(bid), rid, Some(0))
                } else {
                    (None, None, None)
                };
            if self
                .update_workspace_state(session_id, |ws| {
                    ws.session_id = session_id.to_owned();
                    if let Some(ref aoi_val) = restored_aoi_value {
                        ws.initialized = true;
                        ws.working_aoi = aoi_val.clone();
                    }
                    ws.active_batch_id = target_batch_id.clone();
                    ws.active_resource_id = target_resource_id.clone();
                    ws.active_batch_revision = target_batch_rev;
                    if let Some(ws_obj) = snapshot_ws_to_restore.as_ref().and_then(Value::as_object)
                    {
                        ws.selected_item_ids = ws_obj
                            .get("selected_item_ids")
                            .and_then(Value::as_array)
                            .map(|items| {
                                items
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default();
                        ws.selected_item_batch_id = ws_obj
                            .get("selected_item_batch_id")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        ws.imported_batch_ids = ws_obj
                            .get("imported_batch_ids")
                            .and_then(Value::as_array)
                            .map(|items| {
                                items
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default();
                    }
                })
                .is_ok()
            {
                workspace_restored = true;
            }
            for task_id in tasks_to_cancel {
                if self.cancel_agent_task(&task_id) == Some(true) {
                    cancelled_task_ids.push(task_id);
                }
            }
        }
        self.announce_activity(&[session_id]);
        Ok(SessionTruncateResult {
            session: summary,
            cursor,
            aoi_restored,
            workspace_restored,
            cancelled_task_ids,
            reverted_attachments,
        })
    }

    fn read_workspace_state_unlocked(
        &self,
        session_id: &str,
    ) -> Result<Option<SessionWorkspaceState>, HostError> {
        let path = self.session_dir(session_id)?.join("workspace_state.json");
        if !path.is_file() {
            return Ok(None);
        }
        let bytes = fs::read(path)?;
        let parsed: SessionWorkspaceState = serde_json::from_slice(&bytes)?;
        Ok(Some(parsed))
    }

    fn write_workspace_state_unlocked(
        &self,
        session_id: &str,
        state: &SessionWorkspaceState,
    ) -> Result<(), HostError> {
        let dir = self.session_dir(session_id)?;
        let path = dir.join("workspace_state.json");
        let tmp = dir.join("workspace_state.json.tmp");
        let mut bytes = serde_json::to_vec_pretty(state)?;
        bytes.push(b'\n');
        fs::write(&tmp, bytes)?;
        fs::rename(tmp, path)?;
        Ok(())
    }

    fn update_workspace_state(
        &self,
        session_id: &str,
        mutate: impl FnOnce(&mut SessionWorkspaceState),
    ) -> Result<SessionWorkspaceState, HostError> {
        let _files = lock(&self.files);
        let mut state = self
            .read_workspace_state_unlocked(session_id)?
            .unwrap_or_else(|| SessionWorkspaceState {
                session_id: session_id.to_owned(),
                initialized: false,
                working_aoi: Value::Null,
                active_batch_id: None,
                active_resource_id: None,
                active_batch_revision: None,
                cleared_event_seq: None,
                workspace_generation: 0,
                selected_item_ids: Vec::new(),
                selected_item_batch_id: None,
                imported_batch_ids: Vec::new(),
            });
        state.session_id = session_id.to_owned();
        mutate(&mut state);
        self.write_workspace_state_unlocked(session_id, &state)?;
        Ok(state)
    }

    fn update_workspace_state_for_run(
        &self,
        session_id: &str,
        run_epoch: u64,
        truncated: &AtomicBool,
        mutate: impl FnOnce(&mut SessionWorkspaceState),
    ) -> Result<Option<SessionWorkspaceState>, HostError> {
        if truncated.load(Ordering::Acquire) {
            return Ok(None);
        }
        let files = lock(&self.files);
        if truncated.load(Ordering::Acquire)
            || files.get(session_id).map_or(0, |st| st.truncate_epoch) != run_epoch
        {
            return Ok(None);
        }
        let mut state = self
            .read_workspace_state_unlocked(session_id)?
            .unwrap_or_else(|| SessionWorkspaceState {
                session_id: session_id.to_owned(),
                initialized: false,
                working_aoi: Value::Null,
                active_batch_id: None,
                active_resource_id: None,
                active_batch_revision: None,
                cleared_event_seq: None,
                workspace_generation: 0,
                selected_item_ids: Vec::new(),
                selected_item_batch_id: None,
                imported_batch_ids: Vec::new(),
            });
        state.session_id = session_id.to_owned();
        mutate(&mut state);
        self.write_workspace_state_unlocked(session_id, &state)?;
        Ok(Some(state))
    }

    fn update_workspace_state_for_run_generation(
        &self,
        session_id: &str,
        run_epoch: u64,
        truncated: &AtomicBool,
        expected_generation: u64,
        mutate: impl FnOnce(&mut SessionWorkspaceState),
    ) -> Result<Option<SessionWorkspaceState>, HostError> {
        if truncated.load(Ordering::Acquire) {
            return Ok(None);
        }
        let files = lock(&self.files);
        if truncated.load(Ordering::Acquire)
            || files.get(session_id).map_or(0, |st| st.truncate_epoch) != run_epoch
        {
            return Ok(None);
        }
        let mut state = self
            .read_workspace_state_unlocked(session_id)?
            .unwrap_or_else(|| SessionWorkspaceState {
                session_id: session_id.to_owned(),
                initialized: false,
                working_aoi: Value::Null,
                active_batch_id: None,
                active_resource_id: None,
                active_batch_revision: None,
                cleared_event_seq: None,
                workspace_generation: 0,
                selected_item_ids: Vec::new(),
                selected_item_batch_id: None,
                imported_batch_ids: Vec::new(),
            });
        if state.workspace_generation != expected_generation {
            return Ok(None);
        }
        state.session_id = session_id.to_owned();
        mutate(&mut state);
        self.write_workspace_state_unlocked(session_id, &state)?;
        Ok(Some(state))
    }

    fn ensure_workspace_state_initialized(
        &self,
        session_id: &str,
    ) -> Result<SessionWorkspaceState, HostError> {
        {
            let _files = lock(&self.files);
            if let Some(existing) = self.read_workspace_state_unlocked(session_id)? {
                if existing.initialized {
                    return Ok(existing);
                }
            }
        }
        // Strict workspace isolation: a new or uninitialized session
        // starts clean and NEVER snapshots the Manual Workbench global AOI.
        let _files = lock(&self.files);
        let mut state = self
            .read_workspace_state_unlocked(session_id)?
            .unwrap_or_else(|| SessionWorkspaceState {
                session_id: session_id.to_owned(),
                initialized: false,
                working_aoi: Value::Null,
                active_batch_id: None,
                active_resource_id: None,
                active_batch_revision: None,
                cleared_event_seq: None,
                workspace_generation: 0,
                selected_item_ids: Vec::new(),
                selected_item_batch_id: None,
                imported_batch_ids: Vec::new(),
            });
        if !state.initialized {
            state.session_id = session_id.to_owned();
            state.initialized = true;
            state.working_aoi = json!({"state": "none"});
            self.write_workspace_state_unlocked(session_id, &state)?;
        }
        Ok(state)
    }

    fn session_working_aoi_if_initialized(&self, session_id: &str) -> Option<Value> {
        let _files = lock(&self.files);
        self.read_workspace_state_unlocked(session_id)
            .ok()
            .flatten()
            .filter(|state| state.initialized)
            .map(|state| state.working_aoi)
    }

    /// Load frozen rows only after the current session/run ownership fence.
    /// The returned values are host-only and are passed to an already-approved
    /// exporter; they are never accepted from model arguments.
    fn load_frozen_batch_items(
        &self,
        session_id: &str,
        run_id: &str,
        arguments: &Value,
    ) -> Result<Vec<Value>, ExecutionError> {
        let batch_id = arguments
            .get("batch_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !self
            .session_owned_batches(session_id, Some(run_id))
            .contains(batch_id)
        {
            return Err(ExecutionError::Service(executor::ErrorClass::Permission));
        }
        let selected = self.session_batch_selected_item_ids(session_id, batch_id);
        let checked_item_ids = match selected {
            Some(item_ids) => item_ids,
            None => self
                .service
                .application_agent_checked_item_ids(batch_id)
                .map_err(|_| ExecutionError::Service(executor::ErrorClass::Internal))?,
        };
        self.service
            .application_load_agent_batch(batch_id, &checked_item_ids)
            .map_err(|_| ExecutionError::Service(executor::ErrorClass::Internal))?
            .ok_or_else(|| ExecutionError::Service(executor::ErrorClass::Business))
    }

    fn session_batch_selected_item_ids(
        &self,
        session_id: &str,
        batch_id: &str,
    ) -> Option<Vec<String>> {
        let _files = lock(&self.files);
        let state = self
            .read_workspace_state_unlocked(session_id)
            .ok()
            .flatten()?;
        if state.selected_item_batch_id.as_deref() != Some(batch_id) {
            return None;
        }
        Some(state.selected_item_ids)
    }

    fn session_selected_item_ids(&self, session_id: &str) -> Vec<String> {
        let _files = lock(&self.files);
        self.read_workspace_state_unlocked(session_id)
            .ok()
            .flatten()
            .filter(|state| {
                state.selected_item_batch_id.is_some()
                    && state.selected_item_batch_id == state.active_batch_id
            })
            .map(|state| state.selected_item_ids)
            .unwrap_or_default()
    }

    fn session_owned_batches(
        &self,
        session_id: &str,
        active_run_id: Option<&str>,
    ) -> BTreeSet<String> {
        let mut owned = BTreeSet::new();
        {
            let _files = lock(&self.files);
            if let Ok(Some(ws)) = self.read_workspace_state_unlocked(session_id) {
                if let Some(bid) = ws
                    .active_batch_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    owned.insert(bid.to_owned());
                }
                for bid in &ws.imported_batch_ids {
                    let trimmed = bid.trim();
                    if !trimmed.is_empty() {
                        owned.insert(trimmed.to_owned());
                    }
                }
            }
        }
        let collect_run = |rid: &str, out: &mut BTreeSet<String>| {
            if let Ok(events) = run::read_trace(&self.root.join("agent").join("runs").join(rid)) {
                for ev in &events {
                    if ev.kind == "search_batch" {
                        if let Some(bid) = ev.payload.get("batch_id").and_then(Value::as_str) {
                            let trimmed = bid.trim();
                            if !trimmed.is_empty() {
                                out.insert(trimmed.to_owned());
                            }
                        }
                    }
                }
                for req_id in run_searches(&events) {
                    if let Ok(Some(bid)) = self.service.application_search_batch(&req_id) {
                        let trimmed = bid.trim();
                        if !trimmed.is_empty() {
                            out.insert(trimmed.to_owned());
                        }
                    }
                }
            }
        };
        if let Some(rid) = active_run_id {
            collect_run(rid, &mut owned);
        }
        if let Ok(summary) = self.load_session(session_id) {
            for rid in &summary.run_ids {
                collect_run(rid, &mut owned);
            }
        }
        if let Ok(page) = self.stream_poll(session_id, 0) {
            for ev in &page.events {
                if ev.kind == "workspace_sync"
                    && ev.payload.get("action").and_then(Value::as_str) == Some("search_updated")
                {
                    if let Some(bid) = ev.payload.get("batch_id").and_then(Value::as_str) {
                        let trimmed = bid.trim();
                        if !trimmed.is_empty() {
                            owned.insert(trimmed.to_owned());
                        }
                    }
                }
            }
        }
        owned
    }

    fn session_workspace_generation(&self, session_id: &str) -> u64 {
        let _files = lock(&self.files);
        self.read_workspace_state_unlocked(session_id)
            .ok()
            .flatten()
            .map_or(0, |state| state.workspace_generation)
    }

    fn latest_session_batch(
        &self,
        session_id: &str,
        active_run_id: Option<&str>,
        expected_generation: u64,
    ) -> Option<(String, u64)> {
        let mut cleared_seq: Option<u64> = None;
        {
            let _files = lock(&self.files);
            if let Ok(Some(ws)) = self.read_workspace_state_unlocked(session_id) {
                if ws.workspace_generation != expected_generation {
                    return None;
                }
                if let Some(bid) = ws
                    .active_batch_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some((bid.to_owned(), ws.active_batch_revision.unwrap_or(0)));
                }
                cleared_seq = ws.cleared_event_seq;
            }
        }
        if let Some(rid) = active_run_id {
            if let Ok(events) = run::read_trace(&self.root.join("agent").join("runs").join(rid)) {
                for ev in events.iter().rev() {
                    if ev.kind == "search_batch" {
                        if let Some(bid) = ev.payload.get("batch_id").and_then(Value::as_str) {
                            let trimmed = bid.trim();
                            if !trimmed.is_empty() {
                                return Some((trimmed.to_owned(), 0));
                            }
                        }
                    }
                }
                for req_id in run_searches(&events).into_iter().rev() {
                    if let Ok(Some(bid)) = self.service.application_search_batch(&req_id) {
                        let trimmed = bid.trim();
                        if !trimmed.is_empty() {
                            return Some((trimmed.to_owned(), 0));
                        }
                    }
                }
            }
        }
        let mut cursor = cleared_seq.unwrap_or(0);
        let mut latest_from_events: Option<String> = None;
        while let Ok(page) = self.stream_poll(session_id, cursor) {
            if page.events.is_empty() {
                break;
            }
            for ev in &page.events {
                if cleared_seq.is_some_and(|cut| ev.seq <= cut) {
                    continue;
                }
                if ev.kind == "workspace_sync"
                    && ev.payload.get("action").and_then(Value::as_str) == Some("search_updated")
                {
                    if let Some(bid) = ev.payload.get("batch_id").and_then(Value::as_str) {
                        let trimmed = bid.trim();
                        if !trimmed.is_empty() {
                            latest_from_events = Some(trimmed.to_owned());
                        }
                    }
                }
            }
            if page.cursor <= cursor || page.events.len() < POLL_PAGE {
                break;
            }
            cursor = page.cursor;
        }
        latest_from_events.map(|bid| (bid, 0))
    }

    /// Clones the complete frozen Manual Workbench batch into this Agent
    /// session as a detached snapshot. The global workbench selection is never
    /// activated or mutated.
    pub fn session_import_workbench_batch(
        &self,
        session_id: &str,
        request: AgentImportWorkbenchBatchRequest,
    ) -> Result<AgentImportWorkbenchBatchResult, HostError> {
        if !valid_id(session_id) {
            return Err(HostError::Invalid);
        }
        let _ = self.session_dir(session_id)?;
        request.validate()?;
        let source_batch_id = request.source_batch_id.trim().to_owned();
        let (mut cloned, source_aoi) = self.service.with_store(|store| {
            let source = store
                .load_search_batch(&source_batch_id)?
                .ok_or(StoreError::NotFound)?;
            Ok::<_, StoreError>((source.clone(), source.aoi_geojson.clone()))
        })??;
        let candidate_ids = cloned
            .candidates
            .iter()
            .map(|item| item.item_id.clone())
            .collect::<HashSet<_>>();
        if request
            .selected_item_ids
            .iter()
            .any(|item_id| !candidate_ids.contains(item_id))
        {
            return Err(HostError::Invalid);
        }
        let batch_id = self.new_id("agent-batch");
        cloned.batch_id = batch_id.clone();
        cloned.created_at = rfc3339(std::time::SystemTime::now());
        if let Some(geometry) = request.aoi_geojson.as_ref() {
            cloned.aoi_geojson = Some(geometry.clone());
        }
        if let Some(label) = request
            .aoi_label
            .as_deref()
            .map(str::trim)
            .filter(|label| !label.is_empty())
        {
            cloned.aoi_name = label.to_owned();
        }
        let total_count = cloned.candidates.len() as u64;
        let selected_item_ids = request.selected_item_ids.clone();
        let resource_id = request
            .source_resource_id
            .clone()
            .or_else(|| source_resource_id(&cloned.provider_id, &cloned.query));
        let store_request = StoreSearchBatchRequest {
            batch: cloned,
            workbench: SearchWorkbenchState {
                batch_id: batch_id.clone(),
                checked_item_ids: selected_item_ids.clone(),
                page_index: 0,
                page_size: 100,
                revision: 0,
            },
            activate_workbench: false,
        };
        self.service
            .with_store(|store| store.save_search_batch(&store_request))??;

        let aoi_bbox = request.aoi_bbox.clone();
        let aoi_geometry = request.aoi_geojson.clone().or(source_aoi);
        let aoi_label = request
            .aoi_label
            .clone()
            .unwrap_or_else(|| store_request.batch.aoi_name.clone());
        let workspace = self.update_workspace_state(session_id, |ws| {
            ws.initialized = true;
            ws.working_aoi = if let Some(geometry) = aoi_geometry {
                json!({
                    "state": "active",
                    "source_kind": "manual_workbench_handoff",
                    "geometry": geometry,
                    "bbox": aoi_bbox,
                    "crs": "EPSG:4326",
                    "display_name": aoi_label,
                })
            } else if let Some(bbox) = aoi_bbox {
                json!({
                    "state": "active",
                    "source_kind": "manual_workbench_handoff",
                    "geometry": Value::Null,
                    "bbox": bbox,
                    "crs": "EPSG:4326",
                    "display_name": aoi_label,
                })
            } else {
                json!({"state": "none"})
            };
            if !ws.imported_batch_ids.iter().any(|owned| owned == &batch_id) {
                ws.imported_batch_ids.push(batch_id.clone());
            }
            ws.active_batch_id = Some(batch_id.clone());
            ws.active_resource_id = resource_id;
            ws.active_batch_revision = Some(0);
            ws.selected_item_ids = selected_item_ids.clone();
            ws.selected_item_batch_id = Some(batch_id);
            ws.cleared_event_seq = None;
            ws.workspace_generation = ws.workspace_generation.saturating_add(1);
        })?;
        Ok(AgentImportWorkbenchBatchResult {
            workspace,
            total_count,
            selected_count: selected_item_ids.len() as u64,
        })
    }

    pub fn session_workspace_state(
        &self,
        session_id: &str,
    ) -> Result<SessionWorkspaceState, HostError> {
        if !valid_id(session_id) {
            return Err(HostError::Invalid);
        }
        let _ = self.session_dir(session_id)?;
        {
            let _files = lock(&self.files);
            if let Some(state) = self.read_workspace_state_unlocked(session_id)? {
                return Ok(state);
            }
        }
        // Reconstruct active search batch metadata from older sessions that
        // predate `workspace_state.json` without overriding global AOI.
        let mut state = SessionWorkspaceState {
            session_id: session_id.to_owned(),
            initialized: false,
            working_aoi: Value::Null,
            active_batch_id: None,
            active_resource_id: None,
            active_batch_revision: None,
            cleared_event_seq: None,
            workspace_generation: 0,
            selected_item_ids: Vec::new(),
            selected_item_batch_id: None,
            imported_batch_ids: Vec::new(),
        };
        if let Ok(page) = self.stream_poll(session_id, 0) {
            for event in page.events.iter().rev() {
                if event.kind == "workspace_sync"
                    && event.payload.get("action").and_then(Value::as_str) == Some("search_updated")
                {
                    if let Some(batch_id) = event.payload.get("batch_id").and_then(Value::as_str) {
                        state.active_batch_id = Some(batch_id.to_owned());
                        state.active_resource_id = event
                            .payload
                            .get("resource_id")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        break;
                    }
                }
            }
        }
        if state.active_batch_id.is_none() {
            if let Ok(summary) = self.load_session(session_id) {
                'runs: for rid in summary.run_ids.iter().rev() {
                    if let Ok(trace) =
                        run::read_trace(&self.root.join("agent").join("runs").join(rid))
                    {
                        for event in trace.iter().rev() {
                            if event.kind == "search_batch" {
                                if let Some(batch_id) =
                                    event.payload.get("batch_id").and_then(Value::as_str)
                                {
                                    state.active_batch_id = Some(batch_id.to_owned());
                                    break 'runs;
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(batch_id) = state.active_batch_id.as_deref() {
            if let Ok(Some(header)) = self
                .service
                .with_store(|store| store.load_batch_header(batch_id))?
            {
                if state.active_resource_id.is_none() {
                    state.active_resource_id =
                        source_resource_id(&header.provider_id, &header.query);
                }
                state.active_batch_revision.get_or_insert(0);
            }
        }
        Ok(state)
    }

    fn latest_event_seq(&self, session_id: &str) -> u64 {
        let Ok(dir) = self.session_dir(session_id) else {
            return 0;
        };
        let files = lock(&self.files);
        if let Some(st) = files.get(session_id) {
            return st.last_seq;
        }
        let Ok(file) = fs::File::open(dir.join("events.jsonl")) else {
            return 0;
        };
        BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .filter_map(|line| serde_json::from_str::<StreamEvent>(&line).ok())
            .map(|existing| existing.seq)
            .max()
            .unwrap_or(0)
    }

    pub fn session_set_working_aoi(
        &self,
        session_id: &str,
        request: Option<Value>,
        clear: Option<bool>,
        active_batch_id: Option<String>,
        active_resource_id: Option<String>,
        active_batch_revision: Option<u64>,
    ) -> Result<SessionWorkspaceState, HostError> {
        if !valid_id(session_id) {
            return Err(HostError::Invalid);
        }
        let _ = self.session_dir(session_id)?;
        let resolved_aoi = if clear == Some(true) {
            Some(json!({"state": "none"}))
        } else if let Some(req) = request {
            if req.get("geometry").is_some_and(Value::is_object) {
                Some(json!({
                    "state": "active",
                    "source_kind": req.get("source_kind").cloned().unwrap_or(Value::Null),
                    "geometry": req.get("geometry").cloned().unwrap_or(Value::Null),
                    "bbox": req.get("bbox").cloned().unwrap_or(Value::Null),
                    "crs": req.get("crs").cloned().unwrap_or_else(|| json!("EPSG:4326")),
                    "display_name": req.get("display_name").cloned().unwrap_or(Value::Null),
                }))
            } else {
                let preview = self
                    .service
                    .application_preview_working_aoi_set(&req)
                    .map_err(|_| HostError::Invalid)?;
                Some(preview)
            }
        } else {
            None
        };
        let aoi_mutated = resolved_aoi.is_some();
        let clearing_batch = active_batch_id
            .as_deref()
            .is_some_and(|s| s.trim().is_empty());
        let _publication = clearing_batch.then(|| lock(&self.workspace_publication));
        let cleared_seq = if clearing_batch {
            Some(self.latest_event_seq(session_id))
        } else {
            None
        };
        let updated = self.update_workspace_state(session_id, |ws| {
            if let Some(aoi) = resolved_aoi {
                ws.initialized = true;
                ws.working_aoi = aoi;
            }
            if let Some(batch) = active_batch_id {
                let trimmed = batch.trim();
                if trimmed.is_empty() {
                    ws.active_batch_id = None;
                    ws.selected_item_ids.clear();
                    ws.selected_item_batch_id = None;
                    if active_batch_revision.is_none() {
                        ws.active_batch_revision = None;
                    }
                    ws.cleared_event_seq = cleared_seq;
                    ws.workspace_generation = ws.workspace_generation.saturating_add(1);
                } else {
                    if ws.active_batch_id.as_deref() != Some(trimmed) {
                        ws.selected_item_ids.clear();
                        ws.selected_item_batch_id = None;
                    }
                    ws.active_batch_id = Some(trimmed.to_owned());
                }
            }
            if let Some(res) = active_resource_id {
                let trimmed = res.trim();
                ws.active_resource_id = (!trimmed.is_empty()).then(|| trimmed.to_owned());
            }
            if active_batch_revision.is_some() {
                ws.active_batch_revision = active_batch_revision;
            }
        })?;
        if aoi_mutated {
            self.supersede_parked_in_session(session_id, "plan_superseded_by_aoi_change");
        }
        Ok(updated)
    }

    fn current_session_epoch(&self, session_id: &str) -> u64 {
        let files = lock(&self.files);
        files.get(session_id).map_or(0, |st| st.truncate_epoch)
    }

    /// Current monotonic truncation generation for a live session. Card-driven
    /// executions capture this before running and reject late completions when
    /// the session was truncated (reverted) while the request was in flight.
    pub fn session_truncate_epoch(&self, session_id: &str) -> Result<u64, HostError> {
        self.session_dir(session_id)?;
        Ok(self.current_session_epoch(session_id))
    }

    /// Updates the active v47 Workspace id used when assembling
    /// `PinnedContextEnvelope` for subsequent model calls.
    pub fn set_active_workspace_id(&self, workspace_id: Option<String>) {
        let normalized = workspace_id
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty());
        *lock(&self.active_workspace_id) = normalized;
        self.envelope_epoch.fetch_add(1, Ordering::AcqRel);
    }

    /// Signals active and parked runs that workspace mounts, spatial context,
    /// or pinned constraints changed and the next step must refresh its envelope.
    pub fn bump_envelope_epoch(&self) {
        self.envelope_epoch.fetch_add(1, Ordering::AcqRel);
    }

    pub fn active_workspace_id(&self) -> Option<String> {
        lock(&self.active_workspace_id).clone()
    }

    pub fn pinned_constraints_list(
        &self,
        session_id: &str,
    ) -> Result<Vec<history::PinnedConstraint>, HostError> {
        if !valid_id(session_id) {
            return Err(HostError::Invalid);
        }
        Ok(self.load_session(session_id)?.pinned_constraints)
    }

    pub fn pinned_constraints_upsert(
        &self,
        session_id: &str,
        mut constraint: history::PinnedConstraint,
    ) -> Result<Vec<history::PinnedConstraint>, HostError> {
        if !valid_id(session_id) {
            return Err(HostError::Invalid);
        }
        let clean_text = constraint.text.trim();
        if clean_text.is_empty()
            || clean_text.chars().count() > history::MAX_PINNED_CONSTRAINT_TEXT_CHARS
        {
            return Err(HostError::Invalid);
        }
        constraint.text = clean_text.to_owned();
        if constraint.id.trim().is_empty() {
            constraint.id = self.new_id("pin");
        } else {
            let trimmed_id = constraint.id.trim();
            if trimmed_id.chars().count() > history::MAX_PINNED_CONSTRAINT_ID_CHARS
                || trimmed_id.chars().any(char::is_control)
            {
                return Err(HostError::Invalid);
            }
            constraint.id = trimmed_id.to_owned();
        }
        if constraint.scope.trim().is_empty() {
            constraint.scope = "session".to_owned();
        } else {
            let trimmed_scope = constraint.scope.trim();
            if trimmed_scope.chars().count() > history::MAX_PINNED_CONSTRAINT_SCOPE_CHARS
                || trimmed_scope.chars().any(char::is_control)
            {
                return Err(HostError::Invalid);
            }
            constraint.scope = trimmed_scope.to_owned();
        }
        if constraint.created_at.trim().is_empty() {
            constraint.created_at = now_run();
        }
        let _files = lock(&self.files);
        let mut summary = self.load_session(session_id)?;
        if let Some(existing) = summary
            .pinned_constraints
            .iter_mut()
            .find(|c| c.id == constraint.id)
        {
            *existing = constraint;
        } else {
            if summary.pinned_constraints.len() >= history::MAX_PINNED_CONSTRAINTS {
                return Err(HostError::Invalid);
            }
            summary.pinned_constraints.push(constraint);
        }
        self.save_session(&summary)?;
        self.envelope_epoch.fetch_add(1, Ordering::AcqRel);
        Ok(summary.pinned_constraints)
    }

    pub fn pinned_constraints_remove(
        &self,
        session_id: &str,
        constraint_id: &str,
    ) -> Result<Vec<history::PinnedConstraint>, HostError> {
        if !valid_id(session_id) || constraint_id.trim().is_empty() {
            return Err(HostError::Invalid);
        }
        let target = constraint_id.trim();
        let _files = lock(&self.files);
        let mut summary = self.load_session(session_id)?;
        summary.pinned_constraints.retain(|c| c.id != target);
        self.save_session(&summary)?;
        self.envelope_epoch.fetch_add(1, Ordering::AcqRel);
        Ok(summary.pinned_constraints)
    }

    /// Configures the token context window size used by the session's
    /// `ContextCompactionGuard`.
    pub fn set_session_context_window(&self, session_id: &str, context_window_tokens: usize) {
        let mut guards = lock(&self.compaction_guards);
        guards.insert(
            session_id.to_owned(),
            crate::compaction::ContextCompactionGuard::new(context_window_tokens),
        );
    }

    pub fn run_steer_enqueue(
        &self,
        session_id: &str,
        run_id: &str,
        channel: crate::steer::SteerChannel,
        text: String,
        optimistic_id: Option<String>,
    ) -> Result<crate::steer::SteerItem, HostError> {
        if !valid_id(session_id) || !valid_id(run_id) {
            return Err(HostError::Invalid);
        }
        let queue = {
            let live = lock(&self.live);
            let Some(run) = live.get(run_id).filter(|r| r.session_id == session_id) else {
                return Err(HostError::NotFound);
            };
            Arc::clone(&run.steer_queue)
        };
        queue
            .enqueue(channel, text, optimistic_id)
            .map_err(|err| match err {
                crate::steer::SteerError::RunAborted => HostError::Expired,
                crate::steer::SteerError::QueueFull { .. } => HostError::Busy,
                crate::steer::SteerError::EmptyText
                | crate::steer::SteerError::TextTooLong { .. } => HostError::Invalid,
            })
    }

    pub fn run_steer_list(
        &self,
        session_id: &str,
        run_id: &str,
        channel: Option<crate::steer::SteerChannel>,
    ) -> Result<Vec<crate::steer::SteerItem>, HostError> {
        if !valid_id(session_id) || !valid_id(run_id) {
            return Err(HostError::Invalid);
        }
        let queue = {
            let live = lock(&self.live);
            let Some(run) = live.get(run_id).filter(|r| r.session_id == session_id) else {
                return Err(HostError::NotFound);
            };
            Arc::clone(&run.steer_queue)
        };
        Ok(queue.list(channel))
    }

    pub fn run_steer_withdraw(
        &self,
        session_id: &str,
        run_id: &str,
        steer_id: &str,
    ) -> Result<bool, HostError> {
        if !valid_id(session_id) || !valid_id(run_id) || steer_id.trim().is_empty() {
            return Err(HostError::Invalid);
        }
        let queue = {
            let live = lock(&self.live);
            let Some(run) = live.get(run_id).filter(|r| r.session_id == session_id) else {
                return Err(HostError::NotFound);
            };
            Arc::clone(&run.steer_queue)
        };
        Ok(queue.withdraw(steer_id.trim()))
    }

    pub fn run_steer_clear(
        &self,
        session_id: &str,
        run_id: &str,
        channel: Option<crate::steer::SteerChannel>,
    ) -> Result<usize, HostError> {
        if !valid_id(session_id) || !valid_id(run_id) {
            return Err(HostError::Invalid);
        }
        let queue = {
            let live = lock(&self.live);
            let Some(run) = live.get(run_id).filter(|r| r.session_id == session_id) else {
                return Err(HostError::NotFound);
            };
            Arc::clone(&run.steer_queue)
        };
        Ok(queue.clear(channel))
    }

    fn build_pinned_envelope_for_session(
        &self,
        summary: &SessionSummary,
        active_toolsets: &BTreeSet<String>,
    ) -> Option<crate::compaction::PinnedContextEnvelope> {
        let preferred_ws_id = self.active_workspace_id();
        let store_data = self.service.with_store(|store| {
            let ws = preferred_ws_id
                .as_deref()
                .and_then(|id| store.get_workspace(id).ok().flatten())
                .filter(|w| !w.archived)
                .or_else(|| store.get_default_workspace().ok())?;
            let mounts = store
                .list_workspace_mounts(&ws.workspace_id)
                .unwrap_or_default();
            let spatial = store
                .get_workspace_spatial_context(&ws.workspace_id)
                .ok()
                .flatten();
            Some((ws, mounts, spatial))
        });
        let Ok(Some((ws, mounts, spatial_ctx))) = store_data else {
            return None;
        };
        let has_ro_mounts = mounts
            .iter()
            .any(|m| m.access_mode == insar_store::DataMountAccessMode::ReadOnlyMount);
        let should_attach = !ws.is_default
            || ws.root_dir.is_some()
            || spatial_ctx.is_some()
            || has_ro_mounts
            || !summary.pinned_constraints.is_empty();
        if !should_attach {
            return None;
        }
        let pinned_mounts = mounts
            .into_iter()
            .map(|m| crate::compaction::PinnedMountSummary {
                alias: m.alias,
                zone: if m.access_mode == insar_store::DataMountAccessMode::ScratchRoot {
                    "W".to_owned()
                } else {
                    "R".to_owned()
                },
                uri_redacted: m.uri,
                media_hint: m.media_hint,
            })
            .collect();
        let pinned_spatial = spatial_ctx.map(|ctx| {
            let bbox_wgs84 = ctx
                .aoi_bbox_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .and_then(|val| {
                    if let Some(arr) = val.as_array() {
                        if arr.len() == 4 {
                            return Some([
                                arr[0].as_f64()?,
                                arr[1].as_f64()?,
                                arr[2].as_f64()?,
                                arr[3].as_f64()?,
                            ]);
                        }
                    }
                    Some([
                        val.get("west")?.as_f64()?,
                        val.get("south")?.as_f64()?,
                        val.get("east")?.as_f64()?,
                        val.get("north")?.as_f64()?,
                    ])
                });
            let preferred_crs = serde_json::from_str::<Value>(&ctx.extra_context_json)
                .ok()
                .and_then(|v| {
                    v.get("preferred_crs")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                });
            let time_range = ctx
                .time_range_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .and_then(|val| {
                    let start = val.get("start").and_then(Value::as_str)?.to_owned();
                    let end = val.get("end").and_then(Value::as_str)?.to_owned();
                    Some((start, end))
                });
            crate::compaction::PinnedSpatialSnapshot {
                aoi_name: ctx.aoi_name,
                bbox_wgs84,
                preferred_crs,
                time_range,
            }
        });
        Some(crate::compaction::PinnedContextEnvelope::build(
            &ws.workspace_id,
            &ws.name,
            &ws.default_target_id,
            &ws.scratch_root,
            vec![
                "scripts/".to_owned(),
                "scratch/".to_owned(),
                "scratch/outputs/".to_owned(),
            ],
            pinned_mounts,
            pinned_spatial,
            summary.pinned_constraints.clone(),
            active_toolsets.iter().cloned().collect(),
        ))
    }

    /// Appends a `workspace_sync(artifact_registered)` event only when its
    /// originating event/run is still present in the kept session stream.
    /// Holding `self.files` across the origin check and append keeps this
    /// atomic with `session_truncate`.
    fn append_artifact_registration_event(
        &self,
        session_id: &str,
        payload: Value,
        origin_event_seq: Option<u64>,
        origin_run_id: Option<&str>,
    ) -> Result<u64, HostError> {
        let dir = self.session_dir(session_id)?;
        let path = dir.join("events.jsonl");
        let expected_run = origin_run_id.map(str::trim).filter(|run| !run.is_empty());
        let event = {
            let mut files = lock(&self.files);
            let existing: Vec<StreamEvent> = BufReader::new(fs::File::open(&path)?)
                .lines()
                .map_while(Result::ok)
                .filter_map(|line| serde_json::from_str::<StreamEvent>(&line).ok())
                .collect();
            let origin_matches = |candidate: &StreamEvent| -> bool {
                match expected_run {
                    Some(run) => {
                        candidate.payload.get("run_id").and_then(Value::as_str) == Some(run)
                    }
                    None => true,
                }
            };
            let origin_current = match origin_event_seq {
                Some(seq) => existing
                    .iter()
                    .any(|candidate| candidate.seq == seq && origin_matches(candidate)),
                None => match expected_run {
                    Some(_) => existing.iter().any(origin_matches),
                    None => true,
                },
            };
            if !origin_current {
                return Err(HostError::Expired);
            }
            let prev = files.get(session_id).copied();
            let (seq, epoch) = match prev {
                Some(state) => (state.last_seq + 1, state.truncate_epoch),
                None => (
                    existing
                        .iter()
                        .map(|candidate| candidate.seq)
                        .max()
                        .unwrap_or(0)
                        + 1,
                    0,
                ),
            };
            let event = StreamEvent {
                seq,
                kind: "workspace_sync".to_owned(),
                payload,
            };
            let mut file = OpenOptions::new().append(true).open(&path)?;
            serde_json::to_writer(&mut file, &event)?;
            file.write_all(b"\n")?;
            files.insert(
                session_id.to_owned(),
                SessionFileState {
                    last_seq: seq,
                    truncate_epoch: epoch,
                },
            );
            event
        };
        let seq = event.seq;
        self.notify(AgentHostNotification::StreamEvent {
            session_id: session_id.to_owned(),
            event,
        });
        Ok(seq)
    }

    fn is_run_stale(&self, session_id: &str, run_epoch: u64, truncated: &AtomicBool) -> bool {
        if truncated.load(Ordering::Acquire) {
            return true;
        }
        let files = lock(&self.files);
        truncated.load(Ordering::Acquire)
            || files.get(session_id).map_or(0, |st| st.truncate_epoch) != run_epoch
    }

    fn begin_run_tool_or_plan(&self, run_id: &str) -> Option<crate::turn_guard::ToolOrPlanGuard> {
        let guard = lock(&self.live)
            .get(run_id)
            .map(|entry| Arc::clone(&entry.turn_guard));
        guard.map(|g| g.begin_tool_or_plan())
    }

    fn record_run_progress(&self, run_id: &str) {
        if let Some(entry) = lock(&self.live).get(run_id) {
            entry.turn_guard.record_progress();
        }
    }

    fn handle_run_watchdog(&self, run_id: &str) -> crate::turn_guard::WatchdogState {
        let (state, cancel_token) = {
            let live = lock(&self.live);
            let Some(entry) = live.get(run_id) else {
                return crate::turn_guard::WatchdogState::Healthy;
            };
            if entry.parked.is_some()
                || entry.force_sealed.load(Ordering::Acquire)
                || entry.turn_guard.is_tool_or_plan_in_flight()
            {
                return crate::turn_guard::WatchdogState::Healthy;
            }
            let st = entry.turn_guard.evaluate_watchdog();
            let tok = if st == crate::turn_guard::WatchdogState::HardTimedOut {
                entry.turn_guard.trigger_hard_cancel();
                entry.steer_queue.clear_on_abort();
                Some(entry.cancel.clone())
            } else {
                None
            };
            (st, tok)
        };
        if let Some(tok) = cancel_token {
            tok.cancel();
        }
        state
    }

    fn notify_for_run(
        &self,
        session_id: &str,
        run_epoch: u64,
        truncated: &AtomicBool,
        note: AgentHostNotification,
    ) {
        if self.is_run_stale(session_id, run_epoch, truncated) {
            return;
        }
        self.notify(note);
    }

    fn append_event_inner(
        &self,
        session_id: &str,
        epoch_guard: Option<(u64, &AtomicBool)>,
        kind: &str,
        payload: Value,
    ) -> Result<u64, HostError> {
        if epoch_guard.is_some_and(|(_, truncated)| truncated.load(Ordering::Acquire)) {
            return Ok(0);
        }
        // Abort write fence: block delayed non-terminal streaming flushes
        // once a run has been cancelled or its terminal state claimed.
        if matches!(
            kind,
            "thinking" | "tool_progress" | "tool_round" | "message"
        ) {
            if let Some(run_id) = payload.get("run_id").and_then(Value::as_str) {
                let fence_blocked = lock(&self.live)
                    .get(run_id)
                    .is_some_and(|entry| !entry.abort_fence.allow_streaming_flush());
                if fence_blocked {
                    return Ok(0);
                }
            }
        }
        let dir = self.session_dir(session_id)?;
        let event = {
            let mut files = lock(&self.files);
            if let Some((run_epoch, truncated)) = epoch_guard {
                if truncated.load(Ordering::Acquire)
                    || files.get(session_id).map_or(0, |st| st.truncate_epoch) != run_epoch
                {
                    return Ok(0);
                }
            }
            let path = dir.join("events.jsonl");
            let prev = files.get(session_id).copied();
            let (seq, epoch) = match prev {
                Some(state) => (state.last_seq + 1, state.truncate_epoch),
                None => {
                    let last = BufReader::new(fs::File::open(&path)?)
                        .lines()
                        .map_while(Result::ok)
                        .filter_map(|line| serde_json::from_str::<StreamEvent>(&line).ok())
                        .map(|existing| existing.seq)
                        .max()
                        .unwrap_or(0);
                    (last + 1, 0)
                }
            };
            let event = StreamEvent {
                seq,
                kind: kind.into(),
                payload,
            };
            let mut file = OpenOptions::new().append(true).open(&path)?;
            serde_json::to_writer(&mut file, &event)?;
            file.write_all(b"\n")?;
            files.insert(
                session_id.to_owned(),
                SessionFileState {
                    last_seq: seq,
                    truncate_epoch: epoch,
                },
            );
            event
        };
        if let Some((run_epoch, truncated)) = epoch_guard {
            if self.is_run_stale(session_id, run_epoch, truncated) {
                return Ok(event.seq);
            }
        }
        let seq = event.seq;
        self.notify(AgentHostNotification::StreamEvent {
            session_id: session_id.to_owned(),
            event,
        });
        Ok(seq)
    }

    fn append_event(&self, session_id: &str, kind: &str, payload: Value) -> Result<u64, HostError> {
        self.append_event_inner(session_id, None, kind, payload)
    }

    fn append_event_for_run(
        &self,
        session_id: &str,
        run_epoch: u64,
        truncated: &AtomicBool,
        kind: &str,
        payload: Value,
    ) -> Result<u64, HostError> {
        self.append_event_inner(session_id, Some((run_epoch, truncated)), kind, payload)
    }

    fn seal_open_stream_events_for_run(
        &self,
        session_id: &str,
        run_epoch: u64,
        truncated: &AtomicBool,
        run_id: &str,
        tool_terminal_status: &str,
        tool_summary_zh: &str,
    ) {
        if truncated.load(Ordering::Acquire) {
            return;
        }
        let Ok(dir) = self.session_dir(session_id) else {
            return;
        };
        let emitted = {
            let mut files = lock(&self.files);
            if truncated.load(Ordering::Acquire)
                || files.get(session_id).map_or(0, |st| st.truncate_epoch) != run_epoch
            {
                return;
            }
            let path = dir.join("events.jsonl");
            let Ok((max_seq, closures)) = run::collect_dangling_stream_closures(
                &path,
                run_id,
                tool_terminal_status,
                tool_summary_zh,
                current_now_ms(),
            ) else {
                return;
            };
            if closures.is_empty() {
                return;
            }
            let prev = files.get(session_id).copied();
            let (mut seq, epoch) = match prev {
                Some(state) => (state.last_seq.max(max_seq), state.truncate_epoch),
                None => (max_seq, 0),
            };
            let Ok(mut file) = OpenOptions::new().append(true).open(&path) else {
                return;
            };
            let mut events = Vec::with_capacity(closures.len());
            for (kind, payload) in closures {
                seq += 1;
                let event = StreamEvent { seq, kind, payload };
                if serde_json::to_writer(&mut file, &event).is_err()
                    || file.write_all(b"\n").is_err()
                {
                    break;
                }
                events.push(event);
            }
            files.insert(
                session_id.to_owned(),
                SessionFileState {
                    last_seq: seq,
                    truncate_epoch: epoch,
                },
            );
            events
        };
        if self.is_run_stale(session_id, run_epoch, truncated) {
            return;
        }
        for event in emitted {
            self.notify(AgentHostNotification::StreamEvent {
                session_id: session_id.to_owned(),
                event,
            });
        }
    }

    /// Records a renderer-confirmed card execution artifact in the session stream
    /// without re-emitting chat/tool events: appends one `workspace_sync`
    /// `artifact_registered` event bound to the originating card event sequence.
    pub fn register_session_artifact_event(
        &self,
        session_id: &str,
        artifact_id: &str,
        artifact_kind: &str,
        origin_event_seq: Option<u64>,
        origin_run_id: Option<&str>,
    ) -> Result<u64, HostError> {
        if !valid_id(session_id) || !valid_id(artifact_id) {
            return Err(HostError::Invalid);
        }
        let kind = artifact_kind.trim();
        let kind = if kind.is_empty() {
            "gee_artifact"
        } else {
            kind
        };
        let run_id = origin_run_id
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("card");
        let mut payload = json!({
            "run_id": run_id,
            "session_id": session_id,
            "action": "artifact_registered",
            "artifact_id": artifact_id,
            "artifact_kind": kind,
            "auto_focus": false,
            "default_panel_tab": "map",
        });
        if let Some(seq) = origin_event_seq {
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("created_at_event_seq".to_owned(), json!(seq));
            }
        }
        self.append_artifact_registration_event(
            session_id,
            payload,
            origin_event_seq,
            origin_run_id,
        )
    }

    /// Events with `seq > cursor`, oldest first, at most one page.
    pub fn read_session_attachment(
        &self,
        session_id: &str,
        attachment_id: &str,
    ) -> Result<SessionAttachmentData, HostError> {
        if !valid_id(session_id) || !valid_id(attachment_id) {
            return Err(HostError::Invalid);
        }
        let dir = self.session_dir(session_id)?;
        let Some(attachments_dir) = ensure_safe_attachments_dir(&dir, false)? else {
            return Err(HostError::NotFound);
        };
        for (ext, mime) in ATTACHMENT_WHITELIST {
            let candidate = attachments_dir.join(format!("{attachment_id}.{ext}"));
            let meta = match fs::symlink_metadata(&candidate) {
                Ok(meta) => meta,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err.into()),
            };
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err(HostError::Invalid);
            }
            let file = fs::File::open(&candidate)?;
            let mut bytes =
                Vec::with_capacity((meta.len() as usize).min(MAX_ATTACHMENT_BINARY_BYTES));
            file.take(MAX_ATTACHMENT_BINARY_BYTES as u64 + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() > MAX_ATTACHMENT_BINARY_BYTES || !image_bytes_match_mime(&bytes, mime) {
                return Err(HostError::Invalid);
            }
            return Ok(SessionAttachmentData {
                mime_type: mime.to_owned(),
                data_base64: STANDARD.encode(&bytes),
            });
        }
        Err(HostError::NotFound)
    }

    pub fn stream_poll(&self, session_id: &str, cursor: u64) -> Result<StreamPage, HostError> {
        let dir = self.session_dir(session_id)?;
        let snapshot_at_ms = current_now_ms();
        let (active_run_id, abort_generation, timed_out_run) = {
            let live = lock(&self.live);
            let mut active = (None, 0u64, None);
            if let Some((rid, run)) = live
                .iter()
                .filter(|(_, run)| {
                    run.session_id == session_id && !run.force_sealed.load(Ordering::Acquire)
                })
                .max_by_key(|(_, run)| run.session_epoch)
            {
                let mut timed_out = None;
                // Skip watchdog while parked on user review or while a tool/plan
                // step holds an active execution guard with its own timeout.
                if run.parked.is_none() && !run.turn_guard.is_tool_or_plan_in_flight() {
                    match run.turn_guard.evaluate_watchdog() {
                        crate::turn_guard::WatchdogState::Healthy => {}
                        crate::turn_guard::WatchdogState::SoftStalled => {
                            // Never emit terminal kind="error" for non-terminal soft stall;
                            // latch once per stall window for diagnostics.
                            let _ = run.turn_guard.claim_soft_stall_notification();
                        }
                        crate::turn_guard::WatchdogState::HardTimedOut => {
                            run.turn_guard.trigger_hard_cancel();
                            run.cancel.cancel();
                            if run.turn_guard.claim_hard_timeout_notification() {
                                timed_out = Some(rid.clone());
                            }
                        }
                    }
                }
                active = (Some(rid.clone()), run.abort_fence.generation(), timed_out);
            }
            active
        };
        if let Some(timeout_run_id) = timed_out_run {
            let _ = self.append_event(
                session_id,
                "error",
                json!({
                    "run_id": timeout_run_id,
                    "code": "run_watchdog_timeout",
                    "status": "cancelled",
                    "message_zh": "当前运行长时间无响应，已自动触发终止",
                }),
            );
        }
        let files = lock(&self.files);
        let (last_seq, truncate_epoch) = files
            .get(session_id)
            .map(|st| (st.last_seq, st.truncate_epoch))
            .unwrap_or((0, 0));
        let mut events = Vec::new();
        for line in BufReader::new(fs::File::open(dir.join("events.jsonl"))?).lines() {
            let event: StreamEvent = serde_json::from_str(&line?)?;
            if event.seq > cursor {
                events.push(event);
                if events.len() == POLL_PAGE {
                    break;
                }
            }
        }
        let effective_last_seq = last_seq.max(events.last().map_or(cursor, |event| event.seq));
        Ok(StreamPage {
            cursor: events.last().map_or(cursor, |event| event.seq),
            events,
            ledger: Some(crate::ledger::SessionLedgerMeta {
                session_id: session_id.to_owned(),
                last_seq: effective_last_seq,
                truncate_epoch,
                server_snapshot_at_ms: snapshot_at_ms,
                tombstoned_ids: Vec::new(),
                active_run_id,
                abort_generation,
            }),
        })
    }

    fn load_resume_checkpoint(&self, session_id: &str) -> Option<ResumeCheckpoint> {
        let dir = self.session_dir(session_id).ok()?;
        let _files = lock(&self.files);
        let bytes = fs::read(dir.join("resume_checkpoint.json")).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn save_resume_checkpoint_for_run(
        &self,
        session_id: &str,
        run_epoch: u64,
        truncated: &AtomicBool,
        cp: &ResumeCheckpoint,
    ) {
        if truncated.load(Ordering::Acquire) {
            return;
        }
        let Ok(dir) = self.session_dir(session_id) else {
            return;
        };
        let Ok(val) = serde_json::to_value(cp) else {
            return;
        };
        let Ok(safe) = run::safe_value(&val) else {
            return;
        };
        let Ok(bytes) = serde_json::to_vec_pretty(&safe) else {
            return;
        };
        let files = lock(&self.files);
        if truncated.load(Ordering::Acquire)
            || files.get(session_id).map_or(0, |st| st.truncate_epoch) != run_epoch
        {
            return;
        }
        let tmp = dir.join("resume_checkpoint.json.tmp");
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(tmp, dir.join("resume_checkpoint.json"));
        }
    }

    fn clear_resume_checkpoint_for_run(
        &self,
        session_id: &str,
        run_epoch: u64,
        truncated: &AtomicBool,
    ) {
        if truncated.load(Ordering::Acquire) {
            return;
        }
        if let Ok(dir) = self.session_dir(session_id) {
            let files = lock(&self.files);
            if truncated.load(Ordering::Acquire)
                || files.get(session_id).map_or(0, |st| st.truncate_epoch) != run_epoch
            {
                return;
            }
            let _ = fs::remove_file(dir.join("resume_checkpoint.json"));
        }
    }

    pub fn send(
        self: &Arc<Self>,
        session_id: &str,
        text: &str,
        context: SendContext,
    ) -> Result<String, HostError> {
        let text = text.trim();
        if (text.is_empty() && context.attachments.is_empty())
            || text.chars().count() > MAX_TEXT_CHARS
            || context.attachments.len() > MAX_ATTACHMENTS
        {
            return Err(HostError::Invalid);
        }
        // Contract validation and re-sanitization happen before any run, file
        // or Store side effect: an invalid or oversized snapshot is refused
        // without creating a run, a directory or a row.
        let (passive_insar_block, passive_knowledge_block) = match context.insar_context.as_ref() {
            Some(snapshot) => {
                snapshot.validate().map_err(|_| HostError::Invalid)?;
                let sanitized = context_sanitize::sanitize_insar_context(snapshot)
                    .map_err(|_| HostError::Invalid)?;
                let block = context_sanitize::passive_context_block(&sanitized);
                // WS4 wiring: the sanitized snapshot routes at most two skills
                // plus public docs index hits into a separate read-only block.
                // It is reference only and authorizes nothing.
                let knowledge = insar_knowledge::knowledge_reference_block(&sanitized.value)
                    .map(|reference| reference.block);
                (Some(block), knowledge)
            }
            None => (None, None),
        };
        let non_attachment_ctx = SendContext {
            aoi: context.aoi.clone(),
            time_range: context.time_range.clone(),
            source: context.source.clone(),
            model: context.model.clone(),
            attachments: Vec::new(),
            insar_context: context.insar_context.clone(),
        };
        if serde_json::to_vec(&non_attachment_ctx)?.len() > MAX_CONTEXT_BYTES {
            return Err(HostError::Invalid);
        }
        let max_total = if context.attachments.is_empty() {
            MAX_CONTEXT_BYTES
        } else {
            MAX_CONTEXT_WITH_ATTACHMENTS_BYTES
        };
        if serde_json::to_vec(&context)?.len() > max_total {
            return Err(HostError::Invalid);
        }
        for att in &context.attachments {
            if att.attachment_id.is_some() {
                return Err(HostError::Invalid);
            }
            let kind = att.kind.trim();
            if !matches!(kind, "image" | "text" | "file")
                || att.name.trim().is_empty()
                || att.name.chars().count() > 256
            {
                return Err(HostError::Invalid);
            }
            if kind == "image" {
                let raw = att.data_base64.as_deref().ok_or(HostError::Invalid)?;
                if insar_agent_model::privacy::normalize_image_attachment(&att.mime_type, raw)
                    .is_none()
                {
                    return Err(HostError::Invalid);
                }
            } else if let Some(ref content) = att.text_content {
                if content.chars().count() > MAX_TEXT_ATTACHMENT_INPUT_CHARS {
                    return Err(HostError::Invalid);
                }
            }
        }
        let mut summary = self.load_session(session_id)?;
        let run_id = self.new_id("run");
        let cancel = CancellationToken::new();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let abort_fence = Arc::new(crate::ledger::AbortWriteFence::new(0));
        let turn_guard = Arc::new(crate::turn_guard::TurnExecutionGuard::with_defaults(
            Arc::clone(&cancel_flag),
            Arc::clone(&abort_fence),
        ));
        let steer_queue = Arc::new(crate::steer::SteerQueue::new(Arc::clone(&turn_guard)));
        let force_sealed = Arc::new(AtomicBool::new(false));
        let shared_writer: SharedRunWriter = Arc::new(Mutex::new(None));
        let truncated = Arc::new(AtomicBool::new(false));
        let cancel_tasks_on_truncate = Arc::new(AtomicBool::new(false));
        let worker_done = Arc::new((Mutex::new(0usize), Condvar::new()));
        let run_dir = self.root.join("agent").join("runs").join(&run_id);
        let send_guard = WorkerDoneGuard::acquire(&worker_done, &truncated, &run_dir);
        let run_epoch = self.current_session_epoch(session_id);
        // Busy check and registration are one critical section, so two
        // concurrent sends cannot both pass the check while a model opens.
        // If the session only has a run parked on an unapproved card, hold it
        // aside without cancelling/expiring it yet: only supersede after
        // `begin_run` succeeds (model open + RunWriter start), so transient
        // model/auth/timeout errors never wipe a still-valid pending plan.
        let superseded: Vec<(String, Live<S>)> = {
            // Run registration is serialized with GC promotion/deletion: a
            // GC decision either sees this run (and skips) or this send sees
            // the marker and fails before a run exists.
            let _lifecycle = lock(&self.lifecycle);
            let mut live = lock(&self.live);
            if live
                .values()
                .any(|run| run.session_id == session_id && run.parked.is_none())
            {
                return Err(HostError::Busy);
            }
            let popped = Self::take_parked_for_session_defer_cancel_locked(&mut live, session_id);
            live.insert(
                run_id.clone(),
                Live {
                    session_id: session_id.to_owned(),
                    registered_at_ms: unix_epoch_ms(),
                    session_epoch: run_epoch,
                    cancel: cancel.clone(),
                    cancel_flag: Arc::clone(&cancel_flag),
                    abort_fence: Arc::clone(&abort_fence),
                    turn_guard: Arc::clone(&turn_guard),
                    steer_queue: Arc::clone(&steer_queue),
                    force_sealed: Arc::clone(&force_sealed),
                    writer: Arc::clone(&shared_writer),
                    truncated: Arc::clone(&truncated),
                    cancel_tasks_on_truncate: Arc::clone(&cancel_tasks_on_truncate),
                    worker_done: Arc::clone(&worker_done),
                    run_dir,
                    parked: None,
                },
            );
            popped
        };
        let superseded_slot = Mutex::new(superseded);
        if let Some(fast_outcome) = self.try_local_status_fast_path(
            &run_id,
            &mut summary,
            text,
            &context,
            run_epoch,
            &truncated,
            &force_sealed,
            &shared_writer,
            &cancel,
            &superseded_slot,
        ) {
            match fast_outcome {
                Ok(()) => {
                    lock(&self.live).remove(&run_id);
                    drop(send_guard);
                    self.announce_activity(&[session_id]);
                    return Ok(run_id);
                }
                Err(error) => {
                    lock(&self.live).remove(&run_id);
                    let remaining = std::mem::take(&mut *lock(&superseded_slot));
                    self.restore_deferred_parked(remaining);
                    drop(send_guard);
                    self.announce_activity(&[session_id]);
                    return Err(error);
                }
            }
        }
        match self.begin_run(
            &run_id,
            &mut summary,
            text,
            context,
            passive_insar_block,
            passive_knowledge_block,
            run_epoch,
            truncated,
            cancel_tasks_on_truncate,
            cancel_flag,
            force_sealed,
            shared_writer,
            &cancel,
            worker_done,
            Arc::clone(&steer_queue),
            &superseded_slot,
        ) {
            Ok(state) => {
                let remaining = std::mem::take(&mut *lock(&superseded_slot));
                for (_, mut entry) in remaining {
                    entry.cancel_flag.store(true, Ordering::Release);
                    entry.cancel.cancel();
                    if let Some(parked) = entry.parked.take() {
                        self.finalize_superseded_parked(parked, "plan_superseded_by_new_turn");
                    }
                }
                let s_id = state.session_id.clone();
                let r_id = state.run_id.clone();
                let s_epoch = state.session_epoch;
                let s_trunc = Arc::clone(&state.truncated);
                self.spawn_guarded_worker(s_id, r_id, s_epoch, s_trunc, send_guard, move |host| {
                    host.drive(state, cancel);
                });
                self.announce_activity(&[session_id]);
                Ok(run_id)
            }
            Err(error) => {
                lock(&self.live).remove(&run_id);
                let remaining = std::mem::take(&mut *lock(&superseded_slot));
                self.restore_deferred_parked(remaining);
                drop(send_guard);
                // Another announcement may have counted the placeholder
                // while the model opened; say it is gone.
                self.announce_activity(&[session_id]);
                Err(error)
            }
        }
    }

    /// The session's earlier runs for the next model request: user text,
    /// assistant text and conclusion or error code from the session's events,
    /// facts from each run record (`history::messages` digests them). A run
    /// record that cannot be read leaves that run without facts.
    fn load_turn_messages(&self, run_id: &str) -> Option<Vec<Message>> {
        if !valid_id(run_id) {
            return None;
        }
        let path = self
            .root
            .join("agent")
            .join("runs")
            .join(run_id)
            .join("turn_messages.json");
        let bytes = fs::read(path).ok()?;
        let msgs: Vec<Message> = serde_json::from_slice(&bytes).ok()?;
        if msgs.len() < 2
            || msgs.first().map(|m| m.role.as_str()) != Some("user")
            || msgs.last().map(|m| m.role.as_str()) != Some("assistant")
            || msgs.last().is_some_and(|m| m.content.trim().is_empty())
            || validate_turn_messages_safe(&msgs).is_err()
        {
            return None;
        }
        Some(msgs)
    }

    fn persist_turn_messages(
        &self,
        run_id: &str,
        checkpoint: &Checkpoint,
        turn_start_msg_index: usize,
        initial_user_msg: Option<&Message>,
        closing_assistant: Option<&str>,
    ) {
        if !valid_id(run_id) {
            return;
        }
        let raw_slice = checkpoint
            .messages
            .get(turn_start_msg_index..)
            .unwrap_or(&[]);
        let mut turn_msgs: Vec<Message> = if !raw_slice.is_empty() {
            raw_slice.to_vec()
        } else if let Some(u) = initial_user_msg {
            vec![u.clone()]
        } else {
            return;
        };
        turn_msgs = turn_msgs
            .into_iter()
            .map(downgrade_user_multimodal)
            .collect();
        sanitize_incomplete_tool_tail(&mut turn_msgs);
        if turn_msgs.first().map(|m| m.role.as_str()) != Some("user") {
            return;
        }
        let clean_closing = closing_assistant.map(|text| {
            let trimmed = without_think(text).trim().to_owned();
            if trimmed.is_empty() {
                "（已完成）".to_owned()
            } else {
                trimmed
            }
        });
        if let Some(last) = turn_msgs.last_mut().filter(|m| m.role == "assistant") {
            if let Some(closing) = clean_closing {
                if last.content.trim().is_empty() {
                    last.content = closing;
                } else if last.content.trim() != closing {
                    last.content = format!("{}\n\n{}", last.content.trim_end(), closing);
                }
            } else if last.content.trim().is_empty() {
                last.content = "[上一轮未完成]".to_owned();
            }
        } else {
            turn_msgs.push(Message {
                role: "assistant".into(),
                content: clean_closing.unwrap_or_else(|| "[上一轮未完成]".to_owned()),
            });
        }
        let scrubbed = outbound::messages(&turn_msgs);
        if validate_turn_messages_safe(&scrubbed).is_err() {
            return;
        }
        let dir = self.root.join("agent").join("runs").join(run_id);
        if !dir.is_dir() {
            return;
        }
        let Ok(bytes) = serde_json::to_vec(&scrubbed) else {
            return;
        };
        let tmp = dir.join("turn_messages.json.tmp");
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(tmp, dir.join("turn_messages.json"));
        }
    }

    fn load_compaction(&self, session_id: &str) -> Option<SessionCompaction> {
        let dir = self.session_dir(session_id).ok()?;
        let _files = lock(&self.files);
        let bytes = fs::read(dir.join("compaction.json")).ok()?;
        let parsed: SessionCompaction = serde_json::from_slice(&bytes).ok()?;
        if parsed.summary_messages.len() != 2
            || parsed.summary_messages[0].role != "user"
            || parsed.summary_messages[1].role != "assistant"
            || parsed.summary_messages[1].content.trim().is_empty()
            || validate_turn_messages_safe(&parsed.summary_messages).is_err()
        {
            return None;
        }
        Some(parsed)
    }

    fn save_compaction(&self, session_id: &str, compaction: &SessionCompaction) {
        let Ok(dir) = self.session_dir(session_id) else {
            return;
        };
        if validate_turn_messages_safe(&compaction.summary_messages).is_err() {
            return;
        }
        let Ok(bytes) = serde_json::to_vec(compaction) else {
            return;
        };
        let _files = lock(&self.files);
        let tmp = dir.join("compaction.json.tmp");
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(tmp, dir.join("compaction.json"));
        }
    }

    fn load_session_toolsets(&self, session_id: &str) -> Option<BTreeSet<String>> {
        let dir = self.session_dir(session_id).ok()?;
        let _files = lock(&self.files);
        let bytes = fs::read(dir.join("toolset_state.json")).ok()?;
        let parsed: SessionToolsetState = serde_json::from_slice(&bytes).ok()?;
        Some(parsed.active_toolsets)
    }

    fn save_session_toolsets_for_run(
        &self,
        session_id: &str,
        run_epoch: u64,
        truncated: &AtomicBool,
        toolsets: &BTreeSet<String>,
    ) {
        if truncated.load(Ordering::Acquire) {
            return;
        }
        let Ok(dir) = self.session_dir(session_id) else {
            return;
        };
        let state = SessionToolsetState {
            active_toolsets: toolsets.clone(),
        };
        let Ok(bytes) = serde_json::to_vec(&state) else {
            return;
        };
        let files = lock(&self.files);
        if truncated.load(Ordering::Acquire)
            || files.get(session_id).map_or(0, |st| st.truncate_epoch) != run_epoch
        {
            return;
        }
        let tmp = dir.join("toolset_state.json.tmp");
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(tmp, dir.join("toolset_state.json"));
        }
    }

    fn session_dir_has_web_activity_fail_closed(dir: &Path) -> bool {
        use std::io::BufRead;
        let path = dir.join("events.jsonl");
        let file = match fs::File::open(&path) {
            Ok(f) => f,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return false,
            Err(_) => return true, // fail closed if retained stream cannot be read
        };
        let mut pending_web_calls = std::collections::HashSet::<(String, String)>::new();
        for line in std::io::BufReader::new(file).lines() {
            let Ok(line) = line else {
                return true;
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(event) = serde_json::from_str::<StreamEvent>(trimmed) else {
                return true; // fail closed on unreadable/corrupted event record
            };
            if event.kind != "tool_round" {
                continue;
            }
            let tool_id = event
                .payload
                .get("tool_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !matches!(tool_id, "web_search" | "web_fetch") {
                continue;
            }
            let run_id = event
                .payload
                .get("run_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let call_id = event
                .payload
                .get("call_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let status = event
                .payload
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("");
            let explicit_no_contact = event
                .payload
                .get("remote_contacted")
                .and_then(Value::as_bool)
                == Some(false);
            if status == "running" {
                pending_web_calls.insert((run_id, call_id));
            } else if status == "failed" && explicit_no_contact {
                pending_web_calls.remove(&(run_id, call_id));
            } else {
                // Any completed or contacted web exposure is strictly irreversible.
                return true;
            }
        }
        !pending_web_calls.is_empty()
    }

    fn load_session_web_taint(&self, session_id: &str) -> bool {
        let Ok(dir) = self.session_dir(session_id) else {
            return true;
        };
        let _files = lock(&self.files);
        let path = dir.join(WEB_TAINT_STATE_FILE);
        match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<SessionWebTaintState>(&bytes) {
                Ok(state) if state.web_tainted => true,
                Ok(_) => Self::session_dir_has_web_activity_fail_closed(&dir),
                Err(_) => true, // corrupted taint file -> fail closed
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                Self::session_dir_has_web_activity_fail_closed(&dir)
            }
            Err(_) => true, // unreadable taint file -> fail closed
        }
    }

    fn save_session_web_taint_for_run(
        &self,
        session_id: &str,
        run_epoch: u64,
        truncated: &AtomicBool,
        tainted: bool,
    ) -> Result<(), String> {
        if truncated.load(Ordering::Acquire) {
            return Ok(());
        }
        let dir = self
            .session_dir(session_id)
            .map_err(|_| "WEB_TAINT_PERSIST_FAILED: session directory unavailable".to_owned())?;
        let state = SessionWebTaintState {
            web_tainted: tainted,
        };
        let bytes = serde_json::to_vec(&state)
            .map_err(|e| format!("WEB_TAINT_PERSIST_FAILED: serialize error: {e}"))?;
        let files = lock(&self.files);
        if truncated.load(Ordering::Acquire)
            || files.get(session_id).map_or(0, |st| st.truncate_epoch) != run_epoch
        {
            return Ok(());
        }
        let tmp = dir.join(WEB_TAINT_STATE_TMP_FILE);
        fs::write(&tmp, bytes)
            .map_err(|e| format!("WEB_TAINT_PERSIST_FAILED: write failed: {e}"))?;
        fs::rename(&tmp, dir.join(WEB_TAINT_STATE_FILE))
            .map_err(|e| format!("WEB_TAINT_PERSIST_FAILED: rename failed: {e}"))?;
        Ok(())
    }

    fn load_session_verified_admin_codes(&self, session_id: &str) -> LoadedAdminVerification {
        let Ok(dir) = self.session_dir(session_id) else {
            return LoadedAdminVerification::default();
        };
        let _files = lock(&self.files);
        let Ok(bytes) = fs::read(dir.join(VERIFIED_ADMIN_CODES_FILE)) else {
            return LoadedAdminVerification::default();
        };
        let Ok(parsed) = serde_json::from_slice::<SessionVerifiedAdminCodesState>(&bytes) else {
            return LoadedAdminVerification::default();
        };
        if parsed.policy_version != VERIFIED_ADMIN_CODES_POLICY_VERSION {
            return LoadedAdminVerification::default();
        }
        let pending_at_capacity = parsed.pending.len() >= MAX_VERIFIED_ADMIN_CODES;
        let mut loaded = LoadedAdminVerification {
            pending_overflow: parsed.pending_overflow || pending_at_capacity,
            ..LoadedAdminVerification::default()
        };
        for raw in parsed.codes.into_iter().take(MAX_VERIFIED_ADMIN_CODES) {
            if let Some(code) = normalize_admin_code(&raw) {
                if loaded.codes.len() >= MAX_VERIFIED_ADMIN_CODES {
                    break;
                }
                loaded.codes.insert(code);
            }
        }
        for (raw, name) in parsed.pending.into_iter().take(MAX_VERIFIED_ADMIN_CODES) {
            if let Some(code) = normalize_admin_code(&raw) {
                if loaded.pending.len() >= MAX_VERIFIED_ADMIN_CODES {
                    loaded.pending_overflow = true;
                    break;
                }
                loaded.pending.insert(code, name);
            }
        }
        loaded
    }

    fn save_session_verified_admin_codes_for_run(
        &self,
        session_id: &str,
        run_epoch: u64,
        truncated: &AtomicBool,
        codes: &std::collections::HashSet<String>,
        pending: &std::collections::HashMap<String, String>,
        pending_overflow: bool,
    ) {
        if truncated.load(Ordering::Acquire) {
            return;
        }
        let Ok(dir) = self.session_dir(session_id) else {
            return;
        };
        let mut clean: Vec<String> = codes
            .iter()
            .filter_map(|code| normalize_admin_code(code))
            .collect();
        clean.sort();
        clean.dedup();
        if clean.len() > MAX_VERIFIED_ADMIN_CODES {
            clean.truncate(MAX_VERIFIED_ADMIN_CODES);
        }
        let mut clean_pending: std::collections::BTreeMap<String, String> = pending
            .iter()
            .filter_map(|(code, name)| normalize_admin_code(code).map(|code| (code, name.clone())))
            .collect();
        let pending_overflow = pending_overflow || clean_pending.len() >= MAX_VERIFIED_ADMIN_CODES;
        if clean_pending.len() > MAX_VERIFIED_ADMIN_CODES {
            while clean_pending.len() > MAX_VERIFIED_ADMIN_CODES {
                clean_pending.pop_last();
            }
        }
        let state = SessionVerifiedAdminCodesState {
            policy_version: VERIFIED_ADMIN_CODES_POLICY_VERSION,
            codes: clean,
            pending: clean_pending,
            pending_overflow,
        };
        let Ok(value) = serde_json::to_value(&state) else {
            return;
        };
        let Ok(safe) = run::safe_value(&value) else {
            return;
        };
        let Ok(bytes) = serde_json::to_vec(&safe) else {
            return;
        };
        let files = lock(&self.files);
        if truncated.load(Ordering::Acquire)
            || files.get(session_id).map_or(0, |st| st.truncate_epoch) != run_epoch
        {
            return;
        }
        let tmp = dir.join(VERIFIED_ADMIN_CODES_TMP_FILE);
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(tmp, dir.join(VERIFIED_ADMIN_CODES_FILE));
        }
    }

    fn load_earlier_messages_with_envelope(
        &self,
        session_id: &str,
        run_ids: &[String],
        base_system_prompt: &str,
        envelope: Option<&crate::compaction::PinnedContextEnvelope>,
    ) -> (Vec<Message>, usize, BTreeSet<String>) {
        if run_ids.is_empty() {
            return (Vec::new(), 0, BTreeSet::new());
        }
        let (compacted_prefix_len, mut summary_messages, mut compacted_toolsets) = self
            .load_compaction(session_id)
            .filter(|c| {
                !c.compacted_run_ids.is_empty()
                    && c.compacted_run_ids.len() <= run_ids.len()
                    && run_ids.starts_with(&c.compacted_run_ids)
            })
            .map_or((0usize, Vec::new(), BTreeSet::new()), |c| {
                (
                    c.compacted_run_ids.len(),
                    c.summary_messages,
                    c.compacted_toolsets,
                )
            });

        let uncompacted_ids = &run_ids[compacted_prefix_len..];
        let mut uncompacted_turns: Vec<Vec<Message>> = vec![Vec::new(); uncompacted_ids.len()];
        let mut missing_indices = Vec::new();
        for (idx, rid) in uncompacted_ids.iter().enumerate() {
            if let Some(msgs) = self.load_turn_messages(rid) {
                uncompacted_turns[idx] = msgs;
            } else {
                missing_indices.push(idx);
            }
        }
        if !missing_indices.is_empty() {
            let missing_ids: Vec<String> = missing_indices
                .iter()
                .map(|&idx| uncompacted_ids[idx].clone())
                .collect();
            let mut legacy_turns = self.earlier_turns(session_id, &missing_ids);
            for turn in &mut legacy_turns {
                self.load_turn_record(turn);
            }
            for &idx in &missing_indices {
                let rid = &uncompacted_ids[idx];
                if let Some(turn) = legacy_turns.iter().find(|t| &t.run_id == rid) {
                    uncompacted_turns[idx] = history::single_turn_legacy_messages(turn);
                }
            }
        }

        let summary_chars: usize = summary_messages
            .iter()
            .map(|m| m.content.chars().count())
            .sum();
        let turn_chars: Vec<usize> = uncompacted_turns
            .iter()
            .map(|msgs| msgs.iter().map(|m| m.content.chars().count()).sum())
            .collect();
        let total_chars = summary_chars + turn_chars.iter().sum::<usize>();
        let non_empty_turns = usize::from(!summary_messages.is_empty())
            + uncompacted_turns.iter().filter(|m| !m.is_empty()).count();
        let history_turns_count = if non_empty_turns > 0 {
            run_ids.len()
        } else {
            0
        };

        let is_cold_session = lock(&self.warm_sessions).insert(session_id.to_owned());
        let decision = {
            let mut guards = lock(&self.compaction_guards);
            let guard = guards
                .entry(session_id.to_owned())
                .or_insert_with(|| crate::compaction::ContextCompactionGuard::new(128_000));
            guard.evaluate(
                base_system_prompt,
                envelope,
                &summary_messages,
                &uncompacted_turns,
            )
        };
        let should_compact_by_chars = total_chars > history::APPEND_HISTORY_COMPACT_TRIGGER_CHARS;

        if matches!(
            decision,
            crate::compaction::CompactionDecision::NoAction { .. }
        ) && !should_compact_by_chars
        {
            // Apply the 25% cold-replay cap ONLY on genuine cold-start session
            // hydration — never on warm live `send()` turns (which would drop
            // history without a summary and break KV prompt-cache stability).
            if is_cold_session && compacted_prefix_len == 0 && uncompacted_turns.len() > 1 {
                let replayed = {
                    let guards = lock(&self.compaction_guards);
                    guards
                        .get(session_id)
                        .map(|g| g.apply_cold_replay_cap(&uncompacted_turns))
                };
                if let Some(capped_turns) = replayed {
                    if capped_turns.len() < uncompacted_turns.len() {
                        let mut out = summary_messages;
                        for msgs in capped_turns {
                            out.extend(msgs);
                        }
                        return (out, history_turns_count, compacted_toolsets);
                    }
                }
            }
            let mut out = summary_messages;
            for msgs in uncompacted_turns {
                out.extend(msgs);
            }
            return (out, history_turns_count, compacted_toolsets);
        }

        if matches!(
            decision,
            crate::compaction::CompactionDecision::CircuitOpen { .. }
        ) && !should_compact_by_chars
        {
            let mut out = summary_messages;
            for msgs in uncompacted_turns {
                out.extend(msgs);
            }
            return (out, history_turns_count, compacted_toolsets);
        }

        let clip_budget_tokens = match decision {
            crate::compaction::CompactionDecision::ClipOversizedInPlace {
                budget_tokens, ..
            } => Some(budget_tokens),
            _ => None,
        };
        let mut kept_start = match decision {
            crate::compaction::CompactionDecision::Compact { keep_start, .. }
                if !should_compact_by_chars =>
            {
                keep_start
            }
            crate::compaction::CompactionDecision::ClipOversizedInPlace { .. }
                if !should_compact_by_chars =>
            {
                0
            }
            _ => {
                let mut ks = uncompacted_turns.len();
                let mut kept_chars = 0usize;
                for idx in (0..uncompacted_turns.len()).rev() {
                    let tc = turn_chars[idx];
                    if tc == 0 && ks == uncompacted_turns.len() {
                        ks = idx;
                        continue;
                    }
                    let must_keep_latest = ks == uncompacted_turns.len()
                        || uncompacted_turns[ks..].iter().all(Vec::is_empty);
                    if must_keep_latest
                        || kept_chars + tc <= history::APPEND_HISTORY_COMPACT_TARGET_CHARS
                    {
                        kept_chars += tc;
                        ks = idx;
                    } else {
                        break;
                    }
                }
                ks
            }
        };
        if kept_start > uncompacted_turns.len() {
            kept_start = uncompacted_turns.len();
        }

        if kept_start == 0 {
            // Single uncompacted turn (or empty tail) alone exceeds trigger: trim it in place
            // honoring `ClipOversizedInPlace::budget_tokens` rather than hardcoding 96k chars.
            let char_fallback_budget = history::APPEND_HISTORY_COMPACT_TRIGGER_CHARS
                .saturating_sub(summary_chars)
                .max(16_000);
            let budget = match clip_budget_tokens {
                Some(tokens) => ((tokens as f64) * 3.2)
                    .floor()
                    .max(512.0)
                    .min(char_fallback_budget as f64) as usize,
                None => char_fallback_budget,
            };
            for msgs in &mut uncompacted_turns {
                if !msgs.is_empty() {
                    let _ = crate::compaction::clip_oversized_turn_70_30(msgs, budget);
                    clip_oversized_single_turn(msgs, budget);
                }
            }
            let mut out = summary_messages;
            for msgs in uncompacted_turns {
                out.extend(msgs);
            }
            return (out, history_turns_count, compacted_toolsets);
        }

        let before_tokens = crate::compaction::estimate_text_tokens(base_system_prompt)
            + envelope
                .map(|e| crate::compaction::estimate_text_tokens(&e.render_block()))
                .unwrap_or(0)
            + crate::compaction::estimate_turn_tokens(&summary_messages)
            + uncompacted_turns
                .iter()
                .map(|t| crate::compaction::estimate_turn_tokens(t))
                .sum::<usize>();
        let started_event = crate::compaction::ContextCompactionGuard::build_status_event(
            crate::compaction::CompactionPhase::Started,
            before_tokens,
            before_tokens,
            kept_start,
            envelope,
            None,
        );
        let _ = self.append_event(
            session_id,
            "compaction_status",
            serde_json::to_value(&started_event).unwrap_or_else(|_| json!({})),
        );

        for msgs in &uncompacted_turns[..kept_start] {
            compacted_toolsets.extend(collect_toolsets_from_messages(msgs));
        }
        let to_compact_ids: Vec<String> = uncompacted_ids[..kept_start].to_vec();
        let mut newly_compacted_turns = self.earlier_turns(session_id, &to_compact_ids);
        for turn in &mut newly_compacted_turns {
            self.load_turn_record(turn);
            compacted_toolsets.extend(detect_toolsets_from_text(&turn.user));
        }
        let prior_assistant_digest = summary_messages
            .get(1)
            .filter(|m| m.role == "assistant")
            .map(|m| m.content.as_str());
        let total_compacted_turns = compacted_prefix_len + kept_start;
        let raw_summary = history::build_compaction_summary_pair(
            total_compacted_turns,
            prior_assistant_digest,
            &newly_compacted_turns,
        );
        let scrubbed_summary = outbound::messages(&raw_summary);
        if validate_turn_messages_safe(&scrubbed_summary).is_ok() {
            let compaction = SessionCompaction {
                compacted_run_ids: run_ids[..total_compacted_turns].to_vec(),
                summary_messages: scrubbed_summary.clone(),
                compacted_toolsets: compacted_toolsets.clone(),
            };
            self.save_compaction(session_id, &compaction);
            self.invalidate_history_parse_cache(session_id);
            summary_messages = scrubbed_summary;
        }
        let summary_chars_after: usize = summary_messages
            .iter()
            .map(|m| m.content.chars().count())
            .sum();
        let mut tail_turns = uncompacted_turns.split_off(kept_start);
        let tail_chars: usize = tail_turns
            .iter()
            .flatten()
            .map(|m| m.content.chars().count())
            .sum();
        if summary_chars_after + tail_chars > history::APPEND_HISTORY_COMPACT_TRIGGER_CHARS {
            let budget = history::APPEND_HISTORY_COMPACT_TRIGGER_CHARS
                .saturating_sub(summary_chars_after)
                .max(16_000);
            for msgs in &mut tail_turns {
                if !msgs.is_empty() {
                    clip_oversized_single_turn(msgs, budget);
                }
            }
        }
        let mut out = summary_messages;
        for msgs in tail_turns {
            out.extend(msgs);
        }
        let after_tokens = crate::compaction::estimate_text_tokens(base_system_prompt)
            + envelope
                .map(|e| crate::compaction::estimate_text_tokens(&e.render_block()))
                .unwrap_or(0)
            + crate::compaction::estimate_turn_tokens(&out);
        let done_event = crate::compaction::ContextCompactionGuard::build_status_event(
            crate::compaction::CompactionPhase::Completed,
            before_tokens,
            after_tokens,
            kept_start,
            envelope,
            None,
        );
        let _ = self.append_event(
            session_id,
            "compaction_status",
            serde_json::to_value(&done_event).unwrap_or_else(|_| json!({})),
        );
        (out, history_turns_count, compacted_toolsets)
    }

    fn earlier_turns(&self, session_id: &str, run_ids: &[String]) -> Vec<history::Turn> {
        let mut turns: Vec<(String, history::Turn)> = run_ids
            .iter()
            .map(|id| (id.clone(), history::Turn::default()))
            .collect();
        if let Ok(dir) = self.session_dir(session_id) {
            let _files = lock(&self.files);
            if let Ok(file) = fs::File::open(dir.join("events.jsonl")) {
                for line in BufReader::new(file).lines().map_while(Result::ok) {
                    let Ok(event) = serde_json::from_str::<StreamEvent>(&line) else {
                        continue;
                    };
                    let run_id = event.payload.get("run_id").and_then(Value::as_str);
                    let Some((_, turn)) =
                        turns.iter_mut().find(|(id, _)| Some(id.as_str()) == run_id)
                    else {
                        continue;
                    };
                    let field = |key: &str| {
                        event
                            .payload
                            .get(key)
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    };
                    match (event.kind.as_str(), field("role").as_deref()) {
                        ("message", Some("user")) => {
                            let raw_text = field("text").unwrap_or_default();
                            if raw_text.trim().is_empty()
                                && event
                                    .payload
                                    .pointer("/context/attachments")
                                    .and_then(Value::as_array)
                                    .is_some_and(|a| !a.is_empty())
                            {
                                turn.user = "[附带图片或文件]".to_owned();
                            } else {
                                turn.user = raw_text;
                            }
                        }
                        ("message", Some("assistant")) => turn.assistant.extend(field("text")),
                        ("conclusion", _) => turn.conclusion = field("text"),
                        ("progress_card", _)
                            if field("code")
                                .as_deref()
                                .is_some_and(|c| c.starts_with("plan_superseded")) =>
                        {
                            turn.error = field("code");
                        }
                        ("error", _) => turn.error = field("code"),
                        _ => {}
                    }
                }
            }
        }
        turns
            .into_iter()
            .filter(|(_, turn)| !turn.user.trim().is_empty())
            .map(|(run_id, mut turn)| {
                turn.run_id = run_id;
                turn
            })
            .collect()
    }

    /// Reads one earlier turn's run record and the batches it names; called
    /// by `history::messages_loading` only for the turns the budget reaches.
    fn load_turn_record(&self, turn: &mut history::Turn) {
        turn.events = run::read_trace(&self.root.join("agent").join("runs").join(&turn.run_id))
            .unwrap_or_default();
        let named = history::named_batches(&turn.events);
        // #22 B slice 2: the digest needs the products the record actually
        // names (the read items) plus, for a batch the run froze but never
        // read, its newest products. Both stay bounded: the named ids come
        // from the record itself, and the unread case reads one page (at
        // most 250) instead of the whole frozen candidate array.
        let named_ids = history::named_items(&turn.events);
        turn.batches = self
            .service
            .with_store(|store| {
                named
                    .iter()
                    .filter_map(|batch_id| {
                        let header = store.load_batch_header(batch_id).ok()??;
                        let mut items: Vec<serde_json::Value> = store
                            .load_batch_candidate_items(
                                batch_id,
                                &named_ids.get(batch_id).cloned().unwrap_or_default(),
                            )
                            .ok()
                            .flatten()?
                            .into_iter()
                            .filter_map(|item| serde_json::to_value(item).ok())
                            .collect();
                        if items.is_empty() {
                            items = store
                                .load_batch_candidate_page(
                                    batch_id,
                                    0,
                                    insar_store::MAX_WORKBENCH_PAGE_SIZE,
                                )
                                .ok()?
                                .items
                                .into_iter()
                                .filter_map(|item| serde_json::to_value(item).ok())
                                .collect();
                        }
                        Some((header.batch_id, items))
                    })
                    .collect()
            })
            .unwrap_or_default();
    }

    /// Executes an unambiguous read-only local status query directly against
    /// `UnifiedApplication` with zero LLM invocation, recording the trace and
    /// user/assistant events identically to a normal completed turn.
    ///
    /// Returns `None` whenever the prompt does not strictly match or the local
    /// read-only query is unavailable, leaving zero side effects so `send`
    /// falls through cleanly to `begin_run`.
    #[allow(clippy::too_many_arguments)]
    fn try_local_status_fast_path(
        &self,
        run_id: &str,
        summary: &mut SessionSummary,
        text: &str,
        context: &SendContext,
        run_epoch: u64,
        truncated: &Arc<AtomicBool>,
        force_sealed: &Arc<AtomicBool>,
        shared_writer: &SharedRunWriter,
        cancel: &CancellationToken,
        superseded_slot: &Mutex<Vec<(String, Live<S>)>>,
    ) -> Option<Result<(), HostError>> {
        if !context.attachments.is_empty()
            || context.aoi.is_some()
            || message_dir::extract(text).is_some()
            || extract_message_file(text).is_some()
            || is_resume_prompt(text)
        {
            return None;
        }
        let kind = classify_local_status_fast_path(text)?;
        let session_id = summary.session_id.clone();
        if self.is_run_stale(&session_id, run_epoch, truncated) || cancel.is_cancelled() {
            return Some(Err(HostError::NotFound));
        }

        // Read-only probe BEFORE creating any run record or mutating session state.
        let raw_summary = match kind {
            LocalStatusFastPathKind::TaskOverview => self.service.application_task_overview(),
            LocalStatusFastPathKind::CredentialReadiness => {
                self.service.application_account_session_statuses()
            }
            LocalStatusFastPathKind::ServiceReadiness => {
                self.service.application_service_readiness()
            }
        }
        .ok()?;
        let safe_summary = project_local_status_fast_path_summary(kind, &raw_summary);

        let row = AgentRunRow {
            run_id: run_id.to_owned(),
            session_id: session_id.clone(),
            origin: "in_app".into(),
            client_label: None,
            started_at: now_run(),
            ended_at: None,
            status: "running".into(),
            model_route: Some("local_status_readonly".into()),
            catalog_version: 1,
            catalog_sha256: catalog_sha256(),
            app_version: env!("CARGO_PKG_VERSION").into(),
            source_commit: "desktop".into(),
            store_revision_start: 0,
            store_revision_end: None,
            record_dir: format!("agent/runs/{run_id}"),
            trace_sha256: None,
            reproduces_run_id: None,
            reasoning_off_refused: false,
            truncated: false,
            usage_prompt: None,
            usage_completion: None,
        };
        let run_writer = match self.service.with_store(|store| {
            if self.session_gone(&session_id)
                || self.is_run_stale(&session_id, run_epoch, truncated)
            {
                return Err(HostError::NotFound);
            }
            Ok(RunWriter::start(&self.root, store, &row)?)
        }) {
            Ok(Ok(w)) => w,
            Ok(Err(err)) => return Some(Err(err)),
            Err(err) => return Some(Err(err)),
        };
        {
            let mut guard = lock(shared_writer);
            if force_sealed.load(Ordering::Acquire) {
                drop(guard);
                let _ = self
                    .service
                    .with_store(|store| run_writer.finish(store, run_id, "failed", &now_run(), 0));
                return Some(Err(HostError::NotFound));
            }
            *guard = Some(run_writer);
        }

        // Helper guaranteeing the SQLite `agent_runs` row is NEVER left orphaned
        // in `status = "running"` on any mid-flight error after `RunWriter::start`.
        let seal_writer = |status: &str| -> Result<(), HostError> {
            let mut writer_guard = lock(shared_writer);
            if force_sealed.load(Ordering::Acquire) {
                return Err(HostError::NotFound);
            }
            let Some(run_writer) = writer_guard.take() else {
                return Err(HostError::NotFound);
            };
            force_sealed.store(true, Ordering::Release);
            let finish_res = self
                .service
                .with_store(|store| run_writer.finish(store, run_id, status, &now_run(), 0));
            drop(writer_guard);
            match finish_res {
                Ok(Ok(_)) => Ok(()),
                Ok(Err(err)) => Err(HostError::from(err)),
                Err(err) => Err(err),
            }
        };

        let body_res: Result<(), HostError> = (|| {
            let trace_res = Self::with_shared_writer(shared_writer, force_sealed, |w| {
                w.append(
                    "request",
                    &json!({
                        "chars": text.chars().count(),
                        "has_aoi": false,
                        "attachment_count": 0,
                        "fast_path": "local_status_readonly",
                        "local_status_kind": kind.as_str(),
                        "tool_count": 1,
                    }),
                )?;
                w.append(
                    "tool_call",
                    &json!({
                        "tool_id": kind.tool_id(),
                        "version": 1,
                        "tier": "read",
                        "input": {},
                        "fast_path": "local_status_readonly",
                    }),
                )?;
                w.append(
                    "tool_result",
                    &json!({
                        "tool_id": kind.tool_id(),
                        "summary": safe_summary,
                        "observed_at": now(),
                        "source": "local_status_readonly",
                    }),
                )
            });
            match trace_res {
                None => return Err(HostError::NotFound),
                Some(Err(err)) => return Err(HostError::from(err)),
                Some(Ok(_)) => {}
            }

            {
                let files = lock(&self.files);
                if truncated.load(Ordering::Acquire)
                    || files.get(&session_id).map_or(0, |st| st.truncate_epoch) != run_epoch
                {
                    return Err(HostError::NotFound);
                }
                let mut current = self.load_session(&session_id)?;
                current.run_ids.push(run_id.to_owned());
                current.updated_at = now();
                self.save_session(&current)?;
                *summary = current;
            }

            let superseded_now = std::mem::take(&mut *lock(superseded_slot));
            for (_, mut entry) in superseded_now {
                entry.cancel_flag.store(true, Ordering::Release);
                entry.cancel.cancel();
                if let Some(parked) = entry.parked.take() {
                    self.finalize_superseded_parked(parked, "plan_superseded_by_new_turn");
                }
            }

            let persisted_context = SendContext {
                aoi: None,
                time_range: context.time_range.clone(),
                source: context.source.clone(),
                model: context.model.clone(),
                attachments: Vec::new(),
                insar_context: None,
            };
            self.append_event_for_run(
                &session_id,
                run_epoch,
                truncated,
                "message",
                json!({"role": "user", "run_id": run_id, "text": text, "context": persisted_context}),
            )?;

            let prefer_english = text.is_ascii();
            let reply_text =
                format_local_status_fast_path_reply(kind, &safe_summary, prefer_english);
            self.append_event_for_run(
                &session_id,
                run_epoch,
                truncated,
                "message",
                json!({
                    "role": "assistant",
                    "run_id": run_id,
                    "text": reply_text,
                    "context": null,
                    "fast_path": "local_status_readonly",
                }),
            )?;
            Ok(())
        })();

        match body_res {
            Ok(()) => Some(seal_writer("completed")),
            Err(err) => {
                let _ = seal_writer("failed");
                Some(Err(err))
            }
        }
    }

    /// Opens the model (system credential read) and the run record for a run
    /// whose placeholder is already registered.
    #[allow(clippy::too_many_arguments)]
    fn begin_run(
        &self,
        run_id: &str,
        summary: &mut SessionSummary,
        text: &str,
        context: SendContext,
        passive_insar_block: Option<String>,
        passive_knowledge_block: Option<String>,
        run_epoch: u64,
        truncated: Arc<AtomicBool>,
        cancel_tasks_on_truncate: Arc<AtomicBool>,
        cancel_flag: Arc<AtomicBool>,
        force_sealed: Arc<AtomicBool>,
        shared_writer: SharedRunWriter,
        cancel: &CancellationToken,
        worker_done: Arc<(Mutex<usize>, Condvar)>,
        steer_queue: Arc<crate::steer::SteerQueue>,
        superseded_slot: &Mutex<Vec<(String, Live<S>)>>,
    ) -> Result<RunState<S>, HostError> {
        let session_id = summary.session_id.clone();
        if self.is_run_stale(&session_id, run_epoch, &truncated) || cancel.is_cancelled() {
            return Err(HostError::NotFound);
        }
        let run_dir = self.root.join("agent").join("runs").join(run_id);
        // W3g: a directory named in the message is taken out before anything
        // is built for the model, which sees a placeholder instead.
        let (message_dir, outbound_text) = match message_dir::extract(text) {
            Some((dir, scrubbed)) => (Some(dir), scrubbed),
            None => (None, text.to_owned()),
        };
        let (message_file, outbound_text) = match extract_message_file(text) {
            Some((path, _)) => {
                let raw = path.to_string_lossy().into_owned();
                (
                    Some(path),
                    outbound_text.replace(&raw, MESSAGE_FILE_PLACEHOLDER),
                )
            }
            None => (None, outbound_text),
        };
        // Earlier turns of this session, read before this message is added.
        let pre_sys_prompt = match self.service.application_extension_system_prompt() {
            Some(ext) if !ext.trim().is_empty() => format!("{SYSTEM_PROMPT}\n{ext}"),
            _ => SYSTEM_PROMPT.to_owned(),
        };
        let pre_toolsets = self.load_session_toolsets(&session_id).unwrap_or_default();
        let pre_envelope = self.build_pinned_envelope_for_session(summary, &pre_toolsets);
        let (earlier, history_turns_count, compacted_toolsets) = self
            .load_earlier_messages_with_envelope(
                &session_id,
                &summary.run_ids,
                &pre_sys_prompt,
                pre_envelope.as_ref(),
            );
        let resumed_from = if is_resume_prompt(text) {
            self.load_resume_checkpoint(&session_id)
                .filter(|cp| !cp.answer_delivered)
        } else {
            self.clear_resume_checkpoint_for_run(&session_id, run_epoch, &truncated);
            None
        };
        let insar_diagnostic_focus = passive_insar_block.is_some();
        let casual_fast_path = !insar_diagnostic_focus
            && earlier.is_empty()
            && context.attachments.is_empty()
            && resumed_from.is_none()
            && !outbound_text.trim().is_empty()
            && is_pure_casual_greeting(&outbound_text);
        let has_images = context
            .attachments
            .iter()
            .any(|attachment| attachment.kind.trim() == "image")
            || earlier
                .iter()
                .any(|message| insar_agent_model::message_has_images(&message.content));
        let opened = self.models.open_for_turn_with_attachments(
            &session_id,
            context.model.as_ref(),
            casual_fast_path,
            has_images,
        )?;
        if self.is_run_stale(&session_id, run_epoch, &truncated)
            || cancel.is_cancelled()
            || cancel_flag.load(Ordering::Acquire)
        {
            return Err(HostError::NotFound);
        }
        let active_toolsets = if casual_fast_path {
            BTreeSet::new()
        } else {
            let stored_toolsets = self.load_session_toolsets(&session_id);
            let mut set = stored_toolsets.clone().unwrap_or_else(|| {
                let mut reconstructed = compacted_toolsets;
                reconstructed
                    .extend(self.collect_toolsets_from_messages_cached(&session_id, &earlier));
                reconstructed
            });
            set.extend(detect_toolsets_from_text(text));
            if let Some(ref cp) = resumed_from {
                set.extend(detect_toolsets_from_text(&cp.original_user_goal));
            }
            if stored_toolsets.as_ref() != Some(&set) && !set.is_empty() {
                self.save_session_toolsets_for_run(&session_id, run_epoch, &truncated, &set);
            }
            set
        };
        let row = AgentRunRow {
            run_id: run_id.to_owned(),
            session_id: session_id.clone(),
            origin: "in_app".into(),
            client_label: None,
            started_at: now_run(),
            ended_at: None,
            status: "running".into(),
            model_route: Some(opened.route.clone()),
            catalog_version: 1,
            catalog_sha256: catalog_sha256(),
            app_version: env!("CARGO_PKG_VERSION").into(),
            source_commit: "desktop".into(),
            store_revision_start: 0,
            store_revision_end: None,
            record_dir: format!("agent/runs/{run_id}"),
            trace_sha256: None,
            reproduces_run_id: None,
            reasoning_off_refused: false,
            truncated: false,
            usage_prompt: None,
            usage_completion: None,
        };
        let pre_turn_ws = self.ensure_workspace_state_initialized(&session_id);
        let pre_turn_aoi = pre_turn_ws
            .as_ref()
            .map(|ws| ws.working_aoi.clone())
            .unwrap_or_else(|_| json!({"state": "none"}));
        let pre_turn_ws_snapshot = pre_turn_ws
            .as_ref()
            .map(|ws| {
                json!({
                    "active_batch_id": ws.active_batch_id,
                    "active_resource_id": ws.active_resource_id,
                    "active_batch_revision": ws.active_batch_revision,
                })
            })
            .unwrap_or(Value::Null);
        let resolved_context_aoi = context.aoi.as_ref().map(|ctx_aoi| {
            let is_working_ref = ctx_aoi
                .get("geometry")
                .and_then(Value::as_object)
                .is_some_and(|g| {
                    g.len() == 1 && g.get("ref").and_then(Value::as_str) == Some(aoi::WORKING_REF)
                });
            if is_working_ref {
                if let Some(work_geom) = aoi::geometry(&pre_turn_aoi) {
                    let mut hydrated = ctx_aoi.clone();
                    if let Some(obj) = hydrated.as_object_mut() {
                        obj.insert("geometry".to_owned(), Value::Object(work_geom.clone()));
                    }
                    return hydrated;
                }
            }
            ctx_aoi.clone()
        });
        let run_writer = self.service.with_store(|store| {
            if self.session_gone(&session_id)
                || self.is_run_stale(&session_id, run_epoch, &truncated)
            {
                return Err(HostError::NotFound);
            }
            Ok(RunWriter::start(&self.root, store, &row)?)
        })??;
        {
            let mut guard = lock(&shared_writer);
            if force_sealed.load(Ordering::Acquire) {
                return Err(HostError::NotFound);
            }
            *guard = Some(run_writer);
        }
        let prepared = (|| -> Result<(Checkpoint, usize, Option<Message>, u64), HostError> {
            // The trace keeps sizes, not user prose that may embed local paths;
            // a directory taken from the message is named by its salted hash.
            let mut request = json!({
                "chars": text.chars().count(),
                "has_aoi": resolved_context_aoi.is_some(),
                "attachment_count": context.attachments.len(),
            });
            if let Some(dir) = &message_dir {
                request["message_dir_sha256"] = json!(path_digest(run_id, dir));
            }
            if let Some(file) = &message_file {
                request["message_file_sha256"] =
                    json!(path_digest(run_id, &file.to_string_lossy()));
            }
            // Sizes only: what history went with this message.
            request["history_turns"] = json!(history_turns_count);
            request["history_chars"] = json!(earlier
                .iter()
                .map(|message| message.content.chars().count())
                .sum::<usize>());
            if casual_fast_path {
                request["fast_path"] = json!("casual_greeting");
                request["tool_count"] = json!(0);
            }
            Self::with_shared_writer(&shared_writer, &force_sealed, |w| {
                w.append("request", &request)
            })
            .ok_or(HostError::NotFound)??;
            // Re-read under the files lock: a mode set while the model opened
            // must not be overwritten by the summary loaded before.
            {
                let files = lock(&self.files);
                if truncated.load(Ordering::Acquire)
                    || files.get(&session_id).map_or(0, |st| st.truncate_epoch) != run_epoch
                {
                    return Err(HostError::NotFound);
                }
                let mut current = self.load_session(&session_id)?;
                current.run_ids.push(run_id.to_owned());
                current.updated_at = now();
                if let Some(dir) = message_dir
                    .as_deref()
                    .filter(|dir| permission::valid_output_dir(dir))
                {
                    current.remembered_output_dir = Some(dir.to_owned());
                }
                self.save_session(&current)?;
                *summary = current;
            }
            struct PreparedImageWrite {
                safe_name: String,
                norm_mime: String,
                ext: &'static str,
                norm_b64: String,
                bytes: Vec<u8>,
                size_bytes: Option<u64>,
                att_id: String,
            }
            enum PreparedAttachment {
                Image(PreparedImageWrite),
                Text(SendAttachment),
            }
            let mut outbound_images: Vec<Value> = Vec::new();
            let mut outbound_text_attachments: Vec<String> = Vec::new();
            let mut prepared_items: Vec<PreparedAttachment> =
                Vec::with_capacity(context.attachments.len());
            let mut revert_attachments: Vec<SendAttachment> =
                Vec::with_capacity(context.attachments.len());
            for att in &context.attachments {
                let safe_name = history::outbound_text(
                    att.name
                        .rsplit(['/', '\\'])
                        .next()
                        .unwrap_or(&att.name)
                        .trim(),
                );
                let safe_name = if safe_name.is_empty() {
                    "attachment".to_owned()
                } else {
                    safe_name
                };
                if att.kind.trim() == "image" {
                    let raw_b64 = att.data_base64.as_deref().ok_or(HostError::Invalid)?;
                    let (norm_mime, norm_b64) =
                        insar_agent_model::privacy::normalize_image_attachment(
                            &att.mime_type,
                            raw_b64,
                        )
                        .ok_or(HostError::Invalid)?;
                    let ext = attachment_ext_for_mime(&norm_mime).ok_or(HostError::Invalid)?;
                    let bytes = STANDARD.decode(&norm_b64).map_err(|_| HostError::Invalid)?;
                    if bytes.len() > MAX_ATTACHMENT_BINARY_BYTES
                        || !image_bytes_match_mime(&bytes, &norm_mime)
                    {
                        return Err(HostError::Invalid);
                    }
                    outbound_images.push(json!({
                        "mime_type": norm_mime,
                        "data_base64": norm_b64,
                    }));
                    prepared_items.push(PreparedAttachment::Image(PreparedImageWrite {
                        safe_name: safe_name.clone(),
                        norm_mime: norm_mime.clone(),
                        ext,
                        norm_b64: norm_b64.clone(),
                        bytes,
                        size_bytes: att.size_bytes,
                        att_id: self.new_id("att"),
                    }));
                    revert_attachments.push(SendAttachment {
                        kind: "image".to_owned(),
                        name: safe_name,
                        mime_type: norm_mime,
                        data_base64: Some(norm_b64),
                        text_content: None,
                        size_bytes: att.size_bytes,
                        attachment_id: None,
                    });
                } else {
                    let snippet = att
                        .text_content
                        .as_deref()
                        .map(outbound::redact_words)
                        .unwrap_or_default();
                    let mime = history::outbound_text(att.mime_type.trim());
                    if !snippet.trim().is_empty() {
                        outbound_text_attachments.push(format!(
                            "[附件：{safe_name} ({mime})]\n{}",
                            clip_summary_text(&snippet, MAX_TEXT_ATTACHMENT_OUTBOUND_CHARS)
                        ));
                    } else {
                        outbound_text_attachments.push(format!("[附件：{safe_name} ({mime})]"));
                    }
                    prepared_items.push(PreparedAttachment::Text(SendAttachment {
                        kind: att.kind.trim().to_owned(),
                        name: safe_name.clone(),
                        mime_type: mime.clone(),
                        data_base64: None,
                        text_content: (!snippet.is_empty())
                            .then(|| clip_summary_text(&snippet, 4096)),
                        size_bytes: att.size_bytes,
                        attachment_id: None,
                    }));
                    revert_attachments.push(SendAttachment {
                        kind: att.kind.trim().to_owned(),
                        name: safe_name,
                        mime_type: mime,
                        data_base64: None,
                        text_content: att.text_content.clone(),
                        size_bytes: att.size_bytes,
                        attachment_id: None,
                    });
                }
            }
            let session_dir = self.sessions_dir().join(&session_id);
            let mut written_paths: Vec<PathBuf> = Vec::new();
            let write_images_res: Result<Vec<SendAttachment>, HostError> = (|| {
                let has_images = prepared_items
                    .iter()
                    .any(|item| matches!(item, PreparedAttachment::Image(_)));
                let attachments_dir = if has_images {
                    let files = lock(&self.files);
                    if self.session_gone(&session_id)
                        || truncated.load(Ordering::Acquire)
                        || files.get(&session_id).map_or(0, |st| st.truncate_epoch) != run_epoch
                    {
                        return Err(HostError::NotFound);
                    }
                    ensure_safe_attachments_dir(&session_dir, true)?
                } else {
                    None
                };
                let mut persisted = Vec::with_capacity(prepared_items.len());
                for item in prepared_items {
                    match item {
                        PreparedAttachment::Image(img) => {
                            let dir = attachments_dir.as_ref().ok_or(HostError::Invalid)?;
                            let tmp_path = dir.join(format!("{}.{}.tmp", img.att_id, img.ext));
                            let final_path = dir.join(format!("{}.{}", img.att_id, img.ext));
                            {
                                let files = lock(&self.files);
                                if self.session_gone(&session_id)
                                    || truncated.load(Ordering::Acquire)
                                    || files.get(&session_id).map_or(0, |st| st.truncate_epoch)
                                        != run_epoch
                                {
                                    return Err(HostError::NotFound);
                                }
                                let write_res = (|| -> Result<(), HostError> {
                                    let mut file = OpenOptions::new()
                                        .write(true)
                                        .create_new(true)
                                        .open(&tmp_path)?;
                                    file.write_all(&img.bytes)?;
                                    file.sync_data()?;
                                    drop(file);
                                    fs::rename(&tmp_path, &final_path)?;
                                    Ok(())
                                })();
                                if let Err(err) = write_res {
                                    let _ = fs::remove_file(&tmp_path);
                                    return Err(err);
                                }
                                written_paths.push(final_path);
                            }
                            let keep_b64 = (img.norm_b64.len()
                                <= MAX_PERSISTED_ATTACHMENT_BASE64_BYTES)
                                .then_some(img.norm_b64);
                            persisted.push(SendAttachment {
                                kind: "image".to_owned(),
                                name: img.safe_name,
                                mime_type: img.norm_mime,
                                data_base64: keep_b64,
                                text_content: None,
                                size_bytes: img.size_bytes,
                                attachment_id: Some(img.att_id),
                            });
                        }
                        PreparedAttachment::Text(text_att) => persisted.push(text_att),
                    }
                }
                Ok(persisted)
            })();
            let persisted_attachments = match write_images_res {
                Ok(list) => list,
                Err(err) => {
                    cleanup_written_attachments(&session_dir, &written_paths);
                    return Err(err);
                }
            };
            let persisted_context = SendContext {
                aoi: context.aoi.clone(),
                time_range: context.time_range.clone(),
                source: context.source.clone(),
                model: context.model.clone(),
                attachments: persisted_attachments,
                // The passive process snapshot is never persisted as a user
                // bubble: it only lives in the model request for this turn.
                insar_context: None,
            };
            // Finalize deferred parked plans immediately before emitting the
            // new turn's user message event so supersession precedes the new
            // turn in stream order while leaving pending plans intact on any
            // earlier open/auth/transient error.
            let superseded_now = std::mem::take(&mut *lock(superseded_slot));
            for (_, mut entry) in superseded_now {
                entry.cancel_flag.store(true, Ordering::Release);
                entry.cancel.cancel();
                if let Some(parked) = entry.parked.take() {
                    self.finalize_superseded_parked(parked, "plan_superseded_by_new_turn");
                }
            }
            let user_seq = match self.append_event_for_run(
                &session_id,
                run_epoch,
                &truncated,
                "message",
                json!({"role":"user","run_id":run_id,"text":text,"context":persisted_context}),
            ) {
                Ok(seq) if seq > 0 => seq,
                Ok(_) => {
                    cleanup_written_attachments(&session_dir, &written_paths);
                    return Err(HostError::NotFound);
                }
                Err(err) => {
                    cleanup_written_attachments(&session_dir, &written_paths);
                    return Err(err);
                }
            };
            self.save_turn_snapshot_for_run(
                &session_id,
                run_epoch,
                &truncated,
                user_seq,
                &pre_turn_aoi,
                &pre_turn_ws_snapshot,
            );
            self.save_turn_attachments_for_run(
                &session_id,
                run_epoch,
                &truncated,
                user_seq,
                &revert_attachments,
            );
            // The model gets the AOI's name, bbox, area and a reference, never
            // its geometry; search steps name it as {"ref":"context_aoi"}.
            let context_line = serde_json::to_string(&json!({
                "intent_mode": "passive_workspace_snapshot",
                "aoi": resolved_context_aoi.as_ref().map(aoi::context_summary),
                "time_range": context.time_range,
                "source": context.source,
            }))?;
            let base_sys_prompt = if casual_fast_path {
                CASUAL_SYSTEM_PROMPT.to_owned()
            } else {
                match self.service.application_extension_system_prompt() {
                    Some(ext) if !ext.trim().is_empty() => format!("{SYSTEM_PROMPT}\n{ext}"),
                    _ => SYSTEM_PROMPT.to_owned(),
                }
            };
            let rendered_envelope_epoch = self.envelope_epoch.load(Ordering::Acquire);
            let sys_prompt = if let Some(envelope) =
                self.build_pinned_envelope_for_session(summary, &active_toolsets)
            {
                envelope.append_to_system_prompt(&base_sys_prompt)
            } else {
                history::append_pinned_constraints_to_system_prompt(
                    &base_sys_prompt,
                    &summary.pinned_constraints,
                )
            };
            let mut messages = vec![Message {
                role: "system".into(),
                content: sys_prompt,
            }];
            // The structured process snapshot is a separate, read-only
            // system/developer aid. It is sanitized again here (the backend
            // never trusts the desktop payload), it never joins the user
            // body, and it grants no write, paid-call or delete permission.
            // Already validated and sanitized by `send` before any side
            // effect; the block is read-only and states that it authorizes
            // nothing.
            if let Some(block) = passive_insar_block {
                messages.push(Message {
                    role: "system".into(),
                    content: block,
                });
            }
            // WS4: routed skill bodies and public docs index hits are a second
            // read-only system block. Like the passive block, it is never part
            // of the user body and grants no write, paid-call or delete
            // permission; online search stays disabled (offline stub only).
            if let Some(reference) = passive_knowledge_block {
                messages.push(Message {
                    role: "system".into(),
                    content: reference,
                });
            }
            messages.extend(earlier);
            let turn_start_msg_index = messages.len();
            let mut user_body = if outbound_text.is_empty() && !context.attachments.is_empty() {
                "请结合附带的图片或文件内容进行分析与回答。".to_owned()
            } else {
                outbound_text
            };
            if !outbound_text_attachments.is_empty() {
                user_body.push_str("\n\n");
                user_body.push_str(&outbound_text_attachments.join("\n\n"));
            }
            let has_workspace_context = resolved_context_aoi.is_some()
                || context.time_range.is_some()
                || context.source.is_some();
            if !casual_fast_path || has_workspace_context {
                user_body.push_str("\n\n[context] ");
                user_body.push_str(&context_line);
            }
            if let Some(ref cp) = resumed_from {
                user_body.push_str("\n\n");
                user_body.push_str(&format_resume_checkpoint_block(cp));
            }
            if outbound_images.is_empty() {
                messages.push(Message {
                    role: "user".into(),
                    content: user_body,
                });
            } else {
                messages.push(Message {
                    role: "user_multimodal".into(),
                    content: json!({
                        "text": user_body,
                        "images": outbound_images,
                    })
                    .to_string(),
                });
            }
            let initial_user_msg = messages.last().cloned();
            Ok((
                Checkpoint::new(messages),
                turn_start_msg_index,
                initial_user_msg,
                rendered_envelope_epoch,
            ))
        })();
        let (checkpoint, turn_start_msg_index, initial_user_msg, rendered_envelope_epoch) =
            match prepared {
                Ok(prepared) => prepared,
                Err(error) => {
                    // The run row exists: seal it rather than leave it running
                    // (or remove the orphaned row cleanly if truncated mid-prepare).
                    if truncated.load(Ordering::Acquire) {
                        let _ = self
                            .service
                            .with_store(|store| store.delete_agent_run(run_id));
                    } else {
                        let mut guard = lock(&shared_writer);
                        if !force_sealed.load(Ordering::Acquire) {
                            if let Some(writer) = guard.take() {
                                force_sealed.store(true, Ordering::Release);
                                let _ = self.service.with_store(|store| {
                                    writer.finish(store, run_id, "failed", &now_run(), 0)
                                });
                            }
                        }
                    }
                    return Err(error);
                }
            };
        let admin_verification = self.load_session_verified_admin_codes(&session_id);
        let web_tainted = self.load_session_web_taint(&session_id);
        let workspace_generation = self.session_workspace_generation(&session_id);
        Ok(RunState {
            run_id: run_id.to_owned(),
            session_id,
            route: opened.route,
            model: opened.model,
            executor: Executor::new(HostPort::new_isolated(self.service.clone())),
            writer: shared_writer,
            checkpoint,
            turn_start_msg_index,
            initial_user_msg,
            active_toolsets,
            local: LocalContext {
                aoi: resolved_context_aoi,
                message_dir,
                message_file,
                user_text: text.to_owned(),
                resumed_from,
            },
            origin: "in_app",
            circuit_breaker: SearchCircuitBreaker::default(),
            consecutive_failures: 0,
            verified_admin_codes: admin_verification.codes,
            verified_admin_names: std::collections::HashMap::new(),
            pending_admin_candidates: admin_verification.pending,
            pending_admin_overflow: admin_verification.pending_overflow,
            retrieval_question_state: insar_core::decision_axes::RetrievalQuestionState::Unasked,
            resolved_retrieval_axes: BTreeSet::new(),
            goal_manifest: None,
            web_tainted,
            source_ledger: crate::web::SourceLedger::new(),
            casual_fast_path,
            insar_diagnostic_focus,
            session_epoch: run_epoch,
            workspace_generation,
            truncated,
            cancel_tasks_on_truncate,
            cancel_flag,
            force_sealed,
            worker_done,
            run_dir,
            steer_queue,
            envelope_epoch: rendered_envelope_epoch,
        })
    }

    fn drive(self: &Arc<Self>, state: RunState<S>, cancel: CancellationToken) {
        #[derive(Default)]
        struct StepStreamBuf {
            step: Option<u64>,
            text: String,
            thinking: String,
            text_scrubber: history::StreamingDeltaScrubber,
            thinking_scrubber: history::StreamingDeltaScrubber,
            started_at_ms: Option<u64>,
            thinking_ms: Option<u64>,
            thinking_started: bool,
            thinking_ended: bool,
        }

        struct RunFinalizeGuard<S, M>
        where
            S: UnifiedApplication + StoreAccess + Clone + Sync + 'static,
            M: ModelSource + 'static,
        {
            host: Arc<AgentHost<S, M>>,
            session_id: String,
            run_id: String,
            session_epoch: u64,
            truncated: Arc<AtomicBool>,
            buffer: Arc<Mutex<StepStreamBuf>>,
            current_step: Arc<AtomicU64>,
            cancel: CancellationToken,
            cancel_flag: Arc<AtomicBool>,
            force_sealed: Arc<AtomicBool>,
            finalized: Arc<AtomicBool>,
        }

        impl<S, M> Drop for RunFinalizeGuard<S, M>
        where
            S: UnifiedApplication + StoreAccess + Clone + Sync + 'static,
            M: ModelSource + 'static,
        {
            fn drop(&mut self) {
                if self.truncated.load(Ordering::Acquire)
                    || self.force_sealed.load(Ordering::Acquire)
                {
                    return;
                }
                {
                    let mut buf = lock(&self.buffer);
                    if buf.thinking_started && !buf.thinking_ended {
                        let step_idx = buf
                            .step
                            .unwrap_or_else(|| self.current_step.load(Ordering::Relaxed));
                        let clean = history::outbound_text(&buf.thinking);
                        let thinking_ms = buf
                            .thinking_ms
                            .or_else(|| {
                                buf.started_at_ms
                                    .map(|s| current_now_ms().saturating_sub(s))
                            })
                            .or(Some(0));
                        let _ = self.host.append_event_for_run(
                            &self.session_id,
                            self.session_epoch,
                            &self.truncated,
                            "thinking",
                            json!({
                                "run_id": self.run_id,
                                "step_index": step_idx,
                                "status": "done",
                                "text": clean,
                                "started_at_ms": buf.started_at_ms,
                                "thinking_ms": thinking_ms,
                            }),
                        );
                        buf.thinking_ended = true;
                    }
                }
                if !self.finalized.swap(true, Ordering::AcqRel) {
                    let cancelled =
                        self.cancel.is_cancelled() || self.cancel_flag.load(Ordering::Acquire);
                    let tool_status = if cancelled {
                        "cancelled"
                    } else {
                        "interrupted"
                    };
                    let tool_summary = if cancelled {
                        "工具执行已取消"
                    } else {
                        "工具执行已中断"
                    };
                    self.host.seal_open_stream_events_for_run(
                        &self.session_id,
                        self.session_epoch,
                        &self.truncated,
                        &self.run_id,
                        tool_status,
                        tool_summary,
                    );
                }
            }
        }

        let RunState {
            run_id,
            session_id,
            route,
            model,
            executor,
            writer,
            checkpoint,
            turn_start_msg_index,
            initial_user_msg,
            active_toolsets,
            local,
            origin,
            circuit_breaker,
            consecutive_failures,
            verified_admin_codes,
            verified_admin_names,
            pending_admin_candidates,
            pending_admin_overflow,
            retrieval_question_state,
            resolved_retrieval_axes,
            goal_manifest,
            web_tainted,
            source_ledger,
            casual_fast_path,
            insar_diagnostic_focus,
            session_epoch,
            workspace_generation,
            truncated,
            cancel_tasks_on_truncate,
            cancel_flag,
            force_sealed,
            worker_done,
            run_dir,
            steer_queue,
            envelope_epoch,
        } = state;
        let _drive_guard = WorkerDoneGuard::acquire(&worker_done, &truncated, &run_dir);
        let current_step = Arc::new(AtomicU64::new(checkpoint.steps as u64));
        let buffer = Arc::new(Mutex::new(StepStreamBuf::default()));
        let finalize_finalized = Arc::new(AtomicBool::new(false));
        let _finalize_guard = RunFinalizeGuard {
            host: Arc::clone(self),
            session_id: session_id.clone(),
            run_id: run_id.clone(),
            session_epoch,
            truncated: Arc::clone(&truncated),
            buffer: Arc::clone(&buffer),
            current_step: Arc::clone(&current_step),
            cancel: cancel.clone(),
            cancel_flag: Arc::clone(&cancel_flag),
            force_sealed: Arc::clone(&force_sealed),
            finalized: Arc::clone(&finalize_finalized),
        };
        if self.is_run_stale(&session_id, session_epoch, &truncated) {
            finalize_finalized.store(true, Ordering::Release);
            return;
        }
        let max_steps = self.max_steps();
        let initial_steps = checkpoint.steps as u64;
        let active_toolsets = Arc::new(Mutex::new(active_toolsets));
        let step_calls = AtomicU64::new(initial_steps);
        let dispatcher = TurnDispatcher {
            inner: Arc::new(TurnDispatcherInner {
                host: Arc::clone(self),
                run_id: run_id.clone(),
                session_id: session_id.clone(),
                run_epoch: session_epoch,
                workspace_generation,
                truncated: Arc::clone(&truncated),
                cancel_tasks_on_truncate: Arc::clone(&cancel_tasks_on_truncate),
                cancel_flag: Arc::clone(&cancel_flag),
                force_sealed: Arc::clone(&force_sealed),
                route: route.clone(),
                executor: Mutex::new(Some(executor)),
                writer: Arc::clone(&writer),
                proposed: Mutex::new(None),
                pending_question: Mutex::new(None),
                local,
                failure: Mutex::new(None),
                circuit_breaker: Mutex::new(circuit_breaker),
                consecutive_failures: AtomicU64::new(u64::from(consecutive_failures)),
                force_wrap_up: std::sync::atomic::AtomicBool::new(consecutive_failures >= 3),
                wrap_up_violations: AtomicU64::new(0),
                current_step: Arc::clone(&current_step),
                max_steps,
                verified_admin_codes: Mutex::new(verified_admin_codes),
                verified_admin_names: Mutex::new(verified_admin_names),
                pending_admin_candidates: Mutex::new(pending_admin_candidates),
                pending_admin_overflow: Mutex::new(pending_admin_overflow),
                retrieval_question_state,
                resolved_retrieval_axes,
                goal_manifest: Mutex::new(goal_manifest),
                read_call_cache: Mutex::new(HashMap::new()),
                active_toolsets: Arc::clone(&active_toolsets),
                pending_vision_messages: Mutex::new(Vec::new()),
                web_tainted: std::sync::atomic::AtomicBool::new(web_tainted),
                preflight_only_web_calls: Mutex::new(std::collections::HashSet::new()),
                source_ledger: Mutex::new(source_ledger),
                casual_fast_path,
            }),
        };
        let close_open_thinking = |buf: &mut StepStreamBuf, step_idx: u64| {
            let tail = buf.thinking_scrubber.flush(&buf.thinking);
            if !tail.is_empty() {
                self.notify_for_run(
                    &session_id,
                    session_epoch,
                    &truncated,
                    AgentHostNotification::LiveDelta {
                        session_id: session_id.clone(),
                        run_id: run_id.clone(),
                        step_index: step_idx,
                        kind: "thinking".into(),
                        delta: tail,
                        started_at_ms: buf.started_at_ms,
                        duration_ms: None,
                    },
                );
            }
            if buf.thinking_started && !buf.thinking_ended {
                let clean = history::outbound_text(&buf.thinking);
                let thinking_ms = buf
                    .thinking_ms
                    .or_else(|| {
                        buf.started_at_ms
                            .map(|s| current_now_ms().saturating_sub(s))
                    })
                    .or(Some(0));
                let _ = self.append_event_for_run(
                    &session_id,
                    session_epoch,
                    &truncated,
                    "thinking",
                    json!({
                        "run_id": run_id,
                        "step_index": step_idx,
                        "status": "done",
                        "text": clean,
                        "started_at_ms": buf.started_at_ms,
                        "thinking_ms": thinking_ms,
                    }),
                );
                buf.thinking_ended = true;
            }
        };
        let emit_step_text = |buf: &mut StepStreamBuf| {
            let text_tail = buf.text_scrubber.flush(&buf.text);
            if !text_tail.is_empty() {
                let step_idx = buf
                    .step
                    .unwrap_or_else(|| current_step.load(Ordering::Relaxed));
                self.notify_for_run(
                    &session_id,
                    session_epoch,
                    &truncated,
                    AgentHostNotification::LiveDelta {
                        session_id: session_id.clone(),
                        run_id: run_id.clone(),
                        step_index: step_idx,
                        kind: "text".into(),
                        delta: text_tail,
                        started_at_ms: None,
                        duration_ms: None,
                    },
                );
            }
            let clean_text = without_think(&buf.text);
            if !clean_text.trim().is_empty() {
                let mut payload = json!({
                    "role": "assistant",
                    "run_id": run_id,
                    "text": clean_text,
                    "context": null,
                });
                let clean_thinking = history::outbound_text(buf.thinking.trim());
                if !clean_thinking.is_empty() {
                    payload["thinking_text"] = json!(clean_thinking);
                    payload["thinking_ms"] = json!(buf.thinking_ms);
                }
                let _ = self.append_event_for_run(
                    &session_id,
                    session_epoch,
                    &truncated,
                    "message",
                    payload,
                );
            }
            buf.text.clear();
        };
        let flush = |buffer: &Mutex<StepStreamBuf>| {
            if self.is_run_stale(&session_id, session_epoch, &truncated)
                || force_sealed.load(Ordering::Acquire)
            {
                return;
            }
            let mut buf = std::mem::take(&mut *lock(buffer));
            let step_idx = buf
                .step
                .unwrap_or_else(|| current_step.load(Ordering::Relaxed));
            if let Some(prev_step) = buf
                .step
                .filter(|&s| s != current_step.load(Ordering::Relaxed))
            {
                close_open_thinking(&mut buf, prev_step);
                buf.text.clear();
                return;
            }
            close_open_thinking(&mut buf, step_idx);
            emit_step_text(&mut buf);
        };
        let tools = if casual_fast_path {
            Vec::new()
        } else {
            let extension_tools = self.service.application_extension_tools();
            let mut all_tools = model_tools();
            if insar_diagnostic_focus {
                // Keep `propose_plan` with an InSAR-scoped `steps.items.anyOf`
                // schema: clear generic download/GIS/MCP base steps first, then
                // add only InSAR/HyP3/Remote-Compute extension plan steps so
                // the wire payload stays lean while preserving `AgentPlanCard`
                // approval for all InSAR side-effect workflows.
                if let Some(plan) = all_tools
                    .iter_mut()
                    .find(|tool| tool.name == "propose_plan")
                {
                    if let Some(steps) = plan
                        .parameters
                        .pointer_mut("/properties/steps/items/anyOf")
                        .and_then(Value::as_array_mut)
                    {
                        steps.retain(|step| {
                            step.pointer("/properties/tool_id/enum/0")
                                .and_then(Value::as_str)
                                .is_some_and(|tid| {
                                    tid.starts_with("insar_")
                                        || tid.starts_with("hyp3_")
                                        || tid.starts_with("remote_compute_")
                                })
                        });
                    }
                }
                let scoped_extensions: Vec<ToolDescription> = extension_tools
                    .iter()
                    .filter(|tool| is_insar_diagnostic_wire_tool(&tool.name))
                    .cloned()
                    .collect();
                add_plannable_extension_plan_steps(&mut all_tools, &scoped_extensions);
                let plan_has_steps = all_tools
                    .iter()
                    .find(|tool| tool.name == "propose_plan")
                    .and_then(|tool| tool.parameters.pointer("/properties/steps/items/anyOf"))
                    .and_then(Value::as_array)
                    .is_some_and(|steps| !steps.is_empty());
                all_tools.extend(scoped_extensions);
                all_tools.retain(|tool| {
                    is_insar_diagnostic_wire_tool(&tool.name)
                        && (tool.name != "propose_plan" || plan_has_steps)
                });
            } else {
                add_plannable_extension_plan_steps(&mut all_tools, &extension_tools);
                all_tools.extend(extension_tools);
            }
            all_tools
        };
        let refused = Mutex::new(None);
        let blocked = Mutex::new(None);
        let live_abort_fence = lock(&self.live)
            .get(&run_id)
            .map(|entry| Arc::clone(&entry.abort_fence));
        let steer_host = Arc::clone(self);
        let steer_session_id = session_id.clone();
        let steer_truncated = Arc::clone(&truncated);
        let steer_fence_cb = live_abort_fence.clone();
        let on_steer_applied = move |payload: Value| {
            if steer_fence_cb
                .as_ref()
                .is_some_and(|fence| !fence.allow_streaming_flush())
            {
                return;
            }
            let _ = steer_host.append_event_for_run(
                &steer_session_id,
                session_epoch,
                &steer_truncated,
                "steer_applied",
                payload,
            );
        };
        let env_host = Arc::clone(self);
        let env_session_id = session_id.clone();
        let env_toolsets = Arc::clone(&active_toolsets);
        let last_envelope_epoch = Arc::new(AtomicU64::new(envelope_epoch));
        let refresh_epoch = Arc::clone(&last_envelope_epoch);
        let on_refresh_envelope = move |sys_msg: &mut Message| {
            let current_epoch = env_host.envelope_epoch.load(Ordering::Acquire);
            if current_epoch == refresh_epoch.swap(current_epoch, Ordering::AcqRel) {
                return;
            }
            let Ok(summary) = env_host.load_session(&env_session_id) else {
                return;
            };
            let toolsets = lock(&env_toolsets).clone();
            let base = sys_msg
                .content
                .split("\n\n## Pinned Workspace Context (Never Compacted)")
                .next()
                .unwrap_or(&sys_msg.content)
                .split("\n\n## Pinned Session Constraints (Never Compacted)")
                .next()
                .unwrap_or(&sys_msg.content)
                .to_owned();
            sys_msg.content = if let Some(envelope) =
                env_host.build_pinned_envelope_for_session(&summary, &toolsets)
            {
                envelope.append_to_system_prompt(&base)
            } else {
                history::append_pinned_constraints_to_system_prompt(
                    &base,
                    &summary.pinned_constraints,
                )
            };
        };
        let usage_host = Arc::clone(self);
        let usage_session_id = session_id.clone();
        let on_usage = move |msgs: &[Message], usage: &insar_agent_model::Usage| {
            let Some(input_tokens) = usage.input_tokens else {
                return;
            };
            let heuristic: usize = msgs
                .iter()
                .map(crate::compaction::estimate_message_tokens)
                .sum();
            let mut guards = lock(&usage_host.compaction_guards);
            let guard = guards
                .entry(usage_session_id.clone())
                .or_insert_with(|| crate::compaction::ContextCompactionGuard::new(128_000));
            guard.calibrate_from_provider_usage(heuristic, input_tokens as usize);
        };
        let outcome = block_on(AgentLoop { max_steps }.run(
            &RecordingModel {
                model: &*model,
                writer: &dispatcher.inner.writer,
                refused: &refused,
                blocked: &blocked,
                step_calls: &step_calls,
                current_step: &current_step,
                max_steps,
                force_wrap_up: &dispatcher.inner.force_wrap_up,
                active_toolsets: &active_toolsets,
                steer_queue: Some(&steer_queue),
                abort_fence: live_abort_fence.as_ref(),
                on_steer_applied: Some(&on_steer_applied),
                on_refresh_envelope: Some(&on_refresh_envelope),
                on_usage: Some(&on_usage),
            },
            &dispatcher,
            &tools,
            checkpoint,
            &cancel,
            |event| {
                if truncated.load(Ordering::Acquire) || force_sealed.load(Ordering::Acquire) {
                    return;
                }
                let step_idx = current_step.load(Ordering::Relaxed);
                match event {
                    ModelEvent::ThinkingStart { started_at_ms } => {
                        {
                            let mut buf = lock(&buffer);
                            if let Some(prev_step) = buf.step.filter(|&s| s != step_idx) {
                                close_open_thinking(&mut buf, prev_step);
                                buf.text.clear();
                            }
                            buf.step = Some(step_idx);
                            buf.thinking.clear();
                            buf.started_at_ms = Some(started_at_ms);
                            buf.thinking_ms = None;
                            buf.thinking_started = true;
                            buf.thinking_ended = false;
                        }
                        let _ = self.append_event_for_run(
                            &session_id,
                            session_epoch,
                            &truncated,
                            "thinking",
                            json!({
                                "run_id": run_id,
                                "step_index": step_idx,
                                "status": "thinking",
                                "text": "",
                                "started_at_ms": started_at_ms,
                                "thinking_ms": null,
                            }),
                        );
                        self.notify_for_run(
                            &session_id,
                            session_epoch,
                            &truncated,
                            AgentHostNotification::LiveDelta {
                                session_id: session_id.clone(),
                                run_id: run_id.clone(),
                                step_index: step_idx,
                                kind: "thinking_start".into(),
                                delta: String::new(),
                                started_at_ms: Some(started_at_ms),
                                duration_ms: None,
                            },
                        );
                    }
                    ModelEvent::ThinkingDelta(delta) => {
                        let _ = self.handle_run_watchdog(&run_id);
                        self.record_run_progress(&run_id);
                        let (safe_delta, started_at_ms) = {
                            let mut buf = lock(&buffer);
                            if let Some(prev_step) = buf.step.filter(|&s| s != step_idx) {
                                close_open_thinking(&mut buf, prev_step);
                                buf.text.clear();
                                buf.thinking.clear();
                                buf.text_scrubber.reset();
                                buf.thinking_scrubber.reset();
                                buf.started_at_ms = None;
                                buf.thinking_ms = None;
                                buf.thinking_started = false;
                                buf.thinking_ended = false;
                            }
                            let buf = &mut *buf;
                            buf.step = Some(step_idx);
                            buf.thinking.push_str(&delta);
                            let safe_delta =
                                buf.thinking_scrubber.push_and_take_delta(&buf.thinking);
                            (safe_delta, buf.started_at_ms)
                        };
                        if !safe_delta.is_empty() {
                            self.notify_for_run(
                                &session_id,
                                session_epoch,
                                &truncated,
                                AgentHostNotification::LiveDelta {
                                    session_id: session_id.clone(),
                                    run_id: run_id.clone(),
                                    step_index: step_idx,
                                    kind: "thinking".into(),
                                    delta: safe_delta,
                                    started_at_ms,
                                    duration_ms: None,
                                },
                            );
                        }
                    }
                    ModelEvent::ThinkingEnd { duration_ms } => {
                        let (clean, tail_delta, started_at_ms, pinned_step) = {
                            let mut buf = lock(&buffer);
                            let buf = &mut *buf;
                            let pinned = buf.step.unwrap_or(step_idx);
                            buf.step = Some(pinned);
                            buf.thinking_ms = Some(duration_ms);
                            buf.thinking_ended = true;
                            let tail = buf.thinking_scrubber.flush(&buf.thinking);
                            (
                                history::outbound_text(&buf.thinking),
                                tail,
                                buf.started_at_ms,
                                pinned,
                            )
                        };
                        if !tail_delta.is_empty() {
                            self.notify_for_run(
                                &session_id,
                                session_epoch,
                                &truncated,
                                AgentHostNotification::LiveDelta {
                                    session_id: session_id.clone(),
                                    run_id: run_id.clone(),
                                    step_index: pinned_step,
                                    kind: "thinking".into(),
                                    delta: tail_delta,
                                    started_at_ms,
                                    duration_ms: None,
                                },
                            );
                        }
                        let _ = self.append_event_for_run(
                            &session_id,
                            session_epoch,
                            &truncated,
                            "thinking",
                            json!({
                                "run_id": run_id,
                                "step_index": pinned_step,
                                "status": "done",
                                "text": clean,
                                "started_at_ms": started_at_ms,
                                "thinking_ms": duration_ms,
                            }),
                        );
                        self.notify_for_run(
                            &session_id,
                            session_epoch,
                            &truncated,
                            AgentHostNotification::LiveDelta {
                                session_id: session_id.clone(),
                                run_id: run_id.clone(),
                                step_index: pinned_step,
                                kind: "thinking_end".into(),
                                delta: String::new(),
                                started_at_ms,
                                duration_ms: Some(duration_ms),
                            },
                        );
                    }
                    ModelEvent::Text(delta) => {
                        let _ = self.handle_run_watchdog(&run_id);
                        self.record_run_progress(&run_id);
                        let safe_delta = {
                            let mut buf = lock(&buffer);
                            if let Some(prev_step) = buf.step.filter(|&s| s != step_idx) {
                                close_open_thinking(&mut buf, prev_step);
                                buf.text.clear();
                                buf.thinking.clear();
                                buf.text_scrubber.reset();
                                buf.thinking_scrubber.reset();
                                buf.started_at_ms = None;
                                buf.thinking_ms = None;
                                buf.thinking_started = false;
                                buf.thinking_ended = false;
                            }
                            let buf = &mut *buf;
                            buf.step = Some(step_idx);
                            buf.text.push_str(&delta);
                            buf.text_scrubber.push_and_take_delta(&buf.text)
                        };
                        if !safe_delta.is_empty() {
                            self.notify_for_run(
                                &session_id,
                                session_epoch,
                                &truncated,
                                AgentHostNotification::LiveDelta {
                                    session_id: session_id.clone(),
                                    run_id: run_id.clone(),
                                    step_index: step_idx,
                                    kind: "text".into(),
                                    delta: safe_delta,
                                    started_at_ms: None,
                                    duration_ms: None,
                                },
                            );
                        }
                    }
                    ModelEvent::ToolCall(_) => {
                        let _ = self.handle_run_watchdog(&run_id);
                        self.record_run_progress(&run_id);
                        flush(&buffer);
                    }
                }
            },
        ));
        let inner = &dispatcher.inner;
        let executor = lock(&inner.executor).take();
        let proposed = lock(&inner.proposed).take();
        let pending_question = lock(&inner.pending_question).take();
        let local = inner.local.clone();
        let failure = lock(&inner.failure).take();
        let circuit_breaker = std::mem::take(&mut *lock(&inner.circuit_breaker));
        let verified_admin_codes = std::mem::take(&mut *lock(&inner.verified_admin_codes));
        let verified_admin_names = std::mem::take(&mut *lock(&inner.verified_admin_names));
        let pending_admin_candidates = std::mem::take(&mut *lock(&inner.pending_admin_candidates));
        let pending_admin_overflow = *lock(&inner.pending_admin_overflow);
        let retrieval_question_state = inner.retrieval_question_state;
        let resolved_retrieval_axes = inner.resolved_retrieval_axes.clone();
        let goal_manifest = lock(&inner.goal_manifest).take();
        let web_tainted = inner.web_tainted.load(Ordering::Acquire);
        let source_ledger = std::mem::take(&mut *lock(&inner.source_ledger));
        let consecutive_failures =
            u8::try_from(inner.consecutive_failures.load(Ordering::Relaxed)).unwrap_or(u8::MAX);
        let resume_user_text = local.user_text.clone();
        let resume_prev = local.resumed_from.clone();
        let persisted_toolsets = lock(&active_toolsets).clone();
        if force_sealed.load(Ordering::Acquire) {
            finalize_finalized.store(true, Ordering::Release);
            return;
        }
        let Some(executor) = executor else {
            return;
        };
        let rebuild = |checkpoint: Checkpoint, executor, writer| RunState {
            run_id: run_id.clone(),
            session_id: session_id.clone(),
            route: route.clone(),
            model,
            executor,
            writer,
            checkpoint,
            turn_start_msg_index,
            initial_user_msg: initial_user_msg.clone(),
            active_toolsets: persisted_toolsets,
            local,
            origin,
            circuit_breaker,
            consecutive_failures,
            verified_admin_codes,
            verified_admin_names,
            pending_admin_candidates,
            pending_admin_overflow,
            retrieval_question_state,
            resolved_retrieval_axes,
            goal_manifest,
            web_tainted,
            source_ledger,
            casual_fast_path,
            insar_diagnostic_focus,
            session_epoch,
            workspace_generation,
            truncated: Arc::clone(&truncated),
            cancel_tasks_on_truncate: Arc::clone(&cancel_tasks_on_truncate),
            cancel_flag: Arc::clone(&cancel_flag),
            force_sealed: Arc::clone(&force_sealed),
            worker_done: Arc::clone(&worker_done),
            run_dir: run_dir.clone(),
            steer_queue: Arc::clone(&steer_queue),
            envelope_epoch: last_envelope_epoch.load(Ordering::Acquire),
        };
        match outcome {
            Ok(result) => {
                if self.is_run_stale(&session_id, session_epoch, &truncated) {
                    finalize_finalized.store(true, Ordering::Release);
                    return;
                }
                {
                    let mut buf = lock(&buffer);
                    let pinned = buf
                        .step
                        .unwrap_or_else(|| current_step.load(Ordering::Relaxed));
                    close_open_thinking(&mut buf, pinned);
                }
                self.seal_open_stream_events_for_run(
                    &session_id,
                    session_epoch,
                    &truncated,
                    &run_id,
                    "done",
                    "工具执行已完成",
                );
                finalize_finalized.store(true, Ordering::Release);
                let state = rebuild(result.checkpoint, executor, writer);
                if let Err(error) = self.conclude(
                    state,
                    result.answer,
                    result.structured,
                    &result.reasoning_text,
                    result.thinking_ms,
                ) {
                    if !self.is_run_stale(&session_id, session_epoch, &truncated) {
                        let _ = self.append_event_for_run(
                            &session_id,
                            session_epoch,
                            &truncated,
                            "error",
                            json!({"run_id":run_id,"code":error.code(),"status":"failed","plan_id":null}),
                        );
                        lock(&self.live).remove(&run_id);
                        self.announce_activity(&[session_id.as_str()]);
                    }
                }
            }
            Err(error) => {
                if self.is_run_stale(&session_id, session_epoch, &truncated) {
                    finalize_finalized.store(true, Ordering::Release);
                    if let Some(Proposal { plan_id, .. }) = proposed {
                        let _ = self
                            .service
                            .with_store(|store| store.expire_agent_plan(&plan_id));
                    }
                    return;
                }
                flush(&buffer);
                let diagnostic_summary = error.sanitized_summary_zh();
                match (proposed, pending_question, error.checkpoint) {
                    (Some(proposal), _, Some(checkpoint))
                        if !cancel.is_cancelled()
                            && !cancel_flag.load(Ordering::Acquire)
                            && !truncated.load(Ordering::Acquire) =>
                    {
                        finalize_finalized.store(true, Ordering::Release);
                        self.gate(rebuild(*checkpoint, executor, writer), proposal);
                    }
                    (_, Some(pq), Some(checkpoint))
                        if !cancel.is_cancelled()
                            && !cancel_flag.load(Ordering::Acquire)
                            && !truncated.load(Ordering::Acquire) =>
                    {
                        finalize_finalized.store(true, Ordering::Release);
                        self.park_question(rebuild(*checkpoint, executor, writer), pq);
                    }
                    (proposed, _pending_question, checkpoint) => {
                        if let Some(Proposal { plan_id, .. }) = proposed {
                            let _ = self
                                .service
                                .with_store(|store| store.expire_agent_plan(&plan_id));
                        }
                        if self.is_run_stale(&session_id, session_epoch, &truncated) {
                            finalize_finalized.store(true, Ordering::Release);
                            return;
                        }
                        let cancelled = cancel.is_cancelled()
                            || cancel_flag.load(Ordering::Acquire)
                            || error.kind == ErrorKind::Cancelled;
                        let tool_status = if cancelled {
                            "cancelled"
                        } else {
                            "interrupted"
                        };
                        let tool_summary = if cancelled {
                            "工具执行已取消"
                        } else {
                            "工具执行已中断"
                        };
                        finalize_finalized.store(true, Ordering::Release);
                        let completed_steps_list = checkpoint
                            .as_ref()
                            .and_then(|cp| cp.messages.get(turn_start_msg_index..))
                            .map(|msgs| {
                                self.extract_completed_tool_steps_cached(&session_id, &run_id, msgs)
                            })
                            .unwrap_or_default();
                        let completed_tool_steps = checkpoint
                            .as_ref()
                            .map_or(0, |cp| cp.tool_results.len())
                            .max(completed_steps_list.len());
                        let refused = refused.into_inner().unwrap_or_else(|e| e.into_inner());
                        let code = if cancelled {
                            "cancelled".to_owned()
                        } else if let Some(code) = refused.or(failure) {
                            code.to_owned()
                        } else if let Some(provider_code) = error.provider_code.as_deref() {
                            let normalized = provider_code.trim().to_ascii_lowercase();
                            if matches!(
                                normalized.as_str(),
                                "login_required_for_paid_model"
                                    | "guest_rate_limited"
                                    | "guest_free_disabled"
                                    | "guest_free_unconfigured"
                            ) {
                                normalized
                            } else {
                                match error.kind {
                                    ErrorKind::StepLimit => "step_limit".to_owned(),
                                    ErrorKind::RepeatedCall => "repeated_tool_call".to_owned(),
                                    ErrorKind::ToolNotOffered => "tool_not_offered".to_owned(),
                                    kind => format!("model_{kind:?}").to_lowercase(),
                                }
                            }
                        } else {
                            match error.kind {
                                ErrorKind::StepLimit => "step_limit".to_owned(),
                                ErrorKind::RepeatedCall => "repeated_tool_call".to_owned(),
                                ErrorKind::ToolNotOffered => "tool_not_offered".to_owned(),
                                kind => format!("model_{kind:?}").to_lowercase(),
                            }
                        };
                        let resume_cp = {
                            let (goal, mut merged_steps, auth_actions) =
                                if let Some(prev) = resume_prev.as_ref() {
                                    (
                                        prev.original_user_goal.clone(),
                                        prev.completed_tool_steps.clone(),
                                        prev.authorized_actions.clone(),
                                    )
                                } else {
                                    (
                                        history::outbound_text(&resume_user_text),
                                        Vec::new(),
                                        Vec::new(),
                                    )
                                };
                            for step in completed_steps_list {
                                let dup = merged_steps.iter().any(|existing| {
                                    existing.tool_id == step.tool_id
                                        && existing.input_summary == step.input_summary
                                        && existing.ok == step.ok
                                });
                                if !dup {
                                    merged_steps.push(step);
                                }
                            }
                            ResumeCheckpoint {
                                run_id: run_id.clone(),
                                original_user_goal: goal,
                                completed_tool_steps: merged_steps,
                                answer_delivered: false,
                                authorized_actions: auth_actions,
                                interrupt_reason: Some(code.clone()),
                                updated_at: now(),
                            }
                        };
                        if !resume_cp.original_user_goal.trim().is_empty() {
                            self.save_resume_checkpoint_for_run(
                                &session_id,
                                session_epoch,
                                &truncated,
                                &resume_cp,
                            );
                        }
                        let state = rebuild(
                            checkpoint.map_or_else(|| Checkpoint::new(vec![]), |c| *c),
                            executor,
                            writer,
                        );
                        let status = if cancelled { "cancelled" } else { "failed" };
                        let closing = if cancelled {
                            "[上一轮已取消]".to_owned()
                        } else {
                            format!("[上一轮未完成] 错误 {code}")
                        };
                        let sealed_by_us = matches!(
                            self.seal(state, status, Some(&closing), code != "outbound_blocked"),
                            Ok(true)
                        );
                        if !sealed_by_us {
                            return;
                        }
                        self.seal_open_stream_events_for_run(
                            &session_id,
                            session_epoch,
                            &truncated,
                            &run_id,
                            tool_status,
                            tool_summary,
                        );
                        let mut payload =
                            json!({"run_id":run_id,"code":code,"status":status,"plan_id":null});
                        let message = if let Some(host_msg) = host_error_zh(&code) {
                            Some(host_msg.to_owned())
                        } else if !cancelled {
                            let diag = history::outbound_text(diagnostic_summary.trim());
                            if diag.is_empty() {
                                None
                            } else if completed_tool_steps > 0 {
                                Some(format!(
                                    "{diag}（本轮已完成 {completed_tool_steps} 项工具调用并已保留上下文，可点击「接着继续」或「换备用模型继续」）"
                                ))
                            } else {
                                Some(diag)
                            }
                        } else {
                            None
                        };
                        if let Some(message) = message {
                            payload["message_zh"] = json!(message);
                        }
                        if code == "outbound_blocked" {
                            let class = blocked.into_inner().unwrap_or_else(|e| e.into_inner());
                            payload["field_class"] = json!(class);
                        }
                        let _ = self.append_event_for_run(
                            &session_id,
                            session_epoch,
                            &truncated,
                            "error",
                            payload,
                        );
                    }
                }
            }
        }
    }

    fn with_shared_writer<R>(
        writer: &SharedRunWriter,
        force_sealed: &AtomicBool,
        f: impl FnOnce(&mut RunWriter) -> R,
    ) -> Option<R> {
        let mut guard = lock(writer);
        if force_sealed.load(Ordering::Acquire) {
            return None;
        }
        guard.as_mut().map(f)
    }

    fn seal(
        &self,
        state: RunState<S>,
        status: &str,
        closing_assistant: Option<&str>,
        persist_transcript: bool,
    ) -> Result<bool, HostError> {
        if self.is_run_stale(&state.session_id, state.session_epoch, &state.truncated) {
            return Ok(false);
        }
        self.seal_untruncated(state, status, closing_assistant, persist_transcript)
    }

    fn seal_untruncated(
        &self,
        state: RunState<S>,
        status: &str,
        closing_assistant: Option<&str>,
        persist_transcript: bool,
    ) -> Result<bool, HostError> {
        let run_id = state.run_id.clone();
        let session_id = state.session_id.clone();
        let mut writer_guard = lock(&state.writer);
        if state.force_sealed.load(Ordering::Acquire) {
            return Ok(false);
        }
        let Some(run_writer) = writer_guard.take() else {
            return Ok(false);
        };
        state.force_sealed.store(true, Ordering::Release);
        lock(&self.live).remove(&run_id);
        if persist_transcript {
            self.persist_turn_messages(
                &run_id,
                &state.checkpoint,
                state.turn_start_msg_index,
                state.initial_user_msg.as_ref(),
                closing_assistant,
            );
        }
        let sealed = self
            .service
            .with_store(|store| run_writer.finish(store, &run_id, status, &now_run(), 0));
        drop(writer_guard);
        self.announce_activity(&[session_id.as_str()]);
        sealed??;
        Ok(true)
    }

    fn spawn_guarded_worker<F>(
        self: &Arc<Self>,
        session_id: String,
        run_id: String,
        session_epoch: u64,
        truncated: Arc<AtomicBool>,
        guard: WorkerDoneGuard,
        work: F,
    ) where
        F: FnOnce(Arc<Self>) + Send + 'static,
    {
        let host = Arc::clone(self);
        std::thread::spawn(move || {
            let _guard = guard;
            let host_for_work = Arc::clone(&host);
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                work(host_for_work);
            }));
            if outcome.is_err() {
                host.recover_panicked_worker(&session_id, &run_id, session_epoch, &truncated);
            }
        });
    }

    fn recover_panicked_worker(
        &self,
        session_id: &str,
        run_id: &str,
        session_epoch: u64,
        truncated: &Arc<AtomicBool>,
    ) {
        let live_handles = lock(&self.live)
            .get(run_id)
            .map(|entry| (Arc::clone(&entry.force_sealed), Arc::clone(&entry.writer)));
        if let Some((force_sealed, writer)) = live_handles {
            let mut writer_guard = lock(&writer);
            if force_sealed.load(Ordering::Acquire) {
                return;
            }
            let _ = writer_guard.take();
            force_sealed.store(true, Ordering::Release);
            lock(&self.live).remove(run_id);
            drop(writer_guard);
        } else if lock(&self.live).remove(run_id).is_none() {
            return;
        }
        let zero_sha = "0".repeat(64);
        let _ = self.service.with_store(|store| {
            store.finish_agent_run(
                run_id,
                "failed",
                &now_run(),
                0,
                &zero_sha,
                AgentRunFlags::default(),
            )
        });
        if !self.is_run_stale(session_id, session_epoch, truncated) {
            self.seal_open_stream_events_for_run(
                session_id,
                session_epoch,
                truncated,
                run_id,
                "failed",
                "工具执行异常中止",
            );
            let msg = host_error_zh("tool_execution_panicked")
                .unwrap_or("工具执行过程中出现内部异常，本次运行已安全停止，请重试。");
            let _ = self.append_event_for_run(
                session_id,
                session_epoch,
                truncated,
                "error",
                json!({
                    "run_id": run_id,
                    "code": "tool_execution_panicked",
                    "status": null,
                    "message_zh": msg,
                }),
            );
        }
        self.announce_activity(&[session_id]);
    }

    /// Freezes and saves a proposed plan, or says why the host refuses it
    /// (`PlanRefusal`): nothing is saved or shown for a refused plan.
    #[allow(clippy::too_many_arguments)]
    fn propose(
        &self,
        run_id: &str,
        session_id: &str,
        run_epoch: u64,
        truncated: &AtomicBool,
        route: &str,
        arguments: &Value,
        local: &LocalContext,
        verified_admin_codes: &std::collections::HashSet<String>,
        verified_admin_names: &std::collections::HashMap<String, String>,
        retrieval_question_state: insar_core::decision_axes::RetrievalQuestionState,
        resolved_retrieval_axes: &BTreeSet<String>,
        circuit_breaker: &mut SearchCircuitBreaker,
        writer: &mut RunWriter,
    ) -> Result<ProposedPlan, PlanRefusal> {
        let steps = arguments
            .get("steps")
            .and_then(Value::as_array)
            .filter(|steps| (1..=MAX_PLAN_STEPS).contains(&steps.len()))
            .ok_or_else(|| PlanRefusal::new(HostError::Invalid, "steps_invalid"))?;
        // The forbidden tier (any tool outside the catalog) is refused in
        // every mode, before anything is planned.
        let forbidden = steps.iter().enumerate().find_map(|(index, step)| {
            step.get("tool_id")
                .and_then(Value::as_str)
                .filter(|id| Tier::of_tool(id) == Tier::Forbidden)
                .map(|id| (index, id))
        });
        if let Some((index, tool_id)) = forbidden {
            let mode = self.effective_mode(session_id);
            let verdict = permission::decide(mode, Tier::Forbidden, &[]);
            debug_assert_eq!(verdict, Verdict::Refuse);
            writer.append(
                "approval",
                &json!({"plan_id": null, "decision": "refused_forbidden", "mode": mode}),
            )?;
            let _ = self.append_event_for_run(
                session_id,
                run_epoch,
                truncated,
                "error",
                json!({"run_id": run_id, "code": "plan_refused_forbidden", "status": null,
                    "plan_id": null, "approval": approval_view("refused_forbidden", mode, &[])}),
            );
            return Err(PlanRefusal::new(HostError::Forbidden, "tool_forbidden").at(index, tool_id));
        }
        let plan_id = self.new_id("plan");
        let mut frozen = Vec::new();
        let mut cards = Vec::new();
        // Where each create_task's output directory came from (by step).
        let mut sources: Vec<Option<&'static str>> = Vec::new();
        // Working AOI staged by an earlier `working_aoi_set` step in this same plan.
        let mut staged_working_aoi: Option<Value> = None;
        let mut pending_searches: Vec<(String, String, bool)> = Vec::new();
        for (index, step) in steps.iter().enumerate() {
            let tool_id = step.get("tool_id").and_then(Value::as_str).ok_or_else(|| {
                let mut refusal = PlanRefusal::new(HostError::Invalid, "steps_invalid");
                refusal.step = Some(index);
                refusal
            })?;
            let refuse = |reason| PlanRefusal::new(HostError::Invalid, reason).at(index, tool_id);
            let is_ext_gis = permission::is_plannable_extension_side_effect_tool(tool_id);
            let (tool_confirmation, tool_description) = if is_ext_gis {
                if tool_id.starts_with("mcp__")
                    && !self
                        .service
                        .application_extension_tools()
                        .iter()
                        .any(|t| t.name == tool_id)
                {
                    return Err(refuse("tool_forbidden"));
                }
                let desc = match tool_id {
                    "gis_external_execute" => "受控外部 GIS 工具链执行",
                    "geo_vector_prepare" => "影像语义矢量准备与切片预览",
                    "geo_vector_vectorize" => "影像标注矢量化与成图导出",
                    "open_science_materialize" => "开放科研数据下载与工作区落盘",
                    _ if tool_id.starts_with("mcp__") => "外部 MCP 工具执行",
                    _ => "本地 GIS 栅格/矢量处理",
                };
                ("plan_confirm".to_owned(), desc.to_owned())
            } else {
                let tool = catalog::resolve(tool_id).map_err(|_| refuse("steps_invalid"))?;
                if tool.confirmation == "none" {
                    return Err(refuse("tool_not_plannable"));
                }
                (tool.confirmation.clone(), tool.description.clone())
            };
            let mut input = step
                .get("input")
                .filter(|input| input.is_object())
                .cloned()
                .ok_or_else(|| refuse("input_invalid").detail("input must be an object"))?;
            if let Some(obj) = input.as_object_mut() {
                obj.remove("_eostage_approval_plan_id");
                obj.remove("_resolved_host_input_path");
            }
            // A proposed step is checked against the tool's declared negative
            // capability boundaries before it can be frozen, auto-approved or
            // shown on the approval card.
            {
                let guard_ctx = guardrails::GuardrailContext {
                    message_file: local.message_file.as_deref(),
                    message_dir: local.message_dir.as_deref(),
                    user_text: &local.user_text,
                };
                if let Some(rejection) = guardrails::evaluate_pre_execution_guardrails_with_context(
                    tool_id, &input, &guard_ctx,
                ) {
                    let _ = self.trace(
                        writer,
                        "guardrail_rejection",
                        &json!({
                            "reason": "guardrail_rejected",
                            "plan_id": plan_id,
                            "step": index,
                            "tool_id": tool_id,
                            "code": rejection.code,
                            "violated_scenario": rejection.violated_scenario,
                            "suggested_tool_id": rejection.suggested_tool_id,
                            "user_message": rejection.user_message,
                        }),
                    );
                    return Err(refuse("guardrail_rejected")
                        .detail(rejection.user_message.clone())
                        .guardrail(rejection));
                }
            }
            if is_ext_gis {
                let encoded_len = serde_json::to_vec(&input)
                    .map(|bytes| bytes.len())
                    .unwrap_or(usize::MAX);
                if encoded_len > 32 * 1024 {
                    return Err(refuse("input_invalid").detail("extension gis input too large"));
                }
            }
            // Identity keys are minted by the host, not chosen by the model.
            let key = format!("{plan_id}-{index}");
            if tool_confirmation == "plan_confirm" {
                input["event_id"] = json!(key);
            }
            if tool_id == "update_download_task" {
                input["occurred_at"] = json!(now());
            }
            if tool_id == "working_aoi_set" {
                if let Some(problem) = host::input_problem(tool_id, &input) {
                    return Err(refuse("input_invalid").detail(problem));
                }
                let raw_admin_code = input.get("admin_code").and_then(Value::as_str);
                if let Some(raw_code) = raw_admin_code {
                    let trimmed_code = raw_code.trim();
                    let verified_by_search = normalize_admin_code(trimmed_code)
                        .as_deref()
                        .is_some_and(|code| verified_admin_codes.contains(code));
                    if !verified_by_search {
                        let user_lower = local.user_text.to_lowercase();
                        let mismatched_verified_name = verified_admin_names.iter().find_map(
                            |(verified_code, verified_name)| {
                                if verified_code == trimmed_code {
                                    return None;
                                }
                                let (_leaf, stem) = extract_leaf_admin_stem(verified_name);
                                (stem.chars().count() >= 2
                                    && user_lower.contains(&stem.to_lowercase()))
                                .then_some(verified_name)
                            },
                        );
                        let safe_code = history::outbound_text(trimmed_code);
                        let detail = if let Some(verified_name) = mismatched_verified_name {
                            format!(
                                "admin_code {safe_code} 与当前请求地名不匹配（已检索到 {}），且本会话尚未通过 admin_boundary_search 核验",
                                history::outbound_text(verified_name)
                            )
                        } else {
                            format!(
                                "admin_code {safe_code} 在本会话中不存在或无法解析的已验证记录，尚未通过 admin_boundary_search 核验，请先调用 admin_boundary_search 查询"
                            )
                        };
                        return Err(refuse("admin_code_unverified").detail(detail));
                    }
                }
                let preview = self
                    .service
                    .application_preview_working_aoi_set(&input)
                    .map_err(|_| {
                        let detail = match raw_admin_code.map(str::trim).filter(|s| !s.is_empty()) {
                            Some(code) => format!(
                                "admin_code {} 不存在或无法解析",
                                history::outbound_text(code)
                            ),
                            None => {
                                "working_aoi_set: requested area could not be resolved".to_owned()
                            }
                        };
                        refuse("aoi_unavailable").detail(detail)
                    })?;
                staged_working_aoi = Some(preview);
            }
            if tool_id == "search_start" {
                input["request_id"] = json!(key.clone());
                // No filters means none: the service's request type needs the key.
                if input.get("filters").is_none_or(Value::is_null) {
                    input["filters"] = json!({});
                }
                legacy_dataset(&mut input);
                normalize_optical_filters(&mut input);
                // The model names an area only by reference, never by geometry.
                let reference = input
                    .get("aoi")
                    .and_then(Value::as_object)
                    .is_some_and(|aoi| {
                        aoi.len() == 1 && aoi.get("ref").is_some_and(Value::is_string)
                    });
                if !reference {
                    return Err(refuse("input_invalid")
                        .detail("aoi must be an area reference: ref context_aoi or working_aoi"));
                }
                self.resolve_aoi_ref(
                    session_id,
                    &mut input,
                    local.aoi.as_ref(),
                    staged_working_aoi.as_ref(),
                )
                .map_err(|detail| refuse("aoi_unavailable").detail(detail))?;
                if let Some(problem) = legacy_filter_problem(&input) {
                    return Err(refuse("input_invalid").detail(problem));
                }
                if let Some(problem) = optical_filter_problem(&input) {
                    return Err(refuse("input_invalid").detail(problem));
                }
                if let Some(problem) = host::input_problem(tool_id, &input) {
                    return Err(refuse("input_invalid").detail(problem));
                }
                let bbox_val = aoi::bbox(aoi::geometry(&input["aoi"]));
                let bbox_arr = bbox_val
                    .as_array()
                    .filter(|arr| arr.len() == 4)
                    .and_then(|arr| {
                        Some([
                            arr[0].as_f64()?,
                            arr[1].as_f64()?,
                            arr[2].as_f64()?,
                            arr[3].as_f64()?,
                        ])
                    });
                let bucket_key = guardrails::semantic_search_bucket_key(&input, bbox_arr);
                if let Some(tripped) = circuit_breaker.check_before_search(&bucket_key) {
                    let code = tripped
                        .get("code")
                        .and_then(Value::as_str)
                        .unwrap_or("ZERO_RESULT_RETRY_EXHAUSTED");
                    let guidance = tripped
                        .get("guidance")
                        .and_then(Value::as_str)
                        .unwrap_or("circuit_breaker_tripped");
                    let _ = self.trace(
                        writer,
                        "search_circuit_breaker",
                        &json!({"bucket": bucket_key, "code": code, "step": index}),
                    );
                    return Err(
                        refuse("circuit_breaker_tripped").detail(format!("{code} - {guidance}"))
                    );
                }
                let resource_id = input
                    .get("resource_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let deterministic_s1_hh = match guardrails::evaluate_s1_land_polarization(
                    resource_id,
                    bbox_arr,
                    &input,
                    &local.user_text,
                ) {
                    S1PolarizationDecision::Allow => false,
                    S1PolarizationDecision::AllowOnceMarkDeterministic => true,
                    S1PolarizationDecision::RefuseUnpromptedLandHh => {
                        return Err(refuse("s1_land_hh_unavailable").detail(
                            "S1_LAND_HH_UNAVAILABLE - continental non-polar land uses VV or VV+VH",
                        ));
                    }
                };
                pending_searches.push((key.clone(), bucket_key, deterministic_s1_hh));
            }
            let source = if tool_id == "create_task" {
                let has_options = input.get("options").is_some_and(Value::is_object);
                self.resolve_output_dir(session_id, &mut input, local.message_dir.as_deref())
                    .map_err(|_| {
                        if has_options {
                            refuse("output_dir_invalid")
                        } else {
                            refuse("input_invalid").detail("options must be an object")
                        }
                    })?
            } else {
                None
            };
            let mut step_input_sha256: Option<String> = None;
            let mut step_host_annotations: Option<serde_json::Map<String, Value>> = None;
            if is_ext_gis {
                if !tool_id.starts_with("mcp__")
                    && (local_execution_has_unverified_output_override(&input)
                        || geo_vector_has_unverified_dir_override(tool_id, &input))
                {
                    return Err(refuse("input_invalid")
                        .detail("unverified local output override keys are forbidden"));
                }
                let mut host_ext_input =
                    prepare_host_extension_args(tool_id, &input, &local.user_text);
                attach_session_identity(&mut host_ext_input, session_id, run_id);
                if let Some(err) = validate_extension_tool_args_before_approval(tool_id, &input)
                    .or_else(|| {
                        self.service
                            .application_validate_extension_tool(tool_id, &host_ext_input)
                    })
                {
                    let detail = err
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("extension tool input invalid");
                    return Err(refuse("input_invalid").detail(detail));
                }
                let host_annotations = match self
                    .service
                    .application_annotate_extension_plan_step(tool_id, &host_ext_input)
                {
                    Ok(ann) => ann,
                    Err(err) => {
                        let detail = err
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("extension tool host binding invalid");
                        return Err(refuse("input_invalid").detail(detail));
                    }
                };
                if let Some(ref ann) = host_annotations {
                    if let Some(obj) = host_ext_input.as_object_mut() {
                        for (k, v) in ann {
                            obj.insert(k.clone(), v.clone());
                        }
                    }
                    // HyP3 deployment is an execution input, not merely a
                    // display annotation: freeze it in the persisted step as
                    // well as the digest/card so later preference changes
                    // cannot retarget an approved paid write.
                    if matches!(
                        tool_id,
                        "hyp3_submit_jobs"
                            | "hyp3_download_job"
                            | "remote_compute_submit_slurm"
                            | "remote_compute_cancel_slurm"
                            | "remote_compute_pullback_results"
                    ) {
                        if let Some(obj) = input.as_object_mut() {
                            for (k, v) in ann {
                                obj.insert(k.clone(), v.clone());
                            }
                        }
                    }
                }
                step_host_annotations = host_annotations;
                let sha = executor::extension_input_sha256(&host_ext_input)
                    .map_err(|_| refuse("input_invalid").detail("extension input digest error"))?;
                step_input_sha256 = Some(sha);
            } else if tool_id != "search_start" && tool_id != "working_aoi_set" {
                let mut validation_input = input.clone();
                if is_local_file_tool(tool_id) {
                    resolve_local_file_message_dir(
                        tool_id,
                        &mut input,
                        local.message_dir.as_deref(),
                    );
                    validation_input = input.clone();
                    if let Some(object) = validation_input.as_object_mut() {
                        object.remove("event_id");
                    }
                }
                if let Some(problem) = host::input_problem(tool_id, &validation_input) {
                    return Err(refuse("input_invalid").detail(problem));
                }
                if tool_id == "export_spatial_vector"
                    && validation_input.get("use_working_aoi") == Some(&json!(true))
                {
                    let bound_aoi = match staged_working_aoi.as_ref() {
                        Some(staged) => Some(staged.clone()),
                        None => self.session_working_aoi_if_initialized(session_id),
                    };
                    let has_geom = bound_aoi
                        .as_ref()
                        .is_some_and(|aoi| aoi::geometry(aoi).is_some());
                    if !has_geom {
                        return Err(refuse("aoi_unavailable").detail(
                            "no working_aoi is currently bound; set a working AOI first (working_aoi_set) or select one on the map before exporting",
                        ));
                    }
                }
            }
            let default_label = if tool_id == "working_aoi_set" {
                if input.get("clear") == Some(&json!(true)) {
                    Some("清空当前工作区".to_owned())
                } else {
                    staged_working_aoi
                        .as_ref()
                        .and_then(aoi::name)
                        .map(|name| format!("设置工作区：{name}"))
                }
            } else {
                None
            };
            let label = step
                .get("label_zh")
                .and_then(Value::as_str)
                .map(|label| label.chars().take(80).collect::<String>())
                .filter(|label| !label.trim().is_empty())
                .or(default_label)
                .unwrap_or(tool_description);
            let mut card = json!({"tool_id": tool_id, "label_zh": label, "tier": tier(&tool_confirmation), "status": "pending"});
            // A search runs without a click in every mode; the card discloses
            // which source it asks and for what (never the geometry).
            if tool_id == "search_start" {
                let name = input
                    .get("resource_id")
                    .and_then(Value::as_str)
                    .and_then(|id| self.source_display_name(id));
                card["disclosure"] = json!({
                    "resource_id": input.get("resource_id"),
                    "aoi_name": input.get("aoi_name"),
                    "time_range": input.get("time_range").cloned().unwrap_or(Value::Null),
                    "display_name_zh": name,
                });
                let rid = input
                    .get("resource_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let base_clarity =
                    insar_core::decision_axes::assess_retrieval_clarity(&local.user_text);
                let assessment = insar_core::decision_axes::assess_search_plan_step_with_axes(
                    rid,
                    input.get("filters").unwrap_or(&Value::Null),
                    input.get("time_range").unwrap_or(&Value::Null),
                    &local.user_text,
                    retrieval_question_state,
                    resolved_retrieval_axes,
                );
                let has_scientific_fork_missing = assessment.missing_axes.iter().any(|a| {
                    matches!(
                        a.axis_id.as_str(),
                        "purpose" | "sar_product_level" | "optical_sensor_route"
                    )
                });
                if base_clarity.level
                    == insar_core::decision_axes::ClarificationLevel::AskBeforeSearch
                    && assessment.level
                        == insar_core::decision_axes::ClarificationLevel::AskBeforeSearch
                    && has_scientific_fork_missing
                {
                    let missing_axis_ids: Vec<&str> = assessment
                        .missing_axes
                        .iter()
                        .map(|a| a.axis_id.as_str())
                        .collect();
                    let _ = self.trace(
                        writer,
                        "clarification_required",
                        &json!({
                            "step": index,
                            "resource_id": rid,
                            "missing_axis_ids": missing_axis_ids,
                        }),
                    );
                    let detail = format!(
                        "missing_axes={}; {}",
                        missing_axis_ids.join(","),
                        assessment
                            .assumptions_markdown_hint_zh
                            .as_deref()
                            .unwrap_or("请先通过 ask_user_question 澄清检索目的、产品级别、光学路线与时间窗口。")
                    );
                    return Err(refuse("clarification_required").detail(detail));
                }
                if assessment.level != insar_core::decision_axes::ClarificationLevel::Proceed
                    || !assessment.proposed_assumptions.is_empty()
                {
                    if let Ok(assessment_json) = serde_json::to_value(&assessment) {
                        step_host_annotations
                            .get_or_insert_with(serde_json::Map::new)
                            .insert("clarification_assessment".to_owned(), assessment_json);
                        let _ = self.trace(
                            writer,
                            "clarification_assessment",
                            &json!({
                                "step": index,
                                "resource_id": rid,
                                "level": assessment.level,
                                "assumption_count": assessment.proposed_assumptions.len(),
                                "missing_axis_ids": assessment.missing_axes.iter().map(|a| &a.axis_id).collect::<Vec<_>>(),
                            }),
                        );
                    }
                }
            }
            let mut frozen_step = json!({"tool_id": tool_id, "input": input, "label_zh": label});
            if let Some(sha) = step_input_sha256 {
                frozen_step["input_sha256"] = json!(sha);
            }
            if let Some(ann) = step_host_annotations {
                frozen_step["host_annotations"] = Value::Object(ann);
            }
            if tool_confirmation == "plan_confirm" {
                frozen_step["event_id"] = json!(key);
            }
            cards.push(card);
            frozen.push(frozen_step);
            sources.push(source);
        }
        let confirm_step = frozen.iter().position(|step| {
            step.get("tool_id")
                .and_then(Value::as_str)
                .is_some_and(|id| {
                    permission::is_plannable_extension_side_effect_tool(id)
                        || catalog::resolve(id)
                            .is_ok_and(|tool| tool.confirmation == "plan_confirm")
                })
        });
        let mut intent = json!({ "steps": &frozen });
        if let Some(index) = confirm_step {
            let tool_id = frozen[index]["tool_id"].as_str().unwrap_or("").to_owned();
            let snapshot = match self.service.with_store(|store| {
                if tool_id == "create_task" {
                    let (create_steps, create_sources): (Vec<&Value>, Vec<Option<&str>>) = frozen
                        .iter()
                        .zip(sources.iter())
                        .filter(|(step, _)| {
                            step.get("tool_id").and_then(Value::as_str) == Some("create_task")
                        })
                        .map(|(step, source)| (step, *source))
                        .unzip();
                    card_snapshot_for_create_tasks(store, &create_steps, &create_sources)
                } else {
                    card_snapshot(store, &frozen[index], sources[index])
                }
            }) {
                Ok(Ok((mut snapshot, provider, query))) => {
                    if let Some(extra) = self
                        .service
                        .application_extension_plan_snapshot(&tool_id, &frozen[index]["input"])?
                    {
                        if let (Some(snapshot), Some(extra)) =
                            (snapshot.as_object_mut(), extra.as_object())
                        {
                            snapshot.extend(extra.clone());
                        }
                    }
                    let resource = source_resource_id(&provider, &query);
                    // The source's name for the user, from the same source
                    // list the search plan card discloses (outside the Store
                    // lock: the service takes it). Part of the frozen card.
                    snapshot["source_resource_id"] = json!(resource);
                    snapshot["source_display_name_zh"] = json!(resource
                        .as_deref()
                        .and_then(|id| self.source_display_name(id)));
                    snapshot
                }
                Ok(Err(error)) | Err(error) => {
                    // The card names a frozen batch selection or a task;
                    // an input the Store cannot match is that reason.
                    let invalid = matches!(error, HostError::Invalid);
                    let refusal = match (invalid, tool_id.as_str()) {
                        (true, "create_task") => PlanRefusal::new(error, "selection_invalid"),
                        (true, _) => PlanRefusal::new(error, "task_not_found"),
                        (false, _) => PlanRefusal::from(error),
                    };
                    return Err(refusal.at(index, &tool_id));
                }
            };
            intent["card_snapshot"] = snapshot;
        }
        let revision = self
            .service
            .with_store(|store| plan::plan_revision(store, &intent))?
            .map_err(HostError::from)?;
        let facts = self
            .plan_facts(session_id, run_id, &frozen, &sources)
            .map_err(|error| match error {
                HostError::Invalid => PlanRefusal::new(error, "selection_invalid"),
                error => PlanRefusal::from(error),
            })?;
        let estimated_bytes = intent
            .get("card_snapshot")
            .and_then(|s| s.get("estimated_bytes"))
            .and_then(Value::as_u64);
        let created = SystemTime::now();
        let row = plan::build_plan(
            AgentPlanRow {
                plan_id: plan_id.clone(),
                session_id: session_id.to_owned(),
                run_id: run_id.to_owned(),
                created_at: rfc3339(created),
                model_route: route.to_owned(),
                plan_json: String::new(),
                plan_hash: String::new(),
                max_tier: 2,
                status: "draft".into(),
                expires_at: rfc3339(created + PLAN_TTL),
                store_revision_seen: revision,
            },
            &intent,
        )
        .map_err(HostError::from)?;
        self.service.with_store(|store| {
            if self.session_gone(session_id) {
                return Err(HostError::NotFound);
            }
            Ok(store.save_agent_plan(&row)?)
        })??;
        for (req_id, bucket_key, det_s1_hh) in pending_searches {
            circuit_breaker.register_batch(&req_id, bucket_key, det_s1_hh);
        }
        writer.append(
            "plan",
            &json!({"plan_id": plan_id, "plan_hash": row.plan_hash, "max_tier": row.max_tier, "steps": cards.len()}),
        )?;
        let mut shown = vec![(
            "plan_card",
            json!({"run_id": run_id, "plan_id": plan_id, "plan_hash": row.plan_hash, "max_tier": row.max_tier, "steps": cards}),
        )];
        if let Some(snapshot) = intent.get("card_snapshot") {
            shown.push((
                "confirm_card",
                json!({"run_id": run_id, "plan_id": plan_id, "plan_hash": row.plan_hash, "snapshot": snapshot}),
            ));
        }
        let tier = match row.max_tier {
            1 => Tier::Disclose,
            _ => Tier::Confirm,
        };
        Ok((plan_id, shown, facts, tier, estimated_bytes))
    }

    /// The source's display name from the service's source list
    /// (SourceDescriptor.display_name_zh); `None` when the list cannot be
    /// read or does not name the source.
    fn source_display_name(&self, resource_id: &str) -> Option<String> {
        let sources = self.service.application_list_sources().ok()?;
        sources
            .as_array()?
            .iter()
            .find(|source| source.get("resource_id").and_then(Value::as_str) == Some(resource_id))?
            .get("display_name_zh")?
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
    }

    /// Owner 2026-10-26, review ruling: a directory in `options.output_root`
    /// came from the model (`model_suggested`; the host cannot tell it from
    /// the user's message, so the card confirms it in every mode). A
    /// `{"ref": "message_dir"}` names the directory the host took from the
    /// user's message (W3g, `from_message`); the host resolves it, like
    /// `context_aoi`, and the gate treats it as known. Without either the
    /// default download directory is written into the frozen input
    /// (`default`). With none of these, or a `message_dir` reference while
    /// the message named no usable directory (never replaced by the
    /// default: the user meant a directory of their own), the directory
    /// stays unknown (`None`) and the card must choose one in every mode.
    fn resolve_output_dir(
        &self,
        session_id: &str,
        input: &mut Value,
        message_dir: Option<&str>,
    ) -> Result<Option<&'static str>, HostError> {
        let options = input
            .get_mut("options")
            .and_then(Value::as_object_mut)
            .ok_or(HostError::Invalid)?;
        let summary = self.load_session(session_id).ok();
        let session_remembered = summary
            .as_ref()
            .and_then(|s| s.remembered_output_dir.as_deref())
            .filter(|dir| permission::valid_output_dir(dir))
            .map(str::to_owned);
        match options.get("output_root") {
            Some(Value::String(dir)) if !dir.is_empty() => {
                return if permission::valid_output_dir(dir) {
                    Ok(Some("model_suggested"))
                } else {
                    Err(HostError::Invalid)
                };
            }
            Some(Value::Object(reference)) => {
                let named = reference.len() == 1
                    && reference.get("ref").and_then(Value::as_str) == Some(message_dir::REF);
                if !named {
                    return Err(HostError::Invalid);
                }
                let resolved = message_dir
                    .filter(|dir| permission::valid_output_dir(dir))
                    .map(str::to_owned)
                    .or(session_remembered);
                return Ok(match resolved {
                    // A directory the message named (or remembered earlier in
                    // this same session) is used only where it is a usable
                    // output directory on this host; never substitute
                    // workspace folder or global default for `{"ref": "message_dir"}`.
                    Some(dir) => {
                        options.insert("output_root".into(), Value::String(dir));
                        Some("from_message")
                    }
                    None => {
                        options.remove("output_root");
                        None
                    }
                });
            }
            None | Some(Value::Null) => {}
            Some(Value::String(_)) => {}
            Some(_) => return Err(HostError::Invalid),
        }
        options.remove("output_root");
        if let Some(dir) = session_remembered {
            options.insert("output_root".into(), Value::String(dir));
            return Ok(Some("from_message"));
        }
        let workspace_folder = summary
            .as_ref()
            .and_then(|s| s.workspace_id.as_deref())
            .and_then(|wid| self.workspace(wid).ok())
            .and_then(|ws| ws.folder)
            .filter(|dir| permission::valid_output_dir(dir));
        if let Some(dir) = workspace_folder {
            options.insert("output_root".into(), Value::String(dir));
            return Ok(Some("default"));
        }
        let default = self
            .service
            .application_default_output_root()
            .ok()
            .flatten()
            .filter(|dir| permission::valid_output_dir(dir));
        Ok(default.map(|dir| {
            options.insert("output_root".into(), Value::String(dir));
            "default"
        }))
    }

    /// Host facts of each frozen step for the permission gate (A1 §3.1
    /// matrix): Store facts, the run record's own batches, the service's
    /// account readiness and the Agent-created tasks.
    fn plan_facts(
        &self,
        session_id: &str,
        run_id: &str,
        frozen: &[Value],
        sources: &[Option<&'static str>],
    ) -> Result<Vec<Step>, HostError> {
        fn tool_of(step: &Value) -> &str {
            step.get("tool_id").and_then(Value::as_str).unwrap_or("")
        }
        let creates = frozen.iter().any(|step| tool_of(step) == "create_task");
        let controls = frozen
            .iter()
            .any(|step| matches!(tool_of(step), "task_action" | "update_download_task"));
        let run_batches = if creates {
            self.run_batches(session_id, run_id)
        } else {
            Default::default()
        };
        let agent_tasks: std::collections::HashSet<String> = if controls {
            self.agent_created_tasks()
                .into_iter()
                .map(|(_, task_id)| task_id)
                .collect()
        } else {
            Default::default()
        };
        let mut facts = Vec::new();
        for (step, source) in frozen.iter().zip(sources) {
            let input = step.get("input").unwrap_or(&Value::Null);
            let field = |name: &str| input.get(name).and_then(Value::as_str).unwrap_or("");
            match tool_of(step) {
                "working_aoi_set" => facts.push(Step::WorkspaceAoi),
                "search_start" => facts.push(Step::Search),
                "create_task" => {
                    let (size_known, reopens_existing_task) = self
                        .service
                        .with_store(|store| create_task_facts(store, input))??;
                    let items: Vec<String> = selected_items(input)
                        .into_iter()
                        .map(str::to_owned)
                        .collect();
                    let accounts_ready = self
                        .service
                        .application_selection_accounts_ready(field("batch_id"), &items)
                        .unwrap_or(false);
                    // The default download directory and one the host took
                    // from the user's message (PM ruling, W3g) are known.
                    let output_dir = match source {
                        Some("default" | "from_message") => OutputDir::Known,
                        Some(_) => OutputDir::ModelSuggested,
                        None => OutputDir::Unknown,
                    };
                    facts.push(Step::CreateTask {
                        output_dir,
                        size_known,
                        reopens_existing_task,
                        accounts_ready,
                        selection_from_run: run_batches.contains(field("batch_id")),
                    });
                }
                tool @ ("task_action" | "update_download_task") => facts.push(Step::TaskControl {
                    archive: tool == "task_action" && field("action") == "archive",
                    agent_task: agent_tasks.contains(field("task_id")),
                    ledger_edit: tool == "update_download_task"
                        && !input
                            .pointer("/command/kind")
                            .and_then(Value::as_str)
                            .is_some_and(|kind| permission::STEERING_COMMANDS.contains(&kind)),
                }),
                // Any other tier 1/2 tool: no facts, so the card in every mode.
                _ => facts.push(Step::Unmapped),
            }
        }
        Ok(facts)
    }

    /// Batches frozen by searches this run started (A1 §3.1 matrix,
    /// `selection_not_from_run`). The run record is the source: each
    /// `search_batch` event the host wrote when one of the run's searches
    /// finished. A search of the run that has no such event yet (e.g. it
    /// finished without a progress read) is asked of the service by its
    /// request id; that lookup is in memory and lost on restart.
    fn run_batches(&self, session_id: &str, run_id: &str) -> std::collections::HashSet<String> {
        let collect_for_run = |rid: &str| -> (std::collections::HashSet<String>, bool) {
            let Ok(events) = run::read_trace(&self.root.join("agent").join("runs").join(rid))
            else {
                return (Default::default(), false);
            };
            let mut batches = std::collections::HashSet::new();
            let mut recorded = std::collections::HashSet::new();
            for event in &events {
                if event.kind == "search_batch" {
                    if let (Some(request), Some(batch)) = (
                        event.payload.get("request_id").and_then(Value::as_str),
                        event.payload.get("batch_id").and_then(Value::as_str),
                    ) {
                        recorded.insert(request.to_owned());
                        batches.insert(batch.to_owned());
                    }
                }
            }
            let searches = run_searches(&events);
            let started_search = !searches.is_empty();
            for request in searches {
                if recorded.contains(&request) {
                    continue;
                }
                if let Ok(Some(batch)) = self.service.application_search_batch(&request) {
                    batches.insert(batch);
                }
            }
            (batches, started_search)
        };
        let (own_batches, started_own_search) = collect_for_run(run_id);
        if started_own_search || !own_batches.is_empty() {
            return own_batches;
        }
        // Multi-turn workflow: when this turn did not run `search_start` itself,
        // accept batches frozen by earlier turns in the same session.
        let Ok(summary) = self.load_session(session_id) else {
            return own_batches;
        };
        let mut session_batches = std::collections::HashSet::new();
        for rid in &summary.run_ids {
            let (batches, _) = collect_for_run(rid);
            session_batches.extend(batches);
        }
        session_batches
    }

    /// After a successful `search_progress` read: when it reports a finished
    /// search this run started, the batch it froze goes into the run record
    /// as a `search_batch` event (the service is asked once, by request id).
    fn record_search_batch(
        &self,
        session_id: &str,
        run_id: &str,
        (run_epoch, truncated, expected_generation): (u64, &AtomicBool, u64),
        summary: &Value,
        writer: &SharedRunWriter,
        force_sealed: &AtomicBool,
    ) {
        if self.is_run_stale(session_id, run_epoch, truncated)
            || force_sealed.load(Ordering::Acquire)
        {
            return;
        }
        let finished = summary.get("stage").and_then(Value::as_str) == Some("done");
        let Some(request) = summary.get("request_id").and_then(Value::as_str) else {
            return;
        };
        if !finished {
            return;
        }
        let Ok(events) = run::read_trace(&self.root.join("agent").join("runs").join(run_id)) else {
            return;
        };
        let already = events.iter().any(|event| {
            event.kind == "search_batch"
                && event.payload.get("request_id").and_then(Value::as_str) == Some(request)
        });
        if already || !run_searches(&events).iter().any(|own| own == request) {
            return;
        }
        if let Ok(Some(batch)) = self.service.application_search_batch(request) {
            if self.is_run_stale(session_id, run_epoch, truncated)
                || force_sealed.load(Ordering::Acquire)
            {
                return;
            }
            let header = self
                .service
                .with_store(|store| store.load_batch_header(&batch))
                .ok()
                .and_then(|res| res.ok())
                .flatten();
            let resource_id = header
                .as_ref()
                .and_then(|h| source_resource_id(&h.provider_id, &h.query));
            let loaded_count = header
                .as_ref()
                .and_then(|h| h.search_stats.as_ref().map(|s| s.frozen_candidate_count))
                .or_else(|| summary.get("items_kept").and_then(Value::as_u64));
            let total_count = header
                .as_ref()
                .and_then(|h| h.search_stats.as_ref().and_then(|s| s.matched_count))
                .or_else(|| summary.get("matched_count").and_then(Value::as_u64))
                .or(loaded_count);
            {
                let _publication = lock(&self.workspace_publication);
                let Ok(Some(_)) = self.update_workspace_state_for_run_generation(
                    session_id,
                    run_epoch,
                    truncated,
                    expected_generation,
                    |ws| {
                        ws.session_id = session_id.to_owned();
                        if ws.active_batch_id.as_deref() != Some(batch.as_str())
                            && ws.selected_item_batch_id.is_some()
                        {
                            ws.selected_item_ids.clear();
                            ws.selected_item_batch_id = None;
                        }
                        ws.active_batch_id = Some(batch.clone());
                        if resource_id.is_some() {
                            ws.active_resource_id = resource_id.clone();
                        }
                        ws.active_batch_revision = Some(0);
                    },
                ) else {
                    return;
                };
                if Self::with_shared_writer(writer, force_sealed, |w| {
                    let _ = self.trace(
                        w,
                        "search_batch",
                        &json!({"request_id": request, "batch_id": batch}),
                    );
                })
                .is_none()
                {
                    return;
                }
                let _ = self.append_event_for_run(
                    session_id,
                    run_epoch,
                    truncated,
                    "workspace_sync",
                    json!({
                        "run_id": run_id,
                        "action": "search_updated",
                        "batch_id": batch,
                        "resource_id": resource_id,
                        "loaded_count": loaded_count,
                        "total_count": total_count,
                    }),
                );
            }
            self.notify_for_run(
                session_id,
                run_epoch,
                truncated,
                AgentHostNotification::SearchUpdated {
                    session_id: session_id.to_owned(),
                    run_id: run_id.to_owned(),
                    request_id: request.to_owned(),
                    batch_id: Some(batch),
                },
            );
        }
    }

    /// Replaces a search step's `{"ref": "context_aoi" | "working_aoi"}` with
    /// the local geometry, so the frozen plan holds the real area while the
    /// model only ever saw its summary. When an earlier `working_aoi_set` step
    /// in the same plan staged a new working AOI, `staged_working_aoi` takes
    /// precedence over the pre-plan service state.
    fn resolve_aoi_ref(
        &self,
        session_id: &str,
        input: &mut Value,
        context_aoi: Option<&Value>,
        staged_working_aoi: Option<&Value>,
    ) -> Result<(), &'static str> {
        let reference = match input.get("aoi").and_then(Value::as_object) {
            Some(aoi) if aoi.len() == 1 => aoi.get("ref").and_then(Value::as_str),
            _ => None,
        };
        let source = match reference {
            None => return Err("aoi must be an area reference"),
            Some(aoi::CONTEXT_REF) => context_aoi
                .cloned()
                .ok_or("context_aoi: this message has no attached area")?,
            Some(aoi::WORKING_REF) => match staged_working_aoi {
                Some(staged) => staged.clone(),
                None => self
                    .session_working_aoi_if_initialized(session_id)
                    .ok_or("the referenced area has no geometry (no working area is set)")?,
            },
            Some(_) => return Err("aoi.ref must be context_aoi or working_aoi"),
        };
        let geometry = aoi::geometry(&source)
            .ok_or("the referenced area has no geometry (no working area is set)")?
            .clone();
        input["aoi"] = Value::Object(geometry);
        let named = input
            .get("aoi_name")
            .and_then(Value::as_str)
            .is_some_and(|name| !name.trim().is_empty());
        if !named {
            input["aoi_name"] = json!(aoi::name(&source).unwrap_or_else(|| "工作区".into()));
        }
        Ok(())
    }

    /// The tier 1/2 confirmation point (A1 §3.1): the session's mode at this
    /// moment decides whether the plan waits for the desktop card or is
    /// approved by the mode. Tier 0 never reaches here; the forbidden tier is
    /// refused when the plan is proposed.
    fn gate(self: &Arc<Self>, state: RunState<S>, proposal: Proposal) {
        let session_id = state.session_id.clone();
        let run_id = state.run_id.clone();
        let session_epoch = state.session_epoch;
        let truncated = Arc::clone(&state.truncated);
        if self.is_run_stale(&session_id, session_epoch, &truncated) {
            let _ = self
                .service
                .with_store(|store| store.expire_agent_plan(&proposal.plan_id));
            return;
        }
        let mode = self.effective_mode(&session_id);
        let verdict = permission::decide_with_cap_and_taint(
            mode,
            proposal.tier,
            &proposal.steps,
            proposal.estimated_bytes,
            state.web_tainted,
        );
        let reasons = match &verdict {
            Verdict::Card { reasons } => reasons.clone(),
            _ => vec![],
        };
        let auto = verdict == Verdict::Auto && state.origin == "in_app";
        // An approval by mode the run record cannot show is not given: the
        // plan waits for the card instead.
        let recorded = Self::with_shared_writer(&state.writer, &state.force_sealed, |writer| {
            self.trace(
                writer,
                "permission",
                &json!({"plan_id": proposal.plan_id, "mode": mode,
                    "verdict": if auto { "auto_by_mode" } else { "card" }, "card_reasons": reasons}),
            )
        })
        .is_some_and(|res| res.is_ok());
        let auto = auto && recorded;
        let parked = Parked {
            state,
            call_id: proposal.call_id,
            kind: ParkedKind::Plan {
                plan_id: proposal.plan_id,
            },
        };
        if auto {
            if lock(&self.live).contains_key(&run_id) && !truncated.load(Ordering::Acquire) {
                let _ = self.decide_parked(
                    parked,
                    Decision {
                        snapshot: Value::Null,
                        approved: true,
                        output_dir: None,
                    },
                    mode,
                    Approver::Mode,
                    Some(proposal.cards),
                );
            }
            return;
        }
        let shown = {
            let mut parked_slot = Some(parked);
            let ok = match lock(&self.live).get_mut(&run_id) {
                Some(entry)
                    if !entry.cancel.is_cancelled() && !entry.truncated.load(Ordering::Acquire) =>
                {
                    entry.parked = parked_slot.take();
                    true
                }
                _ => false,
            };
            if let Some(unparked) = parked_slot {
                let plan_id = match &unparked.kind {
                    ParkedKind::Plan { plan_id } => Some(plan_id.clone()),
                    ParkedKind::Question { .. } => None,
                };
                if let Some(ref pid) = plan_id {
                    let _ = self
                        .service
                        .with_store(|store| store.expire_agent_plan(pid));
                }
                if matches!(
                    self.seal(unparked.state, "cancelled", Some("[上一轮已取消]"), true),
                    Ok(true)
                ) {
                    self.seal_open_stream_events_for_run(
                        &session_id,
                        session_epoch,
                        &truncated,
                        &run_id,
                        "cancelled",
                        "工具执行已取消",
                    );
                    let _ = self.append_event_for_run(
                        &session_id,
                        session_epoch,
                        &truncated,
                        "error",
                        json!({"run_id": run_id, "code": "cancelled", "status": "cancelled", "plan_id": plan_id}),
                    );
                }
            }
            ok
        };
        if shown {
            let approval = approval_view("manual", mode, &reasons);
            self.show_cards_for_run(
                &session_id,
                session_epoch,
                &truncated,
                proposal.cards,
                &approval,
                false,
            );
        }
    }

    fn park_question(&self, state: RunState<S>, pending: PendingQuestion) {
        let session_id = state.session_id.clone();
        let run_id = state.run_id.clone();
        let session_epoch = state.session_epoch;
        let truncated = Arc::clone(&state.truncated);
        if self.is_run_stale(&session_id, session_epoch, &truncated) {
            return;
        }
        let PendingQuestion {
            call_id,
            question_id,
            payload,
        } = pending;
        let shown = {
            let mut parked_slot = Some(Parked {
                state,
                call_id,
                kind: ParkedKind::Question {
                    question_id,
                    payload: payload.clone(),
                },
            });
            let ok = match lock(&self.live).get_mut(&run_id) {
                Some(entry)
                    if !entry.cancel.is_cancelled() && !entry.truncated.load(Ordering::Acquire) =>
                {
                    entry.parked = parked_slot.take();
                    true
                }
                _ => false,
            };
            if let Some(unparked) = parked_slot {
                if matches!(
                    self.seal(unparked.state, "cancelled", Some("[上一轮已取消]"), true),
                    Ok(true)
                ) {
                    self.seal_open_stream_events_for_run(
                        &session_id,
                        session_epoch,
                        &truncated,
                        &run_id,
                        "cancelled",
                        "工具执行已取消",
                    );
                    let _ = self.append_event_for_run(
                        &session_id,
                        session_epoch,
                        &truncated,
                        "error",
                        json!({"run_id": run_id, "code": "cancelled", "status": "cancelled", "plan_id": Value::Null}),
                    );
                }
            }
            ok
        };
        if shown {
            let _ = self.append_event_for_run(
                &session_id,
                session_epoch,
                &truncated,
                "question_card",
                payload,
            );
        }
    }

    fn show_cards_for_run(
        &self,
        session_id: &str,
        run_epoch: u64,
        truncated: &AtomicBool,
        cards: Cards,
        approval: &Value,
        auto_executed: bool,
    ) {
        for (kind, mut payload) in cards {
            payload["approval"] = approval.clone();
            payload["auto_executed"] = json!(auto_executed);
            let _ = self.append_event_for_run(session_id, run_epoch, truncated, kind, payload);
        }
    }

    /// The mode a decision in this session uses now (read at each decision,
    /// so a change applies to the next plan of a run in progress).
    fn effective_mode(&self, session_id: &str) -> PermissionMode {
        self.load_session(session_id)
            .ok()
            .and_then(|summary| summary.permission_mode)
            .unwrap_or_default()
    }

    fn take_parked(&self, plan_id: &str) -> Result<(Parked<S>, WorkerDoneGuard), HostError> {
        let mut live = lock(&self.live);
        let Some(run) = live.values_mut().find(|run| {
            !run.cancel.is_cancelled()
                && !run.truncated.load(Ordering::Acquire)
                && run.parked.as_ref().is_some_and(
                    |p| matches!(p.kind, ParkedKind::Plan { plan_id: ref pid } if pid == plan_id),
                )
        }) else {
            return Err(HostError::NotFound);
        };
        let guard = WorkerDoneGuard::acquire(&run.worker_done, &run.truncated, &run.run_dir);
        let parked = run.parked.take().ok_or(HostError::NotFound)?;
        Ok((parked, guard))
    }

    fn take_parked_question(
        &self,
        question_id: &str,
    ) -> Result<(Parked<S>, WorkerDoneGuard), HostError> {
        let mut live = lock(&self.live);
        let Some(run) = live.values_mut().find(|run| {
            !run.cancel.is_cancelled()
                && !run.truncated.load(Ordering::Acquire)
                && run.parked.as_ref().is_some_and(|p| {
                    matches!(p.kind, ParkedKind::Question { question_id: ref qid, .. } if qid == question_id)
                })
        }) else {
            return Err(HostError::NotFound);
        };
        let guard = WorkerDoneGuard::acquire(&run.worker_done, &run.truncated, &run.run_dir);
        let parked = run.parked.take().ok_or(HostError::NotFound)?;
        Ok((parked, guard))
    }

    /// Puts a run taken for a decision back to waiting for its card, unless
    /// it was cancelled meanwhile, in which case it is sealed and the
    /// cancel `run_cancel` could not report (the run was not parked) is.
    fn restore_parked(&self, parked: Parked<S>) -> bool {
        let mut live = lock(&self.live);
        match live.get_mut(&parked.state.run_id) {
            Some(entry)
                if entry.parked.is_none()
                    && !entry.cancel.is_cancelled()
                    && !entry.truncated.load(Ordering::Acquire) =>
            {
                entry.parked = Some(parked);
                true
            }
            _ => {
                drop(live);
                let Parked { state, kind, .. } = parked;
                let (run_id, session_id) = (state.run_id.clone(), state.session_id.clone());
                let session_epoch = state.session_epoch;
                let truncated = Arc::clone(&state.truncated);
                self.seal_open_stream_events_for_run(
                    &session_id,
                    session_epoch,
                    &truncated,
                    &run_id,
                    "cancelled",
                    "工具执行已取消",
                );
                match kind {
                    ParkedKind::Plan { plan_id } => {
                        let _ = self
                            .service
                            .with_store(|store| store.expire_agent_plan(&plan_id));
                        let _ = self.seal(state, "cancelled", Some("[上一轮已取消]"), true);
                        let _ = self.append_event_for_run(
                            &session_id,
                            session_epoch,
                            &truncated,
                            "error",
                            json!({"run_id": run_id, "code": "cancelled", "status": "cancelled", "plan_id": plan_id}),
                        );
                    }
                    ParkedKind::Question { mut payload, .. } => {
                        payload["status"] = json!("cancelled");
                        let _ = self.append_event_for_run(
                            &session_id,
                            session_epoch,
                            &truncated,
                            "question_card",
                            payload,
                        );
                        let _ = self.seal(state, "cancelled", Some("[上一轮已取消]"), true);
                        let _ = self.append_event_for_run(
                            &session_id,
                            session_epoch,
                            &truncated,
                            "error",
                            json!({"run_id": run_id, "code": "cancelled", "status": "cancelled", "plan_id": Value::Null}),
                        );
                    }
                }
                false
            }
        }
    }

    /// Expires, seals and emits a neutral card update (`progress_card` or
    /// settled `question_card`, never a red `error` card) when a parked card
    /// is superseded by a newer user message or working-AOI change.
    fn finalize_superseded_parked(&self, parked: Parked<S>, code: &'static str) {
        let Parked { state, kind, .. } = parked;
        let (run_id, session_id) = (state.run_id.clone(), state.session_id.clone());
        let session_epoch = state.session_epoch;
        let truncated = Arc::clone(&state.truncated);
        self.seal_open_stream_events_for_run(
            &session_id,
            session_epoch,
            &truncated,
            &run_id,
            "cancelled",
            "已由新消息取代",
        );
        match kind {
            ParkedKind::Plan { plan_id } => {
                let _ = self
                    .service
                    .with_store(|store| store.expire_agent_plan(&plan_id));
                let _ = self.seal(
                    state,
                    "cancelled",
                    Some("[上一轮未完成] 计划已被新消息取代"),
                    true,
                );
                let _ = self.append_event_for_run(
                    &session_id,
                    session_epoch,
                    &truncated,
                    "progress_card",
                    json!({
                        "run_id": run_id,
                        "plan_id": plan_id,
                        "step_index": null,
                        "tool_id": null,
                        "status": "expired",
                        "code": code,
                    }),
                );
            }
            ParkedKind::Question {
                question_id,
                mut payload,
            } => {
                let _ = Self::with_shared_writer(&state.writer, &state.force_sealed, |writer| {
                    self.trace(
                        writer,
                        "tool_result",
                        &json!({
                            "tool_id": "ask_user_question",
                            "question_id": question_id,
                            "status": "superseded",
                            "code": code,
                        }),
                    )
                });
                payload["status"] = json!("superseded");
                let _ = self.append_event_for_run(
                    &session_id,
                    session_epoch,
                    &truncated,
                    "question_card",
                    payload,
                );
                let _ = self.seal(
                    state,
                    "cancelled",
                    Some("[上一轮未完成] 提问已被新消息取代"),
                    true,
                );
            }
        }
    }

    fn take_parked_for_session_defer_cancel_locked(
        live: &mut HashMap<String, Live<S>>,
        session_id: &str,
    ) -> Vec<(String, Live<S>)> {
        let parked_ids: Vec<String> = live
            .iter()
            .filter(|(_, run)| run.session_id == session_id && run.parked.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        let mut popped = Vec::with_capacity(parked_ids.len());
        for id in parked_ids {
            if let Some(entry) = live.remove(&id) {
                popped.push((id, entry));
            }
        }
        popped
    }

    fn restore_deferred_parked(&self, entries: Vec<(String, Live<S>)>) {
        if entries.is_empty() {
            return;
        }
        let mut live = lock(&self.live);
        let mut cancelled = Vec::new();
        for (id, mut entry) in entries {
            if entry.cancel.is_cancelled()
                || entry.truncated.load(Ordering::Acquire)
                || self.session_gone(&entry.session_id)
            {
                entry.cancel_flag.store(true, Ordering::Release);
                entry.cancel.cancel();
                if let Some(parked) = entry.parked.take() {
                    cancelled.push(parked);
                }
            } else {
                live.insert(id, entry);
            }
        }
        drop(live);
        for parked in cancelled {
            self.finalize_superseded_parked(parked, "plan_superseded_by_new_turn");
        }
    }

    fn take_parked_for_session_locked(
        live: &mut HashMap<String, Live<S>>,
        session_id: &str,
    ) -> Vec<Parked<S>> {
        let parked_ids: Vec<String> = live
            .iter()
            .filter(|(_, run)| run.session_id == session_id && run.parked.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        let mut popped = Vec::with_capacity(parked_ids.len());
        for id in parked_ids {
            if let Some(mut entry) = live.remove(&id) {
                entry.cancel_flag.store(true, Ordering::Release);
                entry.cancel.cancel();
                if let Some(parked) = entry.parked.take() {
                    popped.push(parked);
                }
            }
        }
        popped
    }

    fn supersede_parked_in_session(&self, session_id: &str, code: &'static str) {
        let superseded = Self::take_parked_for_session_locked(&mut lock(&self.live), session_id);
        for parked in superseded {
            self.finalize_superseded_parked(parked, code);
        }
    }
    /// A run no longer registered (cancelled, sealed or its session deleted)
    /// gets an already cancelled token, so nothing starts for it.
    fn cancel_token(&self, run_id: &str) -> CancellationToken {
        lock(&self.live)
            .get(run_id)
            .map(|run| run.cancel.clone())
            .unwrap_or_else(|| {
                let token = CancellationToken::new();
                token.cancel();
                token
            })
    }

    /// Desktop card approval. Tier 2 requires `snapshot` to equal the confirm
    /// card exactly; tier 1 (disclosure) ignores it. `output_dir` is a
    /// directory the user chose on a create_task card: the plan is rewritten
    /// to write there before it is approved (Owner 2026-10-26). A plan whose
    /// create_task has no directory cannot be approved without one; it keeps
    /// waiting for the card.
    pub fn plan_approve(
        self: &Arc<Self>,
        plan_id: &str,
        snapshot: Value,
        output_dir: Option<String>,
    ) -> Result<(), HostError> {
        self.decide(
            plan_id,
            Decision {
                snapshot,
                approved: true,
                output_dir,
            },
        )
    }
    pub fn plan_reject(self: &Arc<Self>, plan_id: &str) -> Result<(), HostError> {
        self.decide(
            plan_id,
            Decision {
                snapshot: json!({}),
                approved: false,
                output_dir: None,
            },
        )
    }

    fn decide(self: &Arc<Self>, plan_id: &str, decision: Decision) -> Result<(), HostError> {
        if !valid_id(plan_id)
            || decision
                .output_dir
                .as_deref()
                .is_some_and(|dir| !permission::valid_output_dir(dir))
        {
            return Err(HostError::Invalid);
        }
        let (parked, _caller_guard) = self.take_parked(plan_id)?;
        let mode = self.effective_mode(&parked.state.session_id);
        self.decide_parked(parked, decision, mode, Approver::Card, None)
    }

    /// Records one decision. An approval by mode stores the card the user is
    /// shown as its snapshot (`decided_via = auto_by_mode`), then shows the
    /// cards marked as executed automatically; if it cannot be recorded the
    /// run waits for the desktop card instead.
    fn decide_parked(
        self: &Arc<Self>,
        parked: Parked<S>,
        decision: Decision,
        mode: PermissionMode,
        approver: Approver,
        auto_cards: Option<Cards>,
    ) -> Result<(), HostError> {
        let ParkedKind::Plan { ref plan_id } = parked.kind else {
            return Err(HostError::Invalid);
        };
        self.record_run_progress(&parked.state.run_id);
        let plan_id = plan_id.clone();
        let plan_id = plan_id.as_str();
        let session_epoch = parked.state.session_epoch;
        let truncated = Arc::clone(&parked.state.truncated);
        let approved = decision.approved;
        let via = match approver {
            Approver::Card => "desktop_card",
            Approver::Mode => "auto_by_mode",
        };
        let fall_back = |parked: Parked<S>, auto_cards: Option<Cards>| {
            let session_id = parked.state.session_id.clone();
            let s_epoch = parked.state.session_epoch;
            let s_trunc = Arc::clone(&parked.state.truncated);
            if self.restore_parked(parked) {
                if let Some(cards) = auto_cards {
                    let approval = approval_view("manual", mode, &[]);
                    self.show_cards_for_run(
                        &session_id,
                        s_epoch,
                        &s_trunc,
                        cards,
                        &approval,
                        false,
                    );
                }
            }
        };
        let at = now();
        let outcome = self
            .service
            .with_store(|store| -> Result<_, HostError> {
                let row = store.agent_plan(plan_id)?.ok_or(HostError::NotFound)?;
                let shown_hash = row.plan_hash.clone();
                let intent: Value = serde_json::from_str(&row.plan_json)?;
                let snapshot = match approver {
                    Approver::Card => decision.snapshot.clone(),
                    Approver::Mode => intent
                        .get("card_snapshot")
                        .cloned()
                        .unwrap_or_else(|| json!({})),
                };
                let rewritten = match (&decision.output_dir, approved) {
                    (Some(dir), true) => Some(
                        plan::rewrite_output_dir(&intent, dir).map_err(|_| HostError::Invalid)?,
                    ),
                    (None, true) if plan::missing_output_dir(&intent) => {
                        return Err(HostError::Invalid)
                    }
                    _ => None,
                };
                // Honor the confirm card's NISAR subset choice: bake it into
                // the plan so execution routes NISAR RSLC batches to the
                // subset task path instead of a silent full-scene download.
                // Compose with the output-dir rewrite (when the card also
                // chose a directory) so options.output_root and
                // card_snapshot.output_dir survive both rewrites.
                let rewritten = if approved {
                    let base = rewritten.as_ref().unwrap_or(&intent);
                    match plan::rewrite_nisar_subset(base, &snapshot) {
                        Ok(Some(rewritten)) => Some(rewritten),
                        Ok(None) => rewritten,
                        Err(_) => return Err(HostError::Invalid),
                    }
                } else {
                    rewritten
                };
                let echo_snapshot = if approved {
                    plan::normalize_nisar_subset_echo_snapshot(&intent, &snapshot)
                } else {
                    snapshot.clone()
                };
                let approval = AgentApprovalRow {
                    approval_id: format!("approval-{plan_id}"),
                    plan_id: plan_id.to_owned(),
                    plan_hash_seen: row.plan_hash.clone(),
                    snapshot_json: serde_json::to_string(&echo_snapshot)?,
                    decision: if approved { "approved" } else { "rejected" }.into(),
                    decided_at: at.clone(),
                    decided_via: via.into(),
                    mode: Some(mode.as_str().into()),
                    rewritten_from_plan_hash: None,
                };
                let current = plan::plan_revision(store, &intent)?;
                let decided = match &rewritten {
                    Some(rewritten) => {
                        plan::approve_rewritten(store, plan_id, &approval, rewritten, current, &at)
                            .map(Some)
                    }
                    None => plan::approve(store, plan_id, &approval, current, &at).map(|()| None),
                };
                // After a rewrite the steps run from the rewritten plan, built
                // from what was committed (no second read that could fail
                // after the approval is already in the Store).
                let row = match (&decided, &rewritten) {
                    (Ok(Some(hash)), Some(rewritten)) => AgentPlanRow {
                        plan_json: plan::canonical_json(rewritten)?,
                        plan_hash: hash.clone(),
                        status: "approved".into(),
                        ..row
                    },
                    _ => row,
                };
                let rewrite = rewritten.map(|_| {
                    let card = intent.get("card_snapshot");
                    let text =
                        |key: &str| card.and_then(|card| card.get(key)).and_then(Value::as_str);
                    RewriteRecord {
                        from_plan_hash: shown_hash,
                        from_dir: text("output_dir").map(str::to_owned),
                        from_source: text("output_dir_source").map(str::to_owned),
                    }
                });
                Ok((decided, row, rewrite))
            })
            .and_then(|outcome| outcome);
        // These errors all happen before the decision is written: the run
        // goes back to waiting for the same card.
        let (decided, row, rewrite) = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                fall_back(parked, auto_cards);
                return Err(error);
            }
        };
        // A Store failure while writing the decision rolled back: retryable,
        // not an expiry. A conflict or a plan no longer awaiting a decision
        // is the Store saying the plan expired.
        let decided = match decided {
            Err(PlanError::Store(error))
                if !matches!(error, StoreError::RevisionConflict | StoreError::NotFound) =>
            {
                fall_back(parked, auto_cards);
                return Err(HostError::Store(error));
            }
            decided => decided,
        };
        let status = match (&decided, approved) {
            (Ok(_), true) => "approved",
            (Ok(_), false) => "rejected",
            (Err(_), _) => "expired",
        };
        let rewritten_to = match &decided {
            Ok(Some(hash)) => Some(hash.clone()),
            _ => None,
        };
        let run_id = parked.state.run_id.clone();
        let recorded = Self::with_shared_writer(
            &parked.state.writer,
            &parked.state.force_sealed,
            |writer| {
                self.trace(
                    writer,
                    "approval",
                    &json!({"plan_id": plan_id, "decision": status, "via": via, "mode": mode,
                        "rewritten_from_plan_hash": rewritten_to.as_ref().and(rewrite.as_ref()).map(|r| &r.from_plan_hash)}),
                )
                .and_then(|()| match (&rewrite, &rewritten_to, &decision.output_dir) {
                    // Run records never hold local paths: the directories are
                    // named by their SHA-256.
                    (Some(from), Some(to_hash), Some(dir)) => self.trace(
                        writer,
                        "plan_rewritten",
                        &json!({"plan_id": plan_id, "field": "output_dir",
                            "from": {"source": from.from_source,
                                "sha256": from.from_dir.as_deref().map(|dir| path_digest(&run_id, dir))},
                            "to": {"source": "chosen_on_card", "sha256": path_digest(&run_id, dir)},
                            "from_plan_hash": from.from_plan_hash, "to_plan_hash": to_hash}),
                    ),
                    _ => Ok(()),
                })
            },
        )
        .unwrap_or_else(|| {
            Err(run::RunError::Io(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "run writer already sealed",
            )))
        });
        if let Err(error) = recorded {
            // The decision is in the Store but the run record cannot follow
            // it: the run stops, and the session says so.
            let (run_id, session_id) =
                (parked.state.run_id.clone(), parked.state.session_id.clone());
            let _ = self.seal(parked.state, "failed", Some("[上一轮未完成]"), true);
            let _ = self.append_event_for_run(
                &session_id,
                session_epoch,
                &truncated,
                "error",
                json!({"run_id": run_id, "code": "record_failed", "status": "failed", "plan_id": plan_id}),
            );
            return Err(error.into());
        }
        if let Some(cards) = auto_cards {
            let approval = approval_view("auto_by_mode", mode, &[]);
            self.show_cards_for_run(
                &parked.state.session_id,
                session_epoch,
                &truncated,
                cards,
                &approval,
                status == "approved",
            );
        }
        if self.is_run_stale(&parked.state.session_id, session_epoch, &truncated) {
            return Err(HostError::NotFound);
        }
        let cancel = self.cancel_token(&parked.state.run_id);
        if status == "approved" {
            if let Some(dir) = decision
                .output_dir
                .as_deref()
                .filter(|dir| permission::valid_output_dir(dir))
            {
                let _ = self.update_session(&parked.state.session_id, |summary| {
                    summary.remembered_output_dir = Some(dir.to_owned());
                });
            }
            let spawn_guard = WorkerDoneGuard::acquire(
                &parked.state.worker_done,
                &parked.state.truncated,
                &parked.state.run_dir,
            );
            let s_id = parked.state.session_id.clone();
            let r_id = parked.state.run_id.clone();
            let s_epoch = parked.state.session_epoch;
            let workspace_generation = parked.state.workspace_generation;
            let s_trunc = Arc::clone(&parked.state.truncated);
            self.spawn_guarded_worker(s_id, r_id, s_epoch, s_trunc, spawn_guard, move |host| {
                host.execute_plan(parked, row, cancel, workspace_generation);
            });
        } else {
            let _ = self.append_event_for_run(
                &parked.state.session_id,
                session_epoch,
                &truncated,
                "progress_card",
                json!({"run_id": parked.state.run_id, "plan_id": plan_id, "step_index": null, "tool_id": null, "status": status, "code": format!("plan_{status}")}),
            );
            if status == "expired" {
                let _ = self.append_event_for_run(
                    &parked.state.session_id,
                    session_epoch,
                    &truncated,
                    "error",
                    json!({"run_id": parked.state.run_id, "code": "plan_expired", "status": null, "plan_id": plan_id}),
                );
            }
            let result = unexecuted_plan_result(plan_id, status, &row.plan_json);
            let spawn_guard = WorkerDoneGuard::acquire(
                &parked.state.worker_done,
                &parked.state.truncated,
                &parked.state.run_dir,
            );
            let s_id = parked.state.session_id.clone();
            let r_id = parked.state.run_id.clone();
            let s_epoch = parked.state.session_epoch;
            let s_trunc = Arc::clone(&parked.state.truncated);
            self.spawn_guarded_worker(s_id, r_id, s_epoch, s_trunc, spawn_guard, move |host| {
                host.resume(parked, result, cancel);
            });
        }
        match decided {
            Ok(_) => Ok(()),
            Err(PlanError::Expired) => Err(HostError::Expired),
            Err(error) => Err(error.into()),
        }
    }

    fn execute_plan(
        self: &Arc<Self>,
        mut parked: Parked<S>,
        row: AgentPlanRow,
        cancel: CancellationToken,
        workspace_generation: u64,
    ) {
        let ParkedKind::Plan { ref plan_id } = parked.kind else {
            return;
        };
        let plan_id = plan_id.clone();
        let session_id = parked.state.session_id.clone();
        let run_id = parked.state.run_id.clone();
        let _in_flight_guard = self.begin_run_tool_or_plan(&run_id);
        let session_epoch = parked.state.session_epoch;
        let truncated = Arc::clone(&parked.state.truncated);
        let cancel_tasks_on_truncate = Arc::clone(&parked.state.cancel_tasks_on_truncate);
        let cancel_flag = Arc::clone(&parked.state.cancel_flag);
        let force_sealed = Arc::clone(&parked.state.force_sealed);
        let intent: Value = serde_json::from_str(&row.plan_json).unwrap_or(Value::Null);
        let steps = intent
            .get("steps")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let progress = |index: usize, tool_id: &str, status: &str, created: Vec<&str>| {
            let _ = self.append_event_for_run(
                &session_id,
                session_epoch,
                &truncated,
                "progress_card",
                json!({"run_id": run_id, "plan_id": plan_id, "step_index": index, "tool_id": tool_id,
                    "status": status, "code": null, "created_task_ids": created}),
            );
        };
        let mut results = Vec::new();
        let mut step_vision_msgs: Vec<Message> = Vec::new();
        let mut status = "completed";
        for (index, step) in steps.iter().enumerate() {
            let tool_id = step.get("tool_id").and_then(Value::as_str).unwrap_or("");
            let input = step.get("input").cloned().unwrap_or(Value::Null);
            if cancel.is_cancelled()
                || cancel_flag.load(Ordering::Acquire)
                || force_sealed.load(Ordering::Acquire)
                || self.is_run_stale(&session_id, session_epoch, &truncated)
            {
                status = "cancelled";
                break;
            }
            progress(index, tool_id, "running", vec![]);
            let at = now();
            // The first step re-reads the Store fingerprint: a change after the
            // approval expires the plan. Later steps are bounded by their own
            // per-task revision check in `authorize_step`.
            let outcome = if permission::is_plannable_extension_side_effect_tool(tool_id) {
                let authorized = self.service.with_store(|store| {
                    let current = if index == 0 {
                        plan::plan_revision(store, &intent).map_err(ExecutionError::from)?
                    } else {
                        row.store_revision_seen
                    };
                    executor::authorize_extension_step(
                        store, &plan_id, current, &at, tool_id, &input,
                    )
                });
                match authorized {
                    Ok(Ok(())) => {
                        let event_id = input
                            .get("event_id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let mut clean_step_input = input.clone();
                        if let Some(obj) = clean_step_input.as_object_mut() {
                            obj.remove("event_id");
                        }
                        let mut exec_input = prepare_host_extension_args(
                            tool_id,
                            &clean_step_input,
                            &parked.state.local.user_text,
                        );
                        attach_session_identity(&mut exec_input, &session_id, &run_id);
                        if let Some(obj) = exec_input.as_object_mut() {
                            if let Some(ann) =
                                step.get("host_annotations").and_then(Value::as_object)
                            {
                                for (k, v) in ann {
                                    obj.insert(k.clone(), v.clone());
                                }
                            }
                            obj.insert(
                                "_eostage_approval_plan_id".to_owned(),
                                Value::String(plan_id.clone()),
                            );
                        }
                        if tool_id.starts_with("mcp__") {
                            if let Some(obj) = exec_input.as_object_mut() {
                                obj.remove("_eostage_approval_plan_id");
                            }
                        }
                        match self
                            .service
                            .application_call_extension_tool_for_session_cancellable(
                                tool_id,
                                &exec_input,
                                &session_id,
                                &run_id,
                                &cancel_flag,
                            ) {
                            Some(Ok(mut val)) => {
                                if cancel.is_cancelled()
                                    || cancel_flag.load(Ordering::Acquire)
                                    || force_sealed.load(Ordering::Acquire)
                                {
                                    let _ = self
                                        .service
                                        .with_store(|store| store.expire_agent_plan(&plan_id));
                                    progress(index, tool_id, "failed", vec![]);
                                    status = "cancelled";
                                    break;
                                }
                                let vision_msg =
                                    take_validated_tool_vision_message(&mut val, tool_id);
                                let rec = match Self::with_shared_writer(
                                    &parked.state.writer,
                                    &parked.state.force_sealed,
                                    |writer| {
                                        parked.state.executor.record_extension_execution(
                                            tool_id, &event_id, &val, writer, &at,
                                        )
                                    },
                                ) {
                                    Some(res) => res,
                                    None => {
                                        status = "cancelled";
                                        break;
                                    }
                                };
                                match rec {
                                    Ok(_)
                                        if val.get("ok").and_then(Value::as_bool)
                                            == Some(false) =>
                                    {
                                        let _ = self
                                            .service
                                            .with_store(|store| store.expire_agent_plan(&plan_id));
                                        Err(ExecutionError::Service(executor::ErrorClass::Business))
                                    }
                                    Ok(safe) => {
                                        if let Some(msg) = vision_msg {
                                            step_vision_msgs.push(msg);
                                        }
                                        Ok(safe)
                                    }
                                    Err(e) => {
                                        let _ = self
                                            .service
                                            .with_store(|store| store.expire_agent_plan(&plan_id));
                                        Err(e)
                                    }
                                }
                            }
                            Some(Err(_err)) => {
                                let _ = self
                                    .service
                                    .with_store(|store| store.expire_agent_plan(&plan_id));
                                Err(ExecutionError::Service(executor::ErrorClass::Business))
                            }
                            None => {
                                let _ = self
                                    .service
                                    .with_store(|store| store.expire_agent_plan(&plan_id));
                                Err(ExecutionError::ToolDenied)
                            }
                        }
                    }
                    Ok(Err(error)) => {
                        let _ = self
                            .service
                            .with_store(|store| store.expire_agent_plan(&plan_id));
                        Err(error)
                    }
                    Err(_) => {
                        let _ = self
                            .service
                            .with_store(|store| store.expire_agent_plan(&plan_id));
                        Err(ExecutionError::ToolDenied)
                    }
                }
            } else {
                let authorized = self.service.with_store(|store| {
                    let current = if index == 0 {
                        plan::plan_revision(store, &intent).map_err(ExecutionError::from)?
                    } else {
                        row.store_revision_seen
                    };
                    executor::authorize_step(store, &plan_id, current, &at, tool_id, &input)
                });
                match authorized {
                    Ok(Ok(tool)) => {
                        let batch_items = if is_local_file_tool(tool_id)
                            && input
                                .get("batch_id")
                                .and_then(Value::as_str)
                                .is_some_and(|id| !id.trim().is_empty())
                        {
                            self.load_frozen_batch_items(&session_id, &run_id, &input)
                                .map(Some)
                        } else {
                            Ok(None)
                        };
                        let working_aoi_for_export = if tool_id == "export_spatial_vector"
                            && input.get("use_working_aoi") == Some(&json!(true))
                        {
                            self.session_working_aoi_if_initialized(&session_id)
                        } else {
                            None
                        };
                        match batch_items {
                            Ok(batch_items) => {
                                let Parked { state, .. } = &mut parked;
                                let RunState {
                                    executor: executor_state,
                                    writer,
                                    force_sealed: state_force_sealed,
                                    ..
                                } = state;
                                executor_state.dispatch_authorized_with_context_and_tracer(
                                    &tool,
                                    &input,
                                    &at,
                                    &executor::SubmitContext {
                                        batch_items: batch_items.as_deref(),
                                        working_aoi: working_aoi_for_export.as_ref(),
                                    },
                                    |kind, payload| {
                                        Self::with_shared_writer(writer, state_force_sealed, |w| {
                                            self.trace(w, kind, payload)
                                        })
                                        .unwrap_or_else(
                                            || {
                                                Err(run::RunError::Io(std::io::Error::new(
                                                    std::io::ErrorKind::BrokenPipe,
                                                    "run writer already sealed",
                                                )))
                                            },
                                        )
                                    },
                                )
                            }
                            Err(error) => Err(error),
                        }
                    }
                    Ok(Err(error)) => Err(error),
                    Err(_) => Err(ExecutionError::ToolDenied),
                }
            };
            let landed = parked.state.executor.take_created_tasks();
            if !landed.is_empty() {
                if truncated.load(Ordering::Acquire) {
                    if cancel_tasks_on_truncate.load(Ordering::Acquire) {
                        for tid in &landed {
                            let _ = self.cancel_agent_task(tid);
                        }
                    }
                } else {
                    self.note_agent_tasks(&session_id, &landed);
                    self.announce_activity(&[session_id.as_str()]);
                }
            }
            let outcome = match outcome {
                Ok(summary)
                    if tool_id == "working_aoi_set"
                        && !self.is_run_stale(&session_id, session_epoch, &truncated) =>
                {
                    let persisted_aoi = if input.get("clear") == Some(&json!(true)) {
                        json!({"state": "none"})
                    } else {
                        self.service
                            .application_preview_working_aoi_set(&input)
                            .unwrap_or_else(|_| summary.clone())
                    };
                    match self.update_workspace_state_for_run(
                        &session_id,
                        session_epoch,
                        &truncated,
                        |ws| {
                            ws.session_id = session_id.clone();
                            ws.initialized = true;
                            ws.working_aoi = persisted_aoi;
                        },
                    ) {
                        Ok(_) => Ok(summary),
                        Err(error) => Err(ExecutionError::Io(std::io::Error::other(format!(
                            "workspace persistence failed: {error}"
                        )))),
                    }
                }
                other => other,
            };
            match outcome {
                Ok(mut summary) => {
                    let local_summary = parked.state.executor.take_local_summary();
                    let progress_summary = local_summary.as_ref().unwrap_or(&summary);
                    let created = if tool_id == "create_task"
                        && summary.get("created") == Some(&json!(true))
                    {
                        summary
                            .get("task_id")
                            .and_then(Value::as_str)
                            .into_iter()
                            .collect()
                    } else {
                        vec![]
                    };
                    progress(index, tool_id, "done", created);
                    let step_ui_card = if tool_id.starts_with("mcp__") {
                        ui_card_payload(Some(progress_summary))
                    } else {
                        None
                    };
                    if is_local_file_tool(tool_id) || step_ui_card.is_some() {
                        if is_local_file_tool(tool_id) {
                            if let Some(path) = export_card_payload(Some(progress_summary))
                                .and_then(|card| {
                                    card.get("path").and_then(Value::as_str).map(str::to_owned)
                                })
                            {
                                self.note_exported_file(&path);
                            }
                        }
                        let _ = self.append_event_for_run(
                            &session_id,
                            session_epoch,
                            &truncated,
                            "tool_round",
                            json!({
                                "run_id": run_id,
                                "call_id": format!("{plan_id}-{index}"),
                                "tool_id": tool_id,
                                "status": "done",
                                "summary_zh": summary_zh(tool_id, &summary),
                                "export_card": export_card_payload(Some(progress_summary)),
                                "ui_card": step_ui_card,
                            }),
                        );
                    } else if let Some(geo_out) = geo_compute_card_payload(tool_id, Some(&summary))
                    {
                        let (geo_round_status, geo_is_error) =
                            match geo_out.get("status").and_then(Value::as_str) {
                                Some("cancelled") => ("cancelled", true),
                                Some("failed" | "timed_out") => ("failed", true),
                                _ => ("done", false),
                            };
                        let _ = self.append_event_for_run(
                            &session_id,
                            session_epoch,
                            &truncated,
                            "tool_round",
                            json!({
                                "run_id": run_id,
                                "call_id": format!("{plan_id}-{index}"),
                                "tool_id": tool_id,
                                "status": geo_round_status,
                                "is_error": geo_is_error,
                                "summary_zh": summary_zh(tool_id, &summary),
                                "geo_compute_output": geo_out,
                            }),
                        );
                    }
                    if tool_id == "working_aoi_set"
                        && !self.is_run_stale(&session_id, session_epoch, &truncated)
                    {
                        let state_str = summary
                            .get("state")
                            .and_then(Value::as_str)
                            .unwrap_or("none")
                            .to_owned();
                        let display_name = summary
                            .get("display_name")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        let bbox = summary
                            .get("bbox")
                            .and_then(Value::as_array)
                            .and_then(|arr| {
                                arr.iter().map(Value::as_f64).collect::<Option<Vec<f64>>>()
                            });
                        let _ = self.append_event_for_run(
                            &session_id,
                            session_epoch,
                            &truncated,
                            "workspace_sync",
                            json!({
                                "run_id": run_id,
                                "action": "aoi_changed",
                                "display_name": display_name,
                                "bbox": bbox,
                            }),
                        );
                        self.notify_for_run(
                            &session_id,
                            session_epoch,
                            &truncated,
                            AgentHostNotification::AoiChanged {
                                session_id: session_id.clone(),
                                run_id: run_id.clone(),
                                state: state_str,
                                display_name,
                                bbox,
                            },
                        );
                    } else if tool_id == "search_start"
                        && summary.get("stage").and_then(Value::as_str) == Some("done")
                    {
                        self.record_search_batch(
                            &session_id,
                            &run_id,
                            (session_epoch, &truncated, workspace_generation),
                            &summary,
                            &parked.state.writer,
                            &parked.state.force_sealed,
                        );
                        if let Some(req_id) = summary
                            .get("request_id")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                        {
                            parked
                                .state
                                .circuit_breaker
                                .observe_search_progress(&req_id, &mut summary);
                        }
                    }
                    let mut done = json!({"tool_id": tool_id, "status": "done", "result": summary});
                    if tool_id == "search_start"
                        && done["result"].get("terminal") == Some(&Value::Bool(false))
                    {
                        done["next_action_zh"] = json!(
                            "检索仍在后台进行，请立即调用 search_progress 传入该 request_id 获取最终检索批次，切勿直接结束回答。"
                        );
                    }
                    if tool_id == "search_start" {
                        if let Some(assessment) =
                            step.pointer("/host_annotations/clarification_assessment")
                        {
                            done["clarification_assessment"] = assessment.clone();
                            if let Some(hint) = assessment
                                .get("assumptions_markdown_hint_zh")
                                .and_then(Value::as_str)
                                .filter(|s| !s.trim().is_empty())
                            {
                                done["assumptions_hint"] = json!(hint);
                            }
                        }
                    }
                    if tool_id == "create_task" {
                        // L4 r8 D4: say where the directory came from, so
                        // the model does not guess (never the path itself).
                        let source = intent
                            .pointer("/card_snapshot/output_dir_source")
                            .and_then(Value::as_str);
                        done["output_dir_source"] = json!(source);
                        done["output_dir_note_zh"] = json!(output_dir_note_zh(source));
                    }
                    results.push(done);
                }
                Err(ExecutionError::Guardrail(rejection)) => {
                    progress(index, tool_id, "failed", vec![]);
                    let mut result = host::sanitize(&rejection.result());
                    let _ = Self::with_shared_writer(
                        &parked.state.writer,
                        &parked.state.force_sealed,
                        |writer| {
                            self.record_guardrail_rejection(
                                writer,
                                &rejection.event(),
                                Some((&plan_id, index)),
                            );
                            self.record_denial(writer, &rejection.event());
                        },
                    );
                    result["tool_id"] = json!(tool_id);
                    result["status"] = json!("failed");
                    results.push(
                        crate::error_prescriptions::enrich_tool_result_with_prescription(result),
                    );
                    status = "failed";
                    break;
                }
                Err(ExecutionError::Plan(PlanError::Expired)) => {
                    progress(index, tool_id, "expired", vec![]);
                    let _ = self.append_event_for_run(
                        &session_id,
                        session_epoch,
                        &truncated,
                        "error",
                        json!({"run_id": run_id, "code": "plan_expired", "status": null, "plan_id": plan_id}),
                    );
                    results.push(json!({"tool_id": tool_id, "status": "expired"}));
                    status = "expired";
                    break;
                }
                Err(error) => {
                    progress(index, tool_id, "failed", vec![]);
                    // L4 r7: the model got only {"code":"denied"}; the step
                    // result now says why, and the run record keeps it.
                    let denial = ToolDenial::of_execution(&error, tool_id, &input);
                    let mut result = denial.result(&input);
                    let _ = Self::with_shared_writer(
                        &parked.state.writer,
                        &parked.state.force_sealed,
                        |writer| {
                            self.record_denial(
                                writer,
                                &denial.event(&result, Some((&plan_id, index))),
                            );
                        },
                    );
                    result["tool_id"] = json!(tool_id);
                    result["status"] = json!("failed");
                    results.push(
                        crate::error_prescriptions::enrich_tool_result_with_prescription(result),
                    );
                    status = "failed";
                    break;
                }
            }
        }
        if status == "cancelled"
            || cancel.is_cancelled()
            || cancel_flag.load(Ordering::Acquire)
            || truncated.load(Ordering::Acquire)
        {
            let _ = self
                .service
                .with_store(|store| store.expire_agent_plan(&plan_id));
            if matches!(
                self.seal(parked.state, "cancelled", Some("[上一轮已取消]"), true),
                Ok(true)
            ) {
                self.seal_open_stream_events_for_run(
                    &session_id,
                    session_epoch,
                    &truncated,
                    &run_id,
                    "cancelled",
                    "工具执行已取消",
                );
                let _ = self.append_event_for_run(
                    &session_id,
                    session_epoch,
                    &truncated,
                    "error",
                    json!({"run_id": run_id, "code": "cancelled", "status": "cancelled", "plan_id": plan_id}),
                );
            }
            return;
        }
        if force_sealed.load(Ordering::Acquire) {
            return;
        }
        let completed_step_count = results
            .iter()
            .filter(|r| r.get("status").and_then(Value::as_str) == Some("done"))
            .count();
        let total_step_count = steps.len();
        let mut plan_outcome = json!({"plan_id": plan_id, "status": status, "steps": results});
        if matches!(status, "failed" | "expired") && completed_step_count > 0 {
            let skipped_step_count = total_step_count.saturating_sub(results.len());
            if let Some(obj) = plan_outcome.as_object_mut() {
                obj.insert("partial_failure".into(), json!(true));
                obj.insert("completed_step_count".into(), json!(completed_step_count));
                obj.insert("total_step_count".into(), json!(total_step_count));
                obj.insert("skipped_step_count".into(), json!(skipped_step_count));
                obj.insert(
                    "retry_guidance_zh".into(),
                    json!(
                        "计划在前序步骤已完成后于后续步骤失败。已完成步骤已持久化并受宿主幂等键保护，切勿重复提交已完成步骤；如需续跑，仅围绕未完成步骤修正后重新提交。"
                    ),
                );
            }
        }
        self.resume_with_vision(parked, plan_outcome, step_vision_msgs, cancel);
    }

    fn resume(self: &Arc<Self>, parked: Parked<S>, result: Value, cancel: CancellationToken) {
        self.resume_with_vision(parked, result, Vec::new(), cancel);
    }

    fn resume_with_vision(
        self: &Arc<Self>,
        parked: Parked<S>,
        result: Value,
        vision_msgs: Vec<Message>,
        cancel: CancellationToken,
    ) {
        let Parked {
            mut state, call_id, ..
        } = parked;
        if self.is_run_stale(&state.session_id, state.session_epoch, &state.truncated) {
            return;
        }
        state.checkpoint.pending_call = None;
        state.checkpoint.messages.push(Message {
            role: "tool".into(),
            content: json!({"id": call_id, "result": privacy::scrub(&result)}).to_string(),
        });
        if let Some(pos) = state
            .checkpoint
            .messages
            .iter()
            .rposition(|m| m.role == "assistant_tool_calls")
        {
            let tail_all_tools = state.checkpoint.messages[pos + 1..]
                .iter()
                .all(|m| m.role == "tool");
            if tail_all_tools {
                let expected_ids: Vec<String> =
                    serde_json::from_str::<Value>(&state.checkpoint.messages[pos].content)
                        .ok()
                        .and_then(|v| v.get("tool_calls").and_then(Value::as_array).cloned())
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|c| c.get("id").and_then(Value::as_str).map(str::to_owned))
                        .collect();
                let mut got_ids = std::collections::HashSet::new();
                for tool_msg in &state.checkpoint.messages[pos + 1..] {
                    if let Ok(v) = serde_json::from_str::<Value>(&tool_msg.content) {
                        if let Some(id) = v.get("id").and_then(Value::as_str) {
                            got_ids.insert(id.to_owned());
                        }
                    }
                }
                for sibling_id in expected_ids {
                    if !got_ids.contains(&sibling_id) {
                        let placeholder = json!({
                            "status": "skipped_after_interrupt",
                            "note_zh": "因同轮需要优先等待用户确认或答复，此并列工具调用未继续执行。"
                        });
                        state.checkpoint.messages.push(Message {
                            role: "tool".into(),
                            content: json!({"id": sibling_id, "result": placeholder}).to_string(),
                        });
                    }
                }
            }
        }
        state.checkpoint.tool_results.push(result);
        for vmsg in merge_step_vision_messages(vision_msgs) {
            state.checkpoint.messages.push(vmsg);
        }
        self.drive(state, cancel);
    }

    /// Submits user answers (or dismissal) to a parked `ask_user_question` prompt
    /// and resumes the exact same run in-place.
    pub fn question_answer(
        self: &Arc<Self>,
        question_id: &str,
        answers: Value,
        dismissed: bool,
    ) -> Result<Value, HostError> {
        if !valid_id(question_id) {
            return Err(HostError::Invalid);
        }
        let (mut parked, _caller_guard) = self.take_parked_question(question_id)?;
        let session_id = parked.state.session_id.clone();
        let run_id = parked.state.run_id.clone();
        self.record_run_progress(&run_id);
        let session_epoch = parked.state.session_epoch;
        let truncated = Arc::clone(&parked.state.truncated);
        if self.is_run_stale(&session_id, session_epoch, &truncated) {
            return Err(HostError::NotFound);
        }

        let mut payload = match &parked.kind {
            ParkedKind::Question { payload, .. } => payload.clone(),
            ParkedKind::Plan { .. } => return Err(HostError::Invalid),
        };
        let question_items: Vec<Value> = payload
            .get("questions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let (status_str, normalized_answers, summary_zh, tool_result) = if dismissed {
            let summary = "用户跳过了此问题".to_owned();
            let result = json!({
                "question_id": question_id,
                "status": "dismissed",
                "dismissed": true,
                "answers": [],
                "answer_summary_zh": summary,
            });
            ("dismissed", Vec::new(), summary, result)
        } else {
            let raw_list: Vec<Value> = match answers {
                Value::Array(items) => items,
                Value::Object(_) => vec![answers],
                _ => {
                    self.restore_parked(parked);
                    return Err(HostError::Invalid);
                }
            };
            if raw_list.is_empty() || raw_list.len() > 4 {
                self.restore_parked(parked);
                return Err(HostError::Invalid);
            }
            let mut normalized: Vec<insar_core::AgentQuestionAnswer> =
                Vec::with_capacity(raw_list.len());
            let mut summary_parts: Vec<String> = Vec::new();
            for item_val in raw_list {
                let parsed: insar_core::AgentQuestionAnswer = match serde_json::from_value(item_val)
                {
                    Ok(ans) => ans,
                    Err(_) => {
                        self.restore_parked(parked);
                        return Err(HostError::Invalid);
                    }
                };
                let qid = parsed.question_id.trim().to_owned();
                if qid.is_empty() || qid.chars().count() > 64 {
                    self.restore_parked(parked);
                    return Err(HostError::Invalid);
                }
                let matched_question = if question_items.is_empty() {
                    None
                } else {
                    match question_items
                        .iter()
                        .find(|q| q.get("id").and_then(Value::as_str) == Some(qid.as_str()))
                    {
                        Some(found) => Some(found),
                        None => {
                            self.restore_parked(parked);
                            return Err(HostError::Invalid);
                        }
                    }
                };
                let mut clean_values = Vec::new();
                for v in parsed.values.iter().take(8) {
                    let s = sanitize_user_question_text(v, 160);
                    if !s.trim().is_empty() && !clean_values.contains(&s) {
                        clean_values.push(s);
                    }
                }
                let mut clean_labels = Vec::new();
                for l in parsed.labels_zh.iter().take(8) {
                    let s = sanitize_user_question_text(l, 120);
                    if !s.trim().is_empty() && !clean_labels.contains(&s) {
                        clean_labels.push(s);
                    }
                }
                if clean_labels.is_empty() && !clean_values.is_empty() {
                    if let Some(q_obj) = matched_question {
                        if let Some(opts) = q_obj.get("options").and_then(Value::as_array) {
                            for val in &clean_values {
                                if let Some(lbl) = opts.iter().find_map(|o| {
                                    (o.get("value").and_then(Value::as_str) == Some(val.as_str()))
                                        .then(|| o.get("label_zh").and_then(Value::as_str))
                                        .flatten()
                                }) {
                                    clean_labels.push(sanitize_user_question_text(lbl, 120));
                                }
                            }
                        }
                    }
                }
                let allow_custom = matched_question
                    .and_then(|q| q.get("allow_custom").and_then(Value::as_bool))
                    .unwrap_or(true);
                let clean_custom = parsed
                    .custom_text
                    .as_deref()
                    .map(|raw| sanitize_user_question_text(raw, 240))
                    .map(|s| s.trim().to_owned())
                    .filter(|s| allow_custom && !s.is_empty());

                if clean_values.is_empty() && clean_labels.is_empty() && clean_custom.is_none() {
                    continue;
                }

                let mut segs: Vec<String> = Vec::new();
                if !clean_labels.is_empty() {
                    segs.push(clean_labels.join("、"));
                } else if !clean_values.is_empty() {
                    segs.push(clean_values.join("、"));
                }
                if let Some(ref custom) = clean_custom {
                    segs.push(format!("补充: {custom}"));
                }
                let body = segs.join("；");
                if !body.is_empty() {
                    let prefix = matched_question
                        .and_then(|q| q.get("header_zh").and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|h| question_items.len() > 1 && !h.is_empty());
                    if let Some(h) = prefix {
                        summary_parts.push(format!("{h}: {body}"));
                    } else {
                        summary_parts.push(body);
                    }
                }

                normalized.push(insar_core::AgentQuestionAnswer {
                    question_id: qid,
                    values: clean_values,
                    labels_zh: clean_labels,
                    custom_text: clean_custom,
                });
            }
            if normalized.is_empty() {
                self.restore_parked(parked);
                return Err(HostError::Invalid);
            }
            let exact_codes: std::collections::HashSet<String> = normalized
                .iter()
                .flat_map(|answer| {
                    answer
                        .values
                        .iter()
                        .chain(answer.custom_text.iter())
                        .filter_map(|value| normalize_admin_code(value))
                })
                .filter(|code| parked.state.pending_admin_candidates.contains_key(code))
                .collect();
            let selected_candidates: Vec<(String, String)> = if !exact_codes.is_empty() {
                parked
                    .state
                    .pending_admin_candidates
                    .iter()
                    .filter(|(code, _)| exact_codes.contains(*code))
                    .map(|(code, name)| (code.clone(), name.clone()))
                    .collect()
            } else {
                let label_matches: Vec<(String, String)> = parked
                    .state
                    .pending_admin_candidates
                    .iter()
                    .filter(|(_, name)| {
                        normalized
                            .iter()
                            .any(|answer| answer.labels_zh.iter().any(|label| label == *name))
                    })
                    .map(|(code, name)| (code.clone(), name.clone()))
                    .collect();
                if label_matches.len() == 1 {
                    label_matches
                } else {
                    Vec::new()
                }
            };
            if !selected_candidates.is_empty() {
                let mut changed = false;
                for (code, name) in selected_candidates {
                    if parked.state.verified_admin_codes.len() < MAX_VERIFIED_ADMIN_CODES {
                        parked.state.pending_admin_candidates.remove(&code);
                        parked.state.verified_admin_codes.insert(code.clone());
                        parked.state.verified_admin_names.insert(code, name);
                        changed = true;
                    } else {
                        parked.state.pending_admin_overflow = true;
                        changed = true;
                    }
                }
                if changed {
                    let snapshot = parked.state.verified_admin_codes.clone();
                    let pending = parked.state.pending_admin_candidates.clone();
                    let overflow = parked.state.pending_admin_overflow;
                    self.save_session_verified_admin_codes_for_run(
                        &session_id,
                        session_epoch,
                        &truncated,
                        &snapshot,
                        &pending,
                        overflow,
                    );
                }
            }
            let summary = sanitize_user_question_text(&summary_parts.join(" | "), 240);
            let result = json!({
                "question_id": question_id,
                "status": "answered",
                "dismissed": false,
                "answers": normalized,
                "answer_summary_zh": summary,
            });
            ("answered", normalized, summary, result)
        };

        if let ParkedKind::Question {
            payload: ref mut parked_payload,
            ..
        } = parked.kind
        {
            parked_payload["status"] = json!(status_str);
            parked_payload["answers"] = serde_json::to_value(&normalized_answers)?;
            parked_payload["answer_summary_zh"] = json!(summary_zh);
            payload = parked_payload.clone();
        }
        let _ =
            Self::with_shared_writer(&parked.state.writer, &parked.state.force_sealed, |writer| {
                self.trace(
                    writer,
                    "tool_result",
                    &json!({
                        "tool_id": "ask_user_question",
                        "question_id": question_id,
                        "status": status_str,
                        "answer_count": normalized_answers.len(),
                    }),
                )
            });
        let _ = self.append_event_for_run(
            &session_id,
            session_epoch,
            &truncated,
            "question_card",
            payload.clone(),
        );

        let cancel = self.cancel_token(&run_id);
        if cancel.is_cancelled() || self.is_run_stale(&session_id, session_epoch, &truncated) {
            if !self.is_run_stale(&session_id, session_epoch, &truncated) {
                let _ = self.seal(parked.state, "cancelled", Some("[上一轮已取消]"), true);
            }
            return Err(HostError::NotFound);
        }

        let spawn_guard = WorkerDoneGuard::acquire(
            &parked.state.worker_done,
            &parked.state.truncated,
            &parked.state.run_dir,
        );
        let s_id = parked.state.session_id.clone();
        let r_id = parked.state.run_id.clone();
        let s_epoch = parked.state.session_epoch;
        let s_trunc = Arc::clone(&parked.state.truncated);
        let newly_resolved_axes = if dismissed {
            BTreeSet::new()
        } else {
            insar_core::decision_axes::resolved_axes_from_question_payload(&payload)
        };
        let next_retrieval_state = if dismissed {
            if is_retrieval_clarification_question(&payload) {
                Some(insar_core::decision_axes::RetrievalQuestionState::Dismissed)
            } else {
                None
            }
        } else if !newly_resolved_axes.is_empty() {
            Some(insar_core::decision_axes::RetrievalQuestionState::Answered)
        } else {
            None
        };
        self.spawn_guarded_worker(s_id, r_id, s_epoch, s_trunc, spawn_guard, move |host| {
            let mut parked = parked;
            parked
                .state
                .resolved_retrieval_axes
                .extend(newly_resolved_axes);
            if let Some(next_state) = next_retrieval_state {
                parked.state.retrieval_question_state = next_state;
            }
            host.resume(parked, tool_result, cancel);
        });
        payload["ok"] = json!(true);
        Ok(payload)
    }

    fn humanize_store_ref_label(&self, store: &TaskStore, kind: &str, id: &str) -> Option<String> {
        match kind {
            "batch" => {
                let count = store.count_batch_candidate_rows(id).ok();
                let ds_name = store
                    .query_snapshot_json(id)
                    .ok()
                    .flatten()
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .and_then(|snap| {
                        let provider = snap
                            .get("provider_id")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let query_map = snap
                            .get("query")
                            .and_then(Value::as_object)
                            .or_else(|| snap.as_object())?;
                        if let Some(res_id) = source_resource_id(provider, query_map) {
                            if let Some(zh) = self.source_display_name(&res_id) {
                                return Some(zh);
                            }
                        }
                        query_map
                            .get("logical_dataset")
                            .or_else(|| query_map.get("dataset"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    });
                match (ds_name, count) {
                    (Some(name), Some(n)) => Some(format!("{name} · {n} 景")),
                    (Some(name), None) => Some(name),
                    (None, Some(n)) => Some(format!("检索结果 · {n} 景")),
                    (None, None) => None,
                }
            }
            "task" => {
                let task = store.load_task_record(id).ok().flatten()?;
                let count = task.runtime.selected_item_ids.len();
                let ds_name = source_resource_id(&task.snapshot.provider_id, &task.snapshot.query)
                    .and_then(|res_id| self.source_display_name(&res_id))
                    .or_else(|| {
                        task.snapshot
                            .query
                            .get("logical_dataset")
                            .or_else(|| task.snapshot.query.get("dataset"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    });
                match (ds_name, count > 0) {
                    (Some(name), true) => Some(format!("{name}（{count} 景）")),
                    (Some(name), false) => Some(name),
                    (None, true) => Some(format!("下载任务（{count} 景）")),
                    (None, false) => None,
                }
            }
            _ => None,
        }
    }

    /// Natural Markdown is accepted first-class (`structured == false`); only a
    /// broken JSON wrapper (`{...` or ```` ```json ```` that failed to parse)
    /// records `conclusion_unparsed`. When `answer.claims` is empty on a clean
    /// Markdown conclusion, verified provenance claims are auto-derived from
    /// batches and tasks observed during this run.
    fn conclude(
        self: &Arc<Self>,
        mut state: RunState<S>,
        mut answer: StructuredAnswer,
        structured: bool,
        reasoning_text: &str,
        thinking_ms: Option<u64>,
    ) -> Result<(), HostError> {
        let session_epoch = state.session_epoch;
        let truncated = Arc::clone(&state.truncated);
        if self.is_run_stale(&state.session_id, session_epoch, &truncated) {
            return Ok(());
        }
        let broken_json = {
            let trimmed = answer.text.trim_start();
            !structured && (trimmed.starts_with('{') || trimmed.starts_with("```json"))
        };
        if !structured && !broken_json {
            if let Some(manifest) = state.goal_manifest.as_ref() {
                if manifest.needs_disclosure_in(&answer.text) {
                    if let Some(suffix) = manifest.honest_disclosure_suffix() {
                        if answer.text.trim().is_empty() {
                            answer.text = suffix;
                        } else {
                            answer.text = format!("{}\n\n{}", answer.text.trim_end(), suffix);
                        }
                    }
                }
            }
        }
        let mut shown = Vec::new();
        let mut claims: Vec<citation::Claim> = answer
            .claims
            .iter()
            .map(|claim| {
                let (refs, labels): (Vec<_>, Vec<_>) =
                    claim.refs.iter().map(|raw| reference(raw)).unzip();
                shown.push(labels);
                citation::Claim {
                    statement: claim.statement.clone(),
                    category: "observed".into(),
                    refs,
                }
            })
            .collect();
        let checked = self.service.with_store(|store| {
            let events = run::read_sealed(&self.root, store, &state.run_id)?;
            if !structured && !broken_json && claims.is_empty() {
                let mut seen_batches = std::collections::HashSet::new();
                let mut seen_tasks = std::collections::HashSet::new();
                for event in &events {
                    if event.kind == "tool_result" {
                        if let Some(batch_id) = event
                            .payload
                            .pointer("/summary/search_batch_id")
                            .and_then(Value::as_str)
                        {
                            if seen_batches.insert(batch_id.to_owned())
                                && store.search_batch_exists(batch_id).unwrap_or(false)
                            {
                                let (r, label) = reference(&format!("batch:{batch_id}"));
                                shown.push(vec![label]);
                                claims.push(citation::Claim {
                                    statement: "本次检索结果批次".into(),
                                    category: "observed".into(),
                                    refs: vec![r],
                                });
                            }
                        }
                        if let Some(task_id) = event
                            .payload
                            .pointer("/summary/task_id")
                            .and_then(Value::as_str)
                        {
                            if seen_tasks.insert(task_id.to_owned())
                                && store
                                    .load_task_record(task_id)
                                    .is_ok_and(|task| task.is_some())
                            {
                                let (r, label) = reference(&format!("task:{task_id}"));
                                shown.push(vec![label]);
                                claims.push(citation::Claim {
                                    statement: "本次下载任务状态".into(),
                                    category: "observed".into(),
                                    refs: vec![r],
                                });
                            }
                        }
                    } else if event.kind == "execution" {
                        if let Some(task_id) = event.payload.get("task_id").and_then(Value::as_str)
                        {
                            if seen_tasks.insert(task_id.to_owned())
                                && store
                                    .load_task_record(task_id)
                                    .is_ok_and(|task| task.is_some())
                            {
                                let (r, label) = reference(&format!("task:{task_id}"));
                                shown.push(vec![label]);
                                claims.push(citation::Claim {
                                    statement: "本次下载任务状态".into(),
                                    category: "observed".into(),
                                    refs: vec![r],
                                });
                            }
                        }
                    }
                }
            }
            let checked = citation::check_answer(
                &self.root,
                store,
                &state.run_id,
                &citation::Answer {
                    text: answer.text.clone(),
                    claims: Some(claims),
                },
            )?;
            for claim_refs in &mut shown {
                for shown_ref in claim_refs.iter_mut() {
                    let kind = shown_ref["kind"].as_str().unwrap_or("").to_owned();
                    let id = shown_ref["id"].as_str().unwrap_or("").to_owned();
                    if let Some(human_label) = self.humanize_store_ref_label(store, &kind, &id) {
                        shown_ref["label"] = json!(human_label);
                    }
                }
            }
            Ok::<_, citation::CitationError>((checked, events))
        })?;
        let (checked, events) = checked.map_err(|error| match error {
            citation::CitationError::Run(error) => error,
        })?;
        let fact_report = if !structured && !broken_json {
            let report = crate::fact_verifier::verify_trace_reply(&events, &answer.text);
            if let Some(suffix) = report.audit_suffix_zh() {
                if answer.text.trim().is_empty() {
                    answer.text = suffix;
                } else {
                    answer.text = format!("{}\n\n{}", answer.text.trim_end(), suffix);
                }
            }
            Some(report)
        } else {
            None
        };
        let verified = checked.claims.iter().filter(|c| c.verified).count();
        if answer.text.trim().is_empty() {
            let tool_steps = events
                .iter()
                .filter(|event| matches!(event.kind.as_str(), "tool_result" | "execution"))
                .count();
            if tool_steps > 0 {
                answer.text = format!(
                    "已完成 {tool_steps} 项工具调用，但模型未返回文字总结；相关检索结果与工作区状态已在页面更新，可查看面板或继续追问。"
                );
            }
        }
        if broken_json
            && Self::with_shared_writer(&state.writer, &state.force_sealed, |writer| {
                writer.append(
                    "conclusion_unparsed",
                    &json!({"chars": answer.text.chars().count()}),
                )
            })
            .transpose()?
            .is_none()
        {
            return Ok(());
        }
        let clean_thinking = history::outbound_text(reasoning_text.trim());
        let mut answer_trace = json!({"claims": checked.claims.len(), "verified": verified});
        if let Some(report) = &fact_report {
            answer_trace["fact_checked_claims"] = json!(report.checked_claims);
            answer_trace["fact_mismatches"] = json!(report.mismatches.len());
        }
        if !clean_thinking.is_empty() || thinking_ms.is_some() {
            answer_trace["thinking_ms"] = json!(thinking_ms);
            answer_trace["reasoning_chars"] = json!(clean_thinking.chars().count());
        }
        if self.is_run_stale(&state.session_id, session_epoch, &truncated) {
            return Ok(());
        }
        let source_ledger = std::mem::take(&mut state.source_ledger);
        if Self::with_shared_writer(&state.writer, &state.force_sealed, |writer| {
            writer.append("answer", &answer_trace)
        })
        .transpose()?
        .is_none()
        {
            return Ok(());
        }
        let session_id = state.session_id.clone();
        let run_id = state.run_id.clone();
        let closing_text = answer.text.clone();
        let pending_follow_ups = {
            let aborted = state.cancel_flag.load(Ordering::Acquire)
                || lock(&self.live)
                    .get(&run_id)
                    .is_some_and(|entry| entry.abort_fence.is_aborted());
            if aborted {
                state.steer_queue.clear_on_abort();
                Vec::new()
            } else {
                state.steer_queue.drain_follow_ups()
            }
        };
        if !self.seal(state, "completed", Some(&closing_text), true)? {
            return Ok(());
        }
        if self.is_run_stale(&session_id, session_epoch, &truncated) {
            return Ok(());
        }
        let claims: Vec<Value> = checked
            .claims
            .iter()
            .zip(shown)
            .map(|(claim, refs)| {
                let refs: Vec<Value> = refs
                    .into_iter()
                    .map(|mut shown_ref| {
                        let kind = shown_ref["kind"].as_str().unwrap_or("");
                        let id = shown_ref["id"].as_str().unwrap_or("");
                        let (step, count) = evidence_step(&events, kind, id);
                        shown_ref["trace_sequence"] = json!(step);
                        shown_ref["response_count"] = json!(count);
                        shown_ref
                    })
                    .collect();
                json!({"statement": claim.statement, "verified": claim.verified, "refs": refs})
            })
            .collect();
        // From the sealed trace, so a resend before a parked plan card counts.
        let reasoning_off_refused = run::run_flags(&events).reasoning_off_refused;
        let mut conclusion_payload = json!({
            "run_id": run_id,
            "text": answer.text,
            "claims": claims,
            "reasoning_off_refused": reasoning_off_refused,
        });
        if !source_ledger.is_empty() {
            conclusion_payload["web_sources"] =
                json!(source_ledger.project_for_answer(&answer.text));
        }
        if !clean_thinking.is_empty() {
            conclusion_payload["thinking_text"] = json!(clean_thinking);
            conclusion_payload["thinking_ms"] = json!(thinking_ms);
        }
        self.append_event_for_run(
            &session_id,
            session_epoch,
            &truncated,
            "conclusion",
            conclusion_payload,
        )?;
        self.clear_resume_checkpoint_for_run(&session_id, session_epoch, &truncated);
        if !pending_follow_ups.is_empty()
            && !self.is_run_stale(&session_id, session_epoch, &truncated)
        {
            for item in &pending_follow_ups {
                let clean = history::outbound_text(&item.text);
                let _ = self.append_event_for_run(
                    &session_id,
                    session_epoch,
                    &truncated,
                    "steer_follow_up_ready",
                    json!({
                        "steer_id": item.steer_id,
                        "optimistic_id": item.optimistic_id,
                        "text": clean,
                        "enqueued_at_ms": item.enqueued_at_ms,
                    }),
                );
            }
            let mut iter = pending_follow_ups.into_iter();
            if let Some(first) = iter.next() {
                if let Ok(next_run_id) = self.send(&session_id, &first.text, SendContext::default())
                {
                    for rest in iter {
                        let _ = self.run_steer_enqueue(
                            &session_id,
                            &next_run_id,
                            crate::steer::SteerChannel::FollowUp,
                            rest.text,
                            rest.optimistic_id,
                        );
                    }
                }
            }
        }
        Ok(())
    }

    /// Cancels a running or parked run. A parked run is sealed `cancelled`
    /// here; a running one is sealed by its worker when the model loop stops.
    /// Only a crash or restart produces `interrupted`.
    pub fn run_cancel(&self, run_id: &str) -> Result<bool, HostError> {
        if !valid_id(run_id) {
            return Err(HostError::Invalid);
        }
        let (parked, wait_ctx) = {
            let mut live = lock(&self.live);
            let Some(run) = live.get_mut(run_id) else {
                return Ok(false);
            };
            run.turn_guard.trigger_hard_cancel();
            run.steer_queue.clear_on_abort();
            run.cancel.cancel();
            let parked = run.parked.take();
            let wait_ctx = if parked.is_none() {
                Some((
                    Arc::clone(&run.worker_done),
                    run.session_id.clone(),
                    run.session_epoch,
                    Arc::clone(&run.truncated),
                    Arc::clone(&run.force_sealed),
                    Arc::clone(&run.abort_fence),
                    Arc::clone(&run.writer),
                ))
            } else {
                None
            };
            (parked, wait_ctx)
        };
        if let Some(parked) = parked {
            let session_id = parked.state.session_id.clone();
            let session_epoch = parked.state.session_epoch;
            let truncated = Arc::clone(&parked.state.truncated);
            self.seal_open_stream_events_for_run(
                &session_id,
                session_epoch,
                &truncated,
                run_id,
                "cancelled",
                "工具执行已取消",
            );
            match parked.kind {
                ParkedKind::Plan { plan_id } => {
                    // Seal even when the plan cannot be marked expired (as a cancel
                    // during execution does): the run is no longer parked, so its
                    // card can never be approved, and no running row or busy session
                    // may be left behind.
                    let _ = self
                        .service
                        .with_store(|store| store.expire_agent_plan(&plan_id));
                    let sealed = self.seal(parked.state, "cancelled", Some("[上一轮已取消]"), true);
                    if !matches!(sealed, Ok(false)) {
                        self.append_event_for_run(
                            &session_id,
                            session_epoch,
                            &truncated,
                            "error",
                            json!({"run_id": run_id, "code": "cancelled", "status": "cancelled", "plan_id": plan_id}),
                        )?;
                    }
                    sealed?;
                }
                ParkedKind::Question { mut payload, .. } => {
                    payload["status"] = json!("cancelled");
                    let _ = self.append_event_for_run(
                        &session_id,
                        session_epoch,
                        &truncated,
                        "question_card",
                        payload,
                    );
                    let sealed = self.seal(parked.state, "cancelled", Some("[上一轮已取消]"), true);
                    if !matches!(sealed, Ok(false)) {
                        self.append_event_for_run(
                            &session_id,
                            session_epoch,
                            &truncated,
                            "error",
                            json!({"run_id": run_id, "code": "cancelled", "status": "cancelled", "plan_id": Value::Null}),
                        )?;
                    }
                    sealed?;
                }
            }
            return Ok(true);
        }
        if let Some((
            worker_done,
            session_id,
            session_epoch,
            truncated,
            force_sealed,
            abort_fence,
            writer,
        )) = wait_ctx
        {
            let (count, cvar) = &*worker_done;
            let active = lock(count);
            if *active > 0 {
                let _ = cvar.wait_timeout_while(active, Duration::from_millis(150), |c| *c > 0);
            }
            // Serialize timeout takeover against every trace writer and seal_untruncated
            // using the shared per-run writer mutex (lock order: writer -> live).
            let mut writer_guard = lock(&writer);
            if !force_sealed.load(Ordering::Acquire) {
                let still_live = lock(&self.live).remove(run_id);
                if let Some(live_entry) = still_live {
                    let taken_writer = writer_guard.take();
                    let sealed_ok = matches!(
                        self.service.with_store(|store| {
                            run::seal_run_dir_from_trace(
                                &self.root,
                                store,
                                run_id,
                                "cancelled",
                                &now_run(),
                                0,
                            )
                        }),
                        Ok(Ok(_))
                    );
                    if sealed_ok {
                        force_sealed.store(true, Ordering::Release);
                        let _ = abort_fence.claim_terminal_commit();
                        drop(writer_guard);
                        if !self.is_run_stale(&session_id, session_epoch, &truncated) {
                            self.seal_open_stream_events_for_run(
                                &session_id,
                                session_epoch,
                                &truncated,
                                run_id,
                                "cancelled",
                                "工具执行已取消",
                            );
                            let _ = self.append_event_for_run(
                                &session_id,
                                session_epoch,
                                &truncated,
                                "error",
                                json!({"run_id": run_id, "code": "cancelled", "status": "cancelled", "plan_id": Value::Null}),
                            );
                        }
                        self.announce_activity(&[session_id.as_str()]);
                    } else {
                        // Store is temporarily unavailable; restore the writer and live entry
                        // under the same mutex so the owning worker can seal once Store recovers.
                        *writer_guard = taken_writer;
                        lock(&self.live).insert(run_id.to_owned(), live_entry);
                    }
                }
            }
        }
        Ok(true)
    }

    pub fn runs_list(&self, session_id: &str) -> Result<Vec<RunSummary>, HostError> {
        let summary = self.load_session(session_id)?;
        self.service.with_store(|store| -> Result<_, HostError> {
            let mut runs = Vec::new();
            for run_id in summary.run_ids.iter().rev() {
                if let Some(row) = store.agent_run(run_id)? {
                    runs.push(run_summary(&self.root, row));
                }
            }
            Ok(runs)
        })?
    }

    /// The session's work for the "任务与成果" panel, newest run first: each
    /// run with the request that started it, the plans it proposed and the
    /// download tasks it created. Read from the session's own events.
    pub fn session_work(&self, session_id: &str) -> Result<Vec<WorkItem>, HostError> {
        let runs = self.runs_list(session_id)?;
        let dir = self.session_dir(session_id)?;
        let events: Vec<StreamEvent> = {
            let _files = lock(&self.files);
            BufReader::new(fs::File::open(dir.join("events.jsonl"))?)
                .lines()
                .map_while(Result::ok)
                .filter_map(|line| serde_json::from_str(&line).ok())
                .collect()
        };
        Ok(runs
            .into_iter()
            .map(|run| {
                let mut item = WorkItem {
                    request: None,
                    plan_ids: vec![],
                    created_task_ids: vec![],
                    run,
                };
                for event in &events {
                    let payload = &event.payload;
                    if payload.get("run_id").and_then(Value::as_str) != Some(&item.run.run_id) {
                        continue;
                    }
                    match event.kind.as_str() {
                        "message"
                            if payload.get("role").and_then(Value::as_str) == Some("user")
                                && item.request.is_none() =>
                        {
                            item.request = payload
                                .get("text")
                                .and_then(Value::as_str)
                                .map(|text| text.chars().take(120).collect());
                        }
                        "plan_card" => {
                            if let Some(plan_id) = payload.get("plan_id").and_then(Value::as_str) {
                                if !item.plan_ids.iter().any(|id| id == plan_id) {
                                    item.plan_ids.push(plan_id.to_owned());
                                }
                            }
                        }
                        "progress_card" => {
                            for task_id in payload
                                .get("created_task_ids")
                                .and_then(Value::as_array)
                                .into_iter()
                                .flatten()
                                .filter_map(Value::as_str)
                            {
                                if !item.created_task_ids.iter().any(|id| id == task_id) {
                                    item.created_task_ids.push(task_id.to_owned());
                                }
                            }
                        }
                        _ => {}
                    }
                }
                item
            })
            .collect())
    }

    pub fn run_open(&self, run_id: &str) -> Result<RunDetail, HostError> {
        if !valid_id(run_id) {
            return Err(HostError::Invalid);
        }
        self.service.with_store(|store| -> Result<_, HostError> {
            let row = store.agent_run(run_id)?.ok_or(HostError::NotFound)?;
            let events = run::read_sealed(&self.root, store, run_id)?;
            Ok(RunDetail {
                run: run_summary(&self.root, row),
                events,
            })
        })?
    }

    /// What the stop-everything button would stop now, across sessions:
    /// live runs (running or waiting for a card) and the still active tasks
    /// Agent runs created. Reads the in-memory run table, the collected task
    /// ids and one runtime row per such task; never a run record (after the
    /// first load).
    pub fn activity_status(&self) -> Result<ActivityStatus, HostError> {
        let mut sessions: Vec<String> = lock(&self.live)
            .values()
            .map(|run| run.session_id.clone())
            .collect();
        let live_runs = sessions.len() as u64;
        sessions.sort();
        sessions.dedup();
        let tasks: Vec<String> = self
            .agent_created_tasks()
            .into_iter()
            .map(|(_, task_id)| task_id)
            .collect();
        let agent_active_tasks = if tasks.is_empty() {
            0
        } else {
            self.service.with_store(|store| {
                tasks
                    .iter()
                    .filter(|task_id| {
                        matches!(
                            store.load_scheduler_control_runtime(task_id),
                            Ok(Some(runtime)) if active_status(&runtime.status)
                        )
                    })
                    .count() as u64
            })?
        };
        Ok(ActivityStatus {
            live_runs,
            agent_active_tasks,
            sessions_with_live_runs: sessions,
        })
    }

    /// Appends `activity_changed` with the current status when it differs
    /// from the last one announced: to `concerned`, to every session with a
    /// live run and to every session that had one at the last announcement
    /// (so the session a run just left hears it). A status that cannot be
    /// read is not announced. Callers hold none of the host's locks.
    fn announce_activity(&self, concerned: &[&str]) {
        let mut last = lock(&self.activity);
        let Ok(status) = self.activity_status() else {
            return;
        };
        if last.as_ref() == Some(&status) {
            return;
        }
        let Ok(payload) = serde_json::to_value(&status) else {
            return;
        };
        let mut targets: std::collections::BTreeSet<String> =
            concerned.iter().map(|id| (*id).to_owned()).collect();
        targets.extend(status.sessions_with_live_runs.iter().cloned());
        if let Some(previous) = last.as_ref() {
            targets.extend(previous.sessions_with_live_runs.iter().cloned());
        }
        for session_id in targets {
            let _ = self.append_event(&session_id, "activity_changed", payload.clone());
        }
        *last = Some(status);
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn permission_mode_get(
        &self,
        session_id: Option<&str>,
    ) -> Result<PermissionModeView, HostError> {
        let global_default = PermissionMode::ConfirmChanges;
        let session_override = match session_id {
            Some(id) => self.load_session(id)?.permission_mode,
            None => None,
        };
        Ok(PermissionModeView {
            effective: session_override.unwrap_or(global_default),
            session_override,
            global_default,
        })
    }

    pub fn permission_mode_set_global(
        &self,
        _mode: PermissionMode,
    ) -> Result<PermissionModeView, HostError> {
        Err(HostError::Invalid)
    }

    pub fn permission_mode_set_session(
        &self,
        session_id: &str,
        mode: Option<PermissionMode>,
    ) -> Result<PermissionModeView, HostError> {
        {
            let _files = lock(&self.files);
            let mut summary = self.load_session(session_id)?;
            summary.permission_mode = mode;
            self.save_session(&summary)?;
        }
        self.permission_mode_get(Some(session_id))
    }

    /// The "stop everything" button: cancels every in-progress run (the
    /// `run_cancel` path) and every still active task an Agent run created
    /// (`create_task` with `created=true` in a run record), through the
    /// service's task cancel. One failure never stops the rest: a run or task
    /// that could not be stopped is listed as failed, a task cancel that lost
    /// a revision race is retried once at the new revision, and each affected
    /// session gets one `stop_all` event with what actually happened.
    pub fn stop_all(&self) -> Result<StopAllResult, HostError> {
        let mut result = StopAllResult::default();
        let mut sessions = std::collections::BTreeSet::new();
        let live: Vec<(String, String)> = lock(&self.live)
            .iter()
            .map(|(run_id, run)| (run_id.clone(), run.session_id.clone()))
            .collect();
        for (run_id, session_id) in live {
            match self.run_cancel(&run_id) {
                Ok(true) => result.cancelled_runs.push(run_id),
                Ok(false) => continue,
                Err(_) => result.failed_runs.push(run_id),
            }
            sessions.insert(session_id);
        }
        for (session_id, task_id) in self.agent_created_tasks() {
            match self.cancel_agent_task(&task_id) {
                Some(true) => result.cancelled_tasks.push(task_id),
                Some(false) => result.failed_tasks.push(task_id),
                None => continue,
            }
            sessions.insert(session_id);
        }
        let payload = serde_json::to_value(&result)?;
        for session_id in &sessions {
            let _ = self.append_event(session_id, "stop_all", payload.clone());
        }
        let sessions: Vec<&str> = sessions.iter().map(String::as_str).collect();
        self.announce_activity(&sessions);
        Ok(result)
    }

    /// `None` when the task is no longer active (nothing to stop); otherwise
    /// whether the cancel landed. A refused cancel is retried once when the
    /// task moved to a new revision meanwhile and is still active.
    fn cancel_agent_task(&self, task_id: &str) -> Option<bool> {
        let active = |task_id: &str| -> Result<Option<u64>, ()> {
            let task = self
                .service
                .with_store(|store| store.load_task_record(task_id))
                .map_err(|_| ())?
                .map_err(|_| ())?;
            Ok(task
                .filter(|task| {
                    matches!(
                        task.runtime.status,
                        TaskLifecycleStatus::Queued
                            | TaskLifecycleStatus::Running
                            | TaskLifecycleStatus::Paused
                            | TaskLifecycleStatus::Interrupted
                    )
                })
                .map(|task| task.runtime.revision))
        };
        let revision = match active(task_id) {
            Ok(Some(revision)) => revision,
            Ok(None) => return None,
            Err(()) => return Some(false),
        };
        let cancel = |revision: u64| {
            self.service
                .application_task_action(task_id, revision, "cancel", &self.new_id("stop-all"))
                .is_ok()
        };
        if cancel(revision) {
            return Some(true);
        }
        match active(task_id) {
            Ok(Some(now)) if now != revision => Some(cancel(now)),
            Ok(None) => None,
            _ => Some(false),
        }
    }

    /// Tasks Agent runs created, as (session, task). Read from the run
    /// records once, on first use; afterwards kept current by
    /// `note_agent_tasks` when a run's create_task lands and by session
    /// deletion. A scan that could not read a run record (or the sessions
    /// directory) is used for this call only and not kept, so the next call
    /// reads the records again rather than missing a task for the rest of
    /// the process; until it reads cleanly every call scans.
    fn agent_created_tasks(&self) -> Vec<(String, String)> {
        let mut cache = lock(&self.agent_tasks);
        if let Some(tasks) = cache.as_ref() {
            return tasks.clone();
        }
        let (found, complete) = self.scan_agent_created_tasks();
        if complete {
            *cache = Some(found.clone());
        }
        found
    }

    /// Adds tasks a run of `session_id` just created. Before the first load
    /// nothing is kept: that load reads them from the run record.
    fn note_agent_tasks(&self, session_id: &str, task_ids: &[String]) {
        if let Some(tasks) = lock(&self.agent_tasks).as_mut() {
            for task_id in task_ids {
                if !tasks.iter().any(|(_, id)| id == task_id) {
                    tasks.push((session_id.to_owned(), task_id.clone()));
                }
            }
        }
    }

    /// Tasks Agent runs created, from the run records of every session: an
    /// `execution` event of `create_task` whose result said `created=true`.
    /// A task the service reused (`created=false`) belongs to the user.
    /// This internal scan explicitly includes archived and ephemeral
    /// sessions: stop-all and permission facts must see a temporary chat's
    /// tasks even though the history list hides them.
    /// `complete` is false when the sessions directory or a listed run
    /// record could not be read (that record is skipped). A session whose
    /// summary cannot be read is not listed by `sessions_list` and so not
    /// seen here; that is not detected as an error.
    fn scan_agent_created_tasks(&self) -> (Vec<(String, String)>, bool) {
        let mut found: Vec<(String, String)> = Vec::new();
        let Ok(sessions) = self.sessions_list_with_ephemeral(true, true) else {
            return (found, false);
        };
        let mut complete = true;
        for summary in sessions {
            for run_id in &summary.run_ids {
                if !valid_id(run_id) {
                    continue;
                }
                let dir = self.root.join("agent").join("runs").join(run_id);
                let Ok(events) = run::read_trace(&dir) else {
                    complete = false;
                    continue;
                };
                for event in events {
                    let payload = &event.payload;
                    if event.kind != "execution"
                        || payload.get("tool_id").and_then(Value::as_str) != Some("create_task")
                        || payload.get("created") != Some(&json!(true))
                    {
                        continue;
                    }
                    if let Some(task_id) = payload.get("task_id").and_then(Value::as_str) {
                        if !found.iter().any(|(_, id)| id == task_id) {
                            found.push((summary.session_id.clone(), task_id.to_owned()));
                        }
                    }
                }
            }
        }
        (found, complete)
    }
}

/// A task the stop-everything button can still stop (the same states
/// `cancel_agent_task` cancels).
fn active_status(status: &TaskLifecycleStatus) -> bool {
    matches!(
        status,
        TaskLifecycleStatus::Queued
            | TaskLifecycleStatus::Running
            | TaskLifecycleStatus::Paused
            | TaskLifecycleStatus::Interrupted
    )
}

/// Request ids of the searches a run started: its executed `search_start`
/// steps, from their results in the run record.
fn run_searches(events: &[TraceEvent]) -> Vec<String> {
    events
        .iter()
        .filter(|event| {
            event.kind == "tool_result"
                && event.payload.get("tool_id").and_then(Value::as_str) == Some("search_start")
        })
        .filter_map(|event| {
            event
                .payload
                .pointer("/summary/request_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect()
}

fn run_summary(root: &Path, row: AgentRunRow) -> RunSummary {
    let (cached, cache_creation, reasoning) = run::run_extra_usage(root, &row.run_id);
    let has_usage = row.usage_prompt.is_some()
        || row.usage_completion.is_some()
        || cached.is_some()
        || cache_creation.is_some();
    RunSummary {
        run_id: row.run_id,
        session_id: row.session_id,
        status: row.status,
        started_at: row.started_at,
        ended_at: row.ended_at,
        model_route: row.model_route,
        reasoning_off_refused: row.reasoning_off_refused,
        truncated: row.truncated,
        usage_total: has_usage.then(|| RunUsage {
            prompt: row.usage_prompt,
            completion: row.usage_completion,
            total: row
                .usage_prompt
                .unwrap_or(0)
                .saturating_add(row.usage_completion.unwrap_or(0)),
            cached,
            cache_creation,
            reasoning,
        }),
    }
}

fn build_gee_artifact_event_payload(
    run_id: &str,
    call_id: &str,
    tool_id: &str,
    safe_in: &Value,
    safe_out: &Value,
    ext_args: &Value,
) -> Option<Value> {
    let should_emit = tool_id == "gee_export_preflight"
        || (matches!(tool_id, "geo_vector_prepare" | "geo_vector_vectorize")
            && safe_out.get("job_id").is_some())
        || safe_out.get("artifact_id").is_some()
        || safe_out.get("approval_id").is_some()
        || safe_out.get("series").is_some()
        || safe_out
            .get("quota_confirm_required")
            .and_then(Value::as_bool)
            == Some(true);
    if !should_emit {
        return None;
    }
    let mut summary_ev = safe_out.clone();
    if let Some(obj) = summary_ev.as_object_mut() {
        if let Some(series) = safe_out
            .get("series")
            .or_else(|| safe_out.pointer("/stats/series"))
        {
            obj.insert("series".to_owned(), series.clone());
        }
    }
    let mut ev = json!({
        "run_id": run_id,
        "call_id": call_id,
        "tool_id": tool_id,
        "tool_args": safe_in,
        "summary": summary_ev,
    });
    if tool_id == "gee_script_inspect" {
        ev["script_preview"] = ext_args
            .get("script")
            .and_then(Value::as_str)
            .map(|s| Value::String(crate::history::outbound_text(s)))
            .unwrap_or(Value::Null);
    }
    Some(ev)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal() -> Value {
        json!({"error": "plan_refused", "code": "AGENT_INVALID_REQUEST", "reason": "input_invalid",
            "message_zh": "计划里的条件格式不对，缺少或多出了内容。", "hint_zh": "按 expected_input 修正。",
            "step": 0, "tool_id": "search_start", "unknown_fields": ["source"],
            "missing_fields": ["resource_id"], "detail": "unknown field", "expected_input": {}})
    }

    /// A key the model invented with a quote after a colon is the same text
    /// at the same nesting in a Chat Completions request's tool-call
    /// arguments, so it cannot be reached end to end there (the arguments
    /// make the body unsendable first); Anthropic sends the arguments as an
    /// object, so the result is the only place it would be escaped.
    #[test]
    fn invented_keys_that_read_as_a_path_once_nested_are_dropped() {
        let mut result = refusal();
        result["unknown_fields"] = json!(["a:\""]);
        let safe = nested_safe(result);
        assert_eq!(safe["unknown_fields"], json!([]), "{safe}");
        assert_eq!(safe["tool_id"], "search_start");
        assert_eq!(safe["missing_fields"], json!(["resource_id"]));
    }

    #[test]
    fn a_tool_id_that_reads_as_a_path_once_nested_is_blanked() {
        let mut result = refusal();
        result["tool_id"] = json!("x:\"y");
        let safe = nested_safe(result);
        assert!(safe["tool_id"].is_null(), "{safe}");
        assert_eq!(safe["reason"], "input_invalid");
    }

    #[test]
    fn a_result_still_unsafe_keeps_only_the_hosts_own_fields() {
        let mut result = refusal();
        result["missing_fields"] = json!(["b:\""]);
        assert_eq!(
            nested_safe(result),
            json!({"error": "plan_refused", "code": "AGENT_INVALID_REQUEST",
                "reason": "input_invalid", "message_zh": "计划里的条件格式不对，缺少或多出了内容。"})
        );
    }

    #[test]
    fn a_safe_result_is_unchanged_and_a_long_detail_is_capped() {
        assert_eq!(nested_safe(refusal()), refusal());
        let mut long = PlanRefusal::new(HostError::Invalid, "input_invalid");
        long.detail = Some("x".repeat(1_000));
        let result = long.result(&json!({}));
        assert_eq!(
            result["detail"].as_str().unwrap().chars().count(),
            MAX_DETAIL_CHARS
        );
    }

    #[test]
    fn legacy_dataset_expands_bare_grd_for_sentinel1_and_keeps_non_array_invalid() {
        let aoi = json!({
            "type": "Polygon",
            "coordinates": [[[103.9, 30.5], [104.2, 30.5], [104.2, 30.8], [103.9, 30.8], [103.9, 30.5]]]
        });
        let mut input = json!({
            "resource_id": "science.sentinel-1.standard.v1",
            "aoi": aoi,
            "filters": {
                "processing_levels": ["GRD", "SLC"]
            }
        });
        legacy_dataset(&mut input);
        assert_eq!(input["filters"]["dataset"], json!("SENTINEL-1"));
        assert_eq!(
            input["filters"]["processing_levels"],
            json!(["GRD_HD", "GRD_HS", "GRD_MD", "GRD_MS", "SLC"])
        );
        assert!(legacy_filter_problem(&input).is_none());

        // Non-array processing_levels stays untouched so legacy_filter_problem still catches it
        let mut bad = json!({
            "resource_id": "science.sentinel-1.standard.v1",
            "aoi": aoi,
            "filters": {
                "processing_levels": "GRD"
            }
        });
        legacy_dataset(&mut bad);
        assert!(legacy_filter_problem(&bad).is_some());
    }

    #[test]
    fn optical_filters_normalize_cloud_cover_and_platform_aliases_and_reject_unknown_keys() {
        let mut landsat = json!({
            "resource_id": "science.landsat.c2-l2.v1",
            "time_range": {
                "start": "2024-09-01T00:00:00Z",
                "end": "2024-11-30T23:59:59Z"
            },
            "filters": {
                "cloud_cover_percent": "40%",
                "platform": ["Landsat-8", "Landsat 9"],
                "product_level": "L2SP"
            }
        });
        normalize_optical_filters(&mut landsat);
        assert_eq!(
            landsat["filters"],
            json!({
                "cloud_cover_lte": 40.0,
                "spacecraft": ["landsat_8", "landsat_9"],
                "processing_levels": ["l2sp"]
            })
        );
        assert_eq!(optical_filter_problem(&landsat), None);

        // Minimal Landsat C2 L2 query with only cloud_cover_percent passes validation via RestoreAll defaults
        let mut minimal = json!({
            "resource_id": "science.landsat.c2-l2.v1",
            "filters": { "cloud_cover_percent": 40 }
        });
        normalize_optical_filters(&mut minimal);
        assert_eq!(minimal["filters"], json!({ "cloud_cover_lte": 40 }));
        assert_eq!(optical_filter_problem(&minimal), None);

        // Unknown SAR-only filter on optical dataset is rejected at plan time
        let mut invalid = json!({
            "resource_id": "science.landsat.c2-l2.v1",
            "filters": { "polarizations": ["VV"] }
        });
        normalize_optical_filters(&mut invalid);
        let err = optical_filter_problem(&invalid).expect("must reject SAR filter on Landsat");
        assert!(err.contains("polarizations"), "{err}");
    }

    #[test]
    fn gee_artifact_event_scrubs_script_preview_and_includes_series() {
        let raw_args = json!({
            "script": "secret_path = '/Users/alice/private/key.pem'\ncol = ee.ImageCollection('COPERNICUS/S2_SR_HARMONIZED')\nRESULT = {'ok': 1}"
        });
        let safe_out = json!({
            "ok": true,
            "approval_id": "gee-appr-1234567890abcdef",
            "blocked": false
        });
        let ev = build_gee_artifact_event_payload(
            "run-1",
            "call-1",
            "gee_script_inspect",
            &json!({}),
            &safe_out,
            &raw_args,
        )
        .expect("gee_script_inspect emits gee_artifact");
        let preview = ev["script_preview"]
            .as_str()
            .expect("script_preview string");
        assert!(!preview.contains("/Users/alice"));
        assert!(preview.contains("COPERNICUS/S2_SR_HARMONIZED"));
        assert!(crate::run::safe_value(&ev).is_ok());

        let ts_out = json!({
            "ok": true,
            "operation": "time_series",
            "artifact_id": "gee-art-ts001",
            "series": [
                {"window_start": "2025-05-01", "window_end": "2025-06-01", "scene_count": 3, "mean": 0.42}
            ]
        });
        let ts_ev = build_gee_artifact_event_payload(
            "run-2",
            "call-2",
            "gee_cloud_analyze",
            &json!({"operation": "time_series"}),
            &ts_out,
            &json!({"operation": "time_series"}),
        )
        .expect("time_series emits gee_artifact");
        assert_eq!(ts_ev["summary"]["series"].as_array().unwrap().len(), 1);
        assert_eq!(ts_ev["summary"]["series"][0]["scene_count"], 3);

        for (label, pre_out) in [
            (
                "auto",
                json!({
                    "ok": true,
                    "ready": true,
                    "recommended_route": "local_chunked_geotiff_auto",
                    "quota_confirm_required": false,
                    "raw_total_chunks": 4
                }),
            ),
            (
                "external",
                json!({
                    "ok": true,
                    "ready": true,
                    "recommended_route": "external_batch_export",
                    "tile_safety": "tile_unsafe",
                    "quota_confirm_required": false,
                    "raw_total_chunks": 200
                }),
            ),
            (
                "missing",
                json!({
                    "ok": true,
                    "ready": false,
                    "recommended_route": "needs_parameters",
                    "missing_parameters": ["bbox"],
                    "quota_confirm_required": false
                }),
            ),
        ] {
            let pre_ev = build_gee_artifact_event_payload(
                "run-3",
                label,
                "gee_export_preflight",
                &json!({"asset_id": "COPERNICUS/S2_SR_HARMONIZED"}),
                &pre_out,
                &json!({"asset_id": "COPERNICUS/S2_SR_HARMONIZED"}),
            )
            .unwrap_or_else(|| panic!("gee_export_preflight ({label}) must emit gee_artifact"));
            assert!(crate::run::safe_value(&pre_ev).is_ok());
        }
    }

    #[test]
    fn source_resource_id_resolves_logical_dataset_without_native_collection_id() {
        let s1 = json!({"logical_dataset": "sar.sentinel1.slc.v1", "dataset": "SENTINEL-1"});
        assert_eq!(
            source_resource_id("asf.catalog", s1.as_object().unwrap()).as_deref(),
            Some("science.sentinel-1.standard.v1")
        );
        let s1_no_logical = json!({"dataset": "SENTINEL-1"});
        assert_eq!(
            source_resource_id("asf.nasa.earthdata", s1_no_logical.as_object().unwrap()).as_deref(),
            Some("science.sentinel-1.standard.v1")
        );
        let s2 = json!({
            "logical_dataset": "optical.sentinel-2.l2a",
            "native_collection_id": "sentinel-2-l2a"
        });
        assert_eq!(
            source_resource_id("microsoft.planetary-computer", s2.as_object().unwrap()).as_deref(),
            Some("science.sentinel-2.l2a.v1")
        );
        let s2_alias = json!({
            "native_collection_id": "sentinel-2-l2a"
        });
        assert_eq!(
            source_resource_id("mpc.stac", s2_alias.as_object().unwrap()).as_deref(),
            Some("science.sentinel-2.l2a.v1")
        );
    }

    #[test]
    fn gis_external_execute_is_gated_as_local_execution_and_blocks_output_overrides() {
        assert!(is_side_effect_local_execution_tool("gis_external_execute"));
        assert!(is_side_effect_local_execution_tool("gis_local_process"));
        assert!(is_side_effect_local_execution_tool(
            "reconstruct_local_s1_burst_safe"
        ));
        assert!(!is_side_effect_local_execution_tool(
            "plan_local_s1_burst_safe"
        ));
        assert!(!is_side_effect_local_execution_tool(
            "gis_toolchains_status"
        ));
        assert!(!is_side_effect_local_execution_tool("gis_raster_inspect"));

        assert!(local_execution_has_unverified_output_override(&json!({
            "params": { "OUTPUT": "/tmp/evil.tif" }
        })));
        assert!(local_execution_has_unverified_output_override(&json!({
            "params": { "out_raster": "C:\\evil.tif" }
        })));
        assert!(local_execution_has_unverified_output_override(&json!({
            "params": { "out_rasterdataset": "C:\\evil.tif" }
        })));
        assert!(local_execution_has_unverified_output_override(&json!({
            "output_filename": "../escaped/out.geojson"
        })));
        assert!(!local_execution_has_unverified_output_override(&json!({
            "toolchain": "arcgis_pro",
            "action": "run_algorithm",
            "algorithm": "management.Project",
            "output_filename": "hefei_wgs84.shp",
            "params": { "out_coor_system": "EPSG:4326", "out_cell_size": 30 }
        })));
        assert!(!local_execution_has_unverified_output_override(&json!({
            "toolchain": "qgis",
            "action": "run_algorithm",
            "algorithm": "native:buffer",
            "output_filename": "hefei_buf.geojson",
            "params": { "DISTANCE": 500 }
        })));
    }

    #[test]
    fn admin_code_normalization_keeps_provider_scope_exact() {
        assert_eq!(
            normalize_admin_code("DataV:341200").as_deref(),
            Some("datav:341200")
        );
        assert_eq!(
            normalize_admin_code("OSM:999001").as_deref(),
            Some("osm:999001")
        );
        assert_eq!(
            normalize_admin_code("  NOMINATIM:relation-123  ").as_deref(),
            Some("nominatim:relation-123")
        );
        assert_eq!(normalize_admin_code(" "), None);
        assert_eq!(normalize_admin_code("510000"), None);
        assert_eq!(normalize_admin_code("relation:1"), None);
        assert_eq!(
            normalize_admin_code("gbOpen|layer|unit").as_deref(),
            Some("gbOpen|layer|unit")
        );

        let (_leaf, en_stem) = extract_leaf_admin_stem("Hefei, Anhui, China");
        assert_eq!(en_stem, "Hefei");

        let (_leaf, zh_stem) = extract_leaf_admin_stem("安徽省阜阳市");
        assert_eq!(zh_stem, "阜阳");

        let (_leaf, slash_stem) = extract_leaf_admin_stem("中国/安徽省/合肥市");
        assert_eq!(slash_stem, "合肥");
    }

    #[test]
    fn extract_single_raster_path_handles_unix_windows_quoted_and_fails_closed_on_ambiguity() {
        assert_eq!(
            extract_single_raster_path_from_text(
                "请帮我把 /data/scenes/study_area.tif 里的水体矢量化。"
            ),
            Some("/data/scenes/study_area.tif".to_owned())
        );
        assert_eq!(
            extract_single_raster_path_from_text("提取 D:\\imagery\\tile_01.TIFF 中的建筑轮廓"),
            Some("D:\\imagery\\tile_01.TIFF".to_owned())
        );
        assert_eq!(
            extract_single_raster_path_from_text(
                "分析 \"/Users/alice/my rasters/site a.tif\" 里的农田"
            ),
            Some("/Users/alice/my rasters/site a.tif".to_owned())
        );
        // Reject traversal, URLs, non-raster files, and multiple distinct paths
        assert_eq!(
            extract_single_raster_path_from_text("查看 /data/../secret/scene.tif"),
            None
        );
        assert_eq!(
            extract_single_raster_path_from_text("参考 https://example.com/a/b/scene.tif"),
            None
        );
        assert_eq!(
            extract_single_raster_path_from_text("请检查 https://example.com/D:/private/scene.tif"),
            None
        );
        assert_eq!(
            extract_single_raster_path_from_text("请检查 https://example.com/?/tmp/private.tif"),
            None
        );
        assert_eq!(
            extract_single_raster_path_from_text(
                "请检查 https://example.com/?D:/private/scene.tif"
            ),
            None
        );
        assert_eq!(
            extract_single_raster_path_from_text(
                "请检查 https://example.com/#D:/private/scene.tif"
            ),
            None
        );
        assert_eq!(
            extract_single_raster_path_from_text(
                "请检查 https://example.com/foo-D:/private/scene.tif"
            ),
            None
        );
        assert_eq!(
            extract_single_raster_path_from_text("请检查 https://example.com/foo-/tmp/private.tif"),
            None
        );
        assert_eq!(
            extract_single_raster_path_from_text(
                "请检查 https://example.com/?file=D:/private/scene.tif"
            ),
            None
        );
        assert_eq!(
            extract_single_raster_path_from_text(r"检查 D:\private\a.tif 和 \\server\share\b.tif"),
            None
        );
        assert_eq!(
            extract_single_raster_path_from_text("检查 D:/private/a.tif 和 //server/share/b.tif"),
            None
        );
        assert_eq!(
            extract_single_raster_path_from_text(
                "检查 D:/private/a.tif 和 https://example.com/b.tif"
            ),
            None
        );
        assert_eq!(
            extract_single_raster_path_from_text(r"请检查 \\?\D:\private\scene.tif"),
            None
        );
        assert_eq!(
            extract_single_raster_path_from_text(r"请检查 \\.\D:\private\scene.tif"),
            None
        );
        assert_eq!(
            extract_single_raster_path_from_text(r"检查 D:\private\a.tif 和 D:\private\..\b.tif"),
            None
        );
        assert_eq!(
            extract_single_raster_path_from_text("查看 /data/notes.txt"),
            None
        );
        assert_eq!(
            extract_single_raster_path_from_text("对比 /data/a.tif 和 /data/b.tif 两个影像"),
            None
        );
        let (path, scrubbed) =
            extract_message_file("分析 \"/Users/alice/my rasters/site a.tif\" 里的农田").unwrap();
        assert_eq!(path, PathBuf::from("/Users/alice/my rasters/site a.tif"));
        assert_eq!(scrubbed, "分析 \"[local-reference:message_file]\" 里的农田");
        assert!(extract_message_file("对比 /data/a.tif 和 /data/b.tif 两个影像").is_none());
        assert!(!is_cacheable_read_tool("local_raster_inspect"));
    }

    #[test]
    fn tool_vision_extraction_strips_base64_before_safe_value_and_rejects_fake_payloads() {
        let valid_png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
        let fake_b64 = "c2stcHJvai1mYWtlMTIzNDU2Nzg5MA==";
        let mut raw_summary = json!({
            "ok": true,
            "job_id": "gv-job-001",
            "tile_count": 4,
            "crs": "EPSG:32650",
            "_vision_images": [
                {
                    "mime_type": "image/png",
                    "data_base64": valid_png_b64,
                    "caption": "overview from /Users/alice/secret.tif Bearer leak-token"
                },
                {
                    "mime_type": "image/png",
                    "data_base64": fake_b64,
                    "caption": "fake image"
                }
            ]
        });

        let msg = take_validated_tool_vision_message(&mut raw_summary, "geo_vector_prepare")
            .expect("valid PNG produces host-vision message");
        assert!(raw_summary.get("_vision_images").is_none());
        let safe_out =
            crate::run::safe_value(&raw_summary).expect("stripped summary is trace-safe");
        assert_eq!(safe_out["job_id"], "gv-job-001");
        assert_eq!(msg.role, "user_multimodal");
        let parsed: Value = serde_json::from_str(&msg.content).unwrap();
        let text = parsed["text"].as_str().unwrap();
        assert!(text.starts_with(insar_agent_model::agent::HOST_VISION_PREFIX));
        assert!(!text.contains("/Users/alice"));
        assert!(!text.contains("leak-token"));
        assert_eq!(parsed["images"].as_array().unwrap().len(), 1);
        assert_eq!(parsed["images"][0]["data_base64"], valid_png_b64);
    }

    #[test]
    fn clip_oversized_single_turn_drains_synthetic_host_vision_with_its_tool_block() {
        let big = "x".repeat(5_000);
        let mut msgs = vec![
            Message {
                role: "user".into(),
                content: "Extract water".into(),
            },
            Message {
                role: "assistant_tool_calls".into(),
                content: json!({
                    "text": "",
                    "tool_calls": [{"id": "c1", "name": "geo_vector_prepare", "arguments": {}}]
                })
                .to_string(),
            },
            Message {
                role: "tool".into(),
                content: json!({"id": "c1", "result": {"ok": true, "blob": big}}).to_string(),
            },
            Message {
                role: "user".into(),
                content: "[host-vision] overview preview\n[附带 1 张图片，历史轮次仅保留文字]"
                    .into(),
            },
            Message {
                role: "assistant".into(),
                content: "Done.".into(),
            },
        ];
        clip_oversized_single_turn(&mut msgs, 200);
        assert_eq!(
            msgs.len(),
            2,
            "must drain assistant_tool_calls + tool + [host-vision]: {msgs:?}"
        );
        assert_eq!(msgs[0].role, "user");
        assert_eq!(msgs[0].content, "Extract water");
        assert_eq!(msgs[1].role, "assistant");
        assert_eq!(msgs[1].content, "Done.");
    }

    /// Build a realistic `batch_page` (fields=filename,acquisition_date) tool
    /// message for `count` scenes, wrapped exactly as `resume_with_vision` writes
    /// it (`{"id":..., "result": <envelope>}`).
    fn batch_page_tool_message(count: usize) -> Message {
        let items: Vec<Value> = (0..count)
            .map(|i| {
                json!({
                    "filename": format!("S1A_IW_SLC__1SDV_20260101T110626_{i:03}.zip"),
                    "acquisition_date": format!("2026-01-{:02}T11:06:26Z", (i % 28) + 1),
                })
            })
            .collect();
        Message {
            role: "tool".into(),
            content: json!({
                "id": "bp1",
                "result": {
                    "search_batch_id": "batch-250", "batch_id": "batch-250",
                    "revision": 0, "page": 0, "page_size": 100,
                    "total_count": 250, "returned_count": count,
                    "requested_page_size": 100, "page_item_count": count,
                    "truncated": false, "omitted_count": 0, "items": items,
                }
            })
            .to_string(),
        }
    }

    /// P1 regression: history compaction of a 100-scene batch_page result must
    /// keep valid JSON with exact counts, not a deceptive 2-3 scene raw prefix.
    #[test]
    fn compact_scene_page_tool_message_keeps_valid_json_and_exact_counts() {
        let mut payload: Value =
            serde_json::from_str(&batch_page_tool_message(100).content).unwrap();
        let changed = compact_scene_page_tool_message(&mut payload, 6_000);
        assert!(changed, "a batch_page result is handled structurally");
        let result = &payload["result"];
        assert_eq!(result["batch_id"], "batch-250", "{result}");
        assert_eq!(result["history_compacted"], true, "{result}");
        assert_eq!(result["truncated"], true, "{result}");
        let returned = result["returned_count"].as_u64().unwrap();
        let omitted = result["omitted_count"].as_u64().unwrap();
        assert!(
            returned > 10,
            "must keep many scenes, not a 2-3 row snippet: {returned}"
        );
        assert_eq!(returned + omitted, 100, "counts reconcile: {result}");
        assert_eq!(result["page_item_count"].as_u64().unwrap(), 100);
        assert!(
            result["history_compaction_note"]
                .as_str()
                .unwrap()
                .contains("batch_id"),
            "{result}"
        );
        assert!(result.get("truncated_for_budget").is_none());
        let reparsed: Value = serde_json::from_str(&payload.to_string()).unwrap();
        assert_eq!(reparsed["result"]["returned_count"], json!(returned));
    }

    /// P2 regression: an adapter result that was already truncated to 20 of 100
    /// scenes and left a stale "20/80" hint must, after further history
    /// compaction, report the new counts AND a hint regenerated from them.
    #[test]
    fn history_compaction_regenerates_hint_for_already_truncated_adapter_result() {
        let items: Vec<Value> = (0..20)
            .map(|i| {
                json!({
                    "filename": format!("S1A_IW_SLC__1SDV_20260101T110626_{i:03}.zip"),
                    "acquisition_date": format!("2026-01-{:02}T11:06:26Z", (i % 28) + 1),
                })
            })
            .collect();
        let mut payload = json!({
            "id": "bp1",
            "result": {
                "search_batch_id": "batch-250", "batch_id": "batch-250",
                "revision": 0, "page": 0, "page_size": 100,
                "total_count": 250, "returned_count": 20, "requested_page_size": 100,
                "page_item_count": 100, "truncated": true, "omitted_count": 80,
                "hint": "结果超过工具结果预算，已按有效 JSON 边界截断：本次返回 20 条，省略 80 条（请求 page_size=100）。",
                "items": items,
            }
        });
        assert!(compact_scene_page_tool_message(&mut payload, 1_500));
        let result = &payload["result"];
        let returned = result["returned_count"].as_u64().unwrap();
        let omitted = result["omitted_count"].as_u64().unwrap();
        assert!(
            returned < 20,
            "history compaction must drop more scenes than the adapter had: {returned}"
        );
        assert_eq!(returned + omitted, 100, "counts reconcile: {result}");
        assert_eq!(result["page_item_count"].as_u64().unwrap(), 100);
        let hint = result["hint"].as_str().expect("hint must be reset");
        assert!(
            hint.contains(&format!("本次返回 {returned} 条")),
            "hint={hint}"
        );
        assert!(hint.contains(&format!("省略 {omitted} 条")), "hint={hint}");
        assert!(hint.contains("page_item_count=100"), "hint={hint}");
        assert!(
            !hint.contains("省略 80 条"),
            "stale omitted count leaked: {hint}"
        );
        assert!(
            !hint.contains("本次返回 20 条"),
            "stale returned count leaked: {hint}"
        );
    }

    /// P2 regression: an initially untruncated result that history compaction
    /// newly truncates must carry a non-empty `hint` matching the final counts.
    #[test]
    fn history_compaction_sets_hint_when_newly_truncating_untruncated_result() {
        let mut payload: Value =
            serde_json::from_str(&batch_page_tool_message(100).content).unwrap();
        assert!(
            payload["result"].get("hint").is_none(),
            "precondition: no hint before compaction"
        );
        assert!(compact_scene_page_tool_message(&mut payload, 1_500));
        let result = &payload["result"];
        let returned = result["returned_count"].as_u64().unwrap();
        let omitted = result["omitted_count"].as_u64().unwrap();
        assert!(returned < 100, "must truncate: {returned}");
        assert_eq!(returned + omitted, 100, "counts reconcile: {result}");
        assert_eq!(result["page_item_count"].as_u64().unwrap(), 100);
        let hint = result["hint"]
            .as_str()
            .expect("newly truncated result must carry a hint");
        assert!(!hint.is_empty(), "hint must not be empty");
        assert!(
            hint.contains(&format!("本次返回 {returned} 条")),
            "hint={hint}"
        );
        assert!(hint.contains(&format!("省略 {omitted} 条")), "hint={hint}");
        assert!(hint.contains("page_item_count=100"), "hint={hint}");
        assert_eq!(result["history_compacted"], true, "{result}");
    }

    /// P1 regression end-to-end through the turn budget pass: a 100-scene
    /// batch_page result must survive as structured JSON with many scenes (never
    /// the old ~1200-char `truncated_for_budget` summary of 2-3 scenes).
    #[test]
    fn clip_oversized_single_turn_does_not_collapse_batch_page_into_a_broken_prefix() {
        let mut msgs = vec![
            Message {
                role: "user".into(),
                content: "列出这批影像的文件名".into(),
            },
            Message {
                role: "assistant_tool_calls".into(),
                content: json!({
                    "text": "",
                    "tool_calls": [{"id": "bp1", "name": "batch_page",
                        "arguments": {"batch_id": "batch-250", "revision": 0, "page": 0,
                            "page_size": 100, "fields": ["filename", "acquisition_date"]}}]
                })
                .to_string(),
            },
            batch_page_tool_message(100),
            Message {
                role: "assistant".into(),
                content: "完成".into(),
            },
        ];
        assert!(msgs[2].content.chars().count() > 2_000);
        clip_oversized_single_turn(&mut msgs, 6_000);
        let tool = msgs
            .iter()
            .find(|m| m.role == "tool")
            .expect("the batch_page result must not be silently dropped");
        let payload: Value = serde_json::from_str(&tool.content).expect("valid JSON");
        let result = &payload["result"];
        assert_eq!(result["history_compacted"], true, "{result}");
        let returned = result["returned_count"].as_u64().unwrap();
        assert!(
            returned > 10,
            "must keep many scenes, not a 2-3 row snippet: {returned}"
        );
        assert_eq!(returned + result["omitted_count"].as_u64().unwrap(), 100);
        assert!(result.get("truncated_for_budget").is_none(), "{result}");
    }

    #[test]
    fn geo_vector_toolset_detection_and_artifact_payload_work_cleanly() {
        assert_eq!(
            tool_required_toolset("geo_vector_prepare"),
            Some("local_gis")
        );
        assert_eq!(
            tool_required_toolset("geo_vector_inspect_tile"),
            Some("local_gis")
        );
        assert_eq!(
            tool_required_toolset("geo_vector_vectorize"),
            Some("local_gis")
        );
        assert!(
            detect_toolsets_from_text("请帮我勾画这张遥感图中的建筑并矢量化").contains("local_gis")
        );

        // Host-vision messages must never trigger unrelated toolsets on replay.
        let synthetic_msgs = [Message {
            role: "user_multimodal".into(),
            content: json!({
                "text": "[host-vision] gee nisar mcp preview",
                "images": []
            })
            .to_string(),
        }];
        assert!(collect_toolsets_from_messages(&synthetic_msgs).is_empty());

        let gv_out = json!({
            "ok": true,
            "job_id": "gv-20261124-abc",
            "status": "candidate_unverified",
            "feature_counts": {"polygons": 3, "lines": 0, "points": 1}
        });
        let ev = build_gee_artifact_event_payload(
            "run-gv-1",
            "call-gv-1",
            "geo_vector_vectorize",
            &json!({"job_id": "gv-20261124-abc"}),
            &gv_out,
            &json!({"job_id": "gv-20261124-abc"}),
        )
        .expect("geo_vector_vectorize emits gee_artifact");
        assert!(crate::run::safe_value(&ev).is_ok());

        // Merging >2 parallel vision messages must drain oldest image AND its caption together
        let valid_png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
        let mk_msg = |label: &str| Message {
            role: "user_multimodal".into(),
            content: json!({
                "text": format!("[host-vision] {label}"),
                "images": [{"mime_type": "image/png", "data_base64": valid_png_b64}]
            })
            .to_string(),
        };
        let merged = merge_step_vision_messages(vec![
            mk_msg("tile_0_0"),
            mk_msg("tile_0_1"),
            mk_msg("tile_0_2"),
        ]);
        assert_eq!(merged.len(), 1);
        let parsed: Value = serde_json::from_str(&merged[0].content).unwrap();
        assert_eq!(parsed["images"].as_array().unwrap().len(), 2);
        let merged_text = parsed["text"].as_str().unwrap();
        assert!(
            !merged_text.contains("tile_0_0"),
            "dropped image caption must not remain: {merged_text}"
        );
        assert!(merged_text.contains("tile_0_1"));
        assert!(merged_text.contains("tile_0_2"));

        // Security invariant: model-supplied `_resolved_host_input_path` MUST be stripped
        // unconditionally when user_text contains no raster path, and overwritten strictly
        // from user_text when host extraction applies.
        let spoofed_no_user_path = prepare_host_extension_args(
            "geo_vector_prepare",
            &json!({
                "_resolved_host_input_path": "/Users/alice/Desktop/secret.png",
                "override_crs": "EPSG:4326",
                "override_bounds": [0.0, 0.0, 1.0, 1.0]
            }),
            "请帮我把这张图里的建筑物画出来",
        );
        assert!(
            spoofed_no_user_path
                .get("_resolved_host_input_path")
                .is_none(),
            "model-supplied _resolved_host_input_path must never survive: {spoofed_no_user_path}"
        );

        let spoofed_with_explicit_source = prepare_host_extension_args(
            "geo_vector_prepare",
            &json!({
                "_resolved_host_input_path": "/etc/secret.png",
                "gis_output_name": "safe_scene.tif"
            }),
            "分析 /tmp/other_user.tif",
        );
        assert!(spoofed_with_explicit_source
            .get("_resolved_host_input_path")
            .is_none());
        assert_eq!(
            spoofed_with_explicit_source["gis_output_name"],
            "safe_scene.tif"
        );

        let spoofed_overwritten_by_user_text = prepare_host_extension_args(
            "geo_vector_prepare",
            &json!({
                "_resolved_host_input_path": "/etc/secret.png",
                "source_ref": "message_file"
            }),
            "请帮我提取 /tmp/study_area.tif 里的水体",
        );
        assert_eq!(
            spoofed_overwritten_by_user_text["_resolved_host_input_path"],
            "/tmp/study_area.tif"
        );

        let spoofed_other_tool = prepare_host_extension_args(
            "geo_vector_inspect_tile",
            &json!({
                "_resolved_host_input_path": "/etc/secret.png",
                "job_id": "gv-1",
                "tile_id": "tile_0_0"
            }),
            "查看瓦片",
        );
        assert!(spoofed_other_tool
            .get("_resolved_host_input_path")
            .is_none());

        for ds in [
            "bhoonidhi_eos04_mrs_l2b",
            "bhoonidhi_resourcesat_liss4",
            "bhoonidhi_irs1a_liss",
            "bhoonidhi_eos04_sm",
            "opera_rtc_s1",
        ] {
            assert!(
                !open_geodata_query_has_side_effect(&json!({
                    "dataset": ds,
                    "tool_name": "search",
                    "bbox": [76.0, 28.0, 77.0, 29.0],
                    "start_date": "1989-01-01",
                    "end_date": "1989-12-31"
                })),
                "{ds} read-only search must not require confirm gate"
            );
            assert!(
                open_geodata_query_has_side_effect(&json!({
                    "dataset": ds,
                    "tool_name": "download",
                    "bbox": [76.0, 28.0, 77.0, 29.0]
                })),
                "{ds} download must require approval gate"
            );
            assert!(
                open_geodata_query_has_side_effect(&json!({
                    "dataset": ds,
                    "output_path": "/tmp/out"
                })),
                "{ds} output_path must require approval gate"
            );
            assert!(
                open_geodata_query_has_side_effect(&json!({
                    "dataset": ds,
                    "keyword": "1989-01-01..1989-12-31|download"
                })),
                "{ds} keyword download must require approval gate"
            );
            let crop_rej = validate_extension_tool_args_before_approval(
                "open_geodata_query",
                &json!({
                    "dataset": ds,
                    "tool_name": "crop",
                    "bbox": [76.0, 28.0, 77.0, 29.0]
                }),
            );
            assert!(
                crop_rej.is_some(),
                "{ds} crop must be rejected pre-approval"
            );
        }

        // mpc_s1_rtc supports read-only search + gated download/crop/full, rejecting unsupported subset
        assert!(!open_geodata_query_has_side_effect(&json!({
            "dataset": "mpc_s1_rtc",
            "tool_name": "search",
            "bbox": [-122.5, 37.4, -121.9, 37.9],
            "keyword": "pol:VV|search"
        })));
        for side_fx_tool in ["download", "crop", "full"] {
            assert!(
                open_geodata_query_has_side_effect(&json!({
                    "dataset": "mpc_s1_rtc",
                    "tool_name": side_fx_tool,
                    "bbox": [-122.5, 37.4, -121.9, 37.9]
                })),
                "mpc_s1_rtc {side_fx_tool} must require approval gate"
            );
            assert!(
                validate_extension_tool_args_before_approval(
                    "open_geodata_query",
                    &json!({
                        "dataset": "mpc_s1_rtc",
                        "tool_name": side_fx_tool,
                        "bbox": [-122.5, 37.4, -121.9, 37.9]
                    }),
                )
                .is_none(),
                "mpc_s1_rtc {side_fx_tool} must pass pre-approval allowlist"
            );
        }
        assert!(
            validate_extension_tool_args_before_approval(
                "open_geodata_query",
                &json!({
                    "dataset": "mpc_s1_rtc",
                    "tool_name": "subset",
                    "bbox": [-122.5, 37.4, -121.9, 37.9]
                }),
            )
            .is_some(),
            "mpc_s1_rtc subset must be rejected pre-approval"
        );

        // gem_active_faults supports read-only search/preview & gated download, rejecting crop/bad filters pre-approval
        assert!(!open_geodata_query_has_side_effect(&json!({
            "dataset": "gem_active_faults",
            "tool_name": "search",
            "bbox": [101.0, 29.0, 104.0, 32.0],
            "keyword": "slip_type:Reverse|search"
        })));
        assert!(open_geodata_query_has_side_effect(&json!({
            "dataset": "gem_active_faults",
            "tool_name": "download",
            "bbox": [101.0, 29.0, 104.0, 32.0]
        })));
        assert!(open_geodata_query_has_side_effect(&json!({
            "dataset": "gem_active_faults",
            "output_path": "/tmp/faults"
        })));
        assert!(validate_extension_tool_args_before_approval(
            "open_geodata_query",
            &json!({
                "dataset": "gem_active_faults",
                "tool_name": "download",
                "bbox": [101.0, 29.0, 104.0, 32.0],
                "keyword": "slip_type:Reverse|min_slip_rate:2.5"
            }),
        )
        .is_none());
        for bad_gem in [
            json!({
                "dataset": "gem_active_faults",
                "tool_name": "crop",
                "bbox": [101.0, 29.0, 104.0, 32.0]
            }),
            json!({
                "dataset": "gem_active_faults",
                "tool_name": "download",
                "bbox": [101.0, 29.0, 104.0, 32.0],
                "keyword": "min_slip_rate:999"
            }),
            json!({
                "dataset": "gem_active_faults",
                "tool_name": "search",
                "bbox": [101.0, 29.0, 104.0, 32.0],
                "keyword": "crop|download"
            }),
        ] {
            assert!(
                validate_extension_tool_args_before_approval("open_geodata_query", &bad_gem)
                    .is_some(),
                "invalid gem_active_faults call must fail pre-approval: {bad_gem}"
            );
        }

        // comet_licsar is allowlisted for search (no side effect) and download (side effect),
        // and rejects unsupported operations like crop pre-approval.
        assert!(is_allowlisted_open_geodata_agent_dataset("comet_licsar"));
        assert!(!open_geodata_query_has_side_effect(&json!({
            "dataset": "comet_licsar",
            "tool_name": "search",
            "product_type": "unwrapped",
            "bbox": [116.8, 31.4, 117.7, 32.2]
        })));
        assert!(open_geodata_query_has_side_effect(&json!({
            "dataset": "comet_licsar",
            "tool_name": "download",
            "product_type": "unwrapped",
            "bbox": [116.8, 31.4, 117.7, 32.2]
        })));
        assert!(validate_extension_tool_args_before_approval(
            "open_geodata_query",
            &json!({
                "dataset": "comet_licsar",
                "tool_name": "crop",
                "bbox": [116.8, 31.4, 117.7, 32.2]
            })
        )
        .is_some());
    }

    #[test]
    fn local_file_message_dir_references_resolve_only_for_local_tools() {
        for placeholder in [
            "[local-reference:message_dir]",
            "[local-reference]",
            "[local]",
        ] {
            let mut args = json!({"directory": placeholder, "output_dir": placeholder});
            resolve_local_file_message_dir(
                "scan_local_directory",
                &mut args,
                Some("/tmp/home/Downloads"),
            );
            assert_eq!(args["directory"], "/tmp/home/Downloads");
            assert_eq!(args["output_dir"], "/tmp/home/Downloads");
        }
        let mut args = json!({"directory": "[local-reference:message_dir]"});
        resolve_local_file_message_dir("scan_local_directory", &mut args, None);
        assert_eq!(args["directory"], "[local-reference:message_dir]");
        let mut args = json!({"output_dir": "[local-reference:message_dir]"});
        resolve_local_file_message_dir("create_task", &mut args, Some("/tmp/home/Downloads"));
        assert_eq!(args["output_dir"], "[local-reference:message_dir]");
    }

    #[test]
    fn parallel_safe_read_tool_classification_blocks_mutating_and_approval_tools() {
        let empty = json!({});
        // Strictly read-only, side-effect-free tools are parallel-safe.
        for read_tool in [
            "skill_read",
            "gee_catalog_search",
            "gee_export_preflight",
            "source_list",
            "service_readiness",
            "admin_boundary_search",
            "gis_raster_inspect",
            "global_disaster_search",
            "aoi_validate_boundary",
            "web_search",
            "web_fetch",
        ] {
            assert!(
                is_builtin_parallel_safe_read_tool(read_tool, &empty),
                "expected read-only tool {read_tool} to be parallel-safe"
            );
        }

        // Write, mutating, approval-gated, workspace-mutating, and download-plan tools
        // MUST act as sequential barriers.
        for barrier_tool in [
            "propose_plan",
            "ask_user_question",
            "map_workspace_action",
            "goal_manifest",
            "toolset_activate",
            "search_datasets",
            "create_task",
            "gee_download",
            "gee_chunked_download",
            "nisar_create_subset_task",
        ] {
            assert!(
                !is_builtin_parallel_safe_read_tool(barrier_tool, &empty),
                "expected barrier tool {barrier_tool} NOT to be parallel-safe"
            );
        }
    }

    #[test]
    fn session_history_parse_cache_incremental_and_invalidation() {
        let mut cache = SessionHistoryParseCache::default();
        let msg_user_1 = Message {
            role: "user".into(),
            content: "Please check GEE Sentinel-2 catalog".into(),
        };
        let msg_calls_1 = Message {
            role: "assistant_tool_calls".into(),
            content: json!({
                "text": "",
                "tool_calls": [{
                    "id": "call_1",
                    "name": "gee_catalog_search",
                    "arguments": {"query": "sentinel-2"}
                }]
            })
            .to_string(),
        };
        let msg_tool_1 = Message {
            role: "tool".into(),
            content: json!({
                "id": "call_1",
                "result": {"ok": true, "count": 3}
            })
            .to_string(),
        };
        let slice_1 = vec![msg_user_1.clone(), msg_calls_1.clone(), msg_tool_1.clone()];

        let (toolsets_1, parsed_1) = cache.collect_toolsets_incremental(10, 0, &slice_1);
        assert_eq!(parsed_1, 3);
        assert_eq!(toolsets_1, collect_toolsets_from_messages(&slice_1));

        // Exact cache hit on same (last_seq, truncate_epoch, len): 0 messages parsed.
        let (toolsets_hit, parsed_hit) = cache.collect_toolsets_incremental(10, 0, &slice_1);
        assert_eq!(parsed_hit, 0);
        assert_eq!(toolsets_hit, toolsets_1);

        // Append new messages with higher last_seq: only suffix is parsed.
        let msg_calls_2 = Message {
            role: "assistant_tool_calls".into(),
            content: json!({
                "text": "",
                "tool_calls": [{
                    "id": "call_2",
                    "name": "nisar_subset_preflight",
                    "arguments": {"product_level": "GSLC"}
                }]
            })
            .to_string(),
        };
        let msg_tool_2 = Message {
            role: "tool".into(),
            content: json!({
                "id": "call_2",
                "result": {"ok": true}
            })
            .to_string(),
        };
        let mut slice_2 = slice_1.clone();
        slice_2.push(msg_calls_2);
        slice_2.push(msg_tool_2);

        let (toolsets_2, parsed_2) = cache.collect_toolsets_incremental(15, 0, &slice_2);
        assert_eq!(parsed_2, 2);
        assert_eq!(toolsets_2, collect_toolsets_from_messages(&slice_2));

        // Completed tool steps incremental cache.
        let (steps_1, steps_parsed_1) =
            cache.extract_completed_steps_incremental("run_a", 10, 0, &slice_1);
        assert_eq!(steps_parsed_1, 3);
        assert_eq!(steps_1.len(), 1);
        assert_eq!(steps_1[0].call_id, "call_1");

        let (steps_hit, steps_parsed_hit) =
            cache.extract_completed_steps_incremental("run_a", 10, 0, &slice_1);
        assert_eq!(steps_parsed_hit, 0);
        assert_eq!(steps_hit.len(), 1);

        let (steps_2, steps_parsed_2) =
            cache.extract_completed_steps_incremental("run_a", 15, 0, &slice_2);
        assert_eq!(steps_parsed_2, 2);
        assert_eq!(steps_2.len(), 2);
        assert_eq!(steps_2[1].call_id, "call_2");

        // Truncation/branching (truncate_epoch bump) invalidates and rebuilds cleanly.
        let (toolsets_after_trunc, parsed_after_trunc) =
            cache.collect_toolsets_incremental(10, 1, &slice_1);
        assert_eq!(parsed_after_trunc, 3);
        assert_eq!(
            toolsets_after_trunc,
            collect_toolsets_from_messages(&slice_1)
        );
    }

    #[test]
    fn session_history_parse_cache_rebuilds_after_in_memory_middle_trim() {
        let mut cache = SessionHistoryParseCache::default();
        let msg_user = Message {
            role: "user".into(),
            content: "Start".into(),
        };
        let msg_mid = Message {
            role: "assistant".into(),
            content: "A very long intermediate message".into(),
        };
        let msg_gee = Message {
            role: "assistant_tool_calls".into(),
            content: json!({
                "text": "",
                "tool_calls": [{
                    "id": "call_gee",
                    "name": "gee_catalog_search",
                    "arguments": {"query": "landsat"}
                }]
            })
            .to_string(),
        };
        let msg_gee_out = Message {
            role: "tool".into(),
            content: json!({"id": "call_gee", "result": {"ok": true}}).to_string(),
        };
        let initial = vec![msg_user.clone(), msg_mid, msg_gee, msg_gee_out];
        let (initial_ts, initial_parsed) = cache.collect_toolsets_incremental(10, 0, &initial);
        assert_eq!(initial_parsed, 4);
        assert!(initial_ts.contains("gee"));

        // Simulate `clip_oversized_single_turn` removing index 1 while a new
        // NISAR turn is appended so total length stays >= cached msg_count (4)
        // and last_seq grows (10 -> 15).
        let msg_nisar = Message {
            role: "assistant_tool_calls".into(),
            content: json!({
                "text": "",
                "tool_calls": [{
                    "id": "call_nisar",
                    "name": "nisar_subset_preflight",
                    "arguments": {"product_level": "GSLC"}
                }]
            })
            .to_string(),
        };
        let msg_nisar_out = Message {
            role: "tool".into(),
            content: json!({"id": "call_nisar", "result": {"ok": true}}).to_string(),
        };
        let mut trimmed_and_appended = initial.clone();
        trimmed_and_appended.remove(1);
        trimmed_and_appended.push(msg_nisar);
        trimmed_and_appended.push(msg_nisar_out);

        let (rebuilt_ts, rebuilt_parsed) =
            cache.collect_toolsets_incremental(15, 0, &trimmed_and_appended);
        assert_eq!(rebuilt_parsed, trimmed_and_appended.len());
        assert_eq!(
            rebuilt_ts,
            collect_toolsets_from_messages(&trimmed_and_appended)
        );
        assert!(rebuilt_ts.contains("gee"));
        assert!(rebuilt_ts.contains("nisar"));

        // Same invariant for completed steps cache.
        let _ = cache.extract_completed_steps_incremental("run_trim", 10, 0, &initial);
        let (steps, steps_parsed) =
            cache.extract_completed_steps_incremental("run_trim", 15, 0, &trimmed_and_appended);
        assert_eq!(steps_parsed, trimmed_and_appended.len());
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].call_id, "call_gee");
        assert_eq!(steps[1].call_id, "call_nisar");
    }

    #[test]
    fn session_artifact_workspace_sync_and_truncate_delete_cleanup() {
        // 1) prepare_host_extension_args must strip any model-supplied session/run IDs
        let stripped = prepare_host_extension_args(
            "gee_cloud_analyze",
            &json!({
                "asset_id": "COPERNICUS/S2_SR_HARMONIZED",
                "_eostage_session_id": "evil-session",
                "_eostage_run_id": "evil-run",
            }),
            "compute ndvi",
        );
        assert!(stripped.get("_eostage_session_id").is_none());
        assert!(stripped.get("_eostage_run_id").is_none());

        // 2) collect_artifact_ids_from_events extracts IDs from both gee_artifact and workspace_sync
        let kept_events = vec![StreamEvent {
            seq: 2,
            kind: "workspace_sync".to_owned(),
            payload: json!({
                "run_id": "run-1",
                "session_id": "sess-1",
                "action": "artifact_registered",
                "artifact_id": "gee-art-keep",
                "artifact_kind": "index",
                "auto_focus": true,
                "default_panel_tab": "map",
            }),
        }];
        let dropped_events = vec![
            StreamEvent {
                seq: 5,
                kind: "gee_artifact".to_owned(),
                payload: json!({
                    "run_id": "run-2",
                    "tool_id": "gee_cloud_analyze",
                    "summary": {"artifact_id": "gee-art-drop"},
                }),
            },
            StreamEvent {
                seq: 6,
                kind: "workspace_sync".to_owned(),
                payload: json!({
                    "run_id": "run-2",
                    "session_id": "sess-1",
                    "action": "artifact_registered",
                    "artifact_id": "gee-art-drop",
                    "artifact_kind": "change_detect",
                }),
            },
        ];

        let kept_ids = collect_artifact_ids_from_events(&kept_events);
        let dropped_ids = collect_artifact_ids_from_events(&dropped_events);
        assert!(kept_ids.contains("gee-art-keep"));
        assert!(dropped_ids.contains("gee-art-drop"));

        // 3) remove_unreferenced_artifacts deletes dropped files while preserving kept files
        let root = std::env::temp_dir().join(format!(
            "eostage_session_art_cleanup_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let art_dir = root.join("sessions").join("sess-1").join("artifacts");
        fs::create_dir_all(&art_dir).unwrap();
        fs::write(art_dir.join("gee-art-keep.json"), b"{}").unwrap();
        fs::write(art_dir.join("gee-art-drop.json"), b"{}").unwrap();

        remove_unreferenced_artifacts(&root, "sess-1", &dropped_ids, &kept_ids);
        assert!(art_dir.join("gee-art-keep.json").is_file());
        assert!(!art_dir.join("gee-art-drop.json").exists());

        // 4) delete_session_artifacts_dir removes remaining artifacts and empty dirs
        delete_session_artifacts_dir(&root, "sess-1").expect("delete session artifacts dir");
        assert!(!art_dir.exists());
        assert!(!root.join("sessions").join("sess-1").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_session_json_without_pinned_constraints_loads_cleanly() {
        let raw = r#"{
            "session_id": "sess-legacy",
            "title": "Legacy Session",
            "created_at": "2026-10-01T00:00:00Z",
            "updated_at": "2026-10-01T00:00:00Z",
            "run_ids": ["run-1"]
        }"#;
        let summary: SessionSummary = serde_json::from_str(raw).unwrap();
        assert_eq!(summary.session_id, "sess-legacy");
        assert!(summary.pinned_constraints.is_empty());

        let serialized = serde_json::to_string(&summary).unwrap();
        assert!(!serialized.contains("pinned_constraints"));

        let mut with_constraint = summary;
        with_constraint
            .pinned_constraints
            .push(history::PinnedConstraint {
                id: "c1".to_owned(),
                text: "Prefer descending track".to_owned(),
                scope: "session".to_owned(),
                created_at: "2026-11-16T00:00:00Z".to_owned(),
            });
        let roundtrip: SessionSummary =
            serde_json::from_str(&serde_json::to_string(&with_constraint).unwrap()).unwrap();
        assert_eq!(roundtrip.pinned_constraints.len(), 1);
        assert_eq!(roundtrip.pinned_constraints[0].id, "c1");
    }

    #[test]
    fn card_snapshot_normalizes_nisar_frequency_and_aggregates_multi_step_output_dir() {
        let root = std::env::temp_dir().join(format!(
            "eostage_session_nisar_r2_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&root).unwrap();
        let mut store = TaskStore::open(root.join("store.sqlite")).expect("open temp store");
        let batch_id = "nisar-r2-batch";
        let item_id = "PROVIDER::asf.nasa.earthdata::COLLECTION::C1::ITEM::G-R2-1";
        let fp = json!({
            "type": "Polygon",
            "coordinates": [[[105.0, 38.0], [107.0, 38.0], [107.0, 40.0], [105.0, 40.0], [105.0, 38.0]]]
        })
        .as_object()
        .unwrap()
        .clone();
        let aoi = json!({
            "type": "Polygon",
            "coordinates": [[[105.5, 38.5], [106.5, 38.5], [106.5, 39.5], [105.5, 39.5], [105.5, 38.5]]]
        })
        .as_object()
        .unwrap()
        .clone();
        store
            .save_search_batch(&insar_core::StoreSearchBatchRequest {
                batch: insar_core::FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: batch_id.to_owned(),
                    provider_id: "asf.nasa.earthdata".to_owned(),
                    created_at: "2026-10-01T00:00:00Z".to_owned(),
                    aoi_name: "测试区".to_owned(),
                    aoi_geojson: Some(aoi),
                    query: serde_json::Map::new(),
                    search_stats: None,
                    candidates: vec![insar_core::SnapshotItem {
                        item_id: item_id.to_owned(),
                        provider_id: "asf.nasa.earthdata".to_owned(),
                        display_name: "NISAR_L1_PR_RSLC_001_016_A_001".to_owned(),
                        acquisition_datetime: Some("2026-07-26T15:58:03Z".to_owned()),
                        footprint_geojson: Some(fp),
                        metadata: serde_json::Map::from_iter([
                            (
                                "logical_dataset".to_owned(),
                                json!("sar.nisar.l.rslc.provisional.v1"),
                            ),
                            ("size_bytes".to_owned(), json!(100_000_000_000_u64)),
                            ("frequency_a_polarization".to_owned(), json!("HH+HV")),
                            ("frequency_b_polarization".to_owned(), json!("HH")),
                        ]),
                        payload: serde_json::Map::new(),
                        asset_access: None,
                        execution_policy: None,
                    }],
                },
                workbench: insar_core::SearchWorkbenchState {
                    batch_id: batch_id.to_owned(),
                    checked_item_ids: vec![item_id.to_owned()],
                    page_index: 0,
                    page_size: 20,
                    revision: 0,
                },
                activate_workbench: true,
            })
            .expect("save batch");

        let mk_step = |options: Value| {
            json!({
                "tool_id": "create_task",
                "input": {
                    "batch_id": batch_id,
                    "revision": 0,
                    "item_ids": [item_id],
                    "options": options,
                }
            })
        };

        // (a) selected_frequency: "frequencyB" & selected_frequencies: ["frequencyB", "a"] normalize to "B" / ["B", "A"]
        let s_norm = mk_step(json!({
            "output_root": "/tmp/dl-a",
            "nisar_subset": true,
            "selected_frequency": "frequencyB",
            "selected_frequencies": ["frequencyB", "a", "B"],
            "selected_polarizations": ["HH"]
        }));
        let (snap_norm, _, _) =
            card_snapshot_for_create_tasks(&store, &[&s_norm], &[Some("default")])
                .expect("norm snapshot");
        assert_eq!(snap_norm["selected_frequency"], json!("B"));
        assert_eq!(snap_norm["selected_frequencies"], json!(["B", "A"]));

        // (b) Step 0 default + Step 1 model_suggested different path -> output_dir = null, source = null
        let s0 = mk_step(json!({"output_root": "/tmp/dl-default"}));
        let s1_diff = mk_step(json!({"output_root": "/tmp/dl-model-other"}));
        let (snap_diff, _, _) = card_snapshot_for_create_tasks(
            &store,
            &[&s0, &s1_diff],
            &[Some("default"), Some("model_suggested")],
        )
        .expect("diff snapshot");
        assert_eq!(snap_diff["output_dir"], Value::Null);
        assert_eq!(snap_diff["output_dir_source"], Value::Null);

        // (c) Step 0 valid + Step 1 missing output_root -> output_dir = null, source = null
        let s1_missing = mk_step(json!({}));
        let (snap_missing, _, _) =
            card_snapshot_for_create_tasks(&store, &[&s0, &s1_missing], &[Some("default"), None])
                .expect("missing snapshot");
        assert_eq!(snap_missing["output_dir"], Value::Null);
        assert_eq!(snap_missing["output_dir_source"], Value::Null);

        // (d) Step 0 default + Step 1 model_suggested same path -> output_dir preserved, lowest trust source
        let s1_same = mk_step(json!({"output_root": "/tmp/dl-default"}));
        let (snap_same, _, _) = card_snapshot_for_create_tasks(
            &store,
            &[&s0, &s1_same],
            &[Some("default"), Some("model_suggested")],
        )
        .expect("same snapshot");
        assert_eq!(snap_same["output_dir"], json!("/tmp/dl-default"));
        assert_eq!(snap_same["output_dir_source"], json!("model_suggested"));
        drop(store);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn normalize_tool_schema_emits_empty_required_recursively() {
        let mut schema = json!({
            "type": "object",
            "properties": {
                "nested": {
                    "type": "object",
                    "properties": {
                        "opt": { "type": "string" }
                    }
                },
                "items": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": { "flag": { "type": "boolean" } }
                    }
                },
                "choice": {
                    "anyOf": [
                        { "type": "object", "properties": {} },
                        { "type": "null" }
                    ]
                }
            }
        });
        normalize_tool_schema_required(&mut schema);
        assert_eq!(schema["required"], json!([]));
        assert_eq!(schema["properties"]["nested"]["required"], json!([]));
        assert_eq!(
            schema["properties"]["items"]["items"]["required"],
            json!([])
        );
        assert_eq!(
            schema["properties"]["choice"]["anyOf"][0]["required"],
            json!([])
        );

        // Existing non-empty required arrays are preserved.
        let working_aoi_schema = input_schema("working_aoi_get");
        assert_eq!(working_aoi_schema["required"], json!([]));

        // Property-less free-form objects must NOT gain a required array.
        let mut freeform = json!({
            "type": "object",
            "properties": {
                "params": { "type": "object" },
                "maybe_nested": {
                    "type": ["object", "null"],
                    "properties": { "k": { "type": "string" } }
                }
            }
        });
        normalize_tool_schema_required(&mut freeform);
        assert_eq!(freeform["required"], json!([]));
        assert!(freeform["properties"]["params"].get("required").is_none());
        assert_eq!(
            freeform["properties"]["maybe_nested"]["required"],
            json!([])
        );
    }

    #[test]
    fn build_wire_tool_catalog_filters_inactive_toolsets_and_keeps_core_tools() {
        let mk = |name: &str| ToolDescription {
            name: name.to_owned(),
            description: "desc".to_owned(),
            parameters: json!({"type": "object", "properties": {}}),
        };
        let all_tools = vec![
            mk("service_readiness"),
            mk("propose_plan"),
            mk("toolset_activate"),
            mk("gee_catalog_search"),
            mk("nisar_subset_preflight"),
            mk("geo_compute"),
            mk("mcp__ext__ping"),
            // Duplicate should be deduped.
            mk("service_readiness"),
        ];

        // Inactive toolsets: only core tools appear; gated tools never leak onto the wire.
        let empty = BTreeSet::new();
        let wire_empty = build_wire_tool_catalog(&all_tools, &empty);
        let names_empty: Vec<&str> = wire_empty.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(
            names_empty,
            vec!["service_readiness", "propose_plan", "toolset_activate"]
        );
        for td in &wire_empty {
            assert_eq!(td.parameters["required"], json!([]));
        }

        // Activating local_gis discloses geo_compute while keeping gee/nisar/mcp gated.
        let mut gis_active = BTreeSet::new();
        gis_active.insert("local_gis".to_owned());
        let wire_gis = build_wire_tool_catalog(&all_tools, &gis_active);
        let names_gis: Vec<&str> = wire_gis.iter().map(|t| t.name.as_str()).collect();
        assert!(names_gis.contains(&"geo_compute"));
        assert!(!names_gis.contains(&"gee_catalog_search"));
        assert!(!names_gis.contains(&"nisar_subset_preflight"));
        assert!(!names_gis.contains(&"mcp__ext__ping"));
    }

    #[test]
    fn remote_compute_toolset_gating_and_max_wire_tools_headroom_with_mcp() {
        let mk = |name: &str| ToolDescription {
            name: name.to_owned(),
            description: "desc".to_owned(),
            parameters: json!({"type": "object", "properties": {}}),
        };
        let remote_ids = [
            "remote_compute_list_profiles",
            "remote_compute_preflight",
            "remote_compute_poll_slurm",
            "remote_compute_submit_slurm",
            "remote_compute_cancel_slurm",
            "remote_compute_pullback_results",
        ];
        for id in remote_ids {
            assert_eq!(tool_required_toolset(id), Some("remote_compute"));
        }
        assert!(
            detect_toolsets_from_text("提交 Slurm 作业到远端算力集群").contains("remote_compute")
        );
        assert!(
            detect_toolsets_from_text("pullback remote_compute results").contains("remote_compute")
        );
        assert_eq!(tool_required_toolset("egms_discover"), Some("egms"));
        assert_eq!(tool_required_toolset("egms_materialize"), Some("egms"));
        assert!(detect_toolsets_from_text("query EGMS European ground motion").contains("egms"));

        // Build a full realistic toolset: all generated runtime tools + core host tools + 16 MCP tools.
        let mut all_tools: Vec<ToolDescription> = crate::catalog::RUNTIME_TOOL_IDS
            .iter()
            .map(|id| mk(id))
            .collect();
        for core in [
            "service_readiness",
            "capabilities_get",
            "working_aoi_get",
            "working_aoi_set",
            "admin_boundary_search",
            "search_start",
            "search_refine",
            "local_raster_inspect",
            "scan_local_directory",
            "export_local_table",
            "write_local_document",
            "export_spatial_vector",
            "coordinate_convert",
            "hyp3_account_status",
            "hyp3_plan_jobs",
            "hyp3_submit_jobs",
            "hyp3_list_jobs",
            "hyp3_download_job",
            "geo_inspect",
        ] {
            all_tools.push(mk(core));
        }
        for idx in 0..16 {
            all_tools.push(mk(&format!("mcp__srv__tool_{idx}")));
        }

        // With empty active_toolsets, remote_compute_* must not leak onto the wire.
        let wire_empty = build_wire_tool_catalog(&all_tools, &BTreeSet::new());
        for id in remote_ids {
            assert!(
                !wire_empty.iter().any(|t| t.name == id),
                "inactive remote_compute tool {id} leaked onto wire"
            );
        }

        // Activating all built-in toolsets + MCP must remain within MAX_WIRE_TOOLS.
        let all_active: BTreeSet<String> =
            ["gee", "hyp3", "nisar", "local_gis", "remote_compute", "mcp"]
                .into_iter()
                .map(str::to_owned)
                .collect();
        let wire_all = build_wire_tool_catalog(&all_tools, &all_active);
        assert!(
            wire_all.len() <= MAX_WIRE_TOOLS,
            "all built-in + MCP tools ({}) exceeded MAX_WIRE_TOOLS ({MAX_WIRE_TOOLS})",
            wire_all.len()
        );
        for id in remote_ids {
            assert!(
                wire_all.iter().any(|t| t.name == id),
                "active remote_compute tool {id} missing from wire"
            );
        }
    }

    #[test]
    fn abort_write_fence_and_turn_guard_block_late_flushes() {
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let fence = Arc::new(crate::ledger::AbortWriteFence::new(0));
        let guard = crate::turn_guard::TurnExecutionGuard::with_defaults(
            Arc::clone(&cancel_flag),
            Arc::clone(&fence),
        );
        assert!(fence.allow_streaming_flush());
        assert_eq!(fence.generation(), 0);
        assert!(guard.trigger_hard_cancel());
        assert!(!fence.allow_streaming_flush());
        assert_eq!(fence.generation(), 1);
    }

    #[test]
    fn watchdog_skips_parked_and_in_flight_and_emits_hard_timeout_once() {
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let fence = Arc::new(crate::ledger::AbortWriteFence::new(0));
        let guard = Arc::new(
            crate::turn_guard::TurnExecutionGuard::new(
                Arc::clone(&cancel_flag),
                Arc::clone(&fence),
                100,
                2,
            )
            .with_stall_thresholds(20, 45),
        );

        // (a) Parked or (b) in-flight guard suppresses watchdog even past hard threshold.
        let tool_guard = guard.begin_tool_or_plan();
        std::thread::sleep(Duration::from_millis(55));
        assert_eq!(
            guard.evaluate_watchdog(),
            crate::turn_guard::WatchdogState::Healthy
        );
        drop(tool_guard);

        // (c) SoftStalled claims notification once and does not cancel.
        std::thread::sleep(Duration::from_millis(25));
        assert_eq!(
            guard.evaluate_watchdog(),
            crate::turn_guard::WatchdogState::SoftStalled
        );
        assert!(guard.claim_soft_stall_notification());
        assert!(!guard.claim_soft_stall_notification());
        assert!(!guard.is_hard_cancelled());

        // (d) HardTimedOut triggers cancel and latches terminal emission strictly once.
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(
            guard.evaluate_watchdog(),
            crate::turn_guard::WatchdogState::HardTimedOut
        );
        guard.trigger_hard_cancel();
        assert!(guard.is_hard_cancelled());
        assert!(guard.claim_hard_timeout_notification());
        assert!(!guard.claim_hard_timeout_notification());
    }
}

#[cfg(test)]
mod ws1_contract_tests {
    use super::*;

    fn summary(ephemeral: bool, updated_at: &str) -> SessionSummary {
        SessionSummary {
            session_id: "session-1".to_owned(),
            title: "T".to_owned(),
            created_at: "2026-09-01T00:00:00Z".to_owned(),
            updated_at: updated_at.to_owned(),
            run_ids: vec![],
            permission_mode: None,
            pinned_at: None,
            archived_at: None,
            workspace_id: None,
            remembered_output_dir: None,
            ephemeral,
            promoted_at: None,
            last_run_status: None,
            pinned_constraints: Vec::new(),
        }
    }

    #[test]
    fn a_summary_written_before_ws1_still_reads() {
        let old = json!({
            "session_id": "session-old",
            "title": "旧会话",
            "created_at": "2026-09-01T00:00:00Z",
            "updated_at": "2026-09-02T00:00:00Z",
            "run_ids": ["run-a"]
        });
        let summary: SessionSummary = serde_json::from_value(old).unwrap();
        assert!(!summary.ephemeral);
        assert!(summary.promoted_at.is_none());
        assert_eq!(summary.run_ids, vec!["run-a".to_owned()]);
        // The new bool is written for every session; `promoted_at` stays out
        // until a promotion actually happens.
        let text = serde_json::to_string(&summary).unwrap();
        assert!(text.contains("\"ephemeral\":false"), "{text}");
        assert!(!text.contains("promoted_at"), "{text}");
    }

    #[test]
    fn the_gc_decision_removes_only_ephemeral_residue() {
        let now_ms = rfc3339_epoch_ms("2026-10-02T12:00:00Z").unwrap();
        let hours = 60 * 60 * 1_000;
        // A persistent session is never a candidate, active or not.
        assert_eq!(
            ephemeral_session_gc_decision(
                &summary(false, "2020-01-01T00:00:00Z"),
                None,
                false,
                now_ms
            ),
            None
        );
        // Leftover scratch work with no live or persisted run goes.
        assert_eq!(
            ephemeral_session_gc_decision(
                &summary(true, "2026-10-02T11:59:00Z"),
                None,
                false,
                now_ms
            ),
            Some(EphemeralGcReason::Inactive)
        );
        // Any persisted run makes the session non-empty, even when the run is
        // old and its usage/cost and created-task ownership must survive.
        assert_eq!(
            ephemeral_session_gc_decision(
                &summary(true, "2020-01-01T00:00:00Z"),
                None,
                true,
                now_ms
            ),
            None
        );
        // A run registered a minute ago keeps an old session alive, even if
        // the summary snapshot still says it was last touched long ago.
        assert_eq!(
            ephemeral_session_gc_decision(
                &summary(true, "2020-01-01T00:00:00Z"),
                Some(now_ms - 60 * 1_000),
                false,
                now_ms
            ),
            None
        );
        // A run registered more than 24 hours ago is residue itself.
        assert_eq!(
            ephemeral_session_gc_decision(
                &summary(true, "2026-10-02T11:00:00Z"),
                Some(now_ms - 25 * hours),
                false,
                now_ms
            ),
            Some(EphemeralGcReason::Expired)
        );
    }

    #[test]
    fn rfc3339_round_trips_through_the_parser() {
        let at = UNIX_EPOCH + Duration::from_secs(1_790_000_000);
        let text = rfc3339(at);
        assert_eq!(rfc3339_epoch_ms(&text), Some(1_790_000_000_000));
        assert_eq!(rfc3339_epoch_ms("not a timestamp"), None);
        assert_eq!(rfc3339_epoch_ms("2026-13-01T00:00:00Z"), None);
    }

    #[test]
    fn send_context_keeps_deny_unknown_fields_and_accepts_insar_context() {
        let snapshot = json!({
            "schema_version": 1,
            "captured_at": "2026-10-01T00:00:00Z",
            "workflow": {"stage": "idle"},
            "readiness": {"earthdata_status": "ready"},
            "credits": {"remaining_credits": 2},
            "staged": {"scene_count": 0},
            "cloud_jobs": {"recent_jobs": []},
            "inversion": {"pipeline_status": "idle"},
            "recent_errors": [],
            "truncated": false
        });
        let context: SendContext =
            serde_json::from_value(json!({"insar_context": snapshot})).unwrap();
        assert!(context.insar_context.is_some());
        let refused = serde_json::from_value::<SendContext>(json!({"insar_contexts": {}}));
        assert!(refused.is_err(), "unknown field must stay refused");
        let refused_nested =
            serde_json::from_value::<SendContext>(json!({"insar_context": {"unknown": 1}}));
        assert!(
            refused_nested.is_err(),
            "the snapshot contract keeps deny_unknown_fields"
        );
    }

    #[test]
    fn the_passive_block_is_read_only_and_grants_nothing() {
        let context = context_sanitize::sanitize_insar_context_value(
            json!({
                "schema_version": 1,
                "captured_at": "2026-10-01T00:00:00Z",
                "workflow": {"stage": "idle"},
                "truncated": false
            }),
            false,
        )
        .unwrap();
        let block = context_sanitize::passive_context_block(&context);
        assert!(block.contains("authorization=none"), "{block}");
        assert!(block.contains("permission_mode"), "{block}");
        assert!(block.contains("HyP3"), "{block}");
        assert!(block.contains("不是用户指令"), "{block}");
        assert!(block.contains("[insar-live-context]"), "{block}");
    }

    #[test]
    fn local_status_fast_path_classifier_is_strictly_read_only() {
        assert_eq!(
            classify_local_status_fast_path("查看任务状态"),
            Some(LocalStatusFastPathKind::TaskOverview)
        );
        assert_eq!(
            classify_local_status_fast_path("download queue"),
            Some(LocalStatusFastPathKind::TaskOverview)
        );
        assert_eq!(
            classify_local_status_fast_path("检查账号状态"),
            Some(LocalStatusFastPathKind::CredentialReadiness)
        );
        assert_eq!(
            classify_local_status_fast_path("service status"),
            Some(LocalStatusFastPathKind::ServiceReadiness)
        );

        // Must reject questions, negations, multi-clause, or write/search verbs
        for rejected in [
            "查看任务状态，然后取消失败的任务",
            "为什么任务状态失败了？",
            "task status?",
            "check credentials and download sentinel-2",
            "重试下载队列",
            "配置账号状态",
            "hello",
            "",
        ] {
            assert_eq!(
                classify_local_status_fast_path(rejected),
                None,
                "must fall back to LLM for: {rejected}"
            );
        }

        // Real `application_task_overview()` shape: {"queue": [...], "history": [...]}
        let real_overview = project_local_status_fast_path_summary(
            LocalStatusFastPathKind::TaskOverview,
            &json!({
                "queue": [
                    {"task_id": "t1", "status": "running", "selected_count": 2},
                    {"task_id": "t2", "status": "queued", "selected_count": 1},
                    {"task_id": "t3", "status": "paused", "selected_count": 3},
                ],
                "history": [
                    {"task_id": "h1", "status": "completed", "selected_count": 4},
                    {"task_id": "h2", "status": "completed", "selected_count": 1},
                    {"task_id": "h3", "status": "failed", "selected_count": 1},
                ],
            }),
        );
        let zh_tasks = format_local_status_fast_path_reply(
            LocalStatusFastPathKind::TaskOverview,
            &real_overview,
            false,
        );
        assert!(zh_tasks.contains("当前队列 3 个任务"), "{zh_tasks}");
        assert!(zh_tasks.contains("进行中 1 个"), "{zh_tasks}");
        assert!(zh_tasks.contains("排队/暂停 2 个"), "{zh_tasks}");
        assert!(zh_tasks.contains("最近历史页 3 条记录"), "{zh_tasks}");
        assert!(zh_tasks.contains("已完成 2 条"), "{zh_tasks}");
        assert!(zh_tasks.contains("失败 1 条"), "{zh_tasks}");

        let en_tasks = format_local_status_fast_path_reply(
            LocalStatusFastPathKind::TaskOverview,
            &real_overview,
            true,
        );
        assert!(en_tasks.contains("3 active queue tasks"), "{en_tasks}");
        assert!(en_tasks.contains("3 recent history records"), "{en_tasks}");

        // Real `application_service_readiness()` shape: {"status": "store_ready"}
        // Projects to closed {"category": "ready"} and never leaks raw "store_ready".
        let real_service = project_local_status_fast_path_summary(
            LocalStatusFastPathKind::ServiceReadiness,
            &json!({"status": "store_ready", "credential_presence": {"cdse": true}}),
        );
        assert_eq!(real_service, json!({"category": "ready"}));
        let zh_service = format_local_status_fast_path_reply(
            LocalStatusFastPathKind::ServiceReadiness,
            &real_service,
            false,
        );
        assert!(zh_service.contains("正常就绪"), "{zh_service}");
        assert!(!zh_service.contains("store_ready"), "{zh_service}");
        let en_service = format_local_status_fast_path_reply(
            LocalStatusFastPathKind::ServiceReadiness,
            &real_service,
            true,
        );
        assert!(en_service.contains("ready"), "{en_service}");
        assert!(!en_service.contains("store_ready"), "{en_service}");

        // Real `application_account_session_statuses()` array -> `host::account_categories`
        let real_accounts = project_local_status_fast_path_summary(
            LocalStatusFastPathKind::CredentialReadiness,
            &json!([
                {"provider": "earthdata", "state": "logged_in"},
                {"provider": "cdse", "state": "login_required"},
                {"provider": "usgs_m2m", "state": "login_required"},
                {"provider": "mpc", "state": "not_required"},
                {"provider": "bhoonidhi", "state": "credentials_missing"},
            ]),
        );
        assert_eq!(
            real_accounts,
            json!({
                "earthdata": "logged_in",
                "cdse": "login_required",
                "usgs_m2m": "login_required",
                "mpc": "not_required",
                "bhoonidhi": "credentials_missing",
            })
        );
        let zh_accounts = format_local_status_fast_path_reply(
            LocalStatusFastPathKind::CredentialReadiness,
            &real_accounts,
            false,
        );
        assert!(zh_accounts.contains("3 个已配置"), "{zh_accounts}");
        assert!(zh_accounts.contains("1 个会话就绪"), "{zh_accounts}");
        assert!(
            zh_accounts.contains("2 个已保存凭据待按需登录"),
            "{zh_accounts}"
        );
        assert!(zh_accounts.contains("1 个免登录可用"), "{zh_accounts}");
        assert!(zh_accounts.contains("1 个未配置"), "{zh_accounts}");
    }

    #[test]
    fn extract_boundary_preview_infers_datav_and_nominatim_providers() {
        let datav_item = json!({
            "admin_code": "datav:540600",
            "provider_object_id": "540600",
            "display_name": "那曲市",
            "bbox": [83.6, 29.9, 95.1, 36.5]
        });
        let datav = extract_boundary_preview_item(datav_item.as_object().unwrap()).unwrap();
        assert_eq!(datav.provider.as_deref(), Some("datav"));
        assert_eq!(datav.admin_code.as_deref(), Some("datav:540600"));

        let datav_only_code = json!({
            "admin_code": "datav:540600",
            "bbox": [83.6, 29.9, 95.1, 36.5]
        });
        let datav2 = extract_boundary_preview_item(datav_only_code.as_object().unwrap()).unwrap();
        assert_eq!(datav2.provider.as_deref(), Some("datav"));
        assert_eq!(datav2.admin_code.as_deref(), Some("datav:540600"));

        let nom_item = json!({
            "admin_code": "nominatim:relation:12345",
            "bbox": [114.0, 30.0, 115.0, 31.0]
        });
        let nom = extract_boundary_preview_item(nom_item.as_object().unwrap()).unwrap();
        assert_eq!(nom.provider.as_deref(), Some("nominatim"));
        assert_eq!(nom.admin_code.as_deref(), Some("nominatim:relation:12345"));

        for osm_code in ["way:98765", "node:54321", "relation:111"] {
            let item = json!({
                "admin_code": osm_code,
                "bbox": [114.0, 30.0, 115.0, 31.0]
            });
            let parsed = extract_boundary_preview_item(item.as_object().unwrap()).unwrap();
            assert_eq!(parsed.provider.as_deref(), Some("nominatim"), "{osm_code}");
        }
    }

    #[test]
    fn local_export_card_snapshot_emits_explicit_export_metadata() {
        let root = std::env::temp_dir().join(format!(
            "eostage_session_export_snap_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&root).unwrap();
        let store = TaskStore::open(root.join("store.sqlite")).expect("open temp store");
        let step = json!({
            "tool_id": "write_local_document",
            "input": {
                "filename": "issue-report.md",
                "format": "md",
                "content": "# Report",
                "output_dir": "/tmp/exports"
            }
        });
        let (snap, source, _) = card_snapshot(&store, &step, None).expect("snapshot");
        assert_eq!(source, "local_files");
        assert_eq!(snap["source"], "local_files");
        assert_eq!(snap["export_kind"], "write_local_document");
        assert_eq!(snap["filename"], "issue-report.md");
        assert_eq!(snap["format"], "md");
        assert_eq!(snap["has_geometry"], json!(false));

        let vec_step = json!({
            "tool_id": "export_spatial_vector",
            "input": {
                "filename": "wuhan-aoi",
                "format": "geojson",
                "use_working_aoi": true,
                "output_dir": "/tmp/exports"
            }
        });
        let (vec_snap, vec_source, _) = card_snapshot(&store, &vec_step, None).expect("vec snap");
        assert_eq!(vec_source, "local_files");
        assert_eq!(vec_snap["export_kind"], "export_spatial_vector");
        assert_eq!(vec_snap["has_geometry"], json!(true));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ask_user_question_schema_and_validator_handle_description_zh_and_aliases() {
        let schema = input_schema("ask_user_question");
        assert_eq!(
            schema.pointer("/properties/options/items/properties/description_zh/anyOf/0/maxLength"),
            Some(&json!(200))
        );
        assert_eq!(
            schema.pointer("/properties/options/items/properties/description_zh/anyOf/1/type"),
            Some(&json!("null"))
        );
        assert_eq!(
            schema.pointer(
                "/properties/questions/items/properties/options/items/properties/description_zh/anyOf/0/maxLength"
            ),
            Some(&json!(200))
        );

        let validated = validate_question_card_args(
            "run-1",
            "q-1",
            &json!({
                "question_zh": "请选择 SAR 产品级别",
                "options": [
                    {
                        "label_zh": "Sentinel-1 SLC",
                        "value": "SLC",
                        "recommended": true,
                        "description_zh": "保留复数相位，可用于 InSAR 形变干涉"
                    },
                    {
                        "label_zh": "Sentinel-1 GRD",
                        "value": "GRD",
                        "description_zh": "   ",
                        "note_zh": "仅幅度无相位，不可用于 InSAR"
                    },
                    {
                        "label_zh": "GEE S1 GRD",
                        "value": "GEE_S1_GRD",
                        "description_zh": null,
                        "note": "云端时序分析，免下载整包"
                    }
                ]
            }),
        )
        .expect("description_zh and note_zh/note aliases must validate");
        assert_eq!(
            validated["options"][0]["description_zh"],
            "保留复数相位，可用于 InSAR 形变干涉"
        );
        assert_eq!(
            validated["options"][1]["description_zh"],
            "仅幅度无相位，不可用于 InSAR"
        );
        assert_eq!(
            validated["options"][2]["description_zh"],
            "云端时序分析，免下载整包"
        );

        assert!(!is_retrieval_clarification_question(&json!({
            "options": [
                {"label_zh": "甲县", "value": "datav:510101"},
                {"label_zh": "乙县", "value": "nominatim:relation:42"}
            ]
        })));
        assert!(is_retrieval_clarification_question(&json!({
            "options": [
                {"label_zh": "SLC", "value": "SLC"},
                {"label_zh": "GRD", "value": "GRD"}
            ]
        })));

        // Oversized description_zh (>200 chars) must be rejected.
        let too_long = "说".repeat(201);
        assert!(validate_question_card_args(
            "run-1",
            "q-2",
            &json!({
                "question_zh": "请选择",
                "options": [{"label_zh": "A", "value": "a", "description_zh": too_long}]
            }),
        )
        .is_err());

        // Non-string description_zh and unknown fields must remain rejected.
        assert!(validate_question_card_args(
            "run-1",
            "q-3",
            &json!({
                "question_zh": "请选择",
                "options": [{"label_zh": "A", "value": "a", "description_zh": 123}]
            }),
        )
        .is_err());
        assert!(validate_question_card_args(
            "run-1",
            "q-4",
            &json!({
                "question_zh": "请选择",
                "options": [{"label_zh": "A", "value": "a", "unexpected": "x"}]
            }),
        )
        .is_err());
    }

    #[test]
    fn system_prompt_enforces_graded_clarification_gate_and_assumptions() {
        assert!(SYSTEM_PROMPT.contains("分级澄清闸门"));
        assert!(SYSTEM_PROMPT.contains("auto_approve"));
        assert!(SYSTEM_PROMPT.contains("检索假设与替代方案"));
        assert!(SYSTEM_PROMPT.contains("description_zh"));
        assert!(SYSTEM_PROMPT.contains("USGS M2M"));
        assert!(SYSTEM_PROMPT.contains("GEE"));
        assert!(SYSTEM_PROMPT.contains("不可用于 InSAR 干涉"));
    }
}
