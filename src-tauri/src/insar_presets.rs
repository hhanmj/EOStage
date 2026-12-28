//! Single source of truth (SSOT) for 6 study-area InSAR empirical presets,
//! C-band vs L-band physical adaptations, and strict MintPy `.cfg` whitelist validation.

use serde::{Deserialize, Serialize};

/// C-band Sentinel-1 radar wavelength in meters (~5.547 cm).
pub const C_BAND_WAVELENGTH_M: f64 = 0.055_465_76;
/// L-band NISAR radar wavelength in meters (~23.84 cm).
pub const L_BAND_WAVELENGTH_M: f64 = 0.238_403_5;
/// C-band maximum phase gradient before aliasing requires Pixel Offset Tracking (cm/pixel).
pub const C_BAND_MAX_GRADIENT_CM_PER_PX: f64 = 1.38;
/// L-band maximum phase gradient before aliasing requires Pixel Offset Tracking (cm/pixel).
pub const L_BAND_MAX_GRADIENT_CM_PER_PX: f64 = 5.96;

/// Canonical identifiers for the 6 study-area InSAR empirical presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsarStudyAreaPresetId {
    UrbanSubsidence,
    AlpineVegetatedLandslide,
    MiningLargeGradientCollapse,
    VolcanicDeformation,
    PermafrostSeasonalFreezeThaw,
    EarthquakeCoPostseismic,
}

impl InsarStudyAreaPresetId {
    pub const ALL: [Self; 6] = [
        Self::UrbanSubsidence,
        Self::AlpineVegetatedLandslide,
        Self::MiningLargeGradientCollapse,
        Self::VolcanicDeformation,
        Self::PermafrostSeasonalFreezeThaw,
        Self::EarthquakeCoPostseismic,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::UrbanSubsidence => "urban_subsidence",
            Self::AlpineVegetatedLandslide => "alpine_vegetated_landslide",
            Self::MiningLargeGradientCollapse => "mining_large_gradient_collapse",
            Self::VolcanicDeformation => "volcanic_deformation",
            Self::PermafrostSeasonalFreezeThaw => "permafrost_seasonal_freeze_thaw",
            Self::EarthquakeCoPostseismic => "earthquake_co_postseismic",
        }
    }

    pub fn from_str_id(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "urban_subsidence" => Some(Self::UrbanSubsidence),
            "alpine_vegetated_landslide" => Some(Self::AlpineVegetatedLandslide),
            "mining_large_gradient_collapse" => Some(Self::MiningLargeGradientCollapse),
            "volcanic_deformation" => Some(Self::VolcanicDeformation),
            "permafrost_seasonal_freeze_thaw" => Some(Self::PermafrostSeasonalFreezeThaw),
            "earthquake_co_postseismic" => Some(Self::EarthquakeCoPostseismic),
            _ => None,
        }
    }
}

/// Recommended MintPy time-series inversion parameters for a study-area preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsarMintPyPresetParams {
    pub network_coherence_based: bool,
    pub network_min_coherence: f64,
    pub network_keep_min_span_tree: bool,
    pub network_temp_base_max: Option<f64>,
    pub network_perp_base_max: f64,
    pub network_conn_num_max: Option<u32>,
    pub reference_min_coherence: f64,
    pub unwrap_error_method: String,
    pub unwrap_conn_comp_min_area: f64,
    pub unwrap_error_bridge_pts_radius: u32,
    pub unwrap_error_ramp: String,
    pub inversion_weight_func: String,
    pub inversion_mask_dataset: String,
    pub inversion_mask_threshold: f64,
    pub min_temp_coh: f64,
    pub shadow_mask: bool,
    pub solid_earth_tides: bool,
    pub ionospheric_delay_method: String,
    pub tropo_method: String,
    pub deramp: String,
    pub topographic_residual: bool,
    pub topographic_residual_poly_order: u32,
    pub residual_rms_cutoff: f64,
    pub time_func_polynomial: u32,
    pub time_func_periodic: Option<String>,
    pub prompt_step_func_date: bool,
    pub prompt_time_func_log: bool,
}

/// Recommended ASF HyP3 interferogram generation parameters for a study-area preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsarHyp3PresetParams {
    pub looks: String,
    pub apply_water_mask: bool,
    pub phase_filter_parameter: f64,
}

/// Sensor-band specific adaptations (C-band Sentinel-1 vs L-band NISAR).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsarBandAdaptation {
    pub band: String,
    pub sensor_examples: Vec<String>,
    pub wavelength_m: f64,
    pub max_phase_gradient_cm_per_px: f64,
    pub network_temp_base_max_days: Option<f64>,
    pub network_perp_base_max_m: f64,
    pub unwrap_conn_comp_min_area_40m: f64,
    pub unwrap_conn_comp_min_area_80m: f64,
    pub unwrap_error_ramp: String,
    pub min_temp_coh: f64,
    pub ionospheric_delay_method: String,
    pub notes: String,
}

/// Primary literature or open-source workflow citation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsarPresetCitation {
    pub label: String,
    pub url: String,
}

/// Complete empirical preset specification shared between Rust and TypeScript UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsarEmpiricalPresetSpec {
    pub id: InsarStudyAreaPresetId,
    pub label_zh: String,
    pub label_en: String,
    pub summary: String,
    pub recommended_sop: String,
    pub recommended_sensors: Vec<String>,
    pub typical_regions: Vec<String>,
    pub mintpy: InsarMintPyPresetParams,
    pub hyp3: InsarHyp3PresetParams,
    pub c_band_adaptation: InsarBandAdaptation,
    pub l_band_adaptation: InsarBandAdaptation,
    pub forbidden_configs: Vec<String>,
    pub physics_rationale: String,
    pub citations: Vec<InsarPresetCitation>,
}

/// Whitelist validation input for MintPy `.cfg` string parameters supplied by presets or overrides.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetConfigWhitelistInput {
    pub deramp: Option<String>,
    pub unwrap_error_ramp: Option<String>,
    pub unwrap_error_method: Option<String>,
    pub tropo_method: Option<String>,
    pub step_func_date: Option<String>,
    pub time_func_periodic: Option<String>,
}

fn cite(label: &str, url: &str) -> InsarPresetCitation {
    InsarPresetCitation {
        label: label.to_string(),
        url: url.to_string(),
    }
}

