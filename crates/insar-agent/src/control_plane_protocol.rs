//! Headless Control Plane transport protocol contract (`eostage.control-plane.v1`).
//!
//! Pure-Rust, zero-new-dependency typed JSON-RPC 2.0 request/response envelopes,
//! Server-Sent Events (SSE) run event frames, local-first loopback bind policy,
//! and constant-time bearer-token authentication preparing for headless daemon
//! execution (`eostage-agentd`).

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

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
pub const MAX_BEARER_TOKEN_BYTES: usize = 512;
pub const MAX_JSON_RPC_MESSAGE_BYTES: usize = 1024 * 1024;
pub const MAX_SSE_FRAME_BYTES: usize = 256 * 1024;

const MAX_JSON_RPC_ID_BYTES: usize = 128;
const MAX_PROTOCOL_IDENTIFIER_LEN: usize = 64;
const MAX_CANCEL_REASON_BYTES: usize = 256;
const MAX_LAST_EVENT_ID_BYTES: usize = 128;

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

/// Returns `true` when `host` is a literal loopback IP address (`127.0.0.0/8` or `::1`).
/// Brackets are accepted strictly for IPv6 literals (rejects `[localhost]` and hostnames).
pub fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim();
    if trimmed.starts_with('[') || trimmed.ends_with(']') {
        let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
            return false;
        };
        return inner.parse::<Ipv6Addr>().is_ok_and(|ip| ip.is_loopback());
    }
    trimmed.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn is_valid_rfc1123_bind_hostname(host: &str) -> bool {
    if host.is_empty()
        || host.len() > 253
        || host.starts_with('-')
        || host.ends_with('-')
        || host.starts_with('.')
        || host.ends_with('.')
    {
        return false;
    }
    let mut last_label = "";
    for label in host.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return false;
        }
        last_label = label;
    }
    last_label
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic())
}

