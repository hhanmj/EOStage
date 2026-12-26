//! NASA OPERA L2 RTC-S1 (`OPERA_L2_RTC-S1_V1` & `OPERA_L2_RTC-S1-STATIC_V1`)
//! STAC/CMR UMM-G search & Earthdata-authenticated COG delivery.
//!
//! Scientific boundary: OPERA RTC-S1 delivers radiometrically terrain-corrected
//! 30 m Gamma0 backscatter and static geometry/ANF Cloud-Optimized GeoTIFFs (COGs).
//! It does NOT carry interferometric SLC phase.

use super::*;
use serde_json::{json, Value};

pub(crate) const OPERA_RTC_DYNAMIC_SHORT_NAME: &str = "OPERA_L2_RTC-S1_V1";
pub(crate) const OPERA_RTC_STATIC_SHORT_NAME: &str = "OPERA_L2_RTC-S1-STATIC_V1";
pub(crate) const OPERA_RTC_CMR_UMM_URL: &str =
    "https://cmr.earthdata.nasa.gov/search/granules.umm_json";
pub(crate) const OPERA_RTC_AUTH_ERR_MSG: &str =
    "EARTHDATA_AUTH_REQUIRED: 下载 NASA OPERA RTC-S1 原始 COG 需先在「设置 -> 数据服务账号」登录 NASA Earthdata 账号";
const OPERA_RTC_SEARCH_TIMEOUT_SECS: u64 = 45;
const OPERA_RTC_MAX_SEARCH_PAGE_SIZE: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OperaRtcLayer {
    Vv,
    Vh,
    Hh,
    Hv,
    Mask,
    StaticLocalIncidence,
    StaticIncidence,
    StaticMask,
    StaticNlk,
    StaticAnfSigma0,
    StaticAnfBeta0,
}

impl OperaRtcLayer {
    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        let normalized = raw.trim().to_ascii_uppercase().replace('-', "_");
        match normalized.as_str() {
            "" | "VV" => Ok(Self::Vv),
            "VH" => Ok(Self::Vh),
            "HH" => Ok(Self::Hh),
            "HV" => Ok(Self::Hv),
            "MASK" => Ok(Self::Mask),
            "STATIC_LOCAL_INCIDENCE" | "LOCAL_INCIDENCE_ANGLE" => Ok(Self::StaticLocalIncidence),
            "STATIC_INCIDENCE" | "INCIDENCE_ANGLE" => Ok(Self::StaticIncidence),
            "STATIC_MASK" => Ok(Self::StaticMask),
            "STATIC_NLK" | "NUMBER_OF_LOOKS" => Ok(Self::StaticNlk),
            "STATIC_ANF_SIGMA0" | "RTC_ANF_GAMMA0_TO_SIGMA0" => Ok(Self::StaticAnfSigma0),
            "STATIC_ANF_BETA0" | "RTC_ANF_GAMMA0_TO_BETA0" => Ok(Self::StaticAnfBeta0),
            other => Err(format!(
                "OPERA_RTC_INVALID_LAYER: 不支持的 OPERA RTC-S1 图层 '{other}'"
            )),
        }
    }

    pub(crate) fn slug(self) -> &'static str {
        match self {
            Self::Vv => "VV",
            Self::Vh => "VH",
            Self::Hh => "HH",
            Self::Hv => "HV",
            Self::Mask => "MASK",
            Self::StaticLocalIncidence => "STATIC_LOCAL_INCIDENCE",
            Self::StaticIncidence => "STATIC_INCIDENCE",
            Self::StaticMask => "STATIC_MASK",
            Self::StaticNlk => "STATIC_NLK",
            Self::StaticAnfSigma0 => "STATIC_ANF_SIGMA0",
            Self::StaticAnfBeta0 => "STATIC_ANF_BETA0",
        }
    }

    pub(crate) fn is_static(self) -> bool {
        matches!(
            self,
            Self::StaticLocalIncidence
                | Self::StaticIncidence
                | Self::StaticMask
                | Self::StaticNlk
                | Self::StaticAnfSigma0
                | Self::StaticAnfBeta0
        )
    }

    pub(crate) fn short_name(self) -> &'static str {
        if self.is_static() {
            OPERA_RTC_STATIC_SHORT_NAME
        } else {
            OPERA_RTC_DYNAMIC_SHORT_NAME
        }
    }

    pub(crate) fn file_suffix(self) -> &'static str {
        match self {
            Self::Vv => "_VV.tif",
            Self::Vh => "_VH.tif",
            Self::Hh => "_HH.tif",
            Self::Hv => "_HV.tif",
            Self::Mask => "_mask.tif",
            Self::StaticLocalIncidence => "_local_incidence_angle.tif",
            Self::StaticIncidence => "_incidence_angle.tif",
            Self::StaticMask => "_mask.tif",
            Self::StaticNlk => "_number_of_looks.tif",
            Self::StaticAnfSigma0 => "_rtc_anf_gamma0_to_sigma0.tif",
            Self::StaticAnfBeta0 => "_rtc_anf_gamma0_to_beta0.tif",
        }
    }

    pub(crate) fn pol_filter(self) -> Option<&'static str> {
        match self {
            Self::Vv => Some("VV"),
            Self::Vh => Some("VH"),
            Self::Hh => Some("HH"),
            Self::Hv => Some("HV"),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ParsedOperaRtcRequest {
    pub is_download: bool,
    pub bbox: Option<[f64; 4]>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub layer: OperaRtcLayer,
    pub orbit_direction: Option<String>,
    pub track: Option<u32>,
    pub burst_id: Option<String>,
    pub target_item_id: Option<String>,
    pub resolved_out_dir: Option<PathBuf>,
}

fn validate_ymd_date(raw: &str, field: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.len() != 10 {
        return Err(format!(
            "OPERA_RTC_INVALID_DATE: {field} 日期格式无效 '{trimmed}'（需为 YYYY-MM-DD）"
        ));
    }
    chrono::NaiveDate::parse_from_str(trimmed, "%Y-%m-%d").map_err(|_| {
        format!("OPERA_RTC_INVALID_DATE: {field} 日期格式无效 '{trimmed}'（需为 YYYY-MM-DD）")
    })?;
    Ok(trimmed.to_owned())
}

fn normalize_orbit_token(raw: &str) -> Result<Option<String>, String> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "" | "ALL" => Ok(None),
        "ASC" | "ASCENDING" => Ok(Some("ASCENDING".to_owned())),
        "DESC" | "DESCENDING" => Ok(Some("DESCENDING".to_owned())),
        other => Err(format!(
            "OPERA_RTC_INVALID_FILTER: 不支持的轨道方向 '{other}'"
        )),
    }
}

fn normalize_burst_id(raw: &str) -> Result<String, String> {
    let norm = raw.trim().to_ascii_uppercase().replace('-', "_");
    let bytes = norm.as_bytes();
    // Strict OPERA burst ID shape: ^T\d{3}_\d{6}_(IW[1-3]|EW[1-5])$
    let valid_prefix = bytes.len() >= 15
        && bytes[0] == b'T'
        && bytes[1..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'_'
        && bytes[5..11].iter().all(u8::is_ascii_digit)
        && bytes[11] == b'_';
    let subswath = norm.get(12..).unwrap_or("");
    let valid_subswath = matches!(
        subswath,
        "IW1" | "IW2" | "IW3" | "EW1" | "EW2" | "EW3" | "EW4" | "EW5"
    );
    if !valid_prefix || !valid_subswath {
        return Err(format!(
            "OPERA_RTC_INVALID_BURST_ID: Burst ID 格式无效 '{raw}'（示例：T137_292342_IW1 或 T137-292342-IW1）"
        ));
    }
    Ok(norm)
}

fn validate_safe_granule_id(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 256
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
        || trimmed.contains("..")
        || trimmed.contains(['/', '\\', '\0', '?', '&', '#'])
    {
        return Err(format!(
            "OPERA_RTC_INVALID_GRANULE_ID: 非法的颗粒编号 '{trimmed}'"
        ));
    }
    Ok(trimmed.to_owned())
}

fn is_cmr_host(host: &str) -> bool {
    host.trim().eq_ignore_ascii_case("cmr.earthdata.nasa.gov")
}

fn is_trusted_opera_asset_url(raw_url: &str, allow_debug_loopback: bool) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw_url.trim()) else {
        return false;
    };
    let scheme = parsed.scheme();
    let Some(host) = parsed.host_str() else {
        return false;
    };
    if allow_debug_loopback && scheme == "http" && matches!(host, "127.0.0.1" | "localhost") {
        return true;
    }
    scheme == "https" && is_trusted_edl_or_science_host(host)
}

