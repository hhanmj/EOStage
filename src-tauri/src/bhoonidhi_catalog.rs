//! Multi-collection ISRO Bhoonidhi STAC search & authenticated download support:
//! - `bhoonidhi_eos04_mrs_l2b`: `EOS-04_SAR-MRS_L2B` (C-band SAR NRB ARD)
//! - `bhoonidhi_resourcesat_liss4`: `ResourceSat-2A_LISS4-MX70_L2`, `ResourceSat-2_LISS4-MX70_L2`
//! - `bhoonidhi_irs1a_liss`: `IRS-1A_LISS-2_L2`, `IRS-1A_LISS-1_L2` (1988–1996 ortho archive)
//! - `bhoonidhi_eos04_sm`: `EOS-04_SAR-MRS_SM` (500 m regional surface soil moisture)

use super::*;
use insar_download::nisar_multilevel_subset::BhoonidhiSessionGuard;
use insar_provider::bhoonidhi::{
    lookup_bhoonidhi_extended_dataset, BhoonidhiDatasetDescriptor, BHOONIDHI_DOWNLOAD_PATH,
    BHOONIDHI_SEARCH_URL,
};

const BHOONIDHI_DOWNLOAD_BASE_URL: &str = "https://bhoonidhi-api.nrsc.gov.in/download";
const BHOONIDHI_PUBLIC_THUMB_HOST: &str = "bhoonidhi.nrsc.gov.in";
const BHOONIDHI_MAX_SEARCH_JSON_BYTES: u64 = 16 * 1024 * 1024;
const BHOONIDHI_MAX_ERROR_BYTES: u64 = 256 * 1024;
const BHOONIDHI_MAX_ARCHIVE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const BHOONIDHI_MAX_SEARCH_WINDOWS: usize = 3;
const BHOONIDHI_RATE_LIMIT_RETRY_CAP_SECS: u64 = 15;
const BHOONIDHI_SEARCH_TIMEOUT_SECS: u64 = 60;
const BHOONIDHI_DOWNLOAD_TIMEOUT_SECS: u64 = 1800;

pub(crate) trait BhoonidhiSessionOps {
    fn access_token(&self) -> Result<(String, u64), String>;
    fn refresh_after_rejection(&self, failed_generation: u64) -> Result<(String, u64), String>;
    fn explicit_logout(&mut self) -> Result<(), String>;
}

struct LiveBhoonidhiSession {
    guard: Option<BhoonidhiSessionGuard>,
}

impl LiveBhoonidhiSession {
    fn authenticate(app_data_dir: &Path) -> Result<Self, String> {
        let parsed = insar_core::ParsedNetworkProxyFile::load_from_app_data_dir(app_data_dir);
        let policy =
            insar_core::resolve_channel_proxy(&parsed, insar_core::NetworkSourceChannel::Bhoonidhi)
                .to_provider_policy();
        let guard = BhoonidhiSessionGuard::authenticate_with_policy(policy)?;
        Ok(Self { guard: Some(guard) })
    }
}

impl BhoonidhiSessionOps for LiveBhoonidhiSession {
    fn access_token(&self) -> Result<(String, u64), String> {
        self.guard
            .as_ref()
            .ok_or_else(|| "BHOONIDHI_SESSION_CLOSED".to_owned())?
            .access_token()
    }

    fn refresh_after_rejection(&self, failed_generation: u64) -> Result<(String, u64), String> {
        self.guard
            .as_ref()
            .ok_or_else(|| "BHOONIDHI_SESSION_CLOSED".to_owned())?
            .refresh_after_rejection(failed_generation)
    }

    fn explicit_logout(&mut self) -> Result<(), String> {
        if let Some(guard) = self.guard.take() {
            guard.explicit_logout()
        } else {
            Ok(())
        }
    }
}

impl Drop for LiveBhoonidhiSession {
    fn drop(&mut self) {
        if let Some(guard) = self.guard.take() {
            let _ = guard.explicit_logout();
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ParsedBhoonidhiCatalogRequest {
    pub descriptor: &'static BhoonidhiDatasetDescriptor,
    pub is_download: bool,
    pub bbox: [f64; 4],
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub collections: Vec<String>,
    pub orbit_direction: Option<String>,
    pub polarization: Option<String>,
    pub look_direction: Option<String>,
    pub target_item_id: Option<String>,
    pub resolved_out_dir: Option<PathBuf>,
    pub date_clamped_to_mission: bool,
}

fn default_bhoonidhi_subdir(dataset_id: &str) -> &'static str {
    match dataset_id {
        "bhoonidhi_eos04_mrs_l2b" => "bhoonidhi_eos04_mrs_l2b",
        "bhoonidhi_resourcesat_liss4" => "bhoonidhi_resourcesat_liss4",
        "bhoonidhi_irs1a_liss" => "bhoonidhi_irs1a_liss",
        "bhoonidhi_eos04_sm" => "bhoonidhi_eos04_sm",
        _ => "bhoonidhi_catalog",
    }
}

fn validate_safe_item_id(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 256
        || trimmed.chars().any(char::is_control)
        || trimmed.contains("..")
        || trimmed.contains(['/', '\\', '\0', '?', '&', '#'])
    {
        return Err(format!(
            "BHOONIDHI_INVALID_ITEM_ID: 非法的景编号或资产标识 '{trimmed}'"
        ));
    }
    Ok(trimmed.to_owned())
}

fn normalize_orbit_token(raw: &str) -> Result<Option<String>, String> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "" | "ALL" => Ok(None),
        "ASC" | "ASCENDING" => Ok(Some("ASCENDING".to_owned())),
        "DESC" | "DESCENDING" => Ok(Some("DESCENDING".to_owned())),
        other => Err(format!(
            "BHOONIDHI_INVALID_FILTER_TOKEN: 不支持的轨道方向 '{other}'（仅支持 ALL / ASCENDING / DESCENDING）"
        )),
    }
}

fn normalize_polarization_token(raw: &str) -> Result<Option<String>, String> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "" | "ALL" => Ok(None),
        "DH" | "DV" | "HH" | "VV" | "VH" | "HV" => Ok(Some(raw.trim().to_ascii_uppercase())),
        other => Err(format!(
            "BHOONIDHI_INVALID_FILTER_TOKEN: 不支持的极化方式 '{other}'（仅支持 ALL / DH / DV / HH / VV / VH / HV）"
        )),
    }
}

fn normalize_look_token(raw: &str) -> Result<Option<String>, String> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "" | "ALL" => Ok(None),
        "L" | "LEFT" => Ok(Some("LEFT".to_owned())),
        "R" | "RIGHT" => Ok(Some("RIGHT".to_owned())),
        other => Err(format!(
            "BHOONIDHI_INVALID_FILTER_TOKEN: 不支持的侧视方向 '{other}'（仅支持 ALL / LEFT / RIGHT）"
        )),
    }
}

pub(crate) fn validate_bhoonidhi_catalog_request_stateless(
    req: &OpenGeodataQueryRequest,
) -> Result<ParsedBhoonidhiCatalogRequest, String> {
    let desc = lookup_bhoonidhi_extended_dataset(&req.dataset).ok_or_else(|| {
        format!(
            "UNSUPPORTED_OPEN_GEODATA_DATASET: 未知的 Bhoonidhi 数据集 '{}'",
            req.dataset
        )
    })?;
    validate_supported_tool_name(req, &["search", "preview", "download"], desc.dataset_id)?;
    let bbox = validate_required_bbox(req.bbox, desc.dataset_id)?;
    validate_optional_absolute_output_path(req.output_path.as_deref(), "BHOONIDHI")?;

    let explicit_tool = req
        .tool_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    let mut kw_start: Option<String> = None;
    let mut kw_end: Option<String> = None;
    let mut kw_action: Option<String> = None;
    let mut kw_collection: Option<String> = None;
    let mut kw_all_collections = false;
    let mut orbit_direction: Option<String> = None;
    let mut polarization: Option<String> = None;
    let mut look_direction: Option<String> = None;

    if let Some(kw_raw) = req
        .keyword
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        for tok in kw_raw.split('|').map(str::trim).filter(|t| !t.is_empty()) {
            if let Some((s_raw, e_raw)) = tok.split_once("..") {
                let s = s_raw.trim();
                let e = e_raw.trim();
                if s.is_empty() && e.is_empty() {
                    continue;
                }
                if s.is_empty() || e.is_empty() {
                    return Err(format!(
                        "BHOONIDHI_INVALID_DATE_RANGE: 日期区间 '{tok}' 必须同时包含起止日期"
                    ));
                }
                if !is_valid_iso_date(s) || !is_valid_iso_date(e) {
                    return Err(format!(
                        "BHOONIDHI_INVALID_DATE_RANGE: 无效日期格式 '{tok}'（需 YYYY-MM-DD）"
                    ));
                }
                if s > e {
                    return Err(format!(
                        "BHOONIDHI_INVALID_DATE_RANGE: 起始日期 ({s}) 不能晚于结束日期 ({e})"
                    ));
                }
                kw_start = Some(s.to_owned());
                kw_end = Some(e.to_owned());
                continue;
            }
            let lower = tok.to_ascii_lowercase();
            match lower.as_str() {
                "search" | "preview" | "download" | "search_only" => {
                    kw_action = Some(lower);
                    continue;
                }
                "all" => {
                    kw_all_collections = true;
                    continue;
                }
                _ => {}
            }
            if let Some(val) = lower.strip_prefix("orbit:") {
                if !desc.supports_sar_filters {
                    return Err(format!(
                        "BHOONIDHI_INVALID_FILTER_TOKEN: 数据集 {} 不支持轨道方向筛选 '{tok}'",
                        desc.dataset_id
                    ));
                }
                orbit_direction = normalize_orbit_token(val)?;
                continue;
            }
            if let Some(val) = lower.strip_prefix("pol:") {
                if !desc.supports_sar_filters {
                    return Err(format!(
                        "BHOONIDHI_INVALID_FILTER_TOKEN: 数据集 {} 不支持极化筛选 '{tok}'",
                        desc.dataset_id
                    ));
                }
                polarization = normalize_polarization_token(val)?;
                continue;
            }
            if let Some(val) = lower.strip_prefix("look:") {
                if !desc.supports_sar_filters {
                    return Err(format!(
                        "BHOONIDHI_INVALID_FILTER_TOKEN: 数据集 {} 不支持侧视方向筛选 '{tok}'",
                        desc.dataset_id
                    ));
                }
                look_direction = normalize_look_token(val)?;
                continue;
            }
            if let Some(matched) = desc
                .collections
                .iter()
                .find(|c| c.eq_ignore_ascii_case(tok))
            {
                kw_collection = Some((*matched).to_owned());
                continue;
            }
            return Err(format!(
                "BHOONIDHI_INVALID_FILTER_TOKEN: 数据集 {} 不支持的筛选条件 '{tok}'",
                desc.dataset_id
            ));
        }
    }

    if let Some(ref tool) = explicit_tool {
        if (tool == "search" || tool == "preview") && kw_action.as_deref() == Some("download") {
            return Err(
                "UNSUPPORTED_TOOL_OPERATION: tool_name=search/preview 与 keyword=download 冲突"
                    .to_owned(),
            );
        }
    }

    let is_download = match explicit_tool.as_deref() {
        Some("download") => true,
        Some("search") | Some("preview") => false,
        _ => kw_action.as_deref() == Some("download"),
    };

    let code_trimmed = req.code.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let mut code_collection: Option<String> = None;
    let mut code_is_all = false;
    if let Some(code_val) = code_trimmed {
        if code_val.eq_ignore_ascii_case("ALL") {
            code_is_all = true;
        } else if let Some(matched) = desc
            .collections
            .iter()
            .find(|c| c.eq_ignore_ascii_case(code_val))
        {
            code_collection = Some((*matched).to_owned());
        } else {
            return Err(format!(
                "BHOONIDHI_UNSUPPORTED_COLLECTION: 数据集 {} 不支持集合 '{code_val}'",
                desc.dataset_id
            ));
        }
    }

    if let (Some(c1), Some(c2)) = (&code_collection, &kw_collection) {
        if c1 != c2 {
            return Err(format!(
                "BHOONIDHI_CONFLICTING_COLLECTION: code ({c1}) 与筛选集合 ({c2}) 不一致"
            ));
        }
    }

    let collections: Vec<String> = if let Some(col) = code_collection.or(kw_collection) {
        vec![col]
    } else if code_is_all || kw_all_collections || desc.collections.len() > 1 {
        desc.collections.iter().map(|c| (*c).to_owned()).collect()
    } else {
        desc.collections.iter().map(|c| (*c).to_owned()).collect()
    };

    let target_item_id = req
        .osm_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(validate_safe_item_id)
        .transpose()?;

    if is_download && target_item_id.is_some() && code_is_all && desc.collections.len() > 1 {
        return Err(
            "BHOONIDHI_UNSUPPORTED_COLLECTION: 指定景直接下载必须传入明确的子集合，不能使用 ALL"
                .to_owned(),
        );
    }

    let req_sd = req
        .start_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let req_ed = req
        .end_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (raw_start, raw_end) = match (req_sd, req_ed) {
        (Some(s), Some(e)) => {
            if !is_valid_iso_date(s) || !is_valid_iso_date(e) {
                return Err(format!(
                    "BHOONIDHI_INVALID_DATE_RANGE: 无效的起止日期 '{s}'..'{e}'（需 YYYY-MM-DD）"
                ));
            }
            if s > e {
                return Err(format!(
                    "BHOONIDHI_INVALID_DATE_RANGE: 起始日期 ({s}) 不能晚于结束日期 ({e})"
                ));
            }
            (Some(s.to_owned()), Some(e.to_owned()))
        }
        (Some(_), None) | (None, Some(_)) => {
            return Err(
                "BHOONIDHI_INVALID_DATE_RANGE: start_date 与 end_date 必须成对提供".to_owned(),
            );
        }
        (None, None) => (kw_start, kw_end),
    };

    let is_direct_frozen_download =
        is_download && target_item_id.is_some() && collections.len() == 1;

    let mut start_date = raw_start;
    let mut end_date = raw_end;
    let mut date_clamped_to_mission = false;

    if !is_direct_frozen_download {
        let (Some(mut sd), Some(mut ed)) = (start_date.take(), end_date.take()) else {
            return Err(format!(
                "BHOONIDHI_MISSING_DATE_RANGE: 数据集 {} 检索需要明确的 start_date 与 end_date",
                desc.dataset_id
            ));
        };
        if let Some((win_min, win_max)) = desc.mission_window {
            if ed.as_str() < win_min || sd.as_str() > win_max {
                return Err(format!(
                    "BHOONIDHI_DATE_OUT_OF_MISSION_WINDOW: {} 仅覆盖 {win_min} 至 {win_max} 历史在轨档案，当前范围 ({sd}..{ed}) 无交叉窗口。",
                    desc.dataset_id
                ));
            }
            if sd.as_str() < win_min {
                sd = win_min.to_owned();
                date_clamped_to_mission = true;
            }
            if ed.as_str() > win_max {
                ed = win_max.to_owned();
                date_clamped_to_mission = true;
            }
        }
        start_date = Some(sd.clone());
        end_date = Some(ed.clone());
        let _ = split_bhoonidhi_windows_365(&sd, &ed)?;
    }

    Ok(ParsedBhoonidhiCatalogRequest {
        descriptor: desc,
        is_download,
        bbox,
        start_date,
        end_date,
        collections,
        orbit_direction,
        polarization,
        look_direction,
        target_item_id,
        resolved_out_dir: None,
        date_clamped_to_mission,
    })
}

