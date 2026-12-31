//! Single source of truth (SSOT) for 6 study-area InSAR empirical presets,
//! C-band vs L-band physical adaptations, declarative JSON contract validation,
//! physical validity-boundary warnings, and strict MintPy `.cfg` whitelist validation.

use std::collections::HashSet;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

/// C-band Sentinel-1 radar wavelength in meters (~5.547 cm).
pub const C_BAND_WAVELENGTH_M: f64 = 0.055_465_76;
/// L-band NISAR radar wavelength in meters (~23.84 cm).
pub const L_BAND_WAVELENGTH_M: f64 = 0.238_403_5;
/// C-band maximum phase gradient before aliasing requires Pixel Offset Tracking (cm/pixel).
pub const C_BAND_MAX_GRADIENT_CM_PER_PX: f64 = 1.38;
/// L-band maximum phase gradient before aliasing requires Pixel Offset Tracking (cm/pixel).
pub const L_BAND_MAX_GRADIENT_CM_PER_PX: f64 = 5.96;

/// Embedded declarative single-source-of-truth contract for the 6 empirical InSAR scenarios.
pub const EMBEDDED_SCENARIO_PRESETS_JSON: &str =
    include_str!("../../contracts/v3/insar-scenario-presets.v1.json");

/// Radar frequency band selector for band-aware MintPy / HyP3 parameter generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsarSensorBand {
    CBand,
    LBand,
}

impl InsarSensorBand {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::CBand => "c_band",
            Self::LBand => "l_band",
        }
    }

    pub fn from_str_band(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "c" | "c_band" | "cband" | "sentinel1" | "sentinel_1" | "s1" => Some(Self::CBand),
            "l" | "l_band" | "lband" | "nisar" | "alos2" | "alos_2" => Some(Self::LBand),
            _ => None,
        }
    }

    pub fn wavelength_m(&self) -> f64 {
        match self {
            Self::CBand => C_BAND_WAVELENGTH_M,
            Self::LBand => L_BAND_WAVELENGTH_M,
        }
    }

    pub fn max_phase_gradient_cm_per_px(&self) -> f64 {
        match self {
            Self::CBand => C_BAND_MAX_GRADIENT_CM_PER_PX,
            Self::LBand => L_BAND_MAX_GRADIENT_CM_PER_PX,
        }
    }
}

/// Canonical workflow mode associated with an empirical scenario.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsarWorkflowMode {
    MintpySbas,
    DinsarSinglePair,
    DinsarSinglePairOrMintpyPostseismic,
}

impl InsarWorkflowMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::MintpySbas => "mintpy_sbas",
            Self::DinsarSinglePair => "dinsar_single_pair",
            Self::DinsarSinglePairOrMintpyPostseismic => "dinsar_single_pair_or_mintpy_postseismic",
        }
    }
}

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

/// Optional single-pair D-InSAR configuration for rapid coseismic or large-gradient collapse runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsarDinsarPresetParams {
    pub recommended_looks: String,
    pub phase_filter_parameter: f64,
    pub unwrap_method: String,
    pub escalate_to_pot_above_gradient_cm_per_px: f64,
    pub notes: String,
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

/// Explicit validity boundary declared in the SSOT JSON contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsarValidityBoundary {
    pub code: String,
    pub metric: String,
    pub c_band_limit: String,
    pub l_band_limit: String,
    pub action: String,
    pub rationale: String,
}

/// Declarative failure warning template attached to a scenario contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsarFailureWarning {
    pub code: String,
    pub severity: String,
    pub trigger_condition: String,
    pub message: String,
    pub mitigation: String,
}

/// Primary literature or open-source workflow citation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsarPresetCitation {
    pub label: String,
    pub url: String,
}

/// Radar physical constants declared in `contracts/v3/insar-scenario-presets.v1.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsarPhysicalConstants {
    pub c_band_wavelength_m: f64,
    pub l_band_wavelength_m: f64,
    pub c_band_max_gradient_cm_per_px: f64,
    pub l_band_max_gradient_cm_per_px: f64,
}

/// Top-level declarative scenario preset registry contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsarScenarioPresetRegistry {
    pub schema_version: String,
    pub contract_id: String,
    pub physical_constants: InsarPhysicalConstants,
    pub scenarios: Vec<InsarEmpiricalPresetSpec>,
}

/// Complete empirical preset specification shared between Rust and TypeScript UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsarEmpiricalPresetSpec {
    pub id: InsarStudyAreaPresetId,
    pub label_zh: String,
    pub label_en: String,
    pub label_ja: String,
    pub summary: String,
    pub recommended_sop: String,
    pub workflow_mode: InsarWorkflowMode,
    pub recommended_sensors: Vec<String>,
    pub typical_regions: Vec<String>,
    pub mintpy: InsarMintPyPresetParams,
    pub hyp3: InsarHyp3PresetParams,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dinsar_preset: Option<InsarDinsarPresetParams>,
    pub c_band_adaptation: InsarBandAdaptation,
    pub l_band_adaptation: InsarBandAdaptation,
    #[serde(default)]
    pub validity_boundaries: Vec<InsarValidityBoundary>,
    #[serde(default)]
    pub failure_warnings: Vec<InsarFailureWarning>,
    pub forbidden_configs: Vec<String>,
    pub physics_rationale: String,
    pub citations: Vec<InsarPresetCitation>,
}

impl InsarEmpiricalPresetSpec {
    /// Return the sensor-band specific adaptation block for C-band or L-band.
    pub fn adaptation_for_band(&self, band: InsarSensorBand) -> &InsarBandAdaptation {
        match band {
            InsarSensorBand::CBand => &self.c_band_adaptation,
            InsarSensorBand::LBand => &self.l_band_adaptation,
        }
    }
}

/// Severity level for structured physical validity-boundary warnings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsarPhysicalWarningSeverity {
    Warning,
    Critical,
}

/// Structured physical warning emitted when user parameters violate a scenario validity boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsarPhysicalWarning {
    pub code: String,
    pub severity: InsarPhysicalWarningSeverity,
    pub preset_id: Option<InsarStudyAreaPresetId>,
    pub field: String,
    pub message: String,
    pub mitigation: String,
}

/// Input parameters evaluated against a scenario's physical validity boundaries.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsarPhysicalWarningCheckInput {
    pub preset_id: Option<InsarStudyAreaPresetId>,
    pub band: Option<InsarSensorBand>,
    pub tropo_method: Option<String>,
    pub deramp: Option<String>,
    pub shadow_mask: Option<bool>,
    pub network_temp_base_max_days: Option<f64>,
    pub network_conn_num_max: Option<u32>,
    pub unwrap_error_method: Option<String>,
    pub unwrap_conn_comp_min_area: Option<f64>,
    pub ionospheric_delay_method: Option<String>,
    pub topographic_residual_step_func_date: Option<String>,
    pub estimated_gradient_cm_per_px: Option<f64>,
    pub stack_span_years: Option<f64>,
    pub has_conncomp_all: Option<bool>,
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

