//! ACP v1 client state machine: initialize -> session/new -> prompt -> cancel -> shutdown.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, Mutex as AsyncMutex, Notify};
use tokio::time::timeout;

use crate::process::{spawn_acp_process, AcpChildGuard, AcpKillHandle, AcpProcessSpec};
use crate::protocol::{
    ClientCapabilities, ContentBlock, InitializeRequest, InitializeResponse, JsonRpcId,
    JsonRpcMessage, McpServerConfig, PeerInfo, QuestionResponse, RequestPermissionResponse,
    SessionCancelNotification, SessionLoadRequest, SessionLoadResponse, SessionNewRequest,
    SessionNewResponse, SessionPromptRequest, SessionPromptResponse, SessionSetModelRequest,
    SessionSetModelResponse, SessionUpdateNotification, ACP_PROTOCOL_VERSION,
    JSON_RPC_METHOD_NOT_FOUND,
};
use crate::transport::{AcpTransport, InboundRequest};
use crate::{strip_verbatim_prefix, AcpError, AcpResult};

pub const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(15);
pub const SESSION_NEW_TIMEOUT: Duration = Duration::from_secs(20);
pub const SESSION_LOAD_TIMEOUT: Duration = Duration::from_secs(20);
pub const SET_MODEL_TIMEOUT: Duration = Duration::from_secs(10);
pub const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);
pub const PROMPT_DEFAULT_TIMEOUT: Duration = Duration::from_secs(3_600);

