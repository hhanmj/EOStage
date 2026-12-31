//! Bounded offline/live liveness runner for [`ProviderEndpointSpec`] registries.
//!
//! Provides a pluggable [`ProbeTransport`] trait with:
//! - [`MockProbeTransport`] for deterministic offline CI and unit tests (zero
//!   live network calls).
//! - [`ReqwestProbeTransport`] for hardened live probes with strict SSRF
//!   guards, post-DNS IP pinning, manual redirect cap (`<= 3` hops with
//!   per-hop re-validation), bounded response reads (`<= 4 KiB`), and
//!   per-provider proxy routing.

use std::collections::BTreeMap;
use std::fmt;
use std::io::Read as _;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};
use insar_core::ProxyPolicy;
use reqwest::header::{LOCATION, RETRY_AFTER};
use serde::{Deserialize, Serialize};
use url::{Host, Url};

use crate::declarative_catalog::security::{is_tun_fake_ip, validate_resolved_domain_addrs};
use crate::network_proxy::blocking_builder_with_proxy;

use super::credential_diag::{
    diagnose_provider_failure, redact_upstream_snippet, CredentialPresenceSnapshot,
    FailureObservation, ProviderDiagnostic, TransportErrorKind,
};
use super::registry::{
    validate_endpoint_url_inner, validate_single_spec, DefaultProxyPolicy, EndpointCriticality,
    ProbeMethod, ProviderCategory, ProviderEndpointSpec,
};

/// Default maximum number of concurrent endpoint probes.
pub const DEFAULT_MAX_CONCURRENCY: usize = 6;

/// Hard upper bound for caller-configured probe concurrency.
pub const MAX_ALLOWED_CONCURRENCY: usize = 16;

/// Maximum redirect hops followed during a single live probe.
pub const MAX_PROBE_REDIRECT_HOPS: usize = 3;

/// Hard upper bound on bytes read from a live probe response body (4 KiB).
pub const MAX_PROBE_RESPONSE_BYTES: usize = 4 * 1024;

const PROBE_USER_AGENT: &str = concat!("EOStage-HealthProbe/", env!("CARGO_PKG_VERSION"));

/// Coarse health status for a single probed endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeStatus {
    Healthy,
    Degraded,
    AuthRequired,
    RateLimited,
    Unreachable,
    Misconfigured,
}

/// Successful HTTP response metadata captured by a [`ProbeTransport`].
///
/// Custom `Debug` scrubs `body_snippet` so logging never leaks credentials.
#[derive(Clone, PartialEq, Eq)]
pub struct ProbeResponse {
    pub http_status: u16,
    pub retry_after_secs: Option<u64>,
    pub body_snippet: Option<String>,
    pub latency_ms: u64,
}

impl fmt::Debug for ProbeResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scrubbed_snippet = self
            .body_snippet
            .as_deref()
            .map(redact_upstream_snippet)
            .filter(|s| !s.is_empty());
        f.debug_struct("ProbeResponse")
            .field("http_status", &self.http_status)
            .field("retry_after_secs", &self.retry_after_secs)
            .field("body_snippet", &scrubbed_snippet)
            .field("latency_ms", &self.latency_ms)
            .finish()
    }
}

/// Transport-layer failure returned by a [`ProbeTransport`].
///
/// Custom `Debug` scrubs `message` so logging never leaks credentials.
#[derive(Clone, PartialEq, Eq)]
pub struct ProbeTransportError {
    pub kind: TransportErrorKind,
    pub message: String,
    pub latency_ms: u64,
}

impl fmt::Debug for ProbeTransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProbeTransportError")
            .field("kind", &self.kind)
            .field("message", &redact_upstream_snippet(&self.message))
            .field("latency_ms", &self.latency_ms)
            .finish()
    }
}

/// Abstract probe execution seam enabling deterministic offline testing.
pub trait ProbeTransport: Send + Sync {
    fn execute(
        &self,
        spec: &ProviderEndpointSpec,
        timeout: Duration,
        proxy_policy: ProxyPolicy,
    ) -> Result<ProbeResponse, ProbeTransportError>;
}

/// Scripted outcome for [`MockProbeTransport`].
#[derive(Clone, Debug)]
pub enum MockProbeOutcome {
    Response(ProbeResponse),
    Error(ProbeTransportError),
}

/// Deterministic in-memory [`ProbeTransport`] for offline tests and CI.
#[derive(Default)]
pub struct MockProbeTransport {
    responses: Mutex<BTreeMap<String, MockProbeOutcome>>,
    default_outcome: Mutex<Option<MockProbeOutcome>>,
    call_count: AtomicUsize,
    active_count: AtomicUsize,
    max_observed_concurrency: AtomicUsize,
    simulated_delay: Duration,
}

