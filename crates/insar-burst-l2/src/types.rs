use std::collections::BTreeMap;
use std::path::PathBuf;

use insar_s1_safe::types::{PassDirection, Platform, Polarization, Subswath, UtcTimestamp};
use serde::{Deserialize, Serialize};

use crate::esd::EsdQcReport;
use crate::geocode::{GeocodeConfig, GeocodeQcReport};
use crate::goldstein::GoldsteinConfig;
use crate::subswath_merge::SubswathMergeQcReport;
use crate::unwrap::{UnwrapConfig, UnwrapQcReport};

/// Geometry projection mode for coregistration and reference phase computation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum GeometryMode {
    /// Two-stage 3-height quadratic LUT coupled with per-pixel DEM fixed-point iteration.
    #[default]
    TwoStageLut,
    /// Full exact Newton Range-Doppler forward/inverse solution at every pixel.
    ExactPerPixel,
}

/// Window function used for 8-tap separable sinc resampling.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum SincWindow {
    /// Knab sampling window with oversampling parameter `nu` (default 0.25).
    Knab { nu: f64 },
    /// Raised-cosine taper window with roll-off factor `alpha` in `[0.0, 1.0]`.
    RaisedCosine { alpha: f64 },
}

impl Default for SincWindow {
    fn default() -> Self {
        Self::Knab { nu: 0.25 }
    }
}

/// Optional burst selection criteria when an XML file describes multiple products or bursts.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BurstSelector {
    pub subswath: Option<Subswath>,
    pub polarization: Option<Polarization>,
    pub relative_burst_id: Option<u32>,
    pub burst_index: Option<usize>,
    pub azimuth_time: Option<UtcTimestamp>,
}

fn default_true() -> bool {
    true
}

/// Input specification for single-burst TOPS D-InSAR interferogram generation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BurstIfgRequest {
    pub master_tiff: PathBuf,
    pub master_xml: PathBuf,
    pub secondary_tiff: PathBuf,
    pub secondary_xml: PathBuf,
    pub master_eof: Option<PathBuf>,
    pub secondary_eof: Option<PathBuf>,
    pub dem_path: Option<PathBuf>,
    pub output_dir: PathBuf,
    pub rslc_output_dir: Option<PathBuf>,
    pub master_burst_selector: Option<BurstSelector>,
    pub secondary_burst_selector: Option<BurstSelector>,
    pub multilook_range: usize,
    pub multilook_azimuth: usize,
    pub coherence_window_range: Option<usize>,
    pub coherence_window_azimuth: Option<usize>,
    pub geometry_mode: GeometryMode,
    pub sinc_window: SincWindow,
    pub allow_zero_temporal_baseline: bool,
    pub overwrite: bool,
    pub write_rslc: bool,
    #[serde(default = "default_true")]
    pub include_preview_legend: bool,
    #[serde(default)]
    pub goldstein: GoldsteinConfig,
    #[serde(default)]
    pub unwrap: UnwrapConfig,
    #[serde(default)]
    pub geocode: GeocodeConfig,
    #[serde(default = "default_true")]
    pub run_unwrap: bool,
}

impl BurstIfgRequest {
    /// Creates a request with standard IW defaults (10x2 multilook, Knab nu=0.25, two-stage LUT).
    pub fn new(
        master_tiff: PathBuf,
        master_xml: PathBuf,
        secondary_tiff: PathBuf,
        secondary_xml: PathBuf,
        output_dir: PathBuf,
    ) -> Self {
        Self {
            master_tiff,
            master_xml,
            secondary_tiff,
            secondary_xml,
            master_eof: None,
            secondary_eof: None,
            dem_path: None,
            output_dir,
            rslc_output_dir: None,
            master_burst_selector: None,
            secondary_burst_selector: None,
            multilook_range: 10,
            multilook_azimuth: 2,
            coherence_window_range: None,
            coherence_window_azimuth: None,
            geometry_mode: GeometryMode::TwoStageLut,
            sinc_window: SincWindow::default(),
            allow_zero_temporal_baseline: false,
            overwrite: false,
            write_rslc: false,
            include_preview_legend: true,
            goldstein: GoldsteinConfig::default(),
            unwrap: UnwrapConfig::default(),
            geocode: GeocodeConfig::default(),
            run_unwrap: true,
        }
    }
}

/// Progress notification emitted across pipeline stages.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageProgress {
    pub stage: String,
    pub fraction: f64,
    pub message: String,
}