pub fn validate_session_cwd(cwd: &Path) -> AcpResult<String> {
    if !cwd.is_absolute() {
        return Err(AcpError::InvalidCwd("cwd must be absolute".into()));
    }
    let canonical = strip_verbatim_prefix(
        &std::fs::canonicalize(cwd).map_err(|e| AcpError::InvalidCwd(e.to_string()))?,
    );
    if !canonical.is_dir() || canonical.parent().is_none() {
        return Err(AcpError::InvalidCwd(
            "cwd must be a non-root directory".into(),
        ));
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    if home
        .and_then(|h| std::fs::canonicalize(h).ok())
        .map(|h| strip_verbatim_prefix(&h))
        .is_some_and(|h| canonical == h)
    {
        return Err(AcpError::InvalidCwd("cwd must not be user home".into()));
    }
    canonical
        .to_str()
        .map(ToOwned::to_owned)
        .ok_or_else(|| AcpError::InvalidCwd("non-UTF-8 cwd".into()))
}

struct InFlightPromptGuard {
    counts: Arc<StdMutex<HashMap<String, usize>>>,
    session_id: String,
    settled: Arc<Notify>,
}

impl InFlightPromptGuard {
    fn enter(
        counts: &Arc<StdMutex<HashMap<String, usize>>>,
        settled: &Arc<Notify>,
        session_id: &str,
    ) -> Self {
        {
            let mut g = counts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *g.entry(session_id.to_owned()).or_insert(0) += 1;
        }
        Self {
            counts: Arc::clone(counts),
            session_id: session_id.to_owned(),
            settled: Arc::clone(settled),
        }
    }
}

impl Drop for InFlightPromptGuard {
    fn drop(&mut self) {
        let became_zero = {
            let mut g = self
                .counts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(count) = g.get_mut(&self.session_id) {
                if *count <= 1 {
                    g.remove(&self.session_id);
                    true
                } else {
                    *count -= 1;
                    false
                }
            } else {
                false
            }
        };
        if became_zero {
            self.settled.notify_waiters();
        }
    }
}

pub struct AcpClient {
    process: AsyncMutex<AcpChildGuard>,
    kill_handle: AcpKillHandle,
    transport: AcpTransport,
    initialized: bool,
    in_flight_prompts: Arc<StdMutex<HashMap<String, usize>>>,
    prompt_settled: Arc<Notify>,
}

const _: () = {
    fn assert_send_sync<T: Send + Sync>() {}
    fn check() {
        assert_send_sync::<AcpClient>();
    }
    let _ = check;
};

impl AcpClient {
    pub fn spawn(
        spec: &AcpProcessSpec,
    ) -> AcpResult<(
        Self,
        mpsc::Receiver<SessionUpdateNotification>,
        mpsc::Receiver<InboundRequest>,
    )> {
        let mut process = spawn_acp_process(spec)?;
        let kill_handle = process.kill_handle();
        let (stdin, stdout, stderr) = process.take_stdio()?;
        let (transport, update_rx, inbound_rx) = AcpTransport::start(stdin, stdout, stderr);
        Ok((
            Self {
                process: AsyncMutex::new(process),
                kill_handle,
                transport,
                initialized: false,
                in_flight_prompts: Arc::new(StdMutex::new(HashMap::new())),
                prompt_settled: Arc::new(Notify::new()),
            },
            update_rx,
            inbound_rx,
        ))
    }

    pub async fn initialize(&mut self, version: &str) -> AcpResult<InitializeResponse> {
        self.initialize_with_timeout(version, INITIALIZE_TIMEOUT)
            .await
    }

    pub async fn initialize_with_timeout(
        &mut self,
        version: &str,
        wait_timeout: Duration,
    ) -> AcpResult<InitializeResponse> {
        let req = InitializeRequest {
            protocol_version: ACP_PROTOCOL_VERSION,
            client_capabilities: ClientCapabilities::default(),
            client_info: PeerInfo {
                name: "EOStage".into(),
                version: Some(version.into()),
            },
        };
        let raw = self
            .transport
            .send_request("initialize", Some(serde_json::to_value(req)?), wait_timeout)
            .await?;
        let resp: InitializeResponse = serde_json::from_value(raw)?;
        if resp.protocol_version != ACP_PROTOCOL_VERSION {
            return Err(AcpError::Protocol(format!(
                "unsupported ACP protocol version {}, expected {}",
                resp.protocol_version, ACP_PROTOCOL_VERSION
            )));
        }
        self.initialized = true;
        Ok(resp)
    }

    pub async fn session_new(
        &mut self,
        cwd: &Path,
        mcp_servers: Vec<McpServerConfig>,
    ) -> AcpResult<SessionNewResponse> {
        if !self.initialized {
            return Err(AcpError::InvalidState("initialize required".into()));
        }
        let req = SessionNewRequest {
            cwd: validate_session_cwd(cwd)?,
            mcp_servers,
        };
        let raw = self
            .transport
            .send_request(
                "session/new",
                Some(serde_json::to_value(req)?),
                SESSION_NEW_TIMEOUT,
            )
            .await?;
        Ok(serde_json::from_value(raw)?)
    }

    pub async fn session_load(
        &mut self,
        session_id: &str,
        cwd: &Path,
        mcp_servers: Vec<McpServerConfig>,
    ) -> AcpResult<SessionLoadResponse> {
        if !self.initialized {
            return Err(AcpError::InvalidState("initialize required".into()));
        }
        let req = SessionLoadRequest {
            session_id: session_id.into(),
            cwd: validate_session_cwd(cwd)?,
            mcp_servers,
        };
        let raw = self
            .transport
            .send_request(
                "session/load",
                Some(serde_json::to_value(req)?),
                SESSION_LOAD_TIMEOUT,
            )
            .await?;
        if raw.is_null() {
            return Ok(SessionLoadResponse {
                session_id: Some(session_id.into()),
                ..Default::default()
            });
        }
        Ok(serde_json::from_value(raw)?)
    }

    pub async fn set_session_model(
        &self,
        session_id: &str,
        model_id: &str,
    ) -> AcpResult<SessionSetModelResponse> {
        if !self.initialized {
            return Err(AcpError::InvalidState("initialize required".into()));
        }
        let trimmed = model_id.trim();
        if trimmed.is_empty() || trimmed.len() > 256 || trimmed.chars().any(char::is_control) {
            return Err(AcpError::Protocol("invalid model_id".into()));
        }
        let req = SessionSetModelRequest {
            session_id: session_id.into(),
            model_id: trimmed.into(),
        };
        let raw = match self
            .transport
            .send_request(
                "session/set_model",
                Some(serde_json::to_value(req)?),
                SET_MODEL_TIMEOUT,
            )
            .await
        {
            Ok(v) => v,
            Err(AcpError::Rpc {
                code: JSON_RPC_METHOD_NOT_FOUND,
                ..
            }) => {
                return Err(AcpError::Protocol(
                    "adapter does not support session/set_model".into(),
                ));
            }
            Err(e) => return Err(e),
        };
        if raw.is_null() {
            return Ok(SessionSetModelResponse {
                current_model_id: Some(trimmed.into()),
                ..Default::default()
            });
        }
        let mut resp: SessionSetModelResponse = serde_json::from_value(raw)?;
        if resp.current_model_id.is_none() {
            resp.current_model_id = Some(trimmed.into());
        }
        Ok(resp)
    }

    pub async fn prompt(
        &self,
        session_id: &str,
        text: impl Into<String>,
    ) -> AcpResult<SessionPromptResponse> {
        if !self.initialized {
            return Err(AcpError::InvalidState("initialize required".into()));
        }
        let _guard =
            InFlightPromptGuard::enter(&self.in_flight_prompts, &self.prompt_settled, session_id);
        let req = SessionPromptRequest {
            session_id: session_id.into(),
            prompt: vec![ContentBlock::Text { text: text.into() }],
        };
        let raw = self
            .transport
            .send_request(
                "session/prompt",
                Some(serde_json::to_value(req)?),
                PROMPT_DEFAULT_TIMEOUT,
            )
            .await?;
        Ok(serde_json::from_value(raw)?)
    }

    pub async fn cancel(&self, session_id: &str) -> AcpResult<()> {
        self.cancel_with_timeout(session_id, CANCEL_TIMEOUT).await
    }

    pub async fn cancel_with_timeout(
        &self,
        session_id: &str,
        wait_timeout: Duration,
    ) -> AcpResult<()> {
        let deadline = Instant::now() + wait_timeout;
        let params = serde_json::to_value(SessionCancelNotification {
            session_id: session_id.into(),
        })?;
        if !matches!(
            timeout(
                wait_timeout,
                self.transport
                    .send_notification("session/cancel", Some(params)),
            )
            .await,
            Ok(Ok(()))
        ) {
            self.process.lock().await.terminate_gracefully().await;
            return Err(AcpError::Cancelled);
        }

        while self.has_in_flight_prompt(session_id) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.process.lock().await.terminate_gracefully().await;
                return Err(AcpError::Cancelled);
            }
            let notified = self.prompt_settled.notified();
            if !self.has_in_flight_prompt(session_id) {
                break;
            }
            if timeout(remaining, notified).await.is_err() {
                self.process.lock().await.terminate_gracefully().await;
                return Err(AcpError::Cancelled);
            }
        }
        Ok(())
    }

    fn has_in_flight_prompt(&self, session_id: &str) -> bool {
        let g = self
            .in_flight_prompts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        g.get(session_id).copied().unwrap_or(0) > 0
    }

    pub async fn respond_permission(
        &self,
        id: JsonRpcId,
        resp: &RequestPermissionResponse,
    ) -> AcpResult<()> {
        self.transport
            .send_response(&JsonRpcMessage::response_ok(
                id,
                serde_json::to_value(resp)?,
            ))
            .await
    }

    pub async fn respond_question(&self, id: JsonRpcId, resp: &QuestionResponse) -> AcpResult<()> {
        self.transport
            .send_response(&JsonRpcMessage::response_ok(
                id,
                serde_json::to_value(resp)?,
            ))
            .await
    }

    pub fn stderr_snapshot(&self) -> String {
        self.transport.stderr_snapshot()
    }

    pub fn dropped_updates(&self) -> u64 {
        self.transport.dropped_updates()
    }

    /// Gracefully terminates the child process tree (`SIGTERM` -> `SIGKILL` ->
    /// `wait()`) without requiring exclusive ownership of the `AcpClient`.
    pub async fn shutdown_shared(&self) -> AcpResult<()> {
        self.process.lock().await.terminate_gracefully().await;
        Ok(())
    }

    /// Synchronously kills the child process tree (Unix process group or
    /// Windows Job Object). Safe to call from synchronous app-exit hooks even
    /// if another async task holds the process mutex.
    pub fn force_kill_sync(&self) {
        self.kill_handle.kill_process_tree_sync();
        if let Ok(mut guard) = self.process.try_lock() {
            guard.terminate_immediately();
        }
    }

    pub async fn shutdown(self) -> AcpResult<()> {
        self.process.into_inner().terminate_gracefully().await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_flight_prompt_guard_tracks_sessions_independently() {
        let counts = Arc::new(StdMutex::new(HashMap::new()));
        let settled = Arc::new(Notify::new());

        let guard_a = InFlightPromptGuard::enter(&counts, &settled, "sess-a");
        let _guard_b = InFlightPromptGuard::enter(&counts, &settled, "sess-b");

        assert_eq!(counts.lock().unwrap().get("sess-a").copied(), Some(1));
        assert_eq!(counts.lock().unwrap().get("sess-b").copied(), Some(1));

        drop(guard_a);
        assert_eq!(counts.lock().unwrap().get("sess-a").copied(), None);
        assert_eq!(counts.lock().unwrap().get("sess-b").copied(), Some(1));
    }

    #[tokio::test]
    async fn mock_session_models_set_model_and_unsupported_fallback() {
        let python_bin = if cfg!(windows) { "python" } else { "python3" };
        if std::process::Command::new(python_bin)
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let tmp = tempfile::tempdir().expect("tempdir");
        let script = tmp.path().join("mock_models_agent.py");
        let py = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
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
                "agentInfo": {"name": "mock-models", "version": "1.0.0"},
                "authMethods": []
            }
        })
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "sessionId": "m-sess-1",
                "models": {
                    "currentModelId": "model-a",
                    "availableModels": [
                        {"modelId": "model-a", "name": "Model A"},
                        {"modelId": "model-b", "name": "Model B"}
                    ]
                }
            }
        })
    elif method == "session/load":
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "sessionId": params.get("sessionId"),
                "currentModelId": "model-b",
                "availableModels": [{"modelId": "model-b", "name": "Model B"}]
            }
        })
    elif method == "session/set_model":
        if params.get("modelId") == "unsupported":
            send({
                "jsonrpc": "2.0",
                "id": mid,
                "error": {"code": -32601, "message": "Method not found"}
            })
        else:
            send({
                "jsonrpc": "2.0",
                "id": mid,
                "result": {"currentModelId": params.get("modelId")}
            })
