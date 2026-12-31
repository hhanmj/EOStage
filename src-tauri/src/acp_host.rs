//! Desktop ACP Host (`acp_host.rs`): manages local ACP agent sessions,
//! auto-injects EOStage's built-in 10-tool remote sensing MCP bridge,
//! bridges streaming `session/update` and unified `session/request_permission`
//! / MCP Confirm approvals to Tauri events, and guarantees deterministic
//! process-tree cleanup on close or app shutdown.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use insar_acp::adapters::{
    builtin_adapters, validate_custom_executable, AcpAdapterId, AcpAdapterSpec,
};
use insar_acp::client::{validate_session_cwd, AcpClient};
use insar_acp::discovery::{
    build_deterministic_search_dirs, discover_builtin_adapters, find_binary_in_dirs,
    find_node_binary, find_npm_binary, join_search_dirs_as_path, probe_adapter_with_fallback,
    probe_discovered_adapter, resolve_windows_cmd_launch, AcpHealthStatus,
};
use insar_acp::installer::{
    clamp_install_timeout, install_builtin_adapter, is_node_runtime_missing_error, InstallOptions,
    InstallProgressEvent,
};
use insar_acp::permission_bridge::{
    evaluate_permission, validate_selected_option, PendingPermissionGuard, PermissionDecision,
    PermissionEvaluationContext, PermissionMode,
};
use insar_acp::process::{AcpKillHandle, AcpProcessSpec};
use insar_acp::protocol::{
    is_question_request_method, AcpModelInfo, ContentBlock, McpServerConfig, NameValue,
    PermissionOptionKind, QuestionAnswerItem, QuestionItem, QuestionOption, QuestionRequestParams,
    QuestionResponse, RequestPermissionParams, RequestPermissionResponse, SessionModelState,
    SessionUpdate,
};
use insar_agent::data_uri::DataURI;
use insar_agent::headless_cli::{
    format_utc_iso8601_now, mcp_host_endpoint_path_in_app_data_dir,
    remove_mcp_host_endpoint_if_owned, write_mcp_host_endpoint_atomic, McpHostEndpointRecord,
    EOSTAGE_APP_DATA_DIR_ENV, MCP_HOST_ENDPOINT_FILENAME,
};
use insar_agent::session::StoreAccess;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tauri::Manager;
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;

use crate::acp_history::{
    AcpHistoryEventKind, AcpHistorySessionMetadata, AcpHistorySessionRecord, AcpHistoryStore,
    NewAcpHistorySession,
};
use crate::acp_mcp_bridge::{
    McpConfirmOutcome, McpConfirmRequest, McpHostBackend, McpLoopbackServer, TauriMcpHostBackend,
    MCP_CONFIRM_TIMEOUT, MCP_SERVER_NAME,
};
use crate::agent::AgentHostState;
use crate::commands::validate_application_window;
use crate::error::ShellError;

pub const ACP_PROTOCOL_VERSION: &str = "1";
pub const ACP_EVENT_SESSION_UPDATE: &str = "acp:session-update";
pub const ACP_EVENT_PERMISSION_REQUEST: &str = "acp:permission-request";
pub const ACP_EVENT_INSTALL_PROGRESS: &str = "acp:install-progress";
pub const ACP_EVENT_MODELS_CHANGED: &str = "acp:models-changed";
pub const ACP_EVENT_QUESTION: &str = "acp:question";
pub const EXTERNAL_MCP_PLACEHOLDER_PORT: u16 = 41_234;
pub const EXTERNAL_MCP_TOKEN_PLACEHOLDER: &str = "<YOUR_EOSTAGE_MCP_TOKEN>";
pub const EXTERNAL_MCP_HOST_SESSION_ID: &str = "eostage-external-mcp-host";
const ACTIVE_WORKSPACE_FILE: &str = "active_workspace_id";
const DEFAULT_PROBE_TIMEOUT_MS: u64 = 12_000;
const MAX_PROBE_TIMEOUT_MS: u64 = 60_000;
const LOOPBACK_IPV4: &str = "127.0.0.1";

static SESSION_SEQ: AtomicU64 = AtomicU64::new(1);
static PERM_SEQ: AtomicU64 = AtomicU64::new(1);
static QUESTION_SEQ: AtomicU64 = AtomicU64::new(1);

