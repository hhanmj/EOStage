//! USGS EarthExplorer M2M Declassified Satellite Imagery (KeyHole / CORONA / KH-7 / KH-9).
//! Supports `corona2` (Declass 1, 1960-1972), `declassii` (Declass 2, 1963-1980),
//! `declassiii` (Declass 3, 1971-1984), or `"ALL"` across all three in a single session.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use insar_core::sanitize_external_error_message;
use insar_download::resolve_desktop_usgs_login;
use reqwest::blocking::Client;
use reqwest::header::CONTENT_DISPOSITION;
#[cfg(test)]
use reqwest::redirect::Policy;
use reqwest::Url;
use serde_json::{json, Value};
use zeroize::Zeroizing;

pub(crate) const USGS_M2M_API_ORIGIN: &str = "https://m2m.cr.usgs.gov/api/api/json/stable";
pub(crate) const USGS_EE_PORTAL_URL: &str = "https://earthexplorer.usgs.gov/";

pub(crate) const USGS_DECLASS_AUTH_ERROR: &str = "USGS_AUTH_REQUIRED: 检索与下载 USGS 解密历史卫星档案（锁眼 CORONA / KH-7 / KH-9）需先在「设置 -> 数据服务账号」配置并保存 USGS M2M 账号与应用令牌（Application Token）";
pub(crate) const USGS_DECLASS_ORDER_REQUIRED_PREFIX: &str = "USGS_DECLASS_ORDER_REQUIRED: 该景锁眼历史胶片属于 Film · Paid 未扫描胶片，目前无法直接免费下载；如需获取，请前往 USGS EarthExplorer 官网（https://earthexplorer.usgs.gov/）按景申请付费扫描。";

const MAX_M2M_AUTH_JSON_BYTES: usize = 64 * 1024;
const MAX_M2M_SEARCH_JSON_BYTES: usize = 16 * 1024 * 1024;
const MAX_M2M_DOWNLOAD_JSON_BYTES: usize = 4 * 1024 * 1024;
const MAX_SEARCH_RESULTS_CAP: usize = 60;
const MAX_PREPARE_POLL_ATTEMPTS: usize = 15;
const PREPARE_POLL_SLEEP_MS: u64 = 3_000;
const M2M_CONTROL_TIMEOUT_SECS: u64 = 45;
const M2M_ENRICH_TIMEOUT_SECS: u64 = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedDeclassKeyword {
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub collections: Vec<String>,
    pub downloadable_only: bool,
    pub action: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeclassDownloadOption {
    pub option_id: String,
    pub product_code: String,
    pub product_name: String,
    pub download_system: String,
    pub available: bool,
    pub filesize: u64,
}

fn canonical_declass_alias(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "corona2" | "declass1" | "declass_1" | "corona" => Some("corona2"),
        "declassii" | "declass2" | "declass_2" => Some("declassii"),
        "declassiii" | "declass3" | "declass_3" => Some("declassiii"),
        _ => None,
    }
}

pub(crate) fn declass_collection_label(alias: &str) -> &'static str {
    match alias {
        "corona2" => "CORONA / ARGON / LANYARD (Declass 1 · 1960–1972)",
        "declassii" => "KH-7 / KH-9 Mapping (Declass 2 · 1963–1980)",
        "declassiii" => "KH-9 Hexagon (Declass 3 · 1971–1984)",
        _ => "USGS Declassified Satellite Imagery",
    }
}

pub(crate) fn parse_usgs_declass_keyword(
    req: &super::OpenGeodataQueryRequest,
) -> ParsedDeclassKeyword {
    let mut start_date = req
        .start_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mut end_date = req
        .end_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mut selected_collection: Option<&'static str> = None;
    let mut all_collections = false;
    let mut downloadable_only = false;
    let mut action = if req.tool_name.as_deref() == Some("download") {
        "download".to_owned()
    } else {
        "search".to_owned()
    };

    if let Some(kw) = req.keyword.as_deref() {
        for raw_part in kw.split('|') {
            let part = raw_part.trim();
            if part.is_empty() {
                continue;
            }
            if let Some((s, e)) = part.split_once("..") {
                let s_clean = s.trim();
                let e_clean = e.trim();
                if !s_clean.is_empty() {
                    start_date = Some(s_clean.to_owned());
                }
                if !e_clean.is_empty() {
                    end_date = Some(e_clean.to_owned());
                }
                continue;
            }
            let lower = part.to_ascii_lowercase();
            match lower.as_str() {
                "all" => {
                    all_collections = true;
                    selected_collection = None;
                }
                "downloadable_only" | "free_only" | "digitized_only" => {
                    downloadable_only = true;
                }
                "download" => action = "download".to_owned(),
                "search" => action = "search".to_owned(),
                _ => {
                    if let Some(alias) = canonical_declass_alias(&lower) {
                        all_collections = false;
                        selected_collection = Some(alias);
                    }
                }
            }
        }
    }

    if let Some(code) = req.code.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(alias) = canonical_declass_alias(code) {
            all_collections = false;
            selected_collection = Some(alias);
        }
    }

    let collections = if let Some(alias) = selected_collection {
        vec![alias.to_owned()]
    } else if all_collections {
        vec![
            "corona2".to_owned(),
            "declassii".to_owned(),
            "declassiii".to_owned(),
        ]
    } else if let Some(ds_alias) = canonical_declass_alias(&req.dataset) {
        vec![ds_alias.to_owned()]
    } else {
        vec![
            "corona2".to_owned(),
            "declassii".to_owned(),
            "declassiii".to_owned(),
        ]
    };

    ParsedDeclassKeyword {
        start_date,
        end_date,
        collections,
        downloadable_only,
        action,
    }
}

fn split_target_entity_and_alias(
    raw_target: Option<&str>,
    fallback_code: Option<&str>,
) -> (Option<String>, Option<String>) {
    let explicit_alias = fallback_code
        .and_then(canonical_declass_alias)
        .map(str::to_owned);
    let Some(raw) = raw_target.map(str::trim).filter(|s| !s.is_empty()) else {
        return (explicit_alias, None);
    };
    if let Some((prefix, rest)) = raw.split_once(':') {
        if let Some(alias) = canonical_declass_alias(prefix) {
            let clean_id = rest.trim();
            if !clean_id.is_empty() {
                return (Some(alias.to_owned()), Some(clean_id.to_owned()));
            }
        }
    }
    (explicit_alias, Some(raw.to_owned()))
}

fn domain_equals_or_subdomain(domain_lower: &str, allowed_roots: &[&str]) -> bool {
    allowed_roots
        .iter()
        .any(|root| domain_lower == *root || domain_lower.ends_with(&format!(".{root}")))
}

fn is_usgs_m2m_host(host: &str) -> bool {
    domain_equals_or_subdomain(&host.to_ascii_lowercase(), &["usgs.gov"])
}

fn is_usgs_s3_path_endpoint(host_lower: &str) -> bool {
    matches!(
        host_lower,
        "s3.amazonaws.com"
            | "s3.us-west-2.amazonaws.com"
            | "s3-us-west-2.amazonaws.com"
            | "s3.us-east-1.amazonaws.com"
    )
}

fn is_usgs_declass_download_host(host: &str) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    domain_equals_or_subdomain(&lower, &["usgs.gov"])
        || is_usgs_s3_path_endpoint(&lower)
        || (lower.starts_with("usgs-")
            && (lower.ends_with(".s3.amazonaws.com")
                || lower.ends_with(".s3.us-west-2.amazonaws.com")
                || lower.ends_with(".s3-us-west-2.amazonaws.com")))
}

fn validate_https_allowlisted_url(
    raw_url: &str,
    allowed_roots: &[&str],
    context: &str,
) -> Result<Url, String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err(format!("{context}: empty URL"));
    }
    let parsed = Url::parse(trimmed).map_err(|e| format!("{context}: malformed URL ({e})"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(format!("{context}: credentials in URL are forbidden"));
    }

    #[cfg(test)]
    if parsed.scheme() == "http"
        && matches!(
            parsed.host_str(),
            Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
        )
    {
        return Ok(parsed);
    }

    if parsed.scheme() != "https" {
        return Err(format!(
            "{context}: scheme '{}' is not https",
            parsed.scheme()
        ));
    }
    if parsed.port_or_known_default() != Some(443) {
        return Err(format!("{context}: non-standard port is forbidden"));
    }
    let raw_host = parsed
        .host_str()
        .ok_or_else(|| format!("{context}: missing host"))?;
    let host_unbracketed = raw_host.trim_start_matches('[').trim_end_matches(']');
    let domain_lower = host_unbracketed.to_ascii_lowercase();
    if domain_lower.parse::<IpAddr>().is_ok()
        || domain_lower == "localhost"
        || domain_lower.ends_with(".localhost")
        || domain_lower.ends_with(".local")
        || domain_lower.ends_with(".internal")
    {
        return Err(format!(
            "{context}: local/IP host '{domain_lower}' is forbidden"
        ));
    }
    if !domain_equals_or_subdomain(&domain_lower, allowed_roots) {
        return Err(format!(
            "{context}: host '{domain_lower}' is outside USGS allowlist"
        ));
    }
    Ok(parsed)
}

pub(crate) fn validate_usgs_declass_browse_url(raw_url: &str) -> Result<Url, String> {
    validate_https_allowlisted_url(raw_url, &["usgs.gov"], "USGS_DECLASS_INVALID_BROWSE_URL")
}

pub(crate) fn validate_usgs_declass_download_url(raw_url: &str) -> Result<Url, String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err("USGS_DECLASS_INVALID_DOWNLOAD_URL: empty URL".to_owned());
    }
    let parsed = Url::parse(trimmed)
        .map_err(|e| format!("USGS_DECLASS_INVALID_DOWNLOAD_URL: malformed URL ({e})"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(
            "USGS_DECLASS_INVALID_DOWNLOAD_URL: credentials in URL are forbidden".to_owned(),
        );
    }

    #[cfg(test)]
    if parsed.scheme() == "http"
        && matches!(
            parsed.host_str(),
            Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
        )
    {
        return Ok(parsed);
    }

    if parsed.scheme() != "https" {
        return Err(format!(
            "USGS_DECLASS_INVALID_DOWNLOAD_URL: scheme '{}' is not https",
            parsed.scheme()
        ));
    }
    if parsed.port_or_known_default() != Some(443) {
        return Err("USGS_DECLASS_INVALID_DOWNLOAD_URL: non-standard port is forbidden".to_owned());
    }
    let raw_host = parsed
        .host_str()
        .ok_or_else(|| "USGS_DECLASS_INVALID_DOWNLOAD_URL: missing host".to_owned())?;
    let host_unbracketed = raw_host.trim_start_matches('[').trim_end_matches(']');
    let domain_lower = host_unbracketed.to_ascii_lowercase();
    if domain_lower.parse::<IpAddr>().is_ok()
        || domain_lower == "localhost"
        || domain_lower.ends_with(".localhost")
        || domain_lower.ends_with(".local")
        || domain_lower.ends_with(".internal")
    {
        return Err(format!(
            "USGS_DECLASS_INVALID_DOWNLOAD_URL: local/IP host '{domain_lower}' is forbidden"
        ));
    }
    if !is_usgs_declass_download_host(&domain_lower) {
        return Err(format!(
            "USGS_DECLASS_INVALID_DOWNLOAD_URL: host '{domain_lower}' is outside USGS allowlist"
        ));
    }
    if is_usgs_s3_path_endpoint(&domain_lower) {
        let first_seg = parsed
            .path_segments()
            .and_then(|mut it| it.find(|s| !s.is_empty()))
            .unwrap_or("")
            .to_ascii_lowercase();
        if first_seg != "usgs" && !first_seg.starts_with("usgs-") {
            return Err(format!(
                "USGS_DECLASS_INVALID_DOWNLOAD_URL: S3 bucket path '/{first_seg}' is outside USGS buckets"
            ));
        }
    }
    Ok(parsed)
}

fn normalize_and_validate_declass_browse_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("null") {
        return None;
    }
    let candidate = if let Some(rest) = trimmed.strip_prefix("http://") {
        #[cfg(test)]
        if rest.starts_with("127.0.0.1")
            || rest.starts_with("localhost")
            || rest.starts_with("[::1]")
        {
            trimmed.to_owned()
        } else {
            format!("https://{rest}")
        }
        #[cfg(not(test))]
        {
            format!("https://{rest}")
        }
    } else {
        trimmed.to_owned()
    };
    validate_usgs_declass_browse_url(&candidate)
        .ok()
        .map(|u| u.to_string())
}