pub(crate) fn validate_bhoonidhi_catalog_request_pre_side_effect(
    app_data_dir: &Path,
    req: &OpenGeodataQueryRequest,
) -> Result<ParsedBhoonidhiCatalogRequest, String> {
    let mut parsed = validate_bhoonidhi_catalog_request_stateless(req)?;
    let has_explicit_out = req
        .output_path
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let resolved_out_dir = if parsed.is_download || has_explicit_out {
        Some(resolve_geodata_output_dir_checked(
            req.output_path.as_deref(),
            app_data_dir
                .join("geodata_downloads")
                .join(default_bhoonidhi_subdir(parsed.descriptor.dataset_id)),
            "BHOONIDHI_UNSAFE_OUTPUT_DIR",
        )?)
    } else {
        None
    };
    parsed.resolved_out_dir = resolved_out_dir;
    Ok(parsed)
}

fn collection_slug(collection: &str) -> String {
    let mut slug = String::with_capacity(collection.len());
    let mut prev_us = false;
    for ch in collection.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_us = false;
        } else if !prev_us {
            slug.push('_');
            prev_us = true;
        }
    }
    let trimmed = slug.trim_matches('_');
    if trimmed.is_empty() {
        "bhoonidhi".to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub(crate) fn canonical_bhoonidhi_asset_stem(collection: &str, item_id: &str) -> String {
    let col_slug = collection_slug(collection);
    let item_stem = safe_canonical_asset_stem(item_id, "scene");
    format!("{col_slug}__{item_stem}")
}

fn find_existing_valid_bhoonidhi_file(
    dir: &Path,
    collection: &str,
    item_id: &str,
) -> Option<(PathBuf, u64)> {
    let stem = canonical_bhoonidhi_asset_stem(collection, item_id);
    for ext in ["zip", "tif", "tiff", "tar.gz", "tgz", "tar", "h5"] {
        let cand = dir.join(format!("{stem}.{ext}"));
        if let Some(bytes) = existing_valid_science_file_bytes(&cand) {
            return Some((cand, bytes));
        }
    }
    None
}

fn split_bhoonidhi_windows_365(
    start_ymd: &str,
    end_ymd: &str,
) -> Result<Vec<(String, String)>, String> {
    let start_d = chrono::NaiveDate::parse_from_str(start_ymd.trim(), "%Y-%m-%d")
        .map_err(|_| format!("BHOONIDHI_INVALID_DATE_RANGE: 无效起始日期 '{start_ymd}'"))?;
    let end_d = chrono::NaiveDate::parse_from_str(end_ymd.trim(), "%Y-%m-%d")
        .map_err(|_| format!("BHOONIDHI_INVALID_DATE_RANGE: 无效结束日期 '{end_ymd}'"))?;
    if end_d < start_d {
        return Err(format!(
            "BHOONIDHI_INVALID_DATE_RANGE: 起始日期 ({start_ymd}) 不能晚于结束日期 ({end_ymd})"
        ));
    }
    if end_d <= start_d + chrono::Duration::days(365) {
        return Ok(vec![(start_ymd.to_owned(), end_ymd.to_owned())]);
    }
    let mut windows = Vec::new();
    let mut cur_end = end_d;
    loop {
        if cur_end < start_d {
            break;
        }
        let span_start = cur_end - chrono::Duration::days(365);
        let chunk_start = if span_start < start_d {
            start_d
        } else {
            span_start
        };
        windows.push((
            chunk_start.format("%Y-%m-%d").to_string(),
            cur_end.format("%Y-%m-%d").to_string(),
        ));
        if windows.len() > BHOONIDHI_MAX_SEARCH_WINDOWS {
            return Err(format!(
                "BHOONIDHI_DATE_WINDOW_TOO_WIDE: Bhoonidhi 单次检索最多覆盖约 3 年（{BHOONIDHI_MAX_SEARCH_WINDOWS} 个 366 天分段，接口搜索限速 2 次/分钟），当前范围 ({start_ymd}..{end_ymd}) 过宽，请缩小起止日期后重试。"
            ));
        }
        if chunk_start <= start_d {
            break;
        }
        cur_end = chunk_start - chrono::Duration::days(1);
    }
    Ok(windows)
}

fn safe_bhoonidhi_thumb_url(raw: Option<&str>) -> Option<String> {
    let val = raw.map(str::trim).filter(|s| !s.is_empty())?;
    let parsed = reqwest::Url::parse(val).ok()?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some(BHOONIDHI_PUBLIC_THUMB_HOST)
        || parsed.port_or_known_default() != Some(443)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    Some(parsed.to_string())
}

fn parse_feature_look_direction(props: &Value) -> Option<&'static str> {
    for key in [
        "Look_Direction",
        "Look_dir",
        "LookDirection",
        "look_direction",
    ] {
        if let Some(raw) = props.get(key).and_then(Value::as_str) {
            let up = raw.trim().to_ascii_uppercase();
            if up == "L" || up.starts_with("LEFT") {
                return Some("LEFT");
            }
            if up == "R" || up.starts_with("RIGHT") {
                return Some("RIGHT");
            }
        }
    }
    None
}

fn parse_feature_cloud_cover(props: &Value) -> Option<f64> {
    for key in [
        "eo:cloud_cover",
        "CloudCover",
        "cloud_cover",
        "CLOUD_PERCENT",
    ] {
        if let Some(v) = props.get(key) {
            if let Some(num) = v
                .as_f64()
                .filter(|n| n.is_finite() && *n >= 0.0 && *n <= 100.0)
            {
                return Some(num);
            }
            if let Some(s) = v.as_str() {
                if let Ok(num) = s.trim().parse::<f64>() {
                    if num.is_finite() && (0.0..=100.0).contains(&num) {
                        return Some(num);
                    }
                }
            }
        }
    }
    None
}

fn execute_bhoonidhi_search_post(
    app_data_dir: &Path,
    search_url: &str,
    bearer_token: &str,
    body: &Value,
    allow_debug_loopback: bool,
) -> Result<reqwest::blocking::Response, String> {
    let parsed = reqwest::Url::parse(search_url.trim())
        .map_err(|e| format!("BHOONIDHI_INVALID_SEARCH_URL: {e}"))?;
    let hop = build_ssrf_guarded_hop_client(
        app_data_dir,
        &parsed,
        Some(is_trusted_builtin_geodata_host),
        allow_debug_loopback,
        BHOONIDHI_SEARCH_TIMEOUT_SECS,
        None,
    )?;
    hop.client
        .post(parsed)
        .header(reqwest::header::ACCEPT, "application/json")
        .bearer_auth(bearer_token)
        .json(body)
        .send()
        .map_err(|e| {
            format!(
                "BHOONIDHI_SEARCH_TRANSPORT_FAILED: {}",
                insar_core::sanitize_external_error_message(&e.to_string()).0
            )
        })
}

fn read_bounded_error_snippet(resp: reqwest::blocking::Response) -> String {
    let raw = read_bytes_response_bounded(
        resp,
        BHOONIDHI_MAX_ERROR_BYTES,
        "BHOONIDHI_ERROR",
        false,
        false,
    )
    .unwrap_or_default();
    let txt = String::from_utf8_lossy(&raw);
    insar_core::sanitize_external_error_message(&txt.chars().take(240).collect::<String>()).0
}

fn parse_retry_after_bounded(resp: &reqwest::blocking::Response) -> Duration {
    let secs = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(3)
        .clamp(1, BHOONIDHI_RATE_LIMIT_RETRY_CAP_SECS);
    Duration::from_secs(secs)
}

fn infer_bhoonidhi_cd_hint(content_disposition: Option<&str>) -> Option<&'static str> {
    let raw = content_disposition?.trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    let filename = lower
        .split(';')
        .find_map(|part| {
            let trimmed = part.trim();
            if let Some(rest) = trimmed.strip_prefix("filename*=") {
                let value = rest.split("''").nth(1).unwrap_or(rest);
                Some(value.trim_matches(['"', '\'', ' ']))
            } else if let Some(rest) = trimmed.strip_prefix("filename=") {
                Some(rest.trim_matches(['"', '\'', ' ']))
            } else {
                None
            }
        })
        .unwrap_or(lower.as_str());
    if filename.ends_with(".tgz") {
        Some("tgz")
    } else if filename.ends_with(".tar.gz") {
        Some("tar.gz")
    } else if filename.ends_with(".tar") {
        Some("tar")
    } else {
        None
    }
}

fn validate_staged_bhoonidhi_archive(
    open_file: &mut fs::File,
    cd_hint: Option<&'static str>,
    item_id: &str,
) -> Result<&'static str, String> {
    use std::io::{Read, Seek, SeekFrom};
    open_file.seek(SeekFrom::Start(0)).map_err(|e| {
        format!("BHOONIDHI_INVALID_ARCHIVE_STRUCTURE ({item_id}): seek failed ({e})")
    })?;
    let mut head = [0u8; 512];
    let n = open_file.read(&mut head).unwrap_or(0);
    let head_slice = &head[..n];
    open_file.seek(SeekFrom::Start(0)).map_err(|e| {
        format!("BHOONIDHI_INVALID_ARCHIVE_STRUCTURE ({item_id}): seek failed ({e})")
    })?;

    let sample = String::from_utf8_lossy(head_slice)
        .trim_start()
        .to_ascii_lowercase();
    if sample.starts_with("<!doctype")
        || sample.starts_with("<html")
        || sample.starts_with("<?xml")
        || sample.starts_with('{')
    {
        return Err(format!(
            "BHOONIDHI_INVALID_ARCHIVE_STRUCTURE ({item_id}): 下载内容为文本/网页错误响应而非有效遥感归档"
        ));
    }

    if head_slice.starts_with(b"PK\x03\x04") || head_slice.starts_with(b"PK\x05\x06") {
        validate_zip_eocd_structure_from_file(open_file).map_err(|err| {
            format!("BHOONIDHI_INVALID_ARCHIVE_STRUCTURE ({item_id}): ZIP 校验失败 ({err})")
        })?;
        return Ok("zip");
    }

    if head_slice.starts_with(b"II*\0")
        || head_slice.starts_with(b"MM\0*")
        || head_slice.starts_with(b"II+\0")
        || head_slice.starts_with(b"MM\0+")
    {
        validate_tiff_ifd_structure_from_file(open_file).map_err(|err| {
            format!("BHOONIDHI_INVALID_ARCHIVE_STRUCTURE ({item_id}): TIFF 校验失败 ({err})")
        })?;
        return Ok("tif");
    }

    if head_slice.len() >= 3 && head_slice[0] == 0x1F && head_slice[1] == 0x8B {
        validate_gzip_stream_file(open_file, true).map_err(|err| {
            format!("BHOONIDHI_INVALID_ARCHIVE_STRUCTURE ({item_id}): TAR.GZ 校验失败 ({err})")
        })?;
        return Ok(if cd_hint == Some("tgz") {
            "tgz"
        } else {
            "tar.gz"
        });
    }

    if head_slice.starts_with(b"\x89HDF\r\n\x1a\n") {
        validate_hdf5_superblock_from_file(open_file).map_err(|err| {
            format!("BHOONIDHI_INVALID_ARCHIVE_STRUCTURE ({item_id}): HDF5 校验失败 ({err})")
        })?;
        return Ok("h5");
    }

    if cd_hint == Some("tar") || (head_slice.len() >= 263 && &head_slice[257..262] == b"ustar") {
        validate_tar_stream(open_file).map_err(|err| {
            format!("BHOONIDHI_INVALID_ARCHIVE_STRUCTURE ({item_id}): TAR 校验失败 ({err})")
        })?;
        return Ok("tar");
    }

    Err(format!(
        "BHOONIDHI_INVALID_ARCHIVE_STRUCTURE ({item_id}): 无法识别或未通过结构校验的下载产物格式"
    ))
}