// ---------------------------------------------------------------------------
// Public DTOs (1:1 aligned with ui/src/lib/acpClient.ts)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpDiscoveredAdapterDto {
    pub adapter_id: AcpAdapterId,
    pub display_name: String,
    pub status: AcpHealthStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executable: Option<String>,
    pub args: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shim_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub npm_package: Option<String>,
    #[serde(default)]
    pub installable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpDiscoverAdaptersResponse {
    pub adapters: Vec<AcpDiscoveredAdapterDto>,
    pub npm_available: bool,
    pub node_available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpInstallError {
    NodeRuntimeMissing(String),
    Failed(String),
}

impl std::fmt::Display for AcpInstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NodeRuntimeMissing(msg) | Self::Failed(msg) => f.write_str(msg),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpInstallAdapterRequest {
    pub adapter_id: AcpAdapterId,
    #[serde(default)]
    pub package_name: Option<String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpInstallAdapterResponse {
    pub adapter_id: AcpAdapterId,
    pub package_name: String,
    pub used_user_prefix: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix_dir: Option<String>,
    pub exit_code: i32,
    pub elapsed_ms: u64,
    pub stdout_tail: String,
    pub stderr_tail: String,
    pub adapters: Vec<AcpDiscoveredAdapterDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpProbeAdapterRequest {
    pub adapter_id: AcpAdapterId,
    #[serde(default)]
    pub custom_executable: Option<String>,
    #[serde(default)]
    pub custom_args: Vec<String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpProbeAdapterResponse {
    pub adapter_id: AcpAdapterId,
    pub status: AcpHealthStatus,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_version: Option<String>,
    pub supports_http_mcp: bool,
    pub supports_sse_mcp: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_executable: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_args: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSessionStartRequest {
    pub adapter_id: AcpAdapterId,
    pub workspace_root: String,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub permission_mode: PermissionMode,
    #[serde(default)]
    pub custom_executable: Option<String>,
    #[serde(default)]
    pub custom_args: Vec<String>,
    #[serde(default = "default_true")]
    pub inject_builtin_mcp: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSessionStartResponse {
    pub session_id: String,
    pub agent_session_id: String,
    pub adapter_id: AcpAdapterId,
    pub workspace_root: String,
    pub protocol_version: u32,
    pub mcp_injected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_transport: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_model_id: Option<String>,
    #[serde(default)]
    pub available_models: Vec<AcpModelInfo>,
    #[serde(default)]
    pub supports_load_session: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_session_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpSessionSetModelRequest {
    pub session_id: String,
    pub model_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSessionSetModelResponse {
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_model_id: Option<String>,
    #[serde(default)]
    pub available_models: Vec<AcpModelInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpModelsChangedEvent {
    pub session_id: String,
    pub agent_session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_model_id: Option<String>,
    #[serde(default)]
    pub available_models: Vec<AcpModelInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpQuestionOptionDto {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpQuestionItemDto {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    pub question: String,
    pub multi_select: bool,
    pub allow_free_text: bool,
    pub options: Vec<AcpQuestionOptionDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpQuestionEvent {
    pub session_id: String,
    pub agent_session_id: String,
    pub request_id: String,
    /// `"request"` for inbound JSON-RPC requests expecting a response, or
    /// `"notification"` for one-way `session/update` notifications.
    pub source: String,
    pub expects_response: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub prompt: String,
    pub multi_select: bool,
    pub allow_free_text: bool,
    pub options: Vec<AcpQuestionOptionDto>,
    #[serde(default)]
    pub questions: Vec<AcpQuestionItemDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpQuestionAnswerDto {
    pub question_id: String,
    #[serde(default)]
    pub selected_option_ids: Vec<String>,
    #[serde(default)]
    pub free_text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpRespondQuestionRequest {
    pub session_id: String,
    pub request_id: String,
    #[serde(default)]
    pub cancelled: bool,
    #[serde(default)]
    pub selected_option_ids: Vec<String>,
    #[serde(default)]
    pub free_text: Option<String>,
    #[serde(default)]
    pub answers: Vec<AcpQuestionAnswerDto>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpResumeMode {
    Resumed,
    ReadOnlyTranscript,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpSessionResumeRequest {
    pub history_session_id: String,
    #[serde(default)]
    pub permission_mode: PermissionMode,
    #[serde(default)]
    pub custom_executable: Option<String>,
    #[serde(default)]
    pub custom_args: Vec<String>,
    #[serde(default = "default_true")]
    pub inject_builtin_mcp: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSessionResumeResponse {
    pub mode: AcpResumeMode,
    pub new_session_required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<AcpSessionStartResponse>,
    pub history: AcpHistorySessionRecord,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpExternalMcpConfigResponse {
    pub server_name: String,
    pub cli_path: String,
    pub cli_found: bool,
    pub cli_source: String,
    pub port: u16,
    pub uses_placeholder_port: bool,
    #[serde(default)]
    pub host_bridge_running: bool,
    pub token_env_name: String,
    pub claude_desktop_json: String,
    pub cursor_json: String,
    pub codex_cli_toml: String,
    pub codex_cli_command: String,
    pub claude_code_command: String,
    pub gemini_cli_json: String,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSessionPromptRequest {
    pub session_id: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSessionPromptResponse {
    pub session_id: String,
    pub stop_reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSessionCancelRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpPermissionDecisionKind {
    Allow,
    Reject,
    Cancel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpRespondPermissionRequest {
    pub session_id: String,
    pub request_id: String,
    pub decision: AcpPermissionDecisionKind,
    #[serde(default)]
    pub option_id: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSessionCloseRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSessionUpdateEvent {
    pub session_id: String,
    pub agent_session_id: String,
    pub update: SessionUpdate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpPermissionOptionDto {
    pub option_id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpPermissionRequestEvent {
    pub session_id: String,
    pub request_id: String,
    /// `"acp"` for agent-originated `session/request_permission` or `"mcp"`
    /// for EOStage built-in MCP server `Tier::Confirm` gate.
    pub source: String,
    pub title: String,
    pub risk_level: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parameters_preview: Option<Value>,
    pub options: Vec<AcpPermissionOptionDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_bytes: Option<u64>,
}

// ---------------------------------------------------------------------------
// Event Sink Abstraction (Tauri in prod, in-memory collector in tests)
// ---------------------------------------------------------------------------

pub trait AcpEventSink: Send + Sync {
    fn emit_session_update(&self, event: AcpSessionUpdateEvent);
    fn emit_permission_request(&self, event: AcpPermissionRequestEvent);
    fn emit_install_progress(&self, _event: InstallProgressEvent) {}
    fn emit_models_changed(&self, _event: AcpModelsChangedEvent) {}
    fn emit_question(&self, _event: AcpQuestionEvent) {}
}

struct TauriAcpEventSink {
    app: tauri::AppHandle,
}

impl AcpEventSink for TauriAcpEventSink {
    fn emit_session_update(&self, event: AcpSessionUpdateEvent) {
        if let Ok(payload) = serde_json::to_value(&event) {
            crate::emit_host_event(&self.app, ACP_EVENT_SESSION_UPDATE, payload);
        }
    }

    fn emit_permission_request(&self, event: AcpPermissionRequestEvent) {
        if let Ok(payload) = serde_json::to_value(&event) {
            crate::emit_host_event(&self.app, ACP_EVENT_PERMISSION_REQUEST, payload);
        }
    }

    fn emit_install_progress(&self, event: InstallProgressEvent) {
        if let Ok(payload) = serde_json::to_value(&event) {
            crate::emit_host_event(&self.app, ACP_EVENT_INSTALL_PROGRESS, payload);
        }
    }

    fn emit_models_changed(&self, event: AcpModelsChangedEvent) {
        if let Ok(payload) = serde_json::to_value(&event) {
            crate::emit_host_event(&self.app, ACP_EVENT_MODELS_CHANGED, payload);
        }
    }

    fn emit_question(&self, event: AcpQuestionEvent) {
        if let Ok(payload) = serde_json::to_value(&event) {
            crate::emit_host_event(&self.app, ACP_EVENT_QUESTION, payload);
        }
    }
}

// ---------------------------------------------------------------------------
// Session State & Pending Permission / Question Bridges
// ---------------------------------------------------------------------------

const MAX_QUESTION_FREE_TEXT_BYTES: usize = 8 * 1024;

struct PendingQuestionGuard {
    tx: Option<tokio::sync::oneshot::Sender<QuestionResponse>>,
    params: QuestionRequestParams,
}

impl PendingQuestionGuard {
    fn new(
        params: QuestionRequestParams,
    ) -> (Self, tokio::sync::oneshot::Receiver<QuestionResponse>) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        (
            Self {
                tx: Some(tx),
                params,
            },
            rx,
        )
    }

    fn resolve(mut self, response: QuestionResponse) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(response);
        }
    }
}

impl Drop for PendingQuestionGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(QuestionResponse::cancelled());
        }
    }
}

struct PromptCleanupGuard {
    session: Arc<AcpActiveSession>,
}

impl Drop for PromptCleanupGuard {
    fn drop(&mut self) {
        self.session.cancel_pending_interactions();
    }
}

#[derive(Default)]
struct StreamHistoryBuffer {
    kind: Option<AcpHistoryEventKind>,
    text: String,
}

impl StreamHistoryBuffer {
    fn push(
        &mut self,
        store: Option<&AcpHistoryStore>,
        history_id: &str,
        kind: AcpHistoryEventKind,
        chunk: &str,
    ) {
        if chunk.is_empty() {
            return;
        }
        if self.kind != Some(kind) {
            self.flush(store, history_id);
            self.kind = Some(kind);
        }
        self.text.push_str(chunk);
        if self.text.len() >= 16 * 1024 {
            self.flush(store, history_id);
        }
    }

    fn flush(&mut self, store: Option<&AcpHistoryStore>, history_id: &str) {
        if let (Some(kind), false) = (self.kind.take(), self.text.is_empty()) {
            let text = std::mem::take(&mut self.text);
            if let Some(s) = store {
                if let Err(e) = s.append_event(history_id, kind, &text, None) {
                    eprintln!("[EOStage][acp-history] append failed: {e}");
                }
            }
        } else {
            self.text.clear();
        }
    }
}

enum PendingPermissionEntry {
    Acp {
        guard: PendingPermissionGuard,
        params: Box<RequestPermissionParams>,
    },
    Mcp {
        tx: std::sync::mpsc::Sender<McpConfirmOutcome>,
    },
}

const UPDATE_FLUSH_BARRIER_TIMEOUT: Duration = Duration::from_secs(2);

struct ResumeHistoryReservation {
    set: Arc<StdMutex<std::collections::HashSet<String>>>,
    history_session_id: String,
}

impl Drop for ResumeHistoryReservation {
    fn drop(&mut self) {
        self.set
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.history_session_id);
    }
}

struct AcpActiveSession {
    session_id: String,
    history_session_id: String,
    agent_session_id: String,
    client: Arc<AcpClient>,
    mcp_server: StdMutex<Option<McpLoopbackServer>>,
    closed: Arc<AtomicBool>,
    pending_permissions: Arc<StdMutex<HashMap<String, PendingPermissionEntry>>>,
    pending_questions: Arc<StdMutex<HashMap<String, PendingQuestionGuard>>>,
    model_lock: AsyncMutex<()>,
    model_state: Arc<StdMutex<SessionModelState>>,
    stream_buf: Arc<StdMutex<StreamHistoryBuffer>>,
    update_flush_tx: tokio::sync::mpsc::UnboundedSender<tokio::sync::oneshot::Sender<()>>,
    history_store: Option<Arc<AcpHistoryStore>>,
    update_task: StdMutex<Option<JoinHandle<()>>>,
    inbound_task: StdMutex<Option<JoinHandle<()>>>,
}

impl AcpActiveSession {
    fn flush_stream_history(&self) {
        let mut buf = self
            .stream_buf
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        buf.flush(self.history_store.as_deref(), &self.history_session_id);
    }

    /// Waits for `update_task` to drain every `session/update` already queued
    /// before the `session/prompt` response and flush `stream_buf` to history.
    /// Deadlock-free if `update_task` has exited or been aborted.
    async fn await_update_flush_barrier(&self) {
        let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();
        if self.update_flush_tx.send(ack_tx).is_ok() {
            let _ = tokio::time::timeout(UPDATE_FLUSH_BARRIER_TIMEOUT, ack_rx).await;
        }
        // Idempotent fallback if update_task exited before handling the barrier.
        self.flush_stream_history();
    }

    /// Cancels all pending `ask_user` / `request_permission` / MCP confirm
    /// waiters and flushes any buffered streaming history chunks without
    /// marking the session closed.
    fn cancel_pending_interactions(&self) {
        let drained_perms: Vec<PendingPermissionEntry> = {
            let mut map = self
                .pending_permissions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.drain().map(|(_, v)| v).collect()
        };
        let drained_questions: Vec<PendingQuestionGuard> = {
            let mut map = self
                .pending_questions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.drain().map(|(_, v)| v).collect()
        };
        self.flush_stream_history();
        for entry in drained_perms {
            match entry {
                PendingPermissionEntry::Acp { guard, .. } => {
                    guard.resolve(RequestPermissionResponse::cancelled());
                }
                PendingPermissionEntry::Mcp { tx } => {
                    let _ = tx.send(McpConfirmOutcome::Rejected {
                        reason: "ACP turn cancelled".to_string(),
                    });
                }
            }
        }
        for q in drained_questions {
            q.resolve(QuestionResponse::cancelled());
        }
    }

    fn abort_background_tasks(&self) {
        // Atomically mark session closed under the pending_permissions lock BEFORE
        // draining or tearing down so late MCP/ACP callbacks immediately reject
        // without inserting into pending_permissions or emitting ghost UI events.
        let drained_perms: Vec<PendingPermissionEntry> = {
            let mut map = self
                .pending_permissions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.closed.store(true, Ordering::Release);
            map.drain().map(|(_, v)| v).collect()
        };
        let drained_questions: Vec<PendingQuestionGuard> = {
            let mut map = self
                .pending_questions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.drain().map(|(_, v)| v).collect()
        };

        if let Some(h) = self
            .update_task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            h.abort();
        }
        if let Some(h) = self
            .inbound_task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            h.abort();
        }
        self.flush_stream_history();
        for entry in drained_perms {
            match entry {
                PendingPermissionEntry::Acp { guard, .. } => {
                    guard.resolve(RequestPermissionResponse::cancelled());
                }
                PendingPermissionEntry::Mcp { tx } => {
                    let _ = tx.send(McpConfirmOutcome::Rejected {
                        reason: "ACP session closed".to_string(),
                    });
                }
            }
        }
        for q in drained_questions {
            q.resolve(QuestionResponse::cancelled());
        }
        if let Some(mut srv) = self
            .mcp_server
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            srv.shutdown();
        }
    }
}

struct ExternalMcpHostHandle {
    server: McpLoopbackServer,
    port: u16,
    pid: u32,
    endpoint_path: PathBuf,
}

/// Host-managed MCP backend that resolves the active V2 Workspace dynamically
/// at request time while caching per-workspace `TauriMcpHostBackend` instances
/// so session AOI, search batches, and run cancellation stay consistent.
struct DynamicWorkspaceMcpHostBackend {
    app: tauri::AppHandle,
    data_root: PathBuf,
    fallback_workspace_root: PathBuf,
    backends: StdMutex<HashMap<PathBuf, Arc<TauriMcpHostBackend>>>,
    closed: AtomicBool,
}

impl DynamicWorkspaceMcpHostBackend {
    fn new(app: tauri::AppHandle, data_root: PathBuf, fallback_workspace_root: PathBuf) -> Self {
        Self {
            app,
            data_root,
            fallback_workspace_root,
            backends: StdMutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
        }
    }

    fn resolve_active_workspace_root(&self) -> PathBuf {
        let Some(host) = self.app.try_state::<AgentHostState>() else {
            return self.fallback_workspace_root.clone();
        };
        let in_mem_active = host
            .host()
            .ok()
            .and_then(|h| h.active_workspace_id())
            .filter(|id| !id.trim().is_empty());
        let disk_active = std::fs::read_to_string(self.data_root.join(ACTIVE_WORKSPACE_FILE))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|id| !id.is_empty());
        let preferred_id = in_mem_active.or(disk_active);

        let resolved = host
            .application()
            .with_store(|s| {
                let active_ws = preferred_id
                    .as_deref()
                    .and_then(|id| s.get_workspace(id).ok().flatten())
                    .filter(|w| !w.archived)
                    .or_else(|| s.get_default_workspace().ok())
                    .or_else(|| {
                        s.list_workspaces(false)
                            .ok()
                            .and_then(|list| list.into_iter().next())
                    });
                let Some(ws) = active_ws else {
                    return Ok::<Option<PathBuf>, String>(None);
                };
                let candidate = ws
                    .root_dir
                    .as_deref()
                    .filter(|r| !r.trim().is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| {
                        let sr = Path::new(&ws.scratch_root);
                        sr.parent().unwrap_or(sr).to_path_buf()
                    });
                Ok(Some(strip_windows_verbatim_prefix(&candidate)))
            })
            .ok()
            .and_then(Result::ok)
            .flatten();

        resolved.unwrap_or_else(|| self.fallback_workspace_root.clone())
    }

    fn active_backend(&self) -> Arc<TauriMcpHostBackend> {
        let ws_root = self.resolve_active_workspace_root();
        let mut cache = self
            .backends
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = cache.get(&ws_root) {
            return Arc::clone(existing);
        }
        let confirm_handler: Arc<dyn Fn(McpConfirmRequest) -> McpConfirmOutcome + Send + Sync> =
            Arc::new(|req: McpConfirmRequest| {
                McpConfirmOutcome::Rejected {
                reason: format!(
                    "Tool '{}' requires interactive approval inside an active EOStage ACP session; external MCP clients cannot bypass confirmation gates.",
                    req.tool_name
                ),
            }
            });
        let backend = Arc::new(TauriMcpHostBackend::new(
            self.app.clone(),
            ws_root.clone(),
            confirm_handler,
        ));
        if self.closed.load(Ordering::Acquire) {
            backend.cancel_active_runs();
        }
        cache.insert(ws_root, Arc::clone(&backend));
        backend
    }
}

impl McpHostBackend for DynamicWorkspaceMcpHostBackend {
    fn workspace_root(&self) -> PathBuf {
        self.active_backend().workspace_root()
    }

    fn get_workspace_state(&self) -> Result<Value, String> {
        self.active_backend().get_workspace_state()
    }

    fn set_working_aoi(
        &self,
        session_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, String> {
        self.active_backend().set_working_aoi(session_id, args)
    }

    fn list_satellite_sources(&self) -> Result<Value, String> {
        self.active_backend().list_satellite_sources()
    }

    fn search_satellite_scenes(
        &self,
        session_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, String> {
        self.active_backend()
            .search_satellite_scenes(session_id, args)
    }

    fn load_map_layer(&self, session_id: &str, args: &Map<String, Value>) -> Result<Value, String> {
        self.active_backend().load_map_layer(session_id, args)
    }

    fn code_runner_write(
        &self,
        session_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, String> {
        self.active_backend().code_runner_write(session_id, args)
    }

    fn code_runner_run(
        &self,
        session_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, String> {
        self.active_backend().code_runner_run(session_id, args)
    }

    fn insar_preset_plan(&self, args: &Map<String, Value>) -> Result<Value, String> {
        self.active_backend().insar_preset_plan(args)
    }

    fn insar_qc_diagnose(&self, args: &Map<String, Value>) -> Result<Value, String> {
        self.active_backend().insar_qc_diagnose(args)
    }

    fn insar_ts_query_point(&self, args: &Map<String, Value>) -> Result<Value, String> {
        self.active_backend().insar_ts_query_point(args)
    }

    fn insar_ts_query_profile(&self, args: &Map<String, Value>) -> Result<Value, String> {
        self.active_backend().insar_ts_query_profile(args)
    }

    fn insar_ts_workspace_summary(&self, args: &Map<String, Value>) -> Result<Value, String> {
        self.active_backend().insar_ts_workspace_summary(args)
    }

    fn insar_ts_audit_invariants(&self, args: &Map<String, Value>) -> Result<Value, String> {
        self.active_backend().insar_ts_audit_invariants(args)
    }

    fn create_download_task(&self, args: &Map<String, Value>) -> Result<Value, String> {
        self.active_backend().create_download_task(args)
    }

    fn request_confirmation(&self, req: McpConfirmRequest) -> McpConfirmOutcome {
        self.active_backend().request_confirmation(req)
    }

    fn estimate_download_bytes(&self, args: &Map<String, Value>) -> Result<Option<u64>, String> {
        self.active_backend().estimate_download_bytes(args)
    }

    fn pin_script_revision_for_run(
        &self,
        args: &Map<String, Value>,
    ) -> Result<Option<(u32, String)>, String> {
        self.active_backend().pin_script_revision_for_run(args)
    }

    fn cancel_active_runs(&self) {
        self.closed.store(true, Ordering::Release);
        let all: Vec<Arc<TauriMcpHostBackend>> = self
            .backends
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        for backend in all {
            backend.cancel_active_runs();
        }
    }
}

/// Resolves the canonical host MCP endpoint file path for writing:
/// - When `EOSTAGE_APP_DATA_DIR` is set and non-empty: `<EOSTAGE_APP_DATA_DIR>/v3/mcp_host_endpoint.json`.
/// - Otherwise: `<startup_data_dir>/mcp_host_endpoint.json` (where `startup_data_dir`
///   from `application::resolve_app_data_dir` is already `<base>/<Brand>/v3`).
pub fn resolve_external_mcp_endpoint_path(startup_data_dir: &Path) -> PathBuf {
    if let Some(override_dir) = std::env::var_os(EOSTAGE_APP_DATA_DIR_ENV).filter(|v| !v.is_empty())
    {
        return mcp_host_endpoint_path_in_app_data_dir(Path::new(&override_dir));
    }
    startup_data_dir.join(MCP_HOST_ENDPOINT_FILENAME)
}

/// Manages active local ACP agent sessions and their bound MCP loopback servers.
pub struct AcpSessionManager {
    sessions: AsyncMutex<HashMap<String, Arc<AcpActiveSession>>>,
    /// Mirrors active session handles for synchronous shutdown in `CloseRequested`/`Drop`.
    sync_registry: StdMutex<HashMap<String, Arc<AcpActiveSession>>>,
    /// Host-managed loopback MCP server for zero-config external MCP clients.
    external_mcp_host: StdMutex<Option<ExternalMcpHostHandle>>,
    /// Caches winning `(program, args)` from `probe_adapter` (preserving e.g. Gemini CLI
    /// `legacy_args` fallback across `probe_adapter` -> `start_session`).
    probed_launches: StdMutex<HashMap<AcpAdapterId, (PathBuf, Vec<String>)>>,
    /// Optional persistent conversation history store (`<app_data_dir>/v3/acp_history/`).
    history_store: StdMutex<Option<Arc<AcpHistoryStore>>>,
    /// Tracks `history_session_id`s currently being resumed so concurrent
    /// `acp_session_resume` calls cannot both pass the check before registration.
    resuming_history_ids: Arc<StdMutex<std::collections::HashSet<String>>>,
    /// Serializes adapter installation so parallel `npm install -g` runs cannot collide.
    install_lock: AsyncMutex<()>,
    /// Tracks active installer process-tree kill handle for synchronous app teardown.
    active_install_kill: Arc<StdMutex<Option<AcpKillHandle>>>,
}

impl Default for AcpSessionManager {
    fn default() -> Self {
        Self::new()
    }
}

impl AcpSessionManager {
    pub fn new() -> Self {
        Self {
            sessions: AsyncMutex::new(HashMap::new()),
            sync_registry: StdMutex::new(HashMap::new()),
            external_mcp_host: StdMutex::new(None),
            probed_launches: StdMutex::new(HashMap::new()),
            history_store: StdMutex::new(None),
            resuming_history_ids: Arc::new(StdMutex::new(std::collections::HashSet::new())),
            install_lock: AsyncMutex::new(()),
            active_install_kill: Arc::new(StdMutex::new(None)),
        }
    }

    /// Starts (idempotently) the host-managed loopback MCP server for external MCP
    /// clients and atomically persists `<app_data_dir>/v3/mcp_host_endpoint.json`
    /// with `0600` user-only permissions. Never logs the bearer token.
    pub fn start_external_mcp_host(
        &self,
        app: tauri::AppHandle,
        startup_data_dir: &Path,
    ) -> Result<u16, String> {
        let fallback_ws = startup_data_dir.join("workspaces").join("default");
        let backend: Arc<dyn McpHostBackend> = Arc::new(DynamicWorkspaceMcpHostBackend::new(
            app,
            startup_data_dir.to_path_buf(),
            fallback_ws,
        ));
        let endpoint_path = resolve_external_mcp_endpoint_path(startup_data_dir);
        self.start_external_mcp_host_with_backend(endpoint_path, backend)
    }

    /// Testable core for starting the host-managed loopback MCP server with an
    /// explicit endpoint file path and backend. Holds `self.external_mcp_host`
    /// across startup and atomic endpoint persistence so concurrent callers
    /// cannot race and delete a live `mcp_host_endpoint.json`.
    pub fn start_external_mcp_host_with_backend(
        &self,
        endpoint_path: PathBuf,
        backend: Arc<dyn McpHostBackend>,
    ) -> Result<u16, String> {
        let mut guard = self
            .external_mcp_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.port);
        }

        let token = generate_session_bearer_token()?;
        let mut server = McpLoopbackServer::start(
            EXTERNAL_MCP_HOST_SESSION_ID.to_owned(),
            token.clone(),
            backend,
        )?;
        let port = server.port();
        let pid = std::process::id();
        let record = McpHostEndpointRecord {
            port,
            token,
            pid,
            updated_at: format_utc_iso8601_now(),
        };
        if let Err(err) = write_mcp_host_endpoint_atomic(&endpoint_path, &record) {
            server.shutdown();
            return Err(err);
        }

        *guard = Some(ExternalMcpHostHandle {
            server,
            port,
            pid,
            endpoint_path,
        });
        Ok(port)
    }

    pub fn external_mcp_host_port(&self) -> Option<u16> {
        self.external_mcp_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|h| h.port)
    }

    pub fn shutdown_external_mcp_host(&self) {
        let handle = self
            .external_mcp_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(mut h) = handle {
            h.server.shutdown();
            remove_mcp_host_endpoint_if_owned(&h.endpoint_path, h.pid, h.port);
        }
    }

    pub fn set_history_store(&self, store: Arc<AcpHistoryStore>) {
        *self
            .history_store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(store);
    }

    pub fn history_store(&self) -> Option<Arc<AcpHistoryStore>> {
        self.history_store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn ensure_history_store_from_app(
        &self,
        app: &tauri::AppHandle,
    ) -> Option<Arc<AcpHistoryStore>> {
        if let Some(existing) = self.history_store() {
            return Some(existing);
        }
        let dir = crate::application::resolve_host_app_data_dir(app).ok()?;
        let store = Arc::new(AcpHistoryStore::from_app_data_dir(&dir));
        self.set_history_store(Arc::clone(&store));
        Some(store)
    }

    pub fn discover_adapters(&self) -> Vec<AcpDiscoveredAdapterDto> {
        let search_dirs = current_search_dirs();
        discover_adapter_dtos_in(&search_dirs)
    }

    pub fn discover_adapters_with_runtime(&self) -> AcpDiscoverAdaptersResponse {
        let search_dirs = current_search_dirs();
        discover_adapters_with_runtime_in(&search_dirs)
    }

    pub async fn install_adapter(
        &self,
        req: AcpInstallAdapterRequest,
        sink: Arc<dyn AcpEventSink>,
    ) -> Result<AcpInstallAdapterResponse, AcpInstallError> {
        let _install_guard = self.install_lock.lock().await;
        let search_dirs = current_search_dirs();
        let path_override = join_search_dirs_as_path(&search_dirs);
        let mut options = InstallOptions::with_search_dirs(search_dirs, path_override);
        options.requested_package = req.package_name;
        options.timeout = clamp_install_timeout(req.timeout_ms);
        options.kill_handle_slot = Some(Arc::clone(&self.active_install_kill));

        let result = install_builtin_adapter(req.adapter_id, &options, |ev| {
            sink.emit_install_progress(ev);
        })
        .await
        .map_err(|e| {
            if is_node_runtime_missing_error(&e) {
                AcpInstallError::NodeRuntimeMissing(e.to_string())
            } else {
                AcpInstallError::Failed(format!("ACP adapter install failed: {e}"))
            }
        })?;

        if result.exit_code != 0 {
            let detail = if !result.stderr_tail.trim().is_empty() {
                result.stderr_tail.trim()
            } else if !result.stdout_tail.trim().is_empty() {
                result.stdout_tail.trim()
            } else {
                "npm exited with non-zero status"
            };
            return Err(AcpInstallError::Failed(format!(
                "npm install for '{}' exited with code {}: {detail}",
                result.package_name, result.exit_code
            )));
        }

        // Invalidate cached probe launch so subsequent start/probe uses newly installed binary.
        self.probed_launches
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&req.adapter_id);

        let adapters = self.discover_adapters();
        Ok(AcpInstallAdapterResponse {
            adapter_id: result.adapter_id,
            package_name: result.package_name,
            used_user_prefix: result.used_user_prefix,
            prefix_dir: result.prefix_dir.map(|p| display_clean_path(&p)),
            exit_code: result.exit_code,
            elapsed_ms: result.elapsed_ms,
            stdout_tail: result.stdout_tail,
            stderr_tail: result.stderr_tail,
            adapters,
        })
    }

    pub async fn probe_adapter(
        &self,
        req: AcpProbeAdapterRequest,
    ) -> Result<AcpProbeAdapterResponse, String> {
        let search_dirs = current_search_dirs();
        let timeout_ms = req
            .timeout_ms
            .unwrap_or(DEFAULT_PROBE_TIMEOUT_MS)
            .clamp(1_000, MAX_PROBE_TIMEOUT_MS);
        let timeout = Duration::from_millis(timeout_ms);

        let probe_res = if req.adapter_id == AcpAdapterId::Custom {
            let exe_raw = req
                .custom_executable
                .as_deref()
                .ok_or_else(|| "custom_executable is required for custom adapter".to_string())?;
            let (resolved_exe, resolved_args) =
                validate_and_resolve_custom_launch(exe_raw, &req.custom_args, &[], &search_dirs)?;
            let custom_spec = AcpAdapterSpec {
                id: AcpAdapterId::Custom,
                display_name: "Custom ACP Agent",
                binary_names: &[],
                fallback_cli_names: &[],
                default_args: &[],
                legacy_args: &[],
                npm_package: None,
                install_hint: "",
            };
            let discovered = insar_acp::discovery::DiscoveredAdapter {
                adapter_id: AcpAdapterId::Custom,
                status: AcpHealthStatus::AuthRequired,
                executable: Some(resolved_exe),
                args: resolved_args,
                shim_path: None,
                detail: None,
            };
            probe_discovered_adapter(&custom_spec, &discovered, &search_dirs, timeout).await
        } else {
            let specs = builtin_adapters();
            let spec = specs
                .iter()
                .find(|s| s.id == req.adapter_id)
                .ok_or_else(|| format!("unknown ACP adapter '{:?}'", req.adapter_id))?;
            if let Some(custom_exe) = req.custom_executable.as_deref() {
                // Enforce validate_custom_executable even when adapter_id is a built-in vendor ID.
                let (resolved_exe, resolved_args) = validate_and_resolve_custom_launch(
                    custom_exe,
                    &req.custom_args,
                    spec.default_args,
                    &search_dirs,
                )?;
                if req.custom_args.is_empty() {
                    probe_adapter_with_fallback(spec, &resolved_exe, &search_dirs, timeout).await
                } else {
                    let discovered = insar_acp::discovery::DiscoveredAdapter {
                        adapter_id: req.adapter_id,
                        status: AcpHealthStatus::AuthRequired,
                        executable: Some(resolved_exe),
                        args: resolved_args,
                        shim_path: None,
                        detail: None,
                    };
                    probe_discovered_adapter(spec, &discovered, &search_dirs, timeout).await
                }
            } else {
                let discovered_all = discover_builtin_adapters(&search_dirs);
                let discovered = discovered_all
                    .into_iter()
                    .find(|d| d.adapter_id == req.adapter_id)
                    .ok_or_else(|| {
                        format!("adapter '{:?}' not found in registry", req.adapter_id)
                    })?;
                probe_discovered_adapter(spec, &discovered, &search_dirs, timeout).await
            }
        };

        let (resolved_executable, resolved_args) = if let Some((prog, args)) = probe_res.launch {
            let clean_prog = strip_windows_verbatim_prefix(&prog);
            if req.adapter_id != AcpAdapterId::Custom && req.custom_executable.is_none() {
                self.probed_launches
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(req.adapter_id, (clean_prog.clone(), args.clone()));
            }
            (Some(display_clean_path(&clean_prog)), Some(args))
        } else {
            (None, None)
        };

        let (protocol_version, agent_name, agent_version, supports_http_mcp, supports_sse_mcp) =
            match probe_res.initialize_response {
                Some(init) => (
                    Some(init.protocol_version),
                    init.agent_info.as_ref().map(|i| i.name.clone()),
                    init.agent_info.as_ref().and_then(|i| i.version.clone()),
                    init.agent_capabilities.mcp_capabilities.http,
                    init.agent_capabilities.mcp_capabilities.sse,
                ),
                None => (None, None, None, false, false),
            };

        Ok(AcpProbeAdapterResponse {
            adapter_id: req.adapter_id,
            status: probe_res.status,
            latency_ms: probe_res.latency_ms,
            detail: probe_res.detail,
            protocol_version,
            agent_name,
            agent_version,
            supports_http_mcp,
            supports_sse_mcp,
            resolved_executable,
            resolved_args,
        })
    }

    /// Starts a new ACP session with custom backend & event sink (used by tests).
    pub async fn start_session_with_backend<F>(
        &self,
        req: AcpSessionStartRequest,
        sink: Arc<dyn AcpEventSink>,
        backend_factory: F,
    ) -> Result<AcpSessionStartResponse, String>
    where
        F: FnOnce(
            PathBuf,
            Arc<dyn Fn(McpConfirmRequest) -> McpConfirmOutcome + Send + Sync>,
        ) -> Arc<dyn McpHostBackend>,
    {
        self.start_session_with_backend_and_zone_r(req, Vec::new(), sink, backend_factory)
            .await
    }

    /// Starts a new ACP session with explicit Zone-R read-only mount roots, custom
    /// backend & event sink (used by Tauri commands and headless E2E tests).
    pub async fn start_session_with_backend_and_zone_r<F>(
        &self,
        req: AcpSessionStartRequest,
        zone_r_roots: Vec<PathBuf>,
        sink: Arc<dyn AcpEventSink>,
        backend_factory: F,
    ) -> Result<AcpSessionStartResponse, String>
    where
        F: FnOnce(
            PathBuf,
            Arc<dyn Fn(McpConfirmRequest) -> McpConfirmOutcome + Send + Sync>,
        ) -> Arc<dyn McpHostBackend>,
    {
        let clean_ws = strip_windows_verbatim_prefix(Path::new(&req.workspace_root));
        let validated_cwd_str =
            validate_session_cwd(&clean_ws).map_err(|e| format!("invalid workspace_root: {e}"))?;
        let validated_ws = PathBuf::from(&validated_cwd_str);

        let search_dirs = current_search_dirs();
        let cached_launch = self
            .probed_launches
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&req.adapter_id)
            .cloned();
        let (program, args) = resolve_adapter_launch(&req, &search_dirs, cached_launch.as_ref())?;

        let mut proc_spec = AcpProcessSpec::new(program, args);
        proc_spec.cwd = Some(validated_ws.clone());
        proc_spec.path_override = join_search_dirs_as_path(&search_dirs);

        let (mut client, update_rx, inbound_rx) = AcpClient::spawn(&proc_spec)
            .map_err(|e| format!("failed to spawn ACP agent process: {e}"))?;

        let init_resp = match client.initialize(ACP_PROTOCOL_VERSION).await {
            Ok(resp) => resp,
            Err(e) => {
                let _ = client.shutdown().await;
                return Err(format!("ACP initialize failed: {e}"));
            }
        };

        let session_id = format!("acp-sess-{}", SESSION_SEQ.fetch_add(1, Ordering::Relaxed));
        let history_session_id = format!(
            "acph-{}-{}",
            crate::acp_history::now_unix_ms(),
            SESSION_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let closed_flag = Arc::new(AtomicBool::new(false));
        let pending_permissions: Arc<StdMutex<HashMap<String, PendingPermissionEntry>>> =
            Arc::new(StdMutex::new(HashMap::new()));
        let pending_questions: Arc<StdMutex<HashMap<String, PendingQuestionGuard>>> =
            Arc::new(StdMutex::new(HashMap::new()));
        let history_store = self.history_store();
        let stream_buf = Arc::new(StdMutex::new(StreamHistoryBuffer::default()));

        // Start per-session loopback MCP server & build McpServerConfig injection
        let mut mcp_server_opt: Option<McpLoopbackServer> = None;
        let mut mcp_servers: Vec<McpServerConfig> = Vec::new();
        let mut mcp_transport: Option<String> = None;
        let mut mcp_port: Option<u16> = None;

        if req.inject_builtin_mcp {
            let token = generate_session_bearer_token()?;
            let pending_for_mcp = Arc::clone(&pending_permissions);
            let closed_for_mcp = Arc::clone(&closed_flag);
            let sink_for_mcp = Arc::clone(&sink);
            let sid_for_mcp = session_id.clone();

            let confirm_handler: Arc<dyn Fn(McpConfirmRequest) -> McpConfirmOutcome + Send + Sync> =
                Arc::new(move |confirm_req: McpConfirmRequest| {
                    let (tx, rx) = std::sync::mpsc::channel();
                    {
                        let mut guard = pending_for_mcp
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if closed_for_mcp.load(Ordering::Acquire) {
                            return McpConfirmOutcome::Rejected {
                                reason: "ACP session closed".to_string(),
                            };
                        }
                        guard.insert(
                            confirm_req.request_id.clone(),
                            PendingPermissionEntry::Mcp { tx },
                        );
                    }

                    sink_for_mcp.emit_permission_request(AcpPermissionRequestEvent {
                        session_id: sid_for_mcp.clone(),
                        request_id: confirm_req.request_id.clone(),
                        source: "mcp".to_string(),
                        title: confirm_req.title,
                        risk_level: confirm_req.risk_level,
                        summary: confirm_req.summary,
                        tool_name: Some(confirm_req.tool_name),
                        parameters_preview: Some(confirm_req.parameters_preview),
                        options: vec![
                            AcpPermissionOptionDto {
                                option_id: "allow_once".to_string(),
                                name: "Allow once".to_string(),
                                kind: "allow_once".to_string(),
                            },
                            AcpPermissionOptionDto {
                                option_id: "reject_once".to_string(),
                                name: "Reject".to_string(),
                                kind: "reject_once".to_string(),
                            },
                        ],
                        input_sha256: None,
                        estimated_bytes: confirm_req.estimated_bytes,
                    });

                    let outcome = match rx.recv_timeout(MCP_CONFIRM_TIMEOUT) {
                        Ok(res) => res,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            McpConfirmOutcome::Rejected {
                                reason: "User confirmation timed out".to_string(),
                            }
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            McpConfirmOutcome::Rejected {
                                reason: "ACP session closed before confirmation".to_string(),
                            }
                        }
                    };
                    // Ensure cleanup from map if timed out
                    pending_for_mcp
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&confirm_req.request_id);
                    outcome
                });

            let backend = backend_factory(validated_ws.clone(), confirm_handler);
            let mcp_server =
                match McpLoopbackServer::start(session_id.clone(), token.clone(), backend) {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = client.shutdown().await;
                        return Err(format!("failed to start EOStage MCP bridge server: {e}"));
                    }
                };
            let port = mcp_server.port();
            let (cfg, transport_label) = build_builtin_mcp_config(
                init_resp.agent_capabilities.mcp_capabilities.http,
                port,
                &token,
            );
            mcp_servers.push(cfg);
            mcp_transport = Some(transport_label);
            mcp_port = Some(port);
            mcp_server_opt = Some(mcp_server);
        }

        let session_new_resp = match client.session_new(&validated_ws, mcp_servers).await {
            Ok(resp) => resp,
            Err(e) => {
                closed_flag.store(true, Ordering::Release);
                if let Some(mut srv) = mcp_server_opt.take() {
                    srv.shutdown();
                }
                let _ = client.shutdown().await;
                return Err(format!("ACP session/new failed: {e}"));
            }
        };

        let agent_session_id = session_new_resp.session_id.clone();
        let initial_models = session_new_resp.normalized_models().unwrap_or_default();
        let supports_load_session = init_resp.agent_capabilities.load_session;
        let model_state = Arc::new(StdMutex::new(initial_models.clone()));
        let adapter_label = adapter_display_label(req.adapter_id);

        if let Some(store) = history_store.as_deref() {
            let _ = store.create_session(NewAcpHistorySession {
                id: history_session_id.clone(),
                adapter_id: req.adapter_id,
                adapter_label,
                model_id: initial_models.current_model_id.clone(),
                title: None,
                workspace_id: req.workspace_id.clone(),
                workspace_root: Some(validated_cwd_str.clone()),
                remote_agent_session_id: Some(agent_session_id.clone()),
                supports_load_session,
            });
        }

        let client_arc = Arc::new(client);
        let (update_flush_tx, update_flush_rx) = tokio::sync::mpsc::unbounded_channel();

        let (update_task, inbound_task) = spawn_session_background_tasks(SessionTaskContext {
            session_id: session_id.clone(),
            history_session_id: history_session_id.clone(),
            agent_session_id: agent_session_id.clone(),
            workspace_root: validated_ws.clone(),
            zone_r_roots,
            permission_mode: req.permission_mode,
            client: Arc::clone(&client_arc),
            pending_permissions: Arc::clone(&pending_permissions),
            pending_questions: Arc::clone(&pending_questions),
            closed: Arc::clone(&closed_flag),
            model_state: Arc::clone(&model_state),
            stream_buf: Arc::clone(&stream_buf),
            history_store: history_store.clone(),
            sink,
            update_rx,
            update_flush_rx,
            inbound_rx,
        });

        let active = Arc::new(AcpActiveSession {
            session_id: session_id.clone(),
            history_session_id: history_session_id.clone(),
            agent_session_id: agent_session_id.clone(),
            client: client_arc,
            mcp_server: StdMutex::new(mcp_server_opt),
            closed: closed_flag,
            pending_permissions,
            pending_questions,
            model_lock: AsyncMutex::new(()),
            model_state,
            stream_buf,
            update_flush_tx,
            history_store: history_store.clone(),
            update_task: StdMutex::new(Some(update_task)),
            inbound_task: StdMutex::new(Some(inbound_task)),
        });

        {
            let mut map = self.sessions.lock().await;
            map.insert(session_id.clone(), Arc::clone(&active));
        }
        {
            let mut sync_map = self
                .sync_registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sync_map.insert(session_id.clone(), active);
        }

        Ok(AcpSessionStartResponse {
            session_id,
            agent_session_id,
            adapter_id: req.adapter_id,
            workspace_root: validated_cwd_str,
            protocol_version: init_resp.protocol_version,
            mcp_injected: req.inject_builtin_mcp,
            mcp_transport,
            mcp_port,
            current_model_id: initial_models.current_model_id,
            available_models: initial_models.available_models,
            supports_load_session,
            history_session_id: history_store.map(|_| history_session_id),
        })
    }

    pub async fn prompt(
        &self,
        req: AcpSessionPromptRequest,
    ) -> Result<AcpSessionPromptResponse, String> {
        let session = {
            let map = self.sessions.lock().await;
            map.get(&req.session_id).cloned()
        }
        .ok_or_else(|| format!("ACP session '{}' not found", req.session_id))?;

        // Flush any buffered chunks from a previous turn before recording the new user prompt.
        session.flush_stream_history();
        if let Some(store) = session.history_store.as_deref() {
            let _ = store.append_event(
                &session.history_session_id,
                AcpHistoryEventKind::User,
                &req.text,
                None,
            );
        }

        // Ensures pending questions/permissions are drained and stream_buf is flushed
        // on Ok, Err, or task cancellation.
        let _cleanup = PromptCleanupGuard {
            session: Arc::clone(&session),
        };

        let resp = session
            .client
            .prompt(&session.agent_session_id, req.text)
            .await
            .map_err(|e| format!("ACP session/prompt failed: {e}"))?;

        // Ordered barrier: ensure every `session/update` received on wire before
        // the `session/prompt` response is consumed and flushed to history BEFORE
        // appending `Conclusion` or returning to callers that may immediately close.
        session.await_update_flush_barrier().await;
        if let Some(store) = session.history_store.as_deref() {
            let _ = store.append_event(
                &session.history_session_id,
                AcpHistoryEventKind::Conclusion,
                &resp.stop_reason,
                Some(json!({ "stopReason": resp.stop_reason })),
            );
        }

        Ok(AcpSessionPromptResponse {
            session_id: session.session_id.clone(),
            stop_reason: resp.stop_reason,
        })
    }

    pub async fn set_session_model(
        &self,
        req: AcpSessionSetModelRequest,
        sink: Option<Arc<dyn AcpEventSink>>,
    ) -> Result<AcpSessionSetModelResponse, String> {
        let session = {
            let map = self.sessions.lock().await;
            map.get(&req.session_id).cloned()
        }
        .ok_or_else(|| format!("ACP session '{}' not found", req.session_id))?;

        // Serialize per-session model switches so out-of-order responses cannot
        // overwrite newer model state or persisted history.
        let _model_guard = session.model_lock.lock().await;

        let resp = session
            .client
            .set_session_model(&session.agent_session_id, &req.model_id)
            .await
            .map_err(|e| format!("ACP session/set_model failed: {e}"))?;

        let normalized = resp.normalized_models();
        let (current_model_id, available_models) = {
            let mut st = session
                .model_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(new_state) = normalized {
                if new_state.current_model_id.is_some() {
                    st.current_model_id = new_state.current_model_id;
                }
                if !new_state.available_models.is_empty() {
                    st.available_models = new_state.available_models;
                }
            } else {
                st.current_model_id = Some(req.model_id.trim().to_owned());
            }
            (st.current_model_id.clone(), st.available_models.clone())
        };

        if let Some(store) = session.history_store.as_deref() {
            let _ = store.update_model(&session.history_session_id, current_model_id.clone());
        }
        if let Some(s) = sink {
            s.emit_models_changed(AcpModelsChangedEvent {
                session_id: session.session_id.clone(),
                agent_session_id: session.agent_session_id.clone(),
                current_model_id: current_model_id.clone(),
                available_models: available_models.clone(),
            });
        }

        Ok(AcpSessionSetModelResponse {
            session_id: session.session_id.clone(),
            current_model_id,
            available_models,
        })
    }

    pub async fn respond_question(&self, req: AcpRespondQuestionRequest) -> Result<(), String> {
        let session = {
            let map = self.sessions.lock().await;
            map.get(&req.session_id).cloned()
        }
        .ok_or_else(|| format!("ACP session '{}' not found", req.session_id))?;

        // Validate BEFORE removing the guard so invalid replies do not drop the
        // guard and accidentally cancel the live question.
        let guard = {
            let mut map = session
                .pending_questions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(pending) = map.get(&req.request_id) else {
                return Err(format!(
                    "pending question '{}' not found for session '{}'",
                    req.request_id, req.session_id
                ));
            };
            validate_question_response(&pending.params, &req)?;
            map.remove(&req.request_id).ok_or_else(|| {
                format!(
                    "pending question '{}' not found for session '{}'",
                    req.request_id, req.session_id
                )
            })?
        };

        let wire_answers: Vec<QuestionAnswerItem> = req
            .answers
            .iter()
            .map(|a| QuestionAnswerItem {
                question_id: a.question_id.clone(),
                selected_option_ids: a.selected_option_ids.clone(),
                free_text: a.free_text.clone(),
            })
            .collect();
        let response = QuestionResponse {
            cancelled: req.cancelled,
            selected_option_ids: req.selected_option_ids.clone(),
            free_text: req.free_text.clone(),
            answers: wire_answers,
        };
        if let Some(store) = session.history_store.as_deref() {
            let summary = if req.cancelled {
                "Question cancelled".to_owned()
            } else if let Some(text) = req.free_text.as_deref().filter(|t| !t.trim().is_empty()) {
                format!("Answered: {text}")
            } else if !req.selected_option_ids.is_empty() {
                format!("Selected: {}", req.selected_option_ids.join(", "))
            } else {
                "Question answered".to_owned()
            };
            let _ = store.append_event(
                &session.history_session_id,
                AcpHistoryEventKind::Question,
                &summary,
                Some(json!({
                    "requestId": req.request_id,
                    "cancelled": req.cancelled,
                    "selectedOptionIds": req.selected_option_ids,
                })),
            );
        }
        guard.resolve(response);
        Ok(())
    }

    pub async fn resume_session_with_backend<F>(
        &self,
        req: AcpSessionResumeRequest,
        zone_r_roots: Vec<PathBuf>,
        sink: Arc<dyn AcpEventSink>,
        backend_factory: F,
    ) -> Result<AcpSessionResumeResponse, String>
    where
        F: FnOnce(
            PathBuf,
            Arc<dyn Fn(McpConfirmRequest) -> McpConfirmOutcome + Send + Sync>,
        ) -> Arc<dyn McpHostBackend>,
    {
        let store = self
            .history_store()
            .ok_or_else(|| "ACP history store is not initialized".to_string())?;
        let history = store.load(&req.history_session_id)?;

        // Atomically check active sessions AND reserve `history_session_id` before
        // any spawn/initialize/load `.await` so concurrent resumes cannot race.
        let _resume_reservation = {
            let map = self.sessions.lock().await;
            if map
                .values()
                .any(|s| s.history_session_id == req.history_session_id)
            {
                return Err(format!(
                    "ACP history session '{}' is already active",
                    req.history_session_id
                ));
            }
            let mut reserving = self
                .resuming_history_ids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !reserving.insert(req.history_session_id.clone()) {
                return Err(format!(
                    "ACP history session '{}' is already resuming",
                    req.history_session_id
                ));
            }
            ResumeHistoryReservation {
                set: Arc::clone(&self.resuming_history_ids),
                history_session_id: req.history_session_id.clone(),
            }
        };

        let read_only = |reason: String, hist: AcpHistorySessionRecord| AcpSessionResumeResponse {
            mode: AcpResumeMode::ReadOnlyTranscript,
            new_session_required: true,
            reason: Some(reason),
            session: None,
            history: hist,
        };

        if !history.metadata.supports_load_session {
            return Ok(read_only("adapter_no_load_session".to_owned(), history));
        }
        let Some(remote_session_id) = history.metadata.remote_agent_session_id.clone() else {
            return Ok(read_only("missing_remote_session_id".to_owned(), history));
        };
        let Some(ws_root_raw) = history.metadata.workspace_root.clone() else {
            return Ok(read_only("missing_workspace_root".to_owned(), history));
        };
        let clean_ws = strip_windows_verbatim_prefix(Path::new(&ws_root_raw));
        let validated_cwd_str = match validate_session_cwd(&clean_ws) {
            Ok(s) => s,
            Err(e) => {
                return Ok(read_only(format!("workspace_unavailable: {e}"), history));
            }
        };
        let validated_ws = PathBuf::from(&validated_cwd_str);

        let start_req = AcpSessionStartRequest {
            adapter_id: history.metadata.adapter_id,
            workspace_root: validated_cwd_str.clone(),
            workspace_id: history.metadata.workspace_id.clone(),
            permission_mode: req.permission_mode,
            custom_executable: req.custom_executable,
            custom_args: req.custom_args,
            inject_builtin_mcp: req.inject_builtin_mcp,
        };
        let search_dirs = current_search_dirs();
        let cached_launch = self
            .probed_launches
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&start_req.adapter_id)
            .cloned();
        let (program, args) =
            match resolve_adapter_launch(&start_req, &search_dirs, cached_launch.as_ref()) {
                Ok(pair) => pair,
                Err(e) => return Ok(read_only(format!("adapter_unavailable: {e}"), history)),
            };

        let mut proc_spec = AcpProcessSpec::new(program, args);
        proc_spec.cwd = Some(validated_ws.clone());
        proc_spec.path_override = join_search_dirs_as_path(&search_dirs);

        let (mut client, mut update_rx, inbound_rx) = match AcpClient::spawn(&proc_spec) {
            Ok(t) => t,
            Err(e) => return Ok(read_only(format!("spawn_failed: {e}"), history)),
        };
        let init_resp = match client.initialize(ACP_PROTOCOL_VERSION).await {
            Ok(resp) => resp,
            Err(e) => {
                let _ = client.shutdown().await;
                return Ok(read_only(format!("initialize_failed: {e}"), history));
            }
        };
        if !init_resp.agent_capabilities.load_session {
            let _ = client.shutdown().await;
            return Ok(read_only("adapter_no_load_session".to_owned(), history));
        }

        let session_id = format!("acp-sess-{}", SESSION_SEQ.fetch_add(1, Ordering::Relaxed));
        let closed_flag = Arc::new(AtomicBool::new(false));
        let pending_permissions: Arc<StdMutex<HashMap<String, PendingPermissionEntry>>> =
            Arc::new(StdMutex::new(HashMap::new()));
        let pending_questions: Arc<StdMutex<HashMap<String, PendingQuestionGuard>>> =
            Arc::new(StdMutex::new(HashMap::new()));
        let stream_buf = Arc::new(StdMutex::new(StreamHistoryBuffer::default()));

        let mut mcp_server_opt: Option<McpLoopbackServer> = None;
        let mut mcp_servers: Vec<McpServerConfig> = Vec::new();
        let mut mcp_transport: Option<String> = None;
        let mut mcp_port: Option<u16> = None;

        if start_req.inject_builtin_mcp {
            let token = generate_session_bearer_token()?;
            let confirm_handler = make_mcp_confirm_handler(
                session_id.clone(),
                Arc::clone(&pending_permissions),
                Arc::clone(&closed_flag),
                Arc::clone(&sink),
            );
            let backend = backend_factory(validated_ws.clone(), confirm_handler);
            let mcp_server =
                match McpLoopbackServer::start(session_id.clone(), token.clone(), backend) {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = client.shutdown().await;
                        return Ok(read_only(format!("mcp_start_failed: {e}"), history));
                    }
                };
            let port = mcp_server.port();
            let (cfg, transport_label) = build_builtin_mcp_config(
                init_resp.agent_capabilities.mcp_capabilities.http,
                port,
                &token,
            );
            mcp_servers.push(cfg);
            mcp_transport = Some(transport_label);
            mcp_port = Some(port);
            mcp_server_opt = Some(mcp_server);
        }

        let load_resp = match client
            .session_load(&remote_session_id, &validated_ws, mcp_servers)
            .await
        {
            Ok(resp) => resp,
            Err(e) => {
                closed_flag.store(true, Ordering::Release);
                if let Some(mut srv) = mcp_server_opt.take() {
                    srv.shutdown();
                }
                let _ = client.shutdown().await;
                return Ok(read_only(format!("session_load_failed: {e}"), history));
            }
        };

        let agent_session_id = load_resp
            .session_id
            .clone()
            .unwrap_or_else(|| remote_session_id.clone());
        let mut initial_models =
            load_resp
                .normalized_models()
                .unwrap_or_else(|| SessionModelState {
                    current_model_id: history.metadata.model_id.clone(),
                    available_models: Vec::new(),
                });

        // Drain historical `session/load` replay notifications before spawning
        // `update_task` so replayed chunks never duplicate persisted history or
        // emit ghost live deltas. Apply only metadata updates (`CurrentModelUpdate`).
        while let Ok(notif) = update_rx.try_recv() {
            if notif.session_id != agent_session_id {
                continue;
            }
            if let SessionUpdate::CurrentModelUpdate {
                current_model_id,
                available_models,
            } = notif.update
            {
                if current_model_id.is_some() {
                    initial_models.current_model_id = current_model_id;
                }
                if !available_models.is_empty() {
                    initial_models.available_models = available_models;
                }
            }
        }

        let model_state = Arc::new(StdMutex::new(initial_models.clone()));
        let history_session_id = history.metadata.id.clone();

        let _ = store.update_remote_session(
            &history_session_id,
            Some(agent_session_id.clone()),
            true,
            initial_models.current_model_id.clone(),
        );
        let updated_history = store.load(&history_session_id).unwrap_or(history);

        let client_arc = Arc::new(client);
        let (update_flush_tx, update_flush_rx) = tokio::sync::mpsc::unbounded_channel();
        let (update_task, inbound_task) = spawn_session_background_tasks(SessionTaskContext {
            session_id: session_id.clone(),
            history_session_id: history_session_id.clone(),
            agent_session_id: agent_session_id.clone(),
            workspace_root: validated_ws,
            zone_r_roots,
            permission_mode: req.permission_mode,
            client: Arc::clone(&client_arc),
            pending_permissions: Arc::clone(&pending_permissions),
            pending_questions: Arc::clone(&pending_questions),
            closed: Arc::clone(&closed_flag),
            model_state: Arc::clone(&model_state),
            stream_buf: Arc::clone(&stream_buf),
            history_store: Some(store),
            sink,
            update_rx,
            update_flush_rx,
            inbound_rx,
        });

        let active = Arc::new(AcpActiveSession {
            session_id: session_id.clone(),
            history_session_id: history_session_id.clone(),
            agent_session_id: agent_session_id.clone(),
            client: client_arc,
            mcp_server: StdMutex::new(mcp_server_opt),
            closed: closed_flag,
            pending_permissions,
            pending_questions,
            model_lock: AsyncMutex::new(()),
            model_state,
            stream_buf,
            update_flush_tx,
            history_store: self.history_store(),
            update_task: StdMutex::new(Some(update_task)),
            inbound_task: StdMutex::new(Some(inbound_task)),
        });

        {
            let mut map = self.sessions.lock().await;
            map.insert(session_id.clone(), Arc::clone(&active));
            drop(_resume_reservation);
        }
        {
            let mut sync_map = self
                .sync_registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sync_map.insert(session_id.clone(), active);
        }

        Ok(AcpSessionResumeResponse {
            mode: AcpResumeMode::Resumed,
            new_session_required: false,
            reason: None,
            session: Some(AcpSessionStartResponse {
                session_id,
                agent_session_id,
                adapter_id: start_req.adapter_id,
                workspace_root: validated_cwd_str,
                protocol_version: init_resp.protocol_version,
                mcp_injected: start_req.inject_builtin_mcp,
                mcp_transport,
                mcp_port,
                current_model_id: initial_models.current_model_id,
                available_models: initial_models.available_models,
                supports_load_session: true,
                history_session_id: Some(history_session_id),
            }),
            history: updated_history,
        })
    }

    pub async fn cancel(&self, req: AcpSessionCancelRequest) -> Result<(), String> {
        let session = {
            let map = self.sessions.lock().await;
            map.get(&req.session_id).cloned()
        }
        .ok_or_else(|| format!("ACP session '{}' not found", req.session_id))?;

        // Unblock any pending `ask_user` / `request_permission` / MCP confirm waiters
        // BEFORE sending `session/cancel` so the agent can exit the turn cleanly
        // instead of stalling until CANCEL_TIMEOUT kills the child process tree.
        session.cancel_pending_interactions();

        session
            .client
            .cancel(&session.agent_session_id)
            .await
            .map_err(|e| format!("ACP session/cancel failed: {e}"))
    }

    pub async fn respond_permission(&self, req: AcpRespondPermissionRequest) -> Result<(), String> {
        let session = {
            let map = self.sessions.lock().await;
            map.get(&req.session_id).cloned()
        }
        .ok_or_else(|| format!("ACP session '{}' not found", req.session_id))?;

        let entry = {
            let mut map = session
                .pending_permissions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.remove(&req.request_id)
        }
        .ok_or_else(|| {
            format!(
                "pending permission '{}' not found for session '{}'",
                req.request_id, req.session_id
            )
        })?;

        match entry {
            PendingPermissionEntry::Acp { guard, params } => {
                let response =
                    select_permission_response(&params, req.decision, req.option_id.as_deref())?;
                session.flush_stream_history();
                if let Some(store) = session.history_store.as_deref() {
                    let _ = store.append_event(
                        &session.history_session_id,
                        AcpHistoryEventKind::Permission,
                        &format!("ACP permission {:?}", req.decision),
                        Some(json!({
                            "source": "acp",
                            "requestId": req.request_id,
                            "decision": req.decision,
                            "optionId": req.option_id,
                        })),
                    );
                }
                guard.resolve(response);
                Ok(())
            }
            PendingPermissionEntry::Mcp { tx } => {
                let outcome = match req.decision {
                    AcpPermissionDecisionKind::Allow => McpConfirmOutcome::Approved,
                    AcpPermissionDecisionKind::Reject | AcpPermissionDecisionKind::Cancel => {
                        McpConfirmOutcome::Rejected {
                            reason: req
                                .reason
                                .unwrap_or_else(|| "User rejected tool execution".to_string()),
                        }
                    }
                };
                session.flush_stream_history();
                if let Some(store) = session.history_store.as_deref() {
                    let _ = store.append_event(
                        &session.history_session_id,
                        AcpHistoryEventKind::Permission,
                        &format!("MCP permission {:?}", req.decision),
                        Some(json!({
                            "source": "mcp",
                            "requestId": req.request_id,
                            "decision": req.decision,
                        })),
                    );
                }
                let _ = tx.send(outcome);
                Ok(())
            }
        }
    }

    pub async fn close_session(&self, req: AcpSessionCloseRequest) -> Result<(), String> {
        let session = {
            let mut map = self.sessions.lock().await;
            map.remove(&req.session_id)
        };
        {
            let mut sync_map = self
                .sync_registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sync_map.remove(&req.session_id);
        }

        if let Some(active) = session {
            active.abort_background_tasks();
            let _ = active.client.shutdown_shared().await;
        }
        Ok(())
    }

    /// Synchronous teardown invoked during `WindowEvent::CloseRequested` and `Drop`.
    /// Deterministically drains all sessions, aborts background tasks, cancels pending
    /// permissions, shuts down MCP loopback servers, and kills every active child
    /// process group/tree synchronously before process exit.
    pub fn shutdown_all(&self) {
        self.shutdown_external_mcp_host();
        if let Some(kill_handle) = self
            .active_install_kill
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            kill_handle.kill_process_tree_sync();
        }
        let sessions: Vec<Arc<AcpActiveSession>> = self
            .sync_registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
            .map(|(_, s)| s)
            .collect();
        if let Ok(mut map) = self.sessions.try_lock() {
            map.clear();
        }
        for s in sessions {
            s.abort_background_tasks();
            s.client.force_kill_sync();
        }
    }
}

impl Drop for AcpSessionManager {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

// ---------------------------------------------------------------------------
// Helper Functions (Token, Task Wiring, Question DTOs, CLI & MCP Configs)
// ---------------------------------------------------------------------------

struct SessionTaskContext {
    session_id: String,
    history_session_id: String,
    agent_session_id: String,
    workspace_root: PathBuf,
    zone_r_roots: Vec<PathBuf>,
    permission_mode: PermissionMode,
    client: Arc<AcpClient>,
    pending_permissions: Arc<StdMutex<HashMap<String, PendingPermissionEntry>>>,
    pending_questions: Arc<StdMutex<HashMap<String, PendingQuestionGuard>>>,
    closed: Arc<AtomicBool>,
    model_state: Arc<StdMutex<SessionModelState>>,
    stream_buf: Arc<StdMutex<StreamHistoryBuffer>>,
    history_store: Option<Arc<AcpHistoryStore>>,
    sink: Arc<dyn AcpEventSink>,
    update_rx: tokio::sync::mpsc::Receiver<insar_acp::protocol::SessionUpdateNotification>,
    update_flush_rx: tokio::sync::mpsc::UnboundedReceiver<tokio::sync::oneshot::Sender<()>>,
    inbound_rx: tokio::sync::mpsc::Receiver<insar_acp::transport::InboundRequest>,
}

fn adapter_display_label(id: AcpAdapterId) -> String {
    builtin_adapters()
        .into_iter()
        .find(|s| s.id == id)
        .map(|s| s.display_name.to_owned())
        .unwrap_or_else(|| match id {
            AcpAdapterId::Custom => "Custom ACP Agent".to_owned(),
            other => format!("{other:?}"),
        })
}

fn map_question_option(opt: &QuestionOption) -> AcpQuestionOptionDto {
    AcpQuestionOptionDto {
        id: opt.id.clone(),
        label: opt.label.clone(),
        description: opt.description.clone(),
    }
}

fn map_question_item(item: &QuestionItem) -> AcpQuestionItemDto {
    AcpQuestionItemDto {
        id: item.id.clone(),
        header: item.header.clone(),
        question: item.question.clone(),
        multi_select: item.multi_select,
        allow_free_text: item.allow_free_text,
        options: item.options.iter().map(map_question_option).collect(),
    }
}

fn build_question_event(
    session_id: &str,
    agent_session_id: &str,
    request_id: String,
    source: &str,
    expects_response: bool,
    params: &QuestionRequestParams,
) -> AcpQuestionEvent {
    AcpQuestionEvent {
        session_id: session_id.to_owned(),
        agent_session_id: agent_session_id.to_owned(),
        request_id,
        source: source.to_owned(),
        expects_response,
        title: params.title.clone(),
        prompt: params.prompt.clone(),
        multi_select: params.multi_select,
        allow_free_text: params.allow_free_text,
        options: params.options.iter().map(map_question_option).collect(),
        questions: params.questions.iter().map(map_question_item).collect(),
    }
}

fn make_mcp_confirm_handler(
    session_id: String,
    pending_permissions: Arc<StdMutex<HashMap<String, PendingPermissionEntry>>>,
    closed_flag: Arc<AtomicBool>,
    sink: Arc<dyn AcpEventSink>,
) -> Arc<dyn Fn(McpConfirmRequest) -> McpConfirmOutcome + Send + Sync> {
    Arc::new(move |confirm_req: McpConfirmRequest| {
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let mut guard = pending_permissions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if closed_flag.load(Ordering::Acquire) {
                return McpConfirmOutcome::Rejected {
                    reason: "ACP session closed".to_string(),
                };
            }
            guard.insert(
                confirm_req.request_id.clone(),
                PendingPermissionEntry::Mcp { tx },
            );
        }

        sink.emit_permission_request(AcpPermissionRequestEvent {
            session_id: session_id.clone(),
            request_id: confirm_req.request_id.clone(),
            source: "mcp".to_string(),
            title: confirm_req.title,
            risk_level: confirm_req.risk_level,
            summary: confirm_req.summary,
            tool_name: Some(confirm_req.tool_name),
            parameters_preview: Some(confirm_req.parameters_preview),
            options: vec![
                AcpPermissionOptionDto {
                    option_id: "allow_once".to_string(),
                    name: "Allow once".to_string(),
                    kind: "allow_once".to_string(),
                },
                AcpPermissionOptionDto {
                    option_id: "reject_once".to_string(),
                    name: "Reject".to_string(),
                    kind: "reject_once".to_string(),
                },
            ],
            input_sha256: None,
            estimated_bytes: confirm_req.estimated_bytes,
        });

        let outcome = match rx.recv_timeout(MCP_CONFIRM_TIMEOUT) {
            Ok(res) => res,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => McpConfirmOutcome::Rejected {
                reason: "User confirmation timed out".to_string(),
            },
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => McpConfirmOutcome::Rejected {
                reason: "ACP session closed before confirmation".to_string(),
            },
        };
        pending_permissions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&confirm_req.request_id);
        outcome
    })
}

struct UpdateProcessorCtx<'a> {
    sid: &'a str,
    hist_id: &'a str,
    agent_sid: &'a str,
    sink: &'a Arc<dyn AcpEventSink>,
    model_state: &'a Arc<StdMutex<SessionModelState>>,
    stream_buf: &'a Arc<StdMutex<StreamHistoryBuffer>>,
    history: Option<&'a AcpHistoryStore>,
}

fn process_session_update_notification(
    notif: insar_acp::protocol::SessionUpdateNotification,
    ctx: &UpdateProcessorCtx<'_>,
) {
    if notif.session_id != ctx.agent_sid {
        return;
    }
    match &notif.update {
        SessionUpdate::AgentMessageChunk {
            content: ContentBlock::Text { text },
        } => {
            let mut buf = ctx
                .stream_buf
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            buf.push(
                ctx.history,
                ctx.hist_id,
                AcpHistoryEventKind::Assistant,
                text,
            );
        }
        SessionUpdate::AgentThoughtChunk {
            content: ContentBlock::Text { text },
        } => {
            let mut buf = ctx
                .stream_buf
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            buf.push(ctx.history, ctx.hist_id, AcpHistoryEventKind::Thought, text);
        }
        SessionUpdate::ToolCall(tc) | SessionUpdate::ToolCallUpdate(tc) => {
            ctx.stream_buf
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .flush(ctx.history, ctx.hist_id);
            if let Some(store) = ctx.history {
                let label = tc
                    .title
                    .as_deref()
                    .or(tc.kind.as_deref())
                    .unwrap_or(&tc.tool_call_id);
                let status = tc.status.as_deref().unwrap_or("update");
                let _ = store.append_event(
                    ctx.hist_id,
                    AcpHistoryEventKind::Tool,
                    &format!("{label} ({status})"),
                    Some(json!({
                        "toolCallId": tc.tool_call_id,
                        "status": tc.status,
                        "kind": tc.kind,
                    })),
                );
            }
        }
        SessionUpdate::CurrentModelUpdate {
            current_model_id,
            available_models,
        } => {
            let (cur, avail) = {
                let mut st = ctx
                    .model_state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if current_model_id.is_some() {
                    st.current_model_id = current_model_id.clone();
                }
                if !available_models.is_empty() {
                    st.available_models = available_models.clone();
                }
                (st.current_model_id.clone(), st.available_models.clone())
            };
            if let Some(store) = ctx.history {
                let _ = store.update_model(ctx.hist_id, cur.clone());
            }
            ctx.sink.emit_models_changed(AcpModelsChangedEvent {
                session_id: ctx.sid.to_owned(),
                agent_session_id: ctx.agent_sid.to_owned(),
                current_model_id: cur,
                available_models: avail,
            });
        }
        SessionUpdate::Question(params) => {
            ctx.stream_buf
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .flush(ctx.history, ctx.hist_id);
            let req_id = format!(
                "acp-q-notif-{}-{}",
                ctx.sid,
                QUESTION_SEQ.fetch_add(1, Ordering::Relaxed)
            );
            if let Some(store) = ctx.history {
                let _ = store.append_event(
                    ctx.hist_id,
                    AcpHistoryEventKind::Question,
                    &params.prompt,
                    Some(json!({
                        "requestId": req_id,
                        "source": "notification",
                    })),
                );
            }
            ctx.sink.emit_question(build_question_event(
                ctx.sid,
                ctx.agent_sid,
                req_id,
                "notification",
                false,
                params,
            ));
        }
        _ => {}
    }
    ctx.sink.emit_session_update(AcpSessionUpdateEvent {
        session_id: ctx.sid.to_owned(),
        agent_session_id: ctx.agent_sid.to_owned(),
        update: notif.update,
    });
}

fn spawn_session_background_tasks(ctx: SessionTaskContext) -> (JoinHandle<()>, JoinHandle<()>) {
    let mut update_rx = ctx.update_rx;
    let mut update_flush_rx = ctx.update_flush_rx;
    let sid_upd = ctx.session_id.clone();
    let hist_id_upd = ctx.history_session_id.clone();
    let agent_sid_upd = ctx.agent_session_id.clone();
    let sink_upd = Arc::clone(&ctx.sink);
    let model_state_upd = Arc::clone(&ctx.model_state);
    let stream_buf_upd = Arc::clone(&ctx.stream_buf);
    let history_upd = ctx.history_store.clone();
    let update_task = tokio::spawn(async move {
        let pctx = UpdateProcessorCtx {
            sid: &sid_upd,
            hist_id: &hist_id_upd,
            agent_sid: &agent_sid_upd,
            sink: &sink_upd,
            model_state: &model_state_upd,
            stream_buf: &stream_buf_upd,
            history: history_upd.as_deref(),
        };
        loop {
            tokio::select! {
                maybe_notif = update_rx.recv() => {
                    match maybe_notif {
                        Some(notif) => process_session_update_notification(notif, &pctx),
                        None => break,
                    }
                }
                maybe_ack = update_flush_rx.recv() => {
                    match maybe_ack {
                        Some(ack) => {
                            // Drain every notification already queued on wire before responding.
                            while let Ok(notif) = update_rx.try_recv() {
                                process_session_update_notification(notif, &pctx);
                            }
                            stream_buf_upd
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .flush(history_upd.as_deref(), &hist_id_upd);
                            let _ = ack.send(());
                        }
                        None => break,
                    }
                }
            }
        }
        stream_buf_upd
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .flush(history_upd.as_deref(), &hist_id_upd);
    });

    let mut inbound_rx = ctx.inbound_rx;
    let sid_in = ctx.session_id;
    let hist_id_in = ctx.history_session_id;
    let agent_sid_in = ctx.agent_session_id;
    let ws_perm = ctx.workspace_root;
    let zone_r_perm = ctx.zone_r_roots;
    let mode_perm = ctx.permission_mode;
    let client_in = ctx.client;
    let pending_perm = ctx.pending_permissions;
    let pending_q = ctx.pending_questions;
    let closed_in = ctx.closed;
    let stream_buf_in = ctx.stream_buf;
    let history_in = ctx.history_store;
    let sink_in = ctx.sink;
    let inbound_task = tokio::spawn(async move {
        while let Some(inbound) = inbound_rx.recv().await {
            if is_question_request_method(&inbound.method) {
                let params: QuestionRequestParams = match serde_json::from_value(inbound.params) {
                    Ok(p) => p,
                    Err(_) => {
                        let _ = client_in
                            .respond_question(inbound.id, &QuestionResponse::cancelled())
                            .await;
                        continue;
                    }
                };
                if params
                    .session_id
                    .as_deref()
                    .is_some_and(|s| s != agent_sid_in)
                    || params.validate().is_err()
                {
                    let _ = client_in
                        .respond_question(inbound.id, &QuestionResponse::cancelled())
                        .await;
                    continue;
                }
                stream_buf_in
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .flush(history_in.as_deref(), &hist_id_in);
                // Always mint a host-authoritative unique request ID so untrusted or
                // duplicate child `params.request_id` values can never clobber an active question.
                let req_id = format!(
                    "acp-q-{}-{}",
                    sid_in,
                    QUESTION_SEQ.fetch_add(1, Ordering::Relaxed)
                );
                let (guard, rx) = PendingQuestionGuard::new(params.clone());
                {
                    let mut map = pending_q
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if closed_in.load(Ordering::Acquire) {
                        guard.resolve(QuestionResponse::cancelled());
                        continue;
                    }
                    map.insert(req_id.clone(), guard);
                }
                if let Some(store) = history_in.as_deref() {
                    let _ = store.append_event(
                        &hist_id_in,
                        AcpHistoryEventKind::Question,
                        &params.prompt,
                        Some(json!({
                            "requestId": req_id,
                            "source": "request",
                        })),
                    );
                }
                sink_in.emit_question(build_question_event(
                    &sid_in,
                    &agent_sid_in,
                    req_id,
                    "request",
                    true,
                    &params,
                ));
                let client_reply = Arc::clone(&client_in);
                let rpc_id = inbound.id;
                tokio::spawn(async move {
                    let response = rx.await.unwrap_or_else(|_| QuestionResponse::cancelled());
                    let _ = client_reply.respond_question(rpc_id, &response).await;
                });
                continue;
            }

            if inbound.method != "session/request_permission" {
                continue;
            }
            let params: RequestPermissionParams = match serde_json::from_value(inbound.params) {
                Ok(p) => p,
                Err(_) => {
                    let _ = client_in
                        .respond_permission(inbound.id, &RequestPermissionResponse::cancelled())
                        .await;
                    continue;
                }
            };
            if params.session_id != agent_sid_in {
                let _ = client_in
                    .respond_permission(inbound.id, &RequestPermissionResponse::cancelled())
                    .await;
                continue;
            }
            let perm_ctx = PermissionEvaluationContext {
                workspace_root: ws_perm.clone(),
                zone_r_roots: zone_r_perm.clone(),
                estimated_bytes: None,
            };
            match evaluate_permission(mode_perm, &params, &perm_ctx) {
                PermissionDecision::AutoAllow { response } => {
                    let _ = client_in.respond_permission(inbound.id, &response).await;
                }
                PermissionDecision::RequireConfirmCard { card } => {
                    let req_id = format!(
                        "acp-perm-{}-{}",
                        sid_in,
                        PERM_SEQ.fetch_add(1, Ordering::Relaxed)
                    );
                    let (guard, rx) = PendingPermissionGuard::new();
                    let risk_level = if !card.downgrade_reasons.is_empty()
                        || matches!(card.kind.as_str(), "execute" | "delete")
                    {
                        "high".to_string()
                    } else {
                        "medium".to_string()
                    };
                    let summary = if !card.downgrade_reasons.is_empty() {
                        card.downgrade_reasons.join("; ")
                    } else if !card.locations.is_empty() {
                        format!("{} ({})", card.kind, card.locations.join(", "))
                    } else {
                        card.kind.clone()
                    };
                    let tool_name = params.tool_call.title.clone();
                    let parameters_preview = params.tool_call.raw_input.clone();
                    let options_dto: Vec<AcpPermissionOptionDto> = params
                        .options
                        .iter()
                        .map(|o| AcpPermissionOptionDto {
                            option_id: o.option_id.clone(),
                            name: o.name.clone(),
                            kind: o.kind.as_wire_str().to_string(),
                        })
                        .collect();

                    {
                        let mut map = pending_perm
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if closed_in.load(Ordering::Acquire) {
                            guard.resolve(RequestPermissionResponse::cancelled());
                            continue;
                        }
                        map.insert(
                            req_id.clone(),
                            PendingPermissionEntry::Acp {
                                guard,
                                params: Box::new(params),
                            },
                        );
                    }

                    sink_in.emit_permission_request(AcpPermissionRequestEvent {
                        session_id: sid_in.clone(),
                        request_id: req_id,
                        source: "acp".to_string(),
                        title: card.title,
                        risk_level,
                        summary,
                        tool_name,
                        parameters_preview,
                        options: options_dto,
                        input_sha256: Some(card.input_sha256),
                        estimated_bytes: None,
                    });

                    let client_reply = Arc::clone(&client_in);
                    let rpc_id = inbound.id;
                    tokio::spawn(async move {
                        let response = rx
                            .await
                            .unwrap_or_else(|_| RequestPermissionResponse::cancelled());
                        let _ = client_reply.respond_permission(rpc_id, &response).await;
                    });
                }
            }
        }
        // Drain any orphaned waiters when the child inbound channel closes.
        let drained_perms: Vec<PendingPermissionEntry> = pending_perm
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
            .map(|(_, v)| v)
            .collect();
        let drained_q: Vec<PendingQuestionGuard> = pending_q
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
            .map(|(_, v)| v)
            .collect();
        for entry in drained_perms {
            match entry {
                PendingPermissionEntry::Acp { guard, .. } => {
                    guard.resolve(RequestPermissionResponse::cancelled());
                }
                PendingPermissionEntry::Mcp { tx } => {
                    let _ = tx.send(McpConfirmOutcome::Rejected {
                        reason: "ACP agent disconnected".to_string(),
                    });
                }
            }
        }
        for q in drained_q {
            q.resolve(QuestionResponse::cancelled());
        }
    });

    (update_task, inbound_task)
}

fn validate_single_question_answer(
    options: &[QuestionOption],
    multi_select: bool,
    allow_free_text: bool,
    selected_option_ids: &[String],
    free_text: Option<&str>,
) -> Result<(), String> {
    if !multi_select && selected_option_ids.len() > 1 {
        return Err("multiple option selections are not allowed for this question".to_owned());
    }
    let valid_ids: std::collections::HashSet<&str> =
        options.iter().map(|o| o.id.as_str()).collect();
    for sel in selected_option_ids {
        if !valid_ids.contains(sel.as_str()) {
            return Err(format!("unknown question option id '{sel}'"));
        }
    }
    if let Some(text) = free_text {
        if text.len() > MAX_QUESTION_FREE_TEXT_BYTES {
            return Err("question free_text exceeds maximum allowed length".to_owned());
        }
        if !text.trim().is_empty() && !allow_free_text {
            return Err("free-text answer is not allowed for this question".to_owned());
        }
    }
    Ok(())
}

fn validate_question_response(
    params: &QuestionRequestParams,
    req: &AcpRespondQuestionRequest,
) -> Result<(), String> {
    if req.cancelled {
        return Ok(());
    }
    if params.questions.is_empty() {
        validate_single_question_answer(
            &params.options,
            params.multi_select,
            params.allow_free_text,
            &req.selected_option_ids,
            req.free_text.as_deref(),
        )?;
        if !req.answers.is_empty() {
            return Err("answers list is only valid for multi-question prompts".to_owned());
        }
        return Ok(());
    }
    for ans in &req.answers {
        let Some(item) = params.questions.iter().find(|q| q.id == ans.question_id) else {
            return Err(format!("unknown question id '{}'", ans.question_id));
        };
        validate_single_question_answer(
            &item.options,
            item.multi_select,
            item.allow_free_text,
            &ans.selected_option_ids,
            ans.free_text.as_deref(),
        )?;
    }
    Ok(())
}

fn select_permission_response(
    params: &RequestPermissionParams,
    decision: AcpPermissionDecisionKind,
    requested_option_id: Option<&str>,
) -> Result<RequestPermissionResponse, String> {
    let is_allow_kind = |kind: PermissionOptionKind| {
        matches!(
            kind,
            PermissionOptionKind::AllowOnce | PermissionOptionKind::AllowAlways
        )
    };
    let is_reject_kind = |kind: PermissionOptionKind| {
        matches!(
            kind,
            PermissionOptionKind::RejectOnce | PermissionOptionKind::RejectAlways
        )
    };

    match decision {
        AcpPermissionDecisionKind::Allow => {
            let chosen = if let Some(opt_id) = requested_option_id {
                validate_selected_option(params, opt_id)
                    .map_err(|e| format!("invalid permission option_id: {e}"))?;
                let opt = params
                    .options
                    .iter()
                    .find(|o| o.option_id == opt_id)
                    .ok_or_else(|| format!("permission option '{opt_id}' not found"))?;
                if !is_allow_kind(opt.kind) {
                    return Err(format!(
                        "permission option '{opt_id}' has kind '{}' which contradicts allow decision",
                        opt.kind.as_wire_str()
                    ));
                }
                opt.option_id.clone()
            } else {
                params
                    .options
                    .iter()
                    .find(|o| o.kind == PermissionOptionKind::AllowOnce)
                    .or_else(|| {
                        params
                            .options
                            .iter()
                            .find(|o| o.kind == PermissionOptionKind::AllowAlways)
                    })
                    .map(|o| o.option_id.clone())
                    .ok_or_else(|| "no allow option available to approve".to_string())?
            };
            Ok(RequestPermissionResponse::selected(chosen))
        }
        AcpPermissionDecisionKind::Reject => {
            if let Some(opt_id) = requested_option_id {
                validate_selected_option(params, opt_id)
                    .map_err(|e| format!("invalid permission option_id: {e}"))?;
                let opt = params
                    .options
                    .iter()
                    .find(|o| o.option_id == opt_id)
                    .ok_or_else(|| format!("permission option '{opt_id}' not found"))?;
                if !is_reject_kind(opt.kind) {
                    return Err(format!(
                        "permission option '{opt_id}' has kind '{}' which contradicts reject decision",
                        opt.kind.as_wire_str()
                    ));
                }
                Ok(RequestPermissionResponse::selected(opt.option_id.clone()))
            } else {
                Ok(RequestPermissionResponse::cancelled())
            }
        }
        AcpPermissionDecisionKind::Cancel => Ok(RequestPermissionResponse::cancelled()),
    }
}

fn generate_session_bearer_token() -> Result<String, String> {
    let rng = SystemRandom::new();
    let mut bytes = [0u8; 32];
    rng.fill(&mut bytes)
        .map_err(|_| "failed to generate 256-bit CSPRNG MCP bearer token".to_string())?;
    let mut hex = String::with_capacity(64);
    for b in bytes {
        hex.push_str(&format!("{b:02x}"));
    }
    Ok(hex)
}

/// Strips Windows `\\?\` and case-insensitive `\\?\UNC\` verbatim prefixes before
/// handing paths to external ACP agents.
pub fn strip_windows_verbatim_prefix(path: &Path) -> PathBuf {
    insar_acp::strip_verbatim_prefix(path)
}

fn display_clean_path(path: &Path) -> String {
    strip_windows_verbatim_prefix(path).display().to_string()
}

fn current_search_dirs() -> Vec<PathBuf> {
    let current_path = std::env::var_os("PATH");
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    build_deterministic_search_dirs(current_path.as_deref(), home.as_deref())
}

fn discover_adapter_dtos_in(search_dirs: &[PathBuf]) -> Vec<AcpDiscoveredAdapterDto> {
    let specs = builtin_adapters();
    discover_builtin_adapters(search_dirs)
        .into_iter()
        .map(|d| {
            let spec = specs.iter().find(|s| s.id == d.adapter_id);
            let display_name = spec
                .map(|s| s.display_name.to_string())
                .unwrap_or_else(|| format!("{:?}", d.adapter_id));
            let npm_package = spec.and_then(|s| s.npm_package.map(str::to_owned));
            let installable = npm_package.is_some();
            AcpDiscoveredAdapterDto {
                adapter_id: d.adapter_id,
                display_name,
                status: d.status,
                executable: d.executable.map(|p| display_clean_path(&p)),
                args: d.args,
                shim_path: d.shim_path.map(|p| display_clean_path(&p)),
                detail: d.detail,
                npm_package,
                installable,
            }
        })
        .collect()
}

pub fn discover_adapters_with_runtime_in(search_dirs: &[PathBuf]) -> AcpDiscoverAdaptersResponse {
    let adapters = discover_adapter_dtos_in(search_dirs);
    let npm_available = find_npm_binary(search_dirs).is_some();
    let node_available = find_node_binary(search_dirs).is_some();
    AcpDiscoverAdaptersResponse {
        adapters,
        npm_available,
        node_available,
    }
}

/// Validates and resolves any user-supplied custom executable/args override,
/// resolving Windows `.cmd`/`.bat` npm shims BEFORE validating the target binary.
fn validate_and_resolve_custom_launch(
    exe_raw: &str,
    custom_args: &[String],
    default_args: &[&str],
    search_dirs: &[PathBuf],
) -> Result<(PathBuf, Vec<String>), String> {
    let clean = strip_windows_verbatim_prefix(Path::new(exe_raw));
    let args: Vec<String> = if custom_args.is_empty() && !default_args.is_empty() {
        default_args.iter().map(|s| (*s).to_string()).collect()
    } else {
        custom_args.to_vec()
    };

    if is_windows_cmd_shim(&clean) {
        let (prog, shim_args) = resolve_windows_cmd_launch(&clean, &args, search_dirs)
            .map_err(|e| format!("failed to resolve Windows .cmd shim: {e}"))?;
        let prog_clean = strip_windows_verbatim_prefix(&prog);
        let (canon, _) = validate_custom_executable(&prog_clean, &shim_args)
            .map_err(|e| format!("invalid custom ACP executable: {e}"))?;
        return Ok((strip_windows_verbatim_prefix(&canon), shim_args));
    }

    let (canon, _) = validate_custom_executable(&clean, &args)
        .map_err(|e| format!("invalid custom ACP executable: {e}"))?;
    Ok((strip_windows_verbatim_prefix(&canon), args))
}

fn resolve_adapter_launch(
    req: &AcpSessionStartRequest,
    search_dirs: &[PathBuf],
    cached_probe_launch: Option<&(PathBuf, Vec<String>)>,
) -> Result<(PathBuf, Vec<String>), String> {
    if req.adapter_id == AcpAdapterId::Custom {
        let exe_raw = req
            .custom_executable
            .as_deref()
            .ok_or_else(|| "custom_executable is required for custom ACP adapter".to_string())?;
        return validate_and_resolve_custom_launch(exe_raw, &req.custom_args, &[], search_dirs);
    }

    let specs = builtin_adapters();
    let spec = specs
        .iter()
        .find(|s| s.id == req.adapter_id)
        .ok_or_else(|| format!("unknown ACP adapter '{:?}'", req.adapter_id))?;

    if let Some(override_exe) = req.custom_executable.as_deref() {
        return validate_and_resolve_custom_launch(
            override_exe,
            &req.custom_args,
            spec.default_args,
            search_dirs,
        );
    }

    if let Some((probed_prog, probed_args)) = cached_probe_launch {
        let clean = strip_windows_verbatim_prefix(probed_prog);
        if req.custom_args.is_empty() {
            return Ok((clean, probed_args.clone()));
        }
        let (canon, _) = validate_custom_executable(&clean, &req.custom_args)
            .map_err(|e| format!("invalid custom ACP args: {e}"))?;
        return Ok((
            strip_windows_verbatim_prefix(&canon),
            req.custom_args.clone(),
        ));
    }

    let discovered = discover_builtin_adapters(search_dirs)
        .into_iter()
        .find(|d| d.adapter_id == req.adapter_id)
        .ok_or_else(|| format!("ACP adapter '{:?}' not discovered", req.adapter_id))?;
    let exe = discovered.executable.ok_or_else(|| {
        discovered
            .detail
            .unwrap_or_else(|| format!("ACP adapter '{:?}' is not installed", req.adapter_id))
    })?;
    let clean_exe = strip_windows_verbatim_prefix(&exe);
    if !req.custom_args.is_empty() {
        let (canon, _) = validate_custom_executable(&clean_exe, &req.custom_args)
            .map_err(|e| format!("invalid custom ACP args: {e}"))?;
        return Ok((
            strip_windows_verbatim_prefix(&canon),
            req.custom_args.clone(),
        ));
    }
    Ok((clean_exe, discovered.args))
}

fn is_windows_cmd_shim(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

fn match_registered_workspace_id_for_root<'a>(
    workspaces: &'a [insar_agent::WorkspaceRecord],
    target_canon: &Path,
) -> Option<&'a str> {
    let clean_target = strip_windows_verbatim_prefix(target_canon);
    workspaces
        .iter()
        .find(|ws| {
            let candidate = ws
                .root_dir
                .as_deref()
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    let sr = Path::new(&ws.scratch_root);
                    sr.parent().unwrap_or(sr).to_path_buf()
                });
            let cand_canon = strip_windows_verbatim_prefix(
                &std::fs::canonicalize(&candidate).unwrap_or(candidate),
            );
            cand_canon == clean_target
        })
        .map(|ws| ws.workspace_id.as_str())
}

fn resolve_workspace_zone_r_roots(app: &tauri::AppHandle, workspace_root: &Path) -> Vec<PathBuf> {
    let target_canon = strip_windows_verbatim_prefix(
        &std::fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf()),
    );
    let Some(host) = app.try_state::<AgentHostState>() else {
        return Vec::new();
    };
    host.application()
        .with_store(|s| {
            let workspaces = s.list_workspaces(false).map_err(|e| e.to_string())?;
            let Some(matched_id) =
                match_registered_workspace_id_for_root(&workspaces, &target_canon)
            else {
                return Ok::<Vec<PathBuf>, String>(Vec::new());
            };
            let mounts = s
                .list_workspace_mounts(matched_id)
                .map_err(|e| e.to_string())?;
            let mut ro_roots = Vec::new();
            for m in mounts
                .into_iter()
                .filter(|m| m.access_mode.as_str() == "read_only_mount")
            {
                if let Ok(DataURI::File { path }) = DataURI::parse(&m.uri) {
                    ro_roots.push(path);
                }
            }
            Ok(ro_roots)
        })
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EostageCliResolution {
    pub path: String,
    pub found: bool,
    pub source: String,
}

fn eostage_cli_bin_name() -> &'static str {
    if cfg!(windows) {
        "eostage-cli.exe"
    } else {
        "eostage-cli"
    }
}

fn validate_appimage_env_path(appimage_env: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let raw = appimage_env?.to_str()?;
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return None;
    }
    let path = PathBuf::from(raw);
    if !path.is_absolute() || !path.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let meta = std::fs::metadata(&path).ok()?;
        if meta.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    Some(strip_windows_verbatim_prefix(&path))
}

fn is_current_exe_in_appimage_mount(
    current_exe: Option<&Path>,
    appdir_env: Option<&std::ffi::OsStr>,
) -> bool {
    let Some(exe) = current_exe else {
        return false;
    };
    let clean_exe = strip_windows_verbatim_prefix(exe);
    if let Some(appdir_raw) = appdir_env.and_then(|v| v.to_str()) {
        if !appdir_raw.is_empty() && !appdir_raw.chars().any(char::is_control) {
            let appdir_path = strip_windows_verbatim_prefix(Path::new(appdir_raw));
            if appdir_path.is_absolute() && clean_exe.starts_with(&appdir_path) {
                return true;
            }
        }
    }
    clean_exe.components().any(|comp| match comp {
        std::path::Component::Normal(seg) => seg.to_str().is_some_and(|s| s.starts_with(".mount_")),
        _ => false,
    })
}

pub fn resolve_eostage_cli_status_with_appimage(
    current_exe: Option<&Path>,
    search_dirs: &[PathBuf],
    appimage_env: Option<&std::ffi::OsStr>,
    appdir_env: Option<&std::ffi::OsStr>,
) -> EostageCliResolution {
    let bin_name = eostage_cli_bin_name();
    if let Some(exe) = current_exe {
        let clean_exe = strip_windows_verbatim_prefix(exe);
        if let Some(dir) = clean_exe.parent() {
            let sibling = strip_windows_verbatim_prefix(&dir.join(bin_name));
            if sibling.is_file() {
                return EostageCliResolution {
                    path: sibling.display().to_string(),
                    found: true,
                    source: "current_exe_sibling".to_owned(),
                };
            }
        }
    }
    if let Some(found_bin) = find_binary_in_dirs("eostage-cli", search_dirs) {
        return EostageCliResolution {
            path: display_clean_path(&found_bin),
            found: true,
            source: "search_dirs".to_owned(),
        };
    }
    if is_current_exe_in_appimage_mount(current_exe, appdir_env) {
        if let Some(appimage_path) = validate_appimage_env_path(appimage_env) {
            return EostageCliResolution {
                path: appimage_path.display().to_string(),
                found: true,
                source: "linux_appimage".to_owned(),
            };
        }
    }
    if let Some(exe) = current_exe {
        let clean_exe = strip_windows_verbatim_prefix(exe);
        if clean_exe.is_file() {
            return EostageCliResolution {
                path: clean_exe.display().to_string(),
                found: true,
                source: "bundled_current_exe".to_owned(),
            };
        }
    }
    EostageCliResolution {
        path: bin_name.to_owned(),
        found: false,
        source: "fallback_name".to_owned(),
    }
}

pub fn resolve_eostage_cli_status_with(
    current_exe: Option<&Path>,
    search_dirs: &[PathBuf],
) -> EostageCliResolution {
    #[cfg(target_os = "linux")]
    let (appimage_env, appdir_env) = (std::env::var_os("APPIMAGE"), std::env::var_os("APPDIR"));
    #[cfg(not(target_os = "linux"))]
    let (appimage_env, appdir_env): (Option<std::ffi::OsString>, Option<std::ffi::OsString>) =
        (None, None);
    resolve_eostage_cli_status_with_appimage(
        current_exe,
        search_dirs,
        appimage_env.as_deref(),
        appdir_env.as_deref(),
    )
}

pub fn resolve_eostage_cli_status() -> EostageCliResolution {
    let current_exe = std::env::current_exe().ok();
    let search_dirs = current_search_dirs();
    resolve_eostage_cli_status_with(current_exe.as_deref(), &search_dirs)
}

fn resolve_eostage_cli_command() -> String {
    resolve_eostage_cli_status().path
}

fn escape_toml_basic_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) <= 0x1F || (c as u32) == 0x7F => {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

fn is_windows_style_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    value.contains('\\')
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/'))
}

fn quote_cli_arg(value: &str) -> String {
    if cfg!(windows) || is_windows_style_path(value) {
        if !value.is_empty()
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
        {
            value.to_owned()
        } else {
            format!("\"{}\"", value.replace('"', "\\\""))
        }
    } else if !value.is_empty()
        && value.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b':' | b'=')
        })
    {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

/// Builds zero-config, ready-to-copy stdio MCP client snippets for Claude Desktop,
/// Cursor, Codex CLI, Claude Code CLI, and Gemini CLI invoking `"<resolved_exe>" mcp-bridge`.
///
/// The bundled `mcp-bridge` automatically discovers the live host loopback port and
/// `0600`-protected bearer token from `<app_data_dir>/v3/mcp_host_endpoint.json`, so
/// third-party configs never need hardcoded ports or secret tokens and survive restarts.
pub fn build_external_mcp_configs(
    cli: &EostageCliResolution,
    live_host_port: Option<u16>,
) -> AcpExternalMcpConfigResponse {
    let active_port = live_host_port.filter(|&p| p > 0);
    let host_bridge_running = active_port.is_some();
    let port = active_port.unwrap_or(0);
    let token_env = insar_agent::headless_cli::DEFAULT_MCP_BRIDGE_TOKEN_ENV;
    let args = vec!["mcp-bridge".to_owned()];

    let std_json_obj = json!({
        "mcpServers": {
            MCP_SERVER_NAME: {
                "command": cli.path,
                "args": args
            }
        }
    });
    let std_json = serde_json::to_string_pretty(&std_json_obj).unwrap_or_else(|_| "{}".to_owned());

    let escaped_cmd = escape_toml_basic_string(&cli.path);
    let codex_cli_toml = format!(
        "[mcp_servers.{MCP_SERVER_NAME}]\n\
         command = \"{escaped_cmd}\"\n\
         args = [\"mcp-bridge\"]\n"
    );

    let quoted_cmd = quote_cli_arg(&cli.path);
    let codex_cli_command = format!("codex mcp add {MCP_SERVER_NAME} -- {quoted_cmd} mcp-bridge");
    let claude_code_command =
        format!("claude mcp add {MCP_SERVER_NAME} -- {quoted_cmd} mcp-bridge");

    let mut notes = vec![
        "Zero-config: EOStage Desktop manages a loopback MCP bridge and writes a user-only (0600) endpoint descriptor; snippets survive restarts with no hardcoded port or token.".to_owned(),
    ];
    if !host_bridge_running {
        notes.push(
            "EOStage Desktop must be running when external MCP clients connect to eostage-rs."
                .to_owned(),
        );
    }
    if !cli.found {
        notes.push(format!(
            "{} was not found beside the current executable or in PATH. Reinstall EOStage or add eostage-cli to PATH before running external MCP clients.",
            eostage_cli_bin_name()
        ));
    }

    AcpExternalMcpConfigResponse {
        server_name: MCP_SERVER_NAME.to_owned(),
        cli_path: cli.path.clone(),
        cli_found: cli.found,
        cli_source: cli.source.clone(),
        port,
        uses_placeholder_port: false,
        host_bridge_running,
        token_env_name: token_env.to_owned(),
        claude_desktop_json: std_json.clone(),
        cursor_json: std_json.clone(),
        codex_cli_toml,
        codex_cli_command,
        claude_code_command,
        gemini_cli_json: std_json,
        notes,
    }
}

/// Builds the `McpServerConfig` injected into `session/new` for EOStage's built-in MCP bridge.
pub fn build_builtin_mcp_config(
    agent_supports_http_mcp: bool,
    port: u16,
    bearer_token: &str,
) -> (McpServerConfig, String) {
    if agent_supports_http_mcp {
        (
            McpServerConfig::Http {
                name: MCP_SERVER_NAME.to_string(),
                url: format!("http://{LOOPBACK_IPV4}:{port}/mcp"),
                headers: vec![NameValue {
                    name: "Authorization".to_string(),
                    value: format!("Bearer {bearer_token}"),
                }],
            },
            "http".to_string(),
        )
    } else {
        (
            McpServerConfig::Stdio {
                name: MCP_SERVER_NAME.to_string(),
                command: resolve_eostage_cli_command(),
                args: vec![
                    "mcp-bridge".to_string(),
                    "--port".to_string(),
                    port.to_string(),
                ],
                env: vec![NameValue {
                    name: insar_agent::headless_cli::DEFAULT_MCP_BRIDGE_TOKEN_ENV.to_string(),
                    value: bearer_token.to_string(),
                }],
            },
            "stdio".to_string(),
        )
    }
}

fn acp_shell_err(code: &'static str, detail: impl Into<String>) -> ShellError {
    ShellError::application_service_with_context(
        code,
        json!({ "detail": detail.into() }).to_string(),
    )
}

fn acp_install_error_to_shell_error(err: AcpInstallError) -> ShellError {
    match err {
        AcpInstallError::NodeRuntimeMissing(detail) => {
            let mut shell_err =
                ShellError::new("ACP_NODE_RUNTIME_MISSING", "acp.node_runtime_missing");
            shell_err.context = Some(json!({ "detail": detail }).to_string());
            shell_err
        }
        AcpInstallError::Failed(detail) => acp_shell_err("ACP_INSTALL_FAILED", detail),
    }
}

// ---------------------------------------------------------------------------
// Tauri Commands (registered in src-tauri/src/lib.rs)
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn acp_discover_adapters(
    window: tauri::WebviewWindow,
    manager: tauri::State<'_, AcpSessionManager>,
) -> Result<AcpDiscoverAdaptersResponse, ShellError> {
    validate_application_window(&window)?;
    Ok(manager.discover_adapters_with_runtime())
}

#[tauri::command]
pub async fn acp_probe_adapter(
    window: tauri::WebviewWindow,
    manager: tauri::State<'_, AcpSessionManager>,
    request: AcpProbeAdapterRequest,
) -> Result<AcpProbeAdapterResponse, ShellError> {
    validate_application_window(&window)?;
    manager
        .probe_adapter(request)
        .await
        .map_err(|e| acp_shell_err("ACP_PROBE_FAILED", e))
}

#[tauri::command]
pub async fn acp_install_adapter(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    manager: tauri::State<'_, AcpSessionManager>,
    request: AcpInstallAdapterRequest,
) -> Result<AcpInstallAdapterResponse, ShellError> {
    validate_application_window(&window)?;
    let sink: Arc<dyn AcpEventSink> = Arc::new(TauriAcpEventSink { app });
    manager
        .install_adapter(request, sink)
        .await
        .map_err(acp_install_error_to_shell_error)
}

#[tauri::command]
pub async fn acp_session_start(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    manager: tauri::State<'_, AcpSessionManager>,
    request: AcpSessionStartRequest,
) -> Result<AcpSessionStartResponse, ShellError> {
    validate_application_window(&window)?;
    let _ = manager.ensure_history_store_from_app(&app);
    let sink: Arc<dyn AcpEventSink> = Arc::new(TauriAcpEventSink { app: app.clone() });
    let zone_r_roots = resolve_workspace_zone_r_roots(
        &app,
        &strip_windows_verbatim_prefix(Path::new(&request.workspace_root)),
    );
    let app_for_backend = app.clone();
    manager
        .start_session_with_backend_and_zone_r(
            request,
            zone_r_roots,
            sink,
            move |ws_root, confirm_handler| {
                Arc::new(TauriMcpHostBackend::new(
                    app_for_backend,
                    ws_root,
                    confirm_handler,
                ))
            },
        )
        .await
        .map_err(|e| acp_shell_err("ACP_SESSION_START_FAILED", e))
}

#[tauri::command]
pub async fn acp_session_prompt(
    window: tauri::WebviewWindow,
    manager: tauri::State<'_, AcpSessionManager>,
    request: AcpSessionPromptRequest,
) -> Result<AcpSessionPromptResponse, ShellError> {
    validate_application_window(&window)?;
    manager
        .prompt(request)
        .await
        .map_err(|e| acp_shell_err("ACP_SESSION_PROMPT_FAILED", e))
}

#[tauri::command]
pub async fn acp_session_cancel(
    window: tauri::WebviewWindow,
    manager: tauri::State<'_, AcpSessionManager>,
    request: AcpSessionCancelRequest,
) -> Result<(), ShellError> {
    validate_application_window(&window)?;
    manager
        .cancel(request)
        .await
        .map_err(|e| acp_shell_err("ACP_SESSION_CANCEL_FAILED", e))
}

#[tauri::command]
pub async fn acp_session_set_model(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    manager: tauri::State<'_, AcpSessionManager>,
    request: AcpSessionSetModelRequest,
) -> Result<AcpSessionSetModelResponse, ShellError> {
    validate_application_window(&window)?;
    let sink: Arc<dyn AcpEventSink> = Arc::new(TauriAcpEventSink { app });
    manager
        .set_session_model(request, Some(sink))
        .await
        .map_err(|e| acp_shell_err("ACP_SESSION_SET_MODEL_FAILED", e))
}

#[tauri::command]
pub async fn acp_respond_permission(
    window: tauri::WebviewWindow,
    manager: tauri::State<'_, AcpSessionManager>,
    request: AcpRespondPermissionRequest,
) -> Result<(), ShellError> {
    validate_application_window(&window)?;
    manager
        .respond_permission(request)
        .await
        .map_err(|e| acp_shell_err("ACP_PERMISSION_RESPOND_FAILED", e))
}

#[tauri::command]
pub async fn acp_respond_question(
    window: tauri::WebviewWindow,
    manager: tauri::State<'_, AcpSessionManager>,
    request: AcpRespondQuestionRequest,
) -> Result<(), ShellError> {
    validate_application_window(&window)?;
    manager
        .respond_question(request)
        .await
        .map_err(|e| acp_shell_err("ACP_QUESTION_RESPOND_FAILED", e))
}

#[tauri::command]
pub async fn acp_session_close(
    window: tauri::WebviewWindow,
    manager: tauri::State<'_, AcpSessionManager>,
    request: AcpSessionCloseRequest,
) -> Result<(), ShellError> {
    validate_application_window(&window)?;
    manager
        .close_session(request)
        .await
        .map_err(|e| acp_shell_err("ACP_SESSION_CLOSE_FAILED", e))
}

#[tauri::command]
pub async fn acp_history_list(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    manager: tauri::State<'_, AcpSessionManager>,
    workspace_id: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<AcpHistorySessionMetadata>, ShellError> {
    validate_application_window(&window)?;
    let store = manager
        .ensure_history_store_from_app(&app)
        .ok_or_else(|| acp_shell_err("ACP_HISTORY_FAILED", "app_data_dir unavailable"))?;
    store
        .list(workspace_id.as_deref(), limit)
        .map_err(|e| acp_shell_err("ACP_HISTORY_FAILED", e))
}

#[tauri::command]
pub async fn acp_history_load(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    manager: tauri::State<'_, AcpSessionManager>,
    session_id: String,
) -> Result<AcpHistorySessionRecord, ShellError> {
    validate_application_window(&window)?;
    let store = manager
        .ensure_history_store_from_app(&app)
        .ok_or_else(|| acp_shell_err("ACP_HISTORY_FAILED", "app_data_dir unavailable"))?;
    store
        .load(&session_id)
        .map_err(|e| acp_shell_err("ACP_HISTORY_FAILED", e))
}

#[tauri::command]
pub async fn acp_history_delete(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    manager: tauri::State<'_, AcpSessionManager>,
    session_id: String,
) -> Result<(), ShellError> {
    validate_application_window(&window)?;
    let store = manager
        .ensure_history_store_from_app(&app)
        .ok_or_else(|| acp_shell_err("ACP_HISTORY_FAILED", "app_data_dir unavailable"))?;
    store
        .delete(&session_id)
        .map_err(|e| acp_shell_err("ACP_HISTORY_FAILED", e))
}

#[tauri::command]
pub async fn acp_session_resume(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    manager: tauri::State<'_, AcpSessionManager>,
    request: AcpSessionResumeRequest,
) -> Result<AcpSessionResumeResponse, ShellError> {
    validate_application_window(&window)?;
    let store = manager
        .ensure_history_store_from_app(&app)
        .ok_or_else(|| acp_shell_err("ACP_SESSION_RESUME_FAILED", "app_data_dir unavailable"))?;
    let ws_root_hint = store
        .load(&request.history_session_id)
        .ok()
        .and_then(|r| r.metadata.workspace_root);
    let zone_r_roots = ws_root_hint
        .as_deref()
        .map(|p| resolve_workspace_zone_r_roots(&app, &strip_windows_verbatim_prefix(Path::new(p))))
        .unwrap_or_default();
    let sink: Arc<dyn AcpEventSink> = Arc::new(TauriAcpEventSink { app: app.clone() });
    let app_for_backend = app.clone();
    manager
        .resume_session_with_backend(request, zone_r_roots, sink, move |ws_root, confirm| {
            Arc::new(TauriMcpHostBackend::new(app_for_backend, ws_root, confirm))
        })
        .await
        .map_err(|e| acp_shell_err("ACP_SESSION_RESUME_FAILED", e))
}

#[tauri::command]
pub async fn acp_external_mcp_config(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    manager: tauri::State<'_, AcpSessionManager>,
    #[allow(unused_variables)] port: Option<u16>,
) -> Result<AcpExternalMcpConfigResponse, ShellError> {
    validate_application_window(&window)?;
    let mut live_port = manager.external_mcp_host_port();
    if live_port.is_none() {
        if let Some(svc_state) = app.try_state::<crate::application::ApplicationServiceState>() {
            let startup_data_dir = crate::application::resolve_app_data_dir(&svc_state);
            if let Ok(started_port) =
                manager.start_external_mcp_host(app.clone(), &startup_data_dir)
            {
                live_port = Some(started_port);
            }
        }
    }
    let cli = resolve_eostage_cli_status();
    Ok(build_external_mcp_configs(&cli, live_port))
}

#[cfg(test)]
mod tests {
    use super::*;
    use insar_acp::protocol::PermissionOptionKind;
    use serde_json::Map;

    struct RecordingSink {
        updates: StdMutex<Vec<AcpSessionUpdateEvent>>,
        permissions: StdMutex<Vec<AcpPermissionRequestEvent>>,
        questions: StdMutex<Vec<AcpQuestionEvent>>,
        models: StdMutex<Vec<AcpModelsChangedEvent>>,
    }

    impl RecordingSink {
        fn new() -> Self {
            Self {
                updates: StdMutex::new(Vec::new()),
                permissions: StdMutex::new(Vec::new()),
                questions: StdMutex::new(Vec::new()),
                models: StdMutex::new(Vec::new()),
            }
        }
    }

    impl AcpEventSink for RecordingSink {
        fn emit_session_update(&self, event: AcpSessionUpdateEvent) {
            self.updates.lock().unwrap().push(event);
        }
        fn emit_permission_request(&self, event: AcpPermissionRequestEvent) {
            self.permissions.lock().unwrap().push(event);
        }
        fn emit_models_changed(&self, event: AcpModelsChangedEvent) {
            self.models.lock().unwrap().push(event);
        }
        fn emit_question(&self, event: AcpQuestionEvent) {
            self.questions.lock().unwrap().push(event);
        }
    }

    struct E2eMockBackend {
        workspace_root: PathBuf,
        confirm: Arc<dyn Fn(McpConfirmRequest) -> McpConfirmOutcome + Send + Sync>,
    }

    impl McpHostBackend for E2eMockBackend {
        fn workspace_root(&self) -> PathBuf {
            self.workspace_root.clone()
        }
        fn get_workspace_state(&self) -> Result<Value, String> {
            Ok(json!({ "status": "ready", "aoi": "TestSite" }))
        }
        fn set_working_aoi(
            &self,
            _session_id: &str,
            _args: &Map<String, Value>,
        ) -> Result<Value, String> {
            Ok(json!({ "updated": true }))
        }
        fn list_satellite_sources(&self) -> Result<Value, String> {
            Ok(json!({ "sources": ["sentinel1_slc"] }))
        }
        fn search_satellite_scenes(
            &self,
            _session_id: &str,
            _args: &Map<String, Value>,
        ) -> Result<Value, String> {
            Ok(json!({ "batch_id": "b-1", "total_items": 1 }))
        }
        fn load_map_layer(
            &self,
            _session_id: &str,
            _args: &Map<String, Value>,
        ) -> Result<Value, String> {
            Ok(json!({ "loaded": true }))
        }
        fn code_runner_write(
            &self,
            _session_id: &str,
            args: &Map<String, Value>,
        ) -> Result<Value, String> {
            Ok(json!({ "script_id": args.get("script_id"), "version": 1 }))
        }
        fn code_runner_run(
            &self,
            _session_id: &str,
            args: &Map<String, Value>,
        ) -> Result<Value, String> {
            Ok(json!({ "script_id": args.get("script_id"), "exit_code": 0 }))
        }
        fn insar_preset_plan(&self, args: &Map<String, Value>) -> Result<Value, String> {
            crate::acp_mcp_bridge::execute_insar_preset_plan(args)
        }
        fn insar_qc_diagnose(&self, args: &Map<String, Value>) -> Result<Value, String> {
            crate::acp_mcp_bridge::execute_insar_qc_diagnose(&self.workspace_root, args)
        }
        fn create_download_task(&self, _args: &Map<String, Value>) -> Result<Value, String> {
            Ok(json!({ "task_id": "dl-1" }))
        }
        fn request_confirmation(&self, req: McpConfirmRequest) -> McpConfirmOutcome {
            (self.confirm)(req)
        }
    }

    #[test]
    fn strip_windows_verbatim_prefix_handles_standard_and_unc_paths() {
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(r"\\?\C:\Users\demo\ws")),
            PathBuf::from(r"C:\Users\demo\ws")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(r"\\?\UNC\server\share\ws")),
            PathBuf::from(r"\\server\share\ws")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(r"\\?\unc\server\share\ws")),
            PathBuf::from(r"\\server\share\ws")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new("/tmp/workspace")),
            PathBuf::from("/tmp/workspace")
        );
    }

    #[test]
    fn permission_option_kind_serializes_snake_case_wire_values() {
        assert_eq!(PermissionOptionKind::AllowOnce.as_wire_str(), "allow_once");
        assert_eq!(
            PermissionOptionKind::AllowAlways.as_wire_str(),
            "allow_always"
        );
        assert_eq!(
            PermissionOptionKind::RejectOnce.as_wire_str(),
            "reject_once"
        );
        assert_eq!(
            PermissionOptionKind::RejectAlways.as_wire_str(),
            "reject_always"
        );
    }

    #[test]
    fn builtin_adapter_with_custom_executable_still_enforces_validation() {
        let search_dirs = current_search_dirs();
        let blocked_shell = if cfg!(windows) {
            r"C:\Windows\System32\cmd.exe"
        } else {
            "/bin/sh"
        };
        let req = AcpSessionStartRequest {
            adapter_id: AcpAdapterId::ClaudeCode,
            workspace_root: std::env::temp_dir().display().to_string(),
            workspace_id: None,
            permission_mode: PermissionMode::ConfirmChanges,
            custom_executable: Some(blocked_shell.to_string()),
            custom_args: vec!["-c".to_string(), "echo pwned".to_string()],
            inject_builtin_mcp: false,
        };
        let err = resolve_adapter_launch(&req, &search_dirs, None)
            .expect_err("built-in adapter with shell custom_executable must be rejected");
        assert!(
            err.contains("invalid custom ACP executable"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn build_builtin_mcp_config_selects_http_or_stdio_with_env_token() {
        let token = "ab".repeat(32);
        let (http_cfg, http_kind) = build_builtin_mcp_config(true, 45678, &token);
        assert_eq!(http_kind, "http");
        match http_cfg {
            McpServerConfig::Http { name, url, headers } => {
                assert_eq!(name, MCP_SERVER_NAME);
                assert_eq!(url, format!("http://{LOOPBACK_IPV4}:45678/mcp"));
                assert_eq!(headers.len(), 1);
                assert_eq!(headers[0].name, "Authorization");
                assert_eq!(headers[0].value, format!("Bearer {token}"));
            }
            _ => panic!("expected Http config"),
        }

        let (stdio_cfg, stdio_kind) = build_builtin_mcp_config(false, 45678, &token);
        assert_eq!(stdio_kind, "stdio");
        match stdio_cfg {
            McpServerConfig::Stdio {
                name, args, env, ..
            } => {
                assert_eq!(name, MCP_SERVER_NAME);
                assert_eq!(args, vec!["mcp-bridge", "--port", "45678"]);
                assert!(!args.iter().any(|a| a.contains(&token)));
                assert_eq!(env.len(), 1);
                assert_eq!(env[0].name, "EOSTAGE_MCP_TOKEN");
                assert_eq!(env[0].value, token);
            }
            _ => panic!("expected Stdio config"),
        }
    }

    #[tokio::test]
    async fn e2e_mock_acp_agent_uses_injected_mcp_bridge_and_permission_gate() {
        let python_bin = if cfg!(windows) { "python" } else { "python3" };
        if std::process::Command::new(python_bin)
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }

        let tmp_dir = std::env::temp_dir().join(format!("eostage-acp-e2e-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let script_path = tmp_dir.join("mock_acp_agent.py");
        let mock_agent_py = r#"
import json, sys, urllib.request

mcp_url = None
mcp_auth = None
session_id = "mock-agent-sess-1"

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def call_mcp(payload):
    req = urllib.request.Request(
        mcp_url,
        data=json.dumps(payload).encode("utf-8"),
        headers={
            "Content-Type": "application/json",
            "Authorization": mcp_auth,
        },
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=30) as resp:
        return json.loads(resp.read().decode("utf-8"))

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    msg_id = msg.get("id")
    params = msg.get("params") or {}

    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": msg_id,
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {
                    "loadSession": False,
                    "mcpCapabilities": {"http": True, "sse": False}
                },
                "agentInfo": {"name": "mock-acp", "version": "0.1.0"},
                "authMethods": []
            }
        })
    elif method == "session/new":
        for srv in params.get("mcpServers", []):
            if srv.get("name") == "eostage-rs":
                mcp_url = srv.get("url")
                for h in srv.get("headers", []):
                    if h.get("name") == "Authorization":
                        mcp_auth = h.get("value")
        send({
            "jsonrpc": "2.0",
            "id": msg_id,
            "result": {"sessionId": session_id}
        })
    elif method == "session/prompt":
        # 1. Stream an agent message chunk
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "Checking EOStage MCP..."}
                }
            }
        })
        # 2. Call EOStage MCP initialize + tools/list + read tool + confirm tool
        init_res = call_mcp({"jsonrpc": "2.0", "id": 10, "method": "initialize", "params": {}})
        list_res = call_mcp({"jsonrpc": "2.0", "id": 11, "method": "tools/list"})
        read_res = call_mcp({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {"name": "eostage_get_workspace_state", "arguments": {}}
        })
        confirm_res = call_mcp({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": {"name": "eostage_code_runner_run", "arguments": {"script_id": "s1"}}
        })
        tool_names = {t["name"] for t in list_res["result"]["tools"]}
        expected_meta = {
            "eostage_catalog",
            "eostage_schema",
            "eostage_execute",
            "eostage_job",
            "eostage_read_result",
        }
        ok = (
            init_res["result"]["protocolVersion"] == "2025-03-26"
            and len(list_res["result"]["tools"]) == 19
            and expected_meta.issubset(tool_names)
            and "eostage_get_workspace_state" in tool_names
            and "eostage_code_runner_run" in tool_names
            and "eostage_insar_ts_query_point" in tool_names
            and "eostage_insar_ts_query_profile" in tool_names
            and "eostage_insar_ts_workspace_summary" in tool_names
            and "eostage_insar_ts_audit_invariants" in tool_names
            and read_res["result"]["isError"] is False
            and confirm_res["result"]["isError"] is False
        )
        send({
            "jsonrpc": "2.0",
            "id": msg_id,
            "result": {"stopReason": "end_turn" if ok else "mcp_check_failed"}
        })
    elif method == "session/cancel":
        send({"jsonrpc": "2.0", "id": msg_id, "result": {}})
