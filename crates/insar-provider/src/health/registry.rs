//! Declarative, deterministic registry of EOStage remote data provider health
//! probe endpoints and offline self-validation rules.

use std::collections::BTreeSet;
use std::net::IpAddr;

use insar_core::ProxyPolicy;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::{Host, Url};

use crate::declarative_catalog::security::is_public_ip;

/// Minimum allowed probe timeout in milliseconds.
pub const MIN_PROBE_TIMEOUT_MS: u64 = 1_000;

/// Maximum allowed probe timeout in milliseconds.
pub const MAX_PROBE_TIMEOUT_MS: u64 = 30_000;

/// Default bounded probe timeout in milliseconds.
pub const DEFAULT_PROBE_TIMEOUT_MS: u64 = 8_000;

/// Domain category for a registered remote data provider endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderCategory {
    Sar,
    Optical,
    Dem,
    Orbit,
    Atmospheric,
    OpenScience,
    Basemap,
    Boundary,
}

/// HTTP method used for lightweight liveness checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum ProbeMethod {
    Head,
    Get,
}

/// Default outbound proxy recommendation matching EOStage's channel routing
/// policy. Only providers known to require proxy routing in restricted regions
/// are marked `ProxyRecommended`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultProxyPolicy {
    Direct,
    ProxyRecommended,
}

impl DefaultProxyPolicy {
    /// Converts the declarative recommendation into a runtime `ProxyPolicy`.
    pub const fn to_proxy_policy(self) -> ProxyPolicy {
        match self {
            Self::Direct => ProxyPolicy::Direct,
            Self::ProxyRecommended => ProxyPolicy::System,
        }
    }
}

/// Authentication requirement for full data access on the provider.
/// Keyless health probes never attach credentials even when a provider
/// requires authentication for search or download calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthRequirement {
    None,
    OptionalApiKey,
    EarthdataToken,
    OAuthClientCredentials,
    ExternalAccount,
}

impl AuthRequirement {
    /// Whether the provider requires user credentials for authenticated API
    /// operations (as opposed to keyless or optional-key access).
    pub const fn requires_credentials(self) -> bool {
        matches!(
            self,
            Self::EarthdataToken | Self::OAuthClientCredentials | Self::ExternalAccount
        )
    }
}

/// Operational criticality tier for endpoint health reporting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointCriticality {
    Core,
    Optional,
}

/// Declarative specification of one remote provider health probe endpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderEndpointSpec {
    pub provider_id: String,
    pub display_name: String,
    pub category: ProviderCategory,
    pub probe_url: String,
    pub probe_method: ProbeMethod,
    pub expected_status_codes: Vec<u16>,
    pub default_proxy_policy: DefaultProxyPolicy,
    pub auth_requirement: AuthRequirement,
    pub timeout_ms: u64,
    pub criticality: EndpointCriticality,
}

/// Structured validation failure returned by [`validate_registry`] and
/// [`validate_endpoint_url`].
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum HealthRegistryError {
    #[error("provider_id must not be empty")]
    EmptyProviderId,
    #[error("duplicate provider_id '{provider_id}'")]
    DuplicateProviderId { provider_id: String },
    #[error("display_name must not be empty for provider '{provider_id}'")]
    EmptyDisplayName { provider_id: String },
    #[error("invalid probe URL for provider '{provider_id}': {reason}")]
    InvalidUrl { provider_id: String, reason: String },
    #[error("insecure scheme '{scheme}' for provider '{provider_id}'; only https is allowed")]
    InsecureScheme { provider_id: String, scheme: String },
    #[error("embedded URL credentials are forbidden for provider '{provider_id}'")]
    EmbeddedCredentials { provider_id: String },
    #[error("blocked non-public host '{host}' for provider '{provider_id}'")]
    BlockedHost { provider_id: String, host: String },
    #[error("expected_status_codes must not be empty for provider '{provider_id}'")]
    EmptyExpectedStatusCodes { provider_id: String },
    #[error("invalid HTTP status code {status} for provider '{provider_id}'")]
    InvalidStatusCode { provider_id: String, status: u16 },
    #[error(
        "timeout_ms {timeout_ms} out of bounds [{min_ms}, {max_ms}] for provider '{provider_id}'"
    )]
    TimeoutOutOfBounds {
        provider_id: String,
        timeout_ms: u64,
        min_ms: u64,
        max_ms: u64,
    },
}