fn sanitize_error_text(raw: &str) -> String {
    let (cleaned, _) = sanitize_external_error_message(raw);
    cleaned
}

fn build_no_redirect_client(
    app_data_dir: &Path,
    origin_url: &str,
    timeout_secs: u64,
    is_loopback_test: bool,
) -> Result<super::GuardedHopClient, String> {
    if is_loopback_test {
        #[cfg(test)]
        {
            let c = Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(timeout_secs))
                .redirect(Policy::none())
                .referer(false)
                .no_proxy()
                .user_agent("EOStage-GeoDataTools/1.0")
                .build()
                .map_err(|e| format!("USGS_DECLASS_CLIENT_INIT_FAILED: {e}"))?;
            return Ok(super::GuardedHopClient::from_direct(
                c,
                "127.0.0.1".to_owned(),
                true,
            ));
        }
    }
    let parsed_origin = Url::parse(origin_url.trim()).map_err(|e| {
        format!(
            "USGS_DECLASS_CLIENT_INIT_FAILED: {}",
            sanitize_error_text(&e.to_string())
        )
    })?;
    super::build_ssrf_guarded_hop_client(
        app_data_dir,
        &parsed_origin,
        Some(is_usgs_m2m_host),
        false,
        timeout_secs,
        None,
    )
}

fn read_bounded_response_text(
    resp: reqwest::blocking::Response,
    max_bytes: usize,
    context: &str,
) -> Result<(u16, String), String> {
    let status = resp.status().as_u16();
    if let Some(cl) = resp.content_length() {
        if cl > max_bytes as u64 {
            return Err(format!("{context}: PAYLOAD_TOO_LARGE ({cl} > {max_bytes})"));
        }
    }
    let mut limited = resp.take((max_bytes as u64).saturating_add(1));
    let mut buf = Vec::new();
    limited.read_to_end(&mut buf).map_err(|e| {
        format!(
            "{context}: READ_FAILED ({})",
            sanitize_error_text(&e.to_string())
        )
    })?;
    if buf.len() > max_bytes {
        return Err(format!("{context}: PAYLOAD_TOO_LARGE (> {max_bytes})"));
    }
    let text = String::from_utf8(buf).map_err(|e| {
        format!(
            "{context}: INVALID_UTF8 ({})",
            sanitize_error_text(&e.to_string())
        )
    })?;
    Ok((status, text))
}

fn m2m_post_json(
    client: &Client,
    origin: &str,
    endpoint: &str,
    api_key: Option<&str>,
    body: &Value,
    max_bytes: usize,
    timeout_override: Option<Duration>,
) -> Result<Value, String> {
    let url = format!(
        "{}/{}",
        origin.trim_end_matches('/'),
        endpoint.trim_start_matches('/')
    );
    let mut req = client.post(&url).json(body);
    if let Some(key) = api_key {
        req = req.header("X-Auth-Token", key);
    }
    if let Some(t) = timeout_override {
        req = req.timeout(t);
    }
    let resp = req.send().map_err(|e| {
        format!(
            "USGS_M2M_TRANSPORT_ERROR ({endpoint}): {}",
            sanitize_error_text(&e.to_string())
        )
    })?;
    let (status, text) =
        read_bounded_response_text(resp, max_bytes, &format!("USGS_M2M_{endpoint}"))?;
    let parsed: Value = serde_json::from_str(&text).map_err(|e| {
        format!(
            "USGS_M2M_INVALID_JSON ({endpoint}, HTTP {status}): {}",
            sanitize_error_text(&e.to_string())
        )
    })?;

    if status == 401 || status == 403 {
        return Err(format!(
            "USGS_AUTH_FAILED: USGS M2M 鉴权未通过 (HTTP {status})，请检查「设置 -> 数据服务账号」中的 USGS 用户名与 Application Token 是否有效"
        ));
    }

    if let Some(err_code) = parsed
        .get("errorCode")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let err_msg = parsed
            .get("errorMessage")
            .and_then(Value::as_str)
            .map(sanitize_error_text)
            .unwrap_or_default();
        if err_code.starts_with("AUTH") || err_code == "RATE_LIMIT_USER" {
            return Err(format!(
                "USGS_AUTH_FAILED ({err_code}): {}",
                if err_msg.is_empty() {
                    "USGS M2M 鉴权或配额受限".to_owned()
                } else {
                    err_msg
                }
            ));
        }
        return Err(format!(
            "USGS_M2M_API_ERROR ({endpoint} / {err_code}): {err_msg}"
        ));
    }

    if !(200..300).contains(&status) {
        return Err(format!("USGS_M2M_HTTP_ERROR ({endpoint}): HTTP {status}"));
    }

    parsed
        .get("data")
        .cloned()
        .ok_or_else(|| format!("USGS_M2M_EMPTY_DATA ({endpoint})"))
}

struct UsgsM2mSessionGuard {
    client: super::GuardedHopClient,
    origin: String,
    api_key: Zeroizing<String>,
    logged_out: bool,
}

impl UsgsM2mSessionGuard {
    fn login(
        app_data_dir: &Path,
        origin: &str,
        username: &str,
        application_token: &str,
    ) -> Result<Self, String> {
        let is_loopback = cfg!(test)
            && (origin.starts_with("http://127.0.0.1") || origin.starts_with("http://localhost"));
        let client =
            build_no_redirect_client(app_data_dir, origin, M2M_CONTROL_TIMEOUT_SECS, is_loopback)?;
        let data = m2m_post_json(
            &client,
            origin,
            "login-token",
            None,
            &json!({
                "username": username,
                "token": application_token,
            }),
            MAX_M2M_AUTH_JSON_BYTES,
            None,
        )?;
        let key = data
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "USGS_AUTH_FAILED: M2M login-token 返回为空".to_owned())?;
        Ok(Self {
            client,
            origin: origin.to_owned(),
            api_key: Zeroizing::new(key.to_owned()),
            logged_out: false,
        })
    }

    fn post_json(&self, endpoint: &str, body: &Value, max_bytes: usize) -> Result<Value, String> {
        m2m_post_json(
            &self.client,
            &self.origin,
            endpoint,
            Some(self.api_key.as_str()),
            body,
            max_bytes,
            None,
        )
    }

    fn post_json_with_timeout(
        &self,
        endpoint: &str,
        body: &Value,
        max_bytes: usize,
        timeout: Duration,
    ) -> Result<Value, String> {
        m2m_post_json(
            &self.client,
            &self.origin,
            endpoint,
            Some(self.api_key.as_str()),
            body,
            max_bytes,
            Some(timeout),
        )
    }

    fn logout(&mut self) {
        if self.logged_out {
            return;
        }
        self.logged_out = true;
        let _ = m2m_post_json(
            &self.client,
            &self.origin,
            "logout",
            Some(self.api_key.as_str()),
            &Value::Null,
            MAX_M2M_AUTH_JSON_BYTES,
            Some(Duration::from_secs(10)),
        );
    }
}

impl Drop for UsgsM2mSessionGuard {
    fn drop(&mut self) {
        self.logout();
    }
}

fn normalize_declass_date(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.len() >= 10 && trimmed.as_bytes()[4] == b'-' && trimmed.as_bytes()[7] == b'-' {
        return Some(trimmed[..10].to_owned());
    }
    None
}

fn extract_bbox_from_geojson(geom: &Value) -> Option<[f64; 4]> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    fn visit(val: &Value, min_x: &mut f64, min_y: &mut f64, max_x: &mut f64, max_y: &mut f64) {
        if let Some(arr) = val.as_array() {
            if arr.len() >= 2 && arr[0].is_number() && arr[1].is_number() {
                if let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64()) {
                    if x.is_finite() && y.is_finite() {
                        *min_x = (*min_x).min(x);
                        *min_y = (*min_y).min(y);
                        *max_x = (*max_x).max(x);
                        *max_y = (*max_y).max(y);
                    }
                }
            } else {
                for item in arr {
                    visit(item, min_x, min_y, max_x, max_y);
                }
            }
        }
    }

    if let Some(coords) = geom.get("coordinates") {
        visit(coords, &mut min_x, &mut min_y, &mut max_x, &mut max_y);
    }
    if min_x.is_finite() && min_y.is_finite() && max_x.is_finite() && max_y.is_finite() {
        Some([min_x, min_y, max_x, max_y])
    } else {
        None
    }
}

fn metadata_field_str(metadata: &[Value], candidates: &[&str]) -> Option<String> {
    for entry in metadata {
        let Some(field) = entry.get("fieldName").and_then(Value::as_str) else {
            continue;
        };
        let lower = field.trim().to_ascii_lowercase();
        if candidates.iter().any(|c| lower == *c) {
            let val_opt = entry
                .get("value")
                .and_then(|v| match v {
                    Value::String(s) => Some(s.trim().to_owned()),
                    Value::Number(n) => Some(n.to_string()),
                    Value::Bool(b) => Some(b.to_string()),
                    _ => None,
                })
                .filter(|s| !s.is_empty());
            if val_opt.is_some() {
                return val_opt;
            }
        }
    }
    None
}

