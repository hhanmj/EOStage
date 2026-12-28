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
    build_deterministic_search_dirs, discover_builtin_adapters, join_search_dirs_as_path,
    probe_adapter_with_fallback, probe_discovered_adapter, resolve_windows_cmd_launch,
    AcpHealthStatus,
};
use insar_acp::permission_bridge::{
    evaluate_permission, validate_selected_option, PendingPermissionGuard, PermissionDecision,
    PermissionEvaluationContext, PermissionMode,
};
use insar_acp::process::AcpProcessSpec;
use insar_acp::protocol::{
    McpServerConfig, NameValue, PermissionOptionKind, RequestPermissionParams,
    RequestPermissionResponse, SessionUpdate,
};
use insar_agent::data_uri::DataURI;
use insar_agent::session::StoreAccess;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::Manager;
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;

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
const DEFAULT_PROBE_TIMEOUT_MS: u64 = 12_000;
const MAX_PROBE_TIMEOUT_MS: u64 = 60_000;
const LOOPBACK_IPV4: &str = "127.0.0.1";

static SESSION_SEQ: AtomicU64 = AtomicU64::new(1);
static PERM_SEQ: AtomicU64 = AtomicU64::new(1);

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
}

// ---------------------------------------------------------------------------
// Session State & Pending Permission Bridge
// ---------------------------------------------------------------------------

enum PendingPermissionEntry {
    Acp {
        guard: PendingPermissionGuard,
        params: Box<RequestPermissionParams>,
    },
    Mcp {
        tx: std::sync::mpsc::Sender<McpConfirmOutcome>,
    },
}

struct AcpActiveSession {
    session_id: String,
    agent_session_id: String,
    client: Arc<AcpClient>,
    mcp_server: StdMutex<Option<McpLoopbackServer>>,
    closed: Arc<AtomicBool>,
    pending_permissions: Arc<StdMutex<HashMap<String, PendingPermissionEntry>>>,
    update_task: StdMutex<Option<JoinHandle<()>>>,
    inbound_task: StdMutex<Option<JoinHandle<()>>>,
}

