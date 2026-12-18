//! GEM Global Active Faults Database (GAF-DB) GeoJSON discovery & vector delivery.
//!
//! Source: GEM Foundation `gem-global-active-faults` harmonized GeoJSON (CC BY-SA 4.0, public, zero account).
//! Provides active fault traces (`LineString` / `MultiLineString`) with slip type, slip rate, dip/rake,
//! and catalog provenance as ground tectonic context alongside earthquakes, GNSS, and InSAR footprints.

use super::*;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};

pub(crate) const GEM_ACTIVE_FAULTS_DEFAULT_URL: &str =
    "https://raw.githubusercontent.com/GEMScienceTools/gem-global-active-faults/master/geojson/gem_active_faults_harmonized.geojson";
const GEM_ACTIVE_FAULTS_ALLOWED_PATH_PREFIX: &str = "/GEMScienceTools/gem-global-active-faults/";
const GEM_ACTIVE_FAULTS_CACHE_TTL_SECS: u64 = 7 * 86_400;
const GEM_ACTIVE_FAULTS_MAX_BYTES: u64 = 32 * 1024 * 1024;
const GEM_ACTIVE_FAULTS_TIMEOUT_SECS: u64 = 60;
const GEM_ACTIVE_FAULTS_DEFAULT_LIMIT: usize = 100;
const GEM_ACTIVE_FAULTS_MAX_LIMIT: usize = 500;
const GEM_ACTIVE_FAULTS_MAX_SLIP_RATE: f64 = 500.0;
const GEM_ACTIVE_FAULTS_ATTRIBUTION: &str =
    "GEM Global Active Faults Database (GAF-DB), CC BY-SA 4.0";

const EXACT_GAF_SLIP_TYPES: &[&str] = &[
    "Normal",
    "Reverse",
    "Spreading_Ridge",
    "Subduction_Thrust",
    "Dextral",
    "Sinistral",
    "Strike-Slip",
    "Dextral_Transform",
    "Sinistral_Transform",
    "Reverse-Strike-Slip",
    "Anticline",
    "Dextral-Reverse",
    "Dextral-Normal",
    "Sinistral-Reverse",
    "Sinistral-Normal",
    "Reverse-Dextral",
    "Normal-Dextral",
    "Reverse-Sinistral",
    "Normal-Sinistral",
    "Syncline",
    "Normal-Strike-Slip",
    "Dextral-Oblique",
    "Blind Thrust",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GemSlipTypeFilter {
    All,
    Reverse,
    Normal,
    StrikeSlip,
    Subduction,
    Spreading,
    Exact(String),
}

impl GemSlipTypeFilter {
    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("ALL") {
            return Ok(Self::All);
        }
        let lower = trimmed.to_ascii_lowercase();
        match lower.as_str() {
            "reverse" => return Ok(Self::Reverse),
            "normal" => return Ok(Self::Normal),
            "strike-slip" | "strikeslip" | "strike_slip" => return Ok(Self::StrikeSlip),
            "subduction" => return Ok(Self::Subduction),
            "spreading" => return Ok(Self::Spreading),
            _ => {}
        }
        if let Some(canonical) = EXACT_GAF_SLIP_TYPES
            .iter()
            .find(|v| v.eq_ignore_ascii_case(trimmed))
        {
            return Ok(Self::Exact((*canonical).to_owned()));
        }
        Err(format!(
            "GEM_ACTIVE_FAULTS_INVALID_SLIP_TYPE: 不支持的断层滑动类型 '{trimmed}'（支持 ALL / Reverse / Normal / Strike-Slip / Subduction / Spreading 或标准 GEM slip_type）"
        ))
    }

    pub(crate) fn canonical_label(&self) -> String {
        match self {
            Self::All => "ALL".to_owned(),
            Self::Reverse => "Reverse".to_owned(),
            Self::Normal => "Normal".to_owned(),
            Self::StrikeSlip => "Strike-Slip".to_owned(),
            Self::Subduction => "Subduction".to_owned(),
            Self::Spreading => "Spreading".to_owned(),
            Self::Exact(s) => s.clone(),
        }
    }

    pub(crate) fn matches(&self, feature_slip_type: Option<&str>) -> bool {
        let Some(raw) = feature_slip_type.map(str::trim).filter(|s| !s.is_empty()) else {
            return matches!(self, Self::All);
        };
        let lower = raw.to_ascii_lowercase();
        match self {
            Self::All => true,
            Self::Reverse => {
                lower.contains("reverse")
                    || lower == "subduction_thrust"
                    || lower == "blind thrust"
                    || lower == "anticline"
            }
            Self::Normal => lower.contains("normal"),
            Self::StrikeSlip => {
                lower.contains("strike-slip")
                    || lower.contains("dextral")
                    || lower.contains("sinistral")
                    || lower.contains("transform")
            }
            Self::Subduction => lower == "subduction_thrust" || lower.contains("subduction"),
            Self::Spreading => lower == "spreading_ridge" || lower.contains("spreading"),
            Self::Exact(target) => raw.eq_ignore_ascii_case(target),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct GemActiveFaultsQuerySpec {
    pub bbox: [f64; 4],
    pub slip_type: GemSlipTypeFilter,
    pub min_slip_rate: Option<f64>,
    pub text_query: Option<String>,
    pub catalog_query: Option<String>,
    pub limit: usize,
    pub is_download: bool,
    pub target_fault_id: Option<String>,
}

pub(crate) fn is_trusted_gem_active_faults_host(host: &str) -> bool {
    host.trim()
        .eq_ignore_ascii_case("raw.githubusercontent.com")
}

pub(crate) fn validate_gem_active_faults_url(
    app_data_dir: &Path,
    raw_url: &str,
    allow_debug_loopback: bool,
) -> Result<reqwest::Url, String> {
    let trimmed = raw_url.trim();
    let parsed = reqwest::Url::parse(trimmed).map_err(|e| {
        format!(
            "GEM_ACTIVE_FAULTS_INVALID_URL ({}): {e}",
            redact_tile_url_secrets(trimmed)
        )
    })?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("GEM_ACTIVE_FAULTS_UNSAFE_URL: URL 不允许携带内嵌凭据".to_owned());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "GEM_ACTIVE_FAULTS_INVALID_URL: 缺少主机名".to_owned())?;
    let is_loopback_override =
        allow_debug_loopback && is_configured_debug_loopback_url(app_data_dir, trimmed);
    if !is_loopback_override {
        if parsed.scheme() != "https" {
            return Err("GEM_ACTIVE_FAULTS_UNSAFE_URL: 仅允许 HTTPS 访问 GEM 官方仓库".to_owned());
        }
        if parsed.port().is_some() {
            return Err("GEM_ACTIVE_FAULTS_UNSAFE_URL: 非标准端口不受信任".to_owned());
        }
        if !is_trusted_gem_active_faults_host(host) {
            return Err(format!(
                "GEM_ACTIVE_FAULTS_UNTRUSTED_HOST: 主机 {host} 不在 GEM 官方白名单内"
            ));
        }
    }
    let path = parsed.path();
    let path_lc = path.to_ascii_lowercase();
    if path_lc.contains("..") || path_lc.contains("%2e") || path_lc.contains('\\') {
        return Err("GEM_ACTIVE_FAULTS_UNSAFE_PATH: 路径包含非法目录穿越片段".to_owned());
    }
    if !path.starts_with(GEM_ACTIVE_FAULTS_ALLOWED_PATH_PREFIX) {
        return Err(format!(
            "GEM_ACTIVE_FAULTS_UNTRUSTED_PATH: 路径 {path} 超出 GEM GAF-DB 仓库前缀"
        ));
    }
    Ok(parsed)
}

fn validate_target_fault_id(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if trimmed.len() > 160
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!(
            "GEM_ACTIVE_FAULTS_INVALID_TARGET_ID: 断层目标 ID 非法 '{trimmed}'"
        ));
    }
    Ok(Some(trimmed.to_owned()))
}

fn validate_text_filter_value(raw: &str, token: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 120 || trimmed.chars().any(|c| c.is_control()) {
        return Err(format!(
            "GEM_ACTIVE_FAULTS_INVALID_FILTER: 筛选条件格式无效 '{token}'"
        ));
    }
    Ok(trimmed.to_owned())
}

