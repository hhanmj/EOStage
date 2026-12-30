//! Opt-in diagnostic switches, secret scrubbing, and on-failure upstream
//! service health diagnostics.
//!
//! Reading diagnostic environment flags stays in this module so provider
//! modules with strict isolation contracts (for example `usgs_m2m`) never gain
//! a direct `std::env` boundary. Nothing here logs or retains credentials,
//! tokens, or signed query strings.

use std::collections::{BTreeMap, HashMap};
use std::io::Read as _;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};
use zeroize::Zeroize;

use insar_core::{ContractError, ProviderNetworkPolicy};
pub use insar_core::{
    CredentialPresenceReport, CredentialSource, DiagnosticContractError, ErrorDiagnosticContext,
    ServiceHealth, UpstreamOutageReport, MAX_BANNER_SUMMARY_CHARS,
};

/// Default process-level TTL for cached upstream outage probes (5 minutes).
pub const DEFAULT_UPSTREAM_STATUS_TTL: Duration = Duration::from_secs(300);

/// Default bounded timeout for a single keyless upstream status probe.
pub const DEFAULT_UPSTREAM_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Hard upper bound on bytes read from an upstream status response body.
const MAX_PROBE_BODY_BYTES: u64 = 16 * 1024;

const REDACTED: &str = "[REDACTED]";

/// Shared parser for the `INSAR_DIAGNOSTIC_*` opt-in switches.
fn parse_diagnostic_gate_value(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes"
    )
}

/// Whether the `INSAR_DIAGNOSTIC_USGS_M2M` opt-in is enabled.
/// Emits only mapped error codes, upstream M2M `errorCode` values, HTTP
/// statuses and sanitized messages -- never the username or Application Token.
pub fn usgs_m2m_login_diagnostic_enabled() -> bool {
    std::env::var("INSAR_DIAGNOSTIC_USGS_M2M")
        .ok()
        .is_some_and(|value| parse_diagnostic_gate_value(&value))
}

/// Reusable secret scrubber for error strings, HTTP headers, signed URLs,
/// redirect targets, and upstream status banners.
///
/// Registered secret values are zeroized when the scrubber is dropped.
#[derive(Default)]
pub struct SecretScrubber {
    secrets: Vec<String>,
}

impl Drop for SecretScrubber {
    fn drop(&mut self) {
        for secret in &mut self.secrets {
            secret.zeroize();
        }
    }
}

impl SecretScrubber {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_secret(mut self, secret: impl AsRef<str>) -> Self {
        self.add_secret(secret);
        self
    }

    pub fn with_secrets<I, S>(mut self, secrets: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for secret in secrets {
            self.add_secret(secret);
        }
        self
    }

    pub fn add_secret(&mut self, secret: impl AsRef<str>) {
        let trimmed = secret.as_ref().trim();
        if !trimmed.is_empty() && !self.secrets.iter().any(|existing| existing == trimmed) {
            self.secrets.push(trimmed.to_owned());
        }
    }

    /// Scrubs registered secrets (plaintext, RFC 3986 percent-encoded upper and
    /// lower case, and form-urlencoded `+` variants), sensitive HTTP headers,
    /// inline URL `user:password@` credentials, and signed/secret query
    /// parameters from `text`.
    pub fn scrub(&self, text: &str) -> String {
        let mut scrubbed = text.to_owned();
        // Replace the longest registered secret first so a shorter secret that
        // is a prefix of a longer one never leaves the longer suffix exposed.
        let mut secrets: Vec<&String> = self.secrets.iter().collect();
        secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
        for secret in secrets {
            scrubbed = replace_secret_variants(&scrubbed, secret);
        }
        scrubbed = redact_sensitive_headers(&scrubbed);
        scrubbed = redact_url_userinfo(&scrubbed);
        scrubbed = redact_sensitive_key_values(&scrubbed);
        scrubbed = redact_percent_encoded_targets(&scrubbed);
        scrubbed
    }

    /// Scrubs a URL or redirect target, removing registered secrets, embedded
    /// `user:password@` authority credentials, and sensitive query parameters.
    pub fn scrub_url(&self, raw_url: &str) -> String {
        self.scrub(raw_url.trim())
    }

    /// Scrubs `text`, collapses consecutive whitespace into single spaces, and
    /// caps the resulting string to at most `max_chars` Unicode scalar values.
    pub fn scrub_and_cap(&self, text: &str, max_chars: usize) -> String {
        let scrubbed = self.scrub(text);
        let collapsed = collapse_whitespace(&scrubbed);
        truncate_chars(&collapsed, max_chars)
    }
}

/// Percent-encodes non-unreserved ASCII bytes in a secret so URL-encoded
/// occurrences inside error strings or redirect URLs are also scrubbed.
fn percent_encode_secret(secret: &str) -> String {
    let mut encoded = String::with_capacity(secret.len() * 2);
    for byte in secret.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn replace_secret_variants(text: &str, secret: &str) -> String {
    let mut scrubbed = text.replace(secret, REDACTED);
    let encoded_upper = percent_encode_secret(secret);
    if encoded_upper != secret {
        scrubbed = scrubbed.replace(&encoded_upper, REDACTED);
        let encoded_lower = encoded_upper.to_ascii_lowercase();
        scrubbed = scrubbed.replace(&encoded_lower, REDACTED);
        if encoded_upper.contains("%20") {
            let plus_upper = encoded_upper.replace("%20", "+");
            scrubbed = scrubbed.replace(&plus_upper, REDACTED);
            let plus_lower = encoded_lower.replace("%20", "+");
            scrubbed = scrubbed.replace(&plus_lower, REDACTED);
        }
    }
    scrubbed
}

/// Scrubs explicit secret values (both plaintext and URL percent-encoded),
/// sensitive HTTP headers, inline URL `user:password@` credentials, and
/// sensitive query/header tokens from diagnostic or error messages.
pub fn redact_secret(text: &str, secrets: &[&str]) -> String {
    SecretScrubber::new()
        .with_secrets(secrets.iter().copied())
        .scrub(text)
}

/// Header names whose complete value is credential material. `authorization`
/// and `proxy-authorization` carry arbitrary schemes (`Bearer`, `Basic`,
/// `NTLM`, `Negotiate`, `SharedKey`, `ApiKey`, ...), so the whole value is
/// redacted regardless of scheme.
const SENSITIVE_HEADER_NAMES: &[&str] = &[
    "proxy-authorization",
    "authorization",
    "x-auth-token",
    "x-api-key",
    "x-goog-api-key",
    "set-cookie",
    "cookie",
];

fn redact_sensitive_headers(text: &str) -> String {
    let mut current = text.to_owned();
    for name in SENSITIVE_HEADER_NAMES {
        current = redact_header_name(&current, name);
    }
    current
}

fn redact_header_name(text: &str, name: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0usize;
    let mut search = 0usize;
    while let Some(relative) = lower[search..].find(name) {
        let start = search + relative;
        let end = start + name.len();
        search = end;
        let left_ok = start == 0 || {
            let previous = bytes[start - 1];
            !previous.is_ascii_alphanumeric() && previous != b'-' && previous != b'_'
        };
        if !left_ok {
            continue;
        }
        if let Some((value_start, value_end)) = sensitive_header_value_range(text, end) {
            out.push_str(&text[copied..value_start]);
            out.push_str(REDACTED);
            copied = value_end;
            search = value_end.max(end);
        }
    }
    out.push_str(&text[copied..]);
    out
}

#[derive(Clone, Copy)]
enum HeaderQuoteKind {
    None,
    Plain(u8),
    Escaped { quote: u8, backslashes: usize },
}

fn count_backslashes_before_quote(bytes: &[u8], start: usize) -> Option<(usize, u8)> {
    let mut bs = 0usize;
    while start + bs < bytes.len() && bytes[start + bs] == b'\\' && bs < 4 {
        bs += 1;
    }
    if start + bs < bytes.len() && matches!(bytes[start + bs], b'"' | b'\'') {
        Some((bs, bytes[start + bs]))
    } else {
        None
    }
}

/// Recognises `Name: value`, JSON-quoted `"Name": "value"`, escaped nested JSON
/// `\"Name\":\"value\"` / `\\\"Name\\\":\\\"value\\\"`, and `Name = value`
/// after a sensitive header name, returning the value byte range to redact.
fn sensitive_header_value_range(text: &str, name_end: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut cursor = name_end;
    while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
        cursor += 1;
    }
    if let Some((bs, _quote)) = count_backslashes_before_quote(bytes, cursor) {
        cursor += bs + 1;
    }
    while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
        cursor += 1;
    }
    if cursor >= bytes.len() || !matches!(bytes[cursor], b':' | b'=') {
        return None;
    }
    cursor += 1;
    while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
        cursor += 1;
    }
    let quote = if let Some((bs, q)) = count_backslashes_before_quote(bytes, cursor) {
        cursor += bs + 1;
        if bs == 0 {
            HeaderQuoteKind::Plain(q)
        } else {
            HeaderQuoteKind::Escaped {
                quote: q,
                backslashes: bs,
            }
        }
    } else {
        HeaderQuoteKind::None
    };
    Some((cursor, header_value_end(text, cursor, quote)))
}

fn header_value_end(text: &str, from: usize, quote: HeaderQuoteKind) -> usize {
    let bytes = text.as_bytes();
    let mut index = from;
    match quote {
        HeaderQuoteKind::Plain(quote) => {
            while index < bytes.len() {
                let byte = bytes[index];
                if byte == b'\\' && index + 1 < bytes.len() {
                    index += 2;
                    continue;
                }
                if byte == quote || byte == b'\r' || byte == b'\n' {
                    break;
                }
                index += 1;
            }
        }
        HeaderQuoteKind::Escaped { quote, backslashes } => {
            while index < bytes.len() {
                let byte = bytes[index];
                if byte == b'\r' || byte == b'\n' {
                    break;
                }
                if byte == b'\\' {
                    let mut run = 0usize;
                    while index + run < bytes.len() && bytes[index + run] == b'\\' {
                        run += 1;
                    }
                    if index + run < bytes.len() && bytes[index + run] == quote {
                        if run == backslashes {
                            break;
                        }
                        // Deeper escaped quote inside the nested value (e.g. `\\\"` inside `\"...\"`).
                        index += run + 1;
                        continue;
                    }
                    index += run;
                    continue;
                }
                index += 1;
            }
        }
        HeaderQuoteKind::None => {
            while index < bytes.len() {
                if bytes[index] == b'\\' && index + 1 < bytes.len() {
                    // Backslash-escaped quote inside a JSON string value.
                    index += 2;
                    continue;
                }
                match bytes[index] {
                    b'\r' | b'\n' | b'"' | b'\'' | b'}' | b']' | b'<' | b'>' => break,
                    _ => index += 1,
                }
            }
            while index > from && matches!(bytes[index - 1], b' ' | b'\t') {
                index -= 1;
            }
        }
    }
    index
}

fn redact_url_userinfo(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut remaining = text;
    while let Some(scheme_pos) = remaining.find("://") {
        let prefix_end = scheme_pos + 3;
        result.push_str(&remaining[..prefix_end]);
        remaining = &remaining[prefix_end..];
        let authority_end = remaining
            .find(['/', '?', '#', ' ', '"', '\'', ')', '\r', '\n'])
            .unwrap_or(remaining.len());
        let authority = &remaining[..authority_end];
        if let Some(at_pos) = authority.rfind('@') {
            result.push_str("[REDACTED]@");
            result.push_str(&authority[at_pos + 1..]);
        } else {
            result.push_str(authority);
        }
        remaining = &remaining[authority_end..];
    }
    result.push_str(remaining);
    result
}