#[allow(clippy::too_many_arguments)]
fn search_bhoonidhi_collections(
    app_data_dir: &Path,
    parsed: &ParsedBhoonidhiCatalogRequest,
    exact_aoi: Option<&insar_provider::catalog::PreparedCatalogueAoi>,
    session: &dyn BhoonidhiSessionOps,
    search_url: &str,
    allow_debug_loopback: bool,
    bearer_tok: &mut String,
    tok_gen: &mut u64,
    rate_limit_backoff_override: Option<Duration>,
) -> Result<(Vec<Value>, bool), String> {
    let bbox = parsed.bbox;
    let norm_bbox = [
        bbox[0].min(bbox[2]),
        bbox[1].min(bbox[3]),
        bbox[0].max(bbox[2]),
        bbox[1].max(bbox[3]),
    ];
    let sd = parsed.start_date.as_deref().unwrap_or("2024-01-01");
    let ed = parsed.end_date.as_deref().unwrap_or("2025-12-31");
    let date_windows = split_bhoonidhi_windows_365(sd, ed)?;

    // Match the battle-tested `bhoonidhi_sband_products` CQL2 query (`Online == "Y"` only),
    // because live Bhoonidhi STAC features use TitleCase `"Node": "Descending"` and `"Look_dir": "Left"`
    // rather than consistent uppercase/snake keys. Exact SAR attribute filtering runs locally below.
    let filter_obj = json!({
        "op": "and",
        "args": [{ "op": "eq", "args": [{ "property": "Online" }, "Y"] }]
    });

    let mut collected_features: Vec<Value> = Vec::new();
    let mut seen_keys: std::collections::HashSet<(String, String)> =
        std::collections::HashSet::new();

    'window_loop: for (win_start, win_end) in date_windows {
        let search_body = json!({
            "collections": parsed.collections,
            "bbox": norm_bbox,
            "datetime": format!("{win_start}T00:00:00Z/{win_end}T23:59:59Z"),
            "filter": filter_obj,
            "filter-lang": "cql2-json",
            "limit": 200
        });

        for attempt in 0..2 {
            let resp = execute_bhoonidhi_search_post(
                app_data_dir,
                search_url,
                bearer_tok,
                &search_body,
                allow_debug_loopback,
            );
            match resp {
                Ok(r) if r.status() == reqwest::StatusCode::UNAUTHORIZED => {
                    if attempt == 0 {
                        let (nt, ng) = session.refresh_after_rejection(*tok_gen)?;
                        *bearer_tok = nt;
                        *tok_gen = ng;
                        continue;
                    }
                    return Err(
                        "BHOONIDHI_UNAUTHORIZED: Bhoonidhi 会话已过期，请检查账号设置".to_owned(),
                    );
                }
                Ok(r) if r.status() == reqwest::StatusCode::FORBIDDEN => {
                    return Err(
                        "BHOONIDHI_FORBIDDEN: Bhoonidhi 拒绝检索请求（HTTP 403），请确认账号权限与登录状态"
                            .to_owned(),
                    );
                }
                Ok(r) if r.status() == reqwest::StatusCode::PRECONDITION_FAILED => {
                    return Err(
                        "BHOONIDHI_CONCURRENT_LIMIT: Bhoonidhi 并发请求/会话数达到上限（HTTP 412），请稍候再试"
                            .to_owned(),
                    );
                }
                Ok(r) if r.status() == reqwest::StatusCode::TOO_MANY_REQUESTS => {
                    if attempt == 0 {
                        let wait = rate_limit_backoff_override
                            .unwrap_or_else(|| parse_retry_after_bounded(&r));
                        std::thread::sleep(wait);
                        continue;
                    }
                    return Err(
                        "BHOONIDHI_RATE_LIMITED: Bhoonidhi 接口请求过于频繁（每分钟检索限 2 次，HTTP 429），请稍后再试"
                            .to_owned(),
                    );
                }
                Ok(r) if r.status().is_success() => {
                    let win_json = read_json_response_bounded(
                        r,
                        BHOONIDHI_MAX_SEARCH_JSON_BYTES,
                        "BHOONIDHI_SEARCH",
                    )
                    .map_err(|e| format!("BHOONIDHI_SEARCH_JSON_PARSE_FAILED: {e}"))?;
                    if let Some(feats) = win_json["features"].as_array() {
                        for feat in feats {
                            let Some(id) =
                                feat["id"].as_str().map(str::trim).filter(|s| !s.is_empty())
                            else {
                                continue;
                            };
                            if validate_safe_item_id(id).is_err() {
                                continue;
                            }
                            let feat_col = feat["collection"]
                                .as_str()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .and_then(|c| {
                                    parsed
                                        .descriptor
                                        .collections
                                        .iter()
                                        .find(|allowed| allowed.eq_ignore_ascii_case(c))
                                        .copied()
                                })
                                .or_else(|| {
                                    if parsed.collections.len() == 1 {
                                        Some(parsed.collections[0].as_str())
                                    } else {
                                        None
                                    }
                                });
                            let Some(col) = feat_col else {
                                continue;
                            };
                            if !parsed.collections.iter().any(|c| c == col) {
                                continue;
                            }
                            let props = &feat["properties"];
                            let online_val = props["Online"]
                                .as_str()
                                .or_else(|| props["online"].as_str())
                                .unwrap_or("Y");
                            if online_val.eq_ignore_ascii_case("N") {
                                continue;
                            }
                            if parsed.descriptor.supports_sar_filters {
                                if let Some(ref req_orbit) = parsed.orbit_direction {
                                    if parse_bhoonidhi_orbit_direction(props, id)
                                        != Some(req_orbit.as_str())
                                    {
                                        continue;
                                    }
                                }
                                if let Some(ref req_pol) = parsed.polarization {
                                    let feat_pol = props["Polarization"]
                                        .as_str()
                                        .or_else(|| props["polarization"].as_str())
                                        .map(|v| v.trim().to_ascii_uppercase());
                                    if feat_pol.as_deref() != Some(req_pol.as_str()) {
                                        continue;
                                    }
                                }
                                if let Some(ref req_look) = parsed.look_direction {
                                    if parse_feature_look_direction(props)
                                        != Some(req_look.as_str())
                                    {
                                        continue;
                                    }
                                }
                            }
                            if let Some(aoi) = exact_aoi {
                                let Some(geom_obj) = feat
                                    .get("geometry")
                                    .and_then(super::closed_geojson_geometry_for_aoi_check)
                                else {
                                    continue;
                                };
                                if insar_core::validated_polygonal_geojson(&geom_obj).is_none()
                                    || !aoi.intersects_footprint(&geom_obj)
                                {
                                    continue;
                                }
                            }
                            if seen_keys.insert((col.to_owned(), id.to_owned())) {
                                let mut normalized = feat.clone();
                                normalized["_resolved_collection"] = Value::String(col.to_owned());
                                collected_features.push(normalized);
                                if collected_features.len() >= 50 {
                                    break 'window_loop;
                                }
                            }
                        }
                    }
                    break;
                }
                Ok(r) => {
                    let st = r.status();
                    let snippet = read_bounded_error_snippet(r);
                    let lower_txt = snippet.to_ascii_lowercase();
                    if st.as_u16() == 404
                        && (lower_txt.contains("no results found")
                            || lower_txt.contains("no data found"))
                    {
                        break;
                    }
                    if st.as_u16() == 404 {
                        return Err(format!(
                            "BHOONIDHI_SEARCH_HTTP_404 ({}): HTTP 404: {snippet}",
                            parsed.descriptor.dataset_id
                        ));
                    }
                    return Err(format!(
                        "BHOONIDHI_SEARCH_FAILED ({}): HTTP {st}: {snippet}",
                        parsed.descriptor.dataset_id
                    ));
                }
                Err(err) => {
                    return Err(format!(
                        "BHOONIDHI_SEARCH_FAILED ({}): {err}",
                        parsed.descriptor.dataset_id
                    ));
                }
            }
        }
    }

    Ok((collected_features, false))
}

fn parse_feature_bbox_array(val: Option<&Value>) -> Option<[f64; 4]> {
    let arr = val?.as_array()?;
    if arr.len() < 4 {
        return None;
    }
    let w = arr[0].as_f64()?;
    let s = arr[1].as_f64()?;
    let e = arr[2].as_f64()?;
    let n = arr[3].as_f64()?;
    (w.is_finite() && s.is_finite() && e.is_finite() && n.is_finite() && w < e && s < n)
        .then_some([w, s, e, n])
}

