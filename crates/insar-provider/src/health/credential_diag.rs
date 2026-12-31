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
/// parameters, percent-encoded redirect targets) and additionally scrubs:
/// - Quoted and unquoted `=` and `:` key-value assignments (including JSON and
///   escaped JSON payloads) and percent-encoded `%3D` forms for sensitive keys
///   (including `_key`, `_pass`, `_session`, `session_id`, `jsessionid`,
///   `phpsessid`, `awsaccesskeyid`)
/// - Quoted and unquoted `Bearer`, `Basic`, `Token`, and `ApiKey` scheme values
/// - Standalone 3-segment base64url JWTs (`eyJ...`)
/// - Email addresses
pub fn redact_upstream_snippet(raw: &str) -> String {
    // Pass 1: redact quoted/unquoted `=` and `:` key-value pairs and `%3D`
    // variants before SecretScrubber runs so quoted values are consumed in full.
    let step1 = redact_kv_pairs(raw);
    let step2 = redact_percent_encoded_kv_pairs(&step1);
    let step3 = SecretScrubber::new().scrub(&step2);
    // Collapse any double-marker artifacts introduced when SecretScrubber scans
    // an already-redacted quoted assignment such as `api_key="[REDACTED]"`.
    let step4 = collapse_quoted_redacted_artifacts(&step3);
    let step5 = redact_auth_scheme_tokens(&step4);
    let step6 = redact_standalone_jwts(&step5);
    let step7 = redact_emails(&step6);
    let collapsed = collapse_whitespace(&step7);
    truncate_chars(&collapsed, MAX_DIAGNOSTIC_SNIPPET_CHARS)
}

fn collapse_quoted_redacted_artifacts(text: &str) -> String {
    text.replace("=[REDACTED]\"[REDACTED]\"", "=\"[REDACTED]\"")
        .replace("=[REDACTED]'[REDACTED]'", "='[REDACTED]'")
        .replace("=[REDACTED]\\\"[REDACTED]\\\"", "=\\\"[REDACTED]\\\"")
        .replace("=[REDACTED]]", "=[REDACTED]")
        .replace(": [REDACTED]]", ": [REDACTED]")
        .replace(":[REDACTED]]", ":[REDACTED]")
}

fn is_http_header_line_key(raw_key: &str) -> bool {
    matches!(
        raw_key.trim().to_ascii_lowercase().as_str(),
        "proxy-authorization"
            | "authorization"
            | "x-auth-token"
            | "x-api-key"
            | "x-goog-api-key"
            | "set-cookie"
            | "cookie"
    )
}

fn is_sensitive_kv_key(raw_key: &str) -> bool {
    let key = raw_key.trim().to_ascii_lowercase();
    if key.is_empty() {
        return false;
    }
    const EXACT: &[&str] = &[
        "access_key",
        "access_token",
        "api_key",
        "apikey",
        "app_key",
        "auth",
        "authorization",
        "awsaccesskeyid",
        "client_key",
        "client_secret",
        "cookie",
        "credential",
        "id_token",
        "jsessionid",
        "key",
        "pass",
        "passwd",
        "password",
        "phpsessid",
        "private_key",
        "refresh_token",
        "sas",
        "secret",
        "session",
        "session_id",
        "sessionid",
        "set-cookie",
        "sig",
        "signature",
        "token",
    ];
    if EXACT.contains(&key.as_str()) {
        return true;
    }
    const SUFFIXES: &[&str] = &[
        "_api_key",
        "-api_key",
        "_apikey",
        "-apikey",
        "_credential",
        "-credential",
        "_key",
        "-key",
        "_pass",
        "-pass",
        "_passwd",
        "-passwd",
        "_password",
        "-password",
        "_secret",
        "-secret",
        "_session",
        "-session",
        "_session_id",
        "-session_id",
        "_sessionid",
        "-sessionid",
        "_sig",
        "-sig",
        "_signature",
        "-signature",
        "_token",
        "-token",
    ];
    SUFFIXES.iter().any(|suffix| key.ends_with(suffix))
}

fn count_leading_backslashes(bytes: &[u8], pos: usize) -> usize {
    let mut n = 0usize;
    while pos + n < bytes.len() && bytes[pos + n] == b'\\' && n < 4 {
        n += 1;
    }
    n
}