static EMBEDDED_REGISTRY_CACHE: OnceLock<Result<InsarScenarioPresetRegistry, String>> =
    OnceLock::new();

/// Parse and validate the embedded `contracts/v3/insar-scenario-presets.v1.json` registry.
pub fn load_embedded_preset_registry() -> Result<InsarScenarioPresetRegistry, String> {
    let registry: InsarScenarioPresetRegistry =
        serde_json::from_str(EMBEDDED_SCENARIO_PRESETS_JSON)
            .map_err(|e| format!("Failed to parse embedded insar-scenario-presets.v1.json: {e}"))?;
    validate_preset_registry(&registry)?;
    Ok(registry)
}

/// Validate structural, physical, citation, and whitelist integrity of a scenario preset registry.
pub fn validate_preset_registry(registry: &InsarScenarioPresetRegistry) -> Result<(), String> {
    if registry.schema_version.trim().is_empty() {
        return Err("Registry schema_version must not be empty".to_owned());
    }
    if registry.contract_id.trim().is_empty() {
        return Err("Registry contract_id must not be empty".to_owned());
    }
    let pc = &registry.physical_constants;
    if (pc.c_band_wavelength_m - C_BAND_WAVELENGTH_M).abs() > 1e-9
        || (pc.l_band_wavelength_m - L_BAND_WAVELENGTH_M).abs() > 1e-9
        || (pc.c_band_max_gradient_cm_per_px - C_BAND_MAX_GRADIENT_CM_PER_PX).abs() > 1e-9
        || (pc.l_band_max_gradient_cm_per_px - L_BAND_MAX_GRADIENT_CM_PER_PX).abs() > 1e-9
    {
        return Err("Registry physical_constants diverge from Rust SSOT constants".to_owned());
    }
    if registry.scenarios.len() != InsarStudyAreaPresetId::ALL.len() {
        return Err(format!(
            "Registry must contain exactly {} scenarios, found {}",
            InsarStudyAreaPresetId::ALL.len(),
            registry.scenarios.len()
        ));
    }

    let mut seen = HashSet::new();
    for preset in &registry.scenarios {
        if !seen.insert(preset.id) {
            return Err(format!("Duplicate scenario id: {}", preset.id.as_str()));
        }
        if preset.label_zh.trim().is_empty()
            || preset.label_en.trim().is_empty()
            || preset.label_ja.trim().is_empty()
        {
            return Err(format!(
                "Scenario {} is missing localized labels",
                preset.id.as_str()
            ));
        }
        if preset.validity_boundaries.is_empty() {
            return Err(format!(
                "Scenario {} must declare at least one validity boundary",
                preset.id.as_str()
            ));
        }
        if preset.failure_warnings.is_empty() {
            return Err(format!(
                "Scenario {} must declare at least one failure warning",
                preset.id.as_str()
            ));
        }
        if preset.citations.is_empty() {
            return Err(format!(
                "Scenario {} must declare at least one authoritative citation",
                preset.id.as_str()
            ));
        }
        for citation in &preset.citations {
            if !citation.url.starts_with("https://") {
                return Err(format!(
                    "Scenario {} has non-HTTPS citation URL: {}",
                    preset.id.as_str(),
                    citation.url
                ));
            }
        }
        let wl = PresetConfigWhitelistInput {
            deramp: Some(preset.mintpy.deramp.clone()),
            unwrap_error_ramp: Some(preset.mintpy.unwrap_error_ramp.clone()),
            unwrap_error_method: Some(preset.mintpy.unwrap_error_method.clone()),
            tropo_method: Some(preset.mintpy.tropo_method.clone()),
            step_func_date: None,
            time_func_periodic: preset.mintpy.time_func_periodic.clone(),
        };
        validate_preset_config_whitelist(&wl)?;
        validate_inversion_config_whitelist(
            Some(preset.mintpy.inversion_weight_func.as_str()),
            Some(preset.mintpy.inversion_mask_dataset.as_str()),
        )?;
        for (band_label, ramp) in [
            (
                "c_band",
                preset.c_band_adaptation.unwrap_error_ramp.as_str(),
            ),
            (
                "l_band",
                preset.l_band_adaptation.unwrap_error_ramp.as_str(),
            ),
        ] {
            validate_preset_config_whitelist(&PresetConfigWhitelistInput {
                unwrap_error_ramp: Some(ramp.to_owned()),
                ..PresetConfigWhitelistInput::default()
            })
            .map_err(|e| format!("{} ({band_label}): {e}", preset.id.as_str()))?;
        }
        if (preset.c_band_adaptation.wavelength_m - C_BAND_WAVELENGTH_M).abs() > 1e-9
            || (preset.c_band_adaptation.max_phase_gradient_cm_per_px
                - C_BAND_MAX_GRADIENT_CM_PER_PX)
                .abs()
                > 1e-9
            || (preset.l_band_adaptation.wavelength_m - L_BAND_WAVELENGTH_M).abs() > 1e-9
            || (preset.l_band_adaptation.max_phase_gradient_cm_per_px
                - L_BAND_MAX_GRADIENT_CM_PER_PX)
                .abs()
                > 1e-9
        {
            return Err(format!(
                "Scenario {} band adaptation constants diverge from Rust SSOT constants",
                preset.id.as_str()
            ));
        }
        for (field, v) in [
            ("network_min_coherence", preset.mintpy.network_min_coherence),
            (
                "inversion_mask_threshold",
                preset.mintpy.inversion_mask_threshold,
            ),
            ("min_temp_coh", preset.mintpy.min_temp_coh),
            (
                "reference_min_coherence",
                preset.mintpy.reference_min_coherence,
            ),
            (
                "c_band_adaptation.min_temp_coh",
                preset.c_band_adaptation.min_temp_coh,
            ),
            (
                "l_band_adaptation.min_temp_coh",
                preset.l_band_adaptation.min_temp_coh,
            ),
        ] {
            if !v.is_finite() || !(0.0..=1.0).contains(&v) {
                return Err(format!(
                    "Scenario {} has out-of-range {field}={v}: must be finite in [0.0, 1.0]",
                    preset.id.as_str()
                ));
            }
        }
        for (field, v) in [
            ("network_perp_base_max", preset.mintpy.network_perp_base_max),
            (
                "unwrap_conn_comp_min_area",
                preset.mintpy.unwrap_conn_comp_min_area,
            ),
            (
                "c_band_adaptation.network_perp_base_max_m",
                preset.c_band_adaptation.network_perp_base_max_m,
            ),
            (
                "l_band_adaptation.network_perp_base_max_m",
                preset.l_band_adaptation.network_perp_base_max_m,
            ),
            (
                "c_band_adaptation.unwrap_conn_comp_min_area_40m",
                preset.c_band_adaptation.unwrap_conn_comp_min_area_40m,
            ),
            (
                "c_band_adaptation.unwrap_conn_comp_min_area_80m",
                preset.c_band_adaptation.unwrap_conn_comp_min_area_80m,
            ),
            (
                "l_band_adaptation.unwrap_conn_comp_min_area_40m",
                preset.l_band_adaptation.unwrap_conn_comp_min_area_40m,
            ),
            (
                "l_band_adaptation.unwrap_conn_comp_min_area_80m",
                preset.l_band_adaptation.unwrap_conn_comp_min_area_80m,
            ),
        ] {
            if !v.is_finite() || v <= 0.0 {
                return Err(format!(
                    "Scenario {} has invalid {field}={v}: must be finite and > 0",
                    preset.id.as_str()
                ));
            }
        }
        if preset.mintpy.unwrap_error_bridge_pts_radius == 0 {
            return Err(format!(
                "Scenario {} unwrap_error_bridge_pts_radius must be > 0",
                preset.id.as_str()
            ));
        }
        for (field, opt_v) in [
            ("network_temp_base_max", preset.mintpy.network_temp_base_max),
            (
                "c_band_adaptation.network_temp_base_max_days",
                preset.c_band_adaptation.network_temp_base_max_days,
            ),
            (
                "l_band_adaptation.network_temp_base_max_days",
                preset.l_band_adaptation.network_temp_base_max_days,
            ),
        ] {
            if let Some(v) = opt_v {
                if !v.is_finite() || v <= 0.0 {
                    return Err(format!(
                        "Scenario {} has invalid {field}={v}: must be finite and > 0",
                        preset.id.as_str()
                    ));
                }
            }
        }
        if !matches!(preset.hyp3.looks.as_str(), "20x4" | "10x2" | "5x1") {
            return Err(format!(
                "Scenario {} has unsupported hyp3.looks '{}'",
                preset.id.as_str(),
                preset.hyp3.looks
            ));
        }
        if !preset.hyp3.phase_filter_parameter.is_finite()
            || preset.hyp3.phase_filter_parameter <= 0.0
            || preset.hyp3.phase_filter_parameter > 1.0
        {
            return Err(format!(
                "Scenario {} has out-of-range hyp3.phase_filter_parameter={}",
                preset.id.as_str(),
                preset.hyp3.phase_filter_parameter
            ));
        }
        validate_extended_cfg_fields(
            Some(preset.mintpy.ionospheric_delay_method.as_str()),
            None,
            Some(preset.mintpy.residual_rms_cutoff),
            Some(preset.mintpy.min_temp_coh),
            Some(preset.mintpy.reference_min_coherence),
            Some(preset.mintpy.topographic_residual_poly_order),
            Some(preset.mintpy.time_func_polynomial),
            None,
        )?;
        validate_extended_cfg_fields(
            Some(preset.c_band_adaptation.ionospheric_delay_method.as_str()),
            None,
            None,
            Some(preset.c_band_adaptation.min_temp_coh),
            None,
            None,
            None,
            Some("c_band"),
        )?;
        validate_extended_cfg_fields(
            Some(preset.l_band_adaptation.ionospheric_delay_method.as_str()),
            None,
            None,
            Some(preset.l_band_adaptation.min_temp_coh),
            None,
            None,
            None,
            Some("l_band"),
        )?;
    }
    for required in InsarStudyAreaPresetId::ALL {
        if !seen.contains(&required) {
            return Err(format!(
                "Registry missing required scenario {}",
                required.as_str()
            ));
        }
    }
    Ok(())
}

