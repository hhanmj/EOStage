use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use reqwest::header::{HeaderName, HeaderValue, ACCEPT, LOCATION};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use url::Url;

use crate::diagnostics::{should_preserve_authorization_on_redirect, SecretScrubber};

use super::builtin_plugins::builtin_catalog_manifests;
use super::manifest::{
    extract_json_value, validate_endpoint_relative_path, AuthSpec, CatalogProtocol,
    DeclarativeCatalogManifest, HttpMethod, PaginationStyle,
};
use super::security::{self, SecurityConfig};
use super::spatial::{self, AoiPolygon, Bbox};
use super::DeclarativeCatalogError;

const SPLIT_CURSOR_PREFIX: &str = "eostage-split-v1:";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "s", content = "c", rename_all = "snake_case")]
enum SplitHalfState {
    Initial,
    Next(String),
    Exhausted,
}

impl SplitHalfState {
    fn as_cursor(&self) -> Option<&str> {
        match self {
            Self::Next(tok) => Some(tok.as_str()),
            Self::Initial | Self::Exhausted => None,
        }
    }

    fn is_exhausted(&self) -> bool {
        matches!(self, Self::Exhausted)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SplitBboxCursor {
    east: SplitHalfState,
    west: SplitHalfState,
}

fn decode_split_cursor(raw: Option<&str>) -> Result<SplitBboxCursor, DeclarativeCatalogError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(SplitBboxCursor {
            east: SplitHalfState::Initial,
            west: SplitHalfState::Initial,
        });
    };
    let Some(json_part) = trimmed.strip_prefix(SPLIT_CURSOR_PREFIX) else {
        return Err(DeclarativeCatalogError::InvalidQuery(
            "antimeridian split query requires an eostage-split-v1 composite cursor".to_owned(),
        ));
    };
    serde_json::from_str(json_part).map_err(|err| {
        DeclarativeCatalogError::InvalidQuery(format!(
            "invalid antimeridian split pagination cursor: {err}"
        ))
    })
}

fn encode_split_cursor(cursor: &SplitBboxCursor) -> Result<String, DeclarativeCatalogError> {
    let encoded = serde_json::to_string(cursor).map_err(|err| {
        DeclarativeCatalogError::DecodeError(format!(
            "failed to encode antimeridian split pagination cursor: {err}"
        ))
    })?;
    Ok(format!("{SPLIT_CURSOR_PREFIX}{encoded}"))
}

enum ResolvedAuth {
    None,
    Header {
        name: HeaderName,
        value: HeaderValue,
    },
    QueryParam {
        param_name: String,
        secret: String,
    },
}

#[derive(Debug, Default, Clone)]
pub struct CatalogPluginRegistry {
    plugins: BTreeMap<String, DeclarativeCatalogManifest>,
}

impl CatalogPluginRegistry {
    pub fn new() -> Self {
        Self {
            plugins: BTreeMap::new(),
        }
    }

    pub fn with_builtins() -> Result<Self, DeclarativeCatalogError> {
        let mut registry = Self::new();
        for manifest in builtin_catalog_manifests()? {
            registry.register(manifest)?;
        }
        Ok(registry)
    }

    pub fn register(
        &mut self,
        manifest: DeclarativeCatalogManifest,
    ) -> Result<(), DeclarativeCatalogError> {
        self.register_with_options(manifest, false)
    }

    pub fn register_with_options(
        &mut self,
        manifest: DeclarativeCatalogManifest,
        allow_loopback_http: bool,
    ) -> Result<(), DeclarativeCatalogError> {
        manifest.validate_with_options(allow_loopback_http)?;
        if self.plugins.contains_key(&manifest.id) {
            return Err(DeclarativeCatalogError::DuplicatePluginId(manifest.id));
        }
        self.plugins.insert(manifest.id.clone(), manifest);
        Ok(())
    }

    pub fn load_dir(&mut self, dir: &Path) -> Result<usize, DeclarativeCatalogError> {
        self.load_dir_with_options(dir, false)
    }

    pub fn load_dir_with_options(
        &mut self,
        dir: &Path,
        allow_loopback_http: bool,
    ) -> Result<usize, DeclarativeCatalogError> {
        security::check_no_symlink_ancestors(dir)?;
        let dir_meta = fs::symlink_metadata(dir)?;
        if dir_meta.file_type().is_symlink() {
            return Err(DeclarativeCatalogError::SymlinkRejected(format!(
                "manifest directory '{}' is a symbolic link",
                dir.display()
            )));
        }
        if !dir_meta.is_dir() {
            return Err(DeclarativeCatalogError::InvalidManifest(format!(
                "manifest path '{}' is not a directory",
                dir.display()
            )));
        }

        let mut entries: Vec<PathBuf> = Vec::new();
        for entry_res in fs::read_dir(dir)? {
            let entry = entry_res?;
            entries.push(entry.path());
        }
        entries.sort();

        let mut loaded = 0usize;
        for entry_path in entries {
            let meta = fs::symlink_metadata(&entry_path)?;
            if meta.file_type().is_symlink() {
                return Err(DeclarativeCatalogError::SymlinkRejected(format!(
                    "manifest entry '{}' is a symbolic link",
                    entry_path.display()
                )));
            }
            if !meta.is_file() {
                continue;
            }
            let is_json = entry_path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
            if !is_json {
                continue;
            }
            let raw = security::read_bounded_manifest_file(&entry_path)?;
            let manifest: DeclarativeCatalogManifest =
                serde_json::from_str(&raw).map_err(|err| {
                    DeclarativeCatalogError::DecodeError(format!(
                        "failed to parse manifest '{}': {err}",
                        entry_path.display()
                    ))
                })?;
            self.register_with_options(manifest, allow_loopback_http)?;
            loaded += 1;
        }

        Ok(loaded)
    }