fn redact_kv_pairs(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0usize;
    let mut idx = 0usize;

    while idx < bytes.len() {
        let sep = bytes[idx];
        if sep != b'=' && sep != b':' {
            idx += 1;
            continue;
        }
        // Skip URL scheme `://` colons.
        if sep == b':' && idx + 2 < bytes.len() && bytes[idx + 1] == b'/' && bytes[idx + 2] == b'/'
        {
            idx += 3;
            continue;
        }
        let Some((key_start, key_slice)) = extract_kv_key(text, idx) else {
            idx += 1;
            continue;
        };
        if key_start < copied || !is_sensitive_kv_key(key_slice) {
            idx += 1;
            continue;
        }
        // Advance past optional whitespace after separator.
        let mut cursor = idx + 1;
        while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
            cursor += 1;
        }
        if cursor >= bytes.len() {
            idx += 1;
            continue;
        }
        let consume_header_line = sep == b':' && is_http_header_line_key(key_slice);
        let (val_start, val_end) = consume_kv_value(text, cursor, consume_header_line);
        if val_end > val_start && &text[val_start..val_end] != REDACTED {
            out.push_str(&text[copied..val_start]);
            out.push_str(REDACTED);
            copied = val_end;
            idx = val_end;
            continue;
        }
        idx = val_end.max(idx + 1);
    }

    out.push_str(&text[copied..]);
    out
}

fn extract_kv_key(text: &str, sep_idx: usize) -> Option<(usize, &str)> {
    let bytes = text.as_bytes();
    let mut end = sep_idx;
    while end > 0 && matches!(bytes[end - 1], b' ' | b'\t') {
        end -= 1;
    }
    if end == 0 {
        return None;
    }
    // Strip optional closing quote (and preceding backslashes for escaped JSON `\"key\"`).
    let mut closing_quote = None;
    if matches!(bytes[end - 1], b'"' | b'\'') {
        closing_quote = Some(bytes[end - 1]);
        end -= 1;
        while end > 0 && bytes[end - 1] == b'\\' {
            end -= 1;
        }
    }
    let mut start = end;
    while start > 0 {
        let b = bytes[start - 1];
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.') {
            start -= 1;
        } else {
            break;
        }
    }
    if start == end {
        return None;
    }
    let mut key_span_start = start;
    if let Some(q) = closing_quote {
        if start > 0 && bytes[start - 1] == q {
            key_span_start = start - 1;
            while key_span_start > 0 && bytes[key_span_start - 1] == b'\\' {
                key_span_start -= 1;
            }
        }
    }
    Some((key_span_start, &text[start..end]))
}

fn consume_kv_value(text: &str, cursor: usize, consume_header_line: bool) -> (usize, usize) {
    let bytes = text.as_bytes();
    let bs = count_leading_backslashes(bytes, cursor);
    if cursor + bs < bytes.len() && matches!(bytes[cursor + bs], b'"' | b'\'') {
        let quote = bytes[cursor + bs];
        let val_start = cursor + bs + 1;
        let mut idx = val_start;
        while idx < bytes.len() {
            let b = bytes[idx];
            if b == b'\r' || b == b'\n' {
                break;
            }
            if bs == 0 {
                if b == b'\\' && idx + 1 < bytes.len() {
                    idx += 2;
                    continue;
                }
                if b == quote {
                    return (val_start, idx);
                }
                idx += 1;
            } else {
                let run = count_leading_backslashes(bytes, idx);
                if run >= bs && idx + run < bytes.len() && bytes[idx + run] == quote {
                    return (val_start, idx);
                }
                if run > 0 {
                    idx += run + usize::from(idx + run < bytes.len());
                    continue;
                }
                idx += 1;
            }
        }
        return (val_start, idx);
    }

    if consume_header_line {
        let mut idx = cursor;
        while idx < bytes.len() && !matches!(bytes[idx], b'\r' | b'\n') {
            idx += 1;
        }
        while idx > cursor && matches!(bytes[idx - 1], b' ' | b'\t') {
            idx -= 1;
        }
        return (cursor, idx);
    }

    let mut idx = cursor;
    while idx < bytes.len()
        && !matches!(
            bytes[idx],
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
        idx += 1;
    }
    (cursor, idx)
}

