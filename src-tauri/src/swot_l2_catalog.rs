//! NASA PO.DAAC SWOT Level-2 KaRIn High-Rate Land Hydrology Products (Version D)
//! CMR UMM-G search, exact local AOI polygon intersection, multi-asset selection,
//! pagination integrity protection, and Earthdata-authenticated delivery.
//!
//! Covered Version D collections (`provider=POCLOUD`):
//! - `SWOT_L2_HR_LakeSP_D`: Lake water surface elevation / area / storage Shapefile (`.zip`)
//! - `SWOT_L2_HR_RiverSP_D`: River Reach / Node vector network Shapefile (`.zip`)
//! - `SWOT_L2_HR_Raster_D`: 100 m / 250 m water surface elevation & water mask NetCDF-4 (`.nc`)

use super::*;
use serde_json::{json, Value};

pub(crate) const SWOT_L2_RESOURCE_ID: &str = "science.swot.l2-hr.hydrology.v1";
pub(crate) const SWOT_L2_DATASET_KEY: &str = "swot_l2_hydrology";
const SWOT_CMR_HOST: &str = "cmr.earthdata.nasa.gov";
pub(crate) const SWOT_L2_AUTH_ERR_MSG: &str =
    "EARTHDATA_AUTH_REQUIRED: 下载 NASA PO.DAAC SWOT L2 陆地水文产品需先在「设置 -> 数据服务账号」配置 NASA Earthdata 凭据";

const SWOT_CMR_SEARCH_TIMEOUT_SECS: u64 = 45;
const SWOT_DEFAULT_PAGE_SIZE: usize = 100;
const SWOT_DEFAULT_MAX_PAGES: usize = 4;

const ALLOWED_SWOT_DATA_HOSTS: &[&str] = &[
    "archive.swot.podaac.earthdata.nasa.gov",
    "archive.podaac.earthdata.nasa.gov",
    "data.podaac.earthdatacloud.nasa.gov",
    "data.lpdaac.earthdatacloud.nasa.gov",
];

const ALLOWED_SWOT_BROWSE_HOSTS: &[&str] = &[
    "archive.swot.podaac.earthdata.nasa.gov",
    "archive.podaac.earthdata.nasa.gov",
    "data.podaac.earthdatacloud.nasa.gov",
    "data.lpdaac.earthdatacloud.nasa.gov",
    "podaac-tools.jpl.nasa.gov",
];

pub(crate) fn default_swot_cmr_umm_url() -> String {
    format!("{}://{SWOT_CMR_HOST}/search/granules.umm_json", "https")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SwotSubproductFilter {
    All,
    LakeSp,
    RiverSp,
    Raster,
}

impl SwotSubproductFilter {
    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        let u = raw.trim().to_ascii_uppercase().replace('-', "_");
        match u.as_str() {
            "" | "ALL" => Ok(Self::All),
            "LAKESP" | "LAKE" | "SWOT_L2_HR_LAKESP_D" => Ok(Self::LakeSp),
            "RIVERSP" | "RIVER" | "SWOT_L2_HR_RIVERSP_D" => Ok(Self::RiverSp),
            "RASTER" | "SWOT_L2_HR_RASTER_D" => Ok(Self::Raster),
            other => Err(format!(
                "SWOT_L2_INVALID_SUBPRODUCT: 不支持的 SWOT L2 子产品类型 '{other}'（可选 ALL / LakeSP / RiverSP / Raster）"
            )),
        }
    }

    pub(crate) fn short_names(self) -> &'static [&'static str] {
        match self {
            Self::All => &[
                SWOT_LAKESP_D_SHORT_NAME,
                SWOT_RIVERSP_D_SHORT_NAME,
                SWOT_RASTER_D_SHORT_NAME,
            ],
            Self::LakeSp => &[SWOT_LAKESP_D_SHORT_NAME],
            Self::RiverSp => &[SWOT_RIVERSP_D_SHORT_NAME],
            Self::Raster => &[SWOT_RASTER_D_SHORT_NAME],
        }
    }

    pub(crate) fn slug(self) -> &'static str {
        match self {
            Self::All => "ALL",
            Self::LakeSp => "LakeSP",
            Self::RiverSp => "RiverSP",
            Self::Raster => "Raster",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SwotSubtypeFilter {
    All,
    Obs,
    Prior,
    Unassigned,
    Reach,
    Node,
    Res100m,
    Res250m,
}

impl SwotSubtypeFilter {
    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        let u = raw.trim().to_ascii_uppercase().replace('-', "_");
        match u.as_str() {
            "" | "ALL" => Ok(Self::All),
            "OBS" => Ok(Self::Obs),
            "PRIOR" => Ok(Self::Prior),
            "UNASSIGNED" => Ok(Self::Unassigned),
            "REACH" => Ok(Self::Reach),
            "NODE" => Ok(Self::Node),
            "100M" | "RASTER_100M" => Ok(Self::Res100m),
            "250M" | "RASTER_250M" => Ok(Self::Res250m),
            other => Err(format!(
                "SWOT_L2_INVALID_SUBTYPE: 不支持的 SWOT L2 子类型/分辨率 '{other}'（可选 ALL / Obs / Prior / Unassigned / Reach / Node / 100m / 250m）"
            )),
        }
    }

    pub(crate) fn is_compatible_with(self, subproduct: SwotSubproductFilter) -> bool {
        matches!(
            (subproduct, self),
            (_, Self::All)
                | (SwotSubproductFilter::All, _)
                | (
                    SwotSubproductFilter::LakeSp,
                    Self::Obs | Self::Prior | Self::Unassigned
                )
                | (SwotSubproductFilter::RiverSp, Self::Reach | Self::Node)
                | (SwotSubproductFilter::Raster, Self::Res100m | Self::Res250m)
        )
    }

    pub(crate) fn matches_parsed(self, subtype: Option<&str>, resolution: Option<&str>) -> bool {
        match self {
            Self::All => true,
            Self::Obs => subtype.is_some_and(|s| s.eq_ignore_ascii_case("Obs")),
            Self::Prior => subtype.is_some_and(|s| s.eq_ignore_ascii_case("Prior")),
            Self::Unassigned => subtype.is_some_and(|s| s.eq_ignore_ascii_case("Unassigned")),
            Self::Reach => subtype.is_some_and(|s| s.eq_ignore_ascii_case("Reach")),
            Self::Node => subtype.is_some_and(|s| s.eq_ignore_ascii_case("Node")),
            Self::Res100m => resolution.is_some_and(|r| r.eq_ignore_ascii_case("100m")),
            Self::Res250m => resolution.is_some_and(|r| r.eq_ignore_ascii_case("250m")),
        }
    }

    pub(crate) fn implied_subproduct(self) -> Option<SwotSubproductFilter> {
        match self {
            Self::All => None,
            Self::Obs | Self::Prior | Self::Unassigned => Some(SwotSubproductFilter::LakeSp),
            Self::Reach | Self::Node => Some(SwotSubproductFilter::RiverSp),
            Self::Res100m | Self::Res250m => Some(SwotSubproductFilter::Raster),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ParsedSwotL2Request {
    pub bbox: Option<[f64; 4]>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub subproduct: SwotSubproductFilter,
    pub subtype: SwotSubtypeFilter,
    pub cycle: Option<u32>,
    pub pass: Option<u32>,
    pub continent_code: Option<String>,
    pub target_item_id: Option<String>,
    pub is_download: bool,
    pub page_size: usize,
    pub max_pages: usize,
    pub resolved_out_dir: Option<PathBuf>,
}

fn parse_iso_date_ymd(raw: &str, label: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let ymd = trimmed.get(..10).unwrap_or(trimmed);
    if ymd.len() != 10 || chrono::NaiveDate::parse_from_str(ymd, "%Y-%m-%d").is_err() {
        return Err(format!(
            "SWOT_L2_INVALID_DATE: {label} '{trimmed}' 格式无效（应为 YYYY-MM-DD）"
        ));
    }
    Ok(ymd.to_owned())
}

fn parse_positive_bounded_u32(
    raw: &str,
    min_v: u32,
    max_v: u32,
    err_code: &str,
    label: &str,
) -> Result<u32, String> {
    let val = raw.trim().parse::<u32>().map_err(|_| {
        format!("{err_code}: {label} '{raw}' 不是有效整数（允许范围 {min_v}..={max_v}）")
    })?;
    if !(min_v..=max_v).contains(&val) {
        return Err(format!(
            "{err_code}: {label} {val} 超出有效范围（允许范围 {min_v}..={max_v}）"
        ));
    }
    Ok(val)
}

fn parse_continent_code(raw: &str) -> Result<Option<String>, String> {
    let u = raw.trim().to_ascii_uppercase();
    if u.is_empty() || u == "ALL" {
        return Ok(None);
    }
    if VALID_SWOT_CONTINENT_CODES.contains(&u.as_str()) {
        Ok(Some(u))
    } else {
        Err(format!(
            "SWOT_L2_INVALID_CONTINENT: 不支持的 SWOT 大陆流域代码 '{raw}'（可选 AF / AS / AU / EU / GR / NA / SA / SI / AR）"
        ))
    }
}

pub(crate) fn validate_swot_l2_request_stateless(
    req: &OpenGeodataQueryRequest,
) -> Result<ParsedSwotL2Request, String> {
    validate_supported_tool_name(
        req,
        &["search", "preview", "download", "full"],
        SWOT_L2_DATASET_KEY,
    )?;

    let mut start_date = req
        .start_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| parse_iso_date_ymd(s, "开始日期"))
        .transpose()?;
    let mut end_date = req
        .end_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| parse_iso_date_ymd(s, "结束日期"))
        .transpose()?;

    let mut subproduct = SwotSubproductFilter::All;
    let mut subtype = SwotSubtypeFilter::All;
    let mut cycle: Option<u32> = None;
    let mut pass: Option<u32> = None;
    let mut continent_code: Option<String> = None;
    let mut target_item_id: Option<String> = None;
    let mut kw_download = false;

    if let Some(gp) = req.gee_params.as_ref().and_then(Value::as_object) {
        if let Some(sp) = gp
            .get("subproduct")
            .or_else(|| gp.get("product_type"))
            .and_then(Value::as_str)
        {
            let trimmed = sp.trim();
            if trimmed.eq_ignore_ascii_case("RASTER_100M")
                || trimmed.eq_ignore_ascii_case("Raster 100m")
            {
                subproduct = SwotSubproductFilter::Raster;
                subtype = SwotSubtypeFilter::Res100m;
            } else if trimmed.eq_ignore_ascii_case("RASTER_250M")
                || trimmed.eq_ignore_ascii_case("Raster 250m")
            {
                subproduct = SwotSubproductFilter::Raster;
                subtype = SwotSubtypeFilter::Res250m;
            } else if !trimmed.is_empty() {
                subproduct = SwotSubproductFilter::parse(trimmed)?;
            }
        }
        if let Some(st) = gp
            .get("subtype")
            .or_else(|| gp.get("resolution"))
            .and_then(Value::as_str)
        {
            if !st.trim().is_empty() {
                subtype = SwotSubtypeFilter::parse(st)?;
            }
        }
        if let Some(c_val) = gp.get("cycle") {
            if let Some(n) = c_val.as_u64() {
                cycle = Some(parse_positive_bounded_u32(
                    &n.to_string(),
                    1,
                    999,
                    "SWOT_L2_INVALID_CYCLE",
                    "Cycle",
                )?);
            } else if let Some(s) = c_val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                cycle = Some(parse_positive_bounded_u32(
                    s,
                    1,
                    999,
                    "SWOT_L2_INVALID_CYCLE",
                    "Cycle",
                )?);
            }
        }
        if let Some(p_val) = gp.get("pass") {
            if let Some(n) = p_val.as_u64() {
                pass = Some(parse_positive_bounded_u32(
                    &n.to_string(),
                    1,
                    584,
                    "SWOT_L2_INVALID_PASS",
                    "Pass",
                )?);
            } else if let Some(s) = p_val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                pass = Some(parse_positive_bounded_u32(
                    s,
                    1,
                    584,
                    "SWOT_L2_INVALID_PASS",
                    "Pass",
                )?);
            }
        }
        if let Some(cc) = gp
            .get("continent_code")
            .or_else(|| gp.get("continent"))
            .and_then(Value::as_str)
        {
            continent_code = parse_continent_code(cc)?;
        }
        if let Some(tid) = gp
            .get("target_item_id")
            .or_else(|| gp.get("item_id"))
            .and_then(Value::as_str)
        {
            let clean = tid.trim();
            if !clean.is_empty() {
                target_item_id = Some(clean.to_owned());
            }
        }
    }

    if let Some(kw) = req.keyword.as_deref() {
        for raw_seg in kw.split('|') {
            let seg = raw_seg.trim();
            if seg.is_empty() {
                continue;
            }
            let lower = seg.to_ascii_lowercase();
            if seg.contains("..") && !lower.starts_with("item:") {
                let mut parts = seg.splitn(2, "..");
                let left = parts.next().unwrap_or("").trim();
                let right = parts.next().unwrap_or("").trim();
                if !left.is_empty() {
                    start_date = Some(parse_iso_date_ymd(left, "开始日期")?);
                }
                if !right.is_empty() {
                    end_date = Some(parse_iso_date_ymd(right, "结束日期")?);
                }
            } else if let Some(rest) = seg
                .strip_prefix("subproduct:")
                .or_else(|| seg.strip_prefix("SUBPRODUCT:"))
            {
                let r = rest.trim();
                if r.eq_ignore_ascii_case("RASTER_100M") {
                    subproduct = SwotSubproductFilter::Raster;
                    subtype = SwotSubtypeFilter::Res100m;
                } else if r.eq_ignore_ascii_case("RASTER_250M") {
                    subproduct = SwotSubproductFilter::Raster;
                    subtype = SwotSubtypeFilter::Res250m;
                } else {
                    subproduct = SwotSubproductFilter::parse(r)?;
                }
            } else if let Some(rest) = seg
                .strip_prefix("subtype:")
                .or_else(|| seg.strip_prefix("SUBTYPE:"))
                .or_else(|| seg.strip_prefix("res:"))
                .or_else(|| seg.strip_prefix("resolution:"))
            {
                subtype = SwotSubtypeFilter::parse(rest)?;
            } else if let Some(rest) = seg
                .strip_prefix("cycle:")
                .or_else(|| seg.strip_prefix("CYCLE:"))
            {
                if !rest.trim().is_empty() {
                    cycle = Some(parse_positive_bounded_u32(
                        rest,
                        1,
                        999,
                        "SWOT_L2_INVALID_CYCLE",
                        "Cycle",
                    )?);
                }
            } else if let Some(rest) = seg
                .strip_prefix("pass:")
                .or_else(|| seg.strip_prefix("PASS:"))
                .or_else(|| seg.strip_prefix("track:"))
            {
                if !rest.trim().is_empty() {
                    pass = Some(parse_positive_bounded_u32(
                        rest,
                        1,
                        584,
                        "SWOT_L2_INVALID_PASS",
                        "Pass",
                    )?);
                }
            } else if let Some(rest) = seg
                .strip_prefix("continent:")
                .or_else(|| seg.strip_prefix("CONTINENT:"))
            {
                continent_code = parse_continent_code(rest)?;
            } else if let Some(rest) = seg
                .strip_prefix("item:")
                .or_else(|| seg.strip_prefix("ITEM:"))
            {
                let clean = rest.trim();
                if !clean.is_empty() {
                    target_item_id = Some(clean.to_owned());
                }
            } else if matches!(lower.as_str(), "download" | "full") {
                kw_download = true;
            } else if matches!(lower.as_str(), "search" | "preview") {
                // explicit search/preview token
            } else if seg.eq_ignore_ascii_case("RASTER_100M") {
                subproduct = SwotSubproductFilter::Raster;
                subtype = SwotSubtypeFilter::Res100m;
            } else if seg.eq_ignore_ascii_case("RASTER_250M") {
                subproduct = SwotSubproductFilter::Raster;
                subtype = SwotSubtypeFilter::Res250m;
            } else if let Ok(sp) = SwotSubproductFilter::parse(seg) {
                subproduct = sp;
            } else if let Ok(st) = SwotSubtypeFilter::parse(seg) {
                subtype = st;
            } else {
                return Err(format!(
                    "SWOT_L2_INVALID_FILTER_TOKEN: 无法识别的筛选参数 '{seg}'"
                ));
            }
        }
    }

    if subproduct == SwotSubproductFilter::All {
        if let Some(implied) = subtype.implied_subproduct() {
            subproduct = implied;
        }
    } else if !subtype.is_compatible_with(subproduct) {
        return Err(format!(
            "SWOT_L2_INCOMPATIBLE_SUBTYPE: 子产品 {} 与子类型/分辨率筛选不匹配",
            subproduct.slug()
        ));
    }

    if let (Some(ref s), Some(ref e)) = (&start_date, &end_date) {
        if s > e {
            return Err(format!(
                "SWOT_L2_DATE_RANGE_INVERTED: 开始日期 ({s}) 不能晚于结束日期 ({e})"
            ));
        }
    }

    let is_download = kw_download || tool_name_eq(req, "download") || tool_name_eq(req, "full");

    if !(is_download && target_item_id.is_some()) {
        validate_required_bbox_with_antimeridian(req.bbox, SWOT_L2_DATASET_KEY, true)?;
    }

    let page_size = req
        .gee_params
        .as_ref()
        .and_then(|g| g.get("page_size"))
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 200))
        .unwrap_or(SWOT_DEFAULT_PAGE_SIZE);
    let max_pages = req
        .gee_params
        .as_ref()
        .and_then(|g| g.get("max_pages"))
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 10))
        .unwrap_or(SWOT_DEFAULT_MAX_PAGES);

    Ok(ParsedSwotL2Request {
        bbox: req.bbox,
        start_date,
        end_date,
        subproduct,
        subtype,
        cycle,
        pass,
        continent_code,
        target_item_id,
        is_download,
        page_size,
        max_pages,
        resolved_out_dir: None,
    })
}

