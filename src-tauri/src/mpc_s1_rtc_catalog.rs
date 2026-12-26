//! Microsoft Planetary Computer (MPC) Sentinel-1 RTC (`sentinel-1-rtc`)
//! STAC search, SAS signing, native GDAL `/vsicurl/` AOI cropping & full COG delivery.
//!
//! Scientific boundary: MPC Sentinel-1 RTC delivers geocoded 10 m radiometrically
//! terrain-corrected Gamma0 backscatter Cloud-Optimized GeoTIFFs (COGs) without
//! complex InSAR phase. Use Sentinel-1 SLC / OPERA CSLC-S1 / DISP-S1 for InSAR phase.

use super::*;
use serde_json::{json, Value};

pub(crate) const MPC_S1_RTC_COLLECTION: &str = "sentinel-1-rtc";
pub(crate) const MPC_DEFAULT_BASE_URL: &str = "https://planetarycomputer.microsoft.com";
const MPC_S1_RTC_SEARCH_TIMEOUT_SECS: u64 = 45;
const MPC_S1_RTC_MAX_SEARCH_LIMIT: u64 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MpcS1RtcPolarization {
    Vv,
    Vh,
    Hh,
    Hv,
}

impl MpcS1RtcPolarization {
    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        let normalized = raw.trim().to_ascii_uppercase();
        match normalized.as_str() {
            "" | "VV" => Ok(Self::Vv),
            "VH" => Ok(Self::Vh),
            "HH" => Ok(Self::Hh),
            "HV" => Ok(Self::Hv),
            other => Err(format!(
                "MPC_S1_RTC_INVALID_POLARIZATION: 不支持的 Sentinel-1 RTC 极化图层 '{other}'（支持 VV / VH / HH / HV）"
            )),
        }
    }

    pub(crate) fn upper(self) -> &'static str {
        match self {
            Self::Vv => "VV",
            Self::Vh => "VH",
            Self::Hh => "HH",
            Self::Hv => "HV",
        }
    }

    pub(crate) fn asset_key(self) -> &'static str {
        match self {
            Self::Vv => "vv",
            Self::Vh => "vh",
            Self::Hh => "hh",
            Self::Hv => "hv",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MpcS1RtcPlatform {
    S1A,
    S1B,
    S1C,
    S1D,
}

impl MpcS1RtcPlatform {
    pub(crate) fn parse(raw: &str) -> Result<Option<Self>, String> {
        let norm = raw.trim().to_ascii_uppercase().replace(['_', ' '], "-");
        match norm.as_str() {
            "" | "ALL" => Ok(None),
            "S1A" | "SENTINEL-1A" | "SENTINEL1A" => Ok(Some(Self::S1A)),
            "S1B" | "SENTINEL-1B" | "SENTINEL1B" => Ok(Some(Self::S1B)),
            "S1C" | "SENTINEL-1C" | "SENTINEL1C" => Ok(Some(Self::S1C)),
            "S1D" | "SENTINEL-1D" | "SENTINEL1D" => Ok(Some(Self::S1D)),
            other => Err(format!(
                "MPC_S1_RTC_INVALID_PLATFORM: 不支持的卫星平台 '{other}'（支持 S1A / S1B / S1C / S1D）"
            )),
        }
    }

    pub(crate) fn stac_candidates(self) -> [&'static str; 2] {
        match self {
            Self::S1A => ["SENTINEL-1A", "sentinel-1a"],
            Self::S1B => ["SENTINEL-1B", "sentinel-1b"],
            Self::S1C => ["SENTINEL-1C", "sentinel-1c"],
            Self::S1D => ["SENTINEL-1D", "sentinel-1d"],
        }
    }

    pub(crate) fn display_name(self) -> &'static str {
        match self {
            Self::S1A => "Sentinel-1A",
            Self::S1B => "Sentinel-1B",
            Self::S1C => "Sentinel-1C",
            Self::S1D => "Sentinel-1D",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MpcS1RtcDeliveryMode {
    SearchOnly,
    Crop,
    Full,
    Auto,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ParsedMpcS1RtcRequest {
    pub is_download: bool,
    pub requested_delivery: MpcS1RtcDeliveryMode,
    pub bbox: Option<[f64; 4]>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub polarization: MpcS1RtcPolarization,
    pub orbit_direction: Option<String>,
    pub track: Option<u32>,
    pub platform: Option<MpcS1RtcPlatform>,
    pub target_item_id: Option<String>,
    pub resolved_out_dir: Option<PathBuf>,
}

fn validate_ymd_date(raw: &str, field: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.len() != 10 {
        return Err(format!(
            "INVALID_DATE_RANGE: {field} 日期格式无效 '{trimmed}'（需为 YYYY-MM-DD）"
        ));
    }
    chrono::NaiveDate::parse_from_str(trimmed, "%Y-%m-%d").map_err(|_| {
        format!("INVALID_DATE_RANGE: {field} 日期格式无效 '{trimmed}'（需为 YYYY-MM-DD）")
    })?;
    Ok(trimmed.to_owned())
}

fn normalize_orbit_token(raw: &str) -> Result<Option<String>, String> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "" | "ALL" => Ok(None),
        "ASC" | "ASCENDING" => Ok(Some("ascending".to_owned())),
        "DESC" | "DESCENDING" => Ok(Some("descending".to_owned())),
        other => Err(format!(
            "MPC_S1_RTC_INVALID_ORBIT: 不支持的轨道方向 '{other}'（支持 ascending / descending）"
        )),
    }
}

fn validate_safe_stac_item_id(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 256
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
        || trimmed.contains("..")
        || trimmed.contains(['/', '\\', '\0', '?', '&', '#'])
    {
        return Err(format!(
            "MPC_S1_RTC_INVALID_ITEM_ID: 非法的 STAC 景编号 '{trimmed}'"
        ));
    }
    Ok(trimmed.to_owned())
}

fn is_trusted_mpc_api_host(host: &str) -> bool {
    host.trim()
        .eq_ignore_ascii_case("planetarycomputer.microsoft.com")
}

pub(crate) fn is_trusted_mpc_blob_host(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    h.ends_with(".blob.core.windows.net")
        && h.len() > ".blob.core.windows.net".len()
        && !h.starts_with('.')
}

fn is_trusted_mpc_asset_url(raw_url: &str, allow_debug_loopback: bool) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw_url.trim()) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    if allow_debug_loopback
        && parsed.scheme() == "http"
        && matches!(host, "127.0.0.1" | "localhost")
    {
        return true;
    }
    parsed.scheme() == "https"
        && parsed.port().is_none_or(|p| p == 443)
        && is_trusted_mpc_blob_host(host)
}

fn sanitize_mpc_error_text(raw: &str) -> String {
    let mut out = redact_tile_url_secrets(raw);
    for marker in ["sig=", "sv=", "se=", "st=", "skoid=", "sktid="] {
        if out.contains(marker) && out.contains("http") {
            let mut stripped = String::with_capacity(out.len());
            for tok in out.split_whitespace() {
                if !stripped.is_empty() {
                    stripped.push(' ');
                }
                if tok.starts_with("http://") || tok.starts_with("https://") {
                    stripped.push_str(&sanitize_url_without_query(tok));
                } else {
                    stripped.push_str(&redact_tile_url_secrets(tok));
                }
            }
            out = stripped;
            break;
        }
    }
    out
}