pub(crate) fn validate_gem_active_faults_request_stateless(
    req: &OpenGeodataQueryRequest,
) -> Result<GemActiveFaultsQuerySpec, String> {
    validate_supported_tool_name(req, &["search", "preview", "download"], "gem_active_faults")?;
    let raw_bbox = req.bbox.ok_or_else(|| {
        "MISSING_BBOX: gem_active_faults 需要 bbox=[west, south, east, north]".to_owned()
    })?;
    let bbox = validate_wgs84_bbox(raw_bbox)?;

    if let Some(raw_out) = req
        .output_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let p = Path::new(raw_out);
        let has_parent = p
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir));
        if !p.is_absolute() || has_parent {
            return Err(
                "GEM_ACTIVE_FAULTS_INVALID_OUTPUT_PATH: 输出路径必须是不含上级遍历的绝对路径"
                    .to_owned(),
            );
        }
    }

    let target_fault_id = validate_target_fault_id(req.osm_tag.as_deref())?;

    let mut limit = GEM_ACTIVE_FAULTS_DEFAULT_LIMIT;
    let mut slip_type = GemSlipTypeFilter::All;
    let mut min_slip_rate: Option<f64> = None;
    let mut text_query: Option<String> = None;
    let mut catalog_query: Option<String> = None;
    let mut kw_download = false;
    let mut kw_search_only = false;

    if let Some(raw_kw) = req
        .keyword
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        for token in raw_kw.split('|').map(str::trim).filter(|s| !s.is_empty()) {
            let lower = token.to_ascii_lowercase();
            if lower == "search" || lower == "preview" {
                kw_search_only = true;
            } else if lower == "download" {
                kw_download = true;
            } else if let Some(val) = token
                .strip_prefix("slip_type:")
                .or_else(|| token.strip_prefix("SLIP_TYPE:"))
                .or_else(|| {
                    lower
                        .starts_with("slip_type:")
                        .then(|| &token["slip_type:".len()..])
                })
            {
                slip_type = GemSlipTypeFilter::parse(val)?;
            } else if lower.starts_with("min_slip_rate:") {
                let raw_val = token["min_slip_rate:".len()..].trim();
                let parsed: f64 = raw_val.parse().map_err(|_| {
                    format!("GEM_ACTIVE_FAULTS_INVALID_SLIP_RATE: 最小滑移速率无效 '{raw_val}'")
                })?;
                if !parsed.is_finite() || !(0.0..=GEM_ACTIVE_FAULTS_MAX_SLIP_RATE).contains(&parsed)
                {
                    return Err(format!(
                        "GEM_ACTIVE_FAULTS_INVALID_SLIP_RATE: 最小滑移速率必须在 0..={GEM_ACTIVE_FAULTS_MAX_SLIP_RATE} mm/yr 之间 (收到 {raw_val})"
                    ));
                }
                min_slip_rate = Some(parsed);
            } else if lower.starts_with("q:") {
                text_query = Some(validate_text_filter_value(&token["q:".len()..], token)?);
            } else if lower.starts_with("catalog:") {
                catalog_query = Some(validate_text_filter_value(
                    &token["catalog:".len()..],
                    token,
                )?);
            } else if lower.starts_with("limit:") {
                let raw_lim = token["limit:".len()..].trim();
                let parsed: usize = raw_lim.parse().map_err(|_| {
                    format!("GEM_ACTIVE_FAULTS_INVALID_LIMIT: limit 无效 '{raw_lim}'")
                })?;
                if parsed == 0 || parsed > GEM_ACTIVE_FAULTS_MAX_LIMIT {
                    return Err(format!(
                        "GEM_ACTIVE_FAULTS_INVALID_LIMIT: limit={parsed} 必须位于 1..={GEM_ACTIVE_FAULTS_MAX_LIMIT} 之间"
                    ));
                }
                limit = parsed;
            } else {
                return Err(format!(
                    "GEM_ACTIVE_FAULTS_INVALID_FILTER: 不支持的筛选或操作词 '{token}'"
                ));
            }
        }
    }

    if is_search_or_preview_tool(req) && kw_download {
        return Err(
            "UNSUPPORTED_TOOL_OPERATION: search/preview 请求不允许携带 download 动作标记"
                .to_owned(),
        );
    }
    if tool_name_eq(req, "download") && kw_search_only {
        return Err(
            "UNSUPPORTED_TOOL_OPERATION: download 请求不允许携带 search/preview 动作标记"
                .to_owned(),
        );
    }

    let is_search_or_preview = is_search_or_preview_tool(req) || kw_search_only;
    let is_download = !is_search_or_preview && (tool_name_eq(req, "download") || kw_download);

    Ok(GemActiveFaultsQuerySpec {
        bbox,
        slip_type,
        min_slip_rate,
        text_query,
        catalog_query,
        limit,
        is_download,
        target_fault_id,
    })
}

pub(crate) fn validate_gem_active_faults_request_pre_side_effect(
    app_data_dir: &Path,
    req: &OpenGeodataQueryRequest,
) -> Result<(GemActiveFaultsQuerySpec, PathBuf, bool), String> {
    let spec = validate_gem_active_faults_request_stateless(req)?;
    validate_optional_absolute_output_path(req.output_path.as_deref(), "GEM_ACTIVE_FAULTS")?;
    let has_explicit_out_dir = req
        .output_path
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let out_dir = resolve_geodata_output_dir_checked(
        req.output_path.as_deref(),
        app_data_dir
            .join("geodata_downloads")
            .join("gem_active_faults"),
        "GEM_ACTIVE_FAULTS_UNSAFE_OUTPUT_DIR",
    )?;
    if let Some(raw_out) = req
        .output_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !spec.is_download {
            let candidate = Path::new(raw_out);
            let is_named_file = candidate.extension().is_some_and(|_| true) && !candidate.is_dir();
            if is_named_file {
                check_no_symlink_ancestors_io(candidate, "GEM_ACTIVE_FAULTS_UNSAFE_OUTPUT_DIR")?;
            }
        }
    }
    Ok((spec, out_dir, has_explicit_out_dir))
}

/// Parses GEM GAF-DB tuple strings such as `"(1.55,0.8,2.22)"` or `"(,0.8,2.22)"`,
/// preferring the median/preferred entry and falling back to the midpoint or available bound.
pub(crate) fn parse_gem_slip_rate(raw: &Value) -> Option<f64> {
    if let Some(num) = raw.as_f64() {
        return (num.is_finite() && num >= 0.0).then_some(num);
    }
    let s = raw.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(num) = s.parse::<f64>() {
        return (num.is_finite() && num >= 0.0).then_some(num);
    }
    let inner = s
        .strip_prefix('(')
        .and_then(|v| v.strip_suffix(')'))
        .unwrap_or(s);
    let parts: Vec<Option<f64>> = inner
        .split(',')
        .map(|part| {
            let p = part.trim();
            if p.is_empty() {
                None
            } else {
                p.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0)
            }
        })
        .collect();
    if let Some(Some(pref)) = parts.first() {
        return Some(*pref);
    }
    match (
        parts.get(1).copied().flatten(),
        parts.get(2).copied().flatten(),
    ) {
        (Some(lo), Some(hi)) => Some((lo + hi) * 0.5),
        (Some(lo), None) => Some(lo),
        (None, Some(hi)) => Some(hi),
        (None, None) => None,
    }
}

fn valid_wgs84_coord_pair(pt: &Value) -> Option<[f64; 2]> {
    let arr = pt.as_array()?;
    let lon = arr.first()?.as_f64()?;
    let lat = arr.get(1)?.as_f64()?;
    if !lon.is_finite()
        || !lat.is_finite()
        || !(-180.0..=180.0).contains(&lon)
        || !(-90.0..=90.0).contains(&lat)
    {
        return None;
    }
    Some([lon, lat])
}

fn extract_line_parts(geom: &Value) -> Option<Vec<Vec<[f64; 2]>>> {
    let gtype = geom.get("type").and_then(Value::as_str)?;
    let coords = geom.get("coordinates")?.as_array()?;
    match gtype {
        "LineString" => {
            if coords.len() < 2 {
                return None;
            }
            let mut pts = Vec::with_capacity(coords.len());
            for pt in coords {
                pts.push(valid_wgs84_coord_pair(pt)?);
            }
            Some(vec![pts])
        }
        "MultiLineString" => {
            if coords.is_empty() {
                return None;
            }
            let mut lines = Vec::with_capacity(coords.len());
            for line_val in coords {
                let line_arr = line_val.as_array()?;
                if line_arr.len() < 2 {
                    return None;
                }
                let mut pts = Vec::with_capacity(line_arr.len());
                for pt in line_arr {
                    pts.push(valid_wgs84_coord_pair(pt)?);
                }
                lines.push(pts);
            }
            Some(lines)
        }
        _ => None,
    }
}

pub(crate) fn validate_gem_geojson_value(
    parsed: &Value,
    expected_single_id: Option<&str>,
    require_non_empty: bool,
) -> Result<(), String> {
    let Some(obj) = parsed.as_object() else {
        return Err("INVALID_GEM_GEOJSON: 根节点必须是 GeoJSON 对象".to_owned());
    };
    if obj.get("type").and_then(Value::as_str) != Some("FeatureCollection") {
        return Err("INVALID_GEM_GEOJSON: 缺少 type='FeatureCollection'".to_owned());
    }
    let Some(features) = obj.get("features").and_then(Value::as_array) else {
        return Err("INVALID_GEM_GEOJSON: 缺少 features 数组".to_owned());
    };
    if require_non_empty && features.is_empty() {
        return Err("INVALID_GEM_GEOJSON: features 数组为空".to_owned());
    }
    if let Some(expected_id) = expected_single_id {
        if features.len() != 1 {
            return Err(format!(
                "INVALID_GEM_GEOJSON: 单条断层产物应包含 1 个要素，实际为 {}",
                features.len()
            ));
        }
        let f_id = features[0].get("id").and_then(Value::as_str);
        let f_cat = features[0]
            .get("properties")
            .and_then(|p| p.get("catalog_id"))
            .and_then(Value::as_str);
        if f_id != Some(expected_id) && f_cat != Some(expected_id) {
            return Err(format!(
                "INVALID_GEM_GEOJSON: 单条断层要素标识 ({f_id:?}/{f_cat:?}) 与预期 {expected_id} 不一致"
            ));
        }
    }
    for (idx, feat) in features.iter().enumerate() {
        if feat.get("type").and_then(Value::as_str) != Some("Feature") {
            return Err(format!(
                "INVALID_GEM_GEOJSON: 第 {idx} 个要素缺少 type='Feature'"
            ));
        }
        let geom = feat
            .get("geometry")
            .ok_or_else(|| format!("INVALID_GEM_GEOJSON: 第 {idx} 个要素缺少 geometry"))?;
        if extract_line_parts(geom).is_none() {
            return Err(format!(
                "INVALID_GEM_GEOJSON: 第 {idx} 个要素必须为有效 WGS84 LineString 或 MultiLineString"
            ));
        }
    }
    Ok(())
}