fn cached_registry() -> Option<&'static InsarScenarioPresetRegistry> {
    EMBEDDED_REGISTRY_CACHE
        .get_or_init(load_embedded_preset_registry)
        .as_ref()
        .ok()
}

/// Return all 6 study-area empirical presets in canonical display order from the embedded JSON contract.
pub fn all_insar_study_area_presets() -> Vec<InsarEmpiricalPresetSpec> {
    if let Some(reg) = cached_registry() {
        let mut ordered = Vec::with_capacity(InsarStudyAreaPresetId::ALL.len());
        for id in InsarStudyAreaPresetId::ALL {
            if let Some(spec) = reg.scenarios.iter().find(|s| s.id == id) {
                ordered.push(spec.clone());
            }
        }
        if ordered.len() == InsarStudyAreaPresetId::ALL.len() {
            return ordered;
        }
    }
    InsarStudyAreaPresetId::ALL
        .iter()
        .map(|id| fallback_minimal_preset(*id))
        .collect()
}

/// Return the empirical preset specification for a single study-area archetype.
pub fn get_insar_study_area_preset(id: InsarStudyAreaPresetId) -> InsarEmpiricalPresetSpec {
    if let Some(reg) = cached_registry() {
        if let Some(spec) = reg.scenarios.iter().find(|s| s.id == id) {
            return spec.clone();
        }
    }
    fallback_minimal_preset(id)
}

fn fallback_minimal_preset(id: InsarStudyAreaPresetId) -> InsarEmpiricalPresetSpec {
    InsarEmpiricalPresetSpec {
        id,
        label_zh: id.as_str().to_owned(),
        label_en: id.as_str().to_owned(),
        label_ja: id.as_str().to_owned(),
        summary: "Fallback InSAR empirical preset.".to_owned(),
        recommended_sop: "sop_03_hyp3_mintpy_sbas".to_owned(),
        workflow_mode: InsarWorkflowMode::MintpySbas,
        recommended_sensors: vec!["Sentinel-1 IW VV".to_owned()],
        typical_regions: Vec::new(),
        mintpy: InsarMintPyPresetParams {
            network_coherence_based: true,
            network_min_coherence: 0.45,
            network_keep_min_span_tree: true,
            network_temp_base_max: Some(60.0),
            network_perp_base_max: 200.0,
            network_conn_num_max: None,
            reference_min_coherence: 0.85,
            unwrap_error_method: "bridging+phase_closure".to_owned(),
            unwrap_conn_comp_min_area: 1000.0,
            unwrap_error_bridge_pts_radius: 50,
            unwrap_error_ramp: "linear".to_owned(),
            inversion_weight_func: "var".to_owned(),
            inversion_mask_dataset: "no".to_owned(),
            inversion_mask_threshold: 0.40,
            min_temp_coh: 0.60,
            shadow_mask: true,
            solid_earth_tides: false,
            ionospheric_delay_method: "no".to_owned(),
            tropo_method: "pyaps".to_owned(),
            deramp: "no".to_owned(),
            topographic_residual: true,
            topographic_residual_poly_order: 2,
            residual_rms_cutoff: 3.0,
            time_func_polynomial: 1,
            time_func_periodic: None,
            prompt_step_func_date: false,
            prompt_time_func_log: false,
        },
        hyp3: InsarHyp3PresetParams {
            looks: "10x2".to_owned(),
            apply_water_mask: true,
            phase_filter_parameter: 0.50,
        },
        dinsar_preset: None,
        c_band_adaptation: InsarBandAdaptation {
            band: "C-band".to_owned(),
            sensor_examples: vec!["Sentinel-1 IW VV".to_owned()],
            wavelength_m: C_BAND_WAVELENGTH_M,
            max_phase_gradient_cm_per_px: C_BAND_MAX_GRADIENT_CM_PER_PX,
            network_temp_base_max_days: Some(60.0),
            network_perp_base_max_m: 200.0,
            unwrap_conn_comp_min_area_40m: 1000.0,
            unwrap_conn_comp_min_area_80m: 250.0,
            unwrap_error_ramp: "linear".to_owned(),
            min_temp_coh: 0.60,
            ionospheric_delay_method: "no".to_owned(),
            notes: "Fallback C-band adaptation.".to_owned(),
        },
        l_band_adaptation: InsarBandAdaptation {
            band: "L-band".to_owned(),
            sensor_examples: vec!["NISAR L-band GUNW".to_owned()],
            wavelength_m: L_BAND_WAVELENGTH_M,
            max_phase_gradient_cm_per_px: L_BAND_MAX_GRADIENT_CM_PER_PX,
            network_temp_base_max_days: Some(120.0),
            network_perp_base_max_m: 600.0,
            unwrap_conn_comp_min_area_40m: 1000.0,
            unwrap_conn_comp_min_area_80m: 250.0,
            unwrap_error_ramp: "linear".to_owned(),
            min_temp_coh: 0.60,
            ionospheric_delay_method: "split_spectrum".to_owned(),
            notes: "Fallback L-band adaptation.".to_owned(),
        },
        validity_boundaries: Vec::new(),
        failure_warnings: Vec::new(),
        forbidden_configs: Vec::new(),
        physics_rationale: String::new(),
        citations: Vec::new(),
    }
}

