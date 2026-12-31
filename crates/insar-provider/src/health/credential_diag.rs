//! Presence-only credential diagnostics and failure classification.
//!
//! By construction, [`CredentialPresenceSnapshot`] has zero string fields and
//! cannot store, format, serialize, or echo secrets, tokens, passwords, or
//! user identifiers. All raw upstream message snippets pass through
//! [`redact_upstream_snippet`] before entering any returned diagnostic.

use std::fmt;

use insar_core::MAX_BANNER_SUMMARY_CHARS;
use serde::{Deserialize, Serialize};

use crate::diagnostics::SecretScrubber;

use super::registry::{
    canonical_health_provider_id, find_endpoint_spec, AuthRequirement, DefaultProxyPolicy,
};

/// Maximum length (in Unicode scalar values) of any scrubbed upstream snippet.
pub const MAX_DIAGNOSTIC_SNIPPET_CHARS: usize = MAX_BANNER_SUMMARY_CHARS;

const REDACTED: &str = "[REDACTED]";
const REDACTED_EMAIL: &str = "[REDACTED_EMAIL]";

/// Presence-only snapshot of locally configured provider credentials.
///
/// This type strictly carries boolean flags and non-secret metadata — never
/// raw secrets, tokens, API keys, passwords, or email addresses.
#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialPresenceSnapshot {
    pub has_earthdata_token: bool,
    pub has_cdse_credentials: bool,
    pub has_usgs_credentials: bool,
    pub has_opentopo_api_key: bool,
    pub has_gee_service_account: bool,
    #[serde(default)]
    pub has_bhoonidhi_credentials: bool,
    #[serde(default)]
    pub has_gacos_account: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_expired: Option<bool>,
}

impl fmt::Debug for CredentialPresenceSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialPresenceSnapshot")
            .field("has_earthdata_token", &self.has_earthdata_token)
            .field("has_cdse_credentials", &self.has_cdse_credentials)
            .field("has_usgs_credentials", &self.has_usgs_credentials)
            .field("has_opentopo_api_key", &self.has_opentopo_api_key)
            .field("has_gee_service_account", &self.has_gee_service_account)
            .field("has_bhoonidhi_credentials", &self.has_bhoonidhi_credentials)
            .field("has_gacos_account", &self.has_gacos_account)
            .field("token_expired", &self.token_expired)
            .finish()
    }
}

impl fmt::Display for CredentialPresenceSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let configured = [
            self.has_earthdata_token,
            self.has_cdse_credentials,
            self.has_usgs_credentials,
            self.has_opentopo_api_key,
            self.has_gee_service_account,
            self.has_bhoonidhi_credentials,
            self.has_gacos_account,
        ]
        .into_iter()
        .filter(|present| *present)
        .count();
        match self.token_expired {
            Some(true) => write!(f, "{configured}/7 credentials present (token expired)"),
            Some(false) => write!(f, "{configured}/7 credentials present (token valid)"),
            None => write!(f, "{configured}/7 credentials present"),
        }
    }
}

impl CredentialPresenceSnapshot {
    /// Returns whether credentials are configured for the given provider ID or
    /// alias, or `None` when the provider does not track local credentials.
    pub fn is_credential_configured(&self, provider_id: &str) -> Option<bool> {
        match canonical_health_provider_id(provider_id) {
            "nasa_cmr_granules" | "asf_hyp3_api" => Some(self.has_earthdata_token),
            "cdse_odata_products" => Some(self.has_cdse_credentials),
            "usgs_m2m_stable" => Some(self.has_usgs_credentials),
            "opentopography_dem" => Some(self.has_opentopo_api_key),
            "gee_api" => Some(self.has_gee_service_account),
            "bhoonidhi_stac" => Some(self.has_bhoonidhi_credentials),
            "gacos_root" => Some(self.has_gacos_account),
            _ => None,
        }
    }

