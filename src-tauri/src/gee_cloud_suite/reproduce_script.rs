use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;

use super::recipes::{CloudMaskPolicy, RecipeExecutionPlan, RecipeKind};
use super::{resolve_change_detect_dates, resolve_time_series_steps, GeeCloudAnalyzeParams};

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
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn fmt_f64(v: f64) -> String {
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

fn fmt_palette(palette: &[String]) -> String {
    let items: Vec<String> = palette.iter().map(|c| py_quote(c)).collect();
    format!("[{}]", items.join(", "))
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

/// Fail-closed audit verifying a generated reproducible script contains zero tokens,
/// private keys, credentials, or local filesystem paths.
pub fn assert_script_zero_secrets(script: &str) -> Result<(), String> {
    let lower = script.to_ascii_lowercase();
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
        ("c:\\users\\", "Windows local user path"),
        (".gserviceaccount.com", "service account email"),
    ];
    for (needle, label) in forbidden_markers {
        if lower.contains(needle) {
            return Err(format!(
                "REPRODUCE_SCRIPT_SECRET_LEAK: detected forbidden {label} in generated script"
            ));
        }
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
            scl.neq(3)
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
) -> (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
) {
    let upper = asset_id.to_ascii_uppercase();
    if upper.contains("LC08") || upper.contains("LC09") {
        ("SR_B2", "SR_B3", "SR_B4", "SR_B5", "SR_B6", "SR_B7")
    } else if upper.contains("LT05") || upper.contains("LE07") {
        ("SR_B1", "SR_B2", "SR_B3", "SR_B4", "SR_B5", "SR_B7")
    } else {
        ("B2", "B3", "B4", "B8", "B11", "B12")
    }
}

/// Render a validated `RecipeExecutionPlan` into a deterministic, zero-secret,
/// self-contained Earth Engine Python script.
pub fn render_reproducible_script_for_recipe(
    plan: &RecipeExecutionPlan,
) -> Result<ReproducibleScriptOutput, String> {
    let mut out = String::with_capacity(4096);
    let _ = writeln!(
        out,
        r#""""Reproducible Google Earth Engine Script
Recipe: {title} ({recipe_id})
Primary Dataset: {asset}
CRS / Scale: {crs} @ {scale} m
Calibration: {cal}
Plan SHA-256: {hash}

Zero secrets, zero credentials, and zero local paths are embedded in this script.
Run after authenticating Earth Engine (`earthengine authenticate`).
"""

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
        title = plan.title,
        recipe_id = plan.recipe_id,
        asset = plan.primary_asset_id,
        crs = plan.crs,
        scale = fmt_f64(plan.scale_m),
        cal = plan.calibration.formula,
        hash = plan.provenance.plan_sha256,
        bbox = fmt_bbox(plan.bbox),
        crs_q = py_quote(&plan.crs),
        tile_scale = plan.guardrails.recommended_tile_scale,
        max_pixels = plan.guardrails.max_pixels,
        vmin = fmt_f64(plan.outputs.vis_min),
        vmax = fmt_f64(plan.outputs.vis_max),
        pal = fmt_palette(&plan.outputs.palette),
    );

    match plan.recipe_kind {
        RecipeKind::FloodMapping => render_flood_mapping_body(&mut out, plan),
        RecipeKind::WildfireSeverity => render_wildfire_severity_body(&mut out, plan),
        RecipeKind::UrbanExpansion => render_urban_expansion_body(&mut out, plan),
        RecipeKind::DroughtNdviAnomaly => render_drought_anomaly_body(&mut out, plan),
        RecipeKind::CropPhenologyComposite => render_crop_phenology_body(&mut out, plan),
        RecipeKind::SurfaceWaterChange => render_surface_water_change_body(&mut out, plan),
    }

    let first_start = plan
        .date_windows
        .first()
        .map(|w| w.start_date.replace('-', ""))
        .unwrap_or_else(|| "run".to_owned());
    let filename = format!(
        "reproduce_{}_{}.py",
        sanitize_filename_token(plan.recipe_kind.as_str()),
        first_start
    );
    let summary = format!(
        "Deterministic Earth Engine Python script for {} ({}, {} m)",
        plan.title,
        plan.primary_asset_id,
        fmt_f64(plan.scale_m)
    );
    finalize_output(out, filename, summary)
}

fn render_flood_mapping_body(out: &mut String, plan: &RecipeExecutionPlan) {
    let pre = &plan.date_windows[0];
    let post = &plan.date_windows[1];
    let step1_params = &plan.steps[0].parameters;
    let step4_params = &plan.steps[3].parameters;
    let pol = step1_params["polarization"].as_str().unwrap_or("VV");
    let orbit = step1_params["orbit"].as_str().unwrap_or("DESCENDING");
    let thresh_db = step4_params["delta_db_lt"].as_f64().unwrap_or(-3.0);
    let perm_water_lt = step4_params["permanent_water_occurrence_lt"]
        .as_f64()
        .unwrap_or(80.0);
    let slope_lt = step4_params["slope_lt_deg"].as_f64().unwrap_or(5.0);

    let _ = writeln!(
        out,
        r#"def composite_sar_linear_power(start_date, end_date):
    col = (
        ee.ImageCollection("COPERNICUS/S1_GRD")
        .filterBounds(AOI)
        .filterDate(start_date, end_date)
        .filter(ee.Filter.eq("instrumentMode", "IW"))
        .filter(ee.Filter.listContains("transmitterReceiverPolarisation", {pol}))
        .filter(ee.Filter.eq("orbitProperties_pass", {orbit}))
        .select({pol})
    )
    # Convert dB to linear power 10^(dB/10) before temporal median and speckle filtering
    linear_col = col.map(lambda img: ee.Image(10.0).pow(img.divide(10.0)))
    linear_med = linear_col.median().focal_median(30.0, "circle", "meters")
    return linear_med.log10().multiply(10.0).rename({pol})


pre_db = composite_sar_linear_power({pre_s}, {pre_e})
post_db = composite_sar_linear_power({post_s}, {post_e})
delta_db = post_db.subtract(pre_db).rename("delta_db")

jrc_occurrence = ee.Image("JRC/GSW1_4/GlobalSurfaceWater").select("occurrence").unmask(0)
not_permanent_water = jrc_occurrence.lt({perm_lt})

dem = ee.ImageCollection("COPERNICUS/DEM/GLO30").filterBounds(AOI).mosaic().select("DEM")
gentle_slope = ee.Terrain.slope(dem).lt({slope_lt})

flood_mask = delta_db.lt({thresh_db}).And(not_permanent_water).And(gentle_slope).selfMask().rename("flood_mask")
flood_area_img = ee.Image.pixelArea().updateMask(flood_mask).divide(1e6).rename("flooded_area_km2")

area_stats = flood_area_img.reduceRegion(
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
}}).getInfo()

if __name__ == "__main__":
    print(json.dumps(RESULT, indent=2, sort_keys=True))
"#,
        pol = py_quote(pol),
        orbit = py_quote(orbit),
        pre_s = py_quote(&pre.start_date),
        pre_e = py_quote(&pre.end_date),
        post_s = py_quote(&post.start_date),
        post_e = py_quote(&post.end_date),
        perm_lt = fmt_f64(perm_water_lt),
        slope_lt = fmt_f64(slope_lt),
        thresh_db = fmt_f64(thresh_db),
    );
}

fn render_wildfire_severity_body(out: &mut String, plan: &RecipeExecutionPlan) {
    let pre = &plan.date_windows[0];
    let post = &plan.date_windows[1];
    let (_, _, _, nir, _, swir2) = optical_band_tuple(&plan.primary_asset_id);
    emit_optical_mask_and_scale_helpers(
        out,
        &plan.primary_asset_id,
        &plan.cloud_mask_policy,
        plan.max_cloud_pct.unwrap_or(25.0),
    );
    let _ = writeln!(
        out,
        r#"def compute_nbr_composite(start_date, end_date):
    comp = load_optical_collection(start_date, end_date).median()
    return comp.normalizedDifference([{nir}, {swir2}]).rename("NBR")


pre_nbr = compute_nbr_composite({pre_s}, {pre_e})
post_nbr = compute_nbr_composite({post_s}, {post_e})
dnbr = pre_nbr.subtract(post_nbr).rename("dNBR")
rdnbr = dnbr.divide(pre_nbr.abs().max(0.001).sqrt()).rename("RdNBR")

# USGS Key & Benson (2006) 5-level burn severity classification on dNBR
severity_class = (
    ee.Image(0)
    .where(dnbr.gte(0.10).And(dnbr.lt(0.27)), 1)
    .where(dnbr.gte(0.27).And(dnbr.lt(0.44)), 2)
    .where(dnbr.gte(0.44).And(dnbr.lt(0.66)), 3)
    .where(dnbr.gte(0.66), 4)
    .rename("severity_class")
)

area_img = ee.Image.pixelArea().divide(1e6).addBands(severity_class)
class_areas = area_img.reduceRegion(
    reducer=ee.Reducer.sum().group(groupField=1, groupName="severity_class"),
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
    "severity_labels": ["Unburned", "Low", "Moderate-Low", "Moderate-High", "High"],
    "index_stats": dnbr_stats,
    "severity_area_km2_groups": class_areas.get("groups"),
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
    );
}

fn render_urban_expansion_body(out: &mut String, plan: &RecipeExecutionPlan) {
    let pre = &plan.date_windows[0];
    let post = &plan.date_windows[1];
    let (_, _, red, nir, swir1, _) = optical_band_tuple(&plan.primary_asset_id);
    let ndbi_gt = plan.steps[0].parameters["ndbi_gt"].as_f64().unwrap_or(0.0);
    let delta_gt = plan.steps[2].parameters["delta_ndbi_gt"]
        .as_f64()
        .unwrap_or(0.10);

    emit_optical_mask_and_scale_helpers(
        out,
        &plan.primary_asset_id,
        &plan.cloud_mask_policy,
        plan.max_cloud_pct.unwrap_or(25.0),
    );
    let _ = writeln!(
        out,
        r#"def compute_builtup_metrics(start_date, end_date):
    comp = load_optical_collection(start_date, end_date).median()
    ndbi = comp.normalizedDifference([{swir1}, {nir}]).rename("NDBI")
    ndvi = comp.normalizedDifference([{nir}, {red}]).rename("NDVI")
    builtup = ndbi.gt({ndbi_gt}).And(ndvi.lt(0.25)).rename("builtup")
    return ndbi, builtup


pre_ndbi, pre_builtup = compute_builtup_metrics({pre_s}, {pre_e})
post_ndbi, post_builtup = compute_builtup_metrics({post_s}, {post_e})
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
}

fn render_drought_anomaly_body(out: &mut String, plan: &RecipeExecutionPlan) {
    let base = &plan.date_windows[0];
    let target = &plan.date_windows[1];
    let (_, _, red, nir, _, _) = optical_band_tuple(&plan.primary_asset_id);
    let mode = plan.steps[2].parameters["mode"]
        .as_str()
        .unwrap_or("zscore");

    emit_optical_mask_and_scale_helpers(
        out,
        &plan.primary_asset_id,
        &plan.cloud_mask_policy,
        plan.max_cloud_pct.unwrap_or(30.0),
    );

    let anomaly_expr = if mode == "zscore" {
        r#"baseline_std = baseline_ndvi_col.reduce(ee.Reducer.stdDev()).max(0.01)
anomaly = target_ndvi.subtract(baseline_mean).divide(baseline_std).rename("NDVI_zscore")
drought_mask = anomaly.lt(-1.0)"#
    } else {
        r#"anomaly = target_ndvi.subtract(baseline_mean).rename("NDVI_delta")
drought_mask = anomaly.lt(-0.10)"#
    };

    let _ = writeln!(
        out,
        r#"def add_ndvi(img):
    return img.normalizedDifference([{nir}, {red}]).rename("NDVI")


baseline_ndvi_col = load_optical_collection({base_s}, {base_e}).map(add_ndvi)
baseline_mean = baseline_ndvi_col.mean()
target_ndvi = load_optical_collection({target_s}, {target_e}).map(add_ndvi).median()

{anomaly_expr}

anomaly_stats = anomaly.reduceRegion(
    reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
    geometry=AOI,
    scale=SCALE_M,
    crs=CRS,
    maxPixels=MAX_PIXELS,
    tileScale=TILE_SCALE,
    bestEffort=False,
)
drought_area = ee.Image.pixelArea().updateMask(drought_mask).divide(1e6).rename("drought_affected_km2").reduceRegion(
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
    "anomaly_stats": anomaly_stats,
    "drought_affected_km2": drought_area.get("drought_affected_km2"),
}}).getInfo()

if __name__ == "__main__":
    print(json.dumps(RESULT, indent=2, sort_keys=True))
"#,
        nir = py_quote(nir),
        red = py_quote(red),
        base_s = py_quote(&base.start_date),
        base_e = py_quote(&base.end_date),
        target_s = py_quote(&target.start_date),
        target_e = py_quote(&target.end_date),
        anomaly_expr = anomaly_expr,
        mode_q = py_quote(mode),
    );
}

fn render_crop_phenology_body(out: &mut String, plan: &RecipeExecutionPlan) {
    let (blue, _, red, nir, _, _) = optical_band_tuple(&plan.primary_asset_id);
    let idx = plan.steps[0].parameters["index"].as_str().unwrap_or("NDVI");

    emit_optical_mask_and_scale_helpers(
        out,
        &plan.primary_asset_id,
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

window_images = []
window_summaries = []
for label, ws, we in SEASON_WINDOWS:
    comp = load_optical_collection(ws, we).map(compute_greenness).median().rename({idx_q})
    window_images.append(comp)
    st = comp.reduceRegion(
        reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
        geometry=AOI,
        scale=SCALE_M,
        crs=CRS,
        maxPixels=MAX_PIXELS,
        tileScale=TILE_SCALE,
        bestEffort=False,
    )
    window_summaries.append(ee.Dictionary({{"window": label, "start_date": ws, "end_date": we, "stats": st}}))

seasonal_col = ee.ImageCollection.fromImages(window_images)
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

RESULT = ee.Dictionary({{
    "recipe": "crop_phenology_composite",
    "index": {idx_q},
    "peak_stats": peak_stats,
    "windows": ee.List(window_summaries),
}}).getInfo()

if __name__ == "__main__":
    print(json.dumps(RESULT, indent=2, sort_keys=True))
"#,
        index_fn = index_fn,
        windows = windows_py.join("\n"),
        idx_q = py_quote(idx),
    );
}

fn render_surface_water_change_body(out: &mut String, plan: &RecipeExecutionPlan) {
    let pre = &plan.date_windows[0];
    let post = &plan.date_windows[1];
    let water_idx = plan.steps[0].parameters["index"]
        .as_str()
        .unwrap_or("MNDWI");
    let band_a = plan.steps[0].parameters["band_a"].as_str().unwrap_or("B3");
    let band_b = plan.steps[0].parameters["band_b"].as_str().unwrap_or("B11");
    let water_thresh = plan.steps[0].parameters["threshold_gt"]
        .as_f64()
        .unwrap_or(0.0);

    emit_optical_mask_and_scale_helpers(
        out,
        &plan.primary_asset_id,
        &plan.cloud_mask_policy,
        plan.max_cloud_pct.unwrap_or(25.0),
    );
    let _ = writeln!(
        out,
        r#"dem = ee.ImageCollection("COPERNICUS/DEM/GLO30").filterBounds(AOI).mosaic().select("DEM")
low_slope_mask = ee.Terrain.slope(dem).lt(15.0)


def compute_water_mask(start_date, end_date):
    comp = load_optical_collection(start_date, end_date).median()
    idx_img = comp.normalizedDifference([{ba}, {bb}]).rename({idx_q})
    mask = idx_img.gt({thresh}).And(low_slope_mask).rename("water")
    return idx_img, mask


pre_idx, pre_water = compute_water_mask({pre_s}, {pre_e})
post_idx, post_water = compute_water_mask({post_s}, {post_e})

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

RESULT = ee.Dictionary({{
    "recipe": "surface_water_change",
    "index": {idx_q},
    "area_km2": area_stats,
}}).getInfo()

if __name__ == "__main__":
    print(json.dumps(RESULT, indent=2, sort_keys=True))
"#,
        ba = py_quote(band_a),
        bb = py_quote(band_b),
        idx_q = py_quote(water_idx),
        thresh = fmt_f64(water_thresh),
        pre_s = py_quote(&pre.start_date),
        pre_e = py_quote(&pre.end_date),
        post_s = py_quote(&post.start_date),
        post_e = py_quote(&post.end_date),
    );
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

fn emit_analyze_index_helper(out: &mut String, asset_id: &str, index_name: &str) {
    let (blue, green, red, nir, swir1, swir2) = optical_band_tuple(asset_id);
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
        "SAR_DIFF" | "VV_VH_DIFF" => {
            let _ = writeln!(
                out,
                r#"def compute_index(comp):
    return comp.select("VV").subtract(comp.select("VH")).rename("SAR_DIFF")
"#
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
        _ => {
            let _ = writeln!(
                out,
                r#"def compute_index(comp):
    return comp.normalizedDifference([{nir}, {red}]).rename("NDVI")
"#,
                nir = py_quote(nir),
                red = py_quote(red),
            );
        }
    }
}

/// Render ANY `GeeCloudAnalyzeParams` invocation (`index`, `composite`, `zonal_stats`,
/// `change_detect`, `time_series`) into a deterministic, zero-secret, runnable Earth Engine Python script.
pub fn render_reproducible_script_for_analyze(
    params: &GeeCloudAnalyzeParams,
) -> Result<ReproducibleScriptOutput, String> {
    let asset_id = params
        .asset_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("COPERNICUS/S2_SR_HARMONIZED");
    let bbox = params.bbox.ok_or_else(|| {
        "REPRODUCE_SCRIPT_MISSING_BBOX: bbox is required to generate a reproducible script"
            .to_owned()
    })?;
    if !bbox.iter().all(|v| v.is_finite()) || bbox[0] >= bbox[2] || bbox[1] >= bbox[3] {
        return Err("REPRODUCE_SCRIPT_INVALID_BBOX: invalid bounding box".to_owned());
    }

    let op = params
        .operation
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("index")
        .to_ascii_lowercase();
    let reducer = params
        .reducer
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("median")
        .to_ascii_lowercase();
    let max_cloud = params.max_cloud.unwrap_or(30.0).clamp(0.0, 100.0);
    let scale_m = params.scale_m.unwrap_or(30.0).clamp(10.0, 10_000.0);
    let index_name = params
        .index_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("NDVI")
        .to_ascii_uppercase();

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
    } else {
        default_index_vis(&index_name)
    };

    let upper_asset = asset_id.to_ascii_uppercase();
    let policy = if upper_asset.contains("S2_SR") {
        CloudMaskPolicy::Sentinel2CloudScorePlus
    } else if upper_asset.contains("C02/T1_L2") {
        CloudMaskPolicy::LandsatQaPixel
    } else {
        CloudMaskPolicy::SarLinearPowerSpeckle
    };

    let mut out = String::with_capacity(3072);
    let _ = writeln!(
        out,
        r#""""Reproducible Google Earth Engine Script
Operation: {op}
Dataset: {asset_id}
Scale: {scale} m (EPSG:4326)

Zero secrets, zero credentials, and zero local paths are embedded in this script.
Run after authenticating Earth Engine (`earthengine authenticate`).
"""

import json
import ee

# Initialize Earth Engine (optionally pass project="your-gcp-project-id")
ee.Initialize()

AOI = ee.Geometry.Rectangle(
    {bbox},
    proj="EPSG:4326",
    geodesic=False,
)
SCALE_M = {scale}
MAX_PIXELS = 1000000000
VIS_PARAMS = {{
    "min": {vmin},
    "max": {vmax},
    "palette": {pal},
}}
"#,
        op = op,
        asset_id = asset_id,
        scale = fmt_f64(scale_m),
        bbox = fmt_bbox(bbox),
        vmin = fmt_f64(vis_min),
        vmax = fmt_f64(vis_max),
        pal = fmt_palette(&palette),
    );

    if upper_asset.contains("S1_GRD") {
        let _ = writeln!(
            out,
            r#"def load_composite(start_date, end_date):
    col = (
        ee.ImageCollection("COPERNICUS/S1_GRD")
        .filterBounds(AOI)
        .filterDate(start_date, end_date)
        .filter(ee.Filter.eq("instrumentMode", "IW"))
        .select(["VV", "VH"])
    )
    linear = col.map(lambda img: ee.Image(10.0).pow(img.divide(10.0)))
    return linear.median().log10().multiply(10.0)
"#
        );
    } else {
        emit_optical_mask_and_scale_helpers(&mut out, asset_id, &policy, max_cloud);
        let red_call = match reducer.as_str() {
            "mean" => "mean()",
            "min" => "min()",
            "max" => "max()",
            "mosaic" => "mosaic()",
            _ => "median()",
        };
        let _ = writeln!(
            out,
            r#"def load_composite(start_date, end_date):
    return load_optical_collection(start_date, end_date).{red_call}
"#
        );
    }

    if op == "change_detect" || op == "change" {
        let (bs, be, as_, ae) = resolve_change_detect_dates(params);
        emit_analyze_index_helper(&mut out, asset_id, &index_name);
        let _ = writeln!(
            out,
            r#"before_img = compute_index(load_composite({bs}, {be}))
after_img = compute_index(load_composite({as_}, {ae}))
diff_img = after_img.subtract(before_img).rename("DIFF")

before_stats = before_img.reduceRegion(
    reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
    geometry=AOI,
    scale=SCALE_M,
    maxPixels=MAX_PIXELS,
    bestEffort=False,
)
after_stats = after_img.reduceRegion(
    reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
    geometry=AOI,
    scale=SCALE_M,
    maxPixels=MAX_PIXELS,
    bestEffort=False,
)
diff_stats = diff_img.reduceRegion(
    reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
    geometry=AOI,
    scale=SCALE_M,
    maxPixels=MAX_PIXELS,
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
            bs = py_quote(&bs),
            be = py_quote(&be),
            as_ = py_quote(&as_),
            ae = py_quote(&ae),
            idx_q = py_quote(&index_name),
        );
    } else if op == "time_series" {
        let s_raw = params.start_date.as_deref().unwrap_or("2025-01-01");
        let e_raw = params.end_date.as_deref().unwrap_or("2025-10-01");
        let s_dt = chrono::NaiveDate::parse_from_str(&s_raw[..10.min(s_raw.len())], "%Y-%m-%d")
            .map_err(|e| format!("REPRODUCE_SCRIPT_INVALID_DATE: {e}"))?;
        let e_dt = chrono::NaiveDate::parse_from_str(&e_raw[..10.min(e_raw.len())], "%Y-%m-%d")
            .map_err(|e| format!("REPRODUCE_SCRIPT_INVALID_DATE: {e}"))?;
        let steps = resolve_time_series_steps(s_dt, e_dt, params.step_days, params.step_count);
        let span = (e_dt - s_dt).num_days().max(steps as i64);
        let stride = (span / (steps as i64)).max(1);
        let mut win_lines = Vec::with_capacity(steps);
        for i in 0..steps {
            let ws = s_dt + chrono::Duration::days((i as i64) * stride);
            let we = if i + 1 == steps {
                e_dt
            } else {
                s_dt + chrono::Duration::days(((i + 1) as i64) * stride)
            };
            win_lines.push(format!(
                "    ({}, {}),",
                py_quote(&ws.format("%Y-%m-%d").to_string()),
                py_quote(&we.format("%Y-%m-%d").to_string())
            ));
        }

        emit_analyze_index_helper(&mut out, asset_id, &index_name);
        let _ = writeln!(
            out,
            r#"WINDOWS = [
{windows}
]

series = []
for ws, we in WINDOWS:
    idx_img = compute_index(load_composite(ws, we))
    st = idx_img.reduceRegion(
        reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
        geometry=AOI,
        scale=SCALE_M,
        maxPixels=MAX_PIXELS,
        bestEffort=False,
    )
    series.append(ee.Dictionary({{"window_start": ws, "window_end": we, "stats": st}}))

RESULT = ee.Dictionary({{
    "operation": "time_series",
    "index": {idx_q},
    "series": ee.List(series),
}}).getInfo()

if __name__ == "__main__":
    print(json.dumps(RESULT, indent=2, sort_keys=True))
"#,
            windows = win_lines.join("\n"),
            idx_q = py_quote(&index_name),
        );
    } else if op == "composite" {
        let s_raw = params.start_date.as_deref().unwrap_or("2025-05-01");
        let e_raw = params.end_date.as_deref().unwrap_or("2025-09-30");
        let _ = writeln!(
            out,
            r#"composite_img = load_composite({sd}, {ed})
stats = composite_img.reduceRegion(
    reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
    geometry=AOI,
    scale=SCALE_M,
    maxPixels=MAX_PIXELS,
    bestEffort=False,
)

RESULT = ee.Dictionary({{
    "operation": "composite",
    "stats": stats,
}}).getInfo()

if __name__ == "__main__":
    print(json.dumps(RESULT, indent=2, sort_keys=True))
"#,
            sd = py_quote(s_raw),
            ed = py_quote(e_raw),
        );
    } else {
        // Default: `index` / `zonal_stats`
        let s_raw = params.start_date.as_deref().unwrap_or("2025-05-01");
        let e_raw = params.end_date.as_deref().unwrap_or("2025-09-30");
        emit_analyze_index_helper(&mut out, asset_id, &index_name);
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
    maxPixels=MAX_PIXELS,
    bestEffort=False,
)"#,
                th = fmt_f64(th),
            )
        } else {
            r#"area_stats = ee.Dictionary({})"#.to_owned()
        };

        let _ = writeln!(
            out,
            r#"idx_img = compute_index(load_composite({sd}, {ed}))
stats = idx_img.reduceRegion(
    reducer=ee.Reducer.mean().combine(ee.Reducer.minMax(), sharedInputs=True),
    geometry=AOI,
    scale=SCALE_M,
    maxPixels=MAX_PIXELS,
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
            sd = py_quote(s_raw),
            ed = py_quote(e_raw),
            threshold_block = threshold_block,
            op_q = py_quote(&op),
            idx_q = py_quote(&index_name),
        );
    }

    let filename = format!(
        "reproduce_{}_{}.py",
        sanitize_filename_token(&op),
        sanitize_filename_token(&index_name)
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
            assert!(out1.suggested_filename.ends_with(".py"));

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

        // Verify exact sensor physical formulas
        let flood_script =
            render_reproducible_script_for_recipe(&plan_scientific_recipe(&requests[0]).unwrap())
                .unwrap()
                .script;
        assert!(flood_script.contains("ee.Image(10.0).pow(img.divide(10.0))"));
        assert!(flood_script.contains("JRC/GSW1_4/GlobalSurfaceWater"));
        assert!(flood_script.contains("COPERNICUS/DEM/GLO30"));

        let fire_script =
            render_reproducible_script_for_recipe(&plan_scientific_recipe(&requests[1]).unwrap())
                .unwrap()
                .script;
        assert!(fire_script.contains("0.0000275"));
        assert!(fire_script.contains("add(-0.2)"));
        assert!(fire_script.contains("QA_PIXEL"));
        assert!(fire_script.contains("0.66"));

        let urban_script =
            render_reproducible_script_for_recipe(&plan_scientific_recipe(&requests[2]).unwrap())
                .unwrap()
                .script;
        assert!(urban_script.contains("GOOGLE/CLOUD_SCORE_PLUS/V1/S2_HARMONIZED"));
        assert!(urban_script.contains("multiply(0.0001)"));
        assert!(urban_script.contains("net_expansion_km2"));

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
                bbox: Some(TEST_AOI),
                start_date: Some("2025-06-01".into()),
                end_date: Some("2025-07-01".into()),
                scale_m: Some(10.0),
                ..Default::default()
            },
        ];

        for params in &cases {
            let out = render_reproducible_script_for_analyze(params).unwrap();
            assert!(out.zero_secret_verified);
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

        // Verify zero-secret auditor rejects synthetic leaked tokens/keys/paths
        for leaky in [
            "tok = 'ya29.synthetic_example_leak'",
            "key = '-----BEGIN PRIVATE KEY-----'",
            "path = '/Users/demo/secret.json'",
            "sa = 'bot@proj.iam.gserviceaccount.com'",
        ] {
            assert!(
                assert_script_zero_secrets(leaky).is_err(),
                "must reject leaky snippet: {leaky}"
            );
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