/// Evaluate user or pipeline parameters against physical validity boundaries for a scenario,
/// returning structured warnings whenever a configuration risks aliasing, signal erasure,
/// or unwrapping failure.
pub fn evaluate_preset_physical_warnings(
    input: &InsarPhysicalWarningCheckInput,
) -> Vec<InsarPhysicalWarning> {
    let mut warnings = Vec::new();
    let band = input.band.unwrap_or(InsarSensorBand::CBand);
    let max_grad = band.max_phase_gradient_cm_per_px();
    let tropo = input
        .tropo_method
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase());
    let deramp = input
        .deramp
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase());
    let unwrap = input
        .unwrap_error_method
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase().replace('-', "_"));
    let iono = input
        .ionospheric_delay_method
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase());

    // 1. High-gradient fringe aliasing limit (lambda / 4 per pixel).
    if let Some(grad) = input.estimated_gradient_cm_per_px {
        if grad.is_finite() && grad > max_grad {
            warnings.push(InsarPhysicalWarning {
                code: "INSAR_WARN_FRINGE_ALIASING_POT_REQUIRED".to_owned(),
                severity: InsarPhysicalWarningSeverity::Critical,
                preset_id: input.preset_id,
                field: "estimated_gradient_cm_per_px".to_owned(),
                message: format!(
                    "Estimated displacement gradient ({grad:.2} cm/px) exceeds the {} phase aliasing ceiling ({max_grad:.2} cm/px).",
                    band.as_str()
                ),
                mitigation: "Shorten temporal baselines, switch to L-band (NISAR/ALOS-2), or escalate to Pixel Offset Tracking (POT).".to_owned(),
            });
        }
    }

    // 2. L-band ionospheric delay check (~18.5x stronger than C-band).
    if band == InsarSensorBand::LBand && matches!(iono.as_deref(), Some("no")) {
        warnings.push(InsarPhysicalWarning {
            code: "INSAR_WARN_LBAND_IONOSPHERE_DISABLED".to_owned(),
            severity: InsarPhysicalWarningSeverity::Warning,
            preset_id: input.preset_id,
            field: "ionospheric_delay_method".to_owned(),
            message: "L-band ionospheric delay correction is disabled; L-band phase is ~18.5x more sensitive to ionospheric TEC ramps than C-band.".to_owned(),
            mitigation: "Enable mintpy.ionosphericDelay.method = split_spectrum (or NISAR GUNW ionosphere layer).".to_owned(),
        });
    }

    // 3. HYP3_GAMMA conncomp-absent downgrade notice for bridging+phase_closure.
    if input.has_conncomp_all == Some(false)
        && matches!(
            unwrap.as_deref(),
            Some("bridging+phase_closure" | "bridging_phase_closure")
        )
    {
        warnings.push(InsarPhysicalWarning {
            code: "INSAR_WARN_CONNCOMP_MISSING_DOWNGRADE".to_owned(),
            severity: InsarPhysicalWarningSeverity::Warning,
            preset_id: input.preset_id,
            field: "unwrap_error_method".to_owned(),
            message: "SNAPHU _conncomp layers are absent in this stack; MintPy bridging and phase_closure both require connected components, so bridging+phase_closure should be disabled (no).".to_owned(),
            mitigation: "Set mintpy.unwrapError.method = no (or regenerate HyP3 pairs with SNAPHU _conncomp layers enabled).".to_owned(),
        });
    }

    let Some(preset_id) = input.preset_id else {
        return warnings;
    };

    match preset_id {
        InsarStudyAreaPresetId::UrbanSubsidence => {
            if matches!(tropo.as_deref(), Some("height_correlation")) {
                warnings.push(InsarPhysicalWarning {
                    code: "INSAR_WARN_HEIGHT_CORRELATION_FORBIDDEN".to_owned(),
                    severity: InsarPhysicalWarningSeverity::Critical,
                    preset_id: Some(preset_id),
                    field: "tropo_method".to_owned(),
                    message: "Empirical height_correlation troposphere correction is ill-conditioned on flat urban basins and can bias subsidence estimates.".to_owned(),
                    mitigation: "Use mintpy.troposphericDelay.method = pyaps (ERA5), gacos, or opera.".to_owned(),
                });
            }
        }
        InsarStudyAreaPresetId::AlpineVegetatedLandslide => {
            if matches!(tropo.as_deref(), Some("height_correlation")) {
                warnings.push(InsarPhysicalWarning {
                    code: "INSAR_WARN_HEIGHT_CORRELATION_FORBIDDEN".to_owned(),
                    severity: InsarPhysicalWarningSeverity::Critical,
                    preset_id: Some(preset_id),
                    field: "tropo_method".to_owned(),
                    message: "Empirical height_correlation can absorb elevation-correlated alpine slope deformation.".to_owned(),
                    mitigation: "Use mintpy.troposphericDelay.method = gacos or pyaps (ERA5).".to_owned(),
                });
            } else if matches!(tropo.as_deref(), Some("no")) {
                warnings.push(InsarPhysicalWarning {
                    code: "INSAR_WARN_STRATIFIED_TROPO_MISSING".to_owned(),
                    severity: InsarPhysicalWarningSeverity::Warning,
                    preset_id: Some(preset_id),
                    field: "tropo_method".to_owned(),
                    message: "Stratified tropospheric delay correction is disabled on steep alpine terrain.".to_owned(),
                    mitigation: "Enable mintpy.troposphericDelay.method = gacos or pyaps (ERA5).".to_owned(),
                });
            }
            if input.shadow_mask == Some(false) {
                warnings.push(InsarPhysicalWarning {
                    code: "INSAR_WARN_SHADOW_MASK_DISABLED".to_owned(),
                    severity: InsarPhysicalWarningSeverity::Warning,
                    preset_id: Some(preset_id),
                    field: "shadow_mask".to_owned(),
                    message: "Disabling mintpy.networkInversion.shadowMask on steep alpine canyons retains radar layover/shadow artifacts.".to_owned(),
                    mitigation: "Enable mintpy.networkInversion.shadowMask = yes and verify ascending/descending visibility.".to_owned(),
                });
            }
            if let Some(area) = input.unwrap_conn_comp_min_area {
                if area.is_finite() && area >= 2000.0 {
                    warnings.push(InsarPhysicalWarning {
                        code: "INSAR_WARN_CONNCOMP_MIN_AREA_TOO_LARGE".to_owned(),
                        severity: InsarPhysicalWarningSeverity::Warning,
                        preset_id: Some(preset_id),
                        field: "unwrap_conn_comp_min_area".to_owned(),
                        message: format!(
                            "unwrap_conn_comp_min_area ({area:.0} px) is too large for localized alpine landslide blocks."
                        ),
                        mitigation: "Lower mintpy.unwrapError.connCompMinArea to 500 px (40 m) or 150 px (80 m GUNW).".to_owned(),
                    });
                }
            }
        }
        InsarStudyAreaPresetId::VolcanicDeformation => {
            if matches!(tropo.as_deref(), Some("height_correlation")) {
                warnings.push(InsarPhysicalWarning {
                    code: "INSAR_WARN_HEIGHT_CORRELATION_FORBIDDEN".to_owned(),
                    severity: InsarPhysicalWarningSeverity::Critical,
                    preset_id: Some(preset_id),
                    field: "tropo_method".to_owned(),
                    message: "height_correlation erases genuine volcanic summit inflation/deflation that correlates with edifice elevation.".to_owned(),
                    mitigation: "Switch mintpy.troposphericDelay.method to pyaps (ERA5) or gacos.".to_owned(),
                });
            } else if matches!(tropo.as_deref(), Some("no")) {
                warnings.push(InsarPhysicalWarning {
                    code: "INSAR_WARN_STRATIFIED_TROPO_MISSING".to_owned(),
                    severity: InsarPhysicalWarningSeverity::Warning,
                    preset_id: Some(preset_id),
                    field: "tropo_method".to_owned(),
                    message: "Tropospheric delay correction is disabled on a steep volcanic edifice where stratified atmosphere mimics magma inflation.".to_owned(),
                    mitigation: "Enable mintpy.troposphericDelay.method = pyaps (ERA5) or gacos.".to_owned(),
                });
            }
            if input.shadow_mask == Some(false) {
                warnings.push(InsarPhysicalWarning {
                    code: "INSAR_WARN_SHADOW_MASK_DISABLED".to_owned(),
                    severity: InsarPhysicalWarningSeverity::Warning,
                    preset_id: Some(preset_id),
                    field: "shadow_mask".to_owned(),
                    message: "Disabling shadowMask on steep volcanic caldera rims retains geometric layover/shadow artifacts.".to_owned(),
                    mitigation: "Enable mintpy.networkInversion.shadowMask = yes.".to_owned(),
                });
            }
        }
        InsarStudyAreaPresetId::MiningLargeGradientCollapse => {
            let max_days = match band {
                InsarSensorBand::CBand => 24.0,
                InsarSensorBand::LBand => 48.0,
            };
            if let Some(days) = input.network_temp_base_max_days {
                if days.is_finite() && days > max_days {
                    warnings.push(InsarPhysicalWarning {
                        code: "INSAR_WARN_MINING_TEMPORAL_BASELINE_TOO_LONG".to_owned(),
                        severity: InsarPhysicalWarningSeverity::Warning,
                        preset_id: Some(preset_id),
                        field: "network_temp_base_max".to_owned(),
                        message: format!(
                            "Temporal baseline cap ({days:.0} d) exceeds the recommended {} limit ({max_days:.0} d) for rapid mining collapse.",
                            band.as_str()
                        ),
                        mitigation: format!(
                            "Cap mintpy.network.tempBaseMax <= {max_days:.0} d with connNumMax=2, or escalate to POT."
                        ),
                    });
                }
            }
            if input.network_conn_num_max.is_some_and(|c| c <= 2)
                && matches!(
                    unwrap.as_deref(),
                    Some("phase_closure" | "bridging+phase_closure" | "bridging_phase_closure")
                )
            {
                warnings.push(InsarPhysicalWarning {
                    code: "INSAR_WARN_PHASE_CLOSURE_LOW_REDUNDANCY".to_owned(),
                    severity: InsarPhysicalWarningSeverity::Warning,
                    preset_id: Some(preset_id),
                    field: "unwrap_error_method".to_owned(),
                    message: "phase_closure lacks closed-triangle redundancy on connNumMax <= 2 mining chains.".to_owned(),
                    mitigation: "Use mintpy.unwrapError.method = bridging (with SNAPHU conncomp).".to_owned(),
                });
            }
        }
        InsarStudyAreaPresetId::PermafrostSeasonalFreezeThaw => {
            if let Some(ref d) = deramp {
                if d != "no" {
                    warnings.push(InsarPhysicalWarning {
                        code: "INSAR_WARN_DERAMP_REMOVES_REGIONAL_SIGNAL".to_owned(),
                        severity: InsarPhysicalWarningSeverity::Critical,
                        preset_id: Some(preset_id),
                        field: "deramp".to_owned(),
                        message: format!(
                            "deramp = '{d}' removes broad regional permafrost subsidence and seasonal heave gradients."
                        ),
                        mitigation: "Set mintpy.deramp = no and enable mintpy.solidEarthTides = yes.".to_owned(),
                    });
                }
            }
            if matches!(tropo.as_deref(), Some("no")) {
                warnings.push(InsarPhysicalWarning {
                    code: "INSAR_WARN_STRATIFIED_TROPO_MISSING".to_owned(),
                    severity: InsarPhysicalWarningSeverity::Warning,
                    preset_id: Some(preset_id),
                    field: "tropo_method".to_owned(),
                    message: "Tropospheric delay correction is disabled on an alpine/arctic permafrost stack.".to_owned(),
                    mitigation: "Enable mintpy.troposphericDelay.method = pyaps (ERA5).".to_owned(),
                });
            }
            let min_span_yr = match band {
                InsarSensorBand::CBand => 2.0,
                InsarSensorBand::LBand => 1.5,
            };
            if let Some(span_yr) = input.stack_span_years {
                if span_yr.is_finite() && span_yr < min_span_yr {
                    warnings.push(InsarPhysicalWarning {
                        code: "INSAR_WARN_PERMAFROST_SHORT_TIME_SPAN".to_owned(),
                        severity: InsarPhysicalWarningSeverity::Warning,
                        preset_id: Some(preset_id),
                        field: "stack_span_years".to_owned(),
                        message: format!(
                            "Time-series span ({span_yr:.2} yr) is shorter than {min_span_yr:.1} years for {}; secular permafrost trend cannot be cleanly separated from seasonal freeze-thaw.",
                            band.as_str()
                        ),
                        mitigation: "Extend stack to >= 2.0 years (C-band) or >= 1.5 years (L-band) with annual winter-to-winter pairs and timeFunc.periodic = 1.0,0.5.".to_owned(),
                    });
                }
            }
        }
        InsarStudyAreaPresetId::EarthquakeCoPostseismic => {
            if let Some(ref d) = deramp {
                if d != "no" {
                    warnings.push(InsarPhysicalWarning {
                        code: "INSAR_WARN_DERAMP_REMOVES_REGIONAL_SIGNAL".to_owned(),
                        severity: InsarPhysicalWarningSeverity::Critical,
                        preset_id: Some(preset_id),
                        field: "deramp".to_owned(),
                        message: format!(
                            "deramp = '{d}' fits and removes the genuine long-wavelength elastic coseismic deformation field."
                        ),
                        mitigation: "Set mintpy.deramp = no and use solidEarthTides + split_spectrum + pyaps.".to_owned(),
                    });
                }
            }
            let missing_step = input
                .topographic_residual_step_func_date
                .as_deref()
                .map(|s| s.trim().is_empty() || s.trim().eq_ignore_ascii_case("no"))
                .unwrap_or(true);
            if missing_step {
                warnings.push(InsarPhysicalWarning {
                    code: "INSAR_WARN_COSEISMIC_STEP_DATE_MISSING".to_owned(),
                    severity: InsarPhysicalWarningSeverity::Warning,
                    preset_id: Some(preset_id),
                    field: "topographic_residual_step_func_date".to_owned(),
                    message: "Mainshock stepFuncDate is unset for an earthquake coseismic/postseismic stack.".to_owned(),
                    mitigation: "Set mintpy.topographicResidual.stepFuncDate to the mainshock date (YYYYMMDD or YYYYMMDDTHHMM) and optionally configure mintpy.timeFunc.log.".to_owned(),
                });
            }
        }
    }

    warnings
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

