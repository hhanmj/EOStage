use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::ContractError;

pub const SENSITIVE_CONTEXT_KEYS: &[&str] =
    &["password", "token", "cookie", "authorization", "secret"];

/// Maximum number of Unicode scalar values retained in an upstream status
/// banner summary after scrubbing.
pub const MAX_BANNER_SUMMARY_CHARS: usize = 240;

const MAX_EXTERNAL_ERROR_BYTES: usize = 4096;
const SECRET_ASSIGNMENT_MARKERS: &[&str] = &[
    "token=",
    "token:",
    "api_key=",
    "apikey=",
    "password=",
    "password:",
    "secret=",
    "secret:",
    "signature=",
    "sig=",
    "authorization=",
    "authorization:",
    "cookie=",
    "cookie:",
    "x-auth-token=",
    "x-auth-token:",
];

/// Where a provider's credentials were detected during a presence-only probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialSource {
    Keyring,
    Environment,
    Netrc,
    RcFile,
    None,
    Unavailable,
}

fn intern_missing_field_name(raw: &str) -> Result<&'static str, String> {
    match raw {
        "username" => Ok("username"),
        "password" => Ok("password"),
        "token" => Ok("token"),
        "application_token" => Ok("application_token"),
        "email" => Ok("email"),
        "api_key" => Ok("api_key"),
        "service_key" => Ok("service_key"),
        other => Err(format!("unknown credential missing_field: {other}")),
    }
}

fn deserialize_static_missing_fields<'de, D>(deserializer: D) -> Result<Vec<&'static str>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Vec::<String>::deserialize(deserializer)?;
    raw.into_iter()
        .map(|name| intern_missing_field_name(&name).map_err(serde::de::Error::custom))
        .collect()
}

/// Presence-only, compile-time-secret-safe summary of a provider's local
/// credential configuration. By construction this type has no field capable of
/// carrying raw tokens, passwords, usernames, or email addresses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialPresenceReport {
    pub provider_id: String,
    pub auth_mode: String,
    pub configured: bool,
    pub source: CredentialSource,
    #[serde(default, deserialize_with = "deserialize_static_missing_fields")]
    pub missing_fields: Vec<&'static str>,
}

/// Coarse upstream service health reported by an on-failure diagnostic probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceHealth {
    Operational,
    Degraded,
    Outage,
    Unknown,
}

/// Sanitized upstream service status captured only after a qualifying failure
/// (network timeout, DNS/TLS failure, or HTTP 5xx).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpstreamOutageReport {
    pub provider_id: String,
    pub status: ServiceHealth,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner_summary: Option<String>,
    pub status_page_url: String,
    pub checked_at_utc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_error: Option<String>,
}

/// Optional, secret-free diagnostic context that may be attached additively to
/// a `ContractError` via `DiagnosticContractError`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorDiagnosticContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_outage: Option<UpstreamOutageReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_presence: Option<CredentialPresenceReport>,
}

impl ErrorDiagnosticContext {
    pub fn is_empty(&self) -> bool {
        self.upstream_outage.is_none() && self.credential_presence.is_none()
    }
}

/// Additive diagnostic envelope around `ContractError`.
///
/// When `diagnostic` is `None`, this type serializes identically to the
/// underlying `ContractError` (`code`, `user_message`, `debug_context`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticContractError {
    #[serde(flatten)]
    pub error: ContractError,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<ErrorDiagnosticContext>,
}

impl DiagnosticContractError {
    pub fn new(error: ContractError, diagnostic: Option<ErrorDiagnosticContext>) -> Self {
        let diagnostic = diagnostic.filter(|ctx| !ctx.is_empty());
        Self { error, diagnostic }
    }

    pub fn with_upstream_outage(mut self, report: UpstreamOutageReport) -> Self {
        let ctx = self
            .diagnostic
            .get_or_insert_with(ErrorDiagnosticContext::default);
        ctx.upstream_outage = Some(report);
        self
    }

    pub fn with_credential_presence(mut self, report: CredentialPresenceReport) -> Self {
        let ctx = self
            .diagnostic
            .get_or_insert_with(ErrorDiagnosticContext::default);
        ctx.credential_presence = Some(report);
        self
    }
}

impl From<ContractError> for DiagnosticContractError {
    fn from(error: ContractError) -> Self {
        Self {
            error,
            diagnostic: None,
        }
    }
}

impl fmt::Display for DiagnosticContractError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(formatter)
    }
}

impl std::error::Error for DiagnosticContractError {}

