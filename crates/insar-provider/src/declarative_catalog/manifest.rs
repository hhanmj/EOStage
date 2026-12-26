use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::security;
use super::DeclarativeCatalogError;

pub const DECLARATIVE_CATALOG_SCHEMA_VERSION: &str = "eostage.catalog-plugin.v1";

pub const ALLOWED_TEMPLATE_PLACEHOLDERS: &[&str] = &[
    "west",
    "south",
    "east",
    "north",
    "start_date",
    "end_date",
    "limit",
    "cursor",
    "collection",
];

const MAX_NAME_LEN: usize = 120;
const MAX_PROVIDER_LEN: usize = 80;
const MAX_DOMAIN_LEN: usize = 64;
const MAX_VERTICAL_DATUM_LEN: usize = 64;
const MAX_LICENSE_LEN: usize = 120;
const MAX_DESCRIPTION_LEN: usize = 512;
const MAX_COLLECTIONS: usize = 64;
const MAX_COLLECTION_LEN: usize = 128;
const MIN_BASE_URL_LEN: usize = 10;
const MAX_BASE_URL_LEN: usize = 512;
const MAX_SEARCH_PATH_LEN: usize = 512;
const MAX_ALLOWED_HOSTS: usize = 32;
const MAX_HOST_LEN: usize = 253;
const MAX_QUERY_TEMPLATE_LEN: usize = 1024;
const MAX_STATIC_HEADER_VALUE_LEN: usize = 256;
const MAX_AUTH_PREFIX_LEN: usize = 32;
const MAX_AUTH_PARAM_NAME_LEN: usize = 64;
const MAX_MAPPING_PATH_LEN: usize = 128;
const MAX_DOWNLOAD_ASSET_KEYS: usize = 32;
const MAX_DOWNLOAD_ASSET_KEY_LEN: usize = 64;
const MAX_CURSOR_PARAM_LEN: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogProtocol {
    StacApiV1,
    HttpJsonTemplate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    Get,
    Post,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointSpec {
    pub base_url: String,
    #[serde(default)]
    pub search_path: Option<String>,
    #[serde(default)]
    pub method: Option<HttpMethod>,
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    #[serde(default)]
    pub query_template: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

impl EndpointSpec {
    /// Returns the template actually executed for `http_json_template` requests:
    /// non-empty `query_template` when present, otherwise non-empty `search_path`.
    pub fn active_http_template(&self) -> Option<&str> {
        self.query_template
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| self.search_path.as_deref().filter(|s| !s.trim().is_empty()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum AuthSpec {
    None,
    BearerEnv {
        env_var: String,
    },
    HeaderEnv {
        header_name: String,
        env_var: String,
        #[serde(default)]
        prefix: Option<String>,
    },
    QueryParamEnv {
        param_name: String,
        env_var: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryPolicy {
    pub bbox_first: bool,
    pub max_limit: u32,
    #[serde(default)]
    pub supports_datetime: bool,
    #[serde(default)]
    pub supports_collections: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResultMapping {
    pub items_path: String,
    pub id: String,
    #[serde(default)]
    pub collection: Option<String>,
    #[serde(default)]
    pub datetime: Option<String>,
    #[serde(default)]
    pub bbox: Option<String>,
    #[serde(default)]
    pub geometry: Option<String>,
    #[serde(default)]
    pub assets_path: Option<String>,
    #[serde(default)]
    pub download_asset_keys: Vec<String>,
    #[serde(default)]
    pub cloud_cover: Option<String>,
    #[serde(default)]
    pub next_cursor_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaginationStyle {
    None,
    Cursor,
    StacToken,
    NextLink,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaginationSpec {
    pub style: PaginationStyle,
    #[serde(default)]
    pub cursor_param: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeclarativeCatalogManifest {
    pub schema_version: String,
    pub id: String,
    pub name: String,
    pub provider: String,
    pub domain: String,
    #[serde(default)]
    pub vertical_datum: Option<String>,
    pub license: String,
    #[serde(default)]
    pub description: Option<String>,
    pub protocol: CatalogProtocol,
    pub endpoint: EndpointSpec,
    pub auth: AuthSpec,
    pub query_policy: QueryPolicy,
    pub result_mapping: ResultMapping,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pagination: Option<PaginationSpec>,
    pub collections: Vec<String>,
}

impl DeclarativeCatalogManifest {
    /// Strict production validation (HTTPS-only, public hosts only).
    pub fn validate(&self) -> Result<(), DeclarativeCatalogError> {
        self.validate_with_options(false)
    }

    /// Validates all manifest invariants, optionally permitting loopback HTTP for offline tests.
    pub fn validate_with_options(
        &self,
        allow_loopback_http: bool,
    ) -> Result<(), DeclarativeCatalogError> {
        if self.schema_version != DECLARATIVE_CATALOG_SCHEMA_VERSION {
            return Err(DeclarativeCatalogError::InvalidManifest(format!(
                "unsupported schema_version '{}', expected '{}'",
                self.schema_version, DECLARATIVE_CATALOG_SCHEMA_VERSION
            )));
        }

        if !is_valid_plugin_id(&self.id) {
            return Err(DeclarativeCatalogError::InvalidManifest(format!(
                "invalid plugin id '{}': must match ^[a-z0-9][a-z0-9._-]{{1,63}}$ without '..'",
                self.id
            )));
        }

        validate_bounded_non_empty(&self.name, "name", MAX_NAME_LEN)?;
        validate_bounded_non_empty(&self.provider, "provider", MAX_PROVIDER_LEN)?;
        validate_bounded_non_empty(&self.domain, "domain", MAX_DOMAIN_LEN)?;
        validate_bounded_non_empty(&self.license, "license", MAX_LICENSE_LEN)?;

        if let Some(datum) = &self.vertical_datum {
            validate_bounded_non_empty(datum, "vertical_datum", MAX_VERTICAL_DATUM_LEN)?;
        }
        if let Some(desc) = &self.description {
            if desc.chars().count() > MAX_DESCRIPTION_LEN {
                return Err(DeclarativeCatalogError::InvalidManifest(format!(
                    "description exceeds maximum length of {MAX_DESCRIPTION_LEN} characters"
                )));
            }
        }

        if self.collections.is_empty() || self.collections.len() > MAX_COLLECTIONS {
            return Err(DeclarativeCatalogError::InvalidManifest(format!(
                "collections must contain between 1 and {MAX_COLLECTIONS} entries, got {}",
                self.collections.len()
            )));
        }
        let mut seen_collections = BTreeSet::new();
        for col in &self.collections {
            let trimmed = col.trim();
            if trimmed.is_empty() || col.chars().count() > MAX_COLLECTION_LEN {
                return Err(DeclarativeCatalogError::InvalidManifest(format!(
                    "collection identifier must be 1..={MAX_COLLECTION_LEN} characters"
                )));
            }
            if !seen_collections.insert(trimmed.to_owned()) {
                return Err(DeclarativeCatalogError::InvalidManifest(format!(
                    "duplicate collection identifier '{trimmed}'"
                )));
            }
        }

        if !self.query_policy.bbox_first {
            return Err(DeclarativeCatalogError::InvalidManifest(
                "query_policy.bbox_first must be true; raw multi-vertex polygons are never sent remotely".to_owned(),
            ));
        }
        if self.query_policy.max_limit == 0 || self.query_policy.max_limit > 1000 {
            return Err(DeclarativeCatalogError::InvalidManifest(format!(
                "query_policy.max_limit must be in 1..=1000, got {}",
                self.query_policy.max_limit
            )));
        }

        validate_result_mapping(&self.result_mapping)?;

        let base_url_len = self.endpoint.base_url.chars().count();
        if !(MIN_BASE_URL_LEN..=MAX_BASE_URL_LEN).contains(&base_url_len) {
            return Err(DeclarativeCatalogError::InvalidManifest(format!(
                "endpoint.base_url length must be in {MIN_BASE_URL_LEN}..={MAX_BASE_URL_LEN}"
            )));
        }

        if self.endpoint.allowed_hosts.len() > MAX_ALLOWED_HOSTS {
            return Err(DeclarativeCatalogError::InvalidManifest(format!(
                "endpoint.allowed_hosts exceeds maximum of {MAX_ALLOWED_HOSTS} entries"
            )));
        }
        let mut seen_hosts = BTreeSet::new();
        for host in &self.endpoint.allowed_hosts {
            let trimmed = host.trim();
            if trimmed.is_empty() || host.chars().count() > MAX_HOST_LEN {
                return Err(DeclarativeCatalogError::InvalidManifest(format!(
                    "endpoint.allowed_hosts entry must be 1..={MAX_HOST_LEN} characters"
                )));
            }
            if !seen_hosts.insert(trimmed.to_ascii_lowercase()) {
                return Err(DeclarativeCatalogError::InvalidManifest(format!(
                    "duplicate endpoint.allowed_hosts entry '{trimmed}'"
                )));
            }
        }

        // Validate endpoint URL (static check; live DNS check happens at request execution time).
        let parsed_base = security::validate_url(
            &self.endpoint.base_url,
            allow_loopback_http,
            &self.endpoint.allowed_hosts,
            false,
        )?;
        if parsed_base.query().is_some() || parsed_base.fragment().is_some() {
            return Err(DeclarativeCatalogError::InvalidManifest(
                "endpoint.base_url must not contain query parameters or fragments".to_owned(),
            ));
        }

        validate_static_headers(&self.endpoint.headers)?;
        validate_auth_spec(&self.auth)?;

        let mut search_path_placeholders = BTreeSet::new();
        if let Some(search_path) = &self.endpoint.search_path {
            if search_path.chars().count() > MAX_SEARCH_PATH_LEN {
                return Err(DeclarativeCatalogError::InvalidManifest(format!(
                    "endpoint.search_path exceeds maximum length of {MAX_SEARCH_PATH_LEN} characters"
                )));
            }
            validate_endpoint_relative_path(search_path, "endpoint.search_path")?;
            validate_template_placeholders(search_path, &mut search_path_placeholders)?;
        }
        let mut query_template_placeholders = BTreeSet::new();
        if let Some(query_template) = &self.endpoint.query_template {
            if query_template.chars().count() > MAX_QUERY_TEMPLATE_LEN {
                return Err(DeclarativeCatalogError::InvalidManifest(format!(
                    "endpoint.query_template exceeds maximum length of {MAX_QUERY_TEMPLATE_LEN} characters"
                )));
            }
            validate_endpoint_relative_path(query_template, "endpoint.query_template")?;
            validate_template_placeholders(query_template, &mut query_template_placeholders)?;
        }

        if self.protocol == CatalogProtocol::HttpJsonTemplate {
            let active_placeholders = if self
                .endpoint
                .query_template
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            {
                &query_template_placeholders
            } else if self
                .endpoint
                .search_path
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            {
                &search_path_placeholders
            } else {
                return Err(DeclarativeCatalogError::InvalidManifest(
                    "http_json_template protocol requires endpoint.query_template or endpoint.search_path"
                        .to_owned(),
                ));
            };
            for required in ["west", "south", "east", "north"] {
                if !active_placeholders.contains(required) {
                    return Err(DeclarativeCatalogError::InvalidManifest(format!(
                        "http_json_template must include bbox placeholder '{{{required}}}'"
                    )));
                }
            }
        }

        if let Some(pagination) = &self.pagination {
            if let Some(param) = &pagination.cursor_param {
                if param.trim().is_empty()
                    || param.chars().count() > MAX_CURSOR_PARAM_LEN
                    || param.bytes().any(|b| b.is_ascii_whitespace())
                {
                    return Err(DeclarativeCatalogError::InvalidManifest(format!(
                        "invalid pagination.cursor_param '{param}'"
                    )));
                }
            }
        }

        Ok(())
    }
}

fn validate_bounded_non_empty(
    value: &str,
    field: &str,
    max_len: usize,
) -> Result<(), DeclarativeCatalogError> {
    if value.trim().is_empty() {
        return Err(DeclarativeCatalogError::InvalidManifest(format!(
            "{field} must not be empty"
        )));
    }
    if value.chars().count() > max_len {
        return Err(DeclarativeCatalogError::InvalidManifest(format!(
            "{field} exceeds maximum length of {max_len} characters"
        )));
    }
    Ok(())
}

fn validate_result_mapping(mapping: &ResultMapping) -> Result<(), DeclarativeCatalogError> {
    validate_bounded_non_empty(
        &mapping.items_path,
        "result_mapping.items_path",
        MAX_MAPPING_PATH_LEN,
    )?;
    validate_bounded_non_empty(&mapping.id, "result_mapping.id", MAX_MAPPING_PATH_LEN)?;
    for (field, opt) in [
        ("result_mapping.collection", &mapping.collection),
        ("result_mapping.datetime", &mapping.datetime),
        ("result_mapping.bbox", &mapping.bbox),
        ("result_mapping.geometry", &mapping.geometry),
        ("result_mapping.assets_path", &mapping.assets_path),
        ("result_mapping.cloud_cover", &mapping.cloud_cover),
        ("result_mapping.next_cursor_path", &mapping.next_cursor_path),
    ] {
        if let Some(val) = opt {
            if val.chars().count() > MAX_MAPPING_PATH_LEN {
                return Err(DeclarativeCatalogError::InvalidManifest(format!(
                    "{field} exceeds maximum length of {MAX_MAPPING_PATH_LEN} characters"
                )));
            }
        }
    }
    if mapping.download_asset_keys.len() > MAX_DOWNLOAD_ASSET_KEYS {
        return Err(DeclarativeCatalogError::InvalidManifest(format!(
            "result_mapping.download_asset_keys exceeds maximum of {MAX_DOWNLOAD_ASSET_KEYS} entries"
        )));
    }
    for key in &mapping.download_asset_keys {
        if key.trim().is_empty() || key.chars().count() > MAX_DOWNLOAD_ASSET_KEY_LEN {
            return Err(DeclarativeCatalogError::InvalidManifest(format!(
                "result_mapping.download_asset_keys entry must be 1..={MAX_DOWNLOAD_ASSET_KEY_LEN} characters"
            )));
        }
    }
    Ok(())
}

/// Validates a relative `search_path` or `query_template` against path traversal (`..`),
/// backslashes, fragments (`#`), and scheme/authority injection.
pub fn validate_endpoint_relative_path(
    raw: &str,
    field: &str,
) -> Result<(), DeclarativeCatalogError> {
    if raw.contains('\r') || raw.contains('\n') {
        return Err(DeclarativeCatalogError::InvalidManifest(format!(
            "{field} must not contain CR/LF characters"
        )));
    }
    if raw.contains('\\') || raw.contains('#') {
        return Err(DeclarativeCatalogError::InvalidManifest(format!(
            "{field} must not contain '\\' or '#' characters"
        )));
    }
    let path_part = raw.split('?').next().unwrap_or(raw);
    if path_part.starts_with("//") || path_part.contains("://") {
        return Err(DeclarativeCatalogError::InvalidManifest(format!(
            "{field} must be a relative path without scheme or authority"
        )));
    }
    for segment in path_part.split('/') {
        let lower = segment.to_ascii_lowercase();
        if lower == ".."
            || lower == "%2e%2e"
            || lower == ".%2e"
            || lower == "%2e."
            || lower.contains("%5c")
        {
            return Err(DeclarativeCatalogError::InvalidManifest(format!(
                "{field} must not contain path traversal segments"
            )));
        }
    }
    Ok(())
}

pub fn is_valid_plugin_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() < 2 || bytes.len() > 64 {
        return false;
    }
    if id.contains("..") {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn is_valid_env_var_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.len() < 2 || bytes.len() > 64 {
        return false;
    }
    if !bytes[0].is_ascii_uppercase() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

fn validate_auth_spec(auth: &AuthSpec) -> Result<(), DeclarativeCatalogError> {
    match auth {
        AuthSpec::None => Ok(()),
        AuthSpec::BearerEnv { env_var } => {
            if !is_valid_env_var_name(env_var) {
                return Err(DeclarativeCatalogError::InvalidManifest(format!(
                    "invalid auth env_var '{env_var}': must match ^[A-Z][A-Z0-9_]{{1,63}}$"
                )));
            }
            Ok(())
        }
        AuthSpec::HeaderEnv {
            header_name,
            env_var,
            prefix,
        } => {
            if !is_valid_env_var_name(env_var) {
                return Err(DeclarativeCatalogError::InvalidManifest(format!(
                    "invalid auth env_var '{env_var}': must match ^[A-Z][A-Z0-9_]{{1,63}}$"
                )));
            }
            if !is_valid_header_token(header_name) {
                return Err(DeclarativeCatalogError::InvalidManifest(format!(
                    "invalid auth header_name '{header_name}'"
                )));
            }
            if let Some(p) = prefix {
                if p.contains('\r') || p.contains('\n') {
                    return Err(DeclarativeCatalogError::InvalidManifest(
                        "auth header prefix must not contain CR/LF".to_owned(),
                    ));
                }
                if p.chars().count() > MAX_AUTH_PREFIX_LEN {
                    return Err(DeclarativeCatalogError::InvalidManifest(format!(
                        "auth header prefix exceeds maximum length of {MAX_AUTH_PREFIX_LEN} characters"
                    )));
                }
            }
            Ok(())
        }
        AuthSpec::QueryParamEnv {
            param_name,
            env_var,
        } => {
            if !is_valid_env_var_name(env_var) {
                return Err(DeclarativeCatalogError::InvalidManifest(format!(
                    "invalid auth env_var '{env_var}': must match ^[A-Z][A-Z0-9_]{{1,63}}$"
                )));
            }
            if param_name.trim().is_empty()
                || param_name.chars().count() > MAX_AUTH_PARAM_NAME_LEN
                || param_name
                    .bytes()
                    .any(|b| b.is_ascii_whitespace() || matches!(b, b'&' | b'=' | b'#' | b'?'))
            {
                return Err(DeclarativeCatalogError::InvalidManifest(format!(
                    "invalid auth param_name '{param_name}'"
                )));
            }
            Ok(())
        }
    }
}

fn is_valid_header_token(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return false;
    }
    trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn validate_static_headers(
    headers: &BTreeMap<String, String>,
) -> Result<(), DeclarativeCatalogError> {
    const FORBIDDEN_STATIC_HEADERS: &[&str] = &[
        "authorization",
        "proxy-authorization",
        "cookie",
        "x-api-key",
        "api-key",
    ];
    for (name, value) in headers {
        if !is_valid_header_token(name) {
            return Err(DeclarativeCatalogError::InvalidManifest(format!(
                "invalid static header name '{name}'"
            )));
        }
        if value.contains('\r') || value.contains('\n') {
            return Err(DeclarativeCatalogError::InvalidManifest(format!(
                "static header '{name}' value must not contain CR/LF"
            )));
        }
        if value.chars().count() > MAX_STATIC_HEADER_VALUE_LEN {
            return Err(DeclarativeCatalogError::InvalidManifest(format!(
                "static header '{name}' value exceeds maximum length of {MAX_STATIC_HEADER_VALUE_LEN} characters"
            )));
        }
        if FORBIDDEN_STATIC_HEADERS
            .iter()
            .any(|forbidden| name.eq_ignore_ascii_case(forbidden))
        {
            return Err(DeclarativeCatalogError::InvalidManifest(format!(
                "static header '{name}' is forbidden; use auth.*_env instead of plaintext secrets"
            )));
        }
    }
    Ok(())
}

pub fn validate_template_placeholders(
    template: &str,
    found: &mut BTreeSet<String>,
) -> Result<(), DeclarativeCatalogError> {
    if template.contains('\r') || template.contains('\n') {
        return Err(DeclarativeCatalogError::InvalidManifest(
            "endpoint template must not contain CR/LF characters".to_owned(),
        ));
    }
    let bytes = template.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() && bytes[end] != b'}' {
                    if bytes[end] == b'{' {
                        return Err(DeclarativeCatalogError::InvalidManifest(format!(
                            "nested '{{' in template '{template}'"
                        )));
                    }
                    end += 1;
                }
                if end >= bytes.len() {
                    return Err(DeclarativeCatalogError::InvalidManifest(format!(
                        "unclosed '{{' in template '{template}'"
                    )));
                }
                let placeholder = &template[start..end];
                if !ALLOWED_TEMPLATE_PLACEHOLDERS.contains(&placeholder) {
                    return Err(DeclarativeCatalogError::InvalidManifest(format!(
                        "disallowed template placeholder '{{{placeholder}}}'"
                    )));
                }
                found.insert(placeholder.to_owned());
                i = end + 1;
            }
            b'}' => {
                return Err(DeclarativeCatalogError::InvalidManifest(format!(
                    "unmatched '}}' in template '{template}'"
                )));
            }
            _ => {
                i += 1;
            }
        }
    }
    Ok(())
}

/// Safely extracts a nested JSON value using either a JSON Pointer (`/a/b/0`)
/// or a dotted path (`properties.eo:cloud_cover`).
pub fn extract_json_value<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('/') {
        return root.pointer(trimmed);
    }
    let mut current = root;
    for segment in trimmed.split('.') {
        if segment.is_empty() {
            return None;
        }
        match current {
            Value::Object(map) => {
                current = map.get(segment)?;
            }
            Value::Array(items) => {
                let idx = segment.parse::<usize>().ok()?;
                current = items.get(idx)?;
            }
            _ => return None,
        }
    }
    Some(current)
}