fn vec_str(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

/// Return all 6 study-area empirical presets in canonical display order.
pub fn all_insar_study_area_presets() -> Vec<InsarEmpiricalPresetSpec> {
    InsarStudyAreaPresetId::ALL
        .iter()
        .map(|id| get_insar_study_area_preset(*id))
        .collect()
}

/// Return the empirical preset specification for a single study-area archetype.
pub fn get_insar_study_area_preset(id: InsarStudyAreaPresetId) -> InsarEmpiricalPresetSpec {
    match id {
        InsarStudyAreaPresetId::UrbanSubsidence => InsarEmpiricalPresetSpec {
            id,
            label_zh: "城市/平原地面沉降".to_string(),
            label_en: "Urban & Alluvial Plain Subsidence".to_string(),
            summary: "High-coherence urban basins and alluvial plains with groundwater-driven subsidence and seasonal aquifer rebound.".to_string(),
            recommended_sop: "sop_03_hyp3_mintpy_sbas".to_string(),
            recommended_sensors: vec_str(&[
                "Sentinel-1 IW VV",
                "NISAR L-band GUNW (suburban/farmland)",
            ]),
            typical_regions: vec_str(&[
                "Mexico City",
                "Beijing Plain",
                "San Francisco Bay",
                "Houston",
            ]),
            mintpy: InsarMintPyPresetParams {
                network_coherence_based: true,
                network_min_coherence: 0.65,
                network_keep_min_span_tree: true,
                network_temp_base_max: Some(72.0),
                network_perp_base_max: 200.0,
                network_conn_num_max: None,
                reference_min_coherence: 0.85,
                unwrap_error_method: "bridging+phase_closure".to_string(),
                unwrap_conn_comp_min_area: 2500.0,
                unwrap_error_bridge_pts_radius: 50,
                unwrap_error_ramp: "no".to_string(),
                inversion_weight_func: "var".to_string(),
                inversion_mask_dataset: "no".to_string(),
                inversion_mask_threshold: 0.40,
                min_temp_coh: 0.70,
                shadow_mask: false,
                solid_earth_tides: false,
                ionospheric_delay_method: "no".to_string(),
                tropo_method: "pyaps".to_string(),
                deramp: "linear".to_string(),
                topographic_residual: true,
                topographic_residual_poly_order: 2,
                residual_rms_cutoff: 3.0,
                time_func_polynomial: 1,
                time_func_periodic: Some("1.0".to_string()),
                prompt_step_func_date: false,
                prompt_time_func_log: false,
            },
            hyp3: InsarHyp3PresetParams {
                looks: "10x2".to_string(),
                apply_water_mask: true,
                phase_filter_parameter: 0.50,
            },
            c_band_adaptation: InsarBandAdaptation {
                band: "C-band".to_string(),
                sensor_examples: vec_str(&["Sentinel-1 IW VV"]),
                wavelength_m: C_BAND_WAVELENGTH_M,
                max_phase_gradient_cm_per_px: C_BAND_MAX_GRADIENT_CM_PER_PX,
                network_temp_base_max_days: Some(72.0),
                network_perp_base_max_m: 200.0,
                unwrap_conn_comp_min_area_40m: 2500.0,
                unwrap_conn_comp_min_area_80m: 400.0,
                unwrap_error_ramp: "no".to_string(),
                min_temp_coh: 0.70,
                ionospheric_delay_method: "no".to_string(),
                notes: "High urban coherence supports strict minTempCoh=0.70 and linear deramp with PyAPS ERA5 troposphere correction.".to_string(),
            },
            l_band_adaptation: InsarBandAdaptation {
                band: "L-band".to_string(),
                sensor_examples: vec_str(&["NISAR L-band GUNW"]),
                wavelength_m: L_BAND_WAVELENGTH_M,
                max_phase_gradient_cm_per_px: L_BAND_MAX_GRADIENT_CM_PER_PX,
                network_temp_base_max_days: Some(120.0),
                network_perp_base_max_m: 600.0,
                unwrap_conn_comp_min_area_40m: 2500.0,
                unwrap_conn_comp_min_area_80m: 400.0,
                unwrap_error_ramp: "linear".to_string(),
                min_temp_coh: 0.70,
                ionospheric_delay_method: "split_spectrum".to_string(),
                notes: "L-band improves coherence in vegetated suburbs/farmland; enable split_spectrum ionosphere removal, unwrap_error_ramp=linear, and scale connCompMinArea down to 400 px for 80 m GUNW.".to_string(),
            },
            forbidden_configs: vec_str(&[
                "tropo_method = height_correlation (flat basins lack elevation dynamic range and alias basin subsidence into DEM regression)",
            ]),
            physics_rationale: "Flat urban basins have minimal elevation relief; empirical phase-elevation regression (height_correlation) is ill-conditioned and risks removing true subsidence. Use ERA5/PyAPS weather models and include an annual periodic term (1.0 yr) to separate seasonal groundwater oscillation from secular compaction.".to_string(),
            citations: vec![
                cite(
                    "MintPy SanFranSenDT42 Template",
                    "https://github.com/insarlab/MintPy/blob/main/docs/templates/SanFranSenDT42.txt",
                ),
                cite(
                    "EarthScope 2026 MintPy ARIA Error Analysis",
                    "https://github.com/isceplus/2026-earthscope_isceplus_course/blob/main/5.1_TSAnalysis_with_MintPy_ErrorAnalysis/smallbaselineApp_aria.ipynb",
                ),
            ],
        },
        InsarStudyAreaPresetId::AlpineVegetatedLandslide => InsarEmpiricalPresetSpec {
            id,
            label_zh: "高山峡谷/植被滑坡".to_string(),
            label_en: "Alpine Canyon & Vegetated Landslide".to_string(),
            summary: "Steep vegetated canyons with strong topographic stratification, radar layover/shadow, and localized slope creep.".to_string(),
            recommended_sop: "sop_03_hyp3_mintpy_sbas".to_string(),
            recommended_sensors: vec_str(&[
                "NISAR L-band GSLC/GUNW",
                "Sentinel-1 IW Asc+Desc",
            ]),
            typical_regions: vec_str(&[
                "Jinsha River (Baige/Baihetan)",
                "Three Gorges Reservoir",
                "Big Sur California",
            ]),
            mintpy: InsarMintPyPresetParams {
                network_coherence_based: true,
                network_min_coherence: 0.45,
                network_keep_min_span_tree: true,
                network_temp_base_max: Some(36.0),
                network_perp_base_max: 150.0,
                network_conn_num_max: None,
                reference_min_coherence: 0.80,
                unwrap_error_method: "bridging+phase_closure".to_string(),
                unwrap_conn_comp_min_area: 500.0,
                unwrap_error_bridge_pts_radius: 15,
                unwrap_error_ramp: "linear".to_string(),
                inversion_weight_func: "var".to_string(),
                inversion_mask_dataset: "coherence".to_string(),
                inversion_mask_threshold: 0.30,
                min_temp_coh: 0.50,
                shadow_mask: true,
                solid_earth_tides: false,
                ionospheric_delay_method: "no".to_string(),
                tropo_method: "gacos".to_string(),
                deramp: "linear".to_string(),
                topographic_residual: true,
                topographic_residual_poly_order: 2,
                residual_rms_cutoff: 3.0,
                time_func_polynomial: 2,
                time_func_periodic: None,
                prompt_step_func_date: false,
                prompt_time_func_log: false,
            },
            hyp3: InsarHyp3PresetParams {
                looks: "5x1".to_string(),
                apply_water_mask: true,
                phase_filter_parameter: 0.65,
            },
            c_band_adaptation: InsarBandAdaptation {
                band: "C-band".to_string(),
                sensor_examples: vec_str(&["Sentinel-1 IW Asc+Desc"]),
                wavelength_m: C_BAND_WAVELENGTH_M,
                max_phase_gradient_cm_per_px: C_BAND_MAX_GRADIENT_CM_PER_PX,
                network_temp_base_max_days: Some(36.0),
                network_perp_base_max_m: 150.0,
                unwrap_conn_comp_min_area_40m: 500.0,
                unwrap_conn_comp_min_area_80m: 150.0,
                unwrap_error_ramp: "linear".to_string(),
                min_temp_coh: 0.50,
                ionospheric_delay_method: "no".to_string(),
                notes: "Short <=36 d temporal baselines reduce vegetation decorrelation; use 5x1 looks, shadowMask=yes, and GACOS (or PyAPS fallback) for valley stratified troposphere.".to_string(),
            },
            l_band_adaptation: InsarBandAdaptation {
                band: "L-band".to_string(),
                sensor_examples: vec_str(&["NISAR L-band GSLC/GUNW"]),
                wavelength_m: L_BAND_WAVELENGTH_M,
                max_phase_gradient_cm_per_px: L_BAND_MAX_GRADIENT_CM_PER_PX,
                network_temp_base_max_days: Some(96.0),
                network_perp_base_max_m: 500.0,
                unwrap_conn_comp_min_area_40m: 500.0,
                unwrap_conn_comp_min_area_80m: 150.0,
                unwrap_error_ramp: "linear".to_string(),
                min_temp_coh: 0.60,
                ionospheric_delay_method: "split_spectrum".to_string(),
                notes: "L-band penetrates forest canopy, supporting up to 96 d baselines and minTempCoh=0.60; scale connCompMinArea to 150 px on 80 m GUNW.".to_string(),
            },
            forbidden_configs: vec_str(&[
                "shadow_mask = false (retains layover/shadow geometric distortion artifacts on canyon walls)",
                "unwrap_conn_comp_min_area = 2500 on small rock slopes (discards valid localized landslide blocks)",
                "single-track only without ascending/descending visibility check",
            ]),
            physics_rationale: "Alpine slopes suffer canopy decorrelation, steep stratified tropospheric delay, and geometric layover/shadow. Masking shadow pixels, shrinking bridging radius/min area to preserve localized slope blocks, and fitting a quadratic polynomial (order 2) captures accelerating landslide creep.".to_string(),
            citations: vec![
                cite(
                    "MintPy KirishimaAlos2DT23F2970 Template",
                    "https://github.com/insarlab/MintPy/blob/main/docs/templates/KirishimaAlos2DT23F2970.template",
                ),
                cite(
                    "COMET-LiCSBAS Masking Thresholds",
                    "https://github.com/comet-licsar/LiCSBAS/blob/main/bin/LiCSBAS15_mask_ts.py",
                ),
            ],
        },
        InsarStudyAreaPresetId::MiningLargeGradientCollapse => InsarEmpiricalPresetSpec {
            id,
            label_zh: "矿区大梯度塌陷".to_string(),
            label_en: "Mining Large-Gradient Subsidence & Collapse".to_string(),
            summary: "Rapid high-gradient underground mining bowls where steep fringe rates approach the InSAR phase aliasing limit.".to_string(),
            recommended_sop: "sop_02_local_sbas".to_string(),
            recommended_sensors: vec_str(&[
                "NISAR L-band GSLC",
                "Sentinel-1 IW 6/12-day + POT",
            ]),
            typical_regions: vec_str(&[
                "Shendong / Ordos Coalfield",
                "Shanxi Mining Basin",
                "Upper Silesia Poland",
            ]),
            mintpy: InsarMintPyPresetParams {
                network_coherence_based: true,
                network_min_coherence: 0.40,
                network_keep_min_span_tree: true,
                network_temp_base_max: Some(24.0),
                network_perp_base_max: 150.0,
                network_conn_num_max: Some(2),
                reference_min_coherence: 0.80,
                unwrap_error_method: "bridging".to_string(),
                unwrap_conn_comp_min_area: 400.0,
                unwrap_error_bridge_pts_radius: 15,
                unwrap_error_ramp: "linear".to_string(),
                inversion_weight_func: "coh".to_string(),
                inversion_mask_dataset: "coherence".to_string(),
                inversion_mask_threshold: 0.25,
                min_temp_coh: 0.45,
                shadow_mask: false,
                solid_earth_tides: false,
                ionospheric_delay_method: "no".to_string(),
                tropo_method: "pyaps".to_string(),
                deramp: "linear".to_string(),
                topographic_residual: true,
                topographic_residual_poly_order: 2,
                residual_rms_cutoff: 4.0,
                time_func_polynomial: 2,
                time_func_periodic: None,
                prompt_step_func_date: false,
                prompt_time_func_log: false,
            },
            hyp3: InsarHyp3PresetParams {
                looks: "5x1".to_string(),
                apply_water_mask: true,
                phase_filter_parameter: 0.30,
            },
            c_band_adaptation: InsarBandAdaptation {
                band: "C-band".to_string(),
                sensor_examples: vec_str(&["Sentinel-1 IW 6/12-day + POT"]),
                wavelength_m: C_BAND_WAVELENGTH_M,
                max_phase_gradient_cm_per_px: C_BAND_MAX_GRADIENT_CM_PER_PX,
                network_temp_base_max_days: Some(24.0),
                network_perp_base_max_m: 150.0,
                unwrap_conn_comp_min_area_40m: 400.0,
                unwrap_conn_comp_min_area_80m: 150.0,
                unwrap_error_ramp: "linear".to_string(),
                min_temp_coh: 0.45,
                ionospheric_delay_method: "no".to_string(),
                notes: "Keep baselines <=24 d with connNumMax=2 and light Goldstein filtering (0.3); escalate to Pixel Offset Tracking (POT) whenever gradient exceeds 1.38 cm/px.".to_string(),
            },
            l_band_adaptation: InsarBandAdaptation {
                band: "L-band".to_string(),
                sensor_examples: vec_str(&["NISAR L-band GSLC"]),
                wavelength_m: L_BAND_WAVELENGTH_M,
                max_phase_gradient_cm_per_px: L_BAND_MAX_GRADIENT_CM_PER_PX,
                network_temp_base_max_days: Some(48.0),
                network_perp_base_max_m: 500.0,
                unwrap_conn_comp_min_area_40m: 400.0,
                unwrap_conn_comp_min_area_80m: 150.0,
                unwrap_error_ramp: "linear".to_string(),
                min_temp_coh: 0.45,
                ionospheric_delay_method: "split_spectrum".to_string(),
                notes: "4.3x longer wavelength raises the aliasing ceiling to 5.96 cm/px before POT is required; keep connNumMax=2 and disable phase_closure on low-redundancy chains.".to_string(),
            },
            forbidden_configs: vec_str(&[
                "long temporal baselines (>36 d C-band) causing complete fringe aliasing inside active collapse bowls",
                "phase_closure on low-redundancy connNumMax=2 chains (lacks closed triangle redundancy)",
                "phase-only InSAR without POT escalation when gradient > 1.38 cm/px (C-band) or > 5.96 cm/px (L-band)",
            ]),
            physics_rationale: "Active coal/ore extraction produces decimeter-to-meter displacement bowls within weeks. Only shortest-neighbor pairs (connNumMax=2), light phase filtering (0.3) to avoid smearing dense fringes, and coherence weighting preserve bowl edges; beyond one half-cycle per pixel (lambda/4, ~1.38 cm/px C-band or ~5.96 cm/px L-band), phase unwrapping fails physically and Pixel Offset Tracking (POT) is mandatory.".to_string(),
            citations: vec![
                cite(
                    "EarthScope 2026 MintPy NISAR Notebook",
                    "https://github.com/isceplus/2026-earthscope_isceplus_course/blob/main/4.4_Intro_to_MintPy/smallbaselineApp_nisar.ipynb",
                ),
                cite(
                    "MintPy Unwrap Error & Network Discussion",
                    "https://github.com/insarlab/MintPy/discussions/1033",
                ),
            ],
        },
        InsarStudyAreaPresetId::VolcanicDeformation => InsarEmpiricalPresetSpec {
            id,
            label_zh: "火山充排形变与喷发".to_string(),
            label_en: "Volcanic Inflation, Deflation & Eruption".to_string(),
            summary: "High-relief volcanic edifices where summit inflation/deflation correlates strongly with elevation and can include eruptive steps.".to_string(),
            recommended_sop: "sop_03_hyp3_mintpy_sbas".to_string(),
            recommended_sensors: vec_str(&[
                "Sentinel-1 IW Asc+Desc",
                "NISAR L-band GUNW",
            ]),
            typical_regions: vec_str(&[
                "Fernandina Galapagos",
                "Kilauea Hawaii",
                "Campi Flegrei Italy",
                "Changbaishan",
            ]),
            mintpy: InsarMintPyPresetParams {
                network_coherence_based: true,
                network_min_coherence: 0.60,
                network_keep_min_span_tree: true,
                network_temp_base_max: Some(60.0),
                network_perp_base_max: 200.0,
                network_conn_num_max: None,
                reference_min_coherence: 0.85,
                unwrap_error_method: "bridging+phase_closure".to_string(),
                unwrap_conn_comp_min_area: 1000.0,
                unwrap_error_bridge_pts_radius: 50,
                unwrap_error_ramp: "linear".to_string(),
                inversion_weight_func: "var".to_string(),
                inversion_mask_dataset: "no".to_string(),
                inversion_mask_threshold: 0.40,
                min_temp_coh: 0.65,
                shadow_mask: true,
                solid_earth_tides: false,
                ionospheric_delay_method: "no".to_string(),
                tropo_method: "pyaps".to_string(),
                deramp: "linear".to_string(),
                topographic_residual: true,
                topographic_residual_poly_order: 2,
                residual_rms_cutoff: 3.0,
                time_func_polynomial: 1,
                time_func_periodic: None,
                prompt_step_func_date: true,
                prompt_time_func_log: false,
            },
            hyp3: InsarHyp3PresetParams {
                looks: "10x2".to_string(),
                apply_water_mask: true,
                phase_filter_parameter: 0.55,
            },
            c_band_adaptation: InsarBandAdaptation {
                band: "C-band".to_string(),
                sensor_examples: vec_str(&["Sentinel-1 IW Asc+Desc"]),
                wavelength_m: C_BAND_WAVELENGTH_M,
                max_phase_gradient_cm_per_px: C_BAND_MAX_GRADIENT_CM_PER_PX,
                network_temp_base_max_days: Some(60.0),
                network_perp_base_max_m: 200.0,
                unwrap_conn_comp_min_area_40m: 1000.0,
                unwrap_conn_comp_min_area_80m: 250.0,
                unwrap_error_ramp: "linear".to_string(),
                min_temp_coh: 0.65,
                ionospheric_delay_method: "no".to_string(),
                notes: "Never use height_correlation on volcanoes; combine PyAPS/GACOS weather models with stepFuncDate if an eruption or dike intrusion occurred.".to_string(),
            },
            l_band_adaptation: InsarBandAdaptation {
                band: "L-band".to_string(),
                sensor_examples: vec_str(&["NISAR L-band GUNW"]),
                wavelength_m: L_BAND_WAVELENGTH_M,
                max_phase_gradient_cm_per_px: L_BAND_MAX_GRADIENT_CM_PER_PX,
                network_temp_base_max_days: Some(120.0),
                network_perp_base_max_m: 600.0,
                unwrap_conn_comp_min_area_40m: 1000.0,
                unwrap_conn_comp_min_area_80m: 250.0,
                unwrap_error_ramp: "linear".to_string(),
                min_temp_coh: 0.65,
                ionospheric_delay_method: "split_spectrum".to_string(),
                notes: "L-band preserves coherence over vegetated volcano flanks and tolerates steeper magma-chamber inflation gradients; enable split_spectrum ionosphere correction and 250 px min area at 80 m.".to_string(),
            },
            forbidden_configs: vec_str(&[
                "tropo_method = height_correlation (volcanic inflation/deflation correlates spatially with edifice elevation and will be erased by DEM regression)",
            ]),
            physics_rationale: "Magma chamber inflation or deflation peaks near the volcanic summit, making true ground deformation strongly collinear with topography. Empirical phase-elevation regression (height_correlation) systematically absorbs and destroys the volcanic signal; external numerical weather models (PyAPS/GACOS) must be used instead, with stepFuncDate configured for eruptive/intrusive discontinuities.".to_string(),
            citations: vec![
                cite(
                    "MintPy FernandinaSenDT128 Template",
                    "https://github.com/insarlab/MintPy/blob/main/docs/templates/FernandinaSenDT128.txt",
                ),
                cite(
                    "MintPy GalapagosAlosAT133 Template",
                    "https://github.com/insarlab/MintPy/blob/main/docs/templates/GalapagosAlosAT133.template",
                ),
            ],
        },
        InsarStudyAreaPresetId::PermafrostSeasonalFreezeThaw => InsarEmpiricalPresetSpec {
            id,
            label_zh: "高寒冻土季节冻融".to_string(),
            label_en: "Alpine & Arctic Permafrost Freeze-Thaw".to_string(),
            summary: "Wide-area permafrost basins with strong annual/semi-annual freeze-thaw heave-subsidence and winter-to-winter bridging pairs.".to_string(),
            recommended_sop: "sop_03_hyp3_mintpy_sbas".to_string(),
            recommended_sensors: vec_str(&[
                "NISAR L-band GUNW",
                "Sentinel-1 IW 6/12-day + Annual Winter Bridge",
            ]),
            typical_regions: vec_str(&[
                "Qinghai-Tibet Engineering Corridor (Beiluhe/Wudaoliang)",
                "North Slope Alaska",
            ]),
            mintpy: InsarMintPyPresetParams {
                network_coherence_based: true,
                network_min_coherence: 0.45,
                network_keep_min_span_tree: true,
                network_temp_base_max: None,
                network_perp_base_max: 150.0,
                network_conn_num_max: None,
                reference_min_coherence: 0.85,
                unwrap_error_method: "bridging+phase_closure".to_string(),
                unwrap_conn_comp_min_area: 1000.0,
                unwrap_error_bridge_pts_radius: 50,
                unwrap_error_ramp: "linear".to_string(),
                inversion_weight_func: "var".to_string(),
                inversion_mask_dataset: "coherence".to_string(),
                inversion_mask_threshold: 0.30,
                min_temp_coh: 0.45,
                shadow_mask: true,
                solid_earth_tides: true,
                ionospheric_delay_method: "no".to_string(),
                tropo_method: "pyaps".to_string(),
                deramp: "no".to_string(),
                topographic_residual: true,
                topographic_residual_poly_order: 2,
                residual_rms_cutoff: 3.0,
                time_func_polynomial: 1,
                time_func_periodic: Some("1.0,0.5".to_string()),
                prompt_step_func_date: false,
                prompt_time_func_log: false,
            },
            hyp3: InsarHyp3PresetParams {
                looks: "10x2".to_string(),
                apply_water_mask: true,
                phase_filter_parameter: 0.65,
            },
            c_band_adaptation: InsarBandAdaptation {
                band: "C-band".to_string(),
                sensor_examples: vec_str(&["Sentinel-1 IW 6/12-day + Annual Winter Bridge"]),
                wavelength_m: C_BAND_WAVELENGTH_M,
                max_phase_gradient_cm_per_px: C_BAND_MAX_GRADIENT_CM_PER_PX,
                network_temp_base_max_days: None,
                network_perp_base_max_m: 150.0,
                unwrap_conn_comp_min_area_40m: 1000.0,
                unwrap_conn_comp_min_area_80m: 250.0,
                unwrap_error_ramp: "linear".to_string(),
                min_temp_coh: 0.45,
                ionospheric_delay_method: "no".to_string(),
                notes: "Leave tempBaseMax unrestricted so ~365 d winter-to-winter pairs bridge summer thaw decorrelation; keep deramp=no and monitor fading-signal closure bias (avg_phase_bias_rad <= 1.0).".to_string(),
            },
            l_band_adaptation: InsarBandAdaptation {
                band: "L-band".to_string(),
                sensor_examples: vec_str(&["NISAR L-band GUNW"]),
                wavelength_m: L_BAND_WAVELENGTH_M,
                max_phase_gradient_cm_per_px: L_BAND_MAX_GRADIENT_CM_PER_PX,
                network_temp_base_max_days: None,
                network_perp_base_max_m: 500.0,
                unwrap_conn_comp_min_area_40m: 1000.0,
                unwrap_conn_comp_min_area_80m: 250.0,
                unwrap_error_ramp: "linear".to_string(),
                min_temp_coh: 0.55,
                ionospheric_delay_method: "split_spectrum".to_string(),
                notes: "L-band retains stronger coherence across wet active-layer thaw and tundra vegetation, raising minTempCoh to 0.55; enable split_spectrum ionosphere removal at high latitudes.".to_string(),
            },
            forbidden_configs: vec_str(&[
                "deramp != no (removes broad regional permafrost subsidence and seasonal heave gradients)",
                "ignoring fading-signal closure phase bias when avg_phase_bias_rad > 1.0",
                "multi-year secular trend estimation from time spans < 2.0 years",
            ]),
            physics_rationale: "Permafrost deformation spans tens to hundreds of kilometers with strong annual (1.0 yr) and semi-annual (0.5 yr) freeze-thaw cycles. Disabling deramp preserves regional thaw subsidence, enabling solidEarthTides corrects long-wavelength tidal ramps, and keeping annual winter-to-winter bridges mitigates summer soil-moisture fading-signal phase bias.".to_string(),
            citations: vec![
                cite(
                    "ASF OpenSARLab S1 Seasonal SBAS Recipe",
                    "https://github.com/ASFOpenSARlab/opensarlab_MintPy_Recipe_Book/blob/main/S1_Seasonal_SBAS.ipynb",
                ),
                cite(
                    "COMET-LiCSBAS Masking & Phase Bias Guard",
                    "https://github.com/comet-licsar/LiCSBAS/blob/main/bin/LiCSBAS15_mask_ts.py",
                ),
            ],
        },
        InsarStudyAreaPresetId::EarthquakeCoPostseismic => InsarEmpiricalPresetSpec {
            id,
            label_zh: "地震同震与震后形变".to_string(),
            label_en: "Coseismic & Postseismic Deformation".to_string(),
            summary: "Wide-swath tectonic fault rupture with coseismic step offsets and logarithmic postseismic afterslip/relaxation.".to_string(),
            recommended_sop: "sop_03_hyp3_mintpy_sbas".to_string(),
            recommended_sensors: vec_str(&[
                "Sentinel-1 IW Asc+Desc",
                "NISAR L-band GUNW + POT",
            ]),
            typical_regions: vec_str(&[
                "2019 Ridgecrest CA",
                "2023 Kahramanmaras Turkey",
                "2021 Maduo Qinghai",
            ]),
            mintpy: InsarMintPyPresetParams {
                network_coherence_based: true,
                network_min_coherence: 0.60,
                network_keep_min_span_tree: true,
                network_temp_base_max: Some(60.0),
                network_perp_base_max: 200.0,
                network_conn_num_max: None,
                reference_min_coherence: 0.85,
                unwrap_error_method: "bridging".to_string(),
                unwrap_conn_comp_min_area: 2500.0,
                unwrap_error_bridge_pts_radius: 50,
                unwrap_error_ramp: "linear".to_string(),
                inversion_weight_func: "var".to_string(),
                inversion_mask_dataset: "no".to_string(),
                inversion_mask_threshold: 0.40,
                min_temp_coh: 0.65,
                shadow_mask: true,
                solid_earth_tides: true,
                ionospheric_delay_method: "split_spectrum".to_string(),
                tropo_method: "pyaps".to_string(),
                deramp: "no".to_string(),
                topographic_residual: true,
                topographic_residual_poly_order: 2,
                residual_rms_cutoff: 3.0,
                time_func_polynomial: 1,
                time_func_periodic: None,
                prompt_step_func_date: true,
                prompt_time_func_log: true,
            },
            hyp3: InsarHyp3PresetParams {
                looks: "20x4".to_string(),
                apply_water_mask: true,
                phase_filter_parameter: 0.45,
            },
            c_band_adaptation: InsarBandAdaptation {
                band: "C-band".to_string(),
                sensor_examples: vec_str(&["Sentinel-1 IW Asc+Desc"]),
                wavelength_m: C_BAND_WAVELENGTH_M,
                max_phase_gradient_cm_per_px: C_BAND_MAX_GRADIENT_CM_PER_PX,
                network_temp_base_max_days: Some(60.0),
                network_perp_base_max_m: 200.0,
                unwrap_conn_comp_min_area_40m: 2500.0,
                unwrap_conn_comp_min_area_80m: 400.0,
                unwrap_error_ramp: "linear".to_string(),
                min_temp_coh: 0.65,
                ionospheric_delay_method: "split_spectrum".to_string(),
                notes: "Keep deramp=no to preserve far-field elastic coseismic lobe; use bridging (not blind phase_closure) across surface rupture and configure stepFuncDate + timeFunc.log.".to_string(),
            },
            l_band_adaptation: InsarBandAdaptation {
                band: "L-band".to_string(),
                sensor_examples: vec_str(&["NISAR L-band GUNW + POT"]),
                wavelength_m: L_BAND_WAVELENGTH_M,
                max_phase_gradient_cm_per_px: L_BAND_MAX_GRADIENT_CM_PER_PX,
                network_temp_base_max_days: Some(120.0),
                network_perp_base_max_m: 600.0,
                unwrap_conn_comp_min_area_40m: 2500.0,
                unwrap_conn_comp_min_area_80m: 400.0,
                unwrap_error_ramp: "linear".to_string(),
                min_temp_coh: 0.65,
                ionospheric_delay_method: "split_spectrum".to_string(),
                notes: "L-band tracks steeper near-fault deformation (up to 5.96 cm/px before POT) and requires split_spectrum ionospheric correction plus 400 px connCompMinArea at 80 m GUNW.".to_string(),
            },
            forbidden_configs: vec_str(&[
                "deramp != no (fits and removes the genuine long-wavelength elastic coseismic deformation field)",
                "blind phase_closure across a surface-rupturing fault without stepFuncDate",
            ]),
            physics_rationale: "Earthquake deformation generates a broad elastic ramp across the entire radar frame. Applying linear/quadratic deramping destroys the true tectonic signal; instead use solidEarthTides + split_spectrum ionospheric correction + PyAPS, disable deramp, and model the mainshock with stepFuncDate and postseismic decay with timeFunc.log.".to_string(),
            citations: vec![
                cite(
                    "MintPy RidgecrestSenDT71 Template",
                    "https://github.com/insarlab/MintPy/blob/main/docs/templates/RidgecrestSenDT71.txt",
                ),
                cite(
                    "EarthScope 2026 MintPy NISAR Notebook",
                    "https://github.com/isceplus/2026-earthscope_isceplus_course/blob/main/4.4_Intro_to_MintPy/smallbaselineApp_nisar.ipynb",
                ),
            ],
        },
    }
}

fn ensure_no_cfg_injection(field: &str, value: &str) -> Result<(), String> {
    if value.chars().any(|c| {
        c.is_control() || matches!(c, '=' | '#' | ';' | '\u{0085}' | '\u{2028}' | '\u{2029}')
    }) {
        return Err(format!(
            "Invalid characters in {field}: control characters, Unicode line separators, '=', '#', and ';' are forbidden in MintPy .cfg values"
        ));
    }
    Ok(())
}

fn validate_allowlist(field: &str, value: &str, allowed: &[&str]) -> Result<(), String> {
    ensure_no_cfg_injection(field, value)?;
    let trimmed = value.trim();
    if allowed.contains(&trimmed) {
        Ok(())
    } else {
        Err(format!(
            "Unsupported {field} value '{trimmed}'; allowed values: {}",
            allowed.join(", ")
        ))
    }
}

fn is_leap_year(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn is_valid_step_date_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    let has_time = match bytes.len() {
        8 => false,
        13 => bytes[8] == b'T',
        _ => return false,
    };
    if !bytes[0..8].iter().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let year: u32 = match token[0..4].parse() {
        Ok(v) => v,
        Err(_) => return false,
    };
    let month: u32 = match token[4..6].parse() {
        Ok(v) => v,
        Err(_) => return false,
    };
    let day: u32 = match token[6..8].parse() {
        Ok(v) => v,
        Err(_) => return false,
    };
    let max_day = days_in_month(year, month);
    if !(1990..=2100).contains(&year) || max_day == 0 || !(1..=max_day).contains(&day) {
        return false;
    }
    if has_time {
        if !bytes[9..13].iter().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let hour: u32 = match token[9..11].parse() {
            Ok(v) => v,
            Err(_) => return false,
        };
        let minute: u32 = match token[11..13].parse() {
            Ok(v) => v,
            Err(_) => return false,
        };
        if hour > 23 || minute > 59 {
            return false;
        }
    }
    true
}

fn validate_yyyymmdd_list(field: &str, value: &str) -> Result<(), String> {
    ensure_no_cfg_injection(field, value)?;
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("no") {
        return Ok(());
    }
    for token in trimmed.split(',') {
        if !is_valid_step_date_token(token) {
            return Err(format!(
                "Invalid {field} entry '{token}': expected comma-separated YYYYMMDD or YYYYMMDDTHHMM calendar dates with no spaces"
            ));
        }
    }
    Ok(())
}

fn validate_periodic_list(field: &str, value: &str) -> Result<(), String> {
    ensure_no_cfg_injection(field, value)?;
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("no") {
        return Ok(());
    }
    for token in trimmed.split(',') {
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            return Err(format!(
                "Invalid {field} period '{token}': expected comma-separated positive decimal years (e.g. 1.0,0.5)"
            ));
        }
        let parsed: f64 = token.parse().map_err(|_| {
            format!("Invalid {field} period '{token}': not a valid finite decimal number")
        })?;
        if !parsed.is_finite() || parsed <= 0.0 {
            return Err(format!(
                "Invalid {field} period '{token}': must be a positive finite number"
            ));
        }
    }
    Ok(())
}

