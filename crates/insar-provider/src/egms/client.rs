//! Host-pinned client for the official EGMS Archive API (`/insar-api/archive`).

use std::collections::HashSet;

use reqwest::header::{HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, LOCATION};
use serde::Serialize;
use serde_json::{Map, Value};
use url::Url;
use zeroize::Zeroizing;

use crate::declarative_catalog::security::{
    self, allow_unresolved_local_dns_for_proxy, build_pinned_hop_client, is_loopback_host,
    read_bounded_bytes, MAX_REDIRECT_HOPS,
};
use crate::diagnostics::{should_preserve_authorization_on_redirect, SecretScrubber};

use super::auth::{scrub_egms_error, ClmsTokenManager};
use super::models::{
    ClmsServiceKey, EgmsArchiveMetadata, EgmsDirection, EgmsLevel, EgmsOrthoComponent, EgmsRelease,
    EgmsSearchRequest, EgmsSearchResponse, EgmsSwath, EgmsTileHit,
};
use super::spatial::{filter_hit_by_aoi, parse_bbox_array, plan_egms_query_bboxes};
use super::{
    EgmsClientConfig, EgmsError, EGMS_API_HOST, EGMS_ATTRIBUTION, OFFICIAL_EGMS_PROVENANCE,
};

/// Canonical HTTPS origin and base path for the official EGMS Archive API.
pub const EGMS_ARCHIVE_API_BASE_URL: &str = "https://egms.land.copernicus.eu/insar-api/archive";

const ACCEPT_JSON: &str = "application/json";
const ACCEPT_DOWNLOAD: &str = "application/zip, application/octet-stream, */*";
const MAX_TOKEN_LEN: usize = 128;

/// Validates a path or query token (`query_id`, `tile_id`, `burst_cycle`, filename)
/// against traversal sequences, separators, URL delimiters, and control characters.
pub fn validate_safe_token(raw: &str, field: &str) -> Result<String, EgmsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(EgmsError::InvalidQuery(format!(
            "{field} token must not be empty"
        )));
    }
    if trimmed.len() > MAX_TOKEN_LEN {
        return Err(EgmsError::InvalidQuery(format!(
            "{field} token exceeds maximum length of {MAX_TOKEN_LEN}"
        )));
    }
    if trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('&')
        || trimmed.contains('%')
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(EgmsError::InvalidQuery(format!(
            "{field} token contains disallowed path or control characters"
        )));
    }
    Ok(trimmed.to_owned())
}

/// Builds a validated download URL in the live EGMS wire format:
/// `<base_url>/download/<safe_filename>?id=<safe_query_id>`.
pub fn resolve_archive_download_url(
    base_url: &Url,
    query_id: &str,
    filename: &str,
) -> Result<Url, EgmsError> {
    let safe_query_id = validate_safe_token(query_id, "query_id")?;
    let safe_filename = validate_safe_token(filename, "filename")?;
    let mut url = base_url.clone();
    url.set_query(None);
    url.set_fragment(None);
    {
        let mut segments = url.path_segments_mut().map_err(|_| {
            EgmsError::InvalidQuery("archive base URL cannot hold path segments".into())
        })?;
        segments.pop_if_empty();
        segments.push("download");
        segments.push(&safe_filename);
    }
    url.query_pairs_mut().append_pair("id", &safe_query_id);
    Ok(url)
}

fn slice_is_empty<T>(slice: &&[T]) -> bool {
    slice.is_empty()
}

/// Remote `POST /insar-api/archive/search` request payload aligned with the
/// live Copernicus EGMS Archive API wire protocol.
///
/// `ortho_components` and `limit` are intentionally excluded here and applied
/// strictly as local post-filters after AOI overlap ranking.
#[derive(Serialize)]
struct RemoteSearchPayload<'a> {
    bbox: [[f64; 2]; 2],
    levels: &'a [EgmsLevel],
    releases: &'a [EgmsRelease],
    #[serde(skip_serializing_if = "slice_is_empty")]
    directions: &'a [EgmsDirection],
    #[serde(skip_serializing_if = "slice_is_empty")]
    swaths: &'a [EgmsSwath],
    #[serde(skip_serializing_if = "slice_is_empty")]
    relative_orbits: &'a [u16],
    #[serde(skip_serializing_if = "slice_is_empty")]
    burst_cycles: &'a [String],
}

