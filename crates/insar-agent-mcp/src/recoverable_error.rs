//! Structured MCP error taxonomy with explicit recoverability semantics.
//!
//! All catalog-first meta-tools and async session job operations return
//! [`StructuredMcpError`] so agent loops can deterministically distinguish
//! self-correctable client/parameter errors (`recoverable: true`) from hard
//! policy, trust, or compatibility boundaries (`recoverable: false`).

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Canonical snake_case error codes for catalog-first MCP operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpErrorCode {
    // Recoverable client/agent errors (`recoverable == true`).
    UnknownTool,
    MissingRequiredParam,
    InvalidParamType,
    InvalidParamRange,
    UnknownParam,
    InvalidOutputName,
    InvalidOutputExtension,
    OutputPathConfined,
    OutputFileExists,
    ExpiredResultHandle,
    UnknownResultHandle,
    JobNotFound,
    JobTimeout,
    JobCancelled,

    // Non-recoverable policy/trust/environment errors (`recoverable == false`).
    PermissionDenied,
    McpToolsNotOptedIn,
    DigestMismatch,
    HostVersionIncompatible,
    FileOutsideAllowlist,
    QuotaExceeded,
    InternalExecutionError,
}

impl McpErrorCode {
    /// Returns `true` when the caller/agent may self-correct within the same
    /// turn (for example by inspecting `schema`, selecting a new `output_name`,
    /// or re-running a producer step). Returns `false` for hard security,
    /// trust, permission, quota, or internal boundaries that must not be
    /// retried with mutated arguments.
    pub const fn is_recoverable(self) -> bool {
        matches!(
            self,
            Self::UnknownTool
                | Self::MissingRequiredParam
                | Self::InvalidParamType
                | Self::InvalidParamRange
                | Self::UnknownParam
                | Self::InvalidOutputName
                | Self::InvalidOutputExtension
                | Self::OutputPathConfined
                | Self::OutputFileExists
                | Self::ExpiredResultHandle
                | Self::UnknownResultHandle
                | Self::JobNotFound
                | Self::JobTimeout
                | Self::JobCancelled
        )
    }

    /// Stable snake_case wire name matching serde serialization.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnknownTool => "unknown_tool",
            Self::MissingRequiredParam => "missing_required_param",
            Self::InvalidParamType => "invalid_param_type",
            Self::InvalidParamRange => "invalid_param_range",
            Self::UnknownParam => "unknown_param",
            Self::InvalidOutputName => "invalid_output_name",
            Self::InvalidOutputExtension => "invalid_output_extension",
            Self::OutputPathConfined => "output_path_confined",
            Self::OutputFileExists => "output_file_exists",
            Self::ExpiredResultHandle => "expired_result_handle",
            Self::UnknownResultHandle => "unknown_result_handle",
            Self::JobNotFound => "job_not_found",
            Self::JobTimeout => "job_timeout",
            Self::JobCancelled => "job_cancelled",
            Self::PermissionDenied => "permission_denied",
            Self::McpToolsNotOptedIn => "mcp_tools_not_opted_in",
            Self::DigestMismatch => "digest_mismatch",
            Self::HostVersionIncompatible => "host_version_incompatible",
            Self::FileOutsideAllowlist => "file_outside_allowlist",
            Self::QuotaExceeded => "quota_exceeded",
            Self::InternalExecutionError => "internal_execution_error",
        }
    }
}

impl fmt::Display for McpErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Uniform structured error envelope returned by catalog-first MCP endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuredMcpError {
    /// Always `false` for error envelopes.
    pub ok: bool,
    pub code: McpErrorCode,
    pub recoverable: bool,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggested_tool: Option<String>,
}

impl StructuredMcpError {
    /// Constructs a structured error with `ok = false` and `recoverable`
    /// derived strictly from [`McpErrorCode::is_recoverable`].
    pub fn new(code: McpErrorCode, message: impl Into<String>) -> Self {
        Self {
            ok: false,
            code,
            recoverable: code.is_recoverable(),
            message: message.into(),
            field: None,
            hint: None,
            suggested_tool: None,
        }
    }