pub(crate) fn matches_layer_asset_name(url_or_name: &str, layer: OperaRtcLayer) -> bool {
    let base = url_or_name
        .trim()
        .split('?')
        .next()
        .unwrap_or("")
        .rsplit('/')
        .next()
        .unwrap_or("");
    let lower = base.to_ascii_lowercase();
    if !lower.ends_with(".tif") {
        return false;
    }
    let suffix_lower = layer.file_suffix().to_ascii_lowercase();
    if !lower.ends_with(&suffix_lower) {
        return false;
    }
    // Critical collision guard: `*_local_incidence_angle.tif` also ends with `_incidence_angle.tif`.
    if layer == OperaRtcLayer::StaticIncidence && lower.ends_with("_local_incidence_angle.tif") {
        return false;
    }
    true
}

fn parse_opera_rtc_request_inner(
    req: &OpenGeodataQueryRequest,
) -> Result<ParsedOperaRtcRequest, String> {
    validate_supported_tool_name(req, &["search", "preview", "download"], "opera_rtc_s1")?;
    validate_optional_absolute_output_path(req.output_path.as_deref(), "OPERA_RTC_S1")?;

    let mut kw_start: Option<String> = None;
    let mut kw_end: Option<String> = None;
    let mut kw_layer: Option<OperaRtcLayer> = None;
    let mut kw_orbit: Option<String> = None;
    let mut kw_track: Option<u32> = None;
    let mut kw_burst: Option<String> = None;
    let mut kw_download = false;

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
                // Explicit non-download mode token.
            } else if let Some(val) = token.strip_prefix("layer:") {
                kw_layer = Some(OperaRtcLayer::parse(val)?);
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
                    let parsed = t.parse::<u32>().ok().filter(|&v| (1..=175).contains(&v)).ok_or_else(|| {
                        format!("OPERA_RTC_INVALID_TRACK: 无效的 Track 编号 '{t}'（有效范围 1–175）")
                    })?;
                    kw_track = Some(parsed);
                }
            } else if let Some(val) = token
                .strip_prefix("frame:")
                .or_else(|| token.strip_prefix("burst:"))
            {
                let f = val.trim();
                if !f.is_empty() {
                    kw_burst = Some(normalize_burst_id(f)?);
                }
            } else if let Ok(layer_guess) = OperaRtcLayer::parse(token) {
                if kw_layer.is_none() {
                    kw_layer = Some(layer_guess);
                }
            } else {
                return Err(format!(
                    "OPERA_RTC_INVALID_FILTER_TOKEN: 不支持的检索参数 '{token}'"
                ));
            }
        }
    }

    let is_download =
        !is_search_or_preview_tool(req) && (tool_name_eq(req, "download") || kw_download);

    let layer = if let Some(code_raw) = req.code.as_deref().map(str::trim).filter(|s| !s.is_empty())
    {
        OperaRtcLayer::parse(code_raw)?
    } else if let Some(l) = kw_layer {
        l
    } else if let Some(dp_raw) = req
        .dem_product
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        OperaRtcLayer::parse(dp_raw)?
    } else {
        OperaRtcLayer::Vv
    };

    let target_item_id = req
        .osm_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(validate_safe_granule_id)
        .transpose()?;

    let bbox = if let Some(bb) = req.bbox {
        let valid = validate_wgs84_bbox(bb)?;
        if valid[0] >= valid[2] || valid[1] >= valid[3] {
            return Err("INVALID_BBOX: OPERA RTC-S1 检索范围不支持跨日界线或零面积矩形".to_owned());
        }
        Some(valid)
    } else if is_download && target_item_id.is_some() {
        None
    } else {
        return Err(
            "MISSING_BBOX: OPERA RTC-S1 检索需要提供研究区范围 bbox=[west, south, east, north]"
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
                "OPERA_RTC_INVALID_DATE_RANGE: 开始日期 {s} 不能晚于结束日期 {e}"
            ));
        }
    }

    Ok(ParsedOperaRtcRequest {
        is_download,
        bbox,
        start_date,
        end_date,
        layer,
        orbit_direction: kw_orbit,
        track: kw_track,
        burst_id: kw_burst,
        target_item_id,
        resolved_out_dir: None,
    })
}

pub(crate) fn validate_opera_rtc_request_stateless(
    req: &OpenGeodataQueryRequest,
) -> Result<ParsedOperaRtcRequest, String> {
    parse_opera_rtc_request_inner(req)
}

pub(crate) fn validate_opera_rtc_request_pre_side_effect(
    app_data_dir: &Path,
    req: &OpenGeodataQueryRequest,
) -> Result<ParsedOperaRtcRequest, String> {
    let mut parsed = validate_opera_rtc_request_stateless(req)?;
    let check_dir = req
        .output_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            resolve_geodata_output_dir_checked(
                Some(s),
                app_data_dir.join("geodata_downloads").join("opera_rtc_s1"),
                "OPERA_RTC_S1",
            )
        })
        .transpose()?;
    let resolved_out_dir = if parsed.is_download {
        Some(match check_dir {
            Some(dir) => dir,
            None => resolve_geodata_output_dir_checked(
                None,
                app_data_dir.join("geodata_downloads").join("opera_rtc_s1"),
                "OPERA_RTC_S1",
            )?,
        })
    } else {
        check_dir
    };
    parsed.resolved_out_dir = resolved_out_dir;
    Ok(parsed)
}

fn umm_attr_values<'a>(umm: &'a Value, names: &[&str]) -> Vec<&'a str> {
    let Some(attrs) = umm.get("AdditionalAttributes").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for attr in attrs {
        let Some(name) = attr.get("Name").and_then(Value::as_str) else {
            continue;
        };
        if names.iter().any(|n| name.eq_ignore_ascii_case(n)) {
            if let Some(vs) = attr.get("Values").and_then(Value::as_array) {
                for v in vs {
                    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        out.push(s);
                    }
                }
            }
        }
    }
    out
}

fn canonical_opera_rtc_file_path(
    out_dir: &Path,
    granule_ur: &str,
    layer: OperaRtcLayer,
) -> PathBuf {
    let stem = safe_canonical_asset_stem(granule_ur, "opera_rtc_granule");
    out_dir.join(format!("{stem}__{}.tif", layer.slug()))
}