fn parse_mpc_s1_rtc_request_inner(
    req: &OpenGeodataQueryRequest,
) -> Result<ParsedMpcS1RtcRequest, String> {
    validate_supported_tool_name(
        req,
        &["search", "preview", "download", "crop", "full"],
        "mpc_s1_rtc",
    )?;
    validate_optional_absolute_output_path(req.output_path.as_deref(), "MPC_S1_RTC")?;

    let mut kw_start: Option<String> = None;
    let mut kw_end: Option<String> = None;
    let mut kw_pol: Option<MpcS1RtcPolarization> = None;
    let mut kw_orbit: Option<String> = None;
    let mut kw_track: Option<u32> = None;
    let mut kw_platform: Option<MpcS1RtcPlatform> = None;
    let mut kw_download = false;
    let mut kw_search_only = false;

    if let Some(raw_kw) = req
        .keyword
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        for token in raw_kw.split('|').map(str::trim).filter(|s| !s.is_empty()) {
            if let Some((s, e)) = token.split_once("..") {
                let s_t = s.trim();
                let e_t = e.trim();
                if !s_t.is_empty() {
                    kw_start = Some(validate_ymd_date(s_t, "start_date")?);
                }
                if !e_t.is_empty() {
                    kw_end = Some(validate_ymd_date(e_t, "end_date")?);
                }
            } else if token.eq_ignore_ascii_case("crop") || token.eq_ignore_ascii_case("full") {
                // Security invariant (agent write-approval gate): crop/full delivery MUST be
                // requested via `tool_name`, never smuggled inside `keyword`.
                return Err(format!(
                    "MPC_S1_RTC_INVALID_FILTER_TOKEN: 不允许在 keyword 中传递投递模式 '{token}'，请通过 tool_name 指定"
                ));
            } else if token.eq_ignore_ascii_case("download") {
                if is_search_or_preview_tool(req) {
                    return Err(
                        "UNSUPPORTED_TOOL_OPERATION: tool_name=search/preview 与 keyword=download 冲突"
                            .to_owned(),
                    );
                }
                kw_download = true;
            } else if token.eq_ignore_ascii_case("search") || token.eq_ignore_ascii_case("preview")
            {
                if tool_name_eq(req, "download")
                    || tool_name_eq(req, "crop")
                    || tool_name_eq(req, "full")
                {
                    return Err(
                        "UNSUPPORTED_TOOL_OPERATION: tool_name 下载操作与 keyword=search/preview 冲突"
                            .to_owned(),
                    );
                }
                kw_search_only = true;
            } else if let Some(val) = token
                .strip_prefix("pol:")
                .or_else(|| token.strip_prefix("layer:"))
            {
                kw_pol = Some(MpcS1RtcPolarization::parse(val)?);
            } else if let Some(val) = token.strip_prefix("orbit:") {
                kw_orbit = normalize_orbit_token(val)?;
            } else if token.eq_ignore_ascii_case("ascending")
                || token.eq_ignore_ascii_case("descending")
                || token.eq_ignore_ascii_case("asc")
                || token.eq_ignore_ascii_case("desc")
            {
                kw_orbit = normalize_orbit_token(token)?;
            } else if let Some(val) = token.strip_prefix("track:") {
                let t = val.trim();
                if !t.is_empty() {
                    let parsed = t
                        .parse::<u32>()
                        .ok()
                        .filter(|&v| (1..=175).contains(&v))
                        .ok_or_else(|| {
                            format!("MPC_S1_RTC_INVALID_TRACK: 无效的 Track 编号 '{t}'（有效范围 1–175）")
                        })?;
                    kw_track = Some(parsed);
                }
            } else if let Some(val) = token.strip_prefix("platform:") {
                kw_platform = MpcS1RtcPlatform::parse(val)?;
            } else if matches!(
                token.to_ascii_uppercase().as_str(),
                "VV" | "VH" | "HH" | "HV"
            ) {
                kw_pol = Some(MpcS1RtcPolarization::parse(token)?);
            } else {
                return Err(format!(
                    "MPC_S1_RTC_INVALID_FILTER_TOKEN: 不支持的检索参数 '{token}'"
                ));
            }
        }
    }

    let is_search_or_preview = is_search_or_preview_tool(req) || kw_search_only;
    let is_download = !is_search_or_preview
        && (tool_name_eq(req, "download")
            || tool_name_eq(req, "crop")
            || tool_name_eq(req, "full")
            || kw_download);

    let requested_delivery = if !is_download {
        MpcS1RtcDeliveryMode::SearchOnly
    } else if tool_name_eq(req, "crop") {
        MpcS1RtcDeliveryMode::Crop
    } else if tool_name_eq(req, "full") {
        MpcS1RtcDeliveryMode::Full
    } else {
        MpcS1RtcDeliveryMode::Auto
    };

    let polarization =
        if let Some(code_raw) = req.code.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            MpcS1RtcPolarization::parse(code_raw)?
        } else if let Some(pol) = kw_pol {
            pol
        } else if let Some(dp_raw) = req
            .dem_product
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            MpcS1RtcPolarization::parse(dp_raw)?
        } else {
            MpcS1RtcPolarization::Vv
        };

    let target_item_id = req
        .osm_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(validate_safe_stac_item_id)
        .transpose()?;

    let bbox = if let Some(bb) = req.bbox {
        let valid = validate_wgs84_bbox(bb)?;
        if valid[0] >= valid[2] || valid[1] >= valid[3] {
            return Err(
                "INVALID_BBOX: MPC Sentinel-1 RTC 检索范围不支持跨日界线或零面积矩形".to_owned(),
            );
        }
        Some(valid)
    } else if requested_delivery == MpcS1RtcDeliveryMode::Crop {
        return Err(
            "MISSING_BBOX: Sentinel-1 RTC 在线按 AOI 裁剪 (crop) 必须提供 bbox=[west, south, east, north]"
                .to_owned(),
        );
    } else if is_download && target_item_id.is_some() {
        None
    } else {
        return Err(
            "MISSING_BBOX: MPC Sentinel-1 RTC 检索需要提供研究区范围 bbox=[west, south, east, north]"
                .to_owned(),
        );
    };

    let start_date = req
        .start_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| validate_ymd_date(s, "start_date"))
        .transpose()?
        .or(kw_start);
    let end_date = req
        .end_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| validate_ymd_date(s, "end_date"))
        .transpose()?
        .or(kw_end);

    if let (Some(s), Some(e)) = (start_date.as_deref(), end_date.as_deref()) {
        if s > e {
            return Err(format!(
                "INVALID_DATE_RANGE: 开始日期 {s} 不能晚于结束日期 {e}"
            ));
        }
    }

    Ok(ParsedMpcS1RtcRequest {
        is_download,
        requested_delivery,
        bbox,
        start_date,
        end_date,
        polarization,
        orbit_direction: kw_orbit,
        track: kw_track,
        platform: kw_platform,
        target_item_id,
        resolved_out_dir: None,
    })
}

pub(crate) fn validate_mpc_s1_rtc_request_stateless(
    req: &OpenGeodataQueryRequest,
) -> Result<ParsedMpcS1RtcRequest, String> {
    validate_mpc_s1_rtc_request_stateless_with(req, &insar_gis::RuntimeRootInputs::from_process())
}

pub(crate) fn validate_mpc_s1_rtc_request_stateless_with(
    req: &OpenGeodataQueryRequest,
    inputs: &insar_gis::RuntimeRootInputs,
) -> Result<ParsedMpcS1RtcRequest, String> {
    let parsed = parse_mpc_s1_rtc_request_inner(req)?;
    if parsed.requested_delivery == MpcS1RtcDeliveryMode::Crop
        && !crate::geodata_tools::discover_native_gis_engine_with(inputs).is_discovered()
    {
        return Err(
            "GIS_ENGINE_UNAVAILABLE: 未检测到内置 GDAL 引擎，无法执行 Sentinel-1 RTC /vsicurl/ 按 AOI 裁剪"
                .to_owned(),
        );
    }
    Ok(parsed)
}

pub(crate) fn validate_mpc_s1_rtc_request_pre_side_effect(
    app_data_dir: &Path,
    req: &OpenGeodataQueryRequest,
) -> Result<ParsedMpcS1RtcRequest, String> {
    let mut parsed = validate_mpc_s1_rtc_request_stateless(req)?;
    let check_dir = req
        .output_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if parsed.is_download || check_dir.is_some() {
        let dir = resolve_geodata_output_dir_checked(
            check_dir,
            app_data_dir.join("geodata_downloads").join("mpc_s1_rtc"),
            "UNSAFE_OUTPUT_DIR",
        )?;
        parsed.resolved_out_dir = Some(dir);
    }
    Ok(parsed)
}

fn canonical_mpc_s1_rtc_file_path(
    out_dir: &Path,
    item_id: &str,
    pol: MpcS1RtcPolarization,
    crop_bbox: Option<[f64; 4]>,
) -> PathBuf {
    let stem = safe_canonical_asset_stem(item_id, "mpc_s1_rtc");
    match crop_bbox {
        Some(bb) => out_dir.join(format!(
            "{stem}__{}_crop_{}.tif",
            pol.upper(),
            bbox_cache_tag(bb)
        )),
        None => out_dir.join(format!("{stem}__{}.tif", pol.upper())),
    }
}

fn canonical_mpc_s1_rtc_task_target_id(
    item_id: &str,
    pol: MpcS1RtcPolarization,
    crop_bbox: Option<[f64; 4]>,
) -> String {
    match crop_bbox {
        Some(bb) => format!("{item_id}__{}_crop_{}", pol.upper(), bbox_cache_tag(bb)),
        None => format!("{item_id}__{}", pol.upper()),
    }
}

fn normalize_mpc_platform_label(raw: &str) -> String {
    match raw.trim().to_ascii_uppercase().as_str() {
        "SENTINEL-1A" | "S1A" => "Sentinel-1A".to_owned(),
        "SENTINEL-1B" | "S1B" => "Sentinel-1B".to_owned(),
        "SENTINEL-1C" | "S1C" => "Sentinel-1C".to_owned(),
        "SENTINEL-1D" | "S1D" => "Sentinel-1D".to_owned(),
        "" => "Sentinel-1".to_owned(),
        _ => raw.trim().to_owned(),
    }
}

