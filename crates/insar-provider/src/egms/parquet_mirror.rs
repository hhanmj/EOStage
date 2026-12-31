//! Opt-in, zero-auth client for the Source Cooperative EGMS community preview mirror.
//!
//! Strictly separated from official CLMS Archive API requests:
//! - Disabled by default (`enabled: false`).
//! - Pinned strictly to `https://data.source.coop/youssef-harby/egms-copernicus/...`.
//! - Never accepts or sends CLMS credentials or `Authorization` headers.
//! - Always tags outputs with `COMMUNITY_MIRROR_PROVENANCE`.

use std::time::Duration;

use insar_core::ProxyPolicy;
use reqwest::header::{CONTENT_LENGTH, CONTENT_TYPE, LOCATION, RANGE};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::declarative_catalog::security::{
    self, allow_unresolved_local_dns_for_proxy, build_pinned_hop_client, is_loopback_host,
    read_bounded_bytes, SecurityConfig, MAX_REDIRECT_HOPS,
};
use crate::diagnostics::SecretScrubber;

use super::client::validate_safe_token;
use super::{EgmsError, EGMS_ATTRIBUTION};

pub const SOURCE_COOP_HOST: &str = "data.source.coop";
pub const SOURCE_COOP_BASE_PATH: &str = "/youssef-harby/egms-copernicus";
pub const SOURCE_COOP_BASE_URL: &str = "https://data.source.coop/youssef-harby/egms-copernicus";
pub const COMMUNITY_MIRROR_PROVENANCE: &str = "Community Preview Mirror (2019-2023, L2a)";

const DEFAULT_MAX_MIRROR_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct CommunityMirrorConfig {
    /// Must be explicitly set to `true` by the caller to enable mirror access.
    pub enabled: bool,
    pub base_url: String,
    /// Strictly for offline loopback unit tests. Must remain `false` in production.
    pub allow_loopback_http: bool,
    pub max_response_bytes: usize,
    pub timeout: Duration,
    pub proxy_policy: ProxyPolicy,
    pub resolve_dns: bool,
}

impl Default for CommunityMirrorConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            base_url: SOURCE_COOP_BASE_URL.to_owned(),
            allow_loopback_http: false,
            max_response_bytes: DEFAULT_MAX_MIRROR_BYTES,
            timeout: Duration::from_secs(15),
            proxy_policy: ProxyPolicy::System,
            resolve_dns: true,
        }
    }
}

