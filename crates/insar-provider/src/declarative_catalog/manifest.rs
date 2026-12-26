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
    #[serde(default)]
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

        if self.name.trim().is_empty() {
            return Err(DeclarativeCatalogError::InvalidManifest(
                "name must not be empty".to_owned(),
            ));
        }
        if self.provider.trim().is_empty() {
            return Err(DeclarativeCatalogError::InvalidManifest(
                "provider must not be empty".to_owned(),
            ));
        }
        if self.domain.trim().is_empty() {
            return Err(DeclarativeCatalogError::InvalidManifest(
                "domain must not be empty".to_owned(),
            ));
        }
        if self.license.trim().is_empty() {
            return Err(DeclarativeCatalogError::InvalidManifest(
                "license must not be empty".to_owned(),
            ));
        }
        if let Some(datum) = &self.vertical_datum {
            if datum.trim().is_empty() {
                return Err(DeclarativeCatalogError::InvalidManifest(
                    "vertical_datum, when present, must not be empty".to_owned(),
                ));
            }
        }

        if self.collections.is_empty() {
            return Err(DeclarativeCatalogError::InvalidManifest(
                "collections must contain at least one collection identifier".to_owned(),
            ));
        }
        let mut seen_collections = BTreeSet::new();
        for col in &self.collections {
            let trimmed = col.trim();
            if trimmed.is_empty() {
                return Err(DeclarativeCatalogError::InvalidManifest(
                    "collections must not contain empty entries".to_owned(),
                ));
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

        if self.result_mapping.items_path.trim().is_empty() {
            return Err(DeclarativeCatalogError::InvalidManifest(
                "result_mapping.items_path must not be empty".to_owned(),
            ));
        }
        if self.result_mapping.id.trim().is_empty() {
            return Err(DeclarativeCatalogError::InvalidManifest(
                "result_mapping.id must not be empty".to_owned(),
            ));
        }

        // Validate endpoint URL (static check; live DNS check happens at request execution time).
        security::validate_url(
            &self.endpoint.base_url,
            allow_loopback_http,
            &self.endpoint.allowed_hosts,
            false,
        )?;

        validate_static_headers(&self.endpoint.headers)?;
        validate_auth_spec(&self.auth)?;

        let mut found_placeholders = BTreeSet::new();
        if let Some(search_path) = &self.endpoint.search_path {
            validate_template_placeholders(search_path, &mut found_placeholders)?;
        }
        if let Some(query_template) = &self.endpoint.query_template {
            validate_template_placeholders(query_template, &mut found_placeholders)?;
        }

        if self.protocol == CatalogProtocol::HttpJsonTemplate {
            let has_template = self
                .endpoint
                .query_template
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
                || self
                    .endpoint
                    .search_path
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty());
            if !has_template {
                return Err(DeclarativeCatalogError::InvalidManifest(
                    "http_json_template protocol requires endpoint.query_template or endpoint.search_path"
                        .to_owned(),
                ));
            }
            for required in ["west", "south", "east", "north"] {
                if !found_placeholders.contains(required) {
                    return Err(DeclarativeCatalogError::InvalidManifest(format!(
                        "http_json_template must include bbox placeholder '{{{required}}}'"
                    )));
                }
            }
        }

        if let Some(pagination) = &self.pagination {
            if let Some(param) = &pagination.cursor_param {
                if param.trim().is_empty() || param.bytes().any(|b| b.is_ascii_whitespace()) {
                    return Err(DeclarativeCatalogError::InvalidManifest(format!(
                        "invalid pagination.cursor_param '{param}'"
                    )));
                }
            }
        }

        Ok(())
    }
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
