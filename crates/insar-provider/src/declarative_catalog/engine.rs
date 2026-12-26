use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use reqwest::header::{HeaderName, HeaderValue, ACCEPT};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use url::Url;

use super::builtin_plugins::builtin_catalog_manifests;
use super::manifest::{
    extract_json_value, AuthSpec, CatalogProtocol, DeclarativeCatalogManifest, HttpMethod,
    PaginationStyle,
};
use super::security::{self, SecurityConfig};
use super::spatial::{self, AoiPolygon, Bbox};
use super::DeclarativeCatalogError;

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

        let client = security::build_hardened_client(
            &self.security,
            manifest.endpoint.allowed_hosts.clone(),
        )?;

        let mut items = Vec::new();
        let mut seen_ids: HashSet<String> = HashSet::new();
        let mut next_cursor: Option<String> = None;
        let mut filtered_out_count = 0usize;

        for &bbox in &remote_bboxes {
            let payload = self.execute_single_bbox_request(
                &client,
                manifest,
                bbox,
                &effective_collections,
                effective_limit,
                query.start_datetime.as_deref(),
                query.end_datetime.as_deref(),
                query.cursor.as_deref(),
            )?;

            if next_cursor.is_none() {
                next_cursor = extract_next_cursor(manifest, &payload);
            }

            let raw_items = extract_json_value(&payload, &manifest.result_mapping.items_path)
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    DeclarativeCatalogError::DecodeError(format!(
                        "response missing array at items_path '{}'",
                        manifest.result_mapping.items_path
                    ))
                })?;

            for raw_item in raw_items {
                let mut item = map_catalog_item(manifest, raw_item)?;
                if !seen_ids.insert(item.id.clone()) {
                    continue;
                }
                let intersection = spatial::local_polygon_intersects_item(
                    &query.aoi,
                    item.bbox,
                    item.geometry.as_ref(),
                );
                item.intersects_aoi = intersection.intersects;
                item.overlap_ratio = intersection.overlap_ratio;

                if query.strict_local_intersection && !item.intersects_aoi {
                    filtered_out_count += 1;
                    continue;
                }
                items.push(item);
            }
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
        client: &reqwest::blocking::Client,
        manifest: &DeclarativeCatalogManifest,
        bbox: Bbox,
        collections: &[String],
        limit: u32,
        start_datetime: Option<&str>,
        end_datetime: Option<&str>,
        cursor: Option<&str>,
    ) -> Result<Value, DeclarativeCatalogError> {
        let (mut target_url, method, maybe_json_body) = match manifest.protocol {
            CatalogProtocol::StacApiV1 => {
                let base = manifest.endpoint.base_url.trim_end_matches('/');
                let search_path = manifest
                    .endpoint
                    .search_path
                    .as_deref()
                    .unwrap_or("/search");
                let joined = join_base_and_path(base, search_path);
                let url = security::validate_url(
                    &joined,
                    self.security.allow_loopback_http,
                    &manifest.endpoint.allowed_hosts,
                    self.security.resolve_dns,
                )?;
                let method = manifest.endpoint.method.unwrap_or(HttpMethod::Post);
                let body = build_stac_search_body(
                    manifest,
                    bbox,
                    collections,
                    limit,
                    start_datetime,
                    end_datetime,
                    cursor,
                );
                (url, method, Some(body))
            }
            CatalogProtocol::HttpJsonTemplate => {
                let template = manifest
                    .endpoint
                    .query_template
                    .as_deref()
                    .or(manifest.endpoint.search_path.as_deref())
                    .ok_or_else(|| {
                        DeclarativeCatalogError::InvalidManifest(
                            "http_json_template missing query_template".to_owned(),
                        )
                    })?;
                let rendered = render_http_template(
                    template,
                    bbox,
                    collections.first().map(String::as_str).unwrap_or(""),
                    limit,
                    start_datetime,
                    end_datetime,
                    cursor,
                )?;
                let base = manifest.endpoint.base_url.trim_end_matches('/');
                let joined = join_base_and_path(base, &rendered);
                let url = security::validate_url(
                    &joined,
                    self.security.allow_loopback_http,
                    &manifest.endpoint.allowed_hosts,
                    self.security.resolve_dns,
                )?;
                let method = manifest.endpoint.method.unwrap_or(HttpMethod::Get);
                (url, method, None)
            }
        };

        let mut extra_headers: Vec<(HeaderName, HeaderValue)> = Vec::new();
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
            extra_headers.push((header_name, header_val));
        }

        apply_auth(&manifest.auth, &mut target_url, &mut extra_headers)?;

        let mut req = match method {
            HttpMethod::Get => client.get(target_url),
            HttpMethod::Post => client.post(target_url),
        };
        req = req.header(ACCEPT, "application/geo+json, application/json");
        for (name, value) in extra_headers {
            req = req.header(name, value);
        }
        if let (HttpMethod::Post, Some(body)) = (method, maybe_json_body) {
            req = req.json(&body);
        }

        let response = req.send().map_err(|err| {
            let msg = err.to_string();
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
        if !status.is_success() {
            return Err(DeclarativeCatalogError::HttpStatus {
                status: status.as_u16(),
                message: status
                    .canonical_reason()
                    .unwrap_or("HTTP request failed")
                    .to_owned(),
            });
        }

        let bytes = security::read_bounded_bytes(response, self.security.max_response_bytes)?;
        serde_json::from_slice(&bytes).map_err(|err| {
            DeclarativeCatalogError::DecodeError(format!("invalid JSON response payload: {err}"))
        })
    }
}