fn is_valid_bind_host_syntax(host: &str) -> bool {
    if host.starts_with('[') || host.ends_with(']') {
        let Some(inner) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
            return false;
        };
        return inner.parse::<Ipv6Addr>().is_ok();
    }
    if host.parse::<Ipv4Addr>().is_ok() || host.parse::<Ipv6Addr>().is_ok() {
        return true;
    }
    is_valid_rfc1123_bind_hostname(host)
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
        if host.is_empty()
            || host
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
            || host.contains(char::is_whitespace)
            || !is_valid_bind_host_syntax(host)
        {
            return Err(ControlPlaneProtocolError::InvalidBindConfig(
                "bind host is empty or has invalid IP/RFC 1123 hostname syntax".to_owned(),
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
/// digests and `std::hint::black_box` so neither content nor length leaks via
/// compiler-introduced short-circuit timing side channels.
pub fn constant_time_token_eq(expected: &[u8], provided: &[u8]) -> bool {
    let expected_digest = Sha256::digest(expected);
    let provided_digest = Sha256::digest(provided);
    let mut diff: u8 = 0;
    for (a, b) in expected_digest.iter().zip(provided_digest.iter()) {
        diff |= std::hint::black_box(*a ^ *b);
    }
    let len_diff = std::hint::black_box(expected.len() ^ provided.len());
    std::hint::black_box(diff) == 0 && len_diff == 0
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
        if token.len() < MIN_BEARER_TOKEN_BYTES || token.len() > MAX_BEARER_TOKEN_BYTES {
            return Err(ControlPlaneProtocolError::InvalidBearerToken(format!(
                "bearer token length must be in {MIN_BEARER_TOKEN_BYTES}..={MAX_BEARER_TOKEN_BYTES} bytes"
            )));
        }
        if token
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '\u{2028}' | '\u{2029}'))
        {
            return Err(ControlPlaneProtocolError::InvalidBearerToken(
                "bearer token must not contain whitespace or control characters".to_owned(),
            ));
        }
        Ok(Self { token })
    }

    pub fn verify_raw_token(&self, provided: &str) -> Result<(), ControlPlaneProtocolError> {
        if provided.is_empty() || provided.len() > MAX_BEARER_TOKEN_BYTES {
            return Err(ControlPlaneProtocolError::Unauthorized(
                "invalid bearer token".to_owned(),
            ));
        }
        if !constant_time_token_eq(self.token.as_bytes(), provided.as_bytes()) {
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
        if raw.len() > MAX_BEARER_TOKEN_BYTES + 16 {
            return Err(ControlPlaneProtocolError::Unauthorized(
                "Authorization header exceeds maximum length".to_owned(),
            ));
        }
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
#[serde(deny_unknown_fields)]
pub struct HealthCheckParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthCheckResult {
    pub protocol_version: String,
    pub status: String,
    pub bind_addr: String,
    pub registered_targets: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListTargetsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListTargetsResult {
    pub targets: Vec<ComputeTargetCapabilities>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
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

fn validate_json_rpc_id(id: &JsonRpcId) -> Result<(), ControlPlaneProtocolError> {
    if let JsonRpcId::String(s) = id {
        if s.is_empty()
            || s.len() > MAX_JSON_RPC_ID_BYTES
            || s.chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        {
            return Err(ControlPlaneProtocolError::InvalidEnvelope(format!(
                "JSON-RPC string id must be 1..={MAX_JSON_RPC_ID_BYTES} bytes without control characters"
            )));
        }
    }
    Ok(())
}

fn is_valid_protocol_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_PROTOCOL_IDENTIFIER_LEN
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn validate_protocol_identifier(value: &str, field: &str) -> Result<(), JsonRpcError> {
    if !is_valid_protocol_identifier(value) {
        return Err(JsonRpcError::new(
            JSON_RPC_INVALID_PARAMS,
            format!(
                "invalid {field}: must be 1..={MAX_PROTOCOL_IDENTIFIER_LEN} safe ASCII characters"
            ),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlPlaneRequest {
    pub jsonrpc: String,
    pub id: JsonRpcId,
    pub method: ControlPlaneMethod,
    #[serde(default)]
    pub params: Value,
}

impl ControlPlaneRequest {
    /// Parses and validates a raw JSON-RPC request frame enforcing `MAX_JSON_RPC_MESSAGE_BYTES`.
    pub fn from_json_str(raw: &str) -> Result<Self, ControlPlaneProtocolError> {
        if raw.len() > MAX_JSON_RPC_MESSAGE_BYTES {
            return Err(ControlPlaneProtocolError::InvalidEnvelope(format!(
                "JSON-RPC payload {} bytes exceeds maximum {MAX_JSON_RPC_MESSAGE_BYTES} bytes",
                raw.len()
            )));
        }
        let req: Self = serde_json::from_str(raw)
            .map_err(|e| ControlPlaneProtocolError::InvalidEnvelope(e.to_string()))?;
        req.validate()?;
        Ok(req)
    }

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
        validate_json_rpc_id(&self.id)?;
        let encoded_len = serde_json::to_vec(&self.params)
            .map_err(|e| ControlPlaneProtocolError::InvalidEnvelope(e.to_string()))?
            .len();
        if encoded_len > MAX_JSON_RPC_MESSAGE_BYTES {
            return Err(ControlPlaneProtocolError::InvalidEnvelope(format!(
                "JSON-RPC params {} bytes exceeds maximum {MAX_JSON_RPC_MESSAGE_BYTES} bytes",
                encoded_len
            )));
        }
        Ok(())
    }

    pub fn parse_typed(&self) -> Result<TypedControlPlaneRequest, JsonRpcError> {
        if let Err(err) = self.validate() {
            return Err(JsonRpcError::new(JSON_RPC_INVALID_REQUEST, err.to_string()));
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
            ControlPlaneMethod::ListTargets => {
                let p: ListTargetsParams = serde_json::from_value(params_val).map_err(map_err)?;
                if let Some(ws) = p.workspace_id.as_deref() {
                    validate_protocol_identifier(ws, "workspace_id")?;
                }
                Ok(TypedControlPlaneRequest::ListTargets(p))
            }
            ControlPlaneMethod::PlanComputeJob => {
                let p: PlanComputeJobParams =
                    serde_json::from_value(params_val).map_err(map_err)?;
                if let Some(tid) = p.target_id.as_deref() {
                    validate_protocol_identifier(tid, "target_id")?;
                }
                Ok(TypedControlPlaneRequest::PlanComputeJob(p))
            }
            ControlPlaneMethod::SubmitComputeJob => {
                let p: SubmitComputeJobParams =
                    serde_json::from_value(params_val).map_err(map_err)?;
                validate_protocol_identifier(&p.target_id, "target_id")?;
                Ok(TypedControlPlaneRequest::SubmitComputeJob(p))
            }
            ControlPlaneMethod::PollComputeJob => {
                let p: PollComputeJobParams =
                    serde_json::from_value(params_val).map_err(map_err)?;
                validate_protocol_identifier(&p.job_id, "job_id")?;
                validate_protocol_identifier(&p.target_id, "target_id")?;
                Ok(TypedControlPlaneRequest::PollComputeJob(p))
            }
            ControlPlaneMethod::CancelComputeJob => {
                let p: CancelComputeJobParams =
                    serde_json::from_value(params_val).map_err(map_err)?;
                validate_protocol_identifier(&p.job_id, "job_id")?;
                validate_protocol_identifier(&p.target_id, "target_id")?;
                if let Some(reason) = p.reason.as_deref() {
                    if reason.len() > MAX_CANCEL_REASON_BYTES
                        || reason
                            .chars()
                            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
                    {
                        return Err(JsonRpcError::new(
                            JSON_RPC_INVALID_PARAMS,
                            format!(
                                "cancel reason must be <= {MAX_CANCEL_REASON_BYTES} bytes without control characters"
                            ),
                        ));
                    }
                }
                Ok(TypedControlPlaneRequest::CancelComputeJob(p))
            }
            ControlPlaneMethod::StreamRunEvents => {
                let p: StreamRunEventsParams =
                    serde_json::from_value(params_val).map_err(map_err)?;
                validate_protocol_identifier(&p.run_id, "run_id")?;
                if let Some(eid) = p.last_event_id.as_deref() {
                    if eid.len() > MAX_LAST_EVENT_ID_BYTES || !is_safe_sse_header_value(eid) {
                        return Err(JsonRpcError::new(
                            JSON_RPC_INVALID_PARAMS,
                            format!(
                                "last_event_id must be 1..={MAX_LAST_EVENT_ID_BYTES} safe SSE header bytes"
                            ),
                        ));
                    }
                }
                Ok(TypedControlPlaneRequest::StreamRunEvents(p))
            }
        }
    }
}

fn deserialize_present_json_value<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Value::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlPlaneResponse {
    pub jsonrpc: String,
    pub id: JsonRpcId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present_json_value"
    )]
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
        validate_json_rpc_id(&self.id)?;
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
    !value.is_empty()
        && value == value.trim()
        && !value
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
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
    /// Rejects CR/LF, control chars, mismatched event names, and oversized frames.
    pub fn to_sse_frame(&self) -> Result<String, ControlPlaneProtocolError> {
        if !is_safe_sse_header_value(&self.id) {
            return Err(ControlPlaneProtocolError::InvalidSseFrame(
                "SSE event id is empty, has surrounding whitespace, or contains control characters"
                    .to_owned(),
            ));
        }
        if !is_safe_sse_header_value(&self.event) {
            return Err(ControlPlaneProtocolError::InvalidSseFrame(
                "SSE event name is empty, has surrounding whitespace, or contains control characters"
                    .to_owned(),
            ));
        }
        if self.event != self.data.event_name() {
            return Err(ControlPlaneProtocolError::InvalidSseFrame(format!(
                "SSE event name '{}' does not match payload event_type '{}'",
                self.event,
                self.data.event_name()
            )));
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
        if out.len() > MAX_SSE_FRAME_BYTES {
            return Err(ControlPlaneProtocolError::InvalidSseFrame(format!(
                "SSE frame {} bytes exceeds maximum {MAX_SSE_FRAME_BYTES} bytes",
                out.len()
            )));
        }
        Ok(out)
    }

    /// Parses a single SSE wire frame back into a typed `SseEventEnvelope`.
    pub fn parse_sse_frame(frame: &str) -> Result<Self, ControlPlaneProtocolError> {
        if frame.len() > MAX_SSE_FRAME_BYTES {
            return Err(ControlPlaneProtocolError::InvalidSseFrame(format!(
                "SSE frame {} bytes exceeds maximum {MAX_SSE_FRAME_BYTES} bytes",
                frame.len()
            )));
        }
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
                id = Some(val.strip_prefix(' ').unwrap_or(val).to_owned());
            } else if let Some(val) = line.strip_prefix("event:") {
                event = Some(val.strip_prefix(' ').unwrap_or(val).to_owned());
            } else if let Some(val) = line.strip_prefix("retry:") {
                let parsed = val.trim().parse::<u64>().map_err(|_| {
                    ControlPlaneProtocolError::InvalidSseFrame(
                        "SSE retry field is not a valid integer".to_owned(),
                    )
                })?;
                retry_ms = Some(parsed);
            } else if let Some(val) = line.strip_prefix("data:") {
                data_lines.push(val.strip_prefix(' ').unwrap_or(val));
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
        if event != data.event_name() {
            return Err(ControlPlaneProtocolError::InvalidSseFrame(format!(
                "SSE event name '{event}' does not match payload event_type '{}'",
                data.event_name()
            )));
        }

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

        let secret = "test_eostage_tok_0123456789abcdef01234567";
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
                    supports_network_isolation: false,
                    max_walltime_sec: 86_400,
                    max_cpus: Some(64),
                    max_memory_mb: Some(262_144),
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

    #[test]
    fn p1_3_bind_policy_loopback_strictness_and_bearer_token_cap() {
        // Bracketed [localhost] and bare localhost must not bypass literal IP loopback check.
        let bracketed_localhost = ControlPlaneBindPolicy {
            host: "[localhost]".to_owned(),
            port: 38_741,
            allow_non_loopback: false,
        };
        assert!(matches!(
            bracketed_localhost.validate(),
            Err(ControlPlaneProtocolError::InvalidBindConfig(_))
        ));

        let bare_localhost = ControlPlaneBindPolicy {
            host: "localhost".to_owned(),
            port: 38_741,
            allow_non_loopback: false,
        };
        assert!(matches!(
            bare_localhost.validate(),
            Err(ControlPlaneProtocolError::NonLoopbackBindDenied { .. })
        ));

        let bracketed_v6 = ControlPlaneBindPolicy {
            host: "[::1]".to_owned(),
            port: 38_741,
            allow_non_loopback: false,
        };
        assert!(bracketed_v6.validate().is_ok());

        // Non-loopback opt-in still enforces strict RFC 1123 or IP syntax.
        let valid_hostname = ControlPlaneBindPolicy {
            host: "control.geolab.example.edu".to_owned(),
            port: 38_741,
            allow_non_loopback: true,
        };
        assert!(valid_hostname.validate().is_ok());

        for bad_host in ["bad..host", "trailing.dot.", "-leading.host", "[127.0.0.1]"] {
            let pol = ControlPlaneBindPolicy {
                host: bad_host.to_owned(),
                port: 38_741,
                allow_non_loopback: true,
            };
            assert!(
                matches!(
                    pol.validate(),
                    Err(ControlPlaneProtocolError::InvalidBindConfig(_))
                ),
                "expected InvalidBindConfig for {bad_host}"
            );
        }

        // Pre-hash MAX_BEARER_TOKEN_BYTES cap enforced in constructor and verifiers.
        let oversized = "a".repeat(MAX_BEARER_TOKEN_BYTES + 1);
        assert!(matches!(
            BearerTokenAuth::new(oversized.clone()),
            Err(ControlPlaneProtocolError::InvalidBearerToken(_))
        ));

        let secret = "test_eostage_tok_0123456789abcdef01234567";
        let auth = BearerTokenAuth::new(secret).unwrap();
        assert!(matches!(
            auth.verify_raw_token(&oversized),
            Err(ControlPlaneProtocolError::Unauthorized(_))
        ));
        assert!(matches!(
            auth.verify_authorization_header(Some(&format!("Bearer {oversized}"))),
            Err(ControlPlaneProtocolError::Unauthorized(_))
        ));
        assert!(constant_time_token_eq(secret.as_bytes(), secret.as_bytes()));
        assert!(!constant_time_token_eq(secret.as_bytes(), b"different"));
    }

    #[test]
    fn p1_4_json_rpc_deny_unknown_fields_id_bounds_and_sse_spec_parity() {
        // Unknown fields denied on request, response, and typed params.
        assert!(serde_json::from_str::<ControlPlaneRequest>(
            r#"{"jsonrpc":"2.0","id":1,"method":"health_check","params":{},"extra":true}"#
        )
        .is_err());
        assert!(serde_json::from_str::<ControlPlaneResponse>(
            r#"{"jsonrpc":"2.0","id":1,"result":{},"extra":true}"#
        )
        .is_err());
        assert!(serde_json::from_str::<CancelComputeJobParams>(
            r#"{"job_id":"job-1","target_id":"local","extra":1}"#
        )
        .is_err());

        // JsonRpcId::String bounds & control/line-separator rejection.
        let empty_id = ControlPlaneRequest {
            jsonrpc: JSON_RPC_VERSION.to_owned(),
            id: JsonRpcId::String(String::new()),
            method: ControlPlaneMethod::HealthCheck,
            params: serde_json::json!({}),
        };
        assert!(empty_id.validate().is_err());

        let long_id = ControlPlaneRequest {
            jsonrpc: JSON_RPC_VERSION.to_owned(),
            id: JsonRpcId::String("x".repeat(129)),
            method: ControlPlaneMethod::HealthCheck,
            params: serde_json::json!({}),
        };
        assert!(long_id.validate().is_err());

        let sep_id = ControlPlaneRequest {
            jsonrpc: JSON_RPC_VERSION.to_owned(),
            id: JsonRpcId::String("req\u{2028}1".to_owned()),
            method: ControlPlaneMethod::HealthCheck,
            params: serde_json::json!({}),
        };
        assert!(sep_id.validate().is_err());

        // Oversized JSON-RPC frame rejected by from_json_str.
        let huge_payload = " ".repeat(MAX_JSON_RPC_MESSAGE_BYTES + 1);
        assert!(matches!(
            ControlPlaneRequest::from_json_str(&huge_payload),
            Err(ControlPlaneProtocolError::InvalidEnvelope(_))
        ));

        // parse_typed validates protocol identifiers strictly.
        let bad_poll = ControlPlaneRequest {
            jsonrpc: JSON_RPC_VERSION.to_owned(),
            id: JsonRpcId::Number(1),
            method: ControlPlaneMethod::PollComputeJob,
            params: serde_json::json!({"job_id": "../escape", "target_id": "hpc-slurm"}),
        };
        assert!(bad_poll.parse_typed().is_err());

        // SSE event/payload mismatch, U+2028, leading/trailing whitespace, and size cap rejected.
        let mismatch = SseEventEnvelope {
            id: "evt-1".to_owned(),
            event: "job_state_changed".to_owned(),
            retry_ms: None,
            data: ControlPlaneRunEvent::Heartbeat { seq: 1 },
        };
        assert!(mismatch.to_sse_frame().is_err());

        let bad_ws_id = SseEventEnvelope {
            id: " evt-1".to_owned(),
            event: "heartbeat".to_owned(),
            retry_ms: None,
            data: ControlPlaneRunEvent::Heartbeat { seq: 1 },
        };
        assert!(bad_ws_id.to_sse_frame().is_err());

        let line_sep_id = SseEventEnvelope {
            id: "evt\u{2028}1".to_owned(),
            event: "heartbeat".to_owned(),
            retry_ms: None,
            data: ControlPlaneRunEvent::Heartbeat { seq: 1 },
        };
        assert!(line_sep_id.to_sse_frame().is_err());

        let huge_frame = "a".repeat(MAX_SSE_FRAME_BYTES + 1);
        assert!(SseEventEnvelope::parse_sse_frame(&huge_frame).is_err());

        // WHATWG SSE spec parity: strip at most ONE leading space after colon.
        // Double space in `id:  evt-1` leaves a leading space in id -> rejected.
        let double_space_id =
            "id:  evt-1\nevent: heartbeat\ndata: {\"event_type\":\"heartbeat\",\"seq\":1}\n\n";
        assert!(SseEventEnvelope::parse_sse_frame(double_space_id).is_err());

        // Double space in `data:  {...}` preserves the second space (valid JSON whitespace).
        let double_space_data =
            "id: evt-1\nevent: heartbeat\ndata:  {\"event_type\":\"heartbeat\",\"seq\":7}\n\n";
        let parsed = SseEventEnvelope::parse_sse_frame(double_space_data).unwrap();
        assert_eq!(parsed.id, "evt-1");
        assert_eq!(parsed.data, ControlPlaneRunEvent::Heartbeat { seq: 7 });
    }

    #[test]
    fn codex_p2_response_preserves_explicit_null_result_round_trip() {
        let resp = ControlPlaneResponse::ok(JsonRpcId::Number(42), &Value::Null).unwrap();
        assert!(resp.validate().is_ok());

        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"result\":null"));

        let decoded: ControlPlaneResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.result, Some(Value::Null));
        assert!(decoded.error.is_none());
        assert!(decoded.validate().is_ok());

        // Absent result AND absent error must still fail validation.
        let missing: ControlPlaneResponse =
            serde_json::from_str(r#"{"jsonrpc":"2.0","id":42}"#).unwrap();
        assert!(missing.result.is_none());
        assert!(missing.error.is_none());
        assert!(missing.validate().is_err());
    }
}
