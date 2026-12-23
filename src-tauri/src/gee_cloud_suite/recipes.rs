use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::catalog::dataset_deprecation_info;

const MIN_VALID_YEAR: i32 = 1984;
const MAX_VALID_YEAR: i32 = 2035;
const MIN_BBOX_SPAN_DEG: f64 = 1e-4;
const MAX_BBOX_SPAN_DEG: f64 = 20.0;
const MIN_SCALE_M: f64 = 10.0;
const MAX_SCALE_M: f64 = 5_000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipeKind {
    FloodMapping,
    WildfireSeverity,
    UrbanExpansion,
    DroughtNdviAnomaly,
    CropPhenologyComposite,
    SurfaceWaterChange,
}

impl RecipeKind {
    pub const ALL: &'static [RecipeKind] = &[
        RecipeKind::FloodMapping,
        RecipeKind::WildfireSeverity,
        RecipeKind::UrbanExpansion,
        RecipeKind::DroughtNdviAnomaly,
        RecipeKind::CropPhenologyComposite,
        RecipeKind::SurfaceWaterChange,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            RecipeKind::FloodMapping => "flood_mapping",
            RecipeKind::WildfireSeverity => "wildfire_severity",
            RecipeKind::UrbanExpansion => "urban_expansion",
            RecipeKind::DroughtNdviAnomaly => "drought_ndvi_anomaly",
            RecipeKind::CropPhenologyComposite => "crop_phenology_composite",
            RecipeKind::SurfaceWaterChange => "surface_water_change",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        let norm = raw.trim().to_ascii_lowercase().replace('-', "_");
        match norm.as_str() {
            "flood_mapping" | "flood" | "sar_flood" => Ok(RecipeKind::FloodMapping),
            "wildfire_severity" | "wildfire" | "burn_severity" | "dnbr" | "rdnbr" => {
                Ok(RecipeKind::WildfireSeverity)
            }
            "urban_expansion" | "urban" | "builtup_expansion" | "ndbi_change" => {
                Ok(RecipeKind::UrbanExpansion)
            }
            "drought_ndvi_anomaly" | "drought" | "ndvi_anomaly" => {
                Ok(RecipeKind::DroughtNdviAnomaly)
            }
            "crop_phenology_composite" | "crop_phenology" | "phenology" => {
                Ok(RecipeKind::CropPhenologyComposite)
            }
            "surface_water_change" | "surface_water" | "water_change" | "mndwi_change" => {
                Ok(RecipeKind::SurfaceWaterChange)
            }
            _ => Err(format!(
                "RECIPE_UNKNOWN_KIND: unsupported recipe `{raw}` (supported: flood_mapping, wildfire_severity, urban_expansion, drought_ndvi_anomaly, crop_phenology_composite, surface_water_change)"
            )),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudMaskPolicy {
    Sentinel2CloudScorePlus,
    Sentinel2Scl,
    LandsatQaPixel,
    SarLinearPowerSpeckle,
}

impl CloudMaskPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            CloudMaskPolicy::Sentinel2CloudScorePlus => "sentinel2_cloud_score_plus",
            CloudMaskPolicy::Sentinel2Scl => "sentinel2_scl",
            CloudMaskPolicy::LandsatQaPixel => "landsat_qa_pixel",
            CloudMaskPolicy::SarLinearPowerSpeckle => "sar_linear_power_speckle",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DateWindow {
    pub label: String,
    pub start_date: String,
    pub end_date: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuxiliaryAssetSpec {
    pub alias: String,
    pub asset_id: String,
    pub purpose: String,
    pub bands: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CalibrationSpec {
    pub sensor_family: String,
    pub scale_factor: f64,
    pub offset: f64,
    pub linear_power_conversion: bool,
    pub formula: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecipeStepSpec {
    pub step_index: usize,
    pub op: String,
    pub inputs: Vec<String>,
    pub output: String,
    pub parameters: serde_json::Value,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeverityThresholdClass {
    pub class_id: u8,
    pub label: String,
    pub min_inclusive: Option<f64>,
    pub max_exclusive: Option<f64>,
    pub color_hex: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecipeOutputSpec {
    pub primary_band: String,
    pub unit: String,
    pub vis_min: f64,
    pub vis_max: f64,
    pub palette: Vec<String>,
    pub area_metrics_km2: Vec<String>,
    pub swipe_layers: Option<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecipeGuardrails {
    pub estimated_pixels: u64,
    pub recommended_tile_scale: u8,
    pub max_pixels: i64,
    pub best_effort: bool,
    pub planar_non_geodesic_aoi: bool,
    pub crs: String,
    pub scale_m: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScientificProvenance {
    pub methodology: String,
    pub cloud_mask_note: String,
    pub calibration_note: String,
    pub references: Vec<String>,
    pub plan_sha256: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecipeExecutionPlan {
    pub recipe_id: String,
    pub recipe_kind: RecipeKind,
    pub title: String,
    pub primary_asset_id: String,
    pub auxiliary_assets: Vec<AuxiliaryAssetSpec>,
    pub bbox: [f64; 4],
    pub crs: String,
    pub scale_m: f64,
    pub native_scale_m: f64,
    pub max_cloud_pct: Option<f64>,
    pub cloud_mask_policy: CloudMaskPolicy,
    pub calibration: CalibrationSpec,
    pub required_bands: Vec<String>,
    pub date_windows: Vec<DateWindow>,
    pub steps: Vec<RecipeStepSpec>,
    pub thresholds: Vec<SeverityThresholdClass>,
    pub outputs: RecipeOutputSpec,
    pub guardrails: RecipeGuardrails,
    pub provenance: ScientificProvenance,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RecipeRequest {
    pub recipe: String,
    pub bbox: [f64; 4],
    pub asset_id: Option<String>,
    pub pre_start_date: Option<String>,
    pub pre_end_date: Option<String>,
    pub post_start_date: Option<String>,
    pub post_end_date: Option<String>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub baseline_start_date: Option<String>,
    pub baseline_end_date: Option<String>,
    pub scale_m: Option<f64>,
    pub max_cloud_pct: Option<f64>,
    pub crs: Option<String>,
    pub cloud_mask_mode: Option<String>,
    // Flood mapping options
    pub sar_orbit: Option<String>,
    pub sar_polarization: Option<String>,
    pub flood_ratio_threshold_db: Option<f64>,
    pub permanent_water_occurrence_lt: Option<f64>,
    pub slope_max_deg: Option<f64>,
    // Wildfire severity options
    pub use_rdnbr: Option<bool>,
    // Urban expansion options
    pub ndbi_threshold: Option<f64>,
    pub ndbi_delta_threshold: Option<f64>,
    // Drought anomaly options
    pub anomaly_mode: Option<String>,
    // Crop phenology options
    pub phenology_index: Option<String>,
    // Surface water change options
    pub water_index: Option<String>,
    pub water_threshold: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpticalSensor {
    Sentinel2SrHarmonized,
    Landsat8C2L2,
    Landsat9C2L2,
}

impl OpticalSensor {
    fn from_asset_id(raw: Option<&str>) -> Result<Self, String> {
        let Some(id) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(OpticalSensor::Sentinel2SrHarmonized);
        };
        let (deprecated, replacement) = dataset_deprecation_info(id);
        if deprecated {
            let hint = replacement
                .map(|r| format!("; use `{r}` instead"))
                .unwrap_or_default();
            return Err(format!(
                "RECIPE_DEPRECATED_DATASET: dataset `{id}` is deprecated{hint}"
            ));
        }
        match id {
            "COPERNICUS/S2_SR_HARMONIZED" => Ok(OpticalSensor::Sentinel2SrHarmonized),
            "LANDSAT/LC08/C02/T1_L2" => Ok(OpticalSensor::Landsat8C2L2),
            "LANDSAT/LC09/C02/T1_L2" => Ok(OpticalSensor::Landsat9C2L2),
            _ => Err(format!(
                "RECIPE_UNSUPPORTED_OPTICAL_SENSOR: `{id}` is not supported for this optical recipe (supported: COPERNICUS/S2_SR_HARMONIZED, LANDSAT/LC08/C02/T1_L2, LANDSAT/LC09/C02/T1_L2)"
            )),
        }
    }

    fn asset_id(self) -> &'static str {
        match self {
            OpticalSensor::Sentinel2SrHarmonized => "COPERNICUS/S2_SR_HARMONIZED",
            OpticalSensor::Landsat8C2L2 => "LANDSAT/LC08/C02/T1_L2",
            OpticalSensor::Landsat9C2L2 => "LANDSAT/LC09/C02/T1_L2",
        }
    }

    fn native_scale_m(self) -> f64 {
        match self {
            OpticalSensor::Sentinel2SrHarmonized => 10.0,
            OpticalSensor::Landsat8C2L2 | OpticalSensor::Landsat9C2L2 => 30.0,
        }
    }

    fn bands(
        self,
    ) -> (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
    ) {
        // (blue, green, red, nir, swir1, swir2)
        match self {
            OpticalSensor::Sentinel2SrHarmonized => ("B2", "B3", "B4", "B8", "B11", "B12"),
            OpticalSensor::Landsat8C2L2 | OpticalSensor::Landsat9C2L2 => {
                ("SR_B2", "SR_B3", "SR_B4", "SR_B5", "SR_B6", "SR_B7")
            }
        }
    }

    fn calibration(self) -> CalibrationSpec {
        match self {
            OpticalSensor::Sentinel2SrHarmonized => CalibrationSpec {
                sensor_family: "Sentinel-2 MSI L2A".to_owned(),
                scale_factor: 0.0001,
                offset: 0.0,
                linear_power_conversion: false,
                formula: "reflectance = DN * 0.0001".to_owned(),
            },
            OpticalSensor::Landsat8C2L2 | OpticalSensor::Landsat9C2L2 => CalibrationSpec {
                sensor_family: "Landsat C2 L2 OLI/TIRS".to_owned(),
                scale_factor: 0.0000275,
                offset: -0.2,
                linear_power_conversion: false,
                formula: "reflectance = DN * 0.0000275 - 0.2".to_owned(),
            },
        }
    }

    fn min_launch_date(self) -> NaiveDate {
        match self {
            OpticalSensor::Sentinel2SrHarmonized => NaiveDate::from_ymd_opt(2017, 3, 28).unwrap(),
            OpticalSensor::Landsat8C2L2 => NaiveDate::from_ymd_opt(2013, 3, 18).unwrap(),
            OpticalSensor::Landsat9C2L2 => NaiveDate::from_ymd_opt(2021, 10, 31).unwrap(),
        }
    }

    fn validate_date_after_launch(
        self,
        dt: NaiveDate,
        raw: &str,
        field_name: &str,
        policy: &CloudMaskPolicy,
    ) -> Result<(), String> {
        let launch = self.min_launch_date();
        if dt < launch {
            return Err(format!(
                "RECIPE_DATE_BEFORE_SENSOR_LAUNCH: `{field_name}` ({raw}) precedes {} archive start ({})",
                self.asset_id(),
                launch.format("%Y-%m-%d")
            ));
        }
        if *policy == CloudMaskPolicy::Sentinel2CloudScorePlus {
            let cs_plus_launch = NaiveDate::from_ymd_opt(2015, 6, 27).unwrap();
            if dt < cs_plus_launch {
                return Err(format!(
                    "RECIPE_DATE_BEFORE_SENSOR_LAUNCH: `{field_name}` ({raw}) precedes Cloud Score+ coverage start ({})",
                    cs_plus_launch.format("%Y-%m-%d")
                ));
            }
        }
        Ok(())
    }

    fn resolve_cloud_mask_policy(
        self,
        override_mode: Option<&str>,
    ) -> Result<(CloudMaskPolicy, Vec<AuxiliaryAssetSpec>, Vec<String>), String> {
        let mode = override_mode
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("auto")
            .to_ascii_lowercase();
        match self {
            OpticalSensor::Sentinel2SrHarmonized => match mode.as_str() {
                "auto" | "cs_plus" | "cloud_score_plus" => Ok((
                    CloudMaskPolicy::Sentinel2CloudScorePlus,
                    vec![AuxiliaryAssetSpec {
                        alias: "cs_plus".to_owned(),
                        asset_id: "GOOGLE/CLOUD_SCORE_PLUS/V1/S2_HARMONIZED".to_owned(),
                        purpose: "Per-pixel Cloud Score+ clear-sky mask (cs_cdf >= 0.60)"
                            .to_owned(),
                        bands: vec!["cs_cdf".to_owned()],
                    }],
                    Vec::new(),
                )),
                "scl" => Ok((CloudMaskPolicy::Sentinel2Scl, Vec::new(), vec!["SCL".to_owned()])),
                _ => Err(format!(
                    "RECIPE_INVALID_CLOUD_MASK_MODE: `{mode}` is not valid for Sentinel-2 (use auto, cs_plus, or scl)"
                )),
            },
            OpticalSensor::Landsat8C2L2 | OpticalSensor::Landsat9C2L2 => match mode.as_str() {
                "auto" | "qa_pixel" => Ok((
                    CloudMaskPolicy::LandsatQaPixel,
                    Vec::new(),
                    vec!["QA_PIXEL".to_owned(), "QA_RADSAT".to_owned()],
                )),
                _ => Err(format!(
                    "RECIPE_INVALID_CLOUD_MASK_MODE: `{mode}` is not valid for Landsat C2 L2 (use auto or qa_pixel)"
                )),
            },
        }
    }
}

fn validate_bbox(bbox: [f64; 4]) -> Result<[f64; 4], String> {
    let [west, south, east, north] = bbox;
    if !west.is_finite() || !south.is_finite() || !east.is_finite() || !north.is_finite() {
        return Err("RECIPE_INVALID_BBOX: bbox coordinates must be finite numbers".to_owned());
    }
    if !(-180.0..=180.0).contains(&west)
        || !(-180.0..=180.0).contains(&east)
        || !(-90.0..=90.0).contains(&south)
        || !(-90.0..=90.0).contains(&north)
    {
        return Err(
            "RECIPE_INVALID_BBOX: bbox coordinates out of WGS-84 range (lon -180..180, lat -90..90)"
                .to_owned(),
        );
    }
    if west >= east || south >= north {
        return Err(
            "RECIPE_INVALID_BBOX: bbox must satisfy west < east and south < north".to_owned(),
        );
    }
    let dx = east - west;
    let dy = north - south;
    if dx < MIN_BBOX_SPAN_DEG || dy < MIN_BBOX_SPAN_DEG {
        return Err(format!(
            "RECIPE_INVALID_BBOX: bbox span ({dx:.6} x {dy:.6} deg) is smaller than minimum {MIN_BBOX_SPAN_DEG} deg"
        ));
    }
    if dx > MAX_BBOX_SPAN_DEG || dy > MAX_BBOX_SPAN_DEG {
        return Err(format!(
            "RECIPE_AOI_TOO_LARGE: bbox span ({dx:.3} x {dy:.3} deg) exceeds {MAX_BBOX_SPAN_DEG} deg guardrail"
        ));
    }
    Ok([west, south, east, north])
}

fn validate_crs(crs_opt: Option<&str>) -> Result<String, String> {
    let raw = crs_opt
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("EPSG:4326");
    let upper = raw.to_ascii_uppercase();
    let Some(code) = upper.strip_prefix("EPSG:") else {
        return Err(format!(
            "RECIPE_INVALID_CRS: `{raw}` must use `EPSG:<code>` format (e.g. EPSG:4326)"
        ));
    };
    if code.is_empty() || code.len() > 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("RECIPE_INVALID_CRS: invalid EPSG code in `{raw}`"));
    }
    Ok(upper)
}

fn validate_scale(
    scale_opt: Option<f64>,
    default_scale: f64,
    min_allowed: f64,
) -> Result<f64, String> {
    let s = scale_opt.unwrap_or(default_scale);
    if !s.is_finite() || s <= 0.0 {
        return Err("RECIPE_INVALID_SCALE: scale_m must be a positive finite number".to_owned());
    }
    let floor = min_allowed.max(MIN_SCALE_M);
    if s < floor || s > MAX_SCALE_M {
        return Err(format!(
            "RECIPE_SCALE_OUT_OF_BOUNDS: scale_m ({s}) must be within [{floor}, {MAX_SCALE_M}] meters"
        ));
    }
    Ok(s)
}

fn validate_max_cloud(cloud_opt: Option<f64>, default_pct: f64) -> Result<f64, String> {
    let c = cloud_opt.unwrap_or(default_pct);
    if !c.is_finite() || !(0.0..=100.0).contains(&c) {
        return Err("RECIPE_INVALID_CLOUD_PCT: max_cloud_pct must be within [0, 100]".to_owned());
    }
    Ok(c)
}

fn parse_iso_date(raw: &str, field_name: &str) -> Result<NaiveDate, String> {
    let trimmed = raw.trim();
    if trimmed.len() != 10 {
        return Err(format!(
            "RECIPE_INVALID_DATE: `{field_name}` must use YYYY-MM-DD format, got `{raw}`"
        ));
    }
    let dt = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d").map_err(|_| {
        format!("RECIPE_INVALID_DATE: `{field_name}` is not a valid calendar date: `{raw}`")
    })?;
    let year = chrono::Datelike::year(&dt);
    if !(MIN_VALID_YEAR..=MAX_VALID_YEAR).contains(&year) {
        return Err(format!(
            "RECIPE_DATE_OUT_OF_RANGE: `{field_name}` year {year} outside [{MIN_VALID_YEAR}, {MAX_VALID_YEAR}]"
        ));
    }
    Ok(dt)
}

fn validate_window(
    label: &str,
    start_opt: Option<&str>,
    end_opt: Option<&str>,
    start_field: &str,
    end_field: &str,
) -> Result<(DateWindow, NaiveDate, NaiveDate), String> {
    let s_raw = start_opt
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("RECIPE_MISSING_DATE: `{start_field}` is required"))?;
    let e_raw = end_opt
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("RECIPE_MISSING_DATE: `{end_field}` is required"))?;
    let s_dt = parse_iso_date(s_raw, start_field)?;
    let e_dt = parse_iso_date(e_raw, end_field)?;
    if s_dt >= e_dt {
        return Err(format!(
            "RECIPE_INVALID_DATE_ORDER: `{start_field}` ({s_raw}) must be strictly earlier than `{end_field}` ({e_raw})"
        ));
    }
    Ok((
        DateWindow {
            label: label.to_owned(),
            start_date: s_raw.to_owned(),
            end_date: e_raw.to_owned(),
        },
        s_dt,
        e_dt,
    ))
}

fn validate_bounded_f64(
    val_opt: Option<f64>,
    default_val: f64,
    min_v: f64,
    max_v: f64,
    field: &str,
) -> Result<f64, String> {
    let v = val_opt.unwrap_or(default_val);
    if !v.is_finite() || v < min_v || v > max_v {
        return Err(format!(
            "RECIPE_PARAM_OUT_OF_BOUNDS: `{field}` ({v}) must be within [{min_v}, {max_v}]"
        ));
    }
    Ok(v)
}

fn compute_guardrails(bbox: [f64; 4], scale_m: f64, crs: &str) -> RecipeGuardrails {
    let mid_lat_rad = ((bbox[1] + bbox[3]) * 0.5).to_radians();
    let meters_per_deg_lat = 111_320.0_f64;
    let meters_per_deg_lon = (111_320.0_f64 * mid_lat_rad.cos().abs().max(0.08)).max(1_000.0);
    let width_px = (((bbox[2] - bbox[0]) * meters_per_deg_lon) / scale_m).ceil() as u64;
    let height_px = (((bbox[3] - bbox[1]) * meters_per_deg_lat) / scale_m).ceil() as u64;
    let estimated_pixels = width_px.max(1).saturating_mul(height_px.max(1));

    let recommended_tile_scale = if estimated_pixels > 100_000_000 {
        8
    } else if estimated_pixels > 20_000_000 {
        4
    } else if estimated_pixels > 5_000_000 {
        2
    } else {
        1
    };

    RecipeGuardrails {
        estimated_pixels,
        recommended_tile_scale,
        max_pixels: 1_000_000_000,
        best_effort: false,
        planar_non_geodesic_aoi: true,
        crs: crs.to_owned(),
        scale_m,
    }
}

fn finalize_plan_hash(plan: &mut RecipeExecutionPlan) {
    plan.provenance.plan_sha256.clear();
    let canonical = serde_json::to_string(plan).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    plan.provenance.plan_sha256 = format!("{:x}", hasher.finalize());
}

fn push_unique_bands(bands: &mut Vec<String>, extra: &[&str]) {
    for &b in extra {
        if !bands.iter().any(|existing| existing == b) {
            bands.push(b.to_owned());
        }
    }
}

/// Build and validate a deterministic scientific `RecipeExecutionPlan` from a `RecipeRequest`.
/// Fails closed on invalid dates, inverted/degenerate/oversized AOIs, out-of-bounds scales,
/// deprecated datasets, or incompatible sensor selections.
pub fn plan_scientific_recipe(req: &RecipeRequest) -> Result<RecipeExecutionPlan, String> {
    let kind = RecipeKind::parse(&req.recipe)?;
    let bbox = validate_bbox(req.bbox)?;
    let crs = validate_crs(req.crs.as_deref())?;

    let mut plan = match kind {
        RecipeKind::FloodMapping => plan_flood_mapping(req, bbox, crs)?,
        RecipeKind::WildfireSeverity => plan_wildfire_severity(req, bbox, crs)?,
        RecipeKind::UrbanExpansion => plan_urban_expansion(req, bbox, crs)?,
        RecipeKind::DroughtNdviAnomaly => plan_drought_ndvi_anomaly(req, bbox, crs)?,
        RecipeKind::CropPhenologyComposite => plan_crop_phenology_composite(req, bbox, crs)?,
        RecipeKind::SurfaceWaterChange => plan_surface_water_change(req, bbox, crs)?,
    };

    finalize_plan_hash(&mut plan);
    Ok(plan)
}

fn plan_flood_mapping(
    req: &RecipeRequest,
    bbox: [f64; 4],
    crs: String,
) -> Result<RecipeExecutionPlan, String> {
    let asset_id = req
        .asset_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("COPERNICUS/S1_GRD");
    if asset_id != "COPERNICUS/S1_GRD" {
        return Err(format!(
            "RECIPE_UNSUPPORTED_SAR_SENSOR: flood_mapping requires `COPERNICUS/S1_GRD`, got `{asset_id}`"
        ));
    }

    let (pre_win, pre_s, pre_e) = validate_window(
        "pre_event",
        req.pre_start_date.as_deref(),
        req.pre_end_date.as_deref(),
        "pre_start_date",
        "pre_end_date",
    )?;
    let (post_win, post_s, _post_e) = validate_window(
        "post_event",
        req.post_start_date.as_deref(),
        req.post_end_date.as_deref(),
        "post_start_date",
        "post_end_date",
    )?;
    let s1_launch = NaiveDate::from_ymd_opt(2014, 10, 3).unwrap();
    if pre_s < s1_launch {
        return Err(format!(
            "RECIPE_DATE_BEFORE_SENSOR_LAUNCH: `pre_start_date` ({}) precedes COPERNICUS/S1_GRD archive start ({})",
            pre_win.start_date,
            s1_launch.format("%Y-%m-%d")
        ));
    }
    if post_s < s1_launch {
        return Err(format!(
            "RECIPE_DATE_BEFORE_SENSOR_LAUNCH: `post_start_date` ({}) precedes COPERNICUS/S1_GRD archive start ({})",
            post_win.start_date,
            s1_launch.format("%Y-%m-%d")
        ));
    }
    if pre_e > post_s {
        return Err(format!(
            "RECIPE_OVERLAPPING_PRE_POST_WINDOWS: pre_end_date ({}) must be on or before post_start_date ({})",
            pre_win.end_date, post_win.start_date
        ));
    }

    let scale_m = validate_scale(req.scale_m, 10.0, 10.0)?;
    let orbit = req
        .sar_orbit
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("DESCENDING")
        .to_ascii_uppercase();
    if orbit != "ASCENDING" && orbit != "DESCENDING" {
        return Err(format!(
            "RECIPE_INVALID_SAR_ORBIT: sar_orbit must be ASCENDING or DESCENDING, got `{orbit}`"
        ));
    }
    let pol = req
        .sar_polarization
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("VV")
        .to_ascii_uppercase();
    if pol != "VV" && pol != "VH" {
        return Err(format!(
            "RECIPE_INVALID_SAR_POLARIZATION: land flood mapping requires VV or VH polarization, got `{pol}`"
        ));
    }

    let ratio_thresh_db = validate_bounded_f64(
        req.flood_ratio_threshold_db,
        -3.0,
        -15.0,
        -0.5,
        "flood_ratio_threshold_db",
    )?;
    let perm_water_lt = validate_bounded_f64(
        req.permanent_water_occurrence_lt,
        80.0,
        10.0,
        100.0,
        "permanent_water_occurrence_lt",
    )?;
    let slope_max_deg = validate_bounded_f64(req.slope_max_deg, 5.0, 1.0, 30.0, "slope_max_deg")?;

    let guardrails = compute_guardrails(bbox, scale_m, &crs);
    let aux = vec![
        AuxiliaryAssetSpec {
            alias: "permanent_water".to_owned(),
            asset_id: "JRC/GSW1_4/GlobalSurfaceWater".to_owned(),
            purpose: format!("Exclude permanent surface water (occurrence >= {perm_water_lt}%)"),
            bands: vec!["occurrence".to_owned()],
        },
        AuxiliaryAssetSpec {
            alias: "dem".to_owned(),
            asset_id: "COPERNICUS/DEM/GLO30".to_owned(),
            purpose: format!("Exclude steep terrain shadow / non-floodable slopes (slope >= {slope_max_deg} deg)"),
            bands: vec!["DEM".to_owned()],
        },
    ];

    let steps = vec![
        RecipeStepSpec {
            step_index: 1,
            op: "sar_linear_power_composite".to_owned(),
            inputs: vec!["COPERNICUS/S1_GRD:pre_event".to_owned()],
            output: "pre_db".to_owned(),
            parameters: serde_json::json!({
                "polarization": pol,
                "orbit": orbit,
                "instrument_mode": "IW",
                "speckle_filter": "focal_median_30m",
                "linear_power": true
            }),
            description: "Convert pre-event SAR dB backscatter to linear power 10^(dB/10), take temporal median and 30m focal median, then convert back to dB.".to_owned(),
        },
        RecipeStepSpec {
            step_index: 2,
            op: "sar_linear_power_composite".to_owned(),
            inputs: vec!["COPERNICUS/S1_GRD:post_event".to_owned()],
            output: "post_db".to_owned(),
            parameters: serde_json::json!({
                "polarization": pol,
                "orbit": orbit,
                "instrument_mode": "IW",
                "speckle_filter": "focal_median_30m",
                "linear_power": true
            }),
            description: "Convert post-event SAR dB backscatter to linear power 10^(dB/10), take temporal median and 30m focal median, then convert back to dB.".to_owned(),
        },
        RecipeStepSpec {
            step_index: 3,
            op: "backscatter_log_ratio_db".to_owned(),
            inputs: vec!["post_db".to_owned(), "pre_db".to_owned()],
            output: "delta_db".to_owned(),
            parameters: serde_json::json!({ "formula": "10 * log10(post_linear / pre_linear)" }),
            description: "Compute post/pre linear-power backscatter ratio in dB (negative drop indicates specular water inundation).".to_owned(),
        },
        RecipeStepSpec {
            step_index: 4,
            op: "flood_mask_and_area".to_owned(),
            inputs: vec!["delta_db".to_owned(), "permanent_water".to_owned(), "dem".to_owned()],
            output: "flood_mask".to_owned(),
            parameters: serde_json::json!({
                "delta_db_lt": ratio_thresh_db,
                "permanent_water_occurrence_lt": perm_water_lt,
                "slope_lt_deg": slope_max_deg
            }),
            description: "Threshold backscatter drop, mask out JRC permanent water and steep DEM slopes, and integrate pixelArea() for flooded_area_km2.".to_owned(),
        },
    ];

    Ok(RecipeExecutionPlan {
        recipe_id: format!("flood_mapping_s1_{}_v1", pol.to_ascii_lowercase()),
        recipe_kind: RecipeKind::FloodMapping,
        title: format!("Sentinel-1 SAR Flood Mapping ({pol}, {orbit})"),
        primary_asset_id: asset_id.to_owned(),
        auxiliary_assets: aux,
        bbox,
        crs,
        scale_m,
        native_scale_m: 10.0,
        max_cloud_pct: None,
        cloud_mask_policy: CloudMaskPolicy::SarLinearPowerSpeckle,
        calibration: CalibrationSpec {
            sensor_family: "Sentinel-1 C-SAR GRD IW".to_owned(),
            scale_factor: 1.0,
            offset: 0.0,
            linear_power_conversion: true,
            formula: "power = 10^(dB / 10); dB_out = 10 * log10(power)".to_owned(),
        },
        required_bands: vec!["VV".to_owned(), "VH".to_owned()],
        date_windows: vec![pre_win, post_win],
        steps,
        thresholds: vec![
            SeverityThresholdClass {
                class_id: 1,
                label: "Flooded".to_owned(),
                min_inclusive: None,
                max_exclusive: Some(ratio_thresh_db),
                color_hex: "#08519c".to_owned(),
            },
            SeverityThresholdClass {
                class_id: 0,
                label: "Non-Flooded".to_owned(),
                min_inclusive: Some(ratio_thresh_db),
                max_exclusive: None,
                color_hex: "#d9d9d9".to_owned(),
            },
        ],
        outputs: RecipeOutputSpec {
            primary_band: "flood_mask".to_owned(),
            unit: "dB / mask".to_owned(),
            vis_min: -6.0,
            vis_max: 2.0,
            palette: vec![
                "#08306b".to_owned(),
                "#2171b5".to_owned(),
                "#6baed6".to_owned(),
                "#f7f7f7".to_owned(),
                "#ef8a62".to_owned(),
            ],
            area_metrics_km2: vec![
                "flooded_area_km2".to_owned(),
                "permanent_water_excluded_km2".to_owned(),
            ],
            swipe_layers: Some(("pre_db".to_owned(), "post_db".to_owned())),
        },
        guardrails,
        provenance: ScientificProvenance {
            methodology: "Pre/post Sentinel-1 IW GRD linear-power backscatter ratio with JRC Global Surface Water baseline exclusion and Copernicus DEM slope constraint.".to_owned(),
            cloud_mask_note: "C-band SAR is all-weather; temporal compositing and speckle filtering are performed strictly in linear power before converting back to dB.".to_owned(),
            calibration_note: "Sentinel-1 GRD sigma0 in dB is converted via 10^(dB/10) prior to spatial/temporal averaging; never average decibels directly.".to_owned(),
            references: vec![
                "UN-SPIDER Recommended Practice: Radar-based Flood Mapping".to_owned(),
                "Pekel et al. (2016) JRC Global Surface Water".to_owned(),
            ],
            plan_sha256: String::new(),
        },
    })
}

fn plan_wildfire_severity(
    req: &RecipeRequest,
    bbox: [f64; 4],
    crs: String,
) -> Result<RecipeExecutionPlan, String> {
    let sensor = OpticalSensor::from_asset_id(req.asset_id.as_deref())?;
    let (pre_win, pre_s, pre_e) = validate_window(
        "pre_fire",
        req.pre_start_date.as_deref(),
        req.pre_end_date.as_deref(),
        "pre_start_date",
        "pre_end_date",
    )?;
    let (post_win, post_s, _post_e) = validate_window(
        "post_fire",
        req.post_start_date.as_deref(),
        req.post_end_date.as_deref(),
        "post_start_date",
        "post_end_date",
    )?;
    if pre_e > post_s {
        return Err(format!(
            "RECIPE_OVERLAPPING_PRE_POST_WINDOWS: pre_end_date ({}) must be on or before post_start_date ({})",
            pre_win.end_date, post_win.start_date
        ));
    }

    let default_scale = match sensor {
        OpticalSensor::Sentinel2SrHarmonized => 20.0,
        OpticalSensor::Landsat8C2L2 | OpticalSensor::Landsat9C2L2 => 30.0,
    };
    let scale_m = validate_scale(req.scale_m, default_scale, sensor.native_scale_m())?;
    let max_cloud_pct = validate_max_cloud(req.max_cloud_pct, 25.0)?;
    let use_rdnbr = req.use_rdnbr.unwrap_or(false);
    let (cloud_policy, aux_assets, qa_bands) =
        sensor.resolve_cloud_mask_policy(req.cloud_mask_mode.as_deref())?;
    sensor.validate_date_after_launch(
        pre_s,
        &pre_win.start_date,
        "pre_start_date",
        &cloud_policy,
    )?;
    sensor.validate_date_after_launch(
        post_s,
        &post_win.start_date,
        "post_start_date",
        &cloud_policy,
    )?;

    let (_, _, _, nir, _, swir2) = sensor.bands();
    let mut required_bands = vec![nir.to_owned(), swir2.to_owned()];
    for b in &qa_bands {
        push_unique_bands(&mut required_bands, &[b.as_str()]);
    }

    let guardrails = compute_guardrails(bbox, scale_m, &crs);
    let primary_band = if use_rdnbr { "RdNBR" } else { "dNBR" };

    // Use Miller & Thode (2007) thresholds for RdNBR; USGS Key & Benson (2006) for dNBR.
    let (
        thresholds,
        threshold_list,
        class_labels,
        vis_min,
        vis_max,
        palette,
        area_metrics_km2,
        step4_desc,
    ) = if use_rdnbr {
        (
                vec![
                    SeverityThresholdClass {
                        class_id: 0,
                        label: "Unburned".to_owned(),
                        min_inclusive: Some(-5.0),
                        max_exclusive: Some(0.069),
                        color_hex: "#1a9850".to_owned(),
                    },
                    SeverityThresholdClass {
                        class_id: 1,
                        label: "Low".to_owned(),
                        min_inclusive: Some(0.069),
                        max_exclusive: Some(0.316),
                        color_hex: "#d9ef8b".to_owned(),
                    },
                    SeverityThresholdClass {
                        class_id: 2,
                        label: "Moderate".to_owned(),
                        min_inclusive: Some(0.316),
                        max_exclusive: Some(0.641),
                        color_hex: "#f46d43".to_owned(),
                    },
                    SeverityThresholdClass {
                        class_id: 3,
                        label: "High".to_owned(),
                        min_inclusive: Some(0.641),
                        max_exclusive: Some(5.0),
                        color_hex: "#a50026".to_owned(),
                    },
                ],
                serde_json::json!([0.069, 0.316, 0.641]),
                serde_json::json!(["Unburned", "Low", "Moderate", "High"]),
                -0.2,
                1.2,
                vec![
                    "#1a9850".to_owned(),
                    "#d9ef8b".to_owned(),
                    "#f46d43".to_owned(),
                    "#a50026".to_owned(),
                ],
                vec![
                    "unburned_km2".to_owned(),
                    "low_severity_km2".to_owned(),
                    "moderate_severity_km2".to_owned(),
                    "high_severity_km2".to_owned(),
                    "total_burned_km2".to_owned(),
                ],
                "Classify RdNBR into Miller & Thode (2007) 4-level burn severity classes (masking invalid pixels) and compute per-class area in km2 using pixelArea().".to_owned(),
            )
    } else {
        (
                vec![
                    SeverityThresholdClass {
                        class_id: 0,
                        label: "Unburned".to_owned(),
                        min_inclusive: Some(-2.0),
                        max_exclusive: Some(0.10),
                        color_hex: "#1a9850".to_owned(),
                    },
                    SeverityThresholdClass {
                        class_id: 1,
                        label: "Low".to_owned(),
                        min_inclusive: Some(0.10),
                        max_exclusive: Some(0.27),
                        color_hex: "#d9ef8b".to_owned(),
                    },
                    SeverityThresholdClass {
                        class_id: 2,
                        label: "Moderate-Low".to_owned(),
                        min_inclusive: Some(0.27),
                        max_exclusive: Some(0.44),
                        color_hex: "#fee08b".to_owned(),
                    },
                    SeverityThresholdClass {
                        class_id: 3,
                        label: "Moderate-High".to_owned(),
                        min_inclusive: Some(0.44),
                        max_exclusive: Some(0.66),
                        color_hex: "#f46d43".to_owned(),
                    },
                    SeverityThresholdClass {
                        class_id: 4,
                        label: "High".to_owned(),
                        min_inclusive: Some(0.66),
                        max_exclusive: Some(2.0),
                        color_hex: "#a50026".to_owned(),
                    },
                ],
                serde_json::json!([0.10, 0.27, 0.44, 0.66]),
                serde_json::json!(["Unburned", "Low", "Moderate-Low", "Moderate-High", "High"]),
                -0.1,
                0.9,
                vec![
                    "#1a9850".to_owned(),
                    "#d9ef8b".to_owned(),
                    "#fee08b".to_owned(),
                    "#f46d43".to_owned(),
                    "#a50026".to_owned(),
                ],
                vec![
                    "unburned_km2".to_owned(),
                    "low_severity_km2".to_owned(),
                    "moderate_low_severity_km2".to_owned(),
                    "moderate_high_severity_km2".to_owned(),
                    "high_severity_km2".to_owned(),
                    "total_burned_km2".to_owned(),
                ],
                "Classify dNBR into USGS Key & Benson (2006) 5-level burn severity classes (masking invalid pixels) and compute per-class area in km2 using pixelArea().".to_owned(),
            )
    };

    let steps = vec![
        RecipeStepSpec {
            step_index: 1,
            op: "optical_cloud_masked_composite".to_owned(),
            inputs: vec![format!("{}:pre_fire", sensor.asset_id())],
            output: "pre_nbr".to_owned(),
            parameters: serde_json::json!({
                "nir": nir,
                "swir2": swir2,
                "cloud_mask": cloud_policy.as_str(),
                "max_cloud_pct": max_cloud_pct,
                "index": "NBR"
            }),
            description: "Build cloud-masked, physically calibrated pre-fire NBR = (NIR - SWIR2) / (NIR + SWIR2) median composite.".to_owned(),
        },
        RecipeStepSpec {
            step_index: 2,
            op: "optical_cloud_masked_composite".to_owned(),
            inputs: vec![format!("{}:post_fire", sensor.asset_id())],
            output: "post_nbr".to_owned(),
            parameters: serde_json::json!({
                "nir": nir,
                "swir2": swir2,
                "cloud_mask": cloud_policy.as_str(),
                "max_cloud_pct": max_cloud_pct,
                "index": "NBR"
            }),
            description: "Build cloud-masked, physically calibrated post-fire NBR = (NIR - SWIR2) / (NIR + SWIR2) median composite.".to_owned(),
        },
        RecipeStepSpec {
            step_index: 3,
            op: "compute_dnbr_and_rdnbr".to_owned(),
            inputs: vec!["pre_nbr".to_owned(), "post_nbr".to_owned()],
            output: primary_band.to_owned(),
            parameters: serde_json::json!({
                "dnbr_formula": "pre_nbr - post_nbr",
                "rdnbr_formula": "(pre_nbr - post_nbr) / sqrt(max(abs(pre_nbr), 0.001))",
                "primary": primary_band
            }),
            description: "Compute differenced NBR (dNBR) and relative dNBR (RdNBR) with denominator floor to avoid division by zero.".to_owned(),
        },
        RecipeStepSpec {
            step_index: 4,
            op: if use_rdnbr {
                "rdnbr_burn_severity_classify_and_area".to_owned()
            } else {
                "usgs_burn_severity_classify_and_area".to_owned()
            },
            inputs: vec![primary_band.to_owned()],
            output: "severity_class".to_owned(),
            parameters: serde_json::json!({
                "metric": primary_band,
                "use_rdnbr": use_rdnbr,
                "thresholds": threshold_list,
                "classes": class_labels
            }),
            description: step4_desc,
        },
    ];

    let title = if use_rdnbr {
        "Wildfire Burn Severity (RdNBR, Miller & Thode 4-Class)".to_owned()
    } else {
        "Wildfire Burn Severity (dNBR, USGS 5-Class)".to_owned()
    };

    Ok(RecipeExecutionPlan {
        recipe_id: format!(
            "wildfire_severity_{}_v1",
            primary_band.to_ascii_lowercase()
        ),
        recipe_kind: RecipeKind::WildfireSeverity,
        title,
        primary_asset_id: sensor.asset_id().to_owned(),
        auxiliary_assets: aux_assets,
        bbox,
        crs,
        scale_m,
        native_scale_m: sensor.native_scale_m(),
        max_cloud_pct: Some(max_cloud_pct),
        cloud_mask_policy: cloud_policy,
        calibration: sensor.calibration(),
        required_bands,
        date_windows: vec![pre_win, post_win],
        steps,
        thresholds,
        outputs: RecipeOutputSpec {
            primary_band: primary_band.to_owned(),
            unit: primary_band.to_owned(),
            vis_min,
            vis_max,
            palette,
            area_metrics_km2,
            swipe_layers: Some(("pre_nbr".to_owned(), "post_nbr".to_owned())),
        },
        guardrails,
        provenance: ScientificProvenance {
            methodology: if use_rdnbr {
                "Pre/post Relative differenced Normalized Burn Ratio (RdNBR) classified with Miller & Thode (2007) thresholds (0.069, 0.316, 0.641) on valid unmasked pixels.".to_owned()
            } else {
                "Pre/post differenced Normalized Burn Ratio (dNBR) classified with USGS Key & Benson (2006) burn severity thresholds (0.10, 0.27, 0.44, 0.66) on valid unmasked pixels.".to_owned()
            },
            cloud_mask_note: "Per-pixel optical cloud/shadow masking applied before temporal median compositing; invalid pixels remain masked out of class area totals.".to_owned(),
            calibration_note: sensor.calibration().formula,
            references: vec![
                "Key & Benson (2006) Landscape Assessment (LA) — USGS FIREMON".to_owned(),
                "Miller & Thode (2007) Quantifying burn severity in a heterogeneous landscape (RdNBR)".to_owned(),
            ],
            plan_sha256: String::new(),
        },
    })
}

fn plan_urban_expansion(
    req: &RecipeRequest,
    bbox: [f64; 4],
    crs: String,
) -> Result<RecipeExecutionPlan, String> {
    let sensor = OpticalSensor::from_asset_id(req.asset_id.as_deref())?;
    let (pre_win, pre_s, pre_e) = validate_window(
        "pre_period",
        req.pre_start_date.as_deref(),
        req.pre_end_date.as_deref(),
        "pre_start_date",
        "pre_end_date",
    )?;
    let (post_win, post_s, _post_e) = validate_window(
        "post_period",
        req.post_start_date.as_deref(),
        req.post_end_date.as_deref(),
        "post_start_date",
        "post_end_date",
    )?;
    if pre_e > post_s {
        return Err(format!(
            "RECIPE_OVERLAPPING_PRE_POST_WINDOWS: pre_end_date ({}) must be on or before post_start_date ({})",
            pre_win.end_date, post_win.start_date
        ));
    }

    let default_scale = match sensor {
        OpticalSensor::Sentinel2SrHarmonized => 20.0,
        OpticalSensor::Landsat8C2L2 | OpticalSensor::Landsat9C2L2 => 30.0,
    };
    let scale_m = validate_scale(req.scale_m, default_scale, sensor.native_scale_m())?;
    let max_cloud_pct = validate_max_cloud(req.max_cloud_pct, 25.0)?;
    let ndbi_thresh = validate_bounded_f64(req.ndbi_threshold, 0.0, -0.5, 0.5, "ndbi_threshold")?;
    let ndbi_delta_thresh = validate_bounded_f64(
        req.ndbi_delta_threshold,
        0.10,
        0.01,
        0.60,
        "ndbi_delta_threshold",
    )?;
    let (cloud_policy, aux_assets, qa_bands) =
        sensor.resolve_cloud_mask_policy(req.cloud_mask_mode.as_deref())?;
    sensor.validate_date_after_launch(
        pre_s,
        &pre_win.start_date,
        "pre_start_date",
        &cloud_policy,
    )?;
    sensor.validate_date_after_launch(
        post_s,
        &post_win.start_date,
        "post_start_date",
        &cloud_policy,
    )?;

    let (_, _, red, nir, swir1, _) = sensor.bands();
    let mut required_bands = vec![swir1.to_owned(), nir.to_owned(), red.to_owned()];
    for b in &qa_bands {
        push_unique_bands(&mut required_bands, &[b.as_str()]);
    }

    let guardrails = compute_guardrails(bbox, scale_m, &crs);
    let steps = vec![
        RecipeStepSpec {
            step_index: 1,
            op: "compute_ndbi_and_ndvi_composite".to_owned(),
            inputs: vec![format!("{}:pre_period", sensor.asset_id())],
            output: "pre_builtup".to_owned(),
            parameters: serde_json::json!({
                "swir1": swir1,
                "nir": nir,
                "red": red,
                "ndbi_gt": ndbi_thresh,
                "ndvi_lt": 0.25
            }),
            description: "Compute cloud-masked pre-period NDBI = (SWIR1 - NIR)/(SWIR1 + NIR) and built-up mask (NDBI > threshold and NDVI < 0.25).".to_owned(),
        },
        RecipeStepSpec {
            step_index: 2,
            op: "compute_ndbi_and_ndvi_composite".to_owned(),
            inputs: vec![format!("{}:post_period", sensor.asset_id())],
            output: "post_builtup".to_owned(),
            parameters: serde_json::json!({
                "swir1": swir1,
                "nir": nir,
                "red": red,
                "ndbi_gt": ndbi_thresh,
                "ndvi_lt": 0.25
            }),
            description: "Compute cloud-masked post-period NDBI and built-up mask.".to_owned(),
        },
        RecipeStepSpec {
            step_index: 3,
            op: "builtup_change_and_expansion_area".to_owned(),
            inputs: vec!["pre_builtup".to_owned(), "post_builtup".to_owned()],
            output: "urban_expansion_mask".to_owned(),
            parameters: serde_json::json!({
                "delta_ndbi_gt": ndbi_delta_thresh
            }),
            description: "Detect new built-up expansion where post_builtup == 1, pre_builtup == 0, and delta_NDBI > threshold; compute net expansion area in km2.".to_owned(),
        },
    ];

    Ok(RecipeExecutionPlan {
        recipe_id: "urban_expansion_ndbi_v1".to_owned(),
        recipe_kind: RecipeKind::UrbanExpansion,
        title: "Multi-Temporal Urban Built-Up Expansion (NDBI)".to_owned(),
        primary_asset_id: sensor.asset_id().to_owned(),
        auxiliary_assets: aux_assets,
        bbox,
        crs,
        scale_m,
        native_scale_m: sensor.native_scale_m(),
        max_cloud_pct: Some(max_cloud_pct),
        cloud_mask_policy: cloud_policy,
        calibration: sensor.calibration(),
        required_bands,
        date_windows: vec![pre_win, post_win],
        steps,
        thresholds: vec![
            SeverityThresholdClass {
                class_id: 1,
                label: "Urban Expansion".to_owned(),
                min_inclusive: Some(ndbi_delta_thresh),
                max_exclusive: None,
                color_hex: "#d7191c".to_owned(),
            },
            SeverityThresholdClass {
                class_id: 0,
                label: "Stable / Non-Built-Up".to_owned(),
                min_inclusive: None,
                max_exclusive: Some(ndbi_delta_thresh),
                color_hex: "#f7f7f7".to_owned(),
            },
        ],
        outputs: RecipeOutputSpec {
            primary_band: "delta_NDBI".to_owned(),
            unit: "delta NDBI".to_owned(),
            vis_min: -0.35,
            vis_max: 0.35,
            palette: vec![
                "#2b83ba".to_owned(),
                "#abdda4".to_owned(),
                "#ffffbf".to_owned(),
                "#fdae61".to_owned(),
                "#d7191c".to_owned(),
            ],
            area_metrics_km2: vec![
                "pre_builtup_km2".to_owned(),
                "post_builtup_km2".to_owned(),
                "net_expansion_km2".to_owned(),
            ],
            swipe_layers: Some(("pre_ndbi".to_owned(), "post_ndbi".to_owned())),
        },
        guardrails,
        provenance: ScientificProvenance {
            methodology: "Multi-temporal Normalized Difference Built-up Index (NDBI) with NDVI vegetation suppression to isolate impervious surface expansion.".to_owned(),
            cloud_mask_note: "Per-pixel optical cloud/shadow masking applied prior to seasonal median compositing.".to_owned(),
            calibration_note: sensor.calibration().formula,
            references: vec![
                "Zha et al. (2003) Use of normalized difference built-up index in automatically mapping urban areas from TM imagery".to_owned(),
            ],
            plan_sha256: String::new(),
        },
    })
}

fn plan_drought_ndvi_anomaly(
    req: &RecipeRequest,
    bbox: [f64; 4],
    crs: String,
) -> Result<RecipeExecutionPlan, String> {
    let sensor = OpticalSensor::from_asset_id(req.asset_id.as_deref())?;
    let (base_win, base_s, base_e) = validate_window(
        "baseline",
        req.baseline_start_date
            .as_deref()
            .or(req.pre_start_date.as_deref()),
        req.baseline_end_date
            .as_deref()
            .or(req.pre_end_date.as_deref()),
        "baseline_start_date",
        "baseline_end_date",
    )?;
    let (target_win, target_s, target_e) = validate_window(
        "target",
        req.start_date.as_deref().or(req.post_start_date.as_deref()),
        req.end_date.as_deref().or(req.post_end_date.as_deref()),
        "start_date",
        "end_date",
    )?;
    let baseline_days = (base_e - base_s).num_days();
    if baseline_days < 365 {
        return Err(format!(
            "RECIPE_BASELINE_TOO_SHORT: drought_ndvi_anomaly baseline must span at least 365 days, got {baseline_days} days"
        ));
    }
    if base_s >= target_s {
        return Err(format!(
            "RECIPE_INVALID_DATE_ORDER: baseline_start_date ({}) must be earlier than target start_date ({})",
            base_win.start_date, target_win.start_date
        ));
    }

    let default_scale = match sensor {
        OpticalSensor::Sentinel2SrHarmonized => 20.0,
        OpticalSensor::Landsat8C2L2 | OpticalSensor::Landsat9C2L2 => 30.0,
    };
    let scale_m = validate_scale(req.scale_m, default_scale, sensor.native_scale_m())?;
    let max_cloud_pct = validate_max_cloud(req.max_cloud_pct, 30.0)?;
    let anomaly_mode = req
        .anomaly_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("zscore")
        .to_ascii_lowercase();
    if anomaly_mode != "zscore" && anomaly_mode != "delta" {
        return Err(format!(
            "RECIPE_INVALID_ANOMALY_MODE: anomaly_mode must be `zscore` or `delta`, got `{anomaly_mode}`"
        ));
    }

    let (cloud_policy, aux_assets, qa_bands) =
        sensor.resolve_cloud_mask_policy(req.cloud_mask_mode.as_deref())?;
    sensor.validate_date_after_launch(
        base_s,
        &base_win.start_date,
        "baseline_start_date",
        &cloud_policy,
    )?;
    sensor.validate_date_after_launch(
        target_s,
        &target_win.start_date,
        "start_date",
        &cloud_policy,
    )?;
    let target_start_doy = chrono::Datelike::ordinal(&target_s);
    let target_end_doy = chrono::Datelike::ordinal(&target_e);
    let base_start_year = chrono::Datelike::year(&base_s);
    let base_end_year = chrono::Datelike::year(&base_e);
    let (_, _, red, nir, _, _) = sensor.bands();
    let mut required_bands = vec![nir.to_owned(), red.to_owned()];
    for b in &qa_bands {
        push_unique_bands(&mut required_bands, &[b.as_str()]);
    }

    let guardrails = compute_guardrails(bbox, scale_m, &crs);
    let (primary_band, unit, vis_min, vis_max, thresholds, formula_desc) =
        if anomaly_mode == "zscore" {
            (
                "NDVI_zscore",
                "z-score (sigma)",
                -2.5,
                2.5,
                vec![
                    SeverityThresholdClass {
                        class_id: 3,
                        label: "Severe Drought".to_owned(),
                        min_inclusive: None,
                        max_exclusive: Some(-1.5),
                        color_hex: "#a50026".to_owned(),
                    },
                    SeverityThresholdClass {
                        class_id: 2,
                        label: "Moderate Drought".to_owned(),
                        min_inclusive: Some(-1.5),
                        max_exclusive: Some(-1.0),
                        color_hex: "#f46d43".to_owned(),
                    },
                    SeverityThresholdClass {
                        class_id: 1,
                        label: "Mild Drought".to_owned(),
                        min_inclusive: Some(-1.0),
                        max_exclusive: Some(-0.5),
                        color_hex: "#fee08b".to_owned(),
                    },
                    SeverityThresholdClass {
                        class_id: 0,
                        label: "Normal / Above Normal".to_owned(),
                        min_inclusive: Some(-0.5),
                        max_exclusive: None,
                        color_hex: "#1a9850".to_owned(),
                    },
                ],
                "(target_ndvi - baseline_mean) / max(baseline_std, 0.01)",
            )
        } else {
            (
                "NDVI_delta",
                "delta NDVI",
                -0.35,
                0.35,
                vec![
                    SeverityThresholdClass {
                        class_id: 2,
                        label: "Severe Negative Anomaly".to_owned(),
                        min_inclusive: None,
                        max_exclusive: Some(-0.15),
                        color_hex: "#a50026".to_owned(),
                    },
                    SeverityThresholdClass {
                        class_id: 1,
                        label: "Moderate Negative Anomaly".to_owned(),
                        min_inclusive: Some(-0.15),
                        max_exclusive: Some(-0.05),
                        color_hex: "#fdae61".to_owned(),
                    },
                    SeverityThresholdClass {
                        class_id: 0,
                        label: "Normal / Positive".to_owned(),
                        min_inclusive: Some(-0.05),
                        max_exclusive: None,
                        color_hex: "#1a9850".to_owned(),
                    },
                ],
                "target_ndvi - baseline_mean",
            )
        };

    let steps = vec![
        RecipeStepSpec {
            step_index: 1,
            op: "compute_baseline_ndvi_stats".to_owned(),
            inputs: vec![format!("{}:baseline", sensor.asset_id())],
            output: "baseline_mean_std".to_owned(),
            parameters: serde_json::json!({
                "nir": nir,
                "red": red,
                "reducers": ["mean", "stdDev"],
                "seasonal_doy_range": [target_start_doy, target_end_doy],
                "baseline_years": [base_start_year, base_end_year],
                "per_year_seasonal_composite": true
            }),
            description: format!(
                "Compute multi-year same-season (DOY {target_start_doy}..={target_end_doy}) cloud-masked annual NDVI composites and inter-annual mean/stdDev across {base_start_year}..={base_end_year}."
            ),
        },
        RecipeStepSpec {
            step_index: 2,
            op: "compute_target_ndvi".to_owned(),
            inputs: vec![format!("{}:target", sensor.asset_id())],
            output: "target_ndvi".to_owned(),
            parameters: serde_json::json!({
                "nir": nir,
                "red": red,
                "reducer": "median"
            }),
            description: "Compute cloud-masked median NDVI for the target monitoring window.".to_owned(),
        },
        RecipeStepSpec {
            step_index: 3,
            op: "compute_ndvi_anomaly".to_owned(),
            inputs: vec!["target_ndvi".to_owned(), "baseline_mean_std".to_owned()],
            output: primary_band.to_owned(),
            parameters: serde_json::json!({
                "mode": anomaly_mode,
                "formula": formula_desc,
                "severe_lt": if anomaly_mode == "zscore" { -1.5 } else { -0.15 },
                "moderate_lt": if anomaly_mode == "zscore" { -1.0 } else { -0.05 },
                "mild_lt": if anomaly_mode == "zscore" { serde_json::json!(-0.5) } else { serde_json::Value::Null }
            }),
            description: format!("Compute drought vegetation anomaly via `{formula_desc}` and summarize severe, moderate, and total drought-affected area in km2."),
        },
    ];

    Ok(RecipeExecutionPlan {
        recipe_id: format!("drought_ndvi_anomaly_{anomaly_mode}_v1"),
        recipe_kind: RecipeKind::DroughtNdviAnomaly,
        title: format!("Drought Vegetation NDVI Anomaly ({anomaly_mode})"),
        primary_asset_id: sensor.asset_id().to_owned(),
        auxiliary_assets: aux_assets,
        bbox,
        crs,
        scale_m,
        native_scale_m: sensor.native_scale_m(),
        max_cloud_pct: Some(max_cloud_pct),
        cloud_mask_policy: cloud_policy,
        calibration: sensor.calibration(),
        required_bands,
        date_windows: vec![base_win, target_win],
        steps,
        thresholds,
        outputs: RecipeOutputSpec {
            primary_band: primary_band.to_owned(),
            unit: unit.to_owned(),
            vis_min,
            vis_max,
            palette: vec![
                "#a50026".to_owned(),
                "#f46d43".to_owned(),
                "#fee08b".to_owned(),
                "#ffffbf".to_owned(),
                "#a6d96a".to_owned(),
                "#1a9850".to_owned(),
            ],
            area_metrics_km2: vec![
                "severe_drought_km2".to_owned(),
                "moderate_drought_km2".to_owned(),
                "total_drought_affected_km2".to_owned(),
            ],
            swipe_layers: Some(("baseline_mean".to_owned(), "target_ndvi".to_owned())),
        },
        guardrails,
        provenance: ScientificProvenance {
            methodology: format!("Target-window NDVI compared against multi-year baseline NDVI ({formula_desc})."),
            cloud_mask_note: "Per-pixel optical cloud/shadow masking applied consistently across baseline and target windows.".to_owned(),
            calibration_note: sensor.calibration().formula,
            references: vec![
                "Peters et al. (2002) Drought monitoring with NDVI-based Standardized Vegetation Index".to_owned(),
            ],
            plan_sha256: String::new(),
        },
    })
}

fn build_monthly_windows(s_dt: NaiveDate, e_dt: NaiveDate) -> Vec<DateWindow> {
    let span_days = (e_dt - s_dt).num_days();
    let count = ((span_days as f64) / 30.0).ceil().clamp(2.0, 12.0) as usize;
    let stride = (span_days / (count as i64)).max(1);
    let mut windows = Vec::with_capacity(count);
    for i in 0..count {
        let ws = s_dt + chrono::Duration::days((i as i64) * stride);
        let we = if i + 1 == count {
            e_dt
        } else {
            (s_dt + chrono::Duration::days(((i + 1) as i64) * stride)).min(e_dt)
        };
        if ws < we {
            windows.push(DateWindow {
                label: format!("window_{:02}", i + 1),
                start_date: ws.format("%Y-%m-%d").to_string(),
                end_date: we.format("%Y-%m-%d").to_string(),
            });
        }
    }
    windows
}

fn plan_crop_phenology_composite(
    req: &RecipeRequest,
    bbox: [f64; 4],
    crs: String,
) -> Result<RecipeExecutionPlan, String> {
    let sensor = OpticalSensor::from_asset_id(req.asset_id.as_deref())?;
    let (_full_win, s_dt, e_dt) = validate_window(
        "growing_season",
        req.start_date.as_deref().or(req.pre_start_date.as_deref()),
        req.end_date.as_deref().or(req.post_end_date.as_deref()),
        "start_date",
        "end_date",
    )?;
    let span_days = (e_dt - s_dt).num_days();
    if span_days < 60 {
        return Err(format!(
            "RECIPE_SEASON_TOO_SHORT: crop_phenology_composite requires at least 60 days to build multi-month windows, got {span_days} days"
        ));
    }
    if span_days > 366 {
        return Err(format!(
            "RECIPE_SEASON_TOO_LONG: crop_phenology_composite single-season window must be <= 366 days, got {span_days} days"
        ));
    }

    let scale_m = validate_scale(
        req.scale_m,
        sensor.native_scale_m(),
        sensor.native_scale_m(),
    )?;
    let max_cloud_pct = validate_max_cloud(req.max_cloud_pct, 30.0)?;
    let index_name = req
        .phenology_index
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("NDVI")
        .to_ascii_uppercase();
    if index_name != "NDVI" && index_name != "EVI" {
        return Err(format!(
            "RECIPE_INVALID_PHENOLOGY_INDEX: phenology_index must be NDVI or EVI, got `{index_name}`"
        ));
    }

    let (cloud_policy, aux_assets, qa_bands) =
        sensor.resolve_cloud_mask_policy(req.cloud_mask_mode.as_deref())?;
    sensor.validate_date_after_launch(
        s_dt,
        &s_dt.format("%Y-%m-%d").to_string(),
        "start_date",
        &cloud_policy,
    )?;
    let (blue, _, red, nir, _, _) = sensor.bands();
    let mut required_bands = if index_name == "EVI" {
        vec![nir.to_owned(), red.to_owned(), blue.to_owned()]
    } else {
        vec![nir.to_owned(), red.to_owned()]
    };
    for b in &qa_bands {
        push_unique_bands(&mut required_bands, &[b.as_str()]);
    }

    let monthly_windows = build_monthly_windows(s_dt, e_dt);
    let guardrails = compute_guardrails(bbox, scale_m, &crs);
    let formula = if index_name == "EVI" {
        "2.5 * (NIR - RED) / (NIR + 6.0 * RED - 7.5 * BLUE + 1.0)"
    } else {
        "(NIR - RED) / (NIR + RED)"
    };

    let steps = vec![
        RecipeStepSpec {
            step_index: 1,
            op: "monthly_greenness_composites".to_owned(),
            inputs: vec![sensor.asset_id().to_owned()],
            output: "monthly_stack".to_owned(),
            parameters: serde_json::json!({
                "index": index_name,
                "formula": formula,
                "window_count": monthly_windows.len(),
                "cloud_mask": cloud_policy.as_str()
            }),
            description: format!("Generate {} monthly cloud-masked median {} composites across the growing season.", monthly_windows.len(), index_name),
        },
        RecipeStepSpec {
            step_index: 2,
            op: "seasonal_phenology_metrics".to_owned(),
            inputs: vec!["monthly_stack".to_owned()],
            output: format!("peak_{}", index_name),
            parameters: serde_json::json!({
                "metrics": ["peak_greenness", "seasonal_mean", "seasonal_amplitude"],
                "active_cropland_threshold": if index_name == "EVI" { 0.35 } else { 0.45 }
            }),
            description: "Aggregate monthly composites into seasonal peak greenness, amplitude (max - min), and active cropland area (km2).".to_owned(),
        },
    ];

    Ok(RecipeExecutionPlan {
        recipe_id: format!(
            "crop_phenology_{}_v1",
            index_name.to_ascii_lowercase()
        ),
        recipe_kind: RecipeKind::CropPhenologyComposite,
        title: format!("Multi-Month Crop Phenology Composite ({index_name})"),
        primary_asset_id: sensor.asset_id().to_owned(),
        auxiliary_assets: aux_assets,
        bbox,
        crs,
        scale_m,
        native_scale_m: sensor.native_scale_m(),
        max_cloud_pct: Some(max_cloud_pct),
        cloud_mask_policy: cloud_policy,
        calibration: sensor.calibration(),
        required_bands,
        date_windows: monthly_windows,
        steps,
        thresholds: vec![
            SeverityThresholdClass {
                class_id: 2,
                label: "High Vigour Crop".to_owned(),
                min_inclusive: Some(if index_name == "EVI" { 0.45 } else { 0.60 }),
                max_exclusive: None,
                color_hex: "#006837".to_owned(),
            },
            SeverityThresholdClass {
                class_id: 1,
                label: "Active Vegetation".to_owned(),
                min_inclusive: Some(if index_name == "EVI" { 0.25 } else { 0.35 }),
                max_exclusive: Some(if index_name == "EVI" { 0.45 } else { 0.60 }),
                color_hex: "#a6d96a".to_owned(),
            },
            SeverityThresholdClass {
                class_id: 0,
                label: "Low / Bare".to_owned(),
                min_inclusive: None,
                max_exclusive: Some(if index_name == "EVI" { 0.25 } else { 0.35 }),
                color_hex: "#fdae61".to_owned(),
            },
        ],
        outputs: RecipeOutputSpec {
            primary_band: format!("peak_{index_name}"),
            unit: index_name.clone(),
            vis_min: 0.0,
            vis_max: if index_name == "EVI" { 0.80 } else { 0.90 },
            palette: vec![
                "#d73027".to_owned(),
                "#fdae61".to_owned(),
                "#ffffbf".to_owned(),
                "#a6d96a".to_owned(),
                "#1a9850".to_owned(),
                "#006837".to_owned(),
            ],
            area_metrics_km2: vec![
                "active_cropland_km2".to_owned(),
                "high_vigour_crop_km2".to_owned(),
            ],
            swipe_layers: None,
        },
        guardrails,
        provenance: ScientificProvenance {
            methodology: format!("Multi-month seasonal {index_name} median compositing and peak/amplitude greenness extraction."),
            cloud_mask_note: "Per-pixel optical cloud/shadow masking applied to every monthly window.".to_owned(),
            calibration_note: sensor.calibration().formula,
            references: vec![
                "Huete et al. (2002) Overview of the radiometric and biophysical performance of the MODIS vegetation indices (EVI/NDVI)".to_owned(),
            ],
            plan_sha256: String::new(),
        },
    })
}

fn plan_surface_water_change(
    req: &RecipeRequest,
    bbox: [f64; 4],
    crs: String,
) -> Result<RecipeExecutionPlan, String> {
    let sensor = OpticalSensor::from_asset_id(req.asset_id.as_deref())?;
    let (pre_win, pre_s, pre_e) = validate_window(
        "pre_period",
        req.pre_start_date.as_deref(),
        req.pre_end_date.as_deref(),
        "pre_start_date",
        "pre_end_date",
    )?;
    let (post_win, post_s, _post_e) = validate_window(
        "post_period",
        req.post_start_date.as_deref(),
        req.post_end_date.as_deref(),
        "post_start_date",
        "post_end_date",
    )?;
    if pre_e > post_s {
        return Err(format!(
            "RECIPE_OVERLAPPING_PRE_POST_WINDOWS: pre_end_date ({}) must be on or before post_start_date ({})",
            pre_win.end_date, post_win.start_date
        ));
    }

    let water_index = req
        .water_index
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("MNDWI")
        .to_ascii_uppercase();
    if water_index != "MNDWI" && water_index != "NDWI" {
        return Err(format!(
            "RECIPE_INVALID_WATER_INDEX: water_index must be MNDWI or NDWI, got `{water_index}`"
        ));
    }

    let default_scale = match (sensor, water_index.as_str()) {
        (OpticalSensor::Sentinel2SrHarmonized, "MNDWI") => 20.0,
        (OpticalSensor::Sentinel2SrHarmonized, _) => 10.0,
        (OpticalSensor::Landsat8C2L2 | OpticalSensor::Landsat9C2L2, _) => 30.0,
    };
    let scale_m = validate_scale(req.scale_m, default_scale, sensor.native_scale_m())?;
    let max_cloud_pct = validate_max_cloud(req.max_cloud_pct, 25.0)?;
    let water_thresh =
        validate_bounded_f64(req.water_threshold, 0.0, -0.3, 0.5, "water_threshold")?;

    let (cloud_policy, mut aux_assets, qa_bands) =
        sensor.resolve_cloud_mask_policy(req.cloud_mask_mode.as_deref())?;
    sensor.validate_date_after_launch(
        pre_s,
        &pre_win.start_date,
        "pre_start_date",
        &cloud_policy,
    )?;
    sensor.validate_date_after_launch(
        post_s,
        &post_win.start_date,
        "post_start_date",
        &cloud_policy,
    )?;
    aux_assets.push(AuxiliaryAssetSpec {
        alias: "dem".to_owned(),
        asset_id: "COPERNICUS/DEM/GLO30".to_owned(),
        purpose: "Terrain slope mask (slope < 15 deg) to suppress hill-shadow false positives"
            .to_owned(),
        bands: vec!["DEM".to_owned()],
    });

    let (_, green, _, nir, swir1, _) = sensor.bands();
    let second_band = if water_index == "MNDWI" { swir1 } else { nir };
    let mut required_bands = vec![green.to_owned(), second_band.to_owned()];
    for b in &qa_bands {
        push_unique_bands(&mut required_bands, &[b.as_str()]);
    }

    let guardrails = compute_guardrails(bbox, scale_m, &crs);
    let steps = vec![
        RecipeStepSpec {
            step_index: 1,
            op: "compute_water_index_composite".to_owned(),
            inputs: vec![format!("{}:pre_period", sensor.asset_id())],
            output: "pre_water_mask".to_owned(),
            parameters: serde_json::json!({
                "index": water_index,
                "band_a": green,
                "band_b": second_band,
                "threshold_gt": water_thresh,
                "slope_lt_deg": 15.0
            }),
            description: format!("Compute pre-period cloud-masked {water_index} and binary surface water mask (> {water_thresh})."),
        },
        RecipeStepSpec {
            step_index: 2,
            op: "compute_water_index_composite".to_owned(),
            inputs: vec![format!("{}:post_period", sensor.asset_id())],
            output: "post_water_mask".to_owned(),
            parameters: serde_json::json!({
                "index": water_index,
                "band_a": green,
                "band_b": second_band,
                "threshold_gt": water_thresh,
                "slope_lt_deg": 15.0
            }),
            description: format!("Compute post-period cloud-masked {water_index} and binary surface water mask (> {water_thresh})."),
        },
        RecipeStepSpec {
            step_index: 3,
            op: "classify_water_gain_loss_area".to_owned(),
            inputs: vec!["pre_water_mask".to_owned(), "post_water_mask".to_owned()],
            output: "water_change_class".to_owned(),
            parameters: serde_json::json!({
                "classes": { "1": "persistent_water", "2": "water_gain", "3": "water_loss" }
            }),
            description: "Classify persistent water, water gain, and water loss pixels and compute area breakdown in km2.".to_owned(),
        },
    ];

    Ok(RecipeExecutionPlan {
        recipe_id: format!(
            "surface_water_change_{}_v1",
            water_index.to_ascii_lowercase()
        ),
        recipe_kind: RecipeKind::SurfaceWaterChange,
        title: format!("Pre/Post Surface Water Gain & Loss ({water_index})"),
        primary_asset_id: sensor.asset_id().to_owned(),
        auxiliary_assets: aux_assets,
        bbox,
        crs,
        scale_m,
        native_scale_m: sensor.native_scale_m(),
        max_cloud_pct: Some(max_cloud_pct),
        cloud_mask_policy: cloud_policy,
        calibration: sensor.calibration(),
        required_bands,
        date_windows: vec![pre_win, post_win],
        steps,
        thresholds: vec![
            SeverityThresholdClass {
                class_id: 1,
                label: "Persistent Water".to_owned(),
                min_inclusive: Some(1.0),
                max_exclusive: Some(2.0),
                color_hex: "#08519c".to_owned(),
            },
            SeverityThresholdClass {
                class_id: 2,
                label: "Water Gain".to_owned(),
                min_inclusive: Some(2.0),
                max_exclusive: Some(3.0),
                color_hex: "#41b6c4".to_owned(),
            },
            SeverityThresholdClass {
                class_id: 3,
                label: "Water Loss".to_owned(),
                min_inclusive: Some(3.0),
                max_exclusive: Some(4.0),
                color_hex: "#e31a1c".to_owned(),
            },
        ],
        outputs: RecipeOutputSpec {
            primary_band: "water_change_class".to_owned(),
            unit: "class (1=persistent, 2=gain, 3=loss)".to_owned(),
            vis_min: 1.0,
            vis_max: 3.0,
            palette: vec![
                "#08519c".to_owned(),
                "#41b6c4".to_owned(),
                "#e31a1c".to_owned(),
            ],
            area_metrics_km2: vec![
                "pre_water_km2".to_owned(),
                "post_water_km2".to_owned(),
                "water_gain_km2".to_owned(),
                "water_loss_km2".to_owned(),
                "net_water_change_km2".to_owned(),
            ],
            swipe_layers: Some((
                format!("pre_{water_index}"),
                format!("post_{water_index}"),
            )),
        },
        guardrails,
        provenance: ScientificProvenance {
            methodology: format!("Pre/post {water_index} thresholding with terrain-slope shadow suppression for surface water gain and loss quantification."),
            cloud_mask_note: "Per-pixel optical cloud/shadow masking applied before pre/post median compositing.".to_owned(),
            calibration_note: sensor.calibration().formula,
            references: vec![
                "Xu (2006) Modification of normalised difference water index (MNDWI) to enhance open water features".to_owned(),
                "McFeeters (1996) The use of the Normalized Difference Water Index (NDWI) in the delineation of open water features".to_owned(),
            ],
            plan_sha256: String::new(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_AOI: [f64; 4] = [117.15, 31.70, 117.45, 31.95];

    #[test]
    fn unit_all_six_recipes_produce_valid_deterministic_plans() {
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
                asset_id: Some("LANDSAT/LC09/C02/T1_L2".into()),
                pre_start_date: Some("2024-06-01".into()),
                pre_end_date: Some("2024-07-15".into()),
                post_start_date: Some("2024-09-01".into()),
                post_end_date: Some("2024-10-15".into()),
                use_rdnbr: Some(true),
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
                anomaly_mode: Some("zscore".into()),
                ..Default::default()
            },
            RecipeRequest {
                recipe: "crop_phenology_composite".into(),
                bbox: TEST_AOI,
                start_date: Some("2025-03-01".into()),
                end_date: Some("2025-10-01".into()),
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

        assert_eq!(requests.len(), RecipeKind::ALL.len());

        for req in &requests {
            let p1 = plan_scientific_recipe(req).expect("valid recipe request must succeed");
            let p2 = plan_scientific_recipe(req).expect("second call must also succeed");
            assert_eq!(p1, p2, "recipe plan must be 100% deterministic");
            assert_eq!(p1.provenance.plan_sha256.len(), 64);
            assert!(!p1.steps.is_empty());
            assert!(!p1.date_windows.is_empty());
            assert!(!p1.required_bands.is_empty());
            assert!(p1.guardrails.planar_non_geodesic_aoi);
            assert!(!p1.guardrails.best_effort);
        }

        // Verify specific scientific details
        let flood = plan_scientific_recipe(&requests[0]).unwrap();
        assert_eq!(flood.primary_asset_id, "COPERNICUS/S1_GRD");
        assert!(flood.calibration.linear_power_conversion);
        assert!(flood
            .auxiliary_assets
            .iter()
            .any(|a| a.asset_id == "JRC/GSW1_4/GlobalSurfaceWater"));

        let fire = plan_scientific_recipe(&requests[1]).unwrap();
        assert_eq!(fire.primary_asset_id, "LANDSAT/LC09/C02/T1_L2");
        assert_eq!(fire.cloud_mask_policy, CloudMaskPolicy::LandsatQaPixel);
        assert_eq!(fire.thresholds.len(), 4);
        assert_eq!(fire.outputs.primary_band, "RdNBR");
        assert!((fire.thresholds[1].min_inclusive.unwrap() - 0.069).abs() < 1e-6);
        assert!((fire.thresholds[2].min_inclusive.unwrap() - 0.316).abs() < 1e-6);
        assert!((fire.thresholds[3].min_inclusive.unwrap() - 0.641).abs() < 1e-6);
        assert!((fire.calibration.scale_factor - 0.0000275).abs() < 1e-12);
        assert!((fire.calibration.offset - (-0.2)).abs() < 1e-12);

        // Verify CS+ does not claim SCL in primary required_bands (P2-1)
        let urban = plan_scientific_recipe(&requests[2]).unwrap();
        assert_eq!(
            urban.cloud_mask_policy,
            CloudMaskPolicy::Sentinel2CloudScorePlus
        );
        assert!(!urban.required_bands.contains(&"SCL".to_owned()));

        // Verify drought baseline records seasonal DOY matching (P1-4)
        let drought = plan_scientific_recipe(&requests[3]).unwrap();
        assert_eq!(
            drought.steps[0].parameters["per_year_seasonal_composite"],
            serde_json::json!(true)
        );
        assert!(drought.steps[0].parameters["seasonal_doy_range"]
            .as_array()
            .is_some_and(|a| a.len() == 2));

        let pheno = plan_scientific_recipe(&requests[4]).unwrap();
        assert!(pheno.date_windows.len() >= 6);
        assert!(pheno.required_bands.contains(&"B2".to_owned()));
        assert!(pheno.required_bands.contains(&"B4".to_owned()));
        assert!(pheno.required_bands.contains(&"B8".to_owned()));
    }

    #[test]
    fn unit_recipes_fail_closed_on_invalid_dates_scales_aoi_and_deprecated_assets() {
        // 1. Inverted pre/post date order
        let bad_dates = RecipeRequest {
            recipe: "flood_mapping".into(),
            bbox: TEST_AOI,
            pre_start_date: Some("2025-07-01".into()),
            pre_end_date: Some("2025-07-20".into()),
            post_start_date: Some("2025-07-10".into()),
            post_end_date: Some("2025-07-25".into()),
            ..Default::default()
        };
        let err = plan_scientific_recipe(&bad_dates).unwrap_err();
        assert!(err.contains("RECIPE_OVERLAPPING_PRE_POST_WINDOWS"), "{err}");

        // 2. Inverted single window
        let inverted_win = RecipeRequest {
            recipe: "surface_water_change".into(),
            bbox: TEST_AOI,
            pre_start_date: Some("2024-09-01".into()),
            pre_end_date: Some("2024-06-01".into()),
            post_start_date: Some("2025-06-01".into()),
            post_end_date: Some("2025-09-01".into()),
            ..Default::default()
        };
        assert!(plan_scientific_recipe(&inverted_win)
            .unwrap_err()
            .contains("RECIPE_INVALID_DATE_ORDER"));

        // 3. Invalid AOI (inverted or oversized)
        let bad_aoi = RecipeRequest {
            recipe: "urban_expansion".into(),
            bbox: [118.0, 32.0, 117.0, 31.0],
            pre_start_date: Some("2020-05-01".into()),
            pre_end_date: Some("2020-09-01".into()),
            post_start_date: Some("2025-05-01".into()),
            post_end_date: Some("2025-09-01".into()),
            ..Default::default()
        };
        assert!(plan_scientific_recipe(&bad_aoi)
            .unwrap_err()
            .contains("RECIPE_INVALID_BBOX"));

        let huge_aoi = RecipeRequest {
            recipe: "urban_expansion".into(),
            bbox: [90.0, 15.0, 125.0, 45.0],
            pre_start_date: Some("2020-05-01".into()),
            pre_end_date: Some("2020-09-01".into()),
            post_start_date: Some("2025-05-01".into()),
            post_end_date: Some("2025-09-01".into()),
            ..Default::default()
        };
        assert!(plan_scientific_recipe(&huge_aoi)
            .unwrap_err()
            .contains("RECIPE_AOI_TOO_LARGE"));

        // 4. Out-of-bounds scale (negative, sub-native, or >5000m)
        let bad_scale = RecipeRequest {
            recipe: "wildfire_severity".into(),
            bbox: TEST_AOI,
            asset_id: Some("LANDSAT/LC08/C02/T1_L2".into()),
            pre_start_date: Some("2024-05-01".into()),
            pre_end_date: Some("2024-06-01".into()),
            post_start_date: Some("2024-07-01".into()),
            post_end_date: Some("2024-08-01".into()),
            scale_m: Some(5.0),
            ..Default::default()
        };
        assert!(plan_scientific_recipe(&bad_scale)
            .unwrap_err()
            .contains("RECIPE_SCALE_OUT_OF_BOUNDS"));

        // 5. Deprecated Sentinel-2 dataset rejected fail-closed
        let deprecated_s2 = RecipeRequest {
            recipe: "urban_expansion".into(),
            bbox: TEST_AOI,
            asset_id: Some("COPERNICUS/S2_SR".into()),
            pre_start_date: Some("2020-05-01".into()),
            pre_end_date: Some("2020-09-01".into()),
            post_start_date: Some("2025-05-01".into()),
            post_end_date: Some("2025-09-01".into()),
            ..Default::default()
        };
        assert!(plan_scientific_recipe(&deprecated_s2)
            .unwrap_err()
            .contains("RECIPE_DEPRECATED_DATASET"));

        // 6. Baseline too short for drought anomaly
        let short_baseline = RecipeRequest {
            recipe: "drought_ndvi_anomaly".into(),
            bbox: TEST_AOI,
            baseline_start_date: Some("2023-06-01".into()),
            baseline_end_date: Some("2023-09-01".into()),
            start_date: Some("2024-06-01".into()),
            end_date: Some("2024-08-31".into()),
            ..Default::default()
        };
        assert!(plan_scientific_recipe(&short_baseline)
            .unwrap_err()
            .contains("RECIPE_BASELINE_TOO_SHORT"));

        // 7. Invalid SAR polarization (HH rejected for land flood mapping)
        let bad_pol = RecipeRequest {
            recipe: "flood_mapping".into(),
            bbox: TEST_AOI,
            pre_start_date: Some("2025-05-01".into()),
            pre_end_date: Some("2025-06-01".into()),
            post_start_date: Some("2025-07-01".into()),
            post_end_date: Some("2025-07-15".into()),
            sar_polarization: Some("HH".into()),
            ..Default::default()
        };
        assert!(plan_scientific_recipe(&bad_pol)
            .unwrap_err()
            .contains("RECIPE_INVALID_SAR_POLARIZATION"));

        // 8. Pre-launch mission dates rejected per sensor (P2-2)
        for (recipe, asset, ps, pe, qs, qe) in [
            (
                "flood_mapping",
                "COPERNICUS/S1_GRD",
                "2010-05-01",
                "2010-06-01",
                "2010-07-01",
                "2010-07-15",
            ),
            (
                "urban_expansion",
                "COPERNICUS/S2_SR_HARMONIZED",
                "2015-01-01",
                "2015-06-01",
                "2018-01-01",
                "2018-06-01",
            ),
            (
                "wildfire_severity",
                "LANDSAT/LC08/C02/T1_L2",
                "2012-05-01",
                "2012-06-01",
                "2012-07-01",
                "2012-08-01",
            ),
            (
                "wildfire_severity",
                "LANDSAT/LC09/C02/T1_L2",
                "2020-05-01",
                "2020-06-01",
                "2020-07-01",
                "2020-08-01",
            ),
        ] {
            let pre_launch = RecipeRequest {
                recipe: recipe.into(),
                bbox: TEST_AOI,
                asset_id: Some(asset.into()),
                pre_start_date: Some(ps.into()),
                pre_end_date: Some(pe.into()),
                post_start_date: Some(qs.into()),
                post_end_date: Some(qe.into()),
                ..Default::default()
            };
            let err = plan_scientific_recipe(&pre_launch).unwrap_err();
            assert!(
                err.contains("RECIPE_DATE_BEFORE_SENSOR_LAUNCH"),
                "expected pre-launch error for {asset}, got: {err}"
            );
        }
    }
}
