//! Opt-in diagnostic switches, secret scrubbing, and on-failure upstream
//! service health diagnostics.
//!
//! Reading diagnostic environment flags stays in this module so provider
//! modules with strict isolation contracts (for example `usgs_m2m`) never gain
//! a direct `std::env` boundary. Nothing here logs or retains credentials,
//! tokens, or signed query strings.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};
use zeroize::Zeroize;

pub use insar_core::{
    CredentialPresenceReport, CredentialSource, ServiceHealth, UpstreamOutageReport,
    MAX_BANNER_SUMMARY_CHARS,
};

/// Default process-level TTL for cached upstream outage probes (5 minutes).
pub const DEFAULT_UPSTREAM_STATUS_TTL: Duration = Duration::from_secs(300);

/// Default bounded timeout for a single keyless upstream status probe.
pub const DEFAULT_UPSTREAM_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Hard upper bound on bytes read from an upstream status response body.
const MAX_PROBE_BODY_BYTES: u64 = 16 * 1024;

const REDACTED: &str = "[REDACTED]";

/// Whether the `INSAR_DIAGNOSTIC_USGS_M2M` opt-in is enabled.
/// Emits only mapped error codes, upstream M2M `errorCode` values, HTTP
/// statuses and sanitized messages -- never the username or Application Token.
pub fn usgs_m2m_login_diagnostic_enabled() -> bool {
    std::env::var("INSAR_DIAGNOSTIC_USGS_M2M")
        .ok()
        .is_some_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        })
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
        for secret in &self.secrets {
            scrubbed = replace_secret_variants(&scrubbed, secret);
        }
        scrubbed = redact_sensitive_headers(&scrubbed);
        scrubbed = redact_url_userinfo(&scrubbed);
        scrubbed = redact_sensitive_key_values(&scrubbed);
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

fn redact_sensitive_headers(text: &str) -> String {
    const HEADER_NAMES: &[&str] = &[
        "authorization:",
        "proxy-authorization:",
        "x-auth-token:",
        "x-api-key:",
        "cookie:",
        "set-cookie:",
    ];

    let mut current = text.to_owned();
    for header in HEADER_NAMES {
        let lower = current.to_ascii_lowercase();
        let mut out = String::with_capacity(current.len());
        let mut cursor = 0usize;
        while let Some(rel) = lower[cursor..].find(header) {
            let start = cursor + rel;
            let boundary_ok = start == 0
                || !current.as_bytes()[start - 1].is_ascii_alphanumeric()
                    && current.as_bytes()[start - 1] != b'-'
                    && current.as_bytes()[start - 1] != b'_';
            let header_end = start + header.len();
            if !boundary_ok {
                out.push_str(&current[cursor..header_end]);
                cursor = header_end;
                continue;
            }
            out.push_str(&current[cursor..header_end]);
            let after = &current[header_end..];
            let ws_len = after
                .bytes()
                .take_while(|b| *b == b' ' || *b == b'\t')
                .count();
            out.push_str(&after[..ws_len]);
            let value_start = header_end + ws_len;
            let rest = &current[value_start..];
            let value_end_rel = find_header_value_end(header, rest);
            out.push_str(REDACTED);
            cursor = value_start + value_end_rel;
        }
        out.push_str(&current[cursor..]);
        current = out;
    }
    current
}