/// Relative path, size, and SHA-256 checksum for an emitted output artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactEntry {
    pub rel_path: String,
    pub bytes: u64,
    pub sha256: String,
}

/// Read-only validated plan produced by `preflight_burst_pair` with zero disk side effects.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreflightPlan {
    pub master_burst_id: String,
    pub secondary_burst_id: String,
    pub platform: Platform,
    pub subswath: Subswath,
    pub polarization: Polarization,
    pub pass_direction: PassDirection,
    pub master_lines: usize,
    pub master_samples: usize,
    pub secondary_lines: usize,
    pub secondary_samples: usize,
    pub output_height: usize,
    pub output_width: usize,
    pub temporal_baseline_days: f64,
    pub master_orbit_source: String,
    pub secondary_orbit_source: String,
    pub dem_source: String,
    pub dem_coverage_estimate: f64,
    pub warnings: Vec<String>,
}

/// Machine-readable quality control report written to `burst_ifg_qc.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BurstIfgQcReport {
    pub schema_version: u32,
    pub master_burst_id: String,
    pub secondary_burst_id: String,
    pub platform: String,
    pub subswath: String,
    pub polarization: String,
    pub pass_direction: String,
    pub master_date: String,
    pub secondary_date: String,
    pub radar_wavelength_m: f64,
    pub multilook: [usize; 2],
    pub coherence_window: [usize; 2],
    pub output_shape: [usize; 2],
    pub footprint_wgs84_bbox: [f64; 4],
    pub temporal_baseline_days: f64,
    pub perp_baseline_m: f64,
    pub parallel_baseline_m: f64,
    pub master_orbit_source: String,
    pub secondary_orbit_source: String,
    pub dem_source: String,
    pub dem_coverage_ratio: f64,
    pub mean_range_offset_px: f64,
    pub mean_azimuth_offset_px: f64,
    pub coreg_lut_max_residual_px: f64,
    pub warnings: Vec<String>,
    pub valid_pixel_ratio: f64,
    pub mean_coherence: f64,
    pub median_coherence: f64,
    pub p90_coherence: f64,
    #[serde(default)]
    pub goldstein_enabled: bool,
    #[serde(default)]
    pub goldstein_mean_alpha: f64,
    #[serde(default)]
    pub unwrap_qc: Option<UnwrapQcReport>,
    #[serde(default)]
    pub geocode_qc: Option<GeocodeQcReport>,
    #[serde(default)]
    pub esd_qc: Option<EsdQcReport>,
    #[serde(default)]
    pub subswath_merge_qc: Option<SubswathMergeQcReport>,
    pub elapsed_ms_by_stage: BTreeMap<String, u64>,
    pub total_elapsed_ms: u64,
    pub artifacts: Vec<ArtifactEntry>,
}

/// Metadata written alongside optional CInt16 RSLC output.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RslcMeta {
    pub schema_version: u32,
    pub master_ref_id: String,
    pub secondary_burst_id: String,
    pub orbit_source: String,
    pub amplitude_scale: f64,
    pub nodata_sentinel: [i16; 2],
    pub lines: usize,
    pub samples: usize,
    pub sha256: String,
}

/// Result returned by `run_single_burst_dinsar`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BurstIfgResult {
    pub output_dir: PathBuf,
    pub qc_report: BurstIfgQcReport,
    pub wrapped_phase_tif: PathBuf,
    pub coherence_tif: PathBuf,
    pub amplitude_db_tif: PathBuf,
    pub wrapped_phase_preview_png: PathBuf,
    pub coherence_preview_png: PathBuf,
    pub filtered_phase_preview_png: Option<PathBuf>,
    pub unwrapped_phase_preview_png: Option<PathBuf>,
    pub los_displacement_preview_png: Option<PathBuf>,
    pub los_displacement_map_3857_png: Option<PathBuf>,
    pub wrapped_phase_map_3857_png: Option<PathBuf>,
    pub coherence_map_3857_png: Option<PathBuf>,
    pub los_displacement_wgs84_tif: Option<PathBuf>,
    pub unwrapped_phase_wgs84_tif: Option<PathBuf>,
    pub wrapped_phase_wgs84_tif: Option<PathBuf>,
    pub coherence_wgs84_tif: Option<PathBuf>,
    pub qc_json_path: PathBuf,
    pub rslc_tif: Option<PathBuf>,
    pub rslc_meta_json: Option<PathBuf>,
}