fn map_umm_entry_to_opera_rtc_item(
    entry: &Value,
    layer: OperaRtcLayer,
    fallback_bbox: [f64; 4],
    check_out_dir: Option<&Path>,
    allow_debug_loopback: bool,
) -> Option<Value> {
    let meta = &entry["meta"];
    let umm = &entry["umm"];
    let id = umm["GranuleUR"]
        .as_str()
        .or_else(|| meta["native-id"].as_str())?
        .trim()
        .to_owned();
    if id.is_empty() {
        return None;
    }

    let dt = umm
        .pointer("/TemporalExtent/RangeDateTime/BeginningDateTime")
        .and_then(Value::as_str)
        .or_else(|| {
            umm.pointer("/TemporalExtent/SingleDateTime")
                .and_then(Value::as_str)
        })
        .map(str::to_owned)
        .or_else(|| umm_attr_str(umm, &["VALIDITY_START_DATE"]).map(|d| format!("{d}T00:00:00Z")))
        .unwrap_or_else(|| "2024-01-01T00:00:00Z".to_owned());

    let mut data_url = String::new();
    let mut matched_asset_name = String::new();
    let mut thumb_preferred: Option<String> = None;
    let mut thumb_lowres: Option<String> = None;
    let mut thumb_full: Option<String> = None;

    if let Some(links) = umm.get("RelatedUrls").and_then(Value::as_array) {
        for lnk in links {
            let Some(url) = lnk.get("URL").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            if !is_trusted_opera_asset_url(url, allow_debug_loopback) {
                continue;
            }
            let kind = lnk.get("Type").and_then(Value::as_str).unwrap_or("");
            let clean = url.split('?').next().unwrap_or("");
            let clean_lower = clean.to_ascii_lowercase();
            if kind == "GET DATA" && data_url.is_empty() && matches_layer_asset_name(clean, layer) {
                data_url = url.to_owned();
                matched_asset_name = clean.rsplit('/').next().unwrap_or("").to_owned();
            } else if kind == "GET RELATED VISUALIZATION" && clean_lower.ends_with(".png") {
                if clean_lower.ends_with("_browse_thumbnail.png") && thumb_preferred.is_none() {
                    thumb_preferred = Some(url.to_owned());
                } else if clean_lower.ends_with("_browse_low-res.png") && thumb_lowres.is_none() {
                    thumb_lowres = Some(url.to_owned());
                } else if clean_lower.ends_with("_browse.png") && thumb_full.is_none() {
                    thumb_full = Some(url.to_owned());
                }
            }
        }
    }

    if data_url.is_empty() {
        return None;
    }

    let size_bytes: Option<u64> = umm
        .pointer("/DataGranule/ArchiveAndDistributionInformation")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter().find_map(|info| {
                let name = info.get("Name").and_then(Value::as_str).unwrap_or("");
                let matched = if !matched_asset_name.is_empty() {
                    name.eq_ignore_ascii_case(&matched_asset_name)
                } else {
                    matches_layer_asset_name(name, layer)
                };
                if matched {
                    info.get("SizeInBytes").and_then(Value::as_u64)
                } else {
                    None
                }
            })
        });

    let (item_bbox, geometry) =
        insar_provider::asf::nisar_catalog::umm_spatial_polygon_and_bbox(umm, fallback_bbox);
    let orbit_dir = umm_attr_str(umm, &["ASCENDING_DESCENDING", "ORBIT_DIRECTION"]).and_then(|v| {
        let u = v.trim().to_ascii_uppercase();
        if u.starts_with("ASC") || u == "A" {
            Some("ASCENDING")
        } else if u.starts_with("DESC") || u == "D" {
            Some("DESCENDING")
        } else {
            None
        }
    });
    let pols = umm_attr_values(umm, &["POLARIZATION"]);
    let pol_joined = if layer.is_static() {
        String::new()
    } else {
        pols.join("/")
    };
    let (id_track, _) = extract_track_frame_from_id(&id);
    let track = umm_attr_str(umm, &["PATH_NUMBER", "TRACK_NUMBER", "RELATIVE_ORBIT"])
        .and_then(|s| s.parse::<u32>().ok())
        .or(id_track);
    let burst_id = umm_attr_str(umm, &["OPERA_BURST_ID"])
        .map(|s| s.trim().to_ascii_uppercase().replace('-', "_"));
    let subswath = umm_attr_str(umm, &["SUBSWATH_NAME"]).map(str::to_owned);
    let look_direction = umm_attr_str(umm, &["LOOK_DIRECTION"]).map(str::to_owned);
    let beam_mode = umm_attr_str(umm, &["BEAM_MODE"]).unwrap_or("IW").to_owned();

    let browse_url = thumb_preferred.or(thumb_lowres).or(thumb_full);
    let existing_local_path = check_out_dir.and_then(|dir| {
        let cand = canonical_opera_rtc_file_path(dir, &id, layer);
        existing_valid_science_file_bytes(&cand).map(|_| cand.to_string_lossy().to_string())
    });

    Some(json!({
        "id": id,
        "title": id,
        "short_name": layer.short_name(),
        "collection": layer.short_name(),
        "layer": layer.slug(),
        "asset_key": layer.slug(),
        "dataset_alias": layer.slug(),
        "is_static": layer.is_static(),
        "product_type": if layer.is_static() { "RTC-S1-STATIC" } else { "RTC-S1" },
        "beam_mode": beam_mode,
        "polarization": pol_joined,
        "polarizations": pols,
        "flight_direction": orbit_dir,
        "look_direction": look_direction,
        "track": track,
        "path": track,
        "relative_orbit": track,
        "frame": burst_id,
        "burst_id": burst_id,
        "subswath": subswath,
        "datetime": dt,
        "href": data_url,
        "data_url": data_url,
        "download_url": data_url,
        "browse_url": browse_url,
        "thumbnail_url": browse_url,
        "preview_url": browse_url,
        "size_bytes": size_bytes,
        "file_size": size_bytes,
        "bbox": item_bbox,
        "geometry": geometry,
        "already_downloaded": existing_local_path.is_some(),
        "local_file_path": existing_local_path,
    }))
}

fn build_opera_cmr_search_url(
    base_url: &str,
    parsed: &ParsedOperaRtcRequest,
) -> Result<String, String> {
    let mut url = reqwest::Url::parse(base_url.trim())
        .map_err(|e| format!("OPERA_RTC_INVALID_CMR_URL: {e}"))?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("short_name", parsed.layer.short_name());
        qp.append_pair("page_size", &OPERA_RTC_MAX_SEARCH_PAGE_SIZE.to_string());
        qp.append_pair("sort_key", "-start_date");
        if let Some(bbox) = parsed.bbox {
            qp.append_pair(
                "bounding_box",
                &format!("{},{},{},{}", bbox[0], bbox[1], bbox[2], bbox[3]),
            );
        }
        if !parsed.layer.is_static() {
            match (parsed.start_date.as_deref(), parsed.end_date.as_deref()) {
                (Some(s), Some(e)) => {
                    qp.append_pair("temporal", &format!("{s}T00:00:00Z,{e}T23:59:59Z"));
                }
                (Some(s), None) => {
                    qp.append_pair("temporal", &format!("{s}T00:00:00Z,"));
                }
                (None, Some(e)) => {
                    qp.append_pair("temporal", &format!(",{e}T23:59:59Z"));
                }
                (None, None) => {}
            }
        }
        if let Some(ref orbit) = parsed.orbit_direction {
            qp.append_pair(
                "attribute[]",
                &format!("string,ASCENDING_DESCENDING,{orbit}"),
            );
        }
        if let Some(track) = parsed.track {
            qp.append_pair("attribute[]", &format!("int,PATH_NUMBER,{track}"));
        }
        if let Some(pol) = parsed.layer.pol_filter() {
            qp.append_pair("attribute[]", &format!("string,POLARIZATION,{pol}"));
        }
        if let Some(ref burst) = parsed.burst_id {
            qp.append_pair("attribute[]", &format!("string,OPERA_BURST_ID,{burst}"));
        }
    }
    Ok(url.to_string())
}

fn build_opera_cmr_granule_url(
    base_url: &str,
    layer: OperaRtcLayer,
    granule_ur: &str,
) -> Result<String, String> {
    let mut url = reqwest::Url::parse(base_url.trim())
        .map_err(|e| format!("OPERA_RTC_INVALID_CMR_URL: {e}"))?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("short_name", layer.short_name());
        qp.append_pair("granule_ur", granule_ur);
        qp.append_pair("page_size", "5");
    }
    Ok(url.to_string())
}