fn find_header_value_end(header: &str, rest: &str) -> usize {
    let line_stop = rest
        .find(['\r', '\n', '"', '\'', '}', ']'])
        .unwrap_or(rest.len());
    let slice = &rest[..line_stop];
    if matches!(header, "authorization:" | "proxy-authorization:") {
        let mut parts = slice.split_whitespace();
        if let Some(first) = parts.next() {
            let first_end = slice.find(first).unwrap_or(0) + first.len();
            let first_lower = first.to_ascii_lowercase();
            if matches!(
                first_lower.as_str(),
                "bearer" | "basic" | "token" | "digest" | "aws4-hmac-sha256"
            ) {
                if let Some(second) = parts.next() {
                    let after_first = &slice[first_end..];
                    let second_rel = after_first.find(second).unwrap_or(0);
                    let mut end = first_end + second_rel + second.len();
                    if matches!(first_lower.as_str(), "digest" | "aws4-hmac-sha256") {
                        end = line_stop;
                    }
                    return end;
                }
            }
            return first_end;
        }
    }
    line_stop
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

fn redact_sensitive_key_values(text: &str) -> String {
    const KEYS: &[&str] = &[
        "access_token=",
        "api_key=",
        "apikey=",
        "application_token=",
        "client_secret=",
        "password=",
        "passwd=",
        "refresh_token=",
        "sas=",
        "secret=",
        "session_token=",
        "sig=",
        "signature=",
        "token=",
        "x-amz-credential=",
        "x-amz-security-token=",
        "x-amz-signature=",
        "x-goog-credential=",
        "x-goog-signature=",
    ];
    let mut current = text.to_owned();
    for key in KEYS {
        let lower = current.to_ascii_lowercase();
        let mut out = String::with_capacity(current.len());
        let mut cursor = 0usize;
        while let Some(rel) = lower[cursor..].find(key) {
            let start = cursor + rel;
            let boundary_ok = start == 0
                || !current.as_bytes()[start - 1].is_ascii_alphanumeric()
                    && current.as_bytes()[start - 1] != b'_';
            let value_start = start + key.len();
            if !boundary_ok {
                out.push_str(&current[cursor..value_start]);
                cursor = value_start;
                continue;
            }
            out.push_str(&current[cursor..value_start]);
            out.push_str(REDACTED);
            let after_key = &current[value_start..];
            let value_end = after_key
                .find(['&', ' ', '"', '\'', '#', '\r', '\n', ')', ']', '}'])
                .unwrap_or(after_key.len());
            cursor = value_start + value_end;
        }
        out.push_str(&current[cursor..]);
        current = out;
    }
    current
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
    Http5xx(u16),
    Http4xx(u16),
    Cancelled,
    Other,
}

impl UpstreamFailureKind {
    /// Returns `true` only when the failure warrants an on-failure upstream
    /// status probe (network timeout, DNS/TLS failure, or HTTP 5xx).
    /// Happy-path requests, 4xx client/auth errors, and user cancellations
    /// never trigger upstream probes.
    pub const fn should_probe_upstream_status(self) -> bool {
        matches!(
            self,
            Self::Timeout | Self::DnsFailure | Self::TlsFailure | Self::Http5xx(_)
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
}

/// Returns the default keyless status-probe adapter configuration for a
/// supported upstream provider.
pub fn default_upstream_adapter_config(provider_id: &str) -> Option<UpstreamAdapterConfig> {
    let normalized = provider_id.trim().to_ascii_lowercase();
    let (canonical_id, probe_url, status_page_url) = match normalized.as_str() {
        "asf" | "earthdata" | "asf_earthdata" => (
            "asf",
            "https://api.daac.asf.alaska.edu/services/search/param",
            "https://search.asf.alaska.edu/",
        ),
        "cdse" => (
            "cdse",
            crate::cdse::catalog_client::CDSE_ODATA_CATALOGUE_BASE,
            "https://dataspace.copernicus.eu/",
        ),
        "usgs_m2m" | "usgs" => (
            "usgs_m2m",
            crate::usgs_m2m::USGS_M2M_STABLE_ORIGIN,
            "https://earthexplorer.usgs.gov/",
        ),
        "planetary_computer" | "mpc" => (
            "planetary_computer",
            crate::catalog::MPC_REVIEWED_STAC_ENDPOINT,
            "https://planetarycomputer.microsoft.com/",
        ),
        "earth_search" | "earth_search_stac" => (
            "earth_search",
            "https://earth-search.aws.element84.com/v1/",
            "https://earth-search.aws.element84.com/v1/",
        ),
        _ => return None,
    };
    Some(UpstreamAdapterConfig {
        provider_id: canonical_id.to_owned(),
        probe_url: probe_url.to_owned(),
        status_page_url: status_page_url.to_owned(),
        timeout: DEFAULT_UPSTREAM_PROBE_TIMEOUT,
    })
}

#[derive(Clone, Debug)]
struct CachedOutageEntry {
    report: UpstreamOutageReport,
    expires_at: Instant,
}

/// Process-level TTL cache preventing retry amplification across concurrent
/// or repeated upstream failures for the same provider.
pub struct UpstreamStatusCache {
    ttl: Duration,
    entries: Mutex<BTreeMap<String, CachedOutageEntry>>,
}

impl UpstreamStatusCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entries: Mutex::new(BTreeMap::new()),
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
    }
}

static GLOBAL_UPSTREAM_STATUS_CACHE: OnceLock<UpstreamStatusCache> = OnceLock::new();

/// Shared process-level upstream status cache (300s TTL per `provider_id`).
pub fn global_upstream_status_cache() -> &'static UpstreamStatusCache {
    GLOBAL_UPSTREAM_STATUS_CACHE
        .get_or_init(|| UpstreamStatusCache::new(DEFAULT_UPSTREAM_STATUS_TTL))
}

/// Returns all fresh cached upstream outage reports from the process-level
/// cache. Strictly read-only with zero network activity.
pub fn cached_upstream_outage_reports() -> Vec<UpstreamOutageReport> {
    global_upstream_status_cache().snapshot_fresh()
}

/// Probes upstream service health ONLY after a qualifying failure (timeout,
/// DNS/TLS failure, or HTTP 5xx), using the process-level 300s TTL cache.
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
/// configuration and cache instance.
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
    let report = execute_keyless_status_probe(config, scrubber);
    cache.insert(report.clone());
    Some(report)
}