fn map_bhoonidhi_feature_item(
    feat: &Value,
    parsed: &ParsedBhoonidhiCatalogRequest,
    check_out_dir: Option<&Path>,
) -> Option<Value> {
    let id = feat["id"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let col = feat["_resolved_collection"]
        .as_str()
        .or_else(|| feat["collection"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let props = &feat["properties"];
    // Never substitute the query bbox when a feature lacks real geometry.
    let item_bbox = feat
        .get("geometry")
        .and_then(|g| insar_provider::bhoonidhi::derive_bbox_from_geojson(g).ok())
        .map(|b| [b.west, b.south, b.east, b.north])
        .or_else(|| parse_feature_bbox_array(feat.get("bbox")));
    let dl_url = reqwest::Url::parse_with_params(
        BHOONIDHI_DOWNLOAD_BASE_URL,
        &[("id", id), ("collection", col)],
    )
    .map(|u| u.to_string())
    .unwrap_or_default();
    let dt = props["datetime"]
        .as_str()
        .or_else(|| props["AcquisitionDateTime"].as_str())
        .or_else(|| props["start_datetime"].as_str())
        .unwrap_or("");
    let size_bytes = props["size"]
        .as_u64()
        .or_else(|| props["ContentLength"].as_u64())
        .or_else(|| props["file_size_bytes"].as_u64());
    let existing_local_path = check_out_dir.and_then(|dir| {
        find_existing_valid_bhoonidhi_file(dir, col, id)
            .map(|(p, _)| p.to_string_lossy().to_string())
    });
    // Never synthesize a fake footprint polygon from item/query bbox.
    let geometry = feat
        .get("geometry")
        .filter(|g| g.is_object())
        .cloned()
        .unwrap_or(Value::Null);
    let scene_identifier = props["Scene_Identifier"]
        .as_str()
        .or_else(|| props["scene_identifier"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
    let pol_str = props["Polarization"]
        .as_str()
        .or_else(|| props["polarization"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let orbit_dir = if parsed.descriptor.supports_sar_filters {
        parse_bhoonidhi_orbit_direction(props, id)
    } else {
        None
    };
    let look_dir = parse_feature_look_direction(props);
    let cloud_cover = parse_feature_cloud_cover(props);
    let raw_thumb_href = safe_bhoonidhi_thumb_url(
        feat.pointer("/assets/thumbnail/href")
            .and_then(Value::as_str),
    );
    let product_type = props["ProductType"]
        .as_str()
        .or_else(|| props["Mode"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(col);
    let platform = props["Platform"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(col);

    Some(json!({
        "id": id,
        "title": id,
        "scene_identifier": scene_identifier,
        "short_name": col,
        "collection": col,
        "dataset_alias": col,
        "platform": platform,
        "product_type": product_type,
        "beam_mode": product_type,
        "polarization": pol_str,
        "flight_direction": orbit_dir,
        "look_direction": look_dir,
        "cloud_cover": cloud_cover,
        "datetime": dt,
        "href": dl_url,
        "data_url": dl_url,
        "download_url": dl_url,
        "browse_url": raw_thumb_href,
        "thumbnail_url": raw_thumb_href,
        "preview_url": raw_thumb_href,
        "size_bytes": size_bytes,
        "file_size": size_bytes,
        "bbox": item_bbox,
        "already_downloaded": existing_local_path.is_some(),
        "local_file_path": existing_local_path,
        "geometry": geometry,
    }))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_bhoonidhi_catalog_query_with_hooks(
    app_data_dir: &Path,
    req: &OpenGeodataQueryRequest,
    session_factory: &dyn Fn() -> Result<Box<dyn BhoonidhiSessionOps>, String>,
    search_url: &str,
    download_base_url: &str,
    allow_debug_loopback: bool,
    rate_limit_backoff_override: Option<Duration>,
) -> Result<Value, String> {
    let parsed = validate_bhoonidhi_catalog_request_pre_side_effect(app_data_dir, req)?;

    let is_direct_frozen_download =
        parsed.is_download && parsed.target_item_id.is_some() && parsed.collections.len() == 1;

    if is_direct_frozen_download {
        let item_id = parsed
            .target_item_id
            .as_deref()
            .expect("checked target_item_id");
        let col = &parsed.collections[0];
        if let Some(out_dir) = parsed.resolved_out_dir.as_ref() {
            if let Some((existing_path, existing_bytes)) =
                find_existing_valid_bhoonidhi_file(out_dir, col, item_id)
            {
                let path_str = existing_path.to_string_lossy().to_string();
                return Ok(json!({
                    "ok": true,
                    "dataset": parsed.descriptor.dataset_id,
                    "resource_id": parsed.descriptor.resource_id,
                    "short_name": col,
                    "collection": col,
                    "count": 0,
                    "windows_truncated": false,
                    "date_clamped_to_mission": parsed.date_clamped_to_mission,
                    "empty_reason_zh": Value::Null,
                    "empty_reason_en": Value::Null,
                    "already_exists": true,
                    "target_item_id": item_id,
                    "downloaded_file": path_str,
                    "downloaded_path": path_str,
                    "downloaded_bytes": existing_bytes,
                    "items": [],
                }));
            }
        }
    }

    let mut session = session_factory()?;
    let (mut bearer_tok, mut tok_gen) = session.access_token()?;

    let mut windows_truncated = false;
    let mut items: Vec<Value> = Vec::new();
    let (target_item_opt, search_count_note): (Option<(String, String)>, Option<String>) =
        if is_direct_frozen_download {
            let item_id = parsed
                .target_item_id
                .clone()
                .expect("checked target_item_id");
            let col = parsed.collections[0].clone();
            (Some((item_id, col)), None)
        } else {
            let exact_aoi = req
                .aoi_geojson
                .as_ref()
                .and_then(Value::as_object)
                .and_then(insar_provider::catalog::PreparedCatalogueAoi::from_geojson);
            let (features, truncated) = search_bhoonidhi_collections(
                app_data_dir,
                &parsed,
                exact_aoi.as_ref(),
                session.as_ref(),
                search_url,
                allow_debug_loopback,
                &mut bearer_tok,
                &mut tok_gen,
                rate_limit_backoff_override,
            )?;
            windows_truncated = truncated;
            items = features
                .iter()
                .filter_map(|feat| {
                    map_bhoonidhi_feature_item(feat, &parsed, parsed.resolved_out_dir.as_deref())
                })
                .collect();
            super::filter_open_geodata_items_by_aoi(&mut items, req.aoi_geojson.as_ref());
            let chosen = if parsed.is_download && !items.is_empty() {
                if let Some(ref tid) = parsed.target_item_id {
                    let found = items
                        .iter()
                        .find(|it| it["id"].as_str() == Some(tid.as_str()))
                        .ok_or_else(|| {
                            format!("BHOONIDHI_TARGET_NOT_FOUND: 未在检索结果中找到 {tid}")
                        })?;
                    Some((
                        found["id"].as_str().unwrap_or_default().to_owned(),
                        found["collection"].as_str().unwrap_or_default().to_owned(),
                    ))
                } else {
                    Some((
                        items[0]["id"].as_str().unwrap_or_default().to_owned(),
                        items[0]["collection"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                    ))
                }
            } else {
                None
            };
            (chosen, None)
        };
    let _ = search_count_note;

    let mut already_exists = false;
    let mut target_item_id_out: Option<String> = None;
    let mut target_collection_out: Option<String> = None;
    let mut downloaded_file: Option<String> = None;
    let mut downloaded_bytes: u64 = 0;

    if let Some((item_id, col)) = target_item_opt {
        target_item_id_out = Some(item_id.clone());
        target_collection_out = Some(col.clone());
        let out_dir = parsed
            .resolved_out_dir
            .as_ref()
            .ok_or_else(|| "BHOONIDHI_MISSING_OUTPUT_DIR: 缺少有效的下载保存目录".to_owned())?;

        if let Some((existing_path, existing_bytes)) =
            find_existing_valid_bhoonidhi_file(out_dir, &col, &item_id)
        {
            already_exists = true;
            downloaded_bytes = existing_bytes;
            downloaded_file = Some(existing_path.to_string_lossy().to_string());
        } else {
            let mut dl_url_parsed = reqwest::Url::parse(download_base_url.trim())
                .map_err(|e| format!("BHOONIDHI_INVALID_DOWNLOAD_URL: {e}"))?;
            dl_url_parsed
                .query_pairs_mut()
                .append_pair("id", &item_id)
                .append_pair("collection", &col);
            let dl_url = dl_url_parsed.to_string();

            fs::create_dir_all(out_dir).map_err(|e| format!("CREATE_DIR_FAILED: {e}"))?;
            let canonical_stem = canonical_bhoonidhi_asset_stem(&col, &item_id);
            let staging_dest = out_dir.join(format!("{canonical_stem}.bhoonidhi-dl.tmp"));
            let context_tag = format!("BHOONIDHI_DOWNLOAD ({item_id})");
            let mut verified_ext_opt: Option<String> = None;
            let mut written_opt: Option<u64> = None;
            for attempt in 0..2 {
                let auth = insar_download::TransferAuth::bearer(bearer_tok.as_str())
                    .map_err(|e| format!("BHOONIDHI_UNAUTHORIZED: {e}"))?;
                let res = crate::direct_download_bridge::download_direct_validated(
                    crate::direct_download_bridge::DirectBridgeParams {
                        app_data_dir,
                        url: &dl_url,
                        dest: &staging_dest,
                        domain_profile: insar_download::DomainProfile::IsroBhoonidhi,
                        max_bytes: BHOONIDHI_MAX_ARCHIVE_BYTES,
                        expected_size: None,
                        checksum: None,
                        strict_part_context: false,
                        allow_loopback: allow_debug_loopback,
                        timeout_secs: BHOONIDHI_DOWNLOAD_TIMEOUT_SECS,
                        context_tag: &context_tag,
                        host_allowlist_fn: Some(is_trusted_builtin_geodata_host),
                        cancel_flag: None,
                    },
                    &auth,
                    |_, _| Ok(()),
                );
                match res {
                    Ok(done) => {
                        let cd_hint = infer_bhoonidhi_cd_hint(done.content_disposition.as_deref());
                        let mut open_file = fs::OpenOptions::new()
                            .read(true)
                            .open(&staging_dest)
                            .map_err(|e| {
                                let _ = fs::remove_file(&staging_dest);
                                format!(
                                    "BHOONIDHI_INVALID_ARCHIVE_STRUCTURE ({item_id}): open staged failed ({e})"
                                )
                            })?;
                        let ext = match validate_staged_bhoonidhi_archive(
                            &mut open_file,
                            cd_hint,
                            &item_id,
                        ) {
                            Ok(ext) => ext,
                            Err(err) => {
                                let _ = fs::remove_file(&staging_dest);
                                return Err(err);
                            }
                        };
                        verified_ext_opt = Some(ext.to_owned());
                        written_opt = Some(done.bytes_written);
                        break;
                    }
                    Err(err) if err.cancelled || err.paused => {
                        return Err(crate::direct_download_bridge::format_direct_error(
                            &context_tag,
                            err,
                        ));
                    }
                    Err(err) if err.http_status == Some(401) => {
                        if attempt == 0 {
                            let (nt, ng) = session.refresh_after_rejection(tok_gen)?;
                            bearer_tok = nt;
                            tok_gen = ng;
                            continue;
                        }
                        return Err(
                            "BHOONIDHI_UNAUTHORIZED: Bhoonidhi 会话已失效，请重新验证账号"
                                .to_owned(),
                        );
                    }
                    Err(err) if err.http_status == Some(403) => {
                        return Err(format!(
                            "BHOONIDHI_FORBIDDEN: Bhoonidhi 拒绝下载 {item_id}（HTTP 403），该景可能已过期或无访问权限"
                        ));
                    }
                    Err(err) if err.http_status == Some(404) => {
                        return Err(format!(
                            "BHOONIDHI_PRODUCT_NOT_FOUND: Bhoonidhi 未找到在线归档 {item_id}（HTTP 404）"
                        ));
                    }
                    Err(err) if err.http_status == Some(412) => {
                        return Err(format!(
                            "BHOONIDHI_CONCURRENT_LIMIT: Bhoonidhi 并发下载数超过上限（HTTP 412），请等待当前下载完成后再试 ({item_id})"
                        ));
                    }
                    Err(err) if err.http_status == Some(429) => {
                        if attempt == 0 {
                            let wait = rate_limit_backoff_override.unwrap_or_else(|| {
                                Duration::from_secs(
                                    insar_download::bhoonidhi_rate_limit_cooldown_remaining_secs()
                                        .unwrap_or(5),
                                )
                            });
                            std::thread::sleep(wait);
                            continue;
                        }
                        return Err(format!(
                            "BHOONIDHI_RATE_LIMITED: Bhoonidhi 下载触发限流（HTTP 429），请稍后再试 ({item_id})"
                        ));
                    }
                    Err(err) if err.code == "VALIDATION_FAILED" => {
                        return Err(err.reason_zh);
                    }
                    Err(err) => {
                        return Err(format!(
                            "BHOONIDHI_DOWNLOAD_NETWORK_FAILED ({item_id}): {}",
                            err.reason_zh
                        ));
                    }
                }
            }
            let verified_ext = verified_ext_opt
                .ok_or_else(|| format!("BHOONIDHI_RATE_LIMITED: 下载失败 ({item_id})"))?;
            let written = written_opt
                .ok_or_else(|| format!("BHOONIDHI_RATE_LIMITED: 下载失败 ({item_id})"))?;
            let dest_path = out_dir.join(format!("{canonical_stem}.{verified_ext}"));
            preflight_safe_output_file(&dest_path, &context_tag)?;
            crate::direct_download_bridge::atomic_replace_cross_platform(
                &staging_dest,
                &dest_path,
                &context_tag,
            )?;

            downloaded_bytes = written;
            downloaded_file = Some(dest_path.to_string_lossy().to_string());
        }
    }

    let _ = session.explicit_logout();

    let empty_reason_zh = if !is_direct_frozen_download && items.is_empty() {
        Some(format!(
            "当前研究区与时间窗口内暂未检索到 ISRO Bhoonidhi {} 在线归档数据。",
            parsed.collections.join(" / ")
        ))
    } else {
        None
    };
    let empty_reason_en = if !is_direct_frozen_download && items.is_empty() {
        Some(format!(
            "No online ISRO Bhoonidhi {} scenes matched the selected AOI and date window.",
            parsed.collections.join(" / ")
        ))
    } else {
        None
    };

    Ok(json!({
        "ok": true,
        "dataset": parsed.descriptor.dataset_id,
        "resource_id": parsed.descriptor.resource_id,
        "short_name": parsed.collections.join(", "),
        "collection": target_collection_out.unwrap_or_else(|| parsed.collections.join(", ")),
        "count": items.len(),
        "windows_truncated": windows_truncated,
        "date_clamped_to_mission": parsed.date_clamped_to_mission,
        "empty_reason_zh": empty_reason_zh,
        "empty_reason_en": empty_reason_en,
        "already_exists": already_exists,
        "target_item_id": target_item_id_out,
        "downloaded_file": downloaded_file,
        "downloaded_path": downloaded_file,
        "downloaded_bytes": downloaded_bytes,
        "items": items,
    }))
}

pub(crate) fn execute_bhoonidhi_catalog_query(
    app_data_dir: &Path,
    req: &OpenGeodataQueryRequest,
) -> Result<Value, String> {
    let factory = || -> Result<Box<dyn BhoonidhiSessionOps>, String> {
        Ok(Box::new(LiveBhoonidhiSession::authenticate(app_data_dir)?))
    };
    let download_url = format!(
        "{}{}",
        insar_provider::bhoonidhi::BHOONIDHI_API_BASE_URL,
        BHOONIDHI_DOWNLOAD_PATH
    );
    execute_bhoonidhi_catalog_query_with_hooks(
        app_data_dir,
        req,
        &factory,
        BHOONIDHI_SEARCH_URL,
        &download_url,
        false,
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> std::io::Result<Self> {
            static SEQ: AtomicUsize = AtomicUsize::new(1);
            let n = SEQ.fetch_add(1, Ordering::SeqCst);
            let p = std::env::temp_dir().join(format!(
                "eostage_bhoonidhi_test_{}_{}",
                std::process::id(),
                n
            ));
            fs::create_dir_all(&p)?;
            Ok(Self { path: p })
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    struct MockSessionState {
        token: Mutex<String>,
        gen: AtomicUsize,
        refreshes: AtomicUsize,
        logouts: AtomicUsize,
        fail_refresh: AtomicBool,
    }

    impl MockSessionState {
        fn new(initial: &str) -> Arc<Self> {
            Arc::new(Self {
                token: Mutex::new(initial.to_owned()),
                gen: AtomicUsize::new(1),
                refreshes: AtomicUsize::new(0),
                logouts: AtomicUsize::new(0),
                fail_refresh: AtomicBool::new(false),
            })
        }
    }

    struct MockSessionHandle {
        state: Arc<MockSessionState>,
        logged_out: bool,
    }

    impl BhoonidhiSessionOps for MockSessionHandle {
        fn access_token(&self) -> Result<(String, u64), String> {
            let tok = self.state.token.lock().unwrap().clone();
            Ok((tok, self.state.gen.load(Ordering::SeqCst) as u64))
        }

        fn refresh_after_rejection(
            &self,
            _failed_generation: u64,
        ) -> Result<(String, u64), String> {
            self.state.refreshes.fetch_add(1, Ordering::SeqCst);
            if self.state.fail_refresh.load(Ordering::SeqCst) {
                return Err("BHOONIDHI_REFRESH_FAILED: simulated".to_owned());
            }
            let next_gen = self.state.gen.fetch_add(1, Ordering::SeqCst) + 1;
            let next_tok = format!("refreshed-tok-{next_gen}");
            *self.state.token.lock().unwrap() = next_tok.clone();
            Ok((next_tok, next_gen as u64))
        }

        fn explicit_logout(&mut self) -> Result<(), String> {
            if !self.logged_out {
                self.logged_out = true;
                self.state.logouts.fetch_add(1, Ordering::SeqCst);
            }
            Ok(())
        }
    }

    impl Drop for MockSessionHandle {
        fn drop(&mut self) {
            if !self.logged_out {
                self.logged_out = true;
                self.state.logouts.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    fn minimal_valid_zip_bytes() -> Vec<u8> {
        let mut eocd = vec![0_u8; 22];
        eocd[0..4].copy_from_slice(b"PK\x05\x06");
        eocd
    }

    fn minimal_valid_tiff_bytes() -> Vec<u8> {
        let mut buf = vec![0_u8; 80];
        buf[0..4].copy_from_slice(&[b'I', b'I', 42, 0]);
        buf[4..8].copy_from_slice(&8_u32.to_le_bytes());
        buf[8..10].copy_from_slice(&4_u16.to_le_bytes());
        let write_ifd = |b: &mut [u8], idx: usize, tag: u16, ftype: u16, cnt: u32, val: u32| {
            let off = 10 + idx * 12;
            b[off..off + 2].copy_from_slice(&tag.to_le_bytes());
            b[off + 2..off + 4].copy_from_slice(&ftype.to_le_bytes());
            b[off + 4..off + 8].copy_from_slice(&cnt.to_le_bytes());
            b[off + 8..off + 12].copy_from_slice(&val.to_le_bytes());
        };
        write_ifd(&mut buf, 0, 256, 4, 1, 4);
        write_ifd(&mut buf, 1, 257, 4, 1, 4);
        write_ifd(&mut buf, 2, 273, 4, 1, 64);
        write_ifd(&mut buf, 3, 279, 4, 1, 16);
        buf
    }

    fn minimal_valid_tgz_bytes() -> Vec<u8> {
        use flate2::write::GzEncoder;
        use flate2::Compression;
        let mut tar = vec![0_u8; 2048];
        tar[0..8].copy_from_slice(b"data.txt");
        tar[100..107].copy_from_slice(b"000644 ");
        tar[108..115].copy_from_slice(b"000000 ");
        tar[116..123].copy_from_slice(b"000000 ");
        tar[124..135].copy_from_slice(b"00000000004");
        tar[136..147].copy_from_slice(b"00000000000");
        tar[148..156].fill(b' ');
        tar[156] = b'0';
        tar[257..263].copy_from_slice(b"ustar\0");
        tar[263..265].copy_from_slice(b"00");
        let sum: u32 = tar[0..512].iter().map(|&b| u32::from(b)).sum();
        let chk = format!("{sum:06o}\0 ");
        tar[148..156].copy_from_slice(chk.as_bytes());
        tar[512..516].copy_from_slice(b"ok!\n");
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&tar).unwrap();
        enc.finish().unwrap()
    }

    #[derive(Clone)]
    struct RecordedReq {
        method: String,
        target: String,
        auth: Option<String>,
        body: String,
    }

    struct LoopbackReply {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    fn spawn_loopback_server<F>(handler: F) -> (String, Arc<Mutex<Vec<RecordedReq>>>)
    where
        F: Fn(&RecordedReq, usize) -> LoopbackReply + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let recorded_bg = recorded.clone();
        let handler = Arc::new(handler);
        std::thread::spawn(move || {
            for (idx, stream) in listener.incoming().enumerate() {
                let Ok(mut stream) = stream else { break };
                let mut raw = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            let h_end = pos + 4;
                            header_end = Some(h_end);
                            let hdr_str = String::from_utf8_lossy(&raw[..pos]);
                            for line in hdr_str.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                            if raw.len() >= h_end + content_len {
                                break;
                            }
                        }
                    } else if let Some(h_end) = header_end {
                        if raw.len() >= h_end + content_len {
                            break;
                        }
                    }
                }
                let h_end = header_end.unwrap_or(raw.len());
                let hdr_txt = String::from_utf8_lossy(&raw[..h_end]);
                let mut lines = hdr_txt.lines();
                let req_line = lines.next().unwrap_or("");
                let mut parts = req_line.split_whitespace();
                let method = parts.next().unwrap_or("").to_owned();
                let target = parts.next().unwrap_or("").to_owned();
                let mut auth = None;
                for line in lines {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("authorization") {
                            auth = Some(v.trim().to_owned());
                        }
                    }
                }
                let body_end = (h_end + content_len).min(raw.len());
                let body = String::from_utf8_lossy(&raw[h_end..body_end]).to_string();
                let rec = RecordedReq {
                    method,
                    target,
                    auth,
                    body,
                };
                recorded_bg.lock().unwrap().push(rec.clone());
                let rep = handler(&rec, idx);
                let reason = match rep.status {
                    200 => "OK",
                    401 => "Unauthorized",
                    403 => "Forbidden",
                    404 => "Not Found",
                    412 => "Precondition Failed",
                    429 => "Too Many Requests",
                    _ => "Error",
                };
                let mut resp_bytes = format!(
                    "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    rep.status,
                    reason,
                    rep.body.len()
                );
                for (k, v) in rep.headers {
                    resp_bytes.push_str(&format!("{k}: {v}\r\n"));
                }
                resp_bytes.push_str("\r\n");
                let _ = stream.write_all(resp_bytes.as_bytes());
                let _ = stream.write_all(&rep.body);
                let _ = stream.flush();
            }
        });
        (format!("http://{addr}"), recorded)
    }

    #[test]
    fn outer_entrypoint_rejects_invalid_requests_with_zero_disk_side_effects() {
        let tmp = TempDir::new().unwrap();
        let app_dir = tmp.path().join("app");
        fs::create_dir_all(&app_dir).unwrap();
        let never_created_out = tmp.path().join("must_never_exist");

        let bad_cases = vec![
            OpenGeodataQueryRequest {
                dataset: "bhoonidhi_eos04_mrs_l2b".into(),
                tool_name: Some("crop".into()),
                bbox: Some([76.0, 28.0, 77.5, 29.5]),
                start_date: Some("2024-01-01".into()),
                end_date: Some("2024-03-01".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "bhoonidhi_resourcesat_liss4".into(),
                tool_name: Some("subset".into()),
                bbox: Some([76.0, 28.0, 77.5, 29.5]),
                start_date: Some("2024-01-01".into()),
                end_date: Some("2024-03-01".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "bhoonidhi_eos04_sm".into(),
                bbox: Some([170.0, 10.0, -170.0, 20.0]), // antimeridian invalid
                start_date: Some("2024-01-01".into()),
                end_date: Some("2024-03-01".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "bhoonidhi_eos04_mrs_l2b".into(),
                bbox: Some([76.0, 28.0, 77.5, 29.5]),
                start_date: Some("2024-06-01".into()),
                end_date: Some("2024-01-01".into()), // inverted
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "bhoonidhi_irs1a_liss".into(),
                bbox: Some([76.0, 28.0, 77.5, 29.5]),
                start_date: Some("2024-01-01".into()), // outside 1988-1996
                end_date: Some("2024-06-01".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "bhoonidhi_irs1a_liss".into(),
                bbox: Some([76.0, 28.0, 77.5, 29.5]),
                start_date: Some("1988-01-01".into()), // > 3-year window cap
                end_date: Some("1996-12-31".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "bhoonidhi_resourcesat_liss4".into(),
                bbox: Some([76.0, 28.0, 77.5, 29.5]),
                start_date: Some("2024-01-01".into()),
                end_date: Some("2024-03-01".into()),
                keyword: Some("orbit:ASCENDING|search".into()), // SAR filter on optical dataset
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "bhoonidhi_eos04_mrs_l2b".into(),
                bbox: Some([76.0, 28.0, 77.5, 29.5]),
                start_date: Some("2024-01-01".into()),
                end_date: Some("2024-03-01".into()),
                keyword: Some("unknown_token:123|search".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "bhoonidhi_eos04_sm".into(),
                bbox: Some([76.0, 28.0, 77.5, 29.5]),
                start_date: Some("2024-01-01".into()),
                end_date: Some("2024-03-01".into()),
                code: Some("EOS-04_SAR-MRS_L2B".into()), // wrong collection for SM
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "bhoonidhi_eos04_sm".into(),
                tool_name: Some("download".into()),
                bbox: Some([76.0, 28.0, 77.5, 29.5]),
                output_path: Some("relative/../escape".into()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "bhoonidhi_eos04_mrs_l2b".into(),
                tool_name: Some("download".into()),
                bbox: Some([76.0, 28.0, 77.5, 29.5]),
                code: Some("EOS-04_SAR-MRS_L2B".into()),
                osm_tag: Some("../evil_id".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
        ];

        for req in bad_cases {
            let res = execute_open_geodata_query(&app_dir, &req);
            assert!(
                res.is_err(),
                "outer entrypoint must reject invalid request {:?}: got {:?}",
                req.dataset,
                res
            );
            assert!(
                !never_created_out.exists(),
                "rejected request must create zero directories on disk"
            );
            assert!(
                !app_dir.join("geodata_downloads").exists(),
                "rejected request must not create default geodata_downloads dir"
            );
        }
    }

    #[test]
    fn search_and_frozen_download_verify_single_post_filters_sanitized_thumbs_and_canonical_zip_tiff_tgz(
    ) {
        let tmp = TempDir::new().unwrap();
        let app_dir = tmp.path().join("app");
        let out_dir = tmp.path().join("out");
        fs::create_dir_all(&app_dir).unwrap();

        let state = MockSessionState::new("tok-initial");
        let zip_bytes = minimal_valid_zip_bytes();
        let tif_bytes = minimal_valid_tiff_bytes();
        let tgz_bytes = minimal_valid_tgz_bytes();

        let (base_url, recorded) = spawn_loopback_server({
            let zip_bytes = zip_bytes.clone();
            let tif_bytes = tif_bytes.clone();
            let tgz_bytes = tgz_bytes.clone();
            move |req, _| {
                if req.target == "/data/search" {
                    let body_json: Value = serde_json::from_str(&req.body).unwrap();
                    let cols = body_json["collections"].as_array().unwrap();
                    if cols.iter().any(|c| c == "ResourceSat-2A_LISS4-MX70_L2") {
                        return LoopbackReply {
                            status: 200,
                            headers: vec![("Content-Type".into(), "application/json".into())],
                            body: serde_json::to_vec(&json!({
                                "type": "FeatureCollection",
                                "features": [
                                    {
                                        "id": "SHARED_SCENE_001",
                                        "collection": "ResourceSat-2A_LISS4-MX70_L2",
                                        "geometry": {"type": "Polygon", "coordinates": [[[76.0, 28.0], [76.5, 28.0], [76.5, 28.5], [76.0, 28.5], [76.0, 28.0]]]},
                                        "assets": {
                                            "thumbnail": {"href": "https://bhoonidhi.nrsc.gov.in/stac/LISS4/ok.jpg"}
                                        },
                                        "properties": {
                                            "datetime": "2024-05-01T05:30:00Z",
                                            "Online": "Y",
                                            "CloudCover": 12.5
                                        }
                                    },
                                    {
                                        "id": "SHARED_SCENE_001",
                                        "collection": "ResourceSat-2_LISS4-MX70_L2",
                                        "geometry": {"type": "Polygon", "coordinates": [[[76.0, 28.0], [76.5, 28.0], [76.5, 28.5], [76.0, 28.5], [76.0, 28.0]]]},
                                        "assets": {
                                            "thumbnail": {"href": "https://evil.example.com/leak.jpg?secret=1"}
                                        },
                                        "properties": {
                                            "datetime": "2024-05-02T05:30:00Z",
                                            "Online": "Y"
                                        }
                                    }
                                ]
                            }))
                            .unwrap(),
                        };
                    }
                    return LoopbackReply {
                        status: 200,
                        headers: vec![("Content-Type".into(), "application/json".into())],
                        body: serde_json::to_vec(&json!({
                            "type": "FeatureCollection",
                            "features": [
                                {
                                    "id": "E04_PASS_ITEM",
                                    "collection": "EOS-04_SAR-MRS_L2B",
                                    "properties": {
                                        "datetime": "2024-06-01T01:00:00Z",
                                        "Online": "Y",
                                        "Node": "Descending",
                                        "Polarization": "DH",
                                        "Look_dir": "Right"
                                    }
                                },
                                {
                                    "id": "E04_FILTERED_OUT",
                                    "collection": "EOS-04_SAR-MRS_L2B",
                                    "properties": {
                                        "datetime": "2024-06-02T01:00:00Z",
                                        "Online": "Y",
                                        "Node": "Ascending",
                                        "Polarization": "VV",
                                        "Look_dir": "Left"
                                    }
                                }
                            ]
                        }))
                        .unwrap(),
                    };
                }
                if req
                    .target
                    .contains("collection=ResourceSat-2A_LISS4-MX70_L2")
                {
                    return LoopbackReply {
                        status: 200,
                        headers: vec![("Content-Type".into(), "application/zip".into())],
                        body: zip_bytes.clone(),
                    };
                }
                if req
                    .target
                    .contains("collection=ResourceSat-2_LISS4-MX70_L2")
                {
                    return LoopbackReply {
                        status: 200,
                        headers: vec![("Content-Type".into(), "image/tiff".into())],
                        body: tif_bytes.clone(),
                    };
                }
                LoopbackReply {
                    status: 200,
                    headers: vec![("Content-Type".into(), "application/gzip".into())],
                    body: tgz_bytes.clone(),
                }
            }
        });

        let factory = {
            let st = state.clone();
            move || -> Result<Box<dyn BhoonidhiSessionOps>, String> {
                Ok(Box::new(MockSessionHandle {
                    state: st.clone(),
                    logged_out: false,
                }))
            }
        };
        let search_url = format!("{base_url}/data/search");
        let dl_url = format!("{base_url}/download");
        fs::write(
            app_dir.join("network-settings.json"),
            serde_json::to_vec(&json!({ "mpc_test_base_url": base_url })).unwrap(),
        )
        .unwrap();

        // 1. Multi-collection single POST search for ResourceSat LISS-4
        let search_res = execute_bhoonidhi_catalog_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "bhoonidhi_resourcesat_liss4".into(),
                tool_name: Some("search".into()),
                bbox: Some([76.0, 28.0, 76.5, 28.5]),
                start_date: Some("2024-05-01".into()),
                end_date: Some("2024-05-30".into()),
                keyword: Some("2024-05-01..2024-05-30|ALL|search".into()),
                ..Default::default()
            },
            &factory,
            &search_url,
            &dl_url,
            true,
            Some(Duration::from_millis(1)),
        )
        .unwrap();
        assert_eq!(search_res["count"], 2);
        assert_eq!(
            search_res["items"][0]["dataset_alias"],
            "ResourceSat-2A_LISS4-MX70_L2"
        );
        assert_eq!(
            search_res["items"][0]["thumbnail_url"],
            "https://bhoonidhi.nrsc.gov.in/stac/LISS4/ok.jpg"
        );
        assert!(search_res["items"][1]["thumbnail_url"].is_null());
        assert_eq!(recorded.lock().unwrap().len(), 1);
        assert_eq!(recorded.lock().unwrap()[0].method, "POST");
        assert_eq!(
            recorded.lock().unwrap()[0].auth.as_deref(),
            Some("Bearer tok-initial")
        );
        let search_body: Value = serde_json::from_str(&recorded.lock().unwrap()[0].body).unwrap();
        assert_eq!(search_body["collections"].as_array().unwrap().len(), 2);

        // 2. EOS-04 MRS L2B CQL2 (Online=Y only) + local TitleCase/alias post-filter verification
        recorded.lock().unwrap().clear();
        let eos_res = execute_bhoonidhi_catalog_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "bhoonidhi_eos04_mrs_l2b".into(),
                tool_name: Some("search".into()),
                bbox: Some([76.0, 28.0, 76.5, 28.5]),
                start_date: Some("2024-06-01".into()),
                end_date: Some("2024-06-10".into()),
                keyword: Some(
                    "2024-06-01..2024-06-10|orbit:DESCENDING|pol:DH|look:RIGHT|search".into(),
                ),
                ..Default::default()
            },
            &factory,
            &search_url,
            &dl_url,
            true,
            Some(Duration::from_millis(1)),
        )
        .unwrap();
        assert_eq!(eos_res["count"], 1);
        assert_eq!(eos_res["items"][0]["id"], "E04_PASS_ITEM");
        let eos_body: Value = serde_json::from_str(&recorded.lock().unwrap()[0].body).unwrap();
        assert_eq!(eos_body["filter"]["args"].as_array().unwrap().len(), 1);

        // 2b. IRS-1A 1-year window (1989-01-01..1989-12-31) executes in exactly 1 POST request
        recorded.lock().unwrap().clear();
        let irs_res = execute_bhoonidhi_catalog_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "bhoonidhi_irs1a_liss".into(),
                tool_name: Some("search".into()),
                bbox: Some([76.0, 28.0, 76.5, 28.5]),
                start_date: Some("1989-01-01".into()),
                end_date: Some("1989-12-31".into()),
                keyword: Some("1989-01-01..1989-12-31|ALL|search".into()),
                ..Default::default()
            },
            &factory,
            &search_url,
            &dl_url,
            true,
            Some(Duration::from_millis(1)),
        )
        .unwrap();
        assert_eq!(irs_res["ok"], true);
        assert_eq!(recorded.lock().unwrap().len(), 1);

        // 3. Direct frozen download for same item_id across two collections skips /data/search and writes distinct files
        recorded.lock().unwrap().clear();
        let dl_2a = execute_bhoonidhi_catalog_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "bhoonidhi_resourcesat_liss4".into(),
                tool_name: Some("download".into()),
                bbox: Some([76.0, 28.0, 76.5, 28.5]),
                code: Some("ResourceSat-2A_LISS4-MX70_L2".into()),
                osm_tag: Some("SHARED_SCENE_001".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &factory,
            &search_url,
            &dl_url,
            true,
            Some(Duration::from_millis(1)),
        )
        .unwrap();
        let path_2a = PathBuf::from(dl_2a["downloaded_file"].as_str().unwrap());
        assert!(path_2a.exists());
        assert!(path_2a
            .to_string_lossy()
            .ends_with("resourcesat_2a_liss4_mx70_l2__SHARED_SCENE_001.zip"));
        assert!(recorded
            .lock()
            .unwrap()
            .iter()
            .all(|r| r.target.starts_with("/download")));

        let dl_2 = execute_bhoonidhi_catalog_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "bhoonidhi_resourcesat_liss4".into(),
                tool_name: Some("download".into()),
                bbox: Some([76.0, 28.0, 76.5, 28.5]),
                code: Some("ResourceSat-2_LISS4-MX70_L2".into()),
                osm_tag: Some("SHARED_SCENE_001".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &factory,
            &search_url,
            &dl_url,
            true,
            Some(Duration::from_millis(1)),
        )
        .unwrap();
        let path_2 = PathBuf::from(dl_2["downloaded_file"].as_str().unwrap());
        assert!(path_2.exists());
        assert_ne!(path_2a, path_2);
        assert!(path_2
            .to_string_lossy()
            .ends_with("resourcesat_2_liss4_mx70_l2__SHARED_SCENE_001.tif"));
        assert_eq!(dl_2["already_exists"], false);

        // 4. Repeat download reuses existing valid file without HTTP call
        recorded.lock().unwrap().clear();
        let dl_repeat = execute_bhoonidhi_catalog_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "bhoonidhi_resourcesat_liss4".into(),
                tool_name: Some("download".into()),
                bbox: Some([76.0, 28.0, 76.5, 28.5]),
                code: Some("ResourceSat-2A_LISS4-MX70_L2".into()),
                osm_tag: Some("SHARED_SCENE_001".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &factory,
            &search_url,
            &dl_url,
            true,
            Some(Duration::from_millis(1)),
        )
        .unwrap();
        assert_eq!(dl_repeat["already_exists"], true);
        assert!(recorded.lock().unwrap().is_empty());

        // 5. TGZ download for IRS-1A
        let dl_tgz = execute_bhoonidhi_catalog_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "bhoonidhi_irs1a_liss".into(),
                tool_name: Some("download".into()),
                bbox: Some([76.0, 28.0, 76.5, 28.5]),
                code: Some("IRS-1A_LISS-2_L2".into()),
                osm_tag: Some("IRS_1989_01".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &factory,
            &search_url,
            &dl_url,
            true,
            Some(Duration::from_millis(1)),
        )
        .unwrap();
        assert!(dl_tgz["downloaded_file"]
            .as_str()
            .unwrap()
            .ends_with(".tar.gz"));
        // search_res (1) + eos_res (2) + irs_res (3) + dl_2a (4) + dl_2 (5) + dl_tgz (6) = 6;
        // dl_repeat hit disk cache BEFORE session_factory() so it made 0 login/logout calls!
        assert_eq!(state.logouts.load(Ordering::SeqCst), 6);
    }

    #[test]
    fn rejects_html_json_and_truncated_zip_and_handles_http_status_codes() {
        let tmp = TempDir::new().unwrap();
        let app_dir = tmp.path().join("app");
        let out_dir = tmp.path().join("out");
        fs::create_dir_all(&app_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();

        let state = MockSessionState::new("tok-old");
        let mode = Arc::new(Mutex::new("html"));
        let dl_count = Arc::new(AtomicUsize::new(0));
        let search_count = Arc::new(AtomicUsize::new(0));

        let (base_url, _recorded) = spawn_loopback_server({
            let mode = mode.clone();
            let dl_count = dl_count.clone();
            let search_count = search_count.clone();
            move |req, _| {
                let m = *mode.lock().unwrap();
                if req.target == "/data/search" {
                    let s_idx = search_count.fetch_add(1, Ordering::SeqCst);
                    return match m {
                        "partial_503" => {
                            if s_idx == 0 {
                                LoopbackReply {
                                    status: 200,
                                    headers: vec![(
                                        "Content-Type".into(),
                                        "application/json".into(),
                                    )],
                                    body: serde_json::to_vec(
                                        &json!({"type":"FeatureCollection","features":[]}),
                                    )
                                    .unwrap(),
                                }
                            } else {
                                LoopbackReply {
                                    status: 503,
                                    headers: vec![],
                                    body: b"Upstream overloaded".to_vec(),
                                }
                            }
                        }
                        "404_empty" => LoopbackReply {
                            status: 404,
                            headers: vec![("Content-Type".into(), "application/json".into())],
                            body: br#"{"detail":"No results found"}"#.to_vec(),
                        },
                        "403" => LoopbackReply {
                            status: 403,
                            headers: vec![],
                            body: b"Forbidden".to_vec(),
                        },
                        "412" => LoopbackReply {
                            status: 412,
                            headers: vec![],
                            body: b"Concurrent limit".to_vec(),
                        },
                        "429" => LoopbackReply {
                            status: 429,
                            headers: vec![("Retry-After".into(), "1".into())],
                            body: b"Rate limited".to_vec(),
                        },
                        _ => LoopbackReply {
                            status: 200,
                            headers: vec![("Content-Type".into(), "application/json".into())],
                            body: serde_json::to_vec(
                                &json!({"type":"FeatureCollection","features":[]}),
                            )
                            .unwrap(),
                        },
                    };
                }
                let n = dl_count.fetch_add(1, Ordering::SeqCst);
                match m {
                    "html" => LoopbackReply {
                        status: 200,
                        headers: vec![("Content-Type".into(), "text/html".into())],
                        body: b"<html>login</html>".to_vec(),
                    },
                    "json" => LoopbackReply {
                        status: 200,
                        headers: vec![("Content-Type".into(), "application/json".into())],
                        body: br#"{"error":"denied"}"#.to_vec(),
                    },
                    "truncated_zip" => LoopbackReply {
                        status: 200,
                        headers: vec![("Content-Type".into(), "application/zip".into())],
                        body: b"PK\x03\x04\x14\x00\x00\x00corrupted_payload".to_vec(),
                    },
                    "401_then_ok" => {
                        if n == 0 {
                            LoopbackReply {
                                status: 401,
                                headers: vec![],
                                body: b"expired".to_vec(),
                            }
                        } else {
                            LoopbackReply {
                                status: 200,
                                headers: vec![("Content-Type".into(), "application/zip".into())],
                                body: minimal_valid_zip_bytes(),
                            }
                        }
                    }
                    "404_dl" => LoopbackReply {
                        status: 404,
                        headers: vec![],
                        body: b"Not found".to_vec(),
                    },
                    _ => LoopbackReply {
                        status: 500,
                        headers: vec![],
                        body: b"err".to_vec(),
                    },
                }
            }
        });

        let factory = {
            let st = state.clone();
            move || -> Result<Box<dyn BhoonidhiSessionOps>, String> {
                Ok(Box::new(MockSessionHandle {
                    state: st.clone(),
                    logged_out: false,
                }))
            }
        };
        let search_url = format!("{base_url}/data/search");
        let dl_url = format!("{base_url}/download");
        fs::write(
            app_dir.join("network-settings.json"),
            serde_json::to_vec(&json!({ "mpc_test_base_url": base_url })).unwrap(),
        )
        .unwrap();

        for m in ["html", "json", "truncated_zip"] {
            *mode.lock().unwrap() = m;
            let err = execute_bhoonidhi_catalog_query_with_hooks(
                &app_dir,
                &OpenGeodataQueryRequest {
                    dataset: "bhoonidhi_eos04_sm".into(),
                    tool_name: Some("download".into()),
                    bbox: Some([76.0, 28.0, 76.5, 28.5]),
                    code: Some("EOS-04_SAR-MRS_SM".into()),
                    osm_tag: Some("BAD_ITEM_1".into()),
                    output_path: Some(out_dir.to_string_lossy().into_owned()),
                    ..Default::default()
                },
                &factory,
                &search_url,
                &dl_url,
                true,
                Some(Duration::from_millis(1)),
            )
            .unwrap_err();
            assert!(
                err.contains("UNEXPECTED_CONTENT_TYPE")
                    || err.contains("INVALID_ARCHIVE_STRUCTURE"),
                "unexpected error for {m}: {err}"
            );
            assert_eq!(fs::read_dir(&out_dir).unwrap().count(), 0);
        }

        // Multi-window partial failure (window 1 empty 200 + window 2 503) MUST fail closed
        *mode.lock().unwrap() = "partial_503";
        search_count.store(0, Ordering::SeqCst);
        let partial_err = execute_bhoonidhi_catalog_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "bhoonidhi_eos04_sm".into(),
                tool_name: Some("search".into()),
                bbox: Some([76.0, 28.0, 76.5, 28.5]),
                start_date: Some("2023-01-01".into()),
                end_date: Some("2024-06-01".into()),
                ..Default::default()
            },
            &factory,
            &search_url,
            &dl_url,
            true,
            Some(Duration::from_millis(1)),
        )
        .unwrap_err();
        assert!(
            partial_err.contains("BHOONIDHI_SEARCH_FAILED"),
            "{partial_err}"
        );

        // Search 404 "No results found" -> empty success
        *mode.lock().unwrap() = "404_empty";
        let empty_res = execute_bhoonidhi_catalog_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "bhoonidhi_eos04_sm".into(),
                tool_name: Some("search".into()),
                bbox: Some([76.0, 28.0, 76.5, 28.5]),
                start_date: Some("2024-01-01".into()),
                end_date: Some("2024-02-01".into()),
                ..Default::default()
            },
            &factory,
            &search_url,
            &dl_url,
            true,
            Some(Duration::from_millis(1)),
        )
        .unwrap();
        assert_eq!(empty_res["count"], 0);

        for (m, expected_code) in [
            ("403", "BHOONIDHI_FORBIDDEN"),
            ("412", "BHOONIDHI_CONCURRENT_LIMIT"),
            ("429", "BHOONIDHI_RATE_LIMITED"),
        ] {
            *mode.lock().unwrap() = m;
            let err = execute_bhoonidhi_catalog_query_with_hooks(
                &app_dir,
                &OpenGeodataQueryRequest {
                    dataset: "bhoonidhi_eos04_sm".into(),
                    tool_name: Some("search".into()),
                    bbox: Some([76.0, 28.0, 76.5, 28.5]),
                    start_date: Some("2024-01-01".into()),
                    end_date: Some("2024-02-01".into()),
                    ..Default::default()
                },
                &factory,
                &search_url,
                &dl_url,
                true,
                Some(Duration::from_millis(1)),
            )
            .unwrap_err();
            assert!(err.contains(expected_code), "{m} -> {err}");
        }

        // Download 404 -> BHOONIDHI_PRODUCT_NOT_FOUND
        *mode.lock().unwrap() = "404_dl";
        let dl404 = execute_bhoonidhi_catalog_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "bhoonidhi_eos04_sm".into(),
                tool_name: Some("download".into()),
                bbox: Some([76.0, 28.0, 76.5, 28.5]),
                code: Some("EOS-04_SAR-MRS_SM".into()),
                osm_tag: Some("MISSING_ITEM".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &factory,
            &search_url,
            &dl_url,
            true,
            Some(Duration::from_millis(1)),
        )
        .unwrap_err();
        assert!(dl404.contains("BHOONIDHI_PRODUCT_NOT_FOUND"), "{dl404}");

        // 401 refresh & succeed
        *mode.lock().unwrap() = "401_then_ok";
        dl_count.store(0, Ordering::SeqCst);
        let ok_res = execute_bhoonidhi_catalog_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "bhoonidhi_eos04_sm".into(),
                tool_name: Some("download".into()),
                bbox: Some([76.0, 28.0, 76.5, 28.5]),
                code: Some("EOS-04_SAR-MRS_SM".into()),
                osm_tag: Some("REFRESH_OK".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &factory,
            &search_url,
            &dl_url,
            true,
            Some(Duration::from_millis(1)),
        )
        .unwrap();
        assert_eq!(ok_res["ok"], true);
        assert_eq!(state.refreshes.load(Ordering::SeqCst), 1);
        // Every call (both ok and error) cleanly logged out via explicit_logout or Drop.
        assert_eq!(state.logouts.load(Ordering::SeqCst), 10);
    }

    #[test]
    #[ignore = "requires EOSTAGE_BHOONIDHI_LIVE_VERIFY=1; live ISRO Bhoonidhi search and single download verification"]
    fn live_bhoonidhi_extended_search_and_single_download() {
        if std::env::var("EOSTAGE_BHOONIDHI_LIVE_VERIFY").as_deref() != Ok("1") {
            return;
        }
        let readiness = insar_download::desktop_bhoonidhi_readiness();
        eprintln!("BHOONIDHI_READINESS={readiness:?}");
        if readiness != insar_download::BhoonidhiCredentialReadiness::Ready {
            return;
        }

        let tmp = TempDir::new().unwrap();
        let app_dir = tmp.path().join("app");
        fs::create_dir_all(&app_dir).unwrap();
        let out_dir = std::env::var_os("EOSTAGE_BHOONIDHI_LIVE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| tmp.path().join("out"));
        fs::create_dir_all(&out_dir).unwrap();

        let search_specs = [
            ("bhoonidhi_eos04_sm", "2024-01-01", "2025-12-31"),
            ("bhoonidhi_eos04_mrs_l2b", "2024-01-01", "2025-12-31"),
            ("bhoonidhi_resourcesat_liss4", "2024-01-01", "2025-12-31"),
            ("bhoonidhi_irs1a_liss", "1989-01-01", "1989-12-31"),
        ];

        let mut picked: Option<(String, String, String)> = None;
        for (dataset, start, end) in search_specs {
            let res = execute_bhoonidhi_catalog_query(
                &app_dir,
                &OpenGeodataQueryRequest {
                    dataset: dataset.into(),
                    tool_name: Some("search".into()),
                    bbox: Some([77.5, 17.0, 78.8, 18.0]),
                    start_date: Some(start.into()),
                    end_date: Some(end.into()),
                    output_path: Some(out_dir.to_string_lossy().into_owned()),
                    ..Default::default()
                },
            );
            match res {
                Ok(val) => {
                    let items = val["items"].as_array().cloned().unwrap_or_default();
                    let sample = items.first();
                    let sample_col = sample
                        .and_then(|v| v.get("collection").and_then(|x| x.as_str()))
                        .unwrap_or("-");
                    let sample_id = sample
                        .and_then(|v| v.get("id").and_then(|x| x.as_str()))
                        .unwrap_or("-");
                    let sample_orbit = sample
                        .and_then(|v| v.get("flight_direction").and_then(|x| x.as_str()))
                        .unwrap_or("-");
                    let sample_pol = sample
                        .and_then(|v| v.get("polarization").and_then(|x| x.as_str()))
                        .unwrap_or("-");
                    let sample_look = sample
                        .and_then(|v| v.get("look_direction").and_then(|x| x.as_str()))
                        .unwrap_or("-");
                    let has_dl = sample
                        .and_then(|v| v.get("download_url").and_then(|x| x.as_str()))
                        .is_some_and(|s| !s.is_empty());
                    eprintln!(
                        "LIVE_SEARCH dataset={dataset} count={} sample_col={sample_col} sample_id={sample_id} orbit={sample_orbit} pol={sample_pol} look={sample_look} has_dl={has_dl}",
                        items.len()
                    );
                    if picked.is_none() {
                        if let Some(first_item) = sample {
                            if let (Some(col), Some(id)) = (
                                first_item.get("collection").and_then(|x| x.as_str()),
                                first_item.get("id").and_then(|x| x.as_str()),
                            ) {
                                picked = Some((dataset.to_owned(), col.to_owned(), id.to_owned()));
                            }
                        }
                    }
                }
                Err(err) => {
                    panic!("live search failed for {dataset}: {err}");
                }
            }
        }

        let (dl_dataset, dl_col, dl_id) =
            picked.expect("expected at least one live Bhoonidhi scene across the 4 datasets");
        let first_dl = execute_bhoonidhi_catalog_query(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: dl_dataset.clone(),
                tool_name: Some("download".into()),
                bbox: Some([77.5, 17.0, 78.8, 18.0]),
                code: Some(dl_col.clone()),
                osm_tag: Some(dl_id.clone()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .expect("live frozen download should succeed");
        assert_eq!(first_dl["already_exists"], false);
        let dl_bytes = first_dl["downloaded_bytes"].as_u64().unwrap_or(0);
        assert!(dl_bytes > 0, "downloaded_bytes should be > 0");
        let dl_path_str = first_dl["downloaded_file"]
            .as_str()
            .expect("downloaded_file present");
        let dl_path = PathBuf::from(dl_path_str);
        assert!(dl_path.is_file(), "downloaded file must exist on disk");
        let ext = dl_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("none");
        eprintln!("LIVE_DOWNLOAD_OK dataset={dl_dataset} col={dl_col} ext={ext} bytes={dl_bytes}");

        let second_dl = execute_bhoonidhi_catalog_query(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: dl_dataset,
                tool_name: Some("download".into()),
                bbox: Some([77.5, 17.0, 78.8, 18.0]),
                code: Some(dl_col),
                osm_tag: Some(dl_id),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .expect("second download should hit pre-auth cache");
        assert_eq!(second_dl["already_exists"], true);
        assert_eq!(
            second_dl["downloaded_bytes"].as_u64().unwrap_or(0),
            dl_bytes
        );
        let _ = fs::remove_file(&dl_path);
    }

    #[test]
    fn bhoonidhi_catalog_20000_vertex_concave_polygon_filters_notch_locally() {
        let tmp = TempDir::new().unwrap();
        let app_dir = tmp.path().join("app");
        fs::create_dir_all(&app_dir).unwrap();
        let state = MockSessionState::new("tok-20k");
        let (base_url, recorded) = spawn_loopback_server(|req, _| {
            if req.target == "/data/search" {
                return LoopbackReply {
                    status: 200,
                    headers: vec![("Content-Type".into(), "application/json".into())],
                    body: serde_json::to_vec(&json!({
                        "type": "FeatureCollection",
                        "features": [
                            {
                                "id": "HIT_ARM",
                                "collection": "ResourceSat-2A_LISS4-MX70_L2",
                                "geometry": {"type": "Polygon", "coordinates": [[[76.05, 28.05], [76.25, 28.05], [76.25, 28.25], [76.05, 28.25], [76.05, 28.05]]]},
                                "properties": {"datetime": "2024-05-01T05:30:00Z", "Online": "Y"}
                            },
                            {
                                "id": "CORNER_MISS_IN_NOTCH",
                                "collection": "ResourceSat-2A_LISS4-MX70_L2",
                                "geometry": {"type": "Polygon", "coordinates": [[[76.60, 28.60], [76.95, 28.60], [76.95, 28.95], [76.60, 28.95], [76.60, 28.60]]]},
                                "properties": {"datetime": "2024-05-02T05:30:00Z", "Online": "Y"}
                            }
                        ]
                    }))
                    .unwrap(),
                };
            }
            LoopbackReply {
                status: 404,
                headers: vec![],
                body: vec![],
            }
        });
        let factory = {
            let st = state.clone();
            move || -> Result<Box<dyn BhoonidhiSessionOps>, String> {
                Ok(Box::new(MockSessionHandle {
                    state: st.clone(),
                    logged_out: false,
                }))
            }
        };
        fs::write(
            app_dir.join("network-settings.json"),
            serde_json::to_vec(&json!({ "mpc_test_base_url": base_url })).unwrap(),
        )
        .unwrap();

        // Build a 20,000+ vertex L-shaped polygon over [76, 28]..[77, 29] with NE notch [76.5, 28.5]..[77, 29].
        let mut ring = Vec::with_capacity(20_005);
        for i in 0..4_000 {
            let t = i as f64 / 4_000.0;
            ring.push(json!([76.0 + t, 28.0]));
        }
        for i in 0..4_000 {
            let t = i as f64 / 4_000.0;
            ring.push(json!([77.0, 28.0 + 0.5 * t]));
        }
        for i in 0..4_000 {
            let t = i as f64 / 4_000.0;
            ring.push(json!([77.0 - 0.5 * t, 28.5]));
        }
        for i in 0..4_000 {
            let t = i as f64 / 4_000.0;
            ring.push(json!([76.5, 28.5 + 0.5 * t]));
        }
        for i in 0..4_000 {
            let t = i as f64 / 4_000.0;
            ring.push(json!([76.5 - 0.5 * t, 29.0]));
        }
        ring.push(json!([76.0, 29.0]));
        ring.push(json!([76.0, 28.0]));
        assert!(ring.len() > 20_000);

        let aoi_geojson = json!({ "type": "Polygon", "coordinates": [ring] });
        let normalized_req = crate::geodata_tools::normalize_open_geodata_req_bbox(
            &OpenGeodataQueryRequest {
                dataset: "bhoonidhi_resourcesat_liss4".into(),
                tool_name: Some("search".into()),
                bbox: None,
                aoi_geojson: Some(aoi_geojson),
                start_date: Some("2024-05-01".into()),
                end_date: Some("2024-05-30".into()),
                keyword: Some("2024-05-01..2024-05-30|ALL|search".into()),
                ..Default::default()
            },
            true,
        )
        .expect("20k-vertex polygon should derive conservative bbox without rejecting");
        assert_eq!(normalized_req.bbox, Some([76.0, 28.0, 77.0, 29.0]));

        let search_url = format!("{base_url}/data/search");
        let dl_url = format!("{base_url}/download");
        let res = execute_bhoonidhi_catalog_query_with_hooks(
            &app_dir,
            &normalized_req,
            &factory,
            &search_url,
            &dl_url,
            true,
            Some(Duration::from_millis(1)),
        )
        .expect("search should succeed and filter locally against real AOI");
        assert_eq!(res["count"], 1);
        let items = res["items"].as_array().expect("items array");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], "HIT_ARM");
        assert_eq!(recorded.lock().unwrap().len(), 1);
    }

    #[test]
    fn bhoonidhi_filters_before_50_cap_and_rejects_missing_geometry_under_polygonal_aoi() {
        let tmp = TempDir::new().unwrap();
        let app_dir = tmp.path().join("app");
        fs::create_dir_all(&app_dir).unwrap();
        let state = MockSessionState::new("tok-prefilter");

        // Build >50 bbox-only notch false hits + missing-geometry items BEFORE the genuine hit.
        let mut features = Vec::new();
        for idx in 0..55 {
            features.push(json!({
                "id": format!("NOTCH_FALSE_{idx:03}"),
                "collection": "ResourceSat-2A_LISS4-MX70_L2",
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[76.60, 28.60], [76.95, 28.60], [76.95, 28.95], [76.60, 28.95], [76.60, 28.60]]]
                },
                "properties": {"datetime": "2024-05-01T05:30:00Z", "Online": "Y"}
            }));
        }
        features.push(json!({
            "id": "MISSING_GEOM_NO_BBOX",
            "collection": "ResourceSat-2A_LISS4-MX70_L2",
            "properties": {"datetime": "2024-05-01T05:31:00Z", "Online": "Y"}
        }));
        features.push(json!({
            "id": "MISSING_GEOM_WITH_ARM_BBOX",
            "collection": "ResourceSat-2A_LISS4-MX70_L2",
            "bbox": [76.05, 28.05, 76.25, 28.25],
            "properties": {"datetime": "2024-05-01T05:32:00Z", "Online": "Y"}
        }));
        features.push(json!({
            "id": "GENUINE_ARM_HIT",
            "collection": "ResourceSat-2A_LISS4-MX70_L2",
            "geometry": {
                "type": "Polygon",
                "coordinates": [[[76.05, 28.05], [76.25, 28.05], [76.25, 28.25], [76.05, 28.25], [76.05, 28.05]]]
            },
            "properties": {"datetime": "2024-05-02T05:30:00Z", "Online": "Y"}
        }));

        let (base_url, _recorded) = spawn_loopback_server({
            let body = serde_json::to_vec(&json!({
                "type": "FeatureCollection",
                "features": features
            }))
            .unwrap();
            move |req, _| {
                if req.target == "/data/search" {
                    return LoopbackReply {
                        status: 200,
                        headers: vec![("Content-Type".into(), "application/json".into())],
                        body: body.clone(),
                    };
                }
                LoopbackReply {
                    status: 404,
                    headers: vec![],
                    body: vec![],
                }
            }
        });
        let factory = {
            let st = state.clone();
            move || -> Result<Box<dyn BhoonidhiSessionOps>, String> {
                Ok(Box::new(MockSessionHandle {
                    state: st.clone(),
                    logged_out: false,
                }))
            }
        };
        fs::write(
            app_dir.join("network-settings.json"),
            serde_json::to_vec(&json!({ "mpc_test_base_url": base_url })).unwrap(),
        )
        .unwrap();

        let concave_aoi = json!({
            "type": "Polygon",
            "coordinates": [[
                [76.0, 28.0], [77.0, 28.0], [77.0, 28.5],
                [76.5, 28.5], [76.5, 29.0], [76.0, 29.0], [76.0, 28.0]
            ]]
        });
        let search_url = format!("{base_url}/data/search");
        let dl_url = format!("{base_url}/download");

        // Exact polygonal AOI: must filter BEFORE 50-item cap and reject missing-geometry items.
        let poly_res = execute_bhoonidhi_catalog_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "bhoonidhi_resourcesat_liss4".into(),
                tool_name: Some("search".into()),
                bbox: Some([76.0, 28.0, 77.0, 29.0]),
                aoi_geojson: Some(concave_aoi),
                start_date: Some("2024-05-01".into()),
                end_date: Some("2024-05-30".into()),
                keyword: Some("2024-05-01..2024-05-30|ALL|search".into()),
                ..Default::default()
            },
            &factory,
            &search_url,
            &dl_url,
            true,
            Some(Duration::from_millis(1)),
        )
        .expect("polygonal search should succeed without starvation");
        let poly_items = poly_res["items"].as_array().expect("items array");
        assert_eq!(poly_items.len(), 1);
        assert_eq!(poly_items[0]["id"], "GENUINE_ARM_HIT");

        // Bbox-only mode: missing-geometry records must NOT have fake geometry/bbox synthesized from query bbox.
        let parsed = validate_bhoonidhi_catalog_request_pre_side_effect(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "bhoonidhi_resourcesat_liss4".into(),
                tool_name: Some("search".into()),
                bbox: Some([76.0, 28.0, 77.0, 29.0]),
                start_date: Some("2024-05-01".into()),
                end_date: Some("2024-05-30".into()),
                ..Default::default()
            },
        )
        .expect("valid bbox-only request");
        let mapped = map_bhoonidhi_feature_item(
            &json!({
                "id": "NO_GEOM_FEATURE",
                "_resolved_collection": "ResourceSat-2A_LISS4-MX70_L2",
                "properties": {"datetime": "2024-05-01T05:30:00Z", "Online": "Y"}
            }),
            &parsed,
            None,
        )
        .expect("feature maps without panicking");
        assert!(mapped["geometry"].is_null());
        assert!(mapped["bbox"].is_null());
    }

    #[test]
    fn validate_staged_bhoonidhi_archive_detects_uncompressed_posix_tar_without_cd_hint() {
        let mut tar_buf = vec![0u8; 2048];
        let name = b"sample.txt";
        tar_buf[..name.len()].copy_from_slice(name);
        tar_buf[100..108].copy_from_slice(b"0000644\0");
        tar_buf[108..116].copy_from_slice(b"0000000\0");
        tar_buf[116..124].copy_from_slice(b"0000000\0");
        tar_buf[124..136].copy_from_slice(b"00000000004\0");
        tar_buf[136..148].copy_from_slice(b"14000000000\0");
        tar_buf[148..156].copy_from_slice(b"        ");
        tar_buf[156] = b'0';
        tar_buf[257..263].copy_from_slice(b"ustar\0");
        tar_buf[263..265].copy_from_slice(b"00");
        let chksum: u32 = tar_buf[..512].iter().map(|b| u32::from(*b)).sum();
        let chksum_str = format!("{chksum:06o}\0 ");
        tar_buf[148..156].copy_from_slice(chksum_str.as_bytes());
        tar_buf[512..516].copy_from_slice(b"data");

        let tmp = std::env::temp_dir().join(format!(
            "eostage_bhoonidhi_tar_test_{}.tmp",
            std::process::id()
        ));
        fs::write(&tmp, &tar_buf).unwrap();
        let mut f = fs::OpenOptions::new().read(true).open(&tmp).unwrap();
        let ext = validate_staged_bhoonidhi_archive(&mut f, None, "TAR_ITEM")
            .expect("valid POSIX tar must pass without cd_hint");
        assert_eq!(ext, "tar");
        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn infer_bhoonidhi_cd_hint_supports_pre_posix_v7_tar_and_tgz_disambiguation() {
        assert_eq!(
            infer_bhoonidhi_cd_hint(Some("attachment; filename=\"IRS1A_SCENE.tar\"")),
            Some("tar")
        );
        assert_eq!(
            infer_bhoonidhi_cd_hint(Some("attachment; filename*=UTF-8''IRS1A_SCENE.TGZ")),
            Some("tgz")
        );
        assert_eq!(
            infer_bhoonidhi_cd_hint(Some("attachment; filename=\"IRS1A_SCENE.tar.gz\"")),
            Some("tar.gz")
        );
        assert_eq!(
            infer_bhoonidhi_cd_hint(Some("attachment; filename=\"scene.zip\"")),
            None
        );
        assert_eq!(infer_bhoonidhi_cd_hint(None), None);

        // Pre-POSIX V7 tar has NO "ustar" magic at offset 257..262; with cd_hint = Some("tar")
        // from Content-Disposition it must still validate and land as ".tar".
        let mut tar_buf = vec![0u8; 2048];
        let name = b"v7_sample.txt";
        tar_buf[..name.len()].copy_from_slice(name);
        tar_buf[100..108].copy_from_slice(b"0000644\0");
        tar_buf[108..116].copy_from_slice(b"0000000\0");
        tar_buf[116..124].copy_from_slice(b"0000000\0");
        tar_buf[124..136].copy_from_slice(b"00000000004\0");
        tar_buf[136..148].copy_from_slice(b"14000000000\0");
        tar_buf[148..156].copy_from_slice(b"        ");
        tar_buf[156] = b'0';
        let chksum: u32 = tar_buf[..512].iter().map(|b| u32::from(*b)).sum();
        let chksum_str = format!("{chksum:06o}\0 ");
        tar_buf[148..156].copy_from_slice(chksum_str.as_bytes());
        tar_buf[512..516].copy_from_slice(b"data");

        let tmp = std::env::temp_dir().join(format!(
            "eostage_bhoonidhi_v7_tar_test_{}.tmp",
            std::process::id()
        ));
        fs::write(&tmp, &tar_buf).unwrap();
        let mut f = fs::OpenOptions::new().read(true).open(&tmp).unwrap();
        assert!(validate_staged_bhoonidhi_archive(&mut f, None, "V7_TAR").is_err());
        let ext = validate_staged_bhoonidhi_archive(
            &mut f,
            infer_bhoonidhi_cd_hint(Some("attachment; filename=\"scene.tar\"")),
            "V7_TAR",
        )
        .expect("pre-POSIX V7 tar must pass with Content-Disposition cd_hint");
        assert_eq!(ext, "tar");
        let _ = fs::remove_file(&tmp);
    }
}