fn fetch_cmr_umm_json(
    app_data_dir: &Path,
    url: &str,
    allow_debug_loopback: bool,
    context_tag: &str,
) -> Result<Value, String> {
    let resp = execute_ssrf_guarded_get(
        app_data_dir,
        url,
        None,
        None,
        Some(is_cmr_host),
        allow_debug_loopback,
        OPERA_RTC_SEARCH_TIMEOUT_SECS,
        context_tag,
    )?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!(
            "OPERA_RTC_CMR_HTTP_{}: NASA CMR 检索失败 (HTTP {})",
            status.as_u16(),
            status.as_u16()
        ));
    }
    read_json_response_bounded(resp, MAX_JSON_METADATA_BYTES, context_tag)
}

fn confirm_item_matches_filters(item: &Value, parsed: &ParsedOperaRtcRequest) -> bool {
    if !parsed.layer.is_static() && (parsed.start_date.is_some() || parsed.end_date.is_some()) {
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
    if let Some(ref req_burst) = parsed.burst_id {
        let ok = item
            .get("burst_id")
            .and_then(Value::as_str)
            .is_some_and(|v| v.eq_ignore_ascii_case(req_burst));
        if !ok {
            return false;
        }
    }
    if let Some(req_pol) = parsed.layer.pol_filter() {
        let ok = item
            .get("polarizations")
            .and_then(Value::as_array)
            .is_some_and(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .any(|p| p.eq_ignore_ascii_case(req_pol))
            });
        if !ok {
            return false;
        }
    }
    true
}

fn map_earthdata_download_stream_error(err: String, item_id: &str) -> String {
    let lower = err.to_ascii_lowercase();
    if lower.contains("html payload")
        || (err.contains("UNEXPECTED_CONTENT_TYPE")
            && (lower.contains("text/html") || lower.contains("application/xhtml+xml")))
    {
        return OPERA_RTC_AUTH_ERR_MSG.to_owned();
    }
    if err.starts_with("EARTHDATA_") || err.starts_with("OPERA_RTC_") || err.starts_with("SSRF_") {
        return err;
    }
    format!(
        "OPERA_RTC_INVALID_COG_STRUCTURE: 下载的 {item_id} 未通过 GeoTIFF 结构完整性校验 ({err})"
    )
}