    pub fn with_field(mut self, field: impl Into<String>) -> Self {
        let value = field.into();
        if is_safe_field_path(&value) {
            self.field = Some(value);
        }
        self
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        let value = hint.into();
        if !value.is_empty() {
            self.hint = Some(value);
        }
        self
    }

    pub fn with_suggested_tool(mut self, tool: impl Into<String>) -> Self {
        let value = tool.into();
        if !value.is_empty() {
            self.suggested_tool = Some(value);
        }
        self
    }

    pub fn unknown_tool(tool_id: &str) -> Self {
        let safe_id = sanitize_error_token(tool_id);
        Self::new(
            McpErrorCode::UnknownTool,
            format!("Tool '{safe_id}' was not found in the active catalog."),
        )
        .with_field("tool_id")
        .with_hint("Call 'catalog' to list available tool_id entries.")
        .with_suggested_tool("catalog")
    }

    pub fn missing_required_param(field: &str) -> Self {
        let safe_field = sanitize_error_token(field);
        Self::new(
            McpErrorCode::MissingRequiredParam,
            format!("Required parameter '{safe_field}' is missing."),
        )
        .with_field(field)
        .with_hint("Inspect the tool parameter schema before retrying.")
        .with_suggested_tool("schema")
    }

    pub fn invalid_param_type(field: &str, expected: &str) -> Self {
        let safe_field = sanitize_error_token(field);
        Self::new(
            McpErrorCode::InvalidParamType,
            format!("Parameter '{safe_field}' has an invalid type; expected {expected}."),
        )
        .with_field(field)
        .with_hint("Inspect the tool parameter schema before retrying.")
        .with_suggested_tool("schema")
    }

    pub fn invalid_param_range(field: &str, detail: &str) -> Self {
        let safe_field = sanitize_error_token(field);
        Self::new(
            McpErrorCode::InvalidParamRange,
            format!("Parameter '{safe_field}' is out of range: {detail}."),
        )
        .with_field(field)
        .with_hint("Adjust the parameter value to satisfy the schema bounds.")
        .with_suggested_tool("schema")
    }

    pub fn unknown_param(field: &str) -> Self {
        let safe_field = sanitize_error_token(field);
        Self::new(
            McpErrorCode::UnknownParam,
            format!("Unknown parameter '{safe_field}' is not accepted by this tool."),
        )
        .with_field(field)
        .with_hint("Remove unrecognized fields or inspect the schema.")
        .with_suggested_tool("schema")
    }

    pub fn unknown_param_with_allowed(field: &str, allowed: &[String]) -> Self {
        let safe_field = sanitize_error_token(field);
        let mut sorted: Vec<&str> = allowed.iter().map(String::as_str).collect();
        sorted.sort_unstable();
        sorted.dedup();
        let allowed_list = if sorted.is_empty() {
            "(none)".to_owned()
        } else {
            sorted.join(", ")
        };
        Self::new(
            McpErrorCode::UnknownParam,
            format!(
                "Unknown parameter '{safe_field}' is not accepted by this tool. Allowed fields: [{allowed_list}]."
            ),
        )
        .with_field(field)
        .with_hint(format!(
            "Remove unrecognized field '{safe_field}' and use only allowed fields: [{allowed_list}]."
        ))
        .with_suggested_tool("schema")
    }

    pub fn invalid_output_name(detail: impl Into<String>) -> Self {
        Self::new(McpErrorCode::InvalidOutputName, detail)
            .with_field("output_name")
            .with_hint("Provide a plain filename without control characters or surrounding spaces.")
    }

    pub fn invalid_output_extension(detail: impl Into<String>) -> Self {
        Self::new(McpErrorCode::InvalidOutputExtension, detail)
            .with_field("output_name")
            .with_hint("Choose an output_name ending with one of the tool's allowed extensions.")
            .with_suggested_tool("schema")
    }

    pub fn output_path_confined(detail: impl Into<String>) -> Self {
        Self::new(McpErrorCode::OutputPathConfined, detail)
            .with_field("output_name")
            .with_hint("Use a plain filename confined to the session output directory.")
    }

    pub fn output_file_exists(output_name: &str) -> Self {
        let safe_name = sanitize_error_token(output_name);
        Self::new(
            McpErrorCode::OutputFileExists,
            format!("Output file '{safe_name}' already exists and will not be overwritten."),
        )
        .with_field("output_name")
        .with_hint("Choose a fresh unique output_name and retry.")
    }

