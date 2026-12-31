//! SSRF hardening, host allowlisting, DNS-pinned HTTP client construction,
//! and strict transfer/request quotas for the native weather provider.

use std::time::Duration;

use insar_core::ProxyPolicy;
use url::Url;

use crate::declarative_catalog::security::{
    allow_unresolved_local_dns_for_proxy, build_pinned_hop_client, read_bounded_bytes,
    redirect_target_allowed_with_policy_and_addrs, validate_url_with_policy_and_addrs,
    SecurityConfig, ValidatedUrl,
};
use crate::declarative_catalog::DeclarativeCatalogError;

use super::WeatherError;

/// Maximum number of acquisition epochs permitted in a single sounding request.
pub const MAX_EPOCHS: usize = 120;

/// Maximum longitudinal or latitudinal AOI span (degrees) per request.
pub const MAX_AOI_SPAN_DEG: f64 = 15.0;

/// Maximum response body size for Zarr consolidated metadata (`zarr.json` / `.zmetadata`).
pub const MAX_METADATA_BYTES: usize = 4 * 1024 * 1024;

/// Maximum response body size for an ECMWF Open Data `.index` sidecar file.
pub const MAX_INDEX_BYTES: usize = 512 * 1024;

/// Maximum response body size for a single Zarr chunk or single-field GRIB2 range fetch.
pub const MAX_CHUNK_BYTES: usize = 32 * 1024 * 1024;

/// Maximum cumulative bytes transferred across a single weather sounding or staging request.
pub const MAX_TOTAL_TRANSFER_BYTES: u64 = 512 * 1024 * 1024;

/// Default per-request HTTP timeout (seconds).
pub const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 30;

/// Maximum wall-clock duration for Copernicus CDS API v2 job polling (seconds).
pub const MAX_CDS_POLL_SECONDS: u64 = 180;

/// Strict production host allowlist for all native weather & atmospheric endpoints.
pub const WEATHER_ALLOWED_HOSTS: &[&str] = &[
    "storage.googleapis.com",
    "data.ecmwf.int",
    "cds.climate.copernicus.eu",
    "ads.atmosphere.copernicus.eu",
    "object-store.os-api.cci1.ecmwf.int",
    "object-store.os-api.cci2.ecmwf.int",
    "status.ecmwf.int",
];

