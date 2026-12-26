//! Headless Control Plane transport protocol contract (`eostage.control-plane.v1`).
//!
//! Pure-Rust, zero-new-dependency typed JSON-RPC 2.0 request/response envelopes,
//! Server-Sent Events (SSE) run event frames, local-first loopback bind policy,
//! and constant-time bearer-token authentication preparing for headless daemon
//! execution (`eostage-agentd`).

use std::fmt;
use std::net::IpAddr;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::compute_target::{
    ComputeExecutionPlan, ComputeJobRequirements, ComputeJobSpec, ComputeJobState,
    ComputeTargetCapabilities, TargetRecommendation,
};

pub const CONTROL_PLANE_PROTOCOL_VERSION: &str = "eostage.control-plane.v1";
pub const JSON_RPC_VERSION: &str = "2.0";
pub const DEFAULT_BIND_HOST: &str = "127.0.0.1";
pub const DEFAULT_BIND_PORT: u16 = 38_741;
pub const MIN_BEARER_TOKEN_BYTES: usize = 32;

// Standard JSON-RPC 2.0 & Control Plane error codes
pub const JSON_RPC_PARSE_ERROR: i32 = -32_700;
pub const JSON_RPC_INVALID_REQUEST: i32 = -32_600;
pub const JSON_RPC_METHOD_NOT_FOUND: i32 = -32_601;
pub const JSON_RPC_INVALID_PARAMS: i32 = -32_602;
pub const JSON_RPC_INTERNAL_ERROR: i32 = -32_603;
pub const CONTROL_PLANE_UNAUTHORIZED: i32 = -32_001;
pub const CONTROL_PLANE_TARGET_NOT_FOUND: i32 = -32_002;
pub const CONTROL_PLANE_VALIDATION_FAILED: i32 = -32_003;
pub const CONTROL_PLANE_JOB_NOT_FOUND: i32 = -32_004;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ControlPlaneProtocolError {
    #[error("bind host '{host}' is non-loopback and requires explicit allow_non_loopback opt-in")]
    NonLoopbackBindDenied { host: String },
    #[error("invalid bind configuration: {0}")]
    InvalidBindConfig(String),
    #[error("invalid bearer token configuration: {0}")]
    InvalidBearerToken(String),
    #[error("authentication failed: {0}")]
    Unauthorized(String),
    #[error("invalid JSON-RPC envelope: {0}")]
    InvalidEnvelope(String),
    #[error("invalid SSE frame: {0}")]
    InvalidSseFrame(String),
}

// ---------------------------------------------------------------------------
// Local-First Loopback Bind Policy
// ---------------------------------------------------------------------------

/// Controls the network bind address of the headless control plane.
/// Defaults strictly to `127.0.0.1:38741` with `allow_non_loopback = false`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlPlaneBindPolicy {
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub allow_non_loopback: bool,
}

impl Default for ControlPlaneBindPolicy {
    fn default() -> Self {
        Self {
            host: DEFAULT_BIND_HOST.to_owned(),
            port: DEFAULT_BIND_PORT,
            allow_non_loopback: false,
        }
    }
}

/// Returns `true` when `host` resolves strictly to a loopback address.
pub fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim();
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    if unbracketed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    unbracketed
        .parse::<IpAddr>()
        .is_ok_and(IpAddr::is_loopback)
}

impl ControlPlaneBindPolicy {
    pub fn loopback(port: u16) -> Self {
        Self {
            host: DEFAULT_BIND_HOST.to_owned(),
            port,
            allow_non_loopback: false,
        }
    }

    pub fn validate(&self) -> Result<(), ControlPlaneProtocolError> {
        let host = self.host.trim();
        if host.is_empty() || host.chars().any(char::is_control) || host.contains(char::is_whitespace)
        {
            return Err(ControlPlaneProtocolError::InvalidBindConfig(
                "bind host is empty or contains invalid characters".to_owned(),
            ));
        }
        if self.port == 0 {
            return Err(ControlPlaneProtocolError::InvalidBindConfig(
                "bind port must be in 1..=65535".to_owned(),
            ));
        }
        if !is_loopback_host(host) && !self.allow_non_loopback {
            return Err(ControlPlaneProtocolError::NonLoopbackBindDenied {
                host: host.to_owned(),
            });
        }
        Ok(())
    }