    pub fn expired_result_handle(result_id: &str) -> Self {
        let safe_id = sanitize_error_token(result_id);
        Self::new(
            McpErrorCode::ExpiredResultHandle,
            format!(
                "Result handle '{safe_id}' has expired because its session closed or timed out."
            ),
        )
        .with_field("result_id")
        .with_hint(
            "Re-execute the producer tool in the current session to obtain a fresh result_id.",
        )
    }

    pub fn unknown_result_handle(field: &str) -> Self {
        Self::new(
            McpErrorCode::UnknownResultHandle,
            "Result handle is unknown or not owned by the current session.",
        )
        .with_field(field)
        .with_hint(
            "Pass a valid session-scoped result_id returned by a prior tool in this session.",
        )
    }

    pub fn job_not_found(job_id: &str) -> Self {
        let safe_id = sanitize_error_token(job_id);
        Self::new(
            McpErrorCode::JobNotFound,
            format!("Job '{safe_id}' was not found in the current session."),
        )
        .with_field("job_id")
        .with_hint("Verify the job_id returned by 'execute' within the active session.")
    }

    pub fn job_timeout(job_id: &str) -> Self {
        let safe_id = sanitize_error_token(job_id);
        Self::new(
            McpErrorCode::JobTimeout,
            format!("Job '{safe_id}' exceeded its execution timeout."),
        )
        .with_field("job_id")
        .with_hint("Retry with a smaller scope or confirm the backend is responsive.")
    }

    pub fn job_cancelled(job_id: &str) -> Self {
        let safe_id = sanitize_error_token(job_id);
        Self::new(
            McpErrorCode::JobCancelled,
            format!("Job '{safe_id}' was cancelled."),
        )
        .with_field("job_id")
    }

    pub fn permission_denied(detail: impl Into<String>) -> Self {
        Self::new(McpErrorCode::PermissionDenied, detail)
    }

    pub fn digest_mismatch(detail: impl Into<String>) -> Self {
        Self::new(McpErrorCode::DigestMismatch, detail)
    }

    pub fn quota_exceeded(detail: impl Into<String>) -> Self {
        Self::new(McpErrorCode::QuotaExceeded, detail)
    }

    pub fn internal_execution_error(detail: impl Into<String>) -> Self {
        Self::new(McpErrorCode::InternalExecutionError, detail)
    }

    /// Serializes this error into a JSON value without panicking.
    pub fn to_json_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| {
            serde_json::json!({
                "ok": false,
                "code": self.code.as_str(),
                "recoverable": self.recoverable,
                "message": self.message,
            })
        })
    }
}

impl fmt::Display for StructuredMcpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

impl std::error::Error for StructuredMcpError {}

/// Sanitizes caller-supplied dynamic identifiers interpolated into error messages
/// so credentials, tokens, and host filesystem paths are never echoed back.
pub(crate) fn sanitize_error_token(raw: &str) -> String {
    let sanitized = insar_agent_model::sanitize_diagnostic_text(raw);
    if sanitized.is_empty()
        || !crate::is_safe_boundary_text(&sanitized)
        || crate::is_sensitive_boundary_key(&sanitized)
    {
        "[redacted]".to_owned()
    } else {
        sanitized
    }
}