impl MockProbeTransport {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_simulated_delay(mut self, delay: Duration) -> Self {
        self.simulated_delay = delay;
        self
    }

    pub fn register_response(&self, provider_id: impl Into<String>, response: ProbeResponse) {
        self.responses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(provider_id.into(), MockProbeOutcome::Response(response));
    }

    pub fn register_error(&self, provider_id: impl Into<String>, error: ProbeTransportError) {
        self.responses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(provider_id.into(), MockProbeOutcome::Error(error));
    }

    pub fn set_default_outcome(&self, outcome: MockProbeOutcome) {
        *self
            .default_outcome
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(outcome);
    }

    pub fn call_count(&self) -> usize {
        self.call_count.load(Ordering::SeqCst)
    }

    pub fn max_observed_concurrency(&self) -> usize {
        self.max_observed_concurrency.load(Ordering::SeqCst)
    }
}

impl ProbeTransport for MockProbeTransport {
    fn execute(
        &self,
        spec: &ProviderEndpointSpec,
        _timeout: Duration,
        _proxy_policy: ProxyPolicy,
    ) -> Result<ProbeResponse, ProbeTransportError> {
        self.call_count.fetch_add(1, Ordering::SeqCst);
        let active = self.active_count.fetch_add(1, Ordering::SeqCst) + 1;
        update_max(&self.max_observed_concurrency, active);

        if !self.simulated_delay.is_zero() {
            std::thread::sleep(self.simulated_delay);
        }

        let outcome = self
            .responses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&spec.provider_id)
            .cloned()
            .or_else(|| {
                self.default_outcome
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
            });

        self.active_count.fetch_sub(1, Ordering::SeqCst);

        match outcome {
            Some(MockProbeOutcome::Response(resp)) => Ok(resp),
            Some(MockProbeOutcome::Error(err)) => Err(err),
            None => Err(ProbeTransportError {
                kind: TransportErrorKind::DnsFailure,
                message: format!("no mock outcome registered for '{}'", spec.provider_id),
                latency_ms: 0,
            }),
        }
    }
}

fn update_max(slot: &AtomicUsize, candidate: usize) {
    let mut current = slot.load(Ordering::SeqCst);
    while candidate > current {
        match slot.compare_exchange_weak(current, candidate, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => break,
            Err(observed) => current = observed,
        }
    }
}

/// Hardened live probe transport backed by `reqwest::blocking::Client`.
///
/// Enforces:
/// - `https://` only and no embedded credentials or non-public IPs (unless
///   constructed via the `#[cfg(test)]` loopback helper)
/// - Post-DNS IP screening and IP pinning against DNS rebinding
/// - Manual redirect following capped at [`MAX_PROBE_REDIRECT_HOPS`] with
///   per-hop SSRF re-validation (blocking redirects to private/loopback IPs)
/// - Bounded response body reads (`<= MAX_PROBE_RESPONSE_BYTES`, 4 KiB)
/// - Explicit per-provider proxy routing
#[derive(Clone, Debug)]
pub struct ReqwestProbeTransport {
    allow_loopback_for_tests: bool,
}

impl Default for ReqwestProbeTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl ReqwestProbeTransport {
    /// Creates a production transport that strictly forbids plaintext `http://`,
    /// loopback, link-local, private, and reserved IP targets.
    pub const fn new() -> Self {
        Self {
            allow_loopback_for_tests: false,
        }
    }

    #[cfg(test)]
    pub(crate) const fn with_loopback_for_tests() -> Self {
        Self {
            allow_loopback_for_tests: true,
        }
    }