    /// Returns non-secret environment variable or credential slot names to
    /// guide remediation when a provider lacks configured credentials.
    pub fn missing_credential_hints(&self, provider_id: &str) -> Vec<&'static str> {
        match canonical_health_provider_id(provider_id) {
            "nasa_cmr_granules" | "asf_hyp3_api" if !self.has_earthdata_token => {
                vec!["EARTHDATA_TOKEN"]
            }
            "cdse_odata_products" if !self.has_cdse_credentials => {
                vec!["CDSE_CLIENT_ID", "CDSE_CLIENT_SECRET"]
            }
            "usgs_m2m_stable" if !self.has_usgs_credentials => {
                vec!["USGS_M2M_USERNAME", "USGS_M2M_APPLICATION_TOKEN"]
            }
            "opentopography_dem" if !self.has_opentopo_api_key => {
                vec!["OPENTOPOGRAPHY_API_KEY"]
            }
            "gee_api" if !self.has_gee_service_account => {
                vec!["GOOGLE_APPLICATION_CREDENTIALS"]
            }
            "bhoonidhi_stac" if !self.has_bhoonidhi_credentials => {
                vec!["BHOONIDHI_USERNAME", "BHOONIDHI_PASSWORD"]
            }
            "gacos_root" if !self.has_gacos_account => {
                vec!["GACOS_ACCOUNT_EMAIL"]
            }
            _ => Vec::new(),
        }
    }
}

/// Transport-layer error category observed during a probe or provider request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportErrorKind {
    Timeout,
    DnsFailure,
    TlsHandshake,
    ConnectionRefused,
    ConnectionReset,
    RedirectBlocked,
    BodyLimitExceeded,
    Other,
}

/// Input observation describing a failed provider probe or request.
///
/// The custom `Debug` implementation scrubs `raw_message` so logging a
/// `FailureObservation` can never leak credential values.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct FailureObservation {
    pub http_status: Option<u16>,
    pub transport_error_kind: Option<TransportErrorKind>,
    pub retry_after_secs: Option<u64>,
    pub raw_message: Option<String>,
    pub proxy_was_used: bool,
}

impl fmt::Debug for FailureObservation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scrubbed_msg = self
            .raw_message
            .as_deref()
            .map(redact_upstream_snippet)
            .filter(|s| !s.is_empty());
        f.debug_struct("FailureObservation")
            .field("http_status", &self.http_status)
            .field("transport_error_kind", &self.transport_error_kind)
            .field("retry_after_secs", &self.retry_after_secs)
            .field("raw_message", &scrubbed_msg)
            .field("proxy_was_used", &self.proxy_was_used)
            .finish()
    }
}

/// Actionable, user-facing failure classification produced by
/// [`diagnose_provider_failure`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureDiagnosticKind {
    MissingCredentials,
    ExpiredOrRejectedCredentials,
    UpstreamRateLimited,
    UpstreamServiceOutage,
    DnsOrNetworkUnreachable,
    TlsHandshakeFailure,
    ProxyRequiredOrBlocked,
    InvalidEndpointRequest,
    Timeout,
}

/// Secret-free diagnostic result with stable remediation code and next steps.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderDiagnostic {
    pub provider_id: String,
    pub kind: FailureDiagnosticKind,
    pub remediation_code: String,
    pub summary: String,
    pub next_steps: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credentials_configured: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redacted_upstream_snippet: Option<String>,
}

/// Scrubs any secret-bearing material from an upstream error or response
/// snippet and caps the length to [`MAX_DIAGNOSTIC_SNIPPET_CHARS`].
///
/// Reuses [`SecretScrubber`] (headers, inline URL userinfo, signed/secret query
/// parameters, percent-encoded redirect targets) and adds standalone
/// `Bearer`/`Basic` auth schemes, bare `key=`/`pass=`/`cookie=` assignments,
/// and email address redaction.
pub fn redact_upstream_snippet(raw: &str) -> String {
    let scrubber = SecretScrubber::new();
    let step1 = scrubber.scrub(raw);
    let step2 = redact_auth_scheme_tokens(&step1);
    let step3 = redact_extra_assignments(&step2);
    let step4 = redact_emails(&step3);
    let collapsed = collapse_whitespace(&step4);
    truncate_chars(&collapsed, MAX_DIAGNOSTIC_SNIPPET_CHARS)
}

