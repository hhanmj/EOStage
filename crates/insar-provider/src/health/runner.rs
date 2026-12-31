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
use std::io::Read as _;
use std::net::ToSocketAddrs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeResponse {
    pub http_status: u16,
    pub retry_after_secs: Option<u64>,
    pub body_snippet: Option<String>,
    pub latency_ms: u64,
}

/// Transport-layer failure returned by a [`ProbeTransport`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeTransportError {
    pub kind: TransportErrorKind,
    pub message: String,
    pub latency_ms: u64,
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
    ) -> Result<(Url, Vec<std::net::SocketAddr>), TransportErrorKind> {
        let parsed =
            validate_endpoint_url_inner(provider_id, raw_url, self.allow_loopback_for_tests)
                .map_err(|_| TransportErrorKind::RedirectBlocked)?;

        let is_loopback = is_loopback_url(&parsed);
        if let Some(started_loopback) = initial_was_loopback {
            if is_loopback && !started_loopback {
                return Err(TransportErrorKind::RedirectBlocked);
            }
        }

        if is_loopback && self.allow_loopback_for_tests {
            return Ok((parsed, Vec::new()));
        }

        let Some(Host::Domain(domain)) = parsed.host() else {
            // Public IP literal was already verified by `validate_endpoint_url_inner`.
            return Ok((parsed, Vec::new()));
        };

        let port = parsed.port_or_known_default().unwrap_or(443);
        let domain_lc = domain.trim_end_matches('.').to_ascii_lowercase();
        let allow_unresolved_for_proxy = matches!(proxy_policy, ProxyPolicy::Manual(_));
        let lookup = (domain_lc.as_str(), port)
            .to_socket_addrs()
            .map(|iter| iter.collect::<Vec<_>>())
            .map_err(|err| err.to_string());

        let resolved =
            validate_resolved_domain_addrs(&domain_lc, lookup, allow_unresolved_for_proxy)
                .map_err(|_| TransportErrorKind::DnsFailure)?;
        Ok((parsed, resolved))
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
        let started = Instant::now();
        let (mut current_url, mut current_addrs) = self
            .validate_and_resolve(&spec.provider_id, &spec.probe_url, proxy_policy, None)
            .map_err(|kind| ProbeTransportError {
                kind,
                message: "probe URL blocked by security policy".to_owned(),
                latency_ms: elapsed_ms(started),
            })?;
        let initial_was_loopback = is_loopback_url(&current_url);

        for hop in 0..=MAX_PROBE_REDIRECT_HOPS {
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Err(ProbeTransportError {
                    kind: TransportErrorKind::Timeout,
                    message: "probe timed out".to_owned(),
                    latency_ms: elapsed_ms(started),
                });
            }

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
                let (validated_next, next_addrs) = self
                    .validate_and_resolve(
                        &spec.provider_id,
                        next_url.as_str(),
                        proxy_policy,
                        Some(initial_was_loopback),
                    )
                    .map_err(|kind| ProbeTransportError {
                        kind,
                        message: "redirect target blocked by SSRF policy".to_owned(),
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

            let mut body_bytes = Vec::new();
            let _ = response
                .take(MAX_PROBE_RESPONSE_BYTES as u64)
                .read_to_end(&mut body_bytes);
            let body_snippet = if body_bytes.is_empty() {
                None
            } else {
                let raw_text = String::from_utf8_lossy(&body_bytes);
                let scrubbed = redact_upstream_snippet(&raw_text);
                if scrubbed.is_empty() {
                    None
                } else {
                    Some(scrubbed)
                }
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

/// Minimal dependency-free bounded semaphore implemented over `std::sync`.
struct StdSemaphore {
    permits: Mutex<usize>,
    available: Condvar,
}

impl StdSemaphore {
    fn new(max_permits: usize) -> Self {
        Self {
            permits: Mutex::new(max_permits.max(1)),
            available: Condvar::new(),
        }
    }

    fn acquire(&self) -> SemaphoreGuard<'_> {
        let mut guard = self.permits.lock().unwrap_or_else(|e| e.into_inner());
        while *guard == 0 {
            guard = self
                .available
                .wait(guard)
                .unwrap_or_else(|e| e.into_inner());
        }
        *guard -= 1;
        SemaphoreGuard { sem: self }
    }

    fn release(&self) {
        let mut guard = self.permits.lock().unwrap_or_else(|e| e.into_inner());
        *guard += 1;
        self.available.notify_one();
    }
}

struct SemaphoreGuard<'a> {
    sem: &'a StdSemaphore,
}

impl Drop for SemaphoreGuard<'_> {
    fn drop(&mut self) {
        self.sem.release();
    }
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

    /// Probes every specification in `specs` with bounded concurrency and
    /// returns a deterministic report ordered identically to `specs`.
    pub fn run(&self, specs: &[ProviderEndpointSpec]) -> HealthCheckReport {
        let checked_at_utc = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        let max_concurrency = self.max_concurrency.clamp(1, MAX_ALLOWED_CONCURRENCY);
        let semaphore = StdSemaphore::new(max_concurrency);
        let slots: Vec<Mutex<Option<EndpointHealthResult>>> =
            (0..specs.len()).map(|_| Mutex::new(None)).collect();

        std::thread::scope(|scope| {
            for (idx, spec) in specs.iter().enumerate() {
                let transport = Arc::clone(&self.transport);
                let credentials = self.credentials;
                let proxy_override = self.proxy_overrides.get(&spec.provider_id).copied();
                let allow_loopback = self.allow_loopback_validation;
                let sem = &semaphore;
                let slot = &slots[idx];

                scope.spawn(move || {
                    let _permit = sem.acquire();
                    let result = probe_one(
                        transport.as_ref(),
                        spec,
                        credentials,
                        proxy_override,
                        allow_loopback,
                    );
                    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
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

fn probe_one(
    transport: &dyn ProbeTransport,
    spec: &ProviderEndpointSpec,
    credentials: CredentialPresenceSnapshot,
    proxy_override: Option<ProxyPolicy>,
    allow_loopback_validation: bool,
) -> EndpointHealthResult {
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
        );
    }

    let proxy_policy =
        proxy_override.unwrap_or_else(|| spec.default_proxy_policy.to_proxy_policy());
    let proxy_was_used = !matches!(proxy_policy, ProxyPolicy::Direct);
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
                    proxy_policy_used: spec.default_proxy_policy,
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
                proxy_policy_used: spec.default_proxy_policy,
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
                proxy_policy_used: spec.default_proxy_policy,
            }
        }
    }
}

fn misconfigured_result(
    spec: &ProviderEndpointSpec,
    code: &str,
    message: &str,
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
        proxy_policy_used: spec.default_proxy_policy,
    }
}