fn redact_percent_encoded_kv_pairs(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let lower_bytes = lower.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0usize;
    let mut idx = 0usize;

    while let Some(rel) = lower[idx..].find("%3d") {
        let eq = idx + rel;
        let mut key_start = eq;
        while key_start > 0 {
            let b = lower_bytes[key_start - 1];
            let allowed = b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.');
            if !allowed {
                break;
            }
            if key_start >= 3
                && lower_bytes[key_start - 3] == b'%'
                && lower_bytes[key_start - 2].is_ascii_hexdigit()
                && lower_bytes[key_start - 1].is_ascii_hexdigit()
            {
                break;
            }
            key_start -= 1;
        }
        let key = &text[key_start..eq];
        if key_start < eq && is_sensitive_kv_key(key) {
            let val_start = eq + 3;
            let mut val_end = val_start;
            while val_end < lower_bytes.len() {
                if matches!(
                    lower_bytes[val_end],
                    b' ' | b'\t'
                        | b'\r'
                        | b'\n'
                        | b'"'
                        | b'\''
                        | b'<'
                        | b'>'
                        | b')'
                        | b']'
                        | b'}'
                        | b';'
                ) {
                    break;
                }
                if lower_bytes[val_end..].starts_with(b"%26")
                    || lower_bytes[val_end..].starts_with(b"%23")
                    || lower_bytes[val_end..].starts_with(b"%20")
                {
                    break;
                }
                val_end += 1;
            }
            if val_end > val_start && &text[val_start..val_end] != REDACTED {
                out.push_str(&text[copied..val_start]);
                out.push_str(REDACTED);
                copied = val_end;
                idx = val_end;
                continue;
            }
        }
        idx = eq + 3;
    }

    out.push_str(&text[copied..]);
    out
}

fn redact_auth_scheme_tokens(text: &str) -> String {
    let mut current = text.to_owned();
    for scheme in ["bearer", "basic"] {
        current = redact_scheme_value(&current, scheme, false);
    }
    for scheme in ["token", "apikey"] {
        current = redact_scheme_value(&current, scheme, true);
    }
    current
}

fn looks_like_opaque_token(value: &str) -> bool {
    if value.len() < 12 {
        return false;
    }
    value
        .bytes()
        .any(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_' | b'+' | b'/' | b'='))
}

fn redact_scheme_value(text: &str, scheme_lower: &str, require_opaque: bool) -> String {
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
        if cursor >= bytes.len() {
            continue;
        }
        let (val_start, val_end, was_quoted) = if matches!(bytes[cursor], b'"' | b'\'') {
            let quote = bytes[cursor];
            let inner_start = cursor + 1;
            let mut inner_end = inner_start;
            while inner_end < bytes.len()
                && bytes[inner_end] != quote
                && !matches!(bytes[inner_end], b'\r' | b'\n')
            {
                inner_end += 1;
            }
            (inner_start, inner_end, true)
        } else {
            let mut raw_end = cursor;
            while raw_end < bytes.len()
                && !matches!(
                    bytes[raw_end],
                    b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b',' | b';' | b')' | b']' | b'}'
                )
            {
                raw_end += 1;
            }
            (cursor, raw_end, false)
        };
        let value = &text[val_start..val_end];
        let should_redact = val_end > val_start
            && value != REDACTED
            && (!require_opaque || was_quoted || looks_like_opaque_token(value));
        if should_redact {
            out.push_str(&text[copied..val_start]);
            out.push_str(REDACTED);
            copied = val_end;
            search = val_end;
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn is_b64url_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')
}

/// Scrubs standalone 3-segment base64url JWTs (`eyJ... . eyJ... . ...`).
fn redact_standalone_jwts(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0usize;
    let mut idx = 0usize;

    while let Some(rel) = text[idx..].find("eyJ") {
        let start = idx + rel;
        let left_ok = start == 0 || !is_b64url_byte(bytes[start - 1]);
        if !left_ok {
            idx = start + 3;
            continue;
        }
        let mut s1_end = start;
        while s1_end < bytes.len() && is_b64url_byte(bytes[s1_end]) {
            s1_end += 1;
        }
        if s1_end - start >= 11
            && s1_end < bytes.len()
            && bytes[s1_end] == b'.'
            && text[s1_end + 1..].starts_with("eyJ")
        {
            let s2_start = s1_end + 1;
            let mut s2_end = s2_start;
            while s2_end < bytes.len() && is_b64url_byte(bytes[s2_end]) {
                s2_end += 1;
            }
            if s2_end - s2_start >= 11 && s2_end < bytes.len() && bytes[s2_end] == b'.' {
                let s3_start = s2_end + 1;
                let mut s3_end = s3_start;
                while s3_end < bytes.len() && is_b64url_byte(bytes[s3_end]) {
                    s3_end += 1;
                }
                if s3_end - s3_start >= 8 {
                    out.push_str(&text[copied..start]);
                    out.push_str(REDACTED);
                    copied = s3_end;
                    idx = s3_end;
                    continue;
                }
            }
        }
        idx = start + 3;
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
        // Skip URL redaction markers like `https://[REDACTED]@host` without
        // subtracting byte lengths across potential multi-byte UTF-8 boundaries.
        if text[..at].ends_with(REDACTED) {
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
            if creds_configured == Some(false) {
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