impl CommunityMirrorConfig {
    pub fn security_config(&self) -> SecurityConfig {
        SecurityConfig {
            allow_loopback_http: self.allow_loopback_http,
            max_response_bytes: self.max_response_bytes,
            timeout: self.timeout,
            proxy_policy: self.proxy_policy,
            resolve_dns: self.resolve_dns,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommunityMirrorProbeResult {
    pub url: String,
    pub status: u16,
    pub content_length: Option<u64>,
    pub content_type: Option<String>,
    pub provenance: String,
    pub attribution: String,
}

/// Strictly host-pinned, credential-free client for the opt-in EGMS community preview mirror.
pub struct CommunityMirrorClient {
    config: CommunityMirrorConfig,
    base_url: Url,
}

impl CommunityMirrorClient {
    pub fn new(config: CommunityMirrorConfig) -> Result<Self, EgmsError> {
        let base_url = validate_mirror_url_str(&config.base_url, config.allow_loopback_http)?;
        Ok(Self { config, base_url })
    }

    pub fn is_enabled(&self) -> bool {
        self.config.enabled
    }

    pub fn build_parquet_url(&self, country_code: &str, filename: &str) -> Result<Url, EgmsError> {
        self.ensure_enabled()?;
        let cc = validate_country_code(country_code)?;
        let safe_file = validate_safe_token(filename, "filename")?;
        if !safe_file.ends_with(".parquet") {
            return Err(EgmsError::InvalidQuery(
                "community mirror Parquet filename must end with '.parquet'".into(),
            ));
        }

        let mut url = self.base_url.clone();
        url.set_query(None);
        url.set_fragment(None);
        {
            let mut segments = url.path_segments_mut().map_err(|_| {
                EgmsError::InvalidQuery("mirror base URL cannot hold path segments".into())
            })?;
            segments.pop_if_empty();
            segments.push("L2a");
            segments.push("parquet");
            segments.push(&cc);
            segments.push(&safe_file);
        }
        Ok(url)
    }

    pub fn build_pmtiles_url(&self, filename: &str) -> Result<Url, EgmsError> {
        self.ensure_enabled()?;
        let safe_file = validate_safe_token(filename, "filename")?;
        if !safe_file.ends_with(".pmtiles") {
            return Err(EgmsError::InvalidQuery(
                "community mirror PMTiles filename must end with '.pmtiles'".into(),
            ));
        }

        let mut url = self.base_url.clone();
        url.set_query(None);
        url.set_fragment(None);
        {
            let mut segments = url.path_segments_mut().map_err(|_| {
                EgmsError::InvalidQuery("mirror base URL cannot hold path segments".into())
            })?;
            segments.pop_if_empty();
            segments.push("L2a");
            segments.push("pmtiles");
            segments.push(&safe_file);
        }
        Ok(url)
    }

    /// Sends a credential-free HEAD probe to a validated community mirror URL.
    pub fn probe_head(&self, url: &Url) -> Result<CommunityMirrorProbeResult, EgmsError> {
        self.ensure_enabled()?;
        let validated = validate_mirror_url_str(url.as_str(), self.config.allow_loopback_http)?;
        let response = self.send_unauthenticated_request(&validated, true, None)?;
        let status = response.status();
        let content_length = response
            .headers()
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok());
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);

        Ok(CommunityMirrorProbeResult {
            url: validated.to_string(),
            status: status.as_u16(),
            content_length,
            content_type,
            provenance: COMMUNITY_MIRROR_PROVENANCE.to_owned(),
            attribution: EGMS_ATTRIBUTION.to_owned(),
        })
    }

    /// Fetches a bounded byte range from a validated community mirror URL with zero credentials.
    pub fn fetch_range(
        &self,
        url: &Url,
        start: u64,
        end_inclusive: u64,
    ) -> Result<(Vec<u8>, CommunityMirrorProbeResult), EgmsError> {
        self.ensure_enabled()?;
        if end_inclusive < start {
            return Err(EgmsError::InvalidQuery(
                "range end must be greater than or equal to start".into(),
            ));
        }
        let requested_len = end_inclusive.saturating_sub(start).saturating_add(1);
        if requested_len > self.config.max_response_bytes as u64 {
            return Err(EgmsError::ResponseTooLarge {
                limit_bytes: self.config.max_response_bytes,
                actual_bytes: usize::try_from(requested_len).ok(),
            });
        }

        let validated = validate_mirror_url_str(url.as_str(), self.config.allow_loopback_http)?;
        let response =
            self.send_unauthenticated_request(&validated, false, Some((start, end_inclusive)))?;
        let status = response.status();
        let status_code = status.as_u16();
        let content_length = response
            .headers()
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok());
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);

        if status_code != 206 {
            return Err(EgmsError::HttpStatus {
                status: status_code,
                message: format!(
                    "expected HTTP 206 Partial Content for range request, got {status_code}"
                ),
            });
        }

        let range_cap =
            usize::try_from(requested_len).map_err(|_| EgmsError::ResponseTooLarge {
                limit_bytes: self.config.max_response_bytes,
                actual_bytes: None,
            })?;
        let effective_cap = range_cap.min(self.config.max_response_bytes);
        let bytes = read_bounded_bytes(response, effective_cap)
            .map_err(EgmsError::from_catalog_security)?;