/// Validate preset or user-overridden MintPy `.cfg` string fields against strict allowlists
/// and character grammars to prevent `.cfg` newline/directive injection.
pub fn validate_preset_config_whitelist(input: &PresetConfigWhitelistInput) -> Result<(), String> {
    const DERAMP_ALLOWLIST: &[&str] = &["no", "linear", "quadratic"];
    const UNWRAP_RAMP_ALLOWLIST: &[&str] = &["no", "linear", "quadratic"];
    const UNWRAP_METHOD_ALLOWLIST: &[&str] =
        &["no", "bridging", "phase_closure", "bridging+phase_closure"];
    const TROPO_ALLOWLIST: &[&str] = &["no", "pyaps", "gacos", "height_correlation", "opera"];

    if let Some(ref deramp) = input.deramp {
        validate_allowlist("deramp", deramp, DERAMP_ALLOWLIST)?;
    }
    if let Some(ref ramp) = input.unwrap_error_ramp {
        validate_allowlist("unwrap_error_ramp", ramp, UNWRAP_RAMP_ALLOWLIST)?;
    }
    if let Some(ref method) = input.unwrap_error_method {
        validate_allowlist("unwrap_error_method", method, UNWRAP_METHOD_ALLOWLIST)?;
    }
    if let Some(ref tropo) = input.tropo_method {
        validate_allowlist("tropo_method", tropo, TROPO_ALLOWLIST)?;
    }
    if let Some(ref step_dates) = input.step_func_date {
        validate_yyyymmdd_list("step_func_date", step_dates)?;
    }
    if let Some(ref periodic) = input.time_func_periodic {
        validate_periodic_list("time_func_periodic", periodic)?;
    }
    Ok(())
}