    fn validate_and_resolve(
        &self,
        provider_id: &str,
        raw_url: &str,
        proxy_policy: ProxyPolicy,
        initial_was_loopback: Option<bool>,
        is_cross_host_redirect: bool,
        deadline: Instant,
    ) -> Result<(Url, Vec<SocketAddr>), (TransportErrorKind, &'static str)> {
        self.validate_and_resolve_with_lookup(
            provider_id,
            raw_url,
            proxy_policy,
            initial_was_loopback,
            is_cross_host_redirect,
            deadline,
            |domain_lc, port| {
                (domain_lc.as_str(), port)
                    .to_socket_addrs()
                    .map(|iter| iter.collect::<Vec<_>>())
                    .map_err(|err| err.to_string())
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn validate_and_resolve_with_lookup<F>(
        &self,
        provider_id: &str,
        raw_url: &str,
        proxy_policy: ProxyPolicy,
        initial_was_loopback: Option<bool>,
        is_cross_host_redirect: bool,
        deadline: Instant,
        resolve_fn: F,
    ) -> Result<(Url, Vec<SocketAddr>), (TransportErrorKind, &'static str)>
    where
        F: FnOnce(String, u16) -> Result<Vec<SocketAddr>, String> + Send + 'static,
    {
        let parsed =
            validate_endpoint_url_inner(provider_id, raw_url, self.allow_loopback_for_tests)
                .map_err(|_| {
                    (
                        TransportErrorKind::RedirectBlocked,
                        "probe URL blocked by security policy",
                    )
                })?;

        let is_loopback = is_loopback_url(&parsed);
        if let Some(started_loopback) = initial_was_loopback {
            if is_loopback && !started_loopback {
                return Err((
                    TransportErrorKind::RedirectBlocked,
                    "redirect to loopback target blocked by SSRF policy",
                ));
            }
        }

        let Some(Host::Domain(domain)) = parsed.host() else {
            // Public IP literal (or loopback IP literal in test mode) was
            // already verified by `validate_endpoint_url_inner`.
            return Ok((parsed, Vec::new()));
        };

        let port = parsed.port_or_known_default().unwrap_or(443);
        let domain_lc = domain.trim_end_matches('.').to_ascii_lowercase();

        if is_loopback && self.allow_loopback_for_tests {
            let addrs = resolve_with_deadline(&domain_lc, port, deadline, resolve_fn)?;
            if addrs.is_empty() {
                return Err((
                    TransportErrorKind::DnsFailure,
                    "DNS resolution returned no addresses",
                ));
            }
            if addrs.iter().any(|addr| !is_loopback_ip(addr.ip())) {
                return Err((
                    TransportErrorKind::RedirectBlocked,
                    "localhost resolved to non-loopback IP blocked by SSRF policy",
                ));
            }
            return Ok((parsed, addrs));
        }

        // Cross-host redirects must never delegate unresolved internal hostnames
        // to a manual proxy.
        let allow_unresolved_for_proxy =
            matches!(proxy_policy, ProxyPolicy::Manual(_)) && !is_cross_host_redirect;
        let lookup = match resolve_with_deadline(&domain_lc, port, deadline, resolve_fn) {
            Ok(addrs) => Ok(addrs),
            Err((TransportErrorKind::Timeout, msg)) => {
                return Err((TransportErrorKind::Timeout, msg));
            }
            Err((_, msg)) => Err(msg.to_owned()),
        };
        let had_non_empty_addrs = matches!(&lookup, Ok(addrs) if !addrs.is_empty());

        match validate_resolved_domain_addrs(&domain_lc, lookup, allow_unresolved_for_proxy) {
            Ok(resolved) => Ok((parsed, resolved)),
            Err(_) if had_non_empty_addrs => Err((
                TransportErrorKind::RedirectBlocked,
                "resolved to non-public IP blocked by SSRF policy",
            )),
            Err(_) => Err((TransportErrorKind::DnsFailure, "DNS resolution failed")),
        }
    }

    fn build_hop_client(
        &self,
        url: &Url,
        resolved_addrs: &[std::net::SocketAddr],
        timeout: Duration,
        proxy_policy: ProxyPolicy,
    ) -> Result<reqwest::blocking::Client, reqwest::Error> {
        let connect_timeout = timeout.min(Duration::from_secs(5));
        let mut builder = reqwest::blocking::Client::builder()
            .timeout(timeout)
            .connect_timeout(connect_timeout)
            .referer(false)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(PROBE_USER_AGENT);

        let has_tun_fake_ip = resolved_addrs.iter().any(|addr| is_tun_fake_ip(addr.ip()));
        if !matches!(proxy_policy, ProxyPolicy::Manual(_)) && !has_tun_fake_ip {
            if let Some(Host::Domain(domain)) = url.host() {
                if !resolved_addrs.is_empty() {
                    let domain_lc = domain.trim_end_matches('.').to_ascii_lowercase();
                    builder = builder.resolve_to_addrs(&domain_lc, resolved_addrs);
                }
            }
        }

        blocking_builder_with_proxy(builder, proxy_policy).build()
    }
}

fn is_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    }
}

fn is_loopback_url(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(domain)) => {
            let normalized = domain.trim_end_matches('.').to_ascii_lowercase();
            normalized == "localhost" || normalized.ends_with(".localhost")
        }
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => {
            ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        None => false,
    }
}

impl ProbeTransport for ReqwestProbeTransport {
    fn execute(
        &self,
        spec: &ProviderEndpointSpec,
        timeout: Duration,
        proxy_policy: ProxyPolicy,
    ) -> Result<ProbeResponse, ProbeTransportError> {
        // `reqwest::blocking::Client` owns an internal Tokio runtime that panics
        // if dropped on an active Tokio runtime thread. Isolate on a plain OS
        // thread whenever called inside a Tokio context.
        if tokio::runtime::Handle::try_current().is_ok() {
            let transport = self.clone();
            let spec_owned = spec.clone();
            let started = Instant::now();
            return std::thread::scope(|scope| {
                match scope
                    .spawn(move || transport.execute_blocking(&spec_owned, timeout, proxy_policy))
                    .join()
                {
                    Ok(result) => result,
                    Err(_) => Err(ProbeTransportError {
                        kind: TransportErrorKind::Other,
                        message: "probe worker thread terminated unexpectedly".to_owned(),
                        latency_ms: elapsed_ms(started),
                    }),
                }
            });
        }
        self.execute_blocking(spec, timeout, proxy_policy)
    }
}

fn remaining_budget(deadline: Instant) -> Result<Duration, (TransportErrorKind, &'static str)> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err((TransportErrorKind::Timeout, "probe timed out"))
    } else {
        Ok(remaining)
    }
}