    pub fn bind_addr(&self) -> String {
        let host = self.host.trim();
        if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]:{}", self.port)
        } else {
            format!("{host}:{}", self.port)
        }
    }
}

// ---------------------------------------------------------------------------
// Constant-Time Bearer-Token Auth Helper
// ---------------------------------------------------------------------------

/// Constant-time equality comparison for secret tokens using SHA-256 fixed-width
/// digests so neither content nor length leaks via timing side channels.
pub fn constant_time_token_eq(expected: &[u8], provided: &[u8]) -> bool {
    let expected_digest = Sha256::digest(expected);
    let provided_digest = Sha256::digest(provided);
    let mut diff: u8 = 0;
    for (a, b) in expected_digest.iter().zip(provided_digest.iter()) {
        diff |= a ^ b;
    }
    diff == 0 && expected.len() == provided.len()
}

/// Local-first bearer token authenticator with redacted debug formatting.
#[derive(Clone)]
pub struct BearerTokenAuth {
    token: String,
}

impl fmt::Debug for BearerTokenAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BearerTokenAuth")
            .field("token", &"<redacted>")
            .finish()
    }
}

impl BearerTokenAuth {
    pub fn new(token: impl Into<String>) -> Result<Self, ControlPlaneProtocolError> {
        let token = token.into();
        if token.len() < MIN_BEARER_TOKEN_BYTES {
            return Err(ControlPlaneProtocolError::InvalidBearerToken(format!(
                "bearer token must be at least {MIN_BEARER_TOKEN_BYTES} bytes"
            )));
        }
        if token.chars().any(char::is_control) || token.chars().any(char::is_whitespace) {
            return Err(ControlPlaneProtocolError::InvalidBearerToken(
                "bearer token must not contain whitespace or control characters".to_owned(),
            ));
        }
        Ok(Self { token })
    }

    pub fn verify_raw_token(&self, provided: &str) -> Result<(), ControlPlaneProtocolError> {
        if provided.is_empty()
            || provided.chars().any(char::is_control)
            || !constant_time_token_eq(self.token.as_bytes(), provided.as_bytes())
        {
            return Err(ControlPlaneProtocolError::Unauthorized(
                "invalid bearer token".to_owned(),
            ));
        }
        Ok(())
    }

    /// Validates an HTTP `Authorization` header of the form `Bearer <token>`.
    pub fn verify_authorization_header(
        &self,
        header_value: Option<&str>,
    ) -> Result<(), ControlPlaneProtocolError> {
        let raw = header_value.ok_or_else(|| {
            ControlPlaneProtocolError::Unauthorized("missing Authorization header".to_owned())
        })?;
        let Some((scheme, rest)) = raw.trim().split_once(' ') else {
            return Err(ControlPlaneProtocolError::Unauthorized(
                "Authorization header must use 'Bearer <token>' format".to_owned(),
            ));
        };
        if !scheme.eq_ignore_ascii_case("bearer") {
            return Err(ControlPlaneProtocolError::Unauthorized(
                "Authorization scheme must be Bearer".to_owned(),
            ));
        }
        let candidate = rest.trim();
        if candidate.contains(char::is_whitespace) {
            return Err(ControlPlaneProtocolError::Unauthorized(
                "malformed Bearer token".to_owned(),
            ));
        }
        self.verify_raw_token(candidate)
    }
}

