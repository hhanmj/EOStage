//! ACP v1 client state machine: initialize -> session/new -> prompt -> cancel -> shutdown.

use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::process::{spawn_acp_process, AcpChildGuard, AcpProcessSpec};
use crate::protocol::{
    ClientCapabilities, ContentBlock, InitializeRequest, InitializeResponse, JsonRpcId,
    JsonRpcMessage, McpServerConfig, PeerInfo, RequestPermissionResponse,
    SessionCancelNotification, SessionNewRequest, SessionNewResponse, SessionPromptRequest,
    SessionPromptResponse, SessionUpdateNotification, ACP_PROTOCOL_VERSION,
};
use crate::transport::{AcpTransport, InboundRequest};
use crate::{AcpError, AcpResult};

pub const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(15);
pub const SESSION_NEW_TIMEOUT: Duration = Duration::from_secs(20);
pub const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);
pub const PROMPT_DEFAULT_TIMEOUT: Duration = Duration::from_secs(3_600);

pub fn validate_session_cwd(cwd: &Path) -> AcpResult<String> {
    if !cwd.is_absolute() {
        return Err(AcpError::InvalidCwd("cwd must be absolute".into()));
    }
    let canonical = std::fs::canonicalize(cwd).map_err(|e| AcpError::InvalidCwd(e.to_string()))?;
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
        .is_some_and(|h| canonical == h)
    {
        return Err(AcpError::InvalidCwd("cwd must not be user home".into()));
    }
    canonical
        .to_str()
        .map(ToOwned::to_owned)
        .ok_or_else(|| AcpError::InvalidCwd("non-UTF-8 cwd".into()))
}

pub struct AcpClient {
    process: AcpChildGuard,
    transport: AcpTransport,
    initialized: bool,
}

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
                process,
                transport,
                initialized: false,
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

    pub async fn cancel(&mut self, session_id: &str) -> AcpResult<()> {
        let params = serde_json::to_value(SessionCancelNotification {
            session_id: session_id.into(),
        })?;
        match timeout(
            CANCEL_TIMEOUT,
            self.transport
                .send_notification("session/cancel", Some(params)),
        )
        .await
        {
            Ok(Ok(())) => Ok(()),
            _ => {
                self.process.terminate_gracefully().await;
                Err(AcpError::Cancelled)
            }
        }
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

    pub async fn shutdown(mut self) -> AcpResult<()> {
        self.process.terminate_gracefully().await;
        Ok(())
    }
}