fn resolve_with_deadline<F>(
    domain_lc: &str,
    port: u16,
    deadline: Instant,
    resolve_fn: F,
) -> Result<Vec<SocketAddr>, (TransportErrorKind, &'static str)>
where
    F: FnOnce(String, u16) -> Result<Vec<SocketAddr>, String> + Send + 'static,
{
    let remaining = remaining_budget(deadline)?;
    let (tx, rx) = std::sync::mpsc::channel();
    let host = domain_lc.to_owned();
    // Run synchronous DNS resolution on a detached OS thread so a stalled
    // resolver cannot block the probe runner beyond the remaining deadline.
    if std::thread::Builder::new()
        .name("eostage-dns-probe".to_owned())
        .spawn(move || {
            let _ = tx.send(resolve_fn(host, port));
        })
        .is_err()
    {
        return Err((
            TransportErrorKind::DnsFailure,
            "failed to spawn DNS lookup thread",
        ));
    }
    match rx.recv_timeout(remaining) {
        Ok(Ok(addrs)) => Ok(addrs),
        Ok(Err(_)) => Err((TransportErrorKind::DnsFailure, "DNS resolution failed")),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            Err((TransportErrorKind::Timeout, "DNS resolution timed out"))
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            Err((TransportErrorKind::DnsFailure, "DNS resolution failed"))
        }
    }
}

impl ReqwestProbeTransport {
    fn execute_blocking(
        &self,
        spec: &ProviderEndpointSpec,
        timeout: Duration,
        proxy_policy: ProxyPolicy,
    ) -> Result<ProbeResponse, ProbeTransportError> {
        let started = Instant::now();
        let deadline = started + timeout;
        let (mut current_url, mut current_addrs) = self
            .validate_and_resolve(
                &spec.provider_id,
                &spec.probe_url,
                proxy_policy,
                None,
                false,
                deadline,
            )
            .map_err(|(kind, msg)| ProbeTransportError {
                kind,
                message: msg.to_owned(),
                latency_ms: elapsed_ms(started),
            })?;
        let initial_was_loopback = is_loopback_url(&current_url);

        for hop in 0..=MAX_PROBE_REDIRECT_HOPS {
            let remaining =
                remaining_budget(deadline).map_err(|(kind, msg)| ProbeTransportError {
                    kind,
                    message: msg.to_owned(),
                    latency_ms: elapsed_ms(started),
                })?;

            let client = self
                .build_hop_client(&current_url, &current_addrs, remaining, proxy_policy)
                .map_err(|err| ProbeTransportError {
                    kind: classify_reqwest_error(&err),
                    message: redact_upstream_snippet(&err.to_string()),
                    latency_ms: elapsed_ms(started),
                })?;

            let req = match spec.probe_method {
                ProbeMethod::Head => client.head(current_url.clone()),
                ProbeMethod::Get => client.get(current_url.clone()),
            };

            let response = req.send().map_err(|err| ProbeTransportError {
                kind: classify_reqwest_error(&err),
                message: redact_upstream_snippet(&err.to_string()),
                latency_ms: elapsed_ms(started),
            })?;

            let status = response.status().as_u16();
            let is_redirect = matches!(status, 301 | 302 | 303 | 307 | 308);
            if is_redirect && !spec.expected_status_codes.contains(&status) {
                if hop >= MAX_PROBE_REDIRECT_HOPS {
                    return Err(ProbeTransportError {
                        kind: TransportErrorKind::RedirectBlocked,
                        message: format!("exceeded max redirect hops ({MAX_PROBE_REDIRECT_HOPS})"),
                        latency_ms: elapsed_ms(started),
                    });
                }
                let Some(location) = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok())
                else {
                    return Ok(ProbeResponse {
                        http_status: status,
                        retry_after_secs: None,
                        body_snippet: None,
                        latency_ms: elapsed_ms(started),
                    });
                };
                let next_url =
                    current_url
                        .join(location.trim())
                        .map_err(|_| ProbeTransportError {
                            kind: TransportErrorKind::RedirectBlocked,
                            message: "invalid redirect Location header".to_owned(),
                            latency_ms: elapsed_ms(started),
                        })?;
                let is_cross_host = !hosts_equal(&current_url, &next_url);
                let (validated_next, next_addrs) = self
                    .validate_and_resolve(
                        &spec.provider_id,
                        next_url.as_str(),
                        proxy_policy,
                        Some(initial_was_loopback),
                        is_cross_host,
                        deadline,
                    )
                    .map_err(|(kind, msg)| ProbeTransportError {
                        kind,
                        message: msg.to_owned(),
                        latency_ms: elapsed_ms(started),
                    })?;
                current_url = validated_next;
                current_addrs = next_addrs;
                continue;
            }

            let retry_after_secs = response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|raw| raw.trim().parse::<u64>().ok());

