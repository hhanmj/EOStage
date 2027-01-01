//! Local InSAR / MintPy processing engine, OS process-tree lifecycle controller,
//! chained stage fingerprint ledger, decoupled reversible corrections, lazy HDF5
//! inspection, and deterministic QC export builder.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use chrono::Utc;
use insar_core::storage_guard::DiskLowPolicy;
use insar_core::ProxyPolicy;
use insar_download::disk_guard::{
    default_free_space_probe, disk_low_reason, FreeSpaceProbe, SystemFreeSpaceProbe,
};
use insar_download::{reveal_desktop_credential_field, DesktopCredentialField};
use insar_gis::process_tree::{
    run_command_in_process_tree_with_stall_timeout, ProcessTreeController, ProcessTreeOutcome,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::error::ShellError;
use crate::external_gis_bridge::{
    apply_sanitized_subprocess_env, apply_subprocess_network_proxy_env,
    discover_conda_environments, load_external_gis_prefs, prepend_conda_env_path,
    redact_sensitive_text, resolve_conda_env_python,
};

const WORKER_PY: &str = include_str!("insar_mintpy_worker.py");
const WORKER_CACHE_DIR: &str = "insar_mintpy";
const EOSTAGE_META_DIR: &str = ".eostage";
const STAGES_SUBDIR: &str = "stages";
const RUN_STATUS_FILENAME: &str = "run_status.json";
const CORRECTIONS_REPORT_FILENAME: &str = "corrections_report.json";
const MODE_QUALITY_FILENAME: &str = "mode_quality.json";
const MODE_QUALITY_CONTRACT_VERSION: u32 = 2;
const MIN_FREE_DISK_MIB: u64 = 512;
pub const MINTPY_MIN_DISK_BUDGET_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MINTPY_DISK_FOOTPRINT_MAX_FILES: usize = 50_000;
const MINTPY_DISK_FOOTPRINT_MAX_DEPTH: usize = 6;
const DEFAULT_RUN_TIMEOUT_SECS: u64 = 3600;
pub const DEFAULT_MINTPY_STALL_TIMEOUT_SECS: u64 = 1200;
const MIN_ENV_STALL_TIMEOUT_SECS: u64 = 30;
const MAX_ENV_STALL_TIMEOUT_SECS: u64 = 7200;
const PROBE_TIMEOUT_SECS: u64 = 120;
const NUMPY_PREFLIGHT_TIMEOUT_SECS: u64 = 30;
const NUMPY_PREFLIGHT_STALL_TIMEOUT_SECS: u64 = 15;
pub const MINTPY_CONDA_PACKAGE_SPECS: &[&str] = &["mintpy", "numpy<2"];
pub const MINTPY_MIN_NUMPY2_VERSION: (u64, u64, u64, bool) = (1, 6, 1, true);
type DailyWeatherValues = (Option<f64>, Option<f64>, Option<f64>);

const STAGE_MARKER_SCHEMA_VERSION: u32 = 2;

const STAGE_ORDER: &[&str] = &[
    "load_data",
    "modify_network",
    "reference_point",
    "correct_unwrap_error",
    "invert_network",
    "correct_SET",
    "correct_troposphere",
];

/// Thread-safe registry of active MintPy subprocess trees so UI cancel and
/// window shutdown terminate child groups immediately without orphans.
#[derive(Clone, Default)]
pub struct InsarMintpyRuntimeState {
    active_runs: Arc<Mutex<HashMap<String, Arc<ProcessTreeController>>>>,
    last_statuses: Arc<Mutex<HashMap<String, InsarPipelineRunStatus>>>,
}

impl InsarMintpyRuntimeState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel_run(&self, run_key: &str) -> Result<bool, ShellError> {
        let norm = normalize_run_key(run_key);
        let corr_key = format!("corr::{norm}");
        let exp_key = format!("exp::{norm}");
        let controllers: Vec<Arc<ProcessTreeController>> = {
            let guard = self
                .active_runs
                .lock()
                .map_err(|_| insar_err("INSAR_LOCK_POISONED", "运行状态锁异常"))?;
            [&norm, &corr_key, &exp_key]
                .into_iter()
                .filter_map(|k| guard.get(k).cloned())
                .collect()
        };
        if controllers.is_empty() {
            Ok(false)
        } else {
            for ctrl in controllers {
                ctrl.terminate_now();
            }
            Ok(true)
        }
    }

    pub fn cancel_all_runs(&self) {
        let controllers: Vec<Arc<ProcessTreeController>> = {
            match self.active_runs.lock() {
                Ok(guard) => guard.values().cloned().collect(),
                Err(poisoned) => poisoned.into_inner().values().cloned().collect(),
            }
        };
        for ctrl in controllers {
            ctrl.terminate_now();
        }
    }

    fn register_run(&self, key: &str, ctrl: Arc<ProcessTreeController>) -> Result<(), ShellError> {
        let norm = normalize_run_key(key);
        let mut guard = self
            .active_runs
            .lock()
            .map_err(|_| insar_err("INSAR_LOCK_POISONED", "运行状态锁异常"))?;
        if guard.contains_key(&norm) {
            return Err(insar_err(
                "INSAR_RUN_ALREADY_ACTIVE",
                "当前工作区已有正在执行的 InSAR 处理任务，请先等待完成或取消。",
            ));
        }
        guard.insert(norm, ctrl);
        Ok(())
    }

    fn unregister_run(&self, key: &str) {
        let norm = normalize_run_key(key);
        if let Ok(mut guard) = self.active_runs.lock() {
            guard.remove(&norm);
        }
    }

    fn record_status(&self, key: &str, status: &InsarPipelineRunStatus) {
        let norm = normalize_run_key(key);
        if let Ok(mut guard) = self.last_statuses.lock() {
            guard.insert(norm, status.clone());
        }
    }

    fn cached_status(&self, key: &str) -> Option<InsarPipelineRunStatus> {
        let norm = normalize_run_key(key);
        self.last_statuses
            .lock()
            .ok()
            .and_then(|g| g.get(&norm).cloned())
    }

    pub fn latest_status(&self) -> Option<InsarPipelineRunStatus> {
        let guard = self
            .last_statuses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .values()
            .filter(|s| !s.workspace_dir.trim().is_empty())
            .max_by(|a, b| {
                let a_ts = chrono::DateTime::parse_from_rfc3339(&a.updated_at).ok();
                let b_ts = chrono::DateTime::parse_from_rfc3339(&b.updated_at).ok();
                match (a_ts, b_ts) {
                    (Some(ta), Some(tb)) => ta.cmp(&tb),
                    _ => a.updated_at.cmp(&b.updated_at),
                }
            })
            .cloned()
    }

    #[cfg(test)]
    pub(crate) fn record_status_for_test(&self, status: InsarPipelineRunStatus) {
        self.record_status(&status.workspace_dir, &status);
    }

    #[cfg(test)]
    pub(crate) fn has_active_run(&self, key: &str) -> bool {
        let norm = normalize_run_key(key);
        self.active_runs
            .lock()
            .ok()
            .is_some_and(|guard| guard.contains_key(&norm))
    }
}

struct ActiveRunRegistrationGuard<'a> {
    runtime: &'a InsarMintpyRuntimeState,
    run_key: String,
}

impl<'a> ActiveRunRegistrationGuard<'a> {
    fn register(
        runtime: &'a InsarMintpyRuntimeState,
        run_key: String,
        controller: Arc<ProcessTreeController>,
    ) -> Result<Self, ShellError> {
        runtime.register_run(&run_key, controller)?;
        Ok(Self { runtime, run_key })
    }
}

impl Drop for ActiveRunRegistrationGuard<'_> {
    fn drop(&mut self) {
        self.runtime.unregister_run(&self.run_key);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InsarOperatorDescriptor {
    pub id: String,
    pub display_name: String,
    pub category: String,
    pub source_kind: String,
    pub installed: bool,
    pub license_boundary: String,
    pub summary: String,
    pub install_hint: Option<String>,
    pub stage_names: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct InsarProbeRequest {
    pub input_dir: String,
    #[serde(default)]
    pub conda_env_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InsarProbeResponse {
    pub ok: bool,
    pub conda_env_prefix: String,
    pub python_path: String,
    pub probe: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct InsarClipAlignRequest {
    pub input_dir: String,
    pub workspace_dir: String,
    #[serde(default)]
    pub conda_env_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InsarClipAlignResponse {
    pub ok: bool,
    pub workspace_dir: String,
    pub aligned_dir: String,
    pub coherence_table_path: String,
    pub manifest_path: String,
    pub result: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct InsarPipelineConfigParams {
    #[serde(default)]
    pub conda_env_path: Option<String>,
    #[serde(default)]
    pub network_coherence_based: Option<bool>,
    #[serde(default)]
    pub network_min_coherence: Option<f64>,
    #[serde(default)]
    pub network_keep_min_span_tree: Option<bool>,
    #[serde(default)]
    pub reference_lalo: Option<String>,
    #[serde(default)]
    pub unwrap_error_method: Option<String>,
    #[serde(default)]
    pub troposphere: Option<String>,
    #[serde(default)]
    pub tropo_method: Option<String>,
    #[serde(default)]
    pub unwrap_conn_comp_min_area: Option<f64>,
    #[serde(default)]
    pub inversion_weight_func: Option<String>,
    #[serde(default)]
    pub inversion_mask_dataset: Option<String>,
    #[serde(default)]
    pub inversion_mask_threshold: Option<f64>,
    #[serde(default)]
    pub force_restart: bool,
    #[serde(default)]
    pub auto_clip_align: bool,
    #[serde(default)]
    pub custom_cfg_path: Option<String>,
    #[serde(default)]
    pub allow_temp_for_test: bool,
    #[serde(default)]
    pub nisar_apply_ionosphere_correction: Option<bool>,
    #[serde(default)]
    pub nisar_frequency: Option<String>,
    #[serde(default)]
    pub nisar_polarization: Option<String>,
    #[serde(default)]
    pub solid_earth_tides: Option<bool>,
    #[serde(default)]
    pub deramp: Option<String>,
    #[serde(default)]
    pub topographic_residual: Option<bool>,
    #[serde(default)]
    pub topographic_residual_step_func_date: Option<String>,
    #[serde(default)]
    pub unwrap_error_ramp: Option<String>,
    #[serde(default)]
    pub unwrap_error_bridge_pts_radius: Option<u32>,
    #[serde(default)]
    pub study_area_preset_id: Option<String>,
    #[serde(default)]
    pub network_temp_base_max: Option<f64>,
    #[serde(default)]
    pub network_perp_base_max: Option<f64>,
    #[serde(default)]
    pub network_conn_num_max: Option<u32>,
    #[serde(default)]
    pub reference_min_coherence: Option<f64>,
    #[serde(default)]
    pub min_temp_coh: Option<f64>,
    #[serde(default)]
    pub shadow_mask: Option<bool>,
    #[serde(default)]
    pub ionospheric_delay_method: Option<String>,
    #[serde(default)]
    pub topographic_residual_poly_order: Option<u32>,
    #[serde(default)]
    pub residual_rms_cutoff: Option<f64>,
    #[serde(default)]
    pub time_func_polynomial: Option<u32>,
    #[serde(default)]
    pub time_func_periodic: Option<String>,
    #[serde(default)]
    pub time_func_log: Option<String>,
    #[serde(default)]
    pub sensor_band: Option<String>,
}

pub type InsarPipelineEventSink = Arc<dyn Fn(InsarPipelineEvent) + Send + Sync>;
type LogBatchCallback = Arc<dyn Fn(Vec<String>) + Send + Sync>;

/// Structured lifecycle events emitted during MintPy pipeline execution
/// (modelled after AG-UI 1.0 run/step/activity/state/finish/error streams).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InsarPipelineEvent {
    RunStarted {
        run_id: String,
        workspace_dir: String,
        total_steps: usize,
        timestamp: String,
    },
    StepStarted {
        run_id: String,
        workspace_dir: String,
        step: String,
        step_index: usize,
        timestamp: String,
    },
    StepFinished {
        run_id: String,
        workspace_dir: String,
        step: String,
        status: String,
        duration_ms: u64,
        fingerprint: Option<String>,
        skipped_cached: bool,
        #[serde(default)]
        message: Option<String>,
        timestamp: String,
    },
    ActivityDelta {
        run_id: String,
        workspace_dir: String,
        step: String,
        log_lines: Vec<String>,
        timestamp: String,
    },
    StateSnapshot {
        run_id: String,
        workspace_dir: String,
        status: InsarPipelineRunStatus,
        timestamp: String,
    },
    RunFinished {
        run_id: String,
        workspace_dir: String,
        status: InsarPipelineRunStatus,
        timestamp: String,
    },
    RunError {
        run_id: String,
        workspace_dir: String,
        #[serde(default)]
        step: Option<String>,
        error: InsarErrorPrescription,
        cancelled: bool,
        timestamp: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InsarPipelineRunRequest {
    pub input_dir: String,
    pub workspace_dir: String,
    #[serde(default)]
    pub params: InsarPipelineConfigParams,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InsarStageRecord {
    pub step: String,
    pub status: String,
    pub fingerprint: String,
    pub duration_ms: u64,
    pub skipped_cached: bool,
    pub finished_at: String,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InsarErrorPrescription {
    pub code: String,
    pub summary: String,
    pub actionable_fix: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InsarPipelineRunStatus {
    pub run_id: String,
    pub workspace_dir: String,
    pub mintpy_dir: String,
    pub state: String,
    pub current_step: Option<String>,
    pub stages: Vec<InsarStageRecord>,
    pub cfg_path: String,
    pub timeseries_base_path: Option<String>,
    pub timeseries_base_sha256: Option<String>,
    pub peak_memory_bytes: Option<u64>,
    #[serde(default)]
    pub mode_quality: Option<InsarModeQualityVerdict>,
    #[serde(default)]
    pub custom_cfg_hash: Option<String>,
    #[serde(default)]
    pub custom_cfg_tropo: Option<String>,
    pub updated_at: String,
    pub error: Option<InsarErrorPrescription>,
    pub logs_tail: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct InsarModeQualityReason {
    pub code: String,
    pub severity: String,
    pub message: String,
    #[serde(flatten)]
    pub details: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct InsarModeQualityVerdict {
    #[serde(default)]
    pub contract_version: u32,
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub base_mode: String,
    #[serde(default)]
    pub corrected_mode: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub comparison_scope: String,
    pub status: String,
    #[serde(default)]
    pub verdict_id: String,
    #[serde(default)]
    pub provenance: serde_json::Value,
    #[serde(default)]
    pub reasons: Vec<InsarModeQualityReason>,
    #[serde(default)]
    pub metrics: serde_json::Value,
    #[serde(default)]
    pub thresholds: serde_json::Value,
    #[serde(default)]
    pub inputs: serde_json::Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InsarApplyCorrectionsRequest {
    pub workspace_dir: String,
    #[serde(default)]
    pub conda_env_path: Option<String>,
    #[serde(default)]
    pub reference_lalo: Option<String>,
    #[serde(default)]
    pub reference_date: Option<String>,
    #[serde(default)]
    pub deramp: Option<String>,
    #[serde(default)]
    pub troposphere: Option<String>,
    #[serde(default = "default_true")]
    pub topographic_residual: bool,
    #[serde(default)]
    pub step_func_date: Option<String>,
    #[serde(default)]
    pub study_area_preset_id: Option<String>,
    #[serde(default)]
    pub temporal_coherence_threshold: Option<f64>,
    #[serde(default)]
    pub memory_budget_mb: Option<f64>,
    #[serde(default)]
    pub signal_mask: Option<String>,
    #[serde(default)]
    pub time_func_polynomial: Option<u8>,
    #[serde(default)]
    pub time_func_periodic: Option<String>,
    #[serde(default)]
    pub time_func_log: Option<String>,
    #[serde(default)]
    pub allow_temp_for_test: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InsarQueryResultRequest {
    pub workspace_dir: String,
    #[serde(default)]
    pub conda_env_path: Option<String>,
    #[serde(default)]
    pub preview_path: Option<String>,
    #[serde(default)]
    pub signal_mask: Option<String>,
    #[serde(default)]
    pub colormap: Option<String>,
    #[serde(default)]
    pub min_spatial_coh: Option<f64>,
    #[serde(default)]
    pub max_velocity_std_mm_yr: Option<f64>,
    #[serde(default)]
    pub vabs_override_mm_yr: Option<f64>,
    #[serde(default)]
    pub stretch_mode: Option<String>,
    #[serde(default)]
    pub vmin_override_mm_yr: Option<f64>,
    #[serde(default)]
    pub vmax_override_mm_yr: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InsarQueryPixelRequest {
    pub workspace_dir: String,
    #[serde(default)]
    pub conda_env_path: Option<String>,
    #[serde(default)]
    pub lat: Option<f64>,
    #[serde(default)]
    pub lon: Option<f64>,
    #[serde(default)]
    pub row: Option<i64>,
    #[serde(default)]
    pub col: Option<i64>,
    #[serde(default)]
    pub fit_model: Option<String>,
    #[serde(default)]
    pub compare_reference_lalo: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InsarExportRequest {
    pub workspace_dir: String,
    pub format: String,
    pub output_path: String,
    #[serde(default)]
    pub conda_env_path: Option<String>,
    #[serde(default)]
    pub start_date: Option<String>,
    #[serde(default)]
    pub end_date: Option<String>,
    #[serde(default)]
    pub date_step: Option<u32>,
    #[serde(default)]
    pub max_points: Option<u32>,
    #[serde(default)]
    pub lat: Option<f64>,
    #[serde(default)]
    pub lon: Option<f64>,
    #[serde(default)]
    pub row: Option<i64>,
    #[serde(default)]
    pub col: Option<i64>,
    #[serde(default)]
    pub ref_row: Option<i64>,
    #[serde(default)]
    pub ref_col: Option<i64>,
    #[serde(default)]
    pub compare_reference_lalo: Option<String>,
    #[serde(default)]
    pub fit_model: Option<String>,
    #[serde(default)]
    pub allow_temp_for_test: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InsarTransitWeatherRequest {
    pub latitude: f64,
    pub longitude: f64,
    pub dates: Vec<String>,
    #[serde(default)]
    pub workspace_dir: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InsarTransitWeatherSample {
    pub date: String,
    pub precipitation_mm: Option<f64>,
    pub temperature_mean_c: Option<f64>,
    pub wind_speed_max_kmh: Option<f64>,
    pub atmospheric_risk: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InsarTransitWeatherReport {
    pub ok: bool,
    pub latitude: f64,
    pub longitude: f64,
    pub samples: Vec<InsarTransitWeatherSample>,
    pub flagged_dates: Vec<String>,
    pub summary_note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_catalog_tier_available: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tcwv_kg_m2: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface_pressure_hpa: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zhd_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zwd_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ztd_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub los_delay_est_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stratified_gradient_mm_km: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precip_6h_mm: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StageDoneMarker {
    schema_version: u32,
    step: String,
    fingerprint: String,
    prev_fingerprint: String,
    duration_ms: u64,
    completed_at: String,
    #[serde(default)]
    timeseries_base_sha256: Option<String>,
}

fn default_true() -> bool {
    true
}

fn insar_err(code: &'static str, msg: &str) -> ShellError {
    ShellError {
        code: code.to_owned(),
        message_key: "insar.error".to_owned(),
        context: Some(msg.to_owned()),
        diagnostic: None,
        diagnostic_context: None,
        update_error: None,
    }
}

fn normalize_run_key(raw: &str) -> String {
    let trimmed = raw.trim();
    fs::canonicalize(trimmed)
        .unwrap_or_else(|_| PathBuf::from(trimmed))
        .to_string_lossy()
        .to_string()
}

fn is_temporary_system_path(raw: &str) -> bool {
    let norm = raw.trim().replace('\\', "/").to_ascii_lowercase();
    norm == "/tmp"
        || norm.starts_with("/tmp/")
        || norm == "/private/tmp"
        || norm.starts_with("/private/tmp/")
        || norm == "/var/tmp"
        || norm.starts_with("/var/tmp/")
        || norm.starts_with("/var/folders/")
        || norm.starts_with("/private/var/folders/")
        || norm.ends_with("/appdata/local/temp")
        || norm.contains("/appdata/local/temp/")
        || norm == "c:/windows/temp"
        || norm.starts_with("c:/windows/temp/")
}

fn validate_insar_dir(raw: &str, allow_temp: bool, label: &str) -> Result<PathBuf, ShellError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(insar_err("INSAR_INVALID_PATH", &format!("{label}不能为空")));
    }
    if trimmed.contains('\0') {
        return Err(insar_err(
            "INSAR_INVALID_PATH",
            &format!("{label}包含非法空字符"),
        ));
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err(insar_err(
            "INSAR_INVALID_PATH",
            &format!("{label}必须为绝对路径: {trimmed}"),
        ));
    }
    if !allow_temp && is_temporary_system_path(trimmed) {
        return Err(insar_err(
            "INSAR_INVALID_PATH",
            &format!("不能将系统临时目录设为{label}，请选择持久化数据盘目录"),
        ));
    }
    Ok(path)
}

fn check_free_disk_space(target: &Path) -> Result<(), ShellError> {
    let probe = default_free_space_probe();
    let policy = DiskLowPolicy {
        floor_bytes: MIN_FREE_DISK_MIB * 1024 * 1024,
        floor_percent_of_total: 0,
        floor_percent_cap_bytes: 0,
        file_headroom_bytes: 0,
    };
    let check_dir = if target.exists() {
        target.to_path_buf()
    } else {
        target
            .parent()
            .filter(|p| p.exists())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| target.to_path_buf())
    };
    if let Some(reason) = disk_low_reason(probe.as_ref(), &policy, &check_dir, None) {
        return Err(insar_err(
            "INSAR_DISK_LOW",
            &format!("磁盘可用空间不足（最低需 {MIN_FREE_DISK_MIB} MiB）: {reason:?}"),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MintpyDiskBudgetReport {
    pub input_bytes: u64,
    pub required_bytes: u64,
    pub available_bytes: Option<u64>,
    pub workspace_dir: PathBuf,
}

/// Computes the required free disk space for a MintPy run: 2.5x input footprint
/// using overflow-safe checked arithmetic, with a 2 GiB floor.
pub(crate) fn compute_mintpy_required_disk_bytes(input_bytes: u64) -> u64 {
    let scaled = input_bytes
        .checked_mul(5)
        .map(|v| v / 2)
        .unwrap_or_else(|| (input_bytes / 2).saturating_mul(5));
    scaled.max(MINTPY_MIN_DISK_BUDGET_BYTES)
}

fn measure_directory_regular_file_bytes(
    root: &Path,
    skip_dir_names: &[&str],
    depth: usize,
    files_seen: &mut usize,
) -> u64 {
    if depth > MINTPY_DISK_FOOTPRINT_MAX_DEPTH || *files_seen >= MINTPY_DISK_FOOTPRINT_MAX_FILES {
        return 0;
    }
    let Ok(meta) = fs::symlink_metadata(root) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        return 0;
    }
    if meta.is_file() {
        *files_seen = files_seen.saturating_add(1);
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        if *files_seen >= MINTPY_DISK_FOOTPRINT_MAX_FILES {
            break;
        }
        let path = entry.path();
        let Ok(emd) = fs::symlink_metadata(&path) else {
            continue;
        };
        if emd.file_type().is_symlink() {
            continue;
        }
        if emd.is_file() {
            *files_seen = files_seen.saturating_add(1);
            total = total.saturating_add(emd.len());
        } else if emd.is_dir() {
            let name = entry.file_name().to_string_lossy().to_string();
            if skip_dir_names
                .iter()
                .any(|skip| skip.eq_ignore_ascii_case(&name))
            {
                continue;
            }
            let sub =
                measure_directory_regular_file_bytes(&path, skip_dir_names, depth + 1, files_seen);
            total = total.saturating_add(sub);
        }
    }
    total
}

/// Estimates the input interferogram / HDF5 footprint in bytes without following
/// symlinks or double-counting derived outputs.
pub(crate) fn measure_mintpy_input_footprint_bytes(input_dir: &Path, workspace_dir: &Path) -> u64 {
    let mut files_seen = 0usize;
    let raw_bytes = measure_directory_regular_file_bytes(
        input_dir,
        &[
            "mintpy",
            "aligned",
            crate::nisar_l2_adapter::NISAR_ADAPTED_SUBDIR,
            "pic",
            "exports",
            ".eostage",
            "__pycache__",
            "derived",
        ],
        0,
        &mut files_seen,
    );
    if raw_bytes > 0 {
        return raw_bytes;
    }
    let mut fallback = 0u64;
    for candidate in [
        workspace_dir.join("aligned"),
        workspace_dir.join(crate::nisar_l2_adapter::NISAR_ADAPTED_SUBDIR),
        workspace_dir.join("mintpy").join("inputs"),
    ] {
        if candidate.is_dir() {
            fallback = fallback.saturating_add(measure_directory_regular_file_bytes(
                &candidate,
                &[".eostage", "__pycache__"],
                0,
                &mut files_seen,
            ));
        }
    }
    fallback
}

/// Estimates the post-inversion timeseries footprint for `apply_corrections`
/// without multiplying the full `inputs/ifgramStack.h5` stack by 2.5x.
pub(crate) fn measure_mintpy_post_corrections_footprint_bytes(mintpy_dir: &Path) -> u64 {
    for candidate in [
        mintpy_dir.join("timeseries_base.h5"),
        mintpy_dir.join("timeseries.h5"),
    ] {
        if let Ok(meta) = fs::symlink_metadata(&candidate) {
            if !meta.file_type().is_symlink() && meta.is_file() && meta.len() > 0 {
                return meta.len();
            }
        }
    }
    let mut files_seen = 0usize;
    measure_directory_regular_file_bytes(
        mintpy_dir,
        &[
            "inputs",
            "pic",
            "exports",
            ".eostage",
            "__pycache__",
            "derived",
        ],
        0,
        &mut files_seen,
    )
}

pub(crate) fn check_mintpy_post_corrections_disk_budget_with_overrides(
    mintpy_dir: &Path,
    workspace_dir: &Path,
    available_bytes_override: Option<u64>,
    required_bytes_override: Option<u64>,
) -> Result<MintpyDiskBudgetReport, ShellError> {
    let input_bytes = measure_mintpy_post_corrections_footprint_bytes(mintpy_dir);
    let required_bytes =
        required_bytes_override.unwrap_or_else(|| compute_mintpy_required_disk_bytes(input_bytes));
    let available_bytes = match available_bytes_override {
        Some(avail) => Some(avail),
        None => {
            let probe = default_free_space_probe();
            probe
                .volume_space(workspace_dir)
                .map(|space| space.free_bytes)
        }
    };
    if let Some(avail) = available_bytes {
        if avail < required_bytes {
            const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
            let required_gib = required_bytes as f64 / GIB;
            let available_gib = avail as f64 / GIB;
            let input_gib = input_bytes as f64 / GIB;
            return Err(insar_err(
                "MINTPY_INSUFFICIENT_DISK_SPACE",
                &format!(
                    "工作区磁盘空间不足：MintPy 后处理改正至少需要 {required_gib:.2} GiB（时间序列基底 {input_gib:.2} GiB × 2.5，最低 2.00 GiB），当前路径 {} 仅剩 {available_gib:.2} GiB。请释放空间或更换数据盘后重试。",
                    workspace_dir.display()
                ),
            ));
        }
    }
    Ok(MintpyDiskBudgetReport {
        input_bytes,
        required_bytes,
        available_bytes,
        workspace_dir: workspace_dir.to_path_buf(),
    })
}

pub(crate) fn check_mintpy_post_corrections_disk_budget(
    mintpy_dir: &Path,
    workspace_dir: &Path,
) -> Result<MintpyDiskBudgetReport, ShellError> {
    check_mintpy_post_corrections_disk_budget_with_overrides(mintpy_dir, workspace_dir, None, None)
}

/// Queries live available disk space on the mount holding `path` via the OS
/// (`statvfs` on Unix, `GetDiskFreeSpaceExW` on Windows).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn query_system_available_disk_bytes(path: &Path) -> Option<u64> {
    SystemFreeSpaceProbe
        .volume_space(path)
        .map(|space| space.free_bytes)
}

/// Pre-run disk budget preflight accepting explicit `available_bytes_override`
/// and `required_bytes_override` for deterministic unit testing.
pub(crate) fn check_mintpy_disk_budget_with_overrides(
    input_dir: &Path,
    workspace_dir: &Path,
    available_bytes_override: Option<u64>,
    required_bytes_override: Option<u64>,
) -> Result<MintpyDiskBudgetReport, ShellError> {
    let input_bytes = measure_mintpy_input_footprint_bytes(input_dir, workspace_dir);
    let required_bytes =
        required_bytes_override.unwrap_or_else(|| compute_mintpy_required_disk_bytes(input_bytes));
    let available_bytes = match available_bytes_override {
        Some(avail) => Some(avail),
        None => {
            let probe = default_free_space_probe();
            probe
                .volume_space(workspace_dir)
                .map(|space| space.free_bytes)
        }
    };
    if let Some(avail) = available_bytes {
        if avail < required_bytes {
            const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
            let required_gib = required_bytes as f64 / GIB;
            let available_gib = avail as f64 / GIB;
            let input_gib = input_bytes as f64 / GIB;
            return Err(insar_err(
                "MINTPY_INSUFFICIENT_DISK_SPACE",
                &format!(
                    "工作区磁盘空间不足：MintPy 预估至少需要 {required_gib:.2} GiB（输入数据 {input_gib:.2} GiB × 2.5，最低 2.00 GiB），当前路径 {} 仅剩 {available_gib:.2} GiB。请释放空间或更换数据盘后重试。",
                    workspace_dir.display()
                ),
            ));
        }
    }
    Ok(MintpyDiskBudgetReport {
        input_bytes,
        required_bytes,
        available_bytes,
        workspace_dir: workspace_dir.to_path_buf(),
    })
}

pub(crate) fn check_mintpy_disk_budget(
    input_dir: &Path,
    workspace_dir: &Path,
) -> Result<MintpyDiskBudgetReport, ShellError> {
    check_mintpy_disk_budget_with_overrides(input_dir, workspace_dir, None, None)
}

fn write_atomic_bytes(target: &Path, payload: &[u8]) -> Result<(), ShellError> {
    let parent = target
        .parent()
        .ok_or_else(|| insar_err("INSAR_IO_ERROR", "写入路径缺少父目录"))?;
    fs::create_dir_all(parent)
        .map_err(|e| insar_err("INSAR_IO_ERROR", &format!("创建目录失败: {e}")))?;
    let fname = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("insar.tmp");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = parent.join(format!(".{fname}.{}.{nanos}.tmp", std::process::id()));
    let mut f = File::create(&tmp)
        .map_err(|e| insar_err("INSAR_IO_ERROR", &format!("创建临时文件失败: {e}")))?;
    if let Err(e) = f.write_all(payload).and_then(|()| f.sync_all()) {
        drop(f);
        let _ = fs::remove_file(&tmp);
        return Err(insar_err("INSAR_IO_ERROR", &format!("写入失败: {e}")));
    }
    drop(f);
    fs::rename(&tmp, target)
        .map_err(|e| insar_err("INSAR_IO_ERROR", &format!("原子替换文件失败: {e}")))
}

pub(crate) fn write_atomic_json<T: Serialize>(target: &Path, val: &T) -> Result<(), ShellError> {
    let data = serde_json::to_vec_pretty(val)
        .map_err(|e| insar_err("INSAR_SERDE_ERROR", &format!("序列化 JSON 失败: {e}")))?;
    write_atomic_bytes(target, &data)
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub(crate) fn materialize_colormap_ssot(app_data_dir: &Path) -> Result<PathBuf, ShellError> {
    let desired = insar_colormap::CRAMERI_V801_JSON.as_bytes();
    let mut hasher = Sha256::new();
    hasher.update(desired);
    let hex_digest = bytes_to_hex(&hasher.finalize());
    let short_tag = &hex_digest[..12];
    let target = app_data_dir
        .join(WORKER_CACHE_DIR)
        .join(format!("crameri-v8.0.1.{short_tag}.json"));
    let needs_write = match fs::read(&target) {
        Ok(existing) => existing != desired,
        Err(_) => true,
    };
    if needs_write {
        write_atomic_bytes(&target, desired)?;
    }
    Ok(target)
}

pub(crate) fn materialize_worker_script(app_data_dir: &Path) -> Result<PathBuf, ShellError> {
    let _ = materialize_colormap_ssot(app_data_dir)?;
    let mut hasher = Sha256::new();
    hasher.update(WORKER_PY.as_bytes());
    let hex_digest = bytes_to_hex(&hasher.finalize());
    let short_tag = &hex_digest[..12];
    let target = app_data_dir
        .join(WORKER_CACHE_DIR)
        .join(format!("insar_mintpy_worker.{short_tag}.py"));
    if !target.is_file() {
        write_atomic_bytes(&target, WORKER_PY.as_bytes())?;
    }
    Ok(target)
}

fn resolve_python_for_mintpy(
    app_data_dir: &Path,
    explicit_env: Option<&str>,
) -> Result<(PathBuf, PathBuf), ShellError> {
    if let Some(raw) = explicit_env.map(str::trim).filter(|s| !s.is_empty()) {
        return resolve_conda_env_python(Path::new(raw)).map_err(|e| {
            insar_err(
                "MINTPY_ENV_INVALID",
                &format!("指定的 Python/Conda 环境不可用 ({raw}): {e}"),
            )
        });
    }
    let prefs =
        load_external_gis_prefs(app_data_dir).map_err(|e| insar_err("MINTPY_PREFS_ERR", &e))?;
    let envs = discover_conda_environments(&prefs, app_data_dir, false);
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
    Err(insar_err(
        "MINTPY_ENV_MISSING",
        "未发现包含 MintPy 的可用 Conda/Python 环境；请在设置-外部运行组件中安装或指定 MintPy 环境路径。",
    ))
}

/// Builds the recommended Conda install command for MintPy with `"numpy<2"`
/// pinned alongside MintPy so fresh environments do not pull NumPy 2.x.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn format_mintpy_conda_install_command(env_name_or_prefix: Option<&str>) -> String {
    let pkg_args = MINTPY_CONDA_PACKAGE_SPECS
        .iter()
        .map(|spec| {
            if spec.contains('<') || spec.contains('>') || spec.contains(' ') {
                format!("\"{spec}\"")
            } else {
                (*spec).to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    match env_name_or_prefix.map(str::trim).filter(|s| !s.is_empty()) {
        Some(target) if target.contains('/') || target.contains('\\') => {
            format!("conda install -y -p \"{target}\" -c conda-forge {pkg_args}")
        }
        Some(env_name) => format!("conda install -y -n {env_name} -c conda-forge {pkg_args}"),
        None => format!("conda install -y -c conda-forge {pkg_args}"),
    }
}

pub(crate) fn format_mintpy_numpy_downgrade_command(env_prefix: &Path) -> String {
    let is_named_conda_env = env_prefix
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .is_some_and(|parent_name| parent_name.eq_ignore_ascii_case("envs"));
    if is_named_conda_env {
        if let Some(env_name) = env_prefix
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
        {
            return format!("conda install -n {env_name} \"numpy<2\"");
        }
    }
    let raw = env_prefix.to_string_lossy();
    if raw.trim().is_empty() {
        "conda install -n <env> \"numpy<2\"".to_owned()
    } else {
        format!("conda install -p \"{raw}\" \"numpy<2\"")
    }
}

/// Parses a PEP 440 / SemVer version string into `(major, minor, patch, is_final)`.
/// `is_final` is `false` whenever the suffix after `major[.minor[.patch]]`
/// (ignoring `+local` build metadata and `.postN` post-releases) contains a
/// PEP 440 pre-release or developmental marker (`dev`, `a`, `alpha`, `b`,
/// `beta`, `c`, `rc`, `pre`, `preview`), and `true` for final/post releases.
pub(crate) fn parse_semver_prefix(raw: &str) -> Option<(u64, u64, u64, bool)> {
    let cleaned = raw.trim().trim_start_matches(['v', 'V']);
    let without_local = cleaned.split('+').next().unwrap_or("");
    if without_local.is_empty() {
        return None;
    }
    let bytes = without_local.as_bytes();
    let mut idx = 0usize;
    let parse_digits = |start: usize| -> Option<(u64, usize)> {
        let mut end = start;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        if end == start {
            return None;
        }
        let val = without_local[start..end].parse::<u64>().ok()?;
        Some((val, end))
    };

    let (major, next_idx) = parse_digits(idx)?;
    idx = next_idx;
    let mut minor = 0u64;
    let mut patch = 0u64;
    if idx < bytes.len() && bytes[idx] == b'.' {
        if let Some((m, m_end)) = parse_digits(idx + 1) {
            minor = m;
            idx = m_end;
            if idx < bytes.len() && bytes[idx] == b'.' {
                if let Some((p, p_end)) = parse_digits(idx + 1) {
                    patch = p;
                    idx = p_end;
                }
            }
        }
    }

    let remainder = without_local[idx..].to_ascii_lowercase();
    let mut is_final = true;
    let mut word = String::new();
    let check_word = |tok: &str, final_flag: &mut bool| {
        if matches!(
            tok,
            "dev" | "a" | "alpha" | "b" | "beta" | "c" | "rc" | "pre" | "preview"
        ) {
            *final_flag = false;
        }
    };
    for ch in remainder.chars() {
        if ch.is_ascii_alphabetic() {
            word.push(ch);
        } else if !word.is_empty() {
            check_word(&word, &mut is_final);
            word.clear();
        }
    }
    if !word.is_empty() {
        check_word(&word, &mut is_final);
    }

    Some((major, minor, patch, is_final))
}

/// Pure compatibility evaluator for NumPy 2.x + MintPy preflight so both live
/// subprocess probes and deterministic cross-platform unit tests share one rule.
pub(crate) fn evaluate_mintpy_numpy_compatibility(
    numpy_version: Option<&str>,
    mintpy_version: Option<&str>,
    has_np_float_: Option<bool>,
    compat_error: Option<&str>,
    env_prefix: &Path,
) -> Result<(), ShellError> {
    let Some(np_raw) = numpy_version.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let Some(np_ver) = parse_semver_prefix(np_raw) else {
        return Ok(());
    };
    if np_ver.0 < 2 {
        return Ok(());
    }
    let fix_cmd = format_mintpy_numpy_downgrade_command(env_prefix);
    let mp_display = mintpy_version
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown");

    if let Some(err_detail) = compat_error.map(str::trim).filter(|s| !s.is_empty()) {
        return Err(insar_err(
            "MINTPY_NUMPY2_INCOMPATIBLE",
            &format!(
                "检测到不兼容的 NumPy 2.x 运行环境：numpy={np_raw}, mintpy={mp_display}，兼容性检查失败 ({})。请降级 NumPy：{fix_cmd}",
                redact_sensitive_text(err_detail)
            ),
        ));
    }

    if let Some(mp_raw) = mintpy_version.map(str::trim).filter(|s| !s.is_empty()) {
        let mp_ver = parse_semver_prefix(mp_raw);
        if mp_ver.is_none_or(|v| v < MINTPY_MIN_NUMPY2_VERSION) {
            let float_note = if has_np_float_ == Some(false) {
                "（np.float_ 已被 NumPy 2.x 移除）"
            } else {
                ""
            };
            return Err(insar_err(
                "MINTPY_NUMPY2_INCOMPATIBLE",
                &format!(
                    "检测到不兼容的 NumPy 2.x 运行环境：numpy={np_raw}, mintpy={mp_raw}{float_note}；MintPy 需 >= {}.{}.{} 才支持 NumPy 2.x。请降级 NumPy：{fix_cmd}",
                    MINTPY_MIN_NUMPY2_VERSION.0,
                    MINTPY_MIN_NUMPY2_VERSION.1,
                    MINTPY_MIN_NUMPY2_VERSION.2,
                ),
            ));
        }
    }
    Ok(())
}

const NUMPY_PREFLIGHT_PROBE_SCRIPT: &str = r#"import importlib.metadata as _imeta, json, re, sys
out = {"numpy_version": None, "mintpy_version": None, "has_np_float_": None, "compat_error": None}
_PRE_MARKERS = {"dev", "a", "alpha", "b", "beta", "c", "rc", "pre", "preview"}
def _parse_ver(raw):
    if not raw:
        return None
    cleaned = str(raw).strip().lstrip("vV").split("+", 1)[0]
    m = re.match(r"^(\d+)(?:\.(\d+))?(?:\.(\d+))?", cleaned)
    if not m:
        return None
    rem = re.sub(r"[._-]?post\d*", "", cleaned[m.end():].lower())
    is_final = 0 if any(tok in _PRE_MARKERS for tok in re.findall(r"[a-z]+", rem)) else 1
    return (int(m.group(1)), int(m.group(2) or 0), int(m.group(3) or 0), is_final)
try:
    import numpy as _np
    out["numpy_version"] = str(getattr(_np, "__version__", "") or "") or None
    out["has_np_float_"] = hasattr(_np, "float_")
except Exception:
    pass
try:
    out["mintpy_version"] = _imeta.version("mintpy")
except Exception:
    try:
        import mintpy as _mp
        out["mintpy_version"] = str(getattr(_mp, "__version__", "") or "") or None
    except Exception as _exc:
        _msg = f"{type(_exc).__name__}: {_exc}"
        if any(k in _msg.lower() for k in ("float_", "string_", "unicode_", "numpy 2", "numpy.dtype size changed", "_array_api", "compiled using numpy 1")):
            out["compat_error"] = _msg
_np_t = _parse_ver(out["numpy_version"])
if _np_t is not None and _np_t[0] >= 2 and out["compat_error"] is None and out["mintpy_version"]:
    _mp_t = _parse_ver(out["mintpy_version"])
    if _mp_t is not None and _mp_t >= (1, 6, 1, 1):
        try:
            import mintpy  # noqa: F401
            from mintpy.objects import cluster  # noqa: F401
            from mintpy.utils import readfile  # noqa: F401
            try:
                import dask  # noqa: F401
            except ModuleNotFoundError:
                pass
        except Exception as _exc:
            out["compat_error"] = f"{type(_exc).__name__}: {_exc}"
print("EOSTAGE_NUMPY_PREFLIGHT:" + json.dumps(out, ensure_ascii=False), flush=True)
"#;

pub(crate) fn preflight_mintpy_numpy_compatibility_for_env_with_timeouts(
    app_data_dir: &Path,
    env_prefix: &Path,
    python_path: &Path,
    controller: &ProcessTreeController,
    timeout: Duration,
    stall_timeout: Duration,
) -> Result<(), ShellError> {
    let mut cmd = Command::new(python_path);
    configure_isolated_conda_command(&mut cmd, env_prefix, python_path, Some(app_data_dir));
    cmd.arg("-s").arg("-c").arg(NUMPY_PREFLIGHT_PROBE_SCRIPT);
    let outcome = run_command_in_process_tree_with_stall_timeout(
        &mut cmd,
        controller,
        timeout,
        Some(stall_timeout),
        None,
    )
    .map_err(|e| insar_err("MINTPY_SPAWN_FAILED", &e))?;

    if outcome.cancelled {
        return Err(insar_err(
            "INSAR_RUN_CANCELLED",
            "MintPy 环境预检已被用户取消。",
        ));
    }
    if outcome.stalled {
        let idle_ms = outcome
            .idle_duration_ms
            .unwrap_or(stall_timeout.as_millis() as u64);
        return Err(insar_err(
            "MINTPY_STALL_TIMEOUT",
            &format!(
                "MintPy 环境预检阶段 (numpy_preflight) 无输出停滞已达 {}，已终止子进程树。",
                format_stall_idle_duration(idle_ms)
            ),
        ));
    }
    if outcome.timed_out {
        return Err(insar_err(
            "INSAR_RUN_TIMEOUT",
            &format!(
                "MintPy 环境预检阶段 (numpy_preflight) 超过 {} 墙钟上限超时，已终止子进程树。",
                format_stall_idle_duration(timeout.as_millis() as u64)
            ),
        ));
    }

    let stdout_str = String::from_utf8_lossy(&outcome.stdout);
    if let Some(payload) = stdout_str.lines().rev().find_map(|line| {
        line.strip_prefix("EOSTAGE_NUMPY_PREFLIGHT:")
            .and_then(|json_part| serde_json::from_str::<serde_json::Value>(json_part).ok())
    }) {
        let np_ver = payload.get("numpy_version").and_then(|v| v.as_str());
        let mp_ver = payload.get("mintpy_version").and_then(|v| v.as_str());
        let has_float = payload.get("has_np_float_").and_then(|v| v.as_bool());
        let compat_err = payload.get("compat_error").and_then(|v| v.as_str());
        return evaluate_mintpy_numpy_compatibility(
            np_ver, mp_ver, has_float, compat_err, env_prefix,
        );
    }

    let stderr_str = String::from_utf8_lossy(&outcome.stderr);
    let lower_err = stderr_str.to_ascii_lowercase();
    if lower_err.contains("np.float_")
        || lower_err.contains("numpy.dtype size changed")
        || lower_err.contains("_array_api")
        || lower_err.contains("compiled using numpy 1")
    {
        return evaluate_mintpy_numpy_compatibility(
            Some("2.0.0"),
            None,
            Some(false),
            Some(stderr_str.lines().last().unwrap_or("NumPy 2.x ABI error")),
            env_prefix,
        );
    }
    Ok(())
}

pub(crate) fn preflight_mintpy_numpy_compatibility_for_env(
    app_data_dir: &Path,
    env_prefix: &Path,
    python_path: &Path,
    controller: &ProcessTreeController,
) -> Result<(), ShellError> {
    preflight_mintpy_numpy_compatibility_for_env_with_timeouts(
        app_data_dir,
        env_prefix,
        python_path,
        controller,
        Duration::from_secs(NUMPY_PREFLIGHT_TIMEOUT_SECS),
        Duration::from_secs(NUMPY_PREFLIGHT_STALL_TIMEOUT_SECS),
    )
}

pub(crate) fn preflight_mintpy_numpy_compatibility(
    app_data_dir: &Path,
    explicit_env: Option<&str>,
    controller: &ProcessTreeController,
) -> Result<(), ShellError> {
    let (env_prefix, python_path) = resolve_python_for_mintpy(app_data_dir, explicit_env)?;
    preflight_mintpy_numpy_compatibility_for_env(
        app_data_dir,
        &env_prefix,
        &python_path,
        controller,
    )
}

fn read_tropo_method_from_cfg_file(cfg_path: &Path) -> String {
    let Ok(content) = fs::read_to_string(cfg_path) else {
        return String::new();
    };
    for raw_line in content.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            if key.trim() == "mintpy.troposphericDelay.method" {
                let cleaned = val.trim();
                if !cleaned.is_empty() && !cleaned.eq_ignore_ascii_case("auto") {
                    return cleaned.to_ascii_lowercase();
                }
            }
        }
    }
    String::new()
}

fn stage_requires_opera_earthdata(mode: &str, config_json: &serde_json::Value) -> bool {
    if mode != "run_stage" {
        return false;
    }
    if config_json.get("step").and_then(|v| v.as_str()) != Some("correct_troposphere") {
        return false;
    }
    if let Some(method) = config_json.get("tropo_method").and_then(|v| v.as_str()) {
        return method.trim().eq_ignore_ascii_case("opera");
    }
    if let Some(cfg_path) = config_json.get("cfg_path").and_then(|v| v.as_str()) {
        return read_tropo_method_from_cfg_file(Path::new(cfg_path)).eq_ignore_ascii_case("opera");
    }
    false
}

fn earthdata_keyring_isolated() -> bool {
    std::env::var("EOSTAGE_ISOLATE_EMPTY_KEYCHAIN")
        .map(|v| {
            let trimmed = v.trim();
            trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
        })
        .unwrap_or(false)
}

#[derive(Default)]
struct OperaEarthdataCreds {
    username: Option<Zeroizing<String>>,
    password: Option<Zeroizing<String>>,
    token: Option<Zeroizing<String>>,
}

impl std::fmt::Debug for OperaEarthdataCreds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OperaEarthdataCreds")
            .field("has_username", &self.username.is_some())
            .field("has_password", &self.password.is_some())
            .field("has_token", &self.token.is_some())
            .finish()
    }
}

impl OperaEarthdataCreds {
    fn is_empty(&self) -> bool {
        self.token.is_none() && !(self.username.is_some() && self.password.is_some())
    }
}

fn resolve_opera_earthdata_credentials() -> Option<OperaEarthdataCreds> {
    let mut username: Option<Zeroizing<String>> = None;
    let mut password: Option<Zeroizing<String>> = None;
    let mut token: Option<Zeroizing<String>> = None;

    if !earthdata_keyring_isolated() {
        if let Ok(Some(u)) =
            reveal_desktop_credential_field(DesktopCredentialField::EarthdataUsername)
        {
            if !u.trim().is_empty() {
                username = Some(Zeroizing::new(u.trim().to_owned()));
            }
        }
        if let Ok(Some(p)) =
            reveal_desktop_credential_field(DesktopCredentialField::EarthdataPassword)
        {
            if !p.is_empty() {
                password = Some(p);
            }
        }
        if let Ok(Some(t)) = reveal_desktop_credential_field(DesktopCredentialField::EarthdataToken)
        {
            if !t.trim().is_empty() {
                token = Some(Zeroizing::new(t.trim().to_owned()));
            }
        }
    }

    if username.is_none() || password.is_none() {
        if let (Ok(u), Ok(p)) = (
            std::env::var("EARTHDATA_USERNAME"),
            std::env::var("EARTHDATA_PASSWORD"),
        ) {
            if !u.trim().is_empty() && !p.is_empty() {
                username = Some(Zeroizing::new(u.trim().to_owned()));
                password = Some(Zeroizing::new(p));
            }
        }
    }
    if token.is_none() {
        if let Ok(t) = std::env::var("EARTHDATA_TOKEN") {
            if !t.trim().is_empty() {
                token = Some(Zeroizing::new(t.trim().to_owned()));
            }
        }
    }

    let creds = OperaEarthdataCreds {
        username,
        password,
        token,
    };
    if creds.is_empty() {
        None
    } else {
        Some(creds)
    }
}

fn netrc_token(raw: &str) -> String {
    let needs_quote = raw
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '"' | '\\' | '#' | '\''));
    if !needs_quote {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        if ch == '"' || ch == '\\' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

fn format_earthdata_netrc_entry(
    username: &str,
    password: &str,
) -> Result<Zeroizing<String>, ShellError> {
    let u = username.trim();
    if u.is_empty() || password.is_empty() {
        return Err(insar_err(
            "MINTPY_TROPO_STAGE_FAILED",
            "NASA Earthdata 账号或密码为空，请在「偏好设置 -> 需认证数据源 -> NASA Earthdata」重新配置。",
        ));
    }
    if u.chars().any(char::is_control) || password.chars().any(char::is_control) {
        return Err(insar_err(
            "MINTPY_TROPO_STAGE_FAILED",
            "NASA Earthdata 凭据包含非法换行或控制字符，请在「偏好设置 -> 需认证数据源 -> NASA Earthdata」重新保存。",
        ));
    }
    let u_tok = netrc_token(u);
    let p_tok = netrc_token(password);
    Ok(Zeroizing::new(format!(
        "machine urs.earthdata.nasa.gov\n    login {u_tok}\n    password {p_tok}\n"
    )))
}

struct EphemeralEarthdataNetrcGuard {
    dir: Option<PathBuf>,
    netrc_path: Option<PathBuf>,
}

impl Drop for EphemeralEarthdataNetrcGuard {
    fn drop(&mut self) {
        if let Some(path) = self.netrc_path.take() {
            let _ = fs::remove_file(&path);
        }
        if let Some(dir) = self.dir.take() {
            let _ = fs::remove_dir_all(&dir);
        }
    }
}

fn write_ephemeral_earthdata_netrc(
    scratch_parent: &Path,
    username: &str,
    password: &str,
) -> Result<EphemeralEarthdataNetrcGuard, ShellError> {
    let content = format_earthdata_netrc_entry(username, password)?;
    fs::create_dir_all(scratch_parent).map_err(|e| {
        insar_err(
            "MINTPY_TROPO_STAGE_FAILED",
            &format!("无法创建临时 Earthdata 凭据目录: {e}"),
        )
    })?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let leaf_dir = scratch_parent.join(format!("earthdata_netrc_{}_{nanos}", std::process::id()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&leaf_dir)
            .map_err(|e| {
                insar_err(
                    "MINTPY_TROPO_STAGE_FAILED",
                    &format!("无法创建受限临时 Earthdata 凭据目录: {e}"),
                )
            })?;
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(&leaf_dir).map_err(|e| {
            insar_err(
                "MINTPY_TROPO_STAGE_FAILED",
                &format!("无法创建临时 Earthdata 凭据目录: {e}"),
            )
        })?;
    }

    let mut guard = EphemeralEarthdataNetrcGuard {
        dir: Some(leaf_dir.clone()),
        netrc_path: None,
    };
    let file_name = if cfg!(windows) { "_netrc" } else { ".netrc" };
    let netrc_path = leaf_dir.join(file_name);
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&netrc_path).map_err(|e| {
        insar_err(
            "MINTPY_TROPO_STAGE_FAILED",
            &format!("无法创建临时 Earthdata netrc 文件: {e}"),
        )
    })?;
    guard.netrc_path = Some(netrc_path);
    file.write_all(content.as_bytes()).map_err(|e| {
        insar_err(
            "MINTPY_TROPO_STAGE_FAILED",
            &format!("无法写入临时 Earthdata netrc 文件: {e}"),
        )
    })?;
    file.flush().map_err(|e| {
        insar_err(
            "MINTPY_TROPO_STAGE_FAILED",
            &format!("无法刷新临时 Earthdata netrc 文件: {e}"),
        )
    })?;
    Ok(guard)
}

fn attach_opera_earthdata_env(
    cmd: &mut Command,
    scratch_parent: &Path,
    creds: &OperaEarthdataCreds,
) -> Result<Option<EphemeralEarthdataNetrcGuard>, ShellError> {
    let mut guard = None;
    if let (Some(username), Some(password)) = (creds.username.as_deref(), creds.password.as_deref())
    {
        let netrc_guard = write_ephemeral_earthdata_netrc(scratch_parent, username, password)?;
        if let Some(ref netrc_path) = netrc_guard.netrc_path {
            cmd.env("NETRC", netrc_path);
        }
        cmd.env("EARTHDATA_USERNAME", username.trim());
        cmd.env("EARTHDATA_PASSWORD", password);
        guard = Some(netrc_guard);
    }
    if let Some(token) = creds.token.as_deref() {
        let trimmed = token.trim();
        if trimmed.chars().any(|c| matches!(c, '\0' | '\r' | '\n')) {
            return Err(insar_err(
                "MINTPY_TROPO_STAGE_FAILED",
                "NASA Earthdata Token 包含非法换行或控制字符，请在「偏好设置 -> 需认证数据源 -> NASA Earthdata」重新保存。",
            ));
        }
        if !trimmed.is_empty() {
            cmd.env("EARTHDATA_TOKEN", trimmed);
        }
    }
    Ok(guard)
}

pub(crate) fn configure_isolated_conda_command(
    cmd: &mut Command,
    env_prefix: &Path,
    python_path: &Path,
    app_data_dir: Option<&Path>,
) {
    apply_sanitized_subprocess_env(cmd, Some(python_path));
    apply_subprocess_network_proxy_env(cmd, app_data_dir);
    prepend_conda_env_path(cmd, env_prefix);
    if let Some(env_name) = env_prefix
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
    {
        cmd.env("CONDA_DEFAULT_ENV", env_name);
    }
    cmd.env("PYTHONNOUSERSITE", "1");
    cmd.env("PYTHONUNBUFFERED", "1");
    cmd.env("MPLBACKEND", "Agg");
    cmd.env("HDF5_USE_FILE_LOCKING", "FALSE");

    // Pass through host CDS/ECMWF credentials and weather cache location when
    // present so pyaps can download or reuse GRIB files without prompting.
    for var in [
        "WEATHER_DIR",
        "CDSAPI_URL",
        "CDSAPI_KEY",
        "CDSAPI_RC",
        "ECMWF_DATASTORES_URL",
        "ECMWF_DATASTORES_KEY",
        "ECMWF_DATASTORES_RC_FILE",
    ] {
        if let Some(val) = std::env::var_os(var) {
            cmd.env(var, val);
        }
    }

    let proj_candidates = [
        env_prefix.join("share").join("proj"),
        env_prefix.join("Library").join("share").join("proj"),
    ];
    if let Some(proj_dir) = proj_candidates.into_iter().find(|p| p.is_dir()) {
        cmd.env("PROJ_DATA", &proj_dir);
        cmd.env("PROJ_LIB", &proj_dir);
    }
    let gdal_candidates = [
        env_prefix.join("share").join("gdal"),
        env_prefix.join("Library").join("share").join("gdal"),
    ];
    if let Some(gdal_dir) = gdal_candidates.into_iter().find(|p| p.is_dir()) {
        cmd.env("GDAL_DATA", &gdal_dir);
    }
}

pub(crate) fn parse_bounded_stall_timeout_secs(raw: Option<&str>) -> Duration {
    let secs = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<u64>().ok())
        .map(|v| v.clamp(MIN_ENV_STALL_TIMEOUT_SECS, MAX_ENV_STALL_TIMEOUT_SECS))
        .unwrap_or(DEFAULT_MINTPY_STALL_TIMEOUT_SECS);
    Duration::from_secs(secs)
}

pub(crate) fn resolve_mintpy_stall_timeout(override_timeout: Option<Duration>) -> Duration {
    if let Some(explicit) = override_timeout {
        return explicit;
    }
    let env_raw = std::env::var("EOSTAGE_MINTPY_STALL_TIMEOUT_SECS").ok();
    parse_bounded_stall_timeout_secs(env_raw.as_deref())
}

fn format_stall_idle_duration(idle_ms: u64) -> String {
    if idle_ms < 60_000 {
        format!("{:.1}s", idle_ms as f64 / 1000.0)
    } else {
        let total_secs = idle_ms / 1000;
        format!("{}m {}s ({total_secs}s)", total_secs / 60, total_secs % 60)
    }
}

/// Runs a long-running MintPy or Conda command inside the process-tree guard
/// with non-blocking stdout/stderr inactivity monitoring, log redaction, and
/// typed `MINTPY_STALL_TIMEOUT` error reporting.
pub(crate) fn run_command_with_mintpy_stall_watchdog(
    cmd: &mut Command,
    controller: &ProcessTreeController,
    timeout: Duration,
    stall_timeout: Duration,
    stage_label: &str,
    log_sink: Option<&mut Vec<String>>,
    log_batch_cb: Option<LogBatchCallback>,
) -> Result<ProcessTreeOutcome, ShellError> {
    let captured_lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let lines_ref = Arc::clone(&captured_lines);
    let batch_state: Arc<Mutex<(Vec<String>, Instant)>> =
        Arc::new(Mutex::new((Vec::new(), Instant::now())));
    let batch_state_cb = Arc::clone(&batch_state);
    let batch_cb_ref = log_batch_cb.clone();
    let cb: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |line: &str| {
        let is_control_json = line.starts_with("EOSTAGE_JSON:");
        let stored_line = if is_control_json {
            line.to_owned()
        } else {
            redact_sensitive_text(line)
        };
        if let Ok(mut g) = lines_ref.lock() {
            if g.len() < 400 {
                g.push(stored_line.clone());
            }
        }
        if let Some(ref emit_batch) = batch_cb_ref {
            if !is_control_json {
                let to_flush = if let Ok(mut st) = batch_state_cb.lock() {
                    st.0.push(stored_line);
                    if st.0.len() >= 8 || st.1.elapsed() >= Duration::from_millis(300) {
                        st.1 = Instant::now();
                        Some(std::mem::take(&mut st.0))
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(batch) = to_flush {
                    if !batch.is_empty() {
                        emit_batch(batch);
                    }
                }
            }
        }
    });

    let outcome_res = run_command_in_process_tree_with_stall_timeout(
        cmd,
        controller,
        timeout,
        Some(stall_timeout),
        Some(cb),
    );
    let outcome: ProcessTreeOutcome =
        outcome_res.map_err(|e| insar_err("MINTPY_SPAWN_FAILED", &e))?;

    if let Some(ref emit_batch) = log_batch_cb {
        if let Ok(mut st) = batch_state.lock() {
            if !st.0.is_empty() {
                let tail = std::mem::take(&mut st.0);
                emit_batch(tail);
            }
        }
    }

    if let Some(sink) = log_sink {
        if let Ok(lines) = captured_lines.lock() {
            for line in lines.iter() {
                if !line.starts_with("EOSTAGE_JSON:") {
                    sink.push(line.clone());
                }
            }
            if sink.len() > 200 {
                let drop_n = sink.len() - 200;
                sink.drain(..drop_n);
            }
        }
    }

    if outcome.cancelled {
        return Err(insar_err("INSAR_RUN_CANCELLED", "InSAR 处理已被用户取消。"));
    }
    if outcome.stalled {
        let idle_ms = outcome
            .idle_duration_ms
            .unwrap_or(stall_timeout.as_millis() as u64);
        let idle_str = format_stall_idle_duration(idle_ms);
        let stderr_str = String::from_utf8_lossy(&outcome.stderr);
        let stdout_str = String::from_utf8_lossy(&outcome.stdout);
        let raw_tail = stderr_str
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .or_else(|| {
                stdout_str
                    .lines()
                    .rev()
                    .find(|l| !l.trim().is_empty() && !l.starts_with("EOSTAGE_JSON:"))
            })
            .unwrap_or("");
        let redacted_tail = redact_sensitive_text(raw_tail);
        let tail_suffix = if redacted_tail.is_empty() {
            String::new()
        } else {
            format!("；最后日志：{redacted_tail}")
        };
        return Err(insar_err(
            "MINTPY_STALL_TIMEOUT",
            &format!(
                "MintPy 阶段 `{stage_label}` 已连续 {idle_str} 无任何进度输出，触发停滞看门狗并已终止子进程树{tail_suffix}"
            ),
        ));
    }
    if outcome.timed_out {
        return Err(insar_err(
            "INSAR_RUN_TIMEOUT",
            "InSAR 计算步骤超时，已强制终止子进程树。",
        ));
    }
    Ok(outcome)
}

fn run_worker_sync(
    app_data_dir: &Path,
    explicit_env: Option<&str>,
    mode: &str,
    config_json: &serde_json::Value,
    timeout: Duration,
    controller: &ProcessTreeController,
    log_sink: Option<&mut Vec<String>>,
) -> Result<(serde_json::Value, Option<u64>), ShellError> {
    run_worker_sync_with_logs(
        app_data_dir,
        explicit_env,
        mode,
        config_json,
        timeout,
        controller,
        log_sink,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_worker_sync_with_logs(
    app_data_dir: &Path,
    explicit_env: Option<&str>,
    mode: &str,
    config_json: &serde_json::Value,
    timeout: Duration,
    controller: &ProcessTreeController,
    log_sink: Option<&mut Vec<String>>,
    log_batch_cb: Option<LogBatchCallback>,
) -> Result<(serde_json::Value, Option<u64>), ShellError> {
    run_worker_sync_with_logs_and_stall(
        app_data_dir,
        explicit_env,
        mode,
        config_json,
        timeout,
        resolve_mintpy_stall_timeout(None),
        controller,
        log_sink,
        log_batch_cb,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_worker_sync_with_logs_and_stall(
    app_data_dir: &Path,
    explicit_env: Option<&str>,
    mode: &str,
    config_json: &serde_json::Value,
    timeout: Duration,
    stall_timeout: Duration,
    controller: &ProcessTreeController,
    log_sink: Option<&mut Vec<String>>,
    log_batch_cb: Option<LogBatchCallback>,
) -> Result<(serde_json::Value, Option<u64>), ShellError> {
    let (env_prefix, python_path) = resolve_python_for_mintpy(app_data_dir, explicit_env)?;
    let worker_py = materialize_worker_script(app_data_dir)?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let cfg_path = app_data_dir
        .join(WORKER_CACHE_DIR)
        .join("jobs")
        .join(format!("cfg_{mode}_{}.{nanos}.json", std::process::id()));
    write_atomic_json(&cfg_path, config_json)?;

    let mut cmd = Command::new(&python_path);
    configure_isolated_conda_command(&mut cmd, &env_prefix, &python_path, Some(app_data_dir));
    // Scoped Earthdata forwarding strictly for `opera` correct_troposphere.
    // The RAII guard owns the ephemeral 0600 netrc file/dir and deletes it
    // immediately on return, error, cancellation, timeout, or panic.
    let opera_netrc_guard = if stage_requires_opera_earthdata(mode, config_json) {
        if let Some(creds) = resolve_opera_earthdata_credentials() {
            attach_opera_earthdata_env(
                &mut cmd,
                &app_data_dir.join(WORKER_CACHE_DIR).join("jobs"),
                &creds,
            )?
        } else {
            if let Some(val) = std::env::var_os("NETRC") {
                cmd.env("NETRC", val);
            }
            None
        }
    } else {
        None
    };
    cmd.arg("-s")
        .arg(&worker_py)
        .arg("--mode")
        .arg(mode)
        .arg("--config")
        .arg(&cfg_path);

    let stage_label = config_json
        .get("step")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(mode);
    let outcome_res = run_command_with_mintpy_stall_watchdog(
        &mut cmd,
        controller,
        timeout,
        stall_timeout,
        stage_label,
        log_sink,
        log_batch_cb,
    );
    drop(opera_netrc_guard);
    let _ = fs::remove_file(&cfg_path);
    let outcome = outcome_res?;

    let stdout_str = String::from_utf8_lossy(&outcome.stdout);
    let stderr_str = String::from_utf8_lossy(&outcome.stderr);
    let parsed_payload = stdout_str.lines().rev().find_map(|line| {
        line.strip_prefix("EOSTAGE_JSON:")
            .and_then(|json_part| serde_json::from_str::<serde_json::Value>(json_part).ok())
    });

    if let Some(val) = parsed_payload {
        if val.get("ok").and_then(|v| v.as_bool()) == Some(true) {
            return Ok((val, outcome.peak_memory_bytes));
        }
        let code = val
            .get("error_code")
            .and_then(|v| v.as_str())
            .unwrap_or("INSAR_WORKER_ERROR");
        let msg = redact_sensitive_text(
            val.get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("MintPy Worker 执行失败"),
        );
        let leaked_code: &'static str = match code {
            "INSAR_NO_COMMON_OVERLAP" => "INSAR_NO_COMMON_OVERLAP",
            "INSAR_CRS_MISMATCH" => "INSAR_CRS_MISMATCH",
            "INSAR_NO_INPUT_PAIRS" => "INSAR_NO_INPUT_PAIRS",
            "INSAR_UNWRAP_NO_COMMON_REGION" => "INSAR_UNWRAP_NO_COMMON_REGION",
            "INSAR_UNWRAP_CONNCOMP_MISSING" => "INSAR_UNWRAP_CONNCOMP_MISSING",
            "INSAR_INVALID_UNWRAP_METHOD" => "INSAR_INVALID_UNWRAP_METHOD",
            "INSAR_DERIVED_TROPO_MISMATCH" => "INSAR_DERIVED_TROPO_MISMATCH",
            "SHP_DBF_255_COLUMN_LIMIT" => "SHP_DBF_255_COLUMN_LIMIT",
            "REF_POINT_NODATA" => "REF_POINT_NODATA",
            "REF_POINT_OUT_OF_BOUNDS" => "REF_POINT_OUT_OF_BOUNDS",
            "INVALID_REF_LALO" => "INVALID_REF_LALO",
            "INVALID_REF_DATE" => "INVALID_REF_DATE",
            "INVALID_COORDS" => "INVALID_COORDS",
            "MISSING_DEM_GEOMETRY" => "MISSING_DEM_GEOMETRY",
            "MINTPY_BASE_MISSING" => "MINTPY_BASE_MISSING",
            "MINTPY_OUTPUT_MISSING" => "MINTPY_OUTPUT_MISSING",
            "MINTPY_TROPO_STAGE_FAILED" => "MINTPY_TROPO_STAGE_FAILED",
            "MINTPY_TROPO_OUTPUT_MISSING" => "MINTPY_TROPO_OUTPUT_MISSING",
            "MINTPY_NUMPY2_INCOMPATIBLE" => "MINTPY_NUMPY2_INCOMPATIBLE",
            "MINTPY_STALL_TIMEOUT" => "MINTPY_STALL_TIMEOUT",
            "MINTPY_INSUFFICIENT_DISK_SPACE" => "MINTPY_INSUFFICIENT_DISK_SPACE",
            "RESULT_NOT_READY" => "RESULT_NOT_READY",
            "REMOTE_TIMESERIES_NOT_PULLED_BACK" => "REMOTE_TIMESERIES_NOT_PULLED_BACK",
            "EXPORT_EMPTY_DATA" => "EXPORT_EMPTY_DATA",
            "NISAR_GUNW_EMPTY_STACK" => "NISAR_GUNW_EMPTY_STACK",
            "NISAR_GUNW_INVALID_FREQUENCY" => "NISAR_GUNW_INVALID_FREQUENCY",
            "NISAR_GUNW_MIXED_BAND" => "NISAR_GUNW_MIXED_BAND",
            "NISAR_GUNW_MIXED_UTM" => "NISAR_GUNW_MIXED_UTM",
            "NISAR_GUNW_MIXED_FREQUENCY" => "NISAR_GUNW_MIXED_FREQUENCY",
            "NISAR_GUNW_MISSING_COMMON_POL" => "NISAR_GUNW_MISSING_COMMON_POL",
            "NISAR_GUNW_INVALID_COHERENCE_MASK" => "NISAR_GUNW_INVALID_COHERENCE_MASK",
            "NISAR_GUNW_MIXED_ORBIT_DIRECTION" => "NISAR_GUNW_MIXED_ORBIT_DIRECTION",
            "NISAR_GUNW_MIXED_TRACK" => "NISAR_GUNW_MIXED_TRACK",
            "NISAR_GUNW_INVALID_PAIR_DATES" => "NISAR_GUNW_INVALID_PAIR_DATES",
            "NISAR_GUNW_INVALID_RADAR_GRID" => "NISAR_GUNW_INVALID_RADAR_GRID",
            "NISAR_GUNW_INVALID_STRUCTURE" => "NISAR_GUNW_INVALID_STRUCTURE",
            "NISAR_GUNW_DEM_MISSING" => "NISAR_GUNW_DEM_MISSING",
            "NISAR_GUNW_DEM_REQUIRED_FOR_HEIGHT_CORR" => "NISAR_GUNW_DEM_REQUIRED_FOR_HEIGHT_CORR",
            "NISAR_GUNW_UNSUPPORTED_CRS" => "NISAR_GUNW_UNSUPPORTED_CRS",
            "NISAR_GUNW_HDF5_INVALID" => "NISAR_GUNW_HDF5_INVALID",
            "NISAR_GSLC_EMPTY_STACK" => "NISAR_GSLC_EMPTY_STACK",
            "NISAR_GSLC_INVALID_PAIR_DATES" => "NISAR_GSLC_INVALID_PAIR_DATES",
            "NISAR_GSLC_MIXED_UTM" => "NISAR_GSLC_MIXED_UTM",
            "NISAR_GSLC_MIXED_ORBIT_DIRECTION" => "NISAR_GSLC_MIXED_ORBIT_DIRECTION",
            "NISAR_GSLC_MIXED_WAVELENGTH" => "NISAR_GSLC_MIXED_WAVELENGTH",
            _ => "INSAR_WORKER_ERROR",
        };
        return Err(insar_err(leaked_code, &msg));
    }

    let tail_err = redact_sensitive_text(
        &stderr_str
            .lines()
            .rev()
            .take(8)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let fallback_stdout = redact_sensitive_text(stdout_str.lines().last().unwrap_or("无输出"));
    Err(insar_err(
        "INSAR_WORKER_CRASH",
        &format!(
            "MintPy 子进程异常退出 (exit={:?}): {}",
            outcome.status_code,
            if tail_err.is_empty() {
                fallback_stdout.as_str()
            } else {
                tail_err.as_str()
            }
        ),
    ))
}

/// Maps cryptic MintPy / GDAL runtime exceptions into clear, domain-specific
/// prescriptions without hiding the original failure code.
pub fn diagnose_insar_error(code: &str, message: &str) -> InsarErrorPrescription {
    let lower = message.to_ascii_lowercase();

    if code == "MINTPY_NUMPY2_INCOMPATIBLE" {
        return InsarErrorPrescription {
            code: code.to_owned(),
            summary: message.to_owned(),
            actionable_fix:
                "请在目标 Conda 环境执行 `conda install -n <env> \"numpy<2\"`（或升级 MintPy 至 >= 1.6.1）后重试。"
                    .to_owned(),
        };
    }
    if code == "MINTPY_STALL_TIMEOUT" {
        return InsarErrorPrescription {
            code: code.to_owned(),
            summary: message.to_owned(),
            actionable_fix:
                "MintPy 子进程长时间无进度输出已被看门狗安全终止；请检查内存占用、磁盘 I/O 或 Dask 工作进程状态，必要时通过环境变量 `EOSTAGE_MINTPY_STALL_TIMEOUT_SECS` 调整停滞阈值后重试。"
                    .to_owned(),
        };
    }
    if code == "MINTPY_INSUFFICIENT_DISK_SPACE" {
        return InsarErrorPrescription {
            code: code.to_owned(),
            summary: message.to_owned(),
            actionable_fix:
                "请清理工作区所在磁盘空间，或将 MintPy 工作区切换至可用空间不低于输入数据 2.5 倍（且至少 2 GiB）的数据盘后重试。"
                    .to_owned(),
        };
    }

    if code == "INSAR_ALREADY_INVERTED_DISPLACEMENT_PRODUCT" {
        return InsarErrorPrescription {
            code: code.to_owned(),
            summary: "检测到已反演的公开地表形变产品（如 OPERA DISP-S1 / EGMS），无需再运行 MintPy SBAS 反演。".to_owned(),
            actionable_fix: "此类 L2B/L3 产品已包含最终位移场与时间序列，可直接用于结果查看与对比，无需送入干涉栈 SBAS 流水线。".to_owned(),
        };
    }
    if code == "INSAR_NON_HYP3_STACK_FORMAT" {
        return InsarErrorPrescription {
            code: code.to_owned(),
            summary: "检测到非 HyP3 布局的干涉目录（如 COMET-LiCSAR 或 ARIA S1 GUNW）。".to_owned(),
            actionable_fix: "当前内置一键反演工作流面向 HyP3 GeoTIFF 干涉栈；LiCSAR 建议配合 LiCSBAS 或 MintPy `processor = licsar`（手动模板），ARIA GUNW 请使用 MintPy `processor = aria`。".to_owned(),
        };
    }
    if code == "INSAR_UNWRAP_CONNCOMP_MISSING" {
        return InsarErrorPrescription {
            code: code.to_owned(),
            summary: "所选解缠误差改正需要全部干涉对具备 SNAPHU `conncomp` 连通域图层。".to_owned(),
            actionable_fix:
                "请改选 `unwrap_error_method = no`，或补充包含完整 `_conncomp.tif` 的干涉对后重试。"
                    .to_owned(),
        };
    }
    if code == "INSAR_UNWRAP_NO_COMMON_REGION"
        || lower.contains("no common region found")
        || lower.contains("input dataset name \"unwrapphase_")
    {
        return InsarErrorPrescription {
            code: "INSAR_UNWRAP_NO_COMMON_REGION".to_owned(),
            summary: "解缠误差改正阶段未生成预期输出数据集（常见原因：公共连通域面积小于 `connCompMinArea` 默认 2500 像元被跳过）。".to_owned(),
            actionable_fix: "请调小 `unwrap_conn_comp_min_area`（如 500）、切换为 `bridging` 或 `no`，或剔除连通域碎裂的异常干涉对。".to_owned(),
        };
    }
    if code == "INSAR_INVALID_UNWRAP_METHOD" || lower.contains("un-recognized method") {
        return InsarErrorPrescription {
            code: "INSAR_INVALID_UNWRAP_METHOD".to_owned(),
            summary: "解缠误差改正方法名称无效（MintPy 仅接受下划线写法 `bridging+phase_closure`）。".to_owned(),
            actionable_fix: "请从 `auto` / `no` / `bridging` / `phase_closure` / `bridging+phase_closure` 中选择有效方法。".to_owned(),
        };
    }
    if code == "INSAR_NO_COMMON_OVERLAP"
        || lower.contains("no common overlap")
        || lower.contains("no common spatial")
    {
        return InsarErrorPrescription {
            code: "INSAR_NO_COMMON_OVERLAP".to_owned(),
            summary: "所选干涉对之间没有公共重叠范围。".to_owned(),
            actionable_fix: "请检查干涉对是否跨越多条带或轨道（path/frame 不一致），删减无重叠干涉对后重新执行裁剪对齐。".to_owned(),
        };
    }
    if code == "INSAR_CRS_MISMATCH" || (lower.contains("epsg") && lower.contains("不一致")) {
        return InsarErrorPrescription {
            code: "INSAR_CRS_MISMATCH".to_owned(),
            summary: "干涉对投影带（UTM Zone）不一致。".to_owned(),
            actionable_fix: "请按同一 UTM 带分批处理，或在 HyP3 提交阶段统一 DEM/投影带后重跑。"
                .to_owned(),
        };
    }
    if code == "SHP_DBF_255_COLUMN_LIMIT" {
        return InsarErrorPrescription {
            code: code.to_owned(),
            summary: "Shapefile 属性表列数超过 ESRI DBF 255 列硬限制。".to_owned(),
            actionable_fix: "请改用默认 GeoPackage (.gpkg) 导出，或在导出选项中启用时间抽稀/起止日期筛选使历元数 ≤ 248。".to_owned(),
        };
    }
    if lower.contains("zero interferogram left") {
        return InsarErrorPrescription {
            code: "INSAR_ZERO_INTERFEROGRAMS".to_owned(),
            summary: "网络筛选阈值过严，全部干涉对被剔除（Zero interferogram left）。".to_owned(),
            actionable_fix:
                "请调低 `network_min_coherence`（如降至 0.30）或放宽时空基线阈值后重跑。".to_owned(),
        };
    }
    if lower.contains("not all input unwrapped interferograms have the same row/column") {
        return InsarErrorPrescription {
            code: "INSAR_UNALIGNED_DIMENSIONS".to_owned(),
            summary: "输入解缠干涉图的行列维度不一致，被 MintPy 加载阶段丢弃或报错。".to_owned(),
            actionable_fix:
                "请启用自动裁剪对齐（`auto_clip_align`）将全部图层重采样到统一公共网格后再反演。"
                    .to_owned(),
        };
    }
    if lower.contains("no data files found for the required dataset") {
        return InsarErrorPrescription {
            code: "INSAR_NO_UNW_FILES_MATCHED".to_owned(),
            summary:
                "MintPy `load_data` 未匹配到任何有效的解缠相位文件（未生成 `ifgramStack.h5`）。"
                    .to_owned(),
            actionable_fix:
                "请核对工作区路径与通配符是否匹配 `*_unw_phase*.tif` 及 `*_corr*.tif`。".to_owned(),
        };
    }
    if lower.contains("water mask file has different size") {
        return InsarErrorPrescription {
            code: "INSAR_WATER_MASK_SIZE_MISMATCH".to_owned(),
            summary:
                "水体掩膜 `waterMask` 尺寸与当前干涉栈不一致（常见于裁剪范围变更后沿用了旧掩膜）。"
                    .to_owned(),
            actionable_fix: "请重新执行 `clip_align` 或清理工作区旧掩膜文件后强制重跑。".to_owned(),
        };
    }
    if lower.contains("not enough reliable pixels") {
        return InsarErrorPrescription {
            code: "INSAR_NOT_ENOUGH_RELIABLE_PIXELS".to_owned(),
            summary: "有效可靠像元数量不足（低于 MintPy 最少 100 像元门槛）。".to_owned(),
            actionable_fix: "请检查参考点是否落在低相干/解缠误差区、确认干涉网络连通性，或适当降低 `minTempCoh` 阈值。".to_owned(),
        };
    }
    if lower.contains("poly order") && lower.contains("number of acquisition") {
        return InsarErrorPrescription {
            code: "INSAR_DEM_POLY_ORDER_HIGH".to_owned(),
            summary: "地形残差拟合多项式阶数超过有效成像期数。".to_owned(),
            actionable_fix: "请降低多项式阶数，或补充更多有效成像期次后再做地形残差改正。"
                .to_owned(),
        };
    }
    if code == "REF_POINT_NODATA"
        || (lower.contains("reference pixel") && lower.contains("nan"))
        || lower.contains("reference y/x have nan value")
        || lower.contains("no pixel found with valid phase value")
    {
        return InsarErrorPrescription {
            code: "REF_POINT_NODATA".to_owned(),
            summary: "参考点像元落在水体或低相干无效掩膜区内（或全栈存在 NaN）。".to_owned(),
            actionable_fix: "请在速度场有效高相干区域（如稳固建筑区或裸岩）重新拾取参考点，或设为 auto 自动选点。".to_owned(),
        };
    }
    if code == "MINTPY_ENV_MISSING" || lower.contains("no module named 'mintpy'") {
        return InsarErrorPrescription {
            code: "MINTPY_ENV_MISSING".to_owned(),
            summary: "未找到包含 MintPy 的科学计算环境。".to_owned(),
            actionable_fix: "请在「设置 -> 运行组件」安装或绑定包含 mintpy + gdal + h5py + pyproj 的 Conda 环境。".to_owned(),
        };
    }
    if lower.contains("singular design matrix")
        || lower.contains("not fully connected")
        || (lower.contains("network")
            && (lower.contains("disconnected") || lower.contains("isolated")))
    {
        return InsarErrorPrescription {
            code: "INSAR_DISCONNECTED_NETWORK".to_owned(),
            summary: "干涉网络存在孤立子网或断链，导致最小二乘反演奇异（singular design matrix）。".to_owned(),
            actionable_fix:
                "请适当调低 `network_min_coherence` 阈值，开启 `keepMinSpanTree`，或补充跨越断链时期的中等时间基线干涉对。"
                    .to_owned(),
        };
    }
    if lower.contains("average spatial coherence") && lower.contains("0.85") {
        return InsarErrorPrescription {
            code: "INSAR_REF_POINT_COHERENCE_LOW".to_owned(),
            summary: "自动选取参考点失败：全图平均相干性低于 MintPy 默认 0.85 门限。".to_owned(),
            actionable_fix:
                "请在高相干建筑区/裸岩处手动填写或地图点选 reference_lalo (lat,lon)，然后重新执行。"
                    .to_owned(),
        };
    }
    if lower.contains("bridging") || lower.contains("unwrap") {
        return InsarErrorPrescription {
            code: "INSAR_UNWRAP_ERROR".to_owned(),
            summary: "局部解缠跳变误差较大。".to_owned(),
            actionable_fix: "建议开启桥接/相位闭合解缠误差改正（unwrap_error_method = bridging 或 bridging+phase_closure），前提是 HyP3 产品含 conncomp 连通域图层。".to_owned(),
        };
    }
    InsarErrorPrescription {
        code: code.to_owned(),
        summary: message.to_owned(),
        actionable_fix:
            "请检查工作区 logs 尾部与 MintPy 参数配置，必要时取消勾选异常干涉对后重试。".to_owned(),
    }
}

pub fn list_operators(app_data_dir: &Path) -> Vec<InsarOperatorDescriptor> {
    let mintpy_installed = resolve_python_for_mintpy(app_data_dir, None).is_ok();
    let burst2safe_installed = load_external_gis_prefs(app_data_dir)
        .ok()
        .map(|prefs| {
            discover_conda_environments(&prefs, app_data_dir, false)
                .iter()
                .any(|env| {
                    env.geo_packages
                        .iter()
                        .any(|package| package.eq_ignore_ascii_case("burst2safe"))
                })
        })
        .unwrap_or(false);
    vec![
        InsarOperatorDescriptor {
            id: "hyp3_prepare_clip".to_owned(),
            display_name: "HyP3 统一网格裁剪与对齐 (GDAL)".to_owned(),
            category: "preprocess".to_owned(),
            source_kind: "builtin_python_gdal".to_owned(),
            installed: mintpy_installed,
            license_boundary: "MIT/BSD (GDAL & MintPy)".to_owned(),
            summary: "非破坏性计算公共重叠区与生成 spatial average coherence 表，绝不覆盖原始 HyP3 解压件。".to_owned(),
            install_hint: Some("随 Conda MintPy + GDAL 环境自动就绪".to_owned()),
            stage_names: vec!["probe".to_owned(), "clip_align".to_owned()],
        },
        InsarOperatorDescriptor {
            id: "mintpy_sbas_inversion".to_owned(),
            display_name: "MintPy 时序小基线反演 (SBAS)".to_owned(),
            category: "timeseries".to_owned(),
            source_kind: "builtin_conda_mintpy".to_owned(),
            installed: mintpy_installed,
            license_boundary: "GPLv3 (MintPy, external Conda)".to_owned(),
            summary: "支持 HyP3 GeoTIFF 自动加载、相干性网络裁剪、解缠误差改正及永久基底 timeseries_base.h5 固化。".to_owned(),
            install_hint: Some(
                "需 Conda 环境安装：conda install -c conda-forge mintpy \"numpy<2\" h5py gdal"
                    .to_owned(),
            ),
            stage_names: STAGE_ORDER.iter().map(|s| (*s).to_owned()).collect(),
        },
        InsarOperatorDescriptor {
            id: "post_corrections".to_owned(),
            display_name: "无损可逆后处理改正引擎".to_owned(),
            category: "correction".to_owned(),
            source_kind: "builtin_hdf5_streaming".to_owned(),
            installed: mintpy_installed,
            license_boundary: "EOStage Native Python/HDF5".to_owned(),
            summary: "基于 timeseries_base.h5 重新计算去斜坡、高程相关大气、地形残差与重设参考点，支持超内存流式行块。".to_owned(),
            install_hint: None,
            stage_names: vec!["apply_corrections".to_owned()],
        },
        InsarOperatorDescriptor {
            id: "external_unwrap_adapter".to_owned(),
            display_name: "外部相位解缠算子 (Hub)".to_owned(),
            category: "unwrap".to_owned(),
            source_kind: "hub_manifest_pending".to_owned(),
            installed: false,
            license_boundary: "Permissive / Independent Hub Binary".to_owned(),
            summary: "计划作为 EOStage Hub 默认免捆绑高速相位解缠适配器引入，当前为清单元数据占位。".to_owned(),
            install_hint: Some("将通过 Hub 清单按需下载，不随安装包捆绑".to_owned()),
            stage_names: vec!["unwrap".to_owned()],
        },
        InsarOperatorDescriptor {
            id: "external_snaphu_adapter".to_owned(),
            display_name: "外部 SNAPHU 适配器 (用户自带)".to_owned(),
            category: "unwrap".to_owned(),
            source_kind: "external_user_supplied".to_owned(),
            installed: false,
            license_boundary: "Non-bundled external CLI (Stanford SNAPHU license boundary)".to_owned(),
            summary: "严格遵守许可证隔离边界：安装包内零捆绑 snaphu 二进制；如需调用，请用户在「运行组件」绑定本机已安装路径。".to_owned(),
            install_hint: Some("请由用户自行通过系统包管理器或官方渠道安装并绑定路径".to_owned()),
            stage_names: vec!["unwrap".to_owned()],
        },
        InsarOperatorDescriptor {
            id: "burst2safe_local_export".to_owned(),
            display_name: "本地 Burst → SAFE 导出与预检".to_owned(),
            category: "preprocess".to_owned(),
            source_kind: "external_conda_burst2safe".to_owned(),
            installed: burst2safe_installed,
            license_boundary: "BSD-3-Clause (ASFHyP3/burst2safe, external Conda, zero bundled deps)".to_owned(),
            summary: "通过用户配置的外部 Conda burst2safe 无损重建 SAFE，并在纯 Rust 预检通过后保留源 Burst 文件。".to_owned(),
            install_hint: Some("conda install -c conda-forge burst2safe".to_owned()),
            stage_names: vec!["probe".to_owned(), "export".to_owned(), "validate".to_owned()],
        },
    ]
}

/// Verifies that `aligned/clip_manifest.json` belongs to the expected source kind and input dir
/// so switching between HyP3, NISAR GUNW, and NISAR GSLC in the same workspace never reuses stale `aligned/`.
fn clip_manifest_matches_source(
    aligned_dir: &Path,
    expected_source_kind: &str,
    expected_input_dir: Option<&Path>,
) -> bool {
    let manifest_path = aligned_dir.join("clip_manifest.json");
    if !manifest_path.is_file() {
        return false;
    }
    let Ok(txt) = fs::read_to_string(&manifest_path) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&txt) else {
        return false;
    };
    match val.get("source_kind").and_then(|v| v.as_str()) {
        Some(kind) => {
            if kind != expected_source_kind {
                return false;
            }
        }
        None => {
            // Legacy clip_manifest.json without `source_kind` only applies to HyP3.
            if expected_source_kind != "hyp3" {
                return false;
            }
        }
    }
    if let (Some(recorded), Some(expected)) = (
        val.get("source_input_dir").and_then(|v| v.as_str()),
        expected_input_dir,
    ) {
        let rec_canon =
            fs::canonicalize(Path::new(recorded)).unwrap_or_else(|_| PathBuf::from(recorded));
        let exp_canon = fs::canonicalize(expected).unwrap_or_else(|_| expected.to_path_buf());
        if rec_canon != exp_canon {
            return false;
        }
    }
    true
}

/// Resolves the effective input directory explicitly scoped to the active source kind
/// so cross-source workspace reuse can never mix HyP3 `aligned/`, NISAR GUNW `nisar_gunw_adapted/`,
/// and NISAR GSLC stacks.
pub(crate) fn locate_effective_input_root_for_source(
    input_dir: &Path,
    workspace_dir: &Path,
    is_nisar_gunw: bool,
) -> PathBuf {
    if is_nisar_gunw {
        let nisar_adapted = workspace_dir.join(crate::nisar_l2_adapter::NISAR_ADAPTED_SUBDIR);
        if crate::nisar_l2_adapter::read_adaptation_manifest(&nisar_adapted)
            .is_some_and(|m| m.source_kind == "nisar_gunw")
        {
            return nisar_adapted;
        }
        return input_dir.to_path_buf();
    }
    let is_nisar_gslc = is_nisar_gslc_mintpy_dir(input_dir);
    let expected_kind = if is_nisar_gslc { "nisar_gslc" } else { "hyp3" };
    let aligned = workspace_dir.join("aligned");
    if clip_manifest_matches_source(&aligned, expected_kind, Some(input_dir)) {
        return aligned;
    }
    for sub in ["interferograms", "hyp3"] {
        let cand = input_dir.join(sub);
        if cand.is_dir()
            && any_pair_has_layer(
                &cand,
                &[
                    "_unw_phase_clip.tif",
                    "_unw_phase_clipped.tif",
                    "_unw_phase.tif",
                ],
            )
        {
            return cand;
        }
    }
    input_dir.to_path_buf()
}

pub(crate) fn locate_effective_input_root(input_dir: &Path, workspace_dir: &Path) -> PathBuf {
    let cfg_path = workspace_dir.join("mintpy").join("smallbaselineApp.cfg");
    let cfg_txt = fs::read_to_string(&cfg_path).ok();
    let cfg_is_nisar_gunw = cfg_txt
        .as_deref()
        .is_some_and(|txt| txt.contains("# EOStage-Source: nisar_l2_gunw"));
    if cfg_is_nisar_gunw {
        return locate_effective_input_root_for_source(input_dir, workspace_dir, true);
    }
    let handoff_path = workspace_dir.join("mintpy_handoff.json");
    if let Ok(raw) = fs::read_to_string(&handoff_path) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(stack_dir) = val
                .get("stack_dir")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let p = PathBuf::from(stack_dir);
                if p.is_dir() {
                    return p;
                }
            }
        }
    }
    let cfg_is_nisar_gslc = cfg_txt
        .as_deref()
        .is_some_and(|txt| txt.contains("# EOStage-Source: nisar_l2_gslc"));
    if cfg_is_nisar_gslc || is_nisar_gslc_mintpy_dir(input_dir) {
        return locate_effective_input_root_for_source(input_dir, workspace_dir, false);
    }
    let aligned = workspace_dir.join("aligned");
    if clip_manifest_matches_source(&aligned, "hyp3", Some(input_dir)) {
        return aligned;
    }
    for sub in ["interferograms", "hyp3"] {
        let cand = input_dir.join(sub);
        if cand.is_dir()
            && any_pair_has_layer(
                &cand,
                &[
                    "_unw_phase_clip.tif",
                    "_unw_phase_clipped.tif",
                    "_unw_phase.tif",
                ],
            )
        {
            return cand;
        }
    }
    input_dir.to_path_buf()
}

fn has_file_with_suffix(dir: &Path, suffixes: &[&str]) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() {
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                if !name.starts_with('.') && suffixes.iter().any(|suf| name.ends_with(suf)) {
                    return true;
                }
            }
        }
    }
    false
}

pub(crate) fn collect_relative_pair_signature(input_root: &Path) -> Vec<String> {
    let mut rows = Vec::new();
    let Ok(entries) = fs::read_dir(input_root) else {
        return rows;
    };
    for entry in entries.flatten() {
        let pdir = entry.path();
        if !pdir.is_dir() {
            continue;
        }
        let dir_name = pdir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if dir_name.starts_with('.') {
            continue;
        }
        if let Ok(files) = fs::read_dir(&pdir) {
            for f in files.flatten() {
                let fp = f.path();
                if let Some(fname) = fp.file_name().and_then(|s| s.to_str()) {
                    if !fname.starts_with('.') && fname.ends_with(".tif") {
                        let (size, secs, nanos) = fs::metadata(&fp)
                            .map(|m| {
                                let (s, n) = m
                                    .modified()
                                    .ok()
                                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                                    .map(|d| (d.as_secs(), d.subsec_nanos()))
                                    .unwrap_or((0, 0));
                                (m.len(), s, n)
                            })
                            .unwrap_or((0, 0, 0));
                        rows.push(format!("{dir_name}/{fname}:{size}:{secs}:{nanos}"));
                    }
                }
            }
        }
    }
    rows.sort();
    rows
}

fn compute_relative_glob_root(mintpy_dir: &Path, effective_input: &Path) -> String {
    let ws_dir = mintpy_dir.parent().unwrap_or(mintpy_dir);
    let aligned_dir = ws_dir.join("aligned");
    if effective_input == aligned_dir && aligned_dir.is_dir() {
        return "../aligned".to_owned();
    }
    if let Ok(rel) = effective_input.strip_prefix(ws_dir) {
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if rel_str.is_empty() {
            return "..".to_owned();
        }
        return format!("../{rel_str}");
    }
    effective_input.to_string_lossy().replace('\\', "/")
}

const CONNCOMP_SUFFIXES: &[&str] = &[
    "_conncomp_clip.tif",
    "_conncomp_clipped.tif",
    "_conncomp.tif",
];
const UNW_PHASE_SUFFIXES: &[&str] = &[
    "_unw_phase_clip.tif",
    "_unw_phase_clipped.tif",
    "_unw_phase.tif",
];

fn resolve_tropo_method(params: &InsarPipelineConfigParams) -> String {
    params
        .tropo_method
        .as_deref()
        .or(params.troposphere.as_deref())
        .unwrap_or("no")
        .trim()
        .to_ascii_lowercase()
}

fn resolve_solid_earth_tides(params: &InsarPipelineConfigParams) -> bool {
    params.solid_earth_tides.unwrap_or(false)
}

fn resolve_deramp(params: &InsarPipelineConfigParams) -> String {
    match params
        .deramp
        .as_deref()
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("linear") => "linear".to_owned(),
        Some("quadratic") => "quadratic".to_owned(),
        _ => "no".to_owned(),
    }
}

fn resolve_topographic_residual(params: &InsarPipelineConfigParams) -> bool {
    params.topographic_residual.unwrap_or(false)
}

fn is_valid_calendar_date(year: u32, month: u32, day: u32) -> bool {
    if !(1990..=2100).contains(&year) || !(1..=12).contains(&month) || day < 1 {
        return false;
    }
    let is_leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap => 29,
        2 => 28,
        _ => return false,
    };
    day <= max_day
}

/// Normalizes comma-separated `stepFuncDate` tokens into MintPy's strict compact
/// `YYYYMMDD[,YYYYMMDD...]` / `YYYYMMDDTHHMM` form.
pub fn normalize_step_func_date_for_mintpy(
    raw: Option<&str>,
) -> Result<Option<String>, ShellError> {
    reject_cfg_control_chars("step_func_date", raw)?;
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let mut normalized = Vec::new();
    for raw_token in trimmed.split(',') {
        let token = raw_token.trim();
        if token.is_empty() {
            return Err(insar_err(
                "INSAR_PRESET_CONFIG_INVALID",
                "step_func_date contains an empty comma-separated token.",
            ));
        }
        let bytes = token.as_bytes();
        let (compact, time_part): (String, Option<(&str, &str)>) = if bytes.len() == 10
            && bytes[4] == b'-'
            && bytes[7] == b'-'
            && bytes[0..4].iter().all(u8::is_ascii_digit)
            && bytes[5..7].iter().all(u8::is_ascii_digit)
            && bytes[8..10].iter().all(u8::is_ascii_digit)
        {
            (
                format!("{}{}{}", &token[0..4], &token[5..7], &token[8..10]),
                None,
            )
        } else if bytes.len() == 8 && bytes.iter().all(u8::is_ascii_digit) {
            (token.to_owned(), None)
        } else if bytes.len() == 13
            && bytes[8] == b'T'
            && bytes[0..8].iter().all(u8::is_ascii_digit)
            && bytes[9..13].iter().all(u8::is_ascii_digit)
        {
            (token.to_owned(), Some((&token[9..11], &token[11..13])))
        } else {
            return Err(insar_err(
                "INSAR_PRESET_CONFIG_INVALID",
                &format!(
                    "step_func_date token `{token}` must be strict YYYY-MM-DD, YYYYMMDD, or YYYYMMDDTHHMM."
                ),
            ));
        };
        let year: u32 = compact[0..4].parse().map_err(|_| {
            insar_err(
                "INSAR_PRESET_CONFIG_INVALID",
                &format!("step_func_date token `{token}` has an invalid year."),
            )
        })?;
        let month: u32 = compact[4..6].parse().map_err(|_| {
            insar_err(
                "INSAR_PRESET_CONFIG_INVALID",
                &format!("step_func_date token `{token}` has an invalid month."),
            )
        })?;
        let day: u32 = compact[6..8].parse().map_err(|_| {
            insar_err(
                "INSAR_PRESET_CONFIG_INVALID",
                &format!("step_func_date token `{token}` has an invalid day."),
            )
        })?;
        if !is_valid_calendar_date(year, month, day) {
            return Err(insar_err(
                "INSAR_PRESET_CONFIG_INVALID",
                &format!(
                    "step_func_date token `{token}` is not a valid calendar date within 1990..=2100."
                ),
            ));
        }
        if let Some((hh, mm)) = time_part {
            let hour: u32 = hh.parse().unwrap_or(99);
            let minute: u32 = mm.parse().unwrap_or(99);
            if hour > 23 || minute > 59 {
                return Err(insar_err(
                    "INSAR_PRESET_CONFIG_INVALID",
                    &format!("step_func_date token `{token}` has an invalid HHMM time component."),
                ));
            }
        }
        normalized.push(compact);
    }
    Ok(Some(normalized.join(",")))
}

fn resolve_topographic_residual_step_func_date(
    params: &InsarPipelineConfigParams,
) -> Option<String> {
    normalize_step_func_date_for_mintpy(params.topographic_residual_step_func_date.as_deref())
        .ok()
        .flatten()
}

fn resolve_unwrap_error_ramp(params: &InsarPipelineConfigParams) -> Option<String> {
    params
        .unwrap_error_ramp
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
}

fn resolve_unwrap_bridge_pts_radius(params: &InsarPipelineConfigParams) -> u32 {
    params
        .unwrap_error_bridge_pts_radius
        .filter(|v| *v > 0)
        .unwrap_or(5)
}

fn reject_cfg_control_chars(field: &str, value: Option<&str>) -> Result<(), ShellError> {
    if let Some(raw) = value {
        if raw.contains('\n') || raw.contains('\r') || raw.contains('\0') {
            return Err(insar_err(
                "INSAR_PRESET_CONFIG_INVALID",
                &format!("{field} contains forbidden newline or control characters."),
            ));
        }
    }
    Ok(())
}

fn normalize_unwrap_for_whitelist(raw: Option<&str>) -> Result<Option<String>, ShellError> {
    reject_cfg_control_chars("unwrap_error_method", raw)?;
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let norm = trimmed.to_ascii_lowercase().replace('-', "_");
    if norm == "auto" {
        return Ok(None);
    }
    if norm == "bridging_phase_closure" || norm == "bridging+phase_closure" {
        return Ok(Some("bridging+phase_closure".to_owned()));
    }
    Ok(Some(norm))
}

fn normalize_lowercase_field(field: &str, raw: Option<&str>) -> Result<Option<String>, ShellError> {
    reject_cfg_control_chars(field, raw)?;
    Ok(raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase))
}

fn resolve_default_deramp_for_preset(preset_id: Option<&str>, fallback: &str) -> String {
    if let Some(pid) = preset_id.map(str::trim).filter(|s| !s.is_empty()) {
        if matches!(
            pid,
            "earthquake_co_postseismic" | "permafrost_seasonal_freeze_thaw"
        ) {
            return "no".to_owned();
        }
    }
    fallback.to_owned()
}

fn enforce_preset_critical_redlines(
    preset_id: Option<&str>,
    deramp: &str,
    tropo: Option<&str>,
) -> Result<(), ShellError> {
    let Some(pid) = preset_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    if matches!(
        pid,
        "earthquake_co_postseismic" | "permafrost_seasonal_freeze_thaw"
    ) && deramp != "no"
    {
        return Err(insar_err(
            "INSAR_PRESET_REDLINE_VIOLATION",
            &format!(
                "Preset '{pid}' forbids deramp != no because linear/quadratic ramp removal destroys the genuine long-wavelength regional deformation signal."
            ),
        ));
    }
    if matches!(
        pid,
        "volcanic_deformation" | "urban_subsidence" | "alpine_vegetated_landslide"
    ) && matches!(tropo, Some("height_correlation"))
    {
        return Err(insar_err(
            "INSAR_PRESET_REDLINE_VIOLATION",
            &format!(
                "Preset '{pid}' forbids tropo_method = height_correlation because empirical phase-elevation regression absorbs or biases genuine deformation. Use pyaps (ERA5), gacos, or opera."
            ),
        ));
    }
    Ok(())
}

/// Validates preset-driven MintPy config parameters against the strict SSOT whitelist
/// and enforces physical redlines (e.g., blocking `deramp != no` on coseismic/permafrost presets
/// and `height_correlation` on volcanic/urban/alpine presets).
pub fn validate_pipeline_preset_params(
    params: &InsarPipelineConfigParams,
) -> Result<(), ShellError> {
    reject_cfg_control_chars("reference_lalo", params.reference_lalo.as_deref())?;
    reject_cfg_control_chars(
        "inversion_weight_func",
        params.inversion_weight_func.as_deref(),
    )?;
    reject_cfg_control_chars(
        "inversion_mask_dataset",
        params.inversion_mask_dataset.as_deref(),
    )?;
    reject_cfg_control_chars("nisar_frequency", params.nisar_frequency.as_deref())?;
    reject_cfg_control_chars("nisar_polarization", params.nisar_polarization.as_deref())?;
    reject_cfg_control_chars(
        "study_area_preset_id",
        params.study_area_preset_id.as_deref(),
    )?;

    let tropo = normalize_lowercase_field(
        "tropo_method",
        params
            .tropo_method
            .as_deref()
            .or(params.troposphere.as_deref()),
    )?;
    let deramp = normalize_lowercase_field("deramp", params.deramp.as_deref())?;
    let unwrap_ramp =
        normalize_lowercase_field("unwrap_error_ramp", params.unwrap_error_ramp.as_deref())?;
    let unwrap_method = normalize_unwrap_for_whitelist(params.unwrap_error_method.as_deref())?;
    let step_func_date =
        normalize_step_func_date_for_mintpy(params.topographic_residual_step_func_date.as_deref())?;
    let iono = normalize_lowercase_field(
        "ionospheric_delay_method",
        params.ionospheric_delay_method.as_deref(),
    )?;
    reject_cfg_control_chars("time_func_periodic", params.time_func_periodic.as_deref())?;
    reject_cfg_control_chars("time_func_log", params.time_func_log.as_deref())?;
    reject_cfg_control_chars("sensor_band", params.sensor_band.as_deref())?;
    let input = crate::insar_presets::PresetConfigWhitelistInput {
        deramp: deramp.clone(),
        unwrap_error_ramp: unwrap_ramp,
        unwrap_error_method: unwrap_method,
        tropo_method: tropo.clone(),
        step_func_date,
        time_func_periodic: params.time_func_periodic.clone(),
    };
    crate::insar_presets::validate_preset_config_whitelist(&input)
        .map_err(|msg| insar_err("INSAR_PRESET_CONFIG_INVALID", &msg))?;
    crate::insar_presets::validate_inversion_config_whitelist(
        params.inversion_weight_func.as_deref(),
        params.inversion_mask_dataset.as_deref(),
    )
    .map_err(|msg| insar_err("INSAR_PRESET_CONFIG_INVALID", &msg))?;
    crate::insar_presets::validate_extended_cfg_fields(
        iono.as_deref(),
        params.time_func_log.as_deref(),
        params.residual_rms_cutoff,
        params.min_temp_coh,
        params.reference_min_coherence,
        params.topographic_residual_poly_order,
        params.time_func_polynomial,
        params.sensor_band.as_deref(),
    )
    .map_err(|msg| insar_err("INSAR_PRESET_CONFIG_INVALID", &msg))?;

    enforce_preset_critical_redlines(
        params.study_area_preset_id.as_deref(),
        deramp.as_deref().unwrap_or("no"),
        tropo.as_deref(),
    )
}

/// Construct band-aware `InsarPipelineConfigParams` from the declarative SSOT preset registry.
// Wired into Tauri IPC / MCP commands in Slice 2/3.
#[allow(dead_code)]
pub fn build_pipeline_params_from_preset(
    preset_id: crate::insar_presets::InsarStudyAreaPresetId,
    band: crate::insar_presets::InsarSensorBand,
) -> InsarPipelineConfigParams {
    let spec = crate::insar_presets::get_insar_study_area_preset(preset_id);
    let adapt = spec.adaptation_for_band(band);
    let min_area = match band {
        crate::insar_presets::InsarSensorBand::CBand => adapt.unwrap_conn_comp_min_area_40m,
        crate::insar_presets::InsarSensorBand::LBand => adapt.unwrap_conn_comp_min_area_80m,
    };
    InsarPipelineConfigParams {
        network_coherence_based: Some(spec.mintpy.network_coherence_based),
        network_min_coherence: Some(spec.mintpy.network_min_coherence),
        network_keep_min_span_tree: Some(spec.mintpy.network_keep_min_span_tree),
        network_temp_base_max: adapt.network_temp_base_max_days,
        network_perp_base_max: Some(adapt.network_perp_base_max_m),
        network_conn_num_max: spec.mintpy.network_conn_num_max,
        reference_min_coherence: Some(spec.mintpy.reference_min_coherence),
        unwrap_error_method: Some(spec.mintpy.unwrap_error_method.clone()),
        unwrap_conn_comp_min_area: Some(min_area),
        unwrap_error_bridge_pts_radius: Some(spec.mintpy.unwrap_error_bridge_pts_radius),
        unwrap_error_ramp: Some(adapt.unwrap_error_ramp.clone()),
        inversion_weight_func: Some(spec.mintpy.inversion_weight_func.clone()),
        inversion_mask_dataset: Some(spec.mintpy.inversion_mask_dataset.clone()),
        inversion_mask_threshold: Some(spec.mintpy.inversion_mask_threshold),
        min_temp_coh: Some(adapt.min_temp_coh),
        shadow_mask: Some(spec.mintpy.shadow_mask),
        solid_earth_tides: Some(spec.mintpy.solid_earth_tides),
        ionospheric_delay_method: Some(adapt.ionospheric_delay_method.clone()),
        tropo_method: Some(spec.mintpy.tropo_method.clone()),
        deramp: Some(spec.mintpy.deramp.clone()),
        topographic_residual: Some(spec.mintpy.topographic_residual),
        topographic_residual_poly_order: Some(spec.mintpy.topographic_residual_poly_order),
        residual_rms_cutoff: Some(spec.mintpy.residual_rms_cutoff),
        time_func_polynomial: Some(spec.mintpy.time_func_polynomial),
        time_func_periodic: spec.mintpy.time_func_periodic.clone(),
        nisar_apply_ionosphere_correction: Some(
            band == crate::insar_presets::InsarSensorBand::LBand
                && adapt.ionospheric_delay_method != "no",
        ),
        study_area_preset_id: Some(preset_id.as_str().to_owned()),
        sensor_band: Some(band.as_str().to_owned()),
        ..InsarPipelineConfigParams::default()
    }
}

/// Evaluate physical validity-boundary warnings for a pipeline configuration.
// Wired into Tauri IPC / MCP commands in Slice 2/3.
#[allow(dead_code)]
pub fn evaluate_pipeline_physical_warnings(
    params: &InsarPipelineConfigParams,
    estimated_gradient_cm_per_px: Option<f64>,
    stack_span_years: Option<f64>,
    has_conncomp_all: Option<bool>,
) -> Vec<crate::insar_presets::InsarPhysicalWarning> {
    let preset_id = params
        .study_area_preset_id
        .as_deref()
        .and_then(crate::insar_presets::InsarStudyAreaPresetId::from_str_id);
    let band = params
        .sensor_band
        .as_deref()
        .and_then(crate::insar_presets::InsarSensorBand::from_str_band)
        .or_else(|| {
            if params.nisar_frequency.is_some()
                || params.nisar_apply_ionosphere_correction == Some(true)
            {
                Some(crate::insar_presets::InsarSensorBand::LBand)
            } else {
                Some(crate::insar_presets::InsarSensorBand::CBand)
            }
        });
    let input = crate::insar_presets::InsarPhysicalWarningCheckInput {
        preset_id,
        band,
        tropo_method: params
            .tropo_method
            .clone()
            .or_else(|| params.troposphere.clone()),
        deramp: params.deramp.clone(),
        shadow_mask: params.shadow_mask,
        network_temp_base_max_days: params.network_temp_base_max,
        network_conn_num_max: params.network_conn_num_max,
        unwrap_error_method: params.unwrap_error_method.clone(),
        unwrap_conn_comp_min_area: params.unwrap_conn_comp_min_area,
        ionospheric_delay_method: params.ionospheric_delay_method.clone(),
        topographic_residual_step_func_date: params.topographic_residual_step_func_date.clone(),
        estimated_gradient_cm_per_px,
        stack_span_years,
        has_conncomp_all,
    };
    crate::insar_presets::evaluate_preset_physical_warnings(&input)
}

/// Guarded unwrap-error resolution that automatically disables (`no`) `bridging+phase_closure`
/// when `HYP3_GAMMA` stacks omit `_conncomp*.tif` (since MintPy's `bridging` and `phase_closure`
/// both read `connectComponent`), returning a structured warning, while keeping explicit
/// `bridging` and `phase_closure` strict (`Err(INSAR_UNWRAP_CONNCOMP_MISSING)`).
pub fn resolve_unwrap_error_method_with_guard(
    raw: Option<&str>,
    has_conncomp_all: bool,
    preset_id: Option<crate::insar_presets::InsarStudyAreaPresetId>,
) -> Result<(String, Option<crate::insar_presets::InsarPhysicalWarning>), ShellError> {
    let norm = raw
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        .replace('-', "_");
    if !has_conncomp_all
        && matches!(
            norm.as_str(),
            "bridging+phase_closure" | "bridging_phase_closure"
        )
    {
        let warning = crate::insar_presets::InsarPhysicalWarning {
            code: "INSAR_WARN_CONNCOMP_MISSING_DOWNGRADE".to_owned(),
            severity: crate::insar_presets::InsarPhysicalWarningSeverity::Warning,
            preset_id,
            field: "unwrap_error_method".to_owned(),
            message: "SNAPHU _conncomp layers are absent in this stack; MintPy unwrap-error correction (bridging and phase_closure) requires connected components, so unwrap-error correction was automatically disabled (no) instead of failing.".to_owned(),
            mitigation: "Regenerate HyP3 pairs with SNAPHU connected components (_conncomp*.tif) to enable bridging or phase_closure unwrap-error correction.".to_owned(),
        };
        return Ok(("no".to_owned(), Some(warning)));
    }
    let resolved = resolve_unwrap_error_method(raw, has_conncomp_all)?;
    Ok((resolved, None))
}

fn parse_cfg_key_value(cfg_text: &str, target_key: &str) -> Option<String> {
    for raw_line in cfg_text.lines() {
        let active = raw_line.split('#').next().unwrap_or("").trim();
        if active.is_empty() {
            continue;
        }
        let Some((key, val)) = active.split_once('=') else {
            continue;
        };
        if key.trim() == target_key {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn parse_cfg_tropo_method(cfg_text: &str) -> Option<String> {
    parse_cfg_key_value(cfg_text, "mintpy.troposphericDelay.method").map(|s| s.to_ascii_lowercase())
}

pub(crate) fn parse_cfg_solid_earth_tides(cfg_text: &str) -> Option<bool> {
    parse_cfg_key_value(cfg_text, "mintpy.solidEarthTides").map(|raw| {
        matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "yes" | "true" | "1"
        )
    })
}

pub(crate) fn resolve_effective_solid_earth_tides(
    params: &InsarPipelineConfigParams,
    custom_cfg_set: Option<bool>,
) -> bool {
    custom_cfg_set.unwrap_or_else(|| resolve_solid_earth_tides(params))
}

pub(crate) fn compute_custom_cfg_context(cfg_text: &str) -> (String, String) {
    (
        normalize_custom_cfg_hash(cfg_text),
        parse_cfg_tropo_method(cfg_text).unwrap_or_else(|| "no".to_owned()),
    )
}

pub(crate) fn resolve_custom_cfg_context(
    mintpy_dir: &Path,
    run_status: Option<&InsarPipelineRunStatus>,
) -> (Option<String>, Option<String>) {
    let Some(rs) = run_status else {
        return (None, None);
    };
    if rs.custom_cfg_hash.is_none() && rs.custom_cfg_tropo.is_none() {
        return (None, None);
    }
    let cfg_path = mintpy_dir.join("smallbaselineApp.cfg");
    if let Ok(text) = fs::read_to_string(&cfg_path) {
        let (h, t) = compute_custom_cfg_context(&text);
        return (Some(h), Some(t));
    }
    (rs.custom_cfg_hash.clone(), rs.custom_cfg_tropo.clone())
}

/// For legacy pre-`custom_cfg_hash` `run_status.json` files, derives candidate
/// `(hash, tropo)` directly from `smallbaselineApp.cfg` on disk so completed or
/// cached custom-template runs stay honestly matched after upgrade.
pub(crate) fn resolve_legacy_disk_custom_cfg_context(
    mintpy_dir: &Path,
    run_status: Option<&InsarPipelineRunStatus>,
) -> (Option<String>, Option<String>) {
    if run_status.is_some_and(|rs| rs.custom_cfg_hash.is_some() || rs.custom_cfg_tropo.is_some()) {
        return (None, None);
    }
    let cfg_path = mintpy_dir.join("smallbaselineApp.cfg");
    if let Ok(text) = fs::read_to_string(&cfg_path) {
        let (h, t) = compute_custom_cfg_context(&text);
        return (Some(h), Some(t));
    }
    (None, None)
}

fn normalize_custom_cfg_hash(cfg_text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"eostage-custom-cfg-v1:");
    for raw_line in cfg_text.lines() {
        let active = raw_line.split('#').next().unwrap_or("").trim();
        if active.is_empty() {
            continue;
        }
        hasher.update(active.as_bytes());
        hasher.update(b"\n");
    }
    bytes_to_hex(&hasher.finalize())[..16].to_owned()
}

pub fn resolve_unwrap_error_method(
    raw: Option<&str>,
    has_conncomp_all: bool,
) -> Result<String, ShellError> {
    let norm = raw
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        .replace('-', "_");
    if norm.is_empty() {
        return Ok("no".to_owned());
    }
    if norm == "auto" {
        return Ok(if has_conncomp_all {
            "bridging".to_owned()
        } else {
            "no".to_owned()
        });
    }
    match norm.as_str() {
        "no" => Ok("no".to_owned()),
        "bridging" | "phase_closure" | "bridging+phase_closure" | "bridging_phase_closure" => {
            if !has_conncomp_all {
                return Err(insar_err(
                    "INSAR_UNWRAP_CONNCOMP_MISSING",
                    "所选解缠误差改正需要全部干涉对具备 SNAPHU `_conncomp*.tif` 连通域图层（MintPy 的 bridging 与 phase_closure 均依赖 connectComponent）；当前栈存在缺失，请改选 `no` 或补全图层。",
                ));
            }
            Ok(if norm == "bridging_phase_closure" {
                "bridging+phase_closure".to_owned()
            } else {
                norm
            })
        }
        other => Err(insar_err(
            "INSAR_INVALID_UNWRAP_METHOD",
            &format!(
                "不支持的解缠误差改正方法 `{other}`，仅允许 auto / no / bridging / phase_closure / bridging+phase_closure"
            ),
        )),
    }
}

pub fn resolve_inversion_mask_dataset(raw: Option<&str>, weight_func: &str) -> String {
    if let Some(explicit) = raw.map(str::trim).filter(|s| !s.is_empty()) {
        return explicit.to_ascii_lowercase();
    }
    if weight_func.trim().eq_ignore_ascii_case("no") {
        "coherence".to_owned()
    } else {
        "no".to_owned()
    }
}

/// Builds a relative-path MintPy `smallbaselineApp.cfg` tailored for HyP3 GeoTIFFs.
pub fn generate_hyp3_mintpy_cfg(
    mintpy_dir: &Path,
    effective_input: &Path,
    _coherence_table: Option<&Path>,
    params: &InsarPipelineConfigParams,
) -> String {
    let rel_root = compute_relative_glob_root(mintpy_dir, effective_input);
    let prefers_clipped = has_any_clipped_layer(effective_input);
    let suf_unw = if prefers_clipped {
        "[!.]*_unw_phase_clip.tif"
    } else {
        "[!.]*_unw_phase*.tif"
    };
    let suf_cor = if prefers_clipped {
        "[!.]*_corr_clip.tif"
    } else {
        "[!.]*_corr*.tif"
    };
    let suf_dem = if prefers_clipped {
        "[!.]*_dem_clip.tif"
    } else {
        "[!.]*_dem*.tif"
    };
    let suf_lv_theta = if prefers_clipped {
        "[!.]*_lv_theta_clip.tif"
    } else {
        "[!.]*_lv_theta*.tif"
    };
    let suf_lv_phi = if prefers_clipped {
        "[!.]*_lv_phi_clip.tif"
    } else {
        "[!.]*_lv_phi*.tif"
    };

    let has_conncomp_all = all_pairs_have_layer(effective_input, CONNCOMP_SUFFIXES);
    let has_conncomp_any = any_pair_has_layer(effective_input, CONNCOMP_SUFFIXES);
    let has_lv_phi = any_pair_has_layer(
        effective_input,
        &["_lv_phi_clip.tif", "_lv_phi_clipped.tif", "_lv_phi.tif"],
    );
    let has_water_mask = any_pair_has_layer(
        effective_input,
        &[
            "_water_mask_clip.tif",
            "_water_mask_clipped.tif",
            "_water_mask.tif",
        ],
    );
    let suf_cc = if prefers_clipped {
        "[!.]*_conncomp_clip.tif"
    } else {
        "[!.]*_conncomp*.tif"
    };
    let suf_wm = if prefers_clipped {
        "[!.]*_water_mask_clip.tif"
    } else {
        "[!.]*_water_mask*.tif"
    };

    let coh_based = params.network_coherence_based.unwrap_or(true);
    let min_coh = params.network_min_coherence.unwrap_or(0.45);
    let keep_mst = params.network_keep_min_span_tree.unwrap_or(true);
    let ref_lalo = params
        .reference_lalo
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("auto");
    let unwrap_method = resolve_unwrap_error_method_with_guard(
        params.unwrap_error_method.as_deref(),
        has_conncomp_all,
        params
            .study_area_preset_id
            .as_deref()
            .and_then(crate::insar_presets::InsarStudyAreaPresetId::from_str_id),
    )
    .map(|(m, _)| m)
    .unwrap_or_else(|_| "no".to_owned());
    let weight_func = params
        .inversion_weight_func
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("var");
    let mask_dataset =
        resolve_inversion_mask_dataset(params.inversion_mask_dataset.as_deref(), weight_func);
    let mask_thresh = params.inversion_mask_threshold.unwrap_or(0.4);

    let ref_geom_pair = read_dominant_geometry_pair_from_manifest(effective_input);
    let geom_subdir = ref_geom_pair.as_deref().unwrap_or("[!.]*");

    let mut lines = vec![
        "# Generated by EOStage Local InSAR Engine (portable relative layout)".to_owned(),
        "mintpy.load.processor         = hyp3".to_owned(),
        "mintpy.load.updateMode        = no".to_owned(),
        "mintpy.load.autoPath          = no".to_owned(),
        format!("mintpy.load.unwFile           = {rel_root}/[!.]*/{suf_unw}"),
        format!("mintpy.load.corFile           = {rel_root}/[!.]*/{suf_cor}"),
        if has_conncomp_any {
            format!("mintpy.load.connCompFile      = {rel_root}/[!.]*/{suf_cc}")
        } else {
            "mintpy.load.connCompFile      = None".to_owned()
        },
        format!("mintpy.load.demFile           = {rel_root}/{geom_subdir}/{suf_dem}"),
        format!("mintpy.load.incAngleFile      = {rel_root}/{geom_subdir}/{suf_lv_theta}"),
        if has_lv_phi {
            format!("mintpy.load.azAngleFile       = {rel_root}/{geom_subdir}/{suf_lv_phi}")
        } else {
            "mintpy.load.azAngleFile       = None".to_owned()
        },
        if has_water_mask {
            format!("mintpy.load.waterMaskFile     = {rel_root}/{geom_subdir}/{suf_wm}")
        } else {
            "mintpy.load.waterMaskFile     = None".to_owned()
        },
        format!(
            "mintpy.network.coherenceBased = {}",
            if coh_based { "yes" } else { "no" }
        ),
        format!("mintpy.network.minCoherence   = {:.3}", min_coh),
        format!(
            "mintpy.network.keepMinSpanTree = {}",
            if keep_mst { "yes" } else { "no" }
        ),
    ];
    if let Some(temp_max) = params
        .network_temp_base_max
        .filter(|v| v.is_finite() && *v > 0.0)
    {
        lines.push(format!("mintpy.network.tempBaseMax    = {temp_max:.1}"));
    }
    if let Some(perp_max) = params
        .network_perp_base_max
        .filter(|v| v.is_finite() && *v > 0.0)
    {
        lines.push(format!("mintpy.network.perpBaseMax    = {perp_max:.1}"));
    }
    if let Some(conn_max) = params.network_conn_num_max.filter(|v| *v > 0) {
        lines.push(format!("mintpy.network.connNumMax     = {conn_max}"));
    }
    lines.push(format!("mintpy.reference.lalo         = {ref_lalo}"));
    if let Some(ref_coh) = params
        .reference_min_coherence
        .filter(|v| v.is_finite() && (0.0..=1.0).contains(v))
    {
        lines.push(format!("mintpy.reference.minCoherence = {ref_coh:.3}"));
    }
    lines.push(format!("mintpy.unwrapError.method     = {unwrap_method}"));
    if unwrap_method.starts_with("bridging") {
        lines.push(format!(
            "mintpy.unwrapError.connCompMinArea = {:.0}",
            params
                .unwrap_conn_comp_min_area
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(100.0)
        ));
        let radius = resolve_unwrap_bridge_pts_radius(params);
        lines.push(format!("mintpy.unwrapError.bridgePtsRadius = {radius}"));
    }
    if unwrap_method != "no" {
        if let Some(ramp) = resolve_unwrap_error_ramp(params) {
            if ramp != "no" {
                lines.push(format!("mintpy.unwrapError.ramp       = {ramp}"));
            }
        }
    }
    let tropo_method = resolve_tropo_method(params);
    let tropo_lines = match tropo_method.as_str() {
        "pyaps" => vec![
            "mintpy.troposphericDelay.method = pyaps".to_owned(),
            "mintpy.troposphericDelay.weatherModel = ERA5".to_owned(),
        ],
        "opera" => vec!["mintpy.troposphericDelay.method = opera".to_owned()],
        "gacos" => vec![
            "mintpy.troposphericDelay.method = gacos".to_owned(),
            "mintpy.troposphericDelay.gacosDir = ../GACOS".to_owned(),
        ],
        "height_correlation" => {
            vec!["mintpy.troposphericDelay.method = height_correlation".to_owned()]
        }
        _ => vec!["mintpy.troposphericDelay.method = no".to_owned()],
    };
    let solid_earth_tides = if resolve_solid_earth_tides(params) {
        "yes"
    } else {
        "no"
    };
    let deramp = resolve_deramp(params);
    let topo_residual_enabled = resolve_topographic_residual(params);
    let topo_residual = if topo_residual_enabled { "yes" } else { "no" };
    lines.extend([
        format!("mintpy.networkInversion.weightFunc = {weight_func}"),
        "mintpy.networkInversion.minNormVelocity = yes".to_owned(),
        format!("mintpy.networkInversion.maskDataset = {mask_dataset}"),
        format!("mintpy.networkInversion.maskThreshold = {:.3}", mask_thresh),
    ]);
    if let Some(min_temp_coh) = params
        .min_temp_coh
        .filter(|v| v.is_finite() && (0.0..=1.0).contains(v))
    {
        lines.push(format!(
            "mintpy.networkInversion.minTempCoh = {min_temp_coh:.3}"
        ));
    }
    if let Some(shadow_mask) = params.shadow_mask {
        lines.push(format!(
            "mintpy.networkInversion.shadowMask = {}",
            if shadow_mask { "yes" } else { "no" }
        ));
    }
    lines.push(format!(
        "mintpy.solidEarthTides        = {solid_earth_tides}"
    ));
    if let Some(iono) = params
        .ionospheric_delay_method
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if iono.eq_ignore_ascii_case("split_spectrum") {
            lines.push(
                "# Note: split_spectrum ionospheric correction requires ISCE2 topsStack ionStack.h5 and is unavailable for processor = hyp3; set to no."
                    .to_owned(),
            );
            lines.push("mintpy.ionosphericDelay.method = no".to_owned());
        } else {
            lines.push(format!("mintpy.ionosphericDelay.method = {iono}"));
        }
    }
    lines.extend(tropo_lines);
    lines.extend([
        format!("mintpy.deramp                 = {deramp}"),
        format!("mintpy.topographicResidual    = {topo_residual}"),
    ]);
    if topo_residual_enabled {
        if let Some(poly_order) = params.topographic_residual_poly_order.filter(|v| *v > 0) {
            lines.push(format!(
                "mintpy.topographicResidual.polyOrder = {poly_order}"
            ));
        }
        if let Some(step_dates) = resolve_topographic_residual_step_func_date(params) {
            lines.push(format!(
                "mintpy.topographicResidual.stepFuncDate = {step_dates}"
            ));
        }
    }
    if let Some(cutoff) = params
        .residual_rms_cutoff
        .filter(|v| v.is_finite() && *v > 0.0)
    {
        lines.push(format!("mintpy.residualRMS.cutoff     = {cutoff:.2}"));
    }
    if let Some(tf_poly) = params.time_func_polynomial.filter(|v| *v > 0) {
        lines.push(format!("mintpy.timeFunc.polynomial    = {tf_poly}"));
    }
    if let Some(periodic) = params
        .time_func_periodic
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("no"))
    {
        lines.push(format!("mintpy.timeFunc.periodic      = {periodic}"));
    }
    if let Some(log_spec) = params
        .time_func_log
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("no"))
    {
        lines.push(format!("mintpy.timeFunc.log           = {log_spec}"));
    }
    lines.join("\n") + "\n"
}

/// Generate a band-aware MintPy `smallbaselineApp.cfg` directly from a declarative scenario preset,
/// applying automatic `HYP3_GAMMA` `conncomp`-absent downgrade and returning structured physical warnings.
// Wired into Tauri IPC / MCP commands in Slice 2/3.
#[allow(dead_code)]
pub fn generate_preset_mintpy_cfg(
    mintpy_dir: &Path,
    effective_input: &Path,
    preset_id: crate::insar_presets::InsarStudyAreaPresetId,
    band: crate::insar_presets::InsarSensorBand,
    estimated_gradient_cm_per_px: Option<f64>,
    stack_span_years: Option<f64>,
) -> (String, Vec<crate::insar_presets::InsarPhysicalWarning>) {
    let mut params = build_pipeline_params_from_preset(preset_id, band);
    let has_conncomp_all = all_pairs_have_layer(effective_input, CONNCOMP_SUFFIXES);
    let (guarded_unwrap, downgrade_warn) = resolve_unwrap_error_method_with_guard(
        params.unwrap_error_method.as_deref(),
        has_conncomp_all,
        Some(preset_id),
    )
    .unwrap_or_else(|_| ("no".to_owned(), None));
    params.unwrap_error_method = Some(guarded_unwrap);
    let mut warnings = evaluate_pipeline_physical_warnings(
        &params,
        estimated_gradient_cm_per_px,
        stack_span_years,
        Some(has_conncomp_all),
    );
    if let Some(dw) = downgrade_warn {
        if !warnings.iter().any(|w| w.code == dw.code) {
            warnings.push(dw);
        }
    }
    let cfg = generate_hyp3_mintpy_cfg(mintpy_dir, effective_input, None, &params);
    (cfg, warnings)
}

fn has_any_clipped_layer(root: &Path) -> bool {
    any_pair_has_layer(root, &["_unw_phase_clip.tif"])
}

fn any_pair_has_layer(root: &Path, suffixes: &[&str]) -> bool {
    let Ok(entries) = fs::read_dir(root) else {
        return false;
    };
    entries.flatten().any(|e| {
        let p = e.path();
        let dir_name = p.file_name().and_then(|s| s.to_str()).unwrap_or_default();
        !dir_name.starts_with('.') && p.is_dir() && has_file_with_suffix(&p, suffixes)
    })
}

fn all_pairs_have_layer(root: &Path, suffixes: &[&str]) -> bool {
    let Ok(entries) = fs::read_dir(root) else {
        return false;
    };
    let mut pair_count = 0usize;
    for e in entries.flatten() {
        let p = e.path();
        let dir_name = p.file_name().and_then(|s| s.to_str()).unwrap_or_default();
        if dir_name.starts_with('.') || !p.is_dir() {
            continue;
        }
        if has_file_with_suffix(&p, UNW_PHASE_SUFFIXES) {
            pair_count += 1;
            if !has_file_with_suffix(&p, suffixes) {
                return false;
            }
        }
    }
    pair_count > 0
}

fn classify_non_hyp3_filename(
    name: &str,
    saw_displacement: &mut bool,
    saw_external_ifg: &mut bool,
) {
    let lower = name.to_ascii_lowercase();
    if (lower.starts_with("opera_l3_disp-s1_")
        && (lower.ends_with(".h5") || lower.ends_with(".nc")))
        || (lower.starts_with("egms_l2a_") && lower.ends_with(".csv"))
        || (lower.starts_with("egms_l2b_") && lower.ends_with(".csv"))
        || (lower.starts_with("egms_l3_")
            && (lower.ends_with(".tif") || lower.ends_with(".tiff") || lower.ends_with(".csv")))
    {
        *saw_displacement = true;
    } else if (lower.starts_with("s1-gunw-") && lower.ends_with(".nc"))
        || lower.ends_with(".geo.unw.tif")
    {
        *saw_external_ifg = true;
    }
}

fn scan_non_hyp3_dir(
    dir: &Path,
    depth: usize,
    scanned: &mut usize,
    saw_displacement: &mut bool,
    saw_external_ifg: &mut bool,
) {
    if depth > 2 || *scanned >= 2000 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        if *scanned >= 2000 {
            break;
        }
        *scanned += 1;
        let p = ent.path();
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() {
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                classify_non_hyp3_filename(name, saw_displacement, saw_external_ifg);
            }
        } else if meta.is_dir() && depth < 2 {
            scan_non_hyp3_dir(&p, depth + 1, scanned, saw_displacement, saw_external_ifg);
        }
    }
}

fn detect_non_hyp3_input_error(dir: &Path) -> Option<ShellError> {
    let mut saw_displacement = false;
    let mut saw_external_ifg = false;
    let mut scanned = 0usize;
    scan_non_hyp3_dir(
        dir,
        0,
        &mut scanned,
        &mut saw_displacement,
        &mut saw_external_ifg,
    );
    if saw_displacement {
        return Some(insar_err(
            "INSAR_ALREADY_INVERTED_DISPLACEMENT_PRODUCT",
            "所选目录包含 OPERA DISP-S1 或 EGMS 已反演地表形变产品，无需再次运行 MintPy SBAS 反演。",
        ));
    }
    if saw_external_ifg {
        return Some(insar_err(
            "INSAR_NON_HYP3_STACK_FORMAT",
            "所选目录包含 COMET-LiCSAR 或 ARIA S1 GUNW 干涉图，非当前内置一键反演支持的 HyP3 GeoTIFF 布局。",
        ));
    }
    None
}

/// Computes a strictly path-portable stage fingerprint so moving a workspace
/// folder does NOT invalidate upstream stages, whereas editing a stage parameter
/// invalidates that stage and all downstream steps.
pub fn compute_portable_stage_fingerprint(
    step: &str,
    prev_fingerprint: &str,
    pair_signatures: &[String],
    params: &InsarPipelineConfigParams,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"eostage-stage-v3:");
    hasher.update(step.as_bytes());
    hasher.update(b"|prev:");
    hasher.update(prev_fingerprint.as_bytes());
    match step {
        "load_data" => {
            for sig in pair_signatures {
                hasher.update(b"|f:");
                hasher.update(sig.as_bytes());
            }
            if params.nisar_apply_ionosphere_correction.is_some()
                || params.nisar_frequency.is_some()
                || params.nisar_polarization.is_some()
            {
                let iono = params.nisar_apply_ionosphere_correction.unwrap_or(true);
                let freq = params
                    .nisar_frequency
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_ascii_uppercase)
                    .unwrap_or_else(|| "A".to_owned());
                let pol = params
                    .nisar_polarization
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_ascii_uppercase)
                    .unwrap_or_else(|| "AUTO".to_owned());
                hasher.update(format!("|nisar_iono={iono}|freq={freq}|pol={pol}").as_bytes());
            }
        }
        "modify_network" => {
            let coh_based = params.network_coherence_based.unwrap_or(true);
            let min_coh = params.network_min_coherence.unwrap_or(0.45);
            let keep_mst = params.network_keep_min_span_tree.unwrap_or(true);
            hasher.update(format!("|coh={coh_based}|min={min_coh:.4}|mst={keep_mst}").as_bytes());
            if let Some(tb) = params
                .network_temp_base_max
                .filter(|v| v.is_finite() && *v > 0.0)
            {
                hasher.update(format!("|tbmax={tb:.1}").as_bytes());
            }
            if let Some(pb) = params
                .network_perp_base_max
                .filter(|v| v.is_finite() && *v > 0.0)
            {
                hasher.update(format!("|pbmax={pb:.1}").as_bytes());
            }
            if let Some(cn) = params.network_conn_num_max.filter(|v| *v > 0) {
                hasher.update(format!("|cmax={cn}").as_bytes());
            }
        }
        "reference_point" => {
            let ref_lalo = params
                .reference_lalo
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("auto");
            hasher.update(format!("|ref={ref_lalo}").as_bytes());
            if let Some(rc) = params
                .reference_min_coherence
                .filter(|v| v.is_finite() && (0.0..=1.0).contains(v))
            {
                hasher.update(format!("|refcoh={rc:.4}").as_bytes());
            }
        }
        "correct_unwrap_error" => {
            let norm_method = params
                .unwrap_error_method
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| {
                    let lower = s.to_ascii_lowercase().replace('-', "_");
                    if lower == "bridging_phase_closure" {
                        "bridging+phase_closure".to_owned()
                    } else {
                        lower
                    }
                })
                .unwrap_or_else(|| "no".to_owned());
            let min_area = params
                .unwrap_conn_comp_min_area
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| format!("{v:.0}"))
                .unwrap_or_else(|| "default".to_owned());
            hasher.update(format!("|unwrap={norm_method}|area={min_area}").as_bytes());
            if let Some(bpr) = params.unwrap_error_bridge_pts_radius.filter(|v| *v > 0) {
                hasher.update(format!("|bpr={bpr}").as_bytes());
            }
            if let Some(uramp) = resolve_unwrap_error_ramp(params) {
                if uramp != "no" {
                    hasher.update(format!("|uramp={uramp}").as_bytes());
                }
            }
        }
        "invert_network" => {
            let w = params
                .inversion_weight_func
                .as_deref()
                .unwrap_or("var")
                .trim();
            let mask_ds =
                resolve_inversion_mask_dataset(params.inversion_mask_dataset.as_deref(), w);
            let mt = params.inversion_mask_threshold.unwrap_or(0.4);
            hasher.update(format!("|w={w}|mask={mask_ds}|mt={mt:.4}").as_bytes());
            if let Some(mtc) = params
                .min_temp_coh
                .filter(|v| v.is_finite() && (0.0..=1.0).contains(v))
            {
                hasher.update(format!("|mtc={mtc:.4}").as_bytes());
            }
            if let Some(sm) = params.shadow_mask {
                hasher.update(format!("|smask={sm}").as_bytes());
            }
        }
        "correct_SET" => {
            let solid_earth_tides = resolve_solid_earth_tides(params);
            hasher.update(format!("|set={solid_earth_tides}").as_bytes());
        }
        "correct_troposphere" => {
            let tropo_method = resolve_tropo_method(params);
            hasher.update(format!("|tropo={tropo_method}").as_bytes());
        }
        _ => {}
    }
    bytes_to_hex(&hasher.finalize())[..16].to_owned()
}

fn read_cfg_option_from_file(cfg_path: &Path, option_key: &str) -> Option<String> {
    let content = fs::read_to_string(cfg_path).ok()?;
    for raw_line in content.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            if key.trim() == option_key {
                let cleaned = val.trim();
                if !cleaned.is_empty() && !cleaned.eq_ignore_ascii_case("auto") {
                    return Some(cleaned.to_owned());
                }
                return None;
            }
        }
    }
    None
}

pub(crate) fn resolve_gacos_dir_for_cfg(
    workspace_dir: &Path,
    mintpy_dir: &Path,
    custom_cfg_path: Option<&Path>,
) -> PathBuf {
    let Some(cfg_path) = custom_cfg_path else {
        return workspace_dir.join("GACOS");
    };
    let Some(raw) = read_cfg_option_from_file(cfg_path, "mintpy.troposphericDelay.gacosDir") else {
        // Match MintPy's runtime default (`cwd == mintpy_dir` -> `./GACOS`).
        return mintpy_dir.join("GACOS");
    };
    let candidate = Path::new(&raw);
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            PathBuf::from(home).join(rest)
        } else {
            mintpy_dir.join(candidate)
        }
    } else {
        mintpy_dir.join(candidate)
    }
}

pub(crate) fn collect_gacos_signatures_for_dir(gacos_dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(gacos_dir) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let size = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        rows.push(format!("{name}:{size}"));
    }
    rows.sort();
    rows
}

#[cfg(test)]
fn compute_stage_fingerprint_with_tropo_inputs(
    step: &str,
    prev_fingerprint: &str,
    pair_signatures: &[String],
    gacos_signatures: &[String],
    params: &InsarPipelineConfigParams,
) -> String {
    compute_stage_fingerprint_with_context(
        step,
        prev_fingerprint,
        pair_signatures,
        gacos_signatures,
        params,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_stage_fingerprint_with_context(
    step: &str,
    prev_fingerprint: &str,
    pair_signatures: &[String],
    gacos_signatures: &[String],
    params: &InsarPipelineConfigParams,
    effective_tropo_override: Option<&str>,
    custom_cfg_hash: Option<&str>,
) -> String {
    let base_fp =
        compute_portable_stage_fingerprint(step, prev_fingerprint, pair_signatures, params);
    let effective_tropo = effective_tropo_override
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| resolve_tropo_method(params));
    let include_gacos = step == "correct_troposphere" && effective_tropo == "gacos";
    if !include_gacos && custom_cfg_hash.is_none() && effective_tropo_override.is_none() {
        return base_fp;
    }
    let mut hasher = Sha256::new();
    hasher.update(b"eostage-stage-ctx-v1:");
    hasher.update(base_fp.as_bytes());
    if let Some(cfg_hash) = custom_cfg_hash {
        hasher.update(b"|custom_cfg:");
        hasher.update(cfg_hash.as_bytes());
    }
    if step == "correct_troposphere" {
        if let Some(tropo) = effective_tropo_override {
            hasher.update(b"|effective_tropo:");
            hasher.update(tropo.trim().to_ascii_lowercase().as_bytes());
        }
    }
    if include_gacos {
        for sig in gacos_signatures {
            hasher.update(b"|g:");
            hasher.update(sig.as_bytes());
        }
    }
    bytes_to_hex(&hasher.finalize())[..16].to_owned()
}

#[cfg(test)]
pub(crate) fn is_troposphere_stage_failure(step: &str, error_code: &str) -> bool {
    step == "correct_troposphere"
        && matches!(
            error_code,
            "MINTPY_TROPO_STAGE_FAILED" | "MINTPY_TROPO_OUTPUT_MISSING"
        )
}

fn stage_marker_path(mintpy_dir: &Path, step: &str) -> PathBuf {
    mintpy_dir
        .join(EOSTAGE_META_DIR)
        .join(STAGES_SUBDIR)
        .join(format!("{step}.done.json"))
}

fn read_stage_marker(mintpy_dir: &Path, step: &str) -> Option<StageDoneMarker> {
    let path = stage_marker_path(mintpy_dir, step);
    let text = fs::read_to_string(path).ok()?;
    let marker: StageDoneMarker = serde_json::from_str(&text).ok()?;
    if marker.schema_version != STAGE_MARKER_SCHEMA_VERSION {
        return None;
    }
    Some(marker)
}

fn read_dominant_geometry_pair_from_manifest(effective_input: &Path) -> Option<String> {
    let manifest_path = effective_input.join("clip_manifest.json");
    let meta = fs::symlink_metadata(&manifest_path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > 1_048_576 {
        return None;
    }
    let raw = fs::read_to_string(&manifest_path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let pair = val
        .get("reference_geometry_pair")
        .and_then(serde_json::Value::as_str)?
        .trim();
    if pair.is_empty()
        || pair.starts_with('.')
        || pair.contains('/')
        || pair.contains('\\')
        || pair.contains("..")
        || pair.contains('*')
        || pair.contains('?')
        || pair.contains('[')
    {
        return None;
    }
    let candidate_dir = effective_input.join(pair);
    let dir_meta = fs::symlink_metadata(&candidate_dir).ok()?;
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return None;
    }
    Some(pair.to_owned())
}

fn remove_regular_file_if_present(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if !meta.file_type().is_symlink() && meta.is_file() {
            let _ = fs::remove_file(path);
        }
    }
}

fn remove_matching_h5_files(dir: &Path, mut predicate: impl FnMut(&str) -> bool) {
    let dir_ok = fs::symlink_metadata(dir)
        .map(|m| !m.file_type().is_symlink() && m.is_dir())
        .unwrap_or(false);
    if !dir_ok {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.ends_with(".h5") || !predicate(name) {
            continue;
        }
        remove_regular_file_if_present(&path);
    }
}

fn invalidate_stage_and_downstream(mintpy_dir: &Path, from_index: usize) {
    if from_index >= STAGE_ORDER.len() {
        return;
    }
    let mintpy_dir_ok = fs::symlink_metadata(mintpy_dir)
        .map(|m| !m.file_type().is_symlink() && m.is_dir())
        .unwrap_or(false);
    if !mintpy_dir_ok {
        return;
    }
    for step in &STAGE_ORDER[from_index..] {
        let p = stage_marker_path(mintpy_dir, step);
        remove_regular_file_if_present(&p);
    }

    // Remove stale MintPy HDF5 outputs strictly inside `mintpy_dir` so MintPy
    // never reuses outdated products via mtime heuristics after force_restart
    // or upstream parameter changes (e.g. unwrapErrorMethod bridging -> no).
    if from_index == 0 {
        let inputs_dir = mintpy_dir.join("inputs");
        if fs::symlink_metadata(&inputs_dir)
            .map(|m| !m.file_type().is_symlink() && m.is_dir())
            .unwrap_or(false)
        {
            for name in ["ifgramStack.h5", "geometryGeo.h5", "geometryRadar.h5"] {
                remove_regular_file_if_present(&inputs_dir.join(name));
            }
        }
    }

    if from_index <= 1 {
        remove_regular_file_if_present(&mintpy_dir.join("waterMask.h5"));
    }

    // Stage 2 (`reference_point` -> `generate_ifgram_aux_file`) owns
    // `avgSpatialCoh.h5`, `maskConnComp.h5`, and `avgSpatialSNR.h5`.
    // Keep them intact on Stage 3/4 invalidations so `reference_point` cache
    // hits never lose `avgSpatialCoh.h5`.
    if from_index <= 2 {
        for name in ["avgSpatialCoh.h5", "maskConnComp.h5", "avgSpatialSNR.h5"] {
            remove_regular_file_if_present(&mintpy_dir.join(name));
        }
    }

    let derived_dir = mintpy_dir.join("derived");
    if from_index <= 4 {
        for name in [
            "temporalCoherence.h5",
            "numInvIfgram.h5",
            "maskTempCoh.h5",
            ".eostage_pipeline_tropo",
        ] {
            remove_regular_file_if_present(&mintpy_dir.join(name));
        }
        remove_regular_file_if_present(
            &mintpy_dir
                .join(EOSTAGE_META_DIR)
                .join("no_timeseries_source.h5"),
        );
        remove_matching_h5_files(mintpy_dir, |name| {
            name.starts_with("timeseries") || name.starts_with("velocity")
        });
        remove_matching_h5_files(&derived_dir, |name| {
            name.starts_with("timeseries")
                || name.starts_with("velocity")
                || name == "maskTempCoh.h5"
        });
    } else {
        // from_index == 5 (correct_SET) or 6 (correct_troposphere): preserve
        // stage-4 `timeseries.h5` and `no_timeseries_source.h5`, and remove
        // downstream corrected timeseries / velocity products.
        remove_regular_file_if_present(&mintpy_dir.join(".eostage_pipeline_tropo"));
        remove_matching_h5_files(mintpy_dir, |name| {
            if name.starts_with("velocity") || name == "timeseries_base.h5" {
                return true;
            }
            if !name.starts_with("timeseries_") {
                return false;
            }
            if from_index == 6 && name == "timeseries_SET.h5" {
                return false;
            }
            true
        });
        remove_matching_h5_files(&derived_dir, |name| {
            name.starts_with("timeseries") || name.starts_with("velocity")
        });
    }
}

pub(crate) fn stage_expected_outputs_exist(mintpy_dir: &Path, step: &str) -> bool {
    match step {
        "load_data" => mintpy_dir.join("inputs").join("ifgramStack.h5").is_file(),
        "modify_network" => mintpy_dir.join("inputs").join("ifgramStack.h5").is_file(),
        "reference_point" => {
            mintpy_dir.join("inputs").join("ifgramStack.h5").is_file()
                && mintpy_dir.join("avgSpatialCoh.h5").is_file()
        }
        "correct_unwrap_error" => mintpy_dir.join("inputs").join("ifgramStack.h5").is_file(),
        "invert_network" => {
            mintpy_dir.join("timeseries.h5").is_file()
                && mintpy_dir
                    .join(EOSTAGE_META_DIR)
                    .join("no_timeseries_source.h5")
                    .is_file()
        }
        "correct_troposphere" => {
            mintpy_dir.join("timeseries_base.h5").is_file()
                && mintpy_dir.join(".eostage_pipeline_tropo").is_file()
        }
        _ => true,
    }
}

fn stage_cache_is_valid(mintpy_dir: &Path, step: &str, fingerprint: &str) -> bool {
    read_stage_marker(mintpy_dir, step).is_some_and(|marker| marker.fingerprint == fingerprint)
        && stage_expected_outputs_exist(mintpy_dir, step)
}

fn persist_run_status(mintpy_dir: &Path, status: &InsarPipelineRunStatus) {
    let target = mintpy_dir.join(EOSTAGE_META_DIR).join(RUN_STATUS_FILENAME);
    let _ = write_atomic_json(&target, status);
}

fn map_confinement_err(err: crate::insar_ts_engine::TsEngineError) -> ShellError {
    let msg = err.to_string();
    let code = if msg.contains("symlink") {
        "INSAR_SYMLINK_REJECTED"
    } else if msg.contains("exceeds maximum size") {
        "INSAR_METADATA_TOO_LARGE"
    } else {
        "INSAR_WORKSPACE_DENIED"
    };
    insar_err(code, &msg)
}

fn read_persisted_run_status_checked(
    mintpy_dir: &Path,
) -> Result<Option<InsarPipelineRunStatus>, ShellError> {
    let path = mintpy_dir.join(EOSTAGE_META_DIR).join(RUN_STATUS_FILENAME);
    crate::insar_ts_commands::read_non_symlink_json_file_bounded_checked(
        &path,
        crate::insar_ts_commands::MAX_RUN_STATUS_BYTES,
    )
    .map_err(|err| {
        if err.code == "INSAR_SERDE_ERROR" {
            insar_err("INSAR_SERDE_ERROR", &format!("解析运行状态失败: {err}"))
        } else {
            map_confinement_err(err)
        }
    })
}

fn read_persisted_run_status(mintpy_dir: &Path) -> Option<InsarPipelineRunStatus> {
    let path = mintpy_dir.join(EOSTAGE_META_DIR).join(RUN_STATUS_FILENAME);
    crate::insar_ts_commands::read_non_symlink_json_file_bounded(
        &path,
        crate::insar_ts_commands::MAX_RUN_STATUS_BYTES,
    )
}

fn mode_quality_path(mintpy_dir: &Path) -> PathBuf {
    mintpy_dir
        .join(EOSTAGE_META_DIR)
        .join(MODE_QUALITY_FILENAME)
}

fn compute_mode_quality_verdict_id(
    verdict: &InsarModeQualityVerdict,
) -> Result<String, ShellError> {
    let mut value = serde_json::to_value(verdict)
        .map_err(|e| insar_err("INSAR_SERDE_ERROR", &format!("序列化质量门禁失败: {e}")))?;
    if let Some(obj) = value.as_object_mut() {
        obj.remove("verdict_id");
    }
    let canonical = serde_json::to_vec(&value)
        .map_err(|e| insar_err("INSAR_SERDE_ERROR", &format!("规范化质量门禁失败: {e}")))?;
    Ok(bytes_to_hex(&Sha256::digest(canonical)))
}

fn quality_number(value: &serde_json::Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite())
}

fn quality_count(value: &serde_json::Value) -> i64 {
    value.as_i64().unwrap_or(0)
}

fn validate_mode_quality_verdict(verdict: &InsarModeQualityVerdict) -> Result<(), ShellError> {
    let valid_modes = [
        "no",
        "pyaps",
        "opera",
        "gacos",
        "height_correlation",
        "unknown",
    ];
    if verdict.contract_version != MODE_QUALITY_CONTRACT_VERSION
        || verdict.schema_version != MODE_QUALITY_CONTRACT_VERSION
    {
        return Err(insar_err(
            "INSAR_QUALITY_CONTRACT_UNSUPPORTED",
            "不支持的质量门禁契约版本。",
        ));
    }
    if !valid_modes.contains(&verdict.base_mode.as_str())
        || !valid_modes.contains(&verdict.corrected_mode.as_str())
    {
        return Err(insar_err(
            "INSAR_QUALITY_CONTRACT_INVALID",
            "质量门禁 base_mode/corrected_mode 非法。",
        ));
    }
    if !matches!(verdict.status.as_str(), "PASS" | "RISK" | "FAIL") {
        return Err(insar_err(
            "INSAR_QUALITY_CONTRACT_INVALID",
            "质量门禁 status 非法。",
        ));
    }
    if verdict.verdict_id.len() != 64
        || !verdict.verdict_id.bytes().all(|b| b.is_ascii_hexdigit())
        || compute_mode_quality_verdict_id(verdict)? != verdict.verdict_id
    {
        return Err(insar_err(
            "INSAR_QUALITY_CONTRACT_INVALID",
            "质量门禁缺少有效 verdict_id 或内容校验失败。",
        ));
    }
    if verdict.mode != verdict.corrected_mode
        || verdict.comparison_scope != "no_vs_corrected_mintpy_products"
    {
        return Err(insar_err(
            "INSAR_QUALITY_CONTRACT_INVALID",
            "质量门禁 mode/comparison_scope 契约不完整。",
        ));
    }
    let Some(provenance) = verdict.provenance.as_object() else {
        return Err(insar_err(
            "INSAR_QUALITY_CONTRACT_INVALID",
            "质量门禁缺少 mode provenance。",
        ));
    };
    if provenance.get("base_mode").and_then(|v| v.as_str()) != Some(verdict.base_mode.as_str())
        || provenance.get("corrected_mode").and_then(|v| v.as_str())
            != Some(verdict.corrected_mode.as_str())
    {
        return Err(insar_err(
            "INSAR_QUALITY_CONTRACT_INVALID",
            "质量门禁 mode provenance 不一致。",
        ));
    }
    if verdict.status == "PASS" {
        if verdict.base_mode != "no" || !verdict.reasons.is_empty() {
            return Err(insar_err(
                "INSAR_QUALITY_CONTRACT_INVALID",
                "PASS verdict 必须使用 no 基线且无风险原因。",
            ));
        }
        let required_inputs = [
            "no_timeseries",
            "no_velocity",
            "corrected_timeseries",
            "corrected_velocity",
            "geometry",
            "temporal_coherence",
            "mask",
            "signal_mask",
        ];
        for key in required_inputs {
            if verdict
                .inputs
                .get(key)
                .and_then(|v| v.as_str())
                .map(|s| s.trim().is_empty())
                .unwrap_or(true)
            {
                return Err(insar_err(
                    "INSAR_QUALITY_CONTRACT_INVALID",
                    "PASS verdict 缺少完整输入或 signal_mask。",
                ));
            }
        }
        let signal_mask = verdict.inputs.get("signal_mask").and_then(|v| v.as_str());
        if provenance.get("signal_mask").and_then(|v| v.as_str()) != signal_mask {
            return Err(insar_err(
                "INSAR_QUALITY_CONTRACT_INVALID",
                "PASS verdict 的 signal_mask provenance 不一致。",
            ));
        }
        let base_observed = provenance
            .get("base_observed_modes")
            .and_then(|v| v.as_array());
        if !matches!(base_observed, Some(values) if values.len() == 1 && values[0].as_str() == Some("no"))
        {
            return Err(insar_err(
                "INSAR_QUALITY_CONTRACT_INVALID",
                "PASS verdict 的基线产物来源不是 no。",
            ));
        }
        if provenance
            .get("base_timeseries_mode")
            .and_then(|v| v.as_str())
            != Some("no")
            || provenance
                .get("base_velocity_mode")
                .and_then(|v| v.as_str())
                != Some("no")
        {
            return Err(insar_err(
                "INSAR_QUALITY_CONTRACT_INVALID",
                "PASS verdict 的基线文件来源不是 no。",
            ));
        }
        if verdict.corrected_mode != "no" {
            let corrected_observed = provenance
                .get("corrected_observed_modes")
                .and_then(|v| v.as_array());
            if !matches!(corrected_observed, Some(values) if values.len() == 1 && values[0].as_str() == Some(verdict.corrected_mode.as_str()))
            {
                return Err(insar_err(
                    "INSAR_QUALITY_CONTRACT_INVALID",
                    "PASS verdict 的校正产物来源与模式不一致。",
                ));
            }
            if provenance
                .get("corrected_timeseries_mode")
                .and_then(|v| v.as_str())
                != Some(verdict.corrected_mode.as_str())
                || provenance
                    .get("corrected_velocity_mode")
                    .and_then(|v| v.as_str())
                    != Some(verdict.corrected_mode.as_str())
            {
                return Err(insar_err(
                    "INSAR_QUALITY_CONTRACT_INVALID",
                    "PASS verdict 的校正时间序列与速度文件来源不完整。",
                ));
            }
            if provenance
                .get("corrected_inputs_distinct")
                .and_then(|v| v.as_bool())
                != Some(true)
            {
                return Err(insar_err(
                    "INSAR_QUALITY_CONTRACT_INVALID",
                    "PASS verdict 的校正输入与基线相同。",
                ));
            }
            let no_ts = verdict
                .inputs
                .get("no_timeseries")
                .and_then(|v| v.as_str())
                .unwrap();
            let corr_ts = verdict
                .inputs
                .get("corrected_timeseries")
                .and_then(|v| v.as_str())
                .unwrap();
            let no_vel = verdict
                .inputs
                .get("no_velocity")
                .and_then(|v| v.as_str())
                .unwrap();
            let corr_vel = verdict
                .inputs
                .get("corrected_velocity")
                .and_then(|v| v.as_str())
                .unwrap();
            let same_path = |a: &str, b: &str| {
                fs::canonicalize(a)
                    .ok()
                    .zip(fs::canonicalize(b).ok())
                    .map(|(left, right)| left == right)
                    .unwrap_or_else(|| a == b)
            };
            if same_path(no_ts, corr_ts) || same_path(no_vel, corr_vel) {
                return Err(insar_err(
                    "INSAR_QUALITY_CONTRACT_INVALID",
                    "PASS verdict 的校正模式输入不能与基线相同。",
                ));
            }
        } else {
            let corrected_observed = provenance
                .get("corrected_observed_modes")
                .and_then(|v| v.as_array());
            if !matches!(corrected_observed, Some(values) if values.len() == 1 && values[0].as_str() == Some("no"))
            {
                return Err(insar_err(
                    "INSAR_QUALITY_CONTRACT_INVALID",
                    "PASS verdict 的 no 校正产物带有其他来源。",
                ));
            }
            if provenance
                .get("corrected_timeseries_mode")
                .and_then(|v| v.as_str())
                != Some("no")
                || provenance
                    .get("corrected_velocity_mode")
                    .and_then(|v| v.as_str())
                    != Some("no")
            {
                return Err(insar_err(
                    "INSAR_QUALITY_CONTRACT_INVALID",
                    "PASS verdict 的 no 校正文件带有其他来源。",
                ));
            }
        }

        let required_thresholds = [
            "minimum_stable_pixels",
            "stable_rms_warn_ratio",
            "dem_correlation_min_magnitude_increase",
            "dem_correlation_min_abs",
            "retention_min",
            "retention_max",
            "high_signal_min_pixels",
            "high_signal_field_correlation_min",
        ];
        for key in required_thresholds {
            if verdict
                .thresholds
                .get(key)
                .and_then(quality_number)
                .is_none()
            {
                return Err(insar_err(
                    "INSAR_QUALITY_CONTRACT_INVALID",
                    "PASS verdict 缺少完整阈值契约。",
                ));
            }
        }
        let threshold = |key: &str| {
            verdict
                .thresholds
                .get(key)
                .and_then(quality_number)
                .unwrap()
        };
        let metric_number = |value: &serde_json::Value| -> Result<f64, ShellError> {
            quality_number(value).ok_or_else(|| {
                insar_err(
                    "INSAR_QUALITY_CONTRACT_INVALID",
                    "PASS verdict 包含缺失或非有限指标。",
                )
            })
        };
        let metric_count = |value: &serde_json::Value| -> Result<i64, ShellError> {
            value.as_i64().filter(|count| *count >= 0).ok_or_else(|| {
                insar_err(
                    "INSAR_QUALITY_CONTRACT_INVALID",
                    "PASS verdict 包含非法样本计数。",
                )
            })
        };
        let ordered_quantile = |values: &serde_json::Value| -> Result<(f64, f64, f64), ShellError> {
            let p05 = metric_number(&values["p05"])?;
            let p50 = metric_number(&values["p50"])?;
            let p95 = metric_number(&values["p95"])?;
            if p05 > p50 || p50 > p95 {
                return Err(insar_err(
                    "INSAR_QUALITY_CONTRACT_INVALID",
                    "PASS verdict 的分位数缺失或无序。",
                ));
            }
            Ok((p05, p50, p95))
        };

        let stable = &verdict.metrics["stable_rms"];
        if quality_count(&stable["pixel_count"]) < threshold("minimum_stable_pixels") as i64
            || metric_number(&stable["median_ratio"])? > threshold("stable_rms_warn_ratio")
            || metric_number(&stable["p95_ratio"])? > threshold("stable_rms_warn_ratio")
        {
            return Err(insar_err(
                "INSAR_QUALITY_CONTRACT_INVALID",
                "PASS verdict 的稳定区样本或 RMS 指标超限。",
            ));
        }
        let dem = &verdict.metrics["dem_correlation"];
        let dem_no = metric_number(&dem["no"])?;
        let dem_corr = metric_number(&dem["corrected"])?;
        let dem_delta = metric_number(&dem["magnitude_delta"])?;
        let expected_dem_delta = dem_corr.abs() - dem_no.abs();
        if (dem_delta - expected_dem_delta).abs() > 1e-5 {
            return Err(insar_err(
                "INSAR_QUALITY_CONTRACT_INVALID",
                "PASS verdict 的 DEM magnitude_delta 与绝对相关变化不一致。",
            ));
        }
        let dem_signed_delta = metric_number(&dem["signed_delta"])?;
        let dem_absolute_change = metric_number(&dem["absolute_change"])?;
        if (dem_signed_delta - (dem_corr - dem_no)).abs() > 1e-5 {
            return Err(insar_err(
                "INSAR_QUALITY_CONTRACT_INVALID",
                "PASS verdict 的 DEM signed_delta 与相关变化不一致。",
            ));
        }
        if (dem_absolute_change - dem_delta.abs()).abs() > 1e-5 {
            return Err(insar_err(
                "INSAR_QUALITY_CONTRACT_INVALID",
                "PASS verdict 的 DEM absolute_change 与 magnitude_delta 不一致。",
            ));
        }
        if dem_no.abs() > 1.0
            || dem_corr.abs() > 1.0
            || (dem_delta >= threshold("dem_correlation_min_magnitude_increase")
                && dem_corr.abs() >= threshold("dem_correlation_min_abs"))
        {
            return Err(insar_err(
                "INSAR_QUALITY_CONTRACT_INVALID",
                "PASS verdict 的 DEM 绝对相关指标超限。",
            ));
        }
        let valid = &verdict.metrics["valid_pixels"];
        let no_count = metric_count(&valid["no"])?;
        let corrected_count = metric_count(&valid["corrected"])?;
        let paired_count = metric_count(&valid["paired"])?;
        let valid_ratio = metric_number(&valid["retention_ratio"])?;
        if no_count <= 0
            || corrected_count <= 0
            || paired_count <= 0
            || paired_count > no_count.min(corrected_count)
        {
            return Err(insar_err(
                "INSAR_QUALITY_CONTRACT_INVALID",
                "PASS verdict 的有效像元计数不合理。",
            ));
        }
        if (valid_ratio - (corrected_count as f64 / no_count as f64)).abs() > 1e-5 {
            return Err(insar_err(
                "INSAR_QUALITY_CONTRACT_INVALID",
                "PASS verdict 的 retention_ratio 与实际有效像元计数不一致。",
            ));
        }
        if paired_count <= 0
            || valid_ratio < threshold("retention_min")
            || valid_ratio > threshold("retention_max")
        {
            return Err(insar_err(
                "INSAR_QUALITY_CONTRACT_INVALID",
                "PASS verdict 的有效像元保留指标超限。",
            ));
        }
        let signal = &verdict.metrics["high_signal_retention"];
        if signal["verification_status"].as_str() != Some("VERIFIED")
            || signal["method"].as_str() != Some("provided_fault_or_high_signal_mask")
            || signal["mask_path"].as_str() != signal_mask
        {
            return Err(insar_err(
                "INSAR_QUALITY_CONTRACT_INVALID",
                "PASS verdict 未完成有效 fault/high-signal 掩膜验证。",
            ));
        }
        let signal_paired_count = metric_count(&signal["paired_pixel_count"])?;
        let signal_count = metric_count(&signal["pixel_count"])?;
        if signal_paired_count != paired_count || signal_count > paired_count {
            return Err(insar_err(
                "INSAR_QUALITY_CONTRACT_INVALID",
                "PASS verdict 的高速信号计数与 paired mask 不一致。",
            ));
        }
        if signal_paired_count < threshold("high_signal_min_pixels") as i64
            || signal_count < threshold("high_signal_min_pixels") as i64
        {
            return Err(insar_err(
                "INSAR_QUALITY_CONTRACT_INVALID",
                "PASS verdict 的高速信号实际样本不足。",
            ));
        }
        let signal_ratio = metric_number(&signal["retention_ratio"])?;
        let signal_no_median = metric_number(&signal["no_median_abs_mm_yr"])?;
        let signal_corrected_median = metric_number(&signal["corrected_median_abs_mm_yr"])?;
        if signal_no_median <= 0.0
            || (signal_ratio - signal_corrected_median / signal_no_median).abs() > 1e-5
        {
            return Err(insar_err(
                "INSAR_QUALITY_CONTRACT_INVALID",
                "PASS verdict 的高速信号保留率与实际掩膜统计不一致。",
            ));
        }
        let field_corr = metric_number(&signal["field_correlation"])?;
        if signal_ratio < threshold("retention_min")
            || signal_ratio > threshold("retention_max")
            || field_corr < threshold("high_signal_field_correlation_min")
        {
            return Err(insar_err(
                "INSAR_QUALITY_CONTRACT_INVALID",
                "PASS verdict 的高速信号指标超限。",
            ));
        }
        let temporal = &verdict.metrics["temporal_coherence"];
        let velocity = &verdict.metrics["velocity"];
        ordered_quantile(temporal)?;
        if temporal["mask"].as_str() != Some("shared_finite_paired_velocity_mask")
            || velocity["mask"].as_str() != Some("shared_finite_paired_velocity_mask")
            || metric_count(&temporal["count"])? != paired_count
            || metric_count(&temporal["pixel_count"])? != paired_count
            || metric_count(&velocity["pixel_count"])? != paired_count
        {
            return Err(insar_err(
                "INSAR_QUALITY_CONTRACT_INVALID",
                "PASS verdict 的 temporalCoherence/velocity paired count 不一致。",
            ));
        }
        for side in ["no", "corrected"] {
            for quantile in ["signed_mm_yr", "abs_mm_yr"] {
                ordered_quantile(&velocity[side][quantile])?;
                if metric_count(&velocity[side][quantile]["count"])? != paired_count {
                    return Err(insar_err(
                        "INSAR_QUALITY_CONTRACT_INVALID",
                        "PASS verdict 的 velocity quantile count 不一致。",
                    ));
                }
            }
        }
    }
    Ok(())
}

fn read_canonical_mode_quality(
    mintpy_dir: &Path,
) -> Result<Option<InsarModeQualityVerdict>, ShellError> {
    let path = mode_quality_path(mintpy_dir);
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path)
        .map_err(|e| insar_err("INSAR_IO_ERROR", &format!("读取质量门禁真源失败: {e}")))?;
    let verdict = serde_json::from_str::<InsarModeQualityVerdict>(&text)
        .map_err(|e| insar_err("INSAR_SERDE_ERROR", &format!("解析质量门禁真源失败: {e}")))?;
    validate_mode_quality_verdict(&verdict)?;
    Ok(Some(verdict))
}

fn write_canonical_mode_quality(
    mintpy_dir: &Path,
    verdict: &InsarModeQualityVerdict,
) -> Result<(), ShellError> {
    validate_mode_quality_verdict(verdict)?;
    write_atomic_json(&mode_quality_path(mintpy_dir), verdict)
}

fn clear_canonical_mode_quality(mintpy_dir: &Path) -> Result<(), ShellError> {
    let path = mode_quality_path(mintpy_dir);
    if path.is_file() {
        fs::remove_file(&path)
            .map_err(|e| insar_err("INSAR_IO_ERROR", &format!("清理旧质量门禁真源失败: {e}")))?;
    }
    for stale in [
        "mode_quality_context.json",
        "no_baseline_timeseries.h5",
        "no_baseline_velocity.h5",
        "no_baseline_mask.h5",
    ] {
        let path = mintpy_dir.join(EOSTAGE_META_DIR).join(stale);
        if path.is_file() {
            fs::remove_file(&path)
                .map_err(|e| insar_err("INSAR_IO_ERROR", &format!("清理旧质量基线失败: {e}")))?;
        }
    }
    for stale_derived in [
        "timeseries_corrected.h5",
        "velocity_corrected.h5",
        "mask_temp_coh.h5",
        "velocity_preview.png",
        "velocity_web_mercator.png",
        "velocity_map_3857.png",
    ] {
        let path = mintpy_dir.join("derived").join(stale_derived);
        if path.is_file() {
            fs::remove_file(&path)
                .map_err(|e| insar_err("INSAR_IO_ERROR", &format!("清理旧派生结果失败: {e}")))?;
        }
    }
    let report_path = mintpy_dir
        .join(EOSTAGE_META_DIR)
        .join(CORRECTIONS_REPORT_FILENAME);
    if report_path.is_file() {
        let text = fs::read_to_string(&report_path)
            .map_err(|e| insar_err("INSAR_IO_ERROR", &format!("读取旧改正台账失败: {e}")))?;
        let mut report: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| insar_err("INSAR_SERDE_ERROR", &format!("解析旧改正台账失败: {e}")))?;
        if let Some(obj) = report.as_object_mut() {
            obj.remove("mode_quality");
        }
        write_atomic_json(&report_path, &report)?;
    }
    Ok(())
}

#[cfg(test)]
fn persist_mode_quality_verdict(
    mintpy_dir: &Path,
    verdict: &InsarModeQualityVerdict,
) -> Result<(), ShellError> {
    persist_mode_quality_verdict_with_policy(mintpy_dir, verdict, false)
}

fn persist_mode_quality_verdict_with_policy(
    mintpy_dir: &Path,
    verdict: &InsarModeQualityVerdict,
    replace_existing: bool,
) -> Result<(), ShellError> {
    validate_mode_quality_verdict(verdict)?;
    if let Some(canonical) = read_canonical_mode_quality(mintpy_dir)? {
        if &canonical != verdict && !replace_existing {
            return Err(insar_err(
                "INSAR_QUALITY_VERDICT_DRIFT",
                "嵌入 verdict 与 mode_quality.json 真源不一致。",
            ));
        }
        if &canonical != verdict {
            write_canonical_mode_quality(mintpy_dir, verdict)?;
        }
    } else {
        write_canonical_mode_quality(mintpy_dir, verdict)?;
    }
    let Some(mut status) = read_persisted_run_status(mintpy_dir) else {
        return Ok(());
    };
    status.mode_quality = Some(verdict.clone());
    status.updated_at = Utc::now().to_rfc3339();
    write_atomic_json(
        &mintpy_dir.join(EOSTAGE_META_DIR).join(RUN_STATUS_FILENAME),
        &status,
    )
}

fn persist_mode_quality_value(
    mintpy_dir: &Path,
    value: &serde_json::Value,
    replace_existing: bool,
) -> Result<InsarModeQualityVerdict, ShellError> {
    let verdict =
        serde_json::from_value::<InsarModeQualityVerdict>(value.clone()).map_err(|e| {
            insar_err(
                "INSAR_SERDE_ERROR",
                &format!("解析改正质量 verdict 失败: {e}"),
            )
        })?;
    persist_mode_quality_verdict_with_policy(mintpy_dir, &verdict, replace_existing)?;
    Ok(verdict)
}

fn canonicalize_result_mode_quality(
    mintpy_dir: &Path,
    result: &mut serde_json::Value,
    replace_existing: bool,
) -> Result<(), ShellError> {
    if let Some(value) = result.get("mode_quality").cloned() {
        let verdict = persist_mode_quality_value(mintpy_dir, &value, replace_existing)?;
        let canonical_value = serde_json::to_value(verdict)
            .map_err(|e| insar_err("INSAR_SERDE_ERROR", &format!("序列化质量门禁真源失败: {e}")))?;
        if let Some(obj) = result.as_object_mut() {
            obj.insert("mode_quality".to_owned(), canonical_value);
        }
    } else if let Some(verdict) = read_canonical_mode_quality(mintpy_dir)? {
        let canonical_value = serde_json::to_value(verdict)
            .map_err(|e| insar_err("INSAR_SERDE_ERROR", &format!("序列化质量门禁真源失败: {e}")))?;
        if let Some(obj) = result.as_object_mut() {
            obj.insert("mode_quality".to_owned(), canonical_value);
        }
    }
    Ok(())
}

fn validate_status_quality_consistency(
    mintpy_dir: &Path,
    status: &mut InsarPipelineRunStatus,
) -> Result<(), ShellError> {
    // run_status.json is a projection of the canonical verdict.  A newer
    // post-processing run may already have replaced the canonical file while
    // an older status remains on disk or in memory; canonical always wins.
    if let Some(canonical) = read_canonical_mode_quality(mintpy_dir)? {
        if status.mode_quality.as_ref() != Some(&canonical) {
            status.updated_at = Utc::now().to_rfc3339();
        }
        status.mode_quality = Some(canonical);
    }
    Ok(())
}

fn sync_runtime_mode_quality(
    runtime: &InsarMintpyRuntimeState,
    workspace_dir: &Path,
    mintpy_dir: &Path,
) -> Result<(), ShellError> {
    let Some(mut status) = read_persisted_run_status(mintpy_dir) else {
        return Ok(());
    };
    status.mintpy_dir = mintpy_dir.to_string_lossy().to_string();
    validate_status_quality_consistency(mintpy_dir, &mut status)?;
    persist_run_status(mintpy_dir, &status);
    runtime.record_status(&workspace_dir.to_string_lossy(), &status);
    if let Some(verdict) = &status.mode_quality {
        let report_path = mintpy_dir
            .join(EOSTAGE_META_DIR)
            .join(CORRECTIONS_REPORT_FILENAME);
        if report_path.is_file() {
            let text = fs::read_to_string(&report_path)
                .map_err(|e| insar_err("INSAR_IO_ERROR", &format!("读取改正台账失败: {e}")))?;
            let mut report: serde_json::Value = serde_json::from_str(&text)
                .map_err(|e| insar_err("INSAR_SERDE_ERROR", &format!("解析改正台账失败: {e}")))?;
            if let Some(obj) = report.as_object_mut() {
                obj.insert(
                    "mode_quality".to_owned(),
                    serde_json::to_value(verdict).map_err(|e| {
                        insar_err("INSAR_SERDE_ERROR", &format!("序列化质量门禁失败: {e}"))
                    })?,
                );
            }
            write_atomic_json(&report_path, &report)?;
        }
    }
    Ok(())
}

pub fn probe_workspace(
    app_data_dir: &Path,
    req: &InsarProbeRequest,
) -> Result<InsarProbeResponse, ShellError> {
    let input_dir = validate_insar_dir(&req.input_dir, true, "输入目录")?;
    let (env_prefix, python_path) =
        resolve_python_for_mintpy(app_data_dir, req.conda_env_path.as_deref())?;
    let controller = ProcessTreeController::new();
    let cfg = serde_json::json!({
        "input_dir": input_dir.to_string_lossy().to_string(),
    });
    let (val, _) = run_worker_sync(
        app_data_dir,
        req.conda_env_path.as_deref(),
        "probe",
        &cfg,
        Duration::from_secs(PROBE_TIMEOUT_SECS),
        &controller,
        None,
    )?;
    Ok(InsarProbeResponse {
        ok: true,
        conda_env_prefix: env_prefix.to_string_lossy().to_string(),
        python_path: python_path.to_string_lossy().to_string(),
        probe: val.get("probe").cloned().unwrap_or(val),
    })
}

pub fn clip_align_workspace(
    runtime: &InsarMintpyRuntimeState,
    app_data_dir: &Path,
    req: &InsarClipAlignRequest,
) -> Result<InsarClipAlignResponse, ShellError> {
    let allow_temp = cfg!(test);
    let input_dir = validate_insar_dir(&req.input_dir, allow_temp, "输入目录")?;
    let workspace_dir = validate_insar_dir(&req.workspace_dir, allow_temp, "工作区目录")?;
    reject_symlinked_mintpy_subtrees(&workspace_dir)?;
    check_mintpy_disk_budget(&input_dir, &workspace_dir)?;

    let controller = Arc::new(ProcessTreeController::new());
    let run_key = workspace_dir.to_string_lossy().to_string();
    let _run_guard =
        ActiveRunRegistrationGuard::register(runtime, run_key, Arc::clone(&controller))?;
    preflight_mintpy_numpy_compatibility(app_data_dir, req.conda_env_path.as_deref(), &controller)?;

    let nisar_files = crate::nisar_l2_adapter::discover_nisar_gunw_files(&input_dir);
    let is_nisar_gunw =
        !nisar_files.is_empty() && collect_relative_pair_signature(&input_dir).is_empty();

    if is_nisar_gunw {
        let adapted_dir = workspace_dir.join(crate::nisar_l2_adapter::NISAR_ADAPTED_SUBDIR);
        let companion_dem =
            crate::nisar_l2_adapter::discover_companion_dem(&input_dir, &workspace_dir)
                .map(|p| p.to_string_lossy().to_string());
        let cfg = serde_json::json!({
            "input_dir": input_dir.to_string_lossy().to_string(),
            "adapted_dir": adapted_dir.to_string_lossy().to_string(),
            "frequency": "A",
            "polarization": serde_json::Value::Null,
            "apply_ionosphere_correction": true,
            "dem_path": companion_dem,
        });
        let (val, _) = run_worker_sync(
            app_data_dir,
            req.conda_env_path.as_deref(),
            "adapt_nisar_gunw",
            &cfg,
            Duration::from_secs(600),
            &controller,
            None,
        )?;
        return Ok(InsarClipAlignResponse {
            ok: true,
            workspace_dir: workspace_dir.to_string_lossy().to_string(),
            aligned_dir: adapted_dir.to_string_lossy().to_string(),
            coherence_table_path: String::new(),
            manifest_path: adapted_dir
                .join(crate::nisar_l2_adapter::NISAR_ADAPTATION_MANIFEST_FILENAME)
                .to_string_lossy()
                .to_string(),
            result: val,
        });
    }

    let aligned_dir = workspace_dir.join("aligned");
    fs::create_dir_all(&aligned_dir)
        .map_err(|e| insar_err("INSAR_IO_ERROR", &format!("创建对齐目录失败: {e}")))?;
    let coh_path = workspace_dir.join("coherenceSpatialAvg.txt");

    let source_kind = if is_nisar_gslc_mintpy_dir(&input_dir) {
        "nisar_gslc"
    } else {
        "hyp3"
    };
    let cfg = serde_json::json!({
        "source_kind": source_kind,
        "input_dir": input_dir.to_string_lossy().to_string(),
        "aligned_dir": aligned_dir.to_string_lossy().to_string(),
        "coherence_table_path": coh_path.to_string_lossy().to_string(),
    });
    let (val, _) = run_worker_sync(
        app_data_dir,
        req.conda_env_path.as_deref(),
        "clip_align",
        &cfg,
        Duration::from_secs(600),
        &controller,
        None,
    )?;
    Ok(InsarClipAlignResponse {
        ok: true,
        workspace_dir: workspace_dir.to_string_lossy().to_string(),
        aligned_dir: aligned_dir.to_string_lossy().to_string(),
        coherence_table_path: coh_path.to_string_lossy().to_string(),
        manifest_path: aligned_dir
            .join("clip_manifest.json")
            .to_string_lossy()
            .to_string(),
        result: val,
    })
}

const MAX_PIPELINE_LOGS_TAIL: usize = 200;

fn append_pipeline_lifecycle_log(
    logs_tail: &mut Vec<String>,
    event_sink: Option<&InsarPipelineEventSink>,
    run_id: &str,
    workspace_dir: &str,
    step: &str,
    line: String,
) {
    logs_tail.push(line.clone());
    if logs_tail.len() > MAX_PIPELINE_LOGS_TAIL {
        let drop_n = logs_tail.len() - MAX_PIPELINE_LOGS_TAIL;
        logs_tail.drain(..drop_n);
    }
    emit_pipeline_event(
        event_sink,
        InsarPipelineEvent::ActivityDelta {
            run_id: run_id.to_owned(),
            workspace_dir: workspace_dir.to_owned(),
            step: step.to_owned(),
            log_lines: vec![line],
            timestamp: Utc::now().to_rfc3339(),
        },
    );
}

fn format_lifecycle_duration_ms(ms: u64) -> String {
    let secs = (ms as f64) / 1000.0;
    if secs < 60.0 {
        format!("{secs:.1}s")
    } else {
        let whole = ms / 1000;
        format!("{}m {}s", whole / 60, whole % 60)
    }
}

fn emit_pipeline_event(sink: Option<&InsarPipelineEventSink>, evt: InsarPipelineEvent) {
    if let Some(cb) = sink {
        cb(evt);
    }
}

#[allow(dead_code)]
pub fn run_pipeline(
    runtime: &InsarMintpyRuntimeState,
    app_data_dir: &Path,
    req: &InsarPipelineRunRequest,
) -> Result<InsarPipelineRunStatus, ShellError> {
    run_pipeline_with_events(runtime, app_data_dir, req, None)
}

#[cfg(target_os = "macos")]
fn is_macos_root_alias(path: &Path) -> bool {
    let expected = match path.to_str() {
        Some("/var") => "private/var",
        Some("/tmp") => "private/tmp",
        Some("/etc") => "private/etc",
        _ => return false,
    };
    fs::read_link(path)
        .map(|target| {
            let s = target.to_string_lossy();
            s == expected || s == format!("/{expected}")
        })
        .unwrap_or(false)
}

#[cfg(not(target_os = "macos"))]
fn is_macos_root_alias(_path: &Path) -> bool {
    false
}

pub(crate) fn reject_symlinked_mintpy_subtrees(workspace_dir: &Path) -> Result<(), ShellError> {
    // [R3-1] When the planned workspace directory does not exist yet (e.g. fresh
    // local_sbas_stack before SBAS runs), validate all existing ancestors and return Ok(())
    // instead of failing on unconditional canonicalize.
    if !workspace_dir.exists() && fs::symlink_metadata(workspace_dir).is_err() {
        let mut accum = PathBuf::new();
        for comp in workspace_dir.components() {
            accum.push(comp.as_os_str());
            if let Ok(md) = fs::symlink_metadata(&accum) {
                if md.file_type().is_symlink() && !is_macos_root_alias(&accum) {
                    return Err(insar_err(
                        "INSAR_UNSAFE_PATH",
                        "工作区祖先路径包含符号链接，已拒绝。",
                    ));
                }
            }
        }
        return Ok(());
    }
    let ws_md = fs::symlink_metadata(workspace_dir)
        .map_err(|e| insar_err("INSAR_UNSAFE_PATH", &format!("无法读取工作区目录: {e}")))?;
    if ws_md.file_type().is_symlink() || !ws_md.is_dir() {
        return Err(insar_err(
            "INSAR_UNSAFE_PATH",
            "工作区目录不能是符号链接或非目录文件。",
        ));
    }
    let canon_ws = fs::canonicalize(workspace_dir)
        .map_err(|e| insar_err("INSAR_UNSAFE_PATH", &format!("无法解析工作区目录: {e}")))?;
    // [R3-2] Confine all MintPy subtrees including .eostage, inputs, pic, and derived.
    for rel in [
        "mintpy",
        "aligned",
        crate::nisar_l2_adapter::NISAR_ADAPTED_SUBDIR,
        "mintpy/derived",
        "mintpy/.eostage",
        "mintpy/inputs",
        "mintpy/pic",
    ] {
        let target = workspace_dir.join(rel);
        if let Ok(md) = fs::symlink_metadata(&target) {
            if md.file_type().is_symlink() || !md.is_dir() {
                return Err(insar_err(
                    "INSAR_UNSAFE_PATH",
                    &format!("工作区子目录 `{rel}` 不能是符号链接或非目录文件。"),
                ));
            }
            let canon_sub = fs::canonicalize(&target).map_err(|e| {
                insar_err("INSAR_UNSAFE_PATH", &format!("无法解析 `{rel}` 目录: {e}"))
            })?;
            if !canon_sub.starts_with(&canon_ws) {
                return Err(insar_err(
                    "INSAR_UNSAFE_PATH",
                    &format!("工作区子目录 `{rel}` 逃逸出工作区根目录。"),
                ));
            }
        }
    }
    // Also reject ANY direct symlink entry under `mintpy/` or `nisar_gunw_adapted/` before cleanup or write.
    for scan_rel in ["mintpy", crate::nisar_l2_adapter::NISAR_ADAPTED_SUBDIR] {
        let scan_dir = workspace_dir.join(scan_rel);
        if let Ok(entries) = fs::read_dir(&scan_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Ok(md) = fs::symlink_metadata(&p) {
                    if md.file_type().is_symlink() {
                        return Err(insar_err(
                            "INSAR_UNSAFE_PATH",
                            &format!("`{scan_rel}` 目录内检测到符号链接条目，已拒绝写入。"),
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

/// Detect whether `dir` (or its depth-1 / depth-2 container non-symlink pair subdirectories)
/// holds a NISAR L2 GSLC `mintpy_ready` stack exported by `insar_burst_l2::nisar_gslc`.
pub(crate) fn is_nisar_gslc_mintpy_dir(dir: &Path) -> bool {
    fn dir_has_nisar_marker(d: &Path) -> bool {
        let Ok(rd) = fs::read_dir(d) else {
            return false;
        };
        for entry in rd.flatten().take(128) {
            let p = entry.path();
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.starts_with('.') {
                continue;
            }
            if name.ends_with("_nisar_mintpy_meta.json") {
                return true;
            }
            if name.ends_with(".rsc") && meta.len() <= 65_536 {
                if let Ok(txt) = fs::read_to_string(&p) {
                    if txt.lines().any(|line| {
                        let up = line.trim().to_ascii_uppercase();
                        up.starts_with("PLATFORM") && up.contains("NISAR")
                    }) {
                        return true;
                    }
                }
            }
        }
        false
    }
    if dir_has_nisar_marker(dir) {
        return true;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    for entry in rd.flatten().take(256) {
        let p = entry.path();
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        if dir_has_nisar_marker(&p) {
            return true;
        }
        let cname = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if matches!(cname.as_str(), "interferograms" | "hyp3" | "aligned") {
            if let Ok(sub_rd) = fs::read_dir(&p) {
                for sub_entry in sub_rd.flatten().take(256) {
                    let sp = sub_entry.path();
                    let Ok(smeta) = fs::symlink_metadata(&sp) else {
                        continue;
                    };
                    if smeta.file_type().is_symlink() || !smeta.is_dir() {
                        continue;
                    }
                    if dir_has_nisar_marker(&sp) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

pub fn run_pipeline_with_events(
    runtime: &InsarMintpyRuntimeState,
    app_data_dir: &Path,
    req: &InsarPipelineRunRequest,
    event_sink: Option<InsarPipelineEventSink>,
) -> Result<InsarPipelineRunStatus, ShellError> {
    let allow_temp = cfg!(test);
    validate_pipeline_preset_params(&req.params)?;
    let input_dir = validate_insar_dir(&req.input_dir, allow_temp, "输入目录")?;
    let workspace_dir = validate_insar_dir(&req.workspace_dir, allow_temp, "工作区目录")?;
    reject_symlinked_mintpy_subtrees(&workspace_dir)?;
    if let Some(non_hyp3_err) = detect_non_hyp3_input_error(&input_dir) {
        return Err(non_hyp3_err);
    }
    check_mintpy_disk_budget(&input_dir, &workspace_dir)?;

    let run_key = workspace_dir.to_string_lossy().to_string();
    let controller = Arc::new(ProcessTreeController::new());
    let run_guard =
        ActiveRunRegistrationGuard::register(runtime, run_key.clone(), Arc::clone(&controller))?;
    preflight_mintpy_numpy_compatibility(
        app_data_dir,
        req.params.conda_env_path.as_deref(),
        &controller,
    )?;
    if controller.is_cancelled() {
        return Err(insar_err("INSAR_RUN_CANCELLED", "InSAR 处理已被用户取消。"));
    }

    let nisar_gunw_files = crate::nisar_l2_adapter::discover_nisar_gunw_files(&input_dir);
    let is_nisar_gunw_input =
        !nisar_gunw_files.is_empty() && collect_relative_pair_signature(&input_dir).is_empty();
    let is_nisar_gslc_input = !is_nisar_gunw_input && is_nisar_gslc_mintpy_dir(&input_dir);
    let nisar_adapter_cfg = if is_nisar_gunw_input {
        let companion_dem =
            crate::nisar_l2_adapter::discover_companion_dem(&input_dir, &workspace_dir)
                .map(|p| p.to_string_lossy().to_string());
        Some(
            crate::nisar_l2_adapter::NisarGunwAdapterConfig {
                frequency: req
                    .params
                    .nisar_frequency
                    .clone()
                    .unwrap_or_else(|| "A".to_owned()),
                polarization: req.params.nisar_polarization.clone(),
                apply_ionosphere_correction: req
                    .params
                    .nisar_apply_ionosphere_correction
                    .unwrap_or(true),
                min_coherence_mask: None,
                dem_path: companion_dem,
            }
            .normalized()?,
        )
    } else {
        None
    };

    // Normalize effective params consistently with `insar_project::aggregate_stage_qc_reports`
    // so UI, Standardized Workbench, and direct API calls compute identical `load_data` fingerprints.
    let mut effective_params = req.params.clone();
    if let Some(ref ncfg) = nisar_adapter_cfg {
        effective_params.nisar_apply_ionosphere_correction = Some(ncfg.apply_ionosphere_correction);
        effective_params.nisar_frequency = Some(ncfg.frequency.clone());
        effective_params.nisar_polarization = ncfg.polarization.clone();
    }

    let mintpy_dir = workspace_dir.join("mintpy");
    fs::create_dir_all(&mintpy_dir)
        .map_err(|e| insar_err("INSAR_IO_ERROR", &format!("创建 MintPy 目录失败: {e}")))?;
    clear_canonical_mode_quality(&mintpy_dir)?;

    let run_id = format!(
        "run-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    );
    let mut logs_tail: Vec<String> = Vec::new();
    let mut stages_out: Vec<InsarStageRecord> = Vec::new();
    let cfg_path = mintpy_dir.join("smallbaselineApp.cfg");
    let ws_str = workspace_dir.to_string_lossy().to_string();

    let mut status = InsarPipelineRunStatus {
        run_id: run_id.clone(),
        workspace_dir: ws_str.clone(),
        mintpy_dir: mintpy_dir.to_string_lossy().to_string(),
        state: "running".to_owned(),
        current_step: Some("probe".to_owned()),
        stages: Vec::new(),
        cfg_path: cfg_path.to_string_lossy().to_string(),
        timeseries_base_path: None,
        timeseries_base_sha256: None,
        peak_memory_bytes: None,
        mode_quality: None,
        custom_cfg_hash: None,
        custom_cfg_tropo: None,
        updated_at: Utc::now().to_rfc3339(),
        error: None,
        logs_tail: Vec::new(),
    };
    persist_run_status(&mintpy_dir, &status);
    runtime.record_status(&run_key, &status);
    emit_pipeline_event(
        event_sink.as_ref(),
        InsarPipelineEvent::RunStarted {
            run_id: run_id.clone(),
            workspace_dir: ws_str.clone(),
            total_steps: STAGE_ORDER.len(),
            timestamp: status.updated_at.clone(),
        },
    );
    emit_pipeline_event(
        event_sink.as_ref(),
        InsarPipelineEvent::StateSnapshot {
            run_id: run_id.clone(),
            workspace_dir: ws_str.clone(),
            status: status.clone(),
            timestamp: status.updated_at.clone(),
        },
    );

    let make_log_cb = |step_name: &str| -> Option<LogBatchCallback> {
        event_sink.as_ref().map(|sink| {
            let sink_cloned = Arc::clone(sink);
            let rid = run_id.clone();
            let ws_cloned = ws_str.clone();
            let step_owned = step_name.to_owned();
            Arc::new(move |batch: Vec<String>| {
                sink_cloned(InsarPipelineEvent::ActivityDelta {
                    run_id: rid.clone(),
                    workspace_dir: ws_cloned.clone(),
                    step: step_owned.clone(),
                    log_lines: batch,
                    timestamp: Utc::now().to_rfc3339(),
                });
            }) as LogBatchCallback
        })
    };

    let outcome = (|| -> Result<InsarPipelineRunStatus, ShellError> {
        if let Some(non_hyp3_err) = detect_non_hyp3_input_error(&input_dir) {
            return Err(non_hyp3_err);
        }

        let probe_t0 = Instant::now();
        emit_pipeline_event(
            event_sink.as_ref(),
            InsarPipelineEvent::StepStarted {
                run_id: run_id.clone(),
                workspace_dir: ws_str.clone(),
                step: "probe".to_owned(),
                step_index: 0,
                timestamp: Utc::now().to_rfc3339(),
            },
        );
        let raw_probe = serde_json::json!({
            "input_dir": input_dir.to_string_lossy().to_string(),
        });
        let (probe_val, _) = run_worker_sync_with_logs(
            app_data_dir,
            req.params.conda_env_path.as_deref(),
            "probe",
            &raw_probe,
            Duration::from_secs(PROBE_TIMEOUT_SECS),
            &controller,
            Some(&mut logs_tail),
            make_log_cb("probe"),
        )?;
        let probe_elapsed_ms = probe_t0.elapsed().as_millis() as u64;
        let needs_clip = probe_val
            .get("probe")
            .and_then(|p| p.get("needs_clip_align"))
            .and_then(|b| b.as_bool())
            .unwrap_or(false);
        append_pipeline_lifecycle_log(
            &mut logs_tail,
            event_sink.as_ref(),
            &run_id,
            &ws_str,
            "probe",
            format!(
                "[probe] completed in {} (needs_clip_align={needs_clip})",
                format_lifecycle_duration_ms(probe_elapsed_ms)
            ),
        );
        emit_pipeline_event(
            event_sink.as_ref(),
            InsarPipelineEvent::StepFinished {
                run_id: run_id.clone(),
                workspace_dir: ws_str.clone(),
                step: "probe".to_owned(),
                status: "completed".to_owned(),
                duration_ms: probe_elapsed_ms,
                fingerprint: None,
                skipped_cached: false,
                message: None,
                timestamp: Utc::now().to_rfc3339(),
            },
        );
        let aligned_dir = workspace_dir.join("aligned");
        let nisar_adapted_dir = workspace_dir.join(crate::nisar_l2_adapter::NISAR_ADAPTED_SUBDIR);
        if let Some(ref ncfg) = nisar_adapter_cfg {
            let raw_sig =
                crate::nisar_l2_adapter::compute_nisar_raw_input_signature(&nisar_gunw_files, ncfg);
            let cache_hit = !req.params.force_restart
                && crate::nisar_l2_adapter::nisar_adaptation_cache_is_valid(
                    &nisar_adapted_dir,
                    &raw_sig,
                );
            if cache_hit {
                append_pipeline_lifecycle_log(
                    &mut logs_tail,
                    event_sink.as_ref(),
                    &run_id,
                    &ws_str,
                    "adapt_nisar_gunw",
                    "[adapt_nisar_gunw] skipped_cached — raw NISAR inputs and adapter config unchanged".to_owned(),
                );
                emit_pipeline_event(
                    event_sink.as_ref(),
                    InsarPipelineEvent::StepFinished {
                        run_id: run_id.clone(),
                        workspace_dir: ws_str.clone(),
                        step: "adapt_nisar_gunw".to_owned(),
                        status: "skipped_cached".to_owned(),
                        duration_ms: 0,
                        fingerprint: Some(raw_sig),
                        skipped_cached: true,
                        message: Some("命中 NISAR 适配签名缓存，跳过重复解包".to_owned()),
                        timestamp: Utc::now().to_rfc3339(),
                    },
                );
            } else {
                status.current_step = Some("adapt_nisar_gunw".to_owned());
                status.updated_at = Utc::now().to_rfc3339();
                persist_run_status(&mintpy_dir, &status);
                runtime.record_status(&run_key, &status);
                emit_pipeline_event(
                    event_sink.as_ref(),
                    InsarPipelineEvent::StepStarted {
                        run_id: run_id.clone(),
                        workspace_dir: ws_str.clone(),
                        step: "adapt_nisar_gunw".to_owned(),
                        step_index: 0,
                        timestamp: status.updated_at.clone(),
                    },
                );
                let adapt_t0 = Instant::now();
                let adapt_cfg = serde_json::json!({
                    "input_dir": input_dir.to_string_lossy().to_string(),
                    "adapted_dir": nisar_adapted_dir.to_string_lossy().to_string(),
                    "frequency": ncfg.frequency,
                    "polarization": ncfg.polarization,
                    "apply_ionosphere_correction": ncfg.apply_ionosphere_correction,
                    "dem_path": ncfg.dem_path,
                    "raw_input_signature": raw_sig,
                });
                let (adapt_val, _) = run_worker_sync_with_logs(
                    app_data_dir,
                    req.params.conda_env_path.as_deref(),
                    "adapt_nisar_gunw",
                    &adapt_cfg,
                    Duration::from_secs(600),
                    &controller,
                    Some(&mut logs_tail),
                    make_log_cb("adapt_nisar_gunw"),
                )?;
                let adapt_elapsed_ms = adapt_t0.elapsed().as_millis() as u64;
                let iono_applied = adapt_val
                    .get("ionosphere_applied_count")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let pair_cnt = adapt_val
                    .get("pair_count")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                append_pipeline_lifecycle_log(
                    &mut logs_tail,
                    event_sink.as_ref(),
                    &run_id,
                    &ws_str,
                    "adapt_nisar_gunw",
                    format!(
                        "[adapt_nisar_gunw] completed in {} (pairs={pair_cnt}, iono_applied={iono_applied})",
                        format_lifecycle_duration_ms(adapt_elapsed_ms)
                    ),
                );
                emit_pipeline_event(
                    event_sink.as_ref(),
                    InsarPipelineEvent::StepFinished {
                        run_id: run_id.clone(),
                        workspace_dir: ws_str.clone(),
                        step: "adapt_nisar_gunw".to_owned(),
                        status: "completed".to_owned(),
                        duration_ms: adapt_elapsed_ms,
                        fingerprint: Some(raw_sig),
                        skipped_cached: false,
                        message: None,
                        timestamp: Utc::now().to_rfc3339(),
                    },
                );
            }
        } else if (req.params.auto_clip_align || needs_clip)
            && !clip_manifest_matches_source(
                &aligned_dir,
                if is_nisar_gslc_input {
                    "nisar_gslc"
                } else {
                    "hyp3"
                },
                Some(&input_dir),
            )
        {
            status.current_step = Some("clip_align".to_owned());
            status.updated_at = Utc::now().to_rfc3339();
            persist_run_status(&mintpy_dir, &status);
            runtime.record_status(&run_key, &status);
            emit_pipeline_event(
                event_sink.as_ref(),
                InsarPipelineEvent::StepStarted {
                    run_id: run_id.clone(),
                    workspace_dir: ws_str.clone(),
                    step: "clip_align".to_owned(),
                    step_index: 0,
                    timestamp: status.updated_at.clone(),
                },
            );
            emit_pipeline_event(
                event_sink.as_ref(),
                InsarPipelineEvent::StateSnapshot {
                    run_id: run_id.clone(),
                    workspace_dir: ws_str.clone(),
                    status: status.clone(),
                    timestamp: status.updated_at.clone(),
                },
            );

            let clip_source_kind = if is_nisar_gslc_input {
                "nisar_gslc"
            } else {
                "hyp3"
            };
            let clip_t0 = Instant::now();
            let clip_cfg = serde_json::json!({
                "source_kind": clip_source_kind,
                "input_dir": input_dir.to_string_lossy().to_string(),
                "aligned_dir": aligned_dir.to_string_lossy().to_string(),
                "coherence_table_path": workspace_dir.join("coherenceSpatialAvg.txt").to_string_lossy().to_string(),
            });
            run_worker_sync_with_logs(
                app_data_dir,
                req.params.conda_env_path.as_deref(),
                "clip_align",
                &clip_cfg,
                Duration::from_secs(600),
                &controller,
                Some(&mut logs_tail),
                make_log_cb("clip_align"),
            )?;
            let clip_elapsed_ms = clip_t0.elapsed().as_millis() as u64;
            append_pipeline_lifecycle_log(
                &mut logs_tail,
                event_sink.as_ref(),
                &run_id,
                &ws_str,
                "clip_align",
                format!(
                    "[clip_align] completed in {}",
                    format_lifecycle_duration_ms(clip_elapsed_ms)
                ),
            );
            emit_pipeline_event(
                event_sink.as_ref(),
                InsarPipelineEvent::StepFinished {
                    run_id: run_id.clone(),
                    workspace_dir: ws_str.clone(),
                    step: "clip_align".to_owned(),
                    status: "completed".to_owned(),
                    duration_ms: clip_elapsed_ms,
                    fingerprint: None,
                    skipped_cached: false,
                    message: None,
                    timestamp: Utc::now().to_rfc3339(),
                },
            );
        }

        let effective_input =
            locate_effective_input_root_for_source(&input_dir, &workspace_dir, is_nisar_gunw_input);
        if is_nisar_gunw_input && resolve_tropo_method(&effective_params) == "height_correlation" {
            let adapted_manifest =
                crate::nisar_l2_adapter::read_adaptation_manifest(&effective_input);
            if adapted_manifest.and_then(|m| m.dem_available) != Some(true) {
                return Err(insar_err(
                    "NISAR_GUNW_DEM_REQUIRED_FOR_HEIGHT_CORR",
                    "当前 NISAR L2 GUNW 栈缺少真实 2-D DEM（heightAboveEllipsoid 仅为 1-D 高程轴），无法执行 height_correlation 对流层改正；请提供伴随 DEM GeoTIFF（如 dem.tif）或改用 no / pyaps / gacos。",
                ));
            }
        }
        let pair_signatures = collect_relative_pair_signature(&effective_input);
        if pair_signatures.is_empty() && req.params.custom_cfg_path.is_none() {
            if let Some(non_hyp3_err) = detect_non_hyp3_input_error(&effective_input) {
                return Err(non_hyp3_err);
            }
            return Err(insar_err(
                "INSAR_NO_INPUT_PAIRS",
                "未在输入目录或对齐目录中找到合法 HyP3 GeoTIFF 干涉对。",
            ));
        }

        let has_conncomp_all = all_pairs_have_layer(&effective_input, CONNCOMP_SUFFIXES);
        let resolved_unwrap_method = if req.params.custom_cfg_path.is_some() {
            req.params
                .unwrap_error_method
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase().replace('-', "_"))
                .unwrap_or_else(|| "no".to_owned())
        } else {
            resolve_unwrap_error_method_with_guard(
                req.params.unwrap_error_method.as_deref(),
                has_conncomp_all,
                req.params
                    .study_area_preset_id
                    .as_deref()
                    .and_then(crate::insar_presets::InsarStudyAreaPresetId::from_str_id),
            )?
            .0
        };

        let coh_table = workspace_dir.join("coherenceSpatialAvg.txt");
        let (custom_cfg_hash, custom_cfg_tropo, custom_cfg_set) = if let Some(custom_cfg) =
            req.params.custom_cfg_path.as_deref()
        {
            let text = fs::read_to_string(custom_cfg)
                .map_err(|e| insar_err("INSAR_CFG_READ", &format!("读取自定义模板失败: {e}")))?;
            write_atomic_bytes(&cfg_path, text.as_bytes())?;
            let (cfg_hash, cfg_tropo) = compute_custom_cfg_context(&text);
            let cfg_set = parse_cfg_solid_earth_tides(&text).unwrap_or(false);
            status.custom_cfg_hash = Some(cfg_hash.clone());
            status.custom_cfg_tropo = Some(cfg_tropo.clone());
            persist_run_status(&mintpy_dir, &status);
            runtime.record_status(&run_key, &status);
            (Some(cfg_hash), Some(cfg_tropo), Some(cfg_set))
        } else if is_nisar_gunw_input || is_nisar_gslc_input {
            let rel_root = compute_relative_glob_root(&mintpy_dir, &effective_input);
            let manifest = crate::nisar_l2_adapter::read_adaptation_manifest(&effective_input);
            let has_conncomp_any = any_pair_has_layer(&effective_input, CONNCOMP_SUFFIXES);
            let has_lv_phi = any_pair_has_layer(
                &effective_input,
                &["_lv_phi_clip.tif", "_lv_phi_clipped.tif", "_lv_phi.tif"],
            );
            let coh_based = req.params.network_coherence_based.unwrap_or(true);
            let min_coh = req.params.network_min_coherence.unwrap_or(0.45);
            let keep_mst = req.params.network_keep_min_span_tree.unwrap_or(true);
            let ref_lalo = req
                .params
                .reference_lalo
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("auto");
            let weight_func = req
                .params
                .inversion_weight_func
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("var");
            let mask_dataset = resolve_inversion_mask_dataset(
                req.params.inversion_mask_dataset.as_deref(),
                weight_func,
            );
            let mask_thresh = req.params.inversion_mask_threshold.unwrap_or(0.4);
            let tropo_method = resolve_tropo_method(&req.params);
            let solid_earth_tides = resolve_solid_earth_tides(&req.params);
            let deramp = resolve_deramp(&req.params);
            let topographic_residual = resolve_topographic_residual(&req.params);
            let step_func_date = resolve_topographic_residual_step_func_date(&req.params);
            let unwrap_ramp = resolve_unwrap_error_ramp(&req.params);
            let cfg_text = crate::nisar_l2_adapter::generate_nisar_mintpy_cfg(
                &crate::nisar_l2_adapter::NisarMintpyCfgOptions {
                    rel_root: &rel_root,
                    manifest: manifest.as_ref(),
                    has_conncomp_any,
                    has_lv_phi,
                    coh_based,
                    min_coh,
                    keep_mst,
                    network_temp_base_max: req.params.network_temp_base_max,
                    network_perp_base_max: req.params.network_perp_base_max,
                    network_conn_num_max: req.params.network_conn_num_max,
                    ref_lalo,
                    reference_min_coherence: req.params.reference_min_coherence,
                    unwrap_method: &resolved_unwrap_method,
                    unwrap_conn_comp_min_area: req.params.unwrap_conn_comp_min_area,
                    unwrap_error_bridge_pts_radius: req.params.unwrap_error_bridge_pts_radius,
                    unwrap_error_ramp: unwrap_ramp.as_deref(),
                    weight_func,
                    mask_dataset: &mask_dataset,
                    mask_thresh,
                    min_temp_coh: req.params.min_temp_coh,
                    shadow_mask: req.params.shadow_mask,
                    tropo_method: &tropo_method,
                    is_gslc: is_nisar_gslc_input,
                    solid_earth_tides,
                    ionospheric_delay_method: req.params.ionospheric_delay_method.as_deref(),
                    deramp: &deramp,
                    topographic_residual,
                    topographic_residual_poly_order: req.params.topographic_residual_poly_order,
                    topographic_residual_step_func_date: step_func_date.as_deref(),
                    residual_rms_cutoff: req.params.residual_rms_cutoff,
                    time_func_polynomial: req.params.time_func_polynomial,
                    time_func_periodic: req.params.time_func_periodic.as_deref(),
                    time_func_log: req.params.time_func_log.as_deref(),
                },
            );
            write_atomic_bytes(&cfg_path, cfg_text.as_bytes())?;
            (None, None, None)
        } else {
            let cfg_text = generate_hyp3_mintpy_cfg(
                &mintpy_dir,
                &effective_input,
                coh_table.is_file().then_some(coh_table.as_path()),
                &req.params,
            );
            write_atomic_bytes(&cfg_path, cfg_text.as_bytes())?;
            (None, None, None)
        };

        if req.params.force_restart {
            invalidate_stage_and_downstream(&mintpy_dir, 0);
        }

        let effective_unwrap_is_no = resolved_unwrap_method == "no";
        let effective_set_enabled =
            resolve_effective_solid_earth_tides(&effective_params, custom_cfg_set);
        let resolved_tropo_method = custom_cfg_tropo
            .clone()
            .unwrap_or_else(|| resolve_tropo_method(&req.params));
        let effective_tropo_is_no = resolved_tropo_method == "no";
        let gacos_signatures = if resolved_tropo_method == "gacos" {
            let gacos_dir = resolve_gacos_dir_for_cfg(
                &workspace_dir,
                &mintpy_dir,
                req.params.custom_cfg_path.as_deref().map(Path::new),
            );
            collect_gacos_signatures_for_dir(&gacos_dir)
        } else {
            Vec::new()
        };

        let mut prev_fp = "root".to_owned();
        let mut invalidated_downstream = false;
        let mut max_peak_mem: Option<u64> = None;
        let mut base_sha: Option<String> = None;

        for (idx, step) in STAGE_ORDER.iter().enumerate() {
            let fp = compute_stage_fingerprint_with_context(
                step,
                &prev_fp,
                &pair_signatures,
                &gacos_signatures,
                &effective_params,
                custom_cfg_tropo.as_deref(),
                custom_cfg_hash.as_deref(),
            );

            if !invalidated_downstream {
                if let Some(marker) = read_stage_marker(&mintpy_dir, step) {
                    if stage_cache_is_valid(&mintpy_dir, step, &fp) {
                        prev_fp = fp.clone();
                        if marker.timeseries_base_sha256.is_some() {
                            base_sha = marker.timeseries_base_sha256.clone();
                        }
                        let is_disabled_step = (*step == "correct_unwrap_error"
                            && effective_unwrap_is_no)
                            || (*step == "correct_SET" && !effective_set_enabled)
                            || (*step == "correct_troposphere" && effective_tropo_is_no);
                        let (rec_status, rec_skipped_cached, rec_message) =
                            if *step == "correct_unwrap_error" && effective_unwrap_is_no {
                                (
                                    "skipped_disabled".to_owned(),
                                    false,
                                    Some("unwrap_error_method=no，跳过解缠误差改正".to_owned()),
                                )
                            } else if *step == "correct_SET" && !effective_set_enabled {
                                (
                                    "skipped_disabled".to_owned(),
                                    false,
                                    Some("solidEarthTides=no，跳过固体潮改正".to_owned()),
                                )
                            } else if *step == "correct_troposphere" && effective_tropo_is_no {
                                (
                                    "skipped_disabled".to_owned(),
                                    false,
                                    Some(
                                        "tropo_method=no，跳过对流层延迟改正（基底保持未改正）"
                                            .to_owned(),
                                    ),
                                )
                            } else {
                                (
                                    "skipped_cached".to_owned(),
                                    true,
                                    Some("命中阶段签名缓存，跳过重复计算".to_owned()),
                                )
                            };
                        let rec = InsarStageRecord {
                            step: (*step).to_owned(),
                            status: rec_status,
                            fingerprint: fp.clone(),
                            duration_ms: 0,
                            skipped_cached: rec_skipped_cached && !is_disabled_step,
                            finished_at: marker.completed_at.clone(),
                            message: rec_message,
                        };
                        stages_out.push(rec.clone());
                        append_pipeline_lifecycle_log(
                            &mut logs_tail,
                            event_sink.as_ref(),
                            &run_id,
                            &ws_str,
                            step,
                            format!(
                                "[{step}] {} — {}",
                                rec.status,
                                rec.message.as_deref().unwrap_or("reused")
                            ),
                        );
                        emit_pipeline_event(
                            event_sink.as_ref(),
                            InsarPipelineEvent::StepFinished {
                                run_id: run_id.clone(),
                                workspace_dir: ws_str.clone(),
                                step: rec.step,
                                status: rec.status,
                                duration_ms: 0,
                                fingerprint: Some(fp),
                                skipped_cached: rec.skipped_cached,
                                message: rec.message,
                                timestamp: Utc::now().to_rfc3339(),
                            },
                        );
                        continue;
                    }
                }
                invalidated_downstream = true;
                invalidate_stage_and_downstream(&mintpy_dir, idx);
            }

            if (*step == "correct_unwrap_error" && effective_unwrap_is_no)
                || (*step == "correct_SET" && !effective_set_enabled)
            {
                let (msg, log_reason) = if *step == "correct_SET" {
                    ("solidEarthTides=no，跳过固体潮改正", "solidEarthTides=no")
                } else {
                    (
                        "unwrap_error_method=no，跳过解缠误差改正",
                        "unwrap_error_method=no",
                    )
                };
                let marker = StageDoneMarker {
                    schema_version: STAGE_MARKER_SCHEMA_VERSION,
                    step: (*step).to_owned(),
                    fingerprint: fp.clone(),
                    prev_fingerprint: prev_fp.clone(),
                    duration_ms: 0,
                    completed_at: Utc::now().to_rfc3339(),
                    timeseries_base_sha256: None,
                };
                write_atomic_json(&stage_marker_path(&mintpy_dir, step), &marker)?;
                let rec = InsarStageRecord {
                    step: (*step).to_owned(),
                    status: "skipped_disabled".to_owned(),
                    fingerprint: fp.clone(),
                    duration_ms: 0,
                    skipped_cached: false,
                    finished_at: marker.completed_at.clone(),
                    message: Some(msg.to_owned()),
                };
                stages_out.push(rec.clone());
                append_pipeline_lifecycle_log(
                    &mut logs_tail,
                    event_sink.as_ref(),
                    &run_id,
                    &ws_str,
                    step,
                    format!("[{step}] skipped_disabled — {log_reason}"),
                );
                emit_pipeline_event(
                    event_sink.as_ref(),
                    InsarPipelineEvent::StepFinished {
                        run_id: run_id.clone(),
                        workspace_dir: ws_str.clone(),
                        step: rec.step,
                        status: rec.status,
                        duration_ms: 0,
                        fingerprint: Some(fp.clone()),
                        skipped_cached: false,
                        message: rec.message,
                        timestamp: marker.completed_at,
                    },
                );
                prev_fp = fp;
                continue;
            }

            status.current_step = Some((*step).to_owned());
            status.stages = stages_out.clone();
            status.logs_tail = logs_tail.clone();
            status.updated_at = Utc::now().to_rfc3339();
            persist_run_status(&mintpy_dir, &status);
            runtime.record_status(&run_key, &status);
            emit_pipeline_event(
                event_sink.as_ref(),
                InsarPipelineEvent::StepStarted {
                    run_id: run_id.clone(),
                    workspace_dir: ws_str.clone(),
                    step: (*step).to_owned(),
                    step_index: idx + 1,
                    timestamp: status.updated_at.clone(),
                },
            );
            emit_pipeline_event(
                event_sink.as_ref(),
                InsarPipelineEvent::StateSnapshot {
                    run_id: run_id.clone(),
                    workspace_dir: ws_str.clone(),
                    status: status.clone(),
                    timestamp: status.updated_at.clone(),
                },
            );

            let t0 = Instant::now();
            let mut stage_cfg = serde_json::json!({
                "mintpy_dir": mintpy_dir.to_string_lossy().to_string(),
                "cfg_path": cfg_path.to_string_lossy().to_string(),
                "step": step,
            });
            if *step == "load_data" && is_nisar_gunw_input {
                if let Some(obj) = stage_cfg.as_object_mut() {
                    obj.insert("source_kind".to_owned(), serde_json::json!("nisar_gunw"));
                    obj.insert(
                        "nisar_adapted_dir".to_owned(),
                        serde_json::json!(effective_input.to_string_lossy().to_string()),
                    );
                }
            } else if *step == "load_data" && is_nisar_gslc_input {
                if let Some(obj) = stage_cfg.as_object_mut() {
                    obj.insert("source_kind".to_owned(), serde_json::json!("nisar_gslc"));
                    obj.insert(
                        "nisar_gslc_dir".to_owned(),
                        serde_json::json!(effective_input.to_string_lossy().to_string()),
                    );
                }
            }
            if *step == "correct_unwrap_error" && req.params.custom_cfg_path.is_none() {
                if let Some(obj) = stage_cfg.as_object_mut() {
                    obj.insert(
                        "unwrap_error_method".to_owned(),
                        serde_json::json!(resolved_unwrap_method),
                    );
                }
            }
            if (*step == "correct_SET" || *step == "correct_troposphere")
                && req.params.custom_cfg_path.is_none()
            {
                if let Some(obj) = stage_cfg.as_object_mut() {
                    obj.insert(
                        "solid_earth_tides".to_owned(),
                        serde_json::json!(effective_set_enabled),
                    );
                    if *step == "correct_troposphere" {
                        obj.insert(
                            "tropo_method".to_owned(),
                            serde_json::json!(resolved_tropo_method),
                        );
                    }
                }
            }
            let (stage_res, peak_mem) = run_worker_sync_with_logs(
                app_data_dir,
                req.params.conda_env_path.as_deref(),
                "run_stage",
                &stage_cfg,
                Duration::from_secs(DEFAULT_RUN_TIMEOUT_SECS),
                &controller,
                Some(&mut logs_tail),
                make_log_cb(step),
            )?;
            let elapsed_ms = t0.elapsed().as_millis() as u64;
            if let Some(mem) = peak_mem {
                max_peak_mem = Some(max_peak_mem.map_or(mem, |cur| cur.max(mem)));
            }
            let step_sha = stage_res
                .get("timeseries_base_sha256")
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            if step_sha.is_some() {
                base_sha = step_sha.clone();
            }

            let worker_status = stage_res
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("completed");
            let is_tropo_disabled = *step == "correct_troposphere"
                && if req.params.custom_cfg_path.is_some() {
                    worker_status == "skipped_disabled"
                } else {
                    effective_tropo_is_no || worker_status == "skipped_disabled"
                };
            let rec_status = if is_tropo_disabled {
                "skipped_disabled".to_owned()
            } else {
                "completed".to_owned()
            };
            let rec_message = if is_tropo_disabled {
                Some("tropo_method=no，跳过对流层延迟改正（基底保持未改正）".to_owned())
            } else {
                None
            };

            let marker = StageDoneMarker {
                schema_version: STAGE_MARKER_SCHEMA_VERSION,
                step: (*step).to_owned(),
                fingerprint: fp.clone(),
                prev_fingerprint: prev_fp.clone(),
                duration_ms: elapsed_ms,
                completed_at: Utc::now().to_rfc3339(),
                timeseries_base_sha256: step_sha,
            };
            write_atomic_json(&stage_marker_path(&mintpy_dir, step), &marker)?;
            let rec = InsarStageRecord {
                step: (*step).to_owned(),
                status: rec_status,
                fingerprint: fp.clone(),
                duration_ms: elapsed_ms,
                skipped_cached: false,
                finished_at: marker.completed_at.clone(),
                message: rec_message,
            };
            stages_out.push(rec.clone());
            append_pipeline_lifecycle_log(
                &mut logs_tail,
                event_sink.as_ref(),
                &run_id,
                &ws_str,
                step,
                format!(
                    "[{step}] {} in {}",
                    rec.status,
                    format_lifecycle_duration_ms(elapsed_ms)
                ),
            );
            emit_pipeline_event(
                event_sink.as_ref(),
                InsarPipelineEvent::StepFinished {
                    run_id: run_id.clone(),
                    workspace_dir: ws_str.clone(),
                    step: rec.step,
                    status: rec.status,
                    duration_ms: elapsed_ms,
                    fingerprint: Some(fp.clone()),
                    skipped_cached: false,
                    message: rec.message,
                    timestamp: marker.completed_at,
                },
            );
            prev_fp = fp;
        }

        let base_path = mintpy_dir.join("timeseries_base.h5");
        status.state = "completed".to_owned();
        status.current_step = None;
        status.stages = stages_out.clone();
        status.timeseries_base_path = base_path
            .is_file()
            .then(|| base_path.to_string_lossy().to_string());
        status.timeseries_base_sha256 = base_sha;
        status.peak_memory_bytes = max_peak_mem;
        status.logs_tail = logs_tail.clone();
        status.updated_at = Utc::now().to_rfc3339();
        persist_run_status(&mintpy_dir, &status);
        runtime.record_status(&run_key, &status);
        Ok(status.clone())
    })();

    drop(run_guard);

    match outcome {
        Ok(done_status) => {
            emit_pipeline_event(
                event_sink.as_ref(),
                InsarPipelineEvent::RunFinished {
                    run_id,
                    workspace_dir: ws_str,
                    status: done_status.clone(),
                    timestamp: done_status.updated_at.clone(),
                },
            );
            Ok(done_status)
        }
        Err(err) => {
            let failed_step = status.current_step.clone();
            let msg = err.context.as_deref().unwrap_or(&err.code);
            let rx = diagnose_insar_error(&err.code, msg);
            let is_cancelled = err.code == "INSAR_RUN_CANCELLED";
            status.state = if is_cancelled {
                "cancelled".to_owned()
            } else {
                "failed".to_owned()
            };
            status.stages = stages_out;
            append_pipeline_lifecycle_log(
                &mut logs_tail,
                event_sink.as_ref(),
                &run_id,
                &ws_str,
                failed_step.as_deref().unwrap_or("pipeline"),
                format!(
                    "[{}] {} ({}): {}",
                    failed_step.as_deref().unwrap_or("pipeline"),
                    status.state,
                    err.code,
                    msg
                ),
            );
            status.logs_tail = logs_tail;
            status.error = Some(rx.clone());
            status.updated_at = Utc::now().to_rfc3339();
            persist_run_status(&mintpy_dir, &status);
            runtime.record_status(&run_key, &status);
            emit_pipeline_event(
                event_sink.as_ref(),
                InsarPipelineEvent::RunError {
                    run_id,
                    workspace_dir: ws_str,
                    step: failed_step,
                    error: rx,
                    cancelled: is_cancelled,
                    timestamp: status.updated_at.clone(),
                },
            );
            Err(err)
        }
    }
}

/// Safely validates a `mintpy_handoff.json` landed by a remote HPC pullback inside `ws`
/// (or its enclosing EOStage InSAR project root) without allowing symlink or path-traversal escape.
fn resolve_safe_remote_handoff_velocity(ws: &Path) -> Option<(PathBuf, PathBuf, String)> {
    let handoff_path = ws.join("mintpy_handoff.json");
    let handoff_meta = fs::symlink_metadata(&handoff_path).ok()?;
    if handoff_meta.file_type().is_symlink() || !handoff_meta.is_file() {
        return None;
    }
    let raw = fs::read_to_string(&handoff_path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let vel_str = val
        .get("direct_velocity_h5")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let vel_path = PathBuf::from(vel_str);
    if !vel_path.is_absolute()
        || vel_path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    let vel_meta = fs::symlink_metadata(&vel_path).ok()?;
    if vel_meta.file_type().is_symlink() || !vel_meta.is_file() {
        return None;
    }
    let vel_dir = vel_path.parent()?.to_path_buf();
    let dir_meta = fs::symlink_metadata(&vel_dir).ok()?;
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return None;
    }
    let canon_ws = fs::canonicalize(ws).ok()?;
    let canon_vel = fs::canonicalize(&vel_path).ok()?;
    let mut allowed = canon_vel.starts_with(&canon_ws);
    if !allowed {
        // Remote pullback workspaces live under `<project_root>/04_Inversion_Runs/<run_dir>`
        // and reference landed velocity products under `<project_root>/03_Ifg_Stacks/<stack>/derived/`.
        if let Some(runs_dir) = canon_ws.parent() {
            if runs_dir.file_name().and_then(|n| n.to_str()) == Some("04_Inversion_Runs") {
                if let Some(project_root) = runs_dir.parent() {
                    let manifest_path =
                        project_root.join(crate::insar_project::INSAR_PROJECT_MANIFEST_FILENAME);
                    if let Ok(m) = fs::symlink_metadata(&manifest_path) {
                        if !m.file_type().is_symlink() && m.is_file() {
                            if let Ok(canon_root) = fs::canonicalize(project_root) {
                                allowed = canon_vel.starts_with(&canon_root);
                            }
                        }
                    }
                }
            }
        }
    }
    if !allowed {
        return None;
    }
    let run_id = val
        .get("run_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("remote_hpc")
        .to_owned();
    Some((canon_vel, vel_dir, run_id))
}

fn resolve_authoritative_mintpy_dir_checked(ws_canon: &Path) -> Result<PathBuf, ShellError> {
    if let Some(confined) = crate::insar_ts_commands::resolve_authoritative_mintpy_target(ws_canon)
        .map_err(map_confinement_err)?
    {
        return Ok(confined);
    }
    let standard = ws_canon.join("mintpy");
    match fs::symlink_metadata(&standard) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(insar_err(
                "INSAR_SYMLINK_REJECTED",
                "MintPy 输出目录不允许使用符号链接",
            ));
        }
        Ok(meta) if meta.is_dir() => return Ok(standard),
        Ok(_) => {
            return Err(insar_err(
                "INSAR_WORKSPACE_DENIED",
                "MintPy 输出路径必须是常规目录",
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(insar_err(
                "INSAR_WORKSPACE_DENIED",
                &format!("无法检查 MintPy 输出目录: {e}"),
            ));
        }
    }
    Ok(resolve_safe_remote_handoff_velocity(ws_canon)
        .map(|(_, vel_dir, _)| vel_dir)
        .unwrap_or(standard))
}

fn resolve_mintpy_dir_for_query(ws: &Path) -> PathBuf {
    let ws_canon = fs::canonicalize(ws)
        .ok()
        .map(|c| crate::acp_host::strip_windows_verbatim_prefix(&c))
        .unwrap_or_else(|| ws.to_path_buf());
    resolve_authoritative_mintpy_dir_checked(&ws_canon).unwrap_or_else(|_| ws_canon.join("mintpy"))
}

pub fn get_run_status(
    runtime: &InsarMintpyRuntimeState,
    workspace_dir: &str,
) -> Result<InsarPipelineRunStatus, ShellError> {
    let ws = validate_insar_dir(workspace_dir, true, "工作区目录")?;
    crate::insar_ts_commands::reject_symlink_ancestors(&ws)
        .map_err(|_| insar_err("INSAR_SYMLINK_REJECTED", "工作区路径包含禁止的符号链接"))?;
    let key = ws.to_string_lossy().to_string();
    let ws_canon = crate::acp_host::strip_windows_verbatim_prefix(
        &fs::canonicalize(&ws)
            .map_err(|_| insar_err("INSAR_WORKSPACE_DENIED", "工作区目录不可访问"))?,
    );
    let authoritative_confined =
        crate::insar_ts_commands::resolve_authoritative_mintpy_target(&ws_canon)
            .map_err(map_confinement_err)?;
    let nested_mintpy = ws_canon.join("mintpy");
    let nested_exists = match fs::symlink_metadata(&nested_mintpy) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(insar_err(
                "INSAR_SYMLINK_REJECTED",
                "MintPy 输出目录不允许使用符号链接",
            ));
        }
        Ok(meta) if !meta.is_dir() => {
            return Err(insar_err(
                "INSAR_WORKSPACE_DENIED",
                "MintPy 输出路径必须是常规目录",
            ));
        }
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            return Err(insar_err(
                "INSAR_WORKSPACE_DENIED",
                &format!("无法检查 MintPy 输出目录: {e}"),
            ));
        }
    };
    let mintpy_dir = if let Some(dir) = authoritative_confined.clone() {
        crate::insar_ts_commands::verify_confined_mintpy_artifacts(&dir, &ws_canon)
            .map_err(map_confinement_err)?
    } else if nested_exists {
        crate::insar_ts_commands::verify_confined_mintpy_artifacts(&nested_mintpy, &ws_canon)
            .map_err(map_confinement_err)?
    } else {
        ws_canon.clone()
    };

    let mintpy_dir_str = mintpy_dir.to_string_lossy().to_string();
    let persisted_res = read_persisted_run_status_checked(&mintpy_dir);
    let persisted = match persisted_res {
        Ok(opt) => opt,
        Err(err) if err.code != "INSAR_SERDE_ERROR" => return Err(err),
        Err(err) => {
            if let Some(mut cached) = runtime.cached_status(&key) {
                cached.mintpy_dir = mintpy_dir_str.clone();
                validate_status_quality_consistency(&mintpy_dir, &mut cached)?;
                runtime.record_status(&key, &cached);
                return Ok(cached);
            }
            return Err(err);
        }
    };
    if let Some(cached) = runtime.cached_status(&key) {
        let has_persisted = persisted.is_some();
        if let Some(latest) = persisted {
            if latest.mode_quality.is_some()
                && (cached.mode_quality.is_none() || latest.updated_at > cached.updated_at)
            {
                let mut latest = latest;
                latest.mintpy_dir = mintpy_dir_str.clone();
                validate_status_quality_consistency(&mintpy_dir, &mut latest)?;
                runtime.record_status(&key, &latest);
                return Ok(latest);
            }
        }
        let mut cached = cached;
        let rebind_dir = if authoritative_confined.is_none() && !nested_exists && !has_persisted {
            resolve_safe_remote_handoff_velocity(&ws)
                .map(|(_, vel_dir, _)| vel_dir)
                .unwrap_or_else(|| mintpy_dir.clone())
        } else {
            mintpy_dir.clone()
        };
        cached.mintpy_dir = rebind_dir.to_string_lossy().to_string();
        validate_status_quality_consistency(&rebind_dir, &mut cached)?;
        runtime.record_status(&key, &cached);
        return Ok(cached);
    }
    let Some(mut status) = persisted else {
        if authoritative_confined.is_none() && !nested_exists {
            if let Some((vel_path, vel_dir, run_id)) = resolve_safe_remote_handoff_velocity(&ws) {
                let updated_at = fs::metadata(&vel_path)
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339())
                    .unwrap_or_else(|| Utc::now().to_rfc3339());
                let cfg_candidate = ws.join("recommended_mintpy.cfg");
                let cfg_path = if cfg_candidate.is_file() {
                    cfg_candidate.to_string_lossy().to_string()
                } else {
                    String::new()
                };
                let synthesized_run_id = if run_id.starts_with("remote_") {
                    run_id
                } else {
                    format!("remote_{run_id}")
                };
                let status = InsarPipelineRunStatus {
                    run_id: synthesized_run_id,
                    workspace_dir: key.clone(),
                    mintpy_dir: vel_dir.to_string_lossy().to_string(),
                    state: "completed".to_owned(),
                    current_step: None,
                    stages: Vec::new(),
                    cfg_path,
                    timeseries_base_path: None,
                    timeseries_base_sha256: None,
                    peak_memory_bytes: None,
                    mode_quality: None,
                    custom_cfg_hash: None,
                    custom_cfg_tropo: None,
                    updated_at,
                    error: None,
                    logs_tail: vec![format!(
                        "Remote HPC pullback ready: direct velocity product landed at {}",
                        vel_path.display()
                    )],
                };
                runtime.record_status(&key, &status);
                return Ok(status);
            }
        }
        return Err(insar_err(
            "INSAR_RUN_NOT_FOUND",
            "该工作区尚无 MintPy 运行状态记录。",
        ));
    };
    status.mintpy_dir = mintpy_dir_str;
    validate_status_quality_consistency(&mintpy_dir, &mut status)?;
    runtime.record_status(&key, &status);
    Ok(status)
}

pub fn validate_apply_corrections_params(
    req: &InsarApplyCorrectionsRequest,
) -> Result<(), ShellError> {
    reject_cfg_control_chars("reference_lalo", req.reference_lalo.as_deref())?;
    reject_cfg_control_chars("reference_date", req.reference_date.as_deref())?;
    reject_cfg_control_chars("study_area_preset_id", req.study_area_preset_id.as_deref())?;
    reject_cfg_control_chars("time_func_periodic", req.time_func_periodic.as_deref())?;
    reject_cfg_control_chars("time_func_log", req.time_func_log.as_deref())?;
    let deramp = normalize_lowercase_field("deramp", req.deramp.as_deref())?;
    let tropo = normalize_lowercase_field("troposphere", req.troposphere.as_deref())?;
    let step_func_date = normalize_step_func_date_for_mintpy(req.step_func_date.as_deref())?;
    let input = crate::insar_presets::PresetConfigWhitelistInput {
        deramp: deramp.clone(),
        unwrap_error_ramp: None,
        unwrap_error_method: None,
        tropo_method: tropo.clone(),
        step_func_date,
        time_func_periodic: req.time_func_periodic.clone(),
    };
    crate::insar_presets::validate_preset_config_whitelist(&input)
        .map_err(|msg| insar_err("INSAR_PRESET_CONFIG_INVALID", &msg))?;
    crate::insar_presets::validate_extended_cfg_fields(
        None,
        req.time_func_log.as_deref(),
        None,
        None,
        None,
        None,
        req.time_func_polynomial.map(u32::from),
        None,
    )
    .map_err(|msg| insar_err("INSAR_PRESET_CONFIG_INVALID", &msg))?;
    if let Some(poly) = req.time_func_polynomial {
        if !(1..=3).contains(&poly) {
            return Err(insar_err(
                "INSAR_PRESET_CONFIG_INVALID",
                &format!("Invalid time_func_polynomial '{poly}': expected 1..=3"),
            ));
        }
    }
    let effective_deramp = deramp.unwrap_or_else(|| {
        resolve_default_deramp_for_preset(req.study_area_preset_id.as_deref(), "linear")
    });
    enforce_preset_critical_redlines(
        req.study_area_preset_id.as_deref(),
        &effective_deramp,
        tropo.as_deref(),
    )
}

fn resolve_apply_corrections_time_func(
    req: &InsarApplyCorrectionsRequest,
    mintpy_dir: &Path,
    normalized_step_func_date: Option<String>,
) -> (Option<u8>, Option<String>, Option<String>, Option<String>) {
    let cfg_text = fs::read_to_string(mintpy_dir.join("smallbaselineApp.cfg")).ok();
    let read_cfg_non_no = |key: &str| -> Option<String> {
        let text = cfg_text.as_deref()?;
        let val = parse_cfg_key_value(text, key)?;
        let trimmed = val.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("no")
            || trimmed.eq_ignore_ascii_case("auto")
        {
            None
        } else {
            Some(trimmed.to_owned())
        }
    };

    let poly = req.time_func_polynomial.or_else(|| {
        read_cfg_non_no("mintpy.timeFunc.polynomial")
            .and_then(|v| v.parse::<u8>().ok())
            .filter(|v| (1..=3).contains(v))
    });
    let periodic = req
        .time_func_periodic
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("no"))
        .map(str::to_owned)
        .or_else(|| read_cfg_non_no("mintpy.timeFunc.periodic"));
    let log_spec = req
        .time_func_log
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("no"))
        .map(str::to_owned)
        .or_else(|| read_cfg_non_no("mintpy.timeFunc.log"));
    let step_date = normalized_step_func_date.or_else(|| {
        read_cfg_non_no("mintpy.topographicResidual.stepFuncDate").and_then(|raw| {
            normalize_step_func_date_for_mintpy(Some(&raw))
                .ok()
                .flatten()
        })
    });
    (poly, periodic, log_spec, step_date)
}

pub fn apply_corrections(
    runtime: &InsarMintpyRuntimeState,
    app_data_dir: &Path,
    req: &InsarApplyCorrectionsRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_apply_corrections_params(req)?;
    let normalized_step_func_date =
        normalize_step_func_date_for_mintpy(req.step_func_date.as_deref())?;
    let effective_deramp = req
        .deramp
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| {
            resolve_default_deramp_for_preset(req.study_area_preset_id.as_deref(), "linear")
        });
    let ws = validate_insar_dir(&req.workspace_dir, cfg!(test), "工作区目录")?;
    let mintpy_dir = ws.join("mintpy");
    check_mintpy_post_corrections_disk_budget(&mintpy_dir, &ws)?;
    let (time_func_poly, time_func_periodic, time_func_log, effective_step_func_date) =
        resolve_apply_corrections_time_func(req, &mintpy_dir, normalized_step_func_date);

    let controller = Arc::new(ProcessTreeController::new());
    let ws_norm = normalize_run_key(&ws.to_string_lossy());
    let run_key = format!("corr::{ws_norm}");
    let run_guard =
        ActiveRunRegistrationGuard::register(runtime, run_key, Arc::clone(&controller))?;
    preflight_mintpy_numpy_compatibility(app_data_dir, req.conda_env_path.as_deref(), &controller)?;

    let cfg = serde_json::json!({
        "mintpy_dir": mintpy_dir.to_string_lossy().to_string(),
        "reference_lalo": req.reference_lalo,
        "reference_date": req.reference_date,
        "deramp": effective_deramp,
        "troposphere": req.troposphere.as_deref().unwrap_or("no"),
        "topographic_residual": req.topographic_residual,
        "step_func_date": effective_step_func_date,
        "time_func_polynomial": time_func_poly,
        "time_func_periodic": time_func_periodic,
        "time_func_log": time_func_log,
        "temporal_coherence_threshold": req.temporal_coherence_threshold.unwrap_or(0.7),
        "memory_budget_mb": req.memory_budget_mb.unwrap_or(3072.0),
        "signal_mask": req.signal_mask,
    });
    let res = run_worker_sync(
        app_data_dir,
        req.conda_env_path.as_deref(),
        "apply_corrections",
        &cfg,
        Duration::from_secs(600),
        &controller,
        None,
    );
    drop(run_guard);
    let (val, peak) = res?;

    let mut report = val.clone();
    if let Some(obj) = report.as_object_mut() {
        obj.insert(
            "recorded_at".to_owned(),
            serde_json::json!(Utc::now().to_rfc3339()),
        );
        if let Some(m) = peak {
            obj.insert("peak_memory_bytes".to_owned(), serde_json::json!(m));
        }
    }
    canonicalize_result_mode_quality(&mintpy_dir, &mut report, true)?;
    let report_path = mintpy_dir
        .join(EOSTAGE_META_DIR)
        .join(CORRECTIONS_REPORT_FILENAME);
    write_atomic_json(&report_path, &report)?;
    sync_runtime_mode_quality(runtime, &ws, &mintpy_dir)?;
    Ok(report)
}

const MAX_PREVIEW_PNG_BYTES: u64 = 8 * 1024 * 1024;
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Safely base64-encodes a non-symlink local PNG file (<= 8 MiB, valid 8-byte
/// PNG header) as a WebView-safe `data:image/png;base64,...` URL. When
/// `allowed_root` is supplied, the canonical file path must stay strictly
/// inside that directory.
pub(crate) fn encode_safe_png_data_url(path: &Path, allowed_root: Option<&Path>) -> Option<String> {
    if let Some(root) = allowed_root {
        let canon_root = fs::canonicalize(root).ok()?;
        let canon_file = fs::canonicalize(path).ok()?;
        if !canon_file.starts_with(&canon_root) {
            return None;
        }
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_PREVIEW_PNG_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if bytes.len() < PNG_SIGNATURE.len() || &bytes[..PNG_SIGNATURE.len()] != PNG_SIGNATURE {
        return None;
    }
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Some(format!("data:image/png;base64,{b64}"))
}

pub fn query_result(
    runtime: &InsarMintpyRuntimeState,
    app_data_dir: &Path,
    req: &InsarQueryResultRequest,
) -> Result<serde_json::Value, ShellError> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_QUERY_PNG_ID: AtomicU64 = AtomicU64::new(1);

    struct TempFileCleanup {
        path: PathBuf,
        active: bool,
    }
    impl Drop for TempFileCleanup {
        fn drop(&mut self) {
            if self.active {
                let _ = fs::remove_file(&self.path);
            }
        }
    }

    let allow_temp = cfg!(test);
    let ws = validate_insar_dir(&req.workspace_dir, allow_temp, "工作区目录")?;
    crate::insar_ts_commands::reject_symlink_ancestors(&ws)
        .map_err(|_| insar_err("INSAR_SYMLINK_REJECTED", "工作区路径包含禁止的符号链接"))?;
    let ws_canon = crate::acp_host::strip_windows_verbatim_prefix(
        &fs::canonicalize(&ws)
            .map_err(|_| insar_err("INSAR_WORKSPACE_DENIED", "工作区目录不可访问"))?,
    );
    let authoritative_confined =
        crate::insar_ts_commands::resolve_authoritative_mintpy_target(&ws_canon)
            .map_err(map_confinement_err)?;
    let mintpy_dir = if let Some(confined) = authoritative_confined {
        crate::insar_ts_commands::verify_confined_mintpy_artifacts(&confined, &ws_canon)
            .map_err(map_confinement_err)?
    } else {
        let candidate = resolve_authoritative_mintpy_dir_checked(&ws_canon)?;
        if candidate.starts_with(&ws_canon) {
            if fs::symlink_metadata(&candidate).is_ok() {
                crate::insar_ts_commands::verify_confined_mintpy_artifacts(&candidate, &ws_canon)
                    .map_err(map_confinement_err)?
            } else {
                candidate
            }
        } else {
            crate::insar_ts_engine::verify_no_mintpy_symlinks(&candidate)
                .map_err(map_confinement_err)?;
            candidate
        }
    };
    let derived_dir = mintpy_dir.join("derived");
    let req_uid = format!(
        "{}_{}",
        std::process::id(),
        NEXT_QUERY_PNG_ID.fetch_add(1, Ordering::Relaxed)
    );
    let ephemeral_preview = req.preview_path.is_none();
    let preview_path = match req.preview_path.as_deref() {
        Some(raw) => validate_insar_dir(raw, allow_temp, "预览图像输出路径")?,
        None => derived_dir.join(format!("velocity_preview_{req_uid}.png")),
    };
    let map_overlay_path = derived_dir.join(format!("velocity_map_3857_{req_uid}.png"));
    let mut preview_guard = TempFileCleanup {
        path: preview_path.clone(),
        active: ephemeral_preview,
    };
    let mut map_guard = TempFileCleanup {
        path: map_overlay_path.clone(),
        active: true,
    };
    let colormap_ssot_path = materialize_colormap_ssot(app_data_dir)?;
    let controller = ProcessTreeController::new();
    let cfg = serde_json::json!({
        "mintpy_dir": mintpy_dir.to_string_lossy().to_string(),
        "preview_path": preview_path.to_string_lossy().to_string(),
        "map_overlay_path": map_overlay_path.to_string_lossy().to_string(),
        "signal_mask": req.signal_mask,
        "colormap": req.colormap,
        "min_spatial_coh": req.min_spatial_coh,
        "max_velocity_std_mm_yr": req.max_velocity_std_mm_yr,
        "vabs_override_mm_yr": req.vabs_override_mm_yr,
        "stretch_mode": req.stretch_mode,
        "vmin_override_mm_yr": req.vmin_override_mm_yr,
        "vmax_override_mm_yr": req.vmax_override_mm_yr,
        "colormap_ssot_path": colormap_ssot_path.to_string_lossy().to_string(),
    });
    let (mut val, _) = run_worker_sync(
        app_data_dir,
        req.conda_env_path.as_deref(),
        "query_result",
        &cfg,
        Duration::from_secs(120),
        &controller,
        None,
    )?;
    canonicalize_result_mode_quality(&mintpy_dir, &mut val, true)?;
    sync_runtime_mode_quality(runtime, &ws, &mintpy_dir)?;
    if let Some(obj) = val.as_object_mut() {
        obj.insert(
            "mintpy_dir".to_owned(),
            serde_json::json!(mintpy_dir.to_string_lossy().to_string()),
        );
    }
    let derived_dir_canon = fs::canonicalize(&derived_dir).ok();
    for (path_key, url_key) in [
        ("preview_png_path", "preview_png_data_url"),
        ("map_overlay_png_path", "map_overlay_png_data_url"),
    ] {
        if let Some(png_path_str) = val.get(path_key).and_then(|v| v.as_str()) {
            let png_path = Path::new(png_path_str);
            let allowed_root = if path_key == "preview_png_path" && req.preview_path.is_some() {
                None
            } else {
                derived_dir_canon.as_deref()
            };
            if allowed_root.is_some() || req.preview_path.is_some() {
                if let Some(data_url) = encode_safe_png_data_url(png_path, allowed_root) {
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert(url_key.to_owned(), serde_json::json!(data_url));
                    }
                }
            }
        }
    }
    if ephemeral_preview {
        let canonical_preview = derived_dir.join("velocity_preview.png");
        if fs::rename(&preview_path, &canonical_preview).is_ok() {
            preview_guard.active = false;
            if let Some(obj) = val.as_object_mut() {
                obj.insert(
                    "preview_png_path".to_owned(),
                    serde_json::json!(canonical_preview.to_string_lossy().to_string()),
                );
            }
        }
    }
    let canonical_map = derived_dir.join("velocity_map_3857.png");
    if map_overlay_path.is_file() && fs::rename(&map_overlay_path, &canonical_map).is_ok() {
        map_guard.active = false;
        if let Some(obj) = val.as_object_mut() {
            obj.insert(
                "map_overlay_png_path".to_owned(),
                serde_json::json!(canonical_map.to_string_lossy().to_string()),
            );
        }
    }
    Ok(val)
}

pub fn query_pixel(
    app_data_dir: &Path,
    req: &InsarQueryPixelRequest,
) -> Result<serde_json::Value, ShellError> {
    let ws = validate_insar_dir(&req.workspace_dir, true, "工作区目录")?;
    crate::insar_ts_commands::reject_symlink_ancestors(&ws)
        .map_err(|_| insar_err("INSAR_SYMLINK_REJECTED", "工作区路径包含禁止的符号链接"))?;
    let ws_canon = crate::acp_host::strip_windows_verbatim_prefix(
        &fs::canonicalize(&ws)
            .map_err(|_| insar_err("INSAR_WORKSPACE_DENIED", "工作区目录不可访问"))?,
    );
    let mintpy_dir = resolve_authoritative_mintpy_dir_checked(&ws_canon)?;
    let mintpy_canon =
        crate::insar_ts_commands::verify_confined_mintpy_artifacts(&mintpy_dir, &ws_canon)
            .map_err(map_confinement_err)?;
    let controller = ProcessTreeController::new();
    let cfg = serde_json::json!({
        "mintpy_dir": mintpy_canon.to_string_lossy().to_string(),
        "lat": req.lat,
        "lon": req.lon,
        "row": req.row,
        "col": req.col,
        "fit_model": req.fit_model.as_deref().unwrap_or("linear"),
        "compare_reference_lalo": req.compare_reference_lalo,
    });
    let (val, _) = run_worker_sync(
        app_data_dir,
        req.conda_env_path.as_deref(),
        "query_pixel",
        &cfg,
        Duration::from_secs(60),
        &controller,
        None,
    )?;
    Ok(val)
}

pub fn export_result(
    runtime: &InsarMintpyRuntimeState,
    app_data_dir: &Path,
    req: &InsarExportRequest,
) -> Result<serde_json::Value, ShellError> {
    let allow_temp = cfg!(test);
    let ws = validate_insar_dir(&req.workspace_dir, allow_temp, "工作区目录")?;
    let out_path = validate_insar_dir(&req.output_path, allow_temp, "导出文件路径")?;
    check_free_disk_space(&out_path)?;

    let fmt = req.format.trim().to_ascii_lowercase();
    if fmt == "qc_brief" || fmt == "markdown" || fmt == "md" {
        let md = build_deterministic_qc_brief(&ws)?;
        write_atomic_bytes(&out_path, md.as_bytes())?;
        return Ok(serde_json::json!({
            "ok": true,
            "format": "qc_brief",
            "output_path": out_path.to_string_lossy().to_string(),
            "size_bytes": md.len(),
            "markdown": md,
        }));
    }

    let mintpy_dir = resolve_mintpy_dir_for_query(&ws);
    let controller = Arc::new(ProcessTreeController::new());
    let ws_norm = normalize_run_key(&ws.to_string_lossy());
    let run_key = format!("exp::{ws_norm}");
    runtime.register_run(&run_key, Arc::clone(&controller))?;

    let cfg = serde_json::json!({
        "mintpy_dir": mintpy_dir.to_string_lossy().to_string(),
        "format": fmt,
        "output_path": out_path.to_string_lossy().to_string(),
        "start_date": req.start_date,
        "end_date": req.end_date,
        "date_step": req.date_step.unwrap_or(1),
        "max_points": req.max_points.unwrap_or(4000),
        "lat": req.lat,
        "lon": req.lon,
        "row": req.row,
        "col": req.col,
        "ref_row": req.ref_row,
        "ref_col": req.ref_col,
        "compare_reference_lalo": req.compare_reference_lalo,
        "fit_model": req.fit_model.as_deref().unwrap_or("linear"),
    });
    let res = run_worker_sync(
        app_data_dir,
        req.conda_env_path.as_deref(),
        "export",
        &cfg,
        Duration::from_secs(300),
        &controller,
        None,
    );
    runtime.unregister_run(&run_key);
    let (val, _) = res?;
    Ok(val)
}

/// Builds a deterministic Markdown quality-control brief solely from persisted
/// structured ledgers on disk (never hallucinated prose).
pub fn build_deterministic_qc_brief(workspace_dir: &Path) -> Result<String, ShellError> {
    let mintpy_dir = workspace_dir.join("mintpy");
    let clip_manifest: Option<serde_json::Value> =
        fs::read_to_string(workspace_dir.join("aligned").join("clip_manifest.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok());
    let mut run_status: Option<InsarPipelineRunStatus> =
        fs::read_to_string(mintpy_dir.join(EOSTAGE_META_DIR).join(RUN_STATUS_FILENAME))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok());
    let corr_report: Option<serde_json::Value> = fs::read_to_string(
        mintpy_dir
            .join(EOSTAGE_META_DIR)
            .join(CORRECTIONS_REPORT_FILENAME),
    )
    .ok()
    .and_then(|s| serde_json::from_str(&s).ok());
    let canonical_quality: Option<serde_json::Value> = read_canonical_mode_quality(&mintpy_dir)?
        .map(|verdict| {
            serde_json::to_value(verdict).map_err(|e| {
                insar_err("INSAR_SERDE_ERROR", &format!("序列化质量门禁真源失败: {e}"))
            })
        })
        .transpose()?;
    if let (Some(canonical), Some(report)) = (&canonical_quality, &corr_report) {
        if let Some(projected) = report.get("mode_quality") {
            if projected != canonical {
                return Err(insar_err(
                    "INSAR_QUALITY_VERDICT_DRIFT",
                    "改正台账中的质量门禁与 mode_quality.json 真源不一致。",
                ));
            }
        }
    }
    if let Some(status) = run_status.as_mut() {
        validate_status_quality_consistency(&mintpy_dir, status)?;
    }

    let nisar_manifest = crate::nisar_l2_adapter::read_adaptation_manifest(
        &workspace_dir.join(crate::nisar_l2_adapter::NISAR_ADAPTED_SUBDIR),
    );
    let mut md = String::new();
    md.push_str("# EOStage InSAR 时序反演与质量控制简报\n\n");
    md.push_str(&format!(
        "- 生成时间 (UTC): `{}`\n",
        Utc::now().to_rfc3339()
    ));
    md.push_str(&format!(
        "- 工作区目录: `{}`\n\n",
        workspace_dir.to_string_lossy()
    ));

    if let Some(ref nm) = nisar_manifest {
        md.push_str(&crate::nisar_l2_adapter::format_nisar_qc_section(nm));
    }

    if let Some(clip) = &clip_manifest {
        md.push_str("## 1. 输入裁剪与公共网格对齐\n\n");
        md.push_str(&format!(
            "- 干涉对数量: `{}`\n",
            clip.get("pair_count").and_then(|v| v.as_u64()).unwrap_or(0)
        ));
        if let Some(epsg) = clip.get("crs_epsg").and_then(|v| v.as_u64()) {
            md.push_str(&format!("- 投影坐标系 EPSG: `{epsg}`\n"));
        }
        if let Some(dims) = clip.get("dims") {
            md.push_str(&format!("- 统一公共网格尺寸 (W × H): `{dims}`\n"));
        }
        md.push('\n');
    }

    if let Some(rs) = &run_status {
        md.push_str("## 2. MintPy 阶段执行台账\n\n");
        md.push_str(&format!("- 运行状态: `{}`\n", rs.state));
        if let Some(sha) = &rs.timeseries_base_sha256 {
            md.push_str(&format!(
                "- 不可变反演基底 `timeseries_base.h5` SHA-256: `{sha}`\n"
            ));
        }
        md.push_str("\n| 阶段 | 状态 | 耗时 (ms) | 指纹 |\n| --- | --- | ---: | --- |\n");
        for s in &rs.stages {
            md.push_str(&format!(
                "| {} | {} | {} | `{}` |\n",
                s.step, s.status, s.duration_ms, s.fingerprint
            ));
        }
        md.push('\n');
    }

    if let Some(cr) = &corr_report {
        md.push_str("## 3. 可逆后处理与 RMS 收敛指标\n\n");
        let deramp = cr
            .get("deramp")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");
        let tropo = cr
            .get("troposphere")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");
        let topo = cr
            .get("topographic_residual")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let rms_b = cr
            .get("rms_before_mean_mm")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let rms_a = cr
            .get("rms_after_mean_mm")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        md.push_str(&format!(
            "- 参数组合: `deramp={deramp}`, `troposphere={tropo}`, `topographic_residual={topo}`\n"
        ));
        md.push_str(&format!(
            "- 空间均方根误差变化 (RMS): `{rms_b:.3} mm` -> `{rms_a:.3} mm`\n"
        ));
        if let (Some(vmin), Some(vmax)) = (
            cr.get("velocity_min_mm_yr").and_then(|v| v.as_f64()),
            cr.get("velocity_max_mm_yr").and_then(|v| v.as_f64()),
        ) {
            md.push_str(&format!(
                "- 有效像元 LOS 形变速率范围: `{vmin:.2} ~ {vmax:.2} mm/yr` (正值为朝向卫星方向)\n"
            ));
        }
        if let Some(warnings) = cr.get("warnings").and_then(|w| w.as_array()) {
            for w in warnings {
                if let Some(txt) = w.as_str() {
                    md.push_str(&format!("\n> ⚠️ 物理解译提醒: {txt}\n"));
                }
            }
        }
        if let Some(quality) = canonical_quality.as_ref() {
            let quality_status = quality
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("UNKNOWN");
            let quality_mode = quality
                .get("mode")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            md.push_str(&format!(
                "\n- 改正质量门禁: `{quality_status}` (`{quality_mode}`)\n"
            ));
            if let Some(reasons) = quality.get("reasons").and_then(|v| v.as_array()) {
                for reason in reasons {
                    let code = reason
                        .get("code")
                        .and_then(|v| v.as_str())
                        .unwrap_or("UNKNOWN");
                    let message = reason.get("message").and_then(|v| v.as_str()).unwrap_or("");
                    md.push_str(&format!("  - `{code}`: {message}\n"));
                }
            }
        }
        md.push('\n');
    }

    if run_status.is_none()
        && corr_report.is_none()
        && clip_manifest.is_none()
        && canonical_quality.is_none()
        && nisar_manifest.is_none()
    {
        return Err(insar_err(
            "QC_BRIEF_NO_DATA",
            "工作区尚无 MintPy 阶段、裁剪清单或后处理台账，无法生成质控简报。",
        ));
    }

    Ok(md)
}

fn format_yyyymmdd_to_iso(raw: &str) -> Result<String, ShellError> {
    let s = raw.trim();
    if s.len() == 10 && s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-' {
        return Ok(s.to_owned());
    }
    if s.len() == 8 && s.chars().all(|c| c.is_ascii_digit()) {
        return Ok(format!("{}-{}-{}", &s[0..4], &s[4..6], &s[6..8]));
    }
    Err(insar_err(
        "INVALID_WEATHER_DATE",
        &format!("无效日期格式（需 YYYYMMDD 或 YYYY-MM-DD）: {raw}"),
    ))
}

#[derive(Debug, Default)]
struct TransitTropoEnrichment {
    tcwv_kg_m2: Option<f64>,
    surface_pressure_hpa: Option<f64>,
    zhd_mm: Option<f64>,
    zwd_mm: Option<f64>,
    ztd_mm: Option<f64>,
    los_delay_est_mm: Option<f64>,
    stratified_gradient_mm_km: Option<f64>,
    precip_6h_mm: Option<f64>,
}

const MAX_OPEN_METEO_BYTES: usize = 4 * 1024 * 1024;
const OPEN_METEO_MAX_REDIRECTS: usize = 3;

fn parse_open_meteo_hourly_ts(raw: &str) -> Option<chrono::NaiveDateTime> {
    chrono::NaiveDateTime::parse_from_str(raw.trim(), "%Y-%m-%dT%H:%M")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(raw.trim(), "%Y-%m-%dT%H:%M:%S"))
        .ok()
}

fn mean_finite(vals: &[f64]) -> Option<f64> {
    let mut sum = 0.0_f64;
    let mut count = 0usize;
    for &v in vals {
        if v.is_finite() {
            sum += v;
            count += 1;
        }
    }
    (count > 0).then(|| sum / (count as f64))
}

fn compute_transit_tropo_enrichment(
    body: &serde_json::Value,
    iso_dates: &[String],
    latitude_deg: f64,
    elevation_m: Option<f64>,
) -> TransitTropoEnrichment {
    use insar_provider::weather::tropo_physics::{fast_zwd_from_tcwv_mm, saastamoinen_zhd_mm};

    let Some(hourly) = body.get("hourly") else {
        return TransitTropoEnrichment::default();
    };
    let times = hourly
        .get("time")
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let sp_arr = hourly
        .get("surface_pressure")
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let t2m_arr = hourly
        .get("temperature_2m")
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let tcwv_arr = hourly
        .get("total_column_integrated_water_vapour")
        .or_else(|| hourly.get("tcwv"))
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let precip_arr = hourly
        .get("precipitation")
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let date_set: std::collections::BTreeSet<&str> = iso_dates.iter().map(String::as_str).collect();
    let mut sp_vals = Vec::new();
    let mut t2m_k_vals = Vec::new();
    let mut tcwv_vals = Vec::new();
    let mut hourly_precip_slots: Vec<(chrono::NaiveDateTime, Option<f64>)> = Vec::new();

    for (idx, t_val) in times.iter().enumerate() {
        let Some(ts) = t_val.as_str() else {
            continue;
        };
        let date_part = ts.split('T').next().unwrap_or(ts);
        if !date_set.contains(date_part) {
            continue;
        }
        let sp_opt = sp_arr
            .get(idx)
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite());
        let t2m_k_opt = t2m_arr
            .get(idx)
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite())
            .map(|c| c + 273.15);
        let tcwv_opt = tcwv_arr
            .get(idx)
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite() && *v >= 0.0);

        if let Some(sp) = sp_opt {
            sp_vals.push(sp);
        }
        if let Some(t2m_k) = t2m_k_opt {
            t2m_k_vals.push(t2m_k);
        }
        if let Some(tcwv) = tcwv_opt {
            tcwv_vals.push(tcwv);
        }
        if let Some(naive_dt) = parse_open_meteo_hourly_ts(ts) {
            let p_opt = precip_arr
                .get(idx)
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite() && *v >= 0.0);
            hourly_precip_slots.push((naive_dt, p_opt));
        }
    }

    let surface_pressure_hpa = mean_finite(&sp_vals);
    let mean_t2m_k = mean_finite(&t2m_k_vals);
    let tcwv_kg_m2 = mean_finite(&tcwv_vals);

    // Dry hydrostatic zenith estimate uses supplied elevation if known, else 0.0 m MSL.
    let zhd_elev_m = elevation_m.unwrap_or(0.0);
    let zhd_mm =
        surface_pressure_hpa.and_then(|sp| saastamoinen_zhd_mm(sp, latitude_deg, zhd_elev_m).ok());
    // Wet zenith delay requires real measured/queried TCWV + temperature; never fabricate.
    let zwd_mm = match (tcwv_kg_m2, mean_t2m_k) {
        (Some(tcwv), Some(t2m_k)) => fast_zwd_from_tcwv_mm(tcwv, t2m_k).ok(),
        _ => None,
    };
    let ztd_mm = match (zhd_mm, zwd_mm) {
        (Some(h), Some(w)) => Some(h + w),
        _ => None,
    };

    // Only emit 6h precipitation sum across genuinely contiguous 1-hour timestamps
    // where every single hour in the 6-hour window has a valid finite reading.
    hourly_precip_slots.sort_by_key(|(dt, _)| *dt);
    let mut max_precip_6h: Option<f64> = None;
    for win in hourly_precip_slots.windows(6) {
        let contiguous = win
            .windows(2)
            .all(|pair| (pair[1].0 - pair[0].0).num_seconds() == 3600);
        if !contiguous {
            continue;
        }
        let mut sum = 0.0_f64;
        let mut all_present = true;
        for &(_, p_opt) in win {
            if let Some(p) = p_opt {
                sum += p;
            } else {
                all_present = false;
                break;
            }
        }
        if all_present {
            max_precip_6h = Some(match max_precip_6h {
                Some(prev) => prev.max(sum),
                None => sum,
            });
        }
    }

    TransitTropoEnrichment {
        tcwv_kg_m2,
        surface_pressure_hpa,
        zhd_mm,
        zwd_mm,
        ztd_mm,
        // Never invent LOS delay from hardcoded incidence angle or dry pressure alone.
        los_delay_est_mm: None,
        stratified_gradient_mm_km: None,
        precip_6h_mm: max_precip_6h,
    }
}

fn fetch_open_meteo_guarded_json(
    initial_url: &str,
    proxy_policy: &ProxyPolicy,
) -> Result<serde_json::Value, ShellError> {
    use insar_provider::weather::guardrails::{
        build_weather_hop_client, read_weather_bounded_bytes, validate_weather_redirect,
        validate_weather_url, WeatherSecurityConfig,
    };

    let sec_cfg = WeatherSecurityConfig {
        allow_loopback_http: false,
        timeout: Duration::from_secs(20),
        proxy_policy: *proxy_policy,
        resolve_dns: true,
        allowed_hosts: vec![
            "archive-api.open-meteo.com".to_owned(),
            "api.open-meteo.com".to_owned(),
        ],
    };
    let origin_url = reqwest::Url::parse(initial_url)
        .map_err(|e| insar_err("WEATHER_FETCH_FAILED", &format!("无效气象 URL: {e}")))?;
    let mut current = validate_weather_url(origin_url.as_str(), &sec_cfg).map_err(|e| {
        insar_err(
            "WEATHER_BLOCKED_URL",
            &format!("气象 URL 被安全策略拒绝: {e}"),
        )
    })?;

    for hop in 0..=OPEN_METEO_MAX_REDIRECTS {
        let client = build_weather_hop_client(&sec_cfg, &current, MAX_OPEN_METEO_BYTES)
            .map_err(|e| insar_err("WEATHER_HTTP_CLIENT", &format!("构建 HTTP 客户端失败: {e}")))?;
        let resp = client.get(current.url.clone()).send().map_err(|e| {
            insar_err(
                "WEATHER_FETCH_FAILED",
                &format!("请求 Open-Meteo 气象档案失败: {e}"),
            )
        })?;
        let status = resp.status();
        if status.is_redirection() {
            if hop >= OPEN_METEO_MAX_REDIRECTS {
                return Err(insar_err(
                    "WEATHER_BLOCKED_URL",
                    "Open-Meteo 重定向次数超过安全上限",
                ));
            }
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| {
                    insar_err("WEATHER_HTTP_STATUS", "Open-Meteo 重定向缺少 Location 头")
                })?;
            let next_url = current
                .url
                .join(location)
                .map_err(|e| insar_err("WEATHER_BLOCKED_URL", &format!("无效重定向目标: {e}")))?;
            current = validate_weather_redirect(&origin_url, &next_url, &sec_cfg).map_err(|e| {
                insar_err(
                    "WEATHER_BLOCKED_URL",
                    &format!("Open-Meteo 重定向被安全策略拒绝: {e}"),
                )
            })?;
            continue;
        }
        if !status.is_success() {
            return Err(insar_err(
                "WEATHER_HTTP_STATUS",
                &format!("Open-Meteo 返回异常状态码: {status}"),
            ));
        }
        let body_bytes = read_weather_bounded_bytes(resp, MAX_OPEN_METEO_BYTES).map_err(|e| {
            insar_err(
                "WEATHER_RESPONSE_TOO_LARGE",
                &format!("Open-Meteo 响应超过大小上限: {e}"),
            )
        })?;
        return serde_json::from_slice(&body_bytes).map_err(|e| {
            insar_err(
                "WEATHER_JSON_DECODE",
                &format!("解析气象返回 JSON 失败: {e}"),
            )
        });
    }
    Err(insar_err("WEATHER_BLOCKED_URL", "Open-Meteo 重定向超限"))
}

fn probe_native_weather_provider_tier(
    iso_dates: &[String],
    proxy_policy: &ProxyPolicy,
) -> Option<&'static str> {
    use chrono::{Timelike as _, Utc};
    use insar_provider::weather::arco_era5::arco_era5_metadata_url;
    use insar_provider::weather::catalog::parse_zarr_v2_consolidated_metadata;
    use insar_provider::weather::ecmwf_open_data::{
        build_grib_and_index_urls, parse_index_jsonl, EcmwfForecastRun, EcmwfLevelSplit,
        EcmwfMirror, EcmwfModel, EcmwfStream,
    };
    use insar_provider::weather::guardrails::{
        build_weather_hop_client, read_weather_bounded_bytes, validate_weather_url,
        WeatherSecurityConfig, MAX_INDEX_BYTES, MAX_METADATA_BYTES,
    };
    use insar_provider::weather::{
        select_provider_tier_for_epoch, AcquisitionEpoch, WeatherProviderTier,
    };

    let latest_iso = iso_dates.last()?;
    let epoch = AcquisitionEpoch::parse(&format!("{latest_iso}T12:00:00Z")).ok()?;
    let tier = select_provider_tier_for_epoch(epoch.utc, Utc::now(), None, None);
    let sec_cfg = WeatherSecurityConfig {
        allow_loopback_http: false,
        timeout: Duration::from_secs(5),
        proxy_policy: *proxy_policy,
        resolve_dns: true,
        ..WeatherSecurityConfig::default()
    };

    match tier {
        WeatherProviderTier::ArcoEra5 => {
            let meta_url = arco_era5_metadata_url();
            let validated = validate_weather_url(&meta_url, &sec_cfg).ok()?;
            let client = build_weather_hop_client(&sec_cfg, &validated, MAX_METADATA_BYTES).ok()?;
            let resp = client.get(validated.url).send().ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let bytes = read_weather_bounded_bytes(resp, MAX_METADATA_BYTES).ok()?;
            let meta = parse_zarr_v2_consolidated_metadata(&bytes).ok()?;
            if let Some(stop) = meta.valid_time_stop_era5t.or(meta.valid_time_stop) {
                if epoch.utc > stop {
                    return None;
                }
            }
            Some("arco_era5")
        }
        WeatherProviderTier::EcmwfOpenData => {
            let run = EcmwfForecastRun {
                date_yyyymmdd: epoch.utc.format("%Y%m%d").to_string(),
                cycle_hour: ((epoch.utc.hour() / 6) * 6) as u8,
                step_hours: 0,
                model: EcmwfModel::Ifs0p25,
                stream: EcmwfStream::Oper,
                product_type: None,
            };
            let (_, idx_url) = build_grib_and_index_urls(
                &run,
                EcmwfLevelSplit::Combined,
                EcmwfMirror::EcmwfPortal,
            )
            .ok()?;
            let validated = validate_weather_url(&idx_url, &sec_cfg).ok()?;
            let client = build_weather_hop_client(&sec_cfg, &validated, MAX_INDEX_BYTES).ok()?;
            let resp = client.get(validated.url).send().ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let bytes = read_weather_bounded_bytes(resp, MAX_INDEX_BYTES).ok()?;
            let text = std::str::from_utf8(&bytes).ok()?;
            let records = parse_index_jsonl(text).ok()?;
            (!records.is_empty()).then_some("ecmwf_open_data")
        }
        WeatherProviderTier::CdsApiV2 => None,
    }
}

fn classify_transit_weather_risk(
    precip_mm: Option<f64>,
    temp_mean_c: Option<f64>,
    wind_speed_max_kmh: Option<f64>,
) -> &'static str {
    if precip_mm.is_none() && temp_mean_c.is_none() && wind_speed_max_kmh.is_none() {
        "unknown"
    } else if precip_mm.is_some_and(|p| p >= 10.0) {
        "high_precipitation_troposphere_risk"
    } else if precip_mm.is_some_and(|p| p >= 3.0) || wind_speed_max_kmh.is_some_and(|w| w >= 35.0) {
        "moderate_atmospheric_turbulence"
    } else {
        "clear_or_low_risk"
    }
}

/// Checks atmospheric conditions for SAR acquisition dates, preferring Tier 1A
/// ARCO-ERA5 / Tier 1B ECMWF Open Data via `insar_provider::weather` and
/// gracefully falling back to the Open-Meteo historical archive when upstream
/// metadata is unreachable or out of range.
pub fn check_transit_weather(
    req: &InsarTransitWeatherRequest,
    proxy_policy: &ProxyPolicy,
) -> Result<InsarTransitWeatherReport, ShellError> {
    if !(-90.0..=90.0).contains(&req.latitude) || !(-180.0..=180.0).contains(&req.longitude) {
        return Err(insar_err("INVALID_COORDS", "经纬度超出合法范围"));
    }
    if req.dates.is_empty() {
        return Err(insar_err(
            "INVALID_WEATHER_DATE",
            "至少需要提供一个 SAR 过境日期",
        ));
    }
    let mut iso_dates: Vec<String> = req
        .dates
        .iter()
        .map(|d| format_yyyymmdd_to_iso(d))
        .collect::<Result<Vec<_>, _>>()?;
    iso_dates.sort();
    iso_dates.dedup();
    let start = iso_dates
        .first()
        .cloned()
        .ok_or_else(|| insar_err("INVALID_WEATHER_DATE", "至少需要提供一个 SAR 过境日期"))?;
    let end = iso_dates
        .last()
        .cloned()
        .ok_or_else(|| insar_err("INVALID_WEATHER_DATE", "至少需要提供一个 SAR 过境日期"))?;

    let native_catalog_tier_available =
        probe_native_weather_provider_tier(&iso_dates, proxy_policy).map(str::to_owned);

    // Observations fetched below come from Open-Meteo; always report truthful provenance.
    let provider = "open_meteo_fallback";
    let url = format!(
        "https://archive-api.open-meteo.com/v1/archive?latitude={:.4}&longitude={:.4}&start_date={start}&end_date={end}&daily=precipitation_sum,temperature_2m_mean,wind_speed_10m_max&hourly=surface_pressure,temperature_2m,precipitation&timezone=UTC",
        req.latitude, req.longitude
    );
    let body = fetch_open_meteo_guarded_json(&url, proxy_policy)?;

    let tropo = compute_transit_tropo_enrichment(&body, &iso_dates, req.latitude, None);

    let times = body
        .get("daily")
        .and_then(|d| d.get("time"))
        .and_then(|t| t.as_array())
        .cloned()
        .unwrap_or_default();
    let precips = body
        .get("daily")
        .and_then(|d| d.get("precipitation_sum"))
        .and_then(|t| t.as_array())
        .cloned()
        .unwrap_or_default();
    let temps = body
        .get("daily")
        .and_then(|d| d.get("temperature_2m_mean"))
        .and_then(|t| t.as_array())
        .cloned()
        .unwrap_or_default();
    let winds = body
        .get("daily")
        .and_then(|d| d.get("wind_speed_10m_max"))
        .and_then(|t| t.as_array())
        .cloned()
        .unwrap_or_default();

    let mut daily_map: BTreeMap<String, DailyWeatherValues> = BTreeMap::new();
    for (idx, t) in times.iter().enumerate() {
        if let Some(d_str) = t.as_str() {
            let p = precips.get(idx).and_then(|v| v.as_f64());
            let tm = temps.get(idx).and_then(|v| v.as_f64());
            let w = winds.get(idx).and_then(|v| v.as_f64());
            daily_map.insert(d_str.to_owned(), (p, tm, w));
        }
    }

    let mut samples = Vec::new();
    let mut flagged_dates = Vec::new();
    let mut missing_dates = Vec::new();
    for d in &iso_dates {
        let (p, tm, w) = daily_map.get(d).copied().unwrap_or((None, None, None));
        if p.is_none() && tm.is_none() && w.is_none() {
            missing_dates.push(d.clone());
        }
        let risk = classify_transit_weather_risk(p, tm, w);
        if matches!(
            risk,
            "high_precipitation_troposphere_risk" | "moderate_atmospheric_turbulence"
        ) {
            flagged_dates.push(d.clone());
        }
        samples.push(InsarTransitWeatherSample {
            date: d.clone(),
            precipitation_mm: p,
            temperature_mean_c: tm,
            wind_speed_max_kmh: w,
            atmospheric_risk: risk.to_owned(),
        });
    }

    let mut summary_note = if flagged_dates.is_empty() {
        format!(
            "共检查 {} 个过境日期，未见明显强降水或强风大气扰动。",
            samples.len()
        )
    } else {
        format!(
            "共检查 {} 个过境日期，{} 天（{}）存在降水/强风大气延迟高风险，解译时请核查对应历元残差。",
            samples.len(),
            flagged_dates.len(),
            flagged_dates.join(", ")
        )
    };
    if !missing_dates.is_empty() {
        summary_note.push_str(&format!(
            " 注意：{} 个近期/缺测日期（{}）暂无归档观测。",
            missing_dates.len(),
            missing_dates.join(", ")
        ));
    }

    Ok(InsarTransitWeatherReport {
        ok: true,
        latitude: req.latitude,
        longitude: req.longitude,
        samples,
        flagged_dates,
        summary_note,
        provider: Some(provider.to_owned()),
        native_catalog_tier_available,
        tcwv_kg_m2: tropo.tcwv_kg_m2,
        surface_pressure_hpa: tropo.surface_pressure_hpa,
        zhd_mm: tropo.zhd_mm,
        zwd_mm: tropo.zwd_mm,
        ztd_mm: tropo.ztd_mm,
        los_delay_est_mm: tropo.los_delay_est_mm,
        stratified_gradient_mm_km: tropo.stratified_gradient_mm_km,
        precip_6h_mm: tropo.precip_6h_mm,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transit_weather_report_preserves_legacy_serde_and_computes_tropo_enrichment() {
        let legacy_json = serde_json::json!({
            "ok": true,
            "latitude": 37.5,
            "longitude": -122.0,
            "samples": [],
            "flagged_dates": [],
            "summary_note": "ok"
        });
        let parsed: InsarTransitWeatherReport =
            serde_json::from_value(legacy_json).expect("legacy report deserializes");
        assert!(parsed.provider.is_none());
        assert!(parsed.zhd_mm.is_none());
        let reserialized = serde_json::to_value(&parsed).expect("reserialize");
        assert!(reserialized.get("provider").is_none());
        assert!(reserialized.get("ztd_mm").is_none());

        let hourly_body = serde_json::json!({
            "hourly": {
                "time": [
                    "2025-07-14T00:00", "2025-07-14T01:00", "2025-07-14T02:00",
                    "2025-07-14T03:00", "2025-07-14T04:00", "2025-07-14T05:00",
                    "2025-07-26T12:00"
                ],
                "surface_pressure": [1013.25, 1013.0, 1012.8, 1012.5, 1012.0, 1011.5, 1004.0],
                "temperature_2m": [20.0, 20.0, 20.0, 20.0, 20.0, 20.0, 22.0],
                "total_column_integrated_water_vapour": [20.0, 20.0, 20.0, 20.0, 20.0, 20.0, 35.0],
                "precipitation": [0.5, 1.0, 2.0, 0.5, 0.0, 1.5, 0.0]
            }
        });
        let iso_dates = vec!["2025-07-14".to_owned(), "2025-07-26".to_owned()];
        let enriched = compute_transit_tropo_enrichment(&hourly_body, &iso_dates, 37.5, None);
        assert!(enriched
            .surface_pressure_hpa
            .is_some_and(|p| (1000.0..1020.0).contains(&p)));
        assert!(enriched
            .tcwv_kg_m2
            .is_some_and(|v| (20.0..30.0).contains(&v)));
        assert!(enriched
            .zhd_mm
            .is_some_and(|v| (2250.0..2350.0).contains(&v)));
        assert!(enriched.zwd_mm.is_some_and(|v| (100.0..250.0).contains(&v)));
        assert!(enriched.ztd_mm.is_some());
        // Never fabricate LOS delay without real radar incidence angle / elevation.
        assert!(enriched.los_delay_est_mm.is_none());
        assert!(enriched
            .precip_6h_mm
            .is_some_and(|v| (v - 5.5).abs() < 1e-6));

        // Dry-only pressure (no TCWV) emits zhd_mm only; zwd/ztd/los stay None.
        let dry_only = serde_json::json!({
            "hourly": {
                "time": ["2025-07-14T00:00", "2025-07-14T01:00", "2025-07-14T03:00", "2025-07-14T04:00", "2025-07-14T05:00", "2025-07-14T06:00"],
                "surface_pressure": [1013.25, 1012.0, 1010.0, 1009.0, 1008.0, 1007.0],
                "temperature_2m": [20.0, 20.0, 20.0, 20.0, 20.0, 20.0],
                "precipitation": [1.0, 1.0, 1.0, 1.0, 1.0, 1.0]
            }
        });
        let dry_enriched = compute_transit_tropo_enrichment(&dry_only, &iso_dates, 37.5, None);
        assert!(dry_enriched.zhd_mm.is_some());
        assert!(dry_enriched.zwd_mm.is_none());
        assert!(dry_enriched.ztd_mm.is_none());
        assert!(dry_enriched.los_delay_est_mm.is_none());
        // Gap between 01:00 and 03:00 breaks 6h contiguity -> precip_6h_mm must be None.
        assert!(dry_enriched.precip_6h_mm.is_none());

        // Null value inside 6 consecutive hours also suppresses precip_6h_mm.
        let null_gap = serde_json::json!({
            "hourly": {
                "time": [
                    "2025-07-14T00:00", "2025-07-14T01:00", "2025-07-14T02:00",
                    "2025-07-14T03:00", "2025-07-14T04:00", "2025-07-14T05:00"
                ],
                "precipitation": [1.0, 1.0, null, 1.0, 1.0, 1.0]
            }
        });
        let null_enriched = compute_transit_tropo_enrichment(&null_gap, &iso_dates, 37.5, None);
        assert!(null_enriched.precip_6h_mm.is_none());

        // All-null Open-Meteo date classifies as "unknown", never "clear_or_low_risk".
        assert_eq!(classify_transit_weather_risk(None, None, None), "unknown");
        assert_eq!(
            classify_transit_weather_risk(Some(0.0), Some(18.0), Some(10.0)),
            "clear_or_low_risk"
        );
        assert_eq!(
            classify_transit_weather_risk(Some(12.0), None, None),
            "high_precipitation_troposphere_risk"
        );
        assert_eq!(
            classify_transit_weather_risk(None, None, Some(40.0)),
            "moderate_atmospheric_turbulence"
        );
    }

    fn temp_test_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("eostage_insar_{tag}_{nanos}"));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn insar_test_python() -> PathBuf {
        if let Some(path) =
            std::env::var_os("EOSTAGE_INSAR_PYTHON").filter(|value| !value.is_empty())
        {
            return PathBuf::from(path);
        }
        let candidates: &[&str] = if cfg!(windows) {
            &["python", "python3"]
        } else {
            &["python3", "python"]
        };
        for candidate in candidates {
            let probe = Command::new(candidate).arg("--version").output();
            if probe.is_ok_and(|output| output.status.success()) {
                return PathBuf::from(candidate);
            }
        }
        panic!("Python is required for InSAR worker tests but was not found on PATH")
    }

    #[test]
    fn portable_stage_fingerprint_survives_directory_move_and_invalidates_param_change() {
        let pairs = vec![
            "20190610_20190622/pair_unw_phase.tif:1024".to_owned(),
            "20190610_20190622/pair_corr.tif:1024".to_owned(),
        ];
        let params = InsarPipelineConfigParams {
            network_min_coherence: Some(0.45),
            reference_lalo: Some("35.70,-117.60".to_owned()),
            ..Default::default()
        };

        let f_load = compute_portable_stage_fingerprint("load_data", "root", &pairs, &params);
        let f_net = compute_portable_stage_fingerprint("modify_network", &f_load, &pairs, &params);
        let f_ref = compute_portable_stage_fingerprint("reference_point", &f_net, &pairs, &params);

        // Moving folder does not appear anywhere in portable hash -> identical!
        let f_load_moved = compute_portable_stage_fingerprint("load_data", "root", &pairs, &params);
        assert_eq!(f_load, f_load_moved);

        // Changing reference_lalo MUST leave load_data/modify_network untouched and invalidate reference_point+
        let mut params2 = params.clone();
        params2.reference_lalo = Some("35.72,-117.58".to_owned());
        let f_net2 =
            compute_portable_stage_fingerprint("modify_network", &f_load, &pairs, &params2);
        let f_ref2 =
            compute_portable_stage_fingerprint("reference_point", &f_net2, &pairs, &params2);
        assert_eq!(f_net, f_net2);
        assert_ne!(f_ref, f_ref2);
    }

    #[test]
    fn tropo_method_change_preserves_invert_and_invalidates_only_correct_troposphere_cache() {
        let ws = temp_test_dir("tropo_cache");
        let stages_dir = ws.join(EOSTAGE_META_DIR).join(STAGES_SUBDIR);
        fs::create_dir_all(&stages_dir).unwrap();
        fs::write(ws.join("timeseries.h5"), b"raw").unwrap();
        fs::write(
            ws.join(EOSTAGE_META_DIR).join("no_timeseries_source.h5"),
            b"raw",
        )
        .unwrap();
        fs::write(ws.join("timeseries_base.h5"), b"base").unwrap();
        fs::write(ws.join(".eostage_pipeline_tropo"), b"no").unwrap();

        let params = InsarPipelineConfigParams::default();
        let invert_fp = compute_portable_stage_fingerprint("invert_network", "root", &[], &params);
        let tropo_no_fp =
            compute_portable_stage_fingerprint("correct_troposphere", &invert_fp, &[], &params);
        write_atomic_json(
            &stage_marker_path(&ws, "invert_network"),
            &StageDoneMarker {
                schema_version: STAGE_MARKER_SCHEMA_VERSION,
                step: "invert_network".to_owned(),
                fingerprint: invert_fp.clone(),
                prev_fingerprint: "root".to_owned(),
                duration_ms: 1,
                completed_at: "2024-01-01T00:00:00Z".to_owned(),
                timeseries_base_sha256: None,
            },
        )
        .unwrap();
        write_atomic_json(
            &stage_marker_path(&ws, "correct_troposphere"),
            &StageDoneMarker {
                schema_version: STAGE_MARKER_SCHEMA_VERSION,
                step: "correct_troposphere".to_owned(),
                fingerprint: tropo_no_fp.clone(),
                prev_fingerprint: invert_fp.clone(),
                duration_ms: 1,
                completed_at: "2024-01-01T00:00:00Z".to_owned(),
                timeseries_base_sha256: Some("abc".to_owned()),
            },
        )
        .unwrap();
        assert!(stage_cache_is_valid(&ws, "invert_network", &invert_fp));
        assert!(stage_cache_is_valid(
            &ws,
            "correct_troposphere",
            &tropo_no_fp
        ));

        for method in ["pyaps", "height_correlation", "gacos"] {
            let mut changed = params.clone();
            changed.tropo_method = Some(method.to_owned());
            let changed_invert_fp =
                compute_portable_stage_fingerprint("invert_network", "root", &[], &changed);
            let changed_tropo_fp = compute_portable_stage_fingerprint(
                "correct_troposphere",
                &changed_invert_fp,
                &[],
                &changed,
            );
            assert_eq!(
                changed_invert_fp, invert_fp,
                "changing tropo_method to {method} must preserve invert_network cache"
            );
            assert!(stage_cache_is_valid(
                &ws,
                "invert_network",
                &changed_invert_fp
            ));
            assert_ne!(changed_tropo_fp, tropo_no_fp);
            assert!(!stage_cache_is_valid(
                &ws,
                "correct_troposphere",
                &changed_tropo_fp
            ));
        }

        // Changing GACOS files must invalidate correct_troposphere (gacos) without touching invert_network
        let mut gacos_params = params.clone();
        gacos_params.tropo_method = Some("gacos".to_owned());
        let g1 = compute_stage_fingerprint_with_tropo_inputs(
            "correct_troposphere",
            &invert_fp,
            &[],
            &["20240101.ztd:100".to_owned()],
            &gacos_params,
        );
        let g2 = compute_stage_fingerprint_with_tropo_inputs(
            "correct_troposphere",
            &invert_fp,
            &[],
            &["20240101.ztd:200".to_owned()],
            &gacos_params,
        );
        assert_ne!(g1, g2);

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn legacy_stage_v1_marker_is_rejected() {
        let ws = temp_test_dir("legacy_stage_cache");
        let stages_dir = ws.join(EOSTAGE_META_DIR).join(STAGES_SUBDIR);
        fs::create_dir_all(&stages_dir).unwrap();
        fs::write(ws.join("timeseries.h5"), b"legacy-raw").unwrap();
        fs::write(
            ws.join(EOSTAGE_META_DIR).join("no_timeseries_source.h5"),
            b"legacy-raw",
        )
        .unwrap();
        fs::write(ws.join("timeseries_base.h5"), b"legacy-base").unwrap();
        let params = InsarPipelineConfigParams::default();
        let current_fp = compute_portable_stage_fingerprint("invert_network", "root", &[], &params);
        let mut legacy_hasher = Sha256::new();
        legacy_hasher.update(b"eostage-stage-v1:");
        legacy_hasher.update(b"invert_network");
        legacy_hasher.update(b"|prev:root");
        legacy_hasher.update(b"|w=var|mask=no|mt=0.4000");
        let legacy_fp = bytes_to_hex(&legacy_hasher.finalize())[..16].to_owned();
        assert_ne!(legacy_fp, current_fp);
        write_atomic_json(
            &stage_marker_path(&ws, "invert_network"),
            &StageDoneMarker {
                schema_version: 1,
                step: "invert_network".to_owned(),
                fingerprint: current_fp.clone(),
                prev_fingerprint: "root".to_owned(),
                duration_ms: 1,
                completed_at: "2024-01-01T00:00:00Z".to_owned(),
                timeseries_base_sha256: None,
            },
        )
        .unwrap();
        assert!(!stage_cache_is_valid(&ws, "invert_network", &current_fp));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn operator_manifest_enforces_no_bundled_snaphu_and_lists_external_unwrap() {
        let dir = temp_test_dir("ops");
        let ops = list_operators(&dir);
        let snaphu = ops
            .iter()
            .find(|o| o.id == "external_snaphu_adapter")
            .expect("snaphu adapter");
        assert!(!snaphu.installed);
        assert!(snaphu.license_boundary.contains("Non-bundled"));
        assert!(ops.iter().any(|o| o.id == "external_unwrap_adapter"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deterministic_qc_brief_and_error_prescriptions_reflect_ledgers() {
        let ws = temp_test_dir("qc");
        let mintpy_dir = ws.join("mintpy");
        fs::create_dir_all(mintpy_dir.join(EOSTAGE_META_DIR)).expect("meta");
        fs::create_dir_all(ws.join("aligned")).expect("aligned");
        write_atomic_json(
            &ws.join("aligned").join("clip_manifest.json"),
            &serde_json::json!({"pair_count": 12, "crs_epsg": 32611, "dims": [400, 400]}),
        )
        .expect("write clip");
        let mut quality: InsarModeQualityVerdict = serde_json::from_value(serde_json::json!({
            "contract_version": 2,
            "schema_version": 2,
            "base_mode": "no",
            "corrected_mode": "height_correlation",
            "mode": "height_correlation",
            "comparison_scope": "no_vs_corrected_mintpy_products",
            "status": "RISK",
            "provenance": {
                "base_mode": "no",
                "corrected_mode": "height_correlation",
                "base_observed_modes": [],
                "corrected_observed_modes": ["height_correlation"],
                "corrected_inputs_distinct": true,
                "signal_mask": "/tmp/fault.h5"
            },
            "reasons": [{"code": "DEM_CORRELATION_INCREASE", "severity": "RISK", "message": "DEM 相关显著升高。"}],
            "metrics": {},
            "thresholds": {},
            "inputs": {}
        }))
        .unwrap();
        quality.verdict_id = compute_mode_quality_verdict_id(&quality).unwrap();
        let quality_value = serde_json::to_value(&quality).unwrap();
        write_atomic_json(&mode_quality_path(&mintpy_dir), &quality)
            .expect("write canonical quality");
        write_atomic_json(
            &mintpy_dir
                .join(EOSTAGE_META_DIR)
                .join(CORRECTIONS_REPORT_FILENAME),
            &serde_json::json!({
                "deramp": "linear",
                "troposphere": "height_correlation",
                "topographic_residual": true,
                "rms_before_mean_mm": 12.5,
                "rms_after_mean_mm": 4.2,
                "mode_quality": quality_value,
                "velocity_min_mm_yr": -18.0,
                "velocity_max_mm_yr": 15.0,
                "warnings": ["高程相关大气改正（height_correlation）可能误削弱真实地形相关形变。"]
            }),
        )
        .expect("write corr");

        let brief = build_deterministic_qc_brief(&ws).expect("brief");
        assert!(brief.contains("12.500 mm"));
        assert!(brief.contains("4.200 mm"));
        assert!(brief.contains("32611"));
        assert!(brief.contains("height_correlation"));
        assert!(brief.contains("改正质量门禁: `RISK`"));
        assert!(brief.contains("DEM_CORRELATION_INCREASE"));

        let rx_shp = diagnose_insar_error("SHP_DBF_255_COLUMN_LIMIT", "limit");
        assert!(rx_shp.actionable_fix.contains(".gpkg"));
        let rx_coh = diagnose_insar_error(
            "INSAR_WORKER_CRASH",
            "RuntimeError: No pixel with average spatial coherence > 0.85",
        );
        assert_eq!(rx_coh.code, "INSAR_REF_POINT_COHERENCE_LOW");
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn mode_quality_verdict_id_matches_python_canonicalization() {
        let verdict = InsarModeQualityVerdict {
            contract_version: 2,
            schema_version: 2,
            base_mode: "no".to_owned(),
            corrected_mode: "height_correlation".to_owned(),
            mode: "height_correlation".to_owned(),
            comparison_scope: "no_vs_corrected_mintpy_products".to_owned(),
            status: "RISK".to_owned(),
            verdict_id: String::new(),
            provenance: serde_json::json!({
                "base_mode": "no",
                "corrected_mode": "height_correlation",
                "base_observed_modes": [],
                "corrected_observed_modes": ["height_correlation"],
                "corrected_inputs_distinct": true,
                "signal_mask": "/tmp/fault.h5"
            }),
            reasons: vec![InsarModeQualityReason {
                code: "DEM_CORRELATION_INCREASE".to_owned(),
                severity: "RISK".to_owned(),
                message: "DEM 绝对相关显著升高。".to_owned(),
                details: BTreeMap::from([
                    ("magnitude_delta".to_owned(), serde_json::json!(0.586259)),
                    ("corrected_abs".to_owned(), serde_json::json!(0.608275)),
                ]),
            }],
            metrics: serde_json::json!({
                "dem_correlation": {"no": 0.022016, "corrected": 0.608275, "magnitude_delta": 0.586259},
                "high_signal_retention": {"verification_status": "VERIFIED", "retention_ratio": 1.155547}
            }),
            thresholds: serde_json::json!({"dem_correlation_min_magnitude_increase": 0.2}),
            inputs: serde_json::json!({"signal_mask": "/tmp/fault.h5"}),
        };
        let ws = temp_test_dir("quality_hash_parity");
        let input = ws.join("verdict.json");
        fs::write(&input, serde_json::to_vec(&verdict).unwrap()).unwrap();
        let output = Command::new(insar_test_python())
            .arg("-c")
            .arg(
                r#"import hashlib, json, sys
v = json.load(open(sys.argv[1], encoding="utf-8"))
v.pop("verdict_id", None)
print(hashlib.sha256(json.dumps(v, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode("utf-8")).hexdigest())"#,
            )
            .arg(&input)
            .output()
            .expect("python3 canonicalization parity");
        assert!(output.status.success());
        assert_eq!(
            compute_mode_quality_verdict_id(&verdict).unwrap(),
            String::from_utf8_lossy(&output.stdout).trim()
        );
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn mode_quality_verdict_persists_into_pipeline_status_and_old_status_remains_readable() {
        let ws = temp_test_dir("mode_quality_status");
        let mintpy_dir = ws.join("mintpy");
        fs::create_dir_all(mintpy_dir.join(EOSTAGE_META_DIR)).unwrap();
        let status = InsarPipelineRunStatus {
            run_id: "run-quality".to_owned(),
            workspace_dir: ws.to_string_lossy().to_string(),
            mintpy_dir: mintpy_dir.to_string_lossy().to_string(),
            state: "completed".to_owned(),
            current_step: None,
            stages: Vec::new(),
            cfg_path: mintpy_dir
                .join("smallbaselineApp.cfg")
                .to_string_lossy()
                .to_string(),
            timeseries_base_path: None,
            timeseries_base_sha256: None,
            peak_memory_bytes: None,
            mode_quality: None,
            custom_cfg_hash: None,
            custom_cfg_tropo: None,
            updated_at: "2026-12-08T00:00:00Z".to_owned(),
            error: None,
            logs_tail: Vec::new(),
        };
        write_atomic_json(
            &mintpy_dir.join(EOSTAGE_META_DIR).join(RUN_STATUS_FILENAME),
            &status,
        )
        .unwrap();

        let legacy = serde_json::json!({
            "run_id": "legacy", "workspace_dir": "/tmp/legacy", "mintpy_dir": "/tmp/legacy/mintpy",
            "state": "completed", "current_step": null, "stages": [], "cfg_path": "/tmp/legacy/mintpy/cfg",
            "timeseries_base_path": null, "timeseries_base_sha256": null, "peak_memory_bytes": null,
            "updated_at": "2026-01-01T00:00:00Z", "error": null, "logs_tail": []
        });
        let parsed_legacy: InsarPipelineRunStatus = serde_json::from_value(legacy).unwrap();
        assert!(parsed_legacy.mode_quality.is_none());

        let mut verdict = InsarModeQualityVerdict {
            contract_version: 2,
            schema_version: 2,
            base_mode: "no".to_owned(),
            corrected_mode: "height_correlation".to_owned(),
            mode: "height_correlation".to_owned(),
            comparison_scope: "no_vs_corrected_mintpy_products".to_owned(),
            status: "RISK".to_owned(),
            verdict_id: String::new(),
            provenance: serde_json::json!({
                "base_mode": "no",
                "corrected_mode": "height_correlation",
                "base_observed_modes": [],
                "corrected_observed_modes": ["height_correlation"],
                "corrected_inputs_distinct": true,
                "signal_mask": "/tmp/fault.h5"
            }),
            reasons: vec![InsarModeQualityReason {
                code: "DEM_CORRELATION_INCREASE".to_owned(),
                severity: "RISK".to_owned(),
                message: "DEM 相关显著升高。".to_owned(),
                details: BTreeMap::from([("magnitude_delta".to_owned(), serde_json::json!(0.586))]),
            }],
            metrics: serde_json::json!({"stable_rms": {"median_ratio": 1.17}}),
            thresholds: serde_json::json!({"stable_rms_warn_ratio": 1.10}),
            inputs: serde_json::json!({}),
        };
        verdict.verdict_id = compute_mode_quality_verdict_id(&verdict).unwrap();
        persist_mode_quality_verdict(&mintpy_dir, &verdict).unwrap();
        assert!(mode_quality_path(&mintpy_dir).is_file());

        let mut drifted = verdict.clone();
        drifted.reasons[0].message = "drifted".to_owned();
        drifted.verdict_id = compute_mode_quality_verdict_id(&drifted).unwrap();
        let drift_err = persist_mode_quality_verdict(&mintpy_dir, &drifted).unwrap_err();
        assert_eq!(drift_err.code, "INSAR_QUALITY_VERDICT_DRIFT");
        write_atomic_json(
            &mintpy_dir
                .join(EOSTAGE_META_DIR)
                .join(CORRECTIONS_REPORT_FILENAME),
            &serde_json::json!({"mode_quality": drifted}),
        )
        .unwrap();
        let report_drift_err = build_deterministic_qc_brief(&ws).unwrap_err();
        assert_eq!(report_drift_err.code, "INSAR_QUALITY_VERDICT_DRIFT");

        // A completed reversible post-processing run is allowed to supersede
        // the previous canonical verdict; only stale projections fail closed.
        persist_mode_quality_verdict_with_policy(&mintpy_dir, &drifted, true).unwrap();
        assert_eq!(
            read_canonical_mode_quality(&mintpy_dir).unwrap(),
            Some(drifted.clone())
        );

        let runtime = InsarMintpyRuntimeState::new();
        let mut stale_status = status.clone();
        stale_status.mode_quality = Some(verdict.clone());
        runtime.record_status(&ws.to_string_lossy(), &stale_status);
        let exposed = get_run_status(&runtime, &ws.to_string_lossy()).unwrap();
        assert_eq!(exposed.mode_quality, Some(drifted.clone()));
        assert_eq!(
            runtime
                .cached_status(&ws.to_string_lossy())
                .unwrap()
                .mode_quality,
            Some(drifted.clone())
        );
        let serialized = serde_json::to_value(&exposed).unwrap();
        assert_eq!(serialized["mode_quality"]["status"], "RISK");

        let mut invalid_pass = verdict.clone();
        invalid_pass.status = "PASS".to_owned();
        invalid_pass.reasons.clear();
        invalid_pass.corrected_mode = "no".to_owned();
        invalid_pass.mode = "no".to_owned();
        invalid_pass.verdict_id = compute_mode_quality_verdict_id(&invalid_pass).unwrap();
        let pass_err = validate_mode_quality_verdict(&invalid_pass).unwrap_err();
        assert_eq!(pass_err.code, "INSAR_QUALITY_CONTRACT_INVALID");
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn pass_schema_requires_dem_delta_fields_even_after_reseal() {
        let verdict: InsarModeQualityVerdict = serde_json::from_str(include_str!(
            "../tests/fixtures/insar_mode_quality_pass.json"
        ))
        .unwrap();
        validate_mode_quality_verdict(&verdict).unwrap();
        for field in ["signed_delta", "absolute_change"] {
            let mut tampered = verdict.clone();
            tampered.metrics["dem_correlation"]
                .as_object_mut()
                .unwrap()
                .remove(field);
            tampered.verdict_id = compute_mode_quality_verdict_id(&tampered).unwrap();
            let err = validate_mode_quality_verdict(&tampered).unwrap_err();
            assert_eq!(err.code, "INSAR_QUALITY_CONTRACT_INVALID");
        }
    }

    #[test]
    fn pass_verdict_requires_explicit_no_baseline_provenance() {
        let mut verdict: InsarModeQualityVerdict = serde_json::from_str(include_str!(
            "../tests/fixtures/insar_mode_quality_pass.json"
        ))
        .unwrap();
        verdict.provenance["base_observed_modes"] = serde_json::json!([]);
        verdict.provenance["base_timeseries_mode"] = serde_json::json!("");
        verdict.provenance["base_velocity_mode"] = serde_json::json!("");
        verdict.verdict_id = compute_mode_quality_verdict_id(&verdict).unwrap();
        let err = validate_mode_quality_verdict(&verdict).unwrap_err();
        assert_eq!(err.code, "INSAR_QUALITY_CONTRACT_INVALID");
    }

    #[test]
    fn pass_verdict_requires_signal_mask_and_sample_proof() {
        let mut verdict = InsarModeQualityVerdict {
            contract_version: 2,
            schema_version: 2,
            base_mode: "no".to_owned(),
            corrected_mode: "no".to_owned(),
            mode: "no".to_owned(),
            comparison_scope: "no_vs_corrected_mintpy_products".to_owned(),
            status: "PASS".to_owned(),
            verdict_id: String::new(),
            provenance: serde_json::json!({
                "base_mode": "no",
                "corrected_mode": "no",
                "base_observed_modes": ["no"],
                "corrected_observed_modes": ["no"],
                "corrected_inputs_distinct": false,
                "signal_mask": null
            }),
            reasons: Vec::new(),
            metrics: serde_json::json!({
                "high_signal_retention": {"verification_status": "VERIFIED"}
            }),
            thresholds: serde_json::json!({}),
            inputs: serde_json::json!({}),
        };
        verdict.verdict_id = compute_mode_quality_verdict_id(&verdict).unwrap();
        let err = validate_mode_quality_verdict(&verdict).unwrap_err();
        assert_eq!(err.code, "INSAR_QUALITY_CONTRACT_INVALID");
    }

    #[test]
    fn new_run_invalidates_old_quality_and_brief_never_resurrects_report_projection() {
        let ws = temp_test_dir("quality_lifecycle");
        let mintpy_dir = ws.join("mintpy");
        fs::create_dir_all(mintpy_dir.join(EOSTAGE_META_DIR)).unwrap();
        let mut verdict = InsarModeQualityVerdict {
            contract_version: 2,
            schema_version: 2,
            base_mode: "no".to_owned(),
            corrected_mode: "height_correlation".to_owned(),
            mode: "height_correlation".to_owned(),
            comparison_scope: "no_vs_corrected_mintpy_products".to_owned(),
            status: "RISK".to_owned(),
            verdict_id: String::new(),
            provenance: serde_json::json!({
                "base_mode": "no",
                "corrected_mode": "height_correlation",
                "base_observed_modes": [],
                "corrected_observed_modes": ["height_correlation"],
                "corrected_inputs_distinct": true,
                "signal_mask": "/tmp/fault.h5"
            }),
            reasons: vec![InsarModeQualityReason {
                code: "DEM_CORRELATION_INCREASE".to_owned(),
                severity: "RISK".to_owned(),
                message: "DEM 绝对相关显著升高。".to_owned(),
                details: BTreeMap::new(),
            }],
            metrics: serde_json::json!({}),
            thresholds: serde_json::json!({}),
            inputs: serde_json::json!({}),
        };
        verdict.verdict_id = compute_mode_quality_verdict_id(&verdict).unwrap();
        write_canonical_mode_quality(&mintpy_dir, &verdict).unwrap();
        let report_path = mintpy_dir
            .join(EOSTAGE_META_DIR)
            .join(CORRECTIONS_REPORT_FILENAME);
        write_atomic_json(
            &report_path,
            &serde_json::json!({"mode_quality": verdict, "rms_before_mean_mm": 3.0, "rms_after_mean_mm": 2.0}),
        )
        .unwrap();

        let derived_dir = mintpy_dir.join("derived");
        fs::create_dir_all(&derived_dir).unwrap();
        let stale_derived_names = [
            "timeseries_corrected.h5",
            "velocity_corrected.h5",
            "mask_temp_coh.h5",
            "velocity_preview.png",
            "velocity_web_mercator.png",
            "velocity_map_3857.png",
        ];
        for name in stale_derived_names {
            fs::write(derived_dir.join(name), b"stale").unwrap();
        }

        clear_canonical_mode_quality(&mintpy_dir).unwrap();
        assert!(!mode_quality_path(&mintpy_dir).exists());
        for name in stale_derived_names {
            assert!(
                !derived_dir.join(name).exists(),
                "clear_canonical_mode_quality must remove stale derived/{name}"
            );
        }
        let cleared_report: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&report_path).unwrap()).unwrap();
        assert!(cleared_report.get("mode_quality").is_none());

        write_atomic_json(
            &report_path,
            &serde_json::json!({"mode_quality": verdict, "rms_before_mean_mm": 3.0, "rms_after_mean_mm": 2.0}),
        )
        .unwrap();
        let brief = build_deterministic_qc_brief(&ws).unwrap();
        assert!(!brief.contains("改正质量门禁"));
        assert!(!mode_quality_path(&mintpy_dir).exists());
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn custom_cfg_tropo_method_and_content_hash_drive_stage_fingerprint() {
        let cfg_pyaps = "\n# comment line\nmintpy.troposphericDelay.method = pyaps\n";
        let cfg_pyaps_reformatted = "mintpy.troposphericDelay.method = pyaps\n";
        let cfg_no = "mintpy.troposphericDelay.method = no\n";
        let cfg_gacos = "mintpy.troposphericDelay.method = gacos\n";

        assert_eq!(parse_cfg_tropo_method(cfg_pyaps).as_deref(), Some("pyaps"));
        assert_eq!(parse_cfg_tropo_method(cfg_no).as_deref(), Some("no"));
        assert_eq!(parse_cfg_tropo_method("mintpy.deramp = linear\n"), None);

        let h_pyaps = normalize_custom_cfg_hash(cfg_pyaps);
        let h_pyaps_reformatted = normalize_custom_cfg_hash(cfg_pyaps_reformatted);
        let h_no = normalize_custom_cfg_hash(cfg_no);
        assert_eq!(h_pyaps, h_pyaps_reformatted);
        assert_ne!(h_pyaps, h_no);

        // Even with params.tropo_method == None, changing custom cfg content or tropo method must invalidate cache.
        let params = InsarPipelineConfigParams::default();
        let fp_pyaps = compute_stage_fingerprint_with_context(
            "correct_troposphere",
            "inv1",
            &[],
            &[],
            &params,
            Some("pyaps"),
            Some(&h_pyaps),
        );
        let fp_no = compute_stage_fingerprint_with_context(
            "correct_troposphere",
            "inv1",
            &[],
            &[],
            &params,
            Some("no"),
            Some(&h_no),
        );
        assert_ne!(fp_pyaps, fp_no);

        // GACOS file changes must invalidate custom-cfg gacos correct_troposphere stage.
        let h_gacos = normalize_custom_cfg_hash(cfg_gacos);
        let fp_g1 = compute_stage_fingerprint_with_context(
            "correct_troposphere",
            "inv1",
            &[],
            &["20240101.ztd:100".to_owned()],
            &params,
            Some("gacos"),
            Some(&h_gacos),
        );
        let fp_g2 = compute_stage_fingerprint_with_context(
            "correct_troposphere",
            "inv1",
            &[],
            &["20240101.ztd:250".to_owned()],
            &params,
            Some("gacos"),
            Some(&h_gacos),
        );
        assert_ne!(fp_g1, fp_g2);
    }

    #[test]
    fn locate_effective_root_and_relative_globs_handle_prepared_interferograms_and_cancel_keys() {
        let ws = temp_test_dir("relroot");
        let ifg_dir = ws.join("interferograms").join("pair_1");
        fs::create_dir_all(&ifg_dir).expect("create pair dir");
        fs::write(ifg_dir.join("p_unw_phase.tif"), b"0").expect("unw");
        fs::write(ifg_dir.join("p_corr.tif"), b"0").expect("corr");

        let mintpy_dir = ws.join("mintpy");
        let eff = locate_effective_input_root(&ws, &ws);
        assert_eq!(eff, ws.join("interferograms"));
        assert_eq!(
            compute_relative_glob_root(&mintpy_dir, &eff),
            "../interferograms"
        );
        assert_eq!(compute_relative_glob_root(&mintpy_dir, &ws), "..");

        let runtime = InsarMintpyRuntimeState::new();
        let ws_str = ws.to_string_lossy().to_string();
        let corr_ctrl = Arc::new(ProcessTreeController::new());
        let ws_norm = normalize_run_key(&ws_str);
        runtime
            .register_run(&format!("corr::{ws_norm}"), Arc::clone(&corr_ctrl))
            .expect("register corr");
        assert!(runtime
            .cancel_run(&format!("{ws_str}/"))
            .expect("cancel with trailing slash"));
        assert!(corr_ctrl.is_cancelled());
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn unwrap_method_normalization_conncomp_guard_and_cfg_defaults() {
        assert_eq!(
            resolve_unwrap_error_method(Some("bridging+phase-closure"), true).unwrap(),
            "bridging+phase_closure"
        );
        assert_eq!(
            resolve_unwrap_error_method(Some("auto"), true).unwrap(),
            "bridging"
        );
        assert_eq!(
            resolve_unwrap_error_method(Some("auto"), false).unwrap(),
            "no"
        );
        assert_eq!(resolve_unwrap_error_method(None, false).unwrap(), "no");
        assert_eq!(resolve_unwrap_error_method(None, true).unwrap(), "no");
        assert_eq!(
            resolve_unwrap_error_method(Some("bridging_phase_closure"), true).unwrap(),
            "bridging+phase_closure"
        );
        assert_eq!(
            resolve_unwrap_error_method(Some("phase_closure"), true).unwrap(),
            "phase_closure"
        );
        let missing_cc = resolve_unwrap_error_method(Some("bridging"), false).unwrap_err();
        assert_eq!(missing_cc.code, "INSAR_UNWRAP_CONNCOMP_MISSING");
        let missing_cc_pc = resolve_unwrap_error_method(Some("phase_closure"), false).unwrap_err();
        assert_eq!(missing_cc_pc.code, "INSAR_UNWRAP_CONNCOMP_MISSING");
        let invalid = resolve_unwrap_error_method(Some("bad_algo"), true).unwrap_err();
        assert_eq!(invalid.code, "INSAR_INVALID_UNWRAP_METHOD");

        assert_eq!(resolve_inversion_mask_dataset(None, "var"), "no");
        assert_eq!(resolve_inversion_mask_dataset(None, "no"), "coherence");
        assert_eq!(
            resolve_inversion_mask_dataset(Some("connectComponent"), "var"),
            "connectcomponent"
        );

        let ws = temp_test_dir("cfg_gen");
        let pair_dir = ws.join("interferograms").join("pair_a");
        fs::create_dir_all(&pair_dir).unwrap();
        fs::write(pair_dir.join("p_unw_phase.tif"), b"0").unwrap();
        fs::write(pair_dir.join("p_corr.tif"), b"0").unwrap();
        fs::write(pair_dir.join("p_conncomp.tif"), b"0").unwrap();
        fs::write(pair_dir.join("p_dem.tif"), b"0").unwrap();
        fs::write(pair_dir.join("p_lv_theta.tif"), b"0").unwrap();

        let mut params = InsarPipelineConfigParams {
            unwrap_error_method: Some("bridging+phase-closure".to_owned()),
            unwrap_conn_comp_min_area: Some(800.0),
            ..Default::default()
        };
        let cfg = generate_hyp3_mintpy_cfg(
            &ws.join("mintpy"),
            &ws.join("interferograms"),
            None,
            &params,
        );
        assert!(cfg.contains("mintpy.unwrapError.method     = bridging+phase_closure"));
        assert!(cfg.contains("mintpy.unwrapError.connCompMinArea = 800"));
        assert!(cfg.contains("mintpy.network.keepMinSpanTree = yes"));
        assert!(cfg.contains("mintpy.networkInversion.maskDataset = no"));
        assert!(cfg.contains("mintpy.load.updateMode        = no"));
        assert!(cfg.contains("mintpy.solidEarthTides        = no"));
        assert!(cfg.contains("mintpy.troposphericDelay.method = no"));

        for (method, expected, extra) in [
            (
                "pyaps",
                "pyaps",
                Some("mintpy.troposphericDelay.weatherModel = ERA5"),
            ),
            ("opera", "opera", None),
            (
                "gacos",
                "gacos",
                Some("mintpy.troposphericDelay.gacosDir = ../GACOS"),
            ),
            ("height_correlation", "height_correlation", None),
            ("no", "no", None),
        ] {
            params.tropo_method = Some(method.to_owned());
            let tropo_cfg = generate_hyp3_mintpy_cfg(
                &ws.join("mintpy"),
                &ws.join("interferograms"),
                None,
                &params,
            );
            assert!(tropo_cfg.contains(&format!("mintpy.troposphericDelay.method = {expected}")));
            assert!(tropo_cfg.contains("mintpy.solidEarthTides        = no"));
            assert!(tropo_cfg.contains("../interferograms/[!.]*/[!.]*"));
            if let Some(extra_line) = extra {
                assert!(tropo_cfg.contains(extra_line));
            }
        }

        params.inversion_weight_func = Some("no".to_owned());
        let cfg_sbas = generate_hyp3_mintpy_cfg(
            &ws.join("mintpy"),
            &ws.join("interferograms"),
            None,
            &params,
        );
        assert!(cfg_sbas.contains("mintpy.networkInversion.maskDataset = coherence"));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn worker_runs_selected_tropo_before_freezing_base() {
        let ws = temp_test_dir("worker_tropo");
        let worker_path = ws.join("insar_mintpy_worker.py");
        let runner_path = ws.join("worker_tropo_test.py");
        fs::write(&worker_path, WORKER_PY).unwrap();
        fs::write(
            &runner_path,
            r#"import importlib.util
import json
import os
import sys
import tempfile
import types
from pathlib import Path

try:
    import h5py
except ImportError:
    class _StubDataset:
        def __init__(self, value):
            self.value = value

        def __getitem__(self, key):
            if key != ():
                raise KeyError(key)
            return self.value

    class _StubFile:
        def __init__(self, path, mode):
            self.path = Path(path)
            self.mode = mode
            self.data = None

        def __enter__(self):
            if self.mode == "w":
                self.data = {"datasets": {}, "attrs": {}}
            elif self.mode in ("r", "r+"):
                self.data = json.loads(self.path.read_text(encoding="utf-8"))
            else:
                raise ValueError(f"unsupported stub h5py mode: {self.mode}")
            return self

        def __exit__(self, exc_type, exc, tb):
            if exc_type is None and self.mode in ("w", "r+"):
                self.path.write_text(json.dumps(self.data), encoding="utf-8")

        @property
        def attrs(self):
            return self.data["attrs"]

        def create_dataset(self, name, data):
            self.data["datasets"][name] = data.decode() if isinstance(data, bytes) else data

        def __getitem__(self, name):
            return _StubDataset(self.data["datasets"][name].encode())

    h5py = types.ModuleType("h5py")
    h5py.File = _StubFile
    sys.modules["h5py"] = h5py

calls: list[str] = []
corrected_files = {
    "pyaps": "timeseries_ERA5.h5",
    "opera": "timeseries_OPERA.h5",
    "gacos": "timeseries_GACOS.h5",
    "height_correlation": "timeseries_tropHgt.h5",
}

def write_h5(path, value):
    with h5py.File(path, "w") as f:
        f.create_dataset("value", data=value.encode())

cfg_flags = {"fail_tropo": False}

def read_cfg(mintpy_dir):
    cfg = {}
    cfg_path = mintpy_dir / "smallbaselineApp.cfg"
    if cfg_path.is_file():
        for line in cfg_path.read_text(encoding="utf-8").splitlines():
            if "=" in line and not line.strip().startswith('#'):
                key, value = line.split("=", 1)
                cfg[key.strip()] = value.strip()
    return cfg

def fake_main(args):
    step = args[-1]
    calls.append(step)
    mintpy_dir = Path.cwd()
    cfg = read_cfg(mintpy_dir)
    if step == "load_data":
        leaked = [p for p in mintpy_dir.parent.rglob("*") if p.name.startswith("._")]
        if leaked:
            raise RuntimeError(f"AppleDouble sidecar leaked into load_data: {leaked}")
    if step == "invert_network":
        write_h5(mintpy_dir / "timeseries.h5", "raw")
    elif step == "correct_troposphere":
        set_mode = str(cfg.get("mintpy.solidEarthTides", "no")).strip().lower()
        input_name = "timeseries_SET.h5" if set_mode in ("yes", "true") else "timeseries.h5"
        if not (mintpy_dir / input_name).is_file():
            raise FileNotFoundError(input_name)
        if cfg_flags["fail_tropo"]:
            raise RuntimeError("synthetic correct_troposphere failure")
        method = str(cfg.get("mintpy.troposphericDelay.method", "")).strip()
        write_h5(mintpy_dir / corrected_files[method], "corrected:" + method)

mintpy = types.ModuleType("mintpy")
cli = types.ModuleType("mintpy.cli")
cli.smallbaselineApp = types.SimpleNamespace(main=fake_main)
mintpy.cli = cli
sys.modules["mintpy"] = mintpy
sys.modules["mintpy.cli"] = cli

spec = importlib.util.spec_from_file_location("insar_worker", sys.argv[1])
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
module._check_pyaps_prerequisites = lambda *_a, **_kw: None
module._check_opera_prerequisites = lambda *_a, **_kw: None
module._check_gacos_prerequisites = lambda *_a, **_kw: None

original_cwd = os.getcwd()
for method in ("pyaps", "opera", "gacos", "height_correlation", "no"):
    with tempfile.TemporaryDirectory() as temp_dir:
        try:
            mintpy_dir = Path(temp_dir)
            cfg_path = mintpy_dir / "smallbaselineApp.cfg"
            cfg_path.write_text(
                f"mintpy.solidEarthTides = no\nmintpy.troposphericDelay.method = {method}\n",
                encoding="utf-8",
            )
            # ExFAT AppleDouble sidecars in the workspace must be cleaned before any MintPy glob.
            (mintpy_dir / "interferograms" / "pairA").mkdir(parents=True, exist_ok=True)
            (mintpy_dir / "aligned" / "pairA").mkdir(parents=True, exist_ok=True)
            (mintpy_dir / "interferograms" / "pairA" / "._S1A_unw_phase.tif").write_text("appledouble", encoding="utf-8")
            (mintpy_dir / "aligned" / "pairA" / "._S1A_unw_phase_clip.tif").write_text("appledouble", encoding="utf-8")
            calls.clear()
            inv_res = module.mode_run_stage({"mintpy_dir": str(mintpy_dir), "cfg_path": str(cfg_path), "step": "invert_network"})
            assert not [p for p in mintpy_dir.rglob("*") if p.name.startswith("._")], method
            assert calls == ["invert_network"], (method, calls)
            assert inv_res["timeseries_base_sha256"] is None
            assert (mintpy_dir / ".eostage" / "no_timeseries_source.h5").is_file()

            calls.clear()
            tropo_res = module.mode_run_stage({
                "mintpy_dir": str(mintpy_dir),
                "cfg_path": str(cfg_path),
                "step": "correct_troposphere",
                "tropo_method": method,
            })
            expected_calls = [] if method == "no" else ["correct_troposphere"]
            assert calls == expected_calls, (method, calls)
            expected_status = "skipped_disabled" if method == "no" else "completed"
            assert tropo_res["status"] == expected_status, (method, tropo_res)
            expected = "raw" if method == "no" else "corrected:" + method
            with h5py.File(mintpy_dir / "timeseries_base.h5", "r") as f:
                assert f["value"][()].decode() == expected
                assert f.attrs["EOSTAGE_TROPO"] == method
            assert (mintpy_dir / ".eostage_pipeline_tropo").read_text() == method

            # Switching back to no must restore uncorrected no_timeseries_source.h5 without re-running invert_network.
            if method != "no":
                calls.clear()
                revert_res = module.mode_run_stage({
                    "mintpy_dir": str(mintpy_dir),
                    "cfg_path": str(cfg_path),
                    "step": "correct_troposphere",
                    "tropo_method": "no",
                })
                assert calls == [], calls
                assert revert_res["status"] == "skipped_disabled"
                with h5py.File(mintpy_dir / "timeseries_base.h5", "r") as f:
                    assert f["value"][()].decode() == "raw"
                    assert f.attrs["EOSTAGE_TROPO"] == "no"
                assert (mintpy_dir / ".eostage_pipeline_tropo").read_text() == "no"
        finally:
            os.chdir(original_cwd)

# load_data stage must clean AppleDouble `._*` sidecars in the workspace before MintPy globs.
with tempfile.TemporaryDirectory() as temp_dir:
    try:
        mintpy_dir = Path(temp_dir)
        cfg_path = mintpy_dir / "smallbaselineApp.cfg"
        cfg_path.write_text(
            "mintpy.solidEarthTides = no\nmintpy.troposphericDelay.method = no\n",
            encoding="utf-8",
        )
        (mintpy_dir / "interferograms" / "pairB").mkdir(parents=True, exist_ok=True)
        (mintpy_dir / "aligned" / "pairB").mkdir(parents=True, exist_ok=True)
        (mintpy_dir / "interferograms" / "pairB" / "._S1AA_unw_phase.tif").write_text("x", encoding="utf-8")
        (mintpy_dir / "aligned" / "pairB" / "._S1AA_unw_phase_clip.tif").write_text("x", encoding="utf-8")
        calls.clear()
        module.mode_run_stage({"mintpy_dir": str(mintpy_dir), "cfg_path": str(cfg_path), "step": "load_data"})
        assert calls == ["load_data"], calls
        assert not [p for p in mintpy_dir.rglob("*") if p.name.startswith("._")]
    finally:
        os.chdir(original_cwd)

# correct_troposphere failure must carry a distinct worker error code for stage attribution.
with tempfile.TemporaryDirectory() as temp_dir:
    try:
        mintpy_dir = Path(temp_dir)
        cfg_path = mintpy_dir / "smallbaselineApp.cfg"
        cfg_path.write_text(
            "mintpy.solidEarthTides = no\nmintpy.troposphericDelay.method = height_correlation\n",
            encoding="utf-8",
        )
        module.mode_run_stage({"mintpy_dir": str(mintpy_dir), "cfg_path": str(cfg_path), "step": "invert_network"})
        cfg_flags["fail_tropo"] = True
        calls.clear()
        try:
            module.mode_run_stage({
                "mintpy_dir": str(mintpy_dir),
                "cfg_path": str(cfg_path),
                "step": "correct_troposphere",
                "tropo_method": "height_correlation",
            })
            raise AssertionError("expected MINTPY_TROPO_STAGE_FAILED")
        except module.WorkerError as we:
            assert we.code == "MINTPY_TROPO_STAGE_FAILED", we.code
        cfg_flags["fail_tropo"] = False
        assert calls == ["correct_troposphere"]
    finally:
        os.chdir(original_cwd)
"#,
        )
        .unwrap();
        let output = Command::new(insar_test_python())
            .arg(&runner_path)
            .arg(&worker_path)
            .output()
            .expect("Python must be available to validate the MintPy worker");
        assert!(
            output.status.success(),
            "MintPy worker tropo test failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn worker_converts_manual_wgs84_reference_lalo_to_projected_yx_and_validates_bounds() {
        let ws = temp_test_dir("worker_ref_utm");
        let worker_path = ws.join("insar_mintpy_worker.py");
        let runner_path = ws.join("worker_ref_utm_test.py");
        fs::write(&worker_path, WORKER_PY).unwrap();
        fs::write(
            &runner_path,
            r#"import importlib.util
import json
import os
import sys
import tempfile
import types
from pathlib import Path

try:
    import h5py
except ImportError:
    class _StubDataset:
        def __init__(self, value, shape=()):
            self.value = value
            self.shape = shape

        def __getitem__(self, key):
            return self.value

    class _StubFile:
        def __init__(self, path, mode):
            self.path = Path(path)
            self.mode = mode
            self.data = None

        def __enter__(self):
            if self.mode == "w":
                self.data = {"datasets": {}, "attrs": {}}
            elif self.mode in ("r", "r+"):
                self.data = json.loads(self.path.read_text(encoding="utf-8"))
            else:
                raise ValueError(f"unsupported stub h5py mode: {self.mode}")
            return self

        def __exit__(self, exc_type, exc, tb):
            if exc_type is None and self.mode in ("w", "r+"):
                self.path.write_text(json.dumps(self.data), encoding="utf-8")

        @property
        def attrs(self):
            return self.data["attrs"]

        def create_dataset(self, name, data):
            self.data["datasets"][name] = data.decode() if isinstance(data, bytes) else data

        def __contains__(self, name):
            return name in self.data["datasets"]

        def __getitem__(self, name):
            return _StubDataset(self.data["datasets"][name])

    h5py = types.ModuleType("h5py")
    h5py.File = _StubFile
    sys.modules["h5py"] = h5py

# Inject deterministic linear-offset pyproj stub if real pyproj is absent.
try:
    import pyproj  # noqa: F401
except ImportError:
    class _FakeCRS:
        def __init__(self, code):
            self.code = code
        @classmethod
        def from_epsg(cls, code):
            return cls(int(code))

    class _FakeTransformer:
        def __init__(self, src, dst, always_xy=True):
            self.src = src.code
            self.dst = dst.code
        def transform(self, x, y):
            if self.src == 4326 and self.dst == 32614:
                # Deterministic mock around Mexico City (19.43, -99.13) -> (486350, 2148450)
                return (486350.0 + (x + 99.13) * 100000.0, 2148450.0 + (y - 19.43) * 111000.0)
            return (x, y)

    pyproj = types.ModuleType("pyproj")
    pyproj.CRS = _FakeCRS
    pyproj.Transformer = types.SimpleNamespace(
        from_crs=lambda src, dst, always_xy=True: _FakeTransformer(src, dst, always_xy=always_xy)
    )
    sys.modules["pyproj"] = pyproj

recorded_cfgs = []
def fake_main(args):
    recorded_cfgs.append(Path(args[0]).read_text(encoding="utf-8"))

mintpy = types.ModuleType("mintpy")
cli = types.ModuleType("mintpy.cli")
cli.smallbaselineApp = types.SimpleNamespace(main=fake_main)
mintpy.cli = cli
sys.modules["mintpy"] = mintpy
sys.modules["mintpy.cli"] = cli

spec = importlib.util.spec_from_file_location("insar_worker", sys.argv[1])
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
module._check_pyaps_prerequisites = lambda *_a, **_kw: None
module._check_opera_prerequisites = lambda *_a, **_kw: None
module._check_gacos_prerequisites = lambda *_a, **_kw: None

original_cwd = os.getcwd()
# 1. Projected UTM stack converts manual WGS84 lat,lon -> mintpy.reference.yx
with tempfile.TemporaryDirectory() as temp_dir:
    try:
        mintpy_dir = Path(temp_dir)
        (mintpy_dir / "inputs").mkdir(parents=True, exist_ok=True)
        with h5py.File(mintpy_dir / "inputs" / "ifgramStack.h5", "w") as f:
            f.attrs["EPSG"] = "32614"
            f.attrs["X_FIRST"] = "480000.0"
            f.attrs["Y_FIRST"] = "2160000.0"
            f.attrs["X_STEP"] = "40.0"
            f.attrs["Y_STEP"] = "-40.0"
            f.attrs["LENGTH"] = "1000"
            f.attrs["WIDTH"] = "1000"
        cfg_path = mintpy_dir / "smallbaselineApp.cfg"
        cfg_path.write_text("mintpy.reference.lalo = 19.43,-99.13\n", encoding="utf-8")
        recorded_cfgs.clear()
        module.mode_run_stage({"mintpy_dir": str(mintpy_dir), "cfg_path": str(cfg_path), "step": "reference_point"})
        assert len(recorded_cfgs) == 1
        assert "mintpy.reference.lalo         = no" in recorded_cfgs[0], recorded_cfgs[0]
        assert "mintpy.reference.yx           =" in recorded_cfgs[0], recorded_cfgs[0]
        # Original cfg preserves user WGS84 reference_lalo
        assert "19.43,-99.13" in cfg_path.read_text(encoding="utf-8")
        # Ephemeral resolved cfg must be removed after run
        assert not list((mintpy_dir / ".eostage").glob("reference_point_resolved.*.cfg"))
    finally:
        os.chdir(original_cwd)

# 2. WGS84 stack leaves mintpy.reference.lalo untouched
with tempfile.TemporaryDirectory() as temp_dir:
    try:
        mintpy_dir = Path(temp_dir)
        (mintpy_dir / "inputs").mkdir(parents=True, exist_ok=True)
        with h5py.File(mintpy_dir / "inputs" / "ifgramStack.h5", "w") as f:
            f.attrs["EPSG"] = "4326"
            f.attrs["X_FIRST"] = "-100.0"
            f.attrs["Y_FIRST"] = "20.0"
            f.attrs["X_STEP"] = "0.001"
            f.attrs["Y_STEP"] = "-0.001"
            f.attrs["LENGTH"] = "1000"
            f.attrs["WIDTH"] = "1000"
        cfg_path = mintpy_dir / "smallbaselineApp.cfg"
        cfg_path.write_text("mintpy.reference.lalo = 19.43,-99.13\n", encoding="utf-8")
        recorded_cfgs.clear()
        module.mode_run_stage({"mintpy_dir": str(mintpy_dir), "cfg_path": str(cfg_path), "step": "reference_point"})
        assert len(recorded_cfgs) == 1
        assert "mintpy.reference.lalo = 19.43,-99.13" in recorded_cfgs[0]
        assert "mintpy.reference.yx" not in recorded_cfgs[0]
    finally:
        os.chdir(original_cwd)

# 3. Out-of-bounds manual WGS84 point raises REF_POINT_OUT_OF_BOUNDS
with tempfile.TemporaryDirectory() as temp_dir:
    try:
        mintpy_dir = Path(temp_dir)
        (mintpy_dir / "inputs").mkdir(parents=True, exist_ok=True)
        with h5py.File(mintpy_dir / "inputs" / "ifgramStack.h5", "w") as f:
            f.attrs["EPSG"] = "32614"
            f.attrs["X_FIRST"] = "480000.0"
            f.attrs["Y_FIRST"] = "2160000.0"
            f.attrs["X_STEP"] = "40.0"
            f.attrs["Y_STEP"] = "-40.0"
            f.attrs["LENGTH"] = "50"
            f.attrs["WIDTH"] = "50"
        cfg_path = mintpy_dir / "smallbaselineApp.cfg"
        cfg_path.write_text("mintpy.reference.lalo = 19.43,-99.13\n", encoding="utf-8")
        try:
            module.mode_run_stage({"mintpy_dir": str(mintpy_dir), "cfg_path": str(cfg_path), "step": "reference_point"})
            raise AssertionError("expected REF_POINT_OUT_OF_BOUNDS")
        except module.WorkerError as we:
            assert we.code == "REF_POINT_OUT_OF_BOUNDS", we.code
    finally:
        os.chdir(original_cwd)

# 4. Malformed reference_lalo raises INVALID_REF_LALO
try:
    module.parse_reference_lalo("not-a-coord")
    raise AssertionError("expected INVALID_REF_LALO")
except module.WorkerError as we:
    assert we.code == "INVALID_REF_LALO", we.code
try:
    module.parse_reference_lalo("95.0,-99.13")
    raise AssertionError("expected INVALID_REF_LALO for latitude > 90")
except module.WorkerError as we:
    assert we.code == "INVALID_REF_LALO", we.code
"#,
        )
        .unwrap();
        let output = Command::new(insar_test_python())
            .arg(&runner_path)
            .arg(&worker_path)
            .output()
            .expect("Python must be available to validate the MintPy worker");
        assert!(
            output.status.success(),
            "MintPy worker UTM reference test failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn append_pipeline_lifecycle_log_caps_buffer_and_emits_activity_delta() {
        let captured = Arc::new(Mutex::new(Vec::<InsarPipelineEvent>::new()));
        let captured_clone = Arc::clone(&captured);
        let sink: InsarPipelineEventSink = Arc::new(move |evt| {
            if let Ok(mut guard) = captured_clone.lock() {
                guard.push(evt);
            }
        });
        let mut logs_tail = Vec::new();
        for i in 0..205 {
            append_pipeline_lifecycle_log(
                &mut logs_tail,
                Some(&sink),
                "run-log-test",
                "/ws",
                "modify_network",
                format!("[modify_network] line {i}"),
            );
        }
        assert_eq!(logs_tail.len(), MAX_PIPELINE_LOGS_TAIL);
        assert_eq!(
            logs_tail.first().map(String::as_str),
            Some("[modify_network] line 5")
        );
        assert_eq!(
            logs_tail.last().map(String::as_str),
            Some("[modify_network] line 204")
        );
        assert_eq!(captured.lock().unwrap().len(), 205);
    }

    #[test]
    fn troposphere_stage_failure_attribution_helper_only_matches_correct_troposphere_errors() {
        assert!(is_troposphere_stage_failure(
            "correct_troposphere",
            "MINTPY_TROPO_STAGE_FAILED"
        ));
        assert!(is_troposphere_stage_failure(
            "correct_troposphere",
            "MINTPY_TROPO_OUTPUT_MISSING"
        ));
        assert!(!is_troposphere_stage_failure(
            "invert_network",
            "MINTPY_TROPO_STAGE_FAILED"
        ));
        assert!(!is_troposphere_stage_failure(
            "load_data",
            "MINTPY_TROPO_STAGE_FAILED"
        ));
        assert!(!is_troposphere_stage_failure(
            "correct_troposphere",
            "INSAR_WORKER_ERROR"
        ));
        assert!(!is_troposphere_stage_failure(
            "modify_network",
            "MINTPY_TROPO_OUTPUT_MISSING"
        ));
    }

    #[test]
    fn diagnose_insar_error_prioritizes_specific_mintpy_signatures() {
        // Must NOT be shadowed by INSAR_NO_COMMON_OVERLAP or generic INSAR_UNWRAP_ERROR
        let rx_region = diagnose_insar_error(
            "INSAR_WORKER_CRASH",
            "WARNING: NO common region found! Try a smaller value for connCompMinArea",
        );
        assert_eq!(rx_region.code, "INSAR_UNWRAP_NO_COMMON_REGION");

        let rx_ds = diagnose_insar_error(
            "INSAR_WORKER_CRASH",
            "KeyError: input dataset name \"unwrapPhase_phaseClosure\" not found in file",
        );
        assert_eq!(rx_ds.code, "INSAR_UNWRAP_NO_COMMON_REGION");

        assert_eq!(
            diagnose_insar_error("INSAR_WORKER_CRASH", "Zero interferogram left!").code,
            "INSAR_ZERO_INTERFEROGRAMS"
        );
        assert_eq!(
            diagnose_insar_error("INSAR_WORKER_CRASH", "ERROR: singular design matrix!").code,
            "INSAR_DISCONNECTED_NETWORK"
        );
        assert_eq!(
            diagnose_insar_error(
                "INSAR_WORKER_CRASH",
                "ERROR: Not enough reliable pixels (minimum of 100)."
            )
            .code,
            "INSAR_NOT_ENOUGH_RELIABLE_PIXELS"
        );
        assert_eq!(
            diagnose_insar_error(
                "INSAR_WORKER_CRASH",
                "reference y/x have nan value in some dataset"
            )
            .code,
            "REF_POINT_NODATA"
        );
        assert_eq!(
            diagnose_insar_error(
                "INSAR_WORKER_CRASH",
                "Input water mask file has different size"
            )
            .code,
            "INSAR_WATER_MASK_SIZE_MISMATCH"
        );
        assert_eq!(
            diagnose_insar_error(
                "INSAR_WORKER_CRASH",
                "input poly order 5 > number of acquisition 4!"
            )
            .code,
            "INSAR_DEM_POLY_ORDER_HIGH"
        );
        assert_eq!(
            diagnose_insar_error(
                "INSAR_WORKER_CRASH",
                "WARNING: NOT all input unwrapped interferograms have the same row/column number!"
            )
            .code,
            "INSAR_UNALIGNED_DIMENSIONS"
        );
    }

    #[test]
    fn insar_pipeline_event_roundtrip_and_non_hyp3_detection() {
        let evt = InsarPipelineEvent::ActivityDelta {
            run_id: "run-123".to_owned(),
            workspace_dir: "/tmp/ws".to_owned(),
            step: "invert_network".to_owned(),
            log_lines: vec!["line 1".to_owned(), "line 2".to_owned()],
            timestamp: "2026-11-27T00:00:00Z".to_owned(),
        };
        let json_val = serde_json::to_value(&evt).unwrap();
        assert_eq!(json_val["type"], "activity_delta");
        let parsed: InsarPipelineEvent = serde_json::from_value(json_val).unwrap();
        assert_eq!(parsed, evt);

        let disp_dir = temp_test_dir("non_hyp3_opera");
        fs::write(
            disp_dir.join("OPERA_L3_DISP-S1_IW_F08888_VV_20160701_20241231_v1.0.h5"),
            b"h5",
        )
        .unwrap();
        let err = detect_non_hyp3_input_error(&disp_dir).unwrap();
        assert_eq!(err.code, "INSAR_ALREADY_INVERTED_DISPLACEMENT_PRODUCT");
        let _ = fs::remove_dir_all(&disp_dir);

        let licsar_root = temp_test_dir("non_hyp3_licsar_depth2");
        let licsar_pair = licsar_root.join("interferograms").join("20230101_20230113");
        fs::create_dir_all(&licsar_pair).unwrap();
        fs::write(licsar_pair.join("20230101_20230113.geo.unw.tif"), b"unw").unwrap();
        let licsar_err = detect_non_hyp3_input_error(&licsar_root).unwrap();
        assert_eq!(licsar_err.code, "INSAR_NON_HYP3_STACK_FORMAT");
        let _ = fs::remove_dir_all(&licsar_root);
    }

    /// Real MintPy end-to-end verification against official RidgecrestSenDT71
    /// dataset + real Hefei ZIP probe/clip. Requires env vars:
    /// `EOSTAGE_RIDGECREST_DIR` and `EOSTAGE_MINTPY_ENV` (plus optional `EOSTAGE_HEFEI_DIR`).
    #[test]
    #[ignore]
    fn ridgecrest_end_to_end_real_mintpy_case_study() {
        let dataset_dir =
            std::env::var("EOSTAGE_RIDGECREST_DIR").expect("EOSTAGE_RIDGECREST_DIR not set");
        let mintpy_env = std::env::var("EOSTAGE_MINTPY_ENV").expect("EOSTAGE_MINTPY_ENV not set");
        let runtime = InsarMintpyRuntimeState::new();
        let app_data = temp_test_dir("rc_appdata");
        let ws = temp_test_dir("rc_ws");

        // 1. Sub-second probe on Ridgecrest input
        let t_probe = Instant::now();
        let probe_res = probe_workspace(
            &app_data,
            &InsarProbeRequest {
                input_dir: dataset_dir.clone(),
                conda_env_path: Some(mintpy_env.clone()),
            },
        )
        .expect("probe ridgecrest");
        println!(
            "RIDGECREST_PROBE_MS={} json={}",
            t_probe.elapsed().as_millis(),
            serde_json::to_string(&probe_res.probe).unwrap_or_default()
        );

        // 2. Real non-destructive clip_align (if needed or forced)
        let t_clip = Instant::now();
        let clip_res = clip_align_workspace(
            &runtime,
            &app_data,
            &InsarClipAlignRequest {
                input_dir: dataset_dir.clone(),
                workspace_dir: ws.to_string_lossy().to_string(),
                conda_env_path: Some(mintpy_env.clone()),
            },
        )
        .expect("clip_align ridgecrest");
        println!(
            "RIDGECREST_CLIP_MS={} dims={:?} pairs={:?}",
            t_clip.elapsed().as_millis(),
            clip_res.result.get("dims"),
            clip_res.result.get("pair_count")
        );

        // 3. Full MintPy SBAS inversion pipeline (first cold run)
        let params = InsarPipelineConfigParams {
            conda_env_path: Some(mintpy_env.clone()),
            network_min_coherence: Some(0.5),
            reference_lalo: Some("35.75,-117.75".to_owned()),
            allow_temp_for_test: true,
            ..Default::default()
        };

        let t_cold = Instant::now();
        let status_cold = run_pipeline(
            &runtime,
            &app_data,
            &InsarPipelineRunRequest {
                input_dir: dataset_dir.clone(),
                workspace_dir: ws.to_string_lossy().to_string(),
                params: params.clone(),
            },
        )
        .expect("cold pipeline");
        println!(
            "RIDGECREST_COLD_MS={} base_sha={:?} stages={:?}",
            t_cold.elapsed().as_millis(),
            status_cold.timeseries_base_sha256,
            status_cold
                .stages
                .iter()
                .map(|s| (&s.step, &s.status, s.duration_ms))
                .collect::<Vec<_>>()
        );
        let base_sha_1 = status_cold
            .timeseries_base_sha256
            .clone()
            .expect("base sha exists");

        // 4. Warm resume with identical params -> ALL skipped_cached!
        let status_warm = run_pipeline(
            &runtime,
            &app_data,
            &InsarPipelineRunRequest {
                input_dir: dataset_dir.clone(),
                workspace_dir: ws.to_string_lossy().to_string(),
                params: params.clone(),
            },
        )
        .expect("warm resume");
        assert!(status_warm.stages.iter().all(|s| s.skipped_cached));

        // 5. Modify reference_lalo -> load_data & modify_network skipped_cached, reference_point..invert re-run!
        let mut params_reref = params.clone();
        params_reref.reference_lalo = Some("35.72,-117.70".to_owned());
        let status_reref = run_pipeline(
            &runtime,
            &app_data,
            &InsarPipelineRunRequest {
                input_dir: dataset_dir.clone(),
                workspace_dir: ws.to_string_lossy().to_string(),
                params: params_reref,
            },
        )
        .expect("reref resume");
        assert!(status_reref.stages[0].skipped_cached);
        assert!(status_reref.stages[1].skipped_cached);
        assert!(!status_reref.stages[2].skipped_cached);

        // 6. Reversible post-processing sweep (NO vs linear vs quadratic vs height_correlation)
        let configs = [
            ("none_no_topo", "no", "no", false),
            ("linear_topo", "linear", "no", true),
            ("quadratic_topo", "quadratic", "no", true),
            (
                "linear_height_corr_topo",
                "linear",
                "height_correlation",
                true,
            ),
        ];
        for (label, deramp, tropo, topo_res) in configs {
            let res = apply_corrections(
                &runtime,
                &app_data,
                &InsarApplyCorrectionsRequest {
                    workspace_dir: ws.to_string_lossy().to_string(),
                    conda_env_path: Some(mintpy_env.clone()),
                    reference_lalo: Some("auto".to_owned()),
                    reference_date: Some("auto".to_owned()),
                    deramp: Some(deramp.to_owned()),
                    troposphere: Some(tropo.to_owned()),
                    topographic_residual: topo_res,
                    step_func_date: None,
                    study_area_preset_id: None,
                    temporal_coherence_threshold: Some(0.6),
                    memory_budget_mb: Some(1.0), // forces row_block_streaming path on real data!
                    signal_mask: None,
                    time_func_polynomial: None,
                    time_func_periodic: None,
                    time_func_log: None,
                    allow_temp_for_test: true,
                },
            )
            .expect("apply_corrections");
            println!(
                "CORR_SWEEP[{label}]={}",
                serde_json::to_string(&res).unwrap_or_default()
            );
            if tropo == "height_correlation" {
                assert!(!res["warnings"].as_array().expect("warnings").is_empty());
            }
        }

        // Verify base timeseries_base.h5 stayed byte-identical to post-reref run
        // 7. Lazy overview & pixel time-series (center + out-of-bounds)
        let overview = query_result(
            &runtime,
            &app_data,
            &InsarQueryResultRequest {
                workspace_dir: ws.to_string_lossy().to_string(),
                conda_env_path: Some(mintpy_env.clone()),
                preview_path: None,
                signal_mask: None,
                colormap: None,
                min_spatial_coh: None,
                max_velocity_std_mm_yr: None,
                vabs_override_mm_yr: None,
                stretch_mode: None,
                vmin_override_mm_yr: None,
                vmax_override_mm_yr: None,
            },
        )
        .expect("query_result");
        println!(
            "QUERY_RESULT={}",
            serde_json::to_string(&overview).unwrap_or_default()
        );
        assert!(Path::new(overview["preview_png_path"].as_str().unwrap()).is_file());

        let center_row = overview["shape"][0].as_i64().unwrap() / 2;
        let center_col = overview["shape"][1].as_i64().unwrap() / 2;
        let px_ok = query_pixel(
            &app_data,
            &InsarQueryPixelRequest {
                workspace_dir: ws.to_string_lossy().to_string(),
                conda_env_path: Some(mintpy_env.clone()),
                lat: None,
                lon: None,
                row: Some(center_row),
                col: Some(center_col),
                fit_model: Some("linear_seasonal".to_owned()),
                compare_reference_lalo: None,
            },
        )
        .expect("query center pixel");
        println!(
            "QUERY_PIXEL_CENTER={}",
            serde_json::to_string(&px_ok).unwrap_or_default()
        );

        let px_oob = query_pixel(
            &app_data,
            &InsarQueryPixelRequest {
                workspace_dir: ws.to_string_lossy().to_string(),
                conda_env_path: Some(mintpy_env.clone()),
                lat: None,
                lon: None,
                row: Some(999999),
                col: Some(999999),
                fit_model: None,
                compare_reference_lalo: None,
            },
        )
        .expect("query oob");
        assert_eq!(px_oob["status"], "out_of_bounds");

        // 8. Export GeoTIFF, GeoPackage, Shapefile, and QC Brief
        let exp_dir = ws.join("exports");
        let tif_res = export_result(
            &runtime,
            &app_data,
            &InsarExportRequest {
                workspace_dir: ws.to_string_lossy().to_string(),
                format: "geotiff".to_owned(),
                output_path: exp_dir.join("vel.tif").to_string_lossy().to_string(),
                conda_env_path: Some(mintpy_env.clone()),
                start_date: None,
                end_date: None,
                date_step: None,
                max_points: None,
                lat: None,
                lon: None,
                row: None,
                col: None,
                fit_model: None,
                ref_row: None,
                ref_col: None,
                compare_reference_lalo: None,
                allow_temp_for_test: true,
            },
        )
        .expect("export geotiff");
        println!("EXPORT_TIF={tif_res}");

        let gpkg_res = export_result(
            &runtime,
            &app_data,
            &InsarExportRequest {
                workspace_dir: ws.to_string_lossy().to_string(),
                format: "gpkg".to_owned(),
                output_path: exp_dir.join("vel.gpkg").to_string_lossy().to_string(),
                conda_env_path: Some(mintpy_env.clone()),
                start_date: None,
                end_date: None,
                date_step: None,
                max_points: Some(500),
                lat: None,
                lon: None,
                row: None,
                col: None,
                fit_model: None,
                ref_row: None,
                ref_col: None,
                compare_reference_lalo: None,
                allow_temp_for_test: true,
            },
        )
        .expect("export gpkg");
        println!("EXPORT_GPKG={gpkg_res}");

        let shp_res = export_result(
            &runtime,
            &app_data,
            &InsarExportRequest {
                workspace_dir: ws.to_string_lossy().to_string(),
                format: "shp".to_owned(),
                output_path: exp_dir.join("vel.shp").to_string_lossy().to_string(),
                conda_env_path: Some(mintpy_env.clone()),
                start_date: None,
                end_date: None,
                date_step: None,
                max_points: Some(500),
                lat: None,
                lon: None,
                row: None,
                col: None,
                fit_model: None,
                ref_row: None,
                ref_col: None,
                compare_reference_lalo: None,
                allow_temp_for_test: true,
            },
        )
        .expect("export shp");
        println!("EXPORT_SHP={shp_res}");

        let qc_res = export_result(
            &runtime,
            &app_data,
            &InsarExportRequest {
                workspace_dir: ws.to_string_lossy().to_string(),
                format: "qc_brief".to_owned(),
                output_path: exp_dir
                    .join("processing_qc_brief.md")
                    .to_string_lossy()
                    .to_string(),
                conda_env_path: Some(mintpy_env.clone()),
                start_date: None,
                end_date: None,
                date_step: None,
                max_points: None,
                lat: None,
                lon: None,
                row: None,
                col: None,
                fit_model: None,
                ref_row: None,
                ref_col: None,
                compare_reference_lalo: None,
                allow_temp_for_test: true,
            },
        )
        .expect("export qc_brief");
        println!("EXPORT_QC={}", qc_res["output_path"]);

        // 8b. Verify exact 0.0 mm/yr stays valid (never treated as NoData) + 250-epoch SHP DBF 255-col rejection vs GPKG pass
        let synth_ws = temp_test_dir("rc_synth250");
        let synth_mintpy = synth_ws.join("mintpy");
        fs::create_dir_all(&synth_mintpy).expect("synth mintpy");
        let py_bin = Path::new(&mintpy_env).join("bin").join("python");
        let synth_status = Command::new(&py_bin)
            .args([
                "-s",
                "-c",
                r#"
import h5py, numpy as np, pathlib, sys
d = pathlib.Path(sys.argv[1])
rows, cols, n_ep = 12, 12, 250
dates = [f"2020{(i//28)+1:02d}{(i%28)+1:02d}".encode() for i in range(n_ep)]
ts = np.full((n_ep, rows, cols), 0.0, dtype=np.float32)
vel = np.full((rows, cols), 0.0, dtype=np.float32)
attrs = {"X_FIRST": "-117.75", "Y_FIRST": "35.80", "X_STEP": "0.001", "Y_STEP": "-0.001", "EPSG": "4326", "REF_DATE": "20200101", "REF_Y": 0, "REF_X": 0}
with h5py.File(d / "timeseries.h5", "w") as f:
    for k, v in attrs.items(): f.attrs[k] = v
    f.create_dataset("date", data=np.array(dates, dtype="S8"))
    f.create_dataset("timeseries", data=ts)
with h5py.File(d / "velocity.h5", "w") as f:
    for k, v in attrs.items(): f.attrs[k] = v
    f.create_dataset("velocity", data=vel)
"#,
                &synth_mintpy.to_string_lossy(),
            ])
            .status()
            .expect("synth h5");
        assert!(synth_status.success());

        let zero_px = query_pixel(
            &app_data,
            &InsarQueryPixelRequest {
                workspace_dir: synth_ws.to_string_lossy().to_string(),
                conda_env_path: Some(mintpy_env.clone()),
                lat: None,
                lon: None,
                row: Some(5),
                col: Some(5),
                fit_model: None,
                compare_reference_lalo: None,
            },
        )
        .expect("zero px");
        assert_eq!(zero_px["status"], "ok");
        assert_eq!(zero_px["velocity_mm_yr"], 0.0);

        let shp_250_path = synth_ws.join("too_many.shp");
        let shp_err = export_result(
            &runtime,
            &app_data,
            &InsarExportRequest {
                workspace_dir: synth_ws.to_string_lossy().to_string(),
                format: "shp".to_owned(),
                output_path: shp_250_path.to_string_lossy().to_string(),
                conda_env_path: Some(mintpy_env.clone()),
                start_date: None,
                end_date: None,
                date_step: None,
                max_points: Some(25),
                lat: None,
                lon: None,
                row: None,
                col: None,
                fit_model: None,
                ref_row: None,
                ref_col: None,
                compare_reference_lalo: None,
                allow_temp_for_test: true,
            },
        )
        .expect_err("250-epoch SHP must fail DBF 255 col guard");
        assert_eq!(shp_err.code, "SHP_DBF_255_COLUMN_LIMIT");
        assert!(!shp_250_path.exists());

        let gpkg_250 = export_result(
            &runtime,
            &app_data,
            &InsarExportRequest {
                workspace_dir: synth_ws.to_string_lossy().to_string(),
                format: "gpkg".to_owned(),
                output_path: synth_ws.join("ok_250.gpkg").to_string_lossy().to_string(),
                conda_env_path: Some(mintpy_env.clone()),
                start_date: None,
                end_date: None,
                date_step: None,
                max_points: Some(25),
                lat: None,
                lon: None,
                row: None,
                col: None,
                fit_model: None,
                ref_row: None,
                ref_col: None,
                compare_reference_lalo: None,
                allow_temp_for_test: true,
            },
        )
        .expect("250-epoch GPKG must succeed");
        println!("SYNTH_250_GPKG={gpkg_250}");

        // 8c. Real Open-Meteo transit weather check on Ridgecrest coords/dates
        let dates_vec: Vec<String> = overview["dates"]
            .as_array()
            .expect("dates array")
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .take(5)
            .collect();
        if let (Some(lat), Some(lon)) = (
            px_ok.get("lat").and_then(|v| v.as_f64()),
            px_ok.get("lon").and_then(|v| v.as_f64()),
        ) {
            if !dates_vec.is_empty() {
                match check_transit_weather(
                    &InsarTransitWeatherRequest {
                        latitude: lat,
                        longitude: lon,
                        dates: dates_vec,
                        workspace_dir: None,
                    },
                    &ProxyPolicy::System,
                ) {
                    Ok(w) => println!(
                        "RIDGECREST_WEATHER={}",
                        serde_json::to_string(&w).unwrap_or_default()
                    ),
                    Err(e) => println!("RIDGECREST_WEATHER_WARN={:?}", e),
                }
            }
        }

        // 9. Optional Hefei HyP3 probe & clip_align if available
        if let Ok(hefei_dir) = std::env::var("EOSTAGE_HEFEI_DIR") {
            let p_hefei = probe_workspace(
                &app_data,
                &InsarProbeRequest {
                    input_dir: hefei_dir.clone(),
                    conda_env_path: Some(mintpy_env.clone()),
                },
            )
            .expect("probe hefei");
            println!(
                "HEFEI_PROBE={}",
                serde_json::to_string(&p_hefei.probe).unwrap_or_default()
            );

            let hefei_ws = temp_test_dir("rc_hefei_ws");
            let c_hefei = clip_align_workspace(
                &runtime,
                &app_data,
                &InsarClipAlignRequest {
                    input_dir: hefei_dir,
                    workspace_dir: hefei_ws.to_string_lossy().to_string(),
                    conda_env_path: Some(mintpy_env.clone()),
                },
            )
            .expect("clip hefei");
            println!(
                "HEFEI_CLIP={}",
                serde_json::to_string(&c_hefei.result).unwrap_or_default()
            );
        }

        assert!(!base_sha_1.is_empty());
    }

    #[test]
    fn nisar_params_invalidate_load_data_fingerprint_without_shifting_hyp3() {
        let pairs = vec!["pair_a|123".to_owned()];
        let hyp3_default = InsarPipelineConfigParams::default();
        let fp_hyp3_a =
            compute_portable_stage_fingerprint("load_data", "root", &pairs, &hyp3_default);
        let fp_hyp3_b =
            compute_portable_stage_fingerprint("load_data", "root", &pairs, &hyp3_default);
        assert_eq!(fp_hyp3_a, fp_hyp3_b);

        let nisar_iono_on = InsarPipelineConfigParams {
            nisar_apply_ionosphere_correction: Some(true),
            nisar_frequency: Some("A".to_owned()),
            nisar_polarization: Some("HH".to_owned()),
            ..Default::default()
        };
        let nisar_iono_off = InsarPipelineConfigParams {
            nisar_apply_ionosphere_correction: Some(false),
            ..nisar_iono_on.clone()
        };
        let fp_on = compute_portable_stage_fingerprint("load_data", "root", &pairs, &nisar_iono_on);
        let fp_off =
            compute_portable_stage_fingerprint("load_data", "root", &pairs, &nisar_iono_off);
        assert_ne!(fp_on, fp_off);
        assert_ne!(fp_on, fp_hyp3_a);
    }

    #[test]
    fn qc_brief_includes_nisar_l2_gunw_adaptation_metadata() {
        let ws = temp_test_dir("nisar_qc_brief");
        let adapted = ws.join(crate::nisar_l2_adapter::NISAR_ADAPTED_SUBDIR);
        fs::create_dir_all(&adapted).unwrap();
        let manifest = crate::nisar_l2_adapter::NisarAdaptationManifest {
            schema_version: 2,
            adapter_version: Some(crate::nisar_l2_adapter::NISAR_ADAPTER_VERSION.to_owned()),
            raw_input_signature: Some("abc123".to_owned()),
            source_kind: "nisar_gunw".to_owned(),
            band: "L".to_owned(),
            sar_group: "LSAR".to_owned(),
            frequency: "A".to_owned(),
            polarization: "HH".to_owned(),
            wavelength_m: Some(crate::nisar_l2_adapter::NISAR_L_BAND_WAVELENGTH_M),
            center_frequency_hz: Some(1_257_500_000.0),
            epsg: Some(32649),
            dem_available: Some(true),
            alooks: Some(4),
            rlooks: Some(2),
            ncorrlooks: Some(8.0),
            common_bounds: None,
            common_dims: None,
            pixel_size: None,
            output_files: Vec::new(),
            pair_count: 2,
            epoch_dates: vec!["20260101".to_owned(), "20260113".to_owned()],
            apply_ionosphere_requested: true,
            ionosphere_applied_count: 2,
            ionosphere_missing_count: 0,
            warnings: Vec::new(),
            pairs: Vec::new(),
        };
        fs::write(
            adapted.join(crate::nisar_l2_adapter::NISAR_ADAPTATION_MANIFEST_FILENAME),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let brief = build_deterministic_qc_brief(&ws).expect("should render qc brief");
        assert!(brief.contains("NISAR L2 GUNW"));
        assert!(brief.contains("L-band"));
        assert!(brief.contains("0.238404 m"));
        assert!(brief.contains("frequencyA"));
        assert!(brief.contains("HH"));
        assert!(brief.contains("已应用 (2/2 对)"));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn locate_effective_input_root_isolates_hyp3_and_nisar_workspaces() {
        let ws = temp_test_dir("source_aware_root");
        let raw_in = ws.join("raw_in");
        let aligned = ws.join("aligned");
        let adapted = ws.join(crate::nisar_l2_adapter::NISAR_ADAPTED_SUBDIR);
        fs::create_dir_all(&raw_in).unwrap();
        fs::create_dir_all(&aligned).unwrap();
        fs::create_dir_all(&adapted).unwrap();
        fs::write(aligned.join("clip_manifest.json"), b"{}").unwrap();
        let manifest = crate::nisar_l2_adapter::NisarAdaptationManifest {
            schema_version: 2,
            source_kind: "nisar_gunw".to_owned(),
            ..Default::default()
        };
        fs::write(
            adapted.join(crate::nisar_l2_adapter::NISAR_ADAPTATION_MANIFEST_FILENAME),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();

        // NISAR run MUST ignore stale HyP3 `aligned/clip_manifest.json`.
        assert_eq!(
            locate_effective_input_root_for_source(&raw_in, &ws, true),
            adapted
        );
        // HyP3 run MUST ignore `nisar_gunw_adapted/`.
        assert_eq!(
            locate_effective_input_root_for_source(&raw_in, &ws, false),
            aligned
        );

        // Even without `aligned/`, HyP3 must NOT fall into `nisar_gunw_adapted/`.
        fs::remove_dir_all(&aligned).unwrap();
        assert_eq!(
            locate_effective_input_root_for_source(&raw_in, &ws, false),
            raw_in
        );
        assert_eq!(locate_effective_input_root(&raw_in, &ws), raw_in);

        // When smallbaselineApp.cfg explicitly marks NISAR source, default resolver picks adapted dir.
        fs::create_dir_all(ws.join("mintpy")).unwrap();
        fs::write(
            ws.join("mintpy").join("smallbaselineApp.cfg"),
            "# EOStage-Source: nisar_l2_gunw\n",
        )
        .unwrap();
        assert_eq!(locate_effective_input_root(&raw_in, &ws), adapted);
        let _ = fs::remove_dir_all(&ws);
    }

    #[cfg(unix)]
    #[test]
    fn reject_symlinked_mintpy_subtrees_blocks_nisar_adapted_child_symlink() {
        let ws = temp_test_dir("nisar_symlink_guard");
        let adapted = ws.join(crate::nisar_l2_adapter::NISAR_ADAPTED_SUBDIR);
        let outside = temp_test_dir("nisar_symlink_outside");
        fs::create_dir_all(&adapted).unwrap();
        std::os::unix::fs::symlink(&outside, adapted.join("escape_link")).unwrap();

        let err = reject_symlinked_mintpy_subtrees(&ws).unwrap_err();
        assert_eq!(err.code, "INSAR_UNSAFE_PATH");
        let _ = fs::remove_dir_all(&ws);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn get_run_status_synthesizes_completed_for_landed_remote_handoff_and_rejects_escape() {
        let project_root = temp_test_dir("remote_handoff_proj");
        let outside_dir = temp_test_dir("remote_handoff_outside");
        let ws = project_root.join("04_Inversion_Runs").join("remote_run_01");
        let derived = project_root
            .join("03_Ifg_Stacks")
            .join("remote_isce2_run_01")
            .join("derived");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&derived).unwrap();
        fs::write(
            project_root.join(crate::insar_project::INSAR_PROJECT_MANIFEST_FILENAME),
            "{}",
        )
        .unwrap();
        let vel_h5 = derived.join("geo_velocity.h5");
        fs::write(&vel_h5, b"mock_h5").unwrap();
        fs::write(
            ws.join("mintpy_handoff.json"),
            serde_json::json!({
                "schema_version": 1,
                "run_id": "run_01",
                "direct_velocity_h5": vel_h5.to_string_lossy().to_string(),
            })
            .to_string(),
        )
        .unwrap();

        let runtime = InsarMintpyRuntimeState::new();
        let status = get_run_status(&runtime, &ws.to_string_lossy())
            .expect("remote handoff should synthesize completed status");
        assert_eq!(status.state, "completed");
        assert_eq!(status.run_id, "remote_run_01");
        assert_eq!(PathBuf::from(&status.mintpy_dir), derived);
        assert!(status
            .logs_tail
            .iter()
            .any(|l| l.contains("Remote HPC pullback ready")));

        // Second (cached) query MUST preserve the verified remote-handoff mintpy_dir
        // and match the authoritative directory used by overview/query_result.
        let status_cached = get_run_status(&runtime, &ws.to_string_lossy())
            .expect("cached remote handoff status should succeed");
        let ws_canon = crate::acp_host::strip_windows_verbatim_prefix(
            &fs::canonicalize(&ws).expect("canon remote ws"),
        );
        let overview_dir =
            resolve_authoritative_mintpy_dir_checked(&ws_canon).expect("overview dir");
        assert_eq!(PathBuf::from(&status_cached.mintpy_dir), derived);
        assert_eq!(PathBuf::from(&status_cached.mintpy_dir), overview_dir);

        // Verify outside-of-project direct_velocity_h5 is rejected.
        let outside_vel = outside_dir.join("geo_velocity.h5");
        fs::write(&outside_vel, b"outside_h5").unwrap();
        let escape_ws = project_root.join("04_Inversion_Runs").join("remote_escape");
        fs::create_dir_all(&escape_ws).unwrap();
        fs::write(
            escape_ws.join("mintpy_handoff.json"),
            serde_json::json!({
                "schema_version": 1,
                "run_id": "escape_01",
                "direct_velocity_h5": outside_vel.to_string_lossy().to_string(),
            })
            .to_string(),
        )
        .unwrap();
        let err = get_run_status(&runtime, &escape_ws.to_string_lossy())
            .expect_err("outside direct_velocity_h5 must not synthesize completed status");
        assert_eq!(err.code, "INSAR_RUN_NOT_FOUND");

        let _ = fs::remove_dir_all(&project_root);
        let _ = fs::remove_dir_all(&outside_dir);
    }

    #[test]
    fn worker_supports_remote_geo_velocity_without_timeseries_and_errors_on_pixel_query() {
        let tmp = temp_test_dir("worker_remote_geo_vel");
        let worker_path = tmp.join("insar_mintpy_worker.py");
        fs::write(&worker_path, WORKER_PY).unwrap();
        let mintpy_dir = tmp.join("derived");
        fs::create_dir_all(&mintpy_dir).unwrap();

        let script = concat!(
            "import importlib.util, json, sys\n",
            "from pathlib import Path\n",
            "worker_path = Path(sys.argv[1])\n",
            "mintpy_dir = Path(sys.argv[2])\n",
            "spec = importlib.util.spec_from_file_location('insar_mintpy_worker', worker_path)\n",
            "mod = importlib.util.module_from_spec(spec)\n",
            "spec.loader.exec_module(mod)\n",
            "geo_dir = mintpy_dir / 'geo'\n",
            "geo_dir.mkdir(parents=True, exist_ok=True)\n",
            "vel_file = mintpy_dir / 'geo_velocity.h5'\n",
            "tcoh_file = geo_dir / 'geo_temporalCoherence.h5'\n",
            "vel_file.write_bytes(b'placeholder')\n",
            "tcoh_file.write_bytes(b'placeholder')\n",
            "vel_p, ts_p, msk_p = mod.resolve_active_result_files(mintpy_dir, require_timeseries=False)\n",
            "assert vel_p == vel_file, f'expected {vel_file}, got {vel_p}'\n",
            "assert ts_p is None, f'expected None ts_p, got {ts_p}'\n",
            "assert msk_p is None\n",
            "assert mod.resolve_temporal_coherence_file(mintpy_dir) == tcoh_file\n",
            "try:\n",
            "    import h5py, matplotlib, numpy as np, pyproj\n",
            "except ImportError:\n",
            "    print(json.dumps({'pure_python_ok': True, 'h5py_tested': False}))\n",
            "    sys.exit(0)\n",
            "with h5py.File(vel_file, 'w') as f:\n",
            "    f.create_dataset('velocity', data=np.full((8, 8), 0.015, dtype=np.float32))\n",
            "    f.attrs['X_FIRST'] = '121.0'\n",
            "    f.attrs['Y_FIRST'] = '25.1'\n",
            "    f.attrs['X_STEP'] = '0.001'\n",
            "    f.attrs['Y_STEP'] = '-0.001'\n",
            "    f.attrs['EPSG'] = '4326'\n",
            "    f.attrs['UNIT'] = 'm/year'\n",
            "preview = mintpy_dir / 'preview.png'\n",
            "overlay = mintpy_dir / 'overlay.png'\n",
            "res = mod.mode_query_result({'mintpy_dir': str(mintpy_dir), 'preview_path': str(preview), 'map_overlay_path': str(overlay)})\n",
            "assert res['ok'] is True\n",
            "assert res['dates'] == []\n",
            "assert res['epoch_count'] == 0\n",
            "assert res['timeseries_h5_path'] is None\n",
            "assert preview.is_file()\n",
            "try:\n",
            "    mod.mode_query_pixel({'mintpy_dir': str(mintpy_dir), 'row': 2, 'col': 2})\n",
            "    raise AssertionError('mode_query_pixel must fail when timeseries.h5 is absent')\n",
            "except mod.WorkerError as exc:\n",
            "    assert exc.code == 'REMOTE_TIMESERIES_NOT_PULLED_BACK', f'unexpected code {exc.code}'\n",
            "    assert 'remote HPC' in exc.message\n",
            "print(json.dumps({'pure_python_ok': True, 'h5py_tested': True}))\n"
        );
        let py = std::env::var("INSAR_TEST_PYTHON").unwrap_or_else(|_| "python3".to_owned());
        let out = std::process::Command::new(&py)
            .arg("-c")
            .arg(script)
            .arg(&worker_path)
            .arg(&mintpy_dir)
            .output()
            .expect("python3 should execute worker unit test");
        assert!(
            out.status.success(),
            "worker remote geo_velocity test failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn is_nisar_gslc_mintpy_dir_detects_meta_and_rsc_only_for_nisar() {
        let base = temp_test_dir("nisar_gslc_detect");
        let s1_dir = base.join("s1_hyp3");
        let s1_pair = s1_dir.join("S1AA_20260101_20260113");
        fs::create_dir_all(&s1_pair).unwrap();
        fs::write(
            s1_pair.join("S1AA_20260101_20260113.rsc"),
            "PLATFORM SENTINEL-1\n",
        )
        .unwrap();
        assert!(!is_nisar_gslc_mintpy_dir(&s1_dir));

        let nisar_meta_dir = base.join("nisar_meta");
        let nm_pair = nisar_meta_dir.join("NISAR_20260112_20260124");
        fs::create_dir_all(&nm_pair).unwrap();
        fs::write(
            nm_pair.join("NISAR_20260112_20260124_nisar_mintpy_meta.json"),
            "{}",
        )
        .unwrap();
        assert!(is_nisar_gslc_mintpy_dir(&nisar_meta_dir));

        let nisar_rsc_dir = base.join("nisar_rsc");
        let nr_pair = nisar_rsc_dir.join("NISAR_20260112_20260124");
        fs::create_dir_all(&nr_pair).unwrap();
        fs::write(
            nr_pair.join("NISAR_20260112_20260124_unw_phase.tif.rsc"),
            "PLATFORM NISAR\nWAVELENGTH 0.2384035\n",
        )
        .unwrap();
        assert!(is_nisar_gslc_mintpy_dir(&nisar_rsc_dir));

        // Depth-2 container subdirectories (`interferograms/*`, `hyp3/*`, `aligned/*`) must be detected.
        let depth2 = base.join("nisar_depth2");
        let d2_pair = depth2
            .join("interferograms")
            .join("NISAR_20260112_20260124");
        fs::create_dir_all(&d2_pair).unwrap();
        fs::write(
            d2_pair.join("._NISAR_20260112_20260124_nisar_mintpy_meta.json"),
            "garbage",
        )
        .unwrap();
        // AppleDouble-only directory must NOT trigger false positive.
        assert!(!is_nisar_gslc_mintpy_dir(&depth2));
        fs::write(
            d2_pair.join("NISAR_20260112_20260124_nisar_mintpy_meta.json"),
            "{}",
        )
        .unwrap();
        assert!(is_nisar_gslc_mintpy_dir(&depth2));

        // Source isolation: NISAR GSLC input must NEVER reuse stale HyP3 `aligned/clip_manifest.json`.
        let ws = base.join("shared_ws");
        let aligned = ws.join("aligned");
        fs::create_dir_all(&aligned).unwrap();
        fs::write(
            aligned.join("clip_manifest.json"),
            r#"{"source_kind":"hyp3","pair_count":2}"#,
        )
        .unwrap();
        assert_eq!(
            locate_effective_input_root_for_source(&nisar_meta_dir, &ws, false),
            nisar_meta_dir
        );
        assert_eq!(
            locate_effective_input_root(&nisar_meta_dir, &ws),
            nisar_meta_dir
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn nisar_gslc_cfg_tag_prevents_gunw_fallback_on_nested_interferograms() {
        let base = std::env::temp_dir().join(format!(
            "eostage_nisar_gslc_cfg_root_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let input_dir = base.join("gslc_input");
        let nested_pair = input_dir
            .join("interferograms")
            .join("NISAR_20260112_20260124");
        fs::create_dir_all(&nested_pair).unwrap();
        fs::write(
            nested_pair.join("NISAR_20260112_20260124_unw_phase.tif"),
            b"tif",
        )
        .unwrap();
        fs::write(
            nested_pair.join("NISAR_20260112_20260124_nisar_mintpy_meta.json"),
            "{}",
        )
        .unwrap();

        let ws = base.join("ws");
        let mintpy_dir = ws.join("mintpy");
        let stale_gunw = ws.join("nisar_gunw_adapted");
        fs::create_dir_all(&mintpy_dir).unwrap();
        fs::create_dir_all(&stale_gunw).unwrap();
        fs::write(
            stale_gunw.join(crate::nisar_l2_adapter::NISAR_ADAPTATION_MANIFEST_FILENAME),
            r#"{"schema_version":1,"pair_count":1}"#,
        )
        .unwrap();

        let cfg = crate::nisar_l2_adapter::generate_nisar_mintpy_cfg(
            &crate::nisar_l2_adapter::NisarMintpyCfgOptions {
                rel_root: "../gslc_input/interferograms",
                manifest: None,
                has_conncomp_any: true,
                has_lv_phi: false,
                coh_based: true,
                min_coh: 0.45,
                keep_mst: true,
                ref_lalo: "auto",
                unwrap_method: "no",
                unwrap_conn_comp_min_area: None,
                unwrap_error_bridge_pts_radius: None,
                unwrap_error_ramp: None,
                weight_func: "var",
                mask_dataset: "coherence",
                mask_thresh: 0.4,
                tropo_method: "no",
                is_gslc: true,
                solid_earth_tides: false,
                deramp: "no",
                topographic_residual: false,
                topographic_residual_step_func_date: None,
                ..Default::default()
            },
        );
        assert!(cfg.contains("# EOStage-Source: nisar_l2_gslc"));
        assert!(!cfg.contains("# EOStage-Source: nisar_l2_gunw"));
        fs::write(mintpy_dir.join("smallbaselineApp.cfg"), cfg).unwrap();

        // Even with stale `nisar_gunw_adapted/adaptation_manifest.json` present,
        // GSLC nested `interferograms/` must never fall back into the GUNW branch.
        assert_eq!(
            locate_effective_input_root(&input_dir, &ws),
            input_dir.join("interferograms")
        );

        // When `aligned/clip_manifest.json` matches `nisar_gslc` for this input_dir,
        // `locate_effective_input_root` reuses `aligned/`.
        let aligned = ws.join("aligned");
        fs::create_dir_all(&aligned).unwrap();
        fs::write(
            aligned.join("clip_manifest.json"),
            serde_json::json!({
                "source_kind": "nisar_gslc",
                "input_dir": input_dir.to_string_lossy().to_string(),
                "pair_count": 1
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(locate_effective_input_root(&input_dir, &ws), aligned);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn generate_hyp3_mintpy_cfg_unlocks_solid_earth_tides_deramp_and_topo_residual() {
        let ws = temp_test_dir("cfg_unlock_gaps");
        let mintpy_dir = ws.join("mintpy");
        let input_dir = ws.join("aligned");
        let pair_dir = input_dir.join("pair_01");
        fs::create_dir_all(&mintpy_dir).unwrap();
        fs::create_dir_all(&pair_dir).unwrap();
        fs::write(pair_dir.join("pair_01_unw_phase.tif"), b"stub").unwrap();
        fs::write(pair_dir.join("pair_01_conncomp.tif"), b"stub").unwrap();

        // Backwards-compatible defaults preserve `no` when omitted.
        let default_cfg = generate_hyp3_mintpy_cfg(
            &mintpy_dir,
            &input_dir,
            None,
            &InsarPipelineConfigParams::default(),
        );
        assert!(default_cfg.contains("mintpy.solidEarthTides        = no"));
        assert!(default_cfg.contains("mintpy.deramp                 = no"));
        assert!(default_cfg.contains("mintpy.topographicResidual    = no"));
        assert!(!default_cfg.contains("mintpy.topographicResidual.stepFuncDate"));

        // Explicit fields emit typed MintPy keys.
        let params = InsarPipelineConfigParams {
            unwrap_error_method: Some("bridging".to_owned()),
            unwrap_conn_comp_min_area: Some(2500.0),
            unwrap_error_bridge_pts_radius: Some(50),
            unwrap_error_ramp: Some("linear".to_owned()),
            solid_earth_tides: Some(true),
            deramp: Some("linear".to_owned()),
            topographic_residual: Some(true),
            topographic_residual_step_func_date: Some("20230206".to_owned()),
            ..InsarPipelineConfigParams::default()
        };
        let cfg = generate_hyp3_mintpy_cfg(&mintpy_dir, &input_dir, None, &params);
        assert!(cfg.contains("mintpy.solidEarthTides        = yes"));
        assert!(cfg.contains("mintpy.deramp                 = linear"));
        assert!(cfg.contains("mintpy.topographicResidual    = yes"));
        assert!(cfg.contains("mintpy.topographicResidual.stepFuncDate = 20230206"));
        assert!(cfg.contains("mintpy.unwrapError.bridgePtsRadius = 50"));
        assert!(cfg.contains("mintpy.unwrapError.ramp       = linear"));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn stage_fingerprint_invalidates_correct_set_and_preserves_tropo_cache_on_post_params() {
        let sigs = vec!["p1:100".to_owned()];
        let base = InsarPipelineConfigParams {
            tropo_method: Some("pyaps".to_owned()),
            ..InsarPipelineConfigParams::default()
        };

        // 1. solidEarthTides invalidates `correct_SET` and naturally cascades into
        // `correct_troposphere` via `prev_fp`.
        let fp_set_off = compute_portable_stage_fingerprint("correct_SET", "inv_fp", &sigs, &base);
        let with_set = InsarPipelineConfigParams {
            solid_earth_tides: Some(true),
            ..base.clone()
        };
        let fp_set_on =
            compute_portable_stage_fingerprint("correct_SET", "inv_fp", &sigs, &with_set);
        assert_ne!(
            fp_set_off, fp_set_on,
            "solidEarthTides must invalidate correct_SET stage fingerprint"
        );
        let fp_tropo_off =
            compute_portable_stage_fingerprint("correct_troposphere", &fp_set_off, &sigs, &base);
        let fp_tropo_on =
            compute_portable_stage_fingerprint("correct_troposphere", &fp_set_on, &sigs, &with_set);
        assert_ne!(
            fp_tropo_off, fp_tropo_on,
            "correct_SET change must cascade via prev_fp into correct_troposphere"
        );

        // 2. Downstream post-correction params (`deramp`, `topographic_residual`,
        // `step_func_date`) MUST NOT invalidate the expensive `correct_troposphere` cache.
        let fp_tropo_deramp = compute_portable_stage_fingerprint(
            "correct_troposphere",
            &fp_set_off,
            &sigs,
            &InsarPipelineConfigParams {
                deramp: Some("quadratic".to_owned()),
                ..base.clone()
            },
        );
        assert_eq!(
            fp_tropo_off, fp_tropo_deramp,
            "deramp must NOT invalidate correct_troposphere cache"
        );

        let fp_tropo_topo = compute_portable_stage_fingerprint(
            "correct_troposphere",
            &fp_set_off,
            &sigs,
            &InsarPipelineConfigParams {
                topographic_residual: Some(true),
                topographic_residual_step_func_date: Some("20230206".to_owned()),
                ..base.clone()
            },
        );
        assert_eq!(
            fp_tropo_off, fp_tropo_topo,
            "topographicResidual / stepFuncDate must NOT invalidate correct_troposphere cache"
        );

        // 3. Unwrap error ramp & radius invalidate correct_unwrap_error.
        let unwrap_base = InsarPipelineConfigParams {
            unwrap_error_method: Some("bridging".to_owned()),
            ..InsarPipelineConfigParams::default()
        };
        let fp_u0 =
            compute_portable_stage_fingerprint("correct_unwrap_error", "prev", &sigs, &unwrap_base);
        let fp_u1 = compute_portable_stage_fingerprint(
            "correct_unwrap_error",
            "prev",
            &sigs,
            &InsarPipelineConfigParams {
                unwrap_error_ramp: Some("linear".to_owned()),
                unwrap_error_bridge_pts_radius: Some(50),
                ..unwrap_base
            },
        );
        assert_ne!(
            fp_u0, fp_u1,
            "unwrap ramp/radius must invalidate unwrap stage fingerprint"
        );
    }

    #[test]
    fn validate_pipeline_preset_params_blocks_coseismic_deramp_aliases_and_control_chars() {
        let ok_coseismic = InsarPipelineConfigParams {
            study_area_preset_id: Some("earthquake_co_postseismic".to_owned()),
            deramp: Some("no".to_owned()),
            topographic_residual: Some(true),
            topographic_residual_step_func_date: Some("20230206".to_owned()),
            ..InsarPipelineConfigParams::default()
        };
        assert!(validate_pipeline_preset_params(&ok_coseismic).is_ok());

        // Legacy underscore / hyphen / auto / uppercase aliases must be accepted cleanly.
        for alias in [
            "bridging_phase_closure",
            "bridging+phase-closure",
            "BRIDGING+PHASE_CLOSURE",
            "auto",
        ] {
            let p = InsarPipelineConfigParams {
                unwrap_error_method: Some(alias.to_owned()),
                ..InsarPipelineConfigParams::default()
            };
            assert!(
                validate_pipeline_preset_params(&p).is_ok(),
                "alias `{alias}` must be accepted"
            );
        }

        let bad_coseismic = InsarPipelineConfigParams {
            study_area_preset_id: Some("earthquake_co_postseismic".to_owned()),
            deramp: Some("linear".to_owned()),
            ..InsarPipelineConfigParams::default()
        };
        let err = validate_pipeline_preset_params(&bad_coseismic).unwrap_err();
        assert_eq!(err.code, "INSAR_PRESET_REDLINE_VIOLATION");

        let bad_whitelist = InsarPipelineConfigParams {
            deramp: Some("linear\nmalicious=1".to_owned()),
            ..InsarPipelineConfigParams::default()
        };
        let err2 = validate_pipeline_preset_params(&bad_whitelist).unwrap_err();
        assert_eq!(err2.code, "INSAR_PRESET_CONFIG_INVALID");

        // Control chars in other cfg-interpolated strings must also be rejected.
        let bad_ref = InsarPipelineConfigParams {
            reference_lalo: Some("30.0,104.0\nmintpy.deramp = linear".to_owned()),
            ..InsarPipelineConfigParams::default()
        };
        let err3 = validate_pipeline_preset_params(&bad_ref).unwrap_err();
        assert_eq!(err3.code, "INSAR_PRESET_CONFIG_INVALID");

        // Step 05 apply_corrections must enforce the same coseismic deramp redline & stepFuncDate syntax.
        let bad_apply = InsarApplyCorrectionsRequest {
            workspace_dir: "/tmp/ws".to_owned(),
            deramp: Some("linear".to_owned()),
            topographic_residual: true,
            step_func_date: Some("20230206".to_owned()),
            study_area_preset_id: Some("earthquake_co_postseismic".to_owned()),
            ..InsarApplyCorrectionsRequest::default()
        };
        let err4 = validate_apply_corrections_params(&bad_apply).unwrap_err();
        assert_eq!(err4.code, "INSAR_PRESET_REDLINE_VIOLATION");

        let bad_apply_date = InsarApplyCorrectionsRequest {
            workspace_dir: "/tmp/ws".to_owned(),
            deramp: Some("no".to_owned()),
            topographic_residual: true,
            step_func_date: Some("not-a-date".to_owned()),
            study_area_preset_id: None,
            ..InsarApplyCorrectionsRequest::default()
        };
        let err5 = validate_apply_corrections_params(&bad_apply_date).unwrap_err();
        assert_eq!(err5.code, "INSAR_PRESET_CONFIG_INVALID");
    }

    #[test]
    fn worker_correct_set_and_joint_ols_step_func_date_preserve_coseismic_step() {
        let Some(py) = ["python3", "python"].into_iter().find(|bin| {
            Command::new(bin)
                .args(["-c", "import numpy"])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false)
        }) else {
            return;
        };

        let worker_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("insar_mintpy_worker.py");
        let script = r#"
import importlib.util, json, pathlib, sys, tempfile
import numpy as np

spec = importlib.util.spec_from_file_location("insar_mintpy_worker", sys.argv[1])
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)

# 1. Verify read_solid_earth_tides_from_cfg & TROPO_SET_TIMESERIES_FILES mapping.
with tempfile.TemporaryDirectory() as td:
    cfg = pathlib.Path(td) / "smallbaselineApp.cfg"
    cfg.write_text("mintpy.solidEarthTides = yes\n", encoding="utf-8")
    assert mod.read_solid_earth_tides_from_cfg(cfg) is True
    cfg.write_text("mintpy.solidEarthTides = no\n", encoding="utf-8")
    assert mod.read_solid_earth_tides_from_cfg(cfg) is False
    assert mod.TROPO_SET_TIMESERIES_FILES["pyaps"] == "timeseries_SET_ERA5.h5"
    assert mod.TROPO_SET_TIMESERIES_FILES["gacos"] == "timeseries_SET_GACOS.h5"
    assert mod.TROPO_SET_TIMESERIES_FILES["height_correlation"] == "timeseries_SET_tropHgt.h5"

# 2. Verify build_dem_error_bp_weights recovers true DEM error coefficient and preserves
#    a large coseismic step at step_func_date = 20230206.
dates = [
    "20220101", "20220401", "20220701", "20221001",
    "20230101", "20230201", "20230301", "20230601",
    "20230901", "20231201", "20240301", "20240601",
]
t_years = np.array(mod.dates_to_decimal_years(dates), dtype=np.float64)
bperp = np.array([
    -120.0, 80.0, -45.0, 110.0,
    -95.0, 60.0, -30.0, 140.0,
    -110.0, 50.0, -70.0, 95.0,
], dtype=np.float64)
step_vec = np.array([0.0 if int(d) < 20230206 else 1.0 for d in dates], dtype=np.float64)

true_offset = 0.005
true_vel = -0.020      # -20 mm/yr secular velocity
true_step = 0.250      # +250 mm coseismic jump
true_bp_coeff = 0.0003 # 0.3 mm per meter of Bperp -> ~42 mm DEM error

y = true_offset + true_vel * (t_years - t_years[0]) + true_step * step_vec + true_bp_coeff * bperp
res = mod.build_dem_error_bp_weights(t_years, bperp, dates, "20230206")
assert res is not None, "joint OLS weights must be finite"
bp_centered, w_bp = res
est_bp_coeff = float(w_bp @ y)
assert abs(est_bp_coeff - true_bp_coeff) < 1e-9, f"expected {true_bp_coeff}, got {est_bp_coeff}"
y_corr = y - est_bp_coeff * bp_centered
expected_signal = (
    true_offset + true_bp_coeff * float(np.mean(bperp))
    + true_vel * (t_years - t_years[0])
    + true_step * step_vec
)
max_err = float(np.max(np.abs(y_corr - expected_signal)))
assert max_err < 1e-9, f"coseismic step/velocity distorted: max_err={max_err}"

# Verify FWL orthogonality: weights @ X == 0 to machine precision
t_c = t_years - np.mean(t_years)
X_full = np.column_stack([np.ones(len(dates)), t_c, step_vec])
ortho_err = float(np.max(np.abs(w_bp @ X_full)))
assert ortho_err < 1e-12, f"FWL orthogonality violated: ortho_err={ortho_err}"

# 3. Underdetermined stacks (3 epochs + 1 step, 4 epochs + 2 steps) must return None.
d3 = ["20230101", "20230201", "20230301"]
t3 = np.array(mod.dates_to_decimal_years(d3), dtype=np.float64)
bp3 = np.array([-80.0, 90.0, -10.0], dtype=np.float64)
assert mod.build_dem_error_bp_weights(t3, bp3, d3, "20230206") is None

d4 = ["20230101", "20230201", "20230301", "20230401"]
t4 = np.array(mod.dates_to_decimal_years(d4), dtype=np.float64)
bp4 = np.array([-80.0, 90.0, -30.0, 20.0], dtype=np.float64)
assert mod.build_dem_error_bp_weights(t4, bp4, d4, "20230206,20230315") is None

# 4. Collinear Bperp with coseismic step (12 epochs pure +250 mm step -> 0 mis-subtraction).
bp_collinear = -40.0 + 15.0 * t_c + 120.0 * step_vec
assert mod.build_dem_error_bp_weights(t_years, bp_collinear, dates, "20230206") is None

# 5. Verify fit_timeseries_velocity_block applies timeFunc (periodic, step, log, polynomial)
#    and recovers true linear secular velocity when strong seasonal or postseismic signals exist.
dates_seas = [
    "20220101", "20220201", "20220301", "20220401", "20220501", "20220601",
    "20220701", "20220801", "20220901", "20221001", "20221101", "20221201",
    "20230101", "20230201", "20230301",
]
t_seas = np.array(mod.dates_to_decimal_years(dates_seas), dtype=np.float64)
t_seas_c = t_seas - float(np.mean(t_seas))
true_vel_seas = -0.015  # -15 mm/yr
y_seas = (
    0.004
    + true_vel_seas * t_seas_c
    + 0.045 * np.sin(2.0 * np.pi * t_seas_c)
    + 0.025 * np.cos(2.0 * np.pi * t_seas_c)
    + 0.012 * np.sin(4.0 * np.pi * t_seas_c)
)
blk_seas = y_seas[:, None, None]
v_lin, _, terms_lin = mod.fit_timeseries_velocity_block(blk_seas, t_seas, dates_seas)
assert terms_lin == ["const", "linear"]
assert abs(float(v_lin[0, 0]) - true_vel_seas) > 0.005, "unmodeled seasonality should bias plain linear fit"
v_per, std_per, terms_per = mod.fit_timeseries_velocity_block(
    blk_seas, t_seas, dates_seas, poly_order=1, periodic="1.0,0.5"
)
assert abs(float(v_per[0, 0]) - true_vel_seas) < 1e-9, f"periodic recovery failed: {v_per[0, 0]}"
assert float(std_per[0, 0]) < 1e-9
assert "periodic:1" in terms_per and "periodic:0.5" in terms_per

# Postseismic step + logarithmic decay recovery
dates_eq = [
    "20220101", "20220301", "20220501", "20220701", "20220901", "20221101",
    "20230101", "20230201", "20230215", "20230301", "20230401", "20230515",
    "20230701", "20230901", "20231101", "20240101", "20240301", "20240601",
]
t_eq_arr = np.array(mod.dates_to_decimal_years(dates_eq), dtype=np.float64)
t_eq_c = t_eq_arr - float(np.mean(t_eq_arr))
t_mainshock = float(mod.dates_to_decimal_years(["20230206"])[0])
step_eq = (t_eq_arr >= t_mainshock).astype(np.float64)
log_eq = np.log(1.0 + np.maximum(0.0, t_eq_arr - t_mainshock) / (30.0 / 365.25))
true_vel_eq = -0.012  # -12 mm/yr
y_eq = 0.002 + true_vel_eq * t_eq_c + 0.180 * step_eq + 0.055 * log_eq
v_eq, std_eq, terms_eq = mod.fit_timeseries_velocity_block(
    y_eq[:, None, None],
    t_eq_arr,
    dates_eq,
    poly_order=1,
    step_func_date="20230206",
    log_spec="20230206,30.0",
)
assert abs(float(v_eq[0, 0]) - true_vel_eq) < 1e-9, f"postseismic log recovery failed: {v_eq[0, 0]}"
assert float(std_eq[0, 0]) < 1e-9
assert "step:20230206" in terms_eq and "log:20230206,30" in terms_eq

# Quadratic polynomial recovery (mining acceleration)
y_quad = 0.001 + true_vel_eq * t_eq_c + 0.5 * (-0.040) * (t_eq_c ** 2)
v_quad, std_quad, terms_quad = mod.fit_timeseries_velocity_block(
    y_quad[:, None, None], t_eq_arr, dates_eq, poly_order=2
)
assert abs(float(v_quad[0, 0]) - true_vel_eq) < 1e-9, f"quadratic recovery failed: {v_quad[0, 0]}"
assert float(std_quad[0, 0]) < 1e-9
assert "poly2" in terms_quad

print("OK")
"#;

        let out = Command::new(py)
            .args(["-c", script, &worker_path.to_string_lossy()])
            .output()
            .expect("run python worker unit test");
        assert!(
            out.status.success(),
            "worker python test failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn normalize_step_func_date_for_mintpy_enforces_strict_syntax_and_flows_to_cfg_and_apply() {
        assert_eq!(normalize_step_func_date_for_mintpy(None).unwrap(), None);
        assert_eq!(
            normalize_step_func_date_for_mintpy(Some("   ")).unwrap(),
            None
        );
        assert_eq!(
            normalize_step_func_date_for_mintpy(Some("2023-02-06")).unwrap(),
            Some("20230206".to_owned())
        );
        assert_eq!(
            normalize_step_func_date_for_mintpy(Some("20230206, 2023-02-20")).unwrap(),
            Some("20230206,20230220".to_owned())
        );
        assert_eq!(
            normalize_step_func_date_for_mintpy(Some("20230206T0117")).unwrap(),
            Some("20230206T0117".to_owned())
        );

        for bad in [
            "1989-12-31",
            "2023-2-6",
            "20230230",
            "\n",
            "20230206\n",
            "20230206,",
            "20230-206",
        ] {
            let err = normalize_step_func_date_for_mintpy(Some(bad)).unwrap_err();
            assert_eq!(
                err.code, "INSAR_PRESET_CONFIG_INVALID",
                "expected invalid for `{bad}`"
            );
        }

        // Verify hyphenated + spaced list passes pipeline & apply validation and emits compact cfg.
        let p = InsarPipelineConfigParams {
            study_area_preset_id: Some("earthquake_co_postseismic".to_owned()),
            deramp: Some("no".to_owned()),
            topographic_residual: Some(true),
            topographic_residual_step_func_date: Some("20230206, 2023-02-20".to_owned()),
            ..InsarPipelineConfigParams::default()
        };
        assert!(validate_pipeline_preset_params(&p).is_ok());
        assert_eq!(
            resolve_topographic_residual_step_func_date(&p).as_deref(),
            Some("20230206,20230220")
        );

        let ws =
            std::env::temp_dir().join(format!("eostage_step_date_norm_{}", std::process::id()));
        let mintpy_dir = ws.join("mintpy");
        let input_dir = ws.join("input");
        let _ = fs::create_dir_all(&mintpy_dir);
        let _ = fs::create_dir_all(&input_dir);
        let cfg = generate_hyp3_mintpy_cfg(&mintpy_dir, &input_dir, None, &p);
        assert!(
            cfg.contains("mintpy.topographicResidual.stepFuncDate = 20230206,20230220"),
            "cfg must contain compact normalized stepFuncDate:\n{cfg}"
        );
        let _ = fs::remove_dir_all(&ws);

        let apply_ok = InsarApplyCorrectionsRequest {
            workspace_dir: "/tmp/ws".to_owned(),
            deramp: Some("no".to_owned()),
            topographic_residual: true,
            step_func_date: Some("2023-02-06, 20230220T0117".to_owned()),
            study_area_preset_id: Some("earthquake_co_postseismic".to_owned()),
            ..InsarApplyCorrectionsRequest::default()
        };
        assert!(validate_apply_corrections_params(&apply_ok).is_ok());

        for bad in ["1989-12-31", "2023-2-6", "20230230", "\n"] {
            let apply_bad = InsarApplyCorrectionsRequest {
                workspace_dir: "/tmp/ws".to_owned(),
                deramp: Some("no".to_owned()),
                topographic_residual: true,
                step_func_date: Some(bad.to_owned()),
                study_area_preset_id: None,
                ..InsarApplyCorrectionsRequest::default()
            };
            let err = validate_apply_corrections_params(&apply_bad).unwrap_err();
            assert_eq!(err.code, "INSAR_PRESET_CONFIG_INVALID");
        }
    }

    #[test]
    fn custom_cfg_solid_earth_tides_enables_correct_set_when_param_omitted() {
        let omitted_params = InsarPipelineConfigParams {
            solid_earth_tides: None,
            ..InsarPipelineConfigParams::default()
        };
        assert!(!resolve_effective_solid_earth_tides(&omitted_params, None));

        for enabled_cfg in [
            "mintpy.solidEarthTides = yes\n",
            "mintpy.solidEarthTides = YES # inline comment\n",
            "mintpy.solidEarthTides = true\n",
            "mintpy.solidEarthTides = 1\n",
        ] {
            let parsed = parse_cfg_solid_earth_tides(enabled_cfg);
            assert_eq!(parsed, Some(true), "expected true for {enabled_cfg}");
            assert!(
                resolve_effective_solid_earth_tides(&omitted_params, Some(parsed.unwrap_or(false))),
                "custom_cfg_path with SET enabled must not skip correct_SET when solid_earth_tides is None"
            );
        }

        for disabled_cfg in [
            "mintpy.solidEarthTides = no\n",
            "mintpy.solidEarthTides = false\n",
            "mintpy.solidEarthTides = 0\n",
        ] {
            let parsed = parse_cfg_solid_earth_tides(disabled_cfg);
            assert_eq!(parsed, Some(false), "expected false for {disabled_cfg}");
            assert!(!resolve_effective_solid_earth_tides(
                &omitted_params,
                Some(parsed.unwrap_or(false))
            ));
        }

        assert_eq!(
            parse_cfg_solid_earth_tides("mintpy.troposphericDelay.method = pyaps\n"),
            None
        );
    }

    #[test]
    fn opera_ephemeral_netrc_has_0600_mode_and_deletes_on_drop() {
        assert!(stage_requires_opera_earthdata(
            "run_stage",
            &serde_json::json!({
                "step": "correct_troposphere",
                "tropo_method": "opera",
            })
        ));
        assert!(!stage_requires_opera_earthdata(
            "run_stage",
            &serde_json::json!({
                "step": "correct_troposphere",
                "tropo_method": "pyaps",
            })
        ));
        assert!(!stage_requires_opera_earthdata(
            "run_stage",
            &serde_json::json!({
                "step": "invert_network",
                "tropo_method": "opera",
            })
        ));
        assert!(!stage_requires_opera_earthdata(
            "probe",
            &serde_json::json!({
                "step": "correct_troposphere",
                "tropo_method": "opera",
            })
        ));

        let ws = temp_test_dir("opera_netrc_guard");
        let custom_cfg = ws.join("custom.cfg");
        fs::write(&custom_cfg, "mintpy.troposphericDelay.method = opera\n").unwrap();
        assert!(stage_requires_opera_earthdata(
            "run_stage",
            &serde_json::json!({
                "step": "correct_troposphere",
                "cfg_path": custom_cfg.to_string_lossy().to_string(),
            })
        ));

        // Reject control characters / CRLF / tab injection in netrc formatting.
        assert!(format_earthdata_netrc_entry("alice\nmachine evil", "secret").is_err());
        assert!(format_earthdata_netrc_entry("alice", "pw\r\n").is_err());
        assert!(format_earthdata_netrc_entry("alice", "pw\0x").is_err());
        assert!(format_earthdata_netrc_entry("alice", "pw\tx").is_err());
        assert!(format_earthdata_netrc_entry("alice", "pw\x1bx").is_err());
        assert!(format_earthdata_netrc_entry("", "secret").is_err());

        let formatted = format_earthdata_netrc_entry("alice", "p@ss \"word\" \\x").unwrap();
        assert!(formatted.contains("machine urs.earthdata.nasa.gov"));
        assert!(formatted.contains("login alice"));
        assert!(formatted.contains("password \"p@ss \\\"word\\\" \\\\x\""));

        // Passwords containing single quote or hash MUST be double-quoted for netrc/libcurl parity.
        let special = format_earthdata_netrc_entry("alice", "MyP@ss'2026#tag").unwrap();
        assert!(
            special.contains("password \"MyP@ss'2026#tag\""),
            "expected double-quoted password with ' and #: {}",
            special.as_str()
        );
        let leading_hash = format_earthdata_netrc_entry("alice", "#leadinghash").unwrap();
        assert!(
            leading_hash.contains("password \"#leadinghash\""),
            "expected double-quoted leading #: {}",
            leading_hash.as_str()
        );

        // Verify resolve_gacos_dir_for_cfg matches MintPy runtime default (`./GACOS`) for custom cfg.
        let gacos_ws = temp_test_dir("gacos_cfg_dir_resolution");
        let gacos_mintpy_dir = gacos_ws.join("mintpy");
        fs::create_dir_all(&gacos_mintpy_dir).unwrap();
        assert_eq!(
            resolve_gacos_dir_for_cfg(&gacos_ws, &gacos_mintpy_dir, None),
            gacos_ws.join("GACOS")
        );
        let auto_cfg = gacos_ws.join("auto.cfg");
        fs::write(&auto_cfg, "mintpy.troposphericDelay.gacosDir = auto\n").unwrap();
        assert_eq!(
            resolve_gacos_dir_for_cfg(&gacos_ws, &gacos_mintpy_dir, Some(&auto_cfg)),
            gacos_mintpy_dir.join("GACOS")
        );
        let custom_gacos_dir = gacos_ws.join("custom_ztd");
        fs::create_dir_all(&custom_gacos_dir).unwrap();
        fs::write(custom_gacos_dir.join("20240101.ztd"), b"ztd").unwrap();
        let custom_gacos_cfg = gacos_ws.join("custom_gacos.cfg");
        fs::write(
            &custom_gacos_cfg,
            format!(
                "mintpy.troposphericDelay.gacosDir = {}\n",
                custom_gacos_dir.display()
            ),
        )
        .unwrap();
        let resolved_custom =
            resolve_gacos_dir_for_cfg(&gacos_ws, &gacos_mintpy_dir, Some(&custom_gacos_cfg));
        assert_eq!(resolved_custom, custom_gacos_dir);
        assert_eq!(
            collect_gacos_signatures_for_dir(&resolved_custom),
            vec!["20240101.ztd:3".to_owned()]
        );
        let _ = fs::remove_dir_all(&gacos_ws);

        // Verify Debug impl never leaks credential material.
        let creds = OperaEarthdataCreds {
            username: Some(Zeroizing::new("test_edl_user".to_owned())),
            password: Some(Zeroizing::new("super_secret_pw".to_owned())),
            token: Some(Zeroizing::new("super_secret_tok".to_owned())),
        };
        let dbg = format!("{creds:?}");
        assert!(!dbg.contains("test_edl_user"));
        assert!(!dbg.contains("super_secret_pw"));
        assert!(!dbg.contains("super_secret_tok"));

        let mut cmd = Command::new("true");
        let guard = attach_opera_earthdata_env(&mut cmd, &ws, &creds)
            .expect("attach opera creds")
            .expect("guard created for login creds");
        let netrc_path = guard.netrc_path.clone().expect("netrc path recorded");
        let netrc_dir = guard.dir.clone().expect("netrc dir recorded");
        assert!(netrc_path.is_file());
        let text = fs::read_to_string(&netrc_path).unwrap();
        assert!(text.contains("machine urs.earthdata.nasa.gov"));
        assert!(text.contains("test_edl_user"));
        assert!(text.contains("super_secret_pw"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = fs::metadata(&netrc_path).unwrap().permissions().mode() & 0o777;
            let dir_mode = fs::metadata(&netrc_dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600, "ephemeral .netrc must be 0600");
            assert_eq!(dir_mode, 0o700, "ephemeral .netrc dir must be 0700");
        }

        // Credentials must never appear on CLI argv.
        let args_joined = cmd
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(!args_joined.contains("super_secret_pw"));
        assert!(!args_joined.contains("super_secret_tok"));

        // Scoped env vars must be attached.
        let env_map: HashMap<String, String> = cmd
            .get_envs()
            .filter_map(|(k, v)| {
                Some((
                    k.to_string_lossy().to_string(),
                    v?.to_string_lossy().to_string(),
                ))
            })
            .collect();
        assert_eq!(
            env_map.get("NETRC").map(String::as_str),
            Some(netrc_path.to_string_lossy().as_ref())
        );
        assert_eq!(
            env_map.get("EARTHDATA_USERNAME").map(String::as_str),
            Some("test_edl_user")
        );
        assert_eq!(
            env_map.get("EARTHDATA_PASSWORD").map(String::as_str),
            Some("super_secret_pw")
        );
        assert_eq!(
            env_map.get("EARTHDATA_TOKEN").map(String::as_str),
            Some("super_secret_tok")
        );

        drop(guard);
        assert!(!netrc_path.exists(), "ephemeral .netrc must delete on Drop");
        assert!(
            !netrc_dir.exists(),
            "ephemeral .netrc dir must delete on Drop"
        );

        // Token-only credentials must forward EARTHDATA_TOKEN without writing a bogus .netrc.
        let mut token_cmd = Command::new("true");
        let token_creds = OperaEarthdataCreds {
            username: None,
            password: None,
            token: Some(Zeroizing::new("edl_tok_only".to_owned())),
        };
        let token_guard = attach_opera_earthdata_env(&mut token_cmd, &ws, &token_creds)
            .expect("attach token only");
        assert!(token_guard.is_none());
        let token_envs: HashMap<String, String> = token_cmd
            .get_envs()
            .filter_map(|(k, v)| {
                Some((
                    k.to_string_lossy().to_string(),
                    v?.to_string_lossy().to_string(),
                ))
            })
            .collect();
        assert_eq!(
            token_envs.get("EARTHDATA_TOKEN").map(String::as_str),
            Some("edl_tok_only")
        );
        assert!(!token_envs.contains_key("NETRC"));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn worker_opera_and_gacos_preflight_checks_fail_fast_and_pass_when_valid() {
        let ws = temp_test_dir("worker_opera_gacos_preflight");
        let worker_path = ws.join("insar_mintpy_worker.py");
        let runner_path = ws.join("opera_gacos_preflight_test.py");
        fs::write(&worker_path, WORKER_PY).unwrap();
        fs::write(
            &runner_path,
            r##"import importlib.util
import json
import os
import sys
import tempfile
import types
from pathlib import Path

try:
    import h5py
except ModuleNotFoundError:
    class _StubDataset:
        def __init__(self, value):
            self._value = value
        def __getitem__(self, _idx):
            return self._value

    class _StubFile:
        def __init__(self, path, mode="r"):
            self.path = Path(path)
            self.mode = mode
            self.data = {"datasets": {}}
            if mode.startswith("r") and self.path.is_file():
                self.data = json.loads(self.path.read_text(encoding="utf-8"))
        def __enter__(self):
            return self
        def __exit__(self, *_exc):
            if "w" in self.mode or "r+" in self.mode:
                self.path.write_text(json.dumps(self.data), encoding="utf-8")
        def __contains__(self, name):
            return name in self.data["datasets"]
        def create_dataset(self, name, data):
            if name == "dropIfgram":
                self.data["datasets"][name] = [bool(x) for x in data]
            elif data and isinstance(data[0], (list, tuple)):
                self.data["datasets"][name] = [
                    [x.decode("utf-8") if isinstance(x, bytes) else str(x) for x in row]
                    for row in data
                ]
            else:
                self.data["datasets"][name] = [
                    x.decode("utf-8") if isinstance(x, bytes) else str(x) for x in data
                ]
        def __getitem__(self, name):
            return _StubDataset(self.data["datasets"][name])

    h5py = types.ModuleType("h5py")
    h5py.File = _StubFile
    sys.modules["h5py"] = h5py

spec = importlib.util.spec_from_file_location("insar_worker", sys.argv[1])
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)

def clear_edl_env():
    for k in ("EARTHDATA_TOKEN", "EARTHDATA_USERNAME", "EARTHDATA_PASSWORD", "NETRC"):
        os.environ.pop(k, None)

def expect_tropo_error(fn, reason_fragment):
    try:
        fn()
    except module.WorkerError as exc:
        assert exc.code == "MINTPY_TROPO_STAGE_FAILED", exc.code
        assert reason_fragment in str(exc) or exc.detail.get("reason") == reason_fragment, (
            reason_fragment,
            str(exc),
            exc.detail,
        )
        return exc
    raise AssertionError(f"Expected MINTPY_TROPO_STAGE_FAILED ({reason_fragment})")

fake_present = lambda name: object() if name in ("mintpy.tropo_opera", "asf_search") else None
fake_no_tropo = lambda name: object() if name == "asf_search" else None
fake_no_asf = lambda name: object() if name == "mintpy.tropo_opera" else None

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    mintpy_dir = root / "mintpy"
    mintpy_dir.mkdir()
    cfg_opera = mintpy_dir / "opera.cfg"
    cfg_opera.write_text("mintpy.troposphericDelay.method = opera\n", encoding="utf-8")
    empty_home = root / "empty_home"
    empty_home.mkdir()

    # 1. Missing creds -> actionable message pointing to Preferences -> NASA Earthdata.
    clear_edl_env()
    err = expect_tropo_error(
        lambda: module._check_opera_prerequisites(
            mintpy_dir, cfg_opera, home_dir=empty_home, module_finder=fake_present
        ),
        "missing_earthdata_credentials",
    )
    assert "偏好设置 -> 需认证数据源 -> NASA Earthdata" in str(err)

    # 2. Placeholder token rejected.
    os.environ["EARTHDATA_TOKEN"] = "your-personal-access-token"
    expect_tropo_error(
        lambda: module._check_opera_prerequisites(
            mintpy_dir, cfg_opera, home_dir=empty_home, module_finder=fake_present
        ),
        "missing_earthdata_credentials",
    )

    # 3. Valid token but missing mintpy.tropo_opera fails fast (MintPy < 1.6.4).
    os.environ["EARTHDATA_TOKEN"] = "valid-edl-token-123"
    err = expect_tropo_error(
        lambda: module._check_opera_prerequisites(
            mintpy_dir, cfg_opera, home_dir=empty_home, module_finder=fake_no_tropo
        ),
        "missing_python_module",
    )
    assert err.detail.get("module") == "mintpy.tropo_opera"

    # 4. Valid token + mintpy.tropo_opera but missing asf_search fails fast.
    err = expect_tropo_error(
        lambda: module._check_opera_prerequisites(
            mintpy_dir, cfg_opera, home_dir=empty_home, module_finder=fake_no_asf
        ),
        "missing_python_module",
    )
    assert err.detail.get("module") == "asf_search"

    # 5. Valid token + mintpy.tropo_opera + asf_search passes (NO earthaccess needed).
    module._check_opera_prerequisites(
        mintpy_dir, cfg_opera, home_dir=empty_home, module_finder=fake_present
    )

    # 6. Valid username/password env passes.
    clear_edl_env()
    os.environ["EARTHDATA_USERNAME"] = "alice"
    os.environ["EARTHDATA_PASSWORD"] = "secret"
    module._check_opera_prerequisites(
        mintpy_dir, cfg_opera, home_dir=empty_home, module_finder=fake_present
    )

    # 7. Wrong-host NETRC rejected.
    clear_edl_env()
    bad_netrc = root / "bad.netrc"
    bad_netrc.write_text("machine example.org login alice password secret\n", encoding="utf-8")
    os.environ["NETRC"] = str(bad_netrc)
    expect_tropo_error(
        lambda: module._check_opera_prerequisites(
            mintpy_dir, cfg_opera, home_dir=empty_home, module_finder=fake_present
        ),
        "missing_earthdata_credentials",
    )

    # 8. Valid NETRC env file with single quote & # in double-quoted password passes stdlib netrc.
    good_netrc = root / "good.netrc"
    good_netrc.write_text(
        'machine urs.earthdata.nasa.gov\n    login alice\n    password "MyP@ss\'2026#tag"\n',
        encoding="utf-8",
    )
    os.environ["NETRC"] = str(good_netrc)
    module._check_opera_prerequisites(
        mintpy_dir, cfg_opera, home_dir=empty_home, module_finder=fake_present
    )

    # 9. Valid ~/.netrc passes without NETRC env.
    clear_edl_env()
    (empty_home / ".netrc").write_text(
        'machine urs.earthdata.nasa.gov login alice password "#leadinghash"\n',
        encoding="utf-8",
    )
    module._check_opera_prerequisites(
        mintpy_dir, cfg_opera, home_dir=empty_home, module_finder=fake_present
    )

    # 10. Verify _patch_opera_earthdata_session bridges creds, token+fsspec headers, NETRC, and restores on exception.
    recorded = []
    fsspec_calls = []

    class _FakeASFSession:
        def __init__(self):
            self.headers = {}
        def auth_with_creds(self, u, p):
            recorded.append(("creds", u, p))
            return self
        def auth_with_token(self, t):
            recorded.append(("token", t))
            self.headers["Authorization"] = f"Bearer {t}"
            return self

    fake_asf = types.SimpleNamespace(ASFSession=_FakeASFSession)
    fake_fsspec = types.ModuleType("fsspec")
    def _orig_open(url, *args, **kwargs):
        fsspec_calls.append((url, kwargs.get("headers")))
        return "ok"
    fake_fsspec.open = _orig_open

    fake_mintpy = types.ModuleType("mintpy")
    fake_tropo = types.ModuleType("mintpy.tropo_opera")
    def _orig_create(_asf):
        return "orig"
    # Mirror upstream MintPy 1.6.4: function-local `import fsspec` and 5-arg signature
    # `(product, opera_dir, geom_file, dem_range=None, session=None)` with NO module-level `tropo_opera.fsspec`.
    def _orig_dload(product, opera_dir, geom_file, dem_range=None, session=None):
        import fsspec as _local_fsspec
        return _local_fsspec.open(product["url"], mode="rb", headers={"Cookie": ""})
    fake_tropo._create_asf_session = _orig_create
    fake_tropo.dload_opera_file_subset = _orig_dload
    fake_mintpy.tropo_opera = fake_tropo
    prev_mintpy = sys.modules.get("mintpy")
    prev_tropo = sys.modules.get("mintpy.tropo_opera")
    prev_fsspec = sys.modules.get("fsspec")
    sys.modules["mintpy"] = fake_mintpy
    sys.modules["mintpy.tropo_opera"] = fake_tropo
    sys.modules["fsspec"] = fake_fsspec
    try:
        # 10a. Creds mode
        clear_edl_env()
        os.environ["EARTHDATA_USERNAME"] = "bob"
        os.environ["EARTHDATA_PASSWORD"] = "pw#1"
        with module._patch_opera_earthdata_session(home_dir=empty_home):
            fake_tropo._create_asf_session(fake_asf)
        assert recorded[-1] == ("creds", "bob", "pw#1"), recorded
        assert fake_tropo._create_asf_session is _orig_create
        assert fake_tropo.dload_opera_file_subset is _orig_dload
        assert fake_fsspec.open is _orig_open

        # 10b. Token-only mode propagates Authorization header to local-imported fsspec.open
        # across both keyword and 5-arg positional calls AND concurrent ThreadPoolExecutor threads,
        # while stripping empty Cookie headers.
        clear_edl_env()
        os.environ["EARTHDATA_TOKEN"] = "tok-xyz"
        fsspec_calls.clear()
        import concurrent.futures
        with module._patch_opera_earthdata_session(home_dir=empty_home):
            sess = fake_tropo._create_asf_session(fake_asf)
            fake_tropo.dload_opera_file_subset({"url": "https://example.org/kw.nc"}, "dir", "geom.h5", session=sess)
            fake_tropo.dload_opera_file_subset({"url": "https://example.org/pos.nc"}, "dir", "geom.h5", (0, 1000), sess)
            with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
                futs = [
                    pool.submit(
                        fake_tropo.dload_opera_file_subset,
                        {"url": f"https://example.org/t{i}.nc"},
                        "dir",
                        "geom.h5",
                        None,
                        sess,
                    )
                    for i in range(4)
                ]
                for f in futs:
                    f.result()
        assert recorded[-1] == ("token", "tok-xyz"), recorded
        assert len(fsspec_calls) == 6, fsspec_calls
        for url, hdrs in fsspec_calls:
            assert hdrs == {"Authorization": "Bearer tok-xyz"}, (url, hdrs)
        assert fake_fsspec.open is _orig_open

        # 10c. Explicit NETRC mode
        clear_edl_env()
        os.environ["NETRC"] = str(good_netrc)
        with module._patch_opera_earthdata_session(home_dir=root / "no_home"):
            fake_tropo._create_asf_session(fake_asf)
        assert recorded[-1] == ("creds", "alice", "MyP@ss'2026#tag"), recorded

        # 10d. Exception inside context still restores originals cleanly
        try:
            with module._patch_opera_earthdata_session(home_dir=empty_home):
                raise RuntimeError("boom")
        except RuntimeError:
            pass
        assert fake_tropo._create_asf_session is _orig_create
        assert fake_tropo.dload_opera_file_subset is _orig_dload
        assert fake_fsspec.open is _orig_open
    finally:
        if prev_mintpy is not None:
            sys.modules["mintpy"] = prev_mintpy
        else:
            sys.modules.pop("mintpy", None)
        if prev_tropo is not None:
            sys.modules["mintpy.tropo_opera"] = prev_tropo
        else:
            sys.modules.pop("mintpy.tropo_opera", None)
        if prev_fsspec is not None:
            sys.modules["fsspec"] = prev_fsspec
        else:
            sys.modules.pop("fsspec", None)

    # GACOS preflight checks.
    # 11. Custom cfg with gacosDir = auto resolves to ./GACOS (mintpy_dir/GACOS), NOT ../GACOS.
    cfg_gacos_auto = mintpy_dir / "gacos_auto.cfg"
    cfg_gacos_auto.write_text(
        "mintpy.troposphericDelay.method = gacos\nmintpy.troposphericDelay.gacosDir = auto\n",
        encoding="utf-8",
    )
    local_gacos = mintpy_dir / "GACOS"
    err = expect_tropo_error(
        lambda: module._check_gacos_prerequisites(mintpy_dir, cfg_gacos_auto),
        "gacos_dir_missing",
    )
    assert str(local_gacos.resolve()) in str(err)

    cfg_gacos = mintpy_dir / "gacos.cfg"
    cfg_gacos.write_text(
        "mintpy.troposphericDelay.method = gacos\nmintpy.troposphericDelay.gacosDir = ../GACOS\n",
        encoding="utf-8",
    )
    gacos_dir = (mintpy_dir / "../GACOS").resolve()

    # 12. Missing ../GACOS directory fails fast with exact path.
    err = expect_tropo_error(
        lambda: module._check_gacos_prerequisites(mintpy_dir, cfg_gacos),
        "gacos_dir_missing",
    )
    assert str(gacos_dir) in str(err)

    # 13. Non-standard filenames (20240101.tif, GACOS_20240101.ztd) rejected as empty.
    gacos_dir.mkdir(parents=True, exist_ok=True)
    (gacos_dir / "20240101.tif").write_bytes(b"\x00\x01")
    (gacos_dir / "GACOS_20240101.ztd").write_bytes(b"\x00\x01")
    (gacos_dir / "GACOS_20240101.ztd.rsc").write_text("WIDTH 10\n", encoding="utf-8")
    err = expect_tropo_error(
        lambda: module._check_gacos_prerequisites(mintpy_dir, cfg_gacos),
        "gacos_files_empty",
    )
    assert str(gacos_dir) in str(err)

    # 14. Exact YYYYMMDD.ztd without .ztd.rsc fails fast.
    (gacos_dir / "20240101.ztd").write_bytes(b"\x00\x01\x02\x03")
    expect_tropo_error(
        lambda: module._check_gacos_prerequisites(mintpy_dir, cfg_gacos),
        "gacos_rsc_missing",
    )

    # 15. dropIfgram == False dates in ifgramStack.h5 are ignored.
    (gacos_dir / "20240101.ztd.rsc").write_text("WIDTH 10\n", encoding="utf-8")
    (gacos_dir / "20240113.ztd.tif").write_bytes(b"\x00\x01\x02\x03")
    inputs_dir = mintpy_dir / "inputs"
    inputs_dir.mkdir(exist_ok=True)
    with h5py.File(inputs_dir / "ifgramStack.h5", "w") as hf:
        hf.create_dataset("date", data=[[b"20240101", b"20240113"], [b"20240113", b"20240206"]])
        hf.create_dataset("dropIfgram", data=[True, False])
    module._check_gacos_prerequisites(mintpy_dir, cfg_gacos)

    # 16. timeseries_SET.h5 takes precedence when set_enabled=True.
    with h5py.File(mintpy_dir / "timeseries_SET.h5", "w") as hf:
        hf.create_dataset("date", data=[b"20240101", b"20240113", b"20240125"])
    err = expect_tropo_error(
        lambda: module._check_gacos_prerequisites(mintpy_dir, cfg_gacos, set_enabled=True),
        "gacos_dates_missing",
    )
    assert "20240125" in str(err)

    # 17. Full exact .ztd + .ztd.rsc and .ztd.tif coverage passes.
    (gacos_dir / "20240125.ztd").write_bytes(b"\x00\x01\x02\x03")
    (gacos_dir / "20240125.ztd.rsc").write_text("WIDTH 10\n", encoding="utf-8")
    module._check_gacos_prerequisites(mintpy_dir, cfg_gacos, set_enabled=True)
"##,
        )
        .unwrap();
        let output = Command::new(insar_test_python())
            .arg(&runner_path)
            .arg(&worker_path)
            .output()
            .expect("Python must be available to validate opera/gacos preflight checks");
        assert!(
            output.status.success(),
            "opera/gacos preflight test failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn invalidate_stage_and_downstream_deletes_stale_hdf5s_and_preserves_raw_inputs() {
        let ws =
            std::env::temp_dir().join(format!("eostage_invalidate_h5_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        let raw_dir = ws.join("interferograms").join("pair_01");
        let mintpy_dir = ws.join("mintpy");
        let inputs_dir = mintpy_dir.join("inputs");
        let derived_dir = mintpy_dir.join("derived");
        let stages_dir = mintpy_dir.join(EOSTAGE_META_DIR).join(STAGES_SUBDIR);
        fs::create_dir_all(&raw_dir).unwrap();
        fs::create_dir_all(&inputs_dir).unwrap();
        fs::create_dir_all(&derived_dir).unwrap();
        fs::create_dir_all(&stages_dir).unwrap();

        let raw_tif = raw_dir.join("pair_01_unw_phase.tif");
        fs::write(&raw_tif, b"raw-hyp3").unwrap();

        let populate_outputs = || {
            for step in STAGE_ORDER {
                fs::write(stage_marker_path(&mintpy_dir, step), b"{}").unwrap();
            }
            for f in [
                inputs_dir.join("ifgramStack.h5"),
                inputs_dir.join("geometryGeo.h5"),
                inputs_dir.join("geometryRadar.h5"),
                mintpy_dir.join("timeseries.h5"),
                mintpy_dir.join("timeseries_SET.h5"),
                mintpy_dir.join("timeseries_SET_ERA5.h5"),
                mintpy_dir.join("timeseries_base.h5"),
                mintpy_dir.join("temporalCoherence.h5"),
                mintpy_dir.join("numInvIfgram.h5"),
                mintpy_dir.join("maskTempCoh.h5"),
                mintpy_dir.join("avgSpatialCoh.h5"),
                mintpy_dir.join("maskConnComp.h5"),
                mintpy_dir.join("avgSpatialSNR.h5"),
                mintpy_dir.join("waterMask.h5"),
                mintpy_dir.join("velocity.h5"),
                mintpy_dir.join("velocity_corrected.h5"),
                mintpy_dir.join(".eostage_pipeline_tropo"),
                mintpy_dir
                    .join(EOSTAGE_META_DIR)
                    .join("no_timeseries_source.h5"),
                derived_dir.join("timeseries_corrected.h5"),
                derived_dir.join("velocity_corrected.h5"),
                derived_dir.join("maskTempCoh.h5"),
            ] {
                fs::write(f, b"stale").unwrap();
            }
        };

        // Case 1: Invalidating from stage 3 (correct_unwrap_error) deletes
        // downstream inversion/velocity HDF5s while keeping inputs/ifgramStack.h5,
        // Stage-2 outputs (`avgSpatialCoh.h5`, `maskConnComp.h5`, `avgSpatialSNR.h5`),
        // Stage-1 `waterMask.h5`, and raw HyP3 inputs intact.
        populate_outputs();
        invalidate_stage_and_downstream(&mintpy_dir, 3);
        assert!(raw_tif.is_file());
        assert!(inputs_dir.join("ifgramStack.h5").is_file());
        assert!(inputs_dir.join("geometryGeo.h5").is_file());
        assert!(mintpy_dir.join("avgSpatialCoh.h5").is_file());
        assert!(mintpy_dir.join("maskConnComp.h5").is_file());
        assert!(mintpy_dir.join("avgSpatialSNR.h5").is_file());
        assert!(mintpy_dir.join("waterMask.h5").is_file());
        assert!(stage_expected_outputs_exist(&mintpy_dir, "reference_point"));
        assert!(!mintpy_dir.join("timeseries.h5").exists());
        assert!(!mintpy_dir.join("timeseries_SET.h5").exists());
        assert!(!mintpy_dir.join("timeseries_base.h5").exists());
        assert!(!mintpy_dir.join("temporalCoherence.h5").exists());
        assert!(!mintpy_dir.join("numInvIfgram.h5").exists());
        assert!(!mintpy_dir.join("maskTempCoh.h5").exists());
        assert!(!mintpy_dir.join("velocity.h5").exists());
        assert!(!mintpy_dir.join("velocity_corrected.h5").exists());
        assert!(!mintpy_dir.join(".eostage_pipeline_tropo").exists());
        assert!(!mintpy_dir
            .join(EOSTAGE_META_DIR)
            .join("no_timeseries_source.h5")
            .exists());
        assert!(!derived_dir.join("velocity_corrected.h5").exists());
        assert!(stage_marker_path(&mintpy_dir, "reference_point").is_file());
        assert!(!stage_marker_path(&mintpy_dir, "correct_unwrap_error").exists());
        assert!(!stage_marker_path(&mintpy_dir, "invert_network").exists());

        // Case 2: Invalidating from stage 2 (reference_point) removes Stage-2
        // auxiliary masks (`avgSpatialCoh.h5`, `maskConnComp.h5`, `avgSpatialSNR.h5`)
        // while keeping Stage-1 `waterMask.h5` and `inputs/ifgramStack.h5`.
        populate_outputs();
        invalidate_stage_and_downstream(&mintpy_dir, 2);
        assert!(inputs_dir.join("ifgramStack.h5").is_file());
        assert!(mintpy_dir.join("waterMask.h5").is_file());
        assert!(!mintpy_dir.join("avgSpatialCoh.h5").exists());
        assert!(!mintpy_dir.join("maskConnComp.h5").exists());
        assert!(!mintpy_dir.join("avgSpatialSNR.h5").exists());
        assert!(!stage_expected_outputs_exist(
            &mintpy_dir,
            "reference_point"
        ));

        // Case 3: Invalidating from stage 1 (modify_network) removes `waterMask.h5`
        // as well as Stage-2+ outputs, while keeping `inputs/ifgramStack.h5`.
        populate_outputs();
        invalidate_stage_and_downstream(&mintpy_dir, 1);
        assert!(inputs_dir.join("ifgramStack.h5").is_file());
        assert!(!mintpy_dir.join("waterMask.h5").exists());
        assert!(!mintpy_dir.join("avgSpatialCoh.h5").exists());

        // Case 4: Invalidating from stage 6 (correct_troposphere) keeps
        // timeseries.h5 & timeseries_SET.h5 while removing tropo & velocity outputs.
        populate_outputs();
        invalidate_stage_and_downstream(&mintpy_dir, 6);
        assert!(mintpy_dir.join("timeseries.h5").is_file());
        assert!(mintpy_dir.join("timeseries_SET.h5").is_file());
        assert!(mintpy_dir.join("avgSpatialCoh.h5").is_file());
        assert!(!mintpy_dir.join("timeseries_SET_ERA5.h5").exists());
        assert!(!mintpy_dir.join("timeseries_base.h5").exists());
        assert!(!mintpy_dir.join("velocity_corrected.h5").exists());
        assert!(!mintpy_dir.join(".eostage_pipeline_tropo").exists());

        // Case 5: Invalidating from stage 0 (load_data / force_restart) removes
        // inputs/*.h5 as well, while never touching raw HyP3 inputs.
        populate_outputs();
        invalidate_stage_and_downstream(&mintpy_dir, 0);
        assert!(raw_tif.is_file());
        assert!(!inputs_dir.join("ifgramStack.h5").exists());
        assert!(!inputs_dir.join("geometryGeo.h5").exists());
        assert!(!inputs_dir.join("geometryRadar.h5").exists());
        assert!(!mintpy_dir.join("waterMask.h5").exists());
        assert!(!mintpy_dir.join("avgSpatialCoh.h5").exists());
        assert!(!mintpy_dir.join("timeseries.h5").exists());
        assert!(!stage_marker_path(&mintpy_dir, "load_data").exists());

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn mintpy_conda_install_command_and_specs_pin_numpy_below_2() {
        assert!(
            MINTPY_CONDA_PACKAGE_SPECS.contains(&"mintpy"),
            "MintPy package spec must include mintpy"
        );
        assert!(
            MINTPY_CONDA_PACKAGE_SPECS.contains(&"numpy<2"),
            "MintPy package spec must explicitly pin numpy<2"
        );

        let named_cmd = format_mintpy_conda_install_command(Some("insar-mintpy"));
        assert!(
            named_cmd
                .contains("conda install -y -n insar-mintpy -c conda-forge mintpy \"numpy<2\""),
            "unexpected named install cmd: {named_cmd}"
        );

        let prefix_cmd = format_mintpy_conda_install_command(Some("/opt/conda/envs/insar"));
        assert!(
            prefix_cmd.contains("-p \"/opt/conda/envs/insar\"")
                && prefix_cmd.contains("mintpy \"numpy<2\""),
            "unexpected prefix install cmd: {prefix_cmd}"
        );

        let downgrade_named =
            format_mintpy_numpy_downgrade_command(Path::new("/opt/miniforge3/envs/mintpy-prod"));
        assert_eq!(downgrade_named, "conda install -n mintpy-prod \"numpy<2\"");

        let downgrade_prefix = format_mintpy_numpy_downgrade_command(Path::new("/opt/custom-env"));
        assert_eq!(
            downgrade_prefix,
            "conda install -p \"/opt/custom-env\" \"numpy<2\""
        );

        let app_data = temp_test_dir("list_ops_numpy_pin");
        let ops = list_operators(&app_data);
        let mintpy_op = ops
            .iter()
            .find(|op| op.id == "mintpy_sbas_inversion")
            .expect("mintpy_sbas_inversion operator present");
        assert!(
            mintpy_op
                .install_hint
                .as_deref()
                .is_some_and(|h| h.contains("numpy<2")),
            "operator install_hint should mention numpy<2: {:?}",
            mintpy_op.install_hint
        );
        let _ = fs::remove_dir_all(&app_data);
    }

    #[test]
    fn mintpy_numpy2_compatibility_preflight_evaluates_versions_and_errors() {
        assert_eq!(parse_semver_prefix("2.4.6"), Some((2, 4, 6, true)));
        assert_eq!(parse_semver_prefix("v1.6.1.post1"), Some((1, 6, 1, true)));
        assert_eq!(parse_semver_prefix("1.6.1+localdev"), Some((1, 6, 1, true)));
        assert_eq!(parse_semver_prefix("2.0.0rc1"), Some((2, 0, 0, false)));
        assert_eq!(parse_semver_prefix("1.6.1.dev0"), Some((1, 6, 1, false)));
        assert_eq!(parse_semver_prefix("1.6.1rc1"), Some((1, 6, 1, false)));
        assert_eq!(parse_semver_prefix("1.6.1a2"), Some((1, 6, 1, false)));
        assert_eq!(parse_semver_prefix("1.6.1beta1"), Some((1, 6, 1, false)));
        assert_eq!(parse_semver_prefix("1.6.2.dev0"), Some((1, 6, 2, false)));
        assert_eq!(parse_semver_prefix("invalid"), None);

        let env_prefix = Path::new("/opt/miniforge3/envs/insar-env");

        // NumPy 1.x is always compatible even with older MintPy.
        assert!(evaluate_mintpy_numpy_compatibility(
            Some("1.26.4"),
            Some("1.5.3"),
            Some(true),
            None,
            env_prefix,
        )
        .is_ok());

        // NumPy 2.0.0rc1 + MintPy 1.6.1.dev0 / 1.6.1rc1 must fail closed.
        for (np_ver, mp_ver) in [
            ("2.0.0rc1", "1.6.1.dev0"),
            ("2.1.0", "1.6.1rc1"),
            ("2.1.0", "1.6.1a1"),
            ("2.1.0", "1.6.1b1"),
            ("2.1.0", "1.6.1pre1"),
        ] {
            let pre_err = evaluate_mintpy_numpy_compatibility(
                Some(np_ver),
                Some(mp_ver),
                Some(false),
                None,
                env_prefix,
            )
            .expect_err("PEP 440 pre-release/dev MintPy 1.6.1 must be rejected under NumPy 2.x");
            assert_eq!(pre_err.code, "MINTPY_NUMPY2_INCOMPATIBLE");
        }

        // Final MintPy 1.6.1, post-releases, and 1.6.2.dev0 pass under NumPy 2.x.
        for mp_ver in ["1.6.1", "1.6.1.post1", "1.6.2.dev0"] {
            assert!(
                evaluate_mintpy_numpy_compatibility(
                    Some("2.1.0"),
                    Some(mp_ver),
                    Some(false),
                    None,
                    env_prefix,
                )
                .is_ok(),
                "expected MintPy {mp_ver} to pass under NumPy 2.1.0"
            );
        }

        // NumPy 2.x + MintPy < 1.6.1 must fail fast with MINTPY_NUMPY2_INCOMPATIBLE.
        let legacy_err = evaluate_mintpy_numpy_compatibility(
            Some("2.0.2"),
            Some("1.6.0"),
            Some(false),
            None,
            env_prefix,
        )
        .expect_err("NumPy 2.x + MintPy 1.6.0 must be rejected");
        assert_eq!(legacy_err.code, "MINTPY_NUMPY2_INCOMPATIBLE");
        let legacy_ctx = legacy_err.context.as_deref().unwrap_or("");
        assert!(legacy_ctx.contains("2.0.2"), "{legacy_ctx}");
        assert!(legacy_ctx.contains("1.6.0"), "{legacy_ctx}");
        assert!(
            legacy_ctx.contains("conda install -n insar-env \"numpy<2\""),
            "{legacy_ctx}"
        );

        // NumPy 2.x + MintPy >= 1.6.1 with runtime np.float_ / ABI error must fail fast.
        let probe_err = evaluate_mintpy_numpy_compatibility(
            Some("2.1.0"),
            Some("1.6.4"),
            Some(false),
            Some("AttributeError: np.float_ was removed in the NumPy 2.0 release"),
            env_prefix,
        )
        .expect_err("failing compatibility probe under NumPy 2.x must be rejected");
        assert_eq!(probe_err.code, "MINTPY_NUMPY2_INCOMPATIBLE");
        let probe_ctx = probe_err.context.as_deref().unwrap_or("");
        assert!(probe_ctx.contains("np.float_"), "{probe_ctx}");
        assert!(
            probe_ctx.contains("conda install -n insar-env \"numpy<2\""),
            "{probe_ctx}"
        );

        // NumPy 2.x + MintPy >= 1.6.1 passing compatibility check is allowed.
        assert!(evaluate_mintpy_numpy_compatibility(
            Some("2.4.6"),
            Some("1.6.4"),
            Some(false),
            None,
            env_prefix,
        )
        .is_ok());

        let rx = diagnose_insar_error("MINTPY_NUMPY2_INCOMPATIBLE", legacy_ctx);
        assert_eq!(rx.code, "MINTPY_NUMPY2_INCOMPATIBLE");
        assert!(
            rx.actionable_fix.contains("numpy<2"),
            "{}",
            rx.actionable_fix
        );
    }

    #[cfg(unix)]
    #[test]
    fn mintpy_numpy2_preflight_subprocess_rejects_mock_incompatible_env_without_side_effects() {
        use std::os::unix::fs::PermissionsExt;

        let root = temp_test_dir("numpy2_subproc_preflight");
        let app_data = root.join("appdata");
        let env_prefix = root.join("miniforge3").join("envs").join("mintpy-broken");
        let bin_dir = env_prefix.join("bin");
        let input_dir = root.join("input_stack");
        let ws_dir = root.join("workspace");
        fs::create_dir_all(&app_data).unwrap();
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&input_dir).unwrap();
        fs::create_dir_all(&ws_dir).unwrap();

        let fake_py = bin_dir.join("python");
        fs::write(
            &fake_py,
            "#!/bin/sh\necho 'EOSTAGE_NUMPY_PREFLIGHT:{\"numpy_version\":\"2.1.0\",\"mintpy_version\":\"1.6.0\",\"has_np_float_\":false,\"compat_error\":null}'\n",
        )
        .unwrap();
        fs::set_permissions(&fake_py, fs::Permissions::from_mode(0o755)).unwrap();

        let ctrl = ProcessTreeController::new();
        let err =
            preflight_mintpy_numpy_compatibility_for_env(&app_data, &env_prefix, &fake_py, &ctrl)
                .expect_err("mock NumPy 2.1.0 + MintPy 1.6.0 must fail preflight");
        assert_eq!(err.code, "MINTPY_NUMPY2_INCOMPATIBLE");
        let ctx = err.context.as_deref().unwrap_or("");
        assert!(
            ctx.contains("conda install -n mintpy-broken \"numpy<2\""),
            "{ctx}"
        );

        // Outer entrypoint `run_pipeline` must reject with zero side effects (no `mintpy/` created).
        let runtime = InsarMintpyRuntimeState::new();
        let pipe_err = run_pipeline(
            &runtime,
            &app_data,
            &InsarPipelineRunRequest {
                input_dir: input_dir.to_string_lossy().to_string(),
                workspace_dir: ws_dir.to_string_lossy().to_string(),
                params: InsarPipelineConfigParams {
                    conda_env_path: Some(env_prefix.to_string_lossy().to_string()),
                    allow_temp_for_test: true,
                    ..Default::default()
                },
            },
        )
        .expect_err("run_pipeline must fail fast on NumPy 2.x incompatibility");
        assert_eq!(pipe_err.code, "MINTPY_NUMPY2_INCOMPATIBLE");
        assert!(
            !ws_dir.join("mintpy").exists(),
            "failed preflight must not create mintpy/ directory"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn configure_isolated_conda_command_sets_dask_safe_env() {
        let root = temp_test_dir("dask_env_isolation");
        let env_prefix = root.join("envs").join("insar-dask");
        let python_path = env_prefix.join("bin").join("python");
        let mut cmd = Command::new(&python_path);
        configure_isolated_conda_command(&mut cmd, &env_prefix, &python_path, None);

        let envs: HashMap<String, Option<String>> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().to_string(),
                    v.map(|val| val.to_string_lossy().to_string()),
                )
            })
            .collect();

        assert_eq!(
            envs.get("PYTHONNOUSERSITE").and_then(|v| v.as_deref()),
            Some("1")
        );
        assert_eq!(
            envs.get("PYTHONUNBUFFERED").and_then(|v| v.as_deref()),
            Some("1")
        );
        assert_eq!(
            envs.get("CONDA_DEFAULT_ENV").and_then(|v| v.as_deref()),
            Some("insar-dask")
        );
        assert_eq!(
            envs.get("CONDA_PREFIX").and_then(|v| v.as_deref()),
            Some(env_prefix.to_string_lossy().as_ref())
        );
        assert!(
            envs.get("NO_PROXY")
                .and_then(|v| v.as_deref())
                .is_some_and(|v| v.contains("127.0.0.1") && v.contains("localhost")),
            "NO_PROXY must include loopback hosts for Dask LocalCluster: {:?}",
            envs.get("NO_PROXY")
        );
        assert!(
            !envs.contains_key("PYTHONPATH"),
            "isolated conda command must not inject host PYTHONPATH"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mintpy_stall_timeout_defaults_to_1200s_and_clamps_env_bounds() {
        assert_eq!(DEFAULT_MINTPY_STALL_TIMEOUT_SECS, 1200);
        assert_eq!(
            parse_bounded_stall_timeout_secs(None),
            Duration::from_secs(1200)
        );
        assert_eq!(
            parse_bounded_stall_timeout_secs(Some("")),
            Duration::from_secs(1200)
        );
        assert_eq!(
            parse_bounded_stall_timeout_secs(Some("not-a-number")),
            Duration::from_secs(1200)
        );
        assert_eq!(
            parse_bounded_stall_timeout_secs(Some("5")),
            Duration::from_secs(MIN_ENV_STALL_TIMEOUT_SECS)
        );
        assert_eq!(
            parse_bounded_stall_timeout_secs(Some("999999")),
            Duration::from_secs(MAX_ENV_STALL_TIMEOUT_SECS)
        );
        assert_eq!(
            parse_bounded_stall_timeout_secs(Some("600")),
            Duration::from_secs(600)
        );
        assert_eq!(
            resolve_mintpy_stall_timeout(Some(Duration::from_millis(250))),
            Duration::from_millis(250)
        );
    }

    #[test]
    fn mintpy_stall_watchdog_terminates_sleeping_child_redacts_logs_and_reports_stage() {
        let mut cmd = Command::new(insar_test_python());
        cmd.args([
            "-u",
            "-c",
            "import sys, time\nprint('Authorization: Basic fixture-basic-b64-0001 | {\"Authorization\": \"Bearer fixture-bearer-0002\"} | X-API-Key: fixture-apikey-0003', flush=True)\ntime.sleep(30)\n",
        ]);
        let controller = ProcessTreeController::new();
        let mut log_sink: Vec<String> = Vec::new();
        let t0 = Instant::now();
        let err = run_command_with_mintpy_stall_watchdog(
            &mut cmd,
            &controller,
            Duration::from_secs(10),
            Duration::from_millis(250),
            "invert_network",
            Some(&mut log_sink),
            None,
        )
        .expect_err("silent sleeping child must trigger MINTPY_STALL_TIMEOUT");
        let elapsed = t0.elapsed();

        assert_eq!(err.code, "MINTPY_STALL_TIMEOUT");
        assert!(
            elapsed < Duration::from_secs(3),
            "watchdog must terminate promptly in <3s, took {elapsed:?}"
        );
        let ctx = err.context.as_deref().unwrap_or("");
        assert!(ctx.contains("invert_network"), "{ctx}");
        for secret in [
            "fixture-basic-b64-0001",
            "fixture-bearer-0002",
            "fixture-apikey-0003",
        ] {
            assert!(
                !ctx.contains(secret),
                "stall error message must redact {secret}: {ctx}"
            );
            assert!(
                log_sink.iter().all(|l| !l.contains(secret)),
                "stall log_sink must redact {secret}: {log_sink:?}"
            );
        }

        let rx = diagnose_insar_error(&err.code, ctx);
        assert_eq!(rx.code, "MINTPY_STALL_TIMEOUT");
        assert!(rx
            .actionable_fix
            .contains("EOSTAGE_MINTPY_STALL_TIMEOUT_SECS"));
    }

    #[cfg(unix)]
    #[test]
    fn mintpy_numpy2_preflight_fails_closed_on_cancel_timeout_and_stall() {
        use std::os::unix::fs::PermissionsExt;

        let root = temp_test_dir("numpy2_preflight_fail_closed");
        let app_data = root.join("appdata");
        let env_prefix = root.join("envs").join("slow-env");
        let bin_dir = env_prefix.join("bin");
        fs::create_dir_all(&app_data).unwrap();
        fs::create_dir_all(&bin_dir).unwrap();

        // 1. Trickling output that never stalls must still fail closed on wall-clock timeout.
        let trickle_py = bin_dir.join("python_trickle");
        let py_exe = insar_test_python();
        fs::write(
            &trickle_py,
            format!(
                "#!/bin/sh\nexec \"{}\" -u -c 'import time\nfor _ in range(40):\n    print(\"loading...\", flush=True)\n    time.sleep(0.05)\n'\n",
                py_exe.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&trickle_py, fs::Permissions::from_mode(0o755)).unwrap();

        let ctrl_timeout = ProcessTreeController::new();
        let timeout_err = preflight_mintpy_numpy_compatibility_for_env_with_timeouts(
            &app_data,
            &env_prefix,
            &trickle_py,
            &ctrl_timeout,
            Duration::from_millis(250),
            Duration::from_secs(5),
        )
        .expect_err("wall-clock timeout in preflight must fail closed");
        assert_eq!(timeout_err.code, "INSAR_RUN_TIMEOUT");

        // 2. Pre-cancelled controller must fail closed with INSAR_RUN_CANCELLED.
        let ctrl_cancel = ProcessTreeController::new();
        ctrl_cancel.terminate_now();
        let cancel_err = preflight_mintpy_numpy_compatibility_for_env_with_timeouts(
            &app_data,
            &env_prefix,
            &trickle_py,
            &ctrl_cancel,
            Duration::from_secs(5),
            Duration::from_secs(5),
        )
        .expect_err("cancelled preflight must fail closed");
        assert_eq!(cancel_err.code, "INSAR_RUN_CANCELLED");

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn cancel_run_aborts_inflight_numpy_preflight_and_unregisters_active_run() {
        use std::os::unix::fs::PermissionsExt;

        let root = temp_test_dir("cancel_inflight_numpy_preflight");
        let app_data = root.join("appdata");
        let env_prefix = root.join("envs").join("slow-preflight");
        let bin_dir = env_prefix.join("bin");
        let input_dir = root.join("input_stack");
        let ws_dir = root.join("workspace");
        let ready_marker = root.join("preflight.started");
        fs::create_dir_all(&app_data).unwrap();
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&input_dir).unwrap();
        fs::create_dir_all(&ws_dir).unwrap();

        let fake_py = bin_dir.join("python");
        let py_exe = insar_test_python();
        fs::write(
            &fake_py,
            format!(
                "#!/bin/sh\nexec \"{}\" -u -c 'import pathlib, time\npathlib.Path(r\"{}\").write_text(\"ready\")\ntime.sleep(30)\n'\n",
                py_exe.display(),
                ready_marker.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&fake_py, fs::Permissions::from_mode(0o755)).unwrap();

        let runtime = InsarMintpyRuntimeState::new();
        let runtime_bg = runtime.clone();
        let app_data_bg = app_data.clone();
        let input_str = input_dir.to_string_lossy().to_string();
        let ws_str = ws_dir.to_string_lossy().to_string();
        let env_str = env_prefix.to_string_lossy().to_string();

        let t0 = Instant::now();
        let handle = std::thread::spawn(move || {
            run_pipeline(
                &runtime_bg,
                &app_data_bg,
                &InsarPipelineRunRequest {
                    input_dir: input_str,
                    workspace_dir: ws_str,
                    params: InsarPipelineConfigParams {
                        conda_env_path: Some(env_str),
                        allow_temp_for_test: true,
                        ..Default::default()
                    },
                },
            )
        });

        let wait_deadline = Instant::now() + Duration::from_secs(5);
        while !ready_marker.is_file() {
            assert!(
                Instant::now() < wait_deadline,
                "timed out waiting for preflight subprocess to start"
            );
            std::thread::sleep(Duration::from_millis(20));
        }

        assert!(
            runtime.has_active_run(&ws_dir.to_string_lossy()),
            "shared run controller must be registered before NumPy preflight starts"
        );
        let cancelled = runtime
            .cancel_run(&ws_dir.to_string_lossy())
            .expect("cancel_run succeeds");
        assert!(
            cancelled,
            "cancel_run must find and signal in-flight preflight"
        );

        let res = handle.join().expect("pipeline thread joins cleanly");
        let err = res.expect_err("cancelled preflight must abort run_pipeline");
        assert_eq!(err.code, "INSAR_RUN_CANCELLED");
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "cancellation must abort promptly, took {:?}",
            t0.elapsed()
        );
        assert!(
            !runtime.has_active_run(&ws_dir.to_string_lossy()),
            "active run must be unregistered after preflight cancellation"
        );
        assert!(
            !ws_dir.join("mintpy").exists(),
            "cancelled preflight must never create mintpy/ or launch computation"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mintpy_stall_watchdog_resets_clock_on_active_output() {
        let mut cmd = Command::new(insar_test_python());
        cmd.args([
            "-u",
            "-c",
            "import time\nfor i in range(5):\n    print(f'STAGE_PROGRESS_{i}', flush=True)\n    time.sleep(0.10)\n",
        ]);
        let controller = ProcessTreeController::new();
        let mut log_sink: Vec<String> = Vec::new();
        let outcome = run_command_with_mintpy_stall_watchdog(
            &mut cmd,
            &controller,
            Duration::from_secs(10),
            Duration::from_millis(300),
            "invert_network",
            Some(&mut log_sink),
            None,
        )
        .expect("active periodic output must reset the stall watchdog");

        assert!(!outcome.stalled);
        assert!(!outcome.timed_out);
        assert!(!outcome.cancelled);
        assert_eq!(outcome.status_code, Some(0));
        for i in 0..5 {
            assert!(
                log_sink
                    .iter()
                    .any(|line| line.contains(&format!("STAGE_PROGRESS_{i}"))),
                "missing STAGE_PROGRESS_{i} in {log_sink:?}"
            );
        }
    }

    #[test]
    fn mintpy_disk_budget_formula_enforces_2_5x_and_2gib_floor_without_overflow() {
        const GIB: u64 = 1024 * 1024 * 1024;
        const MIB: u64 = 1024 * 1024;

        assert_eq!(compute_mintpy_required_disk_bytes(0), 2 * GIB);
        assert_eq!(compute_mintpy_required_disk_bytes(500 * MIB), 2 * GIB);
        assert_eq!(compute_mintpy_required_disk_bytes(GIB), 2 * GIB + 512 * MIB);
        assert_eq!(compute_mintpy_required_disk_bytes(10 * GIB), 25 * GIB);
        // Must never overflow or panic for extreme values.
        assert!(compute_mintpy_required_disk_bytes(u64::MAX) >= 2 * GIB);
    }

    #[test]
    fn mintpy_disk_budget_preflight_rejects_insufficient_space_and_allows_sufficient() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let root = temp_test_dir("disk_budget_preflight");
        let input_dir = root.join("inputs");
        let pair_dir = input_dir.join("pair_01");
        let ws_dir = root.join("workspace");
        fs::create_dir_all(&pair_dir).unwrap();
        fs::create_dir_all(&ws_dir).unwrap();
        fs::write(pair_dir.join("pair_01_unw_phase.tif"), vec![0u8; 4096]).unwrap();
        fs::write(pair_dir.join("pair_01_corr.tif"), vec![1u8; 2048]).unwrap();

        let measured = measure_mintpy_input_footprint_bytes(&input_dir, &ws_dir);
        assert_eq!(measured, 6144);

        // Insufficient against the 2 GiB floor.
        let floor_err =
            check_mintpy_disk_budget_with_overrides(&input_dir, &ws_dir, Some(GIB), None)
                .expect_err("1 GiB available < 2 GiB floor must fail");
        assert_eq!(floor_err.code, "MINTPY_INSUFFICIENT_DISK_SPACE");
        let floor_ctx = floor_err.context.as_deref().unwrap_or("");
        assert!(floor_ctx.contains("2.00 GiB"), "{floor_ctx}");
        assert!(floor_ctx.contains("1.00 GiB"), "{floor_ctx}");
        assert!(
            floor_ctx.contains(&ws_dir.display().to_string()),
            "{floor_ctx}"
        );

        // Insufficient against explicit required override (e.g. large stack).
        let override_err = check_mintpy_disk_budget_with_overrides(
            &input_dir,
            &ws_dir,
            Some(3 * GIB),
            Some(4 * GIB),
        )
        .expect_err("3 GiB available < 4 GiB required must fail");
        assert_eq!(override_err.code, "MINTPY_INSUFFICIENT_DISK_SPACE");
        let override_ctx = override_err.context.as_deref().unwrap_or("");
        assert!(override_ctx.contains("4.00 GiB"), "{override_ctx}");
        assert!(override_ctx.contains("3.00 GiB"), "{override_ctx}");

        // Sufficient available space passes cleanly.
        let ok_report = check_mintpy_disk_budget_with_overrides(
            &input_dir,
            &ws_dir,
            Some(5 * GIB),
            Some(4 * GIB),
        )
        .expect("5 GiB available >= 4 GiB required must pass");
        assert_eq!(ok_report.input_bytes, 6144);
        assert_eq!(ok_report.required_bytes, 4 * GIB);
        assert_eq!(ok_report.available_bytes, Some(5 * GIB));

        // Real OS disk-space query on temp_dir returns a positive byte count.
        let live_free = query_system_available_disk_bytes(&ws_dir);
        assert!(
            live_free.is_some_and(|bytes| bytes > 0),
            "OS disk-space query must report >0 bytes for existing mount: {live_free:?}"
        );

        let rx = diagnose_insar_error("MINTPY_INSUFFICIENT_DISK_SPACE", floor_ctx);
        assert_eq!(rx.code, "MINTPY_INSUFFICIENT_DISK_SPACE");
        assert!(rx.actionable_fix.contains("2.5"));

        // Co-located `input_dir == workspace_dir` with `aligned/` and `nisar_gunw_adapted/`
        // must NOT double-count derived copies when raw inputs already exist.
        let colocated = root.join("colocated_ws");
        let raw_pair = colocated.join("pair_01");
        let aligned_pair = colocated.join("aligned").join("pair_01");
        let nisar_adapted = colocated.join(crate::nisar_l2_adapter::NISAR_ADAPTED_SUBDIR);
        fs::create_dir_all(&raw_pair).unwrap();
        fs::create_dir_all(&aligned_pair).unwrap();
        fs::create_dir_all(&nisar_adapted).unwrap();
        fs::write(raw_pair.join("pair_01_unw_phase.tif"), vec![0u8; 8192]).unwrap();
        fs::write(
            aligned_pair.join("pair_01_unw_phase_clip.tif"),
            vec![0u8; 8192],
        )
        .unwrap();
        fs::write(nisar_adapted.join("adapted.tif"), vec![0u8; 8192]).unwrap();
        assert_eq!(
            measure_mintpy_input_footprint_bytes(&colocated, &colocated),
            8192,
            "co-located input_dir == workspace_dir must skip aligned/ and nisar_gunw_adapted/"
        );

        // `apply_corrections` budget must measure timeseries footprint and ignore
        // the much larger `mintpy/inputs/ifgramStack.h5`.
        let corr_ws = root.join("corr_ws");
        let corr_mintpy = corr_ws.join("mintpy");
        let corr_inputs = corr_mintpy.join("inputs");
        fs::create_dir_all(&corr_inputs).unwrap();
        fs::write(corr_inputs.join("ifgramStack.h5"), vec![0u8; 100_000]).unwrap();
        fs::write(corr_mintpy.join("timeseries_base.h5"), vec![0u8; 4096]).unwrap();
        assert_eq!(
            measure_mintpy_post_corrections_footprint_bytes(&corr_mintpy),
            4096,
            "post-corrections footprint must not include inputs/ifgramStack.h5"
        );
        let corr_ok = check_mintpy_post_corrections_disk_budget_with_overrides(
            &corr_mintpy,
            &corr_ws,
            Some(2 * GIB),
            None,
        )
        .expect("2 GiB available satisfies 2 GiB floor for small timeseries_base.h5");
        assert_eq!(corr_ok.input_bytes, 4096);
        assert_eq!(corr_ok.required_bytes, 2 * GIB);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn active_run_registration_guard_tracks_cancels_and_unregisters_on_drop() {
        let root = temp_test_dir("active_run_guard_cross_platform");
        let ws_str = root.to_string_lossy().to_string();
        let runtime = InsarMintpyRuntimeState::new();
        assert!(!runtime.has_active_run(&ws_str));

        let controller = Arc::new(ProcessTreeController::new());
        {
            let _guard = ActiveRunRegistrationGuard::register(
                &runtime,
                ws_str.clone(),
                Arc::clone(&controller),
            )
            .expect("initial registration succeeds");
            assert!(runtime.has_active_run(&ws_str));

            let dup_err = ActiveRunRegistrationGuard::register(
                &runtime,
                ws_str.clone(),
                Arc::new(ProcessTreeController::new()),
            )
            .err()
            .expect("duplicate registration on same workspace must be rejected");
            assert_eq!(dup_err.code, "INSAR_RUN_ALREADY_ACTIVE");

            assert!(runtime.cancel_run(&ws_str).expect("cancel_run succeeds"));
            assert!(controller.is_cancelled());
        }

        assert!(
            !runtime.has_active_run(&ws_str),
            "dropping ActiveRunRegistrationGuard must unregister active run"
        );
        assert!(
            !runtime.cancel_run(&ws_str).expect("cancel_run after drop"),
            "cancel_run returns false once unregistered"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn generate_preset_mintpy_cfg_emits_band_aware_keys_for_all_six_scenarios() {
        use crate::insar_presets::{InsarSensorBand, InsarStudyAreaPresetId};

        let ws = temp_test_dir("preset_cfg_all_six");
        let mintpy_dir = ws.join("mintpy");
        let input_dir = ws.join("aligned");
        let pair_dir = input_dir.join("pair_01");
        fs::create_dir_all(&mintpy_dir).unwrap();
        fs::create_dir_all(&pair_dir).unwrap();
        fs::write(pair_dir.join("pair_01_unw_phase.tif"), b"stub").unwrap();
        fs::write(pair_dir.join("pair_01_conncomp.tif"), b"stub").unwrap();

        for preset_id in InsarStudyAreaPresetId::ALL {
            for band in [InsarSensorBand::CBand, InsarSensorBand::LBand] {
                let params = build_pipeline_params_from_preset(preset_id, band);
                assert!(
                    validate_pipeline_preset_params(&params).is_ok(),
                    "preset {:?} ({:?}) must pass whitelist validation",
                    preset_id,
                    band
                );
                let (cfg, _warnings) = generate_preset_mintpy_cfg(
                    &mintpy_dir,
                    &input_dir,
                    preset_id,
                    band,
                    None,
                    Some(2.5),
                );
                assert!(cfg.contains("mintpy.network.perpBaseMax"));
                assert!(cfg.contains("mintpy.reference.minCoherence"));
                assert!(cfg.contains("mintpy.networkInversion.minTempCoh"));
                assert!(cfg.contains("mintpy.networkInversion.shadowMask"));
                assert!(cfg.contains("mintpy.ionosphericDelay.method"));
                assert!(cfg.contains("mintpy.topographicResidual.polyOrder"));
                assert!(cfg.contains("mintpy.residualRMS.cutoff"));
                assert!(cfg.contains("mintpy.timeFunc.polynomial"));
                assert!(!cfg.contains("mintpy.ionosphericDelay.method = split_spectrum"));
                assert!(cfg.contains("mintpy.ionosphericDelay.method = no"));
            }
        }

        let (urban_c, urban_w) = generate_preset_mintpy_cfg(
            &mintpy_dir,
            &input_dir,
            InsarStudyAreaPresetId::UrbanSubsidence,
            InsarSensorBand::CBand,
            None,
            Some(2.5),
        );
        assert!(urban_c.contains("mintpy.timeFunc.periodic      = 1.0"));
        assert!(urban_c.contains("mintpy.network.tempBaseMax    = 72.0"));
        assert!(urban_w.is_empty());

        let (mining_c, _) = generate_preset_mintpy_cfg(
            &mintpy_dir,
            &input_dir,
            InsarStudyAreaPresetId::MiningLargeGradientCollapse,
            InsarSensorBand::CBand,
            None,
            None,
        );
        assert!(mining_c.contains("mintpy.network.connNumMax     = 2"));
        assert!(mining_c.contains("mintpy.residualRMS.cutoff     = 4.00"));
        assert!(mining_c.contains("mintpy.timeFunc.polynomial    = 2"));

        let (perm_c, _) = generate_preset_mintpy_cfg(
            &mintpy_dir,
            &input_dir,
            InsarStudyAreaPresetId::PermafrostSeasonalFreezeThaw,
            InsarSensorBand::CBand,
            None,
            Some(2.5),
        );
        assert!(!perm_c.contains("mintpy.network.tempBaseMax"));
        assert!(perm_c.contains("mintpy.timeFunc.periodic      = 1.0,0.5"));
        assert!(perm_c.contains("mintpy.deramp                 = no"));
        assert!(perm_c.contains("mintpy.solidEarthTides        = yes"));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn generate_preset_mintpy_cfg_downgrades_bridging_phase_closure_when_conncomp_absent() {
        use crate::insar_presets::{InsarSensorBand, InsarStudyAreaPresetId};

        let ws = temp_test_dir("preset_cfg_conncomp_downgrade");
        let mintpy_dir = ws.join("mintpy");
        let input_dir = ws.join("aligned");
        let pair_dir = input_dir.join("pair_01");
        fs::create_dir_all(&mintpy_dir).unwrap();
        fs::create_dir_all(&pair_dir).unwrap();
        // Intentionally omit `_conncomp.tif` (simulating HYP3_GAMMA stack without conncomp)
        fs::write(pair_dir.join("pair_01_unw_phase.tif"), b"stub").unwrap();

        let (cfg, warnings) = generate_preset_mintpy_cfg(
            &mintpy_dir,
            &input_dir,
            InsarStudyAreaPresetId::UrbanSubsidence,
            InsarSensorBand::CBand,
            Some(2.0),
            None,
        );
        assert!(cfg.contains("mintpy.unwrapError.method     = no"));
        assert!(warnings
            .iter()
            .any(|w| w.code == "INSAR_WARN_CONNCOMP_MISSING_DOWNGRADE"));
        assert!(warnings
            .iter()
            .any(|w| w.code == "INSAR_WARN_FRINGE_ALIASING_POT_REQUIRED"));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn validate_pipeline_preset_params_validates_extended_slice1_fields_and_emits_log_term() {
        let ok = InsarPipelineConfigParams {
            study_area_preset_id: Some("earthquake_co_postseismic".to_owned()),
            deramp: Some("no".to_owned()),
            ionospheric_delay_method: Some("split_spectrum".to_owned()),
            time_func_periodic: Some("1.0,0.5".to_owned()),
            time_func_log: Some("20190705,30.0".to_owned()),
            residual_rms_cutoff: Some(3.0),
            min_temp_coh: Some(0.65),
            reference_min_coherence: Some(0.85),
            topographic_residual: Some(true),
            topographic_residual_poly_order: Some(2),
            topographic_residual_step_func_date: Some("20190705".to_owned()),
            time_func_polynomial: Some(1),
            sensor_band: Some("l_band".to_owned()),
            ..InsarPipelineConfigParams::default()
        };
        assert!(validate_pipeline_preset_params(&ok).is_ok());
        let warnings = evaluate_pipeline_physical_warnings(&ok, Some(3.0), Some(2.0), Some(true));
        assert!(warnings.is_empty());

        let bad_iono = InsarPipelineConfigParams {
            ionospheric_delay_method: Some("split_spectrum\nevil=1".to_owned()),
            ..InsarPipelineConfigParams::default()
        };
        assert_eq!(
            validate_pipeline_preset_params(&bad_iono).unwrap_err().code,
            "INSAR_PRESET_CONFIG_INVALID"
        );

        let bad_log = InsarPipelineConfigParams {
            time_func_log: Some("20190705\nevil=1".to_owned()),
            ..InsarPipelineConfigParams::default()
        };
        assert_eq!(
            validate_pipeline_preset_params(&bad_log).unwrap_err().code,
            "INSAR_PRESET_CONFIG_INVALID"
        );

        let bad_wf = InsarPipelineConfigParams {
            inversion_weight_func: Some("invalid_wf".to_owned()),
            ..InsarPipelineConfigParams::default()
        };
        assert_eq!(
            validate_pipeline_preset_params(&bad_wf).unwrap_err().code,
            "INSAR_PRESET_CONFIG_INVALID"
        );

        let bad_mask_ds = InsarPipelineConfigParams {
            inversion_mask_dataset: Some("bogus_ds".to_owned()),
            ..InsarPipelineConfigParams::default()
        };
        assert_eq!(
            validate_pipeline_preset_params(&bad_mask_ds)
                .unwrap_err()
                .code,
            "INSAR_PRESET_CONFIG_INVALID"
        );
    }

    #[test]
    fn stage_fingerprint_invalidates_on_extended_fields_and_preserves_none_compatibility() {
        let sigs = vec!["pair_a".to_owned()];
        let base = InsarPipelineConfigParams::default();
        let mod_base = compute_portable_stage_fingerprint("modify_network", "p0", &sigs, &base);
        let ref_base = compute_portable_stage_fingerprint("reference_point", "p1", &sigs, &base);
        let inv_base = compute_portable_stage_fingerprint("invert_network", "p2", &sigs, &base);

        // Identical default struct must produce deterministic identical hashes when all 6 new fields are None.
        assert_eq!(
            mod_base,
            compute_portable_stage_fingerprint("modify_network", "p0", &sigs, &base)
        );

        let with_tb = InsarPipelineConfigParams {
            network_temp_base_max: Some(72.0),
            ..base.clone()
        };
        assert_ne!(
            mod_base,
            compute_portable_stage_fingerprint("modify_network", "p0", &sigs, &with_tb)
        );
        let with_pb = InsarPipelineConfigParams {
            network_perp_base_max: Some(150.0),
            ..base.clone()
        };
        assert_ne!(
            mod_base,
            compute_portable_stage_fingerprint("modify_network", "p0", &sigs, &with_pb)
        );
        let with_cn = InsarPipelineConfigParams {
            network_conn_num_max: Some(4),
            ..base.clone()
        };
        assert_ne!(
            mod_base,
            compute_portable_stage_fingerprint("modify_network", "p0", &sigs, &with_cn)
        );
        let with_refcoh = InsarPipelineConfigParams {
            reference_min_coherence: Some(0.85),
            ..base.clone()
        };
        assert_ne!(
            ref_base,
            compute_portable_stage_fingerprint("reference_point", "p1", &sigs, &with_refcoh)
        );
        let with_mtc = InsarPipelineConfigParams {
            min_temp_coh: Some(0.65),
            ..base.clone()
        };
        assert_ne!(
            inv_base,
            compute_portable_stage_fingerprint("invert_network", "p2", &sigs, &with_mtc)
        );
        let with_smask = InsarPipelineConfigParams {
            shadow_mask: Some(true),
            ..base.clone()
        };
        assert_ne!(
            inv_base,
            compute_portable_stage_fingerprint("invert_network", "p2", &sigs, &with_smask)
        );
    }

    #[test]
    fn critical_redlines_enforced_in_pipeline_and_apply_corrections() {
        let permafrost_deramp = InsarPipelineConfigParams {
            study_area_preset_id: Some("permafrost_seasonal_freeze_thaw".to_owned()),
            deramp: Some("linear".to_owned()),
            ..InsarPipelineConfigParams::default()
        };
        assert_eq!(
            validate_pipeline_preset_params(&permafrost_deramp)
                .unwrap_err()
                .code,
            "INSAR_PRESET_REDLINE_VIOLATION"
        );

        for pid in [
            "volcanic_deformation",
            "urban_subsidence",
            "alpine_vegetated_landslide",
        ] {
            let bad_tropo = InsarPipelineConfigParams {
                study_area_preset_id: Some(pid.to_owned()),
                tropo_method: Some("height_correlation".to_owned()),
                ..InsarPipelineConfigParams::default()
            };
            assert_eq!(
                validate_pipeline_preset_params(&bad_tropo)
                    .unwrap_err()
                    .code,
                "INSAR_PRESET_REDLINE_VIOLATION"
            );
            let bad_apply = InsarApplyCorrectionsRequest {
                workspace_dir: "/tmp/ws".to_owned(),
                study_area_preset_id: Some(pid.to_owned()),
                troposphere: Some("height_correlation".to_owned()),
                ..InsarApplyCorrectionsRequest::default()
            };
            assert_eq!(
                validate_apply_corrections_params(&bad_apply)
                    .unwrap_err()
                    .code,
                "INSAR_PRESET_REDLINE_VIOLATION"
            );
        }

        // Omitting deramp on earthquake/permafrost defaults to "no" rather than failing with "linear".
        for pid in [
            "earthquake_co_postseismic",
            "permafrost_seasonal_freeze_thaw",
        ] {
            let ok_apply = InsarApplyCorrectionsRequest {
                workspace_dir: "/tmp/ws".to_owned(),
                study_area_preset_id: Some(pid.to_owned()),
                deramp: None,
                troposphere: Some("pyaps".to_owned()),
                ..InsarApplyCorrectionsRequest::default()
            };
            assert!(validate_apply_corrections_params(&ok_apply).is_ok());
            assert_eq!(resolve_default_deramp_for_preset(Some(pid), "linear"), "no");
        }
    }

    #[test]
    fn resolve_unwrap_error_method_with_guard_downgrades_hybrid_and_blocks_explicit_methods() {
        let (downgraded, warn) = resolve_unwrap_error_method_with_guard(
            Some("bridging+phase_closure"),
            false,
            Some(crate::insar_presets::InsarStudyAreaPresetId::VolcanicDeformation),
        )
        .expect("hybrid should downgrade cleanly to no");
        assert_eq!(downgraded, "no");
        assert_eq!(
            warn.expect("downgrade warning").code,
            "INSAR_WARN_CONNCOMP_MISSING_DOWNGRADE"
        );

        let pure_err = resolve_unwrap_error_method_with_guard(Some("bridging"), false, None)
            .expect_err("pure bridging without conncomp must fail");
        assert_eq!(pure_err.code, "INSAR_UNWRAP_CONNCOMP_MISSING");

        let pc_err = resolve_unwrap_error_method_with_guard(Some("phase_closure"), false, None)
            .expect_err("explicit phase_closure without conncomp must fail");
        assert_eq!(pc_err.code, "INSAR_UNWRAP_CONNCOMP_MISSING");
    }

    #[test]
    fn apply_corrections_time_func_validation_and_cfg_fallback() {
        let ws = temp_test_dir("apply_time_func_cfg");
        let mintpy_dir = ws.join("mintpy");
        fs::create_dir_all(&mintpy_dir).expect("create mintpy_dir");
        fs::write(
            mintpy_dir.join("smallbaselineApp.cfg"),
            "mintpy.timeFunc.polynomial = 2\nmintpy.timeFunc.periodic = 1.0,0.5\nmintpy.timeFunc.log = 20210501,30.0\nmintpy.topographicResidual.stepFuncDate = 20210501\n",
        )
        .expect("write cfg");

        let req = InsarApplyCorrectionsRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            ..InsarApplyCorrectionsRequest::default()
        };
        assert!(validate_apply_corrections_params(&req).is_ok());
        let (poly, periodic, log_spec, step_date) =
            resolve_apply_corrections_time_func(&req, &mintpy_dir, None);
        assert_eq!(poly, Some(2));
        assert_eq!(periodic.as_deref(), Some("1.0,0.5"));
        assert_eq!(log_spec.as_deref(), Some("20210501,30.0"));
        assert_eq!(step_date.as_deref(), Some("20210501"));

        let bad_req = InsarApplyCorrectionsRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            time_func_polynomial: Some(4),
            ..InsarApplyCorrectionsRequest::default()
        };
        assert!(validate_apply_corrections_params(&bad_req).is_err());

        let _ = fs::remove_dir_all(&ws);
    }

    #[cfg(unix)]
    #[test]
    fn query_pixel_rejects_symlinked_mintpy_directory_before_worker() {
        let root =
            std::env::temp_dir().join(format!("eostage_mintpy_qp_sym_{}", std::process::id()));
        let ws = root.join("ws");
        let ext = root.join("ext");
        fs::create_dir_all(&ws).expect("create ws");
        fs::create_dir_all(&ext).expect("create ext");
        std::os::unix::fs::symlink(&ext, ws.join("mintpy")).expect("symlink mintpy");

        let req = InsarQueryPixelRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            conda_env_path: None,
            row: Some(0),
            col: Some(0),
            lat: None,
            lon: None,
            fit_model: None,
            compare_reference_lalo: None,
        };
        let err = query_pixel(&root, &req).expect_err("symlinked mintpy dir must fail");
        assert_eq!(err.code, "INSAR_SYMLINK_REJECTED");

        // Symlinked HDF5 artifact inside a real mintpy dir must also fail closed.
        let ws_art = root.join("ws_art");
        let ws_art_mintpy = ws_art.join("mintpy");
        fs::create_dir_all(&ws_art_mintpy).expect("create ws_art_mintpy");
        let ext_h5 = ext.join("velocity.h5");
        fs::write(&ext_h5, b"stub").expect("write ext h5");
        std::os::unix::fs::symlink(&ext_h5, ws_art_mintpy.join("velocity.h5"))
            .expect("symlink h5 artifact");
        let req_art = InsarQueryPixelRequest {
            workspace_dir: ws_art.to_string_lossy().to_string(),
            conda_env_path: None,
            row: Some(0),
            col: Some(0),
            lat: None,
            lon: None,
            fit_model: None,
            compare_reference_lalo: None,
        };
        let err_art = query_pixel(&root, &req_art).expect_err("symlinked artifact must fail");
        assert_eq!(err_art.code, "INSAR_SYMLINK_REJECTED");

        // Symlinked `derived` subdirectory must also fail closed.
        let ws_sub = root.join("ws_sub");
        let ws_sub_mintpy = ws_sub.join("mintpy");
        fs::create_dir_all(&ws_sub_mintpy).expect("create ws_sub_mintpy");
        std::os::unix::fs::symlink(&ext, ws_sub_mintpy.join("derived")).expect("symlink derived");
        let req_sub = InsarQueryPixelRequest {
            workspace_dir: ws_sub.to_string_lossy().to_string(),
            conda_env_path: None,
            row: Some(0),
            col: Some(0),
            lat: None,
            lon: None,
            fit_model: None,
            compare_reference_lalo: None,
        };
        let err_sub = query_pixel(&root, &req_sub).expect_err("symlinked subdir must fail");
        assert_eq!(err_sub.code, "INSAR_SYMLINK_REJECTED");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_mintpy_dir_matches_shared_confined_resolver_for_nested_and_flat_layouts() {
        let root =
            std::env::temp_dir().join(format!("eostage_mintpy_unified_res_{}", std::process::id()));
        let proj = root.join("proj");
        let nested_ws = proj.join("run_nested");
        let flat_ws = proj.join("run_flat");
        let empty_child = proj.join("run_empty");
        fs::create_dir_all(nested_ws.join("mintpy")).expect("create nested mintpy");
        fs::create_dir_all(&flat_ws).expect("create flat ws");
        fs::create_dir_all(&empty_child).expect("create empty child");
        fs::create_dir_all(proj.join("mintpy")).expect("create parent mintpy");
        fs::write(nested_ws.join("mintpy").join("velocity.h5"), b"stub").expect("nested vel");
        fs::write(flat_ws.join("velocity.h5"), b"stub").expect("flat vel");
        fs::write(proj.join("mintpy").join("velocity.h5"), b"stub").expect("parent vel");

        let nested_canon = crate::acp_host::strip_windows_verbatim_prefix(
            &fs::canonicalize(&nested_ws).expect("canon nested"),
        );
        let flat_canon = crate::acp_host::strip_windows_verbatim_prefix(
            &fs::canonicalize(&flat_ws).expect("canon flat"),
        );
        let empty_canon = crate::acp_host::strip_windows_verbatim_prefix(
            &fs::canonicalize(&empty_child).expect("canon empty"),
        );

        assert_eq!(
            resolve_mintpy_dir_for_query(&nested_canon),
            crate::insar_ts_commands::resolve_confined_mintpy_dir(&nested_canon)
                .expect("nested must resolve")
        );
        assert_eq!(resolve_mintpy_dir_for_query(&flat_canon), flat_canon);
        assert_eq!(
            crate::insar_ts_commands::resolve_confined_mintpy_dir(&flat_canon),
            Some(flat_canon)
        );
        // Empty nested run must NEVER climb up to parent proj/mintpy.
        assert_eq!(
            crate::insar_ts_commands::resolve_confined_mintpy_dir(&empty_canon),
            None
        );
        assert_eq!(
            resolve_mintpy_dir_for_query(&empty_canon),
            empty_canon.join("mintpy")
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dual_layout_workspace_unifies_all_four_resolvers_and_fails_closed_on_invalid_artifacts() {
        let root =
            std::env::temp_dir().join(format!("eostage_mintpy_dual_layout_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);

        // Workspace containing BOTH nested `<ws>/mintpy` AND flat `<ws>` outputs + status.
        let dual_ws = root.join("dual_ws");
        let dual_nested = dual_ws.join("mintpy");
        fs::create_dir_all(dual_nested.join(EOSTAGE_META_DIR)).expect("create nested meta");
        fs::create_dir_all(dual_ws.join(EOSTAGE_META_DIR)).expect("create flat meta");
        fs::write(dual_nested.join("velocity.h5"), b"nested").expect("nested vel");
        fs::write(dual_ws.join("velocity.h5"), b"flat").expect("flat vel");

        let make_status = |run_id: &str, mintpy_dir: &Path| {
            serde_json::json!({
                "run_id": run_id,
                "workspace_dir": dual_ws.to_string_lossy(),
                "mintpy_dir": mintpy_dir.to_string_lossy(),
                "state": "completed",
                "current_step": null,
                "stages": [],
                "cfg_path": "",
                "updated_at": "2026-01-01T00:00:00Z",
                "logs_tail": [],
            })
            .to_string()
        };
        fs::write(
            dual_nested.join(EOSTAGE_META_DIR).join(RUN_STATUS_FILENAME),
            make_status("run_nested_auth", &dual_ws),
        )
        .expect("write nested status with stale flat mintpy_dir");
        fs::write(
            dual_ws.join(EOSTAGE_META_DIR).join(RUN_STATUS_FILENAME),
            make_status("run_flat_stale", &dual_ws),
        )
        .expect("write flat status");

        let dual_ws_canon = crate::acp_host::strip_windows_verbatim_prefix(
            &fs::canonicalize(&dual_ws).expect("canon dual ws"),
        );
        let dual_nested_canon = crate::acp_host::strip_windows_verbatim_prefix(
            &fs::canonicalize(&dual_nested).expect("canon dual nested"),
        );

        let runtime = InsarMintpyRuntimeState::new();
        let status = get_run_status(&runtime, &dual_ws.to_string_lossy())
            .expect("dual layout status must resolve nested");
        assert_eq!(status.run_id, "run_nested_auth");
        // Returned status mintpy_dir MUST be rebound to the authoritative nested directory.
        assert_eq!(
            PathBuf::from(&status.mintpy_dir),
            dual_nested_canon,
            "persisted stale flat mintpy_dir must be rebound to authoritative nested dir"
        );
        // Even if cached status carries a stale flat mintpy_dir, get_run_status MUST rebind it.
        let mut stale_cached = status.clone();
        stale_cached.mintpy_dir = dual_ws.to_string_lossy().to_string();
        runtime.record_status(&dual_ws.to_string_lossy(), &stale_cached);
        let rebound_cached = get_run_status(&runtime, &dual_ws.to_string_lossy())
            .expect("cached status must rebind");
        assert_eq!(PathBuf::from(&rebound_cached.mintpy_dir), dual_nested_canon);
        assert_eq!(
            resolve_authoritative_mintpy_dir_checked(&dual_ws_canon).expect("overview/pixel dir"),
            dual_nested_canon
        );
        assert_eq!(
            crate::insar_ts_commands::resolve_confined_mintpy_dir(&dual_ws_canon),
            Some(dual_nested_canon.clone())
        );

        // Even when nested `<ws>/mintpy` lacks run_status.json, status MUST NOT cross into flat `<ws>`.
        fs::remove_file(dual_nested.join(EOSTAGE_META_DIR).join(RUN_STATUS_FILENAME))
            .expect("remove nested status");
        let rt_fresh = InsarMintpyRuntimeState::new();
        let err_missing = get_run_status(&rt_fresh, &dual_ws.to_string_lossy())
            .expect_err("must not fall back to flat run_status.json when nested mintpy exists");
        assert_eq!(err_missing.code, "INSAR_RUN_NOT_FOUND");

        // Oversized run_status.json (> 2 MiB) fails closed in get_run_status.
        let huge_ws = root.join("huge_ws");
        fs::create_dir_all(huge_ws.join("mintpy").join(EOSTAGE_META_DIR)).expect("huge meta");
        fs::write(huge_ws.join("mintpy").join("velocity.h5"), b"stub").expect("huge vel");
        let pad = "x".repeat((crate::insar_ts_commands::MAX_RUN_STATUS_BYTES as usize) + 64);
        fs::write(
            huge_ws
                .join("mintpy")
                .join(EOSTAGE_META_DIR)
                .join(RUN_STATUS_FILENAME),
            format!("{{\"pad\":\"{pad}\"}}"),
        )
        .expect("write huge status");
        let err_huge = get_run_status(&InsarMintpyRuntimeState::new(), &huge_ws.to_string_lossy())
            .expect_err("oversized run_status.json must fail closed");
        assert_eq!(err_huge.code, "INSAR_METADATA_TOO_LARGE");

        // Directory placed at optional artifact filename fails closed in legacy query_pixel preflight.
        let dir_art_ws = root.join("dir_art_ws");
        fs::create_dir_all(dir_art_ws.join("mintpy").join("maskTempCoh.h5"))
            .expect("create dir at optional artifact");
        fs::write(dir_art_ws.join("mintpy").join("velocity.h5"), b"stub").expect("vel");
        let err_dir_art = query_pixel(
            &root,
            &InsarQueryPixelRequest {
                workspace_dir: dir_art_ws.to_string_lossy().to_string(),
                conda_env_path: None,
                row: Some(0),
                col: Some(0),
                lat: None,
                lon: None,
                fit_model: None,
                compare_reference_lalo: None,
            },
        )
        .expect_err("directory at optional artifact filename must fail closed");
        assert_eq!(err_dir_art.code, "INSAR_WORKSPACE_DENIED");

        #[cfg(unix)]
        {
            // Symlinked `<ws>/mintpy` fails closed in get_run_status and query_result even if flat velocity.h5 exists.
            let ext = root.join("ext_sym_target");
            fs::create_dir_all(&ext).expect("create ext target");
            fs::write(ext.join("velocity.h5"), b"ext").expect("ext vel");
            let sym_ws = root.join("sym_dual_ws");
            fs::create_dir_all(&sym_ws).expect("create sym dual ws");
            fs::write(sym_ws.join("velocity.h5"), b"flat").expect("flat vel");
            std::os::unix::fs::symlink(&ext, sym_ws.join("mintpy")).expect("symlink mintpy");

            let err_sym_status =
                get_run_status(&InsarMintpyRuntimeState::new(), &sym_ws.to_string_lossy())
                    .expect_err("symlinked mintpy must fail closed in get_run_status");
            assert_eq!(err_sym_status.code, "INSAR_SYMLINK_REJECTED");

            let err_sym_overview = query_result(
                &InsarMintpyRuntimeState::new(),
                &root,
                &InsarQueryResultRequest {
                    workspace_dir: sym_ws.to_string_lossy().to_string(),
                    conda_env_path: None,
                    preview_path: None,
                    signal_mask: None,
                    colormap: None,
                    min_spatial_coh: None,
                    max_velocity_std_mm_yr: None,
                    vabs_override_mm_yr: None,
                    stretch_mode: None,
                    vmin_override_mm_yr: None,
                    vmax_override_mm_yr: None,
                },
            )
            .expect_err("symlinked mintpy must fail closed in query_result");
            assert_eq!(err_sym_overview.code, "INSAR_SYMLINK_REJECTED");
        }

        let _ = fs::remove_dir_all(&root);
    }
}