pub(crate) fn execute_opera_rtc_query_with_hooks(
    app_data_dir: &Path,
    req: &OpenGeodataQueryRequest,
    cmr_umm_url: &str,
    allow_debug_loopback: bool,
    auth_override: Option<(&str, &str)>,
) -> Result<Value, String> {
    let parsed = validate_opera_rtc_request_pre_side_effect(app_data_dir, req)?;

    // Redline #3/#4: pre-auth local cache hit BEFORE Earthdata auth or CMR lookup
    // when explicit frozen download targets an exact granule + canonical layer file.
    if parsed.is_download {
        if let (Some(out_dir), Some(target_id)) = (
            parsed.resolved_out_dir.as_ref(),
            parsed.target_item_id.as_deref(),
        ) {
            let cand = canonical_opera_rtc_file_path(out_dir, target_id, parsed.layer);
            if let Some(existing_bytes) = existing_valid_science_file_bytes(&cand) {
                let path_str = cand.to_string_lossy().to_string();
                let mut out_json = json!({
                    "ok": true,
                    "dataset": "opera_rtc_s1",
                    "resource_id": "science.opera.rtc-s1.v1",
                    "short_name": parsed.layer.short_name(),
                    "collection": parsed.layer.short_name(),
                    "layer": parsed.layer.slug(),
                    "is_static": parsed.layer.is_static(),
                    "date_ignored_for_static": parsed.layer.is_static(),
                    "count": 0,
                    "empty_reason_zh": Value::Null,
                    "empty_reason_en": Value::Null,
                    "already_exists": true,
                    "target_item_id": target_id,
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

    let check_out_dir = parsed.resolved_out_dir.as_deref();
    let fallback_bbox = parsed.bbox.unwrap_or([-180.0, -90.0, 180.0, 90.0]);

    let mut items: Vec<Value> = Vec::new();
    let mut target_item_id_out: Option<String> = None;
    let mut downloaded_file: Option<String> = None;
    let mut downloaded_bytes: u64 = 0;
    let mut already_exists = false;

    if parsed.is_download && parsed.target_item_id.is_some() {
        let target_id = parsed
            .target_item_id
            .as_deref()
            .expect("checked target_item_id");
        let lookup_url = build_opera_cmr_granule_url(cmr_umm_url, parsed.layer, target_id)?;
        let cmr_json = fetch_cmr_umm_json(
            app_data_dir,
            &lookup_url,
            allow_debug_loopback,
            "OPERA_RTC_GRANULE_LOOKUP",
        )?;
        let entries = cmr_json
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let matched_item = entries
            .iter()
            .filter_map(|e| {
                map_umm_entry_to_opera_rtc_item(
                    e,
                    parsed.layer,
                    fallback_bbox,
                    check_out_dir,
                    allow_debug_loopback,
                )
            })
            .find(|it| it["id"].as_str() == Some(target_id))
            .ok_or_else(|| {
                format!(
                    "OPERA_RTC_TARGET_NOT_FOUND: 未在 NASA CMR 找到目标景 {target_id} 的 {} 图层 COG",
                    parsed.layer.slug()
                )
            })?;

        let data_url = matched_item["href"].as_str().unwrap_or("").to_owned();
        if !is_trusted_opera_asset_url(&data_url, allow_debug_loopback) {
            return Err(format!(
                "SSRF_REJECTED_ASSET_HOST: OPERA RTC-S1 资产链接域名不受信任 ({target_id})"
            ));
        }

        let out_dir = parsed
            .resolved_out_dir
            .as_ref()
            .ok_or_else(|| "OPERA_RTC_MISSING_OUTPUT_DIR: 缺少有效的下载保存目录".to_owned())?;
        let dest = canonical_opera_rtc_file_path(out_dir, target_id, parsed.layer);
        target_item_id_out = Some(target_id.to_owned());

        let auth = if let Some((u, p)) = auth_override {
            insar_download::TransferAuth::basic(u, p)
                .map_err(|e| format!("OPERA_RTC_AUTH_ERR: {e}"))?
        } else {
            let m = resolve_earthdata_auth_materials(OPERA_RTC_AUTH_ERR_MSG)?;
            crate::direct_download_bridge::transfer_auth_from_parts(
                m.bearer.as_deref(),
                m.basic.as_ref(),
            )?
        };
        let done =
            crate::direct_download_bridge::download_direct_validated_with_redirect_allowlist(
                crate::direct_download_bridge::DirectBridgeParams {
                    app_data_dir,
                    url: &data_url,
                    dest: &dest,
                    domain_profile: insar_download::DomainProfile::AsfEarthdata,
                    max_bytes: MAX_SCIENCE_DOWNLOAD_BYTES,
                    expected_size: None,
                    checksum: None,
                    strict_part_context: false,
                    allow_loopback: allow_debug_loopback,
                    timeout_secs: 600,
                    context_tag: &format!(
                        "OPERA_RTC_DOWNLOAD ({}/{target_id})",
                        parsed.layer.slug()
                    ),
                    host_allowlist_fn: Some(is_trusted_edl_or_science_host),
                    cancel_flag: None,
                },
                &auth,
                is_trusted_edl_redirect_host,
                |f, _| {
                    validate_science_artifact_open_file(f, "tif")
                        .map(|_| ())
                        .map_err(|err| map_earthdata_download_stream_error(err, target_id))
                },
            )
            .map_err(|err| {
                let formatted = crate::direct_download_bridge::format_direct_error(
                    &format!("OPERA_RTC_DOWNLOAD ({}/{target_id})", parsed.layer.slug()),
                    err,
                );
                map_earthdata_download_stream_error(formatted, target_id)
            })?;
        let written = done.bytes_written;

        downloaded_bytes = written;
        downloaded_file = Some(dest.to_string_lossy().to_string());
        items.push(matched_item);
    } else {
        let search_url = build_opera_cmr_search_url(cmr_umm_url, &parsed)?;
        let cmr_json = fetch_cmr_umm_json(
            app_data_dir,
            &search_url,
            allow_debug_loopback,
            "OPERA_RTC_SEARCH",
        )?;
        let entries = cmr_json
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut parsed_items: Vec<Value> = entries
            .iter()
            .filter_map(|e| {
                map_umm_entry_to_opera_rtc_item(
                    e,
                    parsed.layer,
                    fallback_bbox,
                    check_out_dir,
                    allow_debug_loopback,
                )
            })
            .collect();
        filter_open_geodata_items_by_aoi(&mut parsed_items, req.aoi_geojson.as_ref());
        parsed_items.retain(|it| confirm_item_matches_filters(it, &parsed));
        items = parsed_items;

        if parsed.is_download {
            let target_item = items.first().cloned().ok_or_else(|| {
                format!(
                    "OPERA_RTC_NO_GRANULES: 在当前条件内未检索到可下载的 {} 景",
                    parsed.layer.slug()
                )
            })?;
            let target_id = target_item["id"].as_str().unwrap_or("opera_rtc").to_owned();
            target_item_id_out = Some(target_id.clone());
            let data_url = target_item["href"].as_str().unwrap_or("").to_owned();
            if !is_trusted_opera_asset_url(&data_url, allow_debug_loopback) {
                return Err(format!(
                    "SSRF_REJECTED_ASSET_HOST: OPERA RTC-S1 资产链接域名不受信任 ({target_id})"
                ));
            }
            let out_dir = parsed
                .resolved_out_dir
                .as_ref()
                .ok_or_else(|| "OPERA_RTC_MISSING_OUTPUT_DIR: 缺少有效的下载保存目录".to_owned())?;
            let dest = canonical_opera_rtc_file_path(out_dir, &target_id, parsed.layer);
            if let Some(existing) = existing_valid_science_file_bytes(&dest) {
                already_exists = true;
                downloaded_bytes = existing;
                downloaded_file = Some(dest.to_string_lossy().to_string());
            } else {
                let auth = if let Some((u, p)) = auth_override {
                    insar_download::TransferAuth::basic(u, p)
                        .map_err(|e| format!("OPERA_RTC_AUTH_ERR: {e}"))?
                } else {
                    let m = resolve_earthdata_auth_materials(OPERA_RTC_AUTH_ERR_MSG)?;
                    crate::direct_download_bridge::transfer_auth_from_parts(
                        m.bearer.as_deref(),
                        m.basic.as_ref(),
                    )?
                };
                let done = crate::direct_download_bridge::download_direct_validated_with_redirect_allowlist(
                    crate::direct_download_bridge::DirectBridgeParams {
                        app_data_dir,
                        url: &data_url,
                        dest: &dest,
                        domain_profile: insar_download::DomainProfile::AsfEarthdata,
                        max_bytes: MAX_SCIENCE_DOWNLOAD_BYTES,
                        expected_size: None,
                        checksum: None,
                        strict_part_context: false,
                        allow_loopback: allow_debug_loopback,
                        timeout_secs: 600,
                        context_tag: &format!(
                            "OPERA_RTC_DOWNLOAD ({}/{target_id})",
                            parsed.layer.slug()
                        ),
                        host_allowlist_fn: Some(is_trusted_edl_or_science_host),
                        cancel_flag: None,
                    },
                    &auth,
                    is_trusted_edl_redirect_host,
                    |f, _| {
                        validate_science_artifact_open_file(f, "tif")
                            .map(|_| ())
                            .map_err(|err| map_earthdata_download_stream_error(err, &target_id))
                    },
                )
                .map_err(|err| {
                    let formatted = crate::direct_download_bridge::format_direct_error(
                        &format!("OPERA_RTC_DOWNLOAD ({}/{target_id})", parsed.layer.slug()),
                        err,
                    );
                    map_earthdata_download_stream_error(formatted, &target_id)
                })?;
                let written = done.bytes_written;
                downloaded_bytes = written;
                downloaded_file = Some(dest.to_string_lossy().to_string());
            }
        }
    }

    let (empty_reason_zh, empty_reason_en) = if items.is_empty() && downloaded_file.is_none() {
        (
            Some(format!(
                "当前研究区与筛选条件下暂无 NASA CMR OPERA RTC-S1 ({}) 公开景。",
                parsed.layer.slug()
            )),
            Some(format!(
                "No public NASA CMR OPERA RTC-S1 ({}) granules matched the current region and filter criteria.",
                parsed.layer.slug()
            )),
        )
    } else {
        (None, None)
    };

    let mut out_json = json!({
        "ok": true,
        "dataset": "opera_rtc_s1",
        "resource_id": "science.opera.rtc-s1.v1",
        "short_name": parsed.layer.short_name(),
        "collection": parsed.layer.short_name(),
        "layer": parsed.layer.slug(),
        "is_static": parsed.layer.is_static(),
        "date_ignored_for_static": parsed.layer.is_static(),
        "count": items.len(),
        "empty_reason_zh": empty_reason_zh,
        "empty_reason_en": empty_reason_en,
        "already_exists": already_exists,
        "target_item_id": target_item_id_out,
        "downloaded_file": downloaded_file,
        "downloaded_path": downloaded_file,
        "downloaded_bytes": downloaded_bytes,
        "items": items,
    });
    if let Some(ref dl_s) = downloaded_file {
        attach_raster_preview_fields(&mut out_json, Path::new(dl_s));
    }
    Ok(out_json)
}

pub(crate) fn execute_opera_rtc_query(
    app_data_dir: &Path,
    req: &OpenGeodataQueryRequest,
) -> Result<Value, String> {
    execute_opera_rtc_query_with_hooks(app_data_dir, req, OPERA_RTC_CMR_UMM_URL, false, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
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
                "eostage_opera_rtc_test_{}_{}",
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

    #[derive(Clone)]
    struct RecordedReq {
        method: String,
        target: String,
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
                loop {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&tmp[..n]);
                    if raw.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let hdr_txt = String::from_utf8_lossy(&raw);
                let req_line = hdr_txt.lines().next().unwrap_or("");
                let mut parts = req_line.split_whitespace();
                let method = parts.next().unwrap_or("").to_owned();
                let target = parts.next().unwrap_or("").to_owned();
                let rec = RecordedReq { method, target };
                recorded_bg.lock().unwrap().push(rec.clone());
                let rep = handler(&rec, idx);
                let reason = match rep.status {
                    200 => "OK",
                    401 => "Unauthorized",
                    404 => "Not Found",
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
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("crop".into()),
                bbox: Some([-122.6, 37.4, -121.8, 38.0]),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("subset".into()),
                bbox: Some([-122.6, 37.4, -121.8, 38.0]),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("search".into()),
                bbox: Some([170.0, 10.0, -170.0, 20.0]), // antimeridian invalid
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                bbox: Some([-122.6, 37.4, -121.8, 38.0]),
                keyword: Some("layer:BOGUS_LAYER|search".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                bbox: Some([-122.6, 37.4, -121.8, 38.0]),
                keyword: Some("track:0|search".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                bbox: Some([-122.6, 37.4, -121.8, 38.0]),
                keyword: Some("track:176|search".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                bbox: Some([-122.6, 37.4, -121.8, 38.0]),
                keyword: Some("frame:T137_292342_IW1&evil=1|search".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                bbox: Some([-122.6, 37.4, -121.8, 38.0]),
                start_date: Some("2025-05-01".into()),
                end_date: Some("2025-01-01".into()),
                output_path: Some(never_created_out.to_string_lossy().into_owned()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("download".into()),
                bbox: Some([-122.6, 37.4, -121.8, 38.0]),
                osm_tag: Some("../bad_granule".into()),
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
                "must create zero directories/files on rejection for {:?}",
                req.tool_name
            );
        }
    }

    #[test]
    fn search_and_frozen_download_handle_dual_pol_static_suffix_collision_cache_hit_and_errors() {
        let tmp = TempDir::new().unwrap();
        let app_dir = tmp.path().join("app");
        let out_dir = tmp.path().join("out");
        fs::create_dir_all(&app_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();

        let valid_tif = minimal_valid_tiff_bytes();
        let mode = Arc::new(Mutex::new("normal".to_owned()));
        let mode_srv = mode.clone();
        let valid_tif_srv = valid_tif.clone();

        let port_holder = Arc::new(Mutex::new(String::new()));
        let port_srv = port_holder.clone();
        let (base_url, recorded) = spawn_loopback_server(move |req, _idx| {
            let cur_mode = mode_srv.lock().unwrap().clone();
            let port = port_srv.lock().unwrap().clone();
            if req.target.starts_with("/cmr") {
                if req.target.contains("STATIC") {
                    assert!(
                        !req.target.contains("temporal="),
                        "STATIC layer search must omit temporal param: {}",
                        req.target
                    );
                    assert!(
                        !req.target.contains("POLARIZATION"),
                        "STATIC layer search must omit POLARIZATION filter: {}",
                        req.target
                    );
                    let body = serde_json::to_string(&json!({
                        "items": [{
                            "meta": { "native-id": "OPERA_STATIC_G1" },
                            "umm": {
                                "GranuleUR": "OPERA_STATIC_G1",
                                "TemporalExtent": { "SingleDateTime": "2014-04-03T00:00:00Z" },
                                "SpatialExtent": {
                                    "HorizontalSpatialDomain": {
                                        "Geometry": {
                                            "GPolygons": [{
                                                "Boundary": {
                                                    "Points": [
                                                        { "Longitude": -122.4, "Latitude": 37.5 },
                                                        { "Longitude": -122.0, "Latitude": 37.5 },
                                                        { "Longitude": -122.0, "Latitude": 37.8 },
                                                        { "Longitude": -122.4, "Latitude": 37.8 },
                                                        { "Longitude": -122.4, "Latitude": 37.5 }
                                                    ]
                                                }
                                            }]
                                        }
                                    }
                                },
                                "AdditionalAttributes": [
                                    { "Name": "ASCENDING_DESCENDING", "Values": ["ASCENDING"] },
                                    { "Name": "PATH_NUMBER", "Values": ["137"] },
                                    { "Name": "POLARIZATION", "Values": ["VV"] },
                                    { "Name": "OPERA_BURST_ID", "Values": ["T137_292342_IW1"] }
                                ],
                                "RelatedUrls": [
                                    {
                                        "Type": "GET DATA",
                                        "URL": "http://127.0.0.1:__PORT__/OPERA_STATIC_G1_local_incidence_angle.tif"
                                    },
                                    {
                                        "Type": "GET DATA",
                                        "URL": "http://127.0.0.1:__PORT__/OPERA_STATIC_G1_incidence_angle.tif"
                                    }
                                ],
                                "DataGranule": {
                                    "ArchiveAndDistributionInformation": [
                                        { "Name": "OPERA_STATIC_G1_local_incidence_angle.tif", "SizeInBytes": 123456 },
                                        { "Name": "OPERA_STATIC_G1_incidence_angle.tif", "SizeInBytes": 654321 }
                                    ]
                                }
                            }
                        }]
                    }))
                    .unwrap()
                    .replace("__PORT__", &port)
                    .into_bytes();
                    return LoopbackReply {
                        status: 200,
                        headers: vec![("Content-Type".into(), "application/json".into())],
                        body,
                    };
                }

                let body = serde_json::to_string(&json!({
                    "items": [{
                        "meta": { "native-id": "OPERA_DYN_G1" },
                        "umm": {
                            "GranuleUR": "OPERA_DYN_G1",
                            "TemporalExtent": {
                                "RangeDateTime": {
                                    "BeginningDateTime": "2025-11-30T01:58:56Z"
                                }
                            },
                            "SpatialExtent": {
                                "HorizontalSpatialDomain": {
                                    "Geometry": {
                                        "GPolygons": [{
                                            "Boundary": {
                                                "Points": [
                                                    { "Longitude": -122.4, "Latitude": 37.5 },
                                                    { "Longitude": -122.0, "Latitude": 37.5 },
                                                    { "Longitude": -122.0, "Latitude": 37.8 },
                                                    { "Longitude": -122.4, "Latitude": 37.8 },
                                                    { "Longitude": -122.4, "Latitude": 37.5 }
                                                ]
                                            }
                                        }]
                                    }
                                }
                            },
                            "AdditionalAttributes": [
                                { "Name": "ASCENDING_DESCENDING", "Values": ["ASCENDING"] },
                                { "Name": "PATH_NUMBER", "Values": ["137"] },
                                { "Name": "POLARIZATION", "Values": ["VV", "VH"] },
                                { "Name": "OPERA_BURST_ID", "Values": ["T137_292342_IW1"] }
                            ],
                            "RelatedUrls": [
                                {
                                    "Type": "GET DATA",
                                    "URL": "http://127.0.0.1:__PORT__/OPERA_DYN_G1_VV.tif"
                                },
                                {
                                    "Type": "GET DATA",
                                    "URL": "http://127.0.0.1:__PORT__/OPERA_DYN_G1_VH.tif"
                                },
                                {
                                    "Type": "GET RELATED VISUALIZATION",
                                    "URL": "http://127.0.0.1:__PORT__/OPERA_DYN_G1_BROWSE_thumbnail.png"
                                }
                            ],
                            "DataGranule": {
                                "ArchiveAndDistributionInformation": [
                                    { "Name": "OPERA_DYN_G1_VV.tif", "SizeInBytes": 7777 },
                                    { "Name": "OPERA_DYN_G1_VH.tif", "SizeInBytes": 8888 }
                                ]
                            }
                        }
                    }]
                }))
                .unwrap()
                .replace("__PORT__", &port)
                .into_bytes();
                return LoopbackReply {
                    status: 200,
                    headers: vec![("Content-Type".into(), "application/json".into())],
                    body,
                };
            }

            if cur_mode == "html_login" {
                return LoopbackReply {
                    status: 200,
                    headers: vec![("Content-Type".into(), "text/html".into())],
                    body: b"<html>Login</html>".to_vec(),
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
        let cmr_endpoint = format!("{base_url}/cmr");

        // 1. Dual-pol ["VV", "VH"] must match layer:VH (Values[1]!), track:137, normalized burst
        let vh_res = execute_opera_rtc_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("search".into()),
                bbox: Some([-122.5, 37.4, -121.9, 37.9]),
                keyword: Some(
                    "2025-11-01..2025-12-01|layer:VH|ascending|track:137|frame:T137-292342-IW1|search"
                        .into(),
                ),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &cmr_endpoint,
            true,
            Some(("u", "p")),
        )
        .unwrap();
        let vh_items = vh_res["items"].as_array().unwrap();
        assert_eq!(vh_items.len(), 1);
        assert_eq!(vh_items[0]["layer"], "VH");
        assert_eq!(vh_items[0]["size_bytes"], 8888);
        assert!(vh_items[0]["href"].as_str().unwrap().ends_with("_VH.tif"));

        // 2. STATIC_INCIDENCE must NOT match _local_incidence_angle.tif
        let static_res = execute_opera_rtc_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("search".into()),
                bbox: Some([-122.5, 37.4, -121.9, 37.9]),
                keyword: Some("2025-11-01..2025-12-01|layer:STATIC_INCIDENCE|search".into()),
                ..Default::default()
            },
            &cmr_endpoint,
            true,
            Some(("u", "p")),
        )
        .unwrap();
        let st_items = static_res["items"].as_array().unwrap();
        assert_eq!(st_items.len(), 1);
        assert_eq!(st_items[0]["size_bytes"], 654321);
        assert!(st_items[0]["href"]
            .as_str()
            .unwrap()
            .ends_with("/OPERA_STATIC_G1_incidence_angle.tif"));

        // 3. Frozen download of VH succeeds atomically & binds canonical filename OPERA_DYN_G1__VH.tif
        let dl_vh = execute_opera_rtc_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("download".into()),
                code: Some("VH".into()),
                osm_tag: Some("OPERA_DYN_G1".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &cmr_endpoint,
            true,
            Some(("u", "p")),
        )
        .unwrap();
        assert_eq!(dl_vh["already_exists"], false);
        assert_eq!(dl_vh["downloaded_bytes"], valid_tif.len() as u64);
        assert!(out_dir.join("OPERA_DYN_G1__VH.tif").is_file());

        // 4. Same granule_ur with layer VV does NOT false-reuse VH file
        let dl_vv = execute_opera_rtc_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("download".into()),
                code: Some("VV".into()),
                osm_tag: Some("OPERA_DYN_G1".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &cmr_endpoint,
            true,
            Some(("u", "p")),
        )
        .unwrap();
        assert_eq!(dl_vv["already_exists"], false);
        assert!(out_dir.join("OPERA_DYN_G1__VV.tif").is_file());

        // 5. Re-downloading VH hits pre-auth cache with ZERO CMR or HTTP requests
        let raw_before = recorded.lock().unwrap().len();
        assert!(recorded.lock().unwrap().iter().all(|r| r.method == "GET"));
        let cache_vh = execute_opera_rtc_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("download".into()),
                code: Some("VH".into()),
                osm_tag: Some("OPERA_DYN_G1".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &cmr_endpoint,
            true,
            None,
        )
        .unwrap();
        assert_eq!(cache_vh["already_exists"], true);
        assert_eq!(recorded.lock().unwrap().len(), raw_before);

        // 6. HTML login page -> EARTHDATA_AUTH_REQUIRED
        *mode.lock().unwrap() = "html_login".to_owned();
        let html_err = execute_opera_rtc_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("download".into()),
                code: Some("STATIC_INCIDENCE".into()),
                osm_tag: Some("OPERA_STATIC_G1".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &cmr_endpoint,
            true,
            Some(("u", "p")),
        )
        .unwrap_err();
        assert!(html_err.contains("EARTHDATA_AUTH_REQUIRED"), "{html_err}");

        // 7. Truncated TIFF -> OPERA_RTC_INVALID_COG_STRUCTURE and no corrupted file left on disk
        *mode.lock().unwrap() = "truncated_tif".to_owned();
        let tif_err = execute_opera_rtc_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("download".into()),
                code: Some("STATIC_INCIDENCE".into()),
                osm_tag: Some("OPERA_STATIC_G1".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &cmr_endpoint,
            true,
            Some(("u", "p")),
        )
        .unwrap_err();
        assert!(
            tif_err.contains("OPERA_RTC_INVALID_COG_STRUCTURE"),
            "{tif_err}"
        );
        assert!(!out_dir
            .join("OPERA_STATIC_G1__STATIC_INCIDENCE.tif")
            .exists());

        // 8. Hop-0 rejects CloudFront initial links, while redirect hops permit CloudFront subdomains
        //    (matching EARTHDATA_REDIRECT_ALLOWLIST_DOMAINS) and reject bare domain or unrelated hosts
        assert!(!is_trusted_edl_or_science_host(
            "d1bctmng8vmwga.cloudfront.net"
        ));
        assert!(!is_trusted_edl_or_science_host(
            "d24c78m3es2lu9.cloudfront.net"
        ));
        assert!(!is_trusted_edl_or_science_host(
            "d1bctmng8vmwga.cloudfront.net"
        ));
        assert!(is_trusted_edl_redirect_host(
            "d1bctmng8vmwga.cloudfront.net"
        ));
        assert!(is_trusted_edl_redirect_host(
            "d24c78m3es2lu9.cloudfront.net"
        ));
        assert!(!is_trusted_edl_redirect_host("cloudfront.net"));
        assert!(!is_trusted_edl_redirect_host("evil.example.com"));

        // 9. One-sided date bounds (start-only and end-only) are forwarded to CMR AND enforced locally
        //    on both search and non-granule-id download (never silently dropped).
        let rec_before_onesided = recorded.lock().unwrap().len();
        let end_only_search = execute_opera_rtc_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("search".into()),
                bbox: Some([-122.5, 37.4, -121.9, 37.9]),
                end_date: Some("2020-12-31".into()),
                keyword: Some("layer:VV|search".into()),
                ..Default::default()
            },
            &cmr_endpoint,
            true,
            Some(("u", "p")),
        )
        .unwrap();
        let end_only_target = recorded.lock().unwrap()[rec_before_onesided].target.clone();
        assert!(
            end_only_target.contains("temporal=%2C2020-12-31T23%3A59%3A59Z"),
            "end-only CMR request must send open-start temporal: {end_only_target}"
        );
        // Mock item is 2025-11-30, so local date filter excludes it cleanly
        assert_eq!(end_only_search["items"].as_array().unwrap().len(), 0);

        let end_only_dl_err = execute_opera_rtc_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("download".into()),
                bbox: Some([-122.5, 37.4, -121.9, 37.9]),
                end_date: Some("2020-12-31".into()),
                keyword: Some("layer:VV|download".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &cmr_endpoint,
            true,
            Some(("u", "p")),
        )
        .unwrap_err();
        assert!(
            end_only_dl_err.contains("OPERA_RTC_NO_GRANULES"),
            "{end_only_dl_err}"
        );

        let rec_before_start_only = recorded.lock().unwrap().len();
        let start_only_search = execute_opera_rtc_query_with_hooks(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("search".into()),
                bbox: Some([-122.5, 37.4, -121.9, 37.9]),
                start_date: Some("2025-01-01".into()),
                keyword: Some("layer:VV|search".into()),
                ..Default::default()
            },
            &cmr_endpoint,
            true,
            Some(("u", "p")),
        )
        .unwrap();
        let start_only_target = recorded.lock().unwrap()[rec_before_start_only]
            .target
            .clone();
        assert!(
            start_only_target.contains("temporal=2025-01-01T00%3A00%3A00Z%2C"),
            "start-only CMR request must send open-end temporal: {start_only_target}"
        );
        assert_eq!(start_only_search["items"].as_array().unwrap().len(), 1);

        // 10. Signed query/fragment/userinfo redaction on failed Earthdata download requests
        let redacted_s3 = sanitize_url_without_query(
            "https://user:pass@d1.cloudfront.net/file.tif?X-Amz-Signature=topsecret&X-Amz-Credential=cred&X-Amz-Security-Token=tok&Signature=cf_sig&Policy=cf_pol&Key-Pair-Id=K123#frag",
        );
        assert_eq!(redacted_s3, "https://d1.cloudfront.net/file.tif");
        assert_eq!(
            sanitize_url_without_query("not a url/file.tif?Signature=cf_sig#frag"),
            "not a url/file.tif"
        );

        let closed_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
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
        let auth_materials = EarthdataAuthMaterials {
            bearer: Some("bearer_secret".into()),
            basic: None,
        };
        let signed_err = execute_edl_manual_get_with_loopback(
            &closed_app_dir,
            &format!(
                "http://127.0.0.1:{closed_port}/secret.tif?X-Amz-Signature=topsecret&Policy=abc&Signature=xyz&Key-Pair-Id=K123#frag"
            ),
            &auth_materials,
            "OPERA_RTC_AUTH_REQUIRED",
            true,
        )
        .unwrap_err();
        assert!(
            signed_err.starts_with("EARTHDATA_DOWNLOAD_REQUEST_FAILED ("),
            "unexpected error variant: {signed_err}"
        );
        let ssrf_signed_err = execute_edl_manual_get(
            &app_dir,
            "http://127.0.0.1:8080/secret.tif?X-Amz-Signature=topsecret&Policy=abc&Signature=xyz&Key-Pair-Id=K123#frag",
            &auth_materials,
            "OPERA_RTC_AUTH_REQUIRED",
        )
        .unwrap_err();
        assert!(
            ssrf_signed_err.starts_with("SSRF_REJECTED_NON_HTTPS_URL:"),
            "unexpected SSRF error variant: {ssrf_signed_err}"
        );
        for err_msg in [&signed_err, &ssrf_signed_err] {
            for leaked in [
                "topsecret",
                "X-Amz-Signature",
                "Policy=",
                "Signature=",
                "Key-Pair-Id",
                "#frag",
                "bearer_secret",
            ] {
                assert!(
                    !err_msg.contains(leaked),
                    "error leaked sensitive URL token `{leaked}`: {err_msg}"
                );
            }
        }
    }

    #[test]
    #[ignore = "requires EOSTAGE_OPERA_RTC_LIVE_VERIFY=1; live NASA CMR search and Earthdata COG download verification"]
    fn live_opera_rtc_s1_search_and_cog_download() {
        if std::env::var("EOSTAGE_OPERA_RTC_LIVE_VERIFY").as_deref() != Ok("1") {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let app_dir = tmp.path().join("app");
        fs::create_dir_all(&app_dir).unwrap();
        let out_dir = std::env::var_os("EOSTAGE_OPERA_RTC_LIVE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| tmp.path().join("out"));
        fs::create_dir_all(&out_dir).unwrap();

        let sf_bbox = [-122.5, 37.4, -121.9, 37.9];

        // 1. Live CMR search on dynamic VV, VH, and MASK
        let dyn_vv = execute_opera_rtc_query(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("search".into()),
                bbox: Some(sf_bbox),
                keyword: Some("2025-10-01..2025-12-31|layer:VV|search".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .expect("live OPERA RTC-S1 VV search");
        let vv_items = dyn_vv["items"].as_array().unwrap();
        assert!(!vv_items.is_empty(), "expected live OPERA RTC-S1 VV scenes");
        eprintln!(
            "LIVE_OPERA_RTC_SEARCH layer=VV count={} sample_id={} track={} orbit={} size={}",
            vv_items.len(),
            vv_items[0]["id"].as_str().unwrap_or("-"),
            vv_items[0]["track"].as_u64().unwrap_or(0),
            vv_items[0]["flight_direction"].as_str().unwrap_or("-"),
            vv_items[0]["size_bytes"].as_u64().unwrap_or(0)
        );

        let dyn_vh = execute_opera_rtc_query(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("search".into()),
                bbox: Some(sf_bbox),
                keyword: Some("2025-10-01..2025-12-31|layer:VH|search".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .expect("live OPERA RTC-S1 VH search");
        let vh_items = dyn_vh["items"].as_array().unwrap();
        assert!(!vh_items.is_empty(), "expected live OPERA RTC-S1 VH scenes");
        eprintln!(
            "LIVE_OPERA_RTC_SEARCH layer=VH count={} sample_id={} pol={}",
            vh_items.len(),
            vh_items[0]["id"].as_str().unwrap_or("-"),
            vh_items[0]["polarization"].as_str().unwrap_or("-"),
        );

        let dyn_mask = execute_opera_rtc_query(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("search".into()),
                bbox: Some(sf_bbox),
                keyword: Some("2025-10-01..2025-12-31|layer:MASK|search".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .expect("live OPERA RTC-S1 MASK search");
        let mask_items = dyn_mask["items"].as_array().unwrap();
        assert!(
            !mask_items.is_empty(),
            "expected live OPERA RTC-S1 MASK scenes"
        );
        let dyn_mask_id = mask_items[0]["id"].as_str().unwrap().to_owned();

        // 2. Live CMR search on STATIC_LOCAL_INCIDENCE and STATIC_INCIDENCE and STATIC_MASK
        let st_lia = execute_opera_rtc_query(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("search".into()),
                bbox: Some(sf_bbox),
                keyword: Some("2025-10-01..2025-12-31|layer:STATIC_LOCAL_INCIDENCE|search".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .expect("live OPERA RTC-S1 STATIC_LOCAL_INCIDENCE search");
        let lia_items = st_lia["items"].as_array().unwrap();
        assert!(
            !lia_items.is_empty(),
            "expected live STATIC_LOCAL_INCIDENCE scenes"
        );

        let st_inc = execute_opera_rtc_query(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("search".into()),
                bbox: Some(sf_bbox),
                keyword: Some("2025-10-01..2025-12-31|layer:STATIC_INCIDENCE|search".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .expect("live OPERA RTC-S1 STATIC_INCIDENCE search");
        let inc_items = st_inc["items"].as_array().unwrap();
        assert!(
            !inc_items.is_empty(),
            "expected live STATIC_INCIDENCE scenes"
        );
        assert!(inc_items[0]["href"]
            .as_str()
            .unwrap()
            .ends_with("_incidence_angle.tif"));
        assert!(!inc_items[0]["href"]
            .as_str()
            .unwrap()
            .ends_with("_local_incidence_angle.tif"));

        let st_mask = execute_opera_rtc_query(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("search".into()),
                bbox: Some(sf_bbox),
                keyword: Some("2025-10-01..2025-12-31|layer:STATIC_MASK|search".into()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .expect("live OPERA RTC-S1 STATIC_MASK search");
        let st_mask_items = st_mask["items"].as_array().unwrap();
        assert!(
            !st_mask_items.is_empty(),
            "expected live STATIC_MASK scenes"
        );
        let st_mask_id = st_mask_items[0]["id"].as_str().unwrap().to_owned();
        eprintln!(
            "LIVE_OPERA_RTC_STATIC count_lia={} count_inc={} count_mask={} sample_static_id={}",
            lia_items.len(),
            inc_items.len(),
            st_mask_items.len(),
            st_mask_id
        );

        // 3. Real Earthdata authenticated download of dynamic MASK (~50 KB COG) + static MASK (~30 KB COG)
        let dyn_dl = execute_opera_rtc_query(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("download".into()),
                code: Some("MASK".into()),
                osm_tag: Some(dyn_mask_id.clone()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .expect("live dynamic MASK COG download");
        assert_eq!(dyn_dl["already_exists"], false);
        let dyn_bytes = dyn_dl["downloaded_bytes"].as_u64().unwrap_or(0);
        assert!(dyn_bytes > 0);
        let dyn_path = PathBuf::from(dyn_dl["downloaded_file"].as_str().unwrap());
        assert!(dyn_path.is_file());
        eprintln!("LIVE_OPERA_RTC_DL_DYNAMIC bytes={dyn_bytes}");

        let st_dl = execute_opera_rtc_query(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("download".into()),
                code: Some("STATIC_MASK".into()),
                osm_tag: Some(st_mask_id.clone()),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .expect("live static MASK COG download");
        assert_eq!(st_dl["already_exists"], false);
        let st_bytes = st_dl["downloaded_bytes"].as_u64().unwrap_or(0);
        assert!(st_bytes > 0);
        let st_path = PathBuf::from(st_dl["downloaded_file"].as_str().unwrap());
        assert!(st_path.is_file());
        eprintln!("LIVE_OPERA_RTC_DL_STATIC bytes={st_bytes}");

        // 4. Re-downloading dynamic MASK hits pre-auth cache immediately
        let cache_dl = execute_opera_rtc_query(
            &app_dir,
            &OpenGeodataQueryRequest {
                dataset: "opera_rtc_s1".into(),
                tool_name: Some("download".into()),
                code: Some("MASK".into()),
                osm_tag: Some(dyn_mask_id),
                output_path: Some(out_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .expect("cache hit dynamic MASK");
        assert_eq!(cache_dl["already_exists"], true);
        assert_eq!(
            cache_dl["downloaded_bytes"].as_u64().unwrap_or(0),
            dyn_bytes
        );

        let _ = fs::remove_file(&dyn_path);
        let _ = fs::remove_file(&st_path);
    }
}