/// Preserve external diagnostic text while removing credential-bearing material.
pub fn sanitize_external_error_message(value: &str) -> (String, bool) {
    let mut redacted = false;
    let bounded = if value.len() > MAX_EXTERNAL_ERROR_BYTES {
        redacted = true;
        let mut end = MAX_EXTERNAL_ERROR_BYTES;
        while !value.is_char_boundary(end) {
            end -= 1;
        }
        &value[..end]
    } else {
        value
    };
    let mut parts = Vec::new();
    for token in bounded.split_whitespace() {
        let mut safe = token.to_owned();
        let trimmed = token.trim_matches(|character: char| {
            matches!(
                character,
                '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | ',' | ';'
            )
        });
        if (trimmed.starts_with("https://") || trimmed.starts_with("http://"))
            && url::Url::parse(trimmed).is_ok()
        {
            if let Ok(mut parsed) = url::Url::parse(trimmed) {
                let _ = parsed.set_username("");
                let _ = parsed.set_password(None);
                if parsed.query().is_some() {
                    parsed.set_query(Some("REDACTED"));
                    redacted = true;
                }
                if parsed.fragment().is_some() {
                    parsed.set_fragment(None);
                    redacted = true;
                }
                safe = token.replacen(trimmed, parsed.as_str(), 1);
            }
        }
        let lowered = safe.to_ascii_lowercase();
        for marker in SECRET_ASSIGNMENT_MARKERS {
            if let Some(index) = lowered.find(marker) {
                let value_start = index + marker.len();
                if value_start < safe.len() {
                    let mut value_end = safe.len();
                    for (offset, character) in safe[value_start..].char_indices() {
                        if matches!(character, '&' | ',' | ';' | ')' | ']' | '}') {
                            value_end = value_start + offset;
                            break;
                        }
                    }
                    safe.replace_range(value_start..value_end, "[REDACTED]");
                    redacted = true;
                }
                break;
            }
        }
        parts.push(safe);
    }
    (parts.join(" "), redacted)
}