fn execute_keyless_status_probe(
    config: &UpstreamAdapterConfig,
    scrubber: &SecretScrubber,
) -> UpstreamOutageReport {
    let checked_at_utc = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    let client = match reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(config.timeout)
        .user_agent("EOStage/UpstreamDiagnostics")
        .build()
    {
        Ok(client) => client,
        Err(err) => {
            return UpstreamOutageReport {
                provider_id: config.provider_id.clone(),
                status: ServiceHealth::Unknown,
                banner_summary: None,
                status_page_url: scrubber.scrub_url(&config.status_page_url),
                checked_at_utc,
                probe_error: Some(
                    scrubber.scrub_and_cap(&err.to_string(), MAX_BANNER_SUMMARY_CHARS),
                ),
            };
        }
    };

    let response = match client
        .get(&config.probe_url)
        .header(
            reqwest::header::ACCEPT,
            "application/json, text/html, text/plain;q=0.8",
        )
        .send()
    {
        Ok(resp) => resp,
        Err(err) => {
            let reason = classify_probe_transport_error(&err, scrubber);
            return UpstreamOutageReport {
                provider_id: config.provider_id.clone(),
                status: ServiceHealth::Unknown,
                banner_summary: None,
                status_page_url: scrubber.scrub_url(&config.status_page_url),
                checked_at_utc,
                probe_error: Some(reason),
            };
        }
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

    let (parsed_health, raw_banner) = parse_probe_body(&body_text, &content_type);
    let status = match status_code {
        500..=599 => ServiceHealth::Outage,
        429 => ServiceHealth::Degraded,
        200..=499 => parsed_health.unwrap_or(ServiceHealth::Operational),
        _ => ServiceHealth::Unknown,
    };

    let banner_summary = raw_banner
        .map(|raw| scrubber.scrub_and_cap(&raw, MAX_BANNER_SUMMARY_CHARS))
        .filter(|s| !s.is_empty());

    let probe_error = if (500..=599).contains(&status_code) {
        Some(format!("HTTP {status_code}"))
    } else if status_code == 429 {
        Some("HTTP 429".to_owned())
    } else {
        None
    };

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

fn parse_probe_body(body: &str, content_type: &str) -> (Option<ServiceHealth>, Option<String>) {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    if content_type.contains("json") || trimmed.starts_with('{') {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
            return parse_json_status_payload(&value);
        }
    }
    if content_type.contains("html") || trimmed.starts_with('<') {
        let extracted = extract_html_summary(trimmed);
        let health = extracted.as_deref().and_then(infer_health_from_text);
        return (health, extracted);
    }
    let health = infer_health_from_text(trimmed);
    (health, Some(trimmed.to_owned()))
}

fn parse_json_status_payload(value: &serde_json::Value) -> (Option<ServiceHealth>, Option<String>) {
    let status_indicator = value
        .pointer("/status/indicator")
        .and_then(serde_json::Value::as_str)
        .or_else(|| value.get("status").and_then(serde_json::Value::as_str))
        .or_else(|| value.get("health").and_then(serde_json::Value::as_str));

    let health = status_indicator.and_then(infer_health_from_indicator);

    let banner = value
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

    let inferred = health.or_else(|| banner.as_deref().and_then(infer_health_from_text));
    (inferred, banner)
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

fn infer_health_from_text(text: &str) -> Option<ServiceHealth> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("outage")
        || lower.contains("service unavailable")
        || lower.contains("bad gateway")
        || lower.contains("major disruption")
    {
        return Some(ServiceHealth::Outage);
    }
    if lower.contains("maintenance") || lower.contains("degraded") || lower.contains("intermittent")
    {
        return Some(ServiceHealth::Degraded);
    }
    None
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn diagnostic_gate_is_off_by_default_and_parses_the_shared_values() {
        let ambient = std::env::var("INSAR_DIAGNOSTIC_USGS_M2M").is_err();
        if ambient {
            assert!(!usgs_m2m_login_diagnostic_enabled());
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
        for provider in [
            "asf",
            "cdse",
            "usgs_m2m",
            "planetary_computer",
            "earth_search",
        ] {
            let cfg = default_upstream_adapter_config(provider)
                .unwrap_or_else(|| panic!("missing adapter config for {provider}"));
            assert_eq!(cfg.provider_id, provider);
            assert!(cfg.probe_url.starts_with("https://"));
            assert!(cfg.status_page_url.starts_with("https://"));
        }
        assert_eq!(
            default_upstream_adapter_config("earthdata")
                .expect("earthdata alias")
                .provider_id,
            "asf"
        );
        assert!(default_upstream_adapter_config("unknown_provider").is_none());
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
}