impl AcpActiveSession {
    fn abort_background_tasks(&self) {
        // Atomically mark session closed under the pending_permissions lock BEFORE
        // draining or tearing down so late MCP/ACP callbacks immediately reject
        // without inserting into pending_permissions or emitting ghost UI events.
        let drained: Vec<PendingPermissionEntry> = {
            let mut map = self
                .pending_permissions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.closed.store(true, Ordering::Release);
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
        for entry in drained {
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

/// Manages active local ACP agent sessions and their bound MCP loopback servers.
pub struct AcpSessionManager {
    sessions: AsyncMutex<HashMap<String, Arc<AcpActiveSession>>>,
    /// Mirrors active session handles for synchronous shutdown in `CloseRequested`/`Drop`.
    sync_registry: StdMutex<HashMap<String, Arc<AcpActiveSession>>>,
    /// Caches winning `(program, args)` from `probe_adapter` (preserving e.g. Gemini CLI
    /// `legacy_args` fallback across `probe_adapter` -> `start_session`).
    probed_launches: StdMutex<HashMap<AcpAdapterId, (PathBuf, Vec<String>)>>,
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
            probed_launches: StdMutex::new(HashMap::new()),
        }
    }

    pub fn discover_adapters(&self) -> Vec<AcpDiscoveredAdapterDto> {
        let search_dirs = current_search_dirs();
        let specs = builtin_adapters();
        discover_builtin_adapters(&search_dirs)
            .into_iter()
            .map(|d| {
                let display_name = specs
                    .iter()
                    .find(|s| s.id == d.adapter_id)
                    .map(|s| s.display_name.to_string())
                    .unwrap_or_else(|| format!("{:?}", d.adapter_id));
                AcpDiscoveredAdapterDto {
                    adapter_id: d.adapter_id,
                    display_name,
                    status: d.status,
                    executable: d.executable.map(|p| display_clean_path(&p)),
                    args: d.args,
                    shim_path: d.shim_path.map(|p| display_clean_path(&p)),
                    detail: d.detail,
                }
            })
            .collect()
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

        let (mut client, mut update_rx, mut inbound_rx) = AcpClient::spawn(&proc_spec)
            .map_err(|e| format!("failed to spawn ACP agent process: {e}"))?;

        let init_resp = match client.initialize(ACP_PROTOCOL_VERSION).await {
            Ok(resp) => resp,
            Err(e) => {
                let _ = client.shutdown().await;
                return Err(format!("ACP initialize failed: {e}"));
            }
        };

        let session_id = format!("acp-sess-{}", SESSION_SEQ.fetch_add(1, Ordering::Relaxed));
        let closed_flag = Arc::new(AtomicBool::new(false));
        let pending_permissions: Arc<StdMutex<HashMap<String, PendingPermissionEntry>>> =
            Arc::new(StdMutex::new(HashMap::new()));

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
        let client_arc = Arc::new(client);

        // Background task 1: forward session/update -> acp:session-update
        let sid_upd = session_id.clone();
        let agent_sid_upd = agent_session_id.clone();
        let sink_upd = Arc::clone(&sink);
        let update_task = tokio::spawn(async move {
            while let Some(notif) = update_rx.recv().await {
                if notif.session_id != agent_sid_upd {
                    continue;
                }
                sink_upd.emit_session_update(AcpSessionUpdateEvent {
                    session_id: sid_upd.clone(),
                    agent_session_id: agent_sid_upd.clone(),
                    update: notif.update,
                });
            }
        });

        // Background task 2: handle inbound session/request_permission
        let sid_perm = session_id.clone();
        let ws_perm = validated_ws.clone();
        let zone_r_perm = zone_r_roots;
        let mode_perm = req.permission_mode;
        let client_perm = Arc::clone(&client_arc);
        let pending_perm = Arc::clone(&pending_permissions);
        let closed_perm = Arc::clone(&closed_flag);
        let sink_perm = Arc::clone(&sink);
        let inbound_task = tokio::spawn(async move {
            while let Some(inbound) = inbound_rx.recv().await {
                if inbound.method != "session/request_permission" {
                    continue;
                }
                let params: RequestPermissionParams = match serde_json::from_value(inbound.params) {
                    Ok(p) => p,
                    Err(_) => {
                        let _ = client_perm
                            .respond_permission(inbound.id, &RequestPermissionResponse::cancelled())
                            .await;
                        continue;
                    }
                };
                let ctx = PermissionEvaluationContext {
                    workspace_root: ws_perm.clone(),
                    zone_r_roots: zone_r_perm.clone(),
                    estimated_bytes: None,
                };
                match evaluate_permission(mode_perm, &params, &ctx) {
                    PermissionDecision::AutoAllow { response } => {
                        let _ = client_perm.respond_permission(inbound.id, &response).await;
                    }
                    PermissionDecision::RequireConfirmCard { card } => {
                        let req_id = format!(
                            "acp-perm-{}-{}",
                            sid_perm,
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
                            if closed_perm.load(Ordering::Acquire) {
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

                        sink_perm.emit_permission_request(AcpPermissionRequestEvent {
                            session_id: sid_perm.clone(),
                            request_id: req_id.clone(),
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

                        let client_reply = Arc::clone(&client_perm);
                        let rpc_id = inbound.id;
                        tokio::spawn(async move {
                            let response = match rx.await {
                                Ok(resp) => resp,
                                Err(_) => RequestPermissionResponse::cancelled(),
                            };
                            let _ = client_reply.respond_permission(rpc_id, &response).await;
                        });
                    }
                }
            }
        });

        let active = Arc::new(AcpActiveSession {
            session_id: session_id.clone(),
            agent_session_id: agent_session_id.clone(),
            client: client_arc,
            mcp_server: StdMutex::new(mcp_server_opt),
            closed: closed_flag,
            pending_permissions,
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

        let resp = session
            .client
            .prompt(&session.agent_session_id, req.text)
            .await
            .map_err(|e| format!("ACP session/prompt failed: {e}"))?;

        Ok(AcpSessionPromptResponse {
            session_id: session.session_id.clone(),
            stop_reason: resp.stop_reason,
        })
    }

    pub async fn cancel(&self, req: AcpSessionCancelRequest) -> Result<(), String> {
        let session = {
            let map = self.sessions.lock().await;
            map.get(&req.session_id).cloned()
        }
        .ok_or_else(|| format!("ACP session '{}' not found", req.session_id))?;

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
// Helper Functions (Token, Windows path/shim handling, MCP config injection)
// ---------------------------------------------------------------------------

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

fn resolve_workspace_zone_r_roots(app: &tauri::AppHandle, workspace_root: &Path) -> Vec<PathBuf> {
    let target_canon =
        std::fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf());
    let Some(host) = app.try_state::<AgentHostState>() else {
        return Vec::new();
    };
    host.application()
        .with_store(|s| {
            let workspaces = s.list_workspaces(false).map_err(|e| e.to_string())?;
            let matched = workspaces
                .iter()
                .find(|ws| {
                    let candidate =
                        ws.root_dir
                            .as_deref()
                            .map(PathBuf::from)
                            .unwrap_or_else(|| {
                                let sr = Path::new(&ws.scratch_root);
                                sr.parent().unwrap_or(sr).to_path_buf()
                            });
                    std::fs::canonicalize(&candidate).unwrap_or(candidate) == target_canon
                })
                .or_else(|| workspaces.iter().find(|ws| ws.is_default));
            let Some(ws) = matched else {
                return Ok::<Vec<PathBuf>, String>(Vec::new());
            };
            let mounts = s
                .list_workspace_mounts(&ws.workspace_id)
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

fn resolve_eostage_cli_command() -> String {
    let bin_name = if cfg!(windows) {
        "eostage-cli.exe"
    } else {
        "eostage-cli"
    };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = strip_windows_verbatim_prefix(&dir.join(bin_name));
            if sibling.is_file() {
                return sibling.display().to_string();
            }
        }
    }
    bin_name.to_string()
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

// ---------------------------------------------------------------------------
// 7 Tauri Commands (registered in src-tauri/src/lib.rs)
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn acp_discover_adapters(
    window: tauri::WebviewWindow,
    manager: tauri::State<'_, AcpSessionManager>,
) -> Result<Vec<AcpDiscoveredAdapterDto>, ShellError> {
    validate_application_window(&window)?;
    Ok(manager.discover_adapters())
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
pub async fn acp_session_start(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    manager: tauri::State<'_, AcpSessionManager>,
    request: AcpSessionStartRequest,
) -> Result<AcpSessionStartResponse, ShellError> {
    validate_application_window(&window)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use insar_acp::protocol::PermissionOptionKind;
    use serde_json::Map;

    struct RecordingSink {
        updates: StdMutex<Vec<AcpSessionUpdateEvent>>,
        permissions: StdMutex<Vec<AcpPermissionRequestEvent>>,
    }

    impl RecordingSink {
        fn new() -> Self {
            Self {
                updates: StdMutex::new(Vec::new()),
                permissions: StdMutex::new(Vec::new()),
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
        ok = (
            init_res["result"]["protocolVersion"] == "2025-03-26"
            and len(list_res["result"]["tools"]) == 10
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

    fn which_python(name: &str) -> PathBuf {
        let dirs = current_search_dirs();
        insar_acp::discovery::find_binary_in_dirs(name, &dirs)
            .unwrap_or_else(|| PathBuf::from(name))
    }
}