/// Sensitive query/form/header assignment keys. Any key ending in one of the
/// credential-bearing suffixes (`oauth_token`, `id_token`, `auth_token`,
/// `api_token`, `proxy_password`, `shared_secret`, `x-amz-security-token`, ...)
/// is treated as credential material, not only a fixed whitelist.
fn is_sensitive_assignment_key(key: &str) -> bool {
    let key = key.trim().to_ascii_lowercase();
    if key.is_empty() {
        return false;
    }
    const EXACT: &[&str] = &[
        "api_key",
        "apikey",
        "authorization",
        "credential",
        "passwd",
        "password",
        "sas",
        "secret",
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
        "_passwd",
        "-passwd",
        "_password",
        "-password",
        "_secret",
        "-secret",
        "_sig",
        "-sig",
        "_signature",
        "-signature",
        "_token",
        "-token",
    ];
    SUFFIXES.iter().any(|suffix| key.ends_with(suffix))
}

fn redact_sensitive_key_values(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0usize;
    let mut index = 0usize;
    while let Some(relative) = text[index..].find('=') {
        let equals = index + relative;
        let key_start = assignment_key_start(bytes, equals);
        let raw_key = text[key_start..equals]
            .trim_matches(|character: char| matches!(character, '"' | '\'' | '[' | ']'));
        if key_start < equals && is_sensitive_assignment_key(raw_key) {
            let value_start = equals + 1;
            let value_end = plain_value_end(text, value_start);
            out.push_str(&text[copied..value_start]);
            out.push_str(REDACTED);
            copied = value_end;
            index = value_end.max(value_start);
        } else {
            index = equals + 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn assignment_key_start(bytes: &[u8], equals: usize) -> usize {
    let mut start = equals;
    while start > 0 {
        let previous = bytes[start - 1];
        if previous.is_ascii_alphanumeric() || matches!(previous, b'_' | b'-' | b'.' | b'[' | b']')
        {
            start -= 1;
        } else {
            break;
        }
    }
    start
}

fn plain_value_end(text: &str, from: usize) -> usize {
    let bytes = text.as_bytes();
    let mut index = from;
    while index < bytes.len() {
        match bytes[index] {
            b'&' | b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b'#' | b')' | b']' | b'}'
            | b';' | b'<' | b'>' => break,
            _ => index += 1,
        }
    }
    index
}

/// Redacts percent-encoded redirect targets and query strings
/// (`redirect_uri=https%3A%2F%2Falice%3Ahunter2%40host%2Fcb%3Faccess_token%3D...`):
/// encoded userinfo after `%3A%2F%2F` and encoded `key%3Dvalue` assignments for
/// sensitive keys.
fn redact_percent_encoded_targets(text: &str) -> String {
    let userinfo = redact_percent_encoded_userinfo(text);
    redact_percent_encoded_assignments(&userinfo)
}

fn find_ascii_ci(lower: &str, from: usize, needle_lower: &str) -> Option<usize> {
    lower[from..]
        .find(needle_lower)
        .map(|relative| from + relative)
}

fn ascii_token_at(bytes: &[u8], index: usize, token: &[u8]) -> bool {
    bytes.len() >= index + token.len() && &bytes[index..index + token.len()] == token
}

fn redact_percent_encoded_userinfo(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let lower_bytes = lower.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0usize;
    let mut search = 0usize;
    while let Some(start) = find_ascii_ci(&lower, search, "%3a%2f%2f") {
        let authority_start = start + "%3a%2f%2f".len();
        let authority_end = percent_authority_end(lower_bytes, authority_start);
        if let Some(relative) = lower[authority_start..authority_end].rfind("%40") {
            let userinfo_end = authority_start + relative;
            if userinfo_end > copied {
                out.push_str(&text[copied..authority_start]);
                out.push_str(REDACTED);
                copied = userinfo_end;
            }
        }
        search = authority_end;
    }
    out.push_str(&text[copied..]);
    out
}

fn percent_authority_end(bytes: &[u8], from: usize) -> usize {
    let mut index = from;
    while index < bytes.len() {
        if matches!(
            bytes[index],
            b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b'<' | b'>' | b')' | b'&'
        ) {
            break;
        }
        if ascii_token_at(bytes, index, b"%2f")
            || ascii_token_at(bytes, index, b"%3f")
            || ascii_token_at(bytes, index, b"%23")
        {
            break;
        }
        index += 1;
    }
    index
}

fn redact_percent_encoded_assignments(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let lower_bytes = lower.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0usize;
    let mut index = 0usize;
    while let Some(start) = find_ascii_ci(&lower, index, "%3d") {
        let key_start = percent_assignment_key_start(lower_bytes, start);
        let decoded_key = percent_decode_key(&text[key_start..start]);
        if key_start < start && is_sensitive_assignment_key(&decoded_key) {
            let value_start = start + 3;
            let value_end = percent_value_end(lower_bytes, value_start);
            out.push_str(&text[copied..value_start]);
            out.push_str(REDACTED);
            copied = value_end;
            index = value_end.max(value_start);
        } else {
            index = start + 3;
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn percent_assignment_key_start(bytes: &[u8], end: usize) -> usize {
    let mut start = end;
    while start > 0 {
        let previous = bytes[start - 1];
        let allowed = previous.is_ascii_alphanumeric() || matches!(previous, b'_' | b'-' | b'.');
        if !allowed {
            break;
        }
        // Never swallow the trailing hex digit of a preceding `%XX` escape.
        if start >= 3
            && bytes[start - 3] == b'%'
            && bytes[start - 2].is_ascii_hexdigit()
            && bytes[start - 1].is_ascii_hexdigit()
        {
            break;
        }
        start -= 1;
    }
    start
}

fn percent_value_end(bytes: &[u8], from: usize) -> usize {
    let mut index = from;
    while index < bytes.len() {
        if matches!(
            bytes[index],
            b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b'<' | b'>' | b')' | b']' | b'}' | b';'
        ) {
            break;
        }
        if ascii_token_at(bytes, index, b"%26")
            || ascii_token_at(bytes, index, b"%23")
            || ascii_token_at(bytes, index, b"%20")
        {
            break;
        }
        index += 1;
    }
    index
}

fn percent_decode_key(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
            {
                decoded.push((high << 4) | low);
                index += 3;
                continue;
            }
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_ws = false;
    for ch in input.chars() {
        if ch.is_whitespace() || ch.is_control() {
            if !prev_ws && !out.is_empty() {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut chars = input.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() && max_chars >= 3 {
        let mut shortened: String = collected.chars().take(max_chars - 3).collect();
        shortened.push_str("...");
        shortened
    } else {
        collected
    }
}

/// Determines whether an `Authorization` header may be preserved across an HTTP
/// redirect. Returns `true` only when `origin_url` and `target_url` share the
/// exact same `(scheme, host, effective_port)` origin, preventing bearer-token
/// leakage onto cross-origin presigned S3 / CDN redirect targets.
pub fn should_preserve_authorization_on_redirect(origin_url: &str, target_url: &str) -> bool {
    let (Some(origin), Some(target)) = (parse_url_origin(origin_url), parse_url_origin(target_url))
    else {
        return false;
    };
    origin == target
}

fn parse_url_origin(raw: &str) -> Option<(String, String, u16)> {
    let trimmed = raw.trim();
    let (scheme_raw, after_scheme) = trimmed.split_once("://")?;
    let scheme = scheme_raw.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "https" => 443u16,
        "http" => 80u16,
        _ => return None,
    };
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if authority.is_empty() {
        return None;
    }
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    let (host_raw, port) = if let Some(bracket_end) = host_port.find(']') {
        let host_part = &host_port[..=bracket_end];
        let rest = &host_port[bracket_end + 1..];
        if let Some(port_str) = rest.strip_prefix(':') {
            (host_part, port_str.parse::<u16>().ok()?)
        } else if rest.is_empty() {
            (host_part, default_port)
        } else {
            return None;
        }
    } else if let Some((h, p)) = host_port.rsplit_once(':') {
        (h, p.parse::<u16>().ok()?)
    } else {
        (host_port, default_port)
    };
    if host_raw.is_empty() {
        return None;
    }
    Some((scheme, host_raw.to_ascii_lowercase(), port))
}

/// Classification of an upstream provider request failure used to gate
/// on-failure status probing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpstreamFailureKind {
    Timeout,
    DnsFailure,
    TlsFailure,
    /// Connection reset, body disconnect or other transport interruption.
    TransportFailure,
    Http5xx(u16),
    Http4xx(u16),
    Cancelled,
    Other,
}

impl UpstreamFailureKind {
    /// Returns `true` only when the failure warrants an on-failure upstream
    /// status probe (network timeout, DNS/TLS/transport failure, or HTTP 5xx).
    /// Happy-path requests, 4xx client/auth errors, local certificate trust
    /// problems, and user cancellations never trigger upstream probes.
    pub const fn should_probe_upstream_status(self) -> bool {
        matches!(
            self,
            Self::Timeout
                | Self::DnsFailure
                | Self::TlsFailure
                | Self::TransportFailure
                | Self::Http5xx(_)
        )
    }
}

/// Configuration for a single keyless upstream status probe adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpstreamAdapterConfig {
    pub provider_id: String,
    pub probe_url: String,
    pub status_page_url: String,
    pub timeout: Duration,
    /// Statuses that confirm origin reachability for this reviewed probe
    /// target. Mirrors `contracts/v3/provider-endpoints.v1.json`.
    pub accepted_status: Vec<u16>,
    /// Channel/app proxy policy the probe must respect; a probe never bypasses
    /// a user-configured proxy.
    pub network_policy: ProviderNetworkPolicy,
}

struct AdapterTarget {
    canonical_id: &'static str,
    probe_url: &'static str,
    status_page_url: &'static str,
    accepted_status: &'static [u16],
}

/// Returns the canonical status-adapter id for a supported upstream provider
/// name or alias.
///
/// The Earthdata/ASF id is `asf_earthdata` so it joins `credential_presence`
/// and `upstream_status` entries inside `ServiceReadiness`.
pub fn canonical_upstream_provider_id(provider_id: &str) -> Option<&'static str> {
    adapter_target(provider_id).map(|target| target.canonical_id)
}

fn adapter_target(provider_id: &str) -> Option<AdapterTarget> {
    let normalized = provider_id.trim().to_ascii_lowercase();
    let target = match normalized.as_str() {
        "asf" | "earthdata" | "asf_earthdata" => AdapterTarget {
            canonical_id: "asf_earthdata",
            // Registry id `asf_search_api`: keyless Sentinel-1 count query;
            // the bare parameterless endpoint answers HTTP 400.
            probe_url:
                "https://api.daac.asf.alaska.edu/services/search/param?dataset=SENTINEL-1&maxResults=1&output=count",
            status_page_url: "https://search.asf.alaska.edu/",
            accepted_status: &[200],
        },
        "cdse" => AdapterTarget {
            canonical_id: "cdse",
            // Registry id `cdse_odata_products`.
            probe_url: "https://catalogue.dataspace.copernicus.eu/odata/v1/Products?$top=1",
            status_page_url: "https://dataspace.copernicus.eu/",
            accepted_status: &[200],
        },
        "usgs_m2m" | "usgs" => AdapterTarget {
            canonical_id: "usgs_m2m",
            // Registry id `usgs_m2m_stable`: keyless origin reachability; the
            // root answers 404/405 for a parameterless GET, which still proves
            // the origin is alive.
            probe_url: crate::usgs_m2m::USGS_M2M_STABLE_ORIGIN,
            status_page_url: "https://earthexplorer.usgs.gov/",
            accepted_status: &[200, 401, 403, 404, 405],
        },
        "planetary_computer" | "mpc" | "microsoft.planetary-computer" => AdapterTarget {
            canonical_id: "planetary_computer",
            // Registry id `planetary_computer_stac`.
            probe_url: crate::catalog::MPC_REVIEWED_STAC_ENDPOINT,
            status_page_url: "https://planetarycomputer.microsoft.com/",
            accepted_status: &[200],
        },
        "earth_search" | "earth_search_stac" | "element84.earth-search" => AdapterTarget {
            canonical_id: "earth_search",
            // Registry id `earth_search_stac`.
            probe_url: "https://earth-search.aws.element84.com/v1/",
            status_page_url: "https://earth-search.aws.element84.com/v1/",
            accepted_status: &[200],
        },
        _ => return None,
    };
    Some(target)
}

/// Returns the default keyless status-probe adapter configuration for a
/// supported upstream provider using the system network policy.
pub fn default_upstream_adapter_config(provider_id: &str) -> Option<UpstreamAdapterConfig> {
    default_upstream_adapter_config_with_policy(provider_id, ProviderNetworkPolicy::system())
}

/// Returns the default adapter configuration bound to the provider's channel
/// network policy, so probes follow a user-configured proxy.
pub fn default_upstream_adapter_config_with_policy(
    provider_id: &str,
    network_policy: ProviderNetworkPolicy,
) -> Option<UpstreamAdapterConfig> {
    let target = adapter_target(provider_id)?;
    Some(UpstreamAdapterConfig {
        provider_id: target.canonical_id.to_owned(),
        probe_url: target.probe_url.to_owned(),
        status_page_url: target.status_page_url.to_owned(),
        timeout: DEFAULT_UPSTREAM_PROBE_TIMEOUT,
        accepted_status: target.accepted_status.to_vec(),
        network_policy,
    })
}

#[derive(Clone, Debug)]
struct CachedOutageEntry {
    report: UpstreamOutageReport,
    expires_at: Instant,
}

#[derive(Default)]
struct InFlightState {
    done: bool,
    report: Option<UpstreamOutageReport>,
}

/// Per-provider singleflight slot so concurrent failures for the same provider
/// coalesce into one probe instead of a probe storm.
struct InFlightProbe {
    state: Mutex<InFlightState>,
    ready: Condvar,
}

impl InFlightProbe {
    fn new() -> Self {
        Self {
            state: Mutex::new(InFlightState::default()),
            ready: Condvar::new(),
        }
    }

    fn complete(&self, report: Option<UpstreamOutageReport>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.report = report;
        state.done = true;
        self.ready.notify_all();
    }

    fn wait(&self) -> Option<UpstreamOutageReport> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while !state.done {
            state = self.ready.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        state.report.clone()
    }
}

/// Leader guard: always completes the singleflight slot and releases it, even
/// if the probe unexpectedly unwinds.
struct InFlightLeader<'a> {
    cache: &'a UpstreamStatusCache,
    provider_id: String,
    slot: Arc<InFlightProbe>,
    completed: bool,
}

impl InFlightLeader<'_> {
    fn complete(mut self, report: UpstreamOutageReport) {
        self.completed = true;
        self.slot.complete(Some(report));
        self.cache.finish_in_flight(&self.provider_id);
    }
}

impl Drop for InFlightLeader<'_> {
    fn drop(&mut self) {
        if !self.completed {
            self.slot.complete(None);
            self.cache.finish_in_flight(&self.provider_id);
        }
    }
}

/// Process-level TTL cache preventing retry amplification across concurrent
/// or repeated upstream failures for the same provider.
pub struct UpstreamStatusCache {
    ttl: Duration,
    entries: Mutex<BTreeMap<String, CachedOutageEntry>>,
    in_flight: Mutex<BTreeMap<String, Arc<InFlightProbe>>>,
}

impl UpstreamStatusCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entries: Mutex::new(BTreeMap::new()),
            in_flight: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    pub fn get_fresh(&self, provider_id: &str) -> Option<UpstreamOutageReport> {
        let now = Instant::now();
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.get(provider_id)?;
        if now < entry.expires_at {
            return Some(entry.report.clone());
        }
        guard.remove(provider_id);
        None
    }

    pub fn insert(&self, report: UpstreamOutageReport) {
        if self.ttl.is_zero() {
            return;
        }
        let expires_at = Instant::now() + self.ttl;
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(
            report.provider_id.clone(),
            CachedOutageEntry { report, expires_at },
        );
    }

    /// Returns all currently non-expired cached reports without performing any
    /// network I/O.
    pub fn snapshot_fresh(&self) -> Vec<UpstreamOutageReport> {
        let now = Instant::now();
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, entry| now < entry.expires_at);
        guard.values().map(|entry| entry.report.clone()).collect()
    }

    pub fn clear(&self) {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear();
        self.in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    fn begin_in_flight(
        &self,
        provider_id: &str,
    ) -> Result<(Arc<InFlightProbe>, bool), Arc<InFlightProbe>> {
        let mut guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(provider_id) {
            return Err(Arc::clone(existing));
        }
        let slot = Arc::new(InFlightProbe::new());
        guard.insert(provider_id.to_owned(), Arc::clone(&slot));
        Ok((slot, true))
    }

    fn finish_in_flight(&self, provider_id: &str) {
        self.in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(provider_id);
    }
}

static GLOBAL_UPSTREAM_STATUS_CACHE: OnceLock<UpstreamStatusCache> = OnceLock::new();

/// Shared process-level upstream status cache (300s TTL per `provider_id`).
pub fn global_upstream_status_cache() -> &'static UpstreamStatusCache {
    GLOBAL_UPSTREAM_STATUS_CACHE
        .get_or_init(|| UpstreamStatusCache::new(DEFAULT_UPSTREAM_STATUS_TTL))
}