/// Read-only Tauri IPC command returning all 6 study-area empirical presets (SSOT).
#[tauri::command]
pub fn list_insar_study_area_presets() -> Vec<InsarEmpiricalPresetSpec> {
    all_insar_study_area_presets()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn returns_all_six_unique_presets_with_valid_whitelisted_defaults() {
        let presets = all_insar_study_area_presets();
        assert_eq!(presets.len(), 6);

        let ids: HashSet<InsarStudyAreaPresetId> = presets.iter().map(|p| p.id).collect();
        assert_eq!(ids.len(), 6);

        for preset in &presets {
            assert!(!preset.label_zh.is_empty());
            assert!(!preset.label_en.is_empty());
            assert!(!preset.recommended_sensors.is_empty());
            assert!(!preset.typical_regions.is_empty());
            assert!(!preset.forbidden_configs.is_empty());
            assert!(!preset.physics_rationale.is_empty());
            assert!(!preset.citations.is_empty());
            for c in &preset.citations {
                assert!(c.url.starts_with("https://"), "bad url: {}", c.url);
            }

            let check = PresetConfigWhitelistInput {
                deramp: Some(preset.mintpy.deramp.clone()),
                unwrap_error_ramp: Some(preset.mintpy.unwrap_error_ramp.clone()),
                unwrap_error_method: Some(preset.mintpy.unwrap_error_method.clone()),
                tropo_method: Some(preset.mintpy.tropo_method.clone()),
                step_func_date: None,
                time_func_periodic: preset.mintpy.time_func_periodic.clone(),
            };
            assert!(
                validate_preset_config_whitelist(&check).is_ok(),
                "preset {:?} failed whitelist validation",
                preset.id
            );

            assert_eq!(
                InsarStudyAreaPresetId::from_str_id(preset.id.as_str()),
                Some(preset.id)
            );
        }
    }

    #[test]
    fn c_band_and_l_band_adaptations_reflect_physical_wavelength_and_posting_differences() {
        for preset in all_insar_study_area_presets() {
            assert!((preset.c_band_adaptation.wavelength_m - C_BAND_WAVELENGTH_M).abs() < 1e-9);
            assert!((preset.l_band_adaptation.wavelength_m - L_BAND_WAVELENGTH_M).abs() < 1e-9);
            assert!(
                preset.l_band_adaptation.max_phase_gradient_cm_per_px
                    > preset.c_band_adaptation.max_phase_gradient_cm_per_px * 4.0
            );
            assert!(
                preset.l_band_adaptation.network_perp_base_max_m
                    > preset.c_band_adaptation.network_perp_base_max_m
            );
            assert!(
                preset.l_band_adaptation.unwrap_conn_comp_min_area_80m
                    < preset.l_band_adaptation.unwrap_conn_comp_min_area_40m
            );
            assert_eq!(
                preset.l_band_adaptation.ionospheric_delay_method,
                "split_spectrum"
            );
        }

        let urban = get_insar_study_area_preset(InsarStudyAreaPresetId::UrbanSubsidence);
        assert_eq!(urban.c_band_adaptation.unwrap_error_ramp, "no");
        assert_eq!(urban.l_band_adaptation.unwrap_error_ramp, "linear");
        assert_eq!(urban.mintpy.tropo_method, "pyaps");
        assert_eq!(urban.mintpy.time_func_periodic.as_deref(), Some("1.0"));

        let quake = get_insar_study_area_preset(InsarStudyAreaPresetId::EarthquakeCoPostseismic);
        assert_eq!(quake.mintpy.deramp, "no");
        assert!(quake.mintpy.solid_earth_tides);
        assert!(quake.mintpy.prompt_step_func_date);
        assert!(quake.mintpy.prompt_time_func_log);

        let permafrost =
            get_insar_study_area_preset(InsarStudyAreaPresetId::PermafrostSeasonalFreezeThaw);
        assert_eq!(permafrost.mintpy.deramp, "no");
        assert_eq!(permafrost.mintpy.network_temp_base_max, None);
        assert_eq!(
            permafrost.mintpy.time_func_periodic.as_deref(),
            Some("1.0,0.5")
        );

        let mining =
            get_insar_study_area_preset(InsarStudyAreaPresetId::MiningLargeGradientCollapse);
        assert_eq!(mining.mintpy.network_conn_num_max, Some(2));
        assert_eq!(mining.mintpy.unwrap_error_method, "bridging");
        assert_eq!(mining.hyp3.phase_filter_parameter, 0.30);
    }

    #[test]
    fn whitelist_rejects_cfg_newline_and_directive_injection() {
        let newline_deramp = PresetConfigWhitelistInput {
            deramp: Some("linear\nmintpy.troposphericDelay.method = no".to_string()),
            ..Default::default()
        };
        assert!(validate_preset_config_whitelist(&newline_deramp).is_err());

        let cr_ramp = PresetConfigWhitelistInput {
            unwrap_error_ramp: Some("linear\rinjected = true".to_string()),
            ..Default::default()
        };
        assert!(validate_preset_config_whitelist(&cr_ramp).is_err());

        let bad_deramp = PresetConfigWhitelistInput {
            deramp: Some("cubic".to_string()),
            ..Default::default()
        };
        assert!(validate_preset_config_whitelist(&bad_deramp).is_err());

        let injected_step_date = PresetConfigWhitelistInput {
            step_func_date: Some("20190705\nmintpy.deramp = quadratic".to_string()),
            ..Default::default()
        };
        assert!(validate_preset_config_whitelist(&injected_step_date).is_err());

        let malformed_step_date = PresetConfigWhitelistInput {
            step_func_date: Some("2019-07-05".to_string()),
            ..Default::default()
        };
        assert!(validate_preset_config_whitelist(&malformed_step_date).is_err());

        let out_of_range_date = PresetConfigWhitelistInput {
            step_func_date: Some("20191345".to_string()),
            ..Default::default()
        };
        assert!(validate_preset_config_whitelist(&out_of_range_date).is_err());

        let valid_multi_dates = PresetConfigWhitelistInput {
            deramp: Some("no".to_string()),
            unwrap_error_ramp: Some("linear".to_string()),
            unwrap_error_method: Some("bridging+phase_closure".to_string()),
            tropo_method: Some("opera".to_string()),
            step_func_date: Some("20190704T1733,20190706T0319".to_string()),
            time_func_periodic: Some("1.0,0.5".to_string()),
        };
        assert!(validate_preset_config_whitelist(&valid_multi_dates).is_ok());

        // Real calendar validation (leap year vs impossible dates)
        let valid_leap = PresetConfigWhitelistInput {
            step_func_date: Some("20240229".to_string()),
            ..Default::default()
        };
        assert!(validate_preset_config_whitelist(&valid_leap).is_ok());

        for bad_date in [
            "20260230",
            "20260431",
            "20250229",
            "20190704T2400",
            "20190704T1260",
        ] {
            let bad = PresetConfigWhitelistInput {
                step_func_date: Some(bad_date.to_string()),
                ..Default::default()
            };
            assert!(
                validate_preset_config_whitelist(&bad).is_err(),
                "expected '{bad_date}' to be rejected"
            );
        }

        // Unicode line separator before trim and INI ';' comment injection
        let unicode_sep = PresetConfigWhitelistInput {
            deramp: Some("\u{2028}linear".to_string()),
            ..Default::default()
        };
        assert!(validate_preset_config_whitelist(&unicode_sep).is_err());

        let semicolon_comment = PresetConfigWhitelistInput {
            deramp: Some("no;comment".to_string()),
            ..Default::default()
        };
        assert!(validate_preset_config_whitelist(&semicolon_comment).is_err());
    }

    #[test]
    fn tauri_command_matches_ssot_catalog() {
        assert_eq!(
            list_insar_study_area_presets(),
            all_insar_study_area_presets()
        );
    }
}