#[derive(Clone, Copy)]
enum RequestBody<'a> {
    None,
    Json(&'a Value),
}

#[derive(Clone, Copy)]
enum Method {
    Get,
    Post,
}

/// Official EGMS Archive API client with SSRF hardening, DNS pinning, and
/// redirect credential stripping.
pub struct EgmsClient {
    config: EgmsClientConfig,
    base_url: Url,
    token_manager: ClmsTokenManager,
}

impl EgmsClient {
    pub fn new(config: EgmsClientConfig) -> Result<Self, EgmsError> {
        let base_url = validate_archive_base_url(&config)?;
        validate_configured_allowed_hosts(&config)?;
        let token_manager = ClmsTokenManager::new(config.security_config());
        Ok(Self {
            config,
            base_url,
            token_manager,
        })
    }

    pub fn config(&self) -> &EgmsClientConfig {
        &self.config
    }

    pub fn base_url(&self) -> &Url {
        &self.base_url
    }

    pub fn token_manager(&self) -> &ClmsTokenManager {
        &self.token_manager
    }

    /// Queries the per-dimension authenticated metadata sub-endpoints under
    /// `/insar-api/archive` (`/levels`, `/releases`, `/swaths`, `/directions`,
    /// `/burst_cycles`, `/relative_orbits`), falling back to a combined root
    /// JSON response if `/levels` returns HTTP 404.
    pub fn discover_metadata(
        &self,
        key: &ClmsServiceKey,
    ) -> Result<EgmsArchiveMetadata, EgmsError> {
        let levels_url = append_path_segment(&self.base_url, "levels")?;
        let levels_val = match self.get_json_value(key, &levels_url) {
            Ok(val) => val,
            Err(EgmsError::HttpStatus { status: 404, .. }) => {
                let raw = self.get_json_value(key, &self.base_url)?;
                return Ok(parse_archive_metadata(raw));
            }
            Err(err) => return Err(err),
        };

        let releases_val =
            self.get_json_value(key, &append_path_segment(&self.base_url, "releases")?)?;
        let swaths_val =
            self.get_json_value(key, &append_path_segment(&self.base_url, "swaths")?)?;
        let directions_val =
            self.get_json_value(key, &append_path_segment(&self.base_url, "directions")?)?;
        let burst_cycles_val =
            self.get_json_value(key, &append_path_segment(&self.base_url, "burst_cycles")?)?;
        let relative_orbits_val = self.get_json_value(
            key,
            &append_path_segment(&self.base_url, "relative_orbits")?,
        )?;

        let mut combined = Map::new();
        combined.insert("levels".to_owned(), levels_val.clone());
        combined.insert("releases".to_owned(), releases_val.clone());
        combined.insert("swaths".to_owned(), swaths_val.clone());
        combined.insert("directions".to_owned(), directions_val.clone());
        combined.insert("burst_cycles".to_owned(), burst_cycles_val.clone());
        combined.insert("relative_orbits".to_owned(), relative_orbits_val.clone());

        Ok(EgmsArchiveMetadata {
            levels: extract_dimension_strings(&levels_val, "levels"),
            releases: extract_dimension_strings(&releases_val, "releases"),
            swaths: extract_dimension_strings(&swaths_val, "swaths"),
            burst_cycles: extract_dimension_strings(&burst_cycles_val, "burst_cycles"),
            relative_orbits: extract_dimension_orbits(&relative_orbits_val, "relative_orbits"),
            directions: extract_dimension_strings(&directions_val, "directions"),
            raw: Value::Object(combined),
        })
    }