fn join_base_and_path(base: &str, path: &str) -> String {
    if path.starts_with('/') || path.starts_with('?') {
        format!("{base}{path}")
    } else {
        format!("{base}/{path}")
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
        let start = start_datetime.map(str::trim).filter(|s| !s.is_empty());
        let end = end_datetime.map(str::trim).filter(|s| !s.is_empty());
        let datetime_str = match (start, end) {
            (Some(s), Some(e)) => Some(format!(
                "{}/{}",
                normalize_rfc3339_start(s),
                normalize_rfc3339_end(e)
            )),
            (Some(s), None) => Some(format!("{}/..", normalize_rfc3339_start(s))),
            (None, Some(e)) => Some(format!("../{}", normalize_rfc3339_end(e))),
            (None, None) => None,
        };
        if let Some(dt) = datetime_str {
            obj.insert("datetime".to_owned(), Value::String(dt));
        }
    }

    if let Some(cursor_val) = cursor.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(pagination) = &manifest.pagination {
            if pagination.style != PaginationStyle::None {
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

fn apply_auth(
    auth: &AuthSpec,
    url: &mut Url,
    headers: &mut Vec<(HeaderName, HeaderValue)>,
) -> Result<(), DeclarativeCatalogError> {
    match auth {
        AuthSpec::None => Ok(()),
        AuthSpec::BearerEnv { env_var } => {
            let secret = std::env::var(env_var).map_err(|_| {
                DeclarativeCatalogError::InvalidQuery(format!(
                    "required authentication environment variable '{env_var}' is not set"
                ))
            })?;
            let header_val =
                HeaderValue::from_str(&format!("Bearer {}", secret.trim())).map_err(|_| {
                    DeclarativeCatalogError::SecurityViolation(format!(
                        "environment variable '{env_var}' contains invalid HTTP header characters"
                    ))
                })?;
            headers.push((reqwest::header::AUTHORIZATION, header_val));
            Ok(())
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
            let name = HeaderName::from_bytes(header_name.as_bytes()).map_err(|err| {
                DeclarativeCatalogError::InvalidManifest(format!(
                    "invalid auth header_name '{header_name}': {err}"
                ))
            })?;
            let combined = match prefix.as_deref() {
                Some(p) if !p.is_empty() => format!("{p}{}", secret.trim()),
                _ => secret.trim().to_owned(),
            };
            let val = HeaderValue::from_str(&combined).map_err(|_| {
                DeclarativeCatalogError::SecurityViolation(format!(
                    "environment variable '{env_var}' contains invalid HTTP header characters"
                ))
            })?;
            headers.push((name, val));
            Ok(())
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
            url.query_pairs_mut().append_pair(param_name, secret.trim());
            Ok(())
        }
    }
}

fn extract_next_cursor(manifest: &DeclarativeCatalogManifest, payload: &Value) -> Option<String> {
    if let Some(path) = manifest.result_mapping.next_cursor_path.as_deref() {
        if let Some(val) = extract_json_value(payload, path) {
            match val {
                Value::String(s) if !s.trim().is_empty() => return Some(s.trim().to_owned()),
                Value::Number(n) => return Some(n.to_string()),
                _ => {}
            }
        }
    }
    // STAC API v1 standard `links` array fallback (`rel == "next"`).
    if manifest.protocol == CatalogProtocol::StacApiV1 {
        if let Some(links) = payload.get("links").and_then(Value::as_array) {
            for link in links {
                let is_next = link
                    .get("rel")
                    .and_then(Value::as_str)
                    .is_some_and(|rel| rel.eq_ignore_ascii_case("next"));
                if !is_next {
                    continue;
                }
                if let Some(token) = link
                    .get("body")
                    .and_then(|b| b.get("token").or_else(|| b.get("next")))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    return Some(token.trim().to_owned());
                }
                if let Some(href) = link
                    .get("href")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    return Some(href.trim().to_owned());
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
        .and_then(|v| match v {
            Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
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

fn parse_bbox_value(val: &Value) -> Option<Bbox> {
    let arr = val.as_array()?;
    if arr.len() < 4 {
        return None;
    }
    let west = arr[0].as_f64()?;
    let south = arr[1].as_f64()?;
    let east = arr[2].as_f64()?;
    let north = arr[3].as_f64()?;
    if west.is_finite() && south.is_finite() && east.is_finite() && north.is_finite() {
        Some([west, south, east, north])
    } else {
        None
    }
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