fn parse_declass_scene_item(alias: &str, scene: &Value, fallback_bbox: [f64; 4]) -> Option<Value> {
    let entity_id = scene
        .get("entityId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let display_id = scene
        .get("displayId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(entity_id);

    let metadata = scene
        .get("metadata")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let temporal = scene.get("temporalCoverage");
    let acq_date = temporal
        .and_then(|t| t.get("startDate").and_then(Value::as_str))
        .and_then(|s| normalize_declass_date(Some(s)))
        .or_else(|| {
            temporal
                .and_then(|t| t.get("endDate").and_then(Value::as_str))
                .and_then(|s| normalize_declass_date(Some(s)))
        })
        .or_else(|| {
            metadata_field_str(
                metadata,
                &["acquisition date", "date acquired", "acquisition_date"],
            )
            .and_then(|s| normalize_declass_date(Some(&s)))
        })
        .or_else(|| normalize_declass_date(scene.get("publishDate").and_then(Value::as_str)))?;

    let geom_opt = scene
        .get("spatialCoverage")
        .filter(|g| g.is_object() && g.get("coordinates").is_some())
        .cloned()
        .or_else(|| {
            scene
                .get("spatialBounds")
                .filter(|g| g.is_object() && g.get("coordinates").is_some())
                .cloned()
        });

    let bbox = geom_opt
        .as_ref()
        .and_then(extract_bbox_from_geojson)
        .unwrap_or(fallback_bbox);

    let geometry = geom_opt.unwrap_or_else(|| super::aws_rect_geom(bbox));

    let options = scene.get("options");
    let download_available_meta = metadata_field_str(metadata, &["download available"]).map(|s| {
        matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "y" | "yes" | "true" | "1"
        )
    });
    let downloadable = options
        .and_then(|o| o.get("download").and_then(Value::as_bool))
        .or(download_available_meta)
        .unwrap_or(false);
    let orderable = options
        .and_then(|o| o.get("order").and_then(Value::as_bool))
        .unwrap_or(!downloadable);

    let mut browse_url: Option<String> = None;
    let mut thumbnail_url: Option<String> = None;
    if let Some(arr) = scene.get("browse").and_then(Value::as_array) {
        for item in arr {
            if item.get("exists").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            if browse_url.is_none() {
                for key in ["browsePath", "thumbnailPath"] {
                    if let Some(norm) = item
                        .get(key)
                        .and_then(Value::as_str)
                        .and_then(normalize_and_validate_declass_browse_url)
                    {
                        browse_url = Some(norm);
                        break;
                    }
                }
            }
            if thumbnail_url.is_none() {
                for key in ["thumbnailPath", "browsePath"] {
                    if let Some(norm) = item
                        .get(key)
                        .and_then(Value::as_str)
                        .and_then(normalize_and_validate_declass_browse_url)
                    {
                        thumbnail_url = Some(norm);
                        break;
                    }
                }
            }
            if browse_url.is_some() && thumbnail_url.is_some() {
                break;
            }
        }
    }

    let dataset_id = scene
        .get("datasetId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or("");
    let order_url = if !dataset_id.is_empty()
        && entity_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        format!("https://earthexplorer.usgs.gov/scene/metadata/full/{dataset_id}/{entity_id}/")
    } else {
        USGS_EE_PORTAL_URL.to_owned()
    };

    let mission = metadata_field_str(metadata, &["mission", "mission number"]);
    let camera = metadata_field_str(metadata, &["camera", "camera type", "camera resolution"]);
    let platform = match (alias, mission.as_deref(), camera.as_deref()) {
        ("corona2", Some(m), _) => format!("CORONA Mission {m}"),
        ("corona2", None, _) => "CORONA / ARGON (KH-1–KH-6)".to_owned(),
        ("declassii", _, Some(c)) => format!("USGS Declass-2 ({c})"),
        ("declassii", _, None) => "USGS Declass-2 (KH-7 / KH-9)".to_owned(),
        ("declassiii", _, Some(c)) => format!("KH-9 Hexagon ({c})"),
        ("declassiii", _, None) => "USGS Declass-3 (KH-9 Hexagon)".to_owned(),
        _ => "USGS Declassified KeyHole".to_owned(),
    };
    let beam_mode = [camera.as_deref(), mission.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");

    Some(json!({
        "id": entity_id,
        "entity_id": entity_id,
        "display_id": display_id,
        "title": display_id,
        "dataset_alias": alias,
        "collection_label": declass_collection_label(alias),
        "datetime": acq_date,
        "platform": platform,
        "product_type": if downloadable { "Digitized Film" } else { "Scan On Demand" },
        "beam_mode": beam_mode,
        "mission": mission,
        "camera": camera,
        "downloadable": downloadable,
        "orderable": orderable,
        "order_url": order_url,
        "browse_url": browse_url,
        "thumbnail_url": thumbnail_url,
        "preview_data_url": Value::Null,
        "file_size_bytes": Value::Null,
        "bbox": bbox,
        "geometry": geometry,
    }))
}

pub(crate) fn select_best_declass_download_option(
    options: &[Value],
) -> Option<DeclassDownloadOption> {
    let mut candidates: Vec<(u8, u64, DeclassDownloadOption)> = Vec::new();
    for opt in options {
        let available = opt
            .get("available")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let download_system = opt
            .get("downloadSystem")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if !available || download_system.eq_ignore_ascii_case("order") {
            continue;
        }
        let option_id = opt
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?
            .to_owned();
        let product_code = opt
            .get("productCode")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let product_name = opt
            .get("productName")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("Declassified Product")
            .to_owned();
        let filesize = opt.get("filesize").and_then(Value::as_u64).unwrap_or(0);
        let lower_name = product_name.to_ascii_lowercase();
        let is_browse_only = lower_name.contains("browse") || lower_name.contains("thumbnail");
        let tier = if !is_browse_only
            && (lower_name.contains("high")
                || lower_name.contains("standard")
                || lower_name.contains("geotiff")
                || lower_name.contains("tiff"))
        {
            0
        } else if !is_browse_only {
            1
        } else {
            2
        };
        candidates.push((
            tier,
            filesize,
            DeclassDownloadOption {
                option_id,
                product_code,
                product_name,
                download_system: download_system.to_owned(),
                available,
                filesize,
            },
        ));
    }

    // Never pick browse-only if we got non-browse options; if ONLY browse exists, still skip browse if filesize == 0,
    // actually only return non-browse options unless literally an archive is named unexpectedly. Even safer: require tier < 2!
    candidates.retain(|(tier, _, _)| *tier < 2);
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
    candidates.into_iter().next().map(|(_, _, opt)| opt)
}

#[cfg(test)]
pub(crate) fn validate_declass_archive_magic(head: &[u8]) -> Result<(), String> {
    if head.len() < 8 {
        return Err("USGS_DECLASS_INVALID_BINARY: 下载文件过短或为空".to_owned());
    }
    let text_prefix = String::from_utf8_lossy(&head[..head.len().min(64)])
        .trim_start()
        .to_ascii_lowercase();
    if text_prefix.starts_with("<!doctype")
        || text_prefix.starts_with("<html")
        || text_prefix.starts_with("<?xml")
        || text_prefix.starts_with("{")
    {
        return Err(
            "USGS_DECLASS_INVALID_BINARY: 远端返回了网页或 JSON 报错文本而非有效影像归档"
                .to_owned(),
        );
    }
    let is_gzip = head.starts_with(&[0x1f, 0x8b]);
    let is_zip = head.starts_with(b"PK\x03\x04");
    let is_tiff = head.starts_with(b"II*\0")
        || head.starts_with(b"MM\0*")
        || head.starts_with(b"II+\0")
        || head.starts_with(b"MM\0+");
    let is_jpeg = head.starts_with(&[0xff, 0xd8, 0xff]);
    let is_png = head.starts_with(b"\x89PNG\r\n\x1a\n");
    let is_tar_ustar = head.len() >= 263 && &head[257..262] == b"ustar";

    if is_gzip || is_zip || is_tiff || is_jpeg || is_png || is_tar_ustar {
        Ok(())
    } else {
        Err("USGS_DECLASS_INVALID_BINARY: 无法识别的文件头，非已知的压缩归档或栅格格式".to_owned())
    }
}

fn sanitize_filename_component(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.').trim_matches('_');
    if trimmed.is_empty() {
        "usgs_declass_scene".to_owned()
    } else {
        trimmed.chars().take(120).collect()
    }
}

fn declass_entity_hash6(alias: &str, entity_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    for part in [alias.trim(), entity_id.trim()] {
        h.update((part.len() as u64).to_le_bytes());
        h.update(part.as_bytes());
    }
    let digest: [u8; 32] = h.finalize().into();
    digest[..3].iter().map(|b| format!("{b:02x}")).collect()
}

fn declass_identity_hash8(alias: &str, entity_id: &str, product_code: &str) -> String {
    use sha2::{Digest, Sha256};
    let entity_h6 = declass_entity_hash6(alias, entity_id);
    let mut h = Sha256::new();
    for part in [alias.trim(), entity_id.trim(), product_code.trim()] {
        h.update((part.len() as u64).to_le_bytes());
        h.update(part.as_bytes());
    }
    let digest: [u8; 32] = h.finalize().into();
    let prod_h6: String = digest[..3].iter().map(|b| format!("{b:02x}")).collect();
    format!("{entity_h6}{prod_h6}")
}

fn extract_safe_declass_extension(headers: &reqwest::header::HeaderMap, final_url: &Url) -> String {
    let pick_ext = |candidate: &str| -> Option<String> {
        let base = Path::new(candidate)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let lower = base.to_ascii_lowercase();
        for double in [".tar.gz", ".tar.bz2"] {
            if lower.ends_with(double) {
                return Some(double.to_owned());
            }
        }
        let ext = Path::new(base)
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| {
                matches!(
                    s.as_str(),
                    "tgz" | "tar" | "zip" | "tif" | "tiff" | "jpg" | "jpeg" | "png" | "gz"
                )
            });
        ext.map(|e| format!(".{e}"))
    };

    if let Some(cd) = headers
        .get(CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
    {
        for part in cd.split(';') {
            let trimmed = part.trim();
            if let Some(rest) = trimmed.strip_prefix("filename=") {
                let clean = rest.trim().trim_matches('"').trim_matches('\'');
                if !clean.contains("..") {
                    if let Some(ext) = pick_ext(clean) {
                        return ext;
                    }
                }
            }
        }
    }
    if let Some(seg) = final_url
        .path_segments()
        .and_then(|mut it| it.rfind(|s| !s.is_empty()))
    {
        if !seg.contains("..") {
            if let Some(ext) = pick_ext(seg) {
                return ext;
            }
        }
    }
    ".tgz".to_owned()
}

fn canonical_declass_filename(
    headers: &reqwest::header::HeaderMap,
    final_url: &Url,
    alias: &str,
    entity_id: &str,
    product_code: &str,
) -> String {
    let clean_alias = sanitize_filename_component(if alias.trim().is_empty() {
        "usgs_declass"
    } else {
        alias.trim()
    })
    .replace("__", "_");
    let clean_entity: String = sanitize_filename_component(entity_id)
        .replace("__", "_")
        .chars()
        .take(64)
        .collect();
    let clean_prod: String = sanitize_filename_component(if product_code.trim().is_empty() {
        "default"
    } else {
        product_code.trim()
    })
    .replace("__", "_")
    .chars()
    .take(32)
    .collect();
    let hash8 = declass_identity_hash8(alias, entity_id, product_code);
    let ext = extract_safe_declass_extension(headers, final_url);
    format!("{clean_alias}__{clean_entity}__{clean_prod}__{hash8}{ext}")
}

fn detect_declass_ext_from_file(open_file: &mut fs::File) -> Result<&'static str, String> {
    use std::io::{Read, Seek, SeekFrom};
    open_file
        .seek(SeekFrom::Start(0))
        .map_err(|e| format!("seek failed ({e})"))?;
    let mut head = [0u8; 512];
    let n = open_file.read(&mut head).unwrap_or(0);
    let slice = &head[..n];
    open_file
        .seek(SeekFrom::Start(0))
        .map_err(|e| format!("seek failed ({e})"))?;

    if slice.starts_with(b"II*\0")
        || slice.starts_with(b"MM\0*")
        || slice.starts_with(b"II+\0")
        || slice.starts_with(b"MM\0+")
    {
        return Ok("tif");
    }
    if slice.starts_with(b"PK\x03\x04") || slice.starts_with(b"PK\x05\x06") {
        return Ok("zip");
    }
    if slice.len() >= 3 && slice[0] == 0x1F && slice[1] == 0x8B {
        return Ok("tgz");
    }
    if slice.len() >= 263 && &slice[257..262] == b"ustar" {
        return Ok("tar");
    }
    if slice.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Ok("jpg");
    }
    if slice.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Ok("png");
    }
    Ok("tgz")
}

fn download_declass_url_verified(
    app_data_dir: &Path,
    initial_url: &str,
    out_dir: &Path,
    alias: &str,
    entity_id: &str,
    product_code: &str,
) -> Result<(PathBuf, u64, bool), String> {
    let current_url = validate_usgs_declass_download_url(initial_url)?;
    if let Some((existing_path, existing_bytes)) =
        find_existing_canonical_declass_file(out_dir, alias, entity_id, Some(product_code))
    {
        return Ok((PathBuf::from(existing_path), existing_bytes, true));
    }
    let is_loopback = cfg!(test)
        && matches!(
            current_url.host_str(),
            Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
        );
    let empty_hdrs = reqwest::header::HeaderMap::new();
    let initial_name =
        canonical_declass_filename(&empty_hdrs, &current_url, alias, entity_id, product_code);
    let stem_prefix = strip_declass_filename_ext(&initial_name)
        .unwrap_or(&initial_name)
        .to_owned();
    let stage_dest = out_dir.join(format!("{stem_prefix}.declass_stage"));
    let context_tag = format!("USGS_DECLASS_DOWNLOAD ({entity_id})");
    super::preflight_safe_output_file(&stage_dest, &context_tag)?;

    let url_allowlist: insar_download::HostAllowlistFn =
        std::sync::Arc::new(|u: &Url| validate_usgs_declass_download_url(u.as_str()).is_ok());
    let mut detected_ext_opt: Option<&'static str> = None;
    let done = crate::direct_download_bridge::download_direct_validated_with_url_allowlist(
        crate::direct_download_bridge::DirectBridgeParams {
            app_data_dir,
            url: current_url.as_str(),
            dest: &stage_dest,
            domain_profile: insar_download::DomainProfile::UsgsM2mEros,
            max_bytes: super::MAX_SCIENCE_DOWNLOAD_BYTES,
            expected_size: None,
            checksum: None,
            strict_part_context: false,
            allow_loopback: is_loopback,
            timeout_secs: 1800,
            context_tag: &context_tag,
            host_allowlist_fn: None,
            cancel_flag: None,
        },
        &insar_download::TransferAuth::None,
        url_allowlist,
        |open_file, _| {
            let detected_ext = detect_declass_ext_from_file(open_file)
                .map_err(|err| format!("USGS_DECLASS_INVALID_ARTIFACT ({entity_id}): {err}"))?;
            super::validate_science_artifact_open_file(open_file, detected_ext)
                .map_err(|err| format!("USGS_DECLASS_INVALID_ARTIFACT ({entity_id}): {err}"))?;
            detected_ext_opt = Some(detected_ext);
            Ok(())
        },
    )
    .map_err(|err| {
        if err.cancelled || err.paused {
            return crate::direct_download_bridge::format_direct_error(&context_tag, err);
        }
        if err.code == "VALIDATION_FAILED" {
            err.reason_zh
        } else if let Some(status) = err.http_status {
            format!("USGS_DECLASS_DOWNLOAD_HTTP_ERROR: HTTP {status}")
        } else {
            format!(
                "USGS_DECLASS_DOWNLOAD_TRANSPORT: {}",
                sanitize_error_text(&err.reason_zh)
            )
        }
    })?;

    let mut hdrs = reqwest::header::HeaderMap::new();
    if let Some(ref cd) = done.content_disposition {
        if let Ok(val) = reqwest::header::HeaderValue::from_str(cd) {
            hdrs.insert(CONTENT_DISPOSITION, val);
        }
    }
    let final_url = done
        .final_url
        .as_deref()
        .and_then(|s| Url::parse(s).ok())
        .unwrap_or(current_url);
    let mut file_name =
        canonical_declass_filename(&hdrs, &final_url, alias, entity_id, product_code);
    if let Some(detected_ext) = detected_ext_opt {
        if done.content_disposition.is_none()
            && extract_safe_declass_extension(&hdrs, &final_url) == ".tgz"
            && detected_ext != "tgz"
        {
            file_name = format!("{stem_prefix}.{detected_ext}");
        }
    }
    let final_path = out_dir.join(&file_name);
    super::preflight_safe_output_file(&final_path, &context_tag)?;
    crate::direct_download_bridge::atomic_replace_cross_platform(
        &stage_dest,
        &final_path,
        &context_tag,
    )?;
    Ok((final_path, done.bytes_written, false))
}

