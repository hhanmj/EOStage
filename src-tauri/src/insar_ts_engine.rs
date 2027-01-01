//! Co-sourced scientific InSAR time-series query engine and deterministic
//! physical-invariant auditor.
//!
//! Both desktop Tauri IPC (`insar_ts_commands.rs`) and local Agent MCP bridge
//! tools (`acp_mcp_bridge.rs`) delegate to this single module so coordinate
//! validation, workspace confinement, unit conversion, OLS fitting, WGS84
//! geodesic transect math, and invariant checks never drift between surfaces.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use insar_gis::process_tree::{run_command_in_process_tree, ProcessTreeController};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::acp_mcp_bridge::resolve_workspace_relative_path;
use crate::external_gis_bridge::{
    discover_conda_environments, load_external_gis_prefs, redact_sensitive_text,
    resolve_conda_env_python,
};
use crate::insar_mintpy::{
    configure_isolated_conda_command, materialize_worker_script, write_atomic_json,
};

pub const DEFAULT_C_BAND_WAVELENGTH_M: f64 = 0.055_465_76;
pub const DEFAULT_L_BAND_WAVELENGTH_M: f64 = 0.238_403_5;
pub const LOS_SIGN_POSITIVE_TOWARD_SATELLITE: &str = "positive_toward_satellite";

pub const REF_TCOH_MIN_THRESHOLD: f64 = 0.70;
pub const REF_DATE_ZERO_EPS_M: f64 = 1e-6;
pub const ALIAS_WARN_FRACTION: f64 = 0.80;

pub const MIN_PROFILE_SAMPLES: usize = 2;
pub const MAX_PROFILE_SAMPLES: usize = 512;
pub const DEFAULT_PROFILE_SAMPLES: usize = 64;
pub const MAX_PROFILE_SWATH_M: f64 = 5_000.0;

pub const WORKER_TIMEOUT_SECS: u64 = 30;
pub const WORKER_STDOUT_CAP_BYTES: usize = 2 * 1024 * 1024;
const WORKER_CACHE_DIR: &str = "insar_mintpy";
const EARTH_MEAN_RADIUS_KM: f64 = 6_371.008_8;
const WGS84_SEMI_MAJOR_M: f64 = 6_378_137.0;
const WGS84_FLATTENING: f64 = 1.0 / 298.257_223_563;
const WAVELENGTH_MATCH_TOL_M: f64 = 0.005;
const GRID_FLOAT_TOL: f64 = 1e-9;

pub const INV_SIGN_001: &str = "INV-SIGN-001";
pub const INV_ALIAS_002: &str = "INV-ALIAS-002";
pub const INV_CRS_003: &str = "INV-CRS-003";
pub const INV_REF_004: &str = "INV-REF-004";
pub const INV_EPOCH_005: &str = "INV-EPOCH-005";
pub const INV_ORBIT_006: &str = "INV-ORBIT-006";
pub const INV_BOUNDS_007: &str = "INV-BOUNDS-007";

/// Structured error returned by the co-sourced time-series query engine.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TsEngineError {
    pub code: String,
    pub message: String,
}

impl TsEngineError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for TsEngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for TsEngineError {}