/// Validate `mintpy.timeFunc.log` syntax (MintPy 1.6+): `no` or semicolon-separated event clauses
/// of the form `<onset_date>,<tau_days>[,<tau_days>...]` (e.g. `20190704,30;20190706,60` or `20190706,30,120`).
fn validate_time_func_log(field: &str, value: &str) -> Result<(), String> {
    if value
        .chars()
        .any(|c| c.is_control() || matches!(c, '=' | '#' | '\u{0085}' | '\u{2028}' | '\u{2029}'))
    {
        return Err(format!(
            "Invalid {field}: contains forbidden control or cfg syntax characters"
        ));
    }
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("no") {
        return Ok(());
    }
    for clause in trimmed.split(';') {
        let clause = clause.trim();
        if clause.is_empty() {
            return Err(format!(
                "Invalid {field} value '{trimmed}': empty event clause around ';'"
            ));
        }
        let tokens: Vec<&str> = clause.split(',').collect();
        if tokens.len() < 2 {
            return Err(format!(
                "Invalid {field} clause '{clause}': expected YYYYMMDD,tau_days[,tau_days...]"
            ));
        }
        let date_tok = tokens[0].trim();
        if !is_valid_step_date_token(date_tok) {
            return Err(format!(
                "Invalid {field} onset date '{date_tok}': expected YYYYMMDD or YYYYMMDDTHHMM"
            ));
        }
        for tau_tok in &tokens[1..] {
            let tau_tok = tau_tok.trim();
            if tau_tok.is_empty() || !tau_tok.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
                return Err(format!(
                    "Invalid {field} decay constant '{tau_tok}': expected positive finite number"
                ));
            }
            let tau: f64 = tau_tok.parse().map_err(|_| {
                format!("Invalid {field} decay constant '{tau_tok}': not a valid number")
            })?;
            if !tau.is_finite() || tau <= 0.0 {
                return Err(format!(
                    "Invalid {field} decay constant '{tau_tok}': must be > 0"
                ));
            }
        }
    }
    Ok(())
}

