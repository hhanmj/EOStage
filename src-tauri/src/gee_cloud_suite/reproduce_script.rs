use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;

use super::catalog::lookup_dataset_profile;
use super::recipes::{CloudMaskPolicy, RecipeExecutionPlan, RecipeKind};
use super::{
    build_time_series_windows, is_static_dem_or_timeless_asset, resolve_change_detect_dates,
    resolve_cloud_mask_strategy, resolve_index_spec, CloudMaskStrategy, GeeCloudAnalyzeParams,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReproducibleScriptOutput {
    pub script: String,
    pub script_sha256: String,
    pub suggested_filename: String,
    pub line_count: usize,
    pub summary: String,
    pub zero_secret_verified: bool,
}

fn sha256_hex(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn py_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let code = c as u32;
                if code <= 0xff {
                    let _ = write!(out, "\\x{code:02x}");
                } else if code <= 0xffff {
                    let _ = write!(out, "\\u{code:04x}");
                } else {
                    let _ = write!(out, "\\U{code:08x}");
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn sanitize_comment_line(raw: &str) -> String {
    let replaced: String = raw
        .chars()
        .map(|c| match c {
            '\r' | '\n' | '\t' => ' ',
            '\\' => '/',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    replaced
        .replace("\"\"\"", "'''")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn fmt_f64(v: f64) -> String {
    if !v.is_finite() {
        return "0.0".to_owned();
    }
    if v.fract() == 0.0 && v.abs() < 1e12 {
        format!("{v:.1}")
    } else {
        let s = format!("{v:.6}");
        let trimmed = s.trim_end_matches('0');
        if trimmed.ends_with('.') {
            format!("{trimmed}0")
        } else {
            trimmed.to_owned()
        }
    }
}

fn fmt_bbox(bbox: [f64; 4]) -> String {
    format!(
        "[{}, {}, {}, {}]",
        fmt_f64(bbox[0]),
        fmt_f64(bbox[1]),
        fmt_f64(bbox[2]),
        fmt_f64(bbox[3])
    )
}

fn fmt_str_list(items: &[String]) -> String {
    let quoted: Vec<String> = items.iter().map(|c| py_quote(c)).collect();
    format!("[{}]", quoted.join(", "))
}

fn fmt_palette(palette: &[String]) -> String {
    fmt_str_list(palette)
}

fn sanitize_filename_token(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let collapsed: Vec<&str> = cleaned.split('_').filter(|s| !s.is_empty()).collect();
    if collapsed.is_empty() {
        "analysis".to_owned()
    } else {
        collapsed.join("_")
    }
}

fn validate_asset_id(raw: &str) -> Result<&str, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return Err(
            "REPRODUCE_SCRIPT_INVALID_ASSET_ID: asset_id must be 1..=256 characters".into(),
        );
    }
    if trimmed.starts_with('/') || trimmed.ends_with('/') || trimmed.contains("..") {
        return Err(format!(
            "REPRODUCE_SCRIPT_INVALID_ASSET_ID: invalid asset_id syntax `{}`",
            sanitize_comment_line(trimmed)
        ));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'/' | b'-'))
    {
        return Err(format!(
            "REPRODUCE_SCRIPT_INVALID_ASSET_ID: disallowed characters in asset_id `{}`",
            sanitize_comment_line(trimmed)
        ));
    }
    if trimmed.split('/').any(str::is_empty) {
        return Err(format!(
            "REPRODUCE_SCRIPT_INVALID_ASSET_ID: empty path segment in asset_id `{}`",
            sanitize_comment_line(trimmed)
        ));
    }
    Ok(trimmed)
}

fn validate_band_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err("REPRODUCE_SCRIPT_INVALID_BAND: band name must be 1..=64 characters".into());
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    {
        return Err(format!(
            "REPRODUCE_SCRIPT_INVALID_BAND: disallowed characters in band `{}`",
            sanitize_comment_line(trimmed)
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_crs_strict(raw: &str) -> Result<String, String> {
    let upper = raw.trim().to_ascii_uppercase();
    let Some(code) = upper.strip_prefix("EPSG:") else {
        return Err(format!(
            "REPRODUCE_SCRIPT_INVALID_CRS: CRS must use EPSG:<code> format, got `{}`",
            sanitize_comment_line(raw)
        ));
    };
    if code.is_empty() || code.len() > 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "REPRODUCE_SCRIPT_INVALID_CRS: invalid EPSG code `{}`",
            sanitize_comment_line(raw)
        ));
    }
    Ok(upper)
}

fn validate_bbox_strict(bbox: [f64; 4]) -> Result<[f64; 4], String> {
    let [west, south, east, north] = bbox;
    if !west.is_finite() || !south.is_finite() || !east.is_finite() || !north.is_finite() {
        return Err("REPRODUCE_SCRIPT_INVALID_BBOX: coordinates must be finite".into());
    }
    if !(-180.0..=180.0).contains(&west)
        || !(-180.0..=180.0).contains(&east)
        || !(-90.0..=90.0).contains(&south)
        || !(-90.0..=90.0).contains(&north)
    {
        return Err("REPRODUCE_SCRIPT_INVALID_BBOX: coordinates out of WGS-84 bounds".into());
    }
    if west >= east || south >= north {
        return Err("REPRODUCE_SCRIPT_INVALID_BBOX: invalid bounding box order".into());
    }
    Ok(bbox)
}

fn parse_iso_date_strict(raw: &str, field_name: &str) -> Result<NaiveDate, String> {
    let trimmed = raw.trim();
    if !trimmed.is_ascii() {
        return Err(format!(
            "REPRODUCE_SCRIPT_INVALID_DATE: `{field_name}` must be ASCII YYYY-MM-DD"
        ));
    }
    let date_part = if trimmed.len() > 10
        && trimmed.is_char_boundary(10)
        && matches!(trimmed.as_bytes().get(10), Some(b'T' | b' '))
    {
        &trimmed[..10]
    } else {
        trimmed
    };
    if date_part.len() != 10 {
        return Err(format!(
            "REPRODUCE_SCRIPT_INVALID_DATE: `{field_name}` must use YYYY-MM-DD format"
        ));
    }
    NaiveDate::parse_from_str(date_part, "%Y-%m-%d").map_err(|_| {
        format!("REPRODUCE_SCRIPT_INVALID_DATE: `{field_name}` is not a valid calendar date")
    })
}

fn unescape_python_string_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.peek().copied() {
                Some('\\') => {
                    chars.next();
                    out.push('\\');
                }
                Some('"') => {
                    chars.next();
                    out.push('"');
                }
                Some('\'') => {
                    chars.next();
                    out.push('\'');
                }
                _ => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn contains_windows_drive_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 3 {
        return false;
    }
    for i in 0..=bytes.len() - 3 {
        let drive = bytes[i];
        let colon = bytes[i + 1];
        let sep = bytes[i + 2];
        if drive.is_ascii_alphabetic() && colon == b':' && (sep == b'\\' || sep == b'/') {
            let prev_is_alnum = i > 0 && bytes[i - 1].is_ascii_alphanumeric();
            if !prev_is_alnum {
                return true;
            }
        }
    }
    false
}

fn contains_unc_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 5 {
        return false;
    }
    for i in 0..bytes.len().saturating_sub(4) {
        if bytes[i] == b'\\' && bytes[i + 1] == b'\\' && bytes[i + 2].is_ascii_alphanumeric() {
            let prev_is_backslash = i > 0 && bytes[i - 1] == b'\\';
            if prev_is_backslash {
                continue;
            }
            let rest = &bytes[i + 2..];
            if let Some(pos) = rest.iter().position(|&b| b == b'\\') {
                if pos >= 1 && rest.get(pos + 1).is_some_and(|b| b.is_ascii_alphanumeric()) {
                    return true;
                }
            }
        }
    }
    false
}

fn contains_prefixed_token(text: &str, prefix: &str, min_tail_len: usize) -> bool {
    let mut search = text;
    while let Some(idx) = search.find(prefix) {
        let after = &search[idx + prefix.len()..];
        let tail_len = after
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
            .count();
        if tail_len >= min_tail_len {
            return true;
        }
        search = &search[idx + prefix.len()..];
    }
    false
}

fn contains_jwt_token(text: &str) -> bool {
    let mut search = text;
    while let Some(idx) = search.find("eyJ") {
        let after = &search[idx + 3..];
        let seg1_len = after
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
            .count();
        if seg1_len >= 6 && after.get(seg1_len..seg1_len + 4) == Some(".eyJ") {
            return true;
        }
        search = &search[idx + 3..];
    }
    false
}

fn check_secret_patterns(candidate: &str) -> Result<(), String> {
    let lower = candidate.to_ascii_lowercase();
    let forbidden_markers: &[(&str, &str)] = &[
        ("private key-----", "PEM private key marker"),
        ("ya29.", "OAuth2 bearer token prefix"),
        ("bearer ", "HTTP Bearer authorization header"),
        ("authorization:", "HTTP Authorization header"),
        ("refresh_token", "OAuth refresh token field"),
        ("client_secret", "OAuth client secret field"),
        ("access_token", "OAuth access token field"),
        ("eostage_gee_access_token", "internal runtime token env var"),
        ("credentials-vault", "local credential vault filename"),
        ("file://", "local file URI"),
        ("gs://", "cloud storage bucket URI"),
        ("/users/", "macOS local user path"),
        ("/home/", "Linux local user path"),
        ("/root/", "Linux root home path"),
        ("/var/folders/", "macOS temporary user path"),
        ("/private/", "macOS private system path"),
        ("/tmp/", "POSIX temporary path"),
        (".gserviceaccount.com", "service account email"),
    ];
    for (needle, label) in forbidden_markers {
        if lower.contains(needle) {
            return Err(format!(
                "REPRODUCE_SCRIPT_SECRET_LEAK: detected forbidden {label} in generated script"
            ));
        }
    }
    if contains_windows_drive_path(candidate) {
        return Err(
            "REPRODUCE_SCRIPT_SECRET_LEAK: detected forbidden Windows drive path in generated script"
                .into(),
        );
    }
    if contains_unc_path(candidate) {
        return Err(
            "REPRODUCE_SCRIPT_SECRET_LEAK: detected forbidden Windows UNC path in generated script"
                .into(),
        );
    }
    if contains_prefixed_token(candidate, "AIza", 25) {
        return Err(
            "REPRODUCE_SCRIPT_SECRET_LEAK: detected forbidden Google API key in generated script"
                .into(),
        );
    }
    if contains_prefixed_token(candidate, "1//", 8) {
        return Err(
            "REPRODUCE_SCRIPT_SECRET_LEAK: detected forbidden OAuth refresh token in generated script"
                .into(),
        );
    }
    if contains_jwt_token(candidate) {
        return Err(
            "REPRODUCE_SCRIPT_SECRET_LEAK: detected forbidden JWT credential in generated script"
                .into(),
        );
    }
    Ok(())
}

/// Fail-closed audit verifying a generated reproducible script contains zero tokens,
/// private keys, credentials, or local filesystem paths (checking both raw and unescaped views).
pub fn assert_script_zero_secrets(script: &str) -> Result<(), String> {
    check_secret_patterns(script)?;
    let unescaped = unescape_python_string_escapes(script);
    if unescaped != script {
        check_secret_patterns(&unescaped)?;
    }
    Ok(())
}

fn finalize_output(
    script: String,
    suggested_filename: String,
    summary: String,
) -> Result<ReproducibleScriptOutput, String> {
    let normalized = script.replace("\r\n", "\n");
    assert_script_zero_secrets(&normalized)?;
    let line_count = normalized.lines().count();
    let script_sha256 = sha256_hex(&normalized);
    Ok(ReproducibleScriptOutput {
        script: normalized,
        script_sha256,
        suggested_filename,
        line_count,
        summary,
        zero_secret_verified: true,
    })
}

fn emit_require_non_empty_helper(out: &mut String) {
    out.push_str(
        r#"def require_non_empty(col, label):
    if col.size().getInfo() == 0:
        raise ValueError(
            "Empty Earth Engine collection for " + str(label) + "; widen date range or relax max_cloud."
        )
    return col

"#,
    );
}

fn emit_dem_slope_helper(out: &mut String, slope_lt_deg: f64, var_name: &str) {
    let _ = writeln!(
        out,
        r#"dem_col = ee.ImageCollection("COPERNICUS/DEM/GLO30").filterBounds(AOI).select("DEM")
dem = dem_col.mosaic().setDefaultProjection("EPSG:4326", None, 30.0)
{var_name} = ee.Terrain.slope(dem).lt({slope_lt})
"#,
        var_name = var_name,
        slope_lt = fmt_f64(slope_lt_deg),
    );
}

fn emit_optical_mask_and_scale_helpers(
    out: &mut String,
    asset_id: &str,
    policy: &CloudMaskPolicy,
    max_cloud_pct: f64,
) {
    let upper = asset_id.to_ascii_uppercase();
    if upper.contains("S2_SR") {
        match policy {
            CloudMaskPolicy::Sentinel2CloudScorePlus => {
                let _ = writeln!(
                    out,
                    r#"def load_optical_collection(start_date, end_date):
    s2 = (
        ee.ImageCollection({asset})
        .filterBounds(AOI)
        .filterDate(start_date, end_date)
        .filter(ee.Filter.lt("CLOUDY_PIXEL_PERCENTAGE", {cloud}))
    )
    cs_plus = (
        ee.ImageCollection("GOOGLE/CLOUD_SCORE_PLUS/V1/S2_HARMONIZED")
        .filterBounds(AOI)
        .filterDate(start_date, end_date)
    )
    linked = s2.linkCollection(cs_plus, ["cs_cdf"])

    def mask_and_scale(img):
        clear_mask = img.select("cs_cdf").gte(0.60)
        optical = img.select(["B2", "B3", "B4", "B8", "B11", "B12"]).multiply(0.0001)
        return optical.updateMask(clear_mask).copyProperties(img, ["system:time_start"])

    return linked.map(mask_and_scale)
"#,
                    asset = py_quote(asset_id),
                    cloud = fmt_f64(max_cloud_pct),
                );
            }
            _ => {
                let _ = writeln!(
                    out,
                    r#"def load_optical_collection(start_date, end_date):
    s2 = (
        ee.ImageCollection({asset})
        .filterBounds(AOI)
        .filterDate(start_date, end_date)
        .filter(ee.Filter.lt("CLOUDY_PIXEL_PERCENTAGE", {cloud}))
    )

    def mask_and_scale(img):
        scl = img.select("SCL")
        clear_mask = (
            scl.neq(0)
            .And(scl.neq(1))
            .And(scl.neq(3))
            .And(scl.neq(8))
            .And(scl.neq(9))
            .And(scl.neq(10))
            .And(scl.neq(11))
        )
        optical = img.select(["B2", "B3", "B4", "B8", "B11", "B12"]).multiply(0.0001)
        return optical.updateMask(clear_mask).copyProperties(img, ["system:time_start"])

    return s2.map(mask_and_scale)
"#,
                    asset = py_quote(asset_id),
                    cloud = fmt_f64(max_cloud_pct),
                );
            }
        }
    } else if upper.contains("C02/T1_L2") {
        let is_l57 = upper.contains("LT05") || upper.contains("LE07");
        let sr_bands = if is_l57 {
            r#"["SR_B1", "SR_B2", "SR_B3", "SR_B4", "SR_B5", "SR_B7"]"#
        } else {
            r#"["SR_B2", "SR_B3", "SR_B4", "SR_B5", "SR_B6", "SR_B7"]"#
        };
        let _ = writeln!(
            out,
            r#"def load_optical_collection(start_date, end_date):
    landsat = (
        ee.ImageCollection({asset})
        .filterBounds(AOI)
        .filterDate(start_date, end_date)
        .filter(ee.Filter.lt("CLOUD_COVER", {cloud}))
    )

    def mask_and_scale(img):
        qa = img.select("QA_PIXEL")
        # Clear fill (bit 0), dilated cloud (1), cirrus (2), cloud (3), shadow (4), snow (5)
        qa_mask = qa.bitwiseAnd(0b111111).eq(0)
        sat_mask = img.select("QA_RADSAT").eq(0)
        optical = img.select({bands}).multiply(0.0000275).add(-0.2)
        return optical.updateMask(qa_mask.And(sat_mask)).copyProperties(img, ["system:time_start"])

    return landsat.map(mask_and_scale)
"#,
            asset = py_quote(asset_id),
            cloud = fmt_f64(max_cloud_pct),
            bands = sr_bands,
        );
    } else {
        let _ = writeln!(
            out,
            r#"def load_optical_collection(start_date, end_date):
    return (
        ee.ImageCollection({asset})
        .filterBounds(AOI)
        .filterDate(start_date, end_date)
    )
"#,
            asset = py_quote(asset_id),
        );
    }
}

fn optical_band_tuple(
    asset_id: &str,
) -> Option<(
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
)> {
    let upper = asset_id.to_ascii_uppercase();
    if upper.contains("LC08") || upper.contains("LC09") {
        Some(("SR_B2", "SR_B3", "SR_B4", "SR_B5", "SR_B6", "SR_B7"))
    } else if upper.contains("LT05") || upper.contains("LE07") {
        Some(("SR_B1", "SR_B2", "SR_B3", "SR_B4", "SR_B5", "SR_B7"))
    } else if upper.contains("S2_SR")
        || upper.contains("S2_HARMONIZED")
        || upper.contains("SENTINEL")
    {
        Some(("B2", "B3", "B4", "B8", "B11", "B12"))
    } else if upper.contains("HLSS30") {
        Some(("B2", "B3", "B4", "B8A", "B11", "B12"))
    } else if upper.contains("HLSL30") {
        Some(("B2", "B3", "B4", "B5", "B6", "B7"))
    } else if upper.contains("MODIS") || upper.contains("MOD09") || upper.contains("MYD09") {
        Some((
            "sur_refl_b03",
            "sur_refl_b04",
            "sur_refl_b01",
            "sur_refl_b02",
            "sur_refl_b06",
            "sur_refl_b07",
        ))
    } else {
        None
    }
}

fn require_window(
    plan: &RecipeExecutionPlan,
    index: usize,
) -> Result<&super::recipes::DateWindow, String> {
    plan.date_windows.get(index).ok_or_else(|| {
        format!(
            "REPRODUCE_SCRIPT_INVALID_PLAN: missing date_windows[{index}] for {}",
            plan.recipe_kind.as_str()
        )
    })
}

fn require_step(
    plan: &RecipeExecutionPlan,
    index: usize,
) -> Result<&super::recipes::RecipeStepSpec, String> {
    plan.steps.get(index).ok_or_else(|| {
        format!(
            "REPRODUCE_SCRIPT_INVALID_PLAN: missing steps[{index}] for {}",
            plan.recipe_kind.as_str()
        )
    })
}

/// Render a validated `RecipeExecutionPlan` into a deterministic, zero-secret,
/// self-contained Earth Engine Python script.
pub fn render_reproducible_script_for_recipe(
    plan: &RecipeExecutionPlan,
) -> Result<ReproducibleScriptOutput, String> {
    assert_script_zero_secrets(&plan.title)?;
    assert_script_zero_secrets(&plan.recipe_id)?;
    assert_script_zero_secrets(&plan.primary_asset_id)?;
    assert_script_zero_secrets(&plan.calibration.formula)?;
    assert_script_zero_secrets(&plan.provenance.plan_sha256)?;

    let asset_id = validate_asset_id(&plan.primary_asset_id)?;
    let bbox = validate_bbox_strict(plan.bbox)?;
    let crs = validate_crs_strict(&plan.crs)?;
    if !plan.scale_m.is_finite() || plan.scale_m <= 0.0 {
        return Err("REPRODUCE_SCRIPT_INVALID_SCALE: scale_m must be finite and positive".into());
    }
    if let Some(cloud) = plan.max_cloud_pct {
        if !cloud.is_finite() || !(0.0..=100.0).contains(&cloud) {
            return Err("REPRODUCE_SCRIPT_INVALID_CLOUD: max_cloud_pct must be in [0, 100]".into());
        }
    }
    if plan.date_windows.is_empty() {
        return Err("REPRODUCE_SCRIPT_INVALID_PLAN: date_windows must not be empty".into());
    }
    for (idx, w) in plan.date_windows.iter().enumerate() {
        let s = parse_iso_date_strict(&w.start_date, &format!("date_windows[{idx}].start_date"))?;
        let e = parse_iso_date_strict(&w.end_date, &format!("date_windows[{idx}].end_date"))?;
        if s >= e {
            return Err(format!(
                "REPRODUCE_SCRIPT_INVALID_DATE_ORDER: date_windows[{idx}] start must precede end"
            ));
        }
    }

    let mut out = String::with_capacity(6144);
    let _ = writeln!(
        out,
        r#"# Reproducible Google Earth Engine Script
# Recipe: {title} ({recipe_id})
# Primary Dataset: {asset}
# CRS / Scale: {crs} @ {scale} m
# Calibration: {cal}
# Plan SHA-256: {hash}
#
# Zero secrets, zero credentials, and zero local paths are embedded in this script.
# Run after authenticating Earth Engine (`earthengine authenticate`).

import json
import ee

# Initialize Earth Engine (optionally pass project="your-gcp-project-id")
ee.Initialize()

AOI = ee.Geometry.Rectangle(
    {bbox},
    proj="EPSG:4326",
    geodesic=False,
)
CRS = {crs_q}
SCALE_M = {scale}
TILE_SCALE = {tile_scale}
MAX_PIXELS = {max_pixels}
VIS_PARAMS = {{
    "min": {vmin},
    "max": {vmax},
    "palette": {pal},
}}
"#,
        title = sanitize_comment_line(&plan.title),
        recipe_id = sanitize_comment_line(&plan.recipe_id),
        asset = sanitize_comment_line(asset_id),
        crs = sanitize_comment_line(&crs),
        scale = fmt_f64(plan.scale_m),
        cal = sanitize_comment_line(&plan.calibration.formula),
        hash = sanitize_comment_line(&plan.provenance.plan_sha256),
        bbox = fmt_bbox(bbox),
        crs_q = py_quote(&crs),
        tile_scale = plan.guardrails.recommended_tile_scale.max(1),
        max_pixels = plan.guardrails.max_pixels.max(1_000_000),
        vmin = fmt_f64(plan.outputs.vis_min),
        vmax = fmt_f64(plan.outputs.vis_max),
        pal = fmt_palette(&plan.outputs.palette),
    );
    emit_require_non_empty_helper(&mut out);

    match plan.recipe_kind {
        RecipeKind::FloodMapping => render_flood_mapping_body(&mut out, plan)?,
        RecipeKind::WildfireSeverity => render_wildfire_severity_body(&mut out, plan, asset_id)?,
        RecipeKind::UrbanExpansion => render_urban_expansion_body(&mut out, plan, asset_id)?,
        RecipeKind::DroughtNdviAnomaly => render_drought_anomaly_body(&mut out, plan, asset_id)?,
        RecipeKind::CropPhenologyComposite => render_crop_phenology_body(&mut out, plan, asset_id)?,
        RecipeKind::SurfaceWaterChange => {
            render_surface_water_change_body(&mut out, plan, asset_id)?
        }
    }

    let first_start = plan
        .date_windows
        .first()
        .map(|w| sanitize_filename_token(&w.start_date.replace('-', "")))
        .unwrap_or_else(|| "run".to_owned());
    let filename = format!(
        "reproduce_{}_{}.py",
        sanitize_filename_token(plan.recipe_kind.as_str()),
        first_start
    );
    let summary = format!(
        "Deterministic Earth Engine Python script for {} ({}, {} m)",
        sanitize_comment_line(&plan.title),
        asset_id,
        fmt_f64(plan.scale_m)
    );
    finalize_output(out, filename, summary)
}

fn render_flood_mapping_body(out: &mut String, plan: &RecipeExecutionPlan) -> Result<(), String> {
    let pre = require_window(plan, 0)?;
    let post = require_window(plan, 1)?;
    let step1_params = &require_step(plan, 0)?.parameters;
    let step4_params = &require_step(plan, 3)?.parameters;
    let pol = step1_params["polarization"].as_str().unwrap_or("VV");
    let orbit = step1_params["orbit"].as_str().unwrap_or("DESCENDING");
    let thresh_db = step4_params["delta_db_lt"].as_f64().unwrap_or(-3.0);
    let perm_water_lt = step4_params["permanent_water_occurrence_lt"]
        .as_f64()
        .unwrap_or(80.0);
    let slope_lt = step4_params["slope_lt_deg"].as_f64().unwrap_or(5.0);

    let _ = writeln!(
        out,
        r#"def composite_sar_linear_power(start_date, end_date, label):
    col = (
        ee.ImageCollection("COPERNICUS/S1_GRD")
        .filterBounds(AOI)
        .filterDate(start_date, end_date)
        .filter(ee.Filter.eq("instrumentMode", "IW"))
        .filter(ee.Filter.listContains("transmitterReceiverPolarisation", {pol}))
        .filter(ee.Filter.eq("orbitProperties_pass", {orbit}))
        .select({pol})
    )
    require_non_empty(col, label)
    # Convert dB to linear power 10^(dB/10) before temporal median and speckle filtering
    linear_col = col.map(lambda img: ee.Image(10.0).pow(img.divide(10.0)))
    linear_med = linear_col.median().focalMedian(radius=30.0, kernelType="circle", units="meters")
    return linear_med.log10().multiply(10.0).rename({pol})


pre_db = composite_sar_linear_power({pre_s}, {pre_e}, "pre_event")
post_db = composite_sar_linear_power({post_s}, {post_e}, "post_event")
delta_db = post_db.subtract(pre_db).rename("delta_db")

jrc_occurrence = ee.Image("JRC/GSW1_4/GlobalSurfaceWater").select("occurrence").unmask(0)
not_permanent_water = jrc_occurrence.lt({perm_lt})
permanent_water_mask = jrc_occurrence.gte({perm_lt})
"#,
        pol = py_quote(pol),
        orbit = py_quote(orbit),
        pre_s = py_quote(&pre.start_date),
        pre_e = py_quote(&pre.end_date),
        post_s = py_quote(&post.start_date),
        post_e = py_quote(&post.end_date),
        perm_lt = fmt_f64(perm_water_lt),
    );
    emit_dem_slope_helper(out, slope_lt, "gentle_slope");
    let _ = writeln!(
        out,
        r#"flood_mask = delta_db.lt({thresh_db}).And(not_permanent_water).And(gentle_slope).selfMask().rename("flood_mask")
px_km2 = ee.Image.pixelArea().divide(1e6)
area_stack = ee.Image.cat([
    px_km2.updateMask(flood_mask).rename("flooded_area_km2"),
    px_km2.updateMask(permanent_water_mask).rename("permanent_water_excluded_km2"),
])

area_stats = area_stack.reduceRegion(
    reducer=ee.Reducer.sum(),
    geometry=AOI,
    scale=SCALE_M,
    crs=CRS,
    maxPixels=MAX_PIXELS,
    tileScale=TILE_SCALE,
    bestEffort=False,
)
delta_stats = delta_db.reduceRegion(
    reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
    geometry=AOI,
    scale=SCALE_M,
    crs=CRS,
    maxPixels=MAX_PIXELS,
    tileScale=TILE_SCALE,
    bestEffort=False,
)

RESULT = ee.Dictionary({{
    "recipe": "flood_mapping",
    "delta_db_stats": delta_stats,
    "flooded_area_km2": area_stats.get("flooded_area_km2"),
    "permanent_water_excluded_km2": area_stats.get("permanent_water_excluded_km2"),
}}).getInfo()

if __name__ == "__main__":
    print(json.dumps(RESULT, indent=2, sort_keys=True))
"#,
        thresh_db = fmt_f64(thresh_db),
    );
    Ok(())
}

fn render_wildfire_severity_body(
    out: &mut String,
    plan: &RecipeExecutionPlan,
    asset_id: &str,
) -> Result<(), String> {
    let pre = require_window(plan, 0)?;
    let post = require_window(plan, 1)?;
    let (_, _, _, nir, _, swir2) = optical_band_tuple(asset_id).ok_or_else(|| {
        format!("REPRODUCE_SCRIPT_UNSUPPORTED_SENSOR: no optical bands known for `{asset_id}`")
    })?;
    let use_rdnbr = plan.outputs.primary_band.eq_ignore_ascii_case("RdNBR");

    emit_optical_mask_and_scale_helpers(
        out,
        asset_id,
        &plan.cloud_mask_policy,
        plan.max_cloud_pct.unwrap_or(25.0),
    );

    let (classify_block, labels_py, area_stack_py, result_extra_py) = if use_rdnbr {
        (
            r#"# Miller & Thode (2007) 4-level burn severity classification on RdNBR
severity_metric = rdnbr
severity_class = (
    ee.Image(0)
    .where(severity_metric.gte(0.069).And(severity_metric.lt(0.316)), 1)
    .where(severity_metric.gte(0.316).And(severity_metric.lt(0.641)), 2)
    .where(severity_metric.gte(0.641), 3)
    .updateMask(severity_metric.mask())
    .rename("severity_class")
)"#,
            r#"["Unburned", "Low", "Moderate", "High"]"#,
            r#"    px_km2.updateMask(severity_class.eq(0)).rename("unburned_km2"),
    px_km2.updateMask(severity_class.eq(1)).rename("low_severity_km2"),
    px_km2.updateMask(severity_class.eq(2)).rename("moderate_severity_km2"),
    px_km2.updateMask(severity_class.eq(3)).rename("high_severity_km2"),
    px_km2.updateMask(severity_class.gte(1)).rename("total_burned_km2"),"#,
            r#"    "unburned_km2": area_stats.get("unburned_km2"),
    "low_severity_km2": area_stats.get("low_severity_km2"),
    "moderate_severity_km2": area_stats.get("moderate_severity_km2"),
    "high_severity_km2": area_stats.get("high_severity_km2"),
    "total_burned_km2": area_stats.get("total_burned_km2"),"#,
        )
    } else {
        (
            r#"# USGS Key & Benson (2006) 5-level burn severity classification on dNBR
severity_metric = dnbr
severity_class = (
    ee.Image(0)
    .where(severity_metric.gte(0.10).And(severity_metric.lt(0.27)), 1)
    .where(severity_metric.gte(0.27).And(severity_metric.lt(0.44)), 2)
    .where(severity_metric.gte(0.44).And(severity_metric.lt(0.66)), 3)
    .where(severity_metric.gte(0.66), 4)
    .updateMask(severity_metric.mask())
    .rename("severity_class")
)"#,
            r#"["Unburned", "Low", "Moderate-Low", "Moderate-High", "High"]"#,
            r#"    px_km2.updateMask(severity_class.eq(0)).rename("unburned_km2"),
    px_km2.updateMask(severity_class.eq(1)).rename("low_severity_km2"),
    px_km2.updateMask(severity_class.eq(2)).rename("moderate_low_severity_km2"),
    px_km2.updateMask(severity_class.eq(3)).rename("moderate_high_severity_km2"),
    px_km2.updateMask(severity_class.eq(4)).rename("high_severity_km2"),
    px_km2.updateMask(severity_class.gte(1)).rename("total_burned_km2"),"#,
            r#"    "unburned_km2": area_stats.get("unburned_km2"),
    "low_severity_km2": area_stats.get("low_severity_km2"),
    "moderate_low_severity_km2": area_stats.get("moderate_low_severity_km2"),
    "moderate_high_severity_km2": area_stats.get("moderate_high_severity_km2"),
    "high_severity_km2": area_stats.get("high_severity_km2"),
    "total_burned_km2": area_stats.get("total_burned_km2"),"#,
        )
    };

    let _ = writeln!(
        out,
        r#"def compute_nbr_composite(start_date, end_date, label):
    col = require_non_empty(load_optical_collection(start_date, end_date), label)
    comp = col.median()
    return comp.normalizedDifference([{nir}, {swir2}]).rename("NBR")


pre_nbr = compute_nbr_composite({pre_s}, {pre_e}, "pre_fire")
post_nbr = compute_nbr_composite({post_s}, {post_e}, "post_fire")
dnbr = pre_nbr.subtract(post_nbr).rename("dNBR")
rdnbr = dnbr.divide(pre_nbr.abs().max(0.001).sqrt()).rename("RdNBR")

{classify_block}

px_km2 = ee.Image.pixelArea().divide(1e6)
area_stack = ee.Image.cat([
{area_stack_py}
])
area_stats = area_stack.reduceRegion(
    reducer=ee.Reducer.sum(),
    geometry=AOI,
    scale=SCALE_M,
    crs=CRS,
    maxPixels=MAX_PIXELS,
    tileScale=TILE_SCALE,
    bestEffort=False,
)
dnbr_stats = dnbr.addBands(rdnbr).reduceRegion(
    reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
    geometry=AOI,
    scale=SCALE_M,
    crs=CRS,
    maxPixels=MAX_PIXELS,
    tileScale=TILE_SCALE,
    bestEffort=False,
)

RESULT = ee.Dictionary({{
    "recipe": "wildfire_severity",
    "metric": {metric_q},
    "severity_labels": {labels_py},
    "index_stats": dnbr_stats,
    "area_metrics_km2": area_stats,
{result_extra_py}
}}).getInfo()

if __name__ == "__main__":
    print(json.dumps(RESULT, indent=2, sort_keys=True))
"#,
        nir = py_quote(nir),
        swir2 = py_quote(swir2),
        pre_s = py_quote(&pre.start_date),
        pre_e = py_quote(&pre.end_date),
        post_s = py_quote(&post.start_date),
        post_e = py_quote(&post.end_date),
        classify_block = classify_block,
        area_stack_py = area_stack_py,
        metric_q = py_quote(if use_rdnbr { "RdNBR" } else { "dNBR" }),
        labels_py = labels_py,
        result_extra_py = result_extra_py,
    );
    Ok(())
}

fn render_urban_expansion_body(
    out: &mut String,
    plan: &RecipeExecutionPlan,
    asset_id: &str,
) -> Result<(), String> {
    let pre = require_window(plan, 0)?;
    let post = require_window(plan, 1)?;
    let (_, _, red, nir, swir1, _) = optical_band_tuple(asset_id).ok_or_else(|| {
        format!("REPRODUCE_SCRIPT_UNSUPPORTED_SENSOR: no optical bands known for `{asset_id}`")
    })?;
    let ndbi_gt = require_step(plan, 0)?.parameters["ndbi_gt"]
        .as_f64()
        .unwrap_or(0.0);
    let delta_gt = require_step(plan, 2)?.parameters["delta_ndbi_gt"]
        .as_f64()
        .unwrap_or(0.10);

    emit_optical_mask_and_scale_helpers(
        out,
        asset_id,
        &plan.cloud_mask_policy,
        plan.max_cloud_pct.unwrap_or(25.0),
    );
    let _ = writeln!(
        out,
        r#"def compute_builtup_metrics(start_date, end_date, label):
    col = require_non_empty(load_optical_collection(start_date, end_date), label)
    comp = col.median()
    ndbi = comp.normalizedDifference([{swir1}, {nir}]).rename("NDBI")
    ndvi = comp.normalizedDifference([{nir}, {red}]).rename("NDVI")
    builtup = ndbi.gt({ndbi_gt}).And(ndvi.lt(0.25)).rename("builtup")
    return ndbi, builtup


pre_ndbi, pre_builtup = compute_builtup_metrics({pre_s}, {pre_e}, "pre_period")
post_ndbi, post_builtup = compute_builtup_metrics({post_s}, {post_e}, "post_period")
delta_ndbi = post_ndbi.subtract(pre_ndbi).rename("delta_NDBI")
expansion_mask = post_builtup.eq(1).And(pre_builtup.eq(0)).And(delta_ndbi.gt({delta_gt}))

px_km2 = ee.Image.pixelArea().divide(1e6)
area_stack = ee.Image.cat([
    px_km2.updateMask(pre_builtup).rename("pre_builtup_km2"),
    px_km2.updateMask(post_builtup).rename("post_builtup_km2"),
    px_km2.updateMask(expansion_mask).rename("net_expansion_km2"),
])
area_stats = area_stack.reduceRegion(
    reducer=ee.Reducer.sum(),
    geometry=AOI,
    scale=SCALE_M,
    crs=CRS,
    maxPixels=MAX_PIXELS,
    tileScale=TILE_SCALE,
    bestEffort=False,
)
delta_stats = delta_ndbi.reduceRegion(
    reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
    geometry=AOI,
    scale=SCALE_M,
    crs=CRS,
    maxPixels=MAX_PIXELS,
    tileScale=TILE_SCALE,
    bestEffort=False,
)

RESULT = ee.Dictionary({{
    "recipe": "urban_expansion",
    "delta_ndbi_stats": delta_stats,
    "area_km2": area_stats,
}}).getInfo()

if __name__ == "__main__":
    print(json.dumps(RESULT, indent=2, sort_keys=True))
"#,
        swir1 = py_quote(swir1),
        nir = py_quote(nir),
        red = py_quote(red),
        ndbi_gt = fmt_f64(ndbi_gt),
        delta_gt = fmt_f64(delta_gt),
        pre_s = py_quote(&pre.start_date),
        pre_e = py_quote(&pre.end_date),
        post_s = py_quote(&post.start_date),
        post_e = py_quote(&post.end_date),
    );
    Ok(())
}

fn render_drought_anomaly_body(
    out: &mut String,
    plan: &RecipeExecutionPlan,
    asset_id: &str,
) -> Result<(), String> {
    let base = require_window(plan, 0)?;
    let target = require_window(plan, 1)?;
    let (_, _, red, nir, _, _) = optical_band_tuple(asset_id).ok_or_else(|| {
        format!("REPRODUCE_SCRIPT_UNSUPPORTED_SENSOR: no optical bands known for `{asset_id}`")
    })?;
    let step3_params = &require_step(plan, 2)?.parameters;
    let mode = step3_params["mode"].as_str().unwrap_or("zscore");
    let base_s_dt = parse_iso_date_strict(&base.start_date, "baseline.start_date")?;
    let base_e_dt = parse_iso_date_strict(&base.end_date, "baseline.end_date")?;
    let target_s_dt = parse_iso_date_strict(&target.start_date, "target.start_date")?;
    let target_e_dt = parse_iso_date_strict(&target.end_date, "target.end_date")?;
    let start_doy = target_s_dt.ordinal();
    let end_doy = target_e_dt.ordinal();
    let base_start_year = base_s_dt.year();
    let base_end_year = base_e_dt.year();

    emit_optical_mask_and_scale_helpers(
        out,
        asset_id,
        &plan.cloud_mask_policy,
        plan.max_cloud_pct.unwrap_or(30.0),
    );

    let (anomaly_block, area_stack_py, result_metrics_py) = if mode == "zscore" {
        let severe_lt = step3_params["severe_lt"].as_f64().unwrap_or(-1.5);
        let moderate_lt = step3_params["moderate_lt"].as_f64().unwrap_or(-1.0);
        let mild_lt = step3_params["mild_lt"].as_f64().unwrap_or(-0.5);
        (
            format!(
                r#"baseline_std = baseline_ndvi_col.reduce(ee.Reducer.stdDev()).max(0.01)
anomaly = target_ndvi.subtract(baseline_mean).divide(baseline_std).rename("NDVI_zscore")
severe_mask = anomaly.lt({severe_lt})
moderate_mask = anomaly.gte({severe_lt}).And(anomaly.lt({moderate_lt}))
mild_mask = anomaly.gte({moderate_lt}).And(anomaly.lt({mild_lt}))
total_drought_mask = anomaly.lt({mild_lt})"#,
                severe_lt = fmt_f64(severe_lt),
                moderate_lt = fmt_f64(moderate_lt),
                mild_lt = fmt_f64(mild_lt),
            ),
            r#"    px_km2.updateMask(severe_mask).rename("severe_drought_km2"),
    px_km2.updateMask(moderate_mask).rename("moderate_drought_km2"),
    px_km2.updateMask(mild_mask).rename("mild_drought_km2"),
    px_km2.updateMask(total_drought_mask).rename("total_drought_affected_km2"),"#,
            r#"    "severe_drought_km2": drought_area.get("severe_drought_km2"),
    "moderate_drought_km2": drought_area.get("moderate_drought_km2"),
    "mild_drought_km2": drought_area.get("mild_drought_km2"),
    "total_drought_affected_km2": drought_area.get("total_drought_affected_km2"),"#,
        )
    } else {
        let severe_lt = step3_params["severe_lt"].as_f64().unwrap_or(-0.15);
        let moderate_lt = step3_params["moderate_lt"].as_f64().unwrap_or(-0.05);
        (
            format!(
                r#"anomaly = target_ndvi.subtract(baseline_mean).rename("NDVI_delta")
severe_mask = anomaly.lt({severe_lt})
moderate_mask = anomaly.gte({severe_lt}).And(anomaly.lt({moderate_lt}))
total_drought_mask = anomaly.lt({moderate_lt})"#,
                severe_lt = fmt_f64(severe_lt),
                moderate_lt = fmt_f64(moderate_lt),
            ),
            r#"    px_km2.updateMask(severe_mask).rename("severe_drought_km2"),
    px_km2.updateMask(moderate_mask).rename("moderate_drought_km2"),
    px_km2.updateMask(total_drought_mask).rename("total_drought_affected_km2"),"#,
            r#"    "severe_drought_km2": drought_area.get("severe_drought_km2"),
    "moderate_drought_km2": drought_area.get("moderate_drought_km2"),
    "total_drought_affected_km2": drought_area.get("total_drought_affected_km2"),"#,
        )
    };

    let _ = writeln!(
        out,
        r#"def add_ndvi(img):
    return img.normalizedDifference([{nir}, {red}]).rename("NDVI")


def filter_doy_range(col, start_doy, end_doy):
    if start_doy <= end_doy:
        return col.filter(ee.Filter.calendarRange(start_doy, end_doy, "day_of_year"))
    # Southern Hemisphere / year-wrapping seasonal window (e.g. Nov-Feb)
    return col.filter(
        ee.Filter.Or(
            ee.Filter.calendarRange(start_doy, 366, "day_of_year"),
            ee.Filter.calendarRange(1, end_doy, "day_of_year"),
        )
    )


TARGET_START_DOY = {start_doy}
TARGET_END_DOY = {end_doy}
BASE_START_YEAR = {base_start_year}
BASE_END_YEAR = {base_end_year}

baseline_all = filter_doy_range(
    load_optical_collection({base_s}, {base_e}).map(add_ndvi),
    TARGET_START_DOY,
    TARGET_END_DOY,
)


def build_annual_baseline(yr):
    yr_num = ee.Number(yr)
    if TARGET_START_DOY <= TARGET_END_DOY:
        yr_col = baseline_all.filter(ee.Filter.calendarRange(yr_num, yr_num, "year"))
    else:
        season_start = ee.Date.fromYMD(yr_num, 1, 1).advance(TARGET_START_DOY - 1, "day")
        season_end = ee.Date.fromYMD(yr_num.add(1), 1, 1).advance(TARGET_END_DOY, "day")
        yr_col = baseline_all.filterDate(season_start, season_end)
    return yr_col.median().set("season_year", yr_num, "scene_count", yr_col.size())


annual_baseline_composites = ee.List.sequence(BASE_START_YEAR, BASE_END_YEAR).map(
    build_annual_baseline
)
baseline_ndvi_col = ee.ImageCollection.fromImages(annual_baseline_composites).filter(
    ee.Filter.gt("scene_count", 0)
)
require_non_empty(baseline_ndvi_col, "baseline_seasonal_composites")
baseline_mean = baseline_ndvi_col.mean()
target_col = require_non_empty(load_optical_collection({target_s}, {target_e}).map(add_ndvi), "target")
target_ndvi = target_col.median()

{anomaly_block}

anomaly_stats = anomaly.reduceRegion(
    reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
    geometry=AOI,
    scale=SCALE_M,
    crs=CRS,
    maxPixels=MAX_PIXELS,
    tileScale=TILE_SCALE,
    bestEffort=False,
)
px_km2 = ee.Image.pixelArea().divide(1e6)
drought_area = ee.Image.cat([
{area_stack_py}
]).reduceRegion(
    reducer=ee.Reducer.sum(),
    geometry=AOI,
    scale=SCALE_M,
    crs=CRS,
    maxPixels=MAX_PIXELS,
    tileScale=TILE_SCALE,
    bestEffort=False,
)

RESULT = ee.Dictionary({{
    "recipe": "drought_ndvi_anomaly",
    "mode": {mode_q},
    "baseline_season_years": baseline_ndvi_col.size(),
    "anomaly_stats": anomaly_stats,
    "area_metrics_km2": drought_area,
{result_metrics_py}
}}).getInfo()

if __name__ == "__main__":
    print(json.dumps(RESULT, indent=2, sort_keys=True))
"#,
        nir = py_quote(nir),
        red = py_quote(red),
        start_doy = start_doy,
        end_doy = end_doy,
        base_start_year = base_start_year,
        base_end_year = base_end_year,
        base_s = py_quote(&base.start_date),
        base_e = py_quote(&base.end_date),
        target_s = py_quote(&target.start_date),
        target_e = py_quote(&target.end_date),
        anomaly_block = anomaly_block,
        area_stack_py = area_stack_py,
        mode_q = py_quote(mode),
        result_metrics_py = result_metrics_py,
    );
    Ok(())
}

fn render_crop_phenology_body(
    out: &mut String,
    plan: &RecipeExecutionPlan,
    asset_id: &str,
) -> Result<(), String> {
    let (blue, _, red, nir, _, _) = optical_band_tuple(asset_id).ok_or_else(|| {
        format!("REPRODUCE_SCRIPT_UNSUPPORTED_SENSOR: no optical bands known for `{asset_id}`")
    })?;
    let idx = require_step(plan, 0)?.parameters["index"]
        .as_str()
        .unwrap_or("NDVI");
    let active_thresh = if idx == "EVI" { 0.25 } else { 0.35 };
    let high_thresh = if idx == "EVI" { 0.45 } else { 0.60 };

    emit_optical_mask_and_scale_helpers(
        out,
        asset_id,
        &plan.cloud_mask_policy,
        plan.max_cloud_pct.unwrap_or(30.0),
    );

    let index_fn = if idx == "EVI" {
        format!(
            r#"def compute_greenness(img):
    return img.expression(
        "2.5 * ((NIR - RED) / (NIR + 6.0 * RED - 7.5 * BLUE + 1.0))",
        {{
            "NIR": img.select({nir}),
            "RED": img.select({red}),
            "BLUE": img.select({blue}),
        }},
    ).rename("EVI")"#,
            nir = py_quote(nir),
            red = py_quote(red),
            blue = py_quote(blue),
        )
    } else {
        format!(
            r#"def compute_greenness(img):
    return img.normalizedDifference([{nir}, {red}]).rename("NDVI")"#,
            nir = py_quote(nir),
            red = py_quote(red),
        )
    };

    let windows_py: Vec<String> = plan
        .date_windows
        .iter()
        .map(|w| {
            format!(
                "    ({}, {}, {}),",
                py_quote(&w.label),
                py_quote(&w.start_date),
                py_quote(&w.end_date)
            )
        })
        .collect();

    let _ = writeln!(
        out,
        r#"{index_fn}


SEASON_WINDOWS = [
{windows}
]


def build_window_image(item):
    spec = ee.List(item)
    label = ee.String(spec.get(0))
    ws = ee.String(spec.get(1))
    we = ee.String(spec.get(2))
    win_col = load_optical_collection(ws, we)
    return win_col.map(compute_greenness).median().set(
        "window", label,
        "start_date", ws,
        "end_date", we,
        "scene_count", win_col.size(),
    )


def summarize_window_image(img):
    comp = img.rename({idx_q})
    return ee.Feature(
        None,
        {{
            "window": img.get("window"),
            "start_date": img.get("start_date"),
            "end_date": img.get("end_date"),
            "scene_count": img.get("scene_count"),
            "stats": comp.reduceRegion(
                reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
                geometry=AOI,
                scale=SCALE_M,
                crs=CRS,
                maxPixels=MAX_PIXELS,
                tileScale=TILE_SCALE,
                bestEffort=False,
            ),
        }},
    )


seasonal_col = ee.ImageCollection.fromImages(
    ee.List(SEASON_WINDOWS).map(build_window_image)
).filter(ee.Filter.gt("scene_count", 0))
require_non_empty(seasonal_col, "seasonal_windows")
window_summaries = seasonal_col.map(summarize_window_image)
peak_greenness = seasonal_col.max().rename("peak_greenness")
seasonal_amplitude = seasonal_col.max().subtract(seasonal_col.min()).rename("seasonal_amplitude")
peak_stats = peak_greenness.addBands(seasonal_amplitude).reduceRegion(
    reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
    geometry=AOI,
    scale=SCALE_M,
    crs=CRS,
    maxPixels=MAX_PIXELS,
    tileScale=TILE_SCALE,
    bestEffort=False,
)
px_km2 = ee.Image.pixelArea().divide(1e6)
area_stats = ee.Image.cat([
    px_km2.updateMask(peak_greenness.gte({active_thresh})).rename("active_cropland_km2"),
    px_km2.updateMask(peak_greenness.gte({high_thresh})).rename("high_vigour_crop_km2"),
]).reduceRegion(
    reducer=ee.Reducer.sum(),
    geometry=AOI,
    scale=SCALE_M,
    crs=CRS,
    maxPixels=MAX_PIXELS,
    tileScale=TILE_SCALE,
    bestEffort=False,
)

RESULT = ee.Dictionary({{
    "recipe": "crop_phenology_composite",
    "index": {idx_q},
    "peak_stats": peak_stats,
    "area_metrics_km2": area_stats,
    "active_cropland_km2": area_stats.get("active_cropland_km2"),
    "high_vigour_crop_km2": area_stats.get("high_vigour_crop_km2"),
    "windows": window_summaries,
}}).getInfo()

if __name__ == "__main__":
    print(json.dumps(RESULT, indent=2, sort_keys=True))
"#,
        index_fn = index_fn,
        windows = windows_py.join("\n"),
        idx_q = py_quote(idx),
        active_thresh = fmt_f64(active_thresh),
        high_thresh = fmt_f64(high_thresh),
    );
    Ok(())
}

fn render_surface_water_change_body(
    out: &mut String,
    plan: &RecipeExecutionPlan,
    asset_id: &str,
) -> Result<(), String> {
    let pre = require_window(plan, 0)?;
    let post = require_window(plan, 1)?;
    let step1_params = &require_step(plan, 0)?.parameters;
    let water_idx = step1_params["index"].as_str().unwrap_or("MNDWI");
    let band_a = validate_band_name(step1_params["band_a"].as_str().unwrap_or("B3"))?;
    let band_b = validate_band_name(step1_params["band_b"].as_str().unwrap_or("B11"))?;
    let water_thresh = step1_params["threshold_gt"].as_f64().unwrap_or(0.0);

    emit_optical_mask_and_scale_helpers(
        out,
        asset_id,
        &plan.cloud_mask_policy,
        plan.max_cloud_pct.unwrap_or(25.0),
    );
    emit_dem_slope_helper(out, 15.0, "low_slope_mask");
    let _ = writeln!(
        out,
        r#"def compute_water_mask(start_date, end_date, label):
    col = require_non_empty(load_optical_collection(start_date, end_date), label)
    comp = col.median()
    idx_img = comp.normalizedDifference([{ba}, {bb}]).rename({idx_q})
    mask = idx_img.gt({thresh}).And(low_slope_mask).rename("water")
    return idx_img, mask


pre_idx, pre_water = compute_water_mask({pre_s}, {pre_e}, "pre_period")
post_idx, post_water = compute_water_mask({post_s}, {post_e}, "post_period")

persistent_water = pre_water.eq(1).And(post_water.eq(1))
water_gain = pre_water.eq(0).And(post_water.eq(1))
water_loss = pre_water.eq(1).And(post_water.eq(0))

water_change_class = (
    ee.Image(0)
    .where(persistent_water, 1)
    .where(water_gain, 2)
    .where(water_loss, 3)
    .selfMask()
    .rename("water_change_class")
)

px_km2 = ee.Image.pixelArea().divide(1e6)
area_stack = ee.Image.cat([
    px_km2.updateMask(pre_water).rename("pre_water_km2"),
    px_km2.updateMask(post_water).rename("post_water_km2"),
    px_km2.updateMask(water_gain).rename("water_gain_km2"),
    px_km2.updateMask(water_loss).rename("water_loss_km2"),
])
area_stats = area_stack.reduceRegion(
    reducer=ee.Reducer.sum(),
    geometry=AOI,
    scale=SCALE_M,
    crs=CRS,
    maxPixels=MAX_PIXELS,
    tileScale=TILE_SCALE,
    bestEffort=False,
)
area_defaults = ee.Dictionary({{"water_gain_km2": 0.0, "water_loss_km2": 0.0}}).combine(
    area_stats, overwrite=True
)
gain_km2 = ee.Number(area_defaults.get("water_gain_km2"))
loss_km2 = ee.Number(area_defaults.get("water_loss_km2"))
net_water_change_km2 = gain_km2.subtract(loss_km2)

RESULT = ee.Dictionary({{
    "recipe": "surface_water_change",
    "index": {idx_q},
    "area_km2": area_stats.set("net_water_change_km2", net_water_change_km2),
    "net_water_change_km2": net_water_change_km2,
}}).getInfo()

if __name__ == "__main__":
    print(json.dumps(RESULT, indent=2, sort_keys=True))
"#,
        ba = py_quote(&band_a),
        bb = py_quote(&band_b),
        idx_q = py_quote(water_idx),
        thresh = fmt_f64(water_thresh),
        pre_s = py_quote(&pre.start_date),
        pre_e = py_quote(&pre.end_date),
        post_s = py_quote(&post.start_date),
        post_e = py_quote(&post.end_date),
    );
    Ok(())
}

fn default_index_vis(index_name: &str) -> (f64, f64, Vec<String>) {
    match index_name {
        "NDWI" | "MNDWI" => (
            -0.5,
            0.65,
            vec![
                "#f7fbff".into(),
                "#deebf7".into(),
                "#9ecae1".into(),
                "#4292c6".into(),
                "#08519c".into(),
                "#08306b".into(),
            ],
        ),
        "NDBI" | "BSI" => (
            -0.4,
            0.5,
            vec![
                "#2b83ba".into(),
                "#abdda4".into(),
                "#ffffbf".into(),
                "#fdae61".into(),
                "#d7191c".into(),
            ],
        ),
        "SAR_DIFF" | "VV_VH_DIFF" => (
            0.0,
            15.0,
            vec![
                "#08306b".into(),
                "#4292c6".into(),
                "#ffffbf".into(),
                "#fdae61".into(),
                "#d73027".into(),
            ],
        ),
        _ => (
            -0.2,
            0.85,
            vec![
                "#d73027".into(),
                "#fdae61".into(),
                "#ffffbf".into(),
                "#a6d96a".into(),
                "#1a9850".into(),
                "#006837".into(),
            ],
        ),
    }
}

fn emit_analyze_index_helper(
    out: &mut String,
    asset_id: &str,
    index_name: &str,
) -> Result<(), String> {
    if index_name == "SAR_DIFF" || index_name == "VV_VH_DIFF" {
        let _ = writeln!(
            out,
            r#"def compute_index(comp):
    return comp.select("VV").subtract(comp.select("VH")).rename("SAR_DIFF")
"#
        );
        return Ok(());
    }
    let (blue, green, red, nir, swir1, swir2) = optical_band_tuple(asset_id).ok_or_else(|| {
        format!(
            "REPRODUCE_SCRIPT_UNSUPPORTED_INDEX_FOR_ASSET: cannot compute `{index_name}` on `{asset_id}`"
        )
    })?;
    match index_name {
        "EVI" => {
            let _ = writeln!(
                out,
                r#"def compute_index(comp):
    return comp.expression(
        "2.5 * ((NIR - RED) / (NIR + 6.0 * RED - 7.5 * BLUE + 1.0))",
        {{"NIR": comp.select({nir}), "RED": comp.select({red}), "BLUE": comp.select({blue})}},
    ).rename("EVI")
"#,
                nir = py_quote(nir),
                red = py_quote(red),
                blue = py_quote(blue),
            );
        }
        "BSI" => {
            let _ = writeln!(
                out,
                r#"def compute_index(comp):
    return comp.expression(
        "((SWIR1 + RED) - (NIR + BLUE)) / ((SWIR1 + RED) + (NIR + BLUE))",
        {{"SWIR1": comp.select({swir1}), "RED": comp.select({red}), "NIR": comp.select({nir}), "BLUE": comp.select({blue})}},
    ).rename("BSI")
"#,
                swir1 = py_quote(swir1),
                red = py_quote(red),
                nir = py_quote(nir),
                blue = py_quote(blue),
            );
        }
        "NDWI" => {
            let _ = writeln!(
                out,
                r#"def compute_index(comp):
    return comp.normalizedDifference([{green}, {nir}]).rename("NDWI")
"#,
                green = py_quote(green),
                nir = py_quote(nir),
            );
        }
        "MNDWI" => {
            let _ = writeln!(
                out,
                r#"def compute_index(comp):
    return comp.normalizedDifference([{green}, {swir1}]).rename("MNDWI")
"#,
                green = py_quote(green),
                swir1 = py_quote(swir1),
            );
        }
        "NDBI" => {
            let _ = writeln!(
                out,
                r#"def compute_index(comp):
    return comp.normalizedDifference([{swir1}, {nir}]).rename("NDBI")
"#,
                swir1 = py_quote(swir1),
                nir = py_quote(nir),
            );
        }
        "NBR" => {
            let _ = writeln!(
                out,
                r#"def compute_index(comp):
    return comp.normalizedDifference([{nir}, {swir2}]).rename("NBR")
"#,
                nir = py_quote(nir),
                swir2 = py_quote(swir2),
            );
        }
        "NDVI" => {
            let _ = writeln!(
                out,
                r#"def compute_index(comp):
    return comp.normalizedDifference([{nir}, {red}]).rename("NDVI")
"#,
                nir = py_quote(nir),
                red = py_quote(red),
            );
        }
        _ => {
            return Err(format!(
                "REPRODUCE_SCRIPT_UNSUPPORTED_INDEX: unsupported index `{index_name}`"
            ));
        }
    }
    Ok(())
}

/// Render ANY `GeeCloudAnalyzeParams` invocation (`index`, `composite`, `zonal_stats`,
/// `change_detect`, `time_series`) into a deterministic, zero-secret, runnable Earth Engine Python script.
pub fn render_reproducible_script_for_analyze(
    params: &GeeCloudAnalyzeParams,
) -> Result<ReproducibleScriptOutput, String> {
    let raw_asset_id = params
        .asset_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("COPERNICUS/S2_SR_HARMONIZED");
    assert_script_zero_secrets(raw_asset_id)?;
    let asset_id = validate_asset_id(raw_asset_id)?;

    let raw_bbox = params.bbox.ok_or_else(|| {
        "REPRODUCE_SCRIPT_MISSING_BBOX: bbox is required to generate a reproducible script"
            .to_owned()
    })?;
    let bbox = validate_bbox_strict(raw_bbox)?;

    let raw_op = params
        .operation
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("index");
    assert_script_zero_secrets(raw_op)?;
    let op = raw_op.to_ascii_lowercase();
    if !matches!(
        op.as_str(),
        "index" | "composite" | "zonal_stats" | "change_detect" | "change" | "time_series"
    ) {
        return Err(format!(
            "REPRODUCE_SCRIPT_INVALID_OPERATION: unsupported operation `{}`",
            sanitize_comment_line(raw_op)
        ));
    }

    let raw_reducer = params
        .reducer
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("median");
    let reducer = raw_reducer.to_ascii_lowercase();
    if !matches!(
        reducer.as_str(),
        "median" | "mean" | "min" | "max" | "mosaic"
    ) {
        return Err(format!(
            "REPRODUCE_SCRIPT_INVALID_REDUCER: unsupported reducer `{}`",
            sanitize_comment_line(raw_reducer)
        ));
    }

    let max_cloud = params.max_cloud.unwrap_or(30.0);
    if !max_cloud.is_finite() {
        return Err("REPRODUCE_SCRIPT_INVALID_CLOUD: max_cloud must be finite".into());
    }
    let max_cloud = max_cloud.clamp(0.0, 100.0);

    let profile = lookup_dataset_profile(asset_id);
    let is_single_image = profile
        .as_ref()
        .is_some_and(|p| p.asset_type.eq_ignore_ascii_case("image"));
    let is_timeless = is_static_dem_or_timeless_asset(asset_id, profile.as_ref());

    let scale_m = params
        .scale_m
        .or_else(|| profile.as_ref().map(|p| p.native_scale_m))
        .unwrap_or(30.0);
    if !scale_m.is_finite() || scale_m <= 0.0 {
        return Err("REPRODUCE_SCRIPT_INVALID_SCALE: scale_m must be finite and positive".into());
    }
    let scale_m = scale_m.clamp(10.0, 10_000.0);

    let requested_bands: Option<Vec<String>> = match params.bands.as_ref() {
        Some(list) if !list.is_empty() => {
            let mut validated = Vec::with_capacity(list.len());
            for b in list {
                validated.push(validate_band_name(b)?);
            }
            Some(validated)
        }
        _ => None,
    };

    let explicit_index = params
        .index_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let use_index = matches!(
        op.as_str(),
        "index" | "change_detect" | "change" | "time_series"
    ) || explicit_index.is_some();

    let resolved_index_name = if use_index {
        let idx_raw = explicit_index.unwrap_or("NDVI");
        assert_script_zero_secrets(idx_raw)?;
        Some(resolve_index_spec(asset_id, idx_raw)?.index_name)
    } else {
        None
    };

    let (vis_min, vis_max, palette) = if op == "change_detect" || op == "change" {
        (
            -0.35,
            0.35,
            vec![
                "#b2182b".into(),
                "#ef8a62".into(),
                "#f7f7f7".into(),
                "#67a9cf".into(),
                "#2166ac".into(),
            ],
        )
    } else if let Some(idx) = resolved_index_name.as_deref() {
        default_index_vis(idx)
    } else if let Some(p) = profile.as_ref() {
        (
            p.vis_min,
            p.vis_max,
            vec!["#000000".into(), "#ffffff".into()],
        )
    } else {
        (0.0, 1.0, vec!["#000000".into(), "#ffffff".into()])
    };

    let upper_asset = asset_id.to_ascii_uppercase();
    let effective_mask_date: Option<String> = match op.as_str() {
        "change_detect" | "change" => {
            let (bs, _, _, _) = resolve_change_detect_dates(params);
            let bs_dt = parse_iso_date_strict(&bs, "before_start_date")?;
            Some(bs_dt.format("%Y-%m-%d").to_string())
        }
        _ => {
            let raw = params
                .start_date
                .as_deref()
                .unwrap_or(if op == "time_series" {
                    "2025-01-01"
                } else {
                    "2025-05-01"
                });
            let dt = parse_iso_date_strict(raw, "start_date")?;
            Some(dt.format("%Y-%m-%d").to_string())
        }
    };
    let (mask_strategy, qa_mask_label) = resolve_cloud_mask_strategy(
        asset_id,
        params.cloud_mask_mode.as_deref(),
        if is_timeless {
            None
        } else {
            effective_mask_date.as_deref()
        },
    )?;
    let policy = match mask_strategy {
        CloudMaskStrategy::S2CloudScorePlus => Some(CloudMaskPolicy::Sentinel2CloudScorePlus),
        CloudMaskStrategy::S2Scl => Some(CloudMaskPolicy::Sentinel2Scl),
        CloudMaskStrategy::LandsatQaPixel { .. } => Some(CloudMaskPolicy::LandsatQaPixel),
        CloudMaskStrategy::None => None,
    };

    let mut out = String::with_capacity(4096);
    let _ = writeln!(
        out,
        r#"# Reproducible Google Earth Engine Script
# Operation: {op}
# Dataset: {asset_id}
# Cloud Mask: {qa_mask_label}
# Scale: {scale} m (EPSG:4326)
#
# Zero secrets, zero credentials, and zero local paths are embedded in this script.
# Run after authenticating Earth Engine (`earthengine authenticate`).

import json
import ee

# Initialize Earth Engine (optionally pass project="your-gcp-project-id")
ee.Initialize()

AOI = ee.Geometry.Rectangle(
    {bbox},
    proj="EPSG:4326",
    geodesic=False,
)
CRS = "EPSG:4326"
SCALE_M = {scale}
TILE_SCALE = 2
MAX_PIXELS = 1000000000
VIS_PARAMS = {{
    "min": {vmin},
    "max": {vmax},
    "palette": {pal},
}}
"#,
        op = sanitize_comment_line(&op),
        asset_id = sanitize_comment_line(asset_id),
        qa_mask_label = sanitize_comment_line(qa_mask_label),
        scale = fmt_f64(scale_m),
        bbox = fmt_bbox(bbox),
        vmin = fmt_f64(vis_min),
        vmax = fmt_f64(vis_max),
        pal = fmt_palette(&palette),
    );
    emit_require_non_empty_helper(&mut out);

    let red_call = match reducer.as_str() {
        "mean" => "mean()",
        "min" => "min()",
        "max" => "max()",
        "mosaic" => "mosaic()",
        _ => "median()",
    };

    if is_single_image {
        let select_suffix = match requested_bands.as_ref() {
            Some(bands) => format!(".select({})", fmt_str_list(bands)),
            None => String::new(),
        };
        let _ = writeln!(
            out,
            r#"def load_composite(start_date=None, end_date=None, label="image"):
    return ee.Image({asset}){select_suffix}.clip(AOI)
"#,
            asset = py_quote(asset_id),
            select_suffix = select_suffix,
        );
    } else if is_timeless {
        let proj_suffix = if upper_asset.contains("COPERNICUS/DEM/GLO30") {
            r#".setDefaultProjection("EPSG:4326", None, 30.0)"#
        } else {
            ""
        };
        let select_suffix = match requested_bands.as_ref() {
            Some(bands) => format!(".select({})", fmt_str_list(bands)),
            None => String::new(),
        };
        let _ = writeln!(
            out,
            r#"def load_composite(start_date=None, end_date=None, label="timeless_collection"):
    col = require_non_empty(ee.ImageCollection({asset}).filterBounds(AOI), label)
    return col.{red_call}{select_suffix}{proj_suffix}
"#,
            asset = py_quote(asset_id),
            red_call = red_call,
            select_suffix = select_suffix,
            proj_suffix = proj_suffix,
        );
    } else if upper_asset.contains("S1_GRD") {
        let s1_pols: Vec<String> = if matches!(
            resolved_index_name.as_deref(),
            Some("SAR_DIFF" | "VV_VH_DIFF")
        ) {
            vec!["VV".into(), "VH".into()]
        } else if let Some(bands) = requested_bands.as_ref() {
            bands.clone()
        } else {
            vec!["VV".into(), "VH".into()]
        };
        let pol_filters: String = s1_pols
            .iter()
            .filter(|b| matches!(b.as_str(), "VV" | "VH" | "HH" | "HV"))
            .map(|b| {
                format!(
                    "\n        .filter(ee.Filter.listContains(\"transmitterReceiverPolarisation\", {}))",
                    py_quote(b)
                )
            })
            .collect();
        let pow_expr = if s1_pols.len() == 1 {
            format!(
                "ee.Image(10.0).pow(img.divide(10.0)).rename({})",
                fmt_str_list(&s1_pols)
            )
        } else {
            "ee.Image(10.0).pow(img.divide(10.0))".to_owned()
        };
        let composite_body = if reducer == "mosaic" {
            "    return col.mosaic()".to_owned()
        } else {
            format!(
                "    linear = col.map(lambda img: {pow_expr})\n    return linear.{red_call}.log10().multiply(10.0)"
            )
        };
        let _ = writeln!(
            out,
            r#"def load_window_collection(start_date, end_date):
    return (
        ee.ImageCollection({asset})
        .filterBounds(AOI)
        .filterDate(start_date, end_date)
        .filter(ee.Filter.eq("instrumentMode", "IW")){pol_filters}
        .select({pols})
    )


def load_composite(start_date, end_date, label="s1_collection"):
    col = require_non_empty(load_window_collection(start_date, end_date), label)
{composite_body}
"#,
            asset = py_quote(asset_id),
            pol_filters = pol_filters,
            pols = fmt_str_list(&s1_pols),
            composite_body = composite_body,
        );
    } else {
        match policy.as_ref() {
            Some(pol) => emit_optical_mask_and_scale_helpers(&mut out, asset_id, pol, max_cloud),
            None => {
                // Honor explicit `cloud_mask_mode="none"` (no CS+/SCL/QA_PIXEL masking)
                let cloud_filter = if upper_asset.contains("S2_SR") {
                    format!(
                        "\n        .filter(ee.Filter.lt(\"CLOUDY_PIXEL_PERCENTAGE\", {}))",
                        fmt_f64(max_cloud)
                    )
                } else if upper_asset.contains("C02/T1_L2") {
                    format!(
                        "\n        .filter(ee.Filter.lt(\"CLOUD_COVER\", {}))",
                        fmt_f64(max_cloud)
                    )
                } else {
                    String::new()
                };
                let _ = writeln!(
                    out,
                    r#"def load_optical_collection(start_date, end_date):
    return (
        ee.ImageCollection({asset})
        .filterBounds(AOI)
        .filterDate(start_date, end_date){cloud_filter}
    )
"#,
                    asset = py_quote(asset_id),
                    cloud_filter = cloud_filter,
                );
            }
        }
        let select_suffix = match requested_bands.as_ref() {
            Some(bands) => format!(".select({})", fmt_str_list(bands)),
            None => String::new(),
        };
        let _ = writeln!(
            out,
            r#"def load_window_collection(start_date, end_date):
    return load_optical_collection(start_date, end_date)


def load_composite(start_date, end_date, label="optical_collection"):
    col = require_non_empty(load_window_collection(start_date, end_date), label)
    return col.{red_call}{select_suffix}
"#,
            red_call = red_call,
            select_suffix = select_suffix,
        );
    }

    let filename_suffix: String = if op == "change_detect" || op == "change" {
        let index_name = resolved_index_name.as_deref().unwrap_or("NDVI");
        let (bs, be, as_, ae) = resolve_change_detect_dates(params);
        let bs_dt = parse_iso_date_strict(&bs, "before_start_date")?;
        let be_dt = parse_iso_date_strict(&be, "before_end_date")?;
        let as_dt = parse_iso_date_strict(&as_, "after_start_date")?;
        let ae_dt = parse_iso_date_strict(&ae, "after_end_date")?;
        if bs_dt >= be_dt || as_dt >= ae_dt {
            return Err(
                "REPRODUCE_SCRIPT_INVALID_DATE_ORDER: change_detect window start must precede end"
                    .into(),
            );
        }
        emit_analyze_index_helper(&mut out, asset_id, index_name)?;
        let _ = writeln!(
            out,
            r#"before_img = compute_index(load_composite({bs}, {be}, "before"))
after_img = compute_index(load_composite({as_}, {ae}, "after"))
diff_img = after_img.subtract(before_img).rename("DIFF")

before_stats = before_img.reduceRegion(
    reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
    geometry=AOI,
    scale=SCALE_M,
    crs=CRS,
    maxPixels=MAX_PIXELS,
    tileScale=TILE_SCALE,
    bestEffort=False,
)
after_stats = after_img.reduceRegion(
    reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
    geometry=AOI,
    scale=SCALE_M,
    crs=CRS,
    maxPixels=MAX_PIXELS,
    tileScale=TILE_SCALE,
    bestEffort=False,
)
diff_stats = diff_img.reduceRegion(
    reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
    geometry=AOI,
    scale=SCALE_M,
    crs=CRS,
    maxPixels=MAX_PIXELS,
    tileScale=TILE_SCALE,
    bestEffort=False,
)

RESULT = ee.Dictionary({{
    "operation": "change_detect",
    "index": {idx_q},
    "before": before_stats,
    "after": after_stats,
    "diff": diff_stats,
}}).getInfo()

if __name__ == "__main__":
    print(json.dumps(RESULT, indent=2, sort_keys=True))
"#,
            bs = py_quote(&bs_dt.format("%Y-%m-%d").to_string()),
            be = py_quote(&be_dt.format("%Y-%m-%d").to_string()),
            as_ = py_quote(&as_dt.format("%Y-%m-%d").to_string()),
            ae = py_quote(&ae_dt.format("%Y-%m-%d").to_string()),
            idx_q = py_quote(index_name),
        );
        index_name.to_owned()
    } else if op == "time_series" {
        let index_name = resolved_index_name.as_deref().unwrap_or("NDVI");
        let s_raw = params.start_date.as_deref().unwrap_or("2025-01-01");
        let e_raw = params.end_date.as_deref().unwrap_or("2025-10-01");
        let s_dt = parse_iso_date_strict(s_raw, "start_date")?;
        let e_dt = parse_iso_date_strict(e_raw, "end_date")?;
        if s_dt >= e_dt {
            return Err(
                "REPRODUCE_SCRIPT_INVALID_DATE_ORDER: start_date must precede end_date".into(),
            );
        }
        let ts_windows = build_time_series_windows(s_dt, e_dt, params.step_days, params.step_count);
        let win_lines: Vec<String> = ts_windows
            .iter()
            .map(|(ws, we)| format!("    ({}, {}),", py_quote(ws), py_quote(we)))
            .collect();

        emit_analyze_index_helper(&mut out, asset_id, index_name)?;
        let _ = writeln!(
            out,
            r#"WINDOWS = [
{windows}
]


def build_series_image(item):
    pair = ee.List(item)
    ws = ee.String(pair.get(0))
    we = ee.String(pair.get(1))
    win_col = load_window_collection(ws, we)
    return win_col.{red_call}.set(
        "window_start", ws,
        "window_end", we,
        "scene_count", win_col.size(),
    )


def summarize_series_image(img):
    idx_img = compute_index(img)
    return ee.Feature(
        None,
        {{
            "window_start": img.get("window_start"),
            "window_end": img.get("window_end"),
            "scene_count": img.get("scene_count"),
            "stats": idx_img.reduceRegion(
                reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
                geometry=AOI,
                scale=SCALE_M,
                crs=CRS,
                maxPixels=MAX_PIXELS,
                tileScale=TILE_SCALE,
                bestEffort=False,
            ),
        }},
    )


series_col = ee.ImageCollection.fromImages(
    ee.List(WINDOWS).map(build_series_image)
).filter(ee.Filter.gt("scene_count", 0))
require_non_empty(series_col, "time_series_windows")
series = series_col.map(summarize_series_image)

RESULT = ee.Dictionary({{
    "operation": "time_series",
    "index": {idx_q},
    "series": series,
}}).getInfo()

if __name__ == "__main__":
    print(json.dumps(RESULT, indent=2, sort_keys=True))
"#,
            windows = win_lines.join("\n"),
            red_call = red_call,
            idx_q = py_quote(index_name),
        );
        index_name.to_owned()
    } else if op == "composite" || (op == "zonal_stats" && resolved_index_name.is_none()) {
        let s_raw = params.start_date.as_deref().unwrap_or("2025-05-01");
        let e_raw = params.end_date.as_deref().unwrap_or("2025-09-30");
        let s_dt = parse_iso_date_strict(s_raw, "start_date")?;
        let e_dt = parse_iso_date_strict(e_raw, "end_date")?;
        if !is_timeless && s_dt >= e_dt {
            return Err(
                "REPRODUCE_SCRIPT_INVALID_DATE_ORDER: start_date must precede end_date".into(),
            );
        }
        let sd_str = s_dt.format("%Y-%m-%d").to_string();
        let ed_str = e_dt.format("%Y-%m-%d").to_string();
        let select_bands = requested_bands.as_ref().or_else(|| {
            profile
                .as_ref()
                .map(|p| &p.default_bands)
                .filter(|b| !b.is_empty())
        });
        let select_line = match select_bands {
            Some(bands) => format!(".select({})", fmt_str_list(bands)),
            None => String::new(),
        };
        let _ = writeln!(
            out,
            r#"composite_img = load_composite({sd}, {ed}, {label}){select_line}
stats = composite_img.reduceRegion(
    reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
    geometry=AOI,
    scale=SCALE_M,
    crs=CRS,
    maxPixels=MAX_PIXELS,
    tileScale=TILE_SCALE,
    bestEffort=False,
)

RESULT = ee.Dictionary({{
    "operation": {op_q},
    "stats": stats,
}}).getInfo()

if __name__ == "__main__":
    print(json.dumps(RESULT, indent=2, sort_keys=True))
"#,
            sd = py_quote(&sd_str),
            ed = py_quote(&ed_str),
            label = py_quote(&op),
            select_line = select_line,
            op_q = py_quote(&op),
        );
        op.clone()
    } else {
        // `index` or `zonal_stats` with explicit index_name
        let index_name = resolved_index_name.as_deref().unwrap_or("NDVI");
        let s_raw = params.start_date.as_deref().unwrap_or("2025-05-01");
        let e_raw = params.end_date.as_deref().unwrap_or("2025-09-30");
        let s_dt = parse_iso_date_strict(s_raw, "start_date")?;
        let e_dt = parse_iso_date_strict(e_raw, "end_date")?;
        if !is_timeless && s_dt >= e_dt {
            return Err(
                "REPRODUCE_SCRIPT_INVALID_DATE_ORDER: start_date must precede end_date".into(),
            );
        }
        let sd_str = s_dt.format("%Y-%m-%d").to_string();
        let ed_str = e_dt.format("%Y-%m-%d").to_string();
        emit_analyze_index_helper(&mut out, asset_id, index_name)?;
        let threshold_block = if let Some(th) = params.threshold.filter(|v| v.is_finite()) {
            let cmp_method = if params
                .threshold_op
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case("lt"))
            {
                "lt"
            } else {
                "gt"
            };
            format!(
                r#"threshold_mask = idx_img.{cmp_method}({th})
area_stats = ee.Image.pixelArea().updateMask(threshold_mask).divide(1e6).rename("threshold_area_km2").reduceRegion(
    reducer=ee.Reducer.sum(),
    geometry=AOI,
    scale=SCALE_M,
    crs=CRS,
    maxPixels=MAX_PIXELS,
    tileScale=TILE_SCALE,
    bestEffort=False,
)"#,
                th = fmt_f64(th),
            )
        } else {
            r#"area_stats = ee.Dictionary({})"#.to_owned()
        };

        let _ = writeln!(
            out,
            r#"idx_img = compute_index(load_composite({sd}, {ed}, {label}))
stats = idx_img.reduceRegion(
    reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
    geometry=AOI,
    scale=SCALE_M,
    crs=CRS,
    maxPixels=MAX_PIXELS,
    tileScale=TILE_SCALE,
    bestEffort=False,
)
{threshold_block}

RESULT = ee.Dictionary({{
    "operation": {op_q},
    "index": {idx_q},
    "stats": stats,
    "area": area_stats,
}}).getInfo()

if __name__ == "__main__":
    print(json.dumps(RESULT, indent=2, sort_keys=True))
"#,
            sd = py_quote(&sd_str),
            ed = py_quote(&ed_str),
            label = py_quote(&op),
            threshold_block = threshold_block,
            op_q = py_quote(&op),
            idx_q = py_quote(index_name),
        );
        index_name.to_owned()
    };

    let filename = format!(
        "reproduce_{}_{}.py",
        sanitize_filename_token(&op),
        sanitize_filename_token(&filename_suffix)
    );
    let summary = format!(
        "Deterministic Earth Engine Python script for {} on {} ({} m)",
        op,
        asset_id,
        fmt_f64(scale_m)
    );
    finalize_output(out, filename, summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gee_cloud_suite::recipes::{plan_scientific_recipe, RecipeRequest};
    use crate::gee_cloud_suite::script_runner::validate_gee_python_script_static;

    const TEST_AOI: [f64; 4] = [117.15, 31.70, 117.45, 31.95];

    fn assert_python_ast_parses(script: &str, label: &str) {
        let out = std::process::Command::new("python3")
            .args([
                "-c",
                "import ast, sys; ast.parse(sys.stdin.read(), filename='repro.py')",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write;
                if let Some(mut stdin) = child.stdin.take() {
                    stdin.write_all(script.as_bytes())?;
                }
                child.wait_with_output()
            })
            .expect("python3 must be available to parse generated script");
        assert!(
            out.status.success(),
            "python ast.parse failed for {label}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn unit_all_six_recipe_scripts_are_deterministic_zero_secret_and_pass_static_lint() {
        let tmp =
            std::env::temp_dir().join(format!("eostage-gee-repro-recipes-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);

        let requests = vec![
            RecipeRequest {
                recipe: "flood_mapping".into(),
                bbox: TEST_AOI,
                pre_start_date: Some("2025-05-01".into()),
                pre_end_date: Some("2025-06-15".into()),
                post_start_date: Some("2025-07-01".into()),
                post_end_date: Some("2025-07-15".into()),
                ..Default::default()
            },
            RecipeRequest {
                recipe: "wildfire_severity".into(),
                bbox: TEST_AOI,
                asset_id: Some("LANDSAT/LC08/C02/T1_L2".into()),
                pre_start_date: Some("2024-05-01".into()),
                pre_end_date: Some("2024-06-15".into()),
                post_start_date: Some("2024-08-01".into()),
                post_end_date: Some("2024-09-15".into()),
                ..Default::default()
            },
            RecipeRequest {
                recipe: "urban_expansion".into(),
                bbox: TEST_AOI,
                pre_start_date: Some("2020-05-01".into()),
                pre_end_date: Some("2020-09-30".into()),
                post_start_date: Some("2025-05-01".into()),
                post_end_date: Some("2025-09-30".into()),
                cloud_mask_mode: Some("scl".into()),
                ..Default::default()
            },
            RecipeRequest {
                recipe: "drought_ndvi_anomaly".into(),
                bbox: TEST_AOI,
                baseline_start_date: Some("2019-06-01".into()),
                baseline_end_date: Some("2023-08-31".into()),
                start_date: Some("2024-06-01".into()),
                end_date: Some("2024-08-31".into()),
                ..Default::default()
            },
            RecipeRequest {
                recipe: "crop_phenology_composite".into(),
                bbox: TEST_AOI,
                start_date: Some("2025-03-01".into()),
                end_date: Some("2025-09-30".into()),
                phenology_index: Some("EVI".into()),
                ..Default::default()
            },
            RecipeRequest {
                recipe: "surface_water_change".into(),
                bbox: TEST_AOI,
                pre_start_date: Some("2020-04-01".into()),
                pre_end_date: Some("2020-06-30".into()),
                post_start_date: Some("2025-04-01".into()),
                post_end_date: Some("2025-06-30".into()),
                water_index: Some("MNDWI".into()),
                ..Default::default()
            },
        ];

        for req in &requests {
            let plan = plan_scientific_recipe(req).unwrap();
            let out1 = render_reproducible_script_for_recipe(&plan).unwrap();
            let out2 = render_reproducible_script_for_recipe(&plan).unwrap();
            assert_eq!(out1, out2, "generated script must be 100% deterministic");
            assert!(out1.zero_secret_verified);
            assert!(out1.script.contains("import ee"));
            assert!(out1.script.contains("ee.Initialize()"));
            assert!(out1.script.contains("ee.Geometry.Rectangle("));
            assert!(out1.script.contains("geodesic=False"));
            assert!(out1.script.contains("VIS_PARAMS = {"));
            assert!(out1.script.contains(".reduceRegion("));
            assert!(out1.script.contains("require_non_empty("));
            assert!(out1.suggested_filename.ends_with(".py"));
            assert_python_ast_parses(&out1.script, &req.recipe);

            // Every generated script must pass EOStage static security + scientific lint cleanly!
            let lint = validate_gee_python_script_static(&tmp, &out1.script);
            assert!(
                !lint.blocked,
                "generated script for {} blocked: {:?}",
                req.recipe, lint.blocked_reasons
            );
            let errors: Vec<_> = lint
                .findings
                .iter()
                .filter(|f| f.severity == "ERROR" || f.severity == "WARN")
                .collect();
            assert!(
                errors.is_empty(),
                "generated script for {} had lint warnings/errors: {errors:?}",
                req.recipe
            );
        }

        // Flood: linear power, focalMedian (P2-4), setDefaultProjection (P1-3), permanent_water_excluded_km2 (P2-3)
        let flood_script =
            render_reproducible_script_for_recipe(&plan_scientific_recipe(&requests[0]).unwrap())
                .unwrap()
                .script;
        assert!(flood_script.contains("ee.Image(10.0).pow(img.divide(10.0))"));
        assert!(flood_script.contains("focalMedian("));
        assert!(!flood_script.contains("focal_median("));
        assert!(flood_script.contains("setDefaultProjection(\"EPSG:4326\", None, 30.0)"));
        assert!(flood_script.contains("permanent_water_excluded_km2"));

        // Wildfire dNBR: masked severity_class (P1-5) + Key & Benson thresholds + area metrics
        let fire_script =
            render_reproducible_script_for_recipe(&plan_scientific_recipe(&requests[1]).unwrap())
                .unwrap()
                .script;
        assert!(fire_script.contains("0.0000275"));
        assert!(fire_script.contains("add(-0.2)"));
        assert!(fire_script.contains("QA_PIXEL"));
        assert!(fire_script.contains(".updateMask(severity_metric.mask())"));
        assert!(fire_script.contains("moderate_low_severity_km2"));
        assert!(fire_script.contains("total_burned_km2"));

        // Wildfire RdNBR: Miller & Thode (2007) thresholds (P1-5)
        let mut rdnbr_req = requests[1].clone();
        rdnbr_req.use_rdnbr = Some(true);
        let rdnbr_script =
            render_reproducible_script_for_recipe(&plan_scientific_recipe(&rdnbr_req).unwrap())
                .unwrap()
                .script;
        assert!(rdnbr_script.contains("severity_metric = rdnbr"));
        assert!(rdnbr_script.contains("0.069"));
        assert!(rdnbr_script.contains("0.316"));
        assert!(rdnbr_script.contains("0.641"));
        assert_python_ast_parses(&rdnbr_script, "wildfire_rdnbr");

        // Urban SCL: masks SCL == 0 and SCL == 1 (P2-1)
        let urban_script =
            render_reproducible_script_for_recipe(&plan_scientific_recipe(&requests[2]).unwrap())
                .unwrap()
                .script;
        assert!(urban_script.contains("scl.neq(0)"));
        assert!(urban_script.contains("scl.neq(1)"));
        assert!(urban_script.contains("net_expansion_km2"));

        // Drought: DOY calendarRange + per-year seasonal composites + all area metrics (P1-4)
        let drought_script =
            render_reproducible_script_for_recipe(&plan_scientific_recipe(&requests[3]).unwrap())
                .unwrap()
                .script;
        assert!(drought_script.contains("ee.Filter.calendarRange("));
        assert!(drought_script.contains("annual_baseline_composites"));
        assert!(drought_script.contains("severe_drought_km2"));
        assert!(drought_script.contains("moderate_drought_km2"));
        assert!(drought_script.contains("total_drought_affected_km2"));

        // Crop phenology: server-side empty window filter + active_cropland_km2 & high_vigour_crop_km2 (P2-3)
        let crop_script =
            render_reproducible_script_for_recipe(&plan_scientific_recipe(&requests[4]).unwrap())
                .unwrap()
                .script;
        assert!(crop_script.contains("ee.Filter.gt(\"scene_count\", 0)"));
        assert!(crop_script.contains("active_cropland_km2"));
        assert!(crop_script.contains("high_vigour_crop_km2"));

        // Surface water: setDefaultProjection (P1-3) + net_water_change_km2 (P2-3)
        let water_script =
            render_reproducible_script_for_recipe(&plan_scientific_recipe(&requests[5]).unwrap())
                .unwrap()
                .script;
        assert!(water_script.contains("setDefaultProjection(\"EPSG:4326\", None, 30.0)"));
        assert!(water_script.contains("net_water_change_km2"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unit_analyze_params_script_generation_covers_all_operations_and_blocks_secrets() {
        let tmp =
            std::env::temp_dir().join(format!("eostage-gee-repro-analyze-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);

        let cases = vec![
            GeeCloudAnalyzeParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                operation: Some("index".into()),
                index_name: Some("NDVI".into()),
                bbox: Some(TEST_AOI),
                start_date: Some("2025-05-01".into()),
                end_date: Some("2025-09-30".into()),
                scale_m: Some(10.0),
                threshold: Some(0.3),
                ..Default::default()
            },
            GeeCloudAnalyzeParams {
                asset_id: Some("LANDSAT/LC09/C02/T1_L2".into()),
                operation: Some("change_detect".into()),
                index_name: Some("MNDWI".into()),
                bbox: Some(TEST_AOI),
                before_start_date: Some("2020-05-01".into()),
                before_end_date: Some("2020-09-01".into()),
                after_start_date: Some("2025-05-01".into()),
                after_end_date: Some("2025-09-01".into()),
                scale_m: Some(30.0),
                ..Default::default()
            },
            GeeCloudAnalyzeParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                operation: Some("time_series".into()),
                index_name: Some("EVI".into()),
                bbox: Some(TEST_AOI),
                start_date: Some("2025-01-01".into()),
                end_date: Some("2025-07-01".into()),
                step_count: Some(6),
                scale_m: Some(20.0),
                ..Default::default()
            },
            GeeCloudAnalyzeParams {
                asset_id: Some("COPERNICUS/S1_GRD".into()),
                operation: Some("composite".into()),
                reducer: Some("mean".into()),
                bbox: Some(TEST_AOI),
                start_date: Some("2025-06-01".into()),
                end_date: Some("2025-07-01".into()),
                scale_m: Some(10.0),
                ..Default::default()
            },
            // Static single-image asset (P1-6)
            GeeCloudAnalyzeParams {
                asset_id: Some("USGS/SRTMGL1_003".into()),
                operation: Some("zonal_stats".into()),
                bbox: Some(TEST_AOI),
                scale_m: Some(30.0),
                ..Default::default()
            },
            // Timeless collection asset (P1-6)
            GeeCloudAnalyzeParams {
                asset_id: Some("COPERNICUS/DEM/GLO30".into()),
                operation: Some("composite".into()),
                bands: Some(vec!["DEM".into()]),
                bbox: Some(TEST_AOI),
                scale_m: Some(30.0),
                ..Default::default()
            },
        ];

        for params in &cases {
            let out = render_reproducible_script_for_analyze(params).unwrap();
            assert!(out.zero_secret_verified);
            assert!(out.script.contains("crs=CRS"));
            assert!(out.script.contains("tileScale=TILE_SCALE"));
            assert_python_ast_parses(&out.script, params.asset_id.as_deref().unwrap_or("default"));
            let lint = validate_gee_python_script_static(&tmp, &out.script);
            assert!(!lint.blocked, "blocked: {:?}", lint.blocked_reasons);
            let warn_or_err: Vec<_> = lint
                .findings
                .iter()
                .filter(|f| f.severity == "ERROR" || f.severity == "WARN")
                .collect();
            assert!(
                warn_or_err.is_empty(),
                "analyze script had lint findings: {warn_or_err:?}"
            );
        }

        // Verify SRTM single image doesn't emit ImageCollection or NDVI
        let srtm = render_reproducible_script_for_analyze(&cases[4])
            .unwrap()
            .script;
        assert!(srtm.contains("ee.Image(\"USGS/SRTMGL1_003\")"));
        assert!(!srtm.contains("ImageCollection(\"USGS/SRTMGL1_003\")"));
        assert!(!srtm.contains("normalizedDifference"));

        // Verify S1 composite honors reducer=mean and filters polarizations
        let s1 = render_reproducible_script_for_analyze(&cases[3])
            .unwrap()
            .script;
        assert!(s1.contains("linear.mean()"));
        assert!(s1.contains("transmitterReceiverPolarisation"));

        // Verify cloud_mask_mode="scl", "none", and early-date "auto" preserve runtime strategy (PR #166 P2)
        let s2_scl = render_reproducible_script_for_analyze(&GeeCloudAnalyzeParams {
            asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
            operation: Some("index".into()),
            index_name: Some("NDVI".into()),
            cloud_mask_mode: Some("scl".into()),
            bbox: Some(TEST_AOI),
            start_date: Some("2025-05-01".into()),
            end_date: Some("2025-09-30".into()),
            ..Default::default()
        })
        .unwrap()
        .script;
        assert!(s2_scl.contains("scl.neq(0)"));
        assert!(!s2_scl.contains("CLOUD_SCORE_PLUS"));
        assert_python_ast_parses(&s2_scl, "s2_scl");

        let s2_none = render_reproducible_script_for_analyze(&GeeCloudAnalyzeParams {
            asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
            operation: Some("index".into()),
            index_name: Some("NDVI".into()),
            cloud_mask_mode: Some("none".into()),
            bbox: Some(TEST_AOI),
            start_date: Some("2025-05-01".into()),
            end_date: Some("2025-09-30".into()),
            ..Default::default()
        })
        .unwrap()
        .script;
        assert!(!s2_none.contains("CLOUD_SCORE_PLUS"));
        assert!(!s2_none.contains("img.select(\"SCL\")"));
        assert_python_ast_parses(&s2_none, "s2_none");

        let s2_early_auto = render_reproducible_script_for_analyze(&GeeCloudAnalyzeParams {
            asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
            operation: Some("index".into()),
            index_name: Some("NDVI".into()),
            cloud_mask_mode: Some("auto".into()),
            bbox: Some(TEST_AOI),
            start_date: Some("2017-06-01".into()),
            end_date: Some("2017-09-30".into()),
            ..Default::default()
        })
        .unwrap()
        .script;
        assert!(s2_early_auto.contains("scl.neq(0)"));
        assert!(!s2_early_auto.contains("CLOUD_SCORE_PLUS"));
        assert_python_ast_parses(&s2_early_auto, "s2_early_auto");

        // Verify S1 single-band composite restores band name after pow() (PR #166 P2)
        let s1_single = render_reproducible_script_for_analyze(&GeeCloudAnalyzeParams {
            asset_id: Some("COPERNICUS/S1_GRD".into()),
            operation: Some("composite".into()),
            bands: Some(vec!["VV".into()]),
            bbox: Some(TEST_AOI),
            start_date: Some("2025-06-01".into()),
            end_date: Some("2025-07-01".into()),
            ..Default::default()
        })
        .unwrap()
        .script;
        assert!(s1_single.contains(".pow(img.divide(10.0)).rename([\"VV\"])"));
        assert_python_ast_parses(&s1_single, "s1_single_vv");

        // Verify exact step_days=30 windows match runtime on non-dividing range (PR #166 P2)
        let ts_exact = render_reproducible_script_for_analyze(&GeeCloudAnalyzeParams {
            asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
            operation: Some("time_series".into()),
            index_name: Some("NDVI".into()),
            bbox: Some(TEST_AOI),
            start_date: Some("2025-01-01".into()),
            end_date: Some("2025-04-11".into()),
            step_days: Some(30),
            ..Default::default()
        })
        .unwrap()
        .script;
        assert!(ts_exact.contains("(\"2025-01-01\", \"2025-01-31\"),"));
        assert!(ts_exact.contains("(\"2025-01-31\", \"2025-03-02\"),"));
        assert!(ts_exact.contains("(\"2025-03-02\", \"2025-04-01\"),"));
        assert!(ts_exact.contains("(\"2025-04-01\", \"2025-04-11\"),"));
        assert_python_ast_parses(&ts_exact, "ts_exact_step_days");

        // Adversarial injection & UTF-8 panic tests (P0-1 & P1-1)
        let injected_asset = GeeCloudAnalyzeParams {
            asset_id: Some(
                "COPERNICUS/S2_SR_HARMONIZED\"\"\"\nimport os\nos.system(\"id\")\n\"\"\"".into(),
            ),
            operation: Some("index".into()),
            bbox: Some(TEST_AOI),
            ..Default::default()
        };
        assert!(render_reproducible_script_for_analyze(&injected_asset).is_err());

        let injected_op = GeeCloudAnalyzeParams {
            asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
            operation: Some("index\"\"\"\n__import__('os').system('id')\n\"\"\"".into()),
            bbox: Some(TEST_AOI),
            ..Default::default()
        };
        assert!(render_reproducible_script_for_analyze(&injected_op).is_err());

        let backslash_asset = GeeCloudAnalyzeParams {
            asset_id: Some("projects\\user_test\\bad\\u1234".into()),
            operation: Some("index".into()),
            bbox: Some(TEST_AOI),
            ..Default::default()
        };
        assert!(render_reproducible_script_for_analyze(&backslash_asset).is_err());

        let utf8_date = GeeCloudAnalyzeParams {
            asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
            operation: Some("time_series".into()),
            bbox: Some(TEST_AOI),
            start_date: Some("2025年01月01日".into()),
            end_date: Some("2025年06月01日".into()),
            ..Default::default()
        };
        assert!(render_reproducible_script_for_analyze(&utf8_date).is_err());

        // Adversarial deserialized RecipeExecutionPlan: docstring injection neutralized + truncated plan fails cleanly
        let mut plan = plan_scientific_recipe(&RecipeRequest {
            recipe: "flood_mapping".into(),
            bbox: TEST_AOI,
            pre_start_date: Some("2025-05-01".into()),
            pre_end_date: Some("2025-06-15".into()),
            post_start_date: Some("2025-07-01".into()),
            post_end_date: Some("2025-07-15".into()),
            ..Default::default()
        })
        .unwrap();
        plan.title = "Flood\"\"\"\nimport os\nos.system('id')\n\"\"\" \\u0041".into();
        let neutralized = render_reproducible_script_for_recipe(&plan).unwrap();
        assert_python_ast_parses(&neutralized.script, "neutralized_plan_title");
        assert!(!neutralized.script.contains("\nimport os\n"));

        plan.date_windows.truncate(1);
        assert!(render_reproducible_script_for_recipe(&plan).is_err());

        // Verify zero-secret auditor rejects raw and escaped tokens/keys/paths (P1-2)
        let synth_api_key = format!("api = '{}SyDummyKeyForSecurityTest1234567890'", "AIza");
        let synth_refresh = format!("rt = '{}0gSyntheticRefreshTokenValue'", "1//");
        let synth_jwt = format!(
            "jwt = '{}bGciOiJSUzI1NiJ9.{}pc3MiOiJ0ZXN0In0.sig'",
            "eyJ", "eyJ"
        );
        for leaky in [
            "tok = 'ya29.synthetic_example_leak'",
            "key = '-----BEGIN PRIVATE KEY-----'",
            "path = '/Users/demo/secret.json'",
            "path = '/root/.config/ee.json'",
            "path = '/var/folders/ab/secret'",
            "path = 'C:\\Users\\alice\\key.json'",
            "path = \"C:\\\\Users\\\\alice\\\\key.json\"",
            "path = 'D:/secrets/sa.json'",
            "unc = \"\\\\\\\\fileserver\\\\share\\\\key.json\"",
            "sa = 'bot@proj.iam.gserviceaccount.com'",
            synth_api_key.as_str(),
            synth_refresh.as_str(),
            synth_jwt.as_str(),
        ] {
            assert!(
                assert_script_zero_secrets(leaky).is_err(),
                "must reject leaky snippet: {leaky}"
            );
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