"#;
        std::fs::write(&script, py).unwrap();

        let spec = AcpProcessSpec::new(python_bin, vec![script.display().to_string()]);
        let (mut client, _upd, _inb) = AcpClient::spawn(&spec).expect("spawn mock agent");
        let init = client.initialize("1").await.expect("initialize");
        assert!(init.agent_capabilities.load_session);

        let new_resp = client
            .session_new(tmp.path(), vec![])
            .await
            .expect("session/new");
        let models = new_resp.normalized_models().expect("models");
        assert_eq!(models.current_model_id.as_deref(), Some("model-a"));
        assert_eq!(models.available_models.len(), 2);

        let set_ok = client
            .set_session_model(&new_resp.session_id, "model-b")
            .await
            .expect("session/set_model");
        assert_eq!(set_ok.current_model_id.as_deref(), Some("model-b"));

        let set_err = client
            .set_session_model(&new_resp.session_id, "unsupported")
            .await
            .unwrap_err();
        assert!(
            set_err
                .to_string()
                .contains("does not support session/set_model"),
            "unexpected error: {set_err}"
        );

        let load_resp = client
            .session_load("m-sess-1", tmp.path(), vec![])
            .await
            .expect("session/load");
        assert_eq!(
            load_resp
                .normalized_models()
                .unwrap()
                .current_model_id
                .as_deref(),
            Some("model-b")
        );

        client.shutdown().await.expect("shutdown");
    }
}