/// Returns `true` when `field` is a plain schema field name or nested field path
/// (such as `window_px`, `params.window_px`, or `items[0].name`) containing no
/// secret shapes, sensitive key markers, or host paths.
fn is_safe_field_path(field: &str) -> bool {
    if field.is_empty() || field.len() > 128 {
        return false;
    }
    if crate::is_sensitive_boundary_key(field) || !crate::is_safe_boundary_text(field) {
        return false;
    }
    if crate::is_plain_key_name(field) {
        return true;
    }
    field.split('.').all(|segment| {
        if segment.is_empty() {
            return false;
        }
        let base = match segment.split_once('[') {
            Some((head, tail)) => {
                let Some(idx_str) = tail.strip_suffix(']') else {
                    return false;
                };
                if idx_str.is_empty() || !idx_str.bytes().all(|b| b.is_ascii_digit()) {
                    return false;
                }
                head
            }
            None => segment,
        };
        !base.is_empty() && crate::is_plain_key_name(base)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_error_codes_classify_recoverability_and_serialize_snake_case() {
        let recoverable_codes = [
            (McpErrorCode::UnknownTool, "unknown_tool"),
            (McpErrorCode::MissingRequiredParam, "missing_required_param"),
            (McpErrorCode::InvalidParamType, "invalid_param_type"),
            (McpErrorCode::InvalidParamRange, "invalid_param_range"),
            (McpErrorCode::UnknownParam, "unknown_param"),
            (McpErrorCode::InvalidOutputName, "invalid_output_name"),
            (
                McpErrorCode::InvalidOutputExtension,
                "invalid_output_extension",
            ),
            (McpErrorCode::OutputPathConfined, "output_path_confined"),
            (McpErrorCode::OutputFileExists, "output_file_exists"),
            (McpErrorCode::ExpiredResultHandle, "expired_result_handle"),
            (McpErrorCode::UnknownResultHandle, "unknown_result_handle"),
            (McpErrorCode::JobNotFound, "job_not_found"),
            (McpErrorCode::JobTimeout, "job_timeout"),
            (McpErrorCode::JobCancelled, "job_cancelled"),
        ];
        let non_recoverable_codes = [
            (McpErrorCode::PermissionDenied, "permission_denied"),
            (McpErrorCode::McpToolsNotOptedIn, "mcp_tools_not_opted_in"),
            (McpErrorCode::DigestMismatch, "digest_mismatch"),
            (
                McpErrorCode::HostVersionIncompatible,
                "host_version_incompatible",
            ),
            (McpErrorCode::FileOutsideAllowlist, "file_outside_allowlist"),
            (McpErrorCode::QuotaExceeded, "quota_exceeded"),
            (
                McpErrorCode::InternalExecutionError,
                "internal_execution_error",
            ),
        ];

        for (code, wire) in recoverable_codes {
            assert!(code.is_recoverable(), "{wire} must be recoverable");
            assert_eq!(code.as_str(), wire);
            let encoded = serde_json::to_string(&code).expect("serialize code");
            assert_eq!(encoded, format!("\"{wire}\""));
            let decoded: McpErrorCode = serde_json::from_str(&encoded).expect("deserialize code");
            assert_eq!(decoded, code);

            let err = StructuredMcpError::new(code, "recoverable detail");
            assert!(!err.ok);
            assert!(err.recoverable);
        }

        for (code, wire) in non_recoverable_codes {
            assert!(!code.is_recoverable(), "{wire} must be non-recoverable");
            assert_eq!(code.as_str(), wire);
            let encoded = serde_json::to_string(&code).expect("serialize code");
            assert_eq!(encoded, format!("\"{wire}\""));
            let decoded: McpErrorCode = serde_json::from_str(&encoded).expect("deserialize code");
            assert_eq!(decoded, code);

            let err = StructuredMcpError::new(code, "hard policy detail");
            assert!(!err.ok);
            assert!(!err.recoverable);
        }
    }

    #[test]
    fn structured_error_omits_none_optional_fields_and_roundtrips() {
        let minimal = StructuredMcpError::new(McpErrorCode::DigestMismatch, "hash changed");
        let val = minimal.to_json_value();
        assert_eq!(val["ok"], Value::Bool(false));
        assert_eq!(val["code"], Value::String("digest_mismatch".into()));
        assert_eq!(val["recoverable"], Value::Bool(false));
        assert!(val.get("field").is_none());
        assert!(val.get("hint").is_none());
        assert!(val.get("suggested_tool").is_none());

        let rich = StructuredMcpError::missing_required_param("window_px");
        let rich_val = rich.to_json_value();
        assert_eq!(rich_val["ok"], Value::Bool(false));
        assert_eq!(rich_val["recoverable"], Value::Bool(true));
        assert_eq!(rich_val["field"], Value::String("window_px".into()));
        assert_eq!(rich_val["suggested_tool"], Value::String("schema".into()));
        assert!(rich_val["hint"].is_string());

        let decoded: StructuredMcpError =
            serde_json::from_value(rich_val).expect("deserialize structured error");
        assert_eq!(decoded, rich);
    }
}