// ---------------------------------------------------------------------------
// JSON-RPC 2.0 Typed Request / Response Envelopes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum JsonRpcId {
    Number(i64),
    String(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlPlaneMethod {
    HealthCheck,
    ListTargets,
    PlanComputeJob,
    SubmitComputeJob,
    PollComputeJob,
    CancelComputeJob,
    StreamRunEvents,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl JsonRpcError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub fn with_data(code: i32, message: impl Into<String>, data: Value) -> Self {
        Self {
            code,
            message: message.into(),
            data: Some(data),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HealthCheckParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthCheckResult {
    pub protocol_version: String,
    pub status: String,
    pub bind_addr: String,
    pub registered_targets: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ListTargetsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListTargetsResult {
    pub targets: Vec<ComputeTargetCapabilities>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanComputeJobParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    pub spec: ComputeJobSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requirements: Option<ComputeJobRequirements>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanComputeJobResult {
    pub plan: ComputeExecutionPlan,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommendation: Option<TargetRecommendation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitComputeJobParams {
    pub target_id: String,
    pub spec: ComputeJobSpec,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitComputeJobResult {
    pub job_id: String,
    pub target_id: String,
    pub state: ComputeJobState,
    pub plan: ComputeExecutionPlan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollComputeJobParams {
    pub job_id: String,
    pub target_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollComputeJobResult {
    pub job_id: String,
    pub target_id: String,
    pub state: ComputeJobState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelComputeJobParams {
    pub job_id: String,
    pub target_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelComputeJobResult {
    pub job_id: String,
    pub target_id: String,
    pub state: ComputeJobState,
    pub cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamRunEventsParams {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_event_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamRunEventsResult {
    pub run_id: String,
    pub stream_endpoint: String,
    pub protocol_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypedControlPlaneRequest {
    HealthCheck(HealthCheckParams),
    ListTargets(ListTargetsParams),
    PlanComputeJob(PlanComputeJobParams),
    SubmitComputeJob(SubmitComputeJobParams),
    PollComputeJob(PollComputeJobParams),
    CancelComputeJob(CancelComputeJobParams),
    StreamRunEvents(StreamRunEventsParams),
}

impl TypedControlPlaneRequest {
    pub fn method(&self) -> ControlPlaneMethod {
        match self {
            Self::HealthCheck(_) => ControlPlaneMethod::HealthCheck,
            Self::ListTargets(_) => ControlPlaneMethod::ListTargets,
            Self::PlanComputeJob(_) => ControlPlaneMethod::PlanComputeJob,
            Self::SubmitComputeJob(_) => ControlPlaneMethod::SubmitComputeJob,
            Self::PollComputeJob(_) => ControlPlaneMethod::PollComputeJob,
            Self::CancelComputeJob(_) => ControlPlaneMethod::CancelComputeJob,
            Self::StreamRunEvents(_) => ControlPlaneMethod::StreamRunEvents,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlPlaneRequest {
    pub jsonrpc: String,
    pub id: JsonRpcId,
    pub method: ControlPlaneMethod,
    #[serde(default)]
    pub params: Value,
}

impl ControlPlaneRequest {
    pub fn from_typed(
        id: JsonRpcId,
        req: &TypedControlPlaneRequest,
    ) -> Result<Self, serde_json::Error> {
        let params = match req {
            TypedControlPlaneRequest::HealthCheck(p) => serde_json::to_value(p)?,
            TypedControlPlaneRequest::ListTargets(p) => serde_json::to_value(p)?,
            TypedControlPlaneRequest::PlanComputeJob(p) => serde_json::to_value(p)?,
            TypedControlPlaneRequest::SubmitComputeJob(p) => serde_json::to_value(p)?,
            TypedControlPlaneRequest::PollComputeJob(p) => serde_json::to_value(p)?,
            TypedControlPlaneRequest::CancelComputeJob(p) => serde_json::to_value(p)?,
            TypedControlPlaneRequest::StreamRunEvents(p) => serde_json::to_value(p)?,
        };
        Ok(Self {
            jsonrpc: JSON_RPC_VERSION.to_owned(),
            id,
            method: req.method(),
            params,
        })
    }

    pub fn validate(&self) -> Result<(), ControlPlaneProtocolError> {
        if self.jsonrpc != JSON_RPC_VERSION {
            return Err(ControlPlaneProtocolError::InvalidEnvelope(format!(
                "expected jsonrpc '{JSON_RPC_VERSION}', got '{}'",
                self.jsonrpc
            )));
        }
        Ok(())
    }

    pub fn parse_typed(&self) -> Result<TypedControlPlaneRequest, JsonRpcError> {
        if let Err(err) = self.validate() {
            return Err(JsonRpcError::new(
                JSON_RPC_INVALID_REQUEST,
                err.to_string(),
            ));
        }
        let params_val = if self.params.is_null() {
            Value::Object(serde_json::Map::new())
        } else {
            self.params.clone()
        };
        let map_err =
            |err: serde_json::Error| JsonRpcError::new(JSON_RPC_INVALID_PARAMS, err.to_string());
        match self.method {
            ControlPlaneMethod::HealthCheck => Ok(TypedControlPlaneRequest::HealthCheck(
                serde_json::from_value(params_val).map_err(map_err)?,
            )),
            ControlPlaneMethod::ListTargets => Ok(TypedControlPlaneRequest::ListTargets(
                serde_json::from_value(params_val).map_err(map_err)?,
            )),
            ControlPlaneMethod::PlanComputeJob => Ok(TypedControlPlaneRequest::PlanComputeJob(
                serde_json::from_value(params_val).map_err(map_err)?,
            )),
            ControlPlaneMethod::SubmitComputeJob => Ok(TypedControlPlaneRequest::SubmitComputeJob(
                serde_json::from_value(params_val).map_err(map_err)?,
            )),
            ControlPlaneMethod::PollComputeJob => Ok(TypedControlPlaneRequest::PollComputeJob(
                serde_json::from_value(params_val).map_err(map_err)?,
            )),
            ControlPlaneMethod::CancelComputeJob => Ok(TypedControlPlaneRequest::CancelComputeJob(
                serde_json::from_value(params_val).map_err(map_err)?,
            )),
            ControlPlaneMethod::StreamRunEvents => Ok(TypedControlPlaneRequest::StreamRunEvents(
                serde_json::from_value(params_val).map_err(map_err)?,
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlPlaneResponse {
    pub jsonrpc: String,
    pub id: JsonRpcId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl ControlPlaneResponse {
    pub fn ok<T: Serialize>(id: JsonRpcId, result: &T) -> Result<Self, serde_json::Error> {
        Ok(Self {
            jsonrpc: JSON_RPC_VERSION.to_owned(),
            id,
            result: Some(serde_json::to_value(result)?),
            error: None,
        })
    }

    pub fn err(id: JsonRpcId, error: JsonRpcError) -> Self {
        Self {
            jsonrpc: JSON_RPC_VERSION.to_owned(),
            id,
            result: None,
            error: Some(error),
        }
    }

    pub fn validate(&self) -> Result<(), ControlPlaneProtocolError> {
        if self.jsonrpc != JSON_RPC_VERSION {
            return Err(ControlPlaneProtocolError::InvalidEnvelope(format!(
                "expected jsonrpc '{JSON_RPC_VERSION}', got '{}'",
                self.jsonrpc
            )));
        }
        match (&self.result, &self.error) {
            (Some(_), None) | (None, Some(_)) => Ok(()),
            (Some(_), Some(_)) => Err(ControlPlaneProtocolError::InvalidEnvelope(
                "JSON-RPC response must not contain both result and error".to_owned(),
            )),
            (None, None) => Err(ControlPlaneProtocolError::InvalidEnvelope(
                "JSON-RPC response must contain either result or error".to_owned(),
            )),
        }
    }
}

// ---------------------------------------------------------------------------
// SSE Run Event Envelopes (`StreamRunEvents`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event_type", rename_all = "snake_case")]
pub enum ControlPlaneRunEvent {
    Heartbeat {
        seq: u64,
    },
    JobStateChanged {
        job_id: String,
        target_id: String,
        state: ComputeJobState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    LogChunk {
        job_id: String,
        stream: String,
        text: String,
        #[serde(default)]
        truncated: bool,
    },
    ArtifactRegistered {
        job_id: String,
        uri: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256: Option<String>,
    },
    RunCompleted {
        run_id: String,
        job_id: String,
        state: ComputeJobState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
    },
}

impl ControlPlaneRunEvent {
    pub fn event_name(&self) -> &'static str {
        match self {
            Self::Heartbeat { .. } => "heartbeat",
            Self::JobStateChanged { .. } => "job_state_changed",
            Self::LogChunk { .. } => "log_chunk",
            Self::ArtifactRegistered { .. } => "artifact_registered",
            Self::RunCompleted { .. } => "run_completed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SseEventEnvelope {
    pub id: String,
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_ms: Option<u64>,
    pub data: ControlPlaneRunEvent,
}

fn is_safe_sse_header_value(value: &str) -> bool {
    !value.is_empty() && !value.chars().any(char::is_control)
}

impl SseEventEnvelope {
    pub fn new(id: impl Into<String>, data: ControlPlaneRunEvent) -> Self {
        let event = data.event_name().to_owned();
        Self {
            id: id.into(),
            event,
            retry_ms: None,
            data,
        }
    }

    pub fn with_retry_ms(mut self, retry_ms: u64) -> Self {
        self.retry_ms = Some(retry_ms);
        self
    }

    /// Encodes this envelope into a standards-compliant SSE wire frame.
    /// Rejects CR/LF or control characters in `id` or `event` to prevent frame injection.
    pub fn to_sse_frame(&self) -> Result<String, ControlPlaneProtocolError> {
        if !is_safe_sse_header_value(&self.id) {
            return Err(ControlPlaneProtocolError::InvalidSseFrame(
                "SSE event id is empty or contains control characters".to_owned(),
            ));
        }
        if !is_safe_sse_header_value(&self.event) {
            return Err(ControlPlaneProtocolError::InvalidSseFrame(
                "SSE event name is empty or contains control characters".to_owned(),
            ));
        }
        let payload = serde_json::to_string(&self.data)
            .map_err(|e| ControlPlaneProtocolError::InvalidSseFrame(e.to_string()))?;
        let mut out = String::new();
        out.push_str("id: ");
        out.push_str(&self.id);
        out.push('\n');
        out.push_str("event: ");
        out.push_str(&self.event);
        out.push('\n');
        if let Some(retry) = self.retry_ms {
            out.push_str("retry: ");
            out.push_str(&retry.to_string());
            out.push('\n');
        }
        out.push_str("data: ");
        out.push_str(&payload);
        out.push_str("\n\n");
        Ok(out)
    }

    /// Parses a single SSE wire frame back into a typed `SseEventEnvelope`.
    pub fn parse_sse_frame(frame: &str) -> Result<Self, ControlPlaneProtocolError> {
        let mut id: Option<String> = None;
        let mut event: Option<String> = None;
        let mut retry_ms: Option<u64> = None;
        let mut data_lines: Vec<&str> = Vec::new();

        for raw_line in frame.lines() {
            let line = raw_line.trim_end_matches('\r');
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            if let Some(val) = line.strip_prefix("id:") {
                id = Some(val.trim_start().to_owned());
            } else if let Some(val) = line.strip_prefix("event:") {
                event = Some(val.trim_start().to_owned());
            } else if let Some(val) = line.strip_prefix("retry:") {
                let parsed = val.trim().parse::<u64>().map_err(|_| {
                    ControlPlaneProtocolError::InvalidSseFrame(
                        "SSE retry field is not a valid integer".to_owned(),
                    )
                })?;
                retry_ms = Some(parsed);
            } else if let Some(val) = line.strip_prefix("data:") {
                data_lines.push(val.trim_start());
            }
        }

        let id = id.filter(|s| is_safe_sse_header_value(s)).ok_or_else(|| {
            ControlPlaneProtocolError::InvalidSseFrame("missing or invalid SSE id".to_owned())
        })?;
        let event = event
            .filter(|s| is_safe_sse_header_value(s))
            .ok_or_else(|| {
                ControlPlaneProtocolError::InvalidSseFrame(
                    "missing or invalid SSE event name".to_owned(),
                )
            })?;
        if data_lines.is_empty() {
            return Err(ControlPlaneProtocolError::InvalidSseFrame(
                "missing SSE data payload".to_owned(),
            ));
        }
        let joined = data_lines.join("\n");
        let data: ControlPlaneRunEvent = serde_json::from_str(&joined)
            .map_err(|e| ControlPlaneProtocolError::InvalidSseFrame(e.to_string()))?;

        Ok(Self {
            id,
            event,
            retry_ms,
            data,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::compute_target::{ComputeTargetKind, DataUri, NetworkPolicy};

    #[test]
    fn bind_policy_defaults_to_loopback_and_requires_opt_in_for_non_loopback() {
        let default_policy = ControlPlaneBindPolicy::default();
        assert_eq!(default_policy.host, "127.0.0.1");
        assert!(!default_policy.allow_non_loopback);
        assert!(default_policy.validate().is_ok());
        assert_eq!(
            default_policy.bind_addr(),
            format!("127.0.0.1:{DEFAULT_BIND_PORT}")
        );

        let ipv6_loopback = ControlPlaneBindPolicy {
            host: "::1".to_owned(),
            port: 38_741,
            allow_non_loopback: false,
        };
        assert!(ipv6_loopback.validate().is_ok());
        assert_eq!(ipv6_loopback.bind_addr(), "[::1]:38741");

        let denied_wildcard = ControlPlaneBindPolicy {
            host: "0.0.0.0".to_owned(),
            port: 38_741,
            allow_non_loopback: false,
        };
        assert!(matches!(
            denied_wildcard.validate(),
            Err(ControlPlaneProtocolError::NonLoopbackBindDenied { .. })
        ));

        let opted_in = ControlPlaneBindPolicy {
            host: "0.0.0.0".to_owned(),
            port: 38_741,
            allow_non_loopback: true,
        };
        assert!(opted_in.validate().is_ok());
    }

    #[test]
    fn bearer_token_auth_enforces_strength_constant_time_match_and_redacts_debug() {
        assert!(BearerTokenAuth::new("too-short").is_err());
        assert!(BearerTokenAuth::new("token with spaces 12345678901234567890").is_err());

        let secret = "eostage_tok_0123456789abcdef0123456789abcdef";
        let auth = BearerTokenAuth::new(secret).unwrap();

        // Debug output must never leak the raw secret.
        let dbg = format!("{auth:?}");
        assert!(dbg.contains("<redacted>"));
        assert!(!dbg.contains(secret));

        assert!(auth
            .verify_authorization_header(Some(&format!("Bearer {secret}")))
            .is_ok());
        assert!(auth
            .verify_authorization_header(Some(&format!("bearer {secret}")))
            .is_ok());
        assert!(auth.verify_authorization_header(None).is_err());
        assert!(auth
            .verify_authorization_header(Some(&format!("Basic {secret}")))
            .is_err());
        assert!(auth
            .verify_authorization_header(Some("Bearer wrong_token_0123456789abcdef01234567"))
            .is_err());
    }

    #[test]
    fn json_rpc_envelopes_roundtrip_all_seven_control_plane_methods() {
        let sample_spec = ComputeJobSpec {
            job_id: "job-rpc-01".to_owned(),
            workspace_id: "ws-01".to_owned(),
            job_name: "ndvi_check".to_owned(),
            script_uri: DataUri::parse("local:///work/ws-01/scripts/ndvi.py").unwrap(),
            working_dir_uri: DataUri::parse("local:///work/ws-01/scratch").unwrap(),
            output_dir_uri: DataUri::parse("local:///work/ws-01/scratch/out").unwrap(),
            input_mounts: vec![],
            args: vec!["--tile".to_owned(), "T36SYF".to_owned()],
            env: BTreeMap::new(),
            env_profile: Some("geo".to_owned()),
            network_policy: NetworkPolicy::Deny,
            walltime_sec: 300,
            cpus: 2,
            memory_mb: 4096,
            gpus: 0,
        };

        let requests = vec![
            TypedControlPlaneRequest::HealthCheck(HealthCheckParams {}),
            TypedControlPlaneRequest::ListTargets(ListTargetsParams {
                workspace_id: Some("ws-01".to_owned()),
            }),
            TypedControlPlaneRequest::PlanComputeJob(PlanComputeJobParams {
                target_id: Some("local-laptop".to_owned()),
                spec: sample_spec.clone(),
                requirements: Some(ComputeJobRequirements::default()),
            }),
            TypedControlPlaneRequest::SubmitComputeJob(SubmitComputeJobParams {
                target_id: "local-laptop".to_owned(),
                spec: sample_spec,
                dry_run: true,
            }),
            TypedControlPlaneRequest::PollComputeJob(PollComputeJobParams {
                job_id: "job-rpc-01".to_owned(),
                target_id: "local-laptop".to_owned(),
            }),
            TypedControlPlaneRequest::CancelComputeJob(CancelComputeJobParams {
                job_id: "job-rpc-01".to_owned(),
                target_id: "local-laptop".to_owned(),
                reason: Some("user_requested".to_owned()),
            }),
            TypedControlPlaneRequest::StreamRunEvents(StreamRunEventsParams {
                run_id: "run-01".to_owned(),
                last_event_id: Some("evt-00042".to_owned()),
            }),
        ];

        for (idx, typed) in requests.into_iter().enumerate() {
            let envelope =
                ControlPlaneRequest::from_typed(JsonRpcId::Number(idx as i64 + 1), &typed)
                    .expect("serialize typed request");
            let wire = serde_json::to_string(&envelope).unwrap();
            let decoded: ControlPlaneRequest = serde_json::from_str(&wire).unwrap();
            assert_eq!(decoded.parse_typed().unwrap(), typed);
        }

        // Response validation enforces mutual exclusion of result and error.
        let ok_resp = ControlPlaneResponse::ok(
            JsonRpcId::String("req-1".to_owned()),
            &HealthCheckResult {
                protocol_version: CONTROL_PLANE_PROTOCOL_VERSION.to_owned(),
                status: "ok".to_owned(),
                bind_addr: "127.0.0.1:38741".to_owned(),
                registered_targets: 4,
            },
        )
        .unwrap();
        assert!(ok_resp.validate().is_ok());

        let err_resp = ControlPlaneResponse::err(
            JsonRpcId::Number(9),
            JsonRpcError::new(CONTROL_PLANE_UNAUTHORIZED, "unauthorized"),
        );
        assert!(err_resp.validate().is_ok());

        let invalid_both = ControlPlaneResponse {
            jsonrpc: JSON_RPC_VERSION.to_owned(),
            id: JsonRpcId::Number(10),
            result: Some(serde_json::json!({})),
            error: Some(JsonRpcError::new(JSON_RPC_INTERNAL_ERROR, "oops")),
        };
        assert!(invalid_both.validate().is_err());

        // Verify ListTargetsResult carries ComputeTargetCapabilities cleanly.
        let targets_resp = ControlPlaneResponse::ok(
            JsonRpcId::Number(2),
            &ListTargetsResult {
                targets: vec![ComputeTargetCapabilities {
                    target_id: "hpc-slurm".to_owned(),
                    kind: ComputeTargetKind::SlurmHpc,
                    max_concurrency: 16,
                    supports_read_only_mounts: true,
                    supports_gpu: true,
                    supports_network_isolation: true,
                    max_walltime_sec: 86_400,
                    supported_uri_schemes: vec!["slurm".to_owned()],
                    endpoint_id: Some("earth-hpc".to_owned()),
                }],
            },
        )
        .unwrap();
        let wire = serde_json::to_string(&targets_resp).unwrap();
        let back: ControlPlaneResponse = serde_json::from_str(&wire).unwrap();
        assert_eq!(targets_resp, back);
    }

    #[test]
    fn sse_event_envelopes_roundtrip_and_reject_frame_injection() {
        let env = SseEventEnvelope::new(
            "evt-0007",
            ControlPlaneRunEvent::JobStateChanged {
                job_id: "job-slurm-01".to_owned(),
                target_id: "hpc-slurm".to_owned(),
                state: ComputeJobState::Running,
                detail: Some("allocated 16 cores on node04".to_owned()),
            },
        )
        .with_retry_ms(3_000);

        let frame = env.to_sse_frame().expect("valid sse frame");
        assert!(frame.starts_with("id: evt-0007\nevent: job_state_changed\nretry: 3000\ndata: "));
        assert!(frame.ends_with("\n\n"));

        let parsed = SseEventEnvelope::parse_sse_frame(&frame).expect("parse sse frame");
        assert_eq!(parsed, env);

        // Reject newline injection in SSE id or event name.
        let injected = SseEventEnvelope {
            id: "evt-1\nevent: fake".to_owned(),
            event: "heartbeat".to_owned(),
            retry_ms: None,
            data: ControlPlaneRunEvent::Heartbeat { seq: 1 },
        };
        assert!(injected.to_sse_frame().is_err());
    }
}