            // Skip reading the response body for HEAD probes and expected
            // healthy statuses (where `body_snippet` is discarded).
            let should_read_body = spec.probe_method != ProbeMethod::Head
                && !spec.expected_status_codes.contains(&status);
            let body_snippet = if should_read_body {
                let mut body_bytes = Vec::new();
                if let Err(io_err) = response
                    .take(MAX_PROBE_RESPONSE_BYTES as u64)
                    .read_to_end(&mut body_bytes)
                {
                    if crate::diagnostics::io_error_is_timeout(&io_err) {
                        return Err(ProbeTransportError {
                            kind: TransportErrorKind::Timeout,
                            message: "probe body read timed out".to_owned(),
                            latency_ms: elapsed_ms(started),
                        });
                    }
                    return Err(ProbeTransportError {
                        kind: TransportErrorKind::ConnectionReset,
                        message: redact_upstream_snippet(&io_err.to_string()),
                        latency_ms: elapsed_ms(started),
                    });
                }
                if body_bytes.is_empty() {
                    None
                } else {
                    let raw_text = String::from_utf8_lossy(&body_bytes);
                    let scrubbed = redact_upstream_snippet(&raw_text);
                    if scrubbed.is_empty() {
                        None
                    } else {
                        Some(scrubbed)
                    }
                }
            } else {
                None
            };

            return Ok(ProbeResponse {
                http_status: status,
                retry_after_secs,
                body_snippet,
                latency_ms: elapsed_ms(started),
            });
        }

        Err(ProbeTransportError {
            kind: TransportErrorKind::RedirectBlocked,
            message: format!("exceeded max redirect hops ({MAX_PROBE_REDIRECT_HOPS})"),
            latency_ms: elapsed_ms(started),
        })
    }
}

fn hosts_equal(a: &Url, b: &Url) -> bool {
    match (a.host_str(), b.host_str()) {
        (Some(ha), Some(hb)) => ha
            .trim_end_matches('.')
            .eq_ignore_ascii_case(hb.trim_end_matches('.')),
        _ => false,
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn classify_reqwest_error(err: &reqwest::Error) -> TransportErrorKind {
    if err.is_timeout() {
        return TransportErrorKind::Timeout;
    }
    let mut chain = err.to_string();
    let mut source = std::error::Error::source(err);
    while let Some(cause) = source {
        chain.push(' ');
        chain.push_str(&cause.to_string());
        source = cause.source();
    }
    let lower = chain.to_ascii_lowercase();
    if lower.contains("tls")
        || lower.contains("ssl")
        || lower.contains("certificate")
        || lower.contains("handshake")
        || lower.contains("unknown issuer")
    {
        return TransportErrorKind::TlsHandshake;
    }
    if lower.contains("connection refused") {
        return TransportErrorKind::ConnectionRefused;
    }
    if lower.contains("connection reset") || lower.contains("broken pipe") {
        return TransportErrorKind::ConnectionReset;
    }
    if err.is_connect() || lower.contains("dns") || lower.contains("failed to lookup") {
        return TransportErrorKind::DnsFailure;
    }
    TransportErrorKind::Other
}

/// Per-endpoint result captured inside a [`HealthCheckReport`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndpointHealthResult {
    pub provider_id: String,
    pub display_name: String,
    pub category: ProviderCategory,
    pub criticality: EndpointCriticality,
    pub status: ProbeStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    pub latency_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<ProviderDiagnostic>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u64>,
    pub proxy_policy_used: DefaultProxyPolicy,
}

/// Aggregate count summary for a [`HealthCheckReport`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthCheckSummary {
    pub total: usize,
    pub healthy: usize,
    pub degraded: usize,
    pub auth_required: usize,
    pub rate_limited: usize,
    pub unreachable: usize,
    pub misconfigured: usize,
}

