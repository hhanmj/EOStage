//! Pure-Rust provider endpoint health registry, bounded offline/live liveness
//! runner, and presence-only credential failure diagnostics.
//!
//! Security invariants:
//! - Production registry entries and live probes enforce `https://` only, with
//!   no embedded URL credentials, no private/loopback/link-local/reserved IP
//!   literals, and post-DNS / per-redirect IP validation.
//! - Credential diagnostics accept strictly presence-only metadata (booleans,
//!   non-secret env/vault field names, optional expiry flags) and never store,
//!   format, serialize, or echo secret values.
//! - Raw upstream error snippets are scrubbed and bounded before leaving the
//!   diagnostics layer.

pub mod credential_diag;
pub mod registry;
pub mod runner;

#[cfg(test)]
mod tests;

pub use credential_diag::{
    diagnose_provider_failure, redact_upstream_snippet, CredentialPresenceSnapshot,
    FailureDiagnosticKind, FailureObservation, ProviderDiagnostic, TransportErrorKind,
    MAX_DIAGNOSTIC_SNIPPET_CHARS,
};
pub use registry::{
    canonical_health_provider_id, default_provider_health_registry, find_endpoint_spec,
    validate_endpoint_url, validate_registry, AuthRequirement, DefaultProxyPolicy,
    EndpointCriticality, HealthRegistryError, ProbeMethod, ProviderCategory, ProviderEndpointSpec,
    DEFAULT_PROBE_TIMEOUT_MS, MAX_PROBE_TIMEOUT_MS, MIN_PROBE_TIMEOUT_MS,
};
pub use runner::{
    EndpointHealthResult, HealthCheckReport, HealthCheckSummary, HealthProbeRunner,
    MockProbeOutcome, MockProbeTransport, ProbeResponse, ProbeStatus, ProbeTransport,
    ProbeTransportError, ReqwestProbeTransport, DEFAULT_MAX_CONCURRENCY, MAX_ALLOWED_CONCURRENCY,
    MAX_PROBE_REDIRECT_HOPS, MAX_PROBE_RESPONSE_BYTES,
};