pub(crate) fn validate_gem_geojson_bytes(
    bytes: &[u8],
    expected_single_id: Option<&str>,
    require_non_empty: bool,
) -> Result<Value, String> {
    if bytes.is_empty() || (bytes.len() as u64) > GEM_ACTIVE_FAULTS_MAX_BYTES {
        return Err("INVALID_GEM_GEOJSON: 文件长度越界或为空".to_owned());
    }
    let parsed: Value = serde_json::from_slice(bytes)
        .map_err(|e| format!("INVALID_GEM_GEOJSON: JSON 解析失败 ({e})"))?;
    validate_gem_geojson_value(&parsed, expected_single_id, require_non_empty)?;
    Ok(parsed)
}

fn validate_gem_geojson_open_file(
    file: &mut fs::File,
    expected_single_id: Option<&str>,
    require_non_empty: bool,
) -> Result<Value, String> {
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("INVALID_GEM_GEOJSON: 读取前定位失败 ({e})"))?;
    let meta_len = file
        .metadata()
        .map(|m| m.len())
        .map_err(|e| format!("INVALID_GEM_GEOJSON: stat 失败 ({e})"))?;
    if meta_len == 0 || meta_len > GEM_ACTIVE_FAULTS_MAX_BYTES {
        return Err("INVALID_GEM_GEOJSON: 文件大小超出 32 MiB 限制或为空".to_owned());
    }
    let mut raw = Vec::with_capacity(meta_len as usize);
    (&mut *file)
        .take(GEM_ACTIVE_FAULTS_MAX_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|e| format!("INVALID_GEM_GEOJSON: 读取失败 ({e})"))?;
    if (raw.len() as u64) > GEM_ACTIVE_FAULTS_MAX_BYTES {
        return Err("INVALID_GEM_GEOJSON: 文件大小超出 32 MiB 限制".to_owned());
    }
    validate_gem_geojson_bytes(&raw, expected_single_id, require_non_empty)
}

fn split_antimeridian_segments(p0: [f64; 2], p1: [f64; 2]) -> Vec<([f64; 2], [f64; 2])> {
    let dl = p1[0] - p0[0];
    if dl.abs() <= 180.0 {
        return vec![(p0, p1)];
    }
    // Unwrap across the antimeridian (±180°) and interpolate intersection latitude.
    if dl > 180.0 {
        // E.g. p0 = -179, p1 = +179 -> goes west past -180 to +179
        let adj_lon1 = p1[0] - 360.0;
        let denom = adj_lon1 - p0[0];
        let lat_mid = if denom.abs() > 1e-12 {
            p0[1] + ((-180.0 - p0[0]) / denom) * (p1[1] - p0[1])
        } else {
            (p0[1] + p1[1]) * 0.5
        };
        vec![(p0, [-180.0, lat_mid]), ([180.0, lat_mid], p1)]
    } else {
        // dl < -180.0, e.g. p0 = +179, p1 = -179 -> goes east past +180 to -179
        let adj_lon1 = p1[0] + 360.0;
        let denom = adj_lon1 - p0[0];
        let lat_mid = if denom.abs() > 1e-12 {
            p0[1] + ((180.0 - p0[0]) / denom) * (p1[1] - p0[1])
        } else {
            (p0[1] + p1[1]) * 0.5
        };
        vec![(p0, [180.0, lat_mid]), ([-180.0, lat_mid], p1)]
    }
}

fn segment_intersects_bbox(p0: [f64; 2], p1: [f64; 2], bbox: [f64; 4]) -> bool {
    let [west, south, east, north] = bbox;
    let dx = p1[0] - p0[0];
    let dy = p1[1] - p0[1];
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;
    let checks = [
        (-dx, p0[0] - west),
        (dx, east - p0[0]),
        (-dy, p0[1] - south),
        (dy, north - p0[1]),
    ];
    for (p, q) in checks {
        if p.abs() <= 1e-12 {
            if q < 0.0 {
                return false;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return false;
                }
                if r > t0 {
                    t0 = r;
                }
            } else {
                if r < t0 {
                    return false;
                }
                if r < t1 {
                    t1 = r;
                }
            }
        }
    }
    t0 <= t1
}

fn lines_intersect_bbox(lines: &[Vec<[f64; 2]>], bbox: [f64; 4]) -> bool {
    for line in lines {
        for win in line.windows(2) {
            for (sa, sb) in split_antimeridian_segments(win[0], win[1]) {
                if segment_intersects_bbox(sa, sb, bbox) {
                    return true;
                }
            }
        }
    }
    false
}

fn segs_raw_bounds(segs: &[([f64; 2], [f64; 2])]) -> Option<[f64; 4]> {
    let (mut min_lon, mut min_lat, mut max_lon, mut max_lat) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for (a, b) in segs.iter().copied() {
        for pt in [a, b] {
            min_lon = min_lon.min(pt[0]);
            max_lon = max_lon.max(pt[0]);
            min_lat = min_lat.min(pt[1]);
            max_lat = max_lat.max(pt[1]);
        }
    }
    (min_lon.is_finite() && max_lon.is_finite() && min_lat.is_finite() && max_lat.is_finite())
        .then_some([min_lon, min_lat, max_lon, max_lat])
}

fn pad_wgs84_box(
    [mut min_lon, mut min_lat, mut max_lon, mut max_lat]: [f64; 4],
    lon_floor: f64,
    lon_ceil: f64,
) -> [f64; 4] {
    let min_span = 0.02_f64;
    if (max_lon - min_lon) < min_span {
        let cx = (min_lon + max_lon) * 0.5;
        min_lon = (cx - min_span * 0.5).max(lon_floor);
        max_lon = (cx + min_span * 0.5).min(lon_ceil);
        if (max_lon - min_lon) < min_span * 0.5 {
            if min_lon <= lon_floor + 0.01 {
                min_lon = lon_floor;
                max_lon = (lon_floor + min_span).min(lon_ceil);
            } else {
                max_lon = lon_ceil;
                min_lon = (lon_ceil - min_span).max(lon_floor);
            }
        }
    }
    if (max_lat - min_lat) < min_span {
        let cy = (min_lat + max_lat) * 0.5;
        min_lat = (cy - min_span * 0.5).max(-90.0);
        max_lat = (cy + min_span * 0.5).min(90.0);
        if (max_lat - min_lat) < min_span * 0.5 {
            if min_lat <= -89.99 {
                min_lat = -90.0;
                max_lat = -90.0 + min_span;
            } else {
                max_lat = 90.0;
                min_lat = 90.0 - min_span;
            }
        }
    }
    [min_lon, min_lat, max_lon, max_lat]
}

fn polygon_ring_coords([w, s, e, n]: [f64; 4]) -> Value {
    json!([[w, s], [e, s], [e, n], [w, n], [w, s]])
}

fn build_fault_footprint_bbox_and_geometry(
    lines: &[Vec<[f64; 2]>],
    query_bbox: [f64; 4],
) -> ([f64; 4], Value) {
    let mut matched_segs: Vec<([f64; 2], [f64; 2])> = Vec::new();
    let mut all_segs: Vec<([f64; 2], [f64; 2])> = Vec::new();
    for line in lines {
        for win in line.windows(2) {
            for (sa, sb) in split_antimeridian_segments(win[0], win[1]) {
                all_segs.push((sa, sb));
                if segment_intersects_bbox(sa, sb, query_bbox) {
                    matched_segs.push((sa, sb));
                }
            }
        }
    }
    let use_segs = if matched_segs.is_empty() {
        &all_segs
    } else {
        &matched_segs
    };
    let Some(overall) = segs_raw_bounds(use_segs) else {
        return (query_bbox, polygon_geojson_from_bbox(query_bbox));
    };
    if (overall[2] - overall[0]) > 180.0 {
        let east_segs: Vec<([f64; 2], [f64; 2])> = use_segs
            .iter()
            .copied()
            .filter(|(a, b)| (a[0] + b[0]) * 0.5 >= 0.0)
            .collect();
        let west_segs: Vec<([f64; 2], [f64; 2])> = use_segs
            .iter()
            .copied()
            .filter(|(a, b)| (a[0] + b[0]) * 0.5 < 0.0)
            .collect();
        let east_bb = segs_raw_bounds(&east_segs).map(|bb| pad_wgs84_box(bb, 0.0, 180.0));
        let west_bb = segs_raw_bounds(&west_segs).map(|bb| pad_wgs84_box(bb, -180.0, 0.0));
        match (east_bb, west_bb) {
            (Some(eb), Some(wb)) if (eb[2] - eb[0]) <= 180.0 && (wb[2] - wb[0]) <= 180.0 => {
                let geom = json!({
                    "type": "MultiPolygon",
                    "coordinates": [
                        [polygon_ring_coords(eb)],
                        [polygon_ring_coords(wb)]
                    ]
                });
                return (eb, geom);
            }
            (Some(eb), None) => {
                return (eb, polygon_geojson_from_bbox(eb));
            }
            (None, Some(wb)) => {
                return (wb, polygon_geojson_from_bbox(wb));
            }
            _ => {}
        }
    }
    let padded = pad_wgs84_box(overall, -180.0, 180.0);
    (padded, polygon_geojson_from_bbox(padded))
}