impl HealthCheckSummary {
    fn from_results(results: &[EndpointHealthResult]) -> Self {
        let mut summary = Self {
            total: results.len(),
            ..Self::default()
        };
        for item in results {
            match item.status {
                ProbeStatus::Healthy => summary.healthy += 1,
                ProbeStatus::Degraded => summary.degraded += 1,
                ProbeStatus::AuthRequired => summary.auth_required += 1,
                ProbeStatus::RateLimited => summary.rate_limited += 1,
                ProbeStatus::Unreachable => summary.unreachable += 1,
                ProbeStatus::Misconfigured => summary.misconfigured += 1,
            }
        }
        summary
    }
}

/// Complete report emitted by [`HealthProbeRunner::run`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthCheckReport {
    pub checked_at_utc: String,
    pub max_concurrency: usize,
    pub summary: HealthCheckSummary,
    pub results: Vec<EndpointHealthResult>,
}

/// Returns whether an ambient system proxy appears configured for
/// `ProxyPolicy::System` routing.
pub(crate) fn system_proxy_is_configured() -> bool {
    let env_proxy_present = [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ]
    .iter()
    .any(|key| std::env::var(key).is_ok_and(|val| !val.trim().is_empty()));
    env_proxy_present || platform_system_proxy_configured()
}

#[cfg(target_os = "macos")]
fn platform_system_proxy_configured() -> bool {
    macos_system_proxy_enabled()
}

#[cfg(target_os = "windows")]
fn platform_system_proxy_configured() -> bool {
    windows_system_proxy_enabled()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn platform_system_proxy_configured() -> bool {
    false
}

#[cfg(target_os = "macos")]
fn macos_system_proxy_enabled() -> bool {
    use system_configuration::dynamic_store::SCDynamicStoreBuilder;
    let Some(proxies) = SCDynamicStoreBuilder::new("EOStage health proxy check")
        .build()
        .and_then(|store| store.get_proxies())
    else {
        return false;
    };
    let debug = format!("{proxies:?}");
    macos_proxy_debug_indicates_enabled(&debug)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn macos_proxy_debug_indicates_enabled(debug: &str) -> bool {
    [
        "HTTPEnable",
        "HTTPSEnable",
        "SOCKSEnable",
        "ProxyAutoConfigEnable",
    ]
    .iter()
    .any(|flag| {
        debug.contains(&format!("{flag} = 1"))
            || debug.contains(&format!("{flag} : 1"))
            || debug.contains(&format!("{flag}: 1"))
            || debug.contains(&format!("{flag} = \"1\""))
            || debug.contains(&format!("{flag} : \"1\""))
    })
}

#[cfg(target_os = "windows")]
fn windows_system_proxy_enabled() -> bool {
    let Ok(key) = windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
    else {
        return false;
    };
    let proxy_enabled = key.get_u32("ProxyEnable").ok() == Some(1);
    let pac_set = key
        .get_string("AutoConfigURL")
        .is_ok_and(|url| !url.trim().is_empty());
    proxy_enabled || pac_set
}

/// Bounded concurrent runner for probing a provider health registry.
pub struct HealthProbeRunner<T: ProbeTransport> {
    transport: Arc<T>,
    max_concurrency: usize,
    credentials: CredentialPresenceSnapshot,
    proxy_overrides: BTreeMap<String, ProxyPolicy>,
    allow_loopback_validation: bool,
}

impl<T: ProbeTransport> HealthProbeRunner<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport: Arc::new(transport),
            max_concurrency: DEFAULT_MAX_CONCURRENCY,
            credentials: CredentialPresenceSnapshot::default(),
            proxy_overrides: BTreeMap::new(),
            allow_loopback_validation: false,
        }
    }

    pub fn with_max_concurrency(mut self, max_concurrency: usize) -> Self {
        self.max_concurrency = max_concurrency.clamp(1, MAX_ALLOWED_CONCURRENCY);
        self
    }

    pub fn with_credentials(mut self, credentials: CredentialPresenceSnapshot) -> Self {
        self.credentials = credentials;
        self
    }

    pub fn with_proxy_override(
        mut self,
        provider_id: impl Into<String>,
        proxy_policy: ProxyPolicy,
    ) -> Self {
        self.proxy_overrides
            .insert(provider_id.into(), proxy_policy);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_loopback_validation_for_tests(mut self) -> Self {
        self.allow_loopback_validation = true;
        self
    }

    /// Probes every specification in `specs` using a fixed worker pool capped
    /// at `specs.len().min(max_concurrency)` OS threads and returns a
    /// deterministic report ordered identically to `specs`.
    pub fn run(&self, specs: &[ProviderEndpointSpec]) -> HealthCheckReport {
        let checked_at_utc = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        let max_concurrency = self.max_concurrency.clamp(1, MAX_ALLOWED_CONCURRENCY);
        if specs.is_empty() {
            return HealthCheckReport {
                checked_at_utc,
                max_concurrency,
                summary: HealthCheckSummary::default(),
                results: Vec::new(),
            };
        }

        let worker_count = specs.len().min(max_concurrency);
        let next_idx = AtomicUsize::new(0);
        let slots: Vec<Mutex<Option<EndpointHealthResult>>> =
            (0..specs.len()).map(|_| Mutex::new(None)).collect();

        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                let transport = Arc::clone(&self.transport);
                let credentials = self.credentials;
                let proxy_overrides = &self.proxy_overrides;
                let allow_loopback = self.allow_loopback_validation;
                let next_idx_ref = &next_idx;
                let slots_ref = &slots;

                scope.spawn(move || loop {
                    let idx = next_idx_ref.fetch_add(1, Ordering::Relaxed);
                    if idx >= specs.len() {
                        break;
                    }
                    let spec = &specs[idx];
                    let proxy_override = proxy_overrides.get(&spec.provider_id).copied();
                    let result = probe_one(
                        transport.as_ref(),
                        spec,
                        credentials,
                        proxy_override,
                        allow_loopback,
                    );
                    *slots_ref[idx].lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
                });
            }
        });

        let results: Vec<EndpointHealthResult> = specs
            .iter()
            .zip(slots)
            .map(|(spec, slot)| {
                slot.into_inner()
                    .unwrap_or_else(|e| e.into_inner())
                    .unwrap_or_else(|| {
                        misconfigured_result(
                            spec,
                            "PROBE_SLOT_MISSING",
                            "probe did not produce a result",
                            spec.default_proxy_policy,
                        )
                    })
            })
            .collect();

        let summary = HealthCheckSummary::from_results(&results);
        HealthCheckReport {
            checked_at_utc,
            max_concurrency,
            summary,
            results,
        }
    }
}