fn redact_auth_scheme_tokens(text: &str) -> String {
    let mut current = text.to_owned();
    for scheme in ["bearer", "basic"] {
        current = redact_scheme_value(&current, scheme);
    }
    current
}

fn redact_scheme_value(text: &str, scheme_lower: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0usize;
    let mut search = 0usize;

    while let Some(rel) = lower[search..].find(scheme_lower) {
        let start = search + rel;
        let end = start + scheme_lower.len();
        search = end;

        let left_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        if !left_ok {
            continue;
        }
        let mut cursor = end;
        if cursor >= bytes.len() || !matches!(bytes[cursor], b' ' | b'\t') {
            continue;
        }
        while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
            cursor += 1;
        }
        let val_start = cursor;
        while cursor < bytes.len()
            && !matches!(
                bytes[cursor],
                b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b',' | b';' | b')' | b']' | b'}'
            )
        {
            cursor += 1;
        }
        if cursor > val_start && &text[val_start..cursor] != REDACTED {
            out.push_str(&text[copied..val_start]);
            out.push_str(REDACTED);
            copied = cursor;
            search = cursor;
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn redact_extra_assignments(text: &str) -> String {
    const EXTRA_KEYS: &[&str] = &["key", "pass", "auth", "session", "sessionid", "cookie"];
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0usize;
    let mut index = 0usize;

    while let Some(rel) = text[index..].find('=') {
        let eq = index + rel;
        let mut key_start = eq;
        while key_start > 0 {
            let b = bytes[key_start - 1];
            if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-') {
                key_start -= 1;
            } else {
                break;
            }
        }
        let key_lc = text[key_start..eq].to_ascii_lowercase();
        if EXTRA_KEYS.contains(&key_lc.as_str()) {
            let val_start = eq + 1;
            let mut val_end = val_start;
            while val_end < bytes.len()
                && !matches!(
                    bytes[val_end],
                    b'&' | b' '
                        | b'\t'
                        | b'\r'
                        | b'\n'
                        | b'"'
                        | b'\''
                        | b'#'
                        | b')'
                        | b']'
                        | b'}'
                        | b';'
                        | b','
                        | b'<'
                        | b'>'
                )
            {
                val_end += 1;
            }
            if val_end > val_start && &text[val_start..val_end] != REDACTED {
                out.push_str(&text[copied..val_start]);
                out.push_str(REDACTED);
                copied = val_end;
                index = val_end;
                continue;
            }
        }
        index = eq + 1;
    }
    out.push_str(&text[copied..]);
    out
}

fn redact_emails(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0usize;
    let mut idx = 0usize;

    while let Some(rel) = text[idx..].find('@') {
        let at = idx + rel;
        // Skip URL redaction markers like `https://[REDACTED]@host`.
        if at >= REDACTED.len() && &text[at - REDACTED.len()..at] == REDACTED {
            idx = at + 1;
            continue;
        }
        let mut local_start = at;
        while local_start > 0 && is_email_local_byte(bytes[local_start - 1]) {
            local_start -= 1;
        }
        let mut domain_end = at + 1;
        while domain_end < bytes.len() && is_email_domain_byte(bytes[domain_end]) {
            domain_end += 1;
        }
        let domain = &text[at + 1..domain_end];
        let local_len = at - local_start;
        if local_len > 0 && domain.contains('.') && domain.len() >= 3 && !domain.starts_with('.') {
            let trimmed_domain_end = trim_trailing_punct(text, at + 1, domain_end);
            let trimmed_domain = &text[at + 1..trimmed_domain_end];
            if trimmed_domain.contains('.') && !trimmed_domain.ends_with('.') {
                out.push_str(&text[copied..local_start]);
                out.push_str(REDACTED_EMAIL);
                copied = trimmed_domain_end;
                idx = trimmed_domain_end;
                continue;
            }
        }
        idx = at + 1;
    }
    out.push_str(&text[copied..]);
    out
}

fn is_email_local_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-')
}