fn build_mpc_preview_url(api_base: &str, item_id: &str, pol: MpcS1RtcPolarization) -> String {
    let preview_endpoint = format!(
        "{}/api/data/v1/item/preview.png",
        api_base.trim_end_matches('/')
    );
    reqwest::Url::parse_with_params(
        &preview_endpoint,
        &[
            ("collection", MPC_S1_RTC_COLLECTION),
            ("item", item_id),
            ("assets", pol.asset_key()),
            ("rescale", "0,0.3"),
        ],
    )
    .map(|u| u.to_string())
    .unwrap_or_default()
}

fn build_stac_search_body(parsed: &ParsedMpcS1RtcRequest, limit: u64) -> Value {
    let mut body = json!({
        "collections": [MPC_S1_RTC_COLLECTION],
        "limit": limit,
    });
    if let Some(bb) = parsed.bbox {
        body["bbox"] = json!(bb);
    }
    match (parsed.start_date.as_deref(), parsed.end_date.as_deref()) {
        (Some(s), Some(e)) => {
            body["datetime"] = json!(format!("{s}T00:00:00Z/{e}T23:59:59Z"));
        }
        (Some(s), None) => {
            body["datetime"] = json!(format!("{s}T00:00:00Z/.."));
        }
        (None, Some(e)) => {
            body["datetime"] = json!(format!("../{e}T23:59:59Z"));
        }
        (None, None) => {}
    }

    let mut preds: Vec<Value> = vec![json!({
        "op": "a_contains",
        "args": [
            { "property": "sar:polarizations" },
            [parsed.polarization.upper()]
        ]
    })];
    if let Some(ref orbit) = parsed.orbit_direction {
        preds.push(json!({
            "op": "=",
            "args": [
                { "property": "sat:orbit_state" },
                orbit
            ]
        }));
    }
    if let Some(track) = parsed.track {
        preds.push(json!({
            "op": "=",
            "args": [
                { "property": "sat:relative_orbit" },
                track
            ]
        }));
    }
    if let Some(platform) = parsed.platform {
        let candidates = platform.stac_candidates();
        preds.push(json!({
            "op": "in",
            "args": [
                { "property": "platform" },
                [candidates[0], candidates[1]]
            ]
        }));
    }

    body["filter-lang"] = json!("cql2-json");
    body["filter"] = if preds.len() == 1 {
        preds.remove(0)
    } else {
        json!({
            "op": "and",
            "args": preds,
        })
    };
    body
}

fn post_mpc_stac_search(
    app_data_dir: &Path,
    api_base: &str,
    body: &Value,
    allow_debug_loopback: bool,
    context_tag: &str,
) -> Result<Value, String> {
    let search_url = format!("{}/api/stac/v1/search", api_base.trim_end_matches('/'));
    let mut last_err = String::new();
    for attempt in 0..3 {
        match execute_ssrf_guarded_post_json(
            app_data_dir,
            &search_url,
            body,
            None,
            Some(is_trusted_mpc_api_host),
            allow_debug_loopback,
            MPC_S1_RTC_SEARCH_TIMEOUT_SECS,
            context_tag,
        ) {
            Ok(resp) if resp.status().is_success() => {
                match read_json_response_bounded(resp, MAX_JSON_METADATA_BYTES, context_tag) {
                    Ok(v) => return Ok(v),
                    Err(e) => {
                        last_err = format!("MPC_S1_RTC_STAC_JSON_FAILED: {e}");
                        break;
                    }
                }
            }
            Ok(resp) => {
                let st = resp.status();
                last_err = format!(
                    "MPC_S1_RTC_STAC_HTTP_{}: MPC STAC 检索失败 (HTTP {})",
                    st.as_u16(),
                    st.as_u16()
                );
                if !st.is_server_error() && st.as_u16() != 429 {
                    break;
                }
            }
            Err(e) => {
                last_err = format!(
                    "MPC_S1_RTC_STAC_REQUEST_FAILED: {}",
                    sanitize_mpc_error_text(&e)
                );
            }
        }
        if attempt < 2 {
            std::thread::sleep(Duration::from_millis(600 * (attempt as u64 + 1)));
        }
    }
    Err(last_err)
}

fn sign_mpc_blob_href(
    app_data_dir: &Path,
    api_base: &str,
    raw_href: &str,
    allow_debug_loopback: bool,
) -> Result<String, String> {
    if !is_trusted_mpc_asset_url(raw_href, allow_debug_loopback) {
        return Err("SSRF_REJECTED_ASSET_HOST: Sentinel-1 RTC 资产链接域名不受信任".to_owned());
    }
    let clean_base = api_base.trim_end_matches('/');
    let sign_endpoint = format!("{clean_base}/api/sas/v1/sign");
    let mut sign_url = reqwest::Url::parse(&sign_endpoint)
        .map_err(|e| format!("MPC_S1_RTC_SAS_SIGN_URL_INVALID: {e}"))?;
    sign_url.query_pairs_mut().append_pair("href", raw_href);

    let mut signed_opt: Option<String> = None;
    let mut last_err = String::new();
    for attempt in 0..3 {
        match execute_ssrf_guarded_get(
            app_data_dir,
            sign_url.as_str(),
            None,
            None,
            Some(is_trusted_mpc_api_host),
            allow_debug_loopback,
            25,
            "MPC_S1_RTC_SAS_SIGN",
        ) {
            Ok(resp) if resp.status().is_success() => {
                if let Ok(json_body) =
                    read_json_response_bounded(resp, 2 * 1024 * 1024, "MPC_S1_RTC_SAS_SIGN")
                {
                    if let Some(s_href) = json_body["href"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        if !is_trusted_mpc_asset_url(s_href, allow_debug_loopback) {
                            return Err(
                                "SSRF_REJECTED_ASSET_HOST: MPC SAS 签名返回的资产域名不受信任"
                                    .to_owned(),
                            );
                        }
                        if sanitize_url_without_query(s_href)
                            != sanitize_url_without_query(raw_href)
                        {
                            return Err(
                                "MPC_S1_RTC_SAS_SIGN_MISMATCH: SAS 签名响应改变了目标资产路径"
                                    .to_owned(),
                            );
                        }
                        signed_opt = Some(s_href.to_owned());
                        break;
                    }
                }
                last_err =
                    "MPC_S1_RTC_SAS_SIGN_FAILED: /api/sas/v1/sign 未返回有效签名链接".to_owned();
            }
            Ok(resp) => {
                let st = resp.status();
                last_err = format!(
                    "MPC_S1_RTC_SAS_SIGN_FAILED: /api/sas/v1/sign 返回 HTTP {}",
                    st.as_u16()
                );
                if !st.is_server_error() && st.as_u16() != 429 {
                    break;
                }
            }
            Err(e) => {
                last_err = format!(
                    "MPC_S1_RTC_SAS_SIGN_FAILED: {}",
                    sanitize_mpc_error_text(&e)
                );
            }
        }
        if attempt < 2 {
            std::thread::sleep(Duration::from_millis(400 * (attempt as u64 + 1)));
        }
    }

    if signed_opt.is_none() {
        let token_endpoint = format!("{clean_base}/api/sas/v1/token/{MPC_S1_RTC_COLLECTION}");
        if let Ok(tok_resp) = execute_ssrf_guarded_get(
            app_data_dir,
            &token_endpoint,
            None,
            None,
            Some(is_trusted_mpc_api_host),
            allow_debug_loopback,
            25,
            "MPC_S1_RTC_SAS_TOKEN",
        ) {
            if tok_resp.status().is_success() {
                if let Ok(tok_json) =
                    read_json_response_bounded(tok_resp, 2 * 1024 * 1024, "MPC_S1_RTC_SAS_TOKEN")
                {
                    if let Some(tok) = tok_json["token"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let rebuilt = if raw_href.contains('?') {
                            format!("{raw_href}&{tok}")
                        } else {
                            format!("{raw_href}?{tok}")
                        };
                        if is_trusted_mpc_asset_url(&rebuilt, allow_debug_loopback) {
                            signed_opt = Some(rebuilt);
                        }
                    }
                }
            }
        }
    }

    let signed_url = signed_opt.ok_or_else(|| {
        if last_err.is_empty() {
            "MPC_S1_RTC_SAS_SIGN_FAILED: 无法为 Planetary Computer Sentinel-1 RTC 资产获取 SAS 签名"
                .to_owned()
        } else {
            last_err
        }
    })?;

    if signed_url.contains("blob.core.windows.net")
        && !signed_url.contains("sv=")
        && !signed_url.contains("sig=")
    {
        return Err("MPC_S1_RTC_SAS_SIGN_FAILED: SAS 签名响应缺少 sv/sig 签名参数".to_owned());
    }

    Ok(signed_url)
}