fn is_confirmed_outage(report: &UpstreamOutageReport) -> bool {
    matches!(
        report.status,
        ServiceHealth::Degraded | ServiceHealth::Outage
    )
}

/// Returns the confirmed non-operational (degraded/outage) cached reports from
/// the process-level cache. `Operational` and `Unknown` probe outcomes are
/// diagnostic-only and never pollute `ServiceReadiness.upstream_status`.
/// Strictly read-only with zero network activity.
pub fn cached_upstream_outage_reports() -> Vec<UpstreamOutageReport> {
    global_upstream_status_cache()
        .snapshot_fresh()
        .into_iter()
        .filter(is_confirmed_outage)
        .collect()
}

/// Probes upstream service health ONLY after a qualifying failure (timeout,
/// DNS/TLS/transport failure, or HTTP 5xx), using the process-level 300s TTL
/// cache. The probe follows the configured channel network policy.
pub fn probe_upstream_on_failure(
    provider_id: &str,
    failure: UpstreamFailureKind,
    scrubber: &SecretScrubber,
) -> Option<UpstreamOutageReport> {
    if !failure.should_probe_upstream_status() {
        return None;
    }
    let config = default_upstream_adapter_config(provider_id)?;
    probe_upstream_on_failure_with_config(
        &config,
        failure,
        global_upstream_status_cache(),
        scrubber,
    )
}

/// Loopback-testable on-failure upstream status probe with explicit adapter
/// configuration and cache instance. Concurrent failures for the same provider
/// coalesce into a single probe (singleflight) and reuse the TTL cache.
pub fn probe_upstream_on_failure_with_config(
    config: &UpstreamAdapterConfig,
    failure: UpstreamFailureKind,
    cache: &UpstreamStatusCache,
    scrubber: &SecretScrubber,
) -> Option<UpstreamOutageReport> {
    if !failure.should_probe_upstream_status() {
        return None;
    }
    if let Some(cached) = cache.get_fresh(&config.provider_id) {
        return Some(cached);
    }
    let slot = match cache.begin_in_flight(&config.provider_id) {
        Ok((slot, _)) => slot,
        Err(existing) => {
            return existing
                .wait()
                .or_else(|| cache.get_fresh(&config.provider_id));
        }
    };
    let leader = InFlightLeader {
        cache,
        provider_id: config.provider_id.clone(),
        slot,
        completed: false,
    };
    let report = if let Some(cached) = cache.get_fresh(&config.provider_id) {
        cached
    } else {
        let report = execute_keyless_status_probe(config, scrubber);
        cache.insert(report.clone());
        report
    };
    leader.complete(report.clone());
    Some(report)
}

/// Classifies a transport failure (`reqwest::Error`) into the shared
/// on-failure probe gate. Only timeouts, DNS/TLS/transport failures qualify;
/// local certificate trust or clock problems are not blamed on the upstream.
pub fn classify_transport_failure(error: &reqwest::Error) -> UpstreamFailureKind {
    if error.is_timeout() {
        return UpstreamFailureKind::Timeout;
    }
    if error.is_connect() {
        return classify_connect_failure_chain(&transport_error_chain(error));
    }
    if error.is_body() {
        return UpstreamFailureKind::TransportFailure;
    }
    UpstreamFailureKind::Other
}

fn classify_connect_failure_chain(chain: &str) -> UpstreamFailureKind {
    let lower = chain.to_ascii_lowercase();
    // Local trust store / system clock problems are not an upstream outage
    // signal; reporting them would blame the provider for local TLS failures.
    if lower.contains("certificate")
        || lower.contains("unknown issuer")
        || lower.contains("self signed")
        || lower.contains("self-signed")
        || lower.contains("not valid for")
        || lower.contains("invalid peer")
    {
        return UpstreamFailureKind::Other;
    }
    if lower.contains("tls")
        || lower.contains("ssl")
        || lower.contains("handshake")
        || lower.contains("protocol version")
    {
        return UpstreamFailureKind::TlsFailure;
    }
    // `is_connect` covers DNS resolution, TCP refusal and resets; these are
    // upstream reachability failures.
    UpstreamFailureKind::DnsFailure
}

fn transport_error_chain(error: &reqwest::Error) -> String {
    let mut chain = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        chain.push(' ');
        chain.push_str(&cause.to_string());
        source = cause.source();
    }
    chain
}

/// Classifies an HTTP failure status into the shared on-failure probe gate.
/// Only 5xx responses qualify; expected 4xx answers never probe.
pub const fn classify_status_failure(status: u16) -> UpstreamFailureKind {
    match status {
        500..=599 => UpstreamFailureKind::Http5xx(status),
        400..=499 => UpstreamFailureKind::Http4xx(status),
        _ => UpstreamFailureKind::Other,
    }
}

/// Shared provider-failure wiring point. Runs the keyless upstream status
/// probe through the process-level 300s TTL cache ONLY for a qualifying
/// failure, and returns the resulting sanitized report.
///
/// A disabled probe seat (`adapter == None`) and every non-qualifying failure
/// return `None` without performing any I/O, so happy-path requests and
/// expected 4xx answers pay nothing.
pub fn record_upstream_failure(
    adapter: Option<&UpstreamAdapterConfig>,
    failure: UpstreamFailureKind,
    scrubber: &SecretScrubber,
) -> Option<UpstreamOutageReport> {
    let adapter = adapter?;
    probe_upstream_on_failure_with_config(
        adapter,
        failure,
        global_upstream_status_cache(),
        scrubber,
    )
}

/// The fresh confirmed-outage cached report for a provider (300s TTL), if any.
/// Strictly read-only: performs no network or credential I/O.
pub fn upstream_outage_report_for(provider_id: &str) -> Option<UpstreamOutageReport> {
    let canonical = canonical_upstream_provider_id(provider_id)?;
    global_upstream_status_cache()
        .get_fresh(canonical)
        .filter(is_confirmed_outage)
}