fn is_email_domain_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')
}

fn trim_trailing_punct(text: &str, start: usize, mut end: usize) -> usize {
    let bytes = text.as_bytes();
    while end > start && matches!(bytes[end - 1], b'.' | b'-') {
        end -= 1;
    }
    end
}

fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_ws = false;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !prev_ws {
                out.push(' ');
            }
            prev_ws = true;
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = input.chars().count();
    if count <= max_chars {
        return input.to_owned();
    }
    if max_chars <= 3 {
        return input.chars().take(max_chars).collect();
    }
    let mut out: String = input.chars().take(max_chars - 3).collect();
    out.push_str("...");
    out
}

/// Diagnoses a provider failure into a deterministic, secret-free, actionable
/// [`ProviderDiagnostic`] using only presence metadata and redacted upstream
/// observations.
pub fn diagnose_provider_failure(
    provider_id: &str,
    observation: &FailureObservation,
    credentials: &CredentialPresenceSnapshot,
) -> ProviderDiagnostic {
    let canonical_id = canonical_health_provider_id(provider_id);
    let spec = find_endpoint_spec(canonical_id);
    let auth_requirement = spec
        .as_ref()
        .map(|s| s.auth_requirement)
        .unwrap_or(AuthRequirement::None);
    let proxy_recommended = spec
        .as_ref()
        .is_some_and(|s| s.default_proxy_policy == DefaultProxyPolicy::ProxyRecommended);
    let creds_configured = credentials.is_credential_configured(canonical_id);
    let missing_hints = credentials.missing_credential_hints(canonical_id);
    let redacted_snippet = observation
        .raw_message
        .as_deref()
        .map(redact_upstream_snippet)
        .filter(|s| !s.is_empty());

    let (kind, remediation_code, summary, next_steps) = classify_failure(
        canonical_id,
        observation,
        auth_requirement,
        proxy_recommended,
        creds_configured,
        credentials.token_expired,
        &missing_hints,
    );

    ProviderDiagnostic {
        provider_id: canonical_id.to_owned(),
        kind,
        remediation_code: remediation_code.to_owned(),
        summary,
        next_steps,
        http_status: observation.http_status,
        retry_after_secs: observation.retry_after_secs,
        credentials_configured: creds_configured,
        redacted_upstream_snippet: redacted_snippet,
    }
}