fn validate_swot_l2_request_pre_side_effect(
    app_data_dir: &Path,
    req: &OpenGeodataQueryRequest,
) -> Result<ParsedSwotL2Request, String> {
    let mut parsed = validate_swot_l2_request_stateless(req)?;
    let check_dir = req
        .output_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            resolve_geodata_output_dir_checked(
                Some(s),
                app_data_dir
                    .join("geodata_downloads")
                    .join(SWOT_L2_DATASET_KEY),
                "SWOT_L2_HYDROLOGY",
            )
        })
        .transpose()?;
    parsed.resolved_out_dir = if parsed.is_download {
        Some(match check_dir {
            Some(dir) => dir,
            None => resolve_geodata_output_dir_checked(
                None,
                app_data_dir
                    .join("geodata_downloads")
                    .join(SWOT_L2_DATASET_KEY),
                "SWOT_L2_HYDROLOGY",
            )?,
        })
    } else {
        check_dir
    };
    Ok(parsed)
}

/// Streams a file's bytes through SHA-256. Read in fixed-size chunks so a
/// multi-gigabyte granule is never buffered in memory.
fn swot_sha256_file_hex(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|e| format!("SWOT_L2_SHA256_FAILED: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|e| format!("SWOT_L2_SHA256_FAILED: {e}"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let mut hex = String::with_capacity(64);
    for byte in hasher.finalize() {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

/// Writes `<file>.sha256` beside the landed science file in `sha256sum`
/// format (`"<hex>  <file name>\n"`), replacing any previous sidecar
/// atomically.
fn swot_write_sha256_sidecar(dest: &Path, file_name: &str, sha256_hex: &str) -> Result<(), String> {
    let mut sidecar_os = dest.as_os_str().to_os_string();
    sidecar_os.push(".sha256");
    let sidecar = std::path::PathBuf::from(sidecar_os);
    let mut temp_os = sidecar.as_os_str().to_os_string();
    temp_os.push(".tmp");
    let temp = std::path::PathBuf::from(temp_os);
    std::fs::write(&temp, format!("{sha256_hex}  {file_name}\n"))
        .map_err(|e| format!("SWOT_L2_SHA256_SIDECAR_FAILED: {e}"))?;
    std::fs::rename(&temp, &sidecar).map_err(|e| format!("SWOT_L2_SHA256_SIDECAR_FAILED: {e}"))
}

/// Parses a `<file>.sha256` sidecar written in `sha256sum` format
/// (`"<64-hex>  <file_name>\n"`). Returns the lowercase hex digest only when
/// the sidecar matches `expected_file_name` exactly.
fn swot_read_verified_sha256_sidecar(dest: &Path, expected_file_name: &str) -> Option<String> {
    let mut sidecar_os = dest.as_os_str().to_os_string();
    sidecar_os.push(".sha256");
    let raw = std::fs::read_to_string(std::path::PathBuf::from(sidecar_os)).ok()?;
    let line = raw.trim();
    if line.contains('\n') {
        return None;
    }
    let (digest, name) = line.split_once("  ")?;
    if name != expected_file_name
        || digest.len() != 64
        || !digest.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    Some(digest.to_ascii_lowercase())
}

pub(crate) fn is_trusted_swot_data_url(raw_url: &str, allow_debug_loopback: bool) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw_url.trim()) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.fragment().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    if allow_debug_loopback
        && parsed.scheme() == "http"
        && matches!(host.as_str(), "127.0.0.1" | "localhost")
    {
        return true;
    }
    if parsed.scheme() != "https" || parsed.port().is_some() {
        return false;
    }
    if parsed.query().is_some() {
        return false;
    }
    ALLOWED_SWOT_DATA_HOSTS.contains(&host.as_str())
}

pub(crate) fn is_trusted_swot_browse_url(raw_url: &str, allow_debug_loopback: bool) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw_url.trim()) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.fragment().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    if allow_debug_loopback
        && parsed.scheme() == "http"
        && matches!(host.as_str(), "127.0.0.1" | "localhost")
    {
        return true;
    }
    if parsed.scheme() != "https" || parsed.port().is_some() {
        return false;
    }
    ALLOWED_SWOT_BROWSE_HOSTS.contains(&host.as_str())
        || (host.ends_with(".earthdatacloud.nasa.gov")
            && host.len() > ".earthdatacloud.nasa.gov".len()
            && !host.starts_with('.'))
}

pub(crate) use insar_application_service::swot_filename::{
    parse_swot_asset_metadata, SWOT_LAKESP_D_SHORT_NAME, SWOT_RASTER_D_SHORT_NAME,
    SWOT_RIVERSP_D_SHORT_NAME, VALID_SWOT_CONTINENT_CODES,
};

fn extract_archive_size_bytes(
    umm: &Value,
    target_file_name: &str,
    single_asset: bool,
) -> Option<u64> {
    let arr = umm
        .pointer("/DataGranule/ArchiveAndDistributionInformation")
        .and_then(Value::as_array)?;
    let size_from_entry = |info: &Value| -> Option<u64> {
        if let Some(bytes) = info.get("SizeInBytes").and_then(Value::as_u64) {
            if bytes > 0 {
                return Some(bytes);
            }
        }
        let val = info.get("Size").and_then(Value::as_f64)?;
        if !val.is_finite() || val <= 0.0 {
            return None;
        }
        let unit = info
            .get("SizeUnit")
            .and_then(Value::as_str)
            .unwrap_or("MB")
            .trim()
            .to_ascii_uppercase();
        let mult = match unit.as_str() {
            "B" | "BYTE" | "BYTES" => 1.0,
            "KB" | "KILOBYTE" | "KILOBYTES" => 1024.0,
            "MB" | "MEGABYTE" | "MEGABYTES" => 1024.0 * 1024.0,
            "GB" | "GIGABYTE" | "GIGABYTES" => 1024.0 * 1024.0 * 1024.0,
            "TB" | "TERABYTE" | "TERABYTES" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
            _ => 1.0,
        };
        Some((val * mult).round() as u64)
    };

    for info in arr {
        if let Some(name) = info.get("Name").and_then(Value::as_str) {
            let base = name.rsplit('/').next().unwrap_or(name);
            if base.eq_ignore_ascii_case(target_file_name) {
                if let Some(sz) = size_from_entry(info) {
                    return Some(sz);
                }
            }
        }
        // UMM-G packages list the individual members under `Files[]`.
        if let Some(files) = info.get("Files").and_then(Value::as_array) {
            for file in files {
                if let Some(name) = file.get("Name").and_then(Value::as_str) {
                    let base = name.rsplit('/').next().unwrap_or(name);
                    if base.eq_ignore_ascii_case(target_file_name) {
                        if let Some(sz) = size_from_entry(file) {
                            return Some(sz);
                        }
                    }
                }
            }
        }
    }
    if single_asset && arr.len() == 1 {
        return size_from_entry(&arr[0]);
    }
    None
}

/// Normalizes a UMM-G `Checksum/Algorithm` value (for example `MD5`,
/// `SHA-512`, `SHA512`) to the lower-case name the download verifier parses.
fn normalize_umm_checksum_algorithm(raw: &str) -> Option<&'static str> {
    let compact: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    match compact.as_str() {
        "md5" => Some("md5"),
        "sha1" => Some("sha1"),
        "sha256" => Some("sha256"),
        "sha512" => Some("sha512"),
        _ => None,
    }
}

fn umm_entry_checksum(info: &Value) -> Option<(String, String)> {
    let checksum = info.get("Checksum")?;
    let algorithm = checksum
        .get("Algorithm")
        .and_then(Value::as_str)
        .and_then(normalize_umm_checksum_algorithm)?;
    let value = checksum
        .get("Value")
        .and_then(Value::as_str)?
        .trim()
        .to_ascii_lowercase();
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some((algorithm.to_owned(), value))
}

/// Extracts the PO.DAAC CMR UMM-G granule checksum (`Algorithm`, `Value`) for
/// `target_file_name` from `DataGranule/ArchiveAndDistributionInformation`,
/// including the `Files[]` members of a UMM-G package.
fn extract_swot_checksum(
    umm: &Value,
    target_file_name: &str,
    single_asset: bool,
) -> Option<(String, String)> {
    let arr = umm
        .pointer("/DataGranule/ArchiveAndDistributionInformation")
        .and_then(Value::as_array)?;
    for info in arr {
        if let Some(name) = info.get("Name").and_then(Value::as_str) {
            let base = name.rsplit('/').next().unwrap_or(name);
            if base.eq_ignore_ascii_case(target_file_name) {
                if let Some(checksum) = umm_entry_checksum(info) {
                    return Some(checksum);
                }
            }
        }
        if let Some(files) = info.get("Files").and_then(Value::as_array) {
            for file in files {
                if let Some(name) = file.get("Name").and_then(Value::as_str) {
                    let base = name.rsplit('/').next().unwrap_or(name);
                    if base.eq_ignore_ascii_case(target_file_name) {
                        if let Some(checksum) = umm_entry_checksum(file) {
                            return Some(checksum);
                        }
                    }
                }
            }
        }
    }
    if single_asset && arr.len() == 1 {
        return umm_entry_checksum(&arr[0]);
    }
    None
}

fn is_primary_swot_science_filename(file_name: &str, short_name: &str) -> bool {
    let lower = file_name.trim().to_ascii_lowercase();
    if lower.is_empty()
        || lower.contains('/')
        || lower.contains('\\')
        || lower.ends_with(".dmrpp")
        || lower.ends_with(".xml")
        || lower.ends_with(".json")
        || lower.ends_with(".cfg")
        || lower.ends_with(".md5")
        || lower.ends_with(".sha256")
        || lower.ends_with(".txt")
        || lower.ends_with(".pdf")
        || lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
    {
        return false;
    }
    if short_name.eq_ignore_ascii_case(SWOT_RASTER_D_SHORT_NAME)
        || lower.contains("swot_l2_hr_raster")
    {
        lower.ends_with(".nc")
    } else if short_name.eq_ignore_ascii_case(SWOT_LAKESP_D_SHORT_NAME)
        || short_name.eq_ignore_ascii_case(SWOT_RIVERSP_D_SHORT_NAME)
        || lower.contains("swot_l2_hr_lakesp")
        || lower.contains("swot_l2_hr_riversp")
    {
        lower.ends_with(".zip")
    } else {
        lower.ends_with(".zip") || lower.ends_with(".nc")
    }
}