    /// Searches EGMS bursts/tiles using bbox-first subdivision (<= 2.5 deg tiles
    /// for the 3-degree spatial cap) and exact local AOI polygon intersection.
    pub fn search(
        &self,
        key: &ClmsServiceKey,
        request: &EgmsSearchRequest,
    ) -> Result<EgmsSearchResponse, EgmsError> {
        request.validate()?;
        let planned_bboxes = plan_egms_query_bboxes(&request.aoi, self.config.max_query_tiles)?;
        let search_url = append_path_segment(&self.base_url, "search")?;

        let mut scrubber = SecretScrubber::new();
        scrubber.add_secret(key.private_key_pem());

        let mut query_ids = Vec::new();
        let mut seen_query_ids = HashSet::new();
        let mut seen_tile_keys: HashSet<(String, EgmsLevel, EgmsRelease)> = HashSet::new();
        let mut tiles = Vec::new();
        let mut filtered_out_count = 0usize;

        for &bbox in &planned_bboxes {
            let [west, south, east, north] = bbox;
            let payload = RemoteSearchPayload {
                bbox: [[west, south], [east, north]],
                levels: &request.levels,
                releases: &request.releases,
                directions: &request.directions,
                swaths: &request.swaths,
                relative_orbits: &request.relative_orbits,
                burst_cycles: &request.burst_cycles,
            };
            let body = serde_json::to_value(&payload).map_err(|err| {
                EgmsError::InvalidQuery(format!("failed to serialize EGMS search payload: {err}"))
            })?;

            let bytes = self.execute_authenticated(
                key,
                Method::Post,
                &search_url,
                RequestBody::Json(&body),
                ACCEPT_JSON,
                self.config.max_response_bytes,
            )?;
            let doc: Value = serde_json::from_slice(&bytes).map_err(|err| {
                EgmsError::DecodeError(format!("invalid EGMS search response JSON: {err}"))
            })?;

            if doc.get("status") == Some(&Value::Bool(false)) {
                self.token_manager.register_cached_secret(&mut scrubber);
                let raw_msg = doc
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("EGMS search request rejected");
                return Err(EgmsError::InvalidQuery(scrubber.scrub(raw_msg)));
            }

            let response_query_id = match doc
                .get("id")
                .or_else(|| doc.get("query_id"))
                .and_then(Value::as_str)
            {
                Some(qid) => {
                    let safe_qid = validate_safe_token(qid, "query_id")?;
                    if seen_query_ids.insert(safe_qid.clone()) {
                        query_ids.push(safe_qid.clone());
                    }
                    Some(safe_qid)
                }
                None => None,
            };

            let items = extract_result_items(&doc);
            for item in items {
                let Some(mut hit) = parse_tile_hit(
                    item,
                    request.levels[0],
                    request.releases[0],
                    response_query_id.as_deref(),
                    &self.base_url,
                    &self.config,
                ) else {
                    continue;
                };

                // Apply ortho_components strictly as a local post-filter.
                if !request.ortho_components.is_empty() {
                    let matches_component = hit
                        .ortho_component
                        .is_some_and(|c| request.ortho_components.contains(&c));
                    if !matches_component {
                        filtered_out_count = filtered_out_count.saturating_add(1);
                        continue;
                    }
                }

                if hit.bbox.is_some() || hit.geometry.is_some() {
                    let intersection =
                        filter_hit_by_aoi(&request.aoi, hit.bbox, hit.geometry.as_ref());
                    if request.strict_local_intersection && !intersection.intersects {
                        filtered_out_count = filtered_out_count.saturating_add(1);
                        continue;
                    }
                    hit.intersects_aoi = intersection.intersects;
                    hit.overlap_ratio = intersection.overlap_ratio;
                } else {
                    // Preserve bare filename/descriptor hits returned by the bounded remote bbox
                    // query instead of dropping them when no footprint geometry is supplied.
                    hit.intersects_aoi = true;
                    hit.overlap_ratio = 0.0;
                }

                let dedup_key = (hit.id.clone(), hit.level, hit.release);
                if seen_tile_keys.insert(dedup_key) {
                    tiles.push(hit);
                }
            }
        }

        tiles.sort_by(|a, b| {
            b.overlap_ratio
                .total_cmp(&a.overlap_ratio)
                .then_with(|| a.id.cmp(&b.id))
        });

        if let Some(limit) = request.limit {
            tiles.truncate(limit);
        }

        Ok(EgmsSearchResponse {
            query_ids,
            tiles,
            remote_bboxes_queried: planned_bboxes,
            filtered_out_count,
            provenance: OFFICIAL_EGMS_PROVENANCE.to_owned(),
            attribution: EGMS_ATTRIBUTION.to_owned(),
        })
    }

    /// Resolves and validates a batch download URL for a `query_id` and `filename`.
    pub fn resolve_download_url(&self, query_id: &str, filename: &str) -> Result<Url, EgmsError> {
        resolve_archive_download_url(&self.base_url, query_id, filename)
    }