/// Canonical upstream provider id implied by a provider `ContractError` code.
pub fn provider_id_for_error_code(code: &str) -> Option<&'static str> {
    if code.starts_with("ASF") || code.starts_with("CMR") || code == "V3_PROVIDER_TIMEOUT" {
        Some("asf_earthdata")
    } else if code.starts_with("CDSE_ODATA_")
        || code.starts_with("CDSE_OAUTH_")
        || code.starts_with("CDSE_QUICKLOOK_")
    {
        Some("cdse")
    } else if code.starts_with("USGS_M2M_") {
        Some("usgs_m2m")
    } else if code.starts_with("PLANETARY_COMPUTER_") {
        Some("planetary_computer")
    } else {
        None
    }
}

/// Diagnostic context for a provider `ContractError`: the fresh cached
/// confirmed-outage report for the provider implied by the error code.
pub fn upstream_diagnostic_for_error(error: &ContractError) -> Option<ErrorDiagnosticContext> {
    if let Some(provider_id) = provider_id_for_error_code(&error.code) {
        return upstream_outage_report_for(provider_id).map(|report| ErrorDiagnosticContext {
            upstream_outage: Some(report),
            credential_presence: None,
        });
    }
    if matches!(
        error.code.as_str(),
        "STAC_TIMEOUT" | "STAC_NETWORK_ERROR" | "STAC_SERVER_ERROR"
    ) {
        let provider_id = error
            .debug_context
            .get("provider_id")
            .and_then(serde_json::Value::as_str)
            .and_then(canonical_upstream_provider_id)?;
        if matches!(provider_id, "planetary_computer" | "earth_search") {
            return upstream_outage_report_for(provider_id).map(|report| ErrorDiagnosticContext {
                upstream_outage: Some(report),
                credential_presence: None,
            });
        }
    }
    None
}

/// Attaches the fresh cached `UpstreamOutageReport` for `provider_id` to a
/// provider error's additive diagnostic context. The wrapped `ContractError`
/// keeps its exact serialization; only the optional `diagnostic` envelope is
/// added, and only when a confirmed outage report is cached. Without a cached
/// report the returned value serializes byte-identically to `error`.
pub fn provider_error_diagnostic(
    error: ContractError,
    provider_id: &str,
) -> DiagnosticContractError {
    match upstream_outage_report_for(provider_id) {
        Some(report) => error.into_diagnostic().with_upstream_outage(report),
        None => error.into_diagnostic(),
    }
}

/// Production boundary helper: wraps a provider `ContractError` into the
/// additive `DiagnosticContractError` envelope using the confirmed-outage
/// report implied by its error code. When no outage is cached the envelope
/// serializes byte-identically to the legacy `ContractError`.
pub fn diagnostic_contract_error(error: ContractError) -> DiagnosticContractError {
    match upstream_diagnostic_for_error(&error) {
        Some(context) => DiagnosticContractError::new(error, Some(context)),
        None => error.into_diagnostic(),
    }
}

/// Per-client seat for on-failure upstream status probing.
///
/// Production clients carry the default adapter for their provider bound to the
/// channel network policy; test constructors leave it disabled, and loopback
/// tests inject a loopback adapter so no request ever reaches a remote host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpstreamStatusProbe {
    adapter: Option<UpstreamAdapterConfig>,
}

impl UpstreamStatusProbe {
    /// A seat that never probes (test/default construction).
    pub const fn disabled() -> Self {
        Self { adapter: None }
    }

    /// The production seat for `provider_id` bound to `network_policy`, or
    /// disabled when the provider has no reviewed status adapter.
    pub fn for_provider(provider_id: &str, network_policy: ProviderNetworkPolicy) -> Self {
        Self {
            adapter: default_upstream_adapter_config_with_policy(provider_id, network_policy),
        }
    }

    /// A seat bound to an explicit adapter (loopback tests).
    pub fn with_adapter(adapter: UpstreamAdapterConfig) -> Self {
        Self {
            adapter: Some(adapter),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.adapter.is_some()
    }

    pub fn adapter(&self) -> Option<&UpstreamAdapterConfig> {
        self.adapter.as_ref()
    }

    /// Records a failure through the shared gate and process-level TTL cache.
    pub fn record(
        &self,
        failure: UpstreamFailureKind,
        scrubber: &SecretScrubber,
    ) -> Option<UpstreamOutageReport> {
        record_upstream_failure(self.adapter.as_ref(), failure, scrubber)
    }

    /// Records a failure with the active credentials/tokens of the failing
    /// request registered on the scrubber (empty slice when the request path
    /// is keyless).
    pub fn record_with_secrets(
        &self,
        failure: UpstreamFailureKind,
        secrets: &[&str],
    ) -> Option<UpstreamOutageReport> {
        let scrubber = SecretScrubber::new().with_secrets(secrets.iter().copied());
        self.record(failure, &scrubber)
    }
}

/// Whether an `std::io::Error` from a `reqwest::blocking::Response` read is a
/// timeout (reqwest wraps timeouts in `io::Error` whose inner error is a
/// `reqwest::Error`, so `ErrorKind::TimedOut` alone is not sufficient).
pub fn io_error_is_timeout(error: &std::io::Error) -> bool {
    if error.kind() == std::io::ErrorKind::TimedOut {
        return true;
    }
    // reqwest wraps transport errors in `io::Error`; the timeout flag lives on
    // the inner `reqwest::Error` (directly or deeper in the source chain).
    if error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<reqwest::Error>())
        .is_some_and(reqwest::Error::is_timeout)
    {
        return true;
    }
    let mut text = error.to_string().to_ascii_lowercase();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        text.push(' ');
        text.push_str(&cause.to_string().to_ascii_lowercase());
        source = cause.source();
    }
    text.contains("timed out") || text.contains("timeout")
}

/// Shared stateless probe clients keyed by proxy fingerprint. Rebuilding a
/// `reqwest::blocking::Client` reloads the platform TLS root store, so probes
/// reuse one client per effective route instead of rebuilding on every miss.
static PROBE_CLIENTS: OnceLock<Mutex<HashMap<u64, reqwest::blocking::Client>>> = OnceLock::new();

fn shared_probe_client(
    network_policy: ProviderNetworkPolicy,
) -> Result<reqwest::blocking::Client, reqwest::Error> {
    let key = crate::network_proxy::ProxyFingerprint::for_policy(network_policy.route()).token();
    if let Some(client) = PROBE_CLIENTS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
    {
        return Ok(client.clone());
    }
    let builder = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("EOStage/UpstreamDiagnostics");
    let builder =
        crate::network_proxy::blocking_builder_with_proxy(builder, network_policy.route());
    let client = builder.build()?;
    PROBE_CLIENTS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, client.clone());
    Ok(client)
}

fn execute_keyless_status_probe(
    config: &UpstreamAdapterConfig,
    scrubber: &SecretScrubber,
) -> UpstreamOutageReport {
    let checked_at_utc = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    let unknown = |probe_error: Option<String>| UpstreamOutageReport {
        provider_id: config.provider_id.clone(),
        status: ServiceHealth::Unknown,
        banner_summary: None,
        status_page_url: scrubber.scrub_url(&config.status_page_url),
        checked_at_utc: checked_at_utc.clone(),
        probe_error,
    };
    let client = match shared_probe_client(config.network_policy) {
        Ok(client) => client,
        Err(err) => {
            return unknown(Some(
                scrubber.scrub_and_cap(&err.to_string(), MAX_BANNER_SUMMARY_CHARS),
            ))
        }
    };
    let response = match client
        .get(&config.probe_url)
        .timeout(config.timeout)
        .header(
            reqwest::header::ACCEPT,
            "application/json, text/html, text/plain;q=0.8",
        )
        .send()
    {
        Ok(response) => response,
        Err(err) => return unknown(Some(classify_probe_transport_error(&err, scrubber))),
    };

    let status_code = response.status().as_u16();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();

    let mut body_bytes = Vec::new();
    let _ = response
        .take(MAX_PROBE_BODY_BYTES)
        .read_to_end(&mut body_bytes);
    let body_text = String::from_utf8_lossy(&body_bytes);

    let (status, raw_banner, probe_error) = if (500..=599).contains(&status_code) {
        // 5xx is a confirmed upstream outage candidate. Only a status-page
        // title/message may become the banner.
        let banner = parse_error_page_summary(&body_text, &content_type);
        (
            ServiceHealth::Outage,
            banner,
            Some(format!("HTTP {status_code}")),
        )
    } else if status_code == 429 {
        (ServiceHealth::Degraded, None, Some("HTTP 429".to_owned()))
    } else if (200..=299).contains(&status_code) || config.accepted_status.contains(&status_code) {
        if (200..=299).contains(&status_code) {
            match parse_status_payload(&body_text, &content_type) {
                Some((health, banner)) => (health, banner, None),
                None => (ServiceHealth::Operational, None, None),
            }
        } else {
            // An accepted non-2xx status (for example USGS M2M answers 404/405
            // to a keyless root GET) only confirms the origin is reachable. Its
            // error body is never parsed or echoed into the banner.
            (ServiceHealth::Operational, None, None)
        }
    } else {
        // Unexpected status: never infer health from 4xx/3xx text and never
        // echo that text into the banner.
        (
            ServiceHealth::Unknown,
            None,
            Some(format!("HTTP {status_code}")),
        )
    };

    let banner_summary = raw_banner
        .map(|raw| scrubber.scrub_and_cap(&raw, MAX_BANNER_SUMMARY_CHARS))
        .filter(|s| !s.is_empty());

    UpstreamOutageReport {
        provider_id: config.provider_id.clone(),
        status,
        banner_summary,
        status_page_url: scrubber.scrub_url(&config.status_page_url),
        checked_at_utc,
        probe_error,
    }
}

fn classify_probe_transport_error(err: &reqwest::Error, scrubber: &SecretScrubber) -> String {
    if err.is_timeout() {
        return "probe_timeout".to_owned();
    }
    if err.is_connect() {
        return "probe_connect_failed".to_owned();
    }
    scrubber.scrub_and_cap(&err.to_string(), MAX_BANNER_SUMMARY_CHARS)
}

/// Parses an explicit upstream status payload. A payload without an explicit
/// status indicator never infers health or a banner from arbitrary body text.
fn parse_status_payload(body: &str, content_type: &str) -> Option<(ServiceHealth, Option<String>)> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !(content_type.contains("json") || trimmed.starts_with('{')) {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let indicator = value
        .pointer("/status/indicator")
        .and_then(serde_json::Value::as_str)
        .or_else(|| value.get("status").and_then(serde_json::Value::as_str))
        .or_else(|| value.get("health").and_then(serde_json::Value::as_str))?;
    let health = infer_health_from_indicator(indicator)?;
    let banner = if health == ServiceHealth::Operational {
        None
    } else {
        value
            .pointer("/status/description")
            .and_then(serde_json::Value::as_str)
            .or_else(|| value.get("banner").and_then(serde_json::Value::as_str))
            .or_else(|| value.get("message").and_then(serde_json::Value::as_str))
            .map(str::to_owned)
    };
    Some((health, banner))
}

/// Extracts a bounded human title/message from a 5xx error page only.
fn parse_error_page_summary(body: &str, content_type: &str) -> Option<String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    if content_type.contains("json") || trimmed.starts_with('{') {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
            return value
                .pointer("/status/description")
                .and_then(serde_json::Value::as_str)
                .or_else(|| value.get("banner").and_then(serde_json::Value::as_str))
                .or_else(|| value.get("message").and_then(serde_json::Value::as_str))
                .or_else(|| {
                    value
                        .get("errorMessage")
                        .and_then(serde_json::Value::as_str)
                })
                .or_else(|| value.get("description").and_then(serde_json::Value::as_str))
                .or_else(|| value.get("error").and_then(serde_json::Value::as_str))
                .or_else(|| value.get("title").and_then(serde_json::Value::as_str))
                .map(str::to_owned);
        }
    }
    if content_type.contains("html") || trimmed.starts_with('<') {
        return extract_html_summary(trimmed);
    }
    Some(trimmed.to_owned())
}