/// Returns `true` if `host` is a loopback hostname or literal loopback IP (`localhost`, `127.0.0.0/8`, `::1`).
pub fn is_loopback_host(host: &str) -> bool {
    let normalized = host
        .trim()
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if normalized == "localhost" {
        return true;
    }
    normalized
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

/// Returns `true` if `host` belongs to a permitted Copernicus CDS/ADS API domain.
pub fn is_copernicus_api_host(host: &str) -> bool {
    let h = host
        .trim()
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    h == "cds.climate.copernicus.eu"
        || h == "ads.atmosphere.copernicus.eu"
        || h.ends_with(".climate.copernicus.eu")
        || h.ends_with(".atmosphere.copernicus.eu")
}

/// Returns `true` if `host` is an authoritative European Weather Cloud (EWC) object-store host
/// used by Copernicus CDS v2 job result downloads.
pub fn is_cds_ewc_object_store_host(host: &str) -> bool {
    let h = host
        .trim()
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    h == "object-store.os-api.cci1.ecmwf.int" || h == "object-store.os-api.cci2.ecmwf.int"
}

/// Returns `true` only when a redirect target preserves the exact same origin
/// (scheme + case-insensitive host + effective port). Callers MUST strip `PRIVATE-TOKEN`
/// on any cross-origin redirect (for example, from CDS API to EWC object storage).
pub fn should_preserve_private_token_on_redirect(initial: &Url, target: &Url) -> bool {
    let initial_host = initial
        .host_str()
        .map(|h| h.trim_end_matches('.').to_ascii_lowercase());
    let target_host = target
        .host_str()
        .map(|h| h.trim_end_matches('.').to_ascii_lowercase());
    initial.scheme().eq_ignore_ascii_case(target.scheme())
        && initial_host.is_some()
        && initial_host == target_host
        && initial.port_or_known_default() == target.port_or_known_default()
}

/// Security and network policy configuration for weather HTTP requests.
#[derive(Debug, Clone)]
pub struct WeatherSecurityConfig {
    /// Strictly for localhost/127.0.0.1/::1 loopback tests. Must remain `false` in production.
    pub allow_loopback_http: bool,
    pub timeout: Duration,
    pub proxy_policy: ProxyPolicy,
    /// When `true`, resolves domain names and verifies every resolved IP is publicly routable
    /// (or a permitted TUN Fake-IP `198.18.0.0/15` for validated domain names).
    pub resolve_dns: bool,
    pub allowed_hosts: Vec<String>,
}

impl Default for WeatherSecurityConfig {
    fn default() -> Self {
        Self {
            allow_loopback_http: false,
            timeout: Duration::from_secs(DEFAULT_REQUEST_TIMEOUT_SECS),
            proxy_policy: ProxyPolicy::System,
            resolve_dns: true,
            allowed_hosts: WEATHER_ALLOWED_HOSTS
                .iter()
                .map(|host| (*host).to_owned())
                .collect(),
        }
    }
}

impl WeatherSecurityConfig {
    pub(crate) fn to_catalog_security_config(&self, max_response_bytes: usize) -> SecurityConfig {
        SecurityConfig {
            allow_loopback_http: self.allow_loopback_http,
            max_response_bytes,
            timeout: self.timeout,
            proxy_policy: self.proxy_policy,
            resolve_dns: self.resolve_dns,
        }
    }
}

fn map_catalog_security_err(err: DeclarativeCatalogError) -> WeatherError {
    match err {
        DeclarativeCatalogError::SecurityViolation(msg)
        | DeclarativeCatalogError::SymlinkRejected(msg)
        | DeclarativeCatalogError::InvalidManifest(msg)
        | DeclarativeCatalogError::DuplicatePluginId(msg)
        | DeclarativeCatalogError::InvalidQuery(msg) => WeatherError::SecurityViolation(msg),
        DeclarativeCatalogError::ResponseTooLarge {
            limit_bytes,
            actual_bytes,
        } => WeatherError::ResponseTooLarge {
            limit_bytes,
            actual_bytes,
        },
        DeclarativeCatalogError::HttpStatus { status, message } => {
            WeatherError::HttpStatus { status, message }
        }
        DeclarativeCatalogError::DecodeError(msg) => WeatherError::Transport(msg),
        DeclarativeCatalogError::Io(io_err) => WeatherError::Io(io_err),
    }
}

/// Validates a weather endpoint URL against HTTPS-only, SSRF/RFC1918/loopback/metadata/CGNAT/ULA
/// rules, host allowlist, and DNS resolution pinning.
pub fn validate_weather_url(
    raw: &str,
    config: &WeatherSecurityConfig,
) -> Result<ValidatedUrl, WeatherError> {
    let catalog_cfg = config.to_catalog_security_config(MAX_METADATA_BYTES);
    let allow_unresolved_for_proxy = allow_unresolved_local_dns_for_proxy(&catalog_cfg);
    validate_url_with_policy_and_addrs(
        raw,
        config.allow_loopback_http,
        &config.allowed_hosts,
        config.resolve_dns,
        allow_unresolved_for_proxy,
    )
    .map_err(map_catalog_security_err)
}

/// Validates an optional Copernicus CDS API v2 base URL override.
/// Permits only HTTPS hosts under `climate.copernicus.eu` or `atmosphere.copernicus.eu`
/// (or loopback ONLY when `config.allow_loopback_http` is enabled for offline tests).
/// Non-Copernicus public hosts are rejected even when `allow_loopback_http` is `true`.
pub fn validate_cds_base_url(
    raw: &str,
    config: &WeatherSecurityConfig,
) -> Result<ValidatedUrl, WeatherError> {
    let parsed = Url::parse(raw.trim())
        .map_err(|err| WeatherError::SecurityViolation(format!("malformed CDS base URL: {err}")))?;
    let host_lc = parsed
        .host_str()
        .ok_or_else(|| WeatherError::SecurityViolation("CDS base URL is missing host".to_owned()))?
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_ascii_lowercase();

    let effective_hosts = if is_copernicus_api_host(&host_lc)
        || (config.allow_loopback_http && is_loopback_host(&host_lc))
    {
        vec![host_lc.clone()]
    } else {
        return Err(WeatherError::SecurityViolation(format!(
            "CDS base URL host '{host_lc}' is not a permitted Copernicus domain"
        )));
    };

    let catalog_cfg = config.to_catalog_security_config(MAX_METADATA_BYTES);
    let allow_unresolved_for_proxy = allow_unresolved_local_dns_for_proxy(&catalog_cfg);
    validate_url_with_policy_and_addrs(
        raw,
        config.allow_loopback_http,
        &effective_hosts,
        config.resolve_dns,
        allow_unresolved_for_proxy,
    )
    .map_err(map_catalog_security_err)
}

/// Validates a Copernicus CDS v2 job-result download URL (`asset.value.href`).
/// Permits only HTTPS URLs on Copernicus domains or EWC object-store hosts
/// (`object-store.os-api.cci1.ecmwf.int`, `object-store.os-api.cci2.ecmwf.int`),
/// or loopback HTTP strictly when `config.allow_loopback_http` is enabled.
pub fn validate_cds_download_url(
    raw: &str,
    config: &WeatherSecurityConfig,
) -> Result<ValidatedUrl, WeatherError> {
    let parsed = Url::parse(raw.trim()).map_err(|err| {
        WeatherError::SecurityViolation(format!("malformed CDS download URL: {err}"))
    })?;
    let host_lc = parsed
        .host_str()
        .ok_or_else(|| {
            WeatherError::SecurityViolation("CDS download URL is missing host".to_owned())
        })?
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_ascii_lowercase();

    let effective_hosts = if is_copernicus_api_host(&host_lc)
        || is_cds_ewc_object_store_host(&host_lc)
        || (config.allow_loopback_http && is_loopback_host(&host_lc))
    {
        vec![host_lc.clone()]
    } else {
        return Err(WeatherError::SecurityViolation(format!(
            "CDS download URL host '{host_lc}' is not a permitted Copernicus or EWC object-store host"
        )));
    };

    let catalog_cfg = config.to_catalog_security_config(MAX_CHUNK_BYTES);
    let allow_unresolved_for_proxy = allow_unresolved_local_dns_for_proxy(&catalog_cfg);
    validate_url_with_policy_and_addrs(
        raw,
        config.allow_loopback_http,
        &effective_hosts,
        config.resolve_dns,
        allow_unresolved_for_proxy,
    )
    .map_err(map_catalog_security_err)
}

/// Validates a redirect hop target against the same SSRF and host-allowlist policy.
pub fn validate_weather_redirect(
    initial: &Url,
    target: &Url,
    config: &WeatherSecurityConfig,
) -> Result<ValidatedUrl, WeatherError> {
    let catalog_cfg = config.to_catalog_security_config(MAX_METADATA_BYTES);
    let allow_unresolved_for_proxy = allow_unresolved_local_dns_for_proxy(&catalog_cfg);
    redirect_target_allowed_with_policy_and_addrs(
        Some(initial),
        target,
        config.allow_loopback_http,
        &config.allowed_hosts,
        config.resolve_dns,
        allow_unresolved_for_proxy,
    )
    .map_err(map_catalog_security_err)
}

/// Builds a single-hop hardened blocking HTTP client with DNS IP pinning,
/// `Policy::none()` redirects, and `referer(false)`.
pub fn build_weather_hop_client(
    config: &WeatherSecurityConfig,
    validated: &ValidatedUrl,
    max_response_bytes: usize,
) -> Result<reqwest::blocking::Client, WeatherError> {
    let catalog_cfg = config.to_catalog_security_config(max_response_bytes);
    build_pinned_hop_client(&catalog_cfg, validated).map_err(map_catalog_security_err)
}

/// Reads an HTTP response body up to `max_bytes`, failing closed on oversized payloads.
pub fn read_weather_bounded_bytes(
    response: reqwest::blocking::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, WeatherError> {
    read_bounded_bytes(response, max_bytes).map_err(map_catalog_security_err)
}

/// Enforces `MAX_EPOCHS` on acquisition epoch counts.
pub fn validate_epoch_count(count: usize) -> Result<(), WeatherError> {
    if count == 0 {
        return Err(WeatherError::InvalidRequest(
            "at least one acquisition epoch is required".to_owned(),
        ));
    }
    if count > MAX_EPOCHS {
        return Err(WeatherError::QuotaExceeded {
            metric: "acquisition_epochs",
            limit: MAX_EPOCHS.to_string(),
            actual: count.to_string(),
        });
    }
    Ok(())
}

/// Enforces WGS84 bounds and `MAX_AOI_SPAN_DEG` on `[west, south, east, north]`.
/// Supports antimeridian-crossing boxes where `west > east`.
pub fn validate_aoi_span(
    west: f64,
    south: f64,
    east: f64,
    north: f64,
) -> Result<(f64, f64), WeatherError> {
    if !(west.is_finite() && south.is_finite() && east.is_finite() && north.is_finite()) {
        return Err(WeatherError::InvalidRequest(
            "AOI bbox coordinates must be finite numbers".to_owned(),
        ));
    }
    if !(-180.0..=180.0).contains(&west) || !(-180.0..=180.0).contains(&east) {
        return Err(WeatherError::InvalidRequest(format!(
            "AOI longitudes must lie within [-180, 180], got [{west}, {east}]"
        )));
    }
    if !(-90.0..=90.0).contains(&south) || !(-90.0..=90.0).contains(&north) || south >= north {
        return Err(WeatherError::InvalidRequest(format!(
            "AOI latitudes must satisfy -90 <= south < north <= 90, got [{south}, {north}]"
        )));
    }
    let lat_span = north - south;
    let lon_span = if east >= west {
        east - west
    } else {
        (180.0 - west) + (east + 180.0)
    };
    if lon_span <= 0.0 {
        return Err(WeatherError::InvalidRequest(
            "AOI longitude span must be strictly positive".to_owned(),
        ));
    }
    if lat_span > MAX_AOI_SPAN_DEG {
        return Err(WeatherError::QuotaExceeded {
            metric: "aoi_lat_span_deg",
            limit: format!("{MAX_AOI_SPAN_DEG:.2}"),
            actual: format!("{lat_span:.2}"),
        });
    }
    if lon_span > MAX_AOI_SPAN_DEG {
        return Err(WeatherError::QuotaExceeded {
            metric: "aoi_lon_span_deg",
            limit: format!("{MAX_AOI_SPAN_DEG:.2}"),
            actual: format!("{lon_span:.2}"),
        });
    }
    Ok((lon_span, lat_span))
}

/// Cumulative transfer byte budget tracker for multi-chunk weather fetches.
#[derive(Debug, Clone)]
pub struct TransferBudget {
    limit_bytes: u64,
    used_bytes: u64,
}

impl Default for TransferBudget {
    fn default() -> Self {
        Self::new(MAX_TOTAL_TRANSFER_BYTES)
    }
}

impl TransferBudget {
    pub const fn new(limit_bytes: u64) -> Self {
        Self {
            limit_bytes,
            used_bytes: 0,
        }
    }

    pub const fn limit_bytes(&self) -> u64 {
        self.limit_bytes
    }

    pub const fn used_bytes(&self) -> u64 {
        self.used_bytes
    }

    pub const fn remaining_bytes(&self) -> u64 {
        self.limit_bytes.saturating_sub(self.used_bytes)
    }

    pub fn reserve(&mut self, bytes: u64) -> Result<(), WeatherError> {
        let next = self.used_bytes.saturating_add(bytes);
        if next > self.limit_bytes {
            return Err(WeatherError::QuotaExceeded {
                metric: "total_transfer_bytes",
                limit: self.limit_bytes.to_string(),
                actual: next.to_string(),
            });
        }
        self.used_bytes = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offline_config() -> WeatherSecurityConfig {
        WeatherSecurityConfig {
            resolve_dns: false,
            ..WeatherSecurityConfig::default()
        }
    }

    fn build_test_url(scheme: &str, authority: &str, path: &str) -> String {
        format!("{scheme}://{authority}{path}")
    }

    #[test]
    fn allowlist_accepts_all_canonical_https_hosts() {
        let cfg = offline_config();
        for (host, path) in [
            (
                "storage.googleapis.com",
                "/gcp-public-data-arco-era5/ar/full_37-1h-0p25deg-chunk-1.zarr-v3/zarr.json",
            ),
            (
                "data.ecmwf.int",
                "/forecasts/20261231/00z/ifs/0p25/oper/20261231000000-0h-oper-fc.index",
            ),
            (
                "cds.climate.copernicus.eu",
                "/api/retrieve/v1/processes/reanalysis-era5-single-levels",
            ),
            (
                "ads.atmosphere.copernicus.eu",
                "/api/retrieve/v1/processes/cams-global-reanalysis-eac4",
            ),
            ("status.ecmwf.int", "/"),
        ] {
            let url = build_test_url("https", host, path);
            let validated = validate_weather_url(&url, &cfg).expect("allowed host should pass");
            assert_eq!(validated.url.scheme(), "https");
        }
    }

    #[test]
    fn rejects_non_allowlisted_http_ssrf_rfc1918_loopback_metadata_and_cgnat() {
        let cfg = offline_config();
        let cases = [
            ("http", "storage.googleapis.com", "/bucket/file"),
            ("https", "untrusted.example.test", "/era5"),
            ("https", "127.0.0.1", "/internal"),
            ("http", "localhost:8080", "/admin"),
            ("https", "[::1]", "/internal"),
            ("https", "169.254.169.254", "/latest/meta-data/"),
            ("https", "10.0.0.5", "/secret"),
            ("https", "172.16.0.1", "/secret"),
            ("https", "192.168.1.1", "/secret"),
            ("https", "100.64.0.1", "/cgnat"),
            ("https", "198.18.0.1", "/literal-tun-ip"),
            ("https", "[fc00::1]", "/ula"),
            ("https", "[fe80::1]", "/link-local"),
            ("https", "user:pass@storage.googleapis.com", "/bucket/file"),
            ("https", "metadata.internal", "/compute"),
        ];
        for (scheme, authority, path) in cases {
            let bad_url = build_test_url(scheme, authority, path);
            let err = validate_weather_url(&bad_url, &cfg)
                .expect_err(&format!("must reject SSRF/disallowed URL: {bad_url}"));
            assert!(
                matches!(err, WeatherError::SecurityViolation(_)),
                "expected SecurityViolation for {bad_url}, got {err:?}"
            );
        }
    }

    #[test]
    fn redirect_validation_blocks_escape_to_unlisted_or_loopback_host() {
        let cfg = offline_config();
        let initial = Url::parse(&build_test_url(
            "https",
            "data.ecmwf.int",
            "/forecasts/test.grib2",
        ))
        .unwrap();
        let ok_target = Url::parse(&build_test_url(
            "https",
            "storage.googleapis.com",
            "/ecmwf-open-data/test.grib2",
        ))
        .unwrap();
        assert!(validate_weather_redirect(&initial, &ok_target, &cfg).is_ok());

        let bad_target = Url::parse(&build_test_url(
            "https",
            "untrusted.example.test",
            "/payload",
        ))
        .unwrap();
        assert!(validate_weather_redirect(&initial, &bad_target, &cfg).is_err());

        let loopback_target =
            Url::parse(&build_test_url("http", "127.0.0.1:9000", "/leak")).unwrap();
        assert!(validate_weather_redirect(&initial, &loopback_target, &cfg).is_err());
    }

    #[test]
    fn cds_base_url_validation_restricts_to_copernicus_domains_even_with_loopback_enabled() {
        let cfg = offline_config();
        assert!(validate_cds_base_url(
            &build_test_url("https", "cds.climate.copernicus.eu", "/api"),
            &cfg
        )
        .is_ok());
        assert!(validate_cds_base_url(
            &build_test_url("https", "cds-beta.climate.copernicus.eu", "/api"),
            &cfg
        )
        .is_ok());
        assert!(validate_cds_base_url(
            &build_test_url("https", "ads.atmosphere.copernicus.eu", "/api"),
            &cfg
        )
        .is_ok());
        assert!(validate_cds_base_url(
            &build_test_url("https", "untrusted.example.test", "/api"),
            &cfg
        )
        .is_err());
        assert!(validate_cds_base_url(
            &build_test_url("http", "cds.climate.copernicus.eu", "/api"),
            &cfg
        )
        .is_err());

        // Regression test (P1-2): even when allow_loopback_http is true, non-Copernicus public
        // hosts in WEATHER_ALLOWED_HOSTS (storage.googleapis.com, data.ecmwf.int) must be rejected
        // so PRIVATE-TOKEN can never be sent to non-Copernicus endpoints.
        let loopback_cfg = WeatherSecurityConfig {
            allow_loopback_http: true,
            resolve_dns: false,
            ..WeatherSecurityConfig::default()
        };
        assert!(validate_cds_base_url(
            &build_test_url("http", "127.0.0.1:8080", "/api"),
            &loopback_cfg
        )
        .is_ok());
        assert!(validate_cds_base_url(
            &build_test_url("https", "storage.googleapis.com", "/api"),
            &loopback_cfg
        )
        .is_err());
        assert!(validate_cds_base_url(
            &build_test_url("https", "data.ecmwf.int", "/api"),
            &loopback_cfg
        )
        .is_err());
    }

    #[test]
    fn ewc_object_store_hosts_and_cross_origin_token_stripping_work() {
        let cfg = offline_config();
        for host in [
            "object-store.os-api.cci1.ecmwf.int",
            "object-store.os-api.cci2.ecmwf.int",
        ] {
            let dl_url = build_test_url("https", host, "/cci2-prod-cache/file.nc");
            assert!(validate_weather_url(&dl_url, &cfg).is_ok());
            assert!(validate_cds_download_url(&dl_url, &cfg).is_ok());
        }
        // Non-CDS/EWC hosts (even if in WEATHER_ALLOWED_HOSTS) are rejected by validate_cds_download_url
        assert!(validate_cds_download_url(
            &build_test_url("https", "storage.googleapis.com", "/file.nc"),
            &cfg
        )
        .is_err());

        // Cross-origin redirect from CDS API to EWC object store MUST strip PRIVATE-TOKEN
        let cds_origin = Url::parse(&build_test_url(
            "https",
            "cds.climate.copernicus.eu",
            "/api/jobs/1",
        ))
        .unwrap();
        let cds_same_origin = Url::parse(&build_test_url(
            "https",
            "cds.climate.copernicus.eu",
            "/api/jobs/1/results",
        ))
        .unwrap();
        let ewc_target = Url::parse(&build_test_url(
            "https",
            "object-store.os-api.cci1.ecmwf.int",
            "/file.nc",
        ))
        .unwrap();
        let cds_other_port = Url::parse(&build_test_url(
            "https",
            "cds.climate.copernicus.eu:8443",
            "/api/jobs/1",
        ))
        .unwrap();
        assert!(should_preserve_private_token_on_redirect(
            &cds_origin,
            &cds_same_origin
        ));
        assert!(!should_preserve_private_token_on_redirect(
            &cds_origin,
            &ewc_target
        ));
        assert!(!should_preserve_private_token_on_redirect(
            &cds_origin,
            &cds_other_port
        ));
    }

    #[test]
    fn quotas_enforce_epochs_aoi_span_and_transfer_budget() {
        assert!(validate_epoch_count(0).is_err());
        assert!(validate_epoch_count(1).is_ok());
        assert!(validate_epoch_count(MAX_EPOCHS).is_ok());
        assert!(matches!(
            validate_epoch_count(MAX_EPOCHS + 1),
            Err(WeatherError::QuotaExceeded { .. })
        ));

        // Normal AOI within 15 deg
        let (lon_span, lat_span) = validate_aoi_span(-122.5, 37.0, -121.5, 38.0).unwrap();
        assert!((lon_span - 1.0).abs() < 1e-9);
        assert!((lat_span - 1.0).abs() < 1e-9);

        // Antimeridian AOI: 178E to -179W => 3 deg span
        let (anti_lon, anti_lat) = validate_aoi_span(178.0, -18.0, -179.0, -16.0).unwrap();
        assert!((anti_lon - 3.0).abs() < 1e-9);
        assert!((anti_lat - 2.0).abs() < 1e-9);

        // Exceeding 15 deg fails with QuotaExceeded
        assert!(matches!(
            validate_aoi_span(0.0, 0.0, 15.1, 5.0),
            Err(WeatherError::QuotaExceeded { .. })
        ));
        assert!(matches!(
            validate_aoi_span(0.0, 0.0, 5.0, 15.1),
            Err(WeatherError::QuotaExceeded { .. })
        ));

        // Transfer budget enforcement
        let mut budget = TransferBudget::new(1024);
        assert!(budget.reserve(600).is_ok());
        assert_eq!(budget.remaining_bytes(), 424);
        assert!(matches!(
            budget.reserve(500),
            Err(WeatherError::QuotaExceeded { .. })
        ));
        assert_eq!(budget.used_bytes(), 600);
    }
}