fn map_stac_feature_to_item(
    feat: &Value,
    api_base: &str,
    pol: MpcS1RtcPolarization,
    fallback_bbox: [f64; 4],
    check_out_dir: Option<&Path>,
    crop_bbox: Option<[f64; 4]>,
    allow_debug_loopback: bool,
) -> Option<Value> {
    let item_id = feat.get("id").and_then(Value::as_str)?.trim();
    if validate_safe_stac_item_id(item_id).is_err() {
        return None;
    }
    let assets = feat.get("assets").and_then(Value::as_object)?;
    let pol_asset = assets.get(pol.asset_key())?;
    let raw_href = pol_asset.get("href").and_then(Value::as_str)?.trim();
    if !is_trusted_mpc_asset_url(raw_href, allow_debug_loopback) {
        return None;
    }
    // Defense-in-depth: search item links must never embed SAS credentials.
    let clean_raw_href = sanitize_url_without_query(raw_href);

    let props = feat.get("properties").and_then(Value::as_object)?;
    let datetime = props
        .get("datetime")
        .and_then(Value::as_str)
        .or_else(|| props.get("start_datetime").and_then(Value::as_str))
        .unwrap_or("")
        .to_owned();
    let orbit_raw = props
        .get("sat:orbit_state")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let flight_direction = match orbit_raw.to_ascii_lowercase().as_str() {
        "ascending" | "asc" => "ASCENDING",
        "descending" | "desc" => "DESCENDING",
        _ => "",
    };
    let orbit_state = orbit_raw.to_ascii_lowercase();
    let track = props.get("sat:relative_orbit").and_then(Value::as_u64);
    let abs_orbit = props.get("sat:absolute_orbit").and_then(Value::as_u64);
    let platform = normalize_mpc_platform_label(
        props
            .get("platform")
            .and_then(Value::as_str)
            .unwrap_or("Sentinel-1"),
    );
    let polarizations: Vec<String> = props
        .get("sar:polarizations")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_uppercase())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_else(|| vec![pol.upper().to_owned()]);
    let crs = props
        .get("proj:code")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let remote_size = pol_asset.get("file:size").and_then(Value::as_u64);

    let item_bbox = feat
        .get("bbox")
        .and_then(Value::as_array)
        .filter(|a| a.len() >= 4)
        .and_then(|a| {
            Some([
                a[0].as_f64()?,
                a[1].as_f64()?,
                a[2].as_f64()?,
                a[3].as_f64()?,
            ])
        })
        .unwrap_or(fallback_bbox);
    let geometry = feat
        .get("geometry")
        .cloned()
        .filter(Value::is_object)
        .unwrap_or_else(|| aws_rect_geom(item_bbox));

    let safe_stem = safe_canonical_asset_stem(item_id, "mpc_s1_rtc");
    let fname = format!("{safe_stem}__{}.tif", pol.upper());
    let existing_local = check_out_dir
        .map(|dir| canonical_mpc_s1_rtc_file_path(dir, item_id, pol, crop_bbox))
        .and_then(|p| existing_valid_science_file_bytes(&p).map(|sz| (p, sz)));

    let preview_url = build_mpc_preview_url(api_base, item_id, pol);
    let size_bytes = existing_local.as_ref().map(|(_, sz)| *sz).or(remote_size);

    Some(json!({
        "id": item_id,
        "title": format!("{item_id} ({} 10m RTC COG)", pol.upper()),
        "filename": fname,
        "collection": MPC_S1_RTC_COLLECTION,
        "layer": pol.upper(),
        "dataset_alias": pol.upper(),
        "polarization": pol.upper(),
        "polarizations": polarizations,
        "product_type": format!("RTC-S1 {}", pol.upper()),
        "platform": platform,
        "flight_direction": if flight_direction.is_empty() { Value::Null } else { json!(flight_direction) },
        "orbit_direction": if flight_direction.is_empty() { Value::Null } else { json!(flight_direction) },
        "orbit_state": if orbit_state.is_empty() { Value::Null } else { json!(orbit_state) },
        "relative_orbit": track.map(Value::from).unwrap_or(Value::Null),
        "track": track.map(Value::from).unwrap_or(Value::Null),
        "absolute_orbit": abs_orbit.map(Value::from).unwrap_or(Value::Null),
        "datetime": datetime,
        "crs": if crs.is_empty() { Value::Null } else { json!(crs) },
        "pixel_spacing_m": 10,
        "provider": "Microsoft Planetary Computer (Sentinel-1 RTC)",
        "href": clean_raw_href,
        "download_url": clean_raw_href,
        "preview_url": if preview_url.is_empty() { Value::Null } else { json!(preview_url) },
        "thumbnail_url": if preview_url.is_empty() { Value::Null } else { json!(preview_url) },
        "file_size_remote": remote_size.map(Value::from).unwrap_or(Value::Null),
        "size_bytes": size_bytes.map(Value::from).unwrap_or(Value::Null),
        "file_size": size_bytes.map(Value::from).unwrap_or(Value::Null),
        "already_downloaded": existing_local.is_some(),
        "local_file_path": existing_local.as_ref().map(|(p, _)| p.to_string_lossy().to_string()),
        "bbox": item_bbox,
        "geometry": geometry,
    }))
}

fn confirm_item_matches_filters(item: &Value, parsed: &ParsedMpcS1RtcRequest) -> bool {
    if parsed.start_date.is_some() || parsed.end_date.is_some() {
        let item_date = item
            .get("datetime")
            .and_then(Value::as_str)
            .map(str::trim)
            .and_then(|dt| dt.get(..10))
            .filter(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").is_ok());
        let Some(d) = item_date else {
            return false;
        };
        if let Some(ref start_d) = parsed.start_date {
            if d < start_d.as_str() {
                return false;
            }
        }
        if let Some(ref end_d) = parsed.end_date {
            if d > end_d.as_str() {
                return false;
            }
        }
    }
    if let Some(ref req_orbit) = parsed.orbit_direction {
        let ok = item
            .get("flight_direction")
            .and_then(Value::as_str)
            .is_some_and(|v| v.eq_ignore_ascii_case(req_orbit));
        if !ok {
            return false;
        }
    }
    if let Some(req_track) = parsed.track {
        if item.get("track").and_then(Value::as_u64) != Some(u64::from(req_track)) {
            return false;
        }
    }
    if let Some(req_platform) = parsed.platform {
        let ok = item
            .get("platform")
            .and_then(Value::as_str)
            .is_some_and(|v| v.eq_ignore_ascii_case(req_platform.display_name()));
        if !ok {
            return false;
        }
    }
    let pol_upper = parsed.polarization.upper();
    let pol_ok = item
        .get("polarizations")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .any(|p| p.eq_ignore_ascii_case(pol_upper))
        });
    pol_ok
}