fn polygon_geojson_from_bbox(bbox: [f64; 4]) -> Value {
    json!({
        "type": "Polygon",
        "coordinates": [polygon_ring_coords(bbox)]
    })
}

fn build_canonical_fault_id(
    raw_catalog_id: Option<&str>,
    feature_idx: usize,
    lines: &[Vec<[f64; 2]>],
    used_ids: &mut HashSet<String>,
) -> String {
    let base_raw = raw_catalog_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("FAULT_{feature_idx}"));
    let safe_stem = safe_canonical_asset_stem(&base_raw, "FAULT");
    let mut candidate = if safe_stem.starts_with("GEM_") {
        safe_stem
    } else {
        format!("GEM_{safe_stem}")
    };
    if !used_ids.insert(candidate.clone()) {
        let first_pt = lines
            .first()
            .and_then(|l| l.first())
            .copied()
            .unwrap_or([0.0, 0.0]);
        let sig = format!(
            "{base_raw}|{feature_idx}|{:016x}|{:016x}",
            first_pt[0].to_bits(),
            first_pt[1].to_bits()
        );
        let suffix = sha256_hex_prefix(sig.as_bytes(), 8);
        candidate = format!("{candidate}_{suffix}");
        used_ids.insert(candidate.clone());
    }
    candidate
}

fn validate_local_cache_or_remove(cache_file: &Path) -> Option<Value> {
    let f = open_file_readonly_nofollow(cache_file, "GEM_ACTIVE_FAULTS_CACHE").ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > GEM_ACTIVE_FAULTS_MAX_BYTES {
        drop(f);
        let _ = fs::remove_file(cache_file);
        return None;
    }
    if let Ok(modified) = meta.modified() {
        if let Ok(age) = std::time::SystemTime::now().duration_since(modified) {
            if age.as_secs() > GEM_ACTIVE_FAULTS_CACHE_TTL_SECS {
                return None;
            }
        }
    }
    let mut open_f = f;
    match validate_gem_geojson_open_file(&mut open_f, None, true) {
        Ok(parsed) => Some(parsed),
        Err(_) => {
            drop(open_f);
            let _ = fs::remove_file(cache_file);
            None
        }
    }
}

fn fetch_gem_catalog_hop_guarded(
    app_data_dir: &Path,
    raw_url: &str,
    allow_debug_loopback: bool,
) -> Result<reqwest::blocking::Response, String> {
    let mut current_url = raw_url.trim().to_owned();
    for _hop in 0..10 {
        let parsed =
            validate_gem_active_faults_url(app_data_dir, &current_url, allow_debug_loopback)?;
        let host_allowlist: Option<fn(&str) -> bool> = if parsed.scheme() == "https" {
            Some(is_trusted_gem_active_faults_host)
        } else {
            None
        };
        let hop = build_ssrf_guarded_hop_client(
            app_data_dir,
            &parsed,
            host_allowlist,
            allow_debug_loopback,
            GEM_ACTIVE_FAULTS_TIMEOUT_SECS,
            None,
        )?;
        let resp = hop
            .client
            .request(reqwest::Method::GET, parsed.clone())
            .send()
            .map_err(|e| {
                let safe_url = sanitize_url_without_query(&current_url);
                let safe_err = redact_tile_url_secrets(&e.without_url().to_string());
                format!("GEM_ACTIVE_FAULTS_REQUEST_FAILED ({safe_url}): {safe_err}")
            })?;
        if resp.status().is_redirection() {
            let Some(loc) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            else {
                return Err("GEM_ACTIVE_FAULTS_REDIRECT_MISSING_LOCATION".to_owned());
            };
            let next = parsed.join(loc).map(|u| u.to_string()).map_err(|e| {
                let safe_loc = redact_tile_url_secrets(loc);
                let safe_err = redact_tile_url_secrets(&e.to_string());
                format!("GEM_ACTIVE_FAULTS_INVALID_REDIRECT ({safe_loc}): {safe_err}")
            })?;
            // Validate host AND GEM repository path prefix BEFORE following any redirect hop.
            validate_gem_active_faults_url(app_data_dir, &next, allow_debug_loopback)?;
            current_url = next;
            continue;
        }
        return Ok(resp);
    }
    Err("GEM_ACTIVE_FAULTS_TOO_MANY_REDIRECTS".to_owned())
}

fn load_or_fetch_gem_catalog(
    app_data_dir: &Path,
    catalog_url: &str,
    allow_debug_loopback: bool,
) -> Result<(Value, bool), String> {
    let parsed_url =
        validate_gem_active_faults_url(app_data_dir, catalog_url, allow_debug_loopback)?;
    let cache_dir = app_data_dir
        .join("open_geodata")
        .join("gem_active_faults_cache");
    let cache_file = cache_dir.join("gem_active_faults_harmonized.geojson");
    if cache_file.exists() {
        check_no_symlink_ancestors_io(&cache_file, "GEM_ACTIVE_FAULTS_CACHE")?;
        if let Some(parsed) = validate_local_cache_or_remove(&cache_file) {
            return Ok((parsed, true));
        }
    }

    fs::create_dir_all(&cache_dir)
        .map_err(|e| format!("GEM_ACTIVE_FAULTS_CACHE_DIR_FAILED: {e}"))?;
    check_no_symlink_ancestors_io(&cache_file, "GEM_ACTIVE_FAULTS_CACHE")?;

    let resp =
        fetch_gem_catalog_hop_guarded(app_data_dir, parsed_url.as_str(), allow_debug_loopback)?;
    let resp = resp.error_for_status().map_err(|e| {
        format!(
            "GEM_ACTIVE_FAULTS_HTTP_ERROR: {}",
            redact_tile_url_secrets(&e.to_string())
        )
    })?;
    check_response_headers_safe(&resp, "GEM_ACTIVE_FAULTS", true)?;

    let mut validated_parsed: Option<Value> = None;
    let _written = stream_http_to_validated_dest(
        resp,
        &cache_file,
        GEM_ACTIVE_FAULTS_MAX_BYTES,
        "GEM_ACTIVE_FAULTS",
        |open_file| {
            let parsed = validate_gem_geojson_open_file(open_file, None, true)?;
            validated_parsed = Some(parsed);
            Ok(())
        },
    )?;
    let parsed = validated_parsed.ok_or_else(|| {
        "GEM_ACTIVE_FAULTS_CACHE_VALIDATION_MISSING: 流式校验未返回 GeoJSON 结构".to_owned()
    })?;
    Ok((parsed, false))
}

fn existing_valid_gem_geojson_bytes(path: &Path, expected_single_id: Option<&str>) -> Option<u64> {
    let mut f = open_file_readonly_nofollow(path, "GEM_ACTIVE_FAULTS_OUTPUT").ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > GEM_ACTIVE_FAULTS_MAX_BYTES {
        return None;
    }
    validate_gem_geojson_open_file(&mut f, expected_single_id, true).ok()?;
    Some(meta.len())
}

fn feature_matches_text_filters(
    props: &serde_json::Map<String, Value>,
    text_query: Option<&str>,
    catalog_query: Option<&str>,
) -> bool {
    if let Some(cat_q) = catalog_query {
        let cat_val = props
            .get("catalog_name")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !cat_val
            .to_ascii_lowercase()
            .contains(&cat_q.to_ascii_lowercase())
        {
            return false;
        }
    }
    if let Some(q) = text_query {
        let q_lc = q.to_ascii_lowercase();
        let fields = [
            "name",
            "fs_name",
            "catalog_id",
            "catalog_name",
            "slip_type",
            "notes",
            "reference",
        ];
        let matched = fields.iter().any(|k| {
            props
                .get(*k)
                .and_then(Value::as_str)
                .is_some_and(|v| v.to_ascii_lowercase().contains(&q_lc))
        });
        if !matched {
            return false;
        }
    }
    true
}

fn build_aoi_bundle_target_id(spec: &GemActiveFaultsQuerySpec) -> (String, String) {
    let key = format!(
        "{:016x}|{:016x}|{:016x}|{:016x}|{}|{}|{}|{}",
        spec.bbox[0].to_bits(),
        spec.bbox[1].to_bits(),
        spec.bbox[2].to_bits(),
        spec.bbox[3].to_bits(),
        spec.slip_type.canonical_label(),
        spec.min_slip_rate.map(f64::to_bits).unwrap_or(u64::MAX),
        spec.text_query.as_deref().unwrap_or(""),
        spec.catalog_query.as_deref().unwrap_or(""),
    );
    let hash20 = sha256_hex_prefix(key.as_bytes(), 20);
    (
        format!("GEM_ACTIVE_FAULTS_AOI_{hash20}"),
        format!("gem_active_faults_aoi_{hash20}.geojson"),
    )
}

pub(crate) fn execute_gem_active_faults_query(
    app_data_dir: &Path,
    req: &OpenGeodataQueryRequest,
) -> Result<Value, String> {
    execute_gem_active_faults_query_with_url(
        app_data_dir,
        req,
        GEM_ACTIVE_FAULTS_DEFAULT_URL,
        false,
    )
}