impl From<TsEngineError> for String {
    fn from(err: TsEngineError) -> Self {
        err.to_string()
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InvariantSeverity {
    Info,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InvariantFlag {
    pub code: String,
    pub severity: InvariantSeverity,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measured_value: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threshold: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum FitModel {
    #[default]
    Linear,
    LinearSeasonal,
    LinearStep,
}

impl FitModel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::LinearSeasonal => "linear_seasonal",
            Self::LinearStep => "linear_step",
        }
    }

    pub fn from_str_checked(raw: &str) -> Result<Self, TsEngineError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "linear" => Ok(Self::Linear),
            "linear_seasonal" => Ok(Self::LinearSeasonal),
            "linear_step" => Ok(Self::LinearStep),
            other => Err(TsEngineError::new(
                "INVALID_FIT_MODEL",
                format!(
                    "unsupported fit_model '{other}'; expected one of linear, linear_seasonal, linear_step"
                ),
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QueryStatus {
    Ok,
    MaskedNodata,
    OutOfBounds,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AliasingRisk {
    None,
    Warn,
    Exceeded,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryPointRequest {
    #[serde(default)]
    pub mintpy_rel_dir: Option<String>,
    #[serde(default)]
    pub cf_grid_rel_path: Option<String>,
    #[serde(default)]
    pub lat: Option<f64>,
    #[serde(default)]
    pub lon: Option<f64>,
    #[serde(default)]
    pub row: Option<i64>,
    #[serde(default)]
    pub col: Option<i64>,
    #[serde(default)]
    pub fit_model: Option<FitModel>,
    #[serde(default)]
    pub step_date: Option<String>,
    #[serde(default)]
    pub compare_ref_lat: Option<f64>,
    #[serde(default)]
    pub compare_ref_lon: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryPointResponse {
    pub status: QueryStatus,
    pub row: Option<i64>,
    pub col: Option<i64>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub unit: String,
    pub los_sign: String,
    pub wavelength_m: Option<f64>,
    pub orbit_direction: Option<String>,
    pub reference_date: Option<String>,
    pub reference_y: Option<i64>,
    pub reference_x: Option<i64>,
    pub reference_lat: Option<f64>,
    pub reference_lon: Option<f64>,
    pub compare_reference_applied: bool,
    pub velocity_mm_yr: Option<f64>,
    pub velocity_std_mm_yr: Option<f64>,
    pub fitted_velocity_mm_yr: Option<f64>,
    pub seasonal_amplitude_mm: Option<f64>,
    pub step_offset_mm: Option<f64>,
    pub temporal_coherence: Option<f64>,
    pub dem_height_m: Option<f64>,
    pub fit_model: FitModel,
    pub fit_rms_mm: Option<f64>,
    pub dates: Vec<String>,
    pub raw_mm: Vec<f64>,
    pub corrected_mm: Vec<f64>,
    pub fitted_mm: Vec<f64>,
    pub residual_mm: Vec<f64>,
    pub invariant_flags: Vec<InvariantFlag>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryProfileRequest {
    #[serde(default)]
    pub mintpy_rel_dir: Option<String>,
    #[serde(default)]
    pub cf_grid_rel_path: Option<String>,
    pub start_lat: f64,
    pub start_lon: f64,
    pub end_lat: f64,
    pub end_lon: f64,
    #[serde(default)]
    pub n_samples: Option<usize>,
    #[serde(default)]
    pub swath_width_m: Option<f64>,
    #[serde(default)]
    pub epoch_date: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileSample {
    pub index: usize,
    pub distance_km: f64,
    pub lat: f64,
    pub lon: f64,
    pub row: i64,
    pub col: i64,
    pub valid: bool,
    pub velocity_mm_yr: Option<f64>,
    pub velocity_std_mm_yr: Option<f64>,
    pub cumulative_disp_mm: Option<f64>,
    pub temporal_coherence: Option<f64>,
    pub dem_height_m: Option<f64>,
    pub adjacent_gradient_mm_per_px: Option<f64>,
    pub aliasing_risk: AliasingRisk,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryProfileResponse {
    pub status: QueryStatus,
    pub unit: String,
    pub los_sign: String,
    pub epoch_date: Option<String>,
    pub swath_width_m: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_swath_width_m: Option<f64>,
    pub total_distance_km: f64,
    pub wavelength_m: Option<f64>,
    pub orbit_direction: Option<String>,
    pub nyquist_gradient_mm_per_px: Option<f64>,
    pub max_adjacent_gradient_mm_per_px: Option<f64>,
    pub aliasing_warning_count: usize,
    pub samples: Vec<ProfileSample>,
    pub invariant_flags: Vec<InvariantFlag>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceSummaryRequest {
    #[serde(default)]
    pub mintpy_rel_dir: Option<String>,
    #[serde(default)]
    pub cf_grid_rel_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FilesPresent {
    pub velocity_h5: bool,
    pub timeseries_h5: bool,
    pub timeseries_base_h5: bool,
    pub temporal_coherence_h5: bool,
    pub mask_h5: bool,
    pub geometry_h5: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GridMetadata {
    pub n_rows: i64,
    pub n_cols: i64,
    pub crs_epsg: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crs_utm_zone: Option<String>,
    pub x_first: Option<f64>,
    pub y_first: Option<f64>,
    pub x_step: Option<f64>,
    pub y_step: Option<f64>,
    pub bounds_wgs84: Option<[f64; 4]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SensorMetadata {
    pub platform: Option<String>,
    pub wavelength_m: Option<f64>,
    pub orbit_direction: Option<String>,
    pub track_number: Option<String>,
    pub look_direction: Option<String>,
    pub los_sign: String,
    #[serde(default, skip_serializing)]
    pub los_sign_explicit: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemporalMetadata {
    pub epoch_count: usize,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub span_years: Option<f64>,
    pub reference_date: Option<String>,
    pub bperp_min_m: Option<f64>,
    pub bperp_max_m: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReferencePixelSummary {
    pub row: Option<i64>,
    pub col: Option<i64>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub temporal_coherence: Option<f64>,
    pub dem_height_m: Option<f64>,
    pub ref_ts_value_m: Option<f64>,
    #[serde(default, skip_serializing)]
    pub ref_date_found: bool,
    pub valid: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VelocityStatsMmYr {
    pub valid_pixels: usize,
    pub total_pixels: usize,
    pub valid_ratio: f64,
    pub min: Option<f64>,
    pub p2: Option<f64>,
    pub p50: Option<f64>,
    pub p98: Option<f64>,
    pub max: Option<f64>,
    pub std: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percentile_method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reservoir_sample_size: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoherenceStats {
    pub p10: Option<f64>,
    pub p50: Option<f64>,
    pub p90: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percentile_method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reservoir_sample_size: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompanionGridEntry {
    pub name: String,
    pub n_rows: i64,
    pub n_cols: i64,
    pub crs_epsg: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crs_utm_zone: Option<String>,
    pub x_first: Option<f64>,
    pub y_first: Option<f64>,
    pub x_step: Option<f64>,
    pub y_step: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceSummaryResponse {
    pub files_present: FilesPresent,
    pub grid: GridMetadata,
    pub sensor: SensorMetadata,
    pub temporal: TemporalMetadata,
    pub reference_pixel: ReferencePixelSummary,
    pub velocity_stats_mm_yr: VelocityStatsMmYr,
    pub temporal_coherence_stats: CoherenceStats,
    pub invariant_flags: Vec<InvariantFlag>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditInvariantsRequest {
    #[serde(default)]
    pub mintpy_rel_dir: Option<String>,
    #[serde(default)]
    pub cf_grid_rel_path: Option<String>,
    #[serde(default)]
    pub compare_mintpy_rel_dir: Option<String>,
    #[serde(default)]
    pub compare_cf_grid_rel_path: Option<String>,
    #[serde(default)]
    pub max_adjacent_gradient_mm_per_px: Option<f64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuditStatus {
    Pass,
    Info,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvariantCheckResult {
    pub code: String,
    pub name: String,
    pub status: AuditStatus,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measured_value: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threshold: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditInvariantsResponse {
    pub overall_status: AuditStatus,
    pub pass_count: usize,
    pub info_count: usize,
    pub warn_count: usize,
    pub fail_count: usize,
    pub checks: Vec<InvariantCheckResult>,
    pub invariant_flags: Vec<InvariantFlag>,
}

/// Validated point query passed to a `TimeSeriesBackend`.
#[derive(Debug, Clone)]
pub struct ValidatedPointQuery {
    pub row: Option<i64>,
    pub col: Option<i64>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub fit_model: FitModel,
    pub step_date: Option<String>,
    pub compare_ref_lat: Option<f64>,
    pub compare_ref_lon: Option<f64>,
}

/// Validated spatial profile query passed to a `TimeSeriesBackend`.
#[derive(Debug, Clone)]
pub struct ValidatedProfileQuery {
    pub start_lat: f64,
    pub start_lon: f64,
    pub end_lat: f64,
    pub end_lon: f64,
    pub n_samples: usize,
    pub swath_width_m: f64,
    pub epoch_date: Option<String>,
}

/// Raw meter-unit point payload produced by any backend before shared Rust post-processing.
#[derive(Debug, Clone)]
pub struct RawPointPayload {
    pub status: QueryStatus,
    pub row: Option<i64>,
    pub col: Option<i64>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub los_sign: Option<String>,
    pub los_sign_explicit: bool,
    pub wavelength_m: Option<f64>,
    pub orbit_direction: Option<String>,
    pub reference_date: Option<String>,
    pub reference_y: Option<i64>,
    pub reference_x: Option<i64>,
    pub reference_lat: Option<f64>,
    pub reference_lon: Option<f64>,
    pub ref_ts_value_m: Option<f64>,
    pub ref_temporal_coherence: Option<f64>,
    pub ref_dem_height_m: Option<f64>,
    pub ref_date_found: bool,
    pub ref_ts_nonfinite: bool,
    pub ref_tcoh_nonfinite: bool,
    pub ref_dem_nonfinite: bool,
    pub ref_masked: Option<bool>,
    pub ref_missing_or_oob: Option<bool>,
    pub has_mask: bool,
    pub compare_reference_applied: bool,
    pub velocity_m_yr: Option<f64>,
    pub velocity_std_m_yr: Option<f64>,
    pub temporal_coherence: Option<f64>,
    pub dem_height_m: Option<f64>,
    pub dates: Vec<String>,
    pub raw_m: Vec<f64>,
    pub corrected_m: Vec<f64>,
    pub n_rows: Option<i64>,
    pub n_cols: Option<i64>,
}

/// Raw profile sample payload returned by a backend before geodesic/aliasing post-processing.
#[derive(Debug, Clone)]
pub struct RawProfileSample {
    pub index: usize,
    pub lat: f64,
    pub lon: f64,
    pub row: i64,
    pub col: i64,
    pub valid: bool,
    pub velocity_m_yr: Option<f64>,
    pub velocity_std_m_yr: Option<f64>,
    pub cumulative_disp_m: Option<f64>,
    pub temporal_coherence: Option<f64>,
    pub dem_height_m: Option<f64>,
}

/// Raw profile payload returned by a backend.
#[derive(Debug, Clone)]
pub struct RawProfilePayload {
    pub status: QueryStatus,
    pub los_sign: Option<String>,
    pub los_sign_explicit: bool,
    pub epoch_date: Option<String>,
    pub effective_swath_width_m: Option<f64>,
    pub max_segment_gradient_mm_per_px: Option<f64>,
    pub wavelength_m: Option<f64>,
    pub orbit_direction: Option<String>,
    pub samples: Vec<RawProfileSample>,
    pub dates: Vec<String>,
}

/// Raw workspace summary payload returned by a backend.
#[derive(Debug, Clone)]
pub struct RawWorkspaceSummary {
    pub files_present: FilesPresent,
    pub grid: GridMetadata,
    pub companion_grids: Vec<CompanionGridEntry>,
    pub sensor: SensorMetadata,
    pub temporal: TemporalMetadata,
    pub dates: Vec<String>,
    pub reference_pixel: ReferencePixelSummary,
    pub velocity_stats_mm_yr: VelocityStatsMmYr,
    pub temporal_coherence_stats: CoherenceStats,
}

/// Validated, workspace-confined, symlink-free time-series data source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorizedTsSource {
    /// Existing MintPy output directory (dispatched to `PythonWorkerTimeSeriesBackend`).
    MintPyWorkspace(PathBuf),
    /// Native self-contained CF-1.8 NetCDF-4 `.nc` asset (dispatched to `CfGridBackend`),
    /// retaining `(workspace_root, rel_path)` and auth-time root `(dev, ino)` on Unix
    /// for dirfd-bound `openat` traversal.
    CfGridAsset {
        workspace_root: PathBuf,
        rel_path: String,
        resolved_path: PathBuf,
        #[cfg(unix)]
        root_dev_ino: Option<(u64, u64)>,
    },
}

impl AuthorizedTsSource {
    pub fn path(&self) -> &Path {
        match self {
            Self::MintPyWorkspace(p) => p.as_path(),
            Self::CfGridAsset { resolved_path, .. } => resolved_path.as_path(),
        }
    }
}

/// Pluggable read-only backend for InSAR time-series cubes.
///
/// Default engine composes `PythonWorkerTimeSeriesBackend` (MintPy directories)
/// and `CfGridBackend` (native pure-Rust CF-1.8 `.nc` cubes) behind one shared
/// trait without duplicating validation, OLS regression, or invariant auditing.
pub trait TimeSeriesBackend: Send + Sync {
    fn fetch_point(
        &self,
        source: &AuthorizedTsSource,
        req: &ValidatedPointQuery,
    ) -> Result<RawPointPayload, TsEngineError>;

    fn fetch_profile(
        &self,
        source: &AuthorizedTsSource,
        req: &ValidatedProfileQuery,
    ) -> Result<RawProfilePayload, TsEngineError>;

    fn fetch_summary(
        &self,
        source: &AuthorizedTsSource,
    ) -> Result<RawWorkspaceSummary, TsEngineError>;
}

/// Routes `AuthorizedTsSource::MintPyWorkspace` to `M` and `CfGridAsset` to `C`.
#[derive(Debug, Clone)]
pub struct CompositeTimeSeriesBackend<M: TimeSeriesBackend, C: TimeSeriesBackend> {
    mintpy: M,
    cf_grid: C,
}

impl<M: TimeSeriesBackend, C: TimeSeriesBackend> CompositeTimeSeriesBackend<M, C> {
    pub fn new(mintpy: M, cf_grid: C) -> Self {
        Self { mintpy, cf_grid }
    }
}

impl<M: TimeSeriesBackend, C: TimeSeriesBackend> TimeSeriesBackend
    for CompositeTimeSeriesBackend<M, C>
{
    fn fetch_point(
        &self,
        source: &AuthorizedTsSource,
        req: &ValidatedPointQuery,
    ) -> Result<RawPointPayload, TsEngineError> {
        match source {
            AuthorizedTsSource::MintPyWorkspace(_) => self.mintpy.fetch_point(source, req),
            AuthorizedTsSource::CfGridAsset { .. } => self.cf_grid.fetch_point(source, req),
        }
    }

    fn fetch_profile(
        &self,
        source: &AuthorizedTsSource,
        req: &ValidatedProfileQuery,
    ) -> Result<RawProfilePayload, TsEngineError> {
        match source {
            AuthorizedTsSource::MintPyWorkspace(_) => self.mintpy.fetch_profile(source, req),
            AuthorizedTsSource::CfGridAsset { .. } => self.cf_grid.fetch_profile(source, req),
        }
    }

    fn fetch_summary(
        &self,
        source: &AuthorizedTsSource,
    ) -> Result<RawWorkspaceSummary, TsEngineError> {
        match source {
            AuthorizedTsSource::MintPyWorkspace(_) => self.mintpy.fetch_summary(source),
            AuthorizedTsSource::CfGridAsset { .. } => self.cf_grid.fetch_summary(source),
        }
    }
}

/// Default Backend A: isolated Python MintPy worker using `ProcessTreeController`
/// with strict 30s wall-clock timeout and 2 MiB stdout cap.
#[derive(Debug, Clone)]
pub struct PythonWorkerTimeSeriesBackend {
    app_data_dir: PathBuf,
    trusted_conda_env: Option<String>,
    timeout: Duration,
    stdout_cap_bytes: usize,
}

impl PythonWorkerTimeSeriesBackend {
    pub fn new(app_data_dir: PathBuf) -> Self {
        Self {
            app_data_dir,
            trusted_conda_env: None,
            timeout: Duration::from_secs(WORKER_TIMEOUT_SECS),
            stdout_cap_bytes: WORKER_STDOUT_CAP_BYTES,
        }
    }

    /// Constructs a backend with an explicit Conda environment override strictly
    /// validated against host-discovered Conda environments. Never reachable from MCP.
    pub fn with_trusted_conda_env(app_data_dir: PathBuf, explicit_env: Option<String>) -> Self {
        Self {
            app_data_dir,
            trusted_conda_env: explicit_env.and_then(|s| {
                let t = s.trim().to_owned();
                if t.is_empty() {
                    None
                } else {
                    Some(t)
                }
            }),
            timeout: Duration::from_secs(WORKER_TIMEOUT_SECS),
            stdout_cap_bytes: WORKER_STDOUT_CAP_BYTES,
        }
    }

    fn resolve_python(&self) -> Result<(PathBuf, PathBuf), TsEngineError> {
        let prefs = load_external_gis_prefs(&self.app_data_dir).map_err(|_| {
            TsEngineError::new("MINTPY_PREFS_ERR", "failed to load runtime settings")
        })?;
        let envs = discover_conda_environments(&prefs, &self.app_data_dir, false);
        if let Some(raw) = self.trusted_conda_env.as_deref() {
            let matched = envs
                .iter()
                .find(|e| e.id == raw || e.name == raw || e.env_prefix == raw)
                .ok_or_else(|| {
                    TsEngineError::new(
                        "MINTPY_ENV_INVALID",
                        "requested Python/Conda environment is not in host-discovered trusted environments",
                    )
                })?;
            return resolve_conda_env_python(Path::new(&matched.env_prefix)).map_err(|_| {
                TsEngineError::new(
                    "MINTPY_ENV_INVALID",
                    "configured Python/Conda environment is unavailable",
                )
            });
        }
        if let Some(preferred) = prefs.preferred_conda_env.as_deref() {
            if let Some(found) = envs
                .iter()
                .find(|e| e.id == preferred || e.name == preferred || e.env_prefix == preferred)
            {
                if found.geo_packages.iter().any(|p| p == "mintpy") {
                    return Ok((
                        PathBuf::from(&found.env_prefix),
                        PathBuf::from(&found.python_path),
                    ));
                }
            }
        }
        if let Some(found) = envs
            .iter()
            .find(|e| e.geo_packages.iter().any(|p| p == "mintpy"))
        {
            return Ok((
                PathBuf::from(&found.env_prefix),
                PathBuf::from(&found.python_path),
            ));
        }
        if let Some(found) = envs
            .iter()
            .find(|e| e.name.to_ascii_lowercase().contains("mintpy"))
        {
            return Ok((
                PathBuf::from(&found.env_prefix),
                PathBuf::from(&found.python_path),
            ));
        }
        Err(TsEngineError::new(
            "MINTPY_ENV_MISSING",
            "no Conda/Python environment with MintPy was found; configure one in external runtime settings",
        ))
    }

    fn run_mode(&self, mode: &str, cfg: &Value) -> Result<Value, TsEngineError> {
        let (env_prefix, python_path) = self.resolve_python()?;
        let worker_py = materialize_worker_script(&self.app_data_dir).map_err(|_| {
            TsEngineError::new(
                "TS_WORKER_MATERIALIZE_FAILED",
                "failed to prepare isolated time-series worker script",
            )
        })?;

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let cfg_path = self
            .app_data_dir
            .join(WORKER_CACHE_DIR)
            .join("jobs")
            .join(format!("cfg_ts_{mode}_{}.{nanos}.json", std::process::id()));
        write_atomic_json(&cfg_path, cfg).map_err(|_| {
            TsEngineError::new(
                "TS_WORKER_CONFIG_FAILED",
                "failed to persist isolated time-series worker configuration",
            )
        })?;

        let mut cmd = Command::new(&python_path);
        configure_isolated_conda_command(
            &mut cmd,
            &env_prefix,
            &python_path,
            Some(&self.app_data_dir),
        );
        cmd.arg("-s")
            .arg(&worker_py)
            .arg("--mode")
            .arg(mode)
            .arg("--config")
            .arg(&cfg_path);

        let controller = ProcessTreeController::new();
        let outcome_res = run_command_in_process_tree(&mut cmd, &controller, self.timeout, None);
        let _ = fs::remove_file(&cfg_path);

        let outcome = outcome_res.map_err(|_| {
            TsEngineError::new(
                "TS_WORKER_SPAWN_FAILED",
                "failed to start isolated read-only time-series worker process",
            )
        })?;
        if outcome.timed_out {
            return Err(TsEngineError::new(
                "TS_WORKER_TIMEOUT",
                format!(
                    "read-only time-series worker mode '{mode}' exceeded {}s timeout",
                    self.timeout.as_secs()
                ),
            ));
        }
        if outcome.cancelled {
            return Err(TsEngineError::new(
                "TS_WORKER_CANCELLED",
                format!("read-only time-series worker mode '{mode}' was cancelled"),
            ));
        }
        if outcome.stdout.len() > self.stdout_cap_bytes {
            return Err(TsEngineError::new(
                "TS_WORKER_OUTPUT_TOO_LARGE",
                format!(
                    "worker stdout ({} bytes) exceeded bounded read-only cap ({} bytes)",
                    outcome.stdout.len(),
                    self.stdout_cap_bytes
                ),
            ));
        }

        let stdout_str = String::from_utf8_lossy(&outcome.stdout);
        let stderr_str = String::from_utf8_lossy(&outcome.stderr);
        let parsed = stdout_str.lines().rev().find_map(|line| {
            line.strip_prefix("EOSTAGE_JSON:")
                .and_then(|part| serde_json::from_str::<Value>(part).ok())
        });

        match parsed {
            Some(val) if val.get("ok").and_then(Value::as_bool) == Some(true) => Ok(val),
            Some(val) => {
                let code = val
                    .get("error_code")
                    .and_then(Value::as_str)
                    .unwrap_or("INSAR_WORKER_ERROR");
                let msg = scrub_host_paths(&redact_sensitive_text(
                    val.get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("MintPy read-only worker failed"),
                ));
                Err(TsEngineError::new(code, msg))
            }
            None => {
                let snippet = scrub_host_paths(&redact_sensitive_text(
                    stderr_str
                        .lines()
                        .rev()
                        .find(|l| !l.trim().is_empty())
                        .unwrap_or("worker returned no structured EOSTAGE_JSON response"),
                ));
                Err(TsEngineError::new("TS_WORKER_PROTOCOL_ERROR", snippet))
            }
        }
    }
}

/// Scrubs host filesystem path tokens (`/Users/<user>/...`, `/home/<user>/...`, `C:\Users\<user>\...`)
/// from diagnostic messages returned over IPC/MCP boundaries.
pub fn scrub_host_paths(raw: &str) -> String {
    let mut tokens = Vec::new();
    for tok in raw.split_whitespace() {
        let stripped = tok.trim_matches(|c: char| {
            matches!(
                c,
                '\'' | '"' | ',' | ';' | '(' | ')' | '[' | ']' | '<' | '>'
            )
        });
        let candidate = stripped
            .strip_prefix("file://")
            .or_else(|| stripped.split_once('=').map(|(_, rhs)| rhs))
            .unwrap_or(stripped)
            .trim_matches(|c: char| matches!(c, '\'' | '"'));
        let is_unix_path = [
            "/Users/",
            "/home/",
            "/private/",
            "/var/",
            "/tmp/",
            "/opt/",
            "/mnt/",
            "/Volumes/",
            "/root/",
            "/etc/",
        ]
        .iter()
        .any(|prefix| stripped.starts_with(prefix) || candidate.starts_with(prefix));
        let is_win_prefix = |s: &str| {
            let bytes = s.as_bytes();
            bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && (bytes[2] == b'\\' || bytes[2] == b'/')
        };
        if is_unix_path || is_win_prefix(stripped) || is_win_prefix(candidate) {
            tokens.push("<path>");
        } else {
            tokens.push(tok);
        }
    }
    tokens.join(" ")
}

impl TimeSeriesBackend for PythonWorkerTimeSeriesBackend {
    fn fetch_point(
        &self,
        source: &AuthorizedTsSource,
        req: &ValidatedPointQuery,
    ) -> Result<RawPointPayload, TsEngineError> {
        let AuthorizedTsSource::MintPyWorkspace(mintpy_dir) = source else {
            return Err(TsEngineError::new(
                "INVALID_SOURCE_SELECTOR",
                "PythonWorkerTimeSeriesBackend only accepts MintPyWorkspace sources",
            ));
        };
        let compare_ref_lalo = match (req.compare_ref_lat, req.compare_ref_lon) {
            (Some(lat), Some(lon)) => Some(format!("{lat},{lon}")),
            _ => None,
        };
        let cfg = json!({
            "mintpy_dir": mintpy_dir.to_string_lossy(),
            "lat": req.lat,
            "lon": req.lon,
            "row": req.row,
            "col": req.col,
            "fit_model": req.fit_model.as_str(),
            "compare_reference_lalo": compare_ref_lalo,
        });
        let val = self.run_mode("query_pixel", &cfg)?;
        parse_raw_point_from_worker_json(&val)
    }

    fn fetch_profile(
        &self,
        source: &AuthorizedTsSource,
        req: &ValidatedProfileQuery,
    ) -> Result<RawProfilePayload, TsEngineError> {
        let AuthorizedTsSource::MintPyWorkspace(mintpy_dir) = source else {
            return Err(TsEngineError::new(
                "INVALID_SOURCE_SELECTOR",
                "PythonWorkerTimeSeriesBackend only accepts MintPyWorkspace sources",
            ));
        };
        let cfg = json!({
            "mintpy_dir": mintpy_dir.to_string_lossy(),
            "start_lat": req.start_lat,
            "start_lon": req.start_lon,
            "end_lat": req.end_lat,
            "end_lon": req.end_lon,
            "n_samples": req.n_samples,
            "swath_width_m": req.swath_width_m,
            "epoch_date": req.epoch_date,
        });
        let val = self.run_mode("query_profile", &cfg)?;
        parse_raw_profile_from_worker_json(&val)
    }

    fn fetch_summary(
        &self,
        source: &AuthorizedTsSource,
    ) -> Result<RawWorkspaceSummary, TsEngineError> {
        let AuthorizedTsSource::MintPyWorkspace(mintpy_dir) = source else {
            return Err(TsEngineError::new(
                "INVALID_SOURCE_SELECTOR",
                "PythonWorkerTimeSeriesBackend only accepts MintPyWorkspace sources",
            ));
        };
        let cfg = json!({
            "mintpy_dir": mintpy_dir.to_string_lossy(),
        });
        let val = self.run_mode("ts_summary", &cfg)?;
        parse_raw_summary_from_worker_json(&val)
    }
}

fn opt_f64(obj: &Value, key: &str) -> Option<f64> {
    obj.get(key)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
}

fn opt_i64(obj: &Value, key: &str) -> Option<i64> {
    obj.get(key).and_then(Value::as_i64)
}

fn opt_str(obj: &Value, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn parse_status(raw: Option<&str>) -> Result<QueryStatus, TsEngineError> {
    match raw.unwrap_or("ok") {
        "ok" => Ok(QueryStatus::Ok),
        "masked_nodata" => Ok(QueryStatus::MaskedNodata),
        "out_of_bounds" => Ok(QueryStatus::OutOfBounds),
        other => Err(TsEngineError::new(
            "TS_WORKER_PROTOCOL_ERROR",
            format!("unexpected query status '{other}'"),
        )),
    }
}

fn parse_f64_vec_allowing_nonfinite(val: Option<&Value>, scale: f64) -> Vec<f64> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .map(|item| match item.as_f64() {
            Some(v) => v * scale,
            None => f64::NAN,
        })
        .collect()
}

fn parse_raw_point_from_worker_json(val: &Value) -> Result<RawPointPayload, TsEngineError> {
    let status = parse_status(val.get("status").and_then(Value::as_str))?;
    let shape = val.get("shape").and_then(Value::as_array);
    let n_rows = shape.and_then(|s| s.first()).and_then(Value::as_i64);
    let n_cols = shape.and_then(|s| s.get(1)).and_then(Value::as_i64);
    let dates = val
        .get("dates")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    // `mode_query_pixel` emits mm values; convert back to canonical meters so
    // the shared Rust post-processor applies uniform scaling and OLS fitting.
    let raw_m = parse_f64_vec_allowing_nonfinite(val.get("raw_mm"), 1e-3);
    let corrected_m = parse_f64_vec_allowing_nonfinite(val.get("corrected_mm"), 1e-3);

    Ok(RawPointPayload {
        status,
        row: opt_i64(val, "row"),
        col: opt_i64(val, "col"),
        lat: opt_f64(val, "lat"),
        lon: opt_f64(val, "lon"),
        los_sign: opt_str(val, "los_sign"),
        los_sign_explicit: val
            .get("los_sign_explicit")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        wavelength_m: opt_f64(val, "wavelength_m"),
        orbit_direction: opt_str(val, "orbit_direction"),
        reference_date: opt_str(val, "reference_date"),
        reference_y: opt_i64(val, "reference_y"),
        reference_x: opt_i64(val, "reference_x"),
        reference_lat: opt_f64(val, "reference_lat"),
        reference_lon: opt_f64(val, "reference_lon"),
        ref_ts_value_m: opt_f64(val, "ref_ts_value_m"),
        ref_temporal_coherence: opt_f64(val, "ref_temporal_coherence"),
        ref_dem_height_m: opt_f64(val, "ref_dem_height_m"),
        ref_date_found: val
            .get("ref_date_found")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        ref_ts_nonfinite: val
            .get("ref_ts_nonfinite")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        ref_tcoh_nonfinite: val
            .get("ref_tcoh_nonfinite")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        ref_dem_nonfinite: val
            .get("ref_dem_nonfinite")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        ref_masked: val.get("ref_masked").and_then(Value::as_bool),
        ref_missing_or_oob: val.get("ref_missing_or_oob").and_then(Value::as_bool),
        has_mask: val.get("has_mask").and_then(Value::as_bool).unwrap_or(true),
        compare_reference_applied: val
            .get("compare_reference_applied")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        velocity_m_yr: opt_f64(val, "velocity_mm_yr").map(|v| v * 1e-3),
        velocity_std_m_yr: opt_f64(val, "velocity_std_mm_yr").map(|v| v * 1e-3),
        temporal_coherence: opt_f64(val, "temporal_coherence"),
        dem_height_m: opt_f64(val, "dem_height_m"),
        dates,
        raw_m,
        corrected_m,
        n_rows,
        n_cols,
    })
}

fn parse_raw_profile_from_worker_json(val: &Value) -> Result<RawProfilePayload, TsEngineError> {
    let status = parse_status(val.get("status").and_then(Value::as_str))?;
    let dates = val
        .get("dates")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let samples = val
        .get("samples")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .enumerate()
                .map(|(idx, item)| RawProfileSample {
                    index: item
                        .get("index")
                        .and_then(Value::as_u64)
                        .map(|u| u as usize)
                        .unwrap_or(idx),
                    lat: opt_f64(item, "lat").unwrap_or(f64::NAN),
                    lon: opt_f64(item, "lon").unwrap_or(f64::NAN),
                    row: opt_i64(item, "row").unwrap_or(-1),
                    col: opt_i64(item, "col").unwrap_or(-1),
                    valid: item.get("valid").and_then(Value::as_bool).unwrap_or(false),
                    velocity_m_yr: opt_f64(item, "velocity_m_yr")
                        .or_else(|| opt_f64(item, "velocity_mm_yr").map(|v| v * 1e-3)),
                    velocity_std_m_yr: opt_f64(item, "velocity_std_m_yr")
                        .or_else(|| opt_f64(item, "velocity_std_mm_yr").map(|v| v * 1e-3)),
                    cumulative_disp_m: opt_f64(item, "cumulative_disp_m")
                        .or_else(|| opt_f64(item, "cumulative_disp_mm").map(|v| v * 1e-3)),
                    temporal_coherence: opt_f64(item, "temporal_coherence"),
                    dem_height_m: opt_f64(item, "dem_height_m"),
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    Ok(RawProfilePayload {
        status,
        los_sign: opt_str(val, "los_sign"),
        los_sign_explicit: val
            .get("los_sign_explicit")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        epoch_date: opt_str(val, "epoch_date"),
        effective_swath_width_m: opt_f64(val, "effective_swath_width_m"),
        max_segment_gradient_mm_per_px: opt_f64(val, "max_segment_gradient_mm_per_px")
            .or_else(|| opt_f64(val, "max_segment_gradient_m_per_px").map(|v| v * 1000.0)),
        wavelength_m: opt_f64(val, "wavelength_m"),
        orbit_direction: opt_str(val, "orbit_direction"),
        samples,
        dates,
    })
}

fn parse_raw_summary_from_worker_json(val: &Value) -> Result<RawWorkspaceSummary, TsEngineError> {
    let fp = val.get("files_present").unwrap_or(&Value::Null);
    let g = val.get("grid").unwrap_or(&Value::Null);
    let s = val.get("sensor").unwrap_or(&Value::Null);
    let t = val.get("temporal").unwrap_or(&Value::Null);
    let r = val.get("reference_pixel").unwrap_or(&Value::Null);
    let vs = val.get("velocity_stats_mm_yr").unwrap_or(&Value::Null);
    let cs = val.get("temporal_coherence_stats").unwrap_or(&Value::Null);

    let bounds_wgs84 = g
        .get("bounds_wgs84")
        .and_then(Value::as_array)
        .and_then(|arr| {
            if arr.len() == 4 {
                Some([
                    arr[0].as_f64()?,
                    arr[1].as_f64()?,
                    arr[2].as_f64()?,
                    arr[3].as_f64()?,
                ])
            } else {
                None
            }
        });

    let companion_grids = val
        .get("companion_grids")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    Some(CompanionGridEntry {
                        name: opt_str(item, "name")?,
                        n_rows: opt_i64(item, "n_rows")?,
                        n_cols: opt_i64(item, "n_cols")?,
                        crs_epsg: opt_i64(item, "crs_epsg"),
                        crs_utm_zone: opt_str(item, "crs_utm_zone"),
                        x_first: opt_f64(item, "x_first"),
                        y_first: opt_f64(item, "y_first"),
                        x_step: opt_f64(item, "x_step"),
                        y_step: opt_f64(item, "y_step"),
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let dates = val
        .get("dates")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let n_rows = opt_i64(g, "n_rows").ok_or_else(|| {
        TsEngineError::new("TS_WORKER_PROTOCOL_ERROR", "summary missing grid.n_rows")
    })?;
    let n_cols = opt_i64(g, "n_cols").ok_or_else(|| {
        TsEngineError::new("TS_WORKER_PROTOCOL_ERROR", "summary missing grid.n_cols")
    })?;

    Ok(RawWorkspaceSummary {
        files_present: FilesPresent {
            velocity_h5: fp
                .get("velocity_h5")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            timeseries_h5: fp
                .get("timeseries_h5")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            timeseries_base_h5: fp
                .get("timeseries_base_h5")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            temporal_coherence_h5: fp
                .get("temporal_coherence_h5")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            mask_h5: fp.get("mask_h5").and_then(Value::as_bool).unwrap_or(false),
            geometry_h5: fp
                .get("geometry_h5")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        },
        grid: GridMetadata {
            n_rows,
            n_cols,
            crs_epsg: opt_i64(g, "crs_epsg"),
            crs_utm_zone: opt_str(g, "crs_utm_zone"),
            x_first: opt_f64(g, "x_first"),
            y_first: opt_f64(g, "y_first"),
            x_step: opt_f64(g, "x_step"),
            y_step: opt_f64(g, "y_step"),
            bounds_wgs84,
        },
        companion_grids,
        sensor: SensorMetadata {
            platform: opt_str(s, "platform"),
            wavelength_m: opt_f64(s, "wavelength_m"),
            orbit_direction: opt_str(s, "orbit_direction"),
            track_number: opt_str(s, "track_number"),
            look_direction: opt_str(s, "look_direction"),
            los_sign: opt_str(s, "los_sign")
                .unwrap_or_else(|| LOS_SIGN_POSITIVE_TOWARD_SATELLITE.to_owned()),
            los_sign_explicit: s
                .get("los_sign_explicit")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        },
        temporal: TemporalMetadata {
            epoch_count: t
                .get("epoch_count")
                .and_then(Value::as_u64)
                .map(|u| u as usize)
                .unwrap_or(dates.len()),
            start_date: opt_str(t, "start_date"),
            end_date: opt_str(t, "end_date"),
            span_years: opt_f64(t, "span_years"),
            reference_date: opt_str(t, "reference_date"),
            bperp_min_m: opt_f64(t, "bperp_min_m"),
            bperp_max_m: opt_f64(t, "bperp_max_m"),
        },
        dates,
        reference_pixel: ReferencePixelSummary {
            row: opt_i64(r, "row"),
            col: opt_i64(r, "col"),
            lat: opt_f64(r, "lat"),
            lon: opt_f64(r, "lon"),
            temporal_coherence: opt_f64(r, "temporal_coherence"),
            dem_height_m: opt_f64(r, "dem_height_m"),
            ref_ts_value_m: opt_f64(r, "ref_ts_value_m"),
            ref_date_found: r
                .get("ref_date_found")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            valid: r.get("valid").and_then(Value::as_bool).unwrap_or(false),
        },
        velocity_stats_mm_yr: VelocityStatsMmYr {
            valid_pixels: vs
                .get("valid_pixels")
                .and_then(Value::as_u64)
                .map(|u| u as usize)
                .unwrap_or(0),
            total_pixels: vs
                .get("total_pixels")
                .and_then(Value::as_u64)
                .map(|u| u as usize)
                .unwrap_or(0),
            valid_ratio: opt_f64(vs, "valid_ratio").unwrap_or(0.0),
            min: opt_f64(vs, "min").map(normalize_zero),
            p2: opt_f64(vs, "p2").map(normalize_zero),
            p50: opt_f64(vs, "p50").map(normalize_zero),
            p98: opt_f64(vs, "p98").map(normalize_zero),
            max: opt_f64(vs, "max").map(normalize_zero),
            std: opt_f64(vs, "std").map(normalize_zero),
            percentile_method: opt_str(vs, "percentile_method"),
            reservoir_sample_size: vs
                .get("reservoir_sample_size")
                .and_then(Value::as_u64)
                .map(|u| u as usize),
        },
        temporal_coherence_stats: CoherenceStats {
            p10: opt_f64(cs, "p10").map(normalize_zero),
            p50: opt_f64(cs, "p50").map(normalize_zero),
            p90: opt_f64(cs, "p90").map(normalize_zero),
            percentile_method: opt_str(cs, "percentile_method"),
            reservoir_sample_size: cs
                .get("reservoir_sample_size")
                .and_then(Value::as_u64)
                .map(|u| u as usize),
        },
    })
}

/// Normalizes `-0.0` to `+0.0` while preserving all other finite and non-finite values.
pub fn normalize_zero(val: f64) -> f64 {
    if val == 0.0 {
        0.0
    } else {
        val
    }
}

fn round_decimals(val: f64, decimals: i32) -> f64 {
    let factor = 10_f64.powi(decimals);
    normalize_zero((val * factor).round() / factor)
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i32, month: u32) -> u32 {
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

/// Converts a strict Gregorian `YYYYMMDD` date string to `(epoch_day, decimal_year)`.
/// Rejects malformed lengths, non-ASCII digits, and impossible calendar dates (e.g. `20230229`).
pub fn parse_yyyymmdd_to_days_and_years(raw: &str) -> Option<(i64, f64)> {
    let trimmed = raw.trim();
    if trimmed.len() != 8 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let year: i32 = trimmed.get(0..4)?.parse().ok()?;
    let month: u32 = trimmed.get(4..6)?.parse().ok()?;
    let day: u32 = trimmed.get(6..8)?.parse().ok()?;
    if !(1900..=2100).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    let max_day = days_in_month(year, month);
    if day == 0 || day > max_day {
        return None;
    }

    // Howard Hinnant civil-from-days inverse algorithm.
    let y = i64::from(year) - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let epoch_day = era * 146_097 + doe - 719_468;

    let mut day_of_year: u32 = 0;
    for prev_m in 1..month {
        day_of_year += days_in_month(year, prev_m);
    }
    day_of_year += day - 1;
    let year_len = if is_leap_year(year) { 366.0 } else { 365.0 };
    let decimal_year = f64::from(year) + f64::from(day_of_year) / year_len;

    Some((epoch_day, decimal_year))
}

/// Validates a WGS84 latitude/longitude pair.
fn validate_wgs84_lat_lon(lat: f64, lon: f64, label: &str) -> Result<(), TsEngineError> {
    if !lat.is_finite() || !lon.is_finite() {
        return Err(TsEngineError::new(
            "INVALID_COORDS",
            format!("{label} coordinates must be finite numbers"),
        ));
    }
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Err(TsEngineError::new(
            INV_BOUNDS_007,
            format!("{label} coordinates ({lat}, {lon}) are outside WGS84 bounds"),
        ));
    }
    Ok(())
}

/// Computes WGS84 geodesic distance in kilometers using Vincenty's inverse formula,
/// falling back to Haversine for nearly antipodal pairs where Vincenty does not converge.
/// Never computes Euclidean distance in degrees.
pub fn wgs84_geodesic_distance_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    if (lat1 - lat2).abs() == 0.0 && (lon1 - lon2).abs() == 0.0 {
        return 0.0;
    }

    let a = WGS84_SEMI_MAJOR_M;
    let f = WGS84_FLATTENING;
    let b = (1.0 - f) * a;

    let phi1 = lat1.to_radians();
    let phi2 = lat2.to_radians();
    let l = (lon2 - lon1).to_radians();

    let u1 = ((1.0 - f) * phi1.tan()).atan();
    let u2 = ((1.0 - f) * phi2.tan()).atan();
    let (sin_u1, cos_u1) = u1.sin_cos();
    let (sin_u2, cos_u2) = u2.sin_cos();

    let mut lambda = l;
    let mut converged = false;
    let mut sin_sigma = 0.0;
    let mut cos_sigma = 0.0;
    let mut sigma = 0.0;
    let mut cos_sq_alpha = 0.0;
    let mut cos_2sigma_m = 0.0;

    for _ in 0..100 {
        let (sin_lam, cos_lam) = lambda.sin_cos();
        let t1 = cos_u2 * sin_lam;
        let t2 = cos_u1 * sin_u2 - sin_u1 * cos_u2 * cos_lam;
        sin_sigma = (t1 * t1 + t2 * t2).sqrt();
        if sin_sigma == 0.0 {
            return 0.0;
        }
        cos_sigma = sin_u1 * sin_u2 + cos_u1 * cos_u2 * cos_lam;
        sigma = sin_sigma.atan2(cos_sigma);
        let sin_alpha = cos_u1 * cos_u2 * sin_lam / sin_sigma;
        cos_sq_alpha = 1.0 - sin_alpha * sin_alpha;
        cos_2sigma_m = if cos_sq_alpha.abs() < 1e-12 {
            0.0
        } else {
            cos_sigma - 2.0 * sin_u1 * sin_u2 / cos_sq_alpha
        };
        let c = (f / 16.0) * cos_sq_alpha * (4.0 + f * (4.0 - 3.0 * cos_sq_alpha));
        let prev_lambda = lambda;
        lambda = l
            + (1.0 - c)
                * f
                * sin_alpha
                * (sigma
                    + c * sin_sigma
                        * (cos_2sigma_m
                            + c * cos_sigma * (-1.0 + 2.0 * cos_2sigma_m * cos_2sigma_m)));
        if (lambda - prev_lambda).abs() < 1e-12 {
            converged = true;
            break;
        }
    }

    if !converged {
        return haversine_distance_km(lat1, lon1, lat2, lon2);
    }

    let u_sq = cos_sq_alpha * (a * a - b * b) / (b * b);
    let big_a =
        1.0 + (u_sq / 16_384.0) * (4096.0 + u_sq * (-768.0 + u_sq * (320.0 - 175.0 * u_sq)));
    let big_b = (u_sq / 1024.0) * (256.0 + u_sq * (-128.0 + u_sq * (74.0 - 47.0 * u_sq)));
    let delta_sigma = big_b
        * sin_sigma
        * (cos_2sigma_m
            + (big_b / 4.0)
                * (cos_sigma * (-1.0 + 2.0 * cos_2sigma_m * cos_2sigma_m)
                    - (big_b / 6.0)
                        * cos_2sigma_m
                        * (-3.0 + 4.0 * sin_sigma * sin_sigma)
                        * (-3.0 + 4.0 * cos_2sigma_m * cos_2sigma_m)));
    let s_m = b * big_a * (sigma - delta_sigma);
    normalize_zero(s_m / 1000.0)
}

fn haversine_distance_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let dlat = (lat2 - lat1).to_radians();
    let dlon = (lon2 - lon1).to_radians();
    let p1 = lat1.to_radians();
    let p2 = lat2.to_radians();
    let sin_dlat = (dlat / 2.0).sin();
    let sin_dlon = (dlon / 2.0).sin();
    let h = sin_dlat * sin_dlat + p1.cos() * p2.cos() * sin_dlon * sin_dlon;
    let c = 2.0 * h.clamp(0.0, 1.0).sqrt().asin();
    normalize_zero(EARTH_MEAN_RADIUS_KM * c)
}

/// Solves `A * x = b` via Gaussian elimination with partial pivoting.
/// Solves `min ||A * x - b||_2` via column-scaled Householder QR factorization.
///
/// Avoids squaring the condition number as normal equations (`X^T X`) do, and
/// checks rank relative to the maximum R diagonal magnitude. Zero external crates.
fn solve_ols_qr(design: &[Vec<f64>], y: &[f64]) -> Result<Vec<f64>, TsEngineError> {
    let n_obs = y.len();
    let n_params = design.first().map_or(0, Vec::len);
    if n_params == 0 || design.len() != n_obs {
        return Err(TsEngineError::new(
            "OLS_INVALID_DESIGN",
            "OLS design matrix is empty or misaligned with observations",
        ));
    }
    if n_obs < n_params {
        return Err(TsEngineError::new(
            "OLS_INSUFFICIENT_EPOCHS",
            format!("need at least {n_params} epochs for regression, got {n_obs}"),
        ));
    }

    // Column scaling improves numerical conditioning across mixed-scale predictors.
    let mut col_norms = vec![0.0; n_params];
    for (row, &yi) in design.iter().zip(y.iter()) {
        if row.len() != n_params || !yi.is_finite() {
            return Err(TsEngineError::new(
                "OLS_NONFINITE_INPUT",
                "OLS inputs contain misaligned rows or non-finite observations",
            ));
        }
        for (j, &val) in row.iter().enumerate() {
            if !val.is_finite() {
                return Err(TsEngineError::new(
                    "OLS_NONFINITE_INPUT",
                    "OLS design matrix contains non-finite predictor values",
                ));
            }
            col_norms[j] += val * val;
        }
    }
    let mut scales = vec![0.0; n_params];
    for (j, norm_sq) in col_norms.iter().enumerate() {
        let norm = norm_sq.sqrt();
        if !norm.is_finite() || norm <= 1e-15 {
            return Err(TsEngineError::new(
                "OLS_RANK_DEFICIENT",
                format!("regression predictor column {j} has zero variance"),
            ));
        }
        scales[j] = norm;
    }

    // Build scaled column-major matrix A (n_params columns x n_obs rows) and copy b = y.
    let mut cols: Vec<Vec<f64>> = (0..n_params)
        .map(|j| design.iter().map(|row| row[j] / scales[j]).collect())
        .collect();
    let mut b: Vec<f64> = y.to_vec();

    for k in 0..n_params {
        let mut tail_sq = 0.0;
        for &val in cols[k].iter().skip(k) {
            tail_sq += val * val;
        }
        let norm_x = tail_sq.sqrt();
        if !norm_x.is_finite() || norm_x == 0.0 {
            return Err(TsEngineError::new(
                "OLS_RANK_DEFICIENT",
                "Householder QR encountered a zero-norm column",
            ));
        }

        let x0 = cols[k][k];
        let sign = if x0 >= 0.0 { 1.0 } else { -1.0 };
        let alpha = -sign * norm_x;
        let v0 = x0 - alpha;

        // Build Householder vector v[k..n_obs] normalized with v[0] = v0.
        let mut v_tail = Vec::with_capacity(n_obs - k);
        v_tail.push(v0);
        for &val in cols[k].iter().skip(k + 1) {
            v_tail.push(val);
        }
        let mut v_sq = 0.0;
        for &val in &v_tail {
            v_sq += val * val;
        }
        if v_sq > 0.0 {
            let beta = 2.0 / v_sq;
            // Apply reflector to remaining columns j >= k.
            for col in cols.iter_mut().take(n_params).skip(k) {
                let mut dot = 0.0;
                for (offset, &vj) in v_tail.iter().enumerate() {
                    dot += vj * col[k + offset];
                }
                let coeff = beta * dot;
                for (offset, &vj) in v_tail.iter().enumerate() {
                    col[k + offset] -= coeff * vj;
                }
            }
            // Apply reflector to RHS vector b.
            let mut dot_b = 0.0;
            for (offset, &vj) in v_tail.iter().enumerate() {
                dot_b += vj * b[k + offset];
            }
            let coeff_b = beta * dot_b;
            for (offset, &vj) in v_tail.iter().enumerate() {
                b[k + offset] -= coeff_b * vj;
            }
        }
    }

    // Scale-relative rank check on upper-triangular R diagonals.
    let mut max_diag = 0.0_f64;
    for (k, col) in cols.iter().enumerate() {
        let d = col[k].abs();
        if !d.is_finite() {
            return Err(TsEngineError::new(
                "OLS_RANK_DEFICIENT",
                "Householder QR produced non-finite diagonal entry",
            ));
        }
        max_diag = max_diag.max(d);
    }
    let rank_tol = max_diag * (n_obs as f64).max(1.0) * 1e-12;
    if max_diag <= 0.0 {
        return Err(TsEngineError::new(
            "OLS_RANK_DEFICIENT",
            "regression design matrix has zero rank",
        ));
    }
    for (k, col) in cols.iter().enumerate() {
        if col[k].abs() <= rank_tol {
            return Err(TsEngineError::new(
                "OLS_RANK_DEFICIENT",
                format!("regression design matrix is rank deficient at column {k} (|R_kk| <= tol)"),
            ));
        }
    }

    // Back-substitution R * z = b[0..n_params], then unscale x_j = z_j / scales[j].
    let mut z = vec![0.0; n_params];
    for r in (0..n_params).rev() {
        let mut sum = b[r];
        for (c, &zc) in z.iter().enumerate().skip(r + 1) {
            sum -= cols[c][r] * zc;
        }
        let zr = sum / cols[r][r];
        if !zr.is_finite() {
            return Err(TsEngineError::new(
                "OLS_RANK_DEFICIENT",
                "Householder QR back-substitution produced non-finite value",
            ));
        }
        z[r] = zr;
    }
    let mut x = vec![0.0; n_params];
    for (j, (&zj, &sj)) in z.iter().zip(scales.iter()).enumerate() {
        let val = zj / sj;
        if !val.is_finite() {
            return Err(TsEngineError::new(
                "OLS_RANK_DEFICIENT",
                "Householder QR unscaling produced non-finite coefficient",
            ));
        }
        x[j] = val;
    }
    Ok(x)
}

#[derive(Debug, Clone)]
pub struct OlsFitResult {
    pub fitted_velocity_mm_yr: Option<f64>,
    pub seasonal_amplitude_mm: Option<f64>,
    pub step_offset_mm: Option<f64>,
    pub fitted_mm: Vec<f64>,
    pub residual_mm: Vec<f64>,
    pub fit_rms_mm: f64,
    pub effective_model: FitModel,
}

/// Pure-Rust OLS regression supporting `linear`, `linear_seasonal`, and `linear_step`.
pub fn fit_ols_time_series(
    dates: &[String],
    corrected_mm: &[f64],
    model: FitModel,
    step_date: Option<&str>,
) -> Result<OlsFitResult, TsEngineError> {
    if dates.is_empty() || dates.len() != corrected_mm.len() {
        return Err(TsEngineError::new(
            INV_EPOCH_005,
            "dates and time-series arrays must be non-empty and have equal length",
        ));
    }
    let mut t_years = Vec::with_capacity(dates.len());
    for d in dates {
        let (_, yr) = parse_yyyymmdd_to_days_and_years(d).ok_or_else(|| {
            TsEngineError::new(INV_EPOCH_005, format!("invalid YYYYMMDD epoch '{d}'"))
        })?;
        t_years.push(yr);
    }
    let t0 = t_years[0];
    let dt: Vec<f64> = t_years.iter().map(|t| t - t0).collect();

    let (design, effective_model): (Vec<Vec<f64>>, FitModel) = match model {
        FitModel::Linear => (dt.iter().map(|&t| vec![1.0, t]).collect(), FitModel::Linear),
        FitModel::LinearSeasonal => {
            if dates.len() >= 5 {
                let two_pi = 2.0 * std::f64::consts::PI;
                let rows = dt
                    .iter()
                    .map(|&t| vec![1.0, t, (two_pi * t).sin(), (two_pi * t).cos()])
                    .collect();
                (rows, FitModel::LinearSeasonal)
            } else {
                (dt.iter().map(|&t| vec![1.0, t]).collect(), FitModel::Linear)
            }
        }
        FitModel::LinearStep => {
            let sd = step_date.ok_or_else(|| {
                TsEngineError::new(
                    "MISSING_STEP_DATE",
                    "step_date (YYYYMMDD) is required when fit_model is linear_step",
                )
            })?;
            let (_, step_yr) = parse_yyyymmdd_to_days_and_years(sd).ok_or_else(|| {
                TsEngineError::new(
                    "INVALID_STEP_DATE",
                    format!("step_date '{sd}' is not a valid Gregorian YYYYMMDD date"),
                )
            })?;
            let step_t = step_yr - t0;
            let pre_count = dt.iter().filter(|&&t| t < step_t).count();
            let post_count = dt.len() - pre_count;
            if pre_count == 0 || post_count == 0 {
                return Err(TsEngineError::new(
                    "INVALID_STEP_DATE",
                    format!(
                        "step_date '{sd}' must lie strictly within the time-series span (pre={pre_count}, post={post_count})"
                    ),
                ));
            }
            let rows = dt
                .iter()
                .map(|&t| {
                    let h = if t >= step_t { 1.0 } else { 0.0 };
                    vec![1.0, t, h]
                })
                .collect();
            (rows, FitModel::LinearStep)
        }
    };

    let coef = if dates.len() == 1 {
        vec![corrected_mm[0]]
    } else {
        solve_ols_qr(&design, corrected_mm)?
    };

    let mut fitted_mm = Vec::with_capacity(corrected_mm.len());
    let mut residual_mm = Vec::with_capacity(corrected_mm.len());
    let mut sq_err_sum = 0.0;
    for (row, &y) in design.iter().zip(corrected_mm.iter()) {
        let mut pred = 0.0;
        for (c, x) in coef.iter().zip(row.iter()) {
            pred += c * x;
        }
        let resid = y - pred;
        sq_err_sum += resid * resid;
        fitted_mm.push(round_decimals(pred, 3));
        residual_mm.push(round_decimals(resid, 3));
    }
    let rms = if residual_mm.is_empty() {
        0.0
    } else {
        (sq_err_sum / residual_mm.len() as f64).sqrt()
    };

    let fitted_velocity_mm_yr = coef.get(1).copied().map(|v| round_decimals(v, 4));
    let seasonal_amplitude_mm = if effective_model == FitModel::LinearSeasonal && coef.len() >= 4 {
        Some(round_decimals(
            (coef[2].powi(2) + coef[3].powi(2)).sqrt(),
            3,
        ))
    } else {
        None
    };
    let step_offset_mm = if effective_model == FitModel::LinearStep && coef.len() >= 3 {
        Some(round_decimals(coef[2], 3))
    } else {
        None
    };

    Ok(OlsFitResult {
        fitted_velocity_mm_yr,
        seasonal_amplitude_mm,
        step_offset_mm,
        fitted_mm,
        residual_mm,
        fit_rms_mm: round_decimals(rms, 3),
        effective_model,
    })
}

/// Computes Nyquist aliasing gradient limit in mm/px (`wavelength_m / 4.0 * 1000.0`).
pub fn nyquist_gradient_mm_per_px(wavelength_m: f64) -> f64 {
    normalize_zero((wavelength_m / 4.0) * 1000.0)
}

/// Classifies an adjacent-pixel displacement gradient against the Nyquist ceiling.
pub fn classify_aliasing_risk(gradient_mm_per_px: f64, nyquist_mm_per_px: f64) -> AliasingRisk {
    let abs_grad = gradient_mm_per_px.abs();
    if abs_grad > nyquist_mm_per_px {
        AliasingRisk::Exceeded
    } else if abs_grad > ALIAS_WARN_FRACTION * nyquist_mm_per_px {
        AliasingRisk::Warn
    } else {
        AliasingRisk::None
    }
}

/// `INV-SIGN-001`: LOS sign convention verification.
///
/// Distinguishes explicit HDF5 sign metadata (`explicit == true`) from an assumed
/// MintPy convention (`AuditStatus::Info`) so implicit tags never masquerade as
/// verified metadata.
pub fn evaluate_sign_invariant(los_sign: Option<&str>, explicit: bool) -> InvariantCheckResult {
    match los_sign.map(str::trim) {
        Some(LOS_SIGN_POSITIVE_TOWARD_SATELLITE) if explicit => InvariantCheckResult {
            code: INV_SIGN_001.to_owned(),
            name: "LOS Sign Convention".to_owned(),
            status: AuditStatus::Pass,
            message: "LOS displacement sign convention is explicitly tagged positive_toward_satellite in HDF5 metadata.".to_owned(),
            measured_value: Some(json!(LOS_SIGN_POSITIVE_TOWARD_SATELLITE)),
            threshold: Some(json!(LOS_SIGN_POSITIVE_TOWARD_SATELLITE)),
            remediation: None,
        },
        Some(LOS_SIGN_POSITIVE_TOWARD_SATELLITE) => InvariantCheckResult {
            code: INV_SIGN_001.to_owned(),
            name: "LOS Sign Convention".to_owned(),
            status: AuditStatus::Info,
            message: "LOS displacement sign convention uses default MintPy positive_toward_satellite (not explicitly declared in HDF5 attributes).".to_owned(),
            measured_value: Some(json!("assumed_positive_toward_satellite")),
            threshold: Some(json!(LOS_SIGN_POSITIVE_TOWARD_SATELLITE)),
            remediation: Some(
                "Record explicit LOS sign metadata in HDF5 attributes when exchanging products across processors."
                    .to_owned(),
            ),
        },
        other => InvariantCheckResult {
            code: INV_SIGN_001.to_owned(),
            name: "LOS Sign Convention".to_owned(),
            status: AuditStatus::Fail,
            message: format!(
                "LOS sign convention is missing or conflicting (got '{}').",
                other.unwrap_or("missing")
            ),
            measured_value: Some(other.map_or(Value::Null, |v| json!(v))),
            threshold: Some(json!(LOS_SIGN_POSITIVE_TOWARD_SATELLITE)),
            remediation: Some(
                "Verify MintPy/D-InSAR metadata exports positive_toward_satellite before interpreting deformation sign."
                    .to_owned(),
            ),
        },
    }
}

/// `INV-ALIAS-002`: Nyquist gradient ceiling (`lambda / 4`).
///
/// Treats cumulative profile gradients as a heuristic screening proxy for
/// per-interferogram `lambda / 4` aliasing. Never silently defaults a missing
/// radar wavelength to C-band.
pub fn evaluate_aliasing_invariant(
    max_gradient_mm_per_px: Option<f64>,
    wavelength_m: Option<f64>,
) -> InvariantCheckResult {
    let Some(wl) = wavelength_m.filter(|v| v.is_finite() && *v > 0.0) else {
        return InvariantCheckResult {
            code: INV_ALIAS_002.to_owned(),
            name: "Nyquist Gradient Ceiling".to_owned(),
            status: AuditStatus::Info,
            message: "Unevaluated: radar WAVELENGTH metadata is missing; cannot compute lambda/4 Nyquist ceiling without assuming a band.".to_owned(),
            measured_value: max_gradient_mm_per_px.filter(|v| v.is_finite()).map(|v| json!(round_decimals(v.abs(), 3))),
            threshold: None,
            remediation: Some("Populate WAVELENGTH attribute in MintPy HDF5 metadata to enable aliasing checks.".to_owned()),
        };
    };
    let nyquist = nyquist_gradient_mm_per_px(wl);
    let warn_limit = round_decimals(ALIAS_WARN_FRACTION * nyquist, 3);
    let nyquist_rounded = round_decimals(nyquist, 3);
    let Some(grad) = max_gradient_mm_per_px.filter(|v| v.is_finite()) else {
        return InvariantCheckResult {
            code: INV_ALIAS_002.to_owned(),
            name: "Nyquist Gradient Ceiling".to_owned(),
            status: AuditStatus::Info,
            message: "Unevaluated: no valid adjacent-pixel gradient pairs supplied (heuristic proxy for per-interferogram lambda/4 aliasing).".to_owned(),
            measured_value: None,
            threshold: Some(json!(nyquist_rounded)),
            remediation: None,
        };
    };
    let abs_grad = round_decimals(grad.abs(), 3);
    match classify_aliasing_risk(grad, nyquist) {
        AliasingRisk::Exceeded => InvariantCheckResult {
            code: INV_ALIAS_002.to_owned(),
            name: "Nyquist Gradient Ceiling".to_owned(),
            status: AuditStatus::Fail,
            message: format!(
                "ALIASING_EXCEEDED: adjacent gradient {abs_grad} mm/px exceeds lambda/4 Nyquist ceiling ({nyquist_rounded} mm/px); heuristic cumulative-gradient proxy flags potential per-interferogram unwrapping aliasing."
            ),
            measured_value: Some(json!(abs_grad)),
            threshold: Some(json!(nyquist_rounded)),
            remediation: Some(
                "Use shorter temporal baselines, finer multilooking, L-band data (NISAR/ALOS-2), or SAR pixel-offset tracking (POT)."
                    .to_owned(),
            ),
        },
        AliasingRisk::Warn => InvariantCheckResult {
            code: INV_ALIAS_002.to_owned(),
            name: "Nyquist Gradient Ceiling".to_owned(),
            status: AuditStatus::Warn,
            message: format!(
                "Adjacent gradient {abs_grad} mm/px exceeds 0.8 * lambda/4 warning threshold ({warn_limit} mm/px); heuristic cumulative-gradient proxy suggests inspecting wrapped fringes."
            ),
            measured_value: Some(json!(abs_grad)),
            threshold: Some(json!(warn_limit)),
            remediation: Some(
                "Inspect wrapped fringes and connected components closely; consider L-band or shorter repeat intervals."
                    .to_owned(),
            ),
        },
        AliasingRisk::None => InvariantCheckResult {
            code: INV_ALIAS_002.to_owned(),
            name: "Nyquist Gradient Ceiling".to_owned(),
            status: AuditStatus::Pass,
            message: format!(
                "Maximum adjacent gradient {abs_grad} mm/px is within 0.8 * lambda/4 ({warn_limit} mm/px); cumulative gradient is a heuristic proxy for per-interferogram aliasing."
            ),
            measured_value: Some(json!(abs_grad)),
            threshold: Some(json!(nyquist_rounded)),
            remediation: None,
        },
    }
}

fn opt_close(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => (x - y).abs() <= GRID_FLOAT_TOL,
        (None, None) => true,
        _ => false,
    }
}

fn crs_signature(epsg: Option<i64>, utm_zone: Option<&str>) -> Option<String> {
    if let Some(code) = epsg {
        Some(format!("EPSG:{code}"))
    } else {
        utm_zone
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|z| format!("UTM:{}", z.to_ascii_uppercase()))
    }
}

/// `INV-CRS-003`: Grid and CRS consistency across companion MintPy HDF5 files.
pub fn evaluate_crs_grid_invariant(
    primary: &GridMetadata,
    companions: &[CompanionGridEntry],
) -> InvariantCheckResult {
    if companions.is_empty() {
        return InvariantCheckResult {
            code: INV_CRS_003.to_owned(),
            name: "Grid & CRS Consistency".to_owned(),
            status: AuditStatus::Info,
            message: "Unevaluated: no companion MintPy HDF5 layers were supplied for cross-grid verification.".to_owned(),
            measured_value: Some(json!(format!("{}x{}", primary.n_rows, primary.n_cols))),
            threshold: Some(json!("matching dimensions, transform, and CRS across companion layers")),
            remediation: None,
        };
    }
    let primary_crs = crs_signature(primary.crs_epsg, primary.crs_utm_zone.as_deref());
    let primary_transform_complete = primary.x_first.is_some()
        && primary.y_first.is_some()
        && primary.x_step.is_some()
        && primary.y_step.is_some();
    let mut mismatches = Vec::new();
    let mut missing_crs = primary_crs.is_none();
    let mut missing_transform = !primary_transform_complete;
    for c in companions {
        let dims_ok = c.n_rows == primary.n_rows && c.n_cols == primary.n_cols;
        let comp_crs = crs_signature(c.crs_epsg, c.crs_utm_zone.as_deref());
        if comp_crs.is_none() {
            missing_crs = true;
        }
        let comp_transform_complete =
            c.x_first.is_some() && c.y_first.is_some() && c.x_step.is_some() && c.y_step.is_some();
        if !comp_transform_complete {
            missing_transform = true;
        }
        let crs_ok = match (&primary_crs, &comp_crs) {
            (Some(a), Some(b)) => a == b,
            (None, None) => true,
            _ => false,
        };
        let origin_ok = opt_close(c.x_first, primary.x_first)
            && opt_close(c.y_first, primary.y_first)
            && opt_close(c.x_step, primary.x_step)
            && opt_close(c.y_step, primary.y_step);
        if !(dims_ok && crs_ok && origin_ok) {
            mismatches.push(format!(
                "{} ({}x{}, crs={})",
                c.name,
                c.n_rows,
                c.n_cols,
                comp_crs.as_deref().unwrap_or("missing")
            ));
        }
    }
    if !mismatches.is_empty() {
        InvariantCheckResult {
            code: INV_CRS_003.to_owned(),
            name: "Grid & CRS Consistency".to_owned(),
            status: AuditStatus::Fail,
            message: format!(
                "GRID_OR_CRS_MISMATCH: companion layer(s) disagree with primary grid {}x{} (crs={}): {}",
                primary.n_rows,
                primary.n_cols,
                primary_crs.as_deref().unwrap_or("missing"),
                mismatches.join(", ")
            ),
            measured_value: Some(json!(mismatches)),
            threshold: Some(json!(format!(
                "{}x{}, crs={}",
                primary.n_rows,
                primary.n_cols,
                primary_crs.as_deref().unwrap_or("missing")
            ))),
            remediation: Some(
                "Re-align or re-geocode companion MintPy HDF5 layers onto a common grid and CRS before mixing values."
                    .to_owned(),
            ),
        }
    } else if missing_crs || missing_transform {
        InvariantCheckResult {
            code: INV_CRS_003.to_owned(),
            name: "Grid & CRS Consistency".to_owned(),
            status: AuditStatus::Info,
            message: format!(
                "Grid dimensions match across {} companion product(s), but CRS or affine transform metadata is incomplete on one or more layers.",
                companions.len()
            ),
            measured_value: Some(json!(format!("{}x{}", primary.n_rows, primary.n_cols))),
            threshold: Some(json!("explicit EPSG/UTM_ZONE and X_FIRST/Y_FIRST/X_STEP/Y_STEP")),
            remediation: Some(
                "Populate EPSG or UTM_ZONE and geotransform attributes in all MintPy HDF5 products to verify CRS parity."
                    .to_owned(),
            ),
        }
    } else {
        InvariantCheckResult {
            code: INV_CRS_003.to_owned(),
            name: "Grid & CRS Consistency".to_owned(),
            status: AuditStatus::Pass,
            message: format!(
                "Primary and {} companion product(s) share identical grid dimensions, CRS ({}), and transform (WGS84 geodesic distances enforced).",
                companions.len(),
                primary_crs.as_deref().unwrap_or("unknown")
            ),
            measured_value: Some(json!(format!("{}x{}", primary.n_rows, primary.n_cols))),
            threshold: Some(json!(primary_crs)),
            remediation: None,
        }
    }
}

/// `INV-REF-004`: Reference pixel integrity (`REF_Y`/`REF_X` in bounds, unmasked, finite DEM,
/// `tcoh >= 0.70`, `|ts[ref_date, ref_y, ref_x]| < 1e-6 m`).
///
/// Uses `files_present` to distinguish a missing companion dataset (`AuditStatus::Info`)
/// from a present dataset whose reference pixel value is non-finite (`AuditStatus::Fail`).
pub fn evaluate_reference_pixel_invariant(
    ref_px: &ReferencePixelSummary,
    n_rows: i64,
    n_cols: i64,
    files_present: &FilesPresent,
) -> InvariantCheckResult {
    let (Some(ry), Some(rx)) = (ref_px.row, ref_px.col) else {
        return InvariantCheckResult {
            code: INV_REF_004.to_owned(),
            name: "Reference Pixel Integrity".to_owned(),
            status: AuditStatus::Fail,
            message: "REF_Y/REF_X metadata is missing from the MintPy workspace.".to_owned(),
            measured_value: None,
            threshold: Some(json!(
                "in_bounds, unmasked, finite DEM, tcoh>=0.70, |ts|<1e-6m"
            )),
            remediation: Some(
                "Re-run reference_point stage on a stable coherent pixel.".to_owned(),
            ),
        };
    };
    if ry < 0 || ry >= n_rows || rx < 0 || rx >= n_cols {
        return InvariantCheckResult {
            code: INV_REF_004.to_owned(),
            name: "Reference Pixel Integrity".to_owned(),
            status: AuditStatus::Fail,
            message: format!(
                "Reference pixel ({ry}, {rx}) is out of grid bounds ({n_rows}x{n_cols})."
            ),
            measured_value: Some(json!([ry, rx])),
            threshold: Some(json!([n_rows, n_cols])),
            remediation: Some(
                "Select a valid reference pixel strictly inside the raster grid.".to_owned(),
            ),
        };
    }
    if !ref_px.valid {
        return InvariantCheckResult {
            code: INV_REF_004.to_owned(),
            name: "Reference Pixel Integrity".to_owned(),
            status: AuditStatus::Fail,
            message: format!(
                "Reference pixel ({ry}, {rx}) is masked or contains non-finite values."
            ),
            measured_value: Some(json!(false)),
            threshold: Some(json!(true)),
            remediation: Some(
                "Relocate the reference point to an unmasked, stable coherent scatterer."
                    .to_owned(),
            ),
        };
    }
    if files_present.geometry_h5 {
        match ref_px.dem_height_m {
            Some(dem) if dem.is_finite() => {}
            _ => {
                return InvariantCheckResult {
                    code: INV_REF_004.to_owned(),
                    name: "Reference Pixel Integrity".to_owned(),
                    status: AuditStatus::Fail,
                    message: format!("Reference pixel ({ry}, {rx}) has missing or non-finite DEM height in geometry file."),
                    measured_value: Some(Value::Null),
                    threshold: Some(json!("finite DEM")),
                    remediation: Some(
                        "Relocate the reference point to a pixel with valid DEM elevation.".to_owned(),
                    ),
                };
            }
        }
    }
    if files_present.timeseries_h5 {
        if !ref_px.ref_date_found {
            return InvariantCheckResult {
                code: INV_REF_004.to_owned(),
                name: "Reference Pixel Integrity".to_owned(),
                status: AuditStatus::Fail,
                message: "REF_DATE attribute is missing from the timeseries epoch list.".to_owned(),
                measured_value: Some(json!(false)),
                threshold: Some(json!("REF_DATE present in timeseries dates")),
                remediation: Some(
                    "Update REF_DATE to a valid epoch present in timeseries.h5.".to_owned(),
                ),
            };
        }
        match ref_px.ref_ts_value_m {
            Some(ts_val) if ts_val.is_finite() && ts_val.abs() < REF_DATE_ZERO_EPS_M => {}
            Some(ts_val) => {
                return InvariantCheckResult {
                    code: INV_REF_004.to_owned(),
                    name: "Reference Pixel Integrity".to_owned(),
                    status: AuditStatus::Fail,
                    message: format!(
                        "Reference pixel residual |ts[ref_date, {ry}, {rx}]| = {:.3e} m exceeds 1e-6 m tolerance.",
                        ts_val.abs()
                    ),
                    measured_value: Some(json!(ts_val)),
                    threshold: Some(json!(REF_DATE_ZERO_EPS_M)),
                    remediation: Some("Re-reference timeseries.h5 to (REF_DATE, REF_Y, REF_X) so displacement is exact 0.0.".to_owned()),
                };
            }
            None => {
                return InvariantCheckResult {
                    code: INV_REF_004.to_owned(),
                    name: "Reference Pixel Integrity".to_owned(),
                    status: AuditStatus::Fail,
                    message: format!(
                        "Reference pixel ({ry}, {rx}) has missing or non-finite REF_DATE displacement in timeseries file."
                    ),
                    measured_value: Some(Value::Null),
                    threshold: Some(json!(REF_DATE_ZERO_EPS_M)),
                    remediation: Some("Re-reference timeseries.h5 to a valid unmasked pixel at REF_DATE.".to_owned()),
                };
            }
        }
    }
    if files_present.temporal_coherence_h5 {
        match ref_px.temporal_coherence {
            Some(tcoh) if tcoh.is_finite() => {
                if tcoh < REF_TCOH_MIN_THRESHOLD {
                    return InvariantCheckResult {
                        code: INV_REF_004.to_owned(),
                        name: "Reference Pixel Integrity".to_owned(),
                        status: AuditStatus::Warn,
                        message: format!(
                            "Reference pixel temporal coherence ({tcoh:.3}) is below recommended {REF_TCOH_MIN_THRESHOLD:.2} floor."
                        ),
                        measured_value: Some(json!(tcoh)),
                        threshold: Some(json!(REF_TCOH_MIN_THRESHOLD)),
                        remediation: Some("Consider moving the reference point to bedrock/urban scatterers with temporal coherence >= 0.70.".to_owned()),
                    };
                }
            }
            _ => {
                return InvariantCheckResult {
                    code: INV_REF_004.to_owned(),
                    name: "Reference Pixel Integrity".to_owned(),
                    status: AuditStatus::Fail,
                    message: format!(
                        "Reference pixel ({ry}, {rx}) has missing or non-finite temporal coherence."
                    ),
                    measured_value: Some(Value::Null),
                    threshold: Some(json!(REF_TCOH_MIN_THRESHOLD)),
                    remediation: Some(
                        "Relocate the reference point to a coherent pixel.".to_owned(),
                    ),
                };
            }
        }
    }

    let mut missing_companions = Vec::new();
    if !files_present.geometry_h5 {
        missing_companions.push("geometry");
    }
    if !files_present.timeseries_h5 {
        missing_companions.push("timeseries");
    }
    if !files_present.temporal_coherence_h5 {
        missing_companions.push("temporalCoherence");
    }
    if !files_present.mask_h5 {
        missing_companions.push("mask");
    }
    if !missing_companions.is_empty() {
        return InvariantCheckResult {
            code: INV_REF_004.to_owned(),
            name: "Reference Pixel Integrity".to_owned(),
            status: AuditStatus::Info,
            message: format!(
                "Reference pixel ({ry}, {rx}) is in bounds and unmasked, but companion check(s) could not be evaluated (missing: {}).",
                missing_companions.join(", ")
            ),
            measured_value: ref_px.temporal_coherence.map(|v| json!(v)),
            threshold: Some(json!(REF_TCOH_MIN_THRESHOLD)),
            remediation: None,
        };
    }

    InvariantCheckResult {
        code: INV_REF_004.to_owned(),
        name: "Reference Pixel Integrity".to_owned(),
        status: AuditStatus::Pass,
        message: format!("Reference pixel ({ry}, {rx}) is in bounds, unmasked, has finite DEM/REF_DATE zero offset, and coherence >= {REF_TCOH_MIN_THRESHOLD:.2}."),
        measured_value: ref_px.temporal_coherence.map(|v| json!(v)),
        threshold: Some(json!(REF_TCOH_MIN_THRESHOLD)),
        remediation: None,
    }
}

/// `INV-EPOCH-005`: Strict epoch `YYYYMMDD` monotonicity and `0.0 != NaN`.
pub fn evaluate_epoch_invariant(
    dates: &[String],
    series_opt: Option<&[f64]>,
) -> InvariantCheckResult {
    evaluate_epoch_invariant_with_presence(dates, series_opt, true)
}

pub fn evaluate_epoch_invariant_with_presence(
    dates: &[String],
    series_opt: Option<&[f64]>,
    timeseries_present: bool,
) -> InvariantCheckResult {
    if dates.is_empty() {
        if !timeseries_present {
            return InvariantCheckResult {
                code: INV_EPOCH_005.to_owned(),
                name: "Epoch Monotonicity & Finite Values".to_owned(),
                status: AuditStatus::Info,
                message: "Unevaluated: timeseries.h5 is absent from this workspace.".to_owned(),
                measured_value: Some(json!(0)),
                threshold: Some(json!(">= 1 valid YYYYMMDD epoch")),
                remediation: None,
            };
        }
        return InvariantCheckResult {
            code: INV_EPOCH_005.to_owned(),
            name: "Epoch Monotonicity & Finite Values".to_owned(),
            status: AuditStatus::Fail,
            message: "Epoch date list is empty.".to_owned(),
            measured_value: Some(json!(0)),
            threshold: Some(json!(">= 1 valid YYYYMMDD epoch")),
            remediation: Some(
                "Verify timeseries.h5 contains a non-empty 'date' dataset.".to_owned(),
            ),
        };
    }

    let mut prev_day: Option<i64> = None;
    for (idx, d) in dates.iter().enumerate() {
        let Some((day, _)) = parse_yyyymmdd_to_days_and_years(d) else {
            return InvariantCheckResult {
                code: INV_EPOCH_005.to_owned(),
                name: "Epoch Monotonicity & Finite Values".to_owned(),
                status: AuditStatus::Fail,
                message: format!(
                    "Epoch at index {idx} ('{d}') is not a valid Gregorian YYYYMMDD date."
                ),
                measured_value: Some(json!(d)),
                threshold: Some(json!("strictly increasing valid YYYYMMDD")),
                remediation: Some(
                    "Rebuild timeseries.h5 date vector with valid YYYYMMDD epochs.".to_owned(),
                ),
            };
        };
        if let Some(prev) = prev_day {
            if day <= prev {
                return InvariantCheckResult {
                    code: INV_EPOCH_005.to_owned(),
                    name: "Epoch Monotonicity & Finite Values".to_owned(),
                    status: AuditStatus::Fail,
                    message: format!("Epochs are not strictly monotonic at index {idx} ('{d}')."),
                    measured_value: Some(json!(d)),
                    threshold: Some(json!("dates[i] < dates[i+1]")),
                    remediation: Some("Sort and deduplicate epochs in timeseries.h5.".to_owned()),
                };
            }
        }
        prev_day = Some(day);
    }

    if let Some(series) = series_opt {
        if series.len() != dates.len() {
            return InvariantCheckResult {
                code: INV_EPOCH_005.to_owned(),
                name: "Epoch Monotonicity & Finite Values".to_owned(),
                status: AuditStatus::Fail,
                message: format!(
                    "Time-series length ({}) does not match epoch count ({}).",
                    series.len(),
                    dates.len()
                ),
                measured_value: Some(json!(series.len())),
                threshold: Some(json!(dates.len())),
                remediation: Some(
                    "Rebuild timeseries.h5 so displacement samples align 1-to-1 with dates."
                        .to_owned(),
                ),
            };
        }
        if series.iter().any(|v| !v.is_finite()) {
            return InvariantCheckResult {
                code: INV_EPOCH_005.to_owned(),
                name: "Epoch Monotonicity & Finite Values".to_owned(),
                status: AuditStatus::Fail,
                message: "Time-series contains NaN/Inf values; returned as masked_nodata without fabricating zeros.".to_owned(),
                measured_value: Some(json!("non-finite")),
                threshold: Some(json!("all finite (0.0 preserved as valid)")),
                remediation: Some("Choose an unmasked pixel or inspect maskTempCoh.h5.".to_owned()),
            };
        }
        return InvariantCheckResult {
            code: INV_EPOCH_005.to_owned(),
            name: "Epoch Monotonicity & Finite Values".to_owned(),
            status: AuditStatus::Pass,
            message: format!("{} epochs are valid YYYYMMDD and strictly increasing; finite values preserved (0.0 != NaN).", dates.len()),
            measured_value: Some(json!(dates.len())),
            threshold: Some(json!("strictly increasing valid YYYYMMDD")),
            remediation: None,
        };
    }

    InvariantCheckResult {
        code: INV_EPOCH_005.to_owned(),
        name: "Epoch Monotonicity & Finite Values".to_owned(),
        status: AuditStatus::Info,
        message: format!(
            "{} epochs are valid YYYYMMDD and strictly increasing; per-pixel finiteness is evaluated on point queries.",
            dates.len()
        ),
        measured_value: Some(json!(dates.len())),
        threshold: Some(json!("strictly increasing valid YYYYMMDD")),
        remediation: None,
    }
}

fn canonical_orbit_dir(raw: Option<&str>) -> Option<&'static str> {
    match raw.map(|s| s.trim().to_ascii_uppercase()).as_deref() {
        Some("ASCENDING") => Some("ASCENDING"),
        Some("DESCENDING") => Some("DESCENDING"),
        _ => None,
    }
}

fn valid_positive_wavelength(wl: Option<f64>) -> Option<f64> {
    wl.filter(|v| v.is_finite() && *v > 0.0)
}

fn format_wavelength_display(wl: Option<f64>) -> String {
    match wl.filter(|v| v.is_finite() && *v > 0.0) {
        Some(v) => format!("{v:.6} m"),
        None => "unknown".to_owned(),
    }
}

/// `INV-ORBIT-006`: Orbit pass (`ASCENDING` vs `DESCENDING`) and wavelength consistency
/// across multi-track workspaces.
pub fn evaluate_orbit_consistency_invariant(
    primary: &SensorMetadata,
    secondary: Option<&SensorMetadata>,
) -> InvariantCheckResult {
    let p_orbit = canonical_orbit_dir(primary.orbit_direction.as_deref());
    let p_wl = valid_positive_wavelength(primary.wavelength_m);
    let Some(other) = secondary else {
        let orbit_label = p_orbit
            .or(primary.orbit_direction.as_deref())
            .unwrap_or("unknown");
        let status = if p_orbit.is_some() && p_wl.is_some() {
            AuditStatus::Pass
        } else {
            AuditStatus::Info
        };
        let wl_label = format_wavelength_display(p_wl);
        return InvariantCheckResult {
            code: INV_ORBIT_006.to_owned(),
            name: "Orbit Pass & Wavelength Consistency".to_owned(),
            status,
            message: format!(
                "Single-track workspace audit (orbit={orbit_label}, wavelength={wl_label})."
            ),
            measured_value: Some(json!(orbit_label)),
            threshold: Some(json!(
                "canonical ASCENDING/DESCENDING and positive finite wavelength"
            )),
            remediation: if status == AuditStatus::Info {
                Some("Populate canonical ORBIT_DIRECTION and positive WAVELENGTH attributes for dual-track comparisons.".to_owned())
            } else {
                None
            },
        };
    };

    let s_orbit = canonical_orbit_dir(other.orbit_direction.as_deref());
    let s_wl = valid_positive_wavelength(other.wavelength_m);
    let orbit_mismatch = match (p_orbit, s_orbit) {
        (Some(a), Some(b)) => a != b,
        _ => true,
    };

    // Fail closed if wavelength is missing, non-finite, or non-positive on either side!
    let wavelength_mismatch = match (p_wl, s_wl) {
        (Some(a), Some(b)) => (a - b).abs() > WAVELENGTH_MATCH_TOL_M,
        _ => true,
    };

    if orbit_mismatch || wavelength_mismatch {
        let p_wl_label = format_wavelength_display(primary.wavelength_m);
        let s_wl_label = format_wavelength_display(other.wavelength_m);
        return InvariantCheckResult {
            code: INV_ORBIT_006.to_owned(),
            name: "Orbit Pass & Wavelength Consistency".to_owned(),
            status: AuditStatus::Fail,
            message: format!(
                "ORBIT_GEOMETRY_MISMATCH: primary (orbit={}, wavelength={p_wl_label}) vs comparison (orbit={}, wavelength={s_wl_label}).",
                p_orbit.unwrap_or("unknown_or_invalid"),
                s_orbit.unwrap_or("unknown_or_invalid"),
            ),
            measured_value: Some(json!({
                "primary_orbit": p_orbit,
                "comparison_orbit": s_orbit,
                "primary_wavelength_m": primary.wavelength_m,
                "comparison_wavelength_m": other.wavelength_m
            })),
            threshold: Some(json!("same canonical orbit direction and positive wavelength band for raw LOS comparison")),
            remediation: Some(
                "Never directly difference or average ascending and descending LOS rasters; verify canonical ORBIT_DIRECTION and positive WAVELENGTH on both tracks and run 2D East-West / Vertical decomposition using incidenceAngle and azimuthAngle on a common grid."
                    .to_owned(),
            ),
        };
    }

    InvariantCheckResult {
        code: INV_ORBIT_006.to_owned(),
        name: "Orbit Pass & Wavelength Consistency".to_owned(),
        status: AuditStatus::Pass,
        message: "Primary and comparison workspaces share matching canonical orbit pass direction and radar wavelength.".to_owned(),
        measured_value: Some(json!(p_orbit)),
        threshold: Some(json!("matching canonical orbit direction and positive wavelength")),
        remediation: None,
    }
}

/// `INV-BOUNDS-007`: No-clamp bounds and workspace path containment confirmation.
pub fn evaluate_bounds_invariant(status: QueryStatus, detail: &str) -> InvariantCheckResult {
    match status {
        QueryStatus::OutOfBounds => InvariantCheckResult {
            code: INV_BOUNDS_007.to_owned(),
            name: "No-Clamp Bounds & Path Containment".to_owned(),
            status: AuditStatus::Fail,
            message: format!("Requested coordinate is out of bounds and was NOT clamped: {detail}"),
            measured_value: Some(json!("out_of_bounds")),
            threshold: Some(json!("0 <= row < n_rows, 0 <= col < n_cols")),
            remediation: Some(
                "Query coordinates strictly within the raster grid footprint.".to_owned(),
            ),
        },
        QueryStatus::MaskedNodata => InvariantCheckResult {
            code: INV_BOUNDS_007.to_owned(),
            name: "No-Clamp Bounds & Path Containment".to_owned(),
            status: AuditStatus::Info,
            message: format!("Path confinement verified; sample is masked/nodata: {detail}"),
            measured_value: Some(json!("masked_nodata")),
            threshold: Some(json!("workspace-relative non-symlink path, no clamping")),
            remediation: None,
        },
        QueryStatus::Ok => InvariantCheckResult {
            code: INV_BOUNDS_007.to_owned(),
            name: "No-Clamp Bounds & Path Containment".to_owned(),
            status: AuditStatus::Pass,
            message: format!("Workspace path containment and no-clamp bounds verified: {detail}"),
            measured_value: Some(json!("contained")),
            threshold: Some(json!("workspace-relative non-symlink path, no clamping")),
            remediation: None,
        },
    }
}

fn check_to_flag(check: &InvariantCheckResult) -> Option<InvariantFlag> {
    let severity = match check.status {
        AuditStatus::Pass => return None,
        AuditStatus::Info => InvariantSeverity::Info,
        AuditStatus::Warn => InvariantSeverity::Warn,
        AuditStatus::Fail => InvariantSeverity::Fail,
    };
    Some(InvariantFlag {
        code: check.code.clone(),
        severity,
        message: check.message.clone(),
        measured_value: check.measured_value.clone(),
        threshold: check.threshold.clone(),
        remediation: check.remediation.clone(),
    })
}

const CONFINED_MINTPY_SUBDIRS: &[&str] = &["derived", "geo", "inputs"];
const CONFINED_MINTPY_FILES: &[&str] = &[
    ".eostage_pipeline_tropo",
    "velocity.h5",
    "geo_velocity.h5",
    "timeseries.h5",
    "timeseries_base.h5",
    "maskTempCoh.h5",
    "temporalCoherence.h5",
    "geo_temporalCoherence.h5",
    "geometryGeo.h5",
    "geometryRadar.h5",
    "derived/velocity_corrected.h5",
    "derived/timeseries_corrected.h5",
    "derived/mask_temp_coh.h5",
    "geo/geo_velocity.h5",
    "geo/geo_temporalCoherence.h5",
    "inputs/geometryGeo.h5",
    "inputs/geometryRadar.h5",
];

/// Verifies no candidate MintPy subdirectory or HDF5/marker file is a symlink,
/// wrong file type, unreadable, or escaping confinement BEFORE spawning any
/// subprocess or writing any temp file. Distinguishes genuinely absent entries
/// (`io::ErrorKind::NotFound`) from invalid artifacts (fail-closed `Err`).
pub(crate) fn verify_no_mintpy_symlinks(mintpy_dir: &Path) -> Result<(), TsEngineError> {
    let root_canon = crate::acp_host::strip_windows_verbatim_prefix(
        &fs::canonicalize(mintpy_dir).map_err(|_| {
            TsEngineError::new(
                INV_BOUNDS_007,
                "failed to canonicalize MintPy workspace directory",
            )
        })?,
    );
    for sub in CONFINED_MINTPY_SUBDIRS {
        let p = mintpy_dir.join(sub);
        let meta = match fs::symlink_metadata(&p) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(TsEngineError::new(
                    INV_BOUNDS_007,
                    format!("failed to inspect MintPy subdirectory '{sub}': {e}"),
                ));
            }
        };
        if meta.file_type().is_symlink() {
            return Err(TsEngineError::new(
                INV_BOUNDS_007,
                format!("symlinks are forbidden for MintPy subdirectory '{sub}'"),
            ));
        }
        if !meta.is_dir() {
            return Err(TsEngineError::new(
                INV_BOUNDS_007,
                format!("MintPy subdirectory '{sub}' must be a regular directory"),
            ));
        }
        let canon =
            crate::acp_host::strip_windows_verbatim_prefix(&fs::canonicalize(&p).map_err(|e| {
                TsEngineError::new(
                    INV_BOUNDS_007,
                    format!("failed to canonicalize MintPy subdirectory '{sub}': {e}"),
                )
            })?);
        if !canon.starts_with(&root_canon) {
            return Err(TsEngineError::new(
                INV_BOUNDS_007,
                format!("MintPy subdirectory '{sub}' escapes confined directory"),
            ));
        }
    }
    for rel in CONFINED_MINTPY_FILES {
        let p = mintpy_dir.join(rel);
        let meta = match fs::symlink_metadata(&p) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(TsEngineError::new(
                    INV_BOUNDS_007,
                    format!("failed to inspect MintPy artifact '{rel}': {e}"),
                ));
            }
        };
        if meta.file_type().is_symlink() {
            return Err(TsEngineError::new(
                INV_BOUNDS_007,
                format!("symlinks are forbidden for MintPy artifact '{rel}'"),
            ));
        }
        if !meta.is_file() {
            return Err(TsEngineError::new(
                INV_BOUNDS_007,
                format!("MintPy artifact '{rel}' must be a regular file"),
            ));
        }
        let canon =
            crate::acp_host::strip_windows_verbatim_prefix(&fs::canonicalize(&p).map_err(|e| {
                TsEngineError::new(
                    INV_BOUNDS_007,
                    format!("failed to canonicalize MintPy artifact '{rel}': {e}"),
                )
            })?);
        if !canon.starts_with(&root_canon) {
            return Err(TsEngineError::new(
                INV_BOUNDS_007,
                format!("MintPy artifact '{rel}' escapes confined directory"),
            ));
        }
    }
    Ok(())
}

/// Validates and confines `cf_grid_rel_path` strictly inside `workspace_root`
/// (no traversal, no symlink root/ancestors/target, regular `.nc` file only).
pub fn validate_cf_grid_rel_path(
    workspace_root: &Path,
    cf_grid_rel_path: &str,
) -> Result<PathBuf, TsEngineError> {
    let resolved = resolve_workspace_relative_path(workspace_root, cf_grid_rel_path)
        .map_err(|e| TsEngineError::new(INV_BOUNDS_007, e))?;
    let is_nc = resolved
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("nc"));
    if !is_nc {
        return Err(TsEngineError::new(
            "INVALID_CF_GRID_EXT",
            "cf_grid_rel_path must reference a .nc NetCDF-4 data cube file",
        ));
    }
    let meta = fs::symlink_metadata(&resolved).map_err(|_| {
        TsEngineError::new(
            "CF_GRID_NOT_FOUND",
            format!("CF-1.8 cube '{cf_grid_rel_path}' does not exist inside workspace"),
        )
    })?;
    if meta.file_type().is_symlink() {
        return Err(TsEngineError::new(
            INV_BOUNDS_007,
            "symlinks are forbidden for CF-1.8 data cube files",
        ));
    }
    if !meta.is_file() {
        return Err(TsEngineError::new(
            INV_BOUNDS_007,
            "cf_grid_rel_path must reference a regular file",
        ));
    }
    let ws_canon = fs::canonicalize(workspace_root)
        .map_err(|_| TsEngineError::new(INV_BOUNDS_007, "failed to canonicalize workspace root"))?;
    let file_canon = fs::canonicalize(&resolved).map_err(|_| {
        TsEngineError::new(INV_BOUNDS_007, "failed to canonicalize CF-1.8 cube path")
    })?;
    if !file_canon.starts_with(&ws_canon) {
        return Err(TsEngineError::new(
            INV_BOUNDS_007,
            "resolved CF-1.8 cube escapes workspace root",
        ));
    }
    Ok(resolved)
}

/// Validates the XOR selector `(mintpy_rel_dir, cf_grid_rel_path)` with zero
/// backend/worker/HDF5 side effects on invalid inputs.
/// Empty or whitespace-only values are rejected uniformly with `INVALID_SOURCE_SELECTOR`.
pub fn validate_ts_source(
    workspace_root: &Path,
    mintpy_rel_dir: Option<&str>,
    cf_grid_rel_path: Option<&str>,
) -> Result<AuthorizedTsSource, TsEngineError> {
    match (mintpy_rel_dir, cf_grid_rel_path) {
        (Some(_), Some(_)) => Err(TsEngineError::new(
            "INVALID_SOURCE_SELECTOR",
            "provide either mintpy_rel_dir or cf_grid_rel_path, not both simultaneously",
        )),
        (None, None) => Err(TsEngineError::new(
            "INVALID_SOURCE_SELECTOR",
            "must provide exactly one of mintpy_rel_dir or cf_grid_rel_path",
        )),
        (Some(rel), None) if rel.trim().is_empty() => Err(TsEngineError::new(
            "INVALID_SOURCE_SELECTOR",
            "mintpy_rel_dir must not be empty or whitespace-only",
        )),
        (None, Some(rel)) if rel.trim().is_empty() => Err(TsEngineError::new(
            "INVALID_SOURCE_SELECTOR",
            "cf_grid_rel_path must not be empty or whitespace-only",
        )),
        (Some(rel), None) => {
            validate_mintpy_rel_dir(workspace_root, rel).map(AuthorizedTsSource::MintPyWorkspace)
        }
        (None, Some(rel)) => {
            let resolved_path = validate_cf_grid_rel_path(workspace_root, rel)?;
            #[cfg(unix)]
            let root_dev_ino = {
                use std::os::unix::fs::MetadataExt;
                let meta = std::fs::metadata(workspace_root).map_err(|e| {
                    TsEngineError::new(
                        INV_BOUNDS_007,
                        format!("failed to bind authorized workspace root identity: {e}"),
                    )
                })?;
                if !meta.is_dir() {
                    return Err(TsEngineError::new(
                        INV_BOUNDS_007,
                        "authorized workspace root is not a directory",
                    ));
                }
                Some((meta.dev(), meta.ino()))
            };
            Ok(AuthorizedTsSource::CfGridAsset {
                workspace_root: workspace_root.to_path_buf(),
                rel_path: rel.to_owned(),
                resolved_path,
                #[cfg(unix)]
                root_dev_ino,
            })
        }
    }
}

/// Validates and confines `mintpy_rel_dir` strictly inside `workspace_root`
/// (including intra-workspace subdirs and artifact symlinks) before any worker
/// materialization or execution.
pub fn validate_mintpy_rel_dir(
    workspace_root: &Path,
    mintpy_rel_dir: &str,
) -> Result<PathBuf, TsEngineError> {
    let resolved = resolve_workspace_relative_path(workspace_root, mintpy_rel_dir)
        .map_err(|e| TsEngineError::new(INV_BOUNDS_007, e))?;
    if !resolved.is_dir() {
        return Err(TsEngineError::new(
            "MINTPY_DIR_NOT_FOUND",
            format!("MintPy directory '{mintpy_rel_dir}' does not exist inside workspace"),
        ));
    }
    verify_no_mintpy_symlinks(&resolved)?;
    Ok(resolved)
}

/// Validates point query parameters with zero disk/worker side effects.
pub fn validate_point_request(
    req: &QueryPointRequest,
) -> Result<ValidatedPointQuery, TsEngineError> {
    let fit_model = req.fit_model.unwrap_or_default();
    let step_date = match fit_model {
        FitModel::LinearStep => {
            let sd = req.step_date.as_deref().map(str::trim).ok_or_else(|| {
                TsEngineError::new(
                    "MISSING_STEP_DATE",
                    "step_date (YYYYMMDD) is required when fit_model is linear_step",
                )
            })?;
            if parse_yyyymmdd_to_days_and_years(sd).is_none() {
                return Err(TsEngineError::new(
                    "INVALID_STEP_DATE",
                    format!("step_date '{sd}' is not a valid Gregorian YYYYMMDD date"),
                ));
            }
            Some(sd.to_owned())
        }
        _ => match req
            .step_date
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(sd) => {
                if parse_yyyymmdd_to_days_and_years(sd).is_none() {
                    return Err(TsEngineError::new(
                        "INVALID_STEP_DATE",
                        format!("step_date '{sd}' is not a valid Gregorian YYYYMMDD date"),
                    ));
                }
                Some(sd.to_owned())
            }
            None => None,
        },
    };

    let has_rc = req.row.is_some() || req.col.is_some();
    let has_ll = req.lat.is_some() || req.lon.is_some();
    if has_rc && has_ll {
        return Err(TsEngineError::new(
            "INVALID_COORDS",
            "provide either (lat, lon) or (row, col), not both simultaneously",
        ));
    }
    if has_rc {
        let (Some(row), Some(col)) = (req.row, req.col) else {
            return Err(TsEngineError::new(
                "INVALID_COORDS",
                "both 'row' and 'col' must be supplied together",
            ));
        };
        if row < 0 || col < 0 {
            return Err(TsEngineError::new(
                INV_BOUNDS_007,
                format!("negative pixel index ({row}, {col}) is out of bounds"),
            ));
        }
    } else if has_ll {
        let (Some(lat), Some(lon)) = (req.lat, req.lon) else {
            return Err(TsEngineError::new(
                "INVALID_COORDS",
                "both 'lat' and 'lon' must be supplied together",
            ));
        };
        validate_wgs84_lat_lon(lat, lon, "point")?;
    } else {
        return Err(TsEngineError::new(
            "INVALID_COORDS",
            "provide either (lat, lon) or (row, col)",
        ));
    }

    match (req.compare_ref_lat, req.compare_ref_lon) {
        (Some(lat), Some(lon)) => validate_wgs84_lat_lon(lat, lon, "compare_ref")?,
        (None, None) => {}
        _ => {
            return Err(TsEngineError::new(
                "INVALID_COORDS",
                "compare_ref_lat and compare_ref_lon must be supplied together",
            ));
        }
    }

    Ok(ValidatedPointQuery {
        row: req.row,
        col: req.col,
        lat: req.lat,
        lon: req.lon,
        fit_model,
        step_date,
        compare_ref_lat: req.compare_ref_lat,
        compare_ref_lon: req.compare_ref_lon,
    })
}

/// Validates spatial profile query parameters with zero disk/worker side effects.
pub fn validate_profile_request(
    req: &QueryProfileRequest,
) -> Result<ValidatedProfileQuery, TsEngineError> {
    validate_wgs84_lat_lon(req.start_lat, req.start_lon, "start")?;
    validate_wgs84_lat_lon(req.end_lat, req.end_lon, "end")?;

    let n_samples = req.n_samples.unwrap_or(DEFAULT_PROFILE_SAMPLES);
    if !(MIN_PROFILE_SAMPLES..=MAX_PROFILE_SAMPLES).contains(&n_samples) {
        return Err(TsEngineError::new(
            INV_BOUNDS_007,
            format!(
                "n_samples ({n_samples}) must be in {MIN_PROFILE_SAMPLES}..={MAX_PROFILE_SAMPLES}"
            ),
        ));
    }

    let swath_width_m = req.swath_width_m.unwrap_or(0.0);
    if !swath_width_m.is_finite() || !(0.0..=MAX_PROFILE_SWATH_M).contains(&swath_width_m) {
        return Err(TsEngineError::new(
            INV_BOUNDS_007,
            format!(
                "swath_width_m ({swath_width_m}) must be finite and in 0..={MAX_PROFILE_SWATH_M}"
            ),
        ));
    }

    let epoch_date = match req
        .epoch_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(ed) => {
            if parse_yyyymmdd_to_days_and_years(ed).is_none() {
                return Err(TsEngineError::new(
                    "INVALID_EPOCH_DATE",
                    format!("epoch_date '{ed}' is not a valid Gregorian YYYYMMDD date"),
                ));
            }
            Some(ed.to_owned())
        }
        None => None,
    };

    Ok(ValidatedProfileQuery {
        start_lat: req.start_lat,
        start_lon: req.start_lon,
        end_lat: req.end_lat,
        end_lon: req.end_lon,
        n_samples,
        swath_width_m,
        epoch_date,
    })
}

fn append_point_reference_invariant_flags(raw: &RawPointPayload, flags: &mut Vec<InvariantFlag>) {
    if !raw.ref_date_found {
        flags.push(InvariantFlag {
            code: INV_REF_004.to_owned(),
            severity: InvariantSeverity::Fail,
            message: "REF_DATE attribute is missing from timeseries epochs.".to_owned(),
            measured_value: Some(json!(false)),
            threshold: Some(json!("REF_DATE present in timeseries dates")),
            remediation: Some(
                "Update REF_DATE to a valid epoch present in timeseries.h5.".to_owned(),
            ),
        });
    }
    if raw.ref_ts_nonfinite {
        flags.push(InvariantFlag {
            code: INV_REF_004.to_owned(),
            severity: InvariantSeverity::Fail,
            message: "Reference pixel REF_DATE displacement is non-finite (NaN/Inf).".to_owned(),
            measured_value: Some(Value::Null),
            threshold: Some(json!(REF_DATE_ZERO_EPS_M)),
            remediation: Some(
                "Relocate reference pixel to a finite coherent scatterer.".to_owned(),
            ),
        });
    }
    if raw.ref_tcoh_nonfinite {
        flags.push(InvariantFlag {
            code: INV_REF_004.to_owned(),
            severity: InvariantSeverity::Fail,
            message: "Reference pixel temporal coherence is non-finite (NaN/Inf).".to_owned(),
            measured_value: Some(Value::Null),
            threshold: Some(json!(REF_TCOH_MIN_THRESHOLD)),
            remediation: Some("Relocate reference pixel to a coherent scatterer.".to_owned()),
        });
    }
    if raw.ref_dem_nonfinite {
        flags.push(InvariantFlag {
            code: INV_REF_004.to_owned(),
            severity: InvariantSeverity::Fail,
            message: "Reference pixel DEM height is non-finite (NaN/Inf).".to_owned(),
            measured_value: Some(Value::Null),
            threshold: Some(json!("finite DEM")),
            remediation: Some("Relocate reference pixel to valid DEM coverage.".to_owned()),
        });
    }
    if raw.ref_missing_or_oob == Some(true) {
        flags.push(InvariantFlag {
            code: INV_REF_004.to_owned(),
            severity: InvariantSeverity::Fail,
            message: "Reference pixel is missing or out of grid bounds.".to_owned(),
            measured_value: Some(json!([raw.reference_y, raw.reference_x])),
            threshold: Some(json!("in_bounds reference pixel")),
            remediation: Some(
                "Select a valid reference pixel strictly inside the raster grid.".to_owned(),
            ),
        });
    }
    if raw.ref_masked == Some(true) {
        flags.push(InvariantFlag {
            code: INV_REF_004.to_owned(),
            severity: InvariantSeverity::Fail,
            message: "Reference pixel is masked (valid_mask == 0 or fill).".to_owned(),
            measured_value: Some(json!(false)),
            threshold: Some(json!("unmasked reference pixel")),
            remediation: Some(
                "Relocate reference pixel to an unmasked, coherent scatterer.".to_owned(),
            ),
        });
    }
    if raw.has_mask && raw.ref_masked.is_none() && raw.ref_missing_or_oob != Some(true) {
        flags.push(InvariantFlag {
            code: INV_REF_004.to_owned(),
            severity: InvariantSeverity::Info,
            message: "Reference pixel mask status was not reported by backend.".to_owned(),
            measured_value: Some(Value::Null),
            threshold: Some(json!("unmasked reference pixel")),
            remediation: None,
        });
    }
    if !raw.has_mask {
        flags.push(InvariantFlag {
            code: INV_REF_004.to_owned(),
            severity: InvariantSeverity::Info,
            message: "Mask file is absent; reference and target masking could not be verified."
                .to_owned(),
            measured_value: Some(json!(false)),
            threshold: Some(json!("maskTempCoh.h5 present")),
            remediation: None,
        });
    }
    if let Some(ref_val) = raw.ref_ts_value_m {
        if !ref_val.is_finite() || ref_val.abs() >= REF_DATE_ZERO_EPS_M {
            flags.push(InvariantFlag {
                code: INV_REF_004.to_owned(),
                severity: InvariantSeverity::Fail,
                message: format!(
                    "Reference pixel residual |ts[ref_date, ref_y, ref_x]| = {:.3e} m exceeds 1e-6 m tolerance.",
                    ref_val.abs()
                ),
                measured_value: Some(json!(ref_val)),
                threshold: Some(json!(REF_DATE_ZERO_EPS_M)),
                remediation: Some(
                    "Re-reference timeseries.h5 to (REF_DATE, REF_Y, REF_X).".to_owned(),
                ),
            });
        }
    }
    if let Some(ref_tc) = raw.ref_temporal_coherence {
        if !ref_tc.is_finite() || ref_tc < REF_TCOH_MIN_THRESHOLD {
            flags.push(InvariantFlag {
                code: INV_REF_004.to_owned(),
                severity: if ref_tc.is_finite() {
                    InvariantSeverity::Warn
                } else {
                    InvariantSeverity::Fail
                },
                message: format!(
                    "Reference pixel temporal coherence ({ref_tc:.3}) fails >= {REF_TCOH_MIN_THRESHOLD:.2} check."
                ),
                measured_value: if ref_tc.is_finite() {
                    Some(json!(ref_tc))
                } else {
                    Some(Value::Null)
                },
                threshold: Some(json!(REF_TCOH_MIN_THRESHOLD)),
                remediation: Some("Select a coherent reference pixel (>= 0.70).".to_owned()),
            });
        }
    }
    if let Some(ref_dem) = raw.ref_dem_height_m {
        if !ref_dem.is_finite() {
            flags.push(InvariantFlag {
                code: INV_REF_004.to_owned(),
                severity: InvariantSeverity::Fail,
                message: "Reference pixel DEM height is non-finite.".to_owned(),
                measured_value: Some(Value::Null),
                threshold: Some(json!("finite DEM")),
                remediation: Some("Relocate reference pixel to valid DEM coverage.".to_owned()),
            });
        }
    }
}

/// Co-sourced scientific InSAR time-series query engine parameterized over `TimeSeriesBackend`.
pub struct TimeSeriesQueryEngine<B: TimeSeriesBackend> {
    backend: B,
}

impl<B: TimeSeriesBackend> TimeSeriesQueryEngine<B> {
    pub fn new(backend: B) -> Self {
        Self { backend }
    }

    pub fn query_point(
        &self,
        workspace_root: &Path,
        req: &QueryPointRequest,
    ) -> Result<QueryPointResponse, TsEngineError> {
        let source = validate_ts_source(
            workspace_root,
            req.mintpy_rel_dir.as_deref(),
            req.cf_grid_rel_path.as_deref(),
        )?;
        let validated = validate_point_request(req)?;
        let raw = self.backend.fetch_point(&source, &validated)?;

        let mut flags = Vec::new();
        let los_sign_str = raw
            .los_sign
            .clone()
            .unwrap_or_else(|| LOS_SIGN_POSITIVE_TOWARD_SATELLITE.to_owned());

        if raw.status == QueryStatus::OutOfBounds {
            let bounds_chk = evaluate_bounds_invariant(
                QueryStatus::OutOfBounds,
                &format!(
                    "row={:?}, col={:?}, shape=({:?}, {:?})",
                    raw.row, raw.col, raw.n_rows, raw.n_cols
                ),
            );
            if let Some(f) = check_to_flag(&bounds_chk) {
                flags.push(f);
            }
            return Ok(QueryPointResponse {
                status: QueryStatus::OutOfBounds,
                row: raw.row,
                col: raw.col,
                lat: raw.lat,
                lon: raw.lon,
                unit: "mm".to_owned(),
                los_sign: los_sign_str,
                wavelength_m: raw.wavelength_m,
                orbit_direction: raw.orbit_direction,
                reference_date: raw.reference_date,
                reference_y: raw.reference_y,
                reference_x: raw.reference_x,
                reference_lat: raw.reference_lat,
                reference_lon: raw.reference_lon,
                compare_reference_applied: raw.compare_reference_applied,
                velocity_mm_yr: None,
                velocity_std_mm_yr: None,
                fitted_velocity_mm_yr: None,
                seasonal_amplitude_mm: None,
                step_offset_mm: None,
                temporal_coherence: None,
                dem_height_m: None,
                fit_model: validated.fit_model,
                fit_rms_mm: None,
                dates: Vec::new(),
                raw_mm: Vec::new(),
                corrected_mm: Vec::new(),
                fitted_mm: Vec::new(),
                residual_mm: Vec::new(),
                invariant_flags: flags,
            });
        }

        let has_nonfinite = raw.corrected_m.iter().any(|v| !v.is_finite())
            || raw.raw_m.iter().any(|v| !v.is_finite());
        if raw.status == QueryStatus::MaskedNodata || has_nonfinite {
            let ep_chk = evaluate_epoch_invariant(
                &raw.dates,
                if has_nonfinite {
                    if raw.corrected_m.iter().any(|v| !v.is_finite()) {
                        Some(&raw.corrected_m)
                    } else {
                        Some(&raw.raw_m)
                    }
                } else {
                    None
                },
            );
            if let Some(f) = check_to_flag(&ep_chk) {
                flags.push(f);
            }
            append_point_reference_invariant_flags(&raw, &mut flags);
            return Ok(QueryPointResponse {
                status: QueryStatus::MaskedNodata,
                row: raw.row,
                col: raw.col,
                lat: raw.lat,
                lon: raw.lon,
                unit: "mm".to_owned(),
                los_sign: los_sign_str,
                wavelength_m: raw.wavelength_m,
                orbit_direction: raw.orbit_direction,
                reference_date: raw.reference_date,
                reference_y: raw.reference_y,
                reference_x: raw.reference_x,
                reference_lat: raw.reference_lat,
                reference_lon: raw.reference_lon,
                compare_reference_applied: raw.compare_reference_applied,
                velocity_mm_yr: None,
                velocity_std_mm_yr: None,
                fitted_velocity_mm_yr: None,
                seasonal_amplitude_mm: None,
                step_offset_mm: None,
                temporal_coherence: raw.temporal_coherence,
                dem_height_m: raw.dem_height_m,
                fit_model: validated.fit_model,
                fit_rms_mm: None,
                dates: Vec::new(),
                raw_mm: Vec::new(),
                corrected_mm: Vec::new(),
                fitted_mm: Vec::new(),
                residual_mm: Vec::new(),
                invariant_flags: flags,
            });
        }

        let sign_chk = evaluate_sign_invariant(raw.los_sign.as_deref(), raw.los_sign_explicit);
        if let Some(f) = check_to_flag(&sign_chk) {
            flags.push(f);
        }
        let ep_chk = evaluate_epoch_invariant(&raw.dates, Some(&raw.corrected_m));
        let epoch_ok = ep_chk.status == AuditStatus::Pass;
        if let Some(f) = check_to_flag(&ep_chk) {
            flags.push(f);
        }
        append_point_reference_invariant_flags(&raw, &mut flags);

        let raw_mm: Vec<f64> = raw
            .raw_m
            .iter()
            .map(|&v| round_decimals(v * 1000.0, 3))
            .collect();
        let corrected_mm: Vec<f64> = raw
            .corrected_m
            .iter()
            .map(|&v| round_decimals(v * 1000.0, 3))
            .collect();

        // Preserve INV-EPOCH-005 flags on non-monotonic/duplicate epochs instead
        // of masking them behind a hard OLS_SINGULAR_DESIGN error.
        let (
            fitted_velocity_mm_yr,
            seasonal_amplitude_mm,
            step_offset_mm,
            fit_model,
            fit_rms_mm,
            fitted_mm,
            residual_mm,
        ) = if epoch_ok {
            let fit = fit_ols_time_series(
                &raw.dates,
                &corrected_mm,
                validated.fit_model,
                validated.step_date.as_deref(),
            )?;
            (
                fit.fitted_velocity_mm_yr,
                fit.seasonal_amplitude_mm,
                fit.step_offset_mm,
                fit.effective_model,
                Some(fit.fit_rms_mm),
                fit.fitted_mm,
                fit.residual_mm,
            )
        } else {
            (
                None,
                None,
                None,
                validated.fit_model,
                None,
                Vec::new(),
                Vec::new(),
            )
        };

        Ok(QueryPointResponse {
            status: QueryStatus::Ok,
            row: raw.row,
            col: raw.col,
            lat: raw.lat.map(|v| round_decimals(v, 6)),
            lon: raw.lon.map(|v| round_decimals(v, 6)),
            unit: "mm".to_owned(),
            los_sign: los_sign_str,
            wavelength_m: raw.wavelength_m,
            orbit_direction: raw.orbit_direction,
            reference_date: raw.reference_date,
            reference_y: raw.reference_y,
            reference_x: raw.reference_x,
            reference_lat: raw.reference_lat.map(|v| round_decimals(v, 6)),
            reference_lon: raw.reference_lon.map(|v| round_decimals(v, 6)),
            compare_reference_applied: raw.compare_reference_applied,
            velocity_mm_yr: raw.velocity_m_yr.map(|v| round_decimals(v * 1000.0, 4)),
            velocity_std_mm_yr: raw.velocity_std_m_yr.map(|v| round_decimals(v * 1000.0, 4)),
            fitted_velocity_mm_yr,
            seasonal_amplitude_mm,
            step_offset_mm,
            temporal_coherence: raw.temporal_coherence.map(|v| round_decimals(v, 4)),
            dem_height_m: raw.dem_height_m.map(|v| round_decimals(v, 2)),
            fit_model,
            fit_rms_mm,
            dates: raw.dates,
            raw_mm,
            corrected_mm,
            fitted_mm,
            residual_mm,
            invariant_flags: flags,
        })
    }

    pub fn query_profile(
        &self,
        workspace_root: &Path,
        req: &QueryProfileRequest,
    ) -> Result<QueryProfileResponse, TsEngineError> {
        let source = validate_ts_source(
            workspace_root,
            req.mintpy_rel_dir.as_deref(),
            req.cf_grid_rel_path.as_deref(),
        )?;
        let validated = validate_profile_request(req)?;
        let raw = self.backend.fetch_profile(&source, &validated)?;

        let total_distance_km = round_decimals(
            wgs84_geodesic_distance_km(
                validated.start_lat,
                validated.start_lon,
                validated.end_lat,
                validated.end_lon,
            ),
            4,
        );
        let wavelength_opt = raw.wavelength_m.filter(|v| v.is_finite() && *v > 0.0);
        let nyquist_opt = wavelength_opt.map(nyquist_gradient_mm_per_px);
        let los_sign_str = raw
            .los_sign
            .clone()
            .unwrap_or_else(|| LOS_SIGN_POSITIVE_TOWARD_SATELLITE.to_owned());

        let mut flags = Vec::new();
        let sign_chk = evaluate_sign_invariant(raw.los_sign.as_deref(), raw.los_sign_explicit);
        if let Some(f) = check_to_flag(&sign_chk) {
            flags.push(f);
        }
        if !raw.dates.is_empty() {
            let ep_chk = evaluate_epoch_invariant(&raw.dates, None);
            if let Some(f) = check_to_flag(&ep_chk) {
                flags.push(f);
            }
        }

        let mut samples = Vec::with_capacity(raw.samples.len());
        let mut prev_valid_disp: Option<(f64, i64, i64)> = None;
        let mut max_grad: Option<f64> = None;
        let mut aliasing_warning_count: usize = 0;

        for (i, s) in raw.samples.iter().enumerate() {
            let dist_km = if i == 0 || !s.lat.is_finite() || !s.lon.is_finite() {
                0.0
            } else {
                round_decimals(
                    wgs84_geodesic_distance_km(
                        validated.start_lat,
                        validated.start_lon,
                        s.lat,
                        s.lon,
                    ),
                    4,
                )
            };
            let cum_mm = if s.valid {
                s.cumulative_disp_m
                    .filter(|v| v.is_finite())
                    .map(|v| round_decimals(v * 1000.0, 3))
            } else {
                None
            };
            let (adj_grad, risk) = if let (Some(curr_disp), Some((prev_disp, pr, pc))) =
                (cum_mm, prev_valid_disp)
            {
                let d_px = (((s.row - pr) as f64).powi(2) + ((s.col - pc) as f64).powi(2)).sqrt();
                let grad = if d_px > 0.0 {
                    round_decimals((curr_disp - prev_disp).abs() / d_px, 3)
                } else {
                    0.0
                };
                let r = nyquist_opt
                    .map(|nyq| classify_aliasing_risk(grad, nyq))
                    .unwrap_or(AliasingRisk::None);
                if matches!(r, AliasingRisk::Warn | AliasingRisk::Exceeded) {
                    aliasing_warning_count += 1;
                }
                max_grad = Some(max_grad.map_or(grad, |m| m.max(grad)));
                (Some(grad), r)
            } else {
                (None, AliasingRisk::None)
            };

            if s.valid {
                if let Some(d) = cum_mm {
                    prev_valid_disp = Some((d, s.row, s.col));
                }
            } else {
                prev_valid_disp = None;
            }

            samples.push(ProfileSample {
                index: s.index,
                distance_km: dist_km,
                lat: round_decimals(s.lat, 6),
                lon: round_decimals(s.lon, 6),
                row: s.row,
                col: s.col,
                valid: s.valid,
                velocity_mm_yr: s
                    .velocity_m_yr
                    .filter(|_| s.valid)
                    .map(|v| round_decimals(v * 1000.0, 4)),
                velocity_std_mm_yr: s
                    .velocity_std_m_yr
                    .filter(|_| s.valid)
                    .map(|v| round_decimals(v * 1000.0, 4)),
                cumulative_disp_mm: cum_mm,
                temporal_coherence: s
                    .temporal_coherence
                    .filter(|_| s.valid)
                    .map(|v| round_decimals(v, 4)),
                dem_height_m: s
                    .dem_height_m
                    .filter(|_| s.valid)
                    .map(|v| round_decimals(v, 2)),
                adjacent_gradient_mm_per_px: adj_grad,
                aliasing_risk: risk,
            });
        }

        // Combine secant sample-to-sample gradient with true 1-px Bresenham segment gradient.
        let effective_max_grad = match (max_grad, raw.max_segment_gradient_mm_per_px) {
            (Some(a), Some(b)) if b.is_finite() => Some(a.max(round_decimals(b.abs(), 3))),
            (Some(a), _) => Some(a),
            (None, Some(b)) if b.is_finite() => Some(round_decimals(b.abs(), 3)),
            _ => None,
        };
        let alias_chk = evaluate_aliasing_invariant(effective_max_grad, wavelength_opt);
        if let Some(f) = check_to_flag(&alias_chk) {
            flags.push(f);
        }

        let status = if raw.status == QueryStatus::OutOfBounds {
            let bounds_chk = evaluate_bounds_invariant(
                QueryStatus::OutOfBounds,
                "one or more transect samples fall outside raster bounds",
            );
            if let Some(f) = check_to_flag(&bounds_chk) {
                flags.push(f);
            }
            QueryStatus::OutOfBounds
        } else if samples.iter().all(|s| !s.valid) && !samples.is_empty() {
            QueryStatus::MaskedNodata
        } else {
            QueryStatus::Ok
        };

        Ok(QueryProfileResponse {
            status,
            unit: "mm".to_owned(),
            los_sign: los_sign_str,
            epoch_date: raw.epoch_date.or(validated.epoch_date),
            swath_width_m: validated.swath_width_m,
            effective_swath_width_m: raw.effective_swath_width_m,
            total_distance_km,
            wavelength_m: wavelength_opt,
            orbit_direction: raw.orbit_direction,
            nyquist_gradient_mm_per_px: nyquist_opt.map(|n| round_decimals(n, 3)),
            max_adjacent_gradient_mm_per_px: effective_max_grad,
            aliasing_warning_count,
            samples,
            invariant_flags: flags,
        })
    }

    pub fn workspace_summary(
        &self,
        workspace_root: &Path,
        req: &WorkspaceSummaryRequest,
    ) -> Result<WorkspaceSummaryResponse, TsEngineError> {
        let source = validate_ts_source(
            workspace_root,
            req.mintpy_rel_dir.as_deref(),
            req.cf_grid_rel_path.as_deref(),
        )?;
        let raw = self.backend.fetch_summary(&source)?;

        let mut flags = Vec::new();
        for chk in [
            evaluate_sign_invariant(Some(&raw.sensor.los_sign), raw.sensor.los_sign_explicit),
            evaluate_crs_grid_invariant(&raw.grid, &raw.companion_grids),
            evaluate_reference_pixel_invariant(
                &raw.reference_pixel,
                raw.grid.n_rows,
                raw.grid.n_cols,
                &raw.files_present,
            ),
            evaluate_epoch_invariant_with_presence(
                &raw.dates,
                None,
                raw.files_present.timeseries_h5,
            ),
        ] {
            if let Some(f) = check_to_flag(&chk) {
                flags.push(f);
            }
        }

        Ok(WorkspaceSummaryResponse {
            files_present: raw.files_present,
            grid: raw.grid,
            sensor: raw.sensor,
            temporal: raw.temporal,
            reference_pixel: raw.reference_pixel,
            velocity_stats_mm_yr: raw.velocity_stats_mm_yr,
            temporal_coherence_stats: raw.temporal_coherence_stats,
            invariant_flags: flags,
        })
    }

    pub fn audit_invariants(
        &self,
        workspace_root: &Path,
        req: &AuditInvariantsRequest,
    ) -> Result<AuditInvariantsResponse, TsEngineError> {
        let source = validate_ts_source(
            workspace_root,
            req.mintpy_rel_dir.as_deref(),
            req.cf_grid_rel_path.as_deref(),
        )?;
        let compare_source = match (
            req.compare_mintpy_rel_dir.as_deref(),
            req.compare_cf_grid_rel_path.as_deref(),
        ) {
            (None, None) => None,
            (c_mintpy, c_cf) => Some(validate_ts_source(workspace_root, c_mintpy, c_cf)?),
        };

        let primary = self.backend.fetch_summary(&source)?;
        let secondary = match compare_source {
            Some(ref src) => Some(self.backend.fetch_summary(src)?),
            None => None,
        };

        let source_label = req
            .mintpy_rel_dir
            .as_deref()
            .or(req.cf_grid_rel_path.as_deref())
            .unwrap_or("unknown");

        let ref_in_bounds = match (primary.reference_pixel.row, primary.reference_pixel.col) {
            (Some(ry), Some(rx)) => {
                ry >= 0 && ry < primary.grid.n_rows && rx >= 0 && rx < primary.grid.n_cols
            }
            _ => false,
        };
        let bounds_status = if ref_in_bounds {
            QueryStatus::Ok
        } else {
            QueryStatus::OutOfBounds
        };
        let checks = vec![
            evaluate_sign_invariant(
                Some(&primary.sensor.los_sign),
                primary.sensor.los_sign_explicit,
            ),
            evaluate_aliasing_invariant(
                req.max_adjacent_gradient_mm_per_px,
                primary.sensor.wavelength_m,
            ),
            evaluate_crs_grid_invariant(&primary.grid, &primary.companion_grids),
            evaluate_reference_pixel_invariant(
                &primary.reference_pixel,
                primary.grid.n_rows,
                primary.grid.n_cols,
                &primary.files_present,
            ),
            evaluate_epoch_invariant_with_presence(
                &primary.dates,
                None,
                primary.files_present.timeseries_h5,
            ),
            evaluate_orbit_consistency_invariant(
                &primary.sensor,
                secondary.as_ref().map(|s| &s.sensor),
            ),
            evaluate_bounds_invariant(
                bounds_status,
                &format!("source='{}'", scrub_host_paths(source_label)),
            ),
        ];

        let mut pass_count = 0usize;
        let mut info_count = 0usize;
        let mut warn_count = 0usize;
        let mut fail_count = 0usize;
        let mut flags = Vec::new();
        for c in &checks {
            match c.status {
                AuditStatus::Pass => pass_count += 1,
                AuditStatus::Info => info_count += 1,
                AuditStatus::Warn => warn_count += 1,
                AuditStatus::Fail => fail_count += 1,
            }
            if let Some(f) = check_to_flag(c) {
                flags.push(f);
            }
        }
        let overall_status = if fail_count > 0 {
            AuditStatus::Fail
        } else if warn_count > 0 {
            AuditStatus::Warn
        } else if pass_count > 0 {
            AuditStatus::Pass
        } else {
            AuditStatus::Info
        };

        Ok(AuditInvariantsResponse {
            overall_status,
            pass_count,
            info_count,
            warn_count,
            fail_count,
            checks,
            invariant_flags: flags,
        })
    }
}

/// Convenience helper composing the Python MintPy worker backend and the
/// native pure-Rust `CfGridBackend` behind one shared engine.
pub fn default_engine(
    app_data_dir: PathBuf,
) -> TimeSeriesQueryEngine<
    CompositeTimeSeriesBackend<
        PythonWorkerTimeSeriesBackend,
        crate::insar_ts_cf_grid::CfGridBackend,
    >,
> {
    TimeSeriesQueryEngine::new(CompositeTimeSeriesBackend::new(
        PythonWorkerTimeSeriesBackend::new(app_data_dir),
        crate::insar_ts_cf_grid::CfGridBackend::new(),
    ))
}

/// Trusted IPC-only helper allowing an optional Conda env override strictly
/// validated against host-discovered environments (MintPy only; ignored for
/// native CF-1.8 `.nc` cubes). Never exposed to MCP tools.
pub fn default_engine_with_trusted_env(
    app_data_dir: PathBuf,
    conda_env_path: Option<String>,
) -> TimeSeriesQueryEngine<
    CompositeTimeSeriesBackend<
        PythonWorkerTimeSeriesBackend,
        crate::insar_ts_cf_grid::CfGridBackend,
    >,
> {
    TimeSeriesQueryEngine::new(CompositeTimeSeriesBackend::new(
        PythonWorkerTimeSeriesBackend::with_trusted_conda_env(app_data_dir, conda_env_path),
        crate::insar_ts_cf_grid::CfGridBackend::new(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct FakeBackend {
        calls: Arc<AtomicUsize>,
        point_result: Option<RawPointPayload>,
        profile_result: Option<RawProfilePayload>,
        summary_result: Option<RawWorkspaceSummary>,
        secondary_summary: Option<RawWorkspaceSummary>,
    }

    impl FakeBackend {
        fn new() -> Self {
            Self {
                calls: Arc::new(AtomicUsize::new(0)),
                point_result: None,
                profile_result: None,
                summary_result: None,
                secondary_summary: None,
            }
        }
    }

    impl TimeSeriesBackend for FakeBackend {
        fn fetch_point(
            &self,
            _source: &AuthorizedTsSource,
            _req: &ValidatedPointQuery,
        ) -> Result<RawPointPayload, TsEngineError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.point_result.clone().expect("point_result"))
        }

        fn fetch_profile(
            &self,
            _source: &AuthorizedTsSource,
            _req: &ValidatedProfileQuery,
        ) -> Result<RawProfilePayload, TsEngineError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.profile_result.clone().expect("profile_result"))
        }

        fn fetch_summary(
            &self,
            source: &AuthorizedTsSource,
        ) -> Result<RawWorkspaceSummary, TsEngineError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if source.path().to_string_lossy().contains("mintpy_desc") {
                if let Some(sec) = &self.secondary_summary {
                    return Ok(sec.clone());
                }
            }
            Ok(self.summary_result.clone().expect("summary_result"))
        }
    }

    struct TestTempDir(PathBuf);

    impl TestTempDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(1);
            let n = SEQ.fetch_add(1, Ordering::SeqCst);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "eostage_insar_ts_{label}_{}_{nanos}_{n}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn make_temp_ws() -> (TestTempDir, PathBuf) {
        let dir = TestTempDir::new("ws");
        let mintpy = dir.path().join("mintpy");
        fs::create_dir_all(&mintpy).unwrap();
        (dir, mintpy)
    }

    fn base_summary(orbit: &str, wavelength_m: f64) -> RawWorkspaceSummary {
        RawWorkspaceSummary {
            files_present: FilesPresent {
                velocity_h5: true,
                timeseries_h5: true,
                timeseries_base_h5: true,
                temporal_coherence_h5: true,
                mask_h5: true,
                geometry_h5: true,
            },
            grid: GridMetadata {
                n_rows: 100,
                n_cols: 120,
                crs_epsg: Some(4326),
                crs_utm_zone: None,
                x_first: Some(-99.5),
                y_first: Some(19.6),
                x_step: Some(0.001),
                y_step: Some(-0.001),
                bounds_wgs84: Some([-99.5, 19.5, -99.38, 19.6]),
            },
            companion_grids: vec![CompanionGridEntry {
                name: "timeseries.h5".to_owned(),
                n_rows: 100,
                n_cols: 120,
                crs_epsg: Some(4326),
                crs_utm_zone: None,
                x_first: Some(-99.5),
                y_first: Some(19.6),
                x_step: Some(0.001),
                y_step: Some(-0.001),
            }],
            sensor: SensorMetadata {
                platform: Some("Sen".to_owned()),
                wavelength_m: Some(wavelength_m),
                orbit_direction: Some(orbit.to_owned()),
                track_number: Some("143".to_owned()),
                look_direction: Some("RIGHT".to_owned()),
                los_sign: LOS_SIGN_POSITIVE_TOWARD_SATELLITE.to_owned(),
                los_sign_explicit: true,
            },
            temporal: TemporalMetadata {
                epoch_count: 6,
                start_date: Some("20230101".to_owned()),
                end_date: Some("20240101".to_owned()),
                span_years: Some(1.0),
                reference_date: Some("20230101".to_owned()),
                bperp_min_m: Some(-80.0),
                bperp_max_m: Some(90.0),
            },
            dates: vec![
                "20230101".to_owned(),
                "20230315".to_owned(),
                "20230601".to_owned(),
                "20230815".to_owned(),
                "20231101".to_owned(),
                "20240101".to_owned(),
            ],
            reference_pixel: ReferencePixelSummary {
                row: Some(10),
                col: Some(20),
                lat: Some(19.59),
                lon: Some(-99.48),
                temporal_coherence: Some(0.92),
                dem_height_m: Some(2240.0),
                ref_ts_value_m: Some(0.0),
                ref_date_found: true,
                valid: true,
            },
            velocity_stats_mm_yr: VelocityStatsMmYr {
                valid_pixels: 8000,
                total_pixels: 12000,
                valid_ratio: 0.6667,
                min: Some(-180.0),
                p2: Some(-110.0),
                p50: Some(-12.0),
                p98: Some(10.0),
                max: Some(25.0),
                std: Some(32.5),
                percentile_method: Some("exact".to_owned()),
                reservoir_sample_size: Some(8000),
            },
            temporal_coherence_stats: CoherenceStats {
                p10: Some(0.45),
                p50: Some(0.78),
                p90: Some(0.95),
                percentile_method: Some("exact".to_owned()),
                reservoir_sample_size: Some(8000),
            },
        }
    }

    #[test]
    fn rejects_traversal_and_absolute_paths_with_zero_backend_calls() {
        let (ws, _) = make_temp_ws();
        let backend = FakeBackend::new();
        let calls = Arc::clone(&backend.calls);
        let engine = TimeSeriesQueryEngine::new(backend);

        for bad in ["../outside", "/etc"] {
            let req = QueryPointRequest {
                mintpy_rel_dir: Some(bad.to_owned()),
                cf_grid_rel_path: None,
                lat: Some(19.55),
                lon: Some(-99.45),
                row: None,
                col: None,
                fit_model: None,
                step_date: None,
                compare_ref_lat: None,
                compare_ref_lon: None,
            };
            let err = engine.query_point(ws.path(), &req).unwrap_err();
            assert_eq!(err.code, INV_BOUNDS_007, "expected bounds error for {bad}");
        }
        let err_empty = engine
            .query_point(
                ws.path(),
                &QueryPointRequest {
                    mintpy_rel_dir: Some("".to_owned()),
                    cf_grid_rel_path: None,
                    lat: Some(19.55),
                    lon: Some(-99.45),
                    row: None,
                    col: None,
                    fit_model: None,
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                },
            )
            .unwrap_err();
        assert_eq!(err_empty.code, "INVALID_SOURCE_SELECTOR");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn rejects_xor_source_violations_with_zero_backend_calls() {
        let (ws, _) = make_temp_ws();
        let backend = FakeBackend::new();
        let calls = Arc::clone(&backend.calls);
        let engine = TimeSeriesQueryEngine::new(backend);

        // Both set on query_point
        let err_both = engine
            .query_point(
                ws.path(),
                &QueryPointRequest {
                    mintpy_rel_dir: Some("mintpy".to_owned()),
                    cf_grid_rel_path: Some("cube.nc".to_owned()),
                    lat: Some(19.5),
                    lon: Some(-99.4),
                    row: None,
                    col: None,
                    fit_model: None,
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                },
            )
            .unwrap_err();
        assert_eq!(err_both.code, "INVALID_SOURCE_SELECTOR");

        // Neither set on workspace_summary
        let err_none = engine
            .workspace_summary(
                ws.path(),
                &WorkspaceSummaryRequest {
                    mintpy_rel_dir: None,
                    cf_grid_rel_path: None,
                },
            )
            .unwrap_err();
        assert_eq!(err_none.code, "INVALID_SOURCE_SELECTOR");

        // Both compare fields set on audit_invariants
        let err_cmp = engine
            .audit_invariants(
                ws.path(),
                &AuditInvariantsRequest {
                    mintpy_rel_dir: Some("mintpy".to_owned()),
                    cf_grid_rel_path: None,
                    compare_mintpy_rel_dir: Some("mintpy".to_owned()),
                    compare_cf_grid_rel_path: Some("cube.nc".to_owned()),
                    max_adjacent_gradient_mm_per_px: None,
                },
            )
            .unwrap_err();
        assert_eq!(err_cmp.code, "INVALID_SOURCE_SELECTOR");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_root_and_intra_workspace_symlinks_with_zero_backend_calls() {
        let (ws, mintpy) = make_temp_ws();
        let outside = TestTempDir::new("outside");
        std::os::unix::fs::symlink(outside.path(), ws.path().join("sym_mintpy")).unwrap();
        let ext_file = outside.path().join("velocity.h5");
        fs::write(&ext_file, b"fake").unwrap();
        std::os::unix::fs::symlink(&ext_file, mintpy.join("velocity.h5")).unwrap();

        let backend = FakeBackend::new();
        let calls = Arc::clone(&backend.calls);
        let engine = TimeSeriesQueryEngine::new(backend);

        let err_root = engine
            .query_point(
                ws.path(),
                &QueryPointRequest {
                    mintpy_rel_dir: Some("sym_mintpy".to_owned()),
                    cf_grid_rel_path: None,
                    lat: Some(19.55),
                    lon: Some(-99.45),
                    row: None,
                    col: None,
                    fit_model: None,
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                },
            )
            .unwrap_err();
        assert_eq!(err_root.code, INV_BOUNDS_007);

        let err_inner = engine
            .query_point(
                ws.path(),
                &QueryPointRequest {
                    mintpy_rel_dir: Some("mintpy".to_owned()),
                    cf_grid_rel_path: None,
                    lat: Some(19.55),
                    lon: Some(-99.45),
                    row: None,
                    col: None,
                    fit_model: None,
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                },
            )
            .unwrap_err();
        assert_eq!(err_inner.code, INV_BOUNDS_007);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn request_structs_deny_unknown_fields_and_reject_mixed_coords() {
        assert!(serde_json::from_value::<QueryPointRequest>(json!({
            "mintpy_rel_dir": "mintpy",
            "row": 1,
            "col": 2,
            "conda_env_path": "/usr/bin/python3"
        }))
        .is_err());
        assert!(serde_json::from_value::<QueryProfileRequest>(json!({
            "mintpy_rel_dir": "mintpy",
            "start_lat": 19.0, "start_lon": -99.0,
            "end_lat": 19.1, "end_lon": -99.1,
            "conda_env_path": "/usr/bin/python3"
        }))
        .is_err());
        assert!(serde_json::from_value::<WorkspaceSummaryRequest>(json!({
            "mintpy_rel_dir": "mintpy",
            "conda_env_path": "/usr/bin/python3"
        }))
        .is_err());
        assert!(serde_json::from_value::<AuditInvariantsRequest>(json!({
            "mintpy_rel_dir": "mintpy",
            "conda_env_path": "/usr/bin/python3"
        }))
        .is_err());

        let (ws, _) = make_temp_ws();
        let backend = FakeBackend::new();
        let calls = Arc::clone(&backend.calls);
        let err = TimeSeriesQueryEngine::new(backend)
            .query_point(
                ws.path(),
                &QueryPointRequest {
                    mintpy_rel_dir: Some("mintpy".to_owned()),
                    cf_grid_rel_path: None,
                    lat: Some(999.0),
                    lon: Some(-99.0),
                    row: Some(1),
                    col: Some(2),
                    fit_model: None,
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                },
            )
            .unwrap_err();
        assert_eq!(err.code, "INVALID_COORDS");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn preserves_exact_zero_and_returns_masked_nodata_on_nan() {
        let (ws, _) = make_temp_ws();
        let mut zero_backend = FakeBackend::new();
        zero_backend.point_result = Some(RawPointPayload {
            status: QueryStatus::Ok,
            row: Some(5),
            col: Some(6),
            lat: Some(19.55),
            lon: Some(-99.45),
            los_sign: Some(LOS_SIGN_POSITIVE_TOWARD_SATELLITE.to_owned()),
            los_sign_explicit: true,
            wavelength_m: Some(DEFAULT_C_BAND_WAVELENGTH_M),
            orbit_direction: Some("DESCENDING".to_owned()),
            reference_date: Some("20230101".to_owned()),
            reference_y: Some(5),
            reference_x: Some(6),
            reference_lat: Some(19.55),
            reference_lon: Some(-99.45),
            ref_ts_value_m: Some(-0.0),
            ref_temporal_coherence: Some(0.95),
            ref_dem_height_m: Some(2200.0),
            ref_date_found: true,
            ref_ts_nonfinite: false,
            ref_tcoh_nonfinite: false,
            ref_dem_nonfinite: false,
            ref_masked: Some(false),
            ref_missing_or_oob: Some(false),
            has_mask: true,
            compare_reference_applied: false,
            velocity_m_yr: Some(-0.0),
            velocity_std_m_yr: Some(0.0),
            temporal_coherence: Some(0.95),
            dem_height_m: Some(2200.0),
            dates: vec![
                "20230101".to_owned(),
                "20230401".to_owned(),
                "20230701".to_owned(),
            ],
            raw_m: vec![-0.0, 0.0, 0.0],
            corrected_m: vec![-0.0, 0.0, 0.0],
            n_rows: Some(100),
            n_cols: Some(120),
        });
        let engine = TimeSeriesQueryEngine::new(zero_backend);
        let resp = engine
            .query_point(
                ws.path(),
                &QueryPointRequest {
                    mintpy_rel_dir: Some("mintpy".to_owned()),
                    cf_grid_rel_path: None,
                    lat: None,
                    lon: None,
                    row: Some(5),
                    col: Some(6),
                    fit_model: Some(FitModel::Linear),
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                },
            )
            .unwrap();
        assert_eq!(resp.status, QueryStatus::Ok);
        assert_eq!(resp.corrected_mm, vec![0.0, 0.0, 0.0]);
        assert!(resp.corrected_mm[0].is_sign_positive());
        assert!(resp.velocity_mm_yr.unwrap().is_sign_positive());

        let mut nan_backend = FakeBackend::new();
        nan_backend.point_result = Some(RawPointPayload {
            status: QueryStatus::Ok,
            row: Some(5),
            col: Some(6),
            lat: Some(19.55),
            lon: Some(-99.45),
            los_sign: Some(LOS_SIGN_POSITIVE_TOWARD_SATELLITE.to_owned()),
            los_sign_explicit: true,
            wavelength_m: Some(DEFAULT_C_BAND_WAVELENGTH_M),
            orbit_direction: Some("DESCENDING".to_owned()),
            reference_date: Some("20230101".to_owned()),
            reference_y: Some(1),
            reference_x: Some(1),
            reference_lat: None,
            reference_lon: None,
            ref_ts_value_m: Some(0.0),
            ref_temporal_coherence: Some(0.95),
            ref_dem_height_m: Some(2200.0),
            ref_date_found: true,
            ref_ts_nonfinite: false,
            ref_tcoh_nonfinite: false,
            ref_dem_nonfinite: false,
            ref_masked: Some(false),
            ref_missing_or_oob: Some(false),
            has_mask: true,
            compare_reference_applied: false,
            velocity_m_yr: None,
            velocity_std_m_yr: None,
            temporal_coherence: None,
            dem_height_m: None,
            dates: vec!["20230101".to_owned(), "20230401".to_owned()],
            raw_m: vec![0.0, f64::NAN],
            corrected_m: vec![0.0, f64::NAN],
            n_rows: Some(100),
            n_cols: Some(120),
        });
        let nan_resp = TimeSeriesQueryEngine::new(nan_backend)
            .query_point(
                ws.path(),
                &QueryPointRequest {
                    mintpy_rel_dir: Some("mintpy".to_owned()),
                    cf_grid_rel_path: None,
                    lat: None,
                    lon: None,
                    row: Some(5),
                    col: Some(6),
                    fit_model: Some(FitModel::Linear),
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                },
            )
            .unwrap();
        assert_eq!(nan_resp.status, QueryStatus::MaskedNodata);
        assert!(nan_resp.corrected_mm.is_empty());
        assert!(nan_resp
            .invariant_flags
            .iter()
            .any(|f| f.code == INV_EPOCH_005));
    }

    #[test]
    fn ols_models_fit_linear_seasonal_and_step_with_qr_and_preserve_epoch_flag() {
        let dates: Vec<String> = vec![
            "20230101", "20230301", "20230501", "20230701", "20230901", "20231101", "20240101",
            "20240301",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let t0 = parse_yyyymmdd_to_days_and_years(&dates[0]).unwrap().1;
        let dt: Vec<f64> = dates
            .iter()
            .map(|d| parse_yyyymmdd_to_days_and_years(d).unwrap().1 - t0)
            .collect();

        // Linear + seasonal: v = -20 mm/yr, A = 6, B = 8 -> amplitude = 10 mm
        let y_seas: Vec<f64> = dt
            .iter()
            .map(|&t| {
                2.0 - 20.0 * t
                    + 6.0 * (2.0 * std::f64::consts::PI * t).sin()
                    + 8.0 * (2.0 * std::f64::consts::PI * t).cos()
            })
            .collect();
        let res_seas =
            fit_ols_time_series(&dates, &y_seas, FitModel::LinearSeasonal, None).unwrap();
        assert!((res_seas.fitted_velocity_mm_yr.unwrap() - (-20.0)).abs() < 1e-2);
        assert!((res_seas.seasonal_amplitude_mm.unwrap() - 10.0).abs() < 1e-2);
        assert!(res_seas.fit_rms_mm < 1e-2);

        // Linear + step at 20230801: v = -10 mm/yr, step = -45 mm
        let step_t = parse_yyyymmdd_to_days_and_years("20230801").unwrap().1 - t0;
        let y_step: Vec<f64> = dt
            .iter()
            .map(|&t| -10.0 * t + if t >= step_t { -45.0 } else { 0.0 })
            .collect();
        let res_step =
            fit_ols_time_series(&dates, &y_step, FitModel::LinearStep, Some("20230801")).unwrap();
        assert!((res_step.fitted_velocity_mm_yr.unwrap() - (-10.0)).abs() < 1e-2);
        assert!((res_step.step_offset_mm.unwrap() - (-45.0)).abs() < 1e-2);
        assert!(res_step.fit_rms_mm < 1e-2);

        // Non-monotonic epochs preserve INV-EPOCH-005 flag instead of hard-erroring OLS_SINGULAR_DESIGN.
        let (ws, _) = make_temp_ws();
        let mut dup_backend = FakeBackend::new();
        dup_backend.point_result = Some(RawPointPayload {
            status: QueryStatus::Ok,
            row: Some(1),
            col: Some(2),
            lat: Some(19.5),
            lon: Some(-99.4),
            los_sign: Some(LOS_SIGN_POSITIVE_TOWARD_SATELLITE.to_owned()),
            los_sign_explicit: true,
            wavelength_m: Some(DEFAULT_C_BAND_WAVELENGTH_M),
            orbit_direction: Some("ASCENDING".to_owned()),
            reference_date: Some("20230101".to_owned()),
            reference_y: Some(0),
            reference_x: Some(0),
            reference_lat: None,
            reference_lon: None,
            ref_ts_value_m: Some(0.0),
            ref_temporal_coherence: Some(0.9),
            ref_dem_height_m: Some(2200.0),
            ref_date_found: true,
            ref_ts_nonfinite: false,
            ref_tcoh_nonfinite: false,
            ref_dem_nonfinite: false,
            ref_masked: Some(false),
            ref_missing_or_oob: Some(false),
            has_mask: true,
            compare_reference_applied: false,
            velocity_m_yr: Some(-0.01),
            velocity_std_m_yr: Some(0.001),
            temporal_coherence: Some(0.9),
            dem_height_m: Some(2200.0),
            dates: vec!["20230101".to_owned(), "20230101".to_owned()],
            raw_m: vec![0.0, -0.005],
            corrected_m: vec![0.0, -0.005],
            n_rows: Some(100),
            n_cols: Some(120),
        });
        let dup_resp = TimeSeriesQueryEngine::new(dup_backend)
            .query_point(
                ws.path(),
                &QueryPointRequest {
                    mintpy_rel_dir: Some("mintpy".to_owned()),
                    cf_grid_rel_path: None,
                    lat: None,
                    lon: None,
                    row: Some(1),
                    col: Some(2),
                    fit_model: Some(FitModel::Linear),
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                },
            )
            .unwrap();
        assert!(dup_resp.fitted_mm.is_empty());
        assert!(dup_resp
            .invariant_flags
            .iter()
            .any(|f| f.code == INV_EPOCH_005 && f.severity == InvariantSeverity::Fail));

        // Missing step_date rejected before backend invocation.
        let backend = FakeBackend::new();
        let calls = Arc::clone(&backend.calls);
        let err = TimeSeriesQueryEngine::new(backend)
            .query_point(
                ws.path(),
                &QueryPointRequest {
                    mintpy_rel_dir: Some("mintpy".to_owned()),
                    cf_grid_rel_path: None,
                    lat: None,
                    lon: None,
                    row: Some(1),
                    col: Some(2),
                    fit_model: Some(FitModel::LinearStep),
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                },
            )
            .unwrap_err();
        assert_eq!(err.code, "MISSING_STEP_DATE");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn profile_computes_geodesic_distance_and_flags_cband_aliasing() {
        let (ws, _) = make_temp_ws();
        let mut backend = FakeBackend::new();
        backend.profile_result = Some(RawProfilePayload {
            status: QueryStatus::Ok,
            los_sign: Some(LOS_SIGN_POSITIVE_TOWARD_SATELLITE.to_owned()),
            los_sign_explicit: true,
            epoch_date: Some("20240101".to_owned()),
            effective_swath_width_m: Some(0.0),
            max_segment_gradient_mm_per_px: Some(18.5),
            wavelength_m: Some(DEFAULT_C_BAND_WAVELENGTH_M),
            orbit_direction: Some("DESCENDING".to_owned()),
            dates: vec!["20230101".to_owned(), "20240101".to_owned()],
            samples: vec![
                RawProfileSample {
                    index: 0,
                    lat: 19.40,
                    lon: -99.10,
                    row: 10,
                    col: 10,
                    valid: true,
                    velocity_m_yr: Some(-0.01),
                    velocity_std_m_yr: Some(0.001),
                    cumulative_disp_m: Some(0.0),
                    temporal_coherence: Some(0.9),
                    dem_height_m: Some(2240.0),
                },
                RawProfileSample {
                    index: 1,
                    lat: 19.40,
                    lon: -99.00,
                    row: 10,
                    col: 11,
                    valid: true,
                    velocity_m_yr: Some(-0.02),
                    velocity_std_m_yr: Some(0.001),
                    cumulative_disp_m: Some(-0.016),
                    temporal_coherence: Some(0.85),
                    dem_height_m: Some(2241.0),
                },
            ],
        });
        let resp = TimeSeriesQueryEngine::new(backend)
            .query_profile(
                ws.path(),
                &QueryProfileRequest {
                    mintpy_rel_dir: Some("mintpy".to_owned()),
                    cf_grid_rel_path: None,
                    start_lat: 19.40,
                    start_lon: -99.10,
                    end_lat: 19.40,
                    end_lon: -99.00,
                    n_samples: Some(2),
                    swath_width_m: Some(0.0),
                    epoch_date: None,
                },
            )
            .unwrap();
        // ~10.49 km at lat 19.4 (definitely NOT 0.1 deg Euclidean)
        assert!((resp.total_distance_km - 10.49).abs() < 0.15);
        assert_eq!(resp.max_adjacent_gradient_mm_per_px, Some(18.5));
        assert_eq!(resp.aliasing_warning_count, 1);
        assert_eq!(resp.samples[1].aliasing_risk, AliasingRisk::Exceeded);
        assert!(resp
            .invariant_flags
            .iter()
            .any(|f| f.code == INV_ALIAS_002 && f.severity == InvariantSeverity::Fail));
    }

    #[test]
    fn invariant_auditor_detects_bad_ref_grid_mismatch_and_orbit_mismatch() {
        let (ws, _) = make_temp_ws();
        fs::create_dir_all(ws.path().join("mintpy_desc")).unwrap();

        let mut primary = base_summary("ASCENDING", DEFAULT_C_BAND_WAVELENGTH_M);
        primary.reference_pixel.temporal_coherence = Some(0.55);
        primary.reference_pixel.ref_ts_value_m = Some(0.002); // > 1e-6 m -> fail
        primary.companion_grids[0].n_cols = 121; // mismatch -> fail

        let secondary = base_summary("DESCENDING", DEFAULT_L_BAND_WAVELENGTH_M);

        let mut backend = FakeBackend::new();
        backend.summary_result = Some(primary);
        backend.secondary_summary = Some(secondary);

        let audit = TimeSeriesQueryEngine::new(backend)
            .audit_invariants(
                ws.path(),
                &AuditInvariantsRequest {
                    mintpy_rel_dir: Some("mintpy".to_owned()),
                    cf_grid_rel_path: None,
                    compare_mintpy_rel_dir: Some("mintpy_desc".to_owned()),
                    compare_cf_grid_rel_path: None,
                    max_adjacent_gradient_mm_per_px: Some(12.0), // warn for C-band
                },
            )
            .unwrap();

        assert_eq!(audit.overall_status, AuditStatus::Fail);
        assert!(audit
            .checks
            .iter()
            .any(|c| c.code == INV_ALIAS_002 && c.status == AuditStatus::Warn));
        assert!(audit
            .checks
            .iter()
            .any(|c| c.code == INV_CRS_003 && c.status == AuditStatus::Fail));
        assert!(audit
            .checks
            .iter()
            .any(|c| c.code == INV_REF_004 && c.status == AuditStatus::Fail));
        assert!(audit
            .checks
            .iter()
            .any(|c| c.code == INV_ORBIT_006 && c.status == AuditStatus::Fail));
    }

    #[test]
    fn honest_invariants_report_info_when_unevaluated_and_fail_on_present_nan_ref() {
        let mut s = base_summary("ASCENDING", DEFAULT_C_BAND_WAVELENGTH_M);
        s.sensor.los_sign_explicit = false;
        s.sensor.wavelength_m = None;
        s.grid.crs_epsg = None;
        s.companion_grids[0].crs_epsg = None;
        s.reference_pixel.dem_height_m = None; // geometry_h5 == true => MUST fail!

        assert_eq!(
            evaluate_sign_invariant(Some(&s.sensor.los_sign), false).status,
            AuditStatus::Info
        );
        assert_eq!(
            evaluate_aliasing_invariant(Some(5.0), None).status,
            AuditStatus::Info
        );
        assert_eq!(
            evaluate_crs_grid_invariant(&s.grid, &s.companion_grids).status,
            AuditStatus::Info
        );
        assert_eq!(
            evaluate_reference_pixel_invariant(
                &s.reference_pixel,
                s.grid.n_rows,
                s.grid.n_cols,
                &s.files_present
            )
            .status,
            AuditStatus::Fail
        );
        // When geometry_h5 is absent, missing DEM is Info, not false Pass or Fail.
        let mut absent_files = s.files_present.clone();
        absent_files.geometry_h5 = false;
        assert_eq!(
            evaluate_reference_pixel_invariant(
                &s.reference_pixel,
                s.grid.n_rows,
                s.grid.n_cols,
                &absent_files
            )
            .status,
            AuditStatus::Info
        );
        // Dual-track comparison fails when wavelength is missing on either side.
        let mut other = s.sensor.clone();
        other.wavelength_m = Some(DEFAULT_C_BAND_WAVELENGTH_M);
        assert_eq!(
            evaluate_orbit_consistency_invariant(&s.sensor, Some(&other)).status,
            AuditStatus::Fail
        );
    }

    #[test]
    fn audit_outputs_conform_to_v3_contract_schema() {
        let schema_raw = include_str!("../../contracts/v3/insar-ts-inspection.v1.json");
        let schema: Value = serde_json::from_str(schema_raw).unwrap();
        let flag_schema = &schema["$defs"]["InvariantFlag"]["properties"];
        let check_schema = &schema["$defs"]["InvariantCheckResult"]["properties"];

        let allowed_types = |node: &Value| -> Vec<String> {
            node["type"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        };
        let value_type = |v: &Value| -> &'static str {
            match v {
                Value::Null => "null",
                Value::Bool(_) => "boolean",
                Value::Number(_) => "number",
                Value::String(_) => "string",
                Value::Array(_) => "array",
                Value::Object(_) => "object",
            }
        };

        let (ws, _) = make_temp_ws();
        fs::create_dir_all(ws.path().join("mintpy_desc")).unwrap();
        let mut primary = base_summary("ASCENDING", DEFAULT_C_BAND_WAVELENGTH_M);
        primary.companion_grids[0].n_cols = 999;
        let secondary = base_summary("DESCENDING", DEFAULT_L_BAND_WAVELENGTH_M);
        let mut backend = FakeBackend::new();
        backend.summary_result = Some(primary);
        backend.secondary_summary = Some(secondary);

        let audit = TimeSeriesQueryEngine::new(backend)
            .audit_invariants(
                ws.path(),
                &AuditInvariantsRequest {
                    mintpy_rel_dir: Some("mintpy".to_owned()),
                    cf_grid_rel_path: None,
                    compare_mintpy_rel_dir: Some("mintpy_desc".to_owned()),
                    compare_cf_grid_rel_path: None,
                    max_adjacent_gradient_mm_per_px: Some(12.0),
                },
            )
            .unwrap();
        let val = serde_json::to_value(&audit).unwrap();
        assert_eq!(audit.checks.len(), 7);
        for check in val["checks"].as_array().unwrap() {
            if let Some(mv) = check.get("measured_value") {
                assert!(allowed_types(&check_schema["measured_value"])
                    .iter()
                    .any(|t| t == value_type(mv)));
            }
            if let Some(th) = check.get("threshold") {
                assert!(allowed_types(&check_schema["threshold"])
                    .iter()
                    .any(|t| t == value_type(th)));
            }
        }
        for flag in val["invariant_flags"].as_array().unwrap() {
            if let Some(mv) = flag.get("measured_value") {
                assert!(allowed_types(&flag_schema["measured_value"])
                    .iter()
                    .any(|t| t == value_type(mv)));
            }
            if let Some(th) = flag.get("threshold") {
                assert!(allowed_types(&flag_schema["threshold"])
                    .iter()
                    .any(|t| t == value_type(th)));
            }
        }
    }

    #[test]
    fn rejects_profile_bounds_and_non_monotonic_epochs() {
        let (ws, _) = make_temp_ws();
        let backend = FakeBackend::new();
        let calls = Arc::clone(&backend.calls);
        let engine = TimeSeriesQueryEngine::new(backend);

        let err_samples = engine
            .query_profile(
                ws.path(),
                &QueryProfileRequest {
                    mintpy_rel_dir: Some("mintpy".to_owned()),
                    cf_grid_rel_path: None,
                    start_lat: 19.0,
                    start_lon: -99.0,
                    end_lat: 19.1,
                    end_lon: -99.1,
                    n_samples: Some(513),
                    swath_width_m: Some(0.0),
                    epoch_date: None,
                },
            )
            .unwrap_err();
        assert_eq!(err_samples.code, INV_BOUNDS_007);

        let err_swath = engine
            .query_profile(
                ws.path(),
                &QueryProfileRequest {
                    mintpy_rel_dir: Some("mintpy".to_owned()),
                    cf_grid_rel_path: None,
                    start_lat: 19.0,
                    start_lon: -99.0,
                    end_lat: 19.1,
                    end_lon: -99.1,
                    n_samples: Some(16),
                    swath_width_m: Some(6000.0),
                    epoch_date: None,
                },
            )
            .unwrap_err();
        assert_eq!(err_swath.code, INV_BOUNDS_007);
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        let ep = evaluate_epoch_invariant(&["20230201".to_owned(), "20230101".to_owned()], None);
        assert_eq!(ep.status, AuditStatus::Fail);
        assert!(parse_yyyymmdd_to_days_and_years("20230229").is_none());
        assert!(parse_yyyymmdd_to_days_and_years("20240229").is_some());
    }

    #[test]
    fn r2b_invariants_reject_missing_evidence_and_flag_ref_nonfinite_points() {
        let s = base_summary("ASCENDING", DEFAULT_C_BAND_WAVELENGTH_M);

        // INV-CRS-003: empty companions or incomplete transform -> Info (never false Pass).
        assert_eq!(
            evaluate_crs_grid_invariant(&s.grid, &[]).status,
            AuditStatus::Info
        );
        let mut incomplete_grid = s.grid.clone();
        incomplete_grid.x_step = None;
        let mut incomplete_companions = s.companion_grids.clone();
        for c in &mut incomplete_companions {
            c.x_step = None;
        }
        assert_eq!(
            evaluate_crs_grid_invariant(&incomplete_grid, &incomplete_companions).status,
            AuditStatus::Info
        );
        // One-sided missing transform must still fail as mismatch.
        assert_eq!(
            evaluate_crs_grid_invariant(&incomplete_grid, &s.companion_grids).status,
            AuditStatus::Fail
        );

        // INV-EPOCH-005: summary without pixel series -> Info (not claiming per-pixel finiteness).
        assert_eq!(
            evaluate_epoch_invariant(&["20230101".to_owned(), "20230201".to_owned()], None).status,
            AuditStatus::Info
        );

        // INV-ORBIT-006: non-canonical orbit or non-positive wavelength -> Info (single) / Fail (dual).
        let mut bad_orbit = s.sensor.clone();
        bad_orbit.orbit_direction = Some("UNKNOWN".to_owned());
        let bad_orbit_single = evaluate_orbit_consistency_invariant(&bad_orbit, None);
        assert_eq!(bad_orbit_single.status, AuditStatus::Info);
        assert!(!bad_orbit_single.message.contains("Some("));
        assert!(!bad_orbit_single.message.contains("None m"));
        let bad_orbit_dual = evaluate_orbit_consistency_invariant(&bad_orbit, Some(&bad_orbit));
        assert_eq!(bad_orbit_dual.status, AuditStatus::Fail);
        assert!(!bad_orbit_dual.message.contains("Some("));
        assert!(!bad_orbit_dual.message.contains("None m"));
        let mut zero_wl = s.sensor.clone();
        zero_wl.wavelength_m = Some(0.0);
        let zero_wl_single = evaluate_orbit_consistency_invariant(&zero_wl, None);
        assert_eq!(zero_wl_single.status, AuditStatus::Info);
        assert!(zero_wl_single.message.contains("wavelength=unknown"));
        assert_eq!(
            evaluate_orbit_consistency_invariant(&zero_wl, Some(&s.sensor)).status,
            AuditStatus::Fail
        );

        // INV-REF-004: missing REF_DATE in summary -> Fail.
        let mut bad_ref = s.reference_pixel.clone();
        bad_ref.ref_date_found = false;
        assert_eq!(
            evaluate_reference_pixel_invariant(
                &bad_ref,
                s.grid.n_rows,
                s.grid.n_cols,
                &s.files_present
            )
            .status,
            AuditStatus::Fail
        );

        // query_point surfaces INV-REF-004 Fail flags for missing REF_DATE & NaN ref layers, Info for missing mask.
        let (ws, _) = make_temp_ws();
        let mut backend = FakeBackend::new();
        backend.point_result = Some(RawPointPayload {
            status: QueryStatus::Ok,
            row: Some(1),
            col: Some(2),
            lat: Some(19.5),
            lon: Some(-99.4),
            los_sign: Some(LOS_SIGN_POSITIVE_TOWARD_SATELLITE.to_owned()),
            los_sign_explicit: true,
            wavelength_m: Some(DEFAULT_C_BAND_WAVELENGTH_M),
            orbit_direction: Some("ASCENDING".to_owned()),
            reference_date: Some("20220101".to_owned()),
            reference_y: Some(0),
            reference_x: Some(0),
            reference_lat: None,
            reference_lon: None,
            ref_ts_value_m: None,
            ref_temporal_coherence: None,
            ref_dem_height_m: None,
            ref_date_found: false,
            ref_ts_nonfinite: true,
            ref_tcoh_nonfinite: true,
            ref_dem_nonfinite: true,
            ref_masked: Some(false),
            ref_missing_or_oob: Some(false),
            has_mask: false,
            compare_reference_applied: false,
            velocity_m_yr: Some(-0.01),
            velocity_std_m_yr: Some(0.001),
            temporal_coherence: Some(0.9),
            dem_height_m: Some(2200.0),
            dates: vec!["20230101".to_owned(), "20230401".to_owned()],
            raw_m: vec![0.0, -0.005],
            corrected_m: vec![0.0, -0.005],
            n_rows: Some(100),
            n_cols: Some(120),
        });
        let resp = TimeSeriesQueryEngine::new(backend)
            .query_point(
                ws.path(),
                &QueryPointRequest {
                    mintpy_rel_dir: Some("mintpy".to_owned()),
                    cf_grid_rel_path: None,
                    lat: None,
                    lon: None,
                    row: Some(1),
                    col: Some(2),
                    fit_model: Some(FitModel::Linear),
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                },
            )
            .unwrap();
        let ref_fails = resp
            .invariant_flags
            .iter()
            .filter(|f| f.code == INV_REF_004 && f.severity == InvariantSeverity::Fail)
            .count();
        assert_eq!(ref_fails, 4);
        assert!(resp
            .invariant_flags
            .iter()
            .any(|f| f.code == INV_REF_004 && f.severity == InvariantSeverity::Info));
        assert!(!resp
            .invariant_flags
            .iter()
            .any(|f| f.code == INV_BOUNDS_007));

        // scrub_host_paths strips Unix, Windows, file://, and key= path tokens.
        let scrubbed = scrub_host_paths(
            "failed reading /Users/alice/ws/mintpy/velocity.h5 and path=/home/bob/x.h5 and C:\\Users\\bob\\y.h5",
        );
        assert!(!scrubbed.contains("/Users/"));
        assert!(!scrubbed.contains("/home/"));
        assert!(!scrubbed.contains("C:\\Users\\"));
        assert_eq!(scrubbed.matches("<path>").count(), 3);
    }

    #[test]
    fn verify_no_mintpy_symlinks_allows_absent_optional_and_rejects_invalid_entries() {
        let base =
            std::env::temp_dir().join(format!("eostage_ts_opt_artifact_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let ws_clean = base.join("ws_clean");
        fs::create_dir_all(&ws_clean).unwrap();
        fs::write(ws_clean.join("velocity.h5"), b"stub").unwrap();
        // Absent optional artifacts (maskTempCoh.h5, temporalCoherence.h5, derived/...) are allowed.
        verify_no_mintpy_symlinks(&ws_clean).unwrap();

        // Directory placed at optional artifact filename must fail closed.
        let ws_dir_art = base.join("ws_dir_art");
        fs::create_dir_all(ws_dir_art.join("maskTempCoh.h5")).unwrap();
        let err_dir_art = verify_no_mintpy_symlinks(&ws_dir_art).unwrap_err();
        assert_eq!(err_dir_art.code, INV_BOUNDS_007);
        assert!(err_dir_art.message.contains("regular file"));

        // Regular file placed at confined subdirectory name must fail closed.
        let ws_file_sub = base.join("ws_file_sub");
        fs::create_dir_all(&ws_file_sub).unwrap();
        fs::write(ws_file_sub.join("derived"), b"not_a_dir").unwrap();
        let err_file_sub = verify_no_mintpy_symlinks(&ws_file_sub).unwrap_err();
        assert_eq!(err_file_sub.code, INV_BOUNDS_007);
        assert!(err_file_sub.message.contains("regular directory"));

        #[cfg(unix)]
        {
            let ext = base.join("ext");
            fs::create_dir_all(&ext).unwrap();
            let ext_mask = ext.join("maskTempCoh.h5");
            fs::write(&ext_mask, b"ext").unwrap();
            let ws_sym = base.join("ws_sym");
            fs::create_dir_all(&ws_sym).unwrap();
            std::os::unix::fs::symlink(&ext_mask, ws_sym.join("maskTempCoh.h5")).unwrap();
            let err_sym = verify_no_mintpy_symlinks(&ws_sym).unwrap_err();
            assert_eq!(err_sym.code, INV_BOUNDS_007);
            assert!(err_sym.message.contains("symlink"));
        }

        let _ = fs::remove_dir_all(&base);
    }
}