    /// Downloads raw bounded bytes from a verified EGMS Archive API download URL
    /// pinned strictly to `self.base_url`'s origin and `<base_path>/download/` prefix.
    ///
    /// Validates the URL before requesting or minting a bearer token, sends a
    /// binary-friendly `Accept` header, bounds bytes by `config.max_download_bytes`,
    /// and strips `Authorization` on any cross-origin redirect.
    pub fn fetch_download_bytes(
        &self,
        key: &ClmsServiceKey,
        raw_url: &str,
    ) -> Result<Vec<u8>, EgmsError> {
        let parsed = self.validate_download_target(raw_url)?;
        self.execute_authenticated(
            key,
            Method::Get,
            &parsed,
            RequestBody::None,
            ACCEPT_DOWNLOAD,
            self.config.max_download_bytes,
        )
    }

    fn validate_download_target(&self, raw_url: &str) -> Result<Url, EgmsError> {
        let trimmed = raw_url.trim();
        let parsed = Url::parse(trimmed).map_err(|err| {
            EgmsError::SecurityViolation(format!("malformed download URL: {err}"))
        })?;
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(EgmsError::SecurityViolation(
                "download URL must not contain embedded credentials".into(),
            ));
        }
        if parsed.fragment().is_some() {
            return Err(EgmsError::SecurityViolation(
                "download URL must not contain fragments".into(),
            ));
        }
        if !should_preserve_authorization_on_redirect(self.base_url.as_str(), parsed.as_str()) {
            return Err(EgmsError::SecurityViolation(
                "download URL origin does not match configured EGMS Archive API origin".into(),
            ));
        }

        let base_path = self.base_url.path().trim_end_matches('/');
        let required_prefix = format!("{base_path}/download/");
        let path = parsed.path();
        if !path.starts_with(&required_prefix)
            || path.len() == required_prefix.len()
            || path.contains("..")
            || path.contains('\\')
            || path.contains('%')
        {
            return Err(EgmsError::SecurityViolation(format!(
                "download URL path must stay strictly under '{required_prefix}'"
            )));
        }