fn infer_health_from_indicator(indicator: &str) -> Option<ServiceHealth> {
    let lower = indicator.trim().to_ascii_lowercase();
    match lower.as_str() {
        "none" | "ok" | "operational" | "healthy" | "up" => Some(ServiceHealth::Operational),
        "minor" | "degraded" | "partial" | "maintenance" => Some(ServiceHealth::Degraded),
        "major" | "critical" | "outage" | "down" | "unavailable" => Some(ServiceHealth::Outage),
        _ => None,
    }
}

fn extract_html_summary(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    if let (Some(start), Some(end)) = (lower.find("<title>"), lower.find("</title>")) {
        let content_start = start + "<title>".len();
        if content_start < end {
            let title = html[content_start..end].trim();
            if !title.is_empty() {
                return Some(title.to_owned());
            }
        }
    }
    let mut text = String::with_capacity(html.len().min(512));
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => {
                in_tag = true;
                text.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => text.push(ch),
            _ => {}
        }
        if text.len() >= 1024 {
            break;
        }
    }
    let collapsed = collapse_whitespace(&text);
    (!collapsed.is_empty()).then_some(collapsed)
}

/// Loopback test support shared by the provider modules that wire on-failure
/// upstream diagnostics. Loopback only: no test reaches a remote host.
#[cfg(test)]
pub(crate) mod test_support {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    /// Serializes the tests that touch the process-level upstream status cache
    /// and clears it before the guarded test starts.
    pub(crate) fn lock_upstream_status_cache_for_test() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        let guard = LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        crate::diagnostics::global_upstream_status_cache().clear();
        guard
    }

    pub(crate) type LoopbackReply = (u16, &'static str, String);
    pub(crate) type LoopbackHandler = Arc<dyn Fn(&str) -> LoopbackReply + Send + Sync>;

    /// Minimal HTTP/1.1 loopback server for provider primary requests and for
    /// the keyless status probe. It keeps accepting until dropped so a probe
    /// and the provider retries can share one origin.
    pub(crate) struct LoopbackHttpServer {
        origin: String,
        hits: Arc<AtomicUsize>,
        requests: Arc<Mutex<Vec<String>>>,
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl LoopbackHttpServer {
        pub(crate) fn spawn(
            status: u16,
            content_type: &'static str,
            body: impl Into<String>,
        ) -> Self {
            let body = body.into();
            Self::spawn_with(move |_| (status, content_type, body.clone()))
        }

        pub(crate) fn spawn_delayed(
            delay: Duration,
            status: u16,
            content_type: &'static str,
            body: impl Into<String>,
        ) -> Self {
            let body = body.into();
            Self::spawn_with(move |_| {
                thread::sleep(delay);
                (status, content_type, body.clone())
            })
        }

        pub(crate) fn spawn_with<F>(handler: F) -> Self
        where
            F: Fn(&str) -> LoopbackReply + Send + Sync + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
            let addr = listener.local_addr().expect("local addr");
            listener
                .set_nonblocking(true)
                .expect("nonblocking listener");
            let hits = Arc::new(AtomicUsize::new(0));
            let requests = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let handler: LoopbackHandler = Arc::new(handler);
            let handle = {
                let hits = Arc::clone(&hits);
                let requests = Arc::clone(&requests);
                let stop = Arc::clone(&stop);
                thread::spawn(move || {
                    while !stop.load(Ordering::SeqCst) {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                let hits = Arc::clone(&hits);
                                let requests = Arc::clone(&requests);
                                let handler = Arc::clone(&handler);
                                thread::spawn(move || {
                                    serve_loopback(stream, &handler, &hits, &requests);
                                });
                            }
                            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(2));
                            }
                            Err(_) => break,
                        }
                    }
                })
            };
            Self {
                origin: format!("http://{addr}"),
                hits,
                requests,
                stop,
                handle: Some(handle),
            }
        }

        /// Origin with no trailing slash, for `loopback_for_tests` helpers.
        pub(crate) fn origin(&self) -> &str {
            &self.origin
        }

        pub(crate) fn url(&self, path: &str) -> String {
            format!("{}{path}", self.origin)
        }

        pub(crate) fn hits(&self) -> usize {
            self.hits.load(Ordering::SeqCst)
        }

        pub(crate) fn requests(&self) -> Vec<String> {
            self.requests
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        }
    }

    impl Drop for LoopbackHttpServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn serve_loopback(
        mut stream: TcpStream,
        handler: &LoopbackHandler,
        hits: &AtomicUsize,
        requests: &Mutex<Vec<String>>,
    ) {
        // Windows accepted sockets inherit the listener's nonblocking mode;
        // restore blocking mode before bounded reads (see stac_transport_tests).
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut collected = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => {
                    collected.extend_from_slice(&chunk[..count]);
                    if collected.windows(4).any(|window| window == b"\r\n\r\n")
                        || collected.len() >= 16 * 1024
                    {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let text = String::from_utf8_lossy(&collected).into_owned();
        let target = text
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .unwrap_or("/")
            .to_owned();
        requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(text);
        hits.fetch_add(1, Ordering::SeqCst);
        let (status, content_type, body) = handler(&target);
        let response = format!(
            "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            status_reason(status),
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
    }

    fn status_reason(status: u16) -> &'static str {
        match status {
            200 => "OK",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            429 => "Too Many Requests",
            500 => "Internal Server Error",
            502 => "Bad Gateway",
            503 => "Service Unavailable",
            504 => "Gateway Timeout",
            _ => "Status",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn diagnostic_gate_parses_the_shared_opt_in_values() {
        for value in ["1", "true", "TRUE", " True ", "yes", "YES", "Yes"] {
            assert!(parse_diagnostic_gate_value(value), "{value:?} must enable");
        }
        for value in ["", "0", "false", "no", "on", "2", "enabled", "t"] {
            assert!(
                !parse_diagnostic_gate_value(value),
                "{value:?} must not enable"
            );
        }
        // The ambient variable only ever gates on the documented values; the
        // check never skips its assertion when the variable is present.
        match std::env::var("INSAR_DIAGNOSTIC_USGS_M2M") {
            Ok(value) => assert_eq!(
                usgs_m2m_login_diagnostic_enabled(),
                parse_diagnostic_gate_value(&value)
            ),
            Err(_) => assert!(!usgs_m2m_login_diagnostic_enabled()),
        }
    }

    #[test]
    fn redact_secret_scrubs_plaintext_percent_encoded_and_url_credentials() {
        let secret = "p@ss:w0rd/secret+token=1";
        let raw = format!(
            "GET https://earthdata_user:{secret}@urs.earthdata.nasa.gov/oauth?access_token=eyJhbGciOi&X-Amz-Signature=deadbeef1234 failed with token p%40ss%3Aw0rd%2Fsecret%2Btoken%3D1"
        );
        let scrubbed = redact_secret(&raw, &[secret]);
        assert!(!scrubbed.contains(secret));
        assert!(!scrubbed.contains("p%40ss%3Aw0rd"));
        assert!(!scrubbed.contains("earthdata_user"));
        assert!(!scrubbed.contains("eyJhbGciOi"));
        assert!(!scrubbed.contains("deadbeef1234"));
        assert!(scrubbed.contains("https://[REDACTED]@urs.earthdata.nasa.gov"));
        assert!(scrubbed.contains("access_token=[REDACTED]"));
        assert!(scrubbed.contains("X-Amz-Signature=[REDACTED]"));
    }

    #[test]
    fn secret_scrubber_proves_zero_leakage_across_all_input_classes() {
        let raw_secret = "s3cr3t/val+with space&eq=9";
        let encoded_upper = "s3cr3t%2Fval%2Bwith%20space%26eq%3D9";
        let encoded_lower = "s3cr3t%2fval%2bwith%20space%26eq%3d9";
        let plus_variant = "s3cr3t%2Fval%2Bwith+space%26eq%3D9";

        let scrubber = SecretScrubber::new().with_secret(raw_secret);

        let text = format!(
            "plain={raw_secret} upper={encoded_upper} lower={encoded_lower} plus={plus_variant}"
        );
        let scrubbed_text = scrubber.scrub(&text);
        assert!(!scrubbed_text.contains(raw_secret));
        assert!(!scrubbed_text.contains(encoded_upper));
        assert!(!scrubbed_text.contains(encoded_lower));
        assert!(!scrubbed_text.contains(plus_variant));
        assert!(!scrubbed_text.contains("s3cr3t"));

        let headers = "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.supersecretpayload.sig\r\nProxy-Authorization: Basic dXNlcjpwYXNz\r\nX-Auth-Token: m2m-tok-998877\r\nCookie: session=abc123xyz\r\nHost: urs.earthdata.nasa.gov\r\n";
        let scrubbed_headers = scrubber.scrub(headers);
        assert!(!scrubbed_headers.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(!scrubbed_headers.contains("supersecretpayload"));
        assert!(!scrubbed_headers.contains("dXNlcjpwYXNz"));
        assert!(!scrubbed_headers.contains("m2m-tok-998877"));
        assert!(!scrubbed_headers.contains("abc123xyz"));
        assert!(scrubbed_headers.contains("Authorization: [REDACTED]"));
        assert!(scrubbed_headers.contains("Proxy-Authorization: [REDACTED]"));
        assert!(scrubbed_headers.contains("X-Auth-Token: [REDACTED]"));
        assert!(scrubbed_headers.contains("Cookie: [REDACTED]"));
        assert!(scrubbed_headers.contains("Host: urs.earthdata.nasa.gov"));

        let scheme = "https";
        let host = "asf-ngap2w-p-s1-slc.s3.us-west-2.amazonaws.com";
        let redirect_url = format!(
            "{scheme}://alice:hunter2@{host}/scene.zip?X-Amz-Signature=99aabbcc&X-Amz-Security-Token=tok999&sig=sasSecretValue&client_secret={encoded_upper}&keep=public"
        );
        let scrubbed_url = scrubber.scrub_url(&redirect_url);
        assert!(!scrubbed_url.contains("alice"));
        assert!(!scrubbed_url.contains("hunter2"));
        assert!(!scrubbed_url.contains("99aabbcc"));
        assert!(!scrubbed_url.contains("tok999"));
        assert!(!scrubbed_url.contains("sasSecretValue"));
        assert!(!scrubbed_url.contains("s3cr3t"));
        assert!(scrubbed_url.contains(&format!("{scheme}://[REDACTED]@{host}/scene.zip")));
        assert!(scrubbed_url.contains("X-Amz-Signature=[REDACTED]"));
        assert!(scrubbed_url.contains("X-Amz-Security-Token=[REDACTED]"));
        assert!(scrubbed_url.contains("sig=[REDACTED]"));
        assert!(scrubbed_url.contains("client_secret=[REDACTED]"));
        assert!(scrubbed_url.contains("keep=public"));
    }

    #[test]
    fn redirect_authorization_guard_strips_cross_origin_and_downgrade_redirects() {
        assert!(should_preserve_authorization_on_redirect(
            "https://urs.earthdata.nasa.gov/oauth/authorize",
            "https://urs.earthdata.nasa.gov/profile"
        ));
        assert!(!should_preserve_authorization_on_redirect(
            "https://datapool.asf.alaska.edu/SLC/SA/scene.zip",
            "https://asf-ngap2w-p-s1-slc.s3.us-west-2.amazonaws.com/scene.zip?X-Amz-Signature=abc"
        ));
        assert!(!should_preserve_authorization_on_redirect(
            "https://urs.earthdata.nasa.gov/secure",
            "http://urs.earthdata.nasa.gov/insecure"
        ));
    }

    #[test]
    fn default_adapter_configs_cover_all_required_providers() {
        for (provider, canonical) in [
            ("asf", "asf_earthdata"),
            ("cdse", "cdse"),
            ("usgs_m2m", "usgs_m2m"),
            ("planetary_computer", "planetary_computer"),
            ("earth_search", "earth_search"),
        ] {
            let cfg = default_upstream_adapter_config(provider)
                .unwrap_or_else(|| panic!("missing adapter config for {provider}"));
            assert_eq!(cfg.provider_id, canonical);
            assert!(cfg.probe_url.starts_with("https://"));
            assert!(cfg.status_page_url.starts_with("https://"));
        }
        assert_eq!(
            default_upstream_adapter_config("earthdata")
                .expect("earthdata alias")
                .provider_id,
            "asf_earthdata"
        );
        assert!(default_upstream_adapter_config("unknown_provider").is_none());
    }

    #[test]
    fn failure_classification_and_probe_seats_gate_happy_paths_to_zero_io() {
        assert_eq!(
            classify_status_failure(503),
            UpstreamFailureKind::Http5xx(503)
        );
        assert_eq!(
            classify_status_failure(404),
            UpstreamFailureKind::Http4xx(404)
        );
        assert_eq!(classify_status_failure(200), UpstreamFailureKind::Other);
        assert!(!classify_status_failure(200).should_probe_upstream_status());
        assert!(!classify_status_failure(401).should_probe_upstream_status());

        // A disabled seat and a missing adapter never probe.
        let scrubber = SecretScrubber::new();
        let seat = UpstreamStatusProbe::disabled();
        assert!(!seat.is_enabled());
        assert!(seat
            .record(UpstreamFailureKind::Http5xx(503), &scrubber)
            .is_none());
        assert!(record_upstream_failure(None, UpstreamFailureKind::Timeout, &scrubber).is_none());
        assert!(!UpstreamFailureKind::Http4xx(403).should_probe_upstream_status());
        assert!(!UpstreamFailureKind::Cancelled.should_probe_upstream_status());

        // Canonical ids cover provider aliases and route profile ids.
        assert_eq!(
            canonical_upstream_provider_id("earthdata"),
            Some("asf_earthdata")
        );
        assert_eq!(canonical_upstream_provider_id("asf"), Some("asf_earthdata"));
        assert_eq!(
            canonical_upstream_provider_id("microsoft.planetary-computer"),
            Some("planetary_computer")
        );
        assert_eq!(
            canonical_upstream_provider_id("element84.earth-search"),
            Some("earth_search")
        );
        assert_eq!(canonical_upstream_provider_id("unknown"), None);
        assert!(
            !UpstreamStatusProbe::for_provider("unknown", ProviderNetworkPolicy::direct())
                .is_enabled()
        );
    }

    #[test]
    fn provider_error_diagnostic_attaches_cached_report_and_keeps_base_serialization() {
        let _guard = test_support::lock_upstream_status_cache_for_test();
        let error =
            ContractError::new("ASF_TIMEOUT", "timeout", serde_json::Map::new()).expect("bounded");
        let plain = provider_error_diagnostic(error.clone(), "asf");
        assert!(plain.diagnostic.is_none());
        assert_eq!(
            serde_json::to_string(&plain).unwrap(),
            serde_json::to_string(&error).unwrap()
        );

        let report = UpstreamOutageReport {
            provider_id: "asf_earthdata".to_owned(),
            status: ServiceHealth::Outage,
            banner_summary: Some("Scheduled maintenance".to_owned()),
            status_page_url: "https://search.asf.alaska.edu/".to_owned(),
            checked_at_utc: "2026-12-22T00:00:00Z".to_owned(),
            probe_error: Some("HTTP 503".to_owned()),
        };
        global_upstream_status_cache().insert(report.clone());
        assert_eq!(
            upstream_outage_report_for("earthdata"),
            Some(report.clone())
        );

        let attached = provider_error_diagnostic(error.clone(), "earthdata");
        assert_eq!(
            attached
                .diagnostic
                .as_ref()
                .and_then(|context| context.upstream_outage.as_ref()),
            Some(&report)
        );
        let base = serde_json::to_string(&error).unwrap();
        let envelope = serde_json::to_string(&attached).unwrap();
        assert!(envelope.starts_with(&format!(
            "{},\"diagnostic\":{{",
            base.strip_suffix('}').unwrap()
        )));
        global_upstream_status_cache().clear();
    }

    #[test]
    fn failure_kind_gate_only_probes_on_timeout_dns_tls_or_5xx() {
        assert!(UpstreamFailureKind::Timeout.should_probe_upstream_status());
        assert!(UpstreamFailureKind::DnsFailure.should_probe_upstream_status());
        assert!(UpstreamFailureKind::TlsFailure.should_probe_upstream_status());
        assert!(UpstreamFailureKind::Http5xx(502).should_probe_upstream_status());
        assert!(UpstreamFailureKind::Http5xx(503).should_probe_upstream_status());
        assert!(!UpstreamFailureKind::Http4xx(401).should_probe_upstream_status());
        assert!(!UpstreamFailureKind::Http4xx(404).should_probe_upstream_status());
        assert!(!UpstreamFailureKind::Cancelled.should_probe_upstream_status());
        assert!(!UpstreamFailureKind::Other.should_probe_upstream_status());
    }

    struct LoopbackStatusServer {
        probe_url: String,
        hits: Arc<AtomicUsize>,
        captured_requests: Arc<Mutex<Vec<String>>>,
        handle: thread::JoinHandle<()>,
    }

    fn spawn_loopback_server(responses: Vec<(&'static str, String)>) -> LoopbackStatusServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let hits = Arc::new(AtomicUsize::new(0));
        let captured_requests = Arc::new(Mutex::new(Vec::new()));
        let hits_clone = Arc::clone(&hits);
        let reqs_clone = Arc::clone(&captured_requests);
        let total = responses.len();

        let handle = thread::spawn(move || {
            for (status_line, body) in responses.into_iter().take(total) {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req_str = String::from_utf8_lossy(&buf[..n]).into_owned();
                reqs_clone.lock().unwrap().push(req_str);
                hits_clone.fetch_add(1, Ordering::SeqCst);

                let resp = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        LoopbackStatusServer {
            probe_url: format!("http://{addr}/status"),
            hits,
            captured_requests,
            handle,
        }
    }

    #[test]
    fn on_failure_probe_handles_503_outage_scrubs_banner_caps_length_and_caches_with_ttl() {
        let leaked_secret = "TopSecretToken#42";
        let long_tail = "x".repeat(400);
        let body = serde_json::json!({
            "status": {
                "indicator": "major",
                "description": format!(
                    "Scheduled maintenance outage for Authorization: Bearer {leaked_secret} {long_tail}"
                )
            }
        })
        .to_string();

        let server = spawn_loopback_server(vec![("503 Service Unavailable", body)]);
        let hits = Arc::clone(&server.hits);
        let captured_requests = Arc::clone(&server.captured_requests);

        let config = UpstreamAdapterConfig {
            provider_id: "asf".to_owned(),
            probe_url: server.probe_url.clone(),
            status_page_url: "https://search.asf.alaska.edu/".to_owned(),
            timeout: Duration::from_secs(5),
            accepted_status: vec![200],
            network_policy: ProviderNetworkPolicy::direct(),
        };
        let cache = UpstreamStatusCache::new(DEFAULT_UPSTREAM_STATUS_TTL);
        let scrubber = SecretScrubber::new().with_secret(leaked_secret);

        assert!(probe_upstream_on_failure_with_config(
            &config,
            UpstreamFailureKind::Http4xx(401),
            &cache,
            &scrubber,
        )
        .is_none());
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        let first = probe_upstream_on_failure_with_config(
            &config,
            UpstreamFailureKind::Http5xx(503),
            &cache,
            &scrubber,
        )
        .expect("503 failure should produce outage report");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(first.provider_id, "asf");
        assert_eq!(first.status, ServiceHealth::Outage);
        assert_eq!(first.status_page_url, "https://search.asf.alaska.edu/");
        assert_eq!(first.probe_error.as_deref(), Some("HTTP 503"));
        assert!(!first.checked_at_utc.is_empty());

        let banner = first.banner_summary.as_deref().expect("banner summary");
        assert!(!banner.contains(leaked_secret));
        assert!(banner.contains("[REDACTED]"));
        assert!(banner.chars().count() <= MAX_BANNER_SUMMARY_CHARS);

        let reqs = captured_requests.lock().unwrap();
        assert_eq!(reqs.len(), 1);
        let req_lower = reqs[0].to_ascii_lowercase();
        assert!(!req_lower.contains("authorization:"));
        assert!(!req_lower.contains("cookie:"));

        let second = probe_upstream_on_failure_with_config(
            &config,
            UpstreamFailureKind::Timeout,
            &cache,
            &scrubber,
        )
        .expect("cached report");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(second, first);

        let snapshot = cache.snapshot_fresh();
        assert_eq!(snapshot, vec![first]);

        server.handle.join().expect("server thread");
    }

    #[test]
    fn on_failure_probe_handles_502_bad_gateway_html_banner() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            let html = "<html><head><title>502 Bad Gateway - Upstream Maintenance</title></head><body>Busy</body></html>";
            let resp = format!(
                "HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                html.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        });

        let config = UpstreamAdapterConfig {
            provider_id: "cdse".to_owned(),
            probe_url: format!("http://{addr}/odata/v1/"),
            status_page_url: "https://dataspace.copernicus.eu/".to_owned(),
            timeout: Duration::from_secs(5),
            accepted_status: vec![200],
            network_policy: ProviderNetworkPolicy::direct(),
        };
        let cache = UpstreamStatusCache::new(DEFAULT_UPSTREAM_STATUS_TTL);
        let scrubber = SecretScrubber::new();

        let report = probe_upstream_on_failure_with_config(
            &config,
            UpstreamFailureKind::Http5xx(502),
            &cache,
            &scrubber,
        )
        .expect("502 report");
        assert_eq!(report.provider_id, "cdse");
        assert_eq!(report.status, ServiceHealth::Outage);
        assert_eq!(
            report.banner_summary.as_deref(),
            Some("502 Bad Gateway - Upstream Maintenance")
        );
        assert_eq!(report.probe_error.as_deref(), Some("HTTP 502"));

        handle.join().expect("server thread");
    }

    #[test]
    fn upstream_status_cache_holds_entries_for_the_ttl_and_reprobes_after_expiry() {
        assert_eq!(DEFAULT_UPSTREAM_STATUS_TTL, Duration::from_secs(300));

        let server = spawn_loopback_server(vec![
            (
                "503 Service Unavailable",
                "{\"status\":{\"indicator\":\"major\",\"description\":\"first probe\"}}".to_owned(),
            ),
            (
                "503 Service Unavailable",
                "{\"status\":{\"indicator\":\"major\",\"description\":\"second probe\"}}"
                    .to_owned(),
            ),
        ]);
        let hits = Arc::clone(&server.hits);
        let config = UpstreamAdapterConfig {
            provider_id: "asf".to_owned(),
            probe_url: server.probe_url.clone(),
            status_page_url: "https://search.asf.alaska.edu/".to_owned(),
            timeout: Duration::from_secs(5),
            accepted_status: vec![200],
            network_policy: ProviderNetworkPolicy::direct(),
        };
        let cache = UpstreamStatusCache::new(Duration::from_millis(400));
        let scrubber = SecretScrubber::new();

        let first = probe_upstream_on_failure_with_config(
            &config,
            UpstreamFailureKind::Http5xx(503),
            &cache,
            &scrubber,
        )
        .expect("first probe");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(first.banner_summary.as_deref(), Some("first probe"));

        let cached = probe_upstream_on_failure_with_config(
            &config,
            UpstreamFailureKind::Timeout,
            &cache,
            &scrubber,
        )
        .expect("cached probe");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(cached, first);

        std::thread::sleep(Duration::from_millis(600));
        assert!(cache.get_fresh("asf").is_none());
        assert!(cache.snapshot_fresh().is_empty());

        let refreshed = probe_upstream_on_failure_with_config(
            &config,
            UpstreamFailureKind::Http5xx(503),
            &cache,
            &scrubber,
        )
        .expect("refreshed probe");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(refreshed.banner_summary.as_deref(), Some("second probe"));
        assert_ne!(refreshed, first);

        server.handle.join().expect("server thread");
    }
    fn loopback_probe_adapter(
        provider_id: &str,
        probe: &test_support::LoopbackHttpServer,
        accepted_status: Vec<u16>,
    ) -> UpstreamAdapterConfig {
        UpstreamAdapterConfig {
            provider_id: provider_id.to_owned(),
            probe_url: probe.url("/status"),
            status_page_url: "https://example.test/".to_owned(),
            timeout: Duration::from_secs(5),
            accepted_status,
            network_policy: ProviderNetworkPolicy::direct(),
        }
    }

    #[test]
    fn secret_scrubber_redacts_any_authorization_scheme_and_json_quoted_headers() {
        let scrubber = SecretScrubber::new();
        let raw = concat!(
            "Proxy-Authorization: NTLM TlRMTVNTUAABAAAAB4IIAAAAAAAA\r\n",
            "Proxy-Authorization: Negotiate YIIFabcDEFghi==\r\n",
            "Authorization: SharedKey account:sigValue==\r\n",
            "Authorization: ApiKey sk-1234567890\r\n",
            "Authorization: CustomScheme opaque-credential-42\r\n",
            "Host: m2m.cr.usgs.gov\r\n",
        );
        let scrubbed = scrubber.scrub(raw);
        for leaked in [
            "TlRMTVNTUAABAAAAB4IIAAAAAAAA",
            "YIIFabcDEFghi==",
            "sigValue==",
            "sk-1234567890",
            "opaque-credential-42",
            "NTLM",
            "Negotiate",
        ] {
            assert!(!scrubbed.contains(leaked), "leaked {leaked}: {scrubbed}");
        }
        assert_eq!(scrubbed.matches("[REDACTED]").count(), 5, "{scrubbed}");
        assert!(scrubbed.contains("Host: m2m.cr.usgs.gov"), "{scrubbed}");

        // JSON-quoted header names (escaped quote included) are redacted too.
        let json = r#"{"headers":{"Authorization": "Bearer json-secret.value","Proxy-Authorization":"Basic dXNlcjpwYXNz","X-Api-Key":"ak-9988"},"escaped":"Authorization: Bearer abc\"def","ok":"keep"}"#;
        let scrubbed_json = scrubber.scrub(json);
        for leaked in ["json-secret", "dXNlcjpwYXNz", "ak-9988", "abc", "def"] {
            assert!(
                !scrubbed_json.contains(leaked),
                "leaked {leaked}: {scrubbed_json}"
            );
        }
        assert!(scrubbed_json.contains("\"ok\":\"keep\""), "{scrubbed_json}");

        // Double-escaped nested JSON headers (`\"X-API-Key\":\"...\"`, etc.) are also redacted.
        let nested_escaped = r#"{\"headers\":{\"X-API-Key\":\"SYNTH_API_KEY_VAL\",\"X-Goog-Api-Key\":\"SYNTH_GOOG_VAL\",\"Cookie\":\"sid=SYNTH_COOKIE_VAL\",\"Set-Cookie\":\"sid=\\\"SYNTH_SETCOOKIE_VAL\\\"; HttpOnly\",\"Proxy-Authorization\":\"NTLM SYNTH_NTLM_VAL\"},\"ok\":\"keep\"}"#;
        let scrubbed_nested = scrubber.scrub(nested_escaped);
        for leaked in [
            "SYNTH_API_KEY_VAL",
            "SYNTH_GOOG_VAL",
            "SYNTH_COOKIE_VAL",
            "SYNTH_SETCOOKIE_VAL",
            "SYNTH_NTLM_VAL",
        ] {
            assert!(
                !scrubbed_nested.contains(leaked),
                "leaked {leaked}: {scrubbed_nested}"
            );
        }
        assert!(
            scrubbed_nested.contains(r#"\"ok\":\"keep\""#),
            "{scrubbed_nested}"
        );
    }

    #[test]
    fn secret_scrubber_redacts_suffixed_token_password_secret_and_apikey_parameters() {
        let scrubber = SecretScrubber::new();
        let raw = concat!(
            "oauth_token=oauthsecret1&id_token=idsecret2&auth_token=authsecret3",
            "&api_token=apisecret4&proxy_password=proxysecret5&shared_secret=sharedsecret6",
            "&custom_apikey=apikeysecret7&my_api_key=myapikeysecret8&keep=public",
            "&max_tokens=4096&token_type=bearer"
        );
        let scrubbed = scrubber.scrub(raw);
        for leaked in [
            "oauthsecret1",
            "idsecret2",
            "authsecret3",
            "apisecret4",
            "proxysecret5",
            "sharedsecret6",
            "apikeysecret7",
            "myapikeysecret8",
        ] {
            assert!(!scrubbed.contains(leaked), "leaked {leaked}: {scrubbed}");
        }
        assert!(scrubbed.contains("oauth_token=[REDACTED]"), "{scrubbed}");
        assert!(scrubbed.contains("id_token=[REDACTED]"), "{scrubbed}");
        assert!(scrubbed.contains("auth_token=[REDACTED]"), "{scrubbed}");
        assert!(scrubbed.contains("api_token=[REDACTED]"), "{scrubbed}");
        assert!(scrubbed.contains("proxy_password=[REDACTED]"), "{scrubbed}");
        assert!(scrubbed.contains("shared_secret=[REDACTED]"), "{scrubbed}");
        assert!(scrubbed.contains("custom_apikey=[REDACTED]"), "{scrubbed}");
        assert!(scrubbed.contains("my_api_key=[REDACTED]"), "{scrubbed}");
        assert!(scrubbed.contains("keep=public"), "{scrubbed}");
        assert!(scrubbed.contains("max_tokens=4096"), "{scrubbed}");
    }

    #[test]
    fn secret_scrubber_redacts_percent_encoded_redirect_userinfo_and_assignments() {
        let scrubber = SecretScrubber::new();
        let raw = concat!(
            "OAuth redirect failed: redirect_uri=https%3A%2F%2Falice%3Ahunter2%40host.example%2Fcb",
            "%3Faccess_token%3DeyJabc.def.ghi%26X-Amz-Signature%3Ddeadbeef99%26state%3Dpublic-state"
        );
        let scrubbed = scrubber.scrub(raw);
        for leaked in ["alice", "hunter2", "eyJabc", "deadbeef99"] {
            assert!(!scrubbed.contains(leaked), "leaked {leaked}: {scrubbed}");
        }
        assert!(
            scrubbed.contains("https%3A%2F%2F[REDACTED]%40host.example%2Fcb"),
            "{scrubbed}"
        );
        assert!(scrubbed.contains("access_token%3D[REDACTED]"), "{scrubbed}");
        assert!(
            scrubbed.contains("X-Amz-Signature%3D[REDACTED]"),
            "{scrubbed}"
        );
        assert!(scrubbed.contains("state%3Dpublic-state"), "{scrubbed}");

        // Lowercase percent escapes are recognised as well.
        let lower =
            scrubber.scrub("https%3a%2f%2fbob%3apw123%40host.test%2Fcb%3fapi_key%3dkey999%26x%3d1");
        assert!(!lower.contains("bob"), "{lower}");
        assert!(!lower.contains("pw123"), "{lower}");
        assert!(!lower.contains("key999"), "{lower}");
        assert!(lower.contains("x%3d1"), "{lower}");
    }

    #[test]
    fn secret_scrubber_replaces_longest_registered_secret_first() {
        for order in [["abc", "abcdef"], ["abcdef", "abc"]] {
            let scrubber = SecretScrubber::new()
                .with_secret(order[0])
                .with_secret(order[1]);
            let scrubbed = scrubber.scrub("value=abcdef end");
            assert!(!scrubbed.contains("def"), "{scrubbed}");
            assert_eq!(scrubbed, "value=[REDACTED] end");
        }
    }

    #[test]
    fn adapter_configs_match_the_provider_endpoint_registry() {
        let registry: serde_json::Value = serde_json::from_str(include_str!(
            "../../../contracts/v3/provider-endpoints.v1.json"
        ))
        .expect("provider endpoint registry parses");
        let endpoints = registry["endpoints"].as_array().expect("endpoints array");
        for (provider, registry_id) in [
            ("asf", "asf_search_api"),
            ("cdse", "cdse_odata_products"),
            ("usgs_m2m", "usgs_m2m_stable"),
            ("planetary_computer", "planetary_computer_stac"),
            ("earth_search", "earth_search_stac"),
        ] {
            let cfg = default_upstream_adapter_config(provider).expect("adapter config");
            let endpoint = endpoints
                .iter()
                .find(|entry| entry["id"] == registry_id)
                .unwrap_or_else(|| panic!("missing registry endpoint {registry_id}"));
            assert_eq!(
                endpoint["url"].as_str(),
                Some(cfg.probe_url.as_str()),
                "{provider} probe url must match the endpoint registry"
            );
            let expected: Vec<u16> = endpoint["expected_status"]
                .as_array()
                .expect("expected_status array")
                .iter()
                .map(|value| value.as_u64().expect("status number") as u16)
                .collect();
            assert_eq!(expected, cfg.accepted_status, "{provider} accepted status");
        }
    }

    #[test]
    fn unexpected_4xx_is_unknown_without_banner_or_outage_inference() {
        let probe = test_support::LoopbackHttpServer::spawn(
            400,
            "text/plain",
            "service unavailable: upstream outage maintenance details",
        );
        let config = loopback_probe_adapter("cdse", &probe, vec![200]);
        let cache = UpstreamStatusCache::new(DEFAULT_UPSTREAM_STATUS_TTL);
        let report = probe_upstream_on_failure_with_config(
            &config,
            UpstreamFailureKind::Http5xx(503),
            &cache,
            &SecretScrubber::new(),
        )
        .expect("probe report");
        assert_eq!(report.status, ServiceHealth::Unknown);
        assert_eq!(report.banner_summary, None);
        assert_eq!(report.probe_error.as_deref(), Some("HTTP 400"));
        assert!(!is_confirmed_outage(&report));
    }

    #[test]
    fn accepted_non_2xx_confirms_reachability_without_body_text() {
        let _guard = test_support::lock_upstream_status_cache_for_test();
        let probe = test_support::LoopbackHttpServer::spawn(
            404,
            "text/plain",
            "Invalid Endpoint - service unavailable outage maintenance",
        );
        let config = loopback_probe_adapter("usgs_m2m", &probe, vec![200, 401, 403, 404, 405]);
        let cache = UpstreamStatusCache::new(DEFAULT_UPSTREAM_STATUS_TTL);
        let report = probe_upstream_on_failure_with_config(
            &config,
            UpstreamFailureKind::Http5xx(503),
            &cache,
            &SecretScrubber::new(),
        )
        .expect("probe report");
        assert_eq!(report.status, ServiceHealth::Operational);
        assert_eq!(report.banner_summary, None);
        assert_eq!(report.probe_error, None);
        assert!(!is_confirmed_outage(&report));
    }

    #[test]
    fn successful_payload_health_requires_an_explicit_indicator() {
        let data_plane = test_support::LoopbackHttpServer::spawn(
            200,
            "application/json",
            r#"{"@odata.count":0,"value":[],"description":"catalogue outage maintenance","title":"outage"}"#,
        );
        let config = loopback_probe_adapter("cdse", &data_plane, vec![200]);
        let cache = UpstreamStatusCache::new(DEFAULT_UPSTREAM_STATUS_TTL);
        let report = probe_upstream_on_failure_with_config(
            &config,
            UpstreamFailureKind::Timeout,
            &cache,
            &SecretScrubber::new(),
        )
        .expect("probe report");
        assert_eq!(report.status, ServiceHealth::Operational);
        assert_eq!(report.banner_summary, None);

        let status_payload = test_support::LoopbackHttpServer::spawn(
            200,
            "application/json",
            r#"{"status":{"indicator":"major","description":"Planned upstream outage"}}"#,
        );
        let config = loopback_probe_adapter("cdse", &status_payload, vec![200]);
        let cache = UpstreamStatusCache::new(DEFAULT_UPSTREAM_STATUS_TTL);
        let report = probe_upstream_on_failure_with_config(
            &config,
            UpstreamFailureKind::Timeout,
            &cache,
            &SecretScrubber::new(),
        )
        .expect("probe report");
        assert_eq!(report.status, ServiceHealth::Outage);
        assert_eq!(
            report.banner_summary.as_deref(),
            Some("Planned upstream outage")
        );
    }

    #[test]
    fn probe_respects_the_configured_manual_proxy_policy() {
        // The proxy receives the absolute-URI request for a non-resolvable
        // probe host and answers the status payload; a `.no_proxy()` probe
        // would fail DNS resolution instead.
        let proxy = test_support::LoopbackHttpServer::spawn(
            200,
            "application/json",
            r#"{"status":{"indicator":"none","description":"ok"}}"#,
        );
        let proxy_port: u16 = proxy
            .origin()
            .rsplit(':')
            .next()
            .and_then(|port| port.parse().ok())
            .expect("proxy port");
        let manual = insar_core::ManualProxy::new("127.0.0.1", proxy_port).expect("manual proxy");
        let config = UpstreamAdapterConfig {
            provider_id: "planetary_computer".to_owned(),
            probe_url: "http://probe-host.invalid/api/stac/v1/".to_owned(),
            status_page_url: "https://planetarycomputer.microsoft.com/".to_owned(),
            timeout: Duration::from_secs(5),
            accepted_status: vec![200],
            network_policy: ProviderNetworkPolicy::manual(manual),
        };
        let cache = UpstreamStatusCache::new(DEFAULT_UPSTREAM_STATUS_TTL);
        let report = probe_upstream_on_failure_with_config(
            &config,
            UpstreamFailureKind::Http5xx(503),
            &cache,
            &SecretScrubber::new(),
        )
        .expect("probe report");
        assert_eq!(proxy.hits(), 1);
        assert_eq!(report.status, ServiceHealth::Operational);
        let requests = proxy.requests();
        assert!(
            requests[0].starts_with("GET http://probe-host.invalid/api/stac/v1/ HTTP/1.1"),
            "{}",
            requests[0]
        );
    }

    #[test]
    fn readiness_exposes_only_confirmed_degraded_or_outage_reports() {
        let _guard = test_support::lock_upstream_status_cache_for_test();
        let report = |provider_id: &str, status: ServiceHealth| UpstreamOutageReport {
            provider_id: provider_id.to_owned(),
            status,
            banner_summary: None,
            status_page_url: "https://example.test/".to_owned(),
            checked_at_utc: "2026-12-23T00:00:00Z".to_owned(),
            probe_error: None,
        };
        global_upstream_status_cache()
            .insert(report("planetary_computer", ServiceHealth::Operational));
        global_upstream_status_cache().insert(report("earth_search", ServiceHealth::Unknown));
        global_upstream_status_cache().insert(report("cdse", ServiceHealth::Degraded));
        let exposed = cached_upstream_outage_reports();
        assert_eq!(exposed.len(), 1);
        assert_eq!(exposed[0].provider_id, "cdse");
        assert!(upstream_outage_report_for("cdse").is_some());
        assert!(upstream_outage_report_for("planetary_computer").is_none());
        assert!(upstream_outage_report_for("earth_search").is_none());
    }

    #[test]
    fn local_certificate_failures_do_not_trigger_upstream_probes() {
        for chain in [
            "error sending request: invalid peer certificate: UnknownIssuer",
            "certificate has expired",
            "self-signed certificate in chain",
        ] {
            assert_eq!(
                classify_connect_failure_chain(chain),
                UpstreamFailureKind::Other,
                "{chain}"
            );
            assert!(!classify_connect_failure_chain(chain).should_probe_upstream_status());
        }
        assert_eq!(
            classify_connect_failure_chain("TLS handshake failed: unsupported protocol version"),
            UpstreamFailureKind::TlsFailure
        );
        assert_eq!(
            classify_connect_failure_chain("dns error: failed to lookup address information"),
            UpstreamFailureKind::DnsFailure
        );
        assert!(UpstreamFailureKind::TlsFailure.should_probe_upstream_status());
        assert!(UpstreamFailureKind::DnsFailure.should_probe_upstream_status());
        assert!(UpstreamFailureKind::TransportFailure.should_probe_upstream_status());
        assert!(!UpstreamFailureKind::Other.should_probe_upstream_status());
    }

    #[test]
    fn concurrent_failures_coalesce_into_a_single_probe() {
        let probe = test_support::LoopbackHttpServer::spawn_delayed(
            Duration::from_millis(250),
            200,
            "application/json",
            r#"{"status":{"indicator":"major","description":"coalesced outage"}}"#,
        );
        let config = loopback_probe_adapter("cdse", &probe, vec![200]);
        let cache = Arc::new(UpstreamStatusCache::new(DEFAULT_UPSTREAM_STATUS_TTL));
        let barrier = Arc::new(std::sync::Barrier::new(6));
        let handles: Vec<_> = (0..6)
            .map(|_| {
                let cache = Arc::clone(&cache);
                let config = config.clone();
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    let scrubber = SecretScrubber::new();
                    barrier.wait();
                    probe_upstream_on_failure_with_config(
                        &config,
                        UpstreamFailureKind::Http5xx(503),
                        &cache,
                        &scrubber,
                    )
                })
            })
            .collect();
        let reports: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().expect("worker thread"))
            .collect();
        assert_eq!(
            probe.hits(),
            1,
            "concurrent failures must coalesce into one probe"
        );
        let first = reports[0].clone().expect("coalesced report");
        assert_eq!(first.banner_summary.as_deref(), Some("coalesced outage"));
        assert!(reports.iter().all(|report| report.as_ref() == Some(&first)));
    }

    #[test]
    fn provider_id_for_error_code_maps_all_upstream_prefixes() {
        for (code, expected) in [
            ("ASF_SERVER_ERROR", Some("asf_earthdata")),
            ("CMR_TIMEOUT", Some("asf_earthdata")),
            ("V3_PROVIDER_TIMEOUT", Some("asf_earthdata")),
            ("CDSE_ODATA_HTTP_SERVER", Some("cdse")),
            ("CDSE_OAUTH_TOKEN_FAILED", Some("cdse")),
            ("CDSE_QUICKLOOK_HTTP_ERROR", Some("cdse")),
            ("USGS_M2M_TIMEOUT", Some("usgs_m2m")),
            (
                "PLANETARY_COMPUTER_HTTP_REJECTED",
                Some("planetary_computer"),
            ),
            ("BHOONIDHI_HTTP_ERROR", None),
            ("STAC_TIMEOUT", None),
            ("UNKNOWN_ERROR", None),
        ] {
            assert_eq!(provider_id_for_error_code(code), expected, "{code}");
        }
    }

    #[test]
    fn secret_scrubber_handles_short_and_empty_encoded_authorities_without_panicking() {
        let scrubber = SecretScrubber::new();
        for input in [
            "https%3A%2F%2Fx",
            "http%3A%2F%2Fa",
            "https%3A%2F%2F",
            "redirect_uri=https%3A%2F%2Fx&next=http%3A%2F%2Falice%3Ahunter2%40example.com%2Fcb",
        ] {
            let scrubbed = scrubber.scrub(input);
            assert!(!scrubbed.contains("hunter2"), "input={input}");
            if input.contains("hunter2") {
                assert!(scrubbed.contains(REDACTED), "input={input}");
            }
        }
    }

    #[test]
    fn stac_diagnostics_match_originating_provider_and_never_guess_or_tag_4xx() {
        let _guard = test_support::lock_upstream_status_cache_for_test();
        let mpc_outage = UpstreamOutageReport {
            provider_id: "planetary_computer".to_owned(),
            status: ServiceHealth::Outage,
            banner_summary: Some("MPC outage".to_owned()),
            status_page_url: "https://planetarycomputer.microsoft.com/".to_owned(),
            checked_at_utc: "2026-12-23T00:00:00Z".to_owned(),
            probe_error: Some("HTTP 503".to_owned()),
        };
        global_upstream_status_cache().insert(mpc_outage.clone());

        let make_stac = |code: &str, provider_id: Option<&str>| {
            let mut ctx = serde_json::Map::new();
            if let Some(pid) = provider_id {
                ctx.insert(
                    "provider_id".to_owned(),
                    serde_json::Value::String(pid.to_owned()),
                );
            }
            ContractError::new(code, "stac failure", ctx).expect("bounded error")
        };

        // Never guess on generic untagged STAC errors.
        assert!(upstream_diagnostic_for_error(&make_stac("STAC_TIMEOUT", None)).is_none());
        assert!(upstream_diagnostic_for_error(&make_stac("STAC_ITEM_NOT_FOUND", None)).is_none());

        // Never attribute MPC outage to Earth Search or to a 4xx status error.
        assert!(upstream_diagnostic_for_error(&make_stac(
            "STAC_ITEM_NOT_FOUND",
            Some("earth_search")
        ))
        .is_none());
        assert!(upstream_diagnostic_for_error(&make_stac(
            "STAC_SERVER_ERROR",
            Some("earth_search")
        ))
        .is_none());
        assert!(upstream_diagnostic_for_error(&make_stac(
            "STAC_ITEM_NOT_FOUND",
            Some("planetary_computer")
        ))
        .is_none());

        // Explicit matching route attaches its own cached outage accurately.
        let mpc_diag = upstream_diagnostic_for_error(&make_stac(
            "STAC_SERVER_ERROR",
            Some("planetary_computer"),
        ))
        .expect("matching MPC outage attaches");
        assert_eq!(mpc_diag.upstream_outage, Some(mpc_outage));

        let es_outage = UpstreamOutageReport {
            provider_id: "earth_search".to_owned(),
            status: ServiceHealth::Degraded,
            banner_summary: Some("Earth Search degraded".to_owned()),
            status_page_url: "https://earth-search.aws.element84.com/v1/".to_owned(),
            checked_at_utc: "2026-12-23T00:00:00Z".to_owned(),
            probe_error: Some("HTTP 502".to_owned()),
        };
        global_upstream_status_cache().insert(es_outage.clone());
        let es_diag =
            upstream_diagnostic_for_error(&make_stac("STAC_TIMEOUT", Some("earth_search")))
                .expect("matching Earth Search outage attaches");
        assert_eq!(es_diag.upstream_outage, Some(es_outage));
    }
}