/// Validates a single production probe URL:
/// - MUST use `https://`
/// - MUST NOT embed userinfo (`user@` or `user:pass@`)
/// - MUST NOT contain a URL fragment
/// - MUST NOT target `localhost`, `*.localhost`, `*.local`, or any non-public
///   IP literal (loopback, RFC1918, link-local, CGNAT, RFC2544 benchmark,
///   multicast, unspecified, documentation, reserved, or IPv4-mapped non-public
///   IPv6).
pub fn validate_endpoint_url(provider_id: &str, raw_url: &str) -> Result<Url, HealthRegistryError> {
    validate_endpoint_url_inner(provider_id, raw_url, false)
}

#[cfg(test)]
pub(crate) fn validate_endpoint_url_allow_loopback(
    provider_id: &str,
    raw_url: &str,
) -> Result<Url, HealthRegistryError> {
    validate_endpoint_url_inner(provider_id, raw_url, true)
}

pub(crate) fn validate_endpoint_url_inner(
    provider_id: &str,
    raw_url: &str,
    allow_loopback: bool,
) -> Result<Url, HealthRegistryError> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err(HealthRegistryError::InvalidUrl {
            provider_id: provider_id.to_owned(),
            reason: "URL is empty".to_owned(),
        });
    }
    let parsed = Url::parse(trimmed).map_err(|err| HealthRegistryError::InvalidUrl {
        provider_id: provider_id.to_owned(),
        reason: err.to_string(),
    })?;

    // Reject embedded credentials before any host inspection so malformed or
    // credential-bearing URLs always report the exact security violation.
    if !parsed.username().is_empty() || parsed.password().is_some() || has_at_in_authority(trimmed)
    {
        return Err(HealthRegistryError::EmbeddedCredentials {
            provider_id: provider_id.to_owned(),
        });
    }

    let scheme = parsed.scheme();
    let is_loopback_target = is_loopback_url_host(parsed.host());
    if allow_loopback && is_loopback_target {
        if !matches!(scheme, "http" | "https") {
            return Err(HealthRegistryError::InsecureScheme {
                provider_id: provider_id.to_owned(),
                scheme: scheme.to_owned(),
            });
        }
    } else if scheme != "https" {
        return Err(HealthRegistryError::InsecureScheme {
            provider_id: provider_id.to_owned(),
            scheme: scheme.to_owned(),
        });
    }

    if parsed.fragment().is_some() {
        return Err(HealthRegistryError::InvalidUrl {
            provider_id: provider_id.to_owned(),
            reason: "URL fragments are not permitted in probe endpoints".to_owned(),
        });
    }

    match parsed.host() {
        None => {
            return Err(HealthRegistryError::InvalidUrl {
                provider_id: provider_id.to_owned(),
                reason: "URL is missing a host".to_owned(),
            });
        }
        Some(Host::Ipv4(ip)) => {
            let addr = IpAddr::V4(ip);
            if !(is_public_ip(addr) || (allow_loopback && ip.is_loopback())) {
                return Err(HealthRegistryError::BlockedHost {
                    provider_id: provider_id.to_owned(),
                    host: ip.to_string(),
                });
            }
        }
        Some(Host::Ipv6(ip)) => {
            let addr = IpAddr::V6(ip);
            let ipv6_loopback =
                ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback());
            if !(is_public_ip(addr) || (allow_loopback && ipv6_loopback)) {
                return Err(HealthRegistryError::BlockedHost {
                    provider_id: provider_id.to_owned(),
                    host: ip.to_string(),
                });
            }
        }
        Some(Host::Domain(domain)) => {
            let normalized = domain.trim_end_matches('.').to_ascii_lowercase();
            let is_localhost = normalized == "localhost" || normalized.ends_with(".localhost");
            let is_single_label =
                normalized.is_empty() || (!is_localhost && !normalized.contains('.'));
            let is_local_tld = normalized == "home.arpa"
                || normalized.ends_with(".home.arpa")
                || normalized.ends_with(".local")
                || normalized.ends_with(".internal");
            if is_localhost {
                if !allow_loopback {
                    return Err(HealthRegistryError::BlockedHost {
                        provider_id: provider_id.to_owned(),
                        host: domain.to_owned(),
                    });
                }
            } else if is_single_label || is_local_tld {
                return Err(HealthRegistryError::BlockedHost {
                    provider_id: provider_id.to_owned(),
                    host: domain.to_owned(),
                });
            }
        }
    }

    Ok(parsed)
}