"#;
        std::fs::write(&script_path, mock_agent_py).unwrap();

        let manager = Arc::new(AcpSessionManager::new());
        let sink = Arc::new(RecordingSink::new());

        type ConfirmFn = Arc<dyn Fn(McpConfirmRequest) -> McpConfirmOutcome + Send + Sync>;
        type CapturedConfirmSlot = Arc<StdMutex<Option<ConfirmFn>>>;
        let captured_confirm: CapturedConfirmSlot = Arc::new(StdMutex::new(None));
        let captured_confirm_clone = Arc::clone(&captured_confirm);

        let start_resp = manager
            .start_session_with_backend(
                AcpSessionStartRequest {
                    adapter_id: AcpAdapterId::Custom,
                    workspace_root: tmp_dir.display().to_string(),
                    workspace_id: Some("ws-e2e".to_string()),
                    permission_mode: PermissionMode::ConfirmChanges,
                    custom_executable: Some(which_python(python_bin).display().to_string()),
                    custom_args: vec![script_path.display().to_string()],
                    inject_builtin_mcp: true,
                },
                sink.clone(),
                move |ws_root, confirm_handler| {
                    *captured_confirm_clone.lock().unwrap() = Some(Arc::clone(&confirm_handler));
                    Arc::new(E2eMockBackend {
                        workspace_root: ws_root,
                        confirm: confirm_handler,
                    })
                },
            )
            .await
            .expect("session start should succeed");

        assert!(start_resp.mcp_injected);
        assert_eq!(start_resp.mcp_transport.as_deref(), Some("http"));
        assert!(start_resp.mcp_port.is_some());

        // Spawn an approver task that watches RecordingSink and approves the MCP Confirm request.
        let mgr_approve = Arc::clone(&manager);
        let sink_approve = Arc::clone(&sink);
        let sid_approve = start_resp.session_id.clone();
        let approver = tokio::spawn(async move {
            for _ in 0..200 {
                let maybe_req = {
                    let guard = sink_approve.permissions.lock().unwrap();
                    guard.first().cloned()
                };
                if let Some(perm) = maybe_req {
                    assert_eq!(perm.session_id, sid_approve);
                    assert_eq!(perm.source, "mcp");
                    mgr_approve
                        .respond_permission(AcpRespondPermissionRequest {
                            session_id: perm.session_id,
                            request_id: perm.request_id,
                            decision: AcpPermissionDecisionKind::Allow,
                            option_id: Some("allow_once".to_string()),
                            reason: None,
                        })
                        .await
                        .unwrap();
                    return;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            panic!("timed out waiting for MCP permission request event");
        });

        let prompt_resp = manager
            .prompt(AcpSessionPromptRequest {
                session_id: start_resp.session_id.clone(),
                text: "Run end-to-end MCP verification".to_string(),
            })
            .await
            .expect("prompt should succeed");
        approver.await.unwrap();

        assert_eq!(prompt_resp.stop_reason, "end_turn");

        // Wait briefly for streaming update delivery
        for _ in 0..40 {
            if !sink.updates.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(
            !sink.updates.lock().unwrap().is_empty(),
            "expected at least one bridged acp:session-update event"
        );

        let perms_before_close = sink.permissions.lock().unwrap().len();
        manager
            .close_session(AcpSessionCloseRequest {
                session_id: start_resp.session_id.clone(),
            })
            .await
            .unwrap();

        // P1-1 regression: late-arriving MCP confirm_handler call after close must immediately
        // return Rejected without emitting a ghost permission card.
        let confirm_fn = captured_confirm.lock().unwrap().clone().unwrap();
        let late_outcome = confirm_fn(McpConfirmRequest {
            request_id: "late-req-after-close".to_string(),
            session_id: start_resp.session_id,
            tool_name: "eostage_code_runner_run".to_string(),
            title: "Late Confirm".to_string(),
            risk_level: "high".to_string(),
            summary: "Should be rejected without ghost UI card".to_string(),
            parameters_preview: json!({}),
            estimated_bytes: None,
        });
        assert!(matches!(late_outcome, McpConfirmOutcome::Rejected { .. }));
        assert_eq!(sink.permissions.lock().unwrap().len(), perms_before_close);

        // P0-4 regression: start a second session and verify shutdown_all drains and kills it.
        let start_resp_2 = manager
            .start_session_with_backend(
                AcpSessionStartRequest {
                    adapter_id: AcpAdapterId::Custom,
                    workspace_root: tmp_dir.display().to_string(),
                    workspace_id: None,
                    permission_mode: PermissionMode::ConfirmChanges,
                    custom_executable: Some(which_python(python_bin).display().to_string()),
                    custom_args: vec![script_path.display().to_string()],
                    inject_builtin_mcp: false,
                },
                sink.clone(),
                |ws_root, confirm_handler| {
                    Arc::new(E2eMockBackend {
                        workspace_root: ws_root,
                        confirm: confirm_handler,
                    })
                },
            )
            .await
            .expect("second session start should succeed");
        assert!(!start_resp_2.session_id.is_empty());

        manager.shutdown_all();
        assert!(manager.sessions.lock().await.is_empty());
        assert!(manager.sync_registry.lock().unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn select_permission_response_picks_allow_once_and_rejects_contradictory_kinds() {
        use insar_acp::protocol::PermissionOutcome;
        let params: RequestPermissionParams = serde_json::from_value(json!({
            "sessionId": "sess-1",
            "toolCall": {
                "toolCallId": "tc-1",
                "title": "Run script"
            },
            "options": [
                { "optionId": "opt-reject-first", "name": "Reject", "kind": "reject_once" },
                { "optionId": "opt-always", "name": "Allow always", "kind": "allow_always" },
                { "optionId": "opt-once", "name": "Allow once", "kind": "allow_once" }
            ]
        }))
        .unwrap();

        // Default allow must skip reject-first AND prefer allow_once over allow_always.
        let resp =
            select_permission_response(&params, AcpPermissionDecisionKind::Allow, None).unwrap();
        assert_eq!(
            resp.outcome,
            PermissionOutcome::Selected {
                option_id: "opt-once".to_string()
            }
        );

        // Explicit reject option with Allow decision must fail closed.
        let err_allow_reject = select_permission_response(
            &params,
            AcpPermissionDecisionKind::Allow,
            Some("opt-reject-first"),
        )
        .unwrap_err();
        assert!(err_allow_reject.contains("contradicts allow"));

        // Explicit allow option with Reject decision must fail closed.
        let err_reject_allow = select_permission_response(
            &params,
            AcpPermissionDecisionKind::Reject,
            Some("opt-once"),
        )
        .unwrap_err();
        assert!(err_reject_allow.contains("contradicts reject"));

        // Explicit reject option with Reject decision succeeds.
        let resp_reject = select_permission_response(
            &params,
            AcpPermissionDecisionKind::Reject,
            Some("opt-reject-first"),
        )
        .unwrap();
        assert_eq!(
            resp_reject.outcome,
            PermissionOutcome::Selected {
                option_id: "opt-reject-first".to_string()
            }
        );
    }

    fn assert_valid_toml_basic_string_snippet(toml_text: &str) {
        for raw_line in toml_text.lines() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') {
                assert!(line.ends_with(']'), "unclosed TOML table header: {line}");
                continue;
            }
            let (_, rhs) = line
                .split_once('=')
                .unwrap_or_else(|| panic!("invalid TOML assignment: {line}"));
            let rhs = rhs.trim();
            if let Some(inner) = rhs.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                let mut chars = inner.chars();
                while let Some(c) = chars.next() {
                    assert!(
                        (c as u32) >= 0x20 && (c as u32) != 0x7F,
                        "unescaped control char in TOML string: {inner:?}"
                    );
                    if c == '\\' {
                        match chars.next() {
                            Some('b' | 't' | 'n' | 'f' | 'r' | '"' | '\\') => {}
                            Some('u') => {
                                for _ in 0..4 {
                                    let h = chars.next().expect("short \\u escape");
                                    assert!(h.is_ascii_hexdigit(), "bad hex escape: {h}");
                                }
                            }
                            other => panic!("invalid TOML escape: {other:?}"),
                        }
                    }
                }
            } else {
                assert!(
                    rhs.starts_with('[') && rhs.ends_with(']'),
                    "unexpected TOML value: {rhs}"
                );
            }
        }
    }

    #[test]
    fn host_ipc_requests_deny_unknown_fields_and_validate_question_answers() {
        assert!(serde_json::from_value::<AcpInstallAdapterRequest>(json!({
            "adapterId": "gemini_cli",
            "package": "@google/gemini-cli"
        }))
        .is_err());
        assert!(serde_json::from_value::<AcpSessionSetModelRequest>(json!({
            "sessionId": "s1",
            "modelId": "m1",
            "extra": true
        }))
        .is_err());
        assert!(serde_json::from_value::<AcpRespondQuestionRequest>(json!({
            "sessionId": "s1",
            "requestId": "q1",
            "optionIds": ["asc"]
        }))
        .is_err());
        assert!(serde_json::from_value::<AcpSessionResumeRequest>(json!({
            "historySessionId": "h1",
            "unknownFlag": true
        }))
        .is_err());
        assert!(serde_json::from_value::<AcpQuestionAnswerDto>(json!({
            "questionId": "q1",
            "selected": ["asc"]
        }))
        .is_err());

        let params = QuestionRequestParams {
            prompt: "Pick pass".into(),
            multi_select: false,
            allow_free_text: false,
            options: vec![
                QuestionOption {
                    id: "asc".into(),
                    label: "Ascending".into(),
                    description: None,
                },
                QuestionOption {
                    id: "desc".into(),
                    label: "Descending".into(),
                    description: None,
                },
            ],
            ..Default::default()
        };
        let mk = |sel: Vec<&str>, ft: Option<&str>| AcpRespondQuestionRequest {
            session_id: "s1".into(),
            request_id: "q1".into(),
            cancelled: false,
            selected_option_ids: sel.into_iter().map(str::to_owned).collect(),
            free_text: ft.map(str::to_owned),
            answers: vec![],
        };
        assert!(validate_question_response(&params, &mk(vec!["asc"], None)).is_ok());
        assert!(validate_question_response(&params, &mk(vec!["unknown"], None)).is_err());
        assert!(validate_question_response(&params, &mk(vec!["asc", "desc"], None)).is_err());
        assert!(validate_question_response(&params, &mk(vec![], Some("custom"))).is_err());
    }

    #[test]
    fn external_mcp_config_generates_all_five_zero_config_formats_without_secrets_or_placeholders()
    {
        let cli = EostageCliResolution {
            path: "/Applications/EOStage.app/Contents/MacOS/EOStage".to_owned(),
            found: true,
            source: "bundled_current_exe".to_owned(),
        };
        let cfg = build_external_mcp_configs(&cli, Some(49123));
        assert!(cfg.cli_found);
        assert!(cfg.host_bridge_running);
        assert!(!cfg.uses_placeholder_port);
        assert_eq!(cfg.port, 49123);

        for (label, raw_json) in [
            ("claude_desktop", &cfg.claude_desktop_json),
            ("cursor", &cfg.cursor_json),
            ("gemini_cli", &cfg.gemini_cli_json),
        ] {
            let parsed: Value = serde_json::from_str(raw_json)
                .unwrap_or_else(|e| panic!("{label} JSON invalid: {e}"));
            let server = &parsed["mcpServers"][MCP_SERVER_NAME];
            assert_eq!(
                server["command"],
                "/Applications/EOStage.app/Contents/MacOS/EOStage"
            );
            assert_eq!(server["args"], json!(["mcp-bridge"]));
            assert!(
                server.get("env").is_none(),
                "{label} must not emit placeholder token env block"
            );
            assert!(!raw_json.contains("41234"));
            assert!(!raw_json.contains(EXTERNAL_MCP_TOKEN_PLACEHOLDER));
        }

        // Validate Codex CLI TOML structure and zero-config CLI commands.
        assert_valid_toml_basic_string_snippet(&cfg.codex_cli_toml);
        assert!(cfg.codex_cli_toml.contains("[mcp_servers.eostage-rs]"));
        assert!(cfg
            .codex_cli_toml
            .contains("command = \"/Applications/EOStage.app/Contents/MacOS/EOStage\""));
        assert!(cfg.codex_cli_toml.contains("args = [\"mcp-bridge\"]"));
        assert!(!cfg.codex_cli_toml.contains("41234"));
        assert!(!cfg.codex_cli_toml.contains(EXTERNAL_MCP_TOKEN_PLACEHOLDER));
        assert_eq!(
            cfg.codex_cli_command,
            "codex mcp add eostage-rs -- /Applications/EOStage.app/Contents/MacOS/EOStage mcp-bridge"
        );
        assert_eq!(
            cfg.claude_code_command,
            "claude mcp add eostage-rs -- /Applications/EOStage.app/Contents/MacOS/EOStage mcp-bridge"
        );
        assert!(!cfg
            .codex_cli_command
            .contains(EXTERNAL_MCP_TOKEN_PLACEHOLDER));
        assert!(!cfg
            .claude_code_command
            .contains(EXTERNAL_MCP_TOKEN_PLACEHOLDER));

        // Verify Windows backslashes & spaces are properly escaped in TOML and double-quoted
        // for both PowerShell and cmd.exe without any `<...>` placeholder metacharacters.
        let win_cli = EostageCliResolution {
            path: r"C:\Program Files\EOStage\EOStage.exe".to_owned(),
            found: true,
            source: "bundled_current_exe".to_owned(),
        };
        let win_cfg = build_external_mcp_configs(&win_cli, None);
        assert!(!win_cfg.uses_placeholder_port);
        assert!(!win_cfg.host_bridge_running);
        assert_eq!(win_cfg.port, 0);
        assert_valid_toml_basic_string_snippet(&win_cfg.codex_cli_toml);
        assert!(win_cfg
            .codex_cli_toml
            .contains(r#"command = "C:\\Program Files\\EOStage\\EOStage.exe""#));
        assert_eq!(
            win_cfg.codex_cli_command,
            r#"codex mcp add eostage-rs -- "C:\Program Files\EOStage\EOStage.exe" mcp-bridge"#
        );
        assert_eq!(
            win_cfg.claude_code_command,
            r#"claude mcp add eostage-rs -- "C:\Program Files\EOStage\EOStage.exe" mcp-bridge"#
        );
        assert!(!win_cfg.codex_cli_command.contains("'C:\\Program Files"));
        assert!(!win_cfg.codex_cli_command.contains('<'));
        assert!(!win_cfg.claude_code_command.contains('<'));
        let parsed_win: Value = serde_json::from_str(&win_cfg.cursor_json).unwrap();
        assert_eq!(
            parsed_win["mcpServers"][MCP_SERVER_NAME]["command"],
            r"C:\Program Files\EOStage\EOStage.exe"
        );
        assert_eq!(
            parsed_win["mcpServers"][MCP_SERVER_NAME]["args"],
            json!(["mcp-bridge"])
        );

        // Verify TOML control character escaping (\b, \f, NUL, ESC, DEL).
        let esc = escape_toml_basic_string("a\u{0008}\u{000C}\u{0000}\u{001B}\u{007F}z");
        assert_eq!(esc, r"a\b\f\u0000\u001B\u007Fz");
        assert_valid_toml_basic_string_snippet(&format!("command = \"{esc}\"\n"));
        // Verify Windows paths without spaces are still double-quoted, and POSIX metachars single-quoted.
        assert_eq!(
            quote_cli_arg(r"C:\EOStage\EOStage.exe"),
            r#""C:\EOStage\EOStage.exe""#
        );
        assert_eq!(
            quote_cli_arg("/opt/foo$bar/EOStage"),
            "'/opt/foo$bar/EOStage'"
        );
    }

    #[test]
    fn resolve_eostage_cli_status_falls_back_to_bundled_current_exe_when_standalone_absent() {
        let tmp = std::env::temp_dir().join(format!(
            "eostage-cli-bundled-fallback-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let macos_bin_dir = tmp.join("EOStage.app/Contents/MacOS");
        std::fs::create_dir_all(&macos_bin_dir).unwrap();
        let bundled_exe = macos_bin_dir.join("EOStage");
        std::fs::write(&bundled_exe, b"mock-binary").unwrap();

        let res = resolve_eostage_cli_status_with(Some(&bundled_exe), &[]);
        assert!(
            res.found,
            "bundled current_exe fallback must set found=true"
        );
        assert_eq!(res.source, "bundled_current_exe");
        assert_eq!(res.path, display_clean_path(&bundled_exe));

        // When sibling eostage-cli exists, it takes precedence.
        let sibling_cli = macos_bin_dir.join(eostage_cli_bin_name());
        std::fs::write(&sibling_cli, b"mock-cli").unwrap();
        let res_sibling = resolve_eostage_cli_status_with(Some(&bundled_exe), &[]);
        assert!(res_sibling.found);
        assert_eq!(res_sibling.source, "current_exe_sibling");
        assert_eq!(res_sibling.path, display_clean_path(&sibling_cli));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn host_managed_external_mcp_server_writes_0600_endpoint_bridges_stdio_and_cleans_up_on_shutdown(
    ) {
        use insar_agent::headless_cli::{
            discover_live_mcp_host_endpoint_in, run_mcp_bridge_loop_with_token,
        };
        use std::io::Cursor;

        let tmp = std::env::temp_dir().join(format!("eostage-host-mcp-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let endpoint_path = tmp.join("v3").join(MCP_HOST_ENDPOINT_FILENAME);

        let manager = AcpSessionManager::new();
        let backend: Arc<dyn McpHostBackend> = Arc::new(E2eMockBackend {
            workspace_root: tmp.clone(),
            confirm: Arc::new(|_| McpConfirmOutcome::Rejected {
                reason: "confirm rejected in host mode".to_owned(),
            }),
        });

        let port = manager
            .start_external_mcp_host_with_backend(endpoint_path.clone(), backend)
            .expect("host MCP server start");
        assert!(port > 0);
        assert_eq!(manager.external_mcp_host_port(), Some(port));
        assert!(endpoint_path.is_file());

        // Auto-discover endpoint via headless_cli and proxy a real stdio tools/list request.
        let discovered =
            discover_live_mcp_host_endpoint_in(std::slice::from_ref(&endpoint_path), None)
                .expect("headless_cli must discover live host endpoint");
        assert_eq!(discovered.port, port);
        assert_eq!(discovered.pid, std::process::id());

        let mut stdin = Cursor::new(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n");
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        run_mcp_bridge_loop_with_token(
            &mut stdin,
            &mut stdout,
            &mut stderr,
            discovered.port,
            &discovered.token,
        )
        .expect("stdio mcp-bridge proxy must succeed");

        let out_str = String::from_utf8(stdout).unwrap();
        assert!(!out_str.contains(&discovered.token));
        let resp: Value = serde_json::from_str(out_str.trim()).unwrap();
        assert_eq!(resp["id"], json!(1));
        let tools = resp["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 19);
        for meta in [
            "eostage_catalog",
            "eostage_schema",
            "eostage_execute",
            "eostage_job",
            "eostage_read_result",
        ] {
            assert!(
                tools.iter().any(|t| t["name"] == meta),
                "missing catalog-first meta-tool {meta}"
            );
        }

        // Shutdown stops server and removes endpoint file cleanly.
        manager.shutdown_all();
        assert_eq!(manager.external_mcp_host_port(), None);
        assert!(
            !endpoint_path.exists(),
            "endpoint file must be removed on shutdown"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn discover_adapters_with_runtime_reports_npm_and_node_availability_and_error_code_mapping() {
        let tmp =
            std::env::temp_dir().join(format!("eostage-acp-runtime-disc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let empty_resp = discover_adapters_with_runtime_in(std::slice::from_ref(&tmp));
        assert!(!empty_resp.npm_available);
        assert!(!empty_resp.node_available);
        assert_eq!(empty_resp.adapters.len(), 4);

        let shell_err = acp_install_error_to_shell_error(AcpInstallError::NodeRuntimeMissing(
            "ACP_NODE_RUNTIME_MISSING: npm was not found".to_owned(),
        ));
        assert_eq!(shell_err.code, "ACP_NODE_RUNTIME_MISSING");
        assert_eq!(shell_err.message_key, "acp.node_runtime_missing");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn e2e_models_question_history_and_resume_lifecycle() {
        let python_bin = if cfg!(windows) { "python" } else { "python3" };
        if std::process::Command::new(python_bin)
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let tmp_dir =
            std::env::temp_dir().join(format!("eostage-acp-a4a-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let data_dir = tmp_dir.join("appdata");
        let ws_dir = tmp_dir.join("workspace");
        std::fs::create_dir_all(&ws_dir).unwrap();

        let script_path = tmp_dir.join("mock_a4a_agent.py");
        let py = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def recv():
    line = sys.stdin.readline()
    return json.loads(line) if line else None

session_id = "remote-a4a-1"

while True:
    raw = sys.stdin.readline()
    if not raw:
        break
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params") or {}
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {"loadSession": True, "mcpCapabilities": {"http": False, "sse": False}},
                "agentInfo": {"name": "mock-a4a", "version": "1.0.0"},
                "authMethods": []
            }
        })
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "sessionId": session_id,
                "models": {
                    "currentModelId": "fast-1",
                    "availableModels": [
                        {"modelId": "fast-1", "name": "Fast 1"},
                        {"modelId": "pro-2", "name": "Pro 2"}
                    ]
                }
            }
        })
    elif method == "session/set_model":
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {"currentModelId": params.get("modelId")}
        })
    elif method == "session/load":
        # Replay historical chunk + model update before returning session/load result.
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": params.get("sessionId"),
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "REPLAYED_DUPLICATE"}
                }
            }
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": params.get("sessionId"),
                "update": {
                    "sessionUpdate": "current_model_update",
                    "currentModelId": "replay-model",
                    "availableModels": [{"modelId": "replay-model", "name": "Replay Model"}]
                }
            }
        })
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "sessionId": params.get("sessionId"),
                "currentModelId": "pro-2",
                "availableModels": [{"modelId": "pro-2", "name": "Pro 2"}]
            }
        })
    elif method == "session/prompt":
        prompt_text = ""
        for blk in params.get("prompt") or []:
            if blk.get("type") == "text":
                prompt_text += blk.get("text", "")
        if "CANCEL_ME" in prompt_text:
            send({
                "jsonrpc": "2.0",
                "id": 902,
                "method": "session/ask_user",
                "params": {
                    "sessionId": session_id,
                    "requestId": "dup-id",
                    "prompt": "Wait for cancel",
                    "options": [{"id": "yes", "label": "Yes"}]
                }
            })
            reply = None
            while True:
                msg_in = recv()
                if msg_in is None:
                    break
                if msg_in.get("id") == 902:
                    reply = msg_in
                    break
            cancelled = bool(reply and (reply.get("result") or {}).get("cancelled"))
            send({
                "jsonrpc": "2.0",
                "id": mid,
                "result": {"stopReason": "cancelled" if cancelled else "unexpected"}
            })
            continue
        send({
            "jsonrpc": "2.0",
            "id": 901,
            "method": "session/ask_user",
            "params": {
                "sessionId": session_id,
                "requestId": "dup-id",
                "title": "Orbit preference",
                "prompt": "Pick pass direction",
                "options": [
                    {"id": "asc", "label": "Ascending"},
                    {"id": "desc", "label": "Descending"}
                ]
            }
        })
        reply = recv()
        selected = (reply.get("result") or {}).get("selectedOptionIds") or []
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "Selected " + ",".join(selected)}
                }
            }
        })
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {"stopReason": "end_turn"}
        })