fn extract_swot_umm_items(
    entry: &Value,
    fallback_bbox: [f64; 4],
    check_out_dir: Option<&Path>,
    allow_debug_loopback: bool,
) -> Vec<Value> {
    let meta = &entry["meta"];
    let umm = &entry["umm"];
    let Some(granule_ur) = umm["GranuleUR"]
        .as_str()
        .or_else(|| meta["native-id"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Vec::new();
    };

    let collection_concept_id = meta
        .get("collection-concept-id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let umm_short_name = umm
        .pointer("/CollectionReference/ShortName")
        .and_then(Value::as_str)
        .unwrap_or("");

    let start_dt = umm
        .pointer("/TemporalExtent/RangeDateTime/BeginningDateTime")
        .and_then(Value::as_str)
        .or_else(|| {
            umm.pointer("/TemporalExtent/SingleDateTime")
                .and_then(Value::as_str)
        })
        .unwrap_or("")
        .trim()
        .to_owned();
    let end_dt = umm
        .pointer("/TemporalExtent/RangeDateTime/EndingDateTime")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut science_assets: Vec<(String, String)> = Vec::new();
    let mut browse_preferred: Option<String> = None;
    let mut browse_fallback: Option<String> = None;

    if let Some(links) = umm.get("RelatedUrls").and_then(Value::as_array) {
        for lnk in links {
            let Some(raw_url) = lnk.get("URL").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            let url_type = lnk.get("Type").and_then(Value::as_str).unwrap_or("").trim();
            let url_subtype = lnk
                .get("Subtype")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let clean_path = raw_url.split(['?', '#']).next().unwrap_or("");
            let clean_lower = clean_path.to_ascii_lowercase();

            if (url_type.eq_ignore_ascii_case("GET DATA")
                || url_type.eq_ignore_ascii_case("GET DATA VIA DIRECT ACCESS"))
                && !url_subtype.to_ascii_uppercase().contains("OPENDAP")
                && !clean_lower.contains("/opendap/")
                && !clean_lower.contains("s3credentials")
                && is_trusted_swot_data_url(raw_url, allow_debug_loopback)
            {
                let file_name = clean_path.rsplit('/').next().unwrap_or("").trim();
                if is_primary_swot_science_filename(file_name, umm_short_name)
                    && !science_assets
                        .iter()
                        .any(|(existing_name, _)| existing_name.eq_ignore_ascii_case(file_name))
                {
                    science_assets.push((file_name.to_owned(), raw_url.to_owned()));
                }
            } else if (url_type.eq_ignore_ascii_case("GET RELATED VISUALIZATION")
                || url_subtype.to_ascii_uppercase().contains("BROWSE"))
                && (clean_lower.ends_with(".png")
                    || clean_lower.ends_with(".jpg")
                    || clean_lower.ends_with(".jpeg")
                    || clean_lower.ends_with(".webp"))
                && is_trusted_swot_browse_url(raw_url, allow_debug_loopback)
            {
                if clean_lower.contains("thumb") || clean_lower.contains("low-res") {
                    if browse_preferred.is_none() {
                        browse_preferred = Some(raw_url.to_owned());
                    }
                } else if browse_fallback.is_none() {
                    browse_fallback = Some(raw_url.to_owned());
                }
            }
        }
    }

    if science_assets.is_empty() {
        return Vec::new();
    }

    let (item_bbox, geometry) =
        insar_provider::asf::nisar_catalog::umm_spatial_polygon_and_bbox(umm, fallback_bbox);
    let geometry_source = classify_umm_geometry_source(umm);
    let browse_url = browse_preferred.or(browse_fallback);
    let is_single_asset = science_assets.len() == 1;
    let mut out = Vec::with_capacity(science_assets.len());

    for (file_name, data_url) in science_assets {
        let parsed_meta = parse_swot_asset_metadata(&file_name, umm_short_name, umm);
        let stem = file_name
            .strip_suffix(".zip")
            .or_else(|| file_name.strip_suffix(".ZIP"))
            .or_else(|| file_name.strip_suffix(".nc"))
            .or_else(|| file_name.strip_suffix(".NC"))
            .unwrap_or(&file_name)
            .to_owned();
        let size_bytes = extract_archive_size_bytes(umm, &file_name, is_single_asset);
        let checksum = extract_swot_checksum(umm, &file_name, is_single_asset);
        let product_type_badge = if let Some(ref res) = parsed_meta.resolution {
            format!("Raster {res}")
        } else if let Some(ref st) = parsed_meta.subtype {
            format!("{} ({st})", parsed_meta.subproduct)
        } else {
            parsed_meta.subproduct.clone()
        };

        let existing_local_path = check_out_dir.and_then(|dir| {
            let cand = dir.join(&file_name);
            if matches!(
                insar_download::probe_existing_path(&cand),
                Ok(insar_download::StructuralIntegrity::Intact)
            ) {
                Some(cand.to_string_lossy().to_string())
            } else {
                None
            }
        });
        let format_ext = if file_name.to_ascii_lowercase().ends_with(".nc") {
            "NetCDF-4 (.nc)"
        } else {
            "Shapefile (.zip)"
        };

        let checksum_algorithm = checksum.as_ref().map(|(algorithm, _)| algorithm.clone());
        let checksum_value = checksum.as_ref().map(|(_, value)| value.clone());
        let product_level = parsed_meta
            .resolution
            .as_ref()
            .map(|r| format!("Raster {r}"))
            .unwrap_or_else(|| parsed_meta.subproduct.clone());
        out.push(json!({
            "id": stem,
            "granule_ur": granule_ur,
            "title": file_name,
            "file_name": file_name,
            "short_name": parsed_meta.short_name,
            "collection": parsed_meta.short_name,
            "collection_concept_id": collection_concept_id,
            "platform": "SWOT",
            "instrument": "KaRIn",
            "processing_level": "L2",
            "release_tier": "D",
            "crid": parsed_meta.crid,
            "subproduct": parsed_meta.subproduct,
            "subtype": parsed_meta.subtype,
            "resolution": parsed_meta.resolution,
            "product_type": product_type_badge,
            "product_level": product_level,
            "format_label": format_ext,
            "cycle": parsed_meta.cycle,
            "pass": parsed_meta.pass,
            "track": parsed_meta.pass,
            "path": parsed_meta.pass,
            "relative_orbit": parsed_meta.pass,
            "continent_code": parsed_meta.continent_code,
            "tile_id": parsed_meta.tile_id,
            "utm_zone": parsed_meta.utm_zone,
            "datetime": start_dt,
            "end_date": end_dt,
            "href": data_url,
            "data_url": data_url,
            "download_url": data_url,
            "browse_url": browse_url,
            "thumbnail_url": browse_url,
            "preview_url": browse_url,
            "size_bytes": size_bytes,
            "file_size_bytes": size_bytes,
            "file_size": size_bytes,
            "checksum_algorithm": checksum_algorithm,
            "checksum_value": checksum_value,
            "bbox": item_bbox,
            "geometry": geometry,
            "geometry_source": geometry_source,
            "is_continental_pass": matches!(parsed_meta.subproduct.as_str(), "LakeSP" | "RiverSP"),
            "already_downloaded": existing_local_path.is_some(),
            "local_file_path": existing_local_path,
        }));
    }

    out
}

fn is_degenerate_whole_earth_bbox(w: f64, s: f64, e: f64, n: f64) -> bool {
    if !w.is_finite() || !s.is_finite() || !e.is_finite() || !n.is_finite() {
        return true;
    }
    let lon_span = if w <= e {
        e - w
    } else {
        (180.0 - w) + (e + 180.0)
    };
    let lat_span = (n - s).abs();
    lon_span >= 180.0 && lat_span >= 170.0
}

fn parse_utm_zone_token(token: &str) -> Option<(u8, Option<char>)> {
    let bytes = token.as_bytes();
    if bytes.len() == 3 && bytes[0].is_ascii_digit() && bytes[1].is_ascii_digit() {
        let band = bytes[2].to_ascii_uppercase();
        if (b'C'..=b'X').contains(&band) && band != b'I' && band != b'O' {
            let zone = (bytes[0] - b'0') * 10 + (bytes[1] - b'0');
            if (1..=60).contains(&zone) {
                return Some((zone, Some(band as char)));
            }
        }
    }
    None
}

fn parse_swot_utm_zone_from_text(text: &str) -> Option<(u8, Option<char>)> {
    for part in text.split('_') {
        if let Some(rest) = part
            .strip_prefix("UTM")
            .or_else(|| part.strip_prefix("utm"))
        {
            if let Some(parsed) = parse_utm_zone_token(rest) {
                return Some(parsed);
            }
        }
    }
    None
}

fn parse_swot_utm_zone_number(item: &Value) -> Option<(u8, Option<char>)> {
    if let Some(raw_zone) = item.get("utm_zone").and_then(Value::as_str) {
        let trimmed = raw_zone.trim();
        let stripped = trimmed
            .strip_prefix("UTM")
            .or_else(|| trimmed.strip_prefix("utm"))
            .unwrap_or(trimmed);
        if let Some(parsed) = parse_utm_zone_token(stripped) {
            return Some(parsed);
        }
    }
    for key in ["granule_ur", "title", "id"] {
        if let Some(text) = item.get(key).and_then(Value::as_str) {
            if let Some(parsed) = parse_swot_utm_zone_from_text(text) {
                return Some(parsed);
            }
        }
    }
    None
}

fn swot_utm_zone_overlaps_search_bbox(zone: u8, band: Option<char>, search_bbox: [f64; 4]) -> bool {
    let (zone_west, zone_east) = match (band, zone) {
        (Some('V'), 31) => (0.0, 3.0),
        (Some('V'), 32) => (3.0, 12.0),
        (Some('X'), 31) => (0.0, 9.0),
        (Some('X'), 33) => (9.0, 21.0),
        (Some('X'), 35) => (21.0, 33.0),
        (Some('X'), 37) => (33.0, 42.0),
        _ => ((zone - 1) as f64 * 6.0 - 180.0, zone as f64 * 6.0 - 180.0),
    };
    let max_abs_lat = search_bbox[1].abs().max(search_bbox[3].abs());
    let cos_lat = max_abs_lat.min(82.0).to_radians().cos().max(0.1);
    let buffer_deg = (180.0 / (111.0 * cos_lat)).clamp(2.5, 15.0);
    let buf_w = zone_west - buffer_deg;
    let buf_e = zone_east + buffer_deg;
    let zone_intervals: Vec<(f64, f64)> = if buf_w < -180.0 {
        vec![(buf_w + 360.0, 180.0), (-180.0, buf_e)]
    } else if buf_e > 180.0 {
        vec![(buf_w, 180.0), (-180.0, buf_e - 360.0)]
    } else {
        vec![(buf_w, buf_e)]
    };
    let search_lons = lon_intervals_for_bbox(search_bbox[0], search_bbox[2]);
    for &(zw, ze) in &zone_intervals {
        for &(sw, se) in &search_lons {
            if ze > sw && zw < se {
                return true;
            }
        }
    }
    false
}

fn classify_umm_geometry_source(umm: &Value) -> &'static str {
    let has_valid_gpolygon = umm
        .pointer("/SpatialExtent/HorizontalSpatialDomain/Geometry/GPolygons")
        .and_then(Value::as_array)
        .is_some_and(|polys| {
            polys.iter().any(|poly| {
                poly.pointer("/Boundary/Points")
                    .and_then(Value::as_array)
                    .is_some_and(|pts| pts.len() >= 3)
            })
        });
    if has_valid_gpolygon {
        return "gpolygon";
    }
    let has_non_degenerate_rect = umm
        .pointer("/SpatialExtent/HorizontalSpatialDomain/Geometry/BoundingRectangles/0")
        .is_some_and(|rect| {
            let (Some(w), Some(s), Some(e), Some(n)) = (
                rect.get("WestBoundingCoordinate").and_then(Value::as_f64),
                rect.get("SouthBoundingCoordinate").and_then(Value::as_f64),
                rect.get("EastBoundingCoordinate").and_then(Value::as_f64),
                rect.get("NorthBoundingCoordinate").and_then(Value::as_f64),
            ) else {
                return false;
            };
            !is_degenerate_whole_earth_bbox(w, s, e, n)
        });
    if has_non_degenerate_rect {
        "bounding_rectangle"
    } else {
        "fallback_bbox"
    }
}

fn lon_intervals_for_bbox(west: f64, east: f64) -> Vec<(f64, f64)> {
    if !west.is_finite() || !east.is_finite() {
        return Vec::new();
    }
    if west <= east {
        vec![(west, east)]
    } else {
        vec![(west, 180.0), (-180.0, east)]
    }
}

fn bboxes_overlap_antimeridian_aware(a: [f64; 4], b: [f64; 4]) -> bool {
    if a[3] <= b[1] || a[1] >= b[3] {
        return false;
    }
    let a_lons = lon_intervals_for_bbox(a[0], a[2]);
    let b_lons = lon_intervals_for_bbox(b[0], b[2]);
    for &(aw, ae) in &a_lons {
        for &(bw, be) in &b_lons {
            if ae > bw && aw < be {
                return true;
            }
        }
    }
    false
}

fn swot_item_matches_search_bbox(item: &Value, search_bbox: [f64; 4]) -> bool {
    if item.get("geometry_source").and_then(Value::as_str) == Some("fallback_bbox") {
        return false;
    }
    if let Some(arr) = item.get("bbox").and_then(Value::as_array) {
        if arr.len() >= 4 {
            if let (Some(w), Some(s), Some(e), Some(n)) = (
                arr[0].as_f64(),
                arr[1].as_f64(),
                arr[2].as_f64(),
                arr[3].as_f64(),
            ) {
                if is_degenerate_whole_earth_bbox(w, s, e, n) {
                    return false;
                }
                if let Some((zone, band)) = parse_swot_utm_zone_number(item) {
                    if !swot_utm_zone_overlaps_search_bbox(zone, band, search_bbox) {
                        return false;
                    }
                }
                if !bboxes_overlap_antimeridian_aware([w, s, e, n], search_bbox) {
                    return false;
                }
                return true;
            }
        }
    }
    false
}

fn confirm_swot_item_matches_filters(item: &Value, parsed: &ParsedSwotL2Request) -> bool {
    if parsed.start_date.is_some() || parsed.end_date.is_some() {
        let start_ymd = item
            .get("datetime")
            .and_then(Value::as_str)
            .and_then(|s| s.get(..10))
            .filter(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").is_ok());
        let end_ymd = item
            .get("end_date")
            .and_then(Value::as_str)
            .and_then(|s| s.get(..10))
            .filter(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").is_ok())
            .or(start_ymd);
        let (Some(item_s), Some(item_e)) = (start_ymd, end_ymd) else {
            return false;
        };
        if let Some(ref req_s) = parsed.start_date {
            if item_e < req_s.as_str() {
                return false;
            }
        }
        if let Some(ref req_e) = parsed.end_date {
            if item_s > req_e.as_str() {
                return false;
            }
        }
    }

    match parsed.subproduct {
        SwotSubproductFilter::All => {}
        SwotSubproductFilter::LakeSp => {
            if item.get("subproduct").and_then(Value::as_str) != Some("LakeSP") {
                return false;
            }
        }
        SwotSubproductFilter::RiverSp => {
            if item.get("subproduct").and_then(Value::as_str) != Some("RiverSP") {
                return false;
            }
        }
        SwotSubproductFilter::Raster => {
            if item.get("subproduct").and_then(Value::as_str) != Some("Raster") {
                return false;
            }
        }
    }

    if !parsed.subtype.matches_parsed(
        item.get("subtype").and_then(Value::as_str),
        item.get("resolution").and_then(Value::as_str),
    ) {
        return false;
    }

    if let Some(req_cycle) = parsed.cycle {
        if item.get("cycle").and_then(Value::as_u64) != Some(u64::from(req_cycle)) {
            return false;
        }
    }
    if let Some(req_pass) = parsed.pass {
        if item.get("pass").and_then(Value::as_u64) != Some(u64::from(req_pass)) {
            return false;
        }
    }
    if let Some(ref req_cc) = parsed.continent_code {
        // Raster granules are UTM-tiled and carry no continent code token.
        if item.get("subproduct").and_then(Value::as_str) != Some("Raster") {
            let item_cc = item.get("continent_code").and_then(Value::as_str);
            if !item_cc.is_some_and(|c| c.eq_ignore_ascii_case(req_cc)) {
                return false;
            }
        }
    }

    true
}

fn build_swot_cmr_page_url(
    base_url: &str,
    parsed: &ParsedSwotL2Request,
    page_num: usize,
) -> Result<String, String> {
    let mut url = reqwest::Url::parse(base_url.trim())
        .map_err(|e| format!("SWOT_L2_INVALID_CMR_URL: {e}"))?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("provider", "POCLOUD");
        // Subtype filters narrow the CMR collections (Obs/Prior/Unassigned are
        // LakeSP only, Reach/Node are RiverSP only, 100m/250m are Raster only)
        // so archive-wide subtype queries are not pushed off early pages.
        let short_names: &[&str] = match parsed.subtype.implied_subproduct() {
            Some(implied) => implied.short_names(),
            None => parsed.subproduct.short_names(),
        };
        for sn in short_names {
            qp.append_pair("short_name[]", sn);
        }
        qp.append_pair("page_size", &parsed.page_size.to_string());
        qp.append_pair("page_num", &page_num.to_string());
        qp.append_pair("sort_key", "-start_date");

        if let Some(bbox) = parsed.bbox {
            // Strict invariant: ALWAYS pass outer bounding box to CMR to prevent
            // multi-vertex study area polygons from hitting CMR vertex limits.
            qp.append_pair(
                "bounding_box",
                &format!("{},{},{},{}", bbox[0], bbox[1], bbox[2], bbox[3]),
            );
        }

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

        // Push cycle / pass / continent / resolution wildcard pattern down to
        // CMR readable_granule_name so narrow orbital filters across multi-year
        // windows are not pushed off early pages, while keeping exact local
        // parsing confirmation as the source of truth.
        let raster_prefix = match parsed.subtype {
            SwotSubtypeFilter::Res100m => Some("Raster_100m"),
            SwotSubtypeFilter::Res250m => Some("Raster_250m"),
            _ => None,
        };
        let pattern = if let Some(res) = raster_prefix {
            match (parsed.cycle, parsed.pass) {
                (Some(c), Some(p)) => Some(format!("*{res}*_{c:03}_{p:03}_*")),
                (Some(c), None) => Some(format!("*{res}*_{c:03}_???_*")),
                (None, Some(p)) => Some(format!("*{res}*_???_{p:03}_*")),
                (None, None) => Some(format!("*{res}*")),
            }
        } else {
            // Raster file names carry no continent token; only LakeSP/RiverSP
            // granules embed the 2-letter continent code.
            let continent = parsed
                .continent_code
                .as_deref()
                .filter(|_| parsed.subproduct != SwotSubproductFilter::Raster);
            match (parsed.cycle, parsed.pass, continent) {
                (Some(c), Some(p), Some(cc)) => Some(format!("*_{c:03}_{p:03}_{cc}_*")),
                (Some(c), Some(p), None) => Some(format!("*_{c:03}_{p:03}_*")),
                (Some(c), None, Some(cc)) => Some(format!("*_{c:03}_???_{cc}_*")),
                (Some(c), None, None) => Some(format!("*_{c:03}_???_*")),
                (None, Some(p), Some(cc)) => Some(format!("*_???_{p:03}_{cc}_*")),
                (None, Some(p), None) => Some(format!("*_???_{p:03}_*")),
                (None, None, Some(cc)) => Some(format!("*_{cc}_*")),
                (None, None, None) => None,
            }
        };
        if let Some(pat) = pattern {
            qp.append_pair("options[readable_granule_name][pattern]", "true");
            qp.append_pair("readable_granule_name[]", &pat);
        }
    }
    Ok(url.to_string())
}

fn build_swot_cmr_target_lookup_url(
    base_url: &str,
    subproduct: SwotSubproductFilter,
    target_id: &str,
) -> Result<String, String> {
    let mut url = reqwest::Url::parse(base_url.trim())
        .map_err(|e| format!("SWOT_L2_INVALID_CMR_URL: {e}"))?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("provider", "POCLOUD");
        for sn in subproduct.short_names() {
            qp.append_pair("short_name[]", sn);
        }
        // In LakeSP/RiverSP, an asset stem like SWOT_L2_HR_RiverSP_Reach_015_241_AS_...
        // may come from parent GranuleUR SWOT_L2_HR_RiverSP_015_241_AS_...
        let mut candidate_urs = vec![target_id.to_owned()];
        for sub_tok in ["_Obs_", "_Prior_", "_Unassigned_", "_Reach_", "_Node_"] {
            if target_id.contains(sub_tok) {
                candidate_urs.push(target_id.replacen(sub_tok, "_", 1));
            }
        }
        for ur in candidate_urs {
            qp.append_pair("readable_granule_name[]", &ur);
        }
        qp.append_pair("page_size", "10");
    }
    Ok(url.to_string())
}

struct CmrPageFetchResult {
    items: Vec<Value>,
    cmr_hits: Option<usize>,
}

fn fetch_swot_cmr_umm_page(
    app_data_dir: &Path,
    url: &str,
    allow_debug_loopback: bool,
    context_tag: &str,
) -> Result<CmrPageFetchResult, String> {
    fn is_swot_cmr_host(host: &str) -> bool {
        host.trim().eq_ignore_ascii_case("cmr.earthdata.nasa.gov")
    }
    let resp = execute_ssrf_guarded_get(
        app_data_dir,
        url,
        None,
        None,
        Some(is_swot_cmr_host),
        allow_debug_loopback,
        SWOT_CMR_SEARCH_TIMEOUT_SECS,
        context_tag,
    )?;
    let status = resp.status();
    let code = status.as_u16();
    if !status.is_success() {
        return match code {
            401 | 403 => Err(format!(
                "SWOT_L2_CMR_AUTH_REJECTED: NASA CMR 拒绝访问 (HTTP {code})"
            )),
            429 => Err(
                "SWOT_L2_CMR_RATE_LIMITED: NASA CMR 请求过于频繁触发限流 (HTTP 429)，请稍后重试"
                    .to_owned(),
            ),
            500..=599 => Err(format!(
                "SWOT_L2_CMR_UPSTREAM_UNAVAILABLE: NASA CMR 上游服务暂时不可用 (HTTP {code})，绝不降级为空结果，请稍后重试"
            )),
            _ => Err(format!(
                "SWOT_L2_CMR_HTTP_{code}: NASA CMR 检索失败 (HTTP {code})"
            )),
        };
    }

    let cmr_hits = match resp.headers().get("cmr-hits") {
        Some(hdr) => {
            let text = hdr.to_str().map_err(|_| {
                "SWOT_L2_CMR_INVALID_HITS_HEADER: CMR-Hits 响应头编码无效".to_owned()
            })?;
            let parsed_hits = text.trim().parse::<usize>().map_err(|_| {
                format!("SWOT_L2_CMR_INVALID_HITS_HEADER: CMR-Hits 响应头 '{text}' 不是非负整数")
            })?;
            Some(parsed_hits)
        }
        None => None,
    };

    let payload = read_json_response_bounded(resp, MAX_JSON_METADATA_BYTES, context_tag)?;
    let Some(entries) = payload.get("items").and_then(Value::as_array) else {
        return Err(
            "SWOT_L2_CMR_MALFORMED_RESPONSE: NASA CMR UMM-G 响应缺少 items 数组".to_owned(),
        );
    };

    Ok(CmrPageFetchResult {
        items: entries.clone(),
        cmr_hits,
    })
}

pub(crate) fn execute_swot_l2_query(
    app_data_dir: &Path,
    req: &OpenGeodataQueryRequest,
) -> Result<Value, String> {
    let cmr_url = default_swot_cmr_umm_url();
    execute_swot_l2_query_with_hooks(app_data_dir, req, &cmr_url, false, None)
}

pub(crate) fn execute_swot_l2_query_with_hooks(
    app_data_dir: &Path,
    req: &OpenGeodataQueryRequest,
    cmr_umm_url: &str,
    allow_debug_loopback: bool,
    bearer_override: Option<&str>,
) -> Result<Value, String> {
    let parsed = validate_swot_l2_request_pre_side_effect(app_data_dir, req)?;
    let check_out_dir = parsed.resolved_out_dir.as_deref();
    let fallback_bbox = parsed.bbox.unwrap_or([-180.0, -90.0, 180.0, 90.0]);

    // Single-granule direct download (Agent / CLI tool execution):
    if parsed.is_download && parsed.target_item_id.is_some() {
        let target_id = parsed
            .target_item_id
            .as_deref()
            .expect("checked target_item_id");

        let lookup_url =
            build_swot_cmr_target_lookup_url(cmr_umm_url, parsed.subproduct, target_id)?;
        let page = fetch_swot_cmr_umm_page(
            app_data_dir,
            &lookup_url,
            allow_debug_loopback,
            "SWOT_L2_GRANULE_LOOKUP",
        )?;
        let matched = page
            .items
            .iter()
            .flat_map(|e| {
                extract_swot_umm_items(e, fallback_bbox, check_out_dir, allow_debug_loopback)
            })
            .find(|it| {
                it["id"].as_str() == Some(target_id)
                    || it["granule_ur"].as_str() == Some(target_id)
                    || it["file_name"].as_str() == Some(target_id)
            })
            .ok_or_else(|| {
                format!(
                    "SWOT_L2_TARGET_NOT_FOUND: 未在 NASA PO.DAAC CMR 中找到目标产品 {target_id}"
                )
            })?;

        let data_url = matched["download_url"].as_str().unwrap_or("").to_owned();
        let file_name = matched["file_name"].as_str().unwrap_or("").to_owned();
        if !is_trusted_swot_data_url(&data_url, allow_debug_loopback) || file_name.is_empty() {
            return Err(format!(
                "SSRF_REJECTED_ASSET_HOST: SWOT 资产链接未通过 PO.DAAC 主机白名单校验 ({target_id})"
            ));
        }
        let out_dir = parsed
            .resolved_out_dir
            .as_ref()
            .ok_or_else(|| "SWOT_L2_MISSING_OUTPUT_DIR: 缺少有效的下载保存目录".to_owned())?;
        let safe_name = Path::new(&file_name)
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| *s == file_name && !s.contains(['/', '\\', '\0']))
            .ok_or_else(|| "SWOT_L2_UNSAFE_FILENAME: 远端文件名包含非法路径字符".to_owned())?;
        let dest = out_dir.join(safe_name);
        let expected_ext = if safe_name.to_ascii_lowercase().ends_with(".nc") {
            "nc"
        } else {
            "zip"
        };
        // The PO.DAAC checksum (when the UMM-G granule carries one) is verified
        // both before reusing an existing local file and on freshly streamed
        // bytes before they replace any existing file.
        let expected_checksum = matched["checksum_algorithm"]
            .as_str()
            .zip(matched["checksum_value"].as_str())
            .and_then(|(algorithm, value)| {
                insar_download::ExpectedChecksum::new(algorithm, value).ok()
            });

        // Reuse an existing file only when it passes structural integrity AND
        // byte-level verification (provider UMM checksum, or matching durable
        // `<file>.sha256` sidecar when the provider omits a checksum).
        if dest.is_file()
            && matches!(
                insar_download::probe_existing_path(&dest),
                Ok(insar_download::StructuralIntegrity::Intact)
            )
            && std::fs::File::open(&dest).ok().is_some_and(|mut f| {
                validate_science_artifact_open_file(&mut f, expected_ext).is_ok()
            })
        {
            let verified_sha256 = if let Some(checksum) = expected_checksum.as_ref() {
                if insar_download::verify_file_checksum(&dest, checksum).is_ok() {
                    swot_sha256_file_hex(&dest).ok()
                } else {
                    None
                }
            } else if let Some(expected_sha) = swot_read_verified_sha256_sidecar(&dest, safe_name) {
                swot_sha256_file_hex(&dest)
                    .ok()
                    .filter(|actual| actual == &expected_sha)
            } else {
                None
            };
            if let (Some(sha256), Ok(meta)) = (verified_sha256, std::fs::metadata(&dest)) {
                let path_str = dest.to_string_lossy().to_string();
                return Ok(json!({
                    "ok": true,
                    "dataset": SWOT_L2_DATASET_KEY,
                    "resource_id": SWOT_L2_RESOURCE_ID,
                    "provider": "NASA PO.DAAC",
                    "already_exists": true,
                    "target_item_id": target_id,
                    "downloaded_file": path_str,
                    "downloaded_path": path_str,
                    "downloaded_bytes": meta.len(),
                    "sha256": sha256,
                    "checksum_verified": expected_checksum.is_some(),
                    "count": 0,
                    "items": [],
                }));
            }
        }

        let auth = if let Some(tok) = bearer_override {
            insar_download::TransferAuth::bearer(tok)
                .map_err(|e| format!("SWOT_L2_AUTH_ERR: {e}"))?
        } else {
            let m = resolve_earthdata_auth_materials(SWOT_L2_AUTH_ERR_MSG)?;
            crate::direct_download_bridge::transfer_auth_from_parts(
                m.bearer.as_deref(),
                m.basic.as_ref(),
            )?
        };
        let declared_size = matched["file_size_bytes"].as_u64().filter(|size| *size > 0);
        // The SHA-256 of the staged bytes is always computed so a checksum-less
        // granule still lands with a durable `<file>.sha256` integrity record.
        let mut staged_sha256: Option<String> = None;
        let context_tag = format!("SWOT_L2_DOWNLOAD ({target_id})");
        let done = crate::direct_download_bridge::download_direct_validated_with_redirect_allowlist(
            crate::direct_download_bridge::DirectBridgeParams {
                app_data_dir,
                url: &data_url,
                dest: &dest,
                domain_profile: insar_download::DomainProfile::AsfEarthdata,
                max_bytes: MAX_SCIENCE_DOWNLOAD_BYTES,
                expected_size: declared_size,
                checksum: expected_checksum.clone(),
                strict_part_context: expected_checksum.is_none(),
                allow_loopback: allow_debug_loopback,
                timeout_secs: 600,
                context_tag: &context_tag,
                host_allowlist_fn: Some(is_trusted_edl_or_science_host),
                cancel_flag: None,
            },
            &auth,
            is_trusted_edl_redirect_host,
            |f, staging_path| {
                validate_science_artifact_open_file(f, expected_ext)
                    .map_err(|e| format!("SWOT_L2_INVALID_ARCHIVE_STRUCTURE: {e}"))?;
                // Probe the staged bytes by the PLANNED file name: the unique
                // staging path carries a staging suffix whose format is unknown
                // to the structural probe.
                let staged_len = f.metadata().map(|meta| meta.len()).unwrap_or(0);
                match insar_download::probe_existing_file(&*f, staged_len, safe_name) {
                    Ok(insar_download::StructuralIntegrity::Intact) => {}
                    Ok(_) => {
                        return Err(format!(
                            "SWOT_L2_INVALID_ARCHIVE_STRUCTURE: 下载的 {safe_name} 未通过 ZIP/NetCDF-4 结构完整性校验"
                        ))
                    }
                    Err(e) => {
                        return Err(format!(
                            "SWOT_L2_INVALID_ARCHIVE_STRUCTURE: 无法校验 {safe_name} 结构完整性 ({e})"
                        ))
                    }
                }
                if let Some(checksum) = expected_checksum.as_ref() {
                    insar_download::verify_file_checksum(staging_path, checksum).map_err(
                        |_| {
                            format!(
                                "SWOT_L2_CHECKSUM_MISMATCH: 下载的 {safe_name} 未通过 PO.DAAC UMM 校验和验证"
                            )
                        },
                    )?;
                }
                staged_sha256 = Some(swot_sha256_file_hex(staging_path)?);
                Ok(())
            },
        )
        .map_err(|err| {
            if err.reason_zh.contains("expected_remote_total_mismatch")
                || (err.reason_zh.contains("大小") && err.reason_zh.contains("不一致"))
            {
                format!("SWOT_L2_SIZE_MISMATCH: {} ({safe_name})", err.reason_zh)
            } else if err.reason_zh.contains("unverifiable_response")
                || (err.code == "DL002"
                    && (err.reason_zh.contains("长度")
                        || err.reason_zh.contains("Content-Length")
                        || err.reason_zh.contains("无长度")
                        || err.reason_zh.contains("无法验证")))
            {
                format!(
                    "SWOT_L2_UNVERIFIED_RESPONSE: 远端响应既无 PO.DAAC 校验和也无有效 Content-Length ({safe_name}): {}",
                    err.reason_zh
                )
            } else if err.code == "VALIDATION_FAILED" {
                err.reason_zh
            } else if err.reason_zh.contains("校验和") {
                format!("SWOT_L2_CHECKSUM_MISMATCH: 下载的 {safe_name} 未通过 PO.DAAC UMM 校验和验证")
            } else if err.http_status == Some(401) || err.http_status == Some(403) {
                SWOT_L2_AUTH_ERR_MSG.to_owned()
            } else {
                crate::direct_download_bridge::format_direct_error(&context_tag, err)
            }
        })?;
        let written = done.bytes_written;
        if let Some(declared) = declared_size {
            if written != declared {
                let _ = std::fs::remove_file(&dest);
                return Err(format!(
                    "SWOT_L2_SIZE_MISMATCH: 写入 {written} 字节与 CMR 声明大小 {declared} 字节不一致 ({safe_name})"
                ));
            }
        }
        let landed_sha256 = staged_sha256
            .ok_or_else(|| format!("SWOT_L2_SHA256_FAILED: 未计算到 {safe_name} 的 SHA-256"))?;
        swot_write_sha256_sidecar(&dest, safe_name, &landed_sha256)?;
        let path_str = dest.to_string_lossy().to_string();
        return Ok(json!({
            "ok": true,
            "dataset": SWOT_L2_DATASET_KEY,
            "resource_id": SWOT_L2_RESOURCE_ID,
            "provider": "NASA PO.DAAC",
            "already_exists": false,
            "target_item_id": target_id,
            "downloaded_file": path_str,
            "downloaded_path": path_str,
            "downloaded_bytes": written,
            "sha256": landed_sha256,
            "checksum_verified": expected_checksum.is_some(),
            "count": 1,
            "items": [matched],
        }));
    }

    // Multi-page CMR UMM-G search with pagination integrity protection:
    let mut raw_entries: Vec<Value> = Vec::new();
    let mut authoritative_hits: Option<usize> = None;
    let mut pages_fetched: usize = 0;

    for page_num in 1..=parsed.max_pages {
        let search_url = build_swot_cmr_page_url(cmr_umm_url, &parsed, page_num)?;
        let page = fetch_swot_cmr_umm_page(
            app_data_dir,
            &search_url,
            allow_debug_loopback,
            "SWOT_L2_CMR_SEARCH",
        )?;
        pages_fetched += 1;

        if page_num == 1 {
            authoritative_hits = page.cmr_hits;
            if let Some(hits) = authoritative_hits {
                if hits > 0 && page.items.is_empty() {
                    return Err(format!(
                        "SWOT_L2_CMR_INCOMPLETE_PAGE: NASA CMR 响应头声明命中 {hits} 条记录，但第 1 页返回空列表（拒绝误标为空结果）"
                    ));
                }
            }
        } else if page.items.is_empty() {
            if let Some(hits) = authoritative_hits {
                if raw_entries.len() < hits {
                    return Err(format!(
                        "SWOT_L2_CMR_INCOMPLETE_PAGINATION: NASA CMR 声明总命中 {hits} 条记录，但在已获取 {} 条后第 {page_num} 页意外返回空页（分页不完整）",
                        raw_entries.len()
                    ));
                }
            }
            break;
        }

        let page_count = page.items.len();
        raw_entries.extend(page.items);

        if let Some(hits) = authoritative_hits {
            if raw_entries.len() >= hits {
                break;
            }
        }
        if page_count < parsed.page_size {
            if let Some(hits) = authoritative_hits {
                if raw_entries.len() < hits {
                    return Err(format!(
                        "SWOT_L2_CMR_INCOMPLETE_PAGINATION: 第 {page_num} 页返回 {page_count} 条（不足页大小 {}），但累计 {} 条仍少于 CMR-Hits ({hits})",
                        parsed.page_size,
                        raw_entries.len()
                    ));
                }
            }
            break;
        }
    }

    let raw_granules_fetched = raw_entries.len();
    let pagination_truncated = authoritative_hits.is_some_and(|hits| raw_granules_fetched < hits);

    let mut items: Vec<Value> = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    for entry in &raw_entries {
        for candidate in
            extract_swot_umm_items(entry, fallback_bbox, check_out_dir, allow_debug_loopback)
        {
            if !confirm_swot_item_matches_filters(&candidate, &parsed) {
                continue;
            }
            let id = candidate["id"].as_str().unwrap_or("").to_owned();
            if !id.is_empty() && seen_ids.insert(id) {
                items.push(candidate);
            }
        }
    }

    // Exact local polygon / multipolygon / polygon-with-holes intersection check:
    filter_open_geodata_items_by_aoi(&mut items, req.aoi_geojson.as_ref());

    // Fail-closed search-bbox check (antimeridian-aware): protects against
    // fallback_bbox fabrication or strict AOI-topology rejections skipping
    // `filter_open_geodata_items_by_aoi` (e.g., Pacific UTM60W vs Yunnan UTM48Q).
    if let Some(req_bbox) = parsed.bbox {
        items.retain(|item| swot_item_matches_search_bbox(item, req_bbox));
    }

    let empty_reason_zh = if items.is_empty() {
        Some(
            "当前研究区、时间窗与子产品/轨道筛选条件下未检索到匹配的 SWOT L2 陆地水文产品"
                .to_owned(),
        )
    } else {
        None
    };
    let empty_reason_en = if items.is_empty() {
        Some("No matching SWOT L2 high-resolution hydrology products found for the selected AOI, time window, and filters.".to_owned())
    } else {
        None
    };

    Ok(json!({
        "ok": true,
        "dataset": SWOT_L2_DATASET_KEY,
        "resource_id": SWOT_L2_RESOURCE_ID,
        "provider": "NASA PO.DAAC",
        "subproduct": parsed.subproduct.slug(),
        "cmr_hits": authoritative_hits,
        "pages_fetched": pages_fetched,
        "raw_granules_fetched": raw_granules_fetched,
        "pagination_truncated": pagination_truncated,
        "count": items.len(),
        "empty_reason_zh": empty_reason_zh,
        "empty_reason_en": empty_reason_en,
        "items": items,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn sample_req(val: Value) -> OpenGeodataQueryRequest {
        serde_json::from_value(val).expect("valid OpenGeodataQueryRequest fixture")
    }

    #[test]
    fn swot_stateless_validation_parses_filters_and_rejects_invalid_bounds() {
        let ok_req = sample_req(json!({
            "dataset": "swot_l2_hydrology",
            "bbox": [115.0, 29.0, 116.5, 30.2],
            "start_date": "2024-03-01",
            "end_date": "2024-03-31",
            "gee_params": {
                "subproduct": "LakeSP",
                "subtype": "Obs",
                "cycle": 12,
                "pass": 245,
                "continent_code": "AS"
            }
        }));
        let parsed = validate_swot_l2_request_stateless(&ok_req).expect("should validate");
        assert_eq!(parsed.subproduct, SwotSubproductFilter::LakeSp);
        assert_eq!(parsed.subtype, SwotSubtypeFilter::Obs);
        assert_eq!(parsed.cycle, Some(12));
        assert_eq!(parsed.pass, Some(245));
        assert_eq!(parsed.continent_code.as_deref(), Some("AS"));

        // Invalid pass (> 584) must fail before any network I/O
        let bad_pass = sample_req(json!({
            "dataset": "swot_l2_hydrology",
            "bbox": [115.0, 29.0, 116.5, 30.2],
            "start_date": "2024-03-01",
            "end_date": "2024-03-31",
            "gee_params": { "pass": 999 }
        }));
        assert!(validate_swot_l2_request_stateless(&bad_pass).is_err());

        // Invalid continent code must fail
        let bad_cont = sample_req(json!({
            "dataset": "swot_l2_hydrology",
            "bbox": [115.0, 29.0, 116.5, 30.2],
            "start_date": "2024-03-01",
            "end_date": "2024-03-31",
            "gee_params": { "continent_code": "ZZ" }
        }));
        assert!(validate_swot_l2_request_stateless(&bad_cont).is_err());
    }

    #[test]
    fn swot_cmr_page_url_uses_version_d_short_names_and_bbox_never_raw_polygon() {
        let req = sample_req(json!({
            "dataset": "swot_l2_hydrology",
            "bbox": [115.0, 29.0, 116.5, 30.2],
            "start_date": "2024-03-01",
            "end_date": "2024-03-31",
            "aoi_geojson": {
                "type": "Polygon",
                "coordinates": [[[115.0, 29.0], [116.5, 29.0], [116.5, 30.2], [115.0, 29.0]]]
            },
            "gee_params": { "subproduct": "ALL" }
        }));
        let parsed = validate_swot_l2_request_stateless(&req).expect("valid");
        let url = build_swot_cmr_page_url(&default_swot_cmr_umm_url(), &parsed, 1).expect("url");
        assert!(url.contains("provider=POCLOUD"));
        assert!(url.contains("SWOT_L2_HR_LakeSP_D"));
        assert!(url.contains("SWOT_L2_HR_RiverSP_D"));
        assert!(url.contains("SWOT_L2_HR_Raster_D"));
        assert!(url.contains("bounding_box=115"));
        assert!(
            !url.contains("polygon="),
            "CMR query must use bounding_box, never raw polygon="
        );
    }

    #[test]
    fn swot_asset_filename_parser_and_primary_science_filter() {
        assert!(is_primary_swot_science_filename(
            "SWOT_L2_HR_LakeSP_Obs_012_245_AS_20240315T041200_20240315T041800_PID0_01.zip",
            "SWOT_L2_HR_LakeSP_D"
        ));
        assert!(is_primary_swot_science_filename(
            "SWOT_L2_HR_Raster_100m_UTM50R_N_x_x_x_012_245_088F_20240315T041200_20240315T041221_PID0_01.nc",
            "SWOT_L2_HR_Raster_D"
        ));
        assert!(!is_primary_swot_science_filename(
            "SWOT_L2_HR_Raster_100m_UTM50R_N_x_x_x_012_245_088F_20240315T041200_20240315T041221_PID0_01.nc.dmrpp",
            "SWOT_L2_HR_Raster_D"
        ));

        let meta = parse_swot_asset_metadata(
            "SWOT_L2_HR_RiverSP_Reach_012_245_AS_20240315T041200_20240315T041800_PID0_01.zip",
            "SWOT_L2_HR_RiverSP_D",
            &json!({}),
        );
        assert_eq!(meta.subproduct, "RiverSP");
        assert_eq!(meta.subtype.as_deref(), Some("Reach"));
        assert_eq!(meta.cycle, Some(12));
        assert_eq!(meta.pass, Some(245));
        assert_eq!(meta.continent_code.as_deref(), Some("AS"));
    }

    #[test]
    fn swot_loopback_search_filters_exact_local_polygon_and_rejects_dmrpp() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let base_url = format!("http://{addr}/granules.umm_json");
        let inside_url = format!(
            "http://{addr}/SWOT_L2_HR_LakeSP_Obs_012_245_AS_20240315T041200_20240315T041800_PID0_01.zip"
        );
        let outside_url = format!(
            "http://{addr}/SWOT_L2_HR_LakeSP_Obs_012_246_AS_20240315T051200_20240315T051800_PID0_01.zip"
        );
        let dmrpp_url = format!(
            "http://{addr}/SWOT_L2_HR_LakeSP_Obs_012_245_AS_20240315T041200_20240315T041800_PID0_01.zip.dmrpp"
        );

        let body = json!({
            "hits": 2,
            "items": [
                {
                    "meta": {
                        "concept-id": "G1-POCLOUD",
                        "collection-concept-id": "C3267335197-POCLOUD"
                    },
                    "umm": {
                        "GranuleUR": "SWOT_L2_HR_LakeSP_012_245_AS_20240315T041200_20240315T041800_PID0_01",
                        "CollectionReference": { "ShortName": "SWOT_L2_HR_LakeSP_D" },
                        "TemporalExtent": {
                            "RangeDateTime": {
                                "BeginningDateTime": "2024-03-15T04:12:00Z",
                                "EndingDateTime": "2024-03-15T04:18:00Z"
                            }
                        },
                        "SpatialExtent": {
                            "HorizontalSpatialDomain": {
                                "Geometry": {
                                    "BoundingRectangles": [{
                                        "WestBoundingCoordinate": 115.05,
                                        "SouthBoundingCoordinate": 29.05,
                                        "EastBoundingCoordinate": 115.20,
                                        "NorthBoundingCoordinate": 29.20
                                    }]
                                }
                            }
                        },
                        "RelatedUrls": [
                            { "Type": "GET DATA", "URL": inside_url },
                            { "Type": "GET DATA", "URL": dmrpp_url }
                        ]
                    }
                },
                {
                    "meta": {
                        "concept-id": "G2-POCLOUD",
                        "collection-concept-id": "C3267335197-POCLOUD"
                    },
                    "umm": {
                        "GranuleUR": "SWOT_L2_HR_LakeSP_012_246_AS_20240315T051200_20240315T051800_PID0_01",
                        "CollectionReference": { "ShortName": "SWOT_L2_HR_LakeSP_D" },
                        "TemporalExtent": {
                            "RangeDateTime": {
                                "BeginningDateTime": "2024-03-15T05:12:00Z",
                                "EndingDateTime": "2024-03-15T05:18:00Z"
                            }
                        },
                        "SpatialExtent": {
                            "HorizontalSpatialDomain": {
                                "Geometry": {
                                    "BoundingRectangles": [{
                                        "WestBoundingCoordinate": 115.80,
                                        "SouthBoundingCoordinate": 29.80,
                                        "EastBoundingCoordinate": 115.95,
                                        "NorthBoundingCoordinate": 29.95
                                    }]
                                }
                            }
                        },
                        "RelatedUrls": [
                            { "Type": "GET DATA", "URL": outside_url }
                        ]
                    }
                }
            ]
        })
        .to_string();

        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nCMR-Hits: 2\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        // Triangle AOI covering bottom-left corner [115.0, 29.0]..[115.4, 29.0]..[115.0, 29.4]
        // Inside granule [115.05..115.20, 29.05..29.20] intersects; top-right granule [115.80..115.95, 29.80..29.95] is inside bbox but outside polygon!
        let req = sample_req(json!({
            "dataset": "swot_l2_hydrology",
            "bbox": [115.0, 29.0, 116.0, 30.0],
            "start_date": "2024-03-01",
            "end_date": "2024-03-31",
            "aoi_geojson": {
                "type": "Polygon",
                "coordinates": [[[115.0, 29.0], [115.5, 29.0], [115.0, 29.5], [115.0, 29.0]]]
            },
            "gee_params": { "subproduct": "LakeSP", "subtype": "Obs" }
        }));

        let tmp = std::env::temp_dir().join(format!(
            "eostage-swot-l2-loopback-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        std::fs::write(
            tmp.join("network-settings.json"),
            serde_json::to_vec(&json!({ "mpc_test_base_url": format!("http://{addr}") }))
                .expect("network settings fixture"),
        )
        .expect("write network settings fixture");
        let result = execute_swot_l2_query_with_hooks(&tmp, &req, &base_url, true, None)
            .expect("loopback search should succeed");
        server.join().expect("server thread");
        let _ = std::fs::remove_dir_all(&tmp);

        let items = result["items"].as_array().expect("items array");
        assert_eq!(
            items.len(),
            1,
            "only polygon-intersecting Obs zip should remain"
        );
        assert_eq!(items[0]["pass"].as_u64(), Some(245));
        assert_eq!(items[0]["subproduct"].as_str(), Some("LakeSP"));
    }
    #[test]
    fn swot_asset_metadata_extracts_umm_checksum_and_file_package_size() {
        // UMM-G package: the archive member lists its own Checksum and Size
        // under ArchiveAndDistributionInformation[].Files[].
        let entry = json!({
            "meta": {
                "concept-id": "G2-POCLOUD",
                "collection-concept-id": "C3267335197-POCLOUD",
                "native-id": "SWOT_L2_HR_LakeSP_Obs_012_245_AS_20240315T041200_20240315T041800_PID0_01"
            },
            "umm": {
                "GranuleUR": "SWOT_L2_HR_LakeSP_Obs_012_245_AS_20240315T041200_20240315T041800_PID0_01",
                "CollectionReference": { "ShortName": "SWOT_L2_HR_LakeSP_D" },
                "TemporalExtent": {
                    "RangeDateTime": {
                        "BeginningDateTime": "2024-03-15T04:12:00Z",
                        "EndingDateTime": "2024-03-15T04:18:00Z"
                    }
                },
                "DataGranule": {
                    "ArchiveAndDistributionInformation": [{
                        "Name": "SWOT_L2_HR_LakeSP_D_012_245_AS_package.zip",
                        "Size": 1.5,
                        "SizeUnit": "MB",
                        "Files": [{
                            "Name": "SWOT_L2_HR_LakeSP_Obs_012_245_AS_20240315T041200_20240315T041800_PID0_01.zip",
                            "SizeInBytes": 18450120,
                            "Checksum": {
                                "Algorithm": "SHA-512",
                                "Value": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                            }
                        }]
                    }]
                },
                "RelatedUrls": [
                    {
                        "Type": "GET DATA",
                        "URL": "https://archive.podaac.earthdata.nasa.gov/podaac-swot-ops-cumulus-protected/SWOT_L2_HR_LakeSP_D/SWOT_L2_HR_LakeSP_Obs_012_245_AS_20240315T041200_20240315T041800_PID0_01.zip"
                    }
                ]
            }
        });
        let items = extract_swot_umm_items(&entry, [115.0, 29.0, 116.0, 30.0], None, false);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["file_size_bytes"], json!(18450120));
        assert_eq!(items[0]["checksum_algorithm"], json!("sha512"));
        assert_eq!(items[0]["checksum_value"].as_str().map(str::len), Some(128));
    }

    #[test]
    fn swot_subtype_filter_never_matches_untyped_wrappers() {
        // A granule whose name carries no subtype token is a LakeSP/RiverSP
        // package wrapper: an explicit subtype filter must not admit it.
        for (filter, expected) in [
            ("Prior", false),
            ("Obs", false),
            ("Reach", false),
            ("Node", false),
            ("Unassigned", false),
            ("ALL", true),
        ] {
            let parsed = SwotSubtypeFilter::parse(filter).expect("subtype");
            assert_eq!(
                parsed.matches_parsed(None, None),
                expected,
                "subtype filter {filter} with an untyped granule"
            );
        }
        let prior = SwotSubtypeFilter::parse("Prior").expect("prior");
        assert!(prior.matches_parsed(Some("Prior"), None));
        assert!(!prior.matches_parsed(Some("Obs"), None));
        let res100 = SwotSubtypeFilter::parse("100m").expect("100m");
        assert!(res100.matches_parsed(Some("100m"), Some("100m")));
        assert!(!res100.matches_parsed(Some("100m"), Some("250m")));
    }

    #[test]
    fn swot_cmr_query_pushes_subtype_and_continent_down() {
        let req = sample_req(json!({
            "dataset": "swot_l2_hydrology",
            "bbox": [115.0, 29.0, 116.5, 30.2],
            "start_date": "2024-03-01",
            "end_date": "2024-03-31",
            "gee_params": {
                "subproduct": "ALL",
                "subtype": "Obs",
                "cycle": 12,
                "pass": 245,
                "continent_code": "AS"
            }
        }));
        let parsed = validate_swot_l2_request_stateless(&req).expect("valid");
        let url = build_swot_cmr_page_url(&default_swot_cmr_umm_url(), &parsed, 1).expect("url");
        assert!(
            url.contains("short_name%5B%5D=SWOT_L2_HR_LakeSP_D")
                || url.contains("short_name[]=SWOT_L2_HR_LakeSP_D")
        );
        assert!(
            !url.contains("SWOT_L2_HR_RiverSP_D") && !url.contains("SWOT_L2_HR_Raster_D"),
            "Obs subtype must narrow CMR to the LakeSP collection: {url}"
        );
        let decoded = url
            .replace("%5B", "[")
            .replace("%5D", "]")
            .replace("%2A", "*");
        assert!(
            decoded.contains("readable_granule_name[]=*_012_245_AS_*"),
            "continent/cycle/pass must be pushed down to CMR: {decoded}"
        );
    }

    #[test]
    fn swot_bbox_accepts_an_antimeridian_crossing_study_area() {
        let crossing = sample_req(json!({
            "dataset": "swot_l2_hydrology",
            "bbox": [179.0, 10.0, -179.0, 20.0],
            "start_date": "2024-03-01",
            "end_date": "2024-03-31"
        }));
        let parsed = validate_swot_l2_request_stateless(&crossing)
            .expect("a study area crossing 180 must be accepted");
        assert_eq!(parsed.bbox, Some([179.0, 10.0, -179.0, 20.0]));

        let invalid = sample_req(json!({
            "dataset": "swot_l2_hydrology",
            "bbox": [115.0, 29.0, 216.5, 30.2],
            "start_date": "2024-03-01",
            "end_date": "2024-03-31"
        }));
        assert!(validate_swot_l2_request_stateless(&invalid).is_err());
    }

    #[test]
    fn swot_data_url_allowlist_is_exact_and_rejects_queries() {
        assert!(is_trusted_swot_data_url(
            "https://archive.podaac.earthdata.nasa.gov/podaac-swot-ops-cumulus-protected/x.zip",
            false
        ));
        assert!(
            !is_trusted_swot_data_url(
                "https://evil.earthdatacloud.nasa.gov/podaac-swot-ops-cumulus-protected/x.zip",
                false
            ),
            "wildcard earthdatacloud subdomains must not be trusted"
        );
        assert!(
            !is_trusted_swot_data_url(
                "https://archive.podaac.earthdata.nasa.gov/podaac-swot-ops-cumulus-protected/x.zip?token=1",
                false
            ),
            "query strings on download URLs must be rejected like the full-scene task validator"
        );
    }

    #[test]
    fn swot_multi_polygon_footprint_keeps_every_gpolygon_and_hole() {
        let umm = json!({
            "SpatialExtent": {
                "HorizontalSpatialDomain": {
                    "Geometry": {
                        "GPolygons": [
                            {
                                "Boundary": { "Points": [
                                    { "Longitude": 115.0, "Latitude": 29.0 },
                                    { "Longitude": 115.4, "Latitude": 29.0 },
                                    { "Longitude": 115.4, "Latitude": 29.4 },
                                    { "Longitude": 115.0, "Latitude": 29.4 }
                                ]},
                                "ExclusiveZone": { "Boundaries": [
                                    { "Points": [
                                        { "Longitude": 115.1, "Latitude": 29.1 },
                                        { "Longitude": 115.2, "Latitude": 29.1 },
                                        { "Longitude": 115.2, "Latitude": 29.2 },
                                        { "Longitude": 115.1, "Latitude": 29.2 }
                                    ]}
                                ]}
                            },
                            {
                                "Boundary": { "Points": [
                                    { "Longitude": 116.0, "Latitude": 30.0 },
                                    { "Longitude": 116.5, "Latitude": 30.0 },
                                    { "Longitude": 116.5, "Latitude": 30.5 },
                                    { "Longitude": 116.0, "Latitude": 30.5 }
                                ]}
                            }
                        ]
                    }
                }
            }
        });
        let (bbox, geometry) =
            insar_provider::asf::nisar_catalog::umm_spatial_polygon_and_bbox(&umm, [0.0; 4]);
        assert_eq!(bbox, [115.0, 29.0, 116.5, 30.5]);
        assert_eq!(geometry["type"], json!("MultiPolygon"));
        let polygons = geometry["coordinates"].as_array().expect("polygons");
        assert_eq!(polygons.len(), 2, "every GPolygon swath must survive");
        assert_eq!(polygons[0][0].as_array().expect("outer ring").len(), 5);
        assert_eq!(
            polygons[0][1].as_array().expect("hole ring").len(),
            5,
            "ExclusiveZone boundaries become interior rings"
        );
    }

    #[test]
    fn swot_geometry_source_prefers_rotated_gpolygon_over_bounding_rectangle() {
        let raster_umm = json!({
            "SpatialExtent": {
                "HorizontalSpatialDomain": {
                    "Geometry": {
                        "BoundingRectangles": [{
                            "WestBoundingCoordinate": 31.4906,
                            "SouthBoundingCoordinate": -1.2292,
                            "EastBoundingCoordinate": 32.7951,
                            "NorthBoundingCoordinate": 0.0838
                        }],
                        "GPolygons": [{
                            "Boundary": { "Points": [
                                { "Latitude": -1.0614, "Longitude": 31.4906 },
                                { "Latitude": -1.2292, "Longitude": 32.6285 },
                                { "Latitude": -0.0838, "Longitude": 32.7951 },
                                { "Latitude": 0.0838, "Longitude": 31.6574 }
                            ]}
                        }]
                    }
                }
            }
        });
        assert_eq!(classify_umm_geometry_source(&raster_umm), "gpolygon");
        let (_, geom) =
            insar_provider::asf::nisar_catalog::umm_spatial_polygon_and_bbox(&raster_umm, [0.0; 4]);
        let ring = geom["coordinates"][0].as_array().expect("ring");
        assert_eq!(ring.len(), 5);
        assert_eq!(ring[0][0].as_f64(), Some(31.4906));
        assert_eq!(ring[0][1].as_f64(), Some(-1.0614));

        let lakesp_umm = json!({
            "SpatialExtent": {
                "HorizontalSpatialDomain": {
                    "Geometry": {
                        "BoundingRectangles": [{
                            "WestBoundingCoordinate": 31.7224,
                            "SouthBoundingCoordinate": -28.6953,
                            "EastBoundingCoordinate": 39.8896,
                            "NorthBoundingCoordinate": 15.0134
                        }]
                    }
                }
            }
        });
        assert_eq!(
            classify_umm_geometry_source(&lakesp_umm),
            "bounding_rectangle"
        );
    }

    #[test]
    fn aoi_filter_fails_closed_for_invalid_item_geometry() {
        let aoi = json!({
            "type": "Polygon",
            "coordinates": [[[115.0, 29.0], [116.0, 29.0], [116.0, 30.0], [115.0, 30.0], [115.0, 29.0]]]
        });
        // A self-intersecting bow-tie footprint is not a valid polygonal
        // geometry: the item must be dropped rather than passed through its
        // bounding box.
        let mut items = vec![json!({
            "id": "bowtie",
            "bbox": [115.2, 29.2, 115.8, 29.8],
            "geometry": {
                "type": "Polygon",
                "coordinates": [[[115.2, 29.2], [115.8, 29.8], [115.8, 29.2], [115.2, 29.8], [115.2, 29.2]]]
            }
        })];
        crate::geodata_tools::filter_open_geodata_items_by_aoi(&mut items, Some(&aoi));
        assert!(items.is_empty(), "invalid item geometry must fail closed");

        // An item with neither a valid footprint nor a usable bbox is dropped.
        let mut items = vec![json!({ "id": "no-geometry" })];
        crate::geodata_tools::filter_open_geodata_items_by_aoi(&mut items, Some(&aoi));
        assert!(items.is_empty(), "unverifiable items must fail closed");

        // A valid intersecting polygon is kept.
        let mut items = vec![json!({
            "id": "ok",
            "geometry": {
                "type": "Polygon",
                "coordinates": [[[115.2, 29.2], [115.8, 29.2], [115.8, 29.8], [115.2, 29.8], [115.2, 29.2]]]
            }
        })];
        crate::geodata_tools::filter_open_geodata_items_by_aoi(&mut items, Some(&aoi));
        assert_eq!(items.len(), 1);
    }
    fn swot_test_zip() -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let cursor = std::io::Cursor::new(&mut bytes);
            let mut writer = zip::ZipWriter::new(cursor);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            writer
                .start_file("LakeSP/lake_obs.bin", options)
                .expect("start zip entry");
            writer
                .write_all(b"swot-lake-payload-0123456789")
                .expect("write zip entry");
            writer.finish().expect("finish zip");
        }
        bytes
    }

    fn swot_tests_sha256_hex(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        let mut hex = String::with_capacity(64);
        for byte in Sha256::digest(bytes) {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{byte:02x}");
        }
        hex
    }

    fn swot_lookup_body(base: &str, file_name: &str, declared_size: Option<u64>) -> Value {
        let mut umm = json!({
            "GranuleUR": file_name.trim_end_matches(".zip"),
            "CollectionReference": { "ShortName": "SWOT_L2_HR_LakeSP_D" },
            "TemporalExtent": {
                "RangeDateTime": {
                    "BeginningDateTime": "2024-03-15T04:12:00Z",
                    "EndingDateTime": "2024-03-15T04:18:00Z"
                }
            },
            "RelatedUrls": [
                { "Type": "GET DATA", "URL": format!("{base}/{file_name}") }
            ]
        });
        if let Some(size) = declared_size {
            // A UMM-G granule that publishes a size but no Checksum.
            umm["DataGranule"] = json!({
                "ArchiveAndDistributionInformation": [
                    { "Name": file_name, "SizeInBytes": size }
                ]
            });
        }
        json!({
            "hits": 1,
            "items": [{
                "meta": {
                    "concept-id": "G3-POCLOUD",
                    "collection-concept-id": "C3267335197-POCLOUD",
                    "native-id": file_name.trim_end_matches(".zip")
                },
                "umm": umm
            }]
        })
    }

    fn http_response(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
        let mut value = format!("HTTP/1.1 {status}\r\nConnection: close\r\n");
        for (name, content) in headers {
            value.push_str(&format!("{name}: {content}\r\n"));
        }
        value.push_str("\r\n");
        let mut bytes = value.into_bytes();
        bytes.extend_from_slice(body);
        bytes
    }

    /// Serves the CMR granule lookup page and then the granule bytes on one
    /// loopback listener.
    fn spawn_swot_server(
        listener: TcpListener,
        lookup: Value,
        data_response: Vec<u8>,
    ) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let lookup_body = lookup.to_string();
            let lookup_response = http_response(
                "200 OK",
                &[
                    ("Content-Type", "application/json"),
                    ("CMR-Hits", "1"),
                    ("Content-Length", &lookup_body.len().to_string()),
                ],
                lookup_body.as_bytes(),
            );
            for response in [lookup_response, data_response] {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 8192];
                    let _ = stream.read(&mut buf);
                    let _ = stream.write_all(&response);
                    let _ = stream.flush();
                }
            }
        })
    }

    fn swot_test_app_data_dir(tag: &str, base: &str) -> std::path::PathBuf {
        let tmp = std::env::temp_dir().join(format!(
            "eostage-swot-direct-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&tmp).expect("app data dir");
        std::fs::write(
            tmp.join("network-settings.json"),
            serde_json::to_vec(&json!({ "mpc_test_base_url": base })).expect("fixture"),
        )
        .expect("write network settings");
        tmp
    }

    const SWOT_DIRECT_TARGET: &str =
        "SWOT_L2_HR_LakeSP_Obs_012_245_AS_20240315T041200_20240315T041800_PID0_01.zip";

    fn swot_direct_download_request(file_name: &str) -> OpenGeodataQueryRequest {
        sample_req(json!({
            "dataset": "swot_l2_hydrology",
            "keyword": format!("download|item:{file_name}"),
            "gee_params": { "subproduct": "ALL", "target_item_id": file_name }
        }))
    }

    fn swot_direct_destination(tmp: &Path) -> std::path::PathBuf {
        tmp.join("geodata_downloads")
            .join(SWOT_L2_DATASET_KEY)
            .join(SWOT_DIRECT_TARGET)
    }

    #[test]
    fn swot_direct_download_without_umm_checksum_records_sha256_when_content_length_present() {
        let zip_bytes = swot_test_zip();
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let base = format!("http://{addr}");
        let lookup = swot_lookup_body(&base, SWOT_DIRECT_TARGET, None);
        let data_response = http_response(
            "200 OK",
            &[
                ("Content-Type", "application/zip"),
                ("Content-Length", &zip_bytes.len().to_string()),
            ],
            &zip_bytes,
        );
        let handle = spawn_swot_server(listener, lookup, data_response);
        let tmp = swot_test_app_data_dir("dl", &base);

        let cmr_url = format!("{base}/granules.umm_json");
        let req = swot_direct_download_request(SWOT_DIRECT_TARGET);
        let result =
            execute_swot_l2_query_with_hooks(&tmp, &req, &cmr_url, true, Some("test-token"))
                .expect("checksum-less direct download with Content-Length succeeds");
        handle.join().expect("server thread");

        let dest = swot_direct_destination(&tmp);
        assert_eq!(std::fs::read(&dest).expect("landed file"), zip_bytes);
        let expected_sha = swot_tests_sha256_hex(&zip_bytes);
        assert_eq!(result["sha256"], json!(expected_sha));
        assert_eq!(result["checksum_verified"], json!(false));
        let mut sidecar_os = dest.as_os_str().to_os_string();
        sidecar_os.push(".sha256");
        assert_eq!(
            std::fs::read_to_string(std::path::PathBuf::from(sidecar_os)).expect("sha256 sidecar"),
            format!("{expected_sha}  {SWOT_DIRECT_TARGET}\n"),
            "a checksum-less granule must still land with a durable sha256 sidecar"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn swot_direct_download_without_checksum_or_content_length_fails_closed() {
        let zip_bytes = swot_test_zip();
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let base = format!("http://{addr}");
        let lookup = swot_lookup_body(&base, SWOT_DIRECT_TARGET, None);
        // No Content-Length: a close-delimited stream with no checksum and no
        // known size must be rejected.
        let data_response =
            http_response("200 OK", &[("Content-Type", "application/zip")], &zip_bytes);
        let handle = spawn_swot_server(listener, lookup, data_response);
        let tmp = swot_test_app_data_dir("nolen", &base);

        let cmr_url = format!("{base}/granules.umm_json");
        let req = swot_direct_download_request(SWOT_DIRECT_TARGET);
        let error =
            execute_swot_l2_query_with_hooks(&tmp, &req, &cmr_url, true, Some("test-token"))
                .expect_err("no checksum and no Content-Length must fail closed");
        drop(handle);
        assert!(
            error.contains("SWOT_L2_UNVERIFIED_RESPONSE"),
            "unexpected error: {error}"
        );
        let dest = swot_direct_destination(&tmp);
        assert!(!dest.exists(), "an unverifiable stream must never land");
        let mut sidecar_os = dest.as_os_str().to_os_string();
        sidecar_os.push(".sha256");
        assert!(!std::path::PathBuf::from(sidecar_os).exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn swot_direct_download_rejects_a_content_length_that_disagrees_with_the_cmr_size() {
        let zip_bytes = swot_test_zip();
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let base = format!("http://{addr}");
        let declared = zip_bytes.len() as u64 + 7;
        let lookup = swot_lookup_body(&base, SWOT_DIRECT_TARGET, Some(declared));
        let data_response = http_response(
            "200 OK",
            &[
                ("Content-Type", "application/zip"),
                ("Content-Length", &zip_bytes.len().to_string()),
            ],
            &zip_bytes,
        );
        let handle = spawn_swot_server(listener, lookup, data_response);
        let tmp = swot_test_app_data_dir("size", &base);

        let cmr_url = format!("{base}/granules.umm_json");
        let req = swot_direct_download_request(SWOT_DIRECT_TARGET);
        let error =
            execute_swot_l2_query_with_hooks(&tmp, &req, &cmr_url, true, Some("test-token"))
                .expect_err("a Content-Length disagreeing with the CMR size must fail closed");
        drop(handle);
        assert!(
            error.contains("SWOT_L2_SIZE_MISMATCH"),
            "unexpected error: {error}"
        );
        assert!(!swot_direct_destination(&tmp).exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn swot_direct_download_redownloads_structurally_valid_zip_with_corrupted_payload() {
        let good_zip = swot_test_zip();
        // Flip a byte inside a second entry's payload so the ZIP container
        // stays structurally intact for header probing yet fails checksum.
        let mut corrupt_zip = Vec::new();
        {
            let cursor = std::io::Cursor::new(&mut corrupt_zip);
            let mut writer = zip::ZipWriter::new(cursor);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            writer.start_file("corrupt.bin", opts).expect("start entry");
            use std::io::Write as _;
            writer.write_all(b"tampered-payload").expect("write entry");
            writer.finish().expect("finish zip");
        }
        assert_ne!(good_zip, corrupt_zip);

        // Case 1: UMM-G publishes SHA-256 checksum; corrupted existing ZIP must re-download.
        let good_sha = swot_tests_sha256_hex(&good_zip);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let base = format!("http://{addr}");
        let mut lookup = swot_lookup_body(&base, SWOT_DIRECT_TARGET, Some(good_zip.len() as u64));
        lookup["items"][0]["umm"]["DataGranule"]["ArchiveAndDistributionInformation"][0]
            ["Checksum"] = json!({ "Algorithm": "SHA256", "Value": good_sha });
        let data_response = http_response(
            "200 OK",
            &[
                ("Content-Type", "application/zip"),
                ("Content-Length", &good_zip.len().to_string()),
            ],
            &good_zip,
        );
        let handle = spawn_swot_server(listener, lookup.clone(), data_response);
        let tmp = swot_test_app_data_dir("corrupt_umm", &base);
        let dest = swot_direct_destination(&tmp);
        std::fs::create_dir_all(dest.parent().expect("parent")).expect("mkdir");
        std::fs::write(&dest, &corrupt_zip).expect("seed corrupt zip");
        assert!(matches!(
            insar_download::probe_existing_path(&dest),
            Ok(insar_download::StructuralIntegrity::Intact)
        ));

        let cmr_url = format!("{base}/granules.umm_json");
        let req = swot_direct_download_request(SWOT_DIRECT_TARGET);
        let res = execute_swot_l2_query_with_hooks(&tmp, &req, &cmr_url, true, Some("test-token"))
            .expect("corrupt existing file with UMM checksum must re-download");
        handle.join().expect("server thread");
        assert_eq!(res["already_exists"], json!(false));
        assert_eq!(res["checksum_verified"], json!(true));
        assert_eq!(std::fs::read(&dest).expect("re-downloaded zip"), good_zip);

        // Calling again with intact file matching UMM checksum reuses it cleanly.
        let listener2 = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr2 = listener2.local_addr().expect("addr");
        let base2 = format!("http://{addr2}");
        std::fs::write(
            tmp.join("network-settings.json"),
            serde_json::to_vec(&json!({ "mpc_test_base_url": base2 })).expect("fixture"),
        )
        .expect("update network settings");
        let mut lookup2 = swot_lookup_body(&base2, SWOT_DIRECT_TARGET, Some(good_zip.len() as u64));
        lookup2["items"][0]["umm"]["DataGranule"]["ArchiveAndDistributionInformation"][0]
            ["Checksum"] = json!({ "Algorithm": "SHA256", "Value": good_sha });
        let lookup_body = lookup2.to_string();
        let handle2 = std::thread::spawn(move || {
            let resp = http_response(
                "200 OK",
                &[
                    ("Content-Type", "application/json"),
                    ("CMR-Hits", "1"),
                    ("Content-Length", &lookup_body.len().to_string()),
                ],
                lookup_body.as_bytes(),
            );
            if let Ok((mut stream, _)) = listener2.accept() {
                let mut buf = [0u8; 8192];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(&resp);
                let _ = stream.flush();
            }
        });
        let reuse = execute_swot_l2_query_with_hooks(
            &tmp,
            &req,
            &format!("{base2}/granules.umm_json"),
            true,
            Some("test-token"),
        )
        .expect("verified intact file must reuse");
        handle2.join().expect("server thread 2");
        assert_eq!(reuse["already_exists"], json!(true));
        assert_eq!(reuse["checksum_verified"], json!(true));
        let _ = std::fs::remove_dir_all(&tmp);

        // Case 2: No UMM checksum, corrupted existing ZIP with stale `.sha256` sidecar.
        let listener3 = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr3 = listener3.local_addr().expect("addr");
        let base3 = format!("http://{addr3}");
        let lookup3 = swot_lookup_body(&base3, SWOT_DIRECT_TARGET, Some(good_zip.len() as u64));
        let data_response3 = http_response(
            "200 OK",
            &[
                ("Content-Type", "application/zip"),
                ("Content-Length", &good_zip.len().to_string()),
            ],
            &good_zip,
        );
        let handle3 = spawn_swot_server(listener3, lookup3, data_response3);
        let tmp3 = swot_test_app_data_dir("corrupt_sidecar", &base3);
        let dest3 = swot_direct_destination(&tmp3);
        std::fs::create_dir_all(dest3.parent().expect("parent")).expect("mkdir");
        std::fs::write(&dest3, &corrupt_zip).expect("seed corrupt zip");
        swot_write_sha256_sidecar(&dest3, SWOT_DIRECT_TARGET, &good_sha).expect("seed sidecar");

        let res3 = execute_swot_l2_query_with_hooks(
            &tmp3,
            &req,
            &format!("{base3}/granules.umm_json"),
            true,
            Some("test-token"),
        )
        .expect("corrupt existing file with sidecar mismatch must re-download");
        handle3.join().expect("server thread 3");
        assert_eq!(res3["already_exists"], json!(false));
        assert_eq!(std::fs::read(&dest3).expect("re-downloaded zip"), good_zip);
        let _ = std::fs::remove_dir_all(&tmp3);
    }

    #[test]
    fn confirm_swot_item_matches_filters_ignores_continent_for_raster_only() {
        let tmp = std::env::temp_dir().join(format!(
            "eostage-swot-cc-filter-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let req = sample_req(json!({
            "dataset": "swot_l2_hydrology",
            "bbox": [31.5, -3.1, 34.9, 0.5],
            "gee_params": { "subproduct": "ALL", "continent_code": "AF" }
        }));
        let parsed = validate_swot_l2_request_pre_side_effect(&tmp, &req).expect("parse req");

        let raster_item = json!({
            "subproduct": "Raster",
            "subtype": "100m",
            "resolution": "100m",
            "continent_code": Value::Null,
        });
        let lakesp_af = json!({
            "subproduct": "LakeSP",
            "subtype": "Obs",
            "continent_code": "AF",
        });
        let lakesp_as = json!({
            "subproduct": "LakeSP",
            "subtype": "Obs",
            "continent_code": "AS",
        });

        assert!(confirm_swot_item_matches_filters(&raster_item, &parsed));
        assert!(confirm_swot_item_matches_filters(&lakesp_af, &parsed));
        assert!(!confirm_swot_item_matches_filters(&lakesp_as, &parsed));
    }

    #[test]
    fn swot_search_rejects_pacific_utm60w_antimeridian_granules_and_fallback_bbox_against_yunnan() {
        let yunnan_bbox = [101.8, 23.0, 102.7, 23.5];

        // Pacific UTM60W antimeridian GPolygon must split into two halves and be rejected.
        let utm60w_entry = json!({
            "meta": {
                "concept-id": "G-UTM60W",
                "collection-concept-id": "C3267335199-POCLOUD",
                "native-id": "SWOT_L2_HR_Raster_250m_UTM60W_N_x_x_x_022_001_001F_20261001T000000_20261001T000020_PIC0_01"
            },
            "umm": {
                "GranuleUR": "SWOT_L2_HR_Raster_250m_UTM60W_N_x_x_x_022_001_001F_20261001T000000_20261001T000020_PIC0_01",
                "CollectionReference": { "ShortName": "SWOT_L2_HR_Raster_D" },
                "TemporalExtent": {
                    "RangeDateTime": {
                        "BeginningDateTime": "2026-10-01T00:00:00Z",
                        "EndingDateTime": "2026-10-01T00:00:20Z"
                    }
                },
                "SpatialExtent": {
                    "HorizontalSpatialDomain": {
                        "Geometry": {
                            "GPolygons": [{
                                "Boundary": { "Points": [
                                    { "Longitude": 176.0, "Latitude": 64.0 },
                                    { "Longitude": -176.0, "Latitude": 64.0 },
                                    { "Longitude": -176.0, "Latitude": 72.0 },
                                    { "Longitude": 176.0, "Latitude": 72.0 }
                                ]}
                            }]
                        }
                    }
                },
                "RelatedUrls": [
                    {
                        "Type": "GET DATA",
                        "URL": "https://archive.podaac.earthdata.nasa.gov/podaac-swot-ops-cumulus-protected/SWOT_L2_HR_Raster_D/SWOT_L2_HR_Raster_250m_UTM60W_N_x_x_x_022_001_001F_20261001T000000_20261001T000020_PIC0_01.nc"
                    }
                ]
            }
        });
        let extracted = extract_swot_umm_items(&utm60w_entry, yunnan_bbox, None, false);
        assert_eq!(extracted.len(), 1);
        assert_eq!(extracted[0]["bbox"], json!([176.0, 64.0, -176.0, 72.0]));
        assert_eq!(extracted[0]["geometry"]["type"], json!("MultiPolygon"));
        assert!(
            !swot_item_matches_search_bbox(&extracted[0], yunnan_bbox),
            "Pacific UTM60W granule must never match Yunnan UTM48Q bbox"
        );
        // Same granule must still match an antimeridian AOI at the same latitude!
        assert!(swot_item_matches_search_bbox(
            &extracted[0],
            [179.0, 66.0, -179.0, 68.0]
        ));

        // Missing-geometry item using fallback_bbox must fail closed in search.
        let no_geom_entry = json!({
            "meta": {
                "concept-id": "G-NOGEOM",
                "collection-concept-id": "C3267335199-POCLOUD"
            },
            "umm": {
                "GranuleUR": "SWOT_L2_HR_Raster_100m_UTM60W_N_x_x_x_022_001_001F_20261001T000000_20261001T000020_PIC0_01",
                "CollectionReference": { "ShortName": "SWOT_L2_HR_Raster_D" },
                "TemporalExtent": {
                    "RangeDateTime": {
                        "BeginningDateTime": "2026-10-01T00:00:00Z",
                        "EndingDateTime": "2026-10-01T00:00:20Z"
                    }
                },
                "RelatedUrls": [
                    {
                        "Type": "GET DATA",
                        "URL": "https://archive.podaac.earthdata.nasa.gov/podaac-swot-ops-cumulus-protected/SWOT_L2_HR_Raster_D/SWOT_L2_HR_Raster_100m_UTM60W_N_x_x_x_022_001_001F_20261001T000000_20261001T000020_PIC0_01.nc"
                    }
                ]
            }
        });
        let no_geom_items = extract_swot_umm_items(&no_geom_entry, yunnan_bbox, None, false);
        assert_eq!(no_geom_items.len(), 1);
        assert_eq!(no_geom_items[0]["geometry_source"], json!("fallback_bbox"));
        assert!(
            !swot_item_matches_search_bbox(&no_geom_items[0], yunnan_bbox),
            "fallback_bbox granules must fail closed during search"
        );
    }

    #[test]
    fn swot_search_rejects_degenerate_world_rect_and_cross_checks_utm_zone() {
        let honghe_bbox = [101.8, 23.1, 102.6, 23.6];

        // Live NASA PO.DAAC CMR defect: empty GPolygons + whole-Earth BoundingRectangles.
        let world_rect_utm60w = json!({
            "meta": {
                "concept-id": "G-UTM60W-WORLD",
                "collection-concept-id": "C3267335199-POCLOUD"
            },
            "umm": {
                "GranuleUR": "SWOT_L2_HR_Raster_250m_UTM60W_N_x_x_x_060_416_015F_20261218T014839_20261218T014900_PID2_01_swot",
                "CollectionReference": { "ShortName": "SWOT_L2_HR_Raster_250m_D" },
                "TemporalExtent": {
                    "RangeDateTime": {
                        "BeginningDateTime": "2026-12-18T01:48:39Z",
                        "EndingDateTime": "2026-12-18T01:49:00Z"
                    }
                },
                "SpatialExtent": {
                    "HorizontalSpatialDomain": {
                        "Geometry": {
                            "BoundingRectangles": [{
                                "WestBoundingCoordinate": -180.0,
                                "SouthBoundingCoordinate": -90.0,
                                "EastBoundingCoordinate": 180.0,
                                "NorthBoundingCoordinate": 90.0
                            }]
                        }
                    }
                },
                "RelatedUrls": [
                    {
                        "Type": "GET DATA",
                        "URL": "https://archive.podaac.earthdata.nasa.gov/podaac-swot-ops-cumulus-protected/SWOT_L2_HR_Raster_250m_D/SWOT_L2_HR_Raster_250m_UTM60W_N_x_x_x_060_416_015F_20261218T014839_20261218T014900_PID2_01.nc"
                    }
                ]
            }
        });
        let world_items = extract_swot_umm_items(&world_rect_utm60w, honghe_bbox, None, false);
        assert_eq!(world_items.len(), 1);
        assert_eq!(world_items[0]["geometry_source"], json!("fallback_bbox"));
        assert!(
            !swot_item_matches_search_bbox(&world_items[0], honghe_bbox),
            "degenerate [-180,-90,180,90] UTM60W granule must be rejected for Honghe County"
        );

        // Even if geometry_source were bounding_rectangle, UTM60W zone cross-check still rejects Honghe.
        let synthetic_utm60w = json!({
            "id": "SWOT_L2_HR_Raster_250m_UTM60W_N_x_x_x_060_416_015F_20261218T014839_20261218T014900_PID2_01",
            "granule_ur": "SWOT_L2_HR_Raster_250m_UTM60W_N_x_x_x_060_416_015F_20261218T014839_20261218T014900_PID2_01",
            "geometry_source": "gpolygon",
            "bbox": [174.0, 64.0, -177.0, 72.0]
        });
        assert!(!swot_item_matches_search_bbox(
            &synthetic_utm60w,
            honghe_bbox
        ));
        assert!(swot_item_matches_search_bbox(
            &synthetic_utm60w,
            [-179.5, 65.0, -177.0, 67.0]
        ));

        // Pacific Fiji bbox matches UTM60W zone longitude band cleanly.
        let utm60w_fiji = json!({
            "id": "SWOT_L2_HR_Raster_250m_UTM60W_N_x_x_x_060_416_015F_20261218T014839_20261218T014900_PID2_01",
            "granule_ur": "SWOT_L2_HR_Raster_250m_UTM60W_N_x_x_x_060_416_015F_20261218T014839_20261218T014900_PID2_01",
            "geometry_source": "gpolygon",
            "bbox": [175.0, -19.0, 179.9, -15.0]
        });
        assert!(swot_item_matches_search_bbox(
            &utm60w_fiji,
            [176.0, -18.5, 179.5, -16.0]
        ));

        // Real UTM48Q Honghe granule must still match.
        let utm48q_honghe = json!({
            "meta": {
                "concept-id": "G-UTM48Q",
                "collection-concept-id": "C3267335199-POCLOUD"
            },
            "umm": {
                "GranuleUR": "SWOT_L2_HR_Raster_250m_UTM48Q_N_x_x_x_060_396_057F_20261217T085343_20261217T085404_PID2_01_swot",
                "CollectionReference": { "ShortName": "SWOT_L2_HR_Raster_250m_D" },
                "TemporalExtent": {
                    "RangeDateTime": {
                        "BeginningDateTime": "2026-12-17T08:53:43Z",
                        "EndingDateTime": "2026-12-17T08:54:04Z"
                    }
                },
                "SpatialExtent": {
                    "HorizontalSpatialDomain": {
                        "Geometry": {
                            "GPolygons": [{
                                "Boundary": { "Points": [
                                    { "Longitude": 103.62, "Latitude": 24.10 },
                                    { "Longitude": 102.38, "Latitude": 23.91 },
                                    { "Longitude": 102.60, "Latitude": 22.77 },
                                    { "Longitude": 103.83, "Latitude": 22.96 },
                                    { "Longitude": 103.62, "Latitude": 24.10 }
                                ]}
                            }]
                        }
                    }
                },
                "RelatedUrls": [
                    {
                        "Type": "GET DATA",
                        "URL": "https://archive.podaac.earthdata.nasa.gov/podaac-swot-ops-cumulus-protected/SWOT_L2_HR_Raster_250m_D/SWOT_L2_HR_Raster_250m_UTM48Q_N_x_x_x_060_396_057F_20261217T085343_20261217T085404_PID2_01.nc"
                    }
                ]
            }
        });
        let utm48q_items = extract_swot_umm_items(&utm48q_honghe, honghe_bbox, None, false);
        assert_eq!(utm48q_items.len(), 1);
        assert_eq!(utm48q_items[0]["geometry_source"], json!("gpolygon"));
        assert!(swot_item_matches_search_bbox(&utm48q_items[0], honghe_bbox));

        // MGRS Svalbard (UTM33X), Norway (UTM32V), and high-lat Bering Strait (UTM60W).
        let svalbard_utm33x = json!({
            "id": "SWOT_L2_HR_Raster_250m_UTM33X_N_x_x_x_060_001_001F_20261217T000000_20261217T000020_PID2_01",
            "granule_ur": "SWOT_L2_HR_Raster_250m_UTM33X_N_x_x_x_060_001_001F_20261217T000000_20261217T000020_PID2_01",
            "geometry_source": "gpolygon",
            "bbox": [19.0, 77.0, 23.0, 78.5]
        });
        assert!(swot_item_matches_search_bbox(
            &svalbard_utm33x,
            [20.8, 77.4, 22.5, 78.1]
        ));

        let bering_utm60w = json!({
            "id": "SWOT_L2_HR_Raster_250m_UTM60W_N_x_x_x_060_416_015F_20261218T014839_20261218T014900_PID2_01",
            "granule_ur": "SWOT_L2_HR_Raster_250m_UTM60W_N_x_x_x_060_416_015F_20261218T014839_20261218T014900_PID2_01",
            "geometry_source": "gpolygon",
            "bbox": [174.0, 64.0, -176.5, 72.0]
        });
        assert!(swot_item_matches_search_bbox(
            &bering_utm60w,
            [-177.4, 65.0, -177.1, 67.0]
        ));

        let norway_utm32v = json!({
            "id": "SWOT_L2_HR_Raster_250m_UTM32V_N_x_x_x_060_010_002F_20261217T000000_20261217T000020_PID2_01",
            "granule_ur": "SWOT_L2_HR_Raster_250m_UTM32V_N_x_x_x_060_010_002F_20261217T000000_20261217T000020_PID2_01",
            "geometry_source": "gpolygon",
            "bbox": [3.0, 58.5, 6.0, 61.5]
        });
        assert!(swot_item_matches_search_bbox(
            &norway_utm32v,
            [3.1, 59.0, 4.0, 61.0]
        ));
    }
}