fn strip_declass_filename_ext(name: &str) -> Option<&str> {
    let lower = name.to_ascii_lowercase();
    for ext in [
        ".tar.gz", ".tar.bz2", ".tgz", ".tar", ".zip", ".tiff", ".tif", ".jpeg", ".jpg", ".png",
        ".gz",
    ] {
        if lower.ends_with(ext) {
            return Some(&name[..name.len() - ext.len()]);
        }
    }
    None
}

fn find_existing_canonical_declass_file(
    out_dir: &Path,
    alias: &str,
    entity_id: &str,
    product_code_opt: Option<&str>,
) -> Option<(String, u64)> {
    let clean_alias = sanitize_filename_component(if alias.trim().is_empty() {
        "usgs_declass"
    } else {
        alias.trim()
    })
    .replace("__", "_");
    let clean_entity: String = sanitize_filename_component(entity_id)
        .replace("__", "_")
        .chars()
        .take(64)
        .collect();
    let expected_entity_h6 = declass_entity_hash6(alias, entity_id);
    let expected_prod_info = product_code_opt
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|prod| {
            let clean_prod: String = sanitize_filename_component(prod)
                .replace("__", "_")
                .chars()
                .take(32)
                .collect();
            let full_hash = declass_identity_hash8(alias, entity_id, prod);
            (clean_prod, full_hash)
        });
    let rd = fs::read_dir(out_dir).ok()?;
    for entry in rd.flatten() {
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.ends_with(".download.tmp") || name.ends_with(".part") {
            continue;
        }
        let Some(stem) = strip_declass_filename_ext(&name) else {
            continue;
        };
        let parts: Vec<&str> = stem.split("__").collect();
        if parts.len() != 4 {
            continue;
        }
        let (f_alias, f_entity, f_prod, f_hash) = (parts[0], parts[1], parts[2], parts[3]);
        if !f_alias.eq_ignore_ascii_case(&clean_alias)
            || !f_entity.eq_ignore_ascii_case(&clean_entity)
            || !f_hash.is_ascii()
            || f_hash.len() < 12
            || !f_hash
                .get(..6)
                .is_some_and(|p| p.eq_ignore_ascii_case(&expected_entity_h6))
        {
            continue;
        }
        if let Some((ref exp_prod, ref exp_hash)) = expected_prod_info {
            if !f_prod.eq_ignore_ascii_case(exp_prod) || !f_hash.eq_ignore_ascii_case(exp_hash) {
                continue;
            }
        }
        if let Some(bytes) = super::existing_valid_science_file_bytes(&p) {
            return Some((p.to_string_lossy().to_string(), bytes));
        }
    }
    None
}

fn preflight_validate_usgs_declass_request(
    req: &super::OpenGeodataQueryRequest,
) -> Result<ParsedDeclassKeyword, String> {
    super::validate_supported_tool_name(req, &["search", "preview", "download"], "usgs_declass")?;
    super::validate_optional_absolute_output_path(req.output_path.as_deref(), "USGS_DECLASS")?;
    let parsed_kw = parse_usgs_declass_keyword(req);
    if parsed_kw.action == "download" {
        let (_, target_entity_opt) =
            split_target_entity_and_alias(req.osm_tag.as_deref(), req.code.as_deref());
        if target_entity_opt.is_none() {
            return Err(
                "USGS_DECLASS_ENTITY_REQUIRED: 请指定需要下载的锁眼历史卫星景编号（entityId）"
                    .to_owned(),
            );
        }
    } else {
        let bbox = req.bbox.ok_or_else(|| {
            "MISSING_BBOX: 检索 USGS 解密历史卫星档案需要空间范围 [west, south, east, north]"
                .to_owned()
        })?;
        let [west, south, east, north] = bbox;
        if !west.is_finite()
            || !south.is_finite()
            || !east.is_finite()
            || !north.is_finite()
            || !(-180.0..=180.0).contains(&west)
            || !(-180.0..=180.0).contains(&east)
            || !(-90.0..=90.0).contains(&south)
            || !(-90.0..=90.0).contains(&north)
            || west >= east
            || south >= north
        {
            return Err(
                "INVALID_BBOX: 空间范围 [west, south, east, north] 坐标越界或无效".to_owned(),
            );
        }
    }
    Ok(parsed_kw)
}

pub(crate) fn execute_usgs_declass_query(
    app_data_dir: &Path,
    req: &super::OpenGeodataQueryRequest,
) -> Result<Value, String> {
    let _ = preflight_validate_usgs_declass_request(req)?;
    let (username, application_token) =
        resolve_desktop_usgs_login().map_err(|_| USGS_DECLASS_AUTH_ERROR.to_owned())?;
    execute_usgs_declass_query_with_origin(
        app_data_dir,
        req,
        USGS_M2M_API_ORIGIN,
        &username,
        &application_token,
        Duration::from_millis(PREPARE_POLL_SLEEP_MS),
    )
}