        Ok(parsed)
    }

    fn get_json_value(&self, key: &ClmsServiceKey, url: &Url) -> Result<Value, EgmsError> {
        let bytes = self.execute_authenticated(
            key,
            Method::Get,
            url,
            RequestBody::None,
            ACCEPT_JSON,
            self.config.max_response_bytes,
        )?;
        serde_json::from_slice(&bytes).map_err(|err| {
            EgmsError::DecodeError(format!("invalid EGMS archive metadata JSON: {err}"))
        })
    }

    fn execute_authenticated(
        &self,
        key: &ClmsServiceKey,
        method: Method,
        initial_url: &Url,
        body: RequestBody<'_>,
        accept: &str,
        max_bytes: usize,
    ) -> Result<Vec<u8>, EgmsError> {
        let sec = self.config.security_config();
        let allow_unresolved_for_proxy = allow_unresolved_local_dns_for_proxy(&sec);
        let allowed_hosts = effective_api_allowed_hosts(&self.config, initial_url);

        let mut scrubber = SecretScrubber::new();
        scrubber.add_secret(key.private_key_pem());

        // Validate target URL and DNS strictly BEFORE minting or fetching a bearer token.
        let initial_validated = security::validate_url_with_policy_and_addrs(
            initial_url.as_str(),
            sec.allow_loopback_http,
            &allowed_hosts,
            sec.resolve_dns,
            allow_unresolved_for_proxy,
        )
        .map_err(|err| scrub_egms_error(EgmsError::from_catalog_security(err), &scrubber))?;

        let bearer: Zeroizing<String> = self
            .token_manager
            .bearer_token(key)
            .map_err(|err| scrub_egms_error(err, &scrubber))?;
        scrubber.add_secret(bearer.as_str());

        let mut current_validated = initial_validated;
        let mut current_method = method;
        let mut send_body = matches!(body, RequestBody::Json(_));

        for hop in 0..=MAX_REDIRECT_HOPS {
            let client = build_pinned_hop_client(&sec, &current_validated).map_err(|err| {
                scrub_egms_error(EgmsError::from_catalog_security(err), &scrubber)
            })?;

            let mut req = match current_method {
                Method::Get => client.get(current_validated.url.clone()),
                Method::Post => client.post(current_validated.url.clone()),
            };
            req = req.header(ACCEPT, accept);

            let same_origin = hop == 0
                || should_preserve_authorization_on_redirect(
                    initial_url.as_str(),
                    current_validated.url.as_str(),
                );
            let allowed_for_bearer = is_bearer_target_allowed(&current_validated.url, &self.config);
            if same_origin && allowed_for_bearer {
                let auth_header = Zeroizing::new(format!("Bearer {}", bearer.as_str()));
                let mut auth_value = HeaderValue::from_str(auth_header.as_str()).map_err(|_| {
                    EgmsError::AuthSigning("bearer token contains invalid header bytes".into())
                })?;
                auth_value.set_sensitive(true);
                req = req.header(AUTHORIZATION, auth_value);
            }

            if let (Method::Post, true, RequestBody::Json(json_body)) =
                (current_method, send_body, body)
            {
                req = req.header(CONTENT_TYPE, "application/json").json(json_body);
            }

            let response = req.send().map_err(|err| {
                let msg = scrubber.scrub(&err.to_string());
                EgmsError::HttpStatus {
                    status: 0,
                    message: msg,
                }
            })?;

            let status = response.status();
            let status_code = status.as_u16();

            if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
                if hop >= MAX_REDIRECT_HOPS {
                    return Err(EgmsError::SecurityViolation(
                        "EGMS HTTP redirect limit exceeded".into(),
                    ));
                }
                let location_raw = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|val| val.to_str().ok())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        EgmsError::SecurityViolation(format!(
                            "EGMS HTTP {status_code} redirect missing valid Location header"
                        ))
                    })?;
                let next_url = current_validated.url.join(location_raw).map_err(|err| {
                    EgmsError::SecurityViolation(
                        scrubber.scrub(&format!("invalid EGMS redirect Location URL: {err}")),
                    )
                })?;
                let next_validated = security::redirect_target_allowed_with_policy_and_addrs(
                    Some(initial_url),
                    &next_url,
                    sec.allow_loopback_http,
                    &allowed_hosts,
                    sec.resolve_dns,
                    allow_unresolved_for_proxy,
                )
                .map_err(|err| {
                    scrub_egms_error(EgmsError::from_catalog_security(err), &scrubber)
                })?;

                if matches!(status_code, 301..=303) && matches!(current_method, Method::Post) {
                    current_method = Method::Get;
                    send_body = false;
                }
                current_validated = next_validated;
                continue;
            }

            if !status.is_success() {
                let reason = status.canonical_reason().unwrap_or("EGMS request failed");
                return Err(EgmsError::HttpStatus {
                    status: status_code,
                    message: scrubber.scrub(reason),
                });
            }

            return read_bounded_bytes(response, max_bytes)
                .map_err(|err| scrub_egms_error(EgmsError::from_catalog_security(err), &scrubber));
        }

        Err(EgmsError::SecurityViolation(
            "EGMS HTTP redirect limit exceeded".into(),
        ))
    }
}

fn validate_configured_allowed_hosts(config: &EgmsClientConfig) -> Result<(), EgmsError> {
    if config.allow_loopback_http {
        return Ok(());
    }
    for host in &config.allowed_hosts {
        let normalized = normalize_host_str(host);
        if normalized != EGMS_API_HOST {
            return Err(EgmsError::SecurityViolation(format!(
                "allowed_hosts entry '{normalized}' is not allowed; expected '{EGMS_API_HOST}'"
            )));
        }
    }
    Ok(())
}

fn validate_archive_base_url(config: &EgmsClientConfig) -> Result<Url, EgmsError> {
    let parsed = Url::parse(config.archive_base_url.trim())
        .map_err(|err| EgmsError::InvalidQuery(format!("invalid archive_base_url: {err}")))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(EgmsError::SecurityViolation(
            "archive_base_url must not contain embedded credentials".into(),
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(EgmsError::InvalidQuery(
            "archive_base_url must not contain query parameters or fragments".into(),
        ));
    }
    if config.allow_loopback_http && is_loopback_host(parsed.host()) {
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(EgmsError::SecurityViolation(format!(
                "disallowed archive_base_url scheme '{}'",
                parsed.scheme()
            )));
        }
        return Ok(parsed);
    }
    if parsed.scheme() != "https" {
        return Err(EgmsError::SecurityViolation(format!(
            "archive_base_url must use https, got '{}'",
            parsed.scheme()
        )));
    }
    let host = normalized_host(&parsed);
    if host != EGMS_API_HOST {
        return Err(EgmsError::SecurityViolation(format!(
            "archive_base_url host '{host}' is not allowed; expected '{EGMS_API_HOST}'"
        )));
    }
    Ok(parsed)
}