fn has_at_in_authority(raw_url: &str) -> bool {
    let Some((_, rest)) = raw_url.split_once("://") else {
        return false;
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    rest[..authority_end].contains('@')
}

fn is_loopback_url_host(host: Option<Host<&str>>) -> bool {
    match host {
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

/// Validates a single endpoint specification against all offline registry
/// invariants.
pub(crate) fn validate_single_spec(
    spec: &ProviderEndpointSpec,
    allow_loopback: bool,
) -> Vec<HealthRegistryError> {
    let mut errors = Vec::new();
    let trimmed_id = spec.provider_id.trim();
    if trimmed_id.is_empty() {
        errors.push(HealthRegistryError::EmptyProviderId);
    }
    let id_label = if trimmed_id.is_empty() {
        "<empty>"
    } else {
        trimmed_id
    };

    if spec.display_name.trim().is_empty() {
        errors.push(HealthRegistryError::EmptyDisplayName {
            provider_id: id_label.to_owned(),
        });
    }

    if let Err(err) = validate_endpoint_url_inner(id_label, &spec.probe_url, allow_loopback) {
        errors.push(err);
    }

    if spec.expected_status_codes.is_empty() {
        errors.push(HealthRegistryError::EmptyExpectedStatusCodes {
            provider_id: id_label.to_owned(),
        });
    } else {
        for &status in &spec.expected_status_codes {
            if !(100..=599).contains(&status) {
                errors.push(HealthRegistryError::InvalidStatusCode {
                    provider_id: id_label.to_owned(),
                    status,
                });
            }
        }
    }

    if !(MIN_PROBE_TIMEOUT_MS..=MAX_PROBE_TIMEOUT_MS).contains(&spec.timeout_ms) {
        errors.push(HealthRegistryError::TimeoutOutOfBounds {
            provider_id: id_label.to_owned(),
            timeout_ms: spec.timeout_ms,
            min_ms: MIN_PROBE_TIMEOUT_MS,
            max_ms: MAX_PROBE_TIMEOUT_MS,
        });
    }

    errors
}

/// Deterministically validates an entire provider health registry offline.
/// Collects and returns every violation rather than failing on the first one.
pub fn validate_registry(specs: &[ProviderEndpointSpec]) -> Result<(), Vec<HealthRegistryError>> {
    let mut errors = Vec::new();
    let mut seen_ids = BTreeSet::new();

    for spec in specs {
        let trimmed_id = spec.provider_id.trim();
        if !trimmed_id.is_empty() && !seen_ids.insert(trimmed_id.to_owned()) {
            errors.push(HealthRegistryError::DuplicateProviderId {
                provider_id: trimmed_id.to_owned(),
            });
        }
        errors.extend(validate_single_spec(spec, false));
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Normalizes common provider aliases to canonical registry IDs so diagnostics
/// and lookups behave uniformly across crate boundaries.
pub fn canonical_health_provider_id(provider_id: &str) -> &str {
    match provider_id.trim().to_ascii_lowercase().as_str() {
        "asf" | "asf_search" | "asf_search_api" => "asf_search_api",
        "earthdata" | "asf_earthdata" | "nasa_cmr" | "cmr" => "nasa_cmr_granules",
        "hyp3" | "asf_hyp3" | "asf_hyp3_api" => "asf_hyp3_api",
        "asf_orbits" | "asf_s1_orbits" | "s1_orbits" => "asf_s1_orbits",
        "cdse" | "cdse_odata" | "cdse_odata_products" | "copernicus.dataspace.odata" => {
            "cdse_odata_products"
        }
        "cdse_stac" | "cdse_stac_root" => "cdse_stac_root",
        "usgs" | "usgs_m2m" | "usgs_m2m_stable" | "earthexplorer" => "usgs_m2m_stable",
        "mpc"
        | "planetary_computer"
        | "planetary_computer_stac"
        | "microsoft.planetary-computer" => "planetary_computer_stac",
        "earth_search" | "earth_search_stac" | "element84.earth-search" => "earth_search_stac",
        "dlr" | "dlr_eoc" | "dlr_eoc_stac" => "dlr_eoc_stac",
        "bhoonidhi" | "isro_bhoonidhi" | "isro_bhoonidhi_stac" | "bhoonidhi_stac" => {
            "bhoonidhi_stac"
        }
        "gee" | "google_earth_engine" | "gee_api" => "gee_api",
        "comet_licsar" | "licsar" => "comet_licsar",
        "opentopo" | "opentopography" | "opentopography_dem" => "opentopography_dem",
        "gacos" | "gacos_root" => "gacos_root",
        "gdacs" | "gdacs_events" | "gdacs_geojson_api" => "gdacs_events",
        "openalex" | "openalex_works" => "openalex_works",
        "crossref" | "crossref_works" => "crossref_works",
        "datacite" | "datacite_dois" => "datacite_dois",
        "zenodo" | "zenodo_records" => "zenodo_records",
        "figshare" | "figshare_articles" => "figshare_articles",
        "ckan" | "data_gov" | "ckan_data_gov" => "ckan_data_gov",
        "owid" | "ourworldindata" | "owid_search" => "owid_search",
        "bts_ntad" | "ntad" | "bts_ntad_bridges" => "bts_ntad_bridges",
        "stac_index" => "stac_index",
        "geoboundaries" | "geoboundaries_api" => "geoboundaries_api",
        "nominatim" | "osm_nominatim" => "osm_nominatim",
        "datav" | "aliyun_datav" | "aliyun_datav_boundary" => "aliyun_datav_boundary",
        "wayback" | "esri_wayback" | "esri_wayback_tiles" => "esri_wayback_tiles",
        _ => provider_id.trim(),
    }
}

/// Looks up an endpoint specification from the default registry by canonical ID
/// or known alias.
pub fn find_endpoint_spec(provider_id: &str) -> Option<ProviderEndpointSpec> {
    let canonical = canonical_health_provider_id(provider_id);
    default_provider_health_registry()
        .into_iter()
        .find(|spec| spec.provider_id == canonical)
}

#[allow(clippy::too_many_arguments)]
fn spec(
    provider_id: &str,
    display_name: &str,
    category: ProviderCategory,
    probe_url: &str,
    probe_method: ProbeMethod,
    expected_status_codes: &[u16],
    default_proxy_policy: DefaultProxyPolicy,
    auth_requirement: AuthRequirement,
    timeout_ms: u64,
    criticality: EndpointCriticality,
) -> ProviderEndpointSpec {
    ProviderEndpointSpec {
        provider_id: provider_id.to_owned(),
        display_name: display_name.to_owned(),
        category,
        probe_url: probe_url.to_owned(),
        probe_method,
        expected_status_codes: expected_status_codes.to_vec(),
        default_proxy_policy,
        auth_requirement,
        timeout_ms,
        criticality,
    }
}

/// Returns the deterministic declarative registry of EOStage's core and
/// optional remote provider health probe endpoints.
///
/// Every entry enforces `https://` only with no embedded credentials and uses
/// bounded timeouts (`5_000..=10_000` ms). Note that GACOS's legacy web form
/// submission endpoint uses `http://`; the health probe strictly targets its
/// `https://` origin root.
pub fn default_provider_health_registry() -> Vec<ProviderEndpointSpec> {
    vec![
        // --- Core SAR / Optical / Orbit ---
        spec(
            "asf_search_api",
            "ASF Search API",
            ProviderCategory::Sar,
            "https://api.daac.asf.alaska.edu/services/search/param?dataset=SENTINEL-1&maxResults=1&output=count",
            ProbeMethod::Get,
            &[200],
            DefaultProxyPolicy::Direct,
            AuthRequirement::None,
            8_000,
            EndpointCriticality::Core,
        ),
        spec(
            "nasa_cmr_granules",
            "NASA Earthdata CMR Granules API",
            ProviderCategory::Sar,
            "https://cmr.earthdata.nasa.gov/search/granules.json?provider=ASF&page_size=1",
            ProbeMethod::Get,
            &[200],
            DefaultProxyPolicy::Direct,
            AuthRequirement::EarthdataToken,
            8_000,
            EndpointCriticality::Core,
        ),
        spec(
            "asf_hyp3_api",
            "ASF HyP3 Cloud Processing API",
            ProviderCategory::Sar,
            "https://hyp3-api.asf.alaska.edu/openapi.json",
            ProbeMethod::Get,
            &[200, 401, 403],
            DefaultProxyPolicy::Direct,
            AuthRequirement::EarthdataToken,
            8_000,
            EndpointCriticality::Optional,
        ),
        spec(
            "asf_s1_orbits",
            "ASF Sentinel-1 Orbits",
            ProviderCategory::Orbit,
            "https://s1-orbits.asf.alaska.edu/scene/",
            ProbeMethod::Head,
            &[200, 403, 404],
            DefaultProxyPolicy::Direct,
            AuthRequirement::None,
            8_000,
            EndpointCriticality::Core,
        ),
        spec(
            "cdse_odata_products",
            "CDSE Copernicus OData Products",
            ProviderCategory::Sar,
            "https://catalogue.dataspace.copernicus.eu/odata/v1/Products?$top=1",
            ProbeMethod::Get,
            &[200],
            DefaultProxyPolicy::Direct,
            AuthRequirement::OAuthClientCredentials,
            8_000,
            EndpointCriticality::Core,
        ),
        spec(
            "cdse_stac_root",
            "CDSE Copernicus STAC Root",
            ProviderCategory::Optical,
            "https://stac.dataspace.copernicus.eu/v1/",
            ProbeMethod::Get,
            &[200],
            DefaultProxyPolicy::Direct,
            AuthRequirement::None,
            8_000,
            EndpointCriticality::Optional,
        ),
        spec(
            "usgs_m2m_stable",
            "USGS M2M / EarthExplorer Stable API",
            ProviderCategory::Optical,
            "https://m2m.cr.usgs.gov/api/api/json/stable/",
            ProbeMethod::Get,
            &[200, 401, 403, 404, 405],
            DefaultProxyPolicy::Direct,
            AuthRequirement::ExternalAccount,
            8_000,
            EndpointCriticality::Core,
        ),
        spec(
            "planetary_computer_stac",
            "Microsoft Planetary Computer STAC",
            ProviderCategory::Optical,
            "https://planetarycomputer.microsoft.com/api/stac/v1/",
            ProbeMethod::Get,
            &[200],
            DefaultProxyPolicy::Direct,
            AuthRequirement::None,
            8_000,
            EndpointCriticality::Core,
        ),
        spec(
            "earth_search_stac",
            "Element84 Earth Search STAC",
            ProviderCategory::Optical,
            "https://earth-search.aws.element84.com/v1/",
            ProbeMethod::Get,
            &[200],
            DefaultProxyPolicy::Direct,
            AuthRequirement::None,
            8_000,
            EndpointCriticality::Core,
        ),
        spec(
            "dlr_eoc_stac",
            "DLR EOC STAC Root",
            ProviderCategory::Sar,
            "https://geoservice.dlr.de/eoc/ogc/stac/v1/",
            ProbeMethod::Get,
            &[200],
            DefaultProxyPolicy::Direct,
            AuthRequirement::None,
            8_000,
            EndpointCriticality::Optional,
        ),
        // --- Proxy-recommended regional/cloud providers ---
        spec(
            "bhoonidhi_stac",
            "ISRO Bhoonidhi STAC API",
            ProviderCategory::Sar,
            "https://bhoonidhi-api.nrsc.gov.in/",
            ProbeMethod::Get,
            &[200, 301, 302, 401, 403, 404],
            DefaultProxyPolicy::ProxyRecommended,
            AuthRequirement::ExternalAccount,
            10_000,
            EndpointCriticality::Optional,
        ),
        spec(
            "gee_api",
            "Google Earth Engine Discovery API",
            ProviderCategory::Optical,
            "https://earthengine.googleapis.com/$discovery/rest?version=v1",
            ProbeMethod::Get,
            &[200, 401, 403],
            DefaultProxyPolicy::ProxyRecommended,
            AuthRequirement::ExternalAccount,
            10_000,
            EndpointCriticality::Optional,
        ),
        spec(
            "comet_licsar",
            "COMET-LiCSAR Products Portal",
            ProviderCategory::Sar,
            "https://gws-access.jasmin.ac.uk/public/nceo_geohazards/LiCSAR_products.public/",
            ProbeMethod::Head,
            &[200, 301, 302, 403, 404],
            DefaultProxyPolicy::ProxyRecommended,
            AuthRequirement::None,
            10_000,
            EndpointCriticality::Optional,
        ),
        // --- DEM & Atmospheric ---
        spec(
            "opentopography_dem",
            "OpenTopography Global DEM API",
            ProviderCategory::Dem,
            "https://portal.opentopography.org/API/globaldem",
            ProbeMethod::Head,
            &[200, 400, 401, 403, 405],
            DefaultProxyPolicy::Direct,
            AuthRequirement::OptionalApiKey,
            8_000,
            EndpointCriticality::Optional,
        ),
        spec(
            "gacos_root",
            "GACOS Atmospheric Correction Service",
            ProviderCategory::Atmospheric,
            "https://www.gacos.net/",
            ProbeMethod::Head,
            &[200, 301, 302, 403],
            DefaultProxyPolicy::Direct,
            AuthRequirement::ExternalAccount,
            10_000,
            EndpointCriticality::Optional,
        ),
        // --- Open Science Endpoints ---
        spec(
            "gdacs_events",
            "GDACS Disaster Events GeoJSON API",
            ProviderCategory::OpenScience,
            "https://www.gdacs.org/gdacsapi/api/events/geteventlist/SEARCH",
            ProbeMethod::Get,
            &[200, 204],
            DefaultProxyPolicy::Direct,
            AuthRequirement::None,
            8_000,
            EndpointCriticality::Optional,
        ),
        spec(
            "openalex_works",
            "OpenAlex Works API",
            ProviderCategory::OpenScience,
            "https://api.openalex.org/works?per-page=1",
            ProbeMethod::Get,
            &[200],
            DefaultProxyPolicy::Direct,
            AuthRequirement::OptionalApiKey,
            8_000,
            EndpointCriticality::Optional,
        ),
        spec(
            "crossref_works",
            "Crossref Works API",
            ProviderCategory::OpenScience,
            "https://api.crossref.org/works?rows=1",
            ProbeMethod::Get,
            &[200],
            DefaultProxyPolicy::Direct,
            AuthRequirement::None,
            8_000,
            EndpointCriticality::Optional,
        ),
        spec(
            "datacite_dois",
            "DataCite DOIs API",
            ProviderCategory::OpenScience,
            "https://api.datacite.org/dois?page[size]=1",
            ProbeMethod::Get,
            &[200],
            DefaultProxyPolicy::Direct,
            AuthRequirement::None,
            8_000,
            EndpointCriticality::Optional,
        ),
        spec(
            "zenodo_records",
            "Zenodo Records API",
            ProviderCategory::OpenScience,
            "https://zenodo.org/api/records?size=1",
            ProbeMethod::Get,
            &[200],
            DefaultProxyPolicy::Direct,
            AuthRequirement::OptionalApiKey,
            8_000,
            EndpointCriticality::Optional,
        ),
        spec(
            "figshare_articles",
            "Figshare Articles API",
            ProviderCategory::OpenScience,
            "https://api.figshare.com/v2/articles?page_size=1",
            ProbeMethod::Get,
            &[200],
            DefaultProxyPolicy::Direct,
            AuthRequirement::None,
            8_000,
            EndpointCriticality::Optional,
        ),
        spec(
            "ckan_data_gov",
            "Data.gov CKAN Action API",
            ProviderCategory::OpenScience,
            "https://catalog.data.gov/api/3/action/status_show",
            ProbeMethod::Get,
            &[200],
            DefaultProxyPolicy::Direct,
            AuthRequirement::None,
            8_000,
            EndpointCriticality::Optional,
        ),
        spec(
            "owid_search",
            "Our World in Data Search API",
            ProviderCategory::OpenScience,
            "https://ourworldindata.org/api/search",
            ProbeMethod::Get,
            &[200],
            DefaultProxyPolicy::Direct,
            AuthRequirement::None,
            8_000,
            EndpointCriticality::Optional,
        ),
        spec(
            "bts_ntad_bridges",
            "U.S. DOT BTS NTAD FeatureServer",
            ProviderCategory::OpenScience,
            "https://services.arcgis.com/xOi1kZaI0eWDREZv/ArcGIS/rest/services/NTAD_National_Bridge_Inventory/FeatureServer/0?f=json",
            ProbeMethod::Get,
            &[200],
            DefaultProxyPolicy::Direct,
            AuthRequirement::None,
            8_000,
            EndpointCriticality::Optional,
        ),
        spec(
            "stac_index",
            "STAC Index Catalog API",
            ProviderCategory::OpenScience,
            "https://stacindex.org/api/catalogs",
            ProbeMethod::Get,
            &[200],
            DefaultProxyPolicy::Direct,
            AuthRequirement::None,
            8_000,
            EndpointCriticality::Optional,
        ),
        // --- Boundary & Basemap ---
        spec(
            "geoboundaries_api",
            "geoBoundaries API",
            ProviderCategory::Boundary,
            "https://www.geoboundaries.org/api/current/",
            ProbeMethod::Get,
            &[200, 403, 404],
            DefaultProxyPolicy::Direct,
            AuthRequirement::None,
            8_000,
            EndpointCriticality::Optional,
        ),
        spec(
            "osm_nominatim",
            "OSM Nominatim Status",
            ProviderCategory::Boundary,
            "https://nominatim.osm.org/status",
            ProbeMethod::Get,
            &[200],
            DefaultProxyPolicy::Direct,
            AuthRequirement::None,
            8_000,
            EndpointCriticality::Optional,
        ),
        spec(
            "aliyun_datav_boundary",
            "Aliyun DataV Admin Boundary Root",
            ProviderCategory::Boundary,
            "https://geo.datav.aliyun.com/areas_v3/bound/100000.json",
            ProbeMethod::Get,
            &[200, 403],
            DefaultProxyPolicy::Direct,
            AuthRequirement::None,
            8_000,
            EndpointCriticality::Optional,
        ),
        spec(
            "esri_wayback_tiles",
            "Esri World Imagery Wayback Tiles",
            ProviderCategory::Basemap,
            "https://wayback-a.maptiles.arcgis.com/",
            ProbeMethod::Head,
            &[200, 400, 403, 404],
            DefaultProxyPolicy::Direct,
            AuthRequirement::None,
            8_000,
            EndpointCriticality::Optional,
        ),
    ]
}