#[allow(clippy::too_many_arguments)]
fn classify_failure(
    provider_id: &str,
    observation: &FailureObservation,
    auth_requirement: AuthRequirement,
    proxy_recommended: bool,
    creds_configured: Option<bool>,
    token_expired: Option<bool>,
    missing_hints: &[&'static str],
) -> (FailureDiagnosticKind, &'static str, String, Vec<String>) {
    match observation.http_status {
        Some(429) => {
            let wait_hint = match observation.retry_after_secs {
                Some(secs) => format!("Wait at least {secs} seconds before retrying."),
                None => "Wait briefly and retry with exponential backoff.".to_owned(),
            };
            (
                FailureDiagnosticKind::UpstreamRateLimited,
                "UPSTREAM_RATE_LIMITED",
                format!("Provider '{provider_id}' rate-limited the request (HTTP 429)."),
                vec![
                    wait_hint,
                    "Reduce concurrent requests to this provider.".to_owned(),
                ],
            )
        }
        Some(status @ (401 | 403)) => {
            if proxy_recommended
                && !observation.proxy_was_used
                && !auth_requirement.requires_credentials()
            {
                return (
                    FailureDiagnosticKind::ProxyRequiredOrBlocked,
                    "PROXY_REQUIRED_OR_BLOCKED",
                    format!(
                        "Provider '{provider_id}' blocked a direct request (HTTP {status}); proxy routing is recommended."
                    ),
                    vec![
                        "Enable system or manual proxy routing for this provider channel.".to_owned(),
                        "Retry the health probe after updating proxy settings.".to_owned(),
                    ],
                );
            }
            if auth_requirement.requires_credentials() && creds_configured == Some(false) {
                let mut steps = vec![format!(
                    "Configure credentials for '{provider_id}' in the local credential vault."
                )];
                if !missing_hints.is_empty() {
                    steps.push(format!(
                        "Expected credential slots: {}.",
                        missing_hints.join(", ")
                    ));
                }
                return (
                    FailureDiagnosticKind::MissingCredentials,
                    "CREDENTIALS_MISSING",
                    format!("Credentials required for '{provider_id}' are not configured."),
                    steps,
                );
            }
            let summary = if token_expired == Some(true) {
                format!("Credentials for '{provider_id}' appear expired (HTTP {status}).")
            } else {
                format!("Credentials or access rejected by '{provider_id}' (HTTP {status}).")
            };
            (
                FailureDiagnosticKind::ExpiredOrRejectedCredentials,
                "CREDENTIALS_EXPIRED_OR_REJECTED",
                summary,
                vec![
                    "Verify or refresh the account token/credentials in settings.".to_owned(),
                    "Confirm the account has accepted any required provider terms.".to_owned(),
                ],
            )
        }
        Some(status @ 500..=599) => (
            FailureDiagnosticKind::UpstreamServiceOutage,
            "UPSTREAM_SERVICE_OUTAGE",
            format!("Provider '{provider_id}' returned a server error (HTTP {status})."),
            vec![
                "Upstream service may be temporarily degraded or under maintenance.".to_owned(),
                "Retry after a short cooldown period.".to_owned(),
            ],
        ),
        Some(status @ 400..=499) => (
            FailureDiagnosticKind::InvalidEndpointRequest,
            "INVALID_ENDPOINT_REQUEST",
            format!("Provider '{provider_id}' rejected the request (HTTP {status})."),
            vec![
                "Check that the endpoint path and query parameters match the provider API."
                    .to_owned(),
                "Verify whether the upstream API version has migrated.".to_owned(),
            ],
        ),
        Some(status) => (
            FailureDiagnosticKind::InvalidEndpointRequest,
            "UNEXPECTED_HTTP_STATUS",
            format!("Provider '{provider_id}' returned unexpected HTTP {status}."),
            vec!["Inspect the endpoint specification and retry.".to_owned()],
        ),
        None => classify_transport_only(
            provider_id,
            observation,
            auth_requirement,
            proxy_recommended,
            creds_configured,
            token_expired,
            missing_hints,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn classify_transport_only(
    provider_id: &str,
    observation: &FailureObservation,
    auth_requirement: AuthRequirement,
    proxy_recommended: bool,
    creds_configured: Option<bool>,
    token_expired: Option<bool>,
    missing_hints: &[&'static str],
) -> (FailureDiagnosticKind, &'static str, String, Vec<String>) {
    match observation.transport_error_kind {
        Some(TransportErrorKind::Timeout) => (
            FailureDiagnosticKind::Timeout,
            "PROBE_TIMEOUT",
            format!("Request to provider '{provider_id}' timed out."),
            vec![
                "Check network latency and proxy reachability.".to_owned(),
                "Retry or switch routing policy if the host is slow from this network.".to_owned(),
            ],
        ),
        Some(TransportErrorKind::TlsHandshake) => (
            FailureDiagnosticKind::TlsHandshakeFailure,
            "TLS_HANDSHAKE_FAILURE",
            format!("TLS handshake with provider '{provider_id}' failed."),
            vec![
                "Verify system clock accuracy and OS root CA certificate trust store.".to_owned(),
                "Check whether a local proxy or firewall performs TLS interception.".to_owned(),
            ],
        ),
        Some(TransportErrorKind::RedirectBlocked) => (
            FailureDiagnosticKind::ProxyRequiredOrBlocked,
            "REDIRECT_BLOCKED_BY_POLICY",
            format!("Redirect from provider '{provider_id}' was blocked by security policy."),
            vec![
                "Ensure the endpoint redirects only to public HTTPS hosts.".to_owned(),
                "Verify no captive portal or intercepting proxy is rewriting the URL.".to_owned(),
            ],
        ),
        Some(
            TransportErrorKind::DnsFailure
            | TransportErrorKind::ConnectionRefused
            | TransportErrorKind::ConnectionReset,
        ) => {
            if proxy_recommended && !observation.proxy_was_used {
                return (
                    FailureDiagnosticKind::ProxyRequiredOrBlocked,
                    "PROXY_REQUIRED_OR_BLOCKED",
                    format!(
                        "Direct connection to '{provider_id}' failed; proxy routing is recommended."
                    ),
                    vec![
                        "Enable system or manual proxy routing for this provider channel."
                            .to_owned(),
                        "Retry the health probe after updating proxy settings.".to_owned(),
                    ],
                );
            }
            (
                FailureDiagnosticKind::DnsOrNetworkUnreachable,
                "DNS_OR_NETWORK_UNREACHABLE",
                format!("Provider '{provider_id}' is unreachable over the current network."),
                vec![
                    "Check DNS resolution and outbound internet connectivity.".to_owned(),
                    "Try enabling a proxy if this host is restricted on the local network."
                        .to_owned(),
                ],
            )
        }
        Some(TransportErrorKind::BodyLimitExceeded) => (
            FailureDiagnosticKind::InvalidEndpointRequest,
            "PROBE_BODY_LIMIT_EXCEEDED",
            format!("Response body from '{provider_id}' exceeded the probe cap."),
            vec![
                "Use a lightweight HEAD or bounded status endpoint for liveness checks.".to_owned(),
            ],
        ),
        Some(TransportErrorKind::Other) => (
            FailureDiagnosticKind::DnsOrNetworkUnreachable,
            "TRANSPORT_FAILURE",
            format!("Transport error while contacting provider '{provider_id}'."),
            vec!["Retry the probe and check outbound network configuration.".to_owned()],
        ),
        None => {
            if auth_requirement.requires_credentials() && creds_configured == Some(false) {
                let mut steps = vec![format!(
                    "Configure credentials for '{provider_id}' in the local credential vault."
                )];
                if !missing_hints.is_empty() {
                    steps.push(format!(
                        "Expected credential slots: {}.",
                        missing_hints.join(", ")
                    ));
                }
                return (
                    FailureDiagnosticKind::MissingCredentials,
                    "CREDENTIALS_MISSING",
                    format!("Credentials required for '{provider_id}' are not configured."),
                    steps,
                );
            }
            if token_expired == Some(true) {
                return (
                    FailureDiagnosticKind::ExpiredOrRejectedCredentials,
                    "CREDENTIALS_EXPIRED_OR_REJECTED",
                    format!("Credentials for '{provider_id}' appear expired."),
                    vec!["Refresh the provider token or credentials in settings.".to_owned()],
                );
            }
            (
                FailureDiagnosticKind::DnsOrNetworkUnreachable,
                "UNKNOWN_PROVIDER_FAILURE",
                format!(
                    "Provider '{provider_id}' failed without an HTTP status or transport code."
                ),
                vec!["Retry the probe and inspect redacted diagnostic details.".to_owned()],
            )
        }
    }
}