pub(crate) fn execute_gem_active_faults_query_with_url(
    app_data_dir: &Path,
    req: &OpenGeodataQueryRequest,
    catalog_url: &str,
    allow_debug_loopback: bool,
) -> Result<Value, String> {
    let (spec, out_dir, has_explicit_out_dir) =
        validate_gem_active_faults_request_pre_side_effect(app_data_dir, req)?;

    let (catalog, catalog_cached) =
        load_or_fetch_gem_catalog(app_data_dir, catalog_url, allow_debug_loopback)?;
    let features = catalog
        .get("features")
        .and_then(Value::as_array)
        .ok_or_else(|| "INVALID_GEM_GEOJSON: 缺少 features 数组".to_owned())?;

    struct MatchedFault {
        id: String,
        slip_rate: Option<f64>,
        search_item: Value,
        raw_feature: Value,
    }

    let exact_aoi = req
        .aoi_geojson
        .as_ref()
        .and_then(Value::as_object)
        .and_then(insar_provider::catalog::PreparedCatalogueAoi::from_geojson);

    let mut used_ids: HashSet<String> = HashSet::with_capacity(features.len());
    let mut matches: Vec<MatchedFault> = Vec::new();
    let default_empty_map = serde_json::Map::new();

    for (idx, feat) in features.iter().enumerate() {
        let Some(geom) = feat.get("geometry") else {
            continue;
        };
        let Some(lines) = extract_line_parts(geom) else {
            continue;
        };
        let props = feat
            .get("properties")
            .and_then(Value::as_object)
            .unwrap_or(&default_empty_map);
        let raw_catalog_id = props.get("catalog_id").and_then(Value::as_str);
        // Reserve canonical IDs across the whole catalog BEFORE spatial filtering so a fault's ID is
        // globally deterministic regardless of which AOI searched it.
        let canonical_id = build_canonical_fault_id(raw_catalog_id, idx, &lines, &mut used_ids);

        if !lines_intersect_bbox(&lines, spec.bbox) {
            continue;
        }
        if let Some(ref prepared_aoi) = exact_aoi {
            if !prepared_aoi.intersects_linestrings(&lines) {
                continue;
            }
        }
        let slip_type_raw = props.get("slip_type").and_then(Value::as_str);
        if !spec.slip_type.matches(slip_type_raw) {
            continue;
        }
        let parsed_slip_rate = props.get("net_slip_rate").and_then(parse_gem_slip_rate);
        if let Some(min_rate) = spec.min_slip_rate {
            if parsed_slip_rate.is_none_or(|r| r < min_rate) {
                continue;
            }
        }
        if !feature_matches_text_filters(
            props,
            spec.text_query.as_deref(),
            spec.catalog_query.as_deref(),
        ) {
            continue;
        }

        let (poly_bbox, poly_geom) = build_fault_footprint_bbox_and_geometry(&lines, spec.bbox);
        let fault_name = props
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| props.get("fs_name").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let cat_name = props
            .get("catalog_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("GEM GAF-DB");
        let slip_label = slip_type_raw
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Active Fault");
        let display_title = match fault_name {
            Some(nm) => format!("{nm} ({slip_label} · {cat_name})"),
            None => format!("{canonical_id} ({slip_label} · {cat_name})"),
        };

        let single_stem = safe_canonical_asset_stem(&canonical_id, "GEM_FAULT");
        let single_path = out_dir.join(format!("gem_active_fault_{single_stem}.geojson"));
        let existing_local = has_explicit_out_dir.then_some(single_path).and_then(|p| {
            existing_valid_gem_geojson_bytes(&p, Some(&canonical_id)).map(|sz| (p, sz))
        });

        let mut feature_clone = feat.clone();
        if let Some(obj) = feature_clone.as_object_mut() {
            obj.insert("id".to_owned(), Value::String(canonical_id.clone()));
        }

        let item = json!({
            "id": canonical_id,
            "catalog_id": raw_catalog_id.unwrap_or(""),
            "catalog_name": cat_name,
            "name": fault_name.unwrap_or(""),
            "fs_name": props.get("fs_name").and_then(Value::as_str).unwrap_or(""),
            "title": display_title,
            "product_type": slip_label,
            "slip_type": slip_type_raw.unwrap_or(""),
            "net_slip_rate": props.get("net_slip_rate").cloned().unwrap_or(Value::Null),
            "slip_rate_mm_yr": parsed_slip_rate,
            "average_dip": props.get("average_dip").cloned().unwrap_or(Value::Null),
            "average_rake": props.get("average_rake").cloned().unwrap_or(Value::Null),
            "dip_dir": props.get("dip_dir").cloned().unwrap_or(Value::Null),
            "activity_confidence": props.get("activity_confidence").cloned().unwrap_or(Value::Null),
            "exposure_quality": props.get("exposure_quality").cloned().unwrap_or(Value::Null),
            "epistemic_quality": props.get("epistemic_quality").cloned().unwrap_or(Value::Null),
            "platform": "GEM Active Faults",
            "provider": "GEM Foundation (GAF-DB)",
            "license": "CC BY-SA 4.0",
            "attribution": GEM_ACTIVE_FAULTS_ATTRIBUTION,
            "downloadable": true,
            "href": GEM_ACTIVE_FAULTS_DEFAULT_URL,
            "already_downloaded": existing_local.is_some(),
            "local_file_path": existing_local.as_ref().map(|(p, _)| p.to_string_lossy().to_string()),
            "size_bytes": existing_local.as_ref().map(|(_, sz)| *sz),
            "bbox": poly_bbox,
            "geometry": poly_geom,
        });
        matches.push(MatchedFault {
            id: canonical_id,
            slip_rate: parsed_slip_rate,
            search_item: item,
            raw_feature: feature_clone,
        });
    }

    matches.sort_by(|a, b| match (a.slip_rate, b.slip_rate) {
        (Some(sa), Some(sb)) => sb
            .partial_cmp(&sa)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.id.cmp(&b.id)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.id.cmp(&b.id),
    });

    let total_matched = matches.len();
    let limited_items: Vec<Value> = matches
        .iter()
        .take(spec.limit)
        .map(|m| m.search_item.clone())
        .collect();

    if !spec.is_download {
        return Ok(json!({
            "ok": true,
            "dataset": "gem_active_faults",
            "provider": "GEM Foundation (GAF-DB)",
            "license": "CC BY-SA 4.0",
            "attribution": GEM_ACTIVE_FAULTS_ATTRIBUTION,
            "catalog_cached": catalog_cached,
            "slip_type": spec.slip_type.canonical_label(),
            "min_slip_rate": spec.min_slip_rate,
            "total_matched": total_matched,
            "count": limited_items.len(),
            "downloaded_file": Value::Null,
            "downloaded_path": Value::Null,
            "downloaded_bytes": 0,
            "items": limited_items,
        }));
    }

    // Download mode
    if let Some(target_id) = spec.target_fault_id.as_deref() {
        let chosen = matches
            .iter()
            .find(|m| {
                m.id == target_id
                    || m.search_item["catalog_id"].as_str() == Some(target_id)
            })
            .ok_or_else(|| {
                format!("GEM_ACTIVE_FAULTS_TARGET_NOT_FOUND: 未在当前检索范围内找到断层要素 {target_id}")
            })?;
        let single_stem = safe_canonical_asset_stem(&chosen.id, "GEM_FAULT");
        let out_file = out_dir.join(format!("gem_active_fault_{single_stem}.geojson"));
        let mut already_exists = false;
        let downloaded_bytes = if let Some(existing_len) =
            existing_valid_gem_geojson_bytes(&out_file, Some(&chosen.id))
        {
            already_exists = true;
            existing_len
        } else {
            let collection = json!({
                "type": "FeatureCollection",
                "attribution": GEM_ACTIVE_FAULTS_ATTRIBUTION,
                "license": "CC BY-SA 4.0",
                "dataset": "gem_active_faults",
                "features": [chosen.raw_feature.clone()],
            });
            let pretty = serde_json::to_string_pretty(&collection)
                .map_err(|e| format!("GEM_ACTIVE_FAULTS_SERIALIZE_FAILED: {e}"))?;
            validate_gem_geojson_bytes(pretty.as_bytes(), Some(&chosen.id), true)?;
            atomic_write_bytes_exclusive(&out_file, pretty.as_bytes(), "GEM_ACTIVE_FAULTS")?;
            pretty.len() as u64
        };
        let out_file_str = out_file.to_string_lossy().to_string();
        let mut items_out = limited_items;
        if let Some(item_match) = items_out
            .iter_mut()
            .find(|it| it["id"].as_str() == Some(&chosen.id))
        {
            item_match["already_downloaded"] = json!(true);
            item_match["local_file_path"] = json!(out_file_str);
            item_match["size_bytes"] = json!(downloaded_bytes);
        }
        return Ok(json!({
            "ok": true,
            "dataset": "gem_active_faults",
            "provider": "GEM Foundation (GAF-DB)",
            "license": "CC BY-SA 4.0",
            "attribution": GEM_ACTIVE_FAULTS_ATTRIBUTION,
            "catalog_cached": catalog_cached,
            "target_item_id": chosen.id,
            "total_matched": total_matched,
            "count": items_out.len(),
            "already_exists": already_exists,
            "downloaded_file": out_file_str,
            "downloaded_path": out_file_str,
            "downloaded_bytes": downloaded_bytes,
            "items": items_out,
        }));
    }

    if matches.is_empty() {
        return Err(
            "GEM_ACTIVE_FAULTS_NO_MATCHES: 当前空间范围与筛选条件下未命中活动断层要素".to_owned(),
        );
    }

    let (bundle_target_id, bundle_filename) = build_aoi_bundle_target_id(&spec);
    let out_file = out_dir.join(bundle_filename);
    let mut already_exists = false;
    let downloaded_bytes =
        if let Some(existing_len) = existing_valid_gem_geojson_bytes(&out_file, None) {
            already_exists = true;
            existing_len
        } else {
            let all_features: Vec<Value> = matches.iter().map(|m| m.raw_feature.clone()).collect();
            let collection = json!({
                "type": "FeatureCollection",
                "attribution": GEM_ACTIVE_FAULTS_ATTRIBUTION,
                "license": "CC BY-SA 4.0",
                "dataset": "gem_active_faults",
                "bbox": spec.bbox,
                "slip_type_filter": spec.slip_type.canonical_label(),
                "min_slip_rate_filter": spec.min_slip_rate,
                "total_features": all_features.len(),
                "features": all_features,
            });
            let pretty = serde_json::to_string_pretty(&collection)
                .map_err(|e| format!("GEM_ACTIVE_FAULTS_SERIALIZE_FAILED: {e}"))?;
            validate_gem_geojson_bytes(pretty.as_bytes(), None, true)?;
            atomic_write_bytes_exclusive(&out_file, pretty.as_bytes(), "GEM_ACTIVE_FAULTS")?;
            pretty.len() as u64
        };
    let out_file_str = out_file.to_string_lossy().to_string();

    Ok(json!({
        "ok": true,
        "dataset": "gem_active_faults",
        "provider": "GEM Foundation (GAF-DB)",
        "license": "CC BY-SA 4.0",
        "attribution": GEM_ACTIVE_FAULTS_ATTRIBUTION,
        "catalog_cached": catalog_cached,
        "target_item_id": bundle_target_id,
        "total_matched": total_matched,
        "count": limited_items.len(),
        "already_exists": already_exists,
        "downloaded_file": out_file_str,
        "downloaded_path": out_file_str,
        "downloaded_bytes": downloaded_bytes,
        "items": limited_items,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn sample_gem_geojson_payload() -> String {
        json!({
            "type": "FeatureCollection",
            "features": [
                {
                    "type": "Feature",
                    "geometry": {
                        "type": "LineString",
                        "coordinates": [[101.8, 30.8], [102.5, 31.3], [103.4, 31.8]]
                    },
                    "properties": {
                        "catalog_id": "GAF_TEST_REVERSE",
                        "catalog_name": "HimaTibetMap",
                        "name": "Longmenshan Thrust",
                        "slip_type": "Reverse",
                        "net_slip_rate": "(3.2,2.0,4.5)",
                        "average_dip": "(42,,)",
                        "average_rake": "(90.0,,)",
                        "activity_confidence": "1"
                    }
                },
                {
                    "type": "Feature",
                    "geometry": {
                        "type": "LineString",
                        "coordinates": [[100.5, 29.0], [103.5, 32.0]]
                    },
                    "properties": {
                        "catalog_id": "GAF_TEST_CROSSER",
                        "catalog_name": "HimaTibetMap",
                        "name": "Xianshuihe Fault",
                        "slip_type": "Sinistral",
                        "net_slip_rate": "(,8.0,12.0)",
                        "average_dip": "(85,,)",
                        "activity_confidence": "1"
                    }
                },
                {
                    "type": "Feature",
                    "geometry": {
                        "type": "LineString",
                        // Bbox [101..104, 30..33] overlaps test bbox [102.0, 30.0, 102.4, 30.4],
                        // but the diagonal passes far NW and NEVER intersects [102.0,30.0,102.4,30.4]!
                        "coordinates": [[101.0, 32.5], [103.8, 33.0]]
                    },
                    "properties": {
                        "catalog_id": "GAF_TEST_OUTSIDE_SEG",
                        "catalog_name": "DummyCatalog",
                        "name": "NonIntersecting Fault",
                        "slip_type": "Normal",
                        "net_slip_rate": "(1.5,0.5,2.5)"
                    }
                },
                {
                    "type": "Feature",
                    "geometry": {
                        "type": "LineString",
                        "coordinates": [[179.6, -17.5], [-179.7, -17.3]]
                    },
                    "properties": {
                        "catalog_id": "GAF/UNSAFE..ID",
                        "catalog_name": "FijiArc",
                        "name": "Antimeridian Fault",
                        "slip_type": "Subduction_Thrust",
                        "net_slip_rate": "(25.0,,)"
                    }
                }
            ]
        })
        .to_string()
    }

    fn spawn_single_http_server(
        app_data: &Path,
        status: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock http");
        let port = listener.local_addr().unwrap().port();
        let base_url = format!("http://127.0.0.1:{port}");
        fs::write(
            app_data.join("network-settings.json"),
            json!({
                "proxy_enabled": false,
                "proxy_url": "",
                "test_loopback": true,
                "mpc_test_base_url": base_url
            })
            .to_string(),
        )
        .unwrap();
        let _ = listener.set_nonblocking(true);
        let status_owned = status.to_owned();
        let ct_owned = content_type.to_owned();
        let handle = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut req_buf = [0u8; 2048];
                        let _ = stream.read(&mut req_buf);
                        let header = format!(
                            "HTTP/1.1 {status_owned}\r\nContent-Type: {ct_owned}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(&body);
                        let _ = stream.flush();
                        break;
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        (
            format!("{base_url}/GEMScienceTools/gem-global-active-faults/master/geojson/gem_active_faults_harmonized.geojson"),
            handle,
        )
    }

    #[test]
    fn test_gem_slip_rate_and_slip_type_parsing() {
        assert_eq!(parse_gem_slip_rate(&json!("(1.55,0.8,2.22)")), Some(1.55));
        assert_eq!(parse_gem_slip_rate(&json!("(,8.0,12.0)")), Some(10.0));
        assert_eq!(parse_gem_slip_rate(&json!("(,0.5,)")), Some(0.5));
        assert_eq!(parse_gem_slip_rate(&json!("(,,)")), None);
        assert_eq!(parse_gem_slip_rate(&json!("")), None);
        assert_eq!(parse_gem_slip_rate(&json!(null)), None);

        assert!(GemSlipTypeFilter::StrikeSlip.matches(Some("Sinistral_Transform")));
        assert!(GemSlipTypeFilter::StrikeSlip.matches(Some("Dextral-Reverse")));
        assert!(GemSlipTypeFilter::Reverse.matches(Some("Subduction_Thrust")));
        assert!(!GemSlipTypeFilter::Normal.matches(Some("Reverse")));
    }

    #[test]
    fn test_gem_url_guard_rejects_untrusted_host_and_path() {
        let tmp = std::env::temp_dir();
        assert!(validate_gem_active_faults_url(&tmp, GEM_ACTIVE_FAULTS_DEFAULT_URL, false).is_ok());
        assert!(validate_gem_active_faults_url(
            &tmp,
            "https://evil.example.com/GEMScienceTools/gem-global-active-faults/x.geojson",
            false
        )
        .is_err());
        assert!(validate_gem_active_faults_url(
            &tmp,
            "https://raw.githubusercontent.com/other/repo/x.geojson",
            false
        )
        .is_err());
        assert!(validate_gem_active_faults_url(
            &tmp,
            "https://raw.githubusercontent.com/GEMScienceTools/gem-global-active-faults/../other/x.geojson",
            false
        )
        .is_err());
        assert!(validate_gem_active_faults_url(
            &tmp,
            "http://raw.githubusercontent.com/GEMScienceTools/gem-global-active-faults/x.geojson",
            false
        )
        .is_err());
    }

    #[test]
    fn test_gem_outer_rejection_zero_side_effects() {
        let root = make_unique_tmp_path(&std::env::temp_dir(), "gem_zero_side_effect", "dir");
        let app_data = root.join("app_data");
        let out_dir = root.join("out_dir");
        fs::create_dir_all(&app_data).unwrap();

        let bad_reqs = [
            OpenGeodataQueryRequest {
                dataset: "gem_active_faults".to_owned(),
                tool_name: Some("crop".to_owned()),
                bbox: Some([101.0, 29.0, 104.0, 32.0]),
                keyword: None,
                output_path: Some(out_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "gem_active_faults".to_owned(),
                tool_name: Some("search".to_owned()),
                bbox: Some([101.0, 29.0, 104.0, 32.0]),
                keyword: Some("crop|download".to_owned()),
                output_path: Some(out_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "gem_active_faults".to_owned(),
                tool_name: Some("search".to_owned()),
                bbox: None,
                keyword: Some("slip_type:Reverse".to_owned()),
                output_path: Some(out_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "gem_active_faults".to_owned(),
                tool_name: Some("download".to_owned()),
                bbox: Some([101.0, 29.0, 104.0, 32.0]),
                keyword: Some("min_slip_rate:-5".to_owned()),
                output_path: Some(out_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            OpenGeodataQueryRequest {
                dataset: "gem_active_faults".to_owned(),
                tool_name: Some("download".to_owned()),
                bbox: Some([101.0, 29.0, 104.0, 32.0]),
                keyword: Some("slip_type:BogusType".to_owned()),
                output_path: Some(out_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
        ];

        for req in &bad_reqs {
            let err = execute_open_geodata_query(&app_data, req)
                .expect_err("invalid gem_active_faults request must be rejected");
            assert!(!err.is_empty());
            assert!(
                !out_dir.exists(),
                "rejected request must not create output dir: {err}"
            );
            assert!(
                !app_data.join("open_geodata").exists(),
                "rejected request must not create cache dir: {err}"
            );
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_gem_search_intersection_antimeridian_and_downloads() {
        let root = make_unique_tmp_path(&std::env::temp_dir(), "gem_mock_flow", "dir");
        let app_data = root.join("app_data");
        let dl_dir = root.join("downloads");
        fs::create_dir_all(&app_data).unwrap();
        let cache_dir = app_data
            .join("open_geodata")
            .join("gem_active_faults_cache");
        fs::create_dir_all(&cache_dir).unwrap();
        // Write corrupt cache first to ensure it gets discarded and replaced by server fetch!
        fs::write(
            cache_dir.join("gem_active_faults_harmonized.geojson"),
            b"{\"message\":\"Not Found\"}",
        )
        .unwrap();

        let (mock_url, srv) = spawn_single_http_server(
            &app_data,
            "200 OK",
            "text/plain; charset=utf-8",
            sample_gem_geojson_payload().into_bytes(),
        );

        // Box overlaps CROSSER through segment-vs-bbox (neither endpoint is in [101.8,30.3,102.2,30.7]),
        // misses OUTSIDE_SEG even though OUTSIDE_SEG's bbox would intersect.
        let search_req = OpenGeodataQueryRequest {
            dataset: "gem_active_faults".to_owned(),
            tool_name: Some("search".to_owned()),
            bbox: Some([101.8, 30.3, 102.6, 31.1]),
            output_path: Some(dl_dir.to_string_lossy().to_string()),
            ..Default::default()
        };
        let search_res =
            execute_gem_active_faults_query_with_url(&app_data, &search_req, &mock_url, true)
                .expect("mock gem search succeeds");
        srv.join().unwrap();

        // Output path passed during search MUST NOT download!
        assert_eq!(search_res["downloaded_file"], Value::Null);
        assert!(!dl_dir.exists(), "search must not create download dir");
        let items = search_res["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        // Sorted by slip_rate descending: CROSSER (10.0) before REVERSE (3.2)
        assert_eq!(items[0]["catalog_id"], "GAF_TEST_CROSSER");
        assert_eq!(items[1]["catalog_id"], "GAF_TEST_REVERSE");

        // Second search should use cache (server thread already exited) and check Strike-Slip filter
        let strike_req = OpenGeodataQueryRequest {
            dataset: "gem_active_faults".to_owned(),
            tool_name: Some("search".to_owned()),
            bbox: Some([101.8, 30.3, 102.6, 31.1]),
            keyword: Some("slip_type:Strike-Slip|min_slip_rate:5".to_owned()),
            ..Default::default()
        };
        let strike_res =
            execute_gem_active_faults_query_with_url(&app_data, &strike_req, &mock_url, true)
                .expect("cached filtered search");
        assert_eq!(strike_res["catalog_cached"], json!(true));
        assert_eq!(strike_res["items"].as_array().unwrap().len(), 1);
        assert_eq!(strike_res["items"][0]["catalog_id"], "GAF_TEST_CROSSER");

        // Antimeridian segment must intersect +179.7..180.0 and produce valid polygon width <= 360
        let fiji_req = OpenGeodataQueryRequest {
            dataset: "gem_active_faults".to_owned(),
            tool_name: Some("search".to_owned()),
            bbox: Some([179.5, -18.0, 180.0, -17.0]),
            ..Default::default()
        };
        let fiji_res =
            execute_gem_active_faults_query_with_url(&app_data, &fiji_req, &mock_url, true)
                .expect("antimeridian search");
        let fiji_items = fiji_res["items"].as_array().unwrap();
        assert_eq!(fiji_items.len(), 1);
        let fiji_bb = fiji_items[0]["bbox"].as_array().unwrap();
        let w = fiji_bb[0].as_f64().unwrap();
        let e = fiji_bb[2].as_f64().unwrap();
        assert!(w >= -180.0 && e <= 180.0 && (e - w) < 5.0);

        // Single-fault download preserves verbatim LineString and sets target_item_id
        let single_dl_req = OpenGeodataQueryRequest {
            dataset: "gem_active_faults".to_owned(),
            tool_name: Some("download".to_owned()),
            bbox: Some([101.8, 30.3, 102.6, 31.1]),
            osm_tag: Some("GEM_GAF_TEST_REVERSE".to_owned()),
            output_path: Some(dl_dir.to_string_lossy().to_string()),
            ..Default::default()
        };
        let single_dl =
            execute_gem_active_faults_query_with_url(&app_data, &single_dl_req, &mock_url, true)
                .expect("single fault download");
        assert_eq!(single_dl["target_item_id"], "GEM_GAF_TEST_REVERSE");
        let single_path = PathBuf::from(single_dl["downloaded_file"].as_str().unwrap());
        let written = validate_gem_geojson_bytes(
            &fs::read(&single_path).unwrap(),
            Some("GEM_GAF_TEST_REVERSE"),
            true,
        )
        .expect("single fault GeoJSON valid");
        assert_eq!(written["features"][0]["geometry"]["type"], "LineString");

        // Wide antimeridian AOI crossing both seam sides MUST emit separate MultiPolygon seam components,
        // never a single 360-degree box.
        let wide_fiji_req = OpenGeodataQueryRequest {
            dataset: "gem_active_faults".to_owned(),
            tool_name: Some("search".to_owned()),
            bbox: Some([-180.0, -18.0, 180.0, -17.0]),
            osm_tag: None,
            ..Default::default()
        };
        let wide_fiji_res =
            execute_gem_active_faults_query_with_url(&app_data, &wide_fiji_req, &mock_url, true)
                .expect("wide antimeridian AOI search");
        let wide_fiji_items = wide_fiji_res["items"].as_array().unwrap();
        let wide_geom = &wide_fiji_items
            .iter()
            .find(|it| it["name"] == "Antimeridian Fault")
            .expect("antimeridian fault present")["geometry"];
        assert_eq!(wide_geom["type"], "MultiPolygon");
        let poly_arr = wide_geom["coordinates"].as_array().unwrap();
        assert_eq!(poly_arr.len(), 2);
        for poly in poly_arr {
            let ring = poly[0].as_array().unwrap();
            let lons: Vec<f64> = ring.iter().map(|pt| pt[0].as_f64().unwrap()).collect();
            let min_x = lons.iter().copied().fold(f64::INFINITY, f64::min);
            let max_x = lons.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            assert!(
                (max_x - min_x) < 2.0,
                "seam component width must stay local, got {min_x}..{max_x}"
            );
        }

        // Corrupt existing single-fault output file MUST NOT be reused as cache hit (`already_exists: false`),
        // and must be replaced atomically with valid GeoJSON.
        let corrupt_single_path = dl_dir.join("gem_active_fault_GEM_GAF_TEST_REVERSE.geojson");
        fs::write(&corrupt_single_path, b"{\"truncated\":").unwrap();
        let replace_dl =
            execute_gem_active_faults_query_with_url(&app_data, &single_dl_req, &mock_url, true)
                .expect("corrupt local single fault replaced");
        assert_eq!(replace_dl["already_exists"], json!(false));
        assert!(validate_gem_geojson_bytes(
            &fs::read(&corrupt_single_path).unwrap(),
            Some("GEM_GAF_TEST_REVERSE"),
            true
        )
        .is_ok());

        // AOI bundle download uses canonical bundle target_item_id and distinct filter-dependent file
        let bundle_dl_req = OpenGeodataQueryRequest {
            dataset: "gem_active_faults".to_owned(),
            tool_name: Some("download".to_owned()),
            bbox: Some([101.8, 30.3, 102.6, 31.1]),
            output_path: Some(dl_dir.to_string_lossy().to_string()),
            ..Default::default()
        };
        let bundle_dl =
            execute_gem_active_faults_query_with_url(&app_data, &bundle_dl_req, &mock_url, true)
                .expect("bundle download");
        let tid = bundle_dl["target_item_id"].as_str().unwrap();
        assert!(tid.starts_with("GEM_ACTIVE_FAULTS_AOI_"));
        assert_ne!(tid, "GEM_GAF_TEST_CROSSER");
        let bundle_filtered_req = OpenGeodataQueryRequest {
            keyword: Some("slip_type:Reverse".to_owned()),
            ..bundle_dl_req.clone()
        };
        let bundle_filtered = execute_gem_active_faults_query_with_url(
            &app_data,
            &bundle_filtered_req,
            &mock_url,
            true,
        )
        .expect("filtered bundle download");
        assert_ne!(
            bundle_filtered["downloaded_file"],
            bundle_dl["downloaded_file"]
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_gem_rejects_html_gzip_oversized_chunked_redirect_path_and_corrupt_cache() {
        let root = make_unique_tmp_path(&std::env::temp_dir(), "gem_bad_http", "dir");
        let app_data = root.join("app_data");
        fs::create_dir_all(&app_data).unwrap();
        let req = OpenGeodataQueryRequest {
            dataset: "gem_active_faults".to_owned(),
            tool_name: Some("search".to_owned()),
            bbox: Some([101.0, 29.0, 104.0, 32.0]),
            ..Default::default()
        };

        // 1. HTML Content-Type rejected without poisoning cache
        let (mock_url, srv) = spawn_single_http_server(
            &app_data,
            "200 OK",
            "text/html",
            b"<html>blocked</html>".to_vec(),
        );
        let err_html = execute_gem_active_faults_query_with_url(&app_data, &req, &mock_url, true)
            .expect_err("HTML payload must be rejected");
        srv.join().unwrap();
        assert!(err_html.contains("UNEXPECTED_CONTENT_TYPE") || err_html.contains("UNEXPECTED"));

        // 2. Non-identity Content-Encoding rejected without writing cache
        let listener_gz = TcpListener::bind("127.0.0.1:0").unwrap();
        let port_gz = listener_gz.local_addr().unwrap().port();
        let base_gz = format!("http://127.0.0.1:{port_gz}");
        fs::write(
            app_data.join("network-settings.json"),
            json!({ "proxy_enabled": false, "proxy_url": "", "test_loopback": true, "mpc_test_base_url": base_gz }).to_string(),
        )
        .unwrap();
        let srv_gz = std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener_gz.accept() {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                let hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Encoding: gzip\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntest";
                let _ = s.write_all(hdr.as_bytes());
            }
        });
        let url_gz = format!("{base_gz}/GEMScienceTools/gem-global-active-faults/master/x.geojson");
        let err_gz = execute_gem_active_faults_query_with_url(&app_data, &req, &url_gz, true)
            .expect_err("gzip Content-Encoding must be rejected");
        srv_gz.join().unwrap();
        assert!(err_gz.contains("UNSUPPORTED_CONTENT_ENCODING"));

        // 3. Per-hop redirect path check rejects disallowed path BEFORE following hop 2
        let listener_rd = TcpListener::bind("127.0.0.1:0").unwrap();
        let port_rd = listener_rd.local_addr().unwrap().port();
        let base_rd = format!("http://127.0.0.1:{port_rd}");
        fs::write(
            app_data.join("network-settings.json"),
            json!({ "proxy_enabled": false, "proxy_url": "", "test_loopback": true, "mpc_test_base_url": base_rd }).to_string(),
        )
        .unwrap();
        let second_hop_hit = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let second_hop_flag = second_hop_hit.clone();
        let stop_rd = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_rd_bg = stop_rd.clone();
        let _ = listener_rd.set_nonblocking(true);
        let srv_rd = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while !stop_rd_bg.load(std::sync::atomic::Ordering::Acquire)
                && std::time::Instant::now() < deadline
            {
                match listener_rd.accept() {
                    Ok((mut s, _)) => {
                        let mut buf = [0u8; 1024];
                        let n = s.read(&mut buf).unwrap_or(0);
                        let req_txt = String::from_utf8_lossy(&buf[..n]);
                        if req_txt.contains("/other/repo/") {
                            second_hop_flag.store(true, std::sync::atomic::Ordering::Release);
                        }
                        let hdr = "HTTP/1.1 302 Found\r\nLocation: /other/repo/evil.geojson\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = s.write_all(hdr.as_bytes());
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        let url_rd = format!("{base_rd}/GEMScienceTools/gem-global-active-faults/master/x.geojson");
        let err_rd = execute_gem_active_faults_query_with_url(&app_data, &req, &url_rd, true)
            .expect_err("redirect to disallowed repo path must be rejected before hop 2");
        stop_rd.store(true, std::sync::atomic::Ordering::Release);
        assert!(err_rd.contains("GEM_ACTIVE_FAULTS_UNTRUSTED_PATH"));
        assert!(!second_hop_hit.load(std::sync::atomic::Ordering::Acquire));
        let _ = srv_rd.join();

        // 4. Genuine chunked stream exceeding 32 MiB fails during streaming without caching
        let listener_big = TcpListener::bind("127.0.0.1:0").unwrap();
        let port_big = listener_big.local_addr().unwrap().port();
        let base_big = format!("http://127.0.0.1:{port_big}");
        fs::write(
            app_data.join("network-settings.json"),
            json!({ "proxy_enabled": false, "proxy_url": "", "test_loopback": true, "mpc_test_base_url": base_big }).to_string(),
        )
        .unwrap();
        let srv_big = std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener_big.accept() {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
                );
                let chunk = vec![b' '; 64 * 1024];
                let chunk_hdr = format!("{:x}\r\n", chunk.len());
                // 520 * 64 KiB = 32.5 MiB > GEM_ACTIVE_FAULTS_MAX_BYTES (32 MiB)
                for _ in 0..520 {
                    if s.write_all(chunk_hdr.as_bytes()).is_err()
                        || s.write_all(&chunk).is_err()
                        || s.write_all(b"\r\n").is_err()
                    {
                        break;
                    }
                }
                let _ = s.write_all(b"0\r\n\r\n");
            }
        });
        let url_big =
            format!("{base_big}/GEMScienceTools/gem-global-active-faults/master/big.geojson");
        let err_big = execute_gem_active_faults_query_with_url(&app_data, &req, &url_big, true)
            .expect_err("chunked stream >32 MiB must fail");
        srv_big.join().unwrap();
        assert!(err_big.contains("PAYLOAD_TOO_LARGE") || err_big.contains("33554432"));

        // 5. Corrupt local cache with unreachable upstream must discard cache and fail closed
        let cache_file = app_data
            .join("open_geodata")
            .join("gem_active_faults_cache")
            .join("gem_active_faults_harmonized.geojson");
        fs::create_dir_all(cache_file.parent().unwrap()).unwrap();
        fs::write(
            &cache_file,
            b"{\"type\":\"FeatureCollection\",\"features\":[]}",
        )
        .unwrap();
        let dead_url =
            format!("{base_big}/GEMScienceTools/gem-global-active-faults/master/dead.geojson");
        let err_corrupt_cache =
            execute_gem_active_faults_query_with_url(&app_data, &req, &dead_url, true)
                .expect_err("corrupt empty cache with closed server must fail closed");
        assert!(!err_corrupt_cache.is_empty());
        assert!(!cache_file.exists(), "corrupt cache must be removed");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    #[ignore = "Requires live network access and EOSTAGE_GEM_ACTIVE_FAULTS_LIVE_VERIFY=1"]
    fn test_gem_active_faults_live_search_and_download() {
        if std::env::var("EOSTAGE_GEM_ACTIVE_FAULTS_LIVE_VERIFY").as_deref() != Ok("1") {
            return;
        }
        let base_root = std::env::var("EOSTAGE_LIVE_VERIFY_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir());
        let root = make_unique_tmp_path(&base_root, "gem_active_faults_live", "dir");
        let app_data = root.join("app_data");
        let dl_dir = root.join("downloads");
        fs::create_dir_all(&app_data).unwrap();

        let search_req = OpenGeodataQueryRequest {
            dataset: "gem_active_faults".to_owned(),
            tool_name: Some("search".to_owned()),
            bbox: Some([101.0, 29.0, 106.0, 33.0]),
            ..Default::default()
        };
        let search_res =
            execute_open_geodata_query(&app_data, &search_req).expect("live GEM search succeeds");
        let items = search_res["items"].as_array().unwrap();
        assert!(!items.is_empty(), "expected Sichuan GEM faults");
        let first_id = items[0]["id"].as_str().unwrap().to_owned();
        println!(
            "LIVE_GEM_ACTIVE_FAULTS total_matched={} count={} first_id={}",
            search_res["total_matched"],
            items.len(),
            first_id
        );

        let dl_single = OpenGeodataQueryRequest {
            dataset: "gem_active_faults".to_owned(),
            tool_name: Some("download".to_owned()),
            bbox: Some([101.0, 29.0, 106.0, 33.0]),
            osm_tag: Some(first_id.clone()),
            output_path: Some(dl_dir.to_string_lossy().to_string()),
            ..Default::default()
        };
        let single_res = execute_open_geodata_query(&app_data, &dl_single)
            .expect("live single GEM fault download");
        let single_path = PathBuf::from(single_res["downloaded_file"].as_str().unwrap());
        assert!(single_path.is_file());
        println!(
            "LIVE_GEM_ACTIVE_FAULTS single={} bytes={}",
            single_path.display(),
            single_res["downloaded_bytes"]
        );

        let dl_bundle = OpenGeodataQueryRequest {
            dataset: "gem_active_faults".to_owned(),
            tool_name: Some("download".to_owned()),
            bbox: Some([101.0, 29.0, 106.0, 33.0]),
            keyword: Some("slip_type:Reverse".to_owned()),
            output_path: Some(dl_dir.to_string_lossy().to_string()),
            ..Default::default()
        };
        let bundle_res = execute_open_geodata_query(&app_data, &dl_bundle)
            .expect("live Reverse AOI bundle download");
        println!(
            "LIVE_GEM_ACTIVE_FAULTS bundle={} bytes={} target_item_id={}",
            bundle_res["downloaded_file"],
            bundle_res["downloaded_bytes"],
            bundle_res["target_item_id"]
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gem_active_faults_20000_vertex_concave_polygon_filters_notch_fault_via_prepared_aoi() {
        let segments = 20_000usize;
        let mut ring = Vec::with_capacity(segments + 6);
        for i in 0..=segments {
            let x = 94.0 + (i as f64) / (segments as f64);
            let y = 29.0 + if i % 2 == 0 { 0.0 } else { 0.002 };
            ring.push(json!([x, y]));
        }
        ring.push(json!([95.0, 29.4]));
        ring.push(json!([94.4, 29.4]));
        ring.push(json!([94.4, 30.0]));
        ring.push(json!([94.0, 30.0]));
        ring.push(json!([94.0, 29.0]));

        let aoi_obj = json!({
            "type": "Polygon",
            "coordinates": [ring]
        })
        .as_object()
        .unwrap()
        .clone();
        let prepared = insar_provider::catalog::PreparedCatalogueAoi::from_geojson(&aoi_obj)
            .expect("20k-vertex AOI must prepare cleanly");
        assert!(!prepared.intersects_linestrings(&[vec![[94.6, 29.6], [94.9, 29.8]]]));
        assert!(prepared.intersects_linestrings(&[vec![[94.1, 29.5], [94.3, 29.8]]]));
    }
}
