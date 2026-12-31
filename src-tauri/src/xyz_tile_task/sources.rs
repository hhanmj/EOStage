//! Built-in keyless NASA GIBS `EPSG:3857` tile source definitions (MODIS Terra
//! True Color and VIIRS Suomi NPP True Color).
//!
//! Resolved inside `xyz_tile_task::spec` before falling back to
//! `geodata_tools::build_xyz_tile_url` so `geodata_tools.rs` remains untouched.

use chrono::NaiveDate;

pub const NASA_MODIS_TERRA_TRUE_COLOR_KEY: &str = "nasa_modis_terra_true_color";
pub const NASA_VIIRS_SNPP_TRUE_COLOR_KEY: &str = "nasa_viirs_snpp_true_color";

pub const NASA_GIBS_MAX_ZOOM: u32 = 9;

const MODIS_TERRA_TEMPLATE: &str =
    "https://gibs.earthdata.nasa.gov/wmts/epsg3857/best/MODIS_Terra_CorrectedReflectance_TrueColor/default/{date}/GoogleMapsCompatible_Level9/{z}/{y}/{x}.jpg";

const VIIRS_SNPP_TEMPLATE: &str =
    "https://gibs.earthdata.nasa.gov/wmts/epsg3857/best/VIIRS_SNPP_CorrectedReflectance_TrueColor/default/{date}/GoogleMapsCompatible_Level9/{z}/{y}/{x}.jpg";

/// Canonicalize a NASA GIBS source key or known alias, returning `None` for non-GIBS keys.
pub fn canonical_nasa_gibs_source_key(source_key: &str) -> Option<&'static str> {
    match source_key.trim().to_ascii_lowercase().as_str() {
        "nasa_modis_terra_true_color" | "nasamodisterratruecolor" | "modis_terra_true_color" => {
            Some(NASA_MODIS_TERRA_TRUE_COLOR_KEY)
        }
        "nasa_viirs_snpp_true_color" | "nasaviirssnpptruecolor" | "viirs_snpp_true_color" => {
            Some(NASA_VIIRS_SNPP_TRUE_COLOR_KEY)
        }
        _ => None,
    }
}

/// Return `true` when `source_key` resolves to one of the built-in keyless NASA GIBS sources.
pub fn is_nasa_gibs_source(source_key: &str) -> bool {
    canonical_nasa_gibs_source_key(source_key).is_some()
}

/// Maximum zoom level for built-in NASA GIBS Level9 sources (`9`).
pub fn nasa_gibs_max_zoom(source_key: &str) -> Option<u32> {
    canonical_nasa_gibs_source_key(source_key).map(|_| NASA_GIBS_MAX_ZOOM)
}

/// Clean human-readable provider label for Download Center task cards.
pub fn nasa_gibs_provider_label(source_key: &str) -> Option<&'static str> {
    match canonical_nasa_gibs_source_key(source_key)? {
        NASA_MODIS_TERRA_TRUE_COLOR_KEY => Some("NASA MODIS Terra True Color"),
        NASA_VIIRS_SNPP_TRUE_COLOR_KEY => Some("NASA VIIRS Suomi NPP True Color"),
        _ => None,
    }
}

/// Validate a NASA GIBS `{date}` token (`"default"` or strict `YYYY-MM-DD`).
pub fn validate_nasa_gibs_date(raw: Option<&str>) -> Result<String, String> {
    let trimmed = raw.map(str::trim).unwrap_or("");
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default") {
        return Ok("default".to_owned());
    }
    if trimmed.len() != 10
        || !trimmed.is_ascii()
        || trimmed.as_bytes()[4] != b'-'
        || trimmed.as_bytes()[7] != b'-'
    {
        return Err(format!(
            "XYZ_INVALID_GIBS_DATE: date '{trimmed}' must be 'default' or YYYY-MM-DD"
        ));
    }
    let parsed = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d").map_err(|_| {
        format!("XYZ_INVALID_GIBS_DATE: date '{trimmed}' is not a valid calendar date (YYYY-MM-DD)")
    })?;
    let year = parsed.format("%Y").to_string().parse::<i32>().unwrap_or(0);
    if !(2000..=2100).contains(&year) {
        return Err(format!(
            "XYZ_INVALID_GIBS_DATE: date '{trimmed}' year must be between 2000 and 2100"
        ));
    }
    Ok(trimmed.to_owned())
}

/// Format the NASA GIBS WMTS EPSG:3857 tile URL for `(z, x, y)` and validated `date`.
pub fn build_nasa_gibs_tile_url(
    source_key: &str,
    date: &str,
    z: u32,
    x: u32,
    y: u32,
) -> Option<String> {
    let template = match canonical_nasa_gibs_source_key(source_key)? {
        NASA_MODIS_TERRA_TRUE_COLOR_KEY => MODIS_TERRA_TEMPLATE,
        NASA_VIIRS_SNPP_TRUE_COLOR_KEY => VIIRS_SNPP_TEMPLATE,
        _ => return None,
    };
    let clean_date = validate_nasa_gibs_date(Some(date)).unwrap_or_else(|_| "default".to_owned());
    Some(
        template
            .replace("{date}", &clean_date)
            .replace("{z}", &z.to_string())
            .replace("{y}", &y.to_string())
            .replace("{x}", &x.to_string()),
    )
}