pub(crate) fn execute_mpc_s1_rtc_query_with_hooks(
    app_data_dir: &Path,
    req: &OpenGeodataQueryRequest,
    api_base: &str,
    allow_debug_loopback: bool,
    force_gis_unavailable: bool,
) -> Result<Value, String> {
    let parsed = validate_mpc_s1_rtc_request_pre_side_effect(app_data_dir, req)?;

    let engine = if force_gis_unavailable {
        None
    } else {
        let discovered = discover_native_gis_engine();
        discovered.is_discovered().then_some(discovered)
    };

    if parsed.requested_delivery == MpcS1RtcDeliveryMode::Crop && engine.is_none() {
        return Err(
            "GIS_ENGINE_UNAVAILABLE: 未检测到内置 GDAL 引擎，无法执行 Sentinel-1 RTC /vsicurl/ 按 AOI 裁剪"
                .to_owned(),
        );
    }

    let effective_crop_bbox: Option<[f64; 4]> = match parsed.requested_delivery {
        MpcS1RtcDeliveryMode::Crop => parsed.bbox,
        MpcS1RtcDeliveryMode::Full => None,
        MpcS1RtcDeliveryMode::Auto => {
            if engine.is_some() {
                parsed.bbox
            } else {
                None
            }
        }
        MpcS1RtcDeliveryMode::SearchOnly => {
            if engine.is_some() {
                parsed.bbox
            } else {
                None
            }
        }
    };

    // Pre-SAS local cache hit when targeting a frozen scene + canonical layer path.
    if parsed.is_download {
        if let (Some(out_dir), Some(target_id)) = (
            parsed.resolved_out_dir.as_ref(),
            parsed.target_item_id.as_deref(),
        ) {
            let cand = canonical_mpc_s1_rtc_file_path(
                out_dir,
                target_id,
                parsed.polarization,
                effective_crop_bbox,
            );
            if let Some(existing_bytes) = existing_valid_science_file_bytes(&cand) {
                let path_str = cand.to_string_lossy().to_string();
                let mut out_json = json!({
                    "ok": true,
                    "dataset": "mpc_s1_rtc",
                    "resource_id": "science.mpc.sentinel-1-rtc.v1",
                    "collection": MPC_S1_RTC_COLLECTION,
                    "layer": parsed.polarization.upper(),
                    "polarization": parsed.polarization.upper(),
                    "delivery_mode": if effective_crop_bbox.is_some() { "crop" } else { "full" },
                    "provider": "Microsoft Planetary Computer (Sentinel-1 RTC)",
                    "count": 0,
                    "empty_reason_zh": Value::Null,
                    "empty_reason_en": Value::Null,
                    "already_exists": true,
                    "target_item_id": canonical_mpc_s1_rtc_task_target_id(
                        target_id,
                        parsed.polarization,
                        effective_crop_bbox,
                    ),
                    "downloaded_file": path_str,
                    "downloaded_path": path_str,
                    "downloaded_bytes": existing_bytes,
                    "items": [],
                });
                attach_raster_preview_fields(&mut out_json, &cand);
                return Ok(out_json);
            }
        }
    }

    let limit = req
        .gee_params
        .as_ref()
        .and_then(|v| v.get("limit"))
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, MPC_S1_RTC_MAX_SEARCH_LIMIT);

    let check_out_dir = parsed.resolved_out_dir.as_deref();
    let fallback_bbox = parsed.bbox.unwrap_or([-180.0, -90.0, 180.0, 90.0]);

    let mut items: Vec<Value> = Vec::new();
    let matched_count: u64;

    if parsed.is_download && parsed.target_item_id.is_some() {
        let target_id = parsed
            .target_item_id
            .as_deref()
            .expect("checked target_item_id");
        let lookup_body = json!({
            "collections": [MPC_S1_RTC_COLLECTION],
            "ids": [target_id],
            "limit": 1,
        });
        let stac_json = post_mpc_stac_search(
            app_data_dir,
            api_base,
            &lookup_body,
            allow_debug_loopback,
            "MPC_S1_RTC_ITEM_LOOKUP",
        )?;
        let features = stac_json
            .get("features")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mapped = features
            .iter()
            .filter_map(|f| {
                map_stac_feature_to_item(
                    f,
                    api_base,
                    parsed.polarization,
                    fallback_bbox,
                    check_out_dir,
                    effective_crop_bbox,
                    allow_debug_loopback,
                )
            })
            .find(|it| it["id"].as_str() == Some(target_id))
            .ok_or_else(|| {
                format!(
                    "MPC_S1_RTC_TARGET_NOT_FOUND: 未在 Planetary Computer 找到目标景 {target_id} 的 {} 极化 COG",
                    parsed.polarization.upper()
                )
            })?;
        items.push(mapped);
        matched_count = 1;
    } else {
        let search_body = build_stac_search_body(&parsed, limit);
        let stac_json = post_mpc_stac_search(
            app_data_dir,
            api_base,
            &search_body,
            allow_debug_loopback,
            "MPC_S1_RTC_SEARCH",
        )?;
        matched_count = stac_json
            .get("numberMatched")
            .or_else(|| stac_json.get("context").and_then(|c| c.get("matched")))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let features = stac_json
            .get("features")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut parsed_items: Vec<Value> = features
            .iter()
            .filter_map(|f| {
                map_stac_feature_to_item(
                    f,
                    api_base,
                    parsed.polarization,
                    fallback_bbox,
                    check_out_dir,
                    effective_crop_bbox,
                    allow_debug_loopback,
                )
            })
            .filter(|it| confirm_item_matches_filters(it, &parsed))
            .collect();
        filter_open_geodata_items_by_aoi(&mut parsed_items, req.aoi_geojson.as_ref());
        items = parsed_items;
    }

    if !parsed.is_download {
        let is_empty = items.is_empty();
        return Ok(json!({
            "ok": true,
            "dataset": "mpc_s1_rtc",
            "resource_id": "science.mpc.sentinel-1-rtc.v1",
            "collection": MPC_S1_RTC_COLLECTION,
            "layer": parsed.polarization.upper(),
            "polarization": parsed.polarization.upper(),
            "delivery_mode": if effective_crop_bbox.is_some() { "crop" } else { "full" },
            "provider": "Microsoft Planetary Computer (Sentinel-1 RTC)",
            "matched_count": matched_count,
            "count": items.len(),
            "empty_reason_zh": if is_empty {
                json!("当前区域与筛选条件下暂无可用的 Sentinel-1 RTC COG 影像，可放宽时间窗、轨道或极化条件重试。")
            } else {
                Value::Null
            },
            "empty_reason_en": if is_empty {
                json!("No Sentinel-1 RTC COG scenes matched the current area and filters. Try broadening the date range, orbit, or polarization.")
            } else {
                Value::Null
            },
            "already_exists": false,
            "target_item_id": Value::Null,
            "downloaded_file": Value::Null,
            "downloaded_path": Value::Null,
            "downloaded_bytes": 0,
            "items": items,
        }));
    }

    let out_dir = parsed
        .resolved_out_dir
        .as_ref()
        .ok_or_else(|| "MPC_S1_RTC_MISSING_OUTPUT_DIR: 缺少有效的下载保存目录".to_owned())?;

    let target_item = if let Some(tid) = parsed.target_item_id.as_deref() {
        items
            .iter()
            .find(|it| it["id"].as_str() == Some(tid))
            .ok_or_else(|| {
                format!(
                    "MPC_S1_RTC_TARGET_NOT_FOUND: 未在 Planetary Computer 找到目标景 {tid} ({})",
                    parsed.polarization.upper()
                )
            })?
    } else {
        items.first().ok_or_else(|| {
            format!(
                "MPC_S1_RTC_NO_SCENES: 当前时空范围与条件下未检索到 Sentinel-1 RTC {} 影像",
                parsed.polarization.upper()
            )
        })?
    };

    let item_id = target_item["id"].as_str().unwrap_or("mpc_s1_rtc");
    let raw_href = target_item["href"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("MPC_S1_RTC_ASSET_UNAVAILABLE: 景 {item_id} 缺少可用 COG 链接"))?;
    let dest =
        canonical_mpc_s1_rtc_file_path(out_dir, item_id, parsed.polarization, effective_crop_bbox);
    let target_key_out =
        canonical_mpc_s1_rtc_task_target_id(item_id, parsed.polarization, effective_crop_bbox);

    if let Some(existing_bytes) = existing_valid_science_file_bytes(&dest) {
        let path_str = dest.to_string_lossy().to_string();
        let mut out_json = json!({
            "ok": true,
            "dataset": "mpc_s1_rtc",
            "resource_id": "science.mpc.sentinel-1-rtc.v1",
            "collection": MPC_S1_RTC_COLLECTION,
            "layer": parsed.polarization.upper(),
            "polarization": parsed.polarization.upper(),
            "delivery_mode": if effective_crop_bbox.is_some() { "crop" } else { "full" },
            "provider": "Microsoft Planetary Computer (Sentinel-1 RTC)",
            "count": items.len(),
            "already_exists": true,
            "target_item_id": target_key_out,
            "downloaded_file": path_str,
            "downloaded_path": path_str,
            "downloaded_bytes": existing_bytes,
            "items": items,
        });
        attach_raster_preview_fields(&mut out_json, &dest);
        return Ok(out_json);
    }

    let delivery_tag = if effective_crop_bbox.is_some() {
        "MPC_S1_RTC_CROP"
    } else {
        "MPC_S1_RTC_DOWNLOAD"
    };
    preflight_safe_output_file(&dest, delivery_tag)?;

    let signed_url = sign_mpc_blob_href(app_data_dir, api_base, raw_href, allow_debug_loopback)?;

    let written_bytes = if let Some(crop_bb) = effective_crop_bbox {
        let engine_ref = engine.as_ref().ok_or_else(|| {
            "GIS_ENGINE_UNAVAILABLE: 未检测到内置 GDAL 引擎，无法执行 Sentinel-1 RTC /vsicurl/ 按 AOI 裁剪"
                .to_owned()
        })?;
        fs::create_dir_all(out_dir)
            .map_err(|e| format!("MPC_S1_RTC_OUTPUT_DIR_CREATE_FAILED: 无法创建下载目录 ({e})"))?;
        let stem = safe_canonical_asset_stem(item_id, "mpc_s1_rtc");
        let clip_tmp = make_unique_tmp_path(out_dir, &stem, "tif");
        let mut last_clip_err = String::new();
        let mut promoted: Option<u64> = None;
        for attempt in 0..3 {
            if attempt > 0 {
                let _ = fs::remove_file(&clip_tmp);
                std::thread::sleep(Duration::from_millis(600 * attempt as u64));
            }
            let bridge_res = run_with_ssrf_guarded_vsicurl_bridge_allowlisted(
                app_data_dir,
                &signed_url,
                None,
                Some(is_trusted_mpc_blob_host),
                |bridged_url| {
                    let clip_req = RasterProcessRequest {
                        sources: vec![bridged_url.to_owned()],
                        output_path: clip_tmp.clone(),
                        operation: "clip".to_owned(),
                        crop_bbox: Some(crop_bb),
                        band_a: Some(1),
                        preserve_native_resolution: Some(true),
                        ..Default::default()
                    };
                    engine_ref
                        .process_raster_window(&clip_req)
                        .map_err(|err| format!("{}: {err}", err.code().as_str()))
                },
            );
            match bridge_res {
                Ok(clip_res) if clip_res["ok"] == true => {
                    match validate_and_promote_temp_file(&clip_tmp, &dest, "MPC_S1_RTC_CROP", |f| {
                        let len = validate_tiff_ifd_structure_from_file(f).map_err(|err| {
                            format!(
                                "MPC_S1_RTC_INVALID_TIFF: 裁剪输出未通过 GeoTIFF 结构校验 ({err})"
                            )
                        })?;
                        if len <= 100 {
                            return Err("MPC_S1_RTC_CLIP_EMPTY: 裁剪输出 GeoTIFF 为空".to_owned());
                        }
                        Ok(())
                    }) {
                        Ok(len) => {
                            promoted = Some(len);
                            break;
                        }
                        Err(err) => {
                            let _ = fs::remove_file(&clip_tmp);
                            last_clip_err = sanitize_mpc_error_text(&err);
                        }
                    }
                }
                Ok(_) => {
                    let _ = fs::remove_file(&clip_tmp);
                    last_clip_err = "MPC_S1_RTC_CROP_FAILED: GDAL 裁剪未返回成功状态".to_owned();
                }
                Err(err) => {
                    let _ = fs::remove_file(&clip_tmp);
                    last_clip_err = sanitize_mpc_error_text(&err);
                    if last_clip_err.contains("CROP_EXCEEDS_NATIVE_LIMIT") {
                        break;
                    }
                }
            }
        }
        promoted.ok_or_else(|| {
            if last_clip_err.is_empty() {
                format!("MPC_S1_RTC_CROP_FAILED: 景 {item_id} 在线按 AOI 裁剪失败")
            } else {
                last_clip_err
            }
        })?
    } else {
        let context_tag = format!(
            "MPC_S1_RTC_DOWNLOAD ({}/{item_id})",
            parsed.polarization.upper()
        );
        let done = crate::direct_download_bridge::download_direct_validated_with_resign(
            crate::direct_download_bridge::DirectBridgeParams {
                app_data_dir,
                url: &signed_url,
                dest: &dest,
                domain_profile: insar_download::DomainProfile::MpcAzureBlob,
                max_bytes: MAX_SCIENCE_DOWNLOAD_BYTES,
                expected_size: None,
                checksum: None,
                strict_part_context: false,
                allow_loopback: allow_debug_loopback,
                timeout_secs: 600,
                context_tag: &context_tag,
                host_allowlist_fn: Some(is_trusted_mpc_blob_host),
                cancel_flag: None,
            },
            &insar_download::TransferAuth::None,
            || sign_mpc_blob_href(app_data_dir, api_base, raw_href, allow_debug_loopback),
            |f, _| {
                validate_tiff_ifd_structure_from_file(f).map(|_| ()).map_err(|err| {
                    format!(
                        "MPC_S1_RTC_INVALID_TIFF: 下载文件 {item_id} 未通过 GeoTIFF IFD 结构校验 ({err})"
                    )
                })
            },
        )
        .map_err(|e| {
            sanitize_mpc_error_text(&crate::direct_download_bridge::format_direct_error(
                &context_tag,
                e,
            ))
        })?;
        done.bytes_written
    };

    let path_str = dest.to_string_lossy().to_string();
    let mut out_json = json!({
        "ok": true,
        "dataset": "mpc_s1_rtc",
        "resource_id": "science.mpc.sentinel-1-rtc.v1",
        "collection": MPC_S1_RTC_COLLECTION,
        "layer": parsed.polarization.upper(),
        "polarization": parsed.polarization.upper(),
        "delivery_mode": if effective_crop_bbox.is_some() { "crop" } else { "full" },
        "provider": "Microsoft Planetary Computer (Sentinel-1 RTC)",
        "count": items.len(),
        "already_exists": false,
        "target_item_id": target_key_out,
        "downloaded_file": path_str,
        "downloaded_path": path_str,
        "downloaded_bytes": written_bytes,
        "items": items,
    });
    attach_raster_preview_fields(&mut out_json, &dest);
    Ok(out_json)
}