impl<T: ProbeTransport + 'static> HealthProbeRunner<T> {
    /// Async-safe wrapper that executes [`HealthProbeRunner::run`] inside
    /// `tokio::task::spawn_blocking` so calling from a Tokio runtime never
    /// blocks or starves the async executor.
    pub async fn run_async(&self, specs: Vec<ProviderEndpointSpec>) -> HealthCheckReport {
        let transport = Arc::clone(&self.transport);
        let max_concurrency = self.max_concurrency;
        let credentials = self.credentials;
        let proxy_overrides = self.proxy_overrides.clone();
        let allow_loopback_validation = self.allow_loopback_validation;
        let specs_fallback = specs.clone();

        tokio::task::spawn_blocking(move || {
            let runner = HealthProbeRunner {
                transport,
                max_concurrency,
                credentials,
                proxy_overrides,
                allow_loopback_validation,
            };
            runner.run(&specs)
        })
        .await
        .unwrap_or_else(|_| {
            let results: Vec<EndpointHealthResult> = specs_fallback
                .iter()
                .map(|spec| {
                    misconfigured_result(
                        spec,
                        "PROBE_TASK_JOIN_FAILED",
                        "health probe blocking task terminated unexpectedly",
                        spec.default_proxy_policy,
                    )
                })
                .collect();
            let summary = HealthCheckSummary::from_results(&results);
            HealthCheckReport {
                checked_at_utc: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
                max_concurrency: max_concurrency.clamp(1, MAX_ALLOWED_CONCURRENCY),
                summary,
                results,
            }
        })
    }
}

fn effective_proxy_policy_label(
    proxy_policy: ProxyPolicy,
    proxy_override: Option<ProxyPolicy>,
    default_policy: DefaultProxyPolicy,
) -> DefaultProxyPolicy {
    if proxy_override.is_none() {
        return default_policy;
    }
    match proxy_policy {
        ProxyPolicy::Direct => DefaultProxyPolicy::Direct,
        ProxyPolicy::System | ProxyPolicy::Manual(_) => DefaultProxyPolicy::ProxyRecommended,
    }
}