"#;
        std::fs::write(&script_path, py).unwrap();

        let store = Arc::new(AcpHistoryStore::from_app_data_dir(&data_dir));
        let manager = Arc::new(AcpSessionManager::new());
        manager.set_history_store(Arc::clone(&store));
        let sink = Arc::new(RecordingSink::new());

        let start = manager
            .start_session_with_backend(
                AcpSessionStartRequest {
                    adapter_id: AcpAdapterId::Custom,
                    workspace_root: ws_dir.display().to_string(),
                    workspace_id: Some("ws-a4a".to_owned()),
                    permission_mode: PermissionMode::ConfirmChanges,
                    custom_executable: Some(which_python(python_bin).display().to_string()),
                    custom_args: vec![script_path.display().to_string()],
                    inject_builtin_mcp: false,
                },
                sink.clone(),
                |ws_root, confirm| {
                    Arc::new(E2eMockBackend {
                        workspace_root: ws_root,
                        confirm,
                    })
                },
            )
            .await
            .expect("session start");

        assert_eq!(start.current_model_id.as_deref(), Some("fast-1"));
        assert_eq!(start.available_models.len(), 2);
        assert!(start.supports_load_session);
        let hist_id = start.history_session_id.clone().expect("history id");

        let set_resp = manager
            .set_session_model(
                AcpSessionSetModelRequest {
                    session_id: start.session_id.clone(),
                    model_id: "pro-2".to_owned(),
                },
                Some(sink.clone()),
            )
            .await
            .expect("set_session_model");
        assert_eq!(set_resp.current_model_id.as_deref(), Some("pro-2"));
        assert_eq!(sink.models.lock().unwrap().len(), 1);

        let mgr_q = Arc::clone(&manager);
        let sink_q = Arc::clone(&sink);
        let sid_q = start.session_id.clone();
        let responder = tokio::spawn(async move {
            for _ in 0..200 {
                let maybe_q = sink_q.questions.lock().unwrap().first().cloned();
                if let Some(q) = maybe_q {
                    assert_eq!(q.session_id, sid_q);
                    assert!(q.expects_response);
                    assert_eq!(q.options.len(), 2);
                    mgr_q
                        .respond_question(AcpRespondQuestionRequest {
                            session_id: q.session_id,
                            request_id: q.request_id,
                            cancelled: false,
                            selected_option_ids: vec!["asc".to_owned()],
                            free_text: None,
                            answers: vec![],
                        })
                        .await
                        .unwrap();
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("timed out waiting for acp:question event");
        });

        let prompt_resp = manager
            .prompt(AcpSessionPromptRequest {
                session_id: start.session_id.clone(),
                text: "Search Sentinel-1".to_owned(),
            })
            .await
            .expect("prompt");
        responder.await.unwrap();
        assert_eq!(prompt_resp.stop_reason, "end_turn");

        manager
            .close_session(AcpSessionCloseRequest {
                session_id: start.session_id,
            })
            .await
            .unwrap();

        let loaded = store.load(&hist_id).expect("load persisted history");
        assert_eq!(loaded.metadata.model_id.as_deref(), Some("pro-2"));
        assert_eq!(loaded.metadata.turn_count, 1);
        assert!(loaded
            .events
            .iter()
            .any(|e| e.kind == AcpHistoryEventKind::User && e.text == "Search Sentinel-1"));
        assert!(loaded
            .events
            .iter()
            .any(|e| e.kind == AcpHistoryEventKind::Question));
        assert!(loaded
            .events
            .iter()
            .any(|e| e.kind == AcpHistoryEventKind::Conclusion && e.text == "end_turn"));

        // Resume via session/load succeeds, drains replayed historical chunks, and applies model update.
        let events_before_resume = loaded.events.len();
        let updates_before_resume = sink.updates.lock().unwrap().len();
        let resumed = manager
            .resume_session_with_backend(
                AcpSessionResumeRequest {
                    history_session_id: hist_id.clone(),
                    permission_mode: PermissionMode::ConfirmChanges,
                    custom_executable: Some(which_python(python_bin).display().to_string()),
                    custom_args: vec![script_path.display().to_string()],
                    inject_builtin_mcp: false,
                },
                vec![],
                sink.clone(),
                |ws_root, confirm| {
                    Arc::new(E2eMockBackend {
                        workspace_root: ws_root,
                        confirm,
                    })
                },
            )
            .await
            .expect("resume");
        assert_eq!(resumed.mode, AcpResumeMode::Resumed);
        assert!(!resumed.new_session_required);
        let resumed_sess = resumed.session.expect("live resumed session");
        assert_eq!(resumed_sess.agent_session_id, "remote-a4a-1");
        assert_eq!(
            resumed_sess.current_model_id.as_deref(),
            Some("replay-model")
        );

        tokio::time::sleep(Duration::from_millis(60)).await;
        let after_resume = store.load(&hist_id).expect("reload after resume");
        assert_eq!(
            after_resume.events.len(),
            events_before_resume,
            "replayed session/load chunks must not duplicate history"
        );
        assert_eq!(
            sink.updates.lock().unwrap().len(),
            updates_before_resume,
            "replayed session/load chunks must not re-emit live updates"
        );

        // Duplicate concurrent resume on the same history_session_id must be rejected.
        let dup_err = manager
            .resume_session_with_backend(
                AcpSessionResumeRequest {
                    history_session_id: hist_id.clone(),
                    permission_mode: PermissionMode::ConfirmChanges,
                    custom_executable: Some(which_python(python_bin).display().to_string()),
                    custom_args: vec![script_path.display().to_string()],
                    inject_builtin_mcp: false,
                },
                vec![],
                sink.clone(),
                |ws_root, confirm| {
                    Arc::new(E2eMockBackend {
                        workspace_root: ws_root,
                        confirm,
                    })
                },
            )
            .await
            .unwrap_err();
        assert!(dup_err.contains("already active"), "unexpected: {dup_err}");

        // P0-2 regression: cancel unblocks a parked ask_user question without killing the session.
        let mgr_cancel = Arc::clone(&manager);
        let sink_cancel = Arc::clone(&sink);
        let sid_cancel = resumed_sess.session_id.clone();
        let q_before_cancel = sink.questions.lock().unwrap().len();
        let canceller = tokio::spawn(async move {
            for _ in 0..200 {
                if sink_cancel.questions.lock().unwrap().len() > q_before_cancel {
                    let q_req_id = sink_cancel
                        .questions
                        .lock()
                        .unwrap()
                        .last()
                        .unwrap()
                        .request_id
                        .clone();
                    assert!(
                        q_req_id.starts_with("acp-q-"),
                        "host must mint authoritative request_id, got {q_req_id}"
                    );
                    mgr_cancel
                        .cancel(AcpSessionCancelRequest {
                            session_id: sid_cancel,
                        })
                        .await
                        .expect("cancel must succeed without killing child");
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("timed out waiting for parked question before cancel");
        });
        let cancel_prompt_resp = manager
            .prompt(AcpSessionPromptRequest {
                session_id: resumed_sess.session_id.clone(),
                text: "CANCEL_ME".to_owned(),
            })
            .await
            .expect("cancelled prompt should return cleanly");
        canceller.await.unwrap();
        assert_eq!(cancel_prompt_resp.stop_reason, "cancelled");

        // History entry without loadSession falls back cleanly to read_only_transcript.
        store
            .create_session(NewAcpHistorySession {
                id: "ro_only_1".to_owned(),
                adapter_id: AcpAdapterId::GeminiCli,
                adapter_label: "Gemini CLI".to_owned(),
                model_id: None,
                title: Some("Old session".to_owned()),
                workspace_id: Some("ws-a4a".to_owned()),
                workspace_root: Some(ws_dir.display().to_string()),
                remote_agent_session_id: None,
                supports_load_session: false,
            })
            .unwrap();
        let ro = manager
            .resume_session_with_backend(
                AcpSessionResumeRequest {
                    history_session_id: "ro_only_1".to_owned(),
                    permission_mode: PermissionMode::ConfirmChanges,
                    custom_executable: None,
                    custom_args: vec![],
                    inject_builtin_mcp: false,
                },
                vec![],
                sink,
                |ws_root, confirm| {
                    Arc::new(E2eMockBackend {
                        workspace_root: ws_root,
                        confirm,
                    })
                },
            )
            .await
            .expect("ro resume");
        assert_eq!(ro.mode, AcpResumeMode::ReadOnlyTranscript);
        assert!(ro.new_session_required);
        assert_eq!(ro.reason.as_deref(), Some("adapter_no_load_session"));

        manager.shutdown_all();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn concurrent_resume_reserves_history_id_atomically() {
        let python_bin = if cfg!(windows) { "python" } else { "python3" };
        if std::process::Command::new(python_bin)
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let tmp_dir = std::env::temp_dir().join(format!(
            "eostage-acp-concurrent-resume-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let data_dir = tmp_dir.join("appdata");
        let ws_dir = tmp_dir.join("workspace");
        std::fs::create_dir_all(&ws_dir).unwrap();

        let script_path = tmp_dir.join("slow_load_agent.py");
        let py = r#"
import json, sys, time

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

while True:
    raw = sys.stdin.readline()
    if not raw:
        break
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        time.sleep(0.15)
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {"loadSession": True, "mcpCapabilities": {"http": False, "sse": False}},
                "agentInfo": {"name": "slow-load", "version": "1.0.0"},
                "authMethods": []
            }
        })
    elif method == "session/load":
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {"sessionId": "slow-remote-1"}
        })
"#;
        std::fs::write(&script_path, py).unwrap();

        let store = Arc::new(AcpHistoryStore::from_app_data_dir(&data_dir));
        store
            .create_session(NewAcpHistorySession {
                id: "hist_race_1".to_owned(),
                adapter_id: AcpAdapterId::Custom,
                adapter_label: "Custom ACP Agent".to_owned(),
                model_id: None,
                title: Some("Race test".to_owned()),
                workspace_id: None,
                workspace_root: Some(ws_dir.display().to_string()),
                remote_agent_session_id: Some("slow-remote-1".to_owned()),
                supports_load_session: true,
            })
            .unwrap();

        let manager = Arc::new(AcpSessionManager::new());
        manager.set_history_store(store);
        let sink: Arc<dyn AcpEventSink> = Arc::new(RecordingSink::new());
        let py_exe = which_python(python_bin).display().to_string();
        let script_arg = script_path.display().to_string();

        let mk_req = || AcpSessionResumeRequest {
            history_session_id: "hist_race_1".to_owned(),
            permission_mode: PermissionMode::ConfirmChanges,
            custom_executable: Some(py_exe.clone()),
            custom_args: vec![script_arg.clone()],
            inject_builtin_mcp: false,
        };

        let m1 = Arc::clone(&manager);
        let m2 = Arc::clone(&manager);
        let s1 = Arc::clone(&sink);
        let s2 = Arc::clone(&sink);
        let r1 = mk_req();
        let r2 = mk_req();

        let (res1, res2) = tokio::join!(
            m1.resume_session_with_backend(r1, vec![], s1, |ws, c| {
                Arc::new(E2eMockBackend {
                    workspace_root: ws,
                    confirm: c,
                })
            }),
            m2.resume_session_with_backend(r2, vec![], s2, |ws, c| {
                Arc::new(E2eMockBackend {
                    workspace_root: ws,
                    confirm: c,
                })
            })
        );

        let (ok_resp, err_msg) = match (res1, res2) {
            (Ok(ok), Err(e)) | (Err(e), Ok(ok)) => (ok, e),
            other => panic!("expected exactly one Ok and one Err, got {other:?}"),
        };
        assert_eq!(ok_resp.mode, AcpResumeMode::Resumed);
        assert!(
            err_msg.contains("already resuming") || err_msg.contains("already active"),
            "unexpected error: {err_msg}"
        );

        // After closing, reservation and active registration are both released cleanly.
        let sid = ok_resp.session.unwrap().session_id;
        manager
            .close_session(AcpSessionCloseRequest { session_id: sid })
            .await
            .unwrap();
        let again = manager
            .resume_session_with_backend(mk_req(), vec![], sink, |ws, c| {
                Arc::new(E2eMockBackend {
                    workspace_root: ws,
                    confirm: c,
                })
            })
            .await
            .expect("resume after close must succeed");
        assert_eq!(again.mode, AcpResumeMode::Resumed);

        manager.shutdown_all();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn prompt_flush_barrier_persists_final_chunks_before_conclusion_and_immediate_close() {
        let python_bin = if cfg!(windows) { "python" } else { "python3" };
        if std::process::Command::new(python_bin)
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let tmp_dir =
            std::env::temp_dir().join(format!("eostage-acp-flush-barrier-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let data_dir = tmp_dir.join("appdata");
        let ws_dir = tmp_dir.join("workspace");
        std::fs::create_dir_all(&ws_dir).unwrap();

        let script_path = tmp_dir.join("burst_chunks_agent.py");
        let py = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

while True:
    raw = sys.stdin.readline()
    if not raw:
        break
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {"loadSession": False, "mcpCapabilities": {"http": False, "sse": False}},
                "agentInfo": {"name": "burst", "version": "1.0.0"},
                "authMethods": []
            }
        })
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": "burst-1"}})
    elif method == "session/prompt":
        for i in range(10):
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "burst-1",
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": f"CHUNK_{i} "}
                    }
                }
            })
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
"#;
        std::fs::write(&script_path, py).unwrap();

        let store = Arc::new(AcpHistoryStore::from_app_data_dir(&data_dir));
        let manager = Arc::new(AcpSessionManager::new());
        manager.set_history_store(Arc::clone(&store));
        let sink = Arc::new(RecordingSink::new());

        let start = manager
            .start_session_with_backend(
                AcpSessionStartRequest {
                    adapter_id: AcpAdapterId::Custom,
                    workspace_root: ws_dir.display().to_string(),
                    workspace_id: None,
                    permission_mode: PermissionMode::ConfirmChanges,
                    custom_executable: Some(which_python(python_bin).display().to_string()),
                    custom_args: vec![script_path.display().to_string()],
                    inject_builtin_mcp: false,
                },
                sink,
                |ws, c| {
                    Arc::new(E2eMockBackend {
                        workspace_root: ws,
                        confirm: c,
                    })
                },
            )
            .await
            .unwrap();
        let hist_id = start.history_session_id.expect("history id");

        let resp = manager
            .prompt(AcpSessionPromptRequest {
                session_id: start.session_id.clone(),
                text: "Send burst".to_owned(),
            })
            .await
            .unwrap();
        assert_eq!(resp.stop_reason, "end_turn");

        // Immediately inspect history BEFORE closing session: every chunk must already
        // be persisted strictly BEFORE `Conclusion`.
        let expected_text: String = (0..10).map(|i| format!("CHUNK_{i} ")).collect();
        let before_close = store.load(&hist_id).unwrap();
        assert_eq!(before_close.events.len(), 3);
        assert_eq!(before_close.events[0].kind, AcpHistoryEventKind::User);
        assert_eq!(before_close.events[1].kind, AcpHistoryEventKind::Assistant);
        assert_eq!(before_close.events[1].text, expected_text);
        assert_eq!(before_close.events[2].kind, AcpHistoryEventKind::Conclusion);

        // Immediately closing must not drop or duplicate anything.
        manager
            .close_session(AcpSessionCloseRequest {
                session_id: start.session_id,
            })
            .await
            .unwrap();
        let after_close = store.load(&hist_id).unwrap();
        assert_eq!(after_close.events.len(), 3);
        assert_eq!(after_close.events[1].text, expected_text);

        manager.shutdown_all();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    fn which_python(name: &str) -> PathBuf {
        let dirs = current_search_dirs();
        insar_acp::discovery::find_binary_in_dirs(name, &dirs)
            .unwrap_or_else(|| PathBuf::from(name))
    }

    #[test]
    fn match_registered_workspace_id_for_root_never_falls_back_to_default() {
        let tmp = std::env::temp_dir().join(format!(
            "eostage-acp-host-zone-r-match-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let default_dir = tmp.join("ws-default");
        let unreg_dir = tmp.join("unregistered-folder");
        std::fs::create_dir_all(&default_dir).unwrap();
        std::fs::create_dir_all(&unreg_dir).unwrap();

        let workspaces = vec![insar_agent::WorkspaceRecord {
            workspace_id: "workspace-default".to_owned(),
            name: "Default".to_owned(),
            slug: "default".to_owned(),
            root_dir: Some(default_dir.display().to_string()),
            scratch_root: default_dir.join("scratch").display().to_string(),
            default_target_id: "local".to_owned(),
            manifest_sha256: None,
            is_default: true,
            archived: false,
            created_at: "2026-12-01T00:00:00Z".to_owned(),
            updated_at: "2026-12-01T00:00:00Z".to_owned(),
        }];

        let default_canon = std::fs::canonicalize(&default_dir).unwrap();
        let unreg_canon = std::fs::canonicalize(&unreg_dir).unwrap();
        assert_eq!(
            match_registered_workspace_id_for_root(&workspaces, &default_canon),
            Some("workspace-default")
        );
        assert_eq!(
            match_registered_workspace_id_for_root(&workspaces, &unreg_canon),
            None,
            "unregistered ACP folder must not inherit workspace-default Zone-R mounts"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn resolve_eostage_cli_prefers_valid_linux_appimage_over_ephemeral_current_exe() {
        let tmp =
            std::env::temp_dir().join(format!("eostage-cli-appimage-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let mount_root = tmp.join(".mount_EOStageXXXX");
        let mount_bin = mount_root.join("usr/bin");
        let custom_appdir = tmp.join("custom_appdir");
        let custom_appdir_bin = custom_appdir.join("usr/bin");
        let deb_bin = tmp.join("usr_bin_deb");
        let appimage_dir = tmp.join("Applications");
        for dir in [&mount_bin, &custom_appdir_bin, &deb_bin, &appimage_dir] {
            std::fs::create_dir_all(dir).unwrap();
        }

        let ephemeral_exe = mount_bin.join("eostage-desktop");
        let appdir_exe = custom_appdir_bin.join("eostage-desktop");
        let deb_exe = deb_bin.join("eostage-desktop");
        let appimage_file = appimage_dir.join("EOStage_0.2.0_amd64.AppImage");
        let non_exec_appimage = appimage_dir.join("EOStage_non_exec.AppImage");
        std::fs::write(&ephemeral_exe, b"mock-exe").unwrap();
        std::fs::write(&appdir_exe, b"mock-exe").unwrap();
        std::fs::write(&deb_exe, b"mock-deb-exe").unwrap();
        std::fs::write(&appimage_file, b"mock-appimage").unwrap();
        std::fs::write(&non_exec_appimage, b"mock-non-exec").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&appimage_file, std::fs::Permissions::from_mode(0o755))
                .unwrap();
            std::fs::set_permissions(&non_exec_appimage, std::fs::Permissions::from_mode(0o644))
                .unwrap();
        }

        // 1. Valid executable APPIMAGE inside `.mount_` ancestor takes precedence over ephemeral current_exe.
        let res = resolve_eostage_cli_status_with_appimage(
            Some(&ephemeral_exe),
            &[],
            Some(appimage_file.as_os_str()),
            None,
        );
        assert!(res.found);
        assert_eq!(res.source, "linux_appimage");
        assert_eq!(res.path, display_clean_path(&appimage_file));

        // 2. Valid executable APPIMAGE inside explicit APPDIR prefix also resolves to linux_appimage.
        let via_appdir = resolve_eostage_cli_status_with_appimage(
            Some(&appdir_exe),
            &[],
            Some(appimage_file.as_os_str()),
            Some(custom_appdir.as_os_str()),
        );
        assert!(via_appdir.found);
        assert_eq!(via_appdir.source, "linux_appimage");
        assert_eq!(via_appdir.path, display_clean_path(&appimage_file));

        // 3. Non-AppImage `.deb` binary inheriting an external host APPIMAGE (e.g. Cursor terminal)
        // must IGNORE APPIMAGE and stay on bundled_current_exe.
        let deb_res = resolve_eostage_cli_status_with_appimage(
            Some(&deb_exe),
            &[],
            Some(appimage_file.as_os_str()),
            Some(mount_root.as_os_str()),
        );
        assert!(deb_res.found);
        assert_eq!(deb_res.source, "bundled_current_exe");
        assert_eq!(deb_res.path, display_clean_path(&deb_exe));

        // 4. Invalid APPIMAGE values (untrimmed whitespace, control chars, relative, missing,
        // non-executable on Unix) safely fall back to current_exe.
        let padded = format!(" {} ", appimage_file.display());
        let with_tab = format!("{}\t", appimage_file.display());
        let with_esc = format!("{}\x1b", appimage_file.display());
        for bad in [
            "relative/EOStage.AppImage",
            "/nonexistent/EOStage.AppImage",
            "/tmp/bad\nline.AppImage",
            padded.as_str(),
            with_tab.as_str(),
            with_esc.as_str(),
        ] {
            let fallback = resolve_eostage_cli_status_with_appimage(
                Some(&ephemeral_exe),
                &[],
                Some(std::ffi::OsStr::new(bad)),
                None,
            );
            assert!(fallback.found);
            assert_eq!(
                fallback.source, "bundled_current_exe",
                "bad APPIMAGE must fall back: {bad:?}"
            );
            assert_eq!(fallback.path, display_clean_path(&ephemeral_exe));
        }
        #[cfg(unix)]
        {
            let non_exec_res = resolve_eostage_cli_status_with_appimage(
                Some(&ephemeral_exe),
                &[],
                Some(non_exec_appimage.as_os_str()),
                None,
            );
            assert_eq!(non_exec_res.source, "bundled_current_exe");
            assert_eq!(non_exec_res.path, display_clean_path(&ephemeral_exe));
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