pub(crate) fn execute_mpc_s1_rtc_query(
    app_data_dir: &Path,
    req: &OpenGeodataQueryRequest,
) -> Result<Value, String> {
    let api_base =
        read_loopback_mpc_base_url(app_data_dir).unwrap_or_else(|| MPC_DEFAULT_BASE_URL.to_owned());
    let allow_loopback =
        cfg!(debug_assertions) && read_loopback_mpc_base_url(app_data_dir).is_some();
    execute_mpc_s1_rtc_query_with_hooks(app_data_dir, req, &api_base, allow_loopback, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> std::io::Result<Self> {
            static SEQ: AtomicUsize = AtomicUsize::new(1);
            let n = SEQ.fetch_add(1, Ordering::SeqCst);
            let p = std::env::temp_dir().join(format!(
                "eostage_mpc_s1_rtc_test_{}_{}",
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

    struct LoopbackReq {
        target: String,
        body_text: String,
    }

    struct LoopbackReply {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    fn spawn_loopback_server<F>(handler: F) -> (String, Arc<Mutex<Vec<LoopbackReq>>>)
    where
        F: Fn(&LoopbackReq, usize) -> LoopbackReply + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let rec_clone = recorded.clone();
        let handler_arc = Arc::new(handler);

        std::thread::spawn(move || {
            for (idx, stream) in listener.incoming().enumerate() {
                let Ok(mut stream) = stream else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let mut header_end: Option<usize> = None;
                let mut expected_body = 0usize;
                loop {
                    match stream.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            if header_end.is_none() {
                                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                    header_end = Some(pos + 4);
                                    let hdr_txt = String::from_utf8_lossy(&buf[..pos]);
                                    for line in hdr_txt.lines().skip(1) {
                                        if let Some((k, v)) = line.split_once(':') {
                                            if k.trim().eq_ignore_ascii_case("content-length") {
                                                expected_body = v.trim().parse().unwrap_or(0);
                                            }
                                        }
                                    }
                                }
                            }
                            if let Some(end) = header_end {
                                if buf.len() >= end + expected_body {
                                    break;
                                }
                            }
                        }
                        Err(_) => break,
                    }
                }
                let end = header_end.unwrap_or(buf.len());
                let hdr_txt = String::from_utf8_lossy(&buf[..end]).to_string();
                let mut lines = hdr_txt.lines();
                let req_line = lines.next().unwrap_or("");
                let target = req_line.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let body_text = String::from_utf8_lossy(&buf[end..]).to_string();
                let req = LoopbackReq { target, body_text };
                let reply = handler_arc(&req, idx);
                rec_clone.lock().unwrap().push(req);

                let reason = match reply.status {
                    200 => "OK",
                    404 => "Not Found",
                    500 => "Internal Server Error",
                    _ => "OK",
                };
                let mut raw = format!(
                    "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    reply.status,
                    reason,
                    reply.body.len()
                );
                for (k, v) in reply.headers {
                    raw.push_str(&format!("{k}: {v}\r\n"));
                }
                raw.push_str("\r\n");
                let _ = stream.write_all(raw.as_bytes());
                let _ = stream.write_all(&reply.body);
            }
        });

        (base_url, recorded)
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

    #[test]
    fn outer_entrypoint_rejects_invalid_requests_with_zero_disk_side_effects() {
        let tmp = TempDir::new().unwrap();
        let app_dir = tmp.path().join("app");
        fs::create_dir_all(&app_dir).unwrap();
        let never_created_out = tmp.path().join("never_created_mpc_out");

        let bad_cases = vec![
            OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("subset".into()),
                bbox: Some([-122.5, 37.4, -121.9, 37.9]),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            // Write-gate bypass smuggling attempt inside keyword MUST reject upfront.
            OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("search".into()),
                bbox: Some([-122.5, 37.4, -121.9, 37.9]),
                keyword: Some("pol:VV|crop".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("search".into()),
                bbox: Some([-122.5, 37.4, -121.9, 37.9]),
                keyword: Some("pol:VV|full".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("search".into()),
                bbox: Some([-122.5, 37.4, -121.9, 37.9]),
                keyword: Some("pol:ZZ".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("search".into()),
                bbox: Some([-122.5, 37.4, -121.9, 37.9]),
                keyword: Some("pol:VV|track:0".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("search".into()),
                bbox: Some([-122.5, 37.4, -121.9, 37.9]),
                keyword: Some("pol:VV|track:999".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("search".into()),
                bbox: Some([-122.5, 37.4, -121.9, 37.9]),
                keyword: Some("pol:VV|orbit:SIDEWAYS".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("search".into()),
                bbox: Some([-122.5, 37.4, -121.9, 37.9]),
                keyword: Some("pol:VV|platform:S2A".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("search".into()),
                bbox: Some([-122.5, 37.4, -121.9, 37.9]),
                start_date: Some("2026-06-01".into()),
                end_date: Some("2026-01-01".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("search".into()),
                bbox: None,
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("crop".into()),
                bbox: None,
                osm_tag: Some("S1C_IW_GRDH_1SDV_test_rtc".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
        ];

        for req in bad_cases {
            let err_pre = preflight_validate_open_geodata_request(&req).unwrap_err();
            let err_exec = execute_open_geodata_query(&app_dir, &req).unwrap_err();
            assert!(!err_pre.is_empty());
            assert!(!err_exec.is_empty());
            assert!(
                !never_created_out.exists(),
                "must leave zero directories/files on rejection for {:?}/{:?}",
                req.tool_name,
                req.keyword
            );
        }
    }

    #[test]
    fn search_cql2_filters_sas_redaction_frozen_download_cache_hit_and_corrupt_tiff() {
        let tmp = TempDir::new().unwrap();
        let app_dir = tmp.path().join("app");
        let out_dir = tmp.path().join("out");
        fs::create_dir_all(&app_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();

        let valid_tif = minimal_valid_tiff_bytes();
        let mode = Arc::new(Mutex::new("normal".to_owned()));
        let mode_srv = mode.clone();
        let port_holder = Arc::new(Mutex::new(String::new()));
        let port_srv = port_holder.clone();
        let valid_tif_srv = valid_tif.clone();

        let (base_url, recorded) = spawn_loopback_server(move |req, _idx| {
            let cur_mode = mode_srv.lock().unwrap().clone();
            let port = port_srv.lock().unwrap().clone();
            if req.target == "/api/stac/v1/search" {
                let payload: Value = serde_json::from_str(&req.body_text).unwrap_or(Value::Null);
                let is_id_lookup = payload.get("ids").is_some();
                let features = if is_id_lookup {
                    json!([{
                        "id": "S1A_IW_GRDH_1SDV_20250115T020657_rtc",
                        "bbox": [-122.4, 37.5, -122.0, 37.8],
                        "geometry": aws_rect_geom([-122.4, 37.5, -122.0, 37.8]),
                        "properties": {
                            "datetime": "2025-01-15T02:06:57Z",
                            "platform": "SENTINEL-1A",
                            "sat:orbit_state": "ascending",
                            "sat:relative_orbit": 35,
                            "sat:absolute_orbit": 57444,
                            "sar:polarizations": ["VV", "VH"],
                            "proj:code": "EPSG:32610"
                        },
                        "assets": {
                            "vv": {
                                "href": format!("http://127.0.0.1:{port}/blob/S1A_20250115_vv.tif"),
                                "file:size": 64
                            },
                            "vh": {
                                "href": format!("http://127.0.0.1:{port}/blob/S1A_20250115_vh.tif"),
                                "file:size": 64
                            }
                        }
                    }])
                } else {
                    json!([{
                        "id": "S1C_IW_GRDH_1SDV_20261123T020657_rtc",
                        "bbox": [-122.4, 37.5, -122.0, 37.8],
                        "geometry": aws_rect_geom([-122.4, 37.5, -122.0, 37.8]),
                        "properties": {
                            "datetime": "2026-11-23T02:06:57Z",
                            "platform": "sentinel-1c",
                            "sat:orbit_state": "ascending",
                            "sat:relative_orbit": 35,
                            "sat:absolute_orbit": 10458,
                            "sar:polarizations": ["VV", "VH"],
                            "proj:code": "EPSG:32610"
                        },
                        "assets": {
                            "vv": {
                                "href": format!("http://127.0.0.1:{port}/blob/S1C_20261123_vv.tif"),
                                "file:size": 1850000000u64
                            },
                            "vh": {
                                "href": format!("http://127.0.0.1:{port}/blob/S1C_20261123_vh.tif"),
                                "file:size": 1840000000u64
                            }
                        }
                    }])
                };
                return LoopbackReply {
                    status: 200,
                    headers: vec![("Content-Type".into(), "application/json".into())],
                    body: serde_json::to_vec(&json!({
                        "numberMatched": 1,
                        "features": features
                    }))
                    .unwrap(),
                };
            }
            if req.target.starts_with("/api/sas/v1/sign") {
                if cur_mode == "sas_mismatch" {
                    return LoopbackReply {
                        status: 200,
                        headers: vec![("Content-Type".into(), "application/json".into())],
                        body: serde_json::to_vec(&json!({
                            "href": format!("http://127.0.0.1:{port}/blob/OTHER_SCENE_evil.tif?sv=2024-01-01&sig=bad")
                        }))
                        .unwrap(),
                    };
                }
                let raw_part = req.target.split("href=").nth(1).unwrap_or("");
                let decoded = reqwest::Url::parse(&format!("http://dummy.local/?h={raw_part}"))
                    .ok()
                    .and_then(|u| {
                        u.query_pairs()
                            .find(|(k, _)| k == "h")
                            .map(|(_, v)| v.into_owned())
                    })
                    .unwrap_or_default();
                let signed =
                    format!("{decoded}?sv=2024-01-01&se=2026-12-04&sig=topsecret_sas_value");
                return LoopbackReply {
                    status: 200,
                    headers: vec![("Content-Type".into(), "application/json".into())],
                    body: serde_json::to_vec(&json!({ "href": signed })).unwrap(),
                };
            }
            if cur_mode == "blob_500" {
                return LoopbackReply {
                    status: 500,
                    headers: vec![("Content-Type".into(), "text/plain".into())],
                    body: b"server error".to_vec(),
                };
            }
            if cur_mode == "truncated_tif" {
                return LoopbackReply {
                    status: 200,
                    headers: vec![("Content-Type".into(), "image/tiff".into())],
                    body: b"II*\0\x08\0\0\0\xff\0".to_vec(),
                };
            }
            LoopbackReply {
                status: 200,
                headers: vec![("Content-Type".into(), "image/tiff".into())],
                body: valid_tif_srv.clone(),
            }
        });

        let port = base_url.rsplit(':').next().unwrap().to_owned();
        *port_holder.lock().unwrap() = port;
        fs::write(
            app_dir.join("network-settings.json"),
            serde_json::to_vec(&json!({ "mpc_test_base_url": base_url })).unwrap(),
        )
        .unwrap();

        // 1. Search with polarization, orbit, track, platform & open-start date
        let search_res = execute_mpc_s1_rtc_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("search".into()),
                bbox: Some([-122.5, 37.4, -121.9, 37.9]),
                start_date: Some("2026-11-01".into()),
                keyword: Some("pol:VH|orbit:ASCENDING|track:35|platform:S1C|search".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &base_url,
            true,
            true,
        )
        .unwrap();
        assert_eq!(search_res["count"], 1);
        let first = &search_res["items"][0];
        assert_eq!(first["layer"], "VH");
        assert_eq!(first["dataset_alias"], "VH");
        assert_eq!(first["flight_direction"], "ASCENDING");
        assert_eq!(first["platform"], "Sentinel-1C");
        assert!(
            first["preview_url"]
                .as_str()
                .unwrap_or("")
                .contains("assets=vh"),
            "missing Data API preview_url: {first}"
        );
        assert!(
            !first["href"].as_str().unwrap_or("").contains("sig="),
            "search item must never embed SAS params"
        );
        let stac_body: Value =
            serde_json::from_str(&recorded.lock().unwrap()[0].body_text).unwrap();
        assert_eq!(stac_body["datetime"], "2026-11-01T00:00:00Z/..");
        assert_eq!(stac_body["filter-lang"], "cql2-json");
        let args = stac_body["filter"]["args"].as_array().unwrap();
        assert_eq!(args.len(), 4);

        // 2. Targeted frozen full download with changed sidebar dates + SAS signing + cache hit
        let dl_res = execute_mpc_s1_rtc_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("full".into()),
                code: Some("VH".into()),
                osm_tag: Some("S1A_IW_GRDH_1SDV_20250115T020657_rtc".into()),
                start_date: Some("2026-11-01".into()),
                end_date: Some("2026-11-30".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &base_url,
            true,
            true,
        )
        .unwrap();
        assert_eq!(dl_res["already_exists"], false);
        assert_eq!(dl_res["delivery_mode"], "full");
        let saved_path = PathBuf::from(dl_res["downloaded_file"].as_str().unwrap());
        assert!(saved_path.ends_with("S1A_IW_GRDH_1SDV_20250115T020657_rtc__VH.tif"));
        assert_eq!(fs::read(&saved_path).unwrap(), valid_tif);

        let calls_before_replay = recorded.lock().unwrap().len();
        let replay = execute_mpc_s1_rtc_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("full".into()),
                code: Some("VH".into()),
                osm_tag: Some("S1A_IW_GRDH_1SDV_20250115T020657_rtc".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &base_url,
            true,
            true,
        )
        .unwrap();
        assert_eq!(replay["already_exists"], true);
        assert_eq!(recorded.lock().unwrap().len(), calls_before_replay);

        // 3. Truncated TIFF rejected cleanly without writing output file
        *mode.lock().unwrap() = "truncated_tif".to_owned();
        let trunc_err = execute_mpc_s1_rtc_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("full".into()),
                code: Some("VV".into()),
                osm_tag: Some("S1A_IW_GRDH_1SDV_20250115T020657_rtc".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &base_url,
            true,
            true,
        )
        .unwrap_err();
        assert!(trunc_err.contains("MPC_S1_RTC_INVALID_TIFF"), "{trunc_err}");
        assert!(!out_dir
            .join("S1A_IW_GRDH_1SDV_20250115T020657_rtc__VV.tif")
            .exists());

        // 4. HTTP 500 on signed URL MUST NEVER leak Azure SAS params (sig=, sv=)
        *mode.lock().unwrap() = "blob_500".to_owned();
        let err_500 = execute_mpc_s1_rtc_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("full".into()),
                code: Some("VV".into()),
                osm_tag: Some("S1A_IW_GRDH_1SDV_20250115T020657_rtc".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &base_url,
            true,
            true,
        )
        .unwrap_err();
        for secret in ["topsecret_sas_value", "sig=", "sv=", "se=2026-12-04"] {
            assert!(
                !err_500.contains(secret),
                "HTTP 500 error leaked SAS parameter `{secret}`: {err_500}"
            );
        }

        // 5. Strict tool_name="crop" without native GIS fails closed with zero SAS requests
        let crop_out = tmp.path().join("crop_never_created");
        let calls_before_crop_fail = recorded.lock().unwrap().len();
        let crop_err = execute_mpc_s1_rtc_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("crop".into()),
                bbox: Some([-122.3, 37.6, -122.2, 37.7]),
                code: Some("VV".into()),
                osm_tag: Some("S1A_IW_GRDH_1SDV_20250115T020657_rtc".into()),
                output_path: Some(crop_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &base_url,
            true,
            true,
        )
        .unwrap_err();
        assert!(crop_err.contains("GIS_ENGINE_UNAVAILABLE"), "{crop_err}");
        assert_eq!(recorded.lock().unwrap().len(), calls_before_crop_fail);
        assert!(!crop_out.exists());

        // 6. Redact Azure SAS params in generic SSRF request helper
        let closed_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = closed_listener.local_addr().unwrap().port();
        drop(closed_listener);
        let closed_app_dir = tmp.path().join("closed_app");
        fs::create_dir_all(&closed_app_dir).unwrap();
        fs::write(
            closed_app_dir.join("network-settings.json"),
            serde_json::to_vec(&json!({
                "mpc_test_base_url": format!("http://127.0.0.1:{closed_port}")
            }))
            .unwrap(),
        )
        .unwrap();
        let ssrf_err = execute_ssrf_guarded_get(
            &closed_app_dir,
            &format!(
                "http://127.0.0.1:{closed_port}/blob/file.tif?sv=2024-01-01&sig=topsecret_sas_value"
            ),
            None,
            None,
            Some(is_trusted_mpc_blob_host),
            true,
            10,
            "MPC_SAS_TEST",
        )
        .unwrap_err();
        for secret in ["topsecret_sas_value", "sig=", "sv="] {
            assert!(
                !ssrf_err.contains(secret),
                "SSRF transport error leaked `{secret}`: {ssrf_err}"
            );
        }

        // 7. Signer substitution attack MUST reject with MPC_S1_RTC_SAS_SIGN_MISMATCH
        *mode.lock().unwrap() = "sas_mismatch".to_owned();
        let mismatch_err = execute_mpc_s1_rtc_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("full".into()),
                code: Some("VV".into()),
                osm_tag: Some("S1A_IW_GRDH_1SDV_20250115T020657_rtc".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &base_url,
            true,
            true,
        )
        .unwrap_err();
        assert!(
            mismatch_err.contains("MPC_S1_RTC_SAS_SIGN_MISMATCH"),
            "{mismatch_err}"
        );

        // 8. Pre-approval stateless validation catches GIS_ENGINE_UNAVAILABLE on crop when runtime is absent
        //    (inject isolated RuntimeRootInputs so this test does not depend on runner HOME).
        let isolated_no_runtime = insar_gis::RuntimeRootInputs {
            env_override: None,
            executable: Some(app_dir.join("app/EOStage")),
            current_dir: Some(app_dir.join("work")),
            user_root: app_dir.join("empty-user-root/EOStage"),
            legacy_roots: Vec::new(),
        };
        let preflight_crop_err = validate_mpc_s1_rtc_request_stateless_with(
            &OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("crop".into()),
                bbox: Some([-122.3, 37.6, -122.2, 37.7]),
                osm_tag: Some("S1A_IW_GRDH_1SDV_20250115T020657_rtc".into()),
                output_path: Some(crop_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &isolated_no_runtime,
        )
        .unwrap_err();
        assert!(
            preflight_crop_err.contains("GIS_ENGINE_UNAVAILABLE"),
            "{preflight_crop_err}"
        );
    }

    #[test]
    #[ignore = "requires EOSTAGE_MPC_S1_RTC_LIVE_VERIFY=1; live MPC STAC search and native GDAL /vsicurl/ COG crop"]
    fn live_mpc_s1_rtc_search_and_cog_crop() {
        if std::env::var("EOSTAGE_MPC_S1_RTC_LIVE_VERIFY").as_deref() != Ok("1") {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let app_dir = tmp.path().join("app");
        fs::create_dir_all(&app_dir).unwrap();
        let out_dir = std::env::var_os("EOSTAGE_MPC_S1_RTC_LIVE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| tmp.path().join("out"));
        fs::create_dir_all(&out_dir).unwrap();

        // 1. Live search SF VV + VH + filtered ascending/track:35/S1C
        let vv_search = execute_mpc_s1_rtc_query(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("search".into()),
                bbox: Some([-122.5, 37.4, -121.9, 37.9]),
                start_date: Some("2026-10-01".into()),
                end_date: Some("2026-11-30".into()),
                keyword: Some("pol:VV|orbit:ASCENDING|track:35|platform:S1C|search".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let vv_count = vv_search["count"].as_u64().unwrap_or(0);
        println!("LIVE_MPC_S1_RTC VV filtered hits={vv_count}");
        assert!(vv_count > 0, "expected VV hits in SF");

        let vh_search = execute_mpc_s1_rtc_query(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("search".into()),
                bbox: Some([-122.5, 37.4, -121.9, 37.9]),
                start_date: Some("2026-10-01".into()),
                end_date: Some("2026-11-30".into()),
                keyword: Some("pol:VH|search".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let vh_count = vh_search["count"].as_u64().unwrap_or(0);
        println!("LIVE_MPC_S1_RTC VH hits={vh_count}");
        assert!(vh_count > 0, "expected VH hits in SF");

        let hh_search = execute_mpc_s1_rtc_query(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("search".into()),
                bbox: Some([-45.0, 68.0, -42.0, 70.0]),
                keyword: Some("pol:HH|search".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let hh_count = hh_search["count"].as_u64().unwrap_or(0);
        println!("LIVE_MPC_S1_RTC Arctic HH hits={hh_count}");
        assert!(hh_count > 0, "expected HH hits in Arctic");

        let target_id = vv_search["items"][0]["id"].as_str().unwrap().to_owned();
        let crop_res = execute_mpc_s1_rtc_query(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("crop".into()),
                bbox: Some([-122.3, 37.6, -122.2, 37.7]),
                code: Some("VV".into()),
                osm_tag: Some(target_id.clone()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .unwrap();
        println!(
            "LIVE_MPC_S1_RTC crop mode={} bytes={} path={}",
            crop_res["delivery_mode"], crop_res["downloaded_bytes"], crop_res["downloaded_file"]
        );
        assert_eq!(crop_res["delivery_mode"], "crop");
        assert!(crop_res["downloaded_bytes"].as_u64().unwrap_or(0) > 100);
        let cropped_path = PathBuf::from(crop_res["downloaded_file"].as_str().unwrap());
        assert!(cropped_path.exists());

        let replay = execute_mpc_s1_rtc_query(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "mpc_s1_rtc".into(),
                tool_name: Some("crop".into()),
                bbox: Some([-122.3, 37.6, -122.2, 37.7]),
                code: Some("VV".into()),
                osm_tag: Some(target_id),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(replay["already_exists"], true);
    }
}