fn probe_one(
    transport: &dyn ProbeTransport,
    spec: &ProviderEndpointSpec,
    credentials: CredentialPresenceSnapshot,
    proxy_override: Option<ProxyPolicy>,
    allow_loopback_validation: bool,
) -> EndpointHealthResult {
    let proxy_policy =
        proxy_override.unwrap_or_else(|| spec.default_proxy_policy.to_proxy_policy());
    let proxy_policy_used =
        effective_proxy_policy_label(proxy_policy, proxy_override, spec.default_proxy_policy);

    let validation_errors = validate_single_spec(spec, allow_loopback_validation);
    if !validation_errors.is_empty() {
        let joined = validation_errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        return misconfigured_result(
            spec,
            "INVALID_ENDPOINT_SPEC",
            &redact_upstream_snippet(&joined),
            proxy_policy_used,
        );
    }

    let proxy_was_used = match proxy_policy {
        ProxyPolicy::Direct => false,
        ProxyPolicy::Manual(_) => true,
        ProxyPolicy::System => system_proxy_is_configured(),
    };
    let timeout = Duration::from_millis(spec.timeout_ms);

    match transport.execute(spec, timeout, proxy_policy) {
        Ok(response) => {
            if spec.expected_status_codes.contains(&response.http_status) {
                return EndpointHealthResult {
                    provider_id: spec.provider_id.clone(),
                    display_name: spec.display_name.clone(),
                    category: spec.category,
                    criticality: spec.criticality,
                    status: ProbeStatus::Healthy,
                    http_status: Some(response.http_status),
                    latency_ms: response.latency_ms,
                    diagnostic_code: None,
                    diagnostic: None,
                    retry_after_secs: response.retry_after_secs,
                    proxy_policy_used,
                };
            }

            let observation = FailureObservation {
                http_status: Some(response.http_status),
                transport_error_kind: None,
                retry_after_secs: response.retry_after_secs,
                raw_message: response.body_snippet,
                proxy_was_used,
            };
            let diag = diagnose_provider_failure(&spec.provider_id, &observation, &credentials);
            let status = match response.http_status {
                429 => ProbeStatus::RateLimited,
                401 | 403 => ProbeStatus::AuthRequired,
                500..=599 => ProbeStatus::Degraded,
                400 | 404 | 405 | 410 | 422 => ProbeStatus::Misconfigured,
                _ => ProbeStatus::Degraded,
            };

            EndpointHealthResult {
                provider_id: spec.provider_id.clone(),
                display_name: spec.display_name.clone(),
                category: spec.category,
                criticality: spec.criticality,
                status,
                http_status: Some(response.http_status),
                latency_ms: response.latency_ms,
                diagnostic_code: Some(diag.remediation_code.clone()),
                diagnostic: Some(diag),
                retry_after_secs: response.retry_after_secs,
                proxy_policy_used,
            }
        }
        Err(err) => {
            let observation = FailureObservation {
                http_status: None,
                transport_error_kind: Some(err.kind),
                retry_after_secs: None,
                raw_message: if err.message.is_empty() {
                    None
                } else {
                    Some(err.message)
                },
                proxy_was_used,
            };
            let diag = diagnose_provider_failure(&spec.provider_id, &observation, &credentials);
            let status = match err.kind {
                TransportErrorKind::RedirectBlocked | TransportErrorKind::BodyLimitExceeded => {
                    ProbeStatus::Misconfigured
                }
                _ => ProbeStatus::Unreachable,
            };

            EndpointHealthResult {
                provider_id: spec.provider_id.clone(),
                display_name: spec.display_name.clone(),
                category: spec.category,
                criticality: spec.criticality,
                status,
                http_status: None,
                latency_ms: err.latency_ms,
                diagnostic_code: Some(diag.remediation_code.clone()),
                diagnostic: Some(diag),
                retry_after_secs: None,
                proxy_policy_used,
            }
        }
    }
}

fn misconfigured_result(
    spec: &ProviderEndpointSpec,
    code: &str,
    message: &str,
    proxy_policy_used: DefaultProxyPolicy,
) -> EndpointHealthResult {
    EndpointHealthResult {
        provider_id: spec.provider_id.clone(),
        display_name: spec.display_name.clone(),
        category: spec.category,
        criticality: spec.criticality,
        status: ProbeStatus::Misconfigured,
        http_status: None,
        latency_ms: 0,
        diagnostic_code: Some(code.to_owned()),
        diagnostic: Some(ProviderDiagnostic {
            provider_id: spec.provider_id.clone(),
            kind: super::credential_diag::FailureDiagnosticKind::InvalidEndpointRequest,
            remediation_code: code.to_owned(),
            summary: message.to_owned(),
            next_steps: vec!["Fix the endpoint registry specification and re-validate.".to_owned()],
            http_status: None,
            retry_after_secs: None,
            credentials_configured: None,
            redacted_upstream_snippet: None,
        }),
        retry_after_secs: None,
        proxy_policy_used,
    }
}