fn effective_api_allowed_hosts(config: &EgmsClientConfig, initial_url: &Url) -> Vec<String> {
    if config.allow_loopback_http && is_loopback_host(initial_url.host()) {
        let mut loopback_hosts: Vec<String> = config
            .allowed_hosts
            .iter()
            .filter_map(|raw| {
                let normalized = normalize_host_str(raw);
                let parsed = Url::parse(&format!("http://{normalized}/")).ok()?;
                is_loopback_host(parsed.host()).then_some(normalized)
            })
            .collect();
        let initial_host = normalized_host(initial_url);
        if !loopback_hosts
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&initial_host))
        {
            loopback_hosts.push(initial_host);
        }
        return loopback_hosts;
    }
    vec![EGMS_API_HOST.to_owned()]
}

fn is_bearer_target_allowed(url: &Url, config: &EgmsClientConfig) -> bool {
    if config.allow_loopback_http && is_loopback_host(url.host()) {
        return matches!(url.scheme(), "http" | "https");
    }
    url.scheme() == "https" && normalized_host(url) == EGMS_API_HOST
}

fn normalize_host_str(host: &str) -> String {
    host.trim()
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

fn normalized_host(url: &Url) -> String {
    url.host_str().map(normalize_host_str).unwrap_or_default()
}

fn append_path_segment(base: &Url, segment: &str) -> Result<Url, EgmsError> {
    let mut out = base.clone();
    {
        let mut segments = out.path_segments_mut().map_err(|_| {
            EgmsError::InvalidQuery("archive base URL cannot hold path segments".into())
        })?;
        segments.pop_if_empty();
        segments.push(segment);
    }
    Ok(out)
}

fn parse_archive_metadata(raw: Value) -> EgmsArchiveMetadata {
    let root = raw.get("metadata").unwrap_or(&raw);
    let levels = read_string_array(root, "levels");
    let releases = read_string_array(root, "releases");
    let swaths = read_string_array(root, "swaths");
    let burst_cycles = read_string_array(root, "burst_cycles");
    let directions = read_string_array(root, "directions");
    let relative_orbits = root
        .get("relative_orbits")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_u64().and_then(|n| u16::try_from(n).ok()))
                .collect()
        })
        .unwrap_or_default();

    EgmsArchiveMetadata {
        levels,
        releases,
        swaths,
        burst_cycles,
        relative_orbits,
        directions,
        raw,
    }
}

fn extract_dimension_strings(val: &Value, key: &str) -> Vec<String> {
    let arr_opt = val
        .as_array()
        .or_else(|| val.get(key).and_then(Value::as_array))
        .or_else(|| val.get("values").and_then(Value::as_array))
        .or_else(|| val.get("items").and_then(Value::as_array));
    arr_opt
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn extract_dimension_orbits(val: &Value, key: &str) -> Vec<u16> {
    let arr_opt = val
        .as_array()
        .or_else(|| val.get(key).and_then(Value::as_array))
        .or_else(|| val.get("values").and_then(Value::as_array))
        .or_else(|| val.get("items").and_then(Value::as_array));
    arr_opt
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    v.as_u64()
                        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
                        .and_then(|n| u16::try_from(n).ok())
                })
                .collect()
        })
        .unwrap_or_default()
}