        Ok((
            bytes,
            CommunityMirrorProbeResult {
                url: validated.to_string(),
                status: status_code,
                content_length,
                content_type,
                provenance: COMMUNITY_MIRROR_PROVENANCE.to_owned(),
                attribution: EGMS_ATTRIBUTION.to_owned(),
            },
        ))
    }

    fn ensure_enabled(&self) -> Result<(), EgmsError> {
        if !self.config.enabled {
            return Err(EgmsError::MirrorDisabled);
        }
        Ok(())
    }

    fn send_unauthenticated_request(
        &self,
        initial_url: &Url,
        is_head: bool,
        range: Option<(u64, u64)>,
    ) -> Result<reqwest::blocking::Response, EgmsError> {
        let sec = self.config.security_config();
        let allow_unresolved_for_proxy = allow_unresolved_local_dns_for_proxy(&sec);
        let allowed_hosts = if sec.allow_loopback_http && is_loopback_host(initial_url.host()) {
            vec![normalized_host(initial_url)]
        } else {
            vec![SOURCE_COOP_HOST.to_owned()]
        };

        let mut current_validated = security::validate_url_with_policy_and_addrs(
            initial_url.as_str(),
            sec.allow_loopback_http,
            &allowed_hosts,
            sec.resolve_dns,
            allow_unresolved_for_proxy,
        )
        .map_err(EgmsError::from_catalog_security)?;

        for hop in 0..=MAX_REDIRECT_HOPS {
            let client = build_pinned_hop_client(&sec, &current_validated)
                .map_err(EgmsError::from_catalog_security)?;

            let mut req = if is_head {
                client.head(current_validated.url.clone())
            } else {
                client.get(current_validated.url.clone())
            };

            if let Some((start, end_inclusive)) = range {
                req = req.header(RANGE, format!("bytes={start}-{end_inclusive}"));
            }

            let scrubber = SecretScrubber::new();
            let response = req.send().map_err(|err| EgmsError::HttpStatus {
                status: 0,
                message: scrubber.scrub(&err.to_string()),
            })?;

            let status_code = response.status().as_u16();
            if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
                if hop >= MAX_REDIRECT_HOPS {
                    return Err(EgmsError::SecurityViolation(
                        "community mirror redirect limit exceeded".into(),
                    ));
                }
                let location_raw = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        EgmsError::SecurityViolation(format!(
                            "community mirror HTTP {status_code} redirect missing Location"
                        ))
                    })?;
                let next_url = current_validated.url.join(location_raw).map_err(|err| {
                    EgmsError::SecurityViolation(format!("invalid mirror redirect URL: {err}"))
                })?;
                validate_mirror_url_str(next_url.as_str(), sec.allow_loopback_http)?;
                current_validated = security::redirect_target_allowed_with_policy_and_addrs(
                    Some(initial_url),
                    &next_url,
                    sec.allow_loopback_http,
                    &allowed_hosts,
                    sec.resolve_dns,
                    allow_unresolved_for_proxy,
                )
                .map_err(EgmsError::from_catalog_security)?;
                continue;
            }

            return Ok(response);
        }

        Err(EgmsError::SecurityViolation(
            "community mirror redirect limit exceeded".into(),
        ))
    }
}

fn validate_mirror_url_str(raw: &str, allow_loopback_http: bool) -> Result<Url, EgmsError> {
    let trimmed = raw.trim();
    if trimmed.contains('%')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(EgmsError::SecurityViolation(
            "mirror URL contains disallowed encoding, traversal, or control characters".into(),
        ));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|err| EgmsError::SecurityViolation(format!("malformed mirror URL: {err}")))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(EgmsError::SecurityViolation(
            "mirror URL must not contain embedded credentials".into(),
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(EgmsError::SecurityViolation(
            "mirror URL must not contain query parameters or fragments".into(),
        ));
    }

    let path = parsed.path();
    let path_ok =
        path == SOURCE_COOP_BASE_PATH || path.starts_with(&format!("{SOURCE_COOP_BASE_PATH}/"));
    if !path_ok {
        return Err(EgmsError::SecurityViolation(format!(
            "mirror URL path must stay under '{SOURCE_COOP_BASE_PATH}/'"
        )));
    }

    if allow_loopback_http && is_loopback_host(parsed.host()) {
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(EgmsError::SecurityViolation(format!(
                "disallowed mirror URL scheme '{}'",
                parsed.scheme()
            )));
        }
        return Ok(parsed);
    }

    if parsed.scheme() != "https" {
        return Err(EgmsError::SecurityViolation(format!(
            "mirror URL must use https, got '{}'",
            parsed.scheme()
        )));
    }
    if parsed.port().is_some_and(|p| p != 443) {
        return Err(EgmsError::SecurityViolation(
            "mirror HTTPS URL must use standard port 443".into(),
        ));
    }
    let host = normalized_host(&parsed);
    if host != SOURCE_COOP_HOST {
        return Err(EgmsError::SecurityViolation(format!(
            "mirror host '{host}' is not allowed; expected '{SOURCE_COOP_HOST}'"
        )));
    }

    Ok(parsed)
}

fn validate_country_code(raw: &str) -> Result<String, EgmsError> {
    let trimmed = raw.trim();
    if trimmed.len() != 2 || !trimmed.bytes().all(|b| b.is_ascii_alphabetic()) {
        return Err(EgmsError::InvalidQuery(
            "country code must be a 2-letter ASCII ISO code".into(),
        ));
    }
    Ok(trimmed.to_ascii_uppercase())
}

fn normalized_host(url: &Url) -> String {
    url.host_str()
        .map(|h| {
            h.trim_matches(|c| c == '[' || c == ']')
                .trim_end_matches('.')
                .to_ascii_lowercase()
        })
        .unwrap_or_default()
}