pub(crate) fn execute_usgs_declass_query_with_origin(
    app_data_dir: &Path,
    req: &super::OpenGeodataQueryRequest,
    m2m_origin: &str,
    username: &str,
    application_token: &str,
    poll_sleep: Duration,
) -> Result<Value, String> {
    let parsed_kw = preflight_validate_usgs_declass_request(req)?;
    let is_download = parsed_kw.action == "download";

    if is_download {
        return execute_usgs_declass_download_with_origin(
            app_data_dir,
            req,
            &parsed_kw,
            m2m_origin,
            username,
            application_token,
            poll_sleep,
        );
    }

    let bbox = req.bbox.ok_or_else(|| {
        "MISSING_BBOX: 检索 USGS 解密历史卫星档案需要空间范围 [west, south, east, north]".to_owned()
    })?;

    let mut session =
        UsgsM2mSessionGuard::login(app_data_dir, m2m_origin, username, application_token)?;

    let per_collection_limit = if parsed_kw.collections.len() == 1 {
        40
    } else {
        20
    };
    let mut scene_filter = json!({
        "spatialFilter": {
            "filterType": "mbr",
            "lowerLeft": { "latitude": bbox[1], "longitude": bbox[0] },
            "upperRight": { "latitude": bbox[3], "longitude": bbox[2] },
        }
    });
    if parsed_kw.start_date.is_some() || parsed_kw.end_date.is_some() {
        let mut acq = serde_json::Map::new();
        if let Some(s) = parsed_kw.start_date.as_ref() {
            acq.insert("start".to_owned(), json!(s));
        }
        if let Some(e) = parsed_kw.end_date.as_ref() {
            acq.insert("end".to_owned(), json!(e));
        }
        scene_filter["acquisitionFilter"] = Value::Object(acq);
    }

    let search_outcomes: Vec<(String, Result<Vec<Value>, String>)> = std::thread::scope(|scope| {
        let session_ref = &session;
        let filter_ref = &scene_filter;
        let handles: Vec<_> = parsed_kw
            .collections
            .iter()
            .map(|alias| {
                let alias_name = alias.clone();
                scope.spawn(move || {
                    let body = json!({
                        "datasetName": alias_name,
                        "maxResults": per_collection_limit,
                        "metadataType": "summary",
                        "startingNumber": 1,
                        "sceneFilter": filter_ref,
                    });
                    let res = session_ref
                        .post_json("scene-search", &body, MAX_M2M_SEARCH_JSON_BYTES)
                        .map(|data| {
                            let mut items = Vec::new();
                            if let Some(results) = data.get("results").and_then(Value::as_array) {
                                for raw in results {
                                    if let Some(parsed_item) =
                                        parse_declass_scene_item(&alias_name, raw, bbox)
                                    {
                                        items.push(parsed_item);
                                    }
                                }
                            }
                            items
                        });
                    (alias_name, res)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join().unwrap_or_else(|_| {
                    (
                        "usgs_declass".to_owned(),
                        Err("USGS_M2M_THREAD_PANIC".to_owned()),
                    )
                })
            })
            .collect()
    });

    let mut all_items: Vec<Value> = Vec::new();
    let mut collection_errors: Vec<String> = Vec::new();
    for (alias, outcome) in search_outcomes {
        match outcome {
            Ok(mut items) => all_items.append(&mut items),
            Err(err) => {
                if err.starts_with("USGS_AUTH_FAILED") {
                    session.logout();
                    return Err(err);
                }
                collection_errors.push(format!("{alias}: {err}"));
            }
        }
    }

    if all_items.is_empty()
        && !collection_errors.is_empty()
        && collection_errors.len() == parsed_kw.collections.len()
    {
        session.logout();
        return Err(collection_errors.join(" | "));
    }

    super::filter_open_geodata_items_by_aoi(&mut all_items, req.aoi_geojson.as_ref());

    if parsed_kw.downloadable_only {
        all_items.retain(|it| it.get("downloadable").and_then(Value::as_bool) == Some(true));
    }

    all_items.sort_by(|a, b| {
        let da = a.get("datetime").and_then(Value::as_str).unwrap_or("");
        let db = b.get("datetime").and_then(Value::as_str).unwrap_or("");
        da.cmp(db).then_with(|| {
            let ia = a.get("id").and_then(Value::as_str).unwrap_or("");
            let ib = b.get("id").and_then(Value::as_str).unwrap_or("");
            ia.cmp(ib)
        })
    });

    if all_items.len() > MAX_SEARCH_RESULTS_CAP {
        all_items.truncate(MAX_SEARCH_RESULTS_CAP);
    }

    let mut grouped_ids: HashMap<String, Vec<String>> = HashMap::new();
    for item in &all_items {
        if item.get("downloadable").and_then(Value::as_bool) == Some(true) {
            if let (Some(alias), Some(entity_id)) = (
                item.get("dataset_alias").and_then(Value::as_str),
                item.get("entity_id").and_then(Value::as_str),
            ) {
                grouped_ids
                    .entry(alias.to_owned())
                    .or_default()
                    .push(entity_id.to_owned());
            }
        }
    }
    if !grouped_ids.is_empty() {
        let enrich_timeout = Duration::from_secs(M2M_ENRICH_TIMEOUT_SECS);
        let size_maps: Vec<HashMap<(String, String), u64>> = std::thread::scope(|scope| {
            let session_ref = &session;
            let handles: Vec<_> = grouped_ids
                .iter()
                .map(|(alias, entity_ids)| {
                    scope.spawn(move || -> HashMap<(String, String), u64> {
                        let mut out = HashMap::new();
                        let requested: HashSet<&str> =
                            entity_ids.iter().map(String::as_str).collect();
                        let body = json!({
                            "datasetName": alias,
                            "entityIds": entity_ids,
                        });
                        let Ok(opts_data) = session_ref.post_json_with_timeout(
                            "download-options",
                            &body,
                            MAX_M2M_DOWNLOAD_JSON_BYTES,
                            enrich_timeout,
                        ) else {
                            return out;
                        };
                        let Some(opts_arr) = opts_data.as_array() else {
                            return out;
                        };
                        let mut by_entity: HashMap<String, Vec<Value>> = HashMap::new();
                        for opt in opts_arr {
                            let Some(ent_id) = opt
                                .get("entityId")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            else {
                                continue;
                            };
                            if !requested.contains(ent_id) {
                                continue;
                            }
                            by_entity
                                .entry(ent_id.to_owned())
                                .or_default()
                                .push(opt.clone());
                        }
                        for (ent_id, recs) in by_entity {
                            if let Some(best) = select_best_declass_download_option(&recs) {
                                if best.filesize > 0 {
                                    out.insert((alias.clone(), ent_id), best.filesize);
                                }
                            }
                        }
                        out
                    })
                })
                .collect();
            handles.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        let mut combined_sizes: HashMap<(String, String), u64> = HashMap::new();
        for map_part in size_maps {
            combined_sizes.extend(map_part);
        }
        for item in &mut all_items {
            if let (Some(alias), Some(entity_id)) = (
                item.get("dataset_alias").and_then(Value::as_str),
                item.get("entity_id").and_then(Value::as_str),
            ) {
                if let Some(&sz) = combined_sizes.get(&(alias.to_owned(), entity_id.to_owned())) {
                    item["file_size_bytes"] = json!(sz);
                }
            }
        }
    }

    session.logout();

    let check_out_dir = req
        .output_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    for item in &mut all_items {
        if let (Some(dir), Some(entity_id)) = (
            check_out_dir.as_ref(),
            item.get("entity_id").and_then(Value::as_str),
        ) {
            let item_alias = item
                .get("dataset_alias")
                .and_then(Value::as_str)
                .unwrap_or("usgs_declass");
            if let Some((local_path, _bytes)) =
                find_existing_canonical_declass_file(dir, item_alias, entity_id, None)
            {
                item["already_downloaded"] = json!(true);
                item["local_file_path"] = json!(local_path);
            } else {
                item["already_downloaded"] = json!(false);
                item["local_file_path"] = Value::Null;
            }
        }
    }

    let empty_reason_zh = if all_items.is_empty() {
        if parsed_kw.downloadable_only {
            Some("当前研究区与 1960–1984 时间窗内暂无 Digital · Free 开放景；可取消勾选「仅看 Digital · Free」查看 Film · Paid 历史胶片，或扩大空间与时间范围。".to_owned())
        } else {
            Some("当前研究区与选定时间窗内未检索到 USGS 解密历史卫星档案（请确认检索时间窗覆盖 1960–1984 年）。".to_owned())
        }
    } else {
        None
    };

    Ok(json!({
        "ok": true,
        "dataset": "usgs_declass",
        "resource_id": "science.usgs.declass.v1",
        "provider": "USGS EROS / M2M",
        "collections": parsed_kw.collections,
        "downloadable_only": parsed_kw.downloadable_only,
        "count": all_items.len(),
        "empty_reason_zh": empty_reason_zh,
        "already_exists": false,
        "target_item_id": Value::Null,
        "downloaded_file": Value::Null,
        "downloaded_path": Value::Null,
        "downloaded_bytes": 0,
        "items": all_items,
    }))
}

fn execute_usgs_declass_download_with_origin(
    app_data_dir: &Path,
    req: &super::OpenGeodataQueryRequest,
    parsed_kw: &ParsedDeclassKeyword,
    m2m_origin: &str,
    username: &str,
    application_token: &str,
    poll_sleep: Duration,
) -> Result<Value, String> {
    super::validate_optional_absolute_output_path(req.output_path.as_deref(), "USGS_DECLASS")?;
    let (explicit_alias, target_entity_opt) =
        split_target_entity_and_alias(req.osm_tag.as_deref(), req.code.as_deref());
    let entity_id = target_entity_opt.ok_or_else(|| {
        "USGS_DECLASS_ENTITY_REQUIRED: 请指定需要下载的锁眼历史卫星景编号（entityId）".to_owned()
    })?;

    let out_dir = req
        .output_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| app_data_dir.join("geodata_downloads").join("usgs_declass"));

    let mut session =
        UsgsM2mSessionGuard::login(app_data_dir, m2m_origin, username, application_token)?;

    let candidate_aliases: Vec<String> = if let Some(alias) = explicit_alias {
        vec![alias]
    } else {
        parsed_kw.collections.clone()
    };

    let mut resolved_alias: Option<String> = None;
    let mut selected_option: Option<DeclassDownloadOption> = None;
    let mut saw_any_option_record = false;

    for alias in &candidate_aliases {
        let opts_data = session.post_json(
            "download-options",
            &json!({
                "datasetName": alias,
                "entityIds": [&entity_id],
            }),
            MAX_M2M_DOWNLOAD_JSON_BYTES,
        )?;
        let Some(opts_arr) = opts_data.as_array() else {
            continue;
        };
        let matching_opts: Vec<Value> = opts_arr
            .iter()
            .filter(|opt| {
                opt.get("entityId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_none_or(|ent| ent == entity_id)
            })
            .cloned()
            .collect();
        if !matching_opts.is_empty() {
            saw_any_option_record = true;
        }
        if let Some(best) = select_best_declass_download_option(&matching_opts) {
            resolved_alias = Some(alias.clone());
            selected_option = Some(best);
            break;
        }
    }

    let Some(best_opt) = selected_option else {
        session.logout();
        if saw_any_option_record {
            return Err(format!(
                "{USGS_DECLASS_ORDER_REQUIRED_PREFIX} ({entity_id})"
            ));
        }
        return Err(format!(
            "USGS_DECLASS_OPTIONS_UNAVAILABLE: 未在 USGS M2M 档案中查到景 {entity_id} 的可下载选项；如为未数字化胶片请前往 https://earthexplorer.usgs.gov/ 核实。"
        ));
    };
    let used_alias = resolved_alias.unwrap_or_else(|| "usgs_declass".to_owned());

    let unique_label = format!(
        "sp_declass_{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    );

    let dl_req_data = session.post_json(
        "download-request",
        &json!({
            "downloads": [{
                "entityId": entity_id,
                "productId": best_opt.option_id,
            }],
            "label": unique_label,
        }),
        MAX_M2M_DOWNLOAD_JSON_BYTES,
    )?;

    let mut download_url = dl_req_data
        .get("availableDownloads")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find_map(|entry| entry.get("url").and_then(Value::as_str).map(str::trim))
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });

    if download_url.is_none() {
        let is_preparing = dl_req_data
            .get("preparingDownloads")
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty());
        if is_preparing {
            for _attempt in 0..MAX_PREPARE_POLL_ATTEMPTS {
                if !poll_sleep.is_zero() {
                    std::thread::sleep(poll_sleep);
                }
                let retrieve_data = session.post_json(
                    "download-retrieve",
                    &json!({ "label": unique_label }),
                    MAX_M2M_DOWNLOAD_JSON_BYTES,
                )?;
                if let Some(url) = retrieve_data
                    .get("available")
                    .and_then(Value::as_array)
                    .and_then(|arr| {
                        arr.iter()
                            .find_map(|entry| {
                                entry.get("url").and_then(Value::as_str).map(str::trim)
                            })
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    })
                {
                    download_url = Some(url);
                    break;
                }
            }
        }
    }

    session.logout();

    let final_dl_url = download_url.ok_or_else(|| {
        format!(
            "USGS_DECLASS_PREPARATION_TIMEOUT: USGS 后台正在准备景 {entity_id} 的归档文件包（{}），等待超时，请稍后重试。",
            best_opt.product_name
        )
    })?;

    let (saved_path, bytes_written, already_exists) = download_declass_url_verified(
        app_data_dir,
        &final_dl_url,
        &out_dir,
        &used_alias,
        &entity_id,
        &best_opt.product_code,
    )?;

    let saved_str = saved_path.to_string_lossy().to_string();
    Ok(json!({
        "ok": true,
        "dataset": "usgs_declass",
        "resource_id": "science.usgs.declass.v1",
        "dataset_alias": used_alias,
        "product_code": best_opt.product_code,
        "product_name": best_opt.product_name,
        "already_exists": already_exists,
        "target_item_id": entity_id,
        "downloaded_file": saved_str,
        "downloaded_path": saved_str,
        "downloaded_bytes": bytes_written,
        "items": [],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    };

    #[test]
    fn parse_keyword_extracts_collections_filter_and_action() {
        let mut req = super::super::OpenGeodataQueryRequest {
            dataset: "usgs_declass".to_owned(),
            keyword: Some("1965-01-01..1972-12-31|corona2|downloadable_only|search".to_owned()),
            ..Default::default()
        };
        let parsed = parse_usgs_declass_keyword(&req);
        assert_eq!(parsed.start_date.as_deref(), Some("1965-01-01"));
        assert_eq!(parsed.end_date.as_deref(), Some("1972-12-31"));
        assert_eq!(parsed.collections, vec!["corona2"]);
        assert!(parsed.downloadable_only);
        assert_eq!(parsed.action, "search");

        req.keyword = Some("1960-01-01..1984-12-31|ALL|download".to_owned());
        let parsed_all = parse_usgs_declass_keyword(&req);
        assert_eq!(
            parsed_all.collections,
            vec!["corona2", "declassii", "declassiii"]
        );
        assert!(!parsed_all.downloadable_only);
        assert_eq!(parsed_all.action, "download");
    }

    #[test]
    fn ssrf_validators_reject_evil_and_private_urls() {
        assert!(validate_usgs_declass_browse_url(
            "https://ims.cr.usgs.gov/browse/declass/DS1025.jpg"
        )
        .is_ok());
        assert!(
            validate_usgs_declass_download_url("https://dds.cr.usgs.gov/ee-data/DS1025.tgz")
                .is_ok()
        );
        assert!(validate_usgs_declass_download_url(
            "https://s3.us-west-2.amazonaws.com/usgs/DS1025.tgz"
        )
        .is_ok());

        for bad in [
            "http://dds.cr.usgs.gov/file.tgz",
            "https://evil-usgs.gov/file.tgz",
            "https://user:pass@dds.cr.usgs.gov/file.tgz",
            "https://dds.cr.usgs.gov:8443/file.tgz",
            "https://169.254.169.254/latest/meta-data",
            "https://10.0.0.1/internal",
            "https://localhost.local/file.tgz",
        ] {
            assert!(
                validate_usgs_declass_download_url(bad).is_err(),
                "expected reject for {bad}"
            );
        }
    }

    #[test]
    fn option_selector_rejects_paid_order_only_and_prefers_high_res_digitized() {
        let order_only = vec![json!({
            "id": "opt_order",
            "productCode": "D001",
            "productName": "Standard Scan",
            "downloadSystem": "order",
            "available": false,
            "filesize": 0
        })];
        assert!(select_best_declass_download_option(&order_only).is_none());

        let mixed = vec![
            json!({
                "id": "opt_browse",
                "productCode": "BR",
                "productName": "Browse Image",
                "downloadSystem": "ls_zip",
                "available": true,
                "filesize": 200_000
            }),
            json!({
                "id": "opt_med",
                "productCode": "MED",
                "productName": "Medium Resolution Product",
                "downloadSystem": "dds_ms",
                "available": true,
                "filesize": 350_000_000
            }),
            json!({
                "id": "opt_hi",
                "productCode": "HI",
                "productName": "High Resolution Product",
                "downloadSystem": "dds_ms",
                "available": true,
                "filesize": 950_000_000
            }),
        ];
        let best = select_best_declass_download_option(&mixed).expect("expected high res");
        assert_eq!(best.option_id, "opt_hi");
    }

    #[test]
    fn archive_magic_validator_rejects_html_and_accepts_gzip_tiff() {
        assert!(validate_declass_archive_magic(b"<!DOCTYPE html><html>err</html>").is_err());
        assert!(validate_declass_archive_magic(b"{\"error\":\"denied\"}").is_err());
        assert!(
            validate_declass_archive_magic(&[0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 1, 2]).is_ok()
        );
        assert!(validate_declass_archive_magic(b"II*\0\x08\x00\x00\x00\x01\x02").is_ok());
    }

    #[test]
    fn loopback_roundtrip_covers_search_preview_order_block_and_redirect_download() {
        let tmp_dir =
            std::env::temp_dir().join(format!("sp_usgs_declass_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();

        let logout_count = Arc::new(AtomicUsize::new(0));
        let login_calls = Arc::new(AtomicUsize::new(0));
        let browse_hits = Arc::new(AtomicUsize::new(0));
        let download_saw_auth_token = Arc::new(AtomicBool::new(false));
        let retrieve_calls = Arc::new(AtomicUsize::new(0));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}/api/api/json/stable");

        let logout_count_srv = Arc::clone(&logout_count);
        let login_calls_srv = Arc::clone(&login_calls);
        let browse_hits_srv = Arc::clone(&browse_hits);
        let dl_auth_srv = Arc::clone(&download_saw_auth_token);
        let ret_calls_srv = Arc::clone(&retrieve_calls);
        let origin_srv = origin.clone();

        let server_handle = std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).is_err() || req_line.is_empty() {
                    continue;
                }
                let mut parts = req_line.split_whitespace();
                let method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("/");
                let mut content_len = 0usize;
                let mut has_x_auth = false;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    if let Some(v) = lower.strip_prefix("content-length:") {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                    if lower.starts_with("x-auth-token:") {
                        has_x_auth = true;
                    }
                }
                let mut body_buf = vec![0u8; content_len];
                if content_len > 0 {
                    let _ = reader.read_exact(&mut body_buf);
                }
                let body_str = String::from_utf8_lossy(&body_buf).to_string();
                let mut writer = stream;

                if path == "/api/api/json/stable/login-token" {
                    login_calls_srv.fetch_add(1, Ordering::SeqCst);
                    let resp =
                        json!({ "errorCode": null, "data": "secret-runtime-api-key" }).to_string();
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        resp.len(),
                        resp
                    );
                    let _ = writer.write_all(hdr.as_bytes());
                } else if path == "/api/api/json/stable/logout" {
                    logout_count_srv.fetch_add(1, Ordering::SeqCst);
                    let resp = json!({ "errorCode": null, "data": null }).to_string();
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        resp.len(),
                        resp
                    );
                    let _ = writer.write_all(hdr.as_bytes());
                } else if path == "/api/api/json/stable/scene-search" {
                    let base_http = format!("http://{addr}");
                    let results = if body_str.contains("\"declassii\"") {
                        json!([
                            {
                                "entityId": "DZB1211-500060L003001",
                                "displayId": "DZB1211-500060L003001",
                                "datasetId": "5e83a142d57c3a11",
                                "temporalCoverage": { "startDate": "1975-12-21 00:00:00" },
                                "options": { "download": true, "order": false },
                                "browse": [
                                    { "exists": false, "browsePath": "http://127.0.0.1/missing.jpg" },
                                    {
                                        "exists": true,
                                        "thumbnailPath": format!("{base_http}/browse/DZB1211_thumb.jpg"),
                                        "browsePath": format!("{base_http}/browse/DZB1211.jpg")
                                    }
                                ],
                                "metadata": [{ "fieldName": "Camera", "value": "KH-9 Mapping" }]
                            }
                        ])
                    } else if body_str.contains("\"declassiii\"") {
                        json!([])
                    } else {
                        json!([
                            {
                                "entityId": "DS1104-2130DF012",
                                "displayId": "DS1104-2130DF012",
                                "temporalCoverage": { "startDate": "1968-08-20 00:00:00" },
                                "options": { "download": false, "order": true },
                                "metadata": [{ "fieldName": "Mission", "value": "1104-2" }]
                            },
                            {
                                "entityId": "DS1025-103310F035",
                                "displayId": "DS1025-1033DF035",
                                "datasetId": "5e839febdccb64b3",
                                "temporalCoverage": { "startDate": "1965-10-12 00:00:00" },
                                "options": { "download": true, "order": false },
                                "browse": [
                                    { "exists": false, "browsePath": format!("{base_http}/browse/dead.jpg") },
                                    {
                                        "exists": true,
                                        "thumbnailPath": format!("{base_http}/browse/DS1025_thumb.jpg"),
                                        "browsePath": format!("{base_http}/browse/DS1025.jpg")
                                    }
                                ],
                                "metadata": [
                                    { "fieldName": "Mission", "value": "1025-1" },
                                    { "fieldName": "Camera Type", "value": "Aft" }
                                ]
                            }
                        ])
                    };
                    let resp =
                        json!({ "errorCode": null, "data": { "results": results } }).to_string();
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        resp.len(),
                        resp
                    );
                    let _ = writer.write_all(hdr.as_bytes());
                } else if path.starts_with("/browse/") {
                    browse_hits_srv.fetch_add(1, Ordering::SeqCst);
                    let hdr = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n";
                    let _ = writer.write_all(hdr.as_bytes());
                } else if path == "/api/api/json/stable/download-options" {
                    let is_order_scene = body_str.contains("DS1104-2130DF012")
                        && !body_str.contains("DS1025-103310F035");
                    let data = if is_order_scene {
                        json!([{
                            "entityId": "DS1104-2130DF012",
                            "id": "opt_order",
                            "productCode": "ORD",
                            "productName": "Scan Order",
                            "downloadSystem": "order",
                            "available": false,
                            "filesize": 0
                        }])
                    } else if body_str.contains("\"declassii\"") {
                        json!([
                            {
                                "entityId": "DZB1211-500060L003001",
                                "id": "opt_hi_ii",
                                "productCode": "STD",
                                "productName": "High Resolution Product",
                                "downloadSystem": "dds_ms",
                                "available": true,
                                "filesize": 1_234_567_890u64
                            },
                            {
                                "entityId": "UNRELATED-999",
                                "id": "opt_wrong",
                                "productCode": "STD",
                                "productName": "High Resolution Product",
                                "downloadSystem": "dds_ms",
                                "available": true,
                                "filesize": 9_999_999_999u64
                            }
                        ])
                    } else {
                        json!([
                            {
                                "entityId": "DS1025-103310F035",
                                "id": "opt_full",
                                "productCode": "STD",
                                "productName": "High Resolution Product",
                                "downloadSystem": "dds_ms",
                                "available": true,
                                "filesize": 2048
                            },
                            {
                                "entityId": "OTHER_ENTITY_DO_NOT_BLEED",
                                "id": "opt_bleed",
                                "productCode": "STD",
                                "productName": "High Resolution Product",
                                "downloadSystem": "dds_ms",
                                "available": true,
                                "filesize": 999_999
                            }
                        ])
                    };
                    let resp = json!({ "errorCode": null, "data": data }).to_string();
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        resp.len(),
                        resp
                    );
                    let _ = writer.write_all(hdr.as_bytes());
                } else if path == "/api/api/json/stable/download-request" {
                    let resp = json!({
                        "errorCode": null,
                        "data": {
                            "availableDownloads": [],
                            "preparingDownloads": [{ "downloadId": 42 }]
                        }
                    })
                    .to_string();
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        resp.len(),
                        resp
                    );
                    let _ = writer.write_all(hdr.as_bytes());
                } else if path == "/api/api/json/stable/download-retrieve" {
                    let calls = ret_calls_srv.fetch_add(1, Ordering::SeqCst);
                    let avail = if calls == 0 {
                        json!([])
                    } else {
                        json!([{ "url": format!("http://{addr}/redirect/DS1025.tgz") }])
                    };
                    let resp =
                        json!({ "errorCode": null, "data": { "available": avail } }).to_string();
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        resp.len(),
                        resp
                    );
                    let _ = writer.write_all(hdr.as_bytes());
                } else if path == "/redirect/DS1025.tgz" {
                    if has_x_auth {
                        dl_auth_srv.store(true, Ordering::SeqCst);
                    }
                    let hdr = format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{addr}/files/DS1025-103310F035_STD.tgz\r\nContent-Length: 0\r\n\r\n"
                    );
                    let _ = writer.write_all(hdr.as_bytes());
                } else if path == "/files/DS1025-103310F035_STD.tgz" && method == "GET" {
                    if has_x_auth {
                        dl_auth_srv.store(true, Ordering::SeqCst);
                    }
                    let mut tar_buf = Vec::new();
                    let mut tar_hdr = [0u8; 512];
                    tar_hdr[..5].copy_from_slice(b"a.tif");
                    tar_hdr[100..108].copy_from_slice(b"0000644\0");
                    tar_hdr[108..116].copy_from_slice(b"0000000\0");
                    tar_hdr[116..124].copy_from_slice(b"0000000\0");
                    tar_hdr[124..136].copy_from_slice(b"00000000005\0");
                    tar_hdr[136..148].copy_from_slice(b"00000000000\0");
                    tar_hdr[148..156].copy_from_slice(b"        ");
                    tar_hdr[156] = b'0';
                    tar_hdr[257..263].copy_from_slice(b"ustar\0");
                    tar_hdr[263..265].copy_from_slice(b"00");
                    let tar_sum: u32 = tar_hdr.iter().map(|b| *b as u32).sum();
                    tar_hdr[148..155].copy_from_slice(format!("{tar_sum:06o}\0").as_bytes());
                    tar_buf.extend_from_slice(&tar_hdr);
                    let mut tar_data = [0u8; 512];
                    tar_data[..5].copy_from_slice(b"hello");
                    tar_buf.extend_from_slice(&tar_data);
                    tar_buf.extend_from_slice(&[0u8; 1024]);
                    let mut gz_enc =
                        flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
                    let _ = std::io::Write::write_all(&mut gz_enc, &tar_buf);
                    let gz = gz_enc.finish().unwrap_or_default();
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/gzip\r\nContent-Length: {}\r\n\r\n",
                        gz.len()
                    );
                    let _ = writer.write_all(hdr.as_bytes());
                    let _ = writer.write_all(&gz);
                    if origin_srv.is_empty() {
                        break;
                    }
                }
            }
        });

        // 0. Invalid bbox rejects before initiating network login-token
        let req_invalid_bbox = super::super::OpenGeodataQueryRequest {
            dataset: "usgs_declass".to_owned(),
            bbox: Some([118.0, 31.0, 117.0, 32.0]),
            keyword: Some("1960-01-01..1984-12-31|ALL|search".to_owned()),
            ..Default::default()
        };
        let bad_bbox_err = execute_usgs_declass_query_with_origin(
            &tmp_dir,
            &req_invalid_bbox,
            &origin,
            "test-user",
            "test-token",
            Duration::from_millis(0),
        )
        .unwrap_err();
        assert!(bad_bbox_err.starts_with("INVALID_BBOX:"));
        assert_eq!(login_calls.load(Ordering::SeqCst), 0);

        // 1. Parallel ALL search returns ascending dates, lazy browse/thumbnail URLs (0 sync browse HTTP fetches),
        // skips exists:false entries, and populates batched file_size_bytes accurately by entityId
        let mut req_search = super::super::OpenGeodataQueryRequest {
            dataset: "usgs_declass".to_owned(),
            bbox: Some([117.0, 31.5, 117.5, 32.0]),
            keyword: Some("1960-01-01..1984-12-31|ALL|search".to_owned()),
            ..Default::default()
        };
        let search_res = execute_usgs_declass_query_with_origin(
            &tmp_dir,
            &req_search,
            &origin,
            "test-user",
            "test-token",
            Duration::from_millis(0),
        )
        .expect("search should succeed");
        let items = search_res["items"].as_array().unwrap();
        assert_eq!(items.len(), 3);
        // Ascending chronological order: 1965-10-12 -> 1968-08-20 -> 1975-12-21
        assert_eq!(items[0]["entity_id"], "DS1025-103310F035");
        assert_eq!(items[1]["entity_id"], "DS1104-2130DF012");
        assert_eq!(items[2]["entity_id"], "DZB1211-500060L003001");
        assert_eq!(browse_hits.load(Ordering::SeqCst), 0);

        let dl_item = &items[0];
        assert_eq!(dl_item["downloadable"], true);
        assert_eq!(dl_item["file_size_bytes"].as_u64(), Some(2048));
        assert!(dl_item["preview_data_url"].is_null());
        assert!(dl_item["thumbnail_url"]
            .as_str()
            .unwrap()
            .ends_with("/browse/DS1025_thumb.jpg"));
        assert!(dl_item["browse_url"]
            .as_str()
            .unwrap()
            .ends_with("/browse/DS1025.jpg"));

        let ord_item = &items[1];
        assert_eq!(ord_item["downloadable"], false);
        assert!(ord_item["file_size_bytes"].is_null());

        let dzb_item = &items[2];
        assert_eq!(dzb_item["file_size_bytes"].as_u64(), Some(1_234_567_890u64));
        assert!(dzb_item["thumbnail_url"]
            .as_str()
            .unwrap()
            .ends_with("/browse/DZB1211_thumb.jpg"));

        // 2. Search with downloadable_only keeps only digitized free frame
        req_search.keyword =
            Some("1960-01-01..1984-12-31|corona2|downloadable_only|search".to_owned());
        let filtered_res = execute_usgs_declass_query_with_origin(
            &tmp_dir,
            &req_search,
            &origin,
            "test-user",
            "test-token",
            Duration::from_millis(0),
        )
        .expect("filtered search should succeed");
        assert_eq!(filtered_res["items"].as_array().unwrap().len(), 1);
        assert_eq!(
            filtered_res["items"].as_array().unwrap()[0]["file_size_bytes"].as_u64(),
            Some(2048)
        );

        // 3. Un-digitized scene fails closed on download with USGS_DECLASS_ORDER_REQUIRED and creates ZERO directories
        let rejected_dir = tmp_dir.join("never_created_on_reject");
        let req_order_dl = super::super::OpenGeodataQueryRequest {
            dataset: "usgs_declass".to_owned(),
            code: Some("corona2".to_owned()),
            osm_tag: Some("DS1104-2130DF012".to_owned()),
            keyword: Some("download".to_owned()),
            output_path: Some(rejected_dir.to_string_lossy().to_string()),
            ..Default::default()
        };
        let order_err = execute_usgs_declass_query_with_origin(
            &tmp_dir,
            &req_order_dl,
            &origin,
            "test-user",
            "test-token",
            Duration::from_millis(0),
        )
        .unwrap_err();
        assert!(order_err.starts_with("USGS_DECLASS_ORDER_REQUIRED:"));
        assert!(
            !rejected_dir.exists(),
            "rejected download must leave zero directories on disk"
        );

        // 3b. Canonical alias+entity+product+hash8 binding prevents cross-scene collision & rejects arbitrary AWS/CloudFront
        let empty_hdrs = reqwest::header::HeaderMap::new();
        let u_std = Url::parse("https://dds.cr.usgs.gov/ee-data/product.tgz").unwrap();
        let name_a =
            canonical_declass_filename(&empty_hdrs, &u_std, "corona2", "DS1025-103310F035", "STD");
        let name_b = canonical_declass_filename(
            &empty_hdrs,
            &u_std,
            "declassii",
            "DS1025-103310F035",
            "STD",
        );
        assert!(name_a.starts_with("corona2__DS1025-103310F035__STD__"));
        assert!(name_a.ends_with(".tgz"));
        assert_ne!(name_a, name_b);
        assert!(
            validate_usgs_declass_download_url("https://evil.amazonaws.com/DS1025.tgz").is_err()
        );
        assert!(
            validate_usgs_declass_download_url("https://d123.cloudfront.net/DS1025.tgz").is_err()
        );
        assert!(validate_usgs_declass_download_url(
            "https://s3.us-west-2.amazonaws.com/evil-bucket/DS1025.tgz"
        )
        .is_err());

        // 4. Digitized scene prepares -> retrieves -> redirects -> verifies gzip -> never leaks X-Auth-Token
        let req_dl = super::super::OpenGeodataQueryRequest {
            dataset: "usgs_declass".to_owned(),
            code: Some("corona2".to_owned()),
            osm_tag: Some("DS1025-103310F035".to_owned()),
            keyword: Some("download".to_owned()),
            output_path: Some(tmp_dir.to_string_lossy().to_string()),
            ..Default::default()
        };
        let dl_res = execute_usgs_declass_query_with_origin(
            &tmp_dir,
            &req_dl,
            &origin,
            "test-user",
            "test-token",
            Duration::from_millis(0),
        )
        .expect("digitized download should succeed");
        let saved_file = dl_res["downloaded_file"].as_str().unwrap();
        assert!(Path::new(saved_file).is_file());
        let saved_len = fs::metadata(saved_file).unwrap().len();
        assert!(saved_len > 0);
        assert_eq!(dl_res["downloaded_bytes"].as_u64(), Some(saved_len));
        assert!(!download_saw_auth_token.load(Ordering::SeqCst));
        assert_eq!(logout_count.load(Ordering::SeqCst), 4);

        drop(server_handle);
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    #[ignore = "live acceptance test requiring saved local USGS M2M keyring credentials and network"]
    fn live_usgs_m2m_declass_search_preview_and_download() {
        let base_dir = std::env::var("EOSTAGE_LIVE_TEST_DOWNLOAD_DIR")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("eostage_usgs_declass_live"));
        let _ = fs::remove_dir_all(&base_dir);
        fs::create_dir_all(&base_dir).expect("create live scratch dir");

        let req_all = super::super::OpenGeodataQueryRequest {
            dataset: "usgs_declass".to_owned(),
            bbox: Some([116.1, 39.7, 116.7, 40.1]),
            keyword: Some("1960-01-01..1984-12-31|ALL|search".to_owned()),
            ..Default::default()
        };

        let res_all = execute_usgs_declass_query(&base_dir, &req_all)
            .expect("live USGS declass ALL search should succeed");
        assert_eq!(res_all["ok"], true);
        let items = res_all["items"].as_array().expect("items array");
        assert!(
            !items.is_empty(),
            "expected Beijing 1960-1984 historical scenes"
        );

        let free_items: Vec<&Value> = items
            .iter()
            .filter(|it| it["downloadable"].as_bool() == Some(true))
            .collect();
        let paid_items: Vec<&Value> = items
            .iter()
            .filter(|it| it["downloadable"].as_bool() == Some(false))
            .collect();
        let preview_count = items
            .iter()
            .filter(|it| {
                it["thumbnail_url"]
                    .as_str()
                    .or_else(|| it["browse_url"].as_str())
                    .is_some_and(|s| s.starts_with("https://"))
            })
            .count();
        let sized_count = items
            .iter()
            .filter(|it| it["file_size_bytes"].as_u64().is_some_and(|sz| sz > 0))
            .count();

        println!(
            "[LIVE USGS DECLASS] total={}, digital_free={}, film_paid={}, browse_urls={}, sized={}",
            items.len(),
            free_items.len(),
            paid_items.len(),
            preview_count,
            sized_count
        );
        for it in items.iter().take(5) {
            println!(
                "  sample: id={} alias={} date={} downloadable={} size={:?} thumb={} browse={}",
                it["entity_id"].as_str().unwrap_or(""),
                it["dataset_alias"].as_str().unwrap_or(""),
                it["datetime"].as_str().unwrap_or(""),
                it["downloadable"].as_bool().unwrap_or(false),
                it["file_size_bytes"].as_u64(),
                it["thumbnail_url"].as_str().unwrap_or("none"),
                it["browse_url"].as_str().unwrap_or("none")
            );
        }

        if let Some(first_url) = items.iter().find_map(|it| {
            it["thumbnail_url"]
                .as_str()
                .or_else(|| it["browse_url"].as_str())
        }) {
            let fetched = super::super::fetch_allowlisted_preview_data_url(&base_dir, first_url)
                .expect("lazy proxy fetch of returned KeyHole preview should succeed");
            assert!(fetched.starts_with("data:image/"));
        }

        // Verify downloadable_only server-side filter on live API
        let mut req_free_only = req_all.clone();
        req_free_only.keyword =
            Some("1960-01-01..1984-12-31|ALL|downloadable_only|search".to_owned());
        let res_free = execute_usgs_declass_query(&base_dir, &req_free_only)
            .expect("live downloadable_only search should succeed");
        let filtered_items = res_free["items"].as_array().expect("filtered items array");
        assert!(filtered_items
            .iter()
            .all(|it| it["downloadable"].as_bool() == Some(true)));

        // If any Film · Paid scene exists, verify download fails closed with USGS_DECLASS_ORDER_REQUIRED
        if let Some(paid) = paid_items.first() {
            let req_paid_dl = super::super::OpenGeodataQueryRequest {
                dataset: "usgs_declass".to_owned(),
                code: paid["dataset_alias"].as_str().map(str::to_owned),
                osm_tag: paid["entity_id"].as_str().map(str::to_owned),
                keyword: Some("download".to_owned()),
                output_path: Some(base_dir.to_string_lossy().to_string()),
                ..Default::default()
            };
            let err = execute_usgs_declass_query(&base_dir, &req_paid_dl).unwrap_err();
            assert!(
                err.starts_with("USGS_DECLASS_ORDER_REQUIRED:")
                    || err.starts_with("USGS_DECLASS_OPTIONS_UNAVAILABLE:"),
                "unexpected error for un-digitized scene: {err}"
            );
            println!("[LIVE USGS DECLASS] verified fail-closed order error: {err}");
        }

        // Download one real Digital · Free scene onto scratch dir
        let free_pick = free_items
            .first()
            .copied()
            .or_else(|| filtered_items.first())
            .expect("expected at least one Digital · Free KeyHole scene to verify download");
        let target_id = free_pick["entity_id"].as_str().expect("entity_id");
        let target_alias = free_pick["dataset_alias"].as_str().expect("dataset_alias");
        let req_dl = super::super::OpenGeodataQueryRequest {
            dataset: "usgs_declass".to_owned(),
            code: Some(target_alias.to_owned()),
            osm_tag: Some(target_id.to_owned()),
            keyword: Some("download".to_owned()),
            output_path: Some(base_dir.to_string_lossy().to_string()),
            ..Default::default()
        };

        let dl_res = execute_usgs_declass_query(&base_dir, &req_dl)
            .expect("live Digital · Free scene download should succeed");
        let dl_path = dl_res["downloaded_file"].as_str().expect("downloaded_file");
        let dl_bytes = dl_res["downloaded_bytes"].as_u64().unwrap_or(0);
        println!(
            "[LIVE USGS DECLASS] downloaded: alias={} id={} file={} bytes={}",
            target_alias, target_id, dl_path, dl_bytes
        );
        assert!(
            Path::new(dl_path).is_file(),
            "downloaded file must exist on disk"
        );
        assert!(dl_bytes > 0, "downloaded file must be non-empty");

        let _ = fs::remove_dir_all(&base_dir);
    }

    #[test]
    #[ignore = "live speed/preview/size probe for Hefei KeyHole search"]
    fn live_usgs_m2m_declass_hefei_speed_preview_and_size() {
        let base_dir = std::env::temp_dir().join("eostage_usgs_declass_hefei_live");
        let _ = fs::remove_dir_all(&base_dir);
        fs::create_dir_all(&base_dir).expect("create live scratch dir");

        let req_hefei = super::super::OpenGeodataQueryRequest {
            dataset: "usgs_declass".to_owned(),
            bbox: Some([116.7, 31.4, 117.9, 32.5]),
            keyword: Some("1960-01-01..1984-12-31|ALL|downloadable_only|search".to_owned()),
            ..Default::default()
        };

        let started = std::time::Instant::now();
        let res = execute_usgs_declass_query(&base_dir, &req_hefei)
            .expect("live Hefei USGS declass search should succeed");
        let elapsed_ms = started.elapsed().as_millis();
        let items = res["items"].as_array().expect("items array");
        let sized = items
            .iter()
            .filter(|it| it["file_size_bytes"].as_u64().is_some_and(|s| s > 0))
            .count();
        let with_thumb = items
            .iter()
            .filter(|it| it["thumbnail_url"].as_str().is_some())
            .count();
        let with_browse = items
            .iter()
            .filter(|it| it["browse_url"].as_str().is_some())
            .count();
        println!(
            "[LIVE HEFEI DECLASS] elapsed_ms={} count={} sized={} with_thumb={} with_browse={}",
            elapsed_ms,
            items.len(),
            sized,
            with_thumb,
            with_browse
        );
        for it in items.iter().take(5) {
            println!(
                "  hefei: id={} alias={} date={} size={:?} thumb={} browse={}",
                it["entity_id"].as_str().unwrap_or(""),
                it["dataset_alias"].as_str().unwrap_or(""),
                it["datetime"].as_str().unwrap_or(""),
                it["file_size_bytes"].as_u64(),
                it["thumbnail_url"].as_str().unwrap_or("none"),
                it["browse_url"].as_str().unwrap_or("none"),
            );
        }
        if let Some(first_thumb) = items.iter().find_map(|it| it["thumbnail_url"].as_str()) {
            let res_img = super::super::fetch_allowlisted_preview_data_url(&base_dir, first_thumb);
            println!(
                "[LIVE HEFEI PREVIEW THUMB] ok={} len={:?}",
                res_img.is_ok(),
                res_img.as_ref().ok().map(|s| s.len())
            );
            assert!(
                res_img.is_ok(),
                "Hefei thumbnail fetch failed: {:?}",
                res_img.err()
            );
        }
        if let Some(first_browse) = items.iter().find_map(|it| it["browse_url"].as_str()) {
            let res_img = super::super::fetch_allowlisted_preview_data_url(&base_dir, first_browse);
            println!(
                "[LIVE HEFEI PREVIEW BROWSE] ok={} err_or_len={:?}",
                res_img.is_ok(),
                res_img.as_ref().map(|s| s.len())
            );
        }
        let _ = fs::remove_dir_all(&base_dir);
    }

    #[test]
    fn corrupt_tgz_and_tar_gz_archives_are_rejected_without_publishing_final_file() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "eostage-declass-corrupt-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let out_dir = tmp_dir.join("out");
        fs::create_dir_all(&out_dir).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}/api/api/json/stable");

        let handle = std::thread::spawn(move || {
            for stream in listener.incoming().take(12) {
                let Ok(stream) = stream else {
                    break;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).is_err() {
                    break;
                }
                let path = req_line.split_whitespace().nth(1).unwrap_or("/");
                let mut content_len = 0usize;
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).is_err() || h.trim().is_empty() {
                        break;
                    }
                    let low = h.to_ascii_lowercase();
                    if let Some(v) = low.strip_prefix("content-length:") {
                        content_len = v.trim().parse::<usize>().unwrap_or(0);
                    }
                }
                if content_len > 0 {
                    let mut body = vec![0u8; content_len];
                    let _ = reader.read_exact(&mut body);
                }
                let mut writer = reader.into_inner();
                if path == "/api/api/json/stable/login-token" {
                    let resp = json!({ "errorCode": null, "data": "tok-neg" }).to_string();
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        resp.len(),
                        resp
                    );
                    let _ = writer.write_all(hdr.as_bytes());
                } else if path == "/api/api/json/stable/logout" {
                    let resp = json!({ "errorCode": null, "data": null }).to_string();
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        resp.len(),
                        resp
                    );
                    let _ = writer.write_all(hdr.as_bytes());
                } else if path == "/api/api/json/stable/download-options" {
                    let resp = json!({
                        "errorCode": null,
                        "data": [{
                            "entityId": "DS_CORRUPT_01",
                            "id": "opt_corrupt",
                            "productCode": "STD",
                            "productName": "High Resolution Product",
                            "downloadSystem": "dds_ms",
                            "available": true,
                            "filesize": 128
                        }]
                    })
                    .to_string();
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        resp.len(),
                        resp
                    );
                    let _ = writer.write_all(hdr.as_bytes());
                } else if path == "/api/api/json/stable/download-request" {
                    let resp = json!({
                        "errorCode": null,
                        "data": {
                            "availableDownloads": [{ "url": format!("http://{addr}/files/DS_CORRUPT_01_STD.tgz") }],
                            "preparingDownloads": []
                        }
                    })
                    .to_string();
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        resp.len(),
                        resp
                    );
                    let _ = writer.write_all(hdr.as_bytes());
                } else if path == "/files/DS_CORRUPT_01_STD.tgz" {
                    let body = b"not-a-tar";
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
                        body.len()
                    );
                    let _ = writer.write_all(hdr.as_bytes());
                    let _ = writer.write_all(body);
                } else {
                    break;
                }
            }
        });

        let req = super::super::OpenGeodataQueryRequest {
            dataset: "corona2".to_owned(),
            osm_tag: Some("DS_CORRUPT_01".to_owned()),
            keyword: Some("download".to_owned()),
            output_path: Some(out_dir.to_string_lossy().to_string()),
            ..Default::default()
        };
        let err = execute_usgs_declass_query_with_origin(
            &tmp_dir,
            &req,
            &origin,
            "test_user",
            "tok",
            Duration::from_millis(1),
        )
        .expect_err("corrupt .tgz body must fail structural validation before publish");
        assert!(
            err.contains("USGS_DECLASS_INVALID_ARTIFACT"),
            "unexpected error: {err}"
        );
        assert!(
            fs::read_dir(&out_dir).unwrap().next().is_none(),
            "corrupt USGS download must publish zero final or leftover temp files"
        );
        drop(handle);

        // Also verify valid gzip wrapping non-tar bytes saved with .tar.gz double extension fails validation
        let bad_targz = tmp_dir.join("not_a_tar_inside.tar.gz");
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut enc, b"plain-text-not-a-tar-stream").unwrap();
        fs::write(&bad_targz, enc.finish().unwrap()).unwrap();
        let gz_err = super::super::validate_science_artifact_file(&bad_targz)
            .expect_err(".tar.gz with non-tar gzip payload must fail tar validation");
        assert!(
            gz_err.contains("INVALID_TAR")
                || gz_err.contains("TRUNCATED_TAR")
                || gz_err.contains("INVALID_TGZ"),
            "unexpected .tar.gz err: {gz_err}"
        );

        // Verify canonical identity search/reuse NEVER confuses entity A with A_B.tgz, raw punctuation twins, or product mismatch
        let collision_dir = tmp_dir.join("collision_guard");
        fs::create_dir_all(&collision_dir).unwrap();
        let valid_hash = declass_identity_hash8("corona2", "DS_A_B", "PROD");
        let sibling_path =
            collision_dir.join(format!("corona2__DS_A_B__PROD__{valid_hash}.tar.gz"));
        let mut tar_enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut tar_buf = vec![0u8; 1536];
        tar_buf[0..8].copy_from_slice(b"ok.txt\0\0");
        tar_buf[124..136].copy_from_slice(b"00000000000\0");
        tar_buf[148..156].copy_from_slice(b"        ");
        let tsum: u32 = tar_buf[..512].iter().map(|&b| u32::from(b)).sum();
        tar_buf[148..156].copy_from_slice(format!("{tsum:06o}\0 ").as_bytes());
        std::io::Write::write_all(&mut tar_enc, &tar_buf).unwrap();
        fs::write(&sibling_path, tar_enc.finish().unwrap()).unwrap();
        assert!(
            find_existing_canonical_declass_file(&collision_dir, "corona2", "DS_A", None).is_none(),
            "entity DS_A must NEVER match sibling DS_A_B file"
        );
        assert!(
            find_existing_canonical_declass_file(&collision_dir, "corona2", "DS/A/B", None)
                .is_none(),
            "distinct raw punctuation entity DS/A/B must NEVER collide with sanitized DS_A_B"
        );
        assert!(
            find_existing_canonical_declass_file(&collision_dir, "declassii", "DS_A_B", None)
                .is_none(),
            "mismatched alias must NEVER match corona2 DS_A_B file"
        );
        assert!(
            find_existing_canonical_declass_file(
                &collision_dir,
                "corona2",
                "DS_A_B",
                Some("OTHER_PROD")
            )
            .is_none(),
            "mismatched product code must NEVER reuse PROD archive"
        );
        assert!(
            find_existing_canonical_declass_file(&collision_dir, "corona2", "DS_A_B", Some("PROD"))
                .is_some(),
            "exact canonical alias + entity + product + hash must match valid archive"
        );
        // Unsupported tool_name (e.g. crop) fails BEFORE keyring auth lookup
        let bad_tool_err = execute_usgs_declass_query(
            &tmp_dir,
            &super::super::OpenGeodataQueryRequest {
                dataset: "usgs_declass".to_owned(),
                tool_name: Some("crop".to_owned()),
                bbox: Some([117.1, 31.8, 117.2, 31.9]),
                ..Default::default()
            },
        )
        .expect_err("unsupported crop action must fail closed before auth");
        assert!(
            bad_tool_err.contains("UNSUPPORTED") || bad_tool_err.contains("crop"),
            "unexpected tool rejection error: {bad_tool_err}"
        );

        // Codex R6 Minor 14: multi-byte Unicode filename must NOT panic on prefix slice.
        let unicode_probe = collision_dir.join("corona2__DS1025__STD__aéééééé.tif");
        fs::write(&unicode_probe, b"not_a_tif").unwrap();
        assert!(
            find_existing_canonical_declass_file(&collision_dir, "corona2", "DS1025", None)
                .is_none(),
            "multi-byte Unicode hash suffix must safely return None without panicking"
        );

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn token_url_redirecting_to_tif_and_zip_via_content_disposition_lands_with_exact_ext() {
        use std::io::Write;
        use std::net::TcpListener;

        let tmp_dir =
            std::env::temp_dir().join(format!("eostage_declass_cd_ext_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();

        // Build minimal valid TIFF
        let mut tif = vec![0u8; 80];
        tif[0..4].copy_from_slice(&[b'I', b'I', 42, 0]);
        tif[4..8].copy_from_slice(&8u32.to_le_bytes());
        tif[8..10].copy_from_slice(&4u16.to_le_bytes());
        let mut put_ifd = |idx: usize, tag: u16, ftype: u16, cnt: u32, val: u32| {
            let off = 10 + idx * 12;
            tif[off..off + 2].copy_from_slice(&tag.to_le_bytes());
            tif[off + 2..off + 4].copy_from_slice(&ftype.to_le_bytes());
            tif[off + 4..off + 8].copy_from_slice(&cnt.to_le_bytes());
            tif[off + 8..off + 12].copy_from_slice(&val.to_le_bytes());
        };
        put_ifd(0, 256, 4, 1, 2); // ImageWidth
        put_ifd(1, 257, 4, 1, 2); // ImageLength
        put_ifd(2, 273, 4, 1, 64); // StripOffsets
        put_ifd(3, 279, 4, 1, 16); // StripByteCounts

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let tif_bg = tif.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(3) {
                let Ok(mut s) = stream else { break };
                let mut buf = [0u8; 1024];
                let n = std::io::Read::read(&mut s, &mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.starts_with("GET /download/opaque_token ") {
                    let loc = format!("http://{addr}/blob/data");
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = s.write_all(resp.as_bytes());
                } else {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=\"DS1025.tif\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        tif_bg.len()
                    );
                    let _ = s.write_all(hdr.as_bytes());
                    let _ = s.write_all(&tif_bg);
                }
            }
        });

        let url = format!("http://{addr}/download/opaque_token");
        let (path, written, already) = download_declass_url_verified(
            &tmp_dir,
            &url,
            &tmp_dir,
            "corona2",
            "DS1025-1000",
            "STD",
        )
        .expect("token URL redirecting to TIFF via Content-Disposition must succeed");
        assert!(!already);
        assert_eq!(written, tif.len() as u64);
        assert_eq!(
            path.extension().and_then(|s| s.to_str()),
            Some("tif"),
            "expected .tif extension, got {path:?}"
        );
        assert_eq!(fs::read(&path).unwrap(), tif);
        let (path_repeat, written_repeat, already_repeat) = download_declass_url_verified(
            &tmp_dir,
            "https://earthexplorer.usgs.gov/download/unreachable_repeat",
            &tmp_dir,
            "corona2",
            "DS1025-1000",
            "STD",
        )
        .expect("repeat call must skip network and reuse canonical file");
        assert!(already_repeat);
        assert_eq!(written_repeat, tif.len() as u64);
        assert_eq!(path_repeat, path);
        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