/// Validate `mintpy.networkInversion.weightFunc` and `mintpy.networkInversion.maskDataset` against strict allowlists.
pub fn validate_inversion_config_whitelist(
    inversion_weight_func: Option<&str>,
    inversion_mask_dataset: Option<&str>,
) -> Result<(), String> {
    const WEIGHT_FUNC_ALLOWLIST: &[&str] = &["var", "fim", "coh", "no"];
    const MASK_DATASET_ALLOWLIST: &[&str] = &[
        "no",
        "coherence",
        "connectComponent",
        "avgSpatialCoh",
        "waterMask",
        "offsetSNR",
    ];
    if let Some(wf) = inversion_weight_func {
        ensure_no_cfg_injection("inversion_weight_func", wf)?;
        let norm = wf.trim().to_ascii_lowercase();
        if !WEIGHT_FUNC_ALLOWLIST.contains(&norm.as_str()) {
            return Err(format!(
                "Invalid inversion_weight_func value '{wf}': allowed values are {WEIGHT_FUNC_ALLOWLIST:?}"
            ));
        }
    }
    if let Some(md) = inversion_mask_dataset {
        ensure_no_cfg_injection("inversion_mask_dataset", md)?;
        let trimmed = md.trim();
        let matched = MASK_DATASET_ALLOWLIST
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(trimmed));
        if !matched {
            return Err(format!(
                "Invalid inversion_mask_dataset value '{md}': allowed values are {MASK_DATASET_ALLOWLIST:?}"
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

/// Validate extended Slice 1 MintPy `.cfg` fields without breaking existing `PresetConfigWhitelistInput` callers.
#[allow(clippy::too_many_arguments)]
pub fn validate_extended_cfg_fields(
    ionospheric_delay_method: Option<&str>,
    time_func_log: Option<&str>,
    residual_rms_cutoff: Option<f64>,
    min_temp_coh: Option<f64>,
    reference_min_coherence: Option<f64>,
    topographic_residual_poly_order: Option<u32>,
    time_func_polynomial: Option<u32>,
    sensor_band: Option<&str>,
) -> Result<(), String> {
    const IONO_ALLOWLIST: &[&str] = &["no", "split_spectrum"];

    if let Some(iono) = ionospheric_delay_method {
        validate_allowlist("ionospheric_delay_method", iono, IONO_ALLOWLIST)?;
    }
    if let Some(log_spec) = time_func_log {
        validate_time_func_log("time_func_log", log_spec)?;
    }
    if let Some(cutoff) = residual_rms_cutoff {
        if !cutoff.is_finite() || cutoff <= 0.0 || cutoff > 100.0 {
            return Err(format!(
                "Invalid residual_rms_cutoff '{cutoff}': must be finite and in (0, 100]"
            ));
        }
    }
    if let Some(coh) = min_temp_coh {
        if !coh.is_finite() || !(0.0..=1.0).contains(&coh) {
            return Err(format!(
                "Invalid min_temp_coh '{coh}': must be finite and in [0.0, 1.0]"
            ));
        }
    }
    if let Some(ref_coh) = reference_min_coherence {
        if !ref_coh.is_finite() || !(0.0..=1.0).contains(&ref_coh) {
            return Err(format!(
                "Invalid reference_min_coherence '{ref_coh}': must be finite and in [0.0, 1.0]"
            ));
        }
    }
    if let Some(poly) = topographic_residual_poly_order {
        if poly == 0 || poly > 4 {
            return Err(format!(
                "Invalid topographic_residual_poly_order '{poly}': expected 1..=4"
            ));
        }
    }
    if let Some(poly) = time_func_polynomial {
        if poly == 0 || poly > 4 {
            return Err(format!(
                "Invalid time_func_polynomial '{poly}': expected 1..=4"
            ));
        }
    }
    if let Some(band_raw) = sensor_band {
        ensure_no_cfg_injection("sensor_band", band_raw)?;
        if !band_raw.trim().is_empty() && InsarSensorBand::from_str_band(band_raw).is_none() {
            return Err(format!(
                "Unsupported sensor_band '{band_raw}': expected c_band or l_band"
            ));
        }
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
    fn embedded_json_contract_parses_and_validates_cleanly() {
        let reg = load_embedded_preset_registry()
            .expect("embedded contracts/v3/insar-scenario-presets.v1.json must be valid");
        assert_eq!(reg.schema_version, "1.0.0");
        assert_eq!(reg.contract_id, "eostage.insar.scenario_presets.v1");
        assert_eq!(reg.scenarios.len(), 6);

        let eq = get_insar_study_area_preset(InsarStudyAreaPresetId::EarthquakeCoPostseismic);
        assert_eq!(
            eq.workflow_mode,
            InsarWorkflowMode::DinsarSinglePairOrMintpyPostseismic
        );
        assert!(eq.dinsar_preset.is_some());

        let urban = get_insar_study_area_preset(InsarStudyAreaPresetId::UrbanSubsidence);
        assert_eq!(urban.workflow_mode, InsarWorkflowMode::MintpySbas);
        assert!(!urban.label_ja.is_empty());
        assert!(!urban.validity_boundaries.is_empty());
        assert!(!urban.failure_warnings.is_empty());
    }

    #[test]
    fn returns_all_six_unique_presets_with_valid_whitelisted_defaults() {
        let presets = all_insar_study_area_presets();
        assert_eq!(presets.len(), 6);

        let ids: HashSet<InsarStudyAreaPresetId> = presets.iter().map(|p| p.id).collect();
        assert_eq!(ids.len(), 6);

        for preset in &presets {
            assert!(!preset.label_zh.is_empty());
            assert!(!preset.label_en.is_empty());
            assert!(!preset.label_ja.is_empty());
            assert!(!preset.recommended_sensors.is_empty());
            assert!(!preset.typical_regions.is_empty());
            assert!(!preset.validity_boundaries.is_empty());
            assert!(!preset.failure_warnings.is_empty());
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
    fn extended_cfg_validation_accepts_valid_and_rejects_bad_values() {
        assert!(validate_extended_cfg_fields(
            Some("split_spectrum"),
            Some("20190705,30.0"),
            Some(3.0),
            Some(0.65),
            Some(0.85),
            Some(2),
            Some(1),
            Some("l_band"),
        )
        .is_ok());

        assert!(validate_extended_cfg_fields(
            Some("split_spectrum\nmalicious=1"),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .is_err());
        assert!(validate_extended_cfg_fields(
            None,
            Some("20190705"),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .is_err());
        assert!(validate_extended_cfg_fields(
            None,
            Some("20190705,-5.0"),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .is_err());
        assert!(
            validate_extended_cfg_fields(None, None, Some(0.0), None, None, None, None, None)
                .is_err()
        );
        assert!(
            validate_extended_cfg_fields(None, None, None, Some(1.5), None, None, None, None)
                .is_err()
        );
        assert!(validate_extended_cfg_fields(
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some("x_band"),
        )
        .is_err());
    }

    #[test]
    fn physical_warnings_trigger_on_validity_boundary_violations() {
        // 1. C-band fringe aliasing > 1.38 cm/px vs L-band tolerance up to 5.96 cm/px
        let c_alias = evaluate_preset_physical_warnings(&InsarPhysicalWarningCheckInput {
            preset_id: Some(InsarStudyAreaPresetId::MiningLargeGradientCollapse),
            band: Some(InsarSensorBand::CBand),
            estimated_gradient_cm_per_px: Some(2.5),
            network_temp_base_max_days: Some(48.0),
            network_conn_num_max: Some(2),
            unwrap_error_method: Some("bridging+phase_closure".to_owned()),
            ..Default::default()
        });
        let c_codes: HashSet<&str> = c_alias.iter().map(|w| w.code.as_str()).collect();
        assert!(c_codes.contains("INSAR_WARN_FRINGE_ALIASING_POT_REQUIRED"));
        assert!(c_codes.contains("INSAR_WARN_MINING_TEMPORAL_BASELINE_TOO_LONG"));
        assert!(c_codes.contains("INSAR_WARN_PHASE_CLOSURE_LOW_REDUNDANCY"));

        let l_ok_grad = evaluate_preset_physical_warnings(&InsarPhysicalWarningCheckInput {
            preset_id: Some(InsarStudyAreaPresetId::MiningLargeGradientCollapse),
            band: Some(InsarSensorBand::LBand),
            estimated_gradient_cm_per_px: Some(2.5),
            network_temp_base_max_days: Some(48.0),
            ionospheric_delay_method: Some("split_spectrum".to_owned()),
            ..Default::default()
        });
        assert!(l_ok_grad.is_empty(), "L-band should tolerate 2.5 cm/px");

        // 2. Volcanic height_correlation and missing tropo
        let volc_hc = evaluate_preset_physical_warnings(&InsarPhysicalWarningCheckInput {
            preset_id: Some(InsarStudyAreaPresetId::VolcanicDeformation),
            tropo_method: Some("height_correlation".to_owned()),
            shadow_mask: Some(false),
            ..Default::default()
        });
        assert!(volc_hc
            .iter()
            .any(|w| w.code == "INSAR_WARN_HEIGHT_CORRELATION_FORBIDDEN"
                && w.severity == InsarPhysicalWarningSeverity::Critical));
        assert!(volc_hc
            .iter()
            .any(|w| w.code == "INSAR_WARN_SHADOW_MASK_DISABLED"));

        let volc_no_tropo = evaluate_preset_physical_warnings(&InsarPhysicalWarningCheckInput {
            preset_id: Some(InsarStudyAreaPresetId::VolcanicDeformation),
            tropo_method: Some("no".to_owned()),
            ..Default::default()
        });
        assert!(volc_no_tropo
            .iter()
            .any(|w| w.code == "INSAR_WARN_STRATIFIED_TROPO_MISSING"));

        // 3. Permafrost deramp + short span + missing tropo
        let perm = evaluate_preset_physical_warnings(&InsarPhysicalWarningCheckInput {
            preset_id: Some(InsarStudyAreaPresetId::PermafrostSeasonalFreezeThaw),
            deramp: Some("linear".to_owned()),
            tropo_method: Some("no".to_owned()),
            stack_span_years: Some(0.9),
            ..Default::default()
        });
        let p_codes: HashSet<&str> = perm.iter().map(|w| w.code.as_str()).collect();
        assert!(p_codes.contains("INSAR_WARN_DERAMP_REMOVES_REGIONAL_SIGNAL"));
        assert!(p_codes.contains("INSAR_WARN_STRATIFIED_TROPO_MISSING"));
        assert!(p_codes.contains("INSAR_WARN_PERMAFROST_SHORT_TIME_SPAN"));

        // 4. Earthquake deramp + missing stepFuncDate + L-band ionosphere off
        let eq = evaluate_preset_physical_warnings(&InsarPhysicalWarningCheckInput {
            preset_id: Some(InsarStudyAreaPresetId::EarthquakeCoPostseismic),
            band: Some(InsarSensorBand::LBand),
            deramp: Some("quadratic".to_owned()),
            ionospheric_delay_method: Some("no".to_owned()),
            ..Default::default()
        });
        let e_codes: HashSet<&str> = eq.iter().map(|w| w.code.as_str()).collect();
        assert!(e_codes.contains("INSAR_WARN_DERAMP_REMOVES_REGIONAL_SIGNAL"));
        assert!(e_codes.contains("INSAR_WARN_COSEISMIC_STEP_DATE_MISSING"));
        assert!(e_codes.contains("INSAR_WARN_LBAND_IONOSPHERE_DISABLED"));

        // 5. Alpine oversized connCompMinArea + conncomp absent downgrade
        let alpine = evaluate_preset_physical_warnings(&InsarPhysicalWarningCheckInput {
            preset_id: Some(InsarStudyAreaPresetId::AlpineVegetatedLandslide),
            unwrap_conn_comp_min_area: Some(2500.0),
            unwrap_error_method: Some("bridging+phase_closure".to_owned()),
            has_conncomp_all: Some(false),
            ..Default::default()
        });
        let a_codes: HashSet<&str> = alpine.iter().map(|w| w.code.as_str()).collect();
        assert!(a_codes.contains("INSAR_WARN_CONNCOMP_MIN_AREA_TOO_LARGE"));
        assert!(a_codes.contains("INSAR_WARN_CONNCOMP_MISSING_DOWNGRADE"));
    }

    #[test]
    fn time_func_log_accepts_mintpy_16_semicolon_and_multi_tau_clauses() {
        assert!(validate_extended_cfg_fields(
            None,
            Some("20190704,30;20190706,60"),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .is_ok());
        assert!(validate_extended_cfg_fields(
            None,
            Some("20190706,30,120"),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .is_ok());
        for bad in [
            "20190704",
            "20190704,0",
            "20190704,-10",
            "20190704,30;",
            ";20190704,30",
            "20190704,30\nevil=1",
            "20190704,30#comment",
            "20190704,30=1",
        ] {
            assert!(
                validate_extended_cfg_fields(None, Some(bad), None, None, None, None, None, None)
                    .is_err(),
                "malformed time_func_log '{bad}' must be rejected"
            );
        }
    }

    #[test]
    fn inversion_config_whitelist_and_registry_bounds_reject_invalid_values() {
        assert!(validate_inversion_config_whitelist(Some("var"), Some("coherence")).is_ok());
        assert!(validate_inversion_config_whitelist(Some("fim"), Some("connectComponent")).is_ok());
        assert!(validate_inversion_config_whitelist(Some("invalid"), None).is_err());
        assert!(validate_inversion_config_whitelist(None, Some("coherence\nevil=1")).is_err());

        let mut bad_reg = load_embedded_preset_registry().expect("valid registry");
        bad_reg.scenarios[0].mintpy.network_min_coherence = 1.5;
        assert!(validate_preset_registry(&bad_reg).is_err());

        let mut bad_looks = load_embedded_preset_registry().expect("valid registry");
        bad_looks.scenarios[0].hyp3.looks = "99x99".to_owned();
        assert!(validate_preset_registry(&bad_looks).is_err());

        let mut bad_wf = load_embedded_preset_registry().expect("valid registry");
        bad_wf.scenarios[0].mintpy.inversion_weight_func = "bogus".to_owned();
        assert!(validate_preset_registry(&bad_wf).is_err());
    }

    #[test]
    fn permafrost_span_warning_is_band_aware() {
        let c_short = evaluate_preset_physical_warnings(&InsarPhysicalWarningCheckInput {
            preset_id: Some(InsarStudyAreaPresetId::PermafrostSeasonalFreezeThaw),
            band: Some(InsarSensorBand::CBand),
            stack_span_years: Some(1.8),
            ..Default::default()
        });
        assert!(c_short
            .iter()
            .any(|w| w.code == "INSAR_WARN_PERMAFROST_SHORT_TIME_SPAN"));

        let l_ok = evaluate_preset_physical_warnings(&InsarPhysicalWarningCheckInput {
            preset_id: Some(InsarStudyAreaPresetId::PermafrostSeasonalFreezeThaw),
            band: Some(InsarSensorBand::LBand),
            stack_span_years: Some(1.8),
            ionospheric_delay_method: Some("split_spectrum".to_owned()),
            ..Default::default()
        });
        assert!(!l_ok
            .iter()
            .any(|w| w.code == "INSAR_WARN_PERMAFROST_SHORT_TIME_SPAN"));

        let l_short = evaluate_preset_physical_warnings(&InsarPhysicalWarningCheckInput {
            preset_id: Some(InsarStudyAreaPresetId::PermafrostSeasonalFreezeThaw),
            band: Some(InsarSensorBand::LBand),
            stack_span_years: Some(1.2),
            ionospheric_delay_method: Some("split_spectrum".to_owned()),
            ..Default::default()
        });
        assert!(l_short
            .iter()
            .any(|w| w.code == "INSAR_WARN_PERMAFROST_SHORT_TIME_SPAN"));
    }

    #[test]
    fn tauri_command_matches_ssot_catalog() {
        assert_eq!(
            list_insar_study_area_presets(),
            all_insar_study_area_presets()
        );
    }
}