fn validate_debug_value(value: &Value) -> Result<(), String> {
    match value {
        Value::Object(context) => validate_debug_context(context),
        Value::Array(items) => {
            for item in items {
                validate_debug_value(item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub fn validate_debug_context(context: &Map<String, Value>) -> Result<(), String> {
    for (key, value) in context {
        if SENSITIVE_CONTEXT_KEYS
            .iter()
            .any(|candidate| key.eq_ignore_ascii_case(candidate))
        {
            return Err(format!("sensitive debug-context key is forbidden: {key}"));
        }
        validate_debug_value(value)?;
    }
    Ok(())
}

impl ContractError {
    pub fn new(
        code: impl Into<String>,
        user_message: impl Into<String>,
        debug_context: Map<String, Value>,
    ) -> Result<Self, String> {
        validate_debug_context(&debug_context)?;
        let error = Self {
            code: code.into(),
            user_message: user_message.into(),
            debug_context,
        };
        error.validate()?;
        Ok(error)
    }

    pub fn with_diagnostic_context(
        self,
        diagnostic: ErrorDiagnosticContext,
    ) -> DiagnosticContractError {
        DiagnosticContractError::new(self, Some(diagnostic))
    }

    pub fn into_diagnostic(self) -> DiagnosticContractError {
        DiagnosticContractError::from(self)
    }
}

impl fmt::Display for ContractError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "[{}] {}", self.code, self.user_message)
    }
}

impl std::error::Error for ContractError {}

#[cfg(test)]
mod external_error_sanitization_tests {
    use serde_json::Map;

    use super::{
        sanitize_external_error_message, ContractError, CredentialPresenceReport, CredentialSource,
        DiagnosticContractError, ErrorDiagnosticContext, ServiceHealth, UpstreamOutageReport,
    };

    #[test]
    fn preserves_diagnostic_text_but_redacts_signed_urls_and_tokens() {
        let (safe, redacted) = sanitize_external_error_message(
            "download failed https://example.test/path?signature=secret token=abc code=403",
        );
        assert!(redacted);
        assert!(safe.contains("download failed"));
        assert!(safe.contains("example.test/path?REDACTED"));
        assert!(safe.contains("token=[REDACTED]"));
        assert!(safe.contains("code=403"));
        assert!(!safe.contains("secret"));
        assert!(!safe.contains("token=abc"));
    }

    #[test]
    fn diagnostic_contract_error_without_context_matches_contract_error_json_exactly() {
        let base = ContractError::new("UPSTREAM_503", "Upstream unavailable", Map::new()).unwrap();
        let wrapped = base.clone().into_diagnostic();
        let base_json = serde_json::to_value(&base).unwrap();
        let wrapped_json = serde_json::to_value(&wrapped).unwrap();
        assert_eq!(base_json, wrapped_json);
        assert!(wrapped_json.get("diagnostic").is_none());

        // Empty diagnostic context is also omitted so serialization remains unchanged.
        let wrapped_empty = base
            .clone()
            .with_diagnostic_context(ErrorDiagnosticContext::default());
        assert_eq!(serde_json::to_value(&wrapped_empty).unwrap(), base_json);

        let decoded: DiagnosticContractError = serde_json::from_value(base_json).unwrap();
        assert_eq!(decoded.error, base);
        assert_eq!(decoded.diagnostic, None);
    }

    #[test]
    fn contract_error_without_diagnostic_serializes_byte_identically_to_the_legacy_fixture() {
        // Legacy `ContractError` byte layout captured before diagnostic context
        // existed. Serialization must not gain keys, reorder fields, or change
        // whitespace when no diagnostic is attached.
        const LEGACY_EMPTY_CONTEXT: &str =
            r#"{"code":"UPSTREAM_503","user_message":"Upstream unavailable","debug_context":{}}"#;
        const LEGACY_WITH_CONTEXT: &str = r#"{"code":"UPSTREAM_503","user_message":"Upstream unavailable","debug_context":{"reason":"missing_product_id"}}"#;

        let empty = ContractError::new("UPSTREAM_503", "Upstream unavailable", Map::new()).unwrap();
        assert_eq!(serde_json::to_string(&empty).unwrap(), LEGACY_EMPTY_CONTEXT);
        assert_eq!(
            serde_json::to_string(&empty.clone().into_diagnostic()).unwrap(),
            LEGACY_EMPTY_CONTEXT
        );
        assert_eq!(
            serde_json::to_string(
                &empty
                    .clone()
                    .with_diagnostic_context(ErrorDiagnosticContext::default())
            )
            .unwrap(),
            LEGACY_EMPTY_CONTEXT
        );

        let mut context = Map::new();
        context.insert(
            "reason".to_owned(),
            serde_json::Value::String("missing_product_id".to_owned()),
        );
        let populated =
            ContractError::new("UPSTREAM_503", "Upstream unavailable", context).unwrap();
        let wrapped = populated.clone().into_diagnostic();
        assert_eq!(
            serde_json::to_string(&wrapped).unwrap(),
            LEGACY_WITH_CONTEXT
        );

        // A populated diagnostic context only appends the `diagnostic` object;
        // the legacy error object itself stays byte-identical.
        let with_diagnostic =
            populated
                .clone()
                .into_diagnostic()
                .with_upstream_outage(UpstreamOutageReport {
                    provider_id: "asf".to_owned(),
                    status: ServiceHealth::Outage,
                    banner_summary: None,
                    status_page_url: "https://search.asf.alaska.edu/".to_owned(),
                    checked_at_utc: "2026-12-22T08:00:00Z".to_owned(),
                    probe_error: None,
                });
        let serialized = serde_json::to_string(&with_diagnostic).unwrap();
        let legacy_prefix = LEGACY_WITH_CONTEXT
            .strip_suffix('}')
            .expect("fixture object closes");
        assert!(
            serialized.starts_with(&format!("{legacy_prefix},\"diagnostic\":{{")),
            "unexpected additive envelope: {serialized}"
        );
        assert_eq!(
            serde_json::to_value(&populated).unwrap(),
            serde_json::from_str::<serde_json::Value>(LEGACY_WITH_CONTEXT).unwrap()
        );
    }

    #[test]
    fn diagnostic_contract_error_attaches_additive_context_without_altering_base_fields() {
        let base = ContractError::new("UPSTREAM_503", "Upstream unavailable", Map::new()).unwrap();
        let outage = UpstreamOutageReport {
            provider_id: "asf".to_owned(),
            status: ServiceHealth::Outage,
            banner_summary: Some("Scheduled maintenance in progress".to_owned()),
            status_page_url: "https://status.earthdata.nasa.gov/".to_owned(),
            checked_at_utc: "2026-12-22T08:00:00Z".to_owned(),
            probe_error: None,
        };
        let presence = CredentialPresenceReport {
            provider_id: "asf".to_owned(),
            auth_mode: "bearer_token".to_owned(),
            configured: true,
            source: CredentialSource::Keyring,
            missing_fields: vec![],
        };
        let wrapped = base
            .clone()
            .into_diagnostic()
            .with_upstream_outage(outage.clone())
            .with_credential_presence(presence.clone());

        let value = serde_json::to_value(&wrapped).unwrap();
        assert_eq!(value["code"], "UPSTREAM_503");
        assert_eq!(value["user_message"], "Upstream unavailable");
        assert_eq!(value["diagnostic"]["upstream_outage"]["status"], "outage");
        assert!(value["diagnostic"]["upstream_outage"]
            .get("probe_error")
            .is_none());
        assert_eq!(
            value["diagnostic"]["credential_presence"]["configured"],
            true
        );

        let roundtrip: DiagnosticContractError = serde_json::from_value(value).unwrap();
        assert_eq!(roundtrip.error, base);
        assert_eq!(
            roundtrip.diagnostic,
            Some(ErrorDiagnosticContext {
                upstream_outage: Some(outage),
                credential_presence: Some(presence),
            })
        );
    }
}
