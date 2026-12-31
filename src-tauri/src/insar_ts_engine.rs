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
pub struct QueryPointRequest {
    pub mintpy_rel_dir: String,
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
    #[serde(default)]
    pub conda_env_path: Option<String>,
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
pub struct QueryProfileRequest {
    pub mintpy_rel_dir: String,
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
    #[serde(default)]
    pub conda_env_path: Option<String>,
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
pub struct WorkspaceSummaryRequest {
    pub mintpy_rel_dir: String,
    #[serde(default)]
    pub conda_env_path: Option<String>,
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoherenceStats {
    pub p10: Option<f64>,
    pub p50: Option<f64>,
    pub p90: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompanionGridEntry {
    pub name: String,
    pub n_rows: i64,
    pub n_cols: i64,
    pub crs_epsg: Option<i64>,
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
pub struct AuditInvariantsRequest {
    pub mintpy_rel_dir: String,
    #[serde(default)]
    pub compare_mintpy_rel_dir: Option<String>,
    #[serde(default)]
    pub max_adjacent_gradient_mm_per_px: Option<f64>,
    #[serde(default)]
    pub conda_env_path: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuditStatus {
    Pass,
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
    pub conda_env_path: Option<String>,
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
    pub conda_env_path: Option<String>,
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
    pub wavelength_m: Option<f64>,
    pub orbit_direction: Option<String>,
    pub reference_date: Option<String>,
    pub reference_y: Option<i64>,
    pub reference_x: Option<i64>,
    pub reference_lat: Option<f64>,
    pub reference_lon: Option<f64>,
    pub ref_ts_value_m: Option<f64>,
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
    pub epoch_date: Option<String>,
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

/// Pluggable read-only backend for InSAR time-series cubes.
///
/// Default implementation (`PythonWorkerTimeSeriesBackend`) invokes the isolated
/// Python worker (`insar_mintpy_worker.py`) under OS process-tree guards with a
/// 30s timeout and strict stdout cap. Future native HDF5 implementations can
/// implement this exact trait without changing validation, OLS regression, or
/// physical-invariant auditing.
pub trait TimeSeriesBackend: Send + Sync {
    fn fetch_point(
        &self,
        mintpy_dir: &Path,
        req: &ValidatedPointQuery,
    ) -> Result<RawPointPayload, TsEngineError>;

    fn fetch_profile(
        &self,
        mintpy_dir: &Path,
        req: &ValidatedProfileQuery,
    ) -> Result<RawProfilePayload, TsEngineError>;

    fn fetch_summary(
        &self,
        mintpy_dir: &Path,
        conda_env_path: Option<&str>,
    ) -> Result<RawWorkspaceSummary, TsEngineError>;
}

/// Default Backend A: isolated Python MintPy worker using `ProcessTreeController`
/// with strict 30s wall-clock timeout and 2 MiB stdout cap.
#[derive(Debug, Clone)]
pub struct PythonWorkerTimeSeriesBackend {
    app_data_dir: PathBuf,
    timeout: Duration,
    stdout_cap_bytes: usize,
}

impl PythonWorkerTimeSeriesBackend {
    pub fn new(app_data_dir: PathBuf) -> Self {
        Self {
            app_data_dir,
            timeout: Duration::from_secs(WORKER_TIMEOUT_SECS),
            stdout_cap_bytes: WORKER_STDOUT_CAP_BYTES,
        }
    }

    fn resolve_python(
        &self,
        explicit_env: Option<&str>,
    ) -> Result<(PathBuf, PathBuf), TsEngineError> {
        if let Some(raw) = explicit_env.map(str::trim).filter(|s| !s.is_empty()) {
            return resolve_conda_env_python(Path::new(raw)).map_err(|e| {
                TsEngineError::new(
                    "MINTPY_ENV_INVALID",
                    format!("configured Python/Conda environment is unavailable ({raw}): {e}"),
                )
            });
        }
        let prefs = load_external_gis_prefs(&self.app_data_dir)
            .map_err(|e| TsEngineError::new("MINTPY_PREFS_ERR", e))?;
        let envs = discover_conda_environments(&prefs, &self.app_data_dir, false);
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

    fn run_mode(
        &self,
        mode: &str,
        cfg: &Value,
        explicit_env: Option<&str>,
    ) -> Result<Value, TsEngineError> {
        let (env_prefix, python_path) = self.resolve_python(explicit_env)?;
        let worker_py = materialize_worker_script(&self.app_data_dir)
            .map_err(|e| TsEngineError::new("TS_WORKER_MATERIALIZE_FAILED", e.to_string()))?;

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let cfg_path = self
            .app_data_dir
            .join(WORKER_CACHE_DIR)
            .join("jobs")
            .join(format!("cfg_ts_{mode}_{}.{nanos}.json", std::process::id()));
        write_atomic_json(&cfg_path, cfg)
            .map_err(|e| TsEngineError::new("TS_WORKER_CONFIG_FAILED", e.to_string()))?;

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

        let outcome = outcome_res
            .map_err(|e| TsEngineError::new("TS_WORKER_SPAWN_FAILED", redact_sensitive_text(&e)))?;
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
                let msg = redact_sensitive_text(
                    val.get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("MintPy read-only worker failed"),
                );
                Err(TsEngineError::new(code, msg))
            }
            None => {
                let snippet = redact_sensitive_text(
                    stderr_str
                        .lines()
                        .rev()
                        .find(|l| !l.trim().is_empty())
                        .unwrap_or("worker returned no structured EOSTAGE_JSON response"),
                );
                Err(TsEngineError::new("TS_WORKER_PROTOCOL_ERROR", snippet))
            }
        }
    }
}

impl TimeSeriesBackend for PythonWorkerTimeSeriesBackend {
    fn fetch_point(
        &self,
        mintpy_dir: &Path,
        req: &ValidatedPointQuery,
    ) -> Result<RawPointPayload, TsEngineError> {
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
        let val = self.run_mode("query_pixel", &cfg, req.conda_env_path.as_deref())?;
        parse_raw_point_from_worker_json(&val)
    }

    fn fetch_profile(
        &self,
        mintpy_dir: &Path,
        req: &ValidatedProfileQuery,
    ) -> Result<RawProfilePayload, TsEngineError> {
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
        let val = self.run_mode("query_profile", &cfg, req.conda_env_path.as_deref())?;
        parse_raw_profile_from_worker_json(&val)
    }

    fn fetch_summary(
        &self,
        mintpy_dir: &Path,
        conda_env_path: Option<&str>,
    ) -> Result<RawWorkspaceSummary, TsEngineError> {
        let cfg = json!({
            "mintpy_dir": mintpy_dir.to_string_lossy(),
        });
        let val = self.run_mode("ts_summary", &cfg, conda_env_path)?;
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
        wavelength_m: opt_f64(val, "wavelength_m"),
        orbit_direction: opt_str(val, "orbit_direction"),
        reference_date: opt_str(val, "reference_date"),
        reference_y: opt_i64(val, "reference_y"),
        reference_x: opt_i64(val, "reference_x"),
        reference_lat: opt_f64(val, "reference_lat"),
        reference_lon: opt_f64(val, "reference_lon"),
        ref_ts_value_m: opt_f64(val, "ref_ts_value_m"),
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
        epoch_date: opt_str(val, "epoch_date"),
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
        },
        temporal_coherence_stats: CoherenceStats {
            p10: opt_f64(cs, "p10").map(normalize_zero),
            p50: opt_f64(cs, "p50").map(normalize_zero),
            p90: opt_f64(cs, "p90").map(normalize_zero),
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
/// Returns `None` if the matrix is singular or ill-conditioned.
fn solve_linear_system(a: &mut [Vec<f64>], b: &mut [f64]) -> Option<Vec<f64>> {
    let n = b.len();
    if n == 0 || a.len() != n || a.iter().any(|row| row.len() != n) {
        return None;
    }

    for col in 0..n {
        let mut pivot_row = col;
        let mut pivot_abs = a[col][col].abs();
        for (r, row) in a.iter().enumerate().skip(col + 1) {
            let candidate = row[col].abs();
            if candidate > pivot_abs {
                pivot_abs = candidate;
                pivot_row = r;
            }
        }
        if !pivot_abs.is_finite() || pivot_abs < 1e-12 {
            return None;
        }
        if pivot_row != col {
            a.swap(col, pivot_row);
            b.swap(col, pivot_row);
        }
        let pivot = a[col][col];
        let pivot_tail: Vec<f64> = a[col][(col + 1)..n].to_vec();
        for r in (col + 1)..n {
            let factor = a[r][col] / pivot;
            a[r][col] = 0.0;
            for (dst, src) in a[r][(col + 1)..n].iter_mut().zip(pivot_tail.iter()) {
                *dst -= factor * *src;
            }
            b[r] -= factor * b[col];
        }
    }

    let mut x = vec![0.0; n];
    for r in (0..n).rev() {
        let mut sum = b[r];
        for c in (r + 1)..n {
            sum -= a[r][c] * x[c];
        }
        let diag = a[r][r];
        if !diag.is_finite() || diag.abs() < 1e-12 {
            return None;
        }
        let val = sum / diag;
        if !val.is_finite() {
            return None;
        }
        x[r] = val;
    }
    Some(x)
}

fn solve_ols(design: &[Vec<f64>], y: &[f64]) -> Option<Vec<f64>> {
    let n_obs = y.len();
    let n_params = design.first()?.len();
    if n_obs < n_params || n_params == 0 || design.len() != n_obs {
        return None;
    }
    let mut ata = vec![vec![0.0; n_params]; n_params];
    let mut aty = vec![0.0; n_params];
    for (row, &yi) in design.iter().zip(y.iter()) {
        if row.len() != n_params || !yi.is_finite() {
            return None;
        }
        for j in 0..n_params {
            aty[j] += row[j] * yi;
            for k in 0..n_params {
                ata[j][k] += row[j] * row[k];
            }
        }
    }
    solve_linear_system(&mut ata, &mut aty)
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
        solve_ols(&design, corrected_mm).ok_or_else(|| {
            TsEngineError::new(
                "OLS_SINGULAR_DESIGN",
                format!(
                    "time-series design matrix for fit_model '{}' is singular or underdetermined",
                    effective_model.as_str()
                ),
            )
        })?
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
pub fn evaluate_sign_invariant(los_sign: Option<&str>) -> InvariantCheckResult {
    match los_sign.map(str::trim) {
        Some(LOS_SIGN_POSITIVE_TOWARD_SATELLITE) => InvariantCheckResult {
            code: INV_SIGN_001.to_owned(),
            name: "LOS Sign Convention".to_owned(),
            status: AuditStatus::Pass,
            message: "LOS displacement sign convention is explicitly tagged positive_toward_satellite.".to_owned(),
            measured_value: Some(json!(LOS_SIGN_POSITIVE_TOWARD_SATELLITE)),
            threshold: Some(json!(LOS_SIGN_POSITIVE_TOWARD_SATELLITE)),
            remediation: None,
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
pub fn evaluate_aliasing_invariant(
    max_gradient_mm_per_px: Option<f64>,
    wavelength_m: f64,
) -> InvariantCheckResult {
    let nyquist = nyquist_gradient_mm_per_px(wavelength_m);
    let warn_limit = round_decimals(ALIAS_WARN_FRACTION * nyquist, 3);
    let nyquist_rounded = round_decimals(nyquist, 3);
    let Some(grad) = max_gradient_mm_per_px.filter(|v| v.is_finite()) else {
        return InvariantCheckResult {
            code: INV_ALIAS_002.to_owned(),
            name: "Nyquist Gradient Ceiling".to_owned(),
            status: AuditStatus::Pass,
            message:
                "No spatial gradient supplied; Nyquist ceiling computed from radar wavelength."
                    .to_owned(),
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
                "ALIASING_EXCEEDED: adjacent gradient {abs_grad} mm/px exceeds lambda/4 Nyquist ceiling ({nyquist_rounded} mm/px)."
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
                "Adjacent gradient {abs_grad} mm/px exceeds 0.8 * lambda/4 warning threshold ({warn_limit} mm/px)."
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
                "Maximum adjacent gradient {abs_grad} mm/px is within 0.8 * lambda/4 ({warn_limit} mm/px)."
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

/// `INV-CRS-003`: Grid and CRS consistency across companion MintPy HDF5 files.
pub fn evaluate_crs_grid_invariant(
    primary: &GridMetadata,
    companions: &[CompanionGridEntry],
) -> InvariantCheckResult {
    let mut mismatches = Vec::new();
    for c in companions {
        let dims_ok = c.n_rows == primary.n_rows && c.n_cols == primary.n_cols;
        let epsg_ok = c.crs_epsg == primary.crs_epsg;
        let origin_ok = opt_close(c.x_first, primary.x_first)
            && opt_close(c.y_first, primary.y_first)
            && opt_close(c.x_step, primary.x_step)
            && opt_close(c.y_step, primary.y_step);
        if !(dims_ok && epsg_ok && origin_ok) {
            mismatches.push(format!(
                "{} ({}x{}, epsg={:?})",
                c.name, c.n_rows, c.n_cols, c.crs_epsg
            ));
        }
    }
    if mismatches.is_empty() {
        InvariantCheckResult {
            code: INV_CRS_003.to_owned(),
            name: "Grid & CRS Consistency".to_owned(),
            status: AuditStatus::Pass,
            message: format!(
                "Primary and {} companion product(s) share identical grid dimensions, CRS, and transform (WGS84 geodesic distances enforced).",
                companions.len()
            ),
            measured_value: Some(json!(format!("{}x{}", primary.n_rows, primary.n_cols))),
            threshold: Some(json!(primary.crs_epsg)),
            remediation: None,
        }
    } else {
        InvariantCheckResult {
            code: INV_CRS_003.to_owned(),
            name: "Grid & CRS Consistency".to_owned(),
            status: AuditStatus::Fail,
            message: format!(
                "GRID_OR_CRS_MISMATCH: companion layer(s) disagree with primary grid {}x{} (epsg={:?}): {}",
                primary.n_rows,
                primary.n_cols,
                primary.crs_epsg,
                mismatches.join(", ")
            ),
            measured_value: Some(json!(mismatches)),
            threshold: Some(json!(format!(
                "{}x{}, epsg={:?}",
                primary.n_rows, primary.n_cols, primary.crs_epsg
            ))),
            remediation: Some(
                "Re-align or re-geocode companion MintPy HDF5 layers onto a common grid and CRS before mixing values."
                    .to_owned(),
            ),
        }
    }
}

/// `INV-REF-004`: Reference pixel integrity (`REF_Y`/`REF_X` in bounds, unmasked, finite DEM,
/// `tcoh >= 0.70`, `|ts[ref_date, ref_y, ref_x]| < 1e-6 m`).
pub fn evaluate_reference_pixel_invariant(
    ref_px: &ReferencePixelSummary,
    n_rows: i64,
    n_cols: i64,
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
    if let Some(dem) = ref_px.dem_height_m {
        if !dem.is_finite() {
            return InvariantCheckResult {
                code: INV_REF_004.to_owned(),
                name: "Reference Pixel Integrity".to_owned(),
                status: AuditStatus::Fail,
                message: format!("Reference pixel ({ry}, {rx}) has non-finite DEM height."),
                measured_value: Some(Value::Null),
                threshold: Some(json!("finite DEM")),
                remediation: Some(
                    "Relocate the reference point to a pixel with valid DEM elevation.".to_owned(),
                ),
            };
        }
    }
    if let Some(ts_val) = ref_px.ref_ts_value_m {
        if !ts_val.is_finite() || ts_val.abs() >= REF_DATE_ZERO_EPS_M {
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
    }
    if let Some(tcoh) = ref_px.temporal_coherence {
        if !tcoh.is_finite() {
            return InvariantCheckResult {
                code: INV_REF_004.to_owned(),
                name: "Reference Pixel Integrity".to_owned(),
                status: AuditStatus::Fail,
                message: "Reference pixel temporal coherence is non-finite.".to_owned(),
                measured_value: Some(Value::Null),
                threshold: Some(json!(REF_TCOH_MIN_THRESHOLD)),
                remediation: Some("Relocate the reference point to a coherent pixel.".to_owned()),
            };
        }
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

    InvariantCheckResult {
        code: INV_REF_004.to_owned(),
        name: "Reference Pixel Integrity".to_owned(),
        status: AuditStatus::Pass,
        message: format!("Reference pixel ({ry}, {rx}) is in bounds, unmasked, and passes coherence/zero-offset checks."),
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
    if dates.is_empty() {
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
    }

    InvariantCheckResult {
        code: INV_EPOCH_005.to_owned(),
        name: "Epoch Monotonicity & Finite Values".to_owned(),
        status: AuditStatus::Pass,
        message: format!("{} epochs are valid YYYYMMDD and strictly increasing; finite values preserved (0.0 != NaN).", dates.len()),
        measured_value: Some(json!(dates.len())),
        threshold: Some(json!("strictly increasing valid YYYYMMDD")),
        remediation: None,
    }
}

/// `INV-ORBIT-006`: Orbit pass (`ASCENDING` vs `DESCENDING`) and wavelength consistency
/// across multi-track workspaces.
pub fn evaluate_orbit_consistency_invariant(
    primary: &SensorMetadata,
    secondary: Option<&SensorMetadata>,
) -> InvariantCheckResult {
    let Some(other) = secondary else {
        let orbit_label = primary.orbit_direction.as_deref().unwrap_or("unknown");
        return InvariantCheckResult {
            code: INV_ORBIT_006.to_owned(),
            name: "Orbit Pass & Wavelength Consistency".to_owned(),
            status: AuditStatus::Pass,
            message: format!("Single-track workspace audit (orbit={orbit_label})."),
            measured_value: Some(json!(orbit_label)),
            threshold: Some(json!("matching orbit pass and radar band when comparing")),
            remediation: None,
        };
    };

    let p_orbit = primary
        .orbit_direction
        .as_deref()
        .map(|s| s.to_ascii_uppercase());
    let s_orbit = other
        .orbit_direction
        .as_deref()
        .map(|s| s.to_ascii_uppercase());
    let orbit_mismatch = match (&p_orbit, &s_orbit) {
        (Some(a), Some(b)) => a != b,
        _ => true,
    };

    let wavelength_mismatch = match (primary.wavelength_m, other.wavelength_m) {
        (Some(a), Some(b)) => (a - b).abs() > WAVELENGTH_MATCH_TOL_M,
        _ => false,
    };

    if orbit_mismatch || wavelength_mismatch {
        return InvariantCheckResult {
            code: INV_ORBIT_006.to_owned(),
            name: "Orbit Pass & Wavelength Consistency".to_owned(),
            status: AuditStatus::Fail,
            message: format!(
                "ORBIT_GEOMETRY_MISMATCH: primary (orbit={}, wavelength={:?} m) vs comparison (orbit={}, wavelength={:?} m).",
                p_orbit.as_deref().unwrap_or("unknown"),
                primary.wavelength_m,
                s_orbit.as_deref().unwrap_or("unknown"),
                other.wavelength_m,
            ),
            measured_value: Some(json!({
                "primary_orbit": p_orbit,
                "comparison_orbit": s_orbit,
                "primary_wavelength_m": primary.wavelength_m,
                "comparison_wavelength_m": other.wavelength_m
            })),
            threshold: Some(json!("same orbit direction and wavelength band for raw LOS comparison")),
            remediation: Some(
                "Never directly difference or average ascending and descending LOS rasters; run 2D East-West / Vertical decomposition using incidenceAngle and azimuthAngle on a common grid."
                    .to_owned(),
            ),
        };
    }

    InvariantCheckResult {
        code: INV_ORBIT_006.to_owned(),
        name: "Orbit Pass & Wavelength Consistency".to_owned(),
        status: AuditStatus::Pass,
        message: "Primary and comparison workspaces share matching orbit pass direction and radar wavelength.".to_owned(),
        measured_value: Some(json!(p_orbit)),
        threshold: Some(json!("matching orbit direction and wavelength")),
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
        _ => InvariantCheckResult {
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

/// Validates and confines `mintpy_rel_dir` strictly inside `workspace_root`
/// before any worker execution or directory mutation.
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
        conda_env_path: req.conda_env_path.clone(),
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
        conda_env_path: req.conda_env_path.clone(),
    })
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
        let mintpy_dir = validate_mintpy_rel_dir(workspace_root, &req.mintpy_rel_dir)?;
        let validated = validate_point_request(req)?;
        let raw = self.backend.fetch_point(&mintpy_dir, &validated)?;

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

        let sign_chk = evaluate_sign_invariant(raw.los_sign.as_deref());
        if let Some(f) = check_to_flag(&sign_chk) {
            flags.push(f);
        }
        let ep_chk = evaluate_epoch_invariant(&raw.dates, Some(&raw.corrected_m));
        if let Some(f) = check_to_flag(&ep_chk) {
            flags.push(f);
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
                    remediation: Some("Re-reference timeseries.h5 to (REF_DATE, REF_Y, REF_X).".to_owned()),
                });
            }
        }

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

        let fit = fit_ols_time_series(
            &raw.dates,
            &corrected_mm,
            validated.fit_model,
            validated.step_date.as_deref(),
        )?;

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
            fitted_velocity_mm_yr: fit.fitted_velocity_mm_yr,
            seasonal_amplitude_mm: fit.seasonal_amplitude_mm,
            step_offset_mm: fit.step_offset_mm,
            temporal_coherence: raw.temporal_coherence.map(|v| round_decimals(v, 4)),
            dem_height_m: raw.dem_height_m.map(|v| round_decimals(v, 2)),
            fit_model: fit.effective_model,
            fit_rms_mm: Some(fit.fit_rms_mm),
            dates: raw.dates,
            raw_mm,
            corrected_mm,
            fitted_mm: fit.fitted_mm,
            residual_mm: fit.residual_mm,
            invariant_flags: flags,
        })
    }

    pub fn query_profile(
        &self,
        workspace_root: &Path,
        req: &QueryProfileRequest,
    ) -> Result<QueryProfileResponse, TsEngineError> {
        let mintpy_dir = validate_mintpy_rel_dir(workspace_root, &req.mintpy_rel_dir)?;
        let validated = validate_profile_request(req)?;
        let raw = self.backend.fetch_profile(&mintpy_dir, &validated)?;

        let total_distance_km = round_decimals(
            wgs84_geodesic_distance_km(
                validated.start_lat,
                validated.start_lon,
                validated.end_lat,
                validated.end_lon,
            ),
            4,
        );
        let wavelength = raw.wavelength_m.unwrap_or(DEFAULT_C_BAND_WAVELENGTH_M);
        let nyquist = nyquist_gradient_mm_per_px(wavelength);
        let los_sign_str = raw
            .los_sign
            .clone()
            .unwrap_or_else(|| LOS_SIGN_POSITIVE_TOWARD_SATELLITE.to_owned());

        let mut flags = Vec::new();
        let sign_chk = evaluate_sign_invariant(raw.los_sign.as_deref());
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
                let r = classify_aliasing_risk(grad, nyquist);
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

        if let Some(mg) = max_grad {
            let alias_chk = evaluate_aliasing_invariant(Some(mg), wavelength);
            if let Some(f) = check_to_flag(&alias_chk) {
                flags.push(f);
            }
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
            total_distance_km,
            wavelength_m: raw.wavelength_m,
            orbit_direction: raw.orbit_direction,
            nyquist_gradient_mm_per_px: Some(round_decimals(nyquist, 3)),
            max_adjacent_gradient_mm_per_px: max_grad,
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
        let mintpy_dir = validate_mintpy_rel_dir(workspace_root, &req.mintpy_rel_dir)?;
        let raw = self
            .backend
            .fetch_summary(&mintpy_dir, req.conda_env_path.as_deref())?;

        let mut flags = Vec::new();
        for chk in [
            evaluate_sign_invariant(Some(&raw.sensor.los_sign)),
            evaluate_crs_grid_invariant(&raw.grid, &raw.companion_grids),
            evaluate_reference_pixel_invariant(
                &raw.reference_pixel,
                raw.grid.n_rows,
                raw.grid.n_cols,
            ),
            evaluate_epoch_invariant(&raw.dates, None),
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
        let mintpy_dir = validate_mintpy_rel_dir(workspace_root, &req.mintpy_rel_dir)?;
        let compare_dir = match req
            .compare_mintpy_rel_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(rel) => Some(validate_mintpy_rel_dir(workspace_root, rel)?),
            None => None,
        };

        let primary = self
            .backend
            .fetch_summary(&mintpy_dir, req.conda_env_path.as_deref())?;
        let secondary = match compare_dir {
            Some(dir) => Some(
                self.backend
                    .fetch_summary(&dir, req.conda_env_path.as_deref())?,
            ),
            None => None,
        };

        let wavelength = primary
            .sensor
            .wavelength_m
            .unwrap_or(DEFAULT_C_BAND_WAVELENGTH_M);
        let checks = vec![
            evaluate_sign_invariant(Some(&primary.sensor.los_sign)),
            evaluate_aliasing_invariant(req.max_adjacent_gradient_mm_per_px, wavelength),
            evaluate_crs_grid_invariant(&primary.grid, &primary.companion_grids),
            evaluate_reference_pixel_invariant(
                &primary.reference_pixel,
                primary.grid.n_rows,
                primary.grid.n_cols,
            ),
            evaluate_epoch_invariant(&primary.dates, None),
            evaluate_orbit_consistency_invariant(
                &primary.sensor,
                secondary.as_ref().map(|s| &s.sensor),
            ),
            evaluate_bounds_invariant(
                QueryStatus::Ok,
                &format!("mintpy_rel_dir='{}'", req.mintpy_rel_dir),
            ),
        ];

        let mut pass_count = 0usize;
        let mut warn_count = 0usize;
        let mut fail_count = 0usize;
        let mut flags = Vec::new();
        for c in &checks {
            match c.status {
                AuditStatus::Pass => pass_count += 1,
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
        } else {
            AuditStatus::Pass
        };

        Ok(AuditInvariantsResponse {
            overall_status,
            pass_count,
            warn_count,
            fail_count,
            checks,
            invariant_flags: flags,
        })
    }
}

/// Convenience helper using the default Python worker backend.
pub fn default_engine(
    app_data_dir: PathBuf,
) -> TimeSeriesQueryEngine<PythonWorkerTimeSeriesBackend> {
    TimeSeriesQueryEngine::new(PythonWorkerTimeSeriesBackend::new(app_data_dir))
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
            _mintpy_dir: &Path,
            _req: &ValidatedPointQuery,
        ) -> Result<RawPointPayload, TsEngineError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.point_result.clone().expect("point_result"))
        }

        fn fetch_profile(
            &self,
            _mintpy_dir: &Path,
            _req: &ValidatedProfileQuery,
        ) -> Result<RawProfilePayload, TsEngineError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.profile_result.clone().expect("profile_result"))
        }

        fn fetch_summary(
            &self,
            mintpy_dir: &Path,
            _conda_env_path: Option<&str>,
        ) -> Result<RawWorkspaceSummary, TsEngineError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if mintpy_dir.to_string_lossy().contains("mintpy_desc") {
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
            },
            temporal_coherence_stats: CoherenceStats {
                p10: Some(0.45),
                p50: Some(0.78),
                p90: Some(0.95),
            },
        }
    }

    #[test]
    fn rejects_traversal_absolute_and_symlink_with_zero_backend_calls() {
        let (ws, _) = make_temp_ws();
        let outside = TestTempDir::new("outside");
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), ws.path().join("sym_mintpy")).unwrap();

        let backend = FakeBackend::new();
        let calls = Arc::clone(&backend.calls);
        let engine = TimeSeriesQueryEngine::new(backend);

        for bad in ["../outside", "/etc", "sym_mintpy", ""] {
            let req = QueryPointRequest {
                mintpy_rel_dir: bad.to_owned(),
                lat: Some(19.55),
                lon: Some(-99.45),
                row: None,
                col: None,
                fit_model: None,
                step_date: None,
                compare_ref_lat: None,
                compare_ref_lon: None,
                conda_env_path: None,
            };
            let err = engine.query_point(ws.path(), &req).unwrap_err();
            assert_eq!(err.code, INV_BOUNDS_007, "expected bounds error for {bad}");
        }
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
            wavelength_m: Some(DEFAULT_C_BAND_WAVELENGTH_M),
            orbit_direction: Some("DESCENDING".to_owned()),
            reference_date: Some("20230101".to_owned()),
            reference_y: Some(5),
            reference_x: Some(6),
            reference_lat: Some(19.55),
            reference_lon: Some(-99.45),
            ref_ts_value_m: Some(-0.0),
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
                    mintpy_rel_dir: "mintpy".to_owned(),
                    lat: None,
                    lon: None,
                    row: Some(5),
                    col: Some(6),
                    fit_model: Some(FitModel::Linear),
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                    conda_env_path: None,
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
            wavelength_m: Some(DEFAULT_C_BAND_WAVELENGTH_M),
            orbit_direction: Some("DESCENDING".to_owned()),
            reference_date: Some("20230101".to_owned()),
            reference_y: Some(1),
            reference_x: Some(1),
            reference_lat: None,
            reference_lon: None,
            ref_ts_value_m: Some(0.0),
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
                    mintpy_rel_dir: "mintpy".to_owned(),
                    lat: None,
                    lon: None,
                    row: Some(5),
                    col: Some(6),
                    fit_model: Some(FitModel::Linear),
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                    conda_env_path: None,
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
    fn ols_models_fit_linear_seasonal_and_step_accurately() {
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

        // Missing step_date rejected before backend invocation.
        let (ws, _) = make_temp_ws();
        let backend = FakeBackend::new();
        let calls = Arc::clone(&backend.calls);
        let err = TimeSeriesQueryEngine::new(backend)
            .query_point(
                ws.path(),
                &QueryPointRequest {
                    mintpy_rel_dir: "mintpy".to_owned(),
                    lat: None,
                    lon: None,
                    row: Some(1),
                    col: Some(2),
                    fit_model: Some(FitModel::LinearStep),
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                    conda_env_path: None,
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
            epoch_date: Some("20240101".to_owned()),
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
                    // 16 mm jump over 1 pixel exceeds C-band lambda/4 = 13.866 mm/px!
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
                    mintpy_rel_dir: "mintpy".to_owned(),
                    start_lat: 19.40,
                    start_lon: -99.10,
                    end_lat: 19.40,
                    end_lon: -99.00,
                    n_samples: Some(2),
                    swath_width_m: Some(0.0),
                    epoch_date: None,
                    conda_env_path: None,
                },
            )
            .unwrap();
        // ~10.49 km at lat 19.4 (definitely NOT 0.1 deg Euclidean)
        assert!((resp.total_distance_km - 10.49).abs() < 0.15);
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
                    mintpy_rel_dir: "mintpy".to_owned(),
                    compare_mintpy_rel_dir: Some("mintpy_desc".to_owned()),
                    max_adjacent_gradient_mm_per_px: Some(12.0), // warn for C-band
                    conda_env_path: None,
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
    fn rejects_profile_bounds_and_non_monotonic_epochs() {
        let (ws, _) = make_temp_ws();
        let backend = FakeBackend::new();
        let calls = Arc::clone(&backend.calls);
        let engine = TimeSeriesQueryEngine::new(backend);

        let err_samples = engine
            .query_profile(
                ws.path(),
                &QueryProfileRequest {
                    mintpy_rel_dir: "mintpy".to_owned(),
                    start_lat: 19.0,
                    start_lon: -99.0,
                    end_lat: 19.1,
                    end_lon: -99.1,
                    n_samples: Some(513),
                    swath_width_m: Some(0.0),
                    epoch_date: None,
                    conda_env_path: None,
                },
            )
            .unwrap_err();
        assert_eq!(err_samples.code, INV_BOUNDS_007);

        let err_swath = engine
            .query_profile(
                ws.path(),
                &QueryProfileRequest {
                    mintpy_rel_dir: "mintpy".to_owned(),
                    start_lat: 19.0,
                    start_lon: -99.0,
                    end_lat: 19.1,
                    end_lon: -99.1,
                    n_samples: Some(16),
                    swath_width_m: Some(6000.0),
                    epoch_date: None,
                    conda_env_path: None,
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
}