    pub fn get(&self, id: &str) -> Option<&DeclarativeCatalogManifest> {
        self.plugins.get(id)
    }

    pub fn list(&self) -> Vec<&DeclarativeCatalogManifest> {
        self.plugins.values().collect()
    }

    pub fn len(&self) -> usize {
        self.plugins.len()
    }

    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeclarativeCatalogQuery {
    pub plugin_id: String,
    pub aoi: AoiPolygon,
    #[serde(default)]
    pub start_datetime: Option<String>,
    #[serde(default)]
    pub end_datetime: Option<String>,
    #[serde(default)]
    pub collections: Vec<String>,
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default = "default_strict_local_intersection")]
    pub strict_local_intersection: bool,
}

fn default_strict_local_intersection() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclarativeCatalogAsset {
    pub key: String,
    pub href: String,
    #[serde(default)]
    pub media_type: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub roles: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeclarativeCatalogItem {
    pub id: String,
    pub plugin_id: String,
    pub collection: Option<String>,
    pub datetime: Option<String>,
    pub bbox: Option<Bbox>,
    pub geometry: Option<Value>,
    pub assets: BTreeMap<String, DeclarativeCatalogAsset>,
    pub primary_download_href: Option<String>,
    pub cloud_cover: Option<f64>,
    pub vertical_datum: Option<String>,
    pub license: String,
    pub intersects_aoi: bool,
    pub overlap_ratio: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeclarativeCatalogSearchResult {
    pub plugin_id: String,
    pub items: Vec<DeclarativeCatalogItem>,
    pub next_cursor: Option<String>,
    pub remote_bboxes_queried: Vec<Bbox>,
    pub filtered_out_count: usize,
}

#[derive(Debug, Clone)]
pub struct DeclarativeCatalogEngine {
    registry: CatalogPluginRegistry,
    security: SecurityConfig,
}

impl DeclarativeCatalogEngine {
    pub fn new(registry: CatalogPluginRegistry, security: SecurityConfig) -> Self {
        Self { registry, security }
    }

    pub fn with_builtins() -> Result<Self, DeclarativeCatalogError> {
        Ok(Self::new(
            CatalogPluginRegistry::with_builtins()?,
            SecurityConfig::default(),
        ))
    }

    pub fn registry(&self) -> &CatalogPluginRegistry {
        &self.registry
    }

    pub fn registry_mut(&mut self) -> &mut CatalogPluginRegistry {
        &mut self.registry
    }

    pub fn search(
        &self,
        query: &DeclarativeCatalogQuery,
    ) -> Result<DeclarativeCatalogSearchResult, DeclarativeCatalogError> {
        let manifest = self.registry.get(&query.plugin_id).ok_or_else(|| {
            DeclarativeCatalogError::InvalidQuery(format!(
                "unknown catalog plugin '{}'",
                query.plugin_id
            ))
        })?;
        manifest.validate_with_options(self.security.allow_loopback_http)?;

        let remote_bboxes = spatial::compute_remote_bboxes(&query.aoi)?;
        let effective_collections: Vec<String> = if query.collections.is_empty() {
            manifest.collections.clone()
        } else {
            query.collections.clone()
        };
        let effective_limit = query
            .limit
            .unwrap_or(manifest.query_policy.max_limit)
            .clamp(1, manifest.query_policy.max_limit);
        let limit_cap = effective_limit as usize;

        let mut items = Vec::new();
        let mut seen_keys: HashSet<(String, String)> = HashSet::new();
        let mut filtered_out_count = 0usize;

        if remote_bboxes.len() == 2 {
            let split_state = decode_split_cursor(query.cursor.as_deref())?;
            let mut queried_bboxes = Vec::with_capacity(2);

            let new_east = if !split_state.east.is_exhausted() {
                queried_bboxes.push(remote_bboxes[0]);
                let payload = self.execute_single_bbox_request(
                    manifest,
                    remote_bboxes[0],
                    &effective_collections,
                    effective_limit,
                    query.start_datetime.as_deref(),
                    query.end_datetime.as_deref(),
                    split_state.east.as_cursor(),
                )?;
                collect_filtered_items(
                    manifest,
                    &payload,
                    &query.aoi,
                    query.strict_local_intersection,
                    limit_cap,
                    &mut seen_keys,
                    &mut items,
                    &mut filtered_out_count,
                )?;
                match extract_next_cursor(manifest, &payload) {
                    Some(tok) => SplitHalfState::Next(tok),
                    None => SplitHalfState::Exhausted,
                }
            } else {
                SplitHalfState::Exhausted
            };

            let new_west = if items.len() < limit_cap && !split_state.west.is_exhausted() {
                let remaining = (limit_cap - items.len()) as u32;
                queried_bboxes.push(remote_bboxes[1]);
                let payload = self.execute_single_bbox_request(
                    manifest,
                    remote_bboxes[1],
                    &effective_collections,
                    remaining.max(1),
                    query.start_datetime.as_deref(),
                    query.end_datetime.as_deref(),
                    split_state.west.as_cursor(),
                )?;
                collect_filtered_items(
                    manifest,
                    &payload,
                    &query.aoi,
                    query.strict_local_intersection,
                    limit_cap,
                    &mut seen_keys,
                    &mut items,
                    &mut filtered_out_count,
                )?;
                match extract_next_cursor(manifest, &payload) {
                    Some(tok) => SplitHalfState::Next(tok),
                    None => SplitHalfState::Exhausted,
                }
            } else {
                split_state.west
            };

            let next_cursor = if new_east.is_exhausted() && new_west.is_exhausted() {
                None
            } else {
                Some(encode_split_cursor(&SplitBboxCursor {
                    east: new_east,
                    west: new_west,
                })?)
            };

            return Ok(DeclarativeCatalogSearchResult {
                plugin_id: manifest.id.clone(),
                items,
                next_cursor,
                remote_bboxes_queried: queried_bboxes,
                filtered_out_count,
            });
        }

        let mut next_cursor: Option<String> = None;
        for &bbox in &remote_bboxes {
            let payload = self.execute_single_bbox_request(
                manifest,
                bbox,
                &effective_collections,
                effective_limit,
                query.start_datetime.as_deref(),
                query.end_datetime.as_deref(),
                query.cursor.as_deref(),
            )?;
            next_cursor = extract_next_cursor(manifest, &payload);
            collect_filtered_items(
                manifest,
                &payload,
                &query.aoi,
                query.strict_local_intersection,
                limit_cap,
                &mut seen_keys,
                &mut items,
                &mut filtered_out_count,
            )?;
        }

        Ok(DeclarativeCatalogSearchResult {
            plugin_id: manifest.id.clone(),
            items,
            next_cursor,
            remote_bboxes_queried: remote_bboxes,
            filtered_out_count,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_single_bbox_request(
        &self,
        manifest: &DeclarativeCatalogManifest,
        bbox: Bbox,
        collections: &[String],
        limit: u32,
        start_datetime: Option<&str>,
        end_datetime: Option<&str>,
        cursor: Option<&str>,
    ) -> Result<Value, DeclarativeCatalogError> {
        let effective_hosts = security::effective_allowed_hosts(
            &manifest.endpoint.base_url,
            &manifest.endpoint.allowed_hosts,
        )?;
        let base_url = Url::parse(manifest.endpoint.base_url.trim()).map_err(|err| {
            DeclarativeCatalogError::InvalidManifest(format!("invalid endpoint.base_url: {err}"))
        })?;
        if base_url.query().is_some() || base_url.fragment().is_some() {
            return Err(DeclarativeCatalogError::InvalidManifest(
                "endpoint.base_url must not contain query parameters or fragments".to_owned(),
            ));
        }

        let mut scrubber = SecretScrubber::new();
        let resolved_auth = resolve_auth(&manifest.auth, &mut scrubber)?;

        let mut static_headers: Vec<(HeaderName, HeaderValue)> = Vec::new();
        for (name, value) in &manifest.endpoint.headers {
            let header_name = HeaderName::from_bytes(name.as_bytes()).map_err(|err| {
                DeclarativeCatalogError::InvalidManifest(format!(
                    "invalid static header name '{name}': {err}"
                ))
            })?;
            let header_val = HeaderValue::from_str(value).map_err(|err| {
                DeclarativeCatalogError::InvalidManifest(format!(
                    "invalid static header value for '{name}': {err}"
                ))
            })?;
            static_headers.push((header_name, header_val));
        }

        let (initial_url, initial_method, initial_body) = build_initial_request(
            manifest,
            &base_url,
            bbox,
            collections,
            limit,
            start_datetime,
            end_datetime,
            cursor,
        )?;

        let allow_unresolved_for_proxy =
            security::allow_unresolved_local_dns_for_proxy(&self.security);
        let mut current_validated = security::validate_url_with_policy_and_addrs(
            initial_url.as_str(),
            self.security.allow_loopback_http,
            &effective_hosts,
            self.security.resolve_dns,
            allow_unresolved_for_proxy,
        )
        .map_err(|err| scrub_catalog_error(err, &scrubber))?;
        let mut current_method = initial_method;
        let mut current_body = initial_body;

        for hop in 0..=security::MAX_REDIRECT_HOPS {
            let client = security::build_pinned_hop_client(&self.security, &current_validated)
                .map_err(|err| scrub_catalog_error(err, &scrubber))?;

            let mut request_url = current_validated.url.clone();
            let preserve_auth = hop == 0
                || should_preserve_authorization_on_redirect(
                    initial_url.as_str(),
                    request_url.as_str(),
                );

            if preserve_auth {
                if let ResolvedAuth::QueryParam { param_name, secret } = &resolved_auth {
                    let already_present = hop > 0
                        && request_url
                            .query_pairs()
                            .any(|(k, _)| k == param_name.as_str());
                    if !already_present {
                        request_url
                            .query_pairs_mut()
                            .append_pair(param_name, secret);
                    }
                }
            }

            let mut req = match current_method {
                HttpMethod::Get => client.get(request_url),
                HttpMethod::Post => client.post(request_url),
            };
            req = req.header(ACCEPT, "application/geo+json, application/json");
            for (name, value) in &static_headers {
                req = req.header(name.clone(), value.clone());
            }
            if preserve_auth {
                if let ResolvedAuth::Header { name, value } = &resolved_auth {
                    req = req.header(name.clone(), value.clone());
                }
            }
            if let (HttpMethod::Post, Some(body)) = (current_method, &current_body) {
                req = req.json(body);
            }

            let response = req.send().map_err(|err| {
                let msg = scrubber.scrub(&err.to_string());
                if err.is_redirect()
                    || msg.contains("security violation")
                    || msg.contains("redirect")
                    || msg.contains("not publicly routable")
                    || msg.contains("allowed_hosts")
                    || msg.contains("only https")
                {
                    DeclarativeCatalogError::SecurityViolation(format!(
                        "request blocked by security policy: {msg}"
                    ))
                } else {
                    DeclarativeCatalogError::HttpStatus {
                        status: 0,
                        message: format!("HTTP transport error: {msg}"),
                    }
                }
            })?;

            let status = response.status();
            let status_code = status.as_u16();

            if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
                if hop >= security::MAX_REDIRECT_HOPS {
                    return Err(DeclarativeCatalogError::SecurityViolation(
                        "HTTP redirect limit exceeded".to_owned(),
                    ));
                }
                let location_raw = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|val| val.to_str().ok())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        DeclarativeCatalogError::SecurityViolation(format!(
                            "HTTP {status_code} redirect missing valid Location header"
                        ))
                    })?;
                let next_url = current_validated.url.join(location_raw).map_err(|err| {
                    DeclarativeCatalogError::SecurityViolation(
                        scrubber.scrub(&format!("invalid redirect Location URL: {err}")),
                    )
                })?;
                let next_validated = security::redirect_target_allowed_with_policy_and_addrs(
                    Some(&initial_url),
                    &next_url,
                    self.security.allow_loopback_http,
                    &effective_hosts,
                    self.security.resolve_dns,
                    allow_unresolved_for_proxy,
                )
                .map_err(|err| scrub_catalog_error(err, &scrubber))?;

                if matches!(status_code, 301..=303) && current_method == HttpMethod::Post {
                    current_method = HttpMethod::Get;
                    current_body = None;
                }
                current_validated = next_validated;
                continue;
            }

            if !status.is_success() {
                return Err(DeclarativeCatalogError::HttpStatus {
                    status: status_code,
                    message: status
                        .canonical_reason()
                        .unwrap_or("HTTP request failed")
                        .to_owned(),
                });
            }

            let bytes = security::read_bounded_bytes(response, self.security.max_response_bytes)
                .map_err(|err| scrub_catalog_error(err, &scrubber))?;
            return serde_json::from_slice(&bytes).map_err(|err| {
                DeclarativeCatalogError::DecodeError(
                    scrubber.scrub(&format!("invalid JSON response payload: {err}")),
                )
            });
        }

        Err(DeclarativeCatalogError::SecurityViolation(
            "HTTP redirect limit exceeded".to_owned(),
        ))
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_filtered_items(
    manifest: &DeclarativeCatalogManifest,
    payload: &Value,
    aoi: &AoiPolygon,
    strict_local_intersection: bool,
    limit_cap: usize,
    seen_keys: &mut HashSet<(String, String)>,
    items: &mut Vec<DeclarativeCatalogItem>,
    filtered_out_count: &mut usize,
) -> Result<(), DeclarativeCatalogError> {
    let raw_items = extract_json_value(payload, &manifest.result_mapping.items_path)
        .and_then(Value::as_array)
        .ok_or_else(|| {
            DeclarativeCatalogError::DecodeError(format!(
                "response missing array at items_path '{}'",
                manifest.result_mapping.items_path
            ))
        })?;

    for raw_item in raw_items {
        if items.len() >= limit_cap {
            break;
        }
        let mut item = map_catalog_item(manifest, raw_item)?;
        let intersection =
            spatial::local_polygon_intersects_item(aoi, item.bbox, item.geometry.as_ref());
        item.intersects_aoi = intersection.intersects;
        item.overlap_ratio = intersection.overlap_ratio;

        if strict_local_intersection && !item.intersects_aoi {
            *filtered_out_count += 1;
            continue;
        }
        let dedup_key = (item.collection.clone().unwrap_or_default(), item.id.clone());
        if !seen_keys.insert(dedup_key) {
            continue;
        }
        items.push(item);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_initial_request(
    manifest: &DeclarativeCatalogManifest,
    base_url: &Url,
    bbox: Bbox,
    collections: &[String],
    limit: u32,
    start_datetime: Option<&str>,
    end_datetime: Option<&str>,
    cursor: Option<&str>,
) -> Result<(Url, HttpMethod, Option<Value>), DeclarativeCatalogError> {
    match manifest.protocol {
        CatalogProtocol::StacApiV1 => {
            let is_next_link = manifest
                .pagination
                .as_ref()
                .is_some_and(|p| p.style == PaginationStyle::NextLink);
            if is_next_link {
                if let Some(next_href) = cursor.map(str::trim).filter(|s| !s.is_empty()) {
                    let next_url = base_url.join(next_href).map_err(|err| {
                        DeclarativeCatalogError::SecurityViolation(format!(
                            "invalid next_link pagination URL: {err}"
                        ))
                    })?;
                    assert_within_base_scope(base_url, &next_url)?;
                    return Ok((next_url, HttpMethod::Get, None));
                }
            }

            let search_path = manifest
                .endpoint
                .search_path
                .as_deref()
                .unwrap_or("/search");
            validate_endpoint_relative_path(search_path, "endpoint.search_path")?;
            let mut url = join_base_and_path(base_url, search_path)?;
            let method = manifest.endpoint.method.unwrap_or(HttpMethod::Post);
            match method {
                HttpMethod::Post => {
                    let body = build_stac_search_body(
                        manifest,
                        bbox,
                        collections,
                        limit,
                        start_datetime,
                        end_datetime,
                        cursor,
                    );
                    Ok((url, HttpMethod::Post, Some(body)))
                }
                HttpMethod::Get => {
                    append_stac_get_query_params(
                        &mut url,
                        manifest,
                        bbox,
                        collections,
                        limit,
                        start_datetime,
                        end_datetime,
                        cursor,
                    );
                    Ok((url, HttpMethod::Get, None))
                }
            }
        }
        CatalogProtocol::HttpJsonTemplate => {
            let template = manifest.endpoint.active_http_template().ok_or_else(|| {
                DeclarativeCatalogError::InvalidManifest(
                    "http_json_template missing query_template".to_owned(),
                )
            })?;
            validate_endpoint_relative_path(template, "endpoint.query_template")?;
            let effective_cursor = if manifest
                .pagination
                .as_ref()
                .is_some_and(|p| p.style != PaginationStyle::None)
            {
                cursor
            } else {
                None
            };
            let rendered = render_http_template(
                template,
                bbox,
                collections.first().map(String::as_str).unwrap_or(""),
                limit,
                start_datetime,
                end_datetime,
                effective_cursor,
            )?;
            let url = join_base_and_path(base_url, &rendered)?;
            let method = manifest.endpoint.method.unwrap_or(HttpMethod::Get);
            Ok((url, method, None))
        }
    }
}

fn assert_within_base_scope(
    base_url: &Url,
    target_url: &Url,
) -> Result<(), DeclarativeCatalogError> {
    if target_url.origin() != base_url.origin() {
        return Err(DeclarativeCatalogError::SecurityViolation(
            "resolved catalog request URL escapes endpoint.base_url origin".to_owned(),
        ));
    }
    if target_url.fragment().is_some() {
        return Err(DeclarativeCatalogError::SecurityViolation(
            "resolved catalog request URL must not contain a fragment".to_owned(),
        ));
    }
    let base_prefix = base_url.path().trim_end_matches('/');
    let target_path = target_url.path();
    let within_prefix = if base_prefix.is_empty() {
        target_path.starts_with('/')
    } else {
        target_path == base_prefix
            || target_path
                .strip_prefix(base_prefix)
                .is_some_and(|rest| rest.starts_with('/'))
    };
    if !within_prefix {
        return Err(DeclarativeCatalogError::SecurityViolation(
            "resolved catalog request path escapes endpoint.base_url path prefix".to_owned(),
        ));
    }
    Ok(())
}

fn join_base_and_path(base_url: &Url, path: &str) -> Result<Url, DeclarativeCatalogError> {
    let base_str = base_url.as_str().trim_end_matches('/');
    let joined = if path.starts_with('/') || path.starts_with('?') {
        format!("{base_str}{path}")
    } else {
        format!("{base_str}/{path}")
    };
    let parsed = Url::parse(&joined).map_err(|err| {
        DeclarativeCatalogError::SecurityViolation(format!(
            "failed to resolve catalog endpoint URL: {err}"
        ))
    })?;
    assert_within_base_scope(base_url, &parsed)?;
    Ok(parsed)
}

fn scrub_catalog_error(
    err: DeclarativeCatalogError,
    scrubber: &SecretScrubber,
) -> DeclarativeCatalogError {
    match err {
        DeclarativeCatalogError::SecurityViolation(msg) => {
            DeclarativeCatalogError::SecurityViolation(scrubber.scrub(&msg))
        }
        DeclarativeCatalogError::DecodeError(msg) => {
            DeclarativeCatalogError::DecodeError(scrubber.scrub(&msg))
        }
        DeclarativeCatalogError::HttpStatus { status, message } => {
            DeclarativeCatalogError::HttpStatus {
                status,
                message: scrubber.scrub(&message),
            }
        }
        other => other,
    }
}

fn normalize_rfc3339_start(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains('T') {
        trimmed.to_owned()
    } else {
        format!("{trimmed}T00:00:00Z")
    }
}

fn normalize_rfc3339_end(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains('T') {
        trimmed.to_owned()
    } else {
        format!("{trimmed}T23:59:59Z")
    }
}

fn build_stac_datetime_range(
    start_datetime: Option<&str>,
    end_datetime: Option<&str>,
) -> Option<String> {
    let start = start_datetime.map(str::trim).filter(|s| !s.is_empty());
    let end = end_datetime.map(str::trim).filter(|s| !s.is_empty());
    match (start, end) {
        (Some(s), Some(e)) => Some(format!(
            "{}/{}",
            normalize_rfc3339_start(s),
            normalize_rfc3339_end(e)
        )),
        (Some(s), None) => Some(format!("{}/..", normalize_rfc3339_start(s))),
        (None, Some(e)) => Some(format!("../{}", normalize_rfc3339_end(e))),
        (None, None) => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn append_stac_get_query_params(
    url: &mut Url,
    manifest: &DeclarativeCatalogManifest,
    bbox: Bbox,
    collections: &[String],
    limit: u32,
    start_datetime: Option<&str>,
    end_datetime: Option<&str>,
    cursor: Option<&str>,
) {
    let bbox_param = format!("{},{},{},{}", bbox[0], bbox[1], bbox[2], bbox[3]);
    let limit_param = limit.to_string();
    let mut pairs = url.query_pairs_mut();
    pairs.append_pair("bbox", &bbox_param);
    pairs.append_pair("limit", &limit_param);

    if manifest.query_policy.supports_collections && !collections.is_empty() {
        pairs.append_pair("collections", &collections.join(","));
    }

    if manifest.query_policy.supports_datetime {
        if let Some(dt) = build_stac_datetime_range(start_datetime, end_datetime) {
            pairs.append_pair("datetime", &dt);
        }
    }

    if let Some(cursor_val) = cursor.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(pagination) = &manifest.pagination {
            if !matches!(
                pagination.style,
                PaginationStyle::None | PaginationStyle::NextLink
            ) {
                let param = pagination.cursor_param.as_deref().unwrap_or("token");
                pairs.append_pair(param, cursor_val);
            }
        }
    }
}

fn build_stac_search_body(
    manifest: &DeclarativeCatalogManifest,
    bbox: Bbox,
    collections: &[String],
    limit: u32,
    start_datetime: Option<&str>,
    end_datetime: Option<&str>,
    cursor: Option<&str>,
) -> Value {
    let mut obj = Map::new();
    // Mandatory bbox-first policy: strictly send 4-number bbox, NEVER raw intersects polygon.
    obj.insert(
        "bbox".to_owned(),
        Value::Array(bbox.into_iter().map(Value::from).collect()),
    );
    obj.insert("limit".to_owned(), Value::from(limit));

    if manifest.query_policy.supports_collections && !collections.is_empty() {
        obj.insert(
            "collections".to_owned(),
            Value::Array(collections.iter().cloned().map(Value::String).collect()),
        );
    }

    if manifest.query_policy.supports_datetime {
        if let Some(dt) = build_stac_datetime_range(start_datetime, end_datetime) {
            obj.insert("datetime".to_owned(), Value::String(dt));
        }
    }

    if let Some(cursor_val) = cursor.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(pagination) = &manifest.pagination {
            if !matches!(
                pagination.style,
                PaginationStyle::None | PaginationStyle::NextLink
            ) {
                let param = pagination.cursor_param.as_deref().unwrap_or("token");
                obj.insert(param.to_owned(), Value::String(cursor_val.to_owned()));
            }
        }
    }

    Value::Object(obj)
}

pub fn percent_encode_component(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

fn render_http_template(
    template: &str,
    bbox: Bbox,
    collection: &str,
    limit: u32,
    start_datetime: Option<&str>,
    end_datetime: Option<&str>,
    cursor: Option<&str>,
) -> Result<String, DeclarativeCatalogError> {
    let mut out = String::with_capacity(template.len() + 64);
    let bytes = template.as_bytes();
    let mut seg_start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            out.push_str(&template[seg_start..i]);
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end] != b'}' {
                end += 1;
            }
            if end >= bytes.len() {
                return Err(DeclarativeCatalogError::InvalidManifest(
                    "unclosed placeholder in template".to_owned(),
                ));
            }
            let key = &template[start..end];
            let replacement = match key {
                "west" => format!("{}", bbox[0]),
                "south" => format!("{}", bbox[1]),
                "east" => format!("{}", bbox[2]),
                "north" => format!("{}", bbox[3]),
                "start_date" => start_datetime.map(str::trim).unwrap_or("").to_owned(),
                "end_date" => end_datetime.map(str::trim).unwrap_or("").to_owned(),
                "limit" => limit.to_string(),
                "cursor" => cursor.map(str::trim).unwrap_or("").to_owned(),
                "collection" => collection.trim().to_owned(),
                other => {
                    return Err(DeclarativeCatalogError::InvalidManifest(format!(
                        "disallowed template placeholder '{{{other}}}'"
                    )));
                }
            };
            out.push_str(&percent_encode_component(&replacement));
            i = end + 1;
            seg_start = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&template[seg_start..]);
    Ok(out)
}

fn resolve_auth(
    auth: &AuthSpec,
    scrubber: &mut SecretScrubber,
) -> Result<ResolvedAuth, DeclarativeCatalogError> {
    match auth {
        AuthSpec::None => Ok(ResolvedAuth::None),
        AuthSpec::BearerEnv { env_var } => {
            let secret = std::env::var(env_var).map_err(|_| {
                DeclarativeCatalogError::InvalidQuery(format!(
                    "required authentication environment variable '{env_var}' is not set"
                ))
            })?;
            let trimmed = secret.trim();
            scrubber.add_secret(trimmed);
            let mut header_val =
                HeaderValue::from_str(&format!("Bearer {trimmed}")).map_err(|_| {
                    DeclarativeCatalogError::SecurityViolation(format!(
                        "environment variable '{env_var}' contains invalid HTTP header characters"
                    ))
                })?;
            header_val.set_sensitive(true);
            Ok(ResolvedAuth::Header {
                name: reqwest::header::AUTHORIZATION,
                value: header_val,
            })
        }
        AuthSpec::HeaderEnv {
            header_name,
            env_var,
            prefix,
        } => {
            let secret = std::env::var(env_var).map_err(|_| {
                DeclarativeCatalogError::InvalidQuery(format!(
                    "required authentication environment variable '{env_var}' is not set"
                ))
            })?;
            let trimmed = secret.trim();
            scrubber.add_secret(trimmed);
            let name = HeaderName::from_bytes(header_name.as_bytes()).map_err(|err| {
                DeclarativeCatalogError::InvalidManifest(format!(
                    "invalid auth header_name '{header_name}': {err}"
                ))
            })?;
            let combined = match prefix.as_deref() {
                Some(p) if !p.is_empty() => format!("{p}{trimmed}"),
                _ => trimmed.to_owned(),
            };
            let mut val = HeaderValue::from_str(&combined).map_err(|_| {
                DeclarativeCatalogError::SecurityViolation(format!(
                    "environment variable '{env_var}' contains invalid HTTP header characters"
                ))
            })?;
            val.set_sensitive(true);
            Ok(ResolvedAuth::Header { name, value: val })
        }
        AuthSpec::QueryParamEnv {
            param_name,
            env_var,
        } => {
            let secret = std::env::var(env_var).map_err(|_| {
                DeclarativeCatalogError::InvalidQuery(format!(
                    "required authentication environment variable '{env_var}' is not set"
                ))
            })?;
            let trimmed = secret.trim().to_owned();
            scrubber.add_secret(&trimmed);
            Ok(ResolvedAuth::QueryParam {
                param_name: param_name.clone(),
                secret: trimmed,
            })
        }
    }
}

fn value_as_non_empty_token(val: &Value) -> Option<String> {
    match val {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn extract_token_from_href(href: &str, cursor_param: Option<&str>) -> Option<String> {
    let parsed = Url::parse(href)
        .or_else(|_| Url::parse("https://placeholder.invalid").and_then(|base| base.join(href)))
        .ok()?;
    let mut keys: Vec<&str> = Vec::with_capacity(3);
    if let Some(param) = cursor_param.map(str::trim).filter(|s| !s.is_empty()) {
        keys.push(param);
    }
    if !keys.contains(&"token") {
        keys.push("token");
    }
    if !keys.contains(&"next") {
        keys.push("next");
    }
    for key in keys {
        if let Some((_, val)) = parsed.query_pairs().find(|(k, _)| k == key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn extract_next_cursor(manifest: &DeclarativeCatalogManifest, payload: &Value) -> Option<String> {
    let pagination_style = manifest
        .pagination
        .as_ref()
        .map_or(PaginationStyle::None, |p| p.style);
    if pagination_style == PaginationStyle::None {
        return None;
    }

    if let Some(path) = manifest.result_mapping.next_cursor_path.as_deref() {
        if let Some(val) = extract_json_value(payload, path) {
            if let Some(tok) = value_as_non_empty_token(val) {
                return Some(tok);
            }
        }
    }

    // STAC API v1 standard `links` array fallback (`rel == "next"`).
    if manifest.protocol == CatalogProtocol::StacApiV1 {
        let cursor_param = manifest
            .pagination
            .as_ref()
            .and_then(|p| p.cursor_param.as_deref());
        if let Some(links) = payload.get("links").and_then(Value::as_array) {
            for link in links {
                let is_next = link
                    .get("rel")
                    .and_then(Value::as_str)
                    .is_some_and(|rel| rel.eq_ignore_ascii_case("next"));
                if !is_next {
                    continue;
                }
                if pagination_style == PaginationStyle::NextLink {
                    if let Some(href) = link
                        .get("href")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        return Some(href.to_owned());
                    }
                    continue;
                }
                // Check link.body for configured cursor_param first, then standard "token"/"next".
                if let Some(body) = link.get("body").and_then(Value::as_object) {
                    if let Some(param) = cursor_param.map(str::trim).filter(|s| !s.is_empty()) {
                        if let Some(tok) = body.get(param).and_then(value_as_non_empty_token) {
                            return Some(tok);
                        }
                    }
                    if let Some(tok) = body
                        .get("token")
                        .or_else(|| body.get("next"))
                        .and_then(value_as_non_empty_token)
                    {
                        return Some(tok);
                    }
                }
                // Fall back to extracting the cursor query parameter from link.href
                // (never returning a raw full URL as an opaque cursor token).
                if let Some(href) = link
                    .get("href")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if let Some(tok) = extract_token_from_href(href, cursor_param) {
                        return Some(tok);
                    }
                }
            }
        }
    }
    None
}

fn map_catalog_item(
    manifest: &DeclarativeCatalogManifest,
    raw: &Value,
) -> Result<DeclarativeCatalogItem, DeclarativeCatalogError> {
    let mapping = &manifest.result_mapping;
    let id = extract_json_value(raw, &mapping.id)
        .and_then(value_as_non_empty_token)
        .ok_or_else(|| {
            DeclarativeCatalogError::DecodeError(format!(
                "catalog item missing identifier at path '{}'",
                mapping.id
            ))
        })?;

    let collection = mapping
        .collection
        .as_deref()
        .and_then(|path| extract_json_value(raw, path))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| manifest.collections.first().cloned());

    let datetime = mapping
        .datetime
        .as_deref()
        .and_then(|path| extract_json_value(raw, path))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let bbox = mapping
        .bbox
        .as_deref()
        .and_then(|path| extract_json_value(raw, path))
        .and_then(parse_bbox_value);

    let geometry = mapping
        .geometry
        .as_deref()
        .and_then(|path| extract_json_value(raw, path))
        .filter(|v| v.is_object())
        .cloned();

    let cloud_cover = mapping
        .cloud_cover
        .as_deref()
        .and_then(|path| extract_json_value(raw, path))
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str()?.trim().parse::<f64>().ok())
        })
        .filter(|v| v.is_finite());

    let assets = mapping
        .assets_path
        .as_deref()
        .and_then(|path| extract_json_value(raw, path))
        .and_then(Value::as_object)
        .map(extract_assets)
        .unwrap_or_default();

    let primary_download_href = mapping
        .download_asset_keys
        .iter()
        .find_map(|key| assets.get(key).map(|asset| asset.href.clone()))
        .or_else(|| assets.values().next().map(|asset| asset.href.clone()));

    Ok(DeclarativeCatalogItem {
        id,
        plugin_id: manifest.id.clone(),
        collection,
        datetime,
        bbox,
        geometry,
        assets,
        primary_download_href,
        cloud_cover,
        vertical_datum: manifest.vertical_datum.clone(),
        license: manifest.license.clone(),
        intersects_aoi: false,
        overlap_ratio: 0.0,
    })
}

/// Parses an RFC 7946 / STAC 2D (4-element) or 3D (6-element) bounding box into
/// a validated WGS84 `[west, south, east, north]` bbox. Rejects any other length
/// or out-of-bounds / non-finite coordinates.
fn parse_bbox_value(val: &Value) -> Option<Bbox> {
    let arr = val.as_array()?;
    let (west, south, east, north) = match arr.len() {
        4 => (
            arr[0].as_f64()?,
            arr[1].as_f64()?,
            arr[2].as_f64()?,
            arr[3].as_f64()?,
        ),
        6 => {
            let min_z = arr[2].as_f64()?;
            let max_z = arr[5].as_f64()?;
            if !min_z.is_finite() || !max_z.is_finite() {
                return None;
            }
            (
                arr[0].as_f64()?,
                arr[1].as_f64()?,
                arr[3].as_f64()?,
                arr[4].as_f64()?,
            )
        }
        _ => return None,
    };
    if !west.is_finite()
        || !south.is_finite()
        || !east.is_finite()
        || !north.is_finite()
        || !(-180.0..=180.0).contains(&west)
        || !(-180.0..=180.0).contains(&east)
        || !(-90.0..=90.0).contains(&south)
        || !(-90.0..=90.0).contains(&north)
        || south > north
    {
        return None;
    }
    Some([west, south, east, north])
}

fn extract_assets(map: &Map<String, Value>) -> BTreeMap<String, DeclarativeCatalogAsset> {
    let mut out = BTreeMap::new();
    for (key, val) in map {
        let Some(href) = val
            .get("href")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let media_type = val
            .get("type")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let title = val
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let roles = val
            .get("roles")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        out.insert(
            key.clone(),
            DeclarativeCatalogAsset {
                key: key.clone(),
                href: href.to_owned(),
                media_type,
                title,
                roles,
            },
        );
    }
    out
}