fn read_string_array(root: &Value, key: &str) -> Vec<String> {
    root.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn extract_result_items(doc: &Value) -> &[Value] {
    for key in ["hits", "items", "features", "results", "tiles"] {
        if let Some(arr) = doc.get(key).and_then(Value::as_array) {
            return arr.as_slice();
        }
    }
    if let Some(arr) = doc.as_array() {
        return arr.as_slice();
    }
    &[]
}

#[derive(Default)]
struct FilenameMetadata {
    level: Option<EgmsLevel>,
    release: Option<EgmsRelease>,
    swath: Option<EgmsSwath>,
    ortho_component: Option<EgmsOrthoComponent>,
    relative_orbit: Option<u16>,
    burst_id: Option<String>,
    tile_code: Option<String>,
}

/// Parses EGMS product metadata encoded inside canonical L2a/L2b/L3 archive filenames.
///
/// Examples:
/// - `EGMS_L2b_088_0123_IW2_VV_2020_2025_1.zip`
/// - `EGMS_L3_E40N20_100km_U_2020_2025_1.zip`
fn parse_egms_filename_metadata(filename: &str) -> FilenameMetadata {
    let mut meta = FilenameMetadata::default();
    let stem = filename
        .trim()
        .strip_suffix(".zip")
        .or_else(|| filename.trim().strip_suffix(".ZIP"))
        .unwrap_or_else(|| filename.trim());
    let parts: Vec<&str> = stem.split('_').collect();
    if parts.len() < 7 || !parts[0].eq_ignore_ascii_case("EGMS") {
        return meta;
    }

    meta.level = parse_level(parts[1]);
    match meta.level {
        Some(EgmsLevel::L3) => {
            meta.tile_code = Some(parts[2].to_owned());
            if parts[3].eq_ignore_ascii_case("100km") {
                meta.ortho_component = parse_ortho_component(parts[4]);
                if parts.len() >= 7 {
                    let release_candidate = format!("{}-{}", parts[5], parts[6]);
                    meta.release = parse_release(&release_candidate);
                }
            }
        }
        Some(EgmsLevel::L2a | EgmsLevel::L2b) if parts.len() >= 8 => {
            meta.relative_orbit = parts[2].parse::<u16>().ok();
            meta.burst_id = Some(parts[3].to_owned());
            meta.swath = parse_swath(parts[4]);
            let release_candidate = format!("{}-{}", parts[6], parts[7]);
            meta.release = parse_release(&release_candidate);
        }
        _ => {}
    }
    meta
}

fn parse_tile_hit(
    item: &Value,
    default_level: EgmsLevel,
    default_release: EgmsRelease,
    query_id: Option<&str>,
    base_url: &Url,
    config: &EgmsClientConfig,
) -> Option<EgmsTileHit> {
    if let Some(raw_filename) = item.as_str() {
        let filename = raw_filename.trim();
        if filename.is_empty() {
            return None;
        }
        let parsed = parse_egms_filename_metadata(filename);
        let download_url = query_id
            .and_then(|qid| resolve_archive_download_url(base_url, qid, filename).ok())
            .map(|u| u.to_string());
        return Some(EgmsTileHit {
            id: filename.to_owned(),
            level: parsed.level.unwrap_or(default_level),
            release: parsed.release.unwrap_or(default_release),
            direction: None,
            swath: parsed.swath,
            ortho_component: parsed.ortho_component,
            relative_orbit: parsed.relative_orbit,
            burst_id: parsed.burst_id,
            tile_code: parsed.tile_code,
            filename: Some(filename.to_owned()),
            epsg: None,
            query_id: query_id.map(str::to_owned),
            download_url,
            bbox: None,
            geometry: None,
            size_bytes: None,
            intersects_aoi: false,
            overlap_ratio: 0.0,
            provenance: EGMS_ATTRIBUTION.to_owned(),
        });
    }

    let props = item.get("properties").unwrap_or(item);
    let filename = props
        .get("filename")
        .or_else(|| props.get("file"))
        .or_else(|| props.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let id = item
        .get("id")
        .or_else(|| props.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| filename.clone())
        .or_else(|| {
            props
                .get("tile_code")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })?;

    let fn_meta = filename
        .as_deref()
        .or_else(|| id.ends_with(".zip").then_some(id.as_str()))
        .map(parse_egms_filename_metadata)
        .unwrap_or_default();

    let level = props
        .get("level")
        .and_then(Value::as_str)
        .and_then(parse_level)
        .or(fn_meta.level)
        .unwrap_or(default_level);
    let release = props
        .get("release")
        .and_then(Value::as_str)
        .and_then(parse_release)
        .or(fn_meta.release)
        .unwrap_or(default_release);
    let direction = props
        .get("direction")
        .and_then(Value::as_str)
        .and_then(parse_direction);
    let swath = props
        .get("swath")
        .and_then(Value::as_str)
        .and_then(parse_swath)
        .or(fn_meta.swath);
    let ortho_component = props
        .get("ortho_component")
        .or_else(|| props.get("component"))
        .and_then(Value::as_str)
        .and_then(parse_ortho_component)
        .or(fn_meta.ortho_component);
    let relative_orbit = props
        .get("relative_orbit")
        .or_else(|| props.get("track"))
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok())
        .or(fn_meta.relative_orbit);
    let burst_id = props
        .get("burst_id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or(fn_meta.burst_id);
    let tile_code = props
        .get("tile_code")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or(fn_meta.tile_code);
    let epsg = props
        .get("epsg")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok());
    let size_bytes = props.get("size_bytes").and_then(Value::as_u64);

    let bbox = item
        .get("bbox")
        .or_else(|| props.get("bbox"))
        .and_then(parse_bbox_array);
    let geometry = item
        .get("geometry")
        .filter(|v| !v.is_null())
        .cloned()
        .or_else(|| props.get("geometry").filter(|v| !v.is_null()).cloned());

    let explicit_download_url = props
        .get("download_url")
        .or_else(|| props.get("url"))
        .and_then(Value::as_str)
        .and_then(|raw| sanitize_download_url(raw, base_url, config));
    let download_url = explicit_download_url.or_else(|| {
        let qid = query_id?;
        let fname = filename.as_deref().unwrap_or(id.as_str());
        resolve_archive_download_url(base_url, qid, fname)
            .ok()
            .map(|u| u.to_string())
    });

    Some(EgmsTileHit {
        id,
        level,
        release,
        direction,
        swath,
        ortho_component,
        relative_orbit,
        burst_id,
        tile_code,
        filename,
        epsg,
        query_id: query_id.map(str::to_owned),
        download_url,
        bbox,
        geometry,
        size_bytes,
        intersects_aoi: false,
        overlap_ratio: 0.0,
        provenance: EGMS_ATTRIBUTION.to_owned(),
    })
}

fn sanitize_download_url(raw: &str, base_url: &Url, config: &EgmsClientConfig) -> Option<String> {
    let parsed = Url::parse(raw.trim()).ok()?;
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.fragment().is_some() {
        return None;
    }
    let allowed_origin = if config.allow_loopback_http && is_loopback_host(parsed.host()) {
        should_preserve_authorization_on_redirect(base_url.as_str(), parsed.as_str())
    } else {
        parsed.scheme() == "https" && normalized_host(&parsed) == EGMS_API_HOST
    };
    if !allowed_origin {
        return None;
    }
    let base_path = base_url.path().trim_end_matches('/');
    let prefix = format!("{base_path}/download/");
    let path = parsed.path();
    if path.starts_with(&prefix) && !path.contains("..") && !path.contains('%') {
        Some(parsed.to_string())
    } else {
        None
    }
}

fn parse_level(raw: &str) -> Option<EgmsLevel> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "L2A" => Some(EgmsLevel::L2a),
        "L2B" => Some(EgmsLevel::L2b),
        "L3" => Some(EgmsLevel::L3),
        _ => None,
    }
}

