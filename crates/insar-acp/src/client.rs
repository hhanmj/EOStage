//! ACP v1 client state machine: initialize -> session/new -> prompt -> cancel -> shutdown.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, Mutex as AsyncMutex, Notify};
use tokio::time::timeout;

use crate::process::{spawn_acp_process, AcpChildGuard, AcpProcessSpec};
use crate::protocol::{
    ClientCapabilities, ContentBlock, InitializeRequest, InitializeResponse, JsonRpcId,
    JsonRpcMessage, McpServerConfig, PeerInfo, RequestPermissionResponse,
    SessionCancelNotification, SessionNewRequest, SessionNewResponse, SessionPromptRequest,
    SessionPromptResponse, SessionUpdateNotification, ACP_PROTOCOL_VERSION,
};
use crate::transport::{AcpTransport, InboundRequest};
use crate::{strip_verbatim_prefix, AcpError, AcpResult};

pub const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(15);
pub const SESSION_NEW_TIMEOUT: Duration = Duration::from_secs(20);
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
    counter: Arc<AtomicUsize>,
    settled: Arc<Notify>,
}

impl InFlightPromptGuard {
    fn enter(counter: &Arc<AtomicUsize>, settled: &Arc<Notify>) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self {
            counter: Arc::clone(counter),
            settled: Arc::clone(settled),
        }
    }
}

impl Drop for InFlightPromptGuard {
    fn drop(&mut self) {
        if self.counter.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.settled.notify_waiters();
        }
    }
}

pub struct AcpClient {
    process: AsyncMutex<AcpChildGuard>,
    transport: AcpTransport,
    initialized: bool,
    in_flight_prompts: Arc<AtomicUsize>,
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
        let (stdin, stdout, stderr) = process.take_stdio()?;
        let (transport, update_rx, inbound_rx) = AcpTransport::start(stdin, stdout, stderr);
        Ok((
            Self {
                process: AsyncMutex::new(process),
                transport,
                initialized: false,
                in_flight_prompts: Arc::new(AtomicUsize::new(0)),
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

    pub async fn prompt(
        &self,
        session_id: &str,
        text: impl Into<String>,
    ) -> AcpResult<SessionPromptResponse> {
        if !self.initialized {
            return Err(AcpError::InvalidState("initialize required".into()));
        }
        let _guard = InFlightPromptGuard::enter(&self.in_flight_prompts, &self.prompt_settled);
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

        while self.in_flight_prompts.load(Ordering::Acquire) > 0 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.process.lock().await.terminate_gracefully().await;
                return Err(AcpError::Cancelled);
            }
            let notified = self.prompt_settled.notified();
            if self.in_flight_prompts.load(Ordering::Acquire) == 0 {
                break;
            }
            if timeout(remaining, notified).await.is_err() {
                self.process.lock().await.terminate_gracefully().await;
                return Err(AcpError::Cancelled);
            }
        }
        Ok(())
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

    pub fn stderr_snapshot(&self) -> String {
        self.transport.stderr_snapshot()
    }

    pub fn dropped_updates(&self) -> u64 {
        self.transport.dropped_updates()
    }

    pub async fn shutdown(self) -> AcpResult<()> {
        self.process.into_inner().terminate_gracefully().await;
        Ok(())
    }
}