fn parse_release(raw: &str) -> Option<EgmsRelease> {
    match raw.trim().replace('_', "-").as_str() {
        "2020-2025" => Some(EgmsRelease::R2020_2025),
        "2020-2024" => Some(EgmsRelease::R2020_2024),
        "2019-2023" => Some(EgmsRelease::R2019_2023),
        "2018-2022" => Some(EgmsRelease::R2018_2022),
        "2015-2021" => Some(EgmsRelease::R2015_2021),
        _ => None,
    }
}

fn parse_direction(raw: &str) -> Option<EgmsDirection> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ascending" | "asc" => Some(EgmsDirection::Ascending),
        "descending" | "desc" => Some(EgmsDirection::Descending),
        _ => None,
    }
}

fn parse_swath(raw: &str) -> Option<EgmsSwath> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "IW1" => Some(EgmsSwath::Iw1),
        "IW2" => Some(EgmsSwath::Iw2),
        "IW3" => Some(EgmsSwath::Iw3),
        _ => None,
    }
}

fn parse_ortho_component(raw: &str) -> Option<EgmsOrthoComponent> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "U" | "VERTICAL" => Some(EgmsOrthoComponent::Vertical),
        "E" | "EASTWEST" | "EAST-WEST" => Some(EgmsOrthoComponent::EastWest),
        _ => None,
    }
}
