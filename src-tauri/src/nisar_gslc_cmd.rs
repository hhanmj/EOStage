//! Tauri IPC command orchestration for local NISAR L2 GSLC interferometry.
//!
//! Coordinates read-only HDF5 inspection and AOI-bounded complex64 hyperslab
//! extraction (`nisar_gslc_extract.py` under managed Conda/MintPy Python) with
//! pure-Rust `insar_burst_l2::nisar_gslc` interferometry, Goldstein filtering,
//! MCF/QGFF unwrapping, UTM GeoTIFF export, and MintPy SBAS packaging.

use std::collections::{hash_map::Entry, HashMap, HashSet};
use std::fs;
use std::io::{BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use insar_burst_l2::error::BurstL2Error;
use insar_burst_l2::goldstein::GoldsteinConfig;
use insar_burst_l2::nisar_gslc::{
    run_nisar_gslc_pair_cancellable as engine_run_pair_cancellable,
    run_nisar_gslc_pair_streaming_with_readers as engine_run_pair_streaming_with_readers,
    run_nisar_gslc_sbas_cancellable as engine_run_sbas_cancellable, stage_mintpy_pair_atomic,
    validate_gslc_grid_pair, validate_gslc_grid_pair_streaming, verify_completed_sbas_pair,
    write_atomic_file_synced, GslcGridMeta, GslcOverlapWindow, NisarGslcEpochInput,
    NisarGslcIfgRequest, NisarGslcPairResult, NisarGslcQcReport as EngineQcReport,
    NisarGslcSbasPairSummary, NisarGslcSbasReport, NisarGslcSbasRequest as EngineSbasRequest,
    NisarGslcStreamingParams, MAX_GSLC_PIXELS, NISAR_GSLC_MIN_OVERLAP_RATIO,
    NISAR_GSLC_PAIR_DONE_FILENAME, NISAR_GSLC_SBAS_QC_FILENAME, NISAR_GSLC_STREAM_SCHEMA_VERSION,
    NISAR_L_BAND_DEFAULT_WAVELENGTH_M,
};
use insar_burst_l2::nisar_gslc_stream::{Complex32, ComplexGridReader, Hdf5StripStreamReader};
use insar_burst_l2::tiff_out::StreamingTiffOptions;
use insar_burst_l2::tiled_unwrap::{create_default_backend, TiledUnwrapConfig, TiledUnwrapperKind};
use insar_burst_l2::types::{ArtifactEntry as EngineArtifactEntry, StageProgress};
use insar_burst_l2::unwrap::{UnwrapConfig, UnwrapMethod};
use insar_gis::process_tree::{run_command_in_process_tree, ProcessTreeController};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::application::{resolve_app_data_dir, ApplicationServiceState};
use crate::commands::validate_application_window;
use crate::error::ShellError;
use crate::external_gis_bridge::{
    apply_sanitized_subprocess_env, discover_conda_environments, load_external_gis_prefs,
    prepend_conda_env_path, resolve_conda_env_python, ExternalCondaEnvInfo,
};
use crate::ifg_manifest::{IfgImportLocalDirRequest, IfgManifestRuntimeState};
use crate::insar_burst_l2_cmd::{
    resolve_contained_output_dir, try_claim_dinsar_run, validate_input_file_path, DinsarRunGuard,
};
use crate::insar_mintpy::encode_safe_png_data_url;
use crate::insar_project::{
    resolve_canonical_project_root, update_project_recipe, InsarProjectRuntimeState,
    InsarProjectUpdateRecipeRequest,
};

pub const NISAR_GSLC_PROGRESS_EVENT: &str = "insar:nisar-gslc-progress";

const EXTRACT_PY_SRC: &str = include_str!("../resources/python/nisar_gslc_extract.py");
const INSPECT_TIMEOUT: Duration = Duration::from_secs(60);
const EXTRACT_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_SBAS_EPOCHS: usize = 256;
const SBAS_SIGNATURE_FILENAME: &str = ".eostage_sbas_signature.json";
const SCRATCH_DIR_PREFIX: &str = ".nisar_gslc_scratch_";
const MAX_STREAM_STDERR_BYTES: usize = 16 * 1024;

static SCRATCH_NONCE: AtomicU64 = AtomicU64::new(0);
static STREAM_CHILD_SEQ: AtomicU64 = AtomicU64::new(1);
static ACTIVE_JOBS: OnceLock<Mutex<HashMap<String, ActiveNisarJob>>> = OnceLock::new();

fn err(code: impl Into<String>, msg: impl Into<String>) -> ShellError {
    let mut e = ShellError::with_code(code, "application_service.invalid_request");
    e.context = Some(msg.into());
    e
}

fn io_err(e: impl std::fmt::Display) -> ShellError {
    err("NISAR_GSLC_IO_ERROR", e.to_string())
}

fn extract_nisar_error_code(msg: &str) -> String {
    if let Some(pos) = msg.find("NISAR_GSLC_") {
        let code: String = msg[pos..]
            .chars()
            .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '_')
            .collect();
        if code.len() > "NISAR_GSLC_".len() {
            return code;
        }
    }
    "NISAR_GSLC_RUN_FAILED".to_owned()
}

fn map_engine_err(e: impl std::fmt::Display) -> ShellError {
    let msg = e.to_string();
    err(extract_nisar_error_code(&msg), msg)
}

async fn run_blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ShellError> + Send + 'static,
) -> Result<T, ShellError> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| err("NISAR_GSLC_WORKER_PANIC", e.to_string()))?
}

#[cfg(windows)]
struct WindowsStreamJobGuard {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
// SAFETY: Windows Job Object handles are kernel handles safe to terminate/close from another thread
// when access is synchronized through `Mutex` / `Arc`.
unsafe impl Send for WindowsStreamJobGuard {}
#[cfg(windows)]
unsafe impl Sync for WindowsStreamJobGuard {}

#[cfg(windows)]
impl WindowsStreamJobGuard {
    fn create_and_assign(child: &Child) -> Result<Self, ShellError> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(err(
                    "NISAR_GSLC_EXTRACT_SPAWN_FAILED",
                    "CreateJobObjectW failed.",
                ));
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                CloseHandle(job);
                return Err(err(
                    "NISAR_GSLC_EXTRACT_SPAWN_FAILED",
                    "SetInformationJobObject failed.",
                ));
            }
            if AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE) == 0 {
                CloseHandle(job);
                return Err(err(
                    "NISAR_GSLC_EXTRACT_SPAWN_FAILED",
                    "AssignProcessToJobObject failed.",
                ));
            }
            Ok(Self { handle: job })
        }
    }

    fn terminate(&self) {
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        if !self.handle.is_null() {
            unsafe {
                TerminateJobObject(self.handle, 1);
            }
        }
    }
}

#[cfg(windows)]
impl Drop for WindowsStreamJobGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        if !self.handle.is_null() {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

#[derive(Clone)]
enum StreamChildTarget {
    #[cfg(unix)]
    UnixPgid(i32),
    #[cfg(windows)]
    WindowsJob(Arc<WindowsStreamJobGuard>),
    #[cfg(not(any(unix, windows)))]
    Unsupported,
}

impl StreamChildTarget {
    fn terminate(&self) {
        match self {
            #[cfg(unix)]
            Self::UnixPgid(pgid) => {
                if *pgid > 0 {
                    // SAFETY: `pgid` was validated `> 0` and spawned with `process_group(0)`
                    // so `-pgid` signals only the strip-stream child process group.
                    unsafe {
                        libc::kill(-(*pgid as libc::pid_t), libc::SIGTERM);
                    }
                    std::thread::sleep(Duration::from_millis(40));
                    unsafe {
                        libc::kill(-(*pgid as libc::pid_t), libc::SIGKILL);
                    }
                }
            }
            #[cfg(windows)]
            Self::WindowsJob(job) => job.terminate(),
            #[cfg(not(any(unix, windows)))]
            Self::Unsupported => {}
        }
    }
}

#[derive(Clone, Default)]
struct StreamChildRegistry {
    children: Arc<Mutex<Vec<(u64, StreamChildTarget)>>>,
}

impl StreamChildRegistry {
    fn register(&self, target: StreamChildTarget) -> u64 {
        let id = STREAM_CHILD_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut guard = self
            .children
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.push((id, target));
        id
    }

    fn unregister(&self, id: u64) {
        let mut guard = self
            .children
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|(eid, _)| *eid != id);
    }

    fn terminate_all(&self) {
        let targets: Vec<StreamChildTarget> = {
            let guard = self
                .children
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.iter().map(|(_, t)| t.clone()).collect()
        };
        for target in targets {
            target.terminate();
        }
    }
}

#[derive(Clone)]
struct ActiveNisarJob {
    cancel_flag: Arc<AtomicBool>,
    process_ctrl: ProcessTreeController,
    stream_registry: StreamChildRegistry,
}

impl ActiveNisarJob {
    fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
        self.process_ctrl.terminate_now();
        self.stream_registry.terminate_all();
    }
}

fn active_jobs() -> &'static Mutex<HashMap<String, ActiveNisarJob>> {
    ACTIVE_JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}

struct JobGuard {
    key: String,
    cancel_flag: Arc<AtomicBool>,
    _dinsar_guard: DinsarRunGuard,
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        if let Ok(mut m) = active_jobs().lock() {
            if m.get(&self.key)
                .is_some_and(|j| Arc::ptr_eq(&j.cancel_flag, &self.cancel_flag))
            {
                m.remove(&self.key);
            }
        }
    }
}

fn try_claim_job(key: &str) -> Result<(ActiveNisarJob, JobGuard), ShellError> {
    let dinsar_guard = try_claim_dinsar_run(key).map_err(|e| {
        err(
            "NISAR_GSLC_BUSY",
            e.context.unwrap_or_else(|| {
                "Another L2 InSAR job is already running for this project.".into()
            }),
        )
    })?;
    let mut m = active_jobs()
        .lock()
        .map_err(|_| err("NISAR_GSLC_LOCK_ERROR", "Lock error."))?;
    match m.entry(key.to_owned()) {
        Entry::Occupied(_) => Err(err("NISAR_GSLC_BUSY", "Job already running.")),
        Entry::Vacant(slot) => {
            let flag = Arc::new(AtomicBool::new(false));
            let job = ActiveNisarJob {
                cancel_flag: Arc::clone(&flag),
                process_ctrl: ProcessTreeController::new(),
                stream_registry: StreamChildRegistry::default(),
            };
            slot.insert(job.clone());
            Ok((
                job,
                JobGuard {
                    key: key.to_owned(),
                    cancel_flag: flag,
                    _dinsar_guard: dinsar_guard,
                },
            ))
        }
    }
}

fn cancel_job_by_key(key: &str) -> bool {
    active_jobs()
        .lock()
        .ok()
        .and_then(|m| m.get(key).map(ActiveNisarJob::cancel))
        .is_some()
}

pub(crate) fn cancel_all_jobs() {
    if let Ok(m) = active_jobs().lock() {
        m.values().for_each(ActiveNisarJob::cancel);
    }
}

struct ScratchDirGuard(PathBuf);
impl Drop for ScratchDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sweep_orphan_scratch_dirs(canon_root: &Path) {
    let stacks_dir = canon_root.join("03_Ifg_Stacks");
    if !fs::symlink_metadata(&stacks_dir).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir()) {
        return;
    }
    let Ok(rd) = fs::read_dir(&stacks_dir) else {
        return;
    };
    for entry in rd.flatten().take(256) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(SCRATCH_DIR_PREFIX) {
            continue;
        }
        let p = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&p) {
            if !meta.file_type().is_symlink() && meta.is_dir() {
                let _ = fs::remove_dir_all(&p);
            }
        }
    }
}

// --- Wire Contract Structs (1:1 parity with ui/src/lib/nisarGslcClient.ts) ---

#[derive(Debug, Clone)]
pub struct NisarGslcCommonOpts {
    pub project_id: Option<String>,
    pub root_dir: Option<String>,
    pub frequency: String,
    pub polarization: String,
    pub aoi_wgs84_bbox: Option<[f64; 4]>,
    pub conda_env_path: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NisarGslcProcessingOpts {
    pub multilook_x: Option<usize>,
    pub multilook_y: Option<usize>,
    pub goldstein_enabled: Option<bool>,
    pub unwrap_method: Option<String>,
    pub coherence_threshold: Option<f64>,
    pub streaming_mode: Option<bool>,
    pub tile_size: Option<usize>,
    pub tile_overlap: Option<usize>,
    pub ram_budget_mb: Option<usize>,
    pub unwrapper_backend: Option<String>,
}

// Note: Wire request structs declare flat fields directly instead of using
// `#[serde(flatten)]` because `serde_json` is compiled with `arbitrary_precision`
// in this workspace, where flattened numeric fields deserialize through an internal
// `$serde_json::private::Number` map and fail with `invalid type: map, expected f64`.
#[derive(Debug, Clone, Deserialize)]
pub struct NisarGslcPreflightRequest {
    pub project_id: Option<String>,
    pub root_dir: Option<String>,
    pub frequency: String,
    pub polarization: String,
    pub aoi_wgs84_bbox: Option<[f64; 4]>,
    pub conda_env_path: Option<String>,
    pub master_h5: String,
    pub secondary_h5: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct NisarGslcPreflightResponse {
    pub ok: bool,
    pub epsg: u32,
    pub dx_m: f64,
    pub dy_m: f64,
    pub wavelength_m: f64,
    pub overlap_width: usize,
    pub overlap_height: usize,
    pub overlap_ratio: f64,
    pub temporal_baseline_days: f64,
    pub pass_direction: String,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NisarGslcPairRequest {
    pub project_id: Option<String>,
    pub root_dir: Option<String>,
    pub frequency: String,
    pub polarization: String,
    pub aoi_wgs84_bbox: Option<[f64; 4]>,
    pub conda_env_path: Option<String>,
    pub multilook_x: Option<usize>,
    pub multilook_y: Option<usize>,
    pub goldstein_enabled: Option<bool>,
    pub unwrap_method: Option<String>,
    pub coherence_threshold: Option<f64>,
    pub master_h5: String,
    pub secondary_h5: String,
    pub export_mintpy_compat: Option<bool>,
    #[serde(default)]
    pub streaming_mode: Option<bool>,
    #[serde(default)]
    pub tile_size: Option<usize>,
    #[serde(default)]
    pub tile_overlap: Option<usize>,
    #[serde(default)]
    pub ram_budget_mb: Option<usize>,
    #[serde(default)]
    pub unwrapper_backend: Option<String>,
}

impl NisarGslcPairRequest {
    fn common_opts(&self) -> NisarGslcCommonOpts {
        NisarGslcCommonOpts {
            project_id: self.project_id.clone(),
            root_dir: self.root_dir.clone(),
            frequency: self.frequency.clone(),
            polarization: self.polarization.clone(),
            aoi_wgs84_bbox: self.aoi_wgs84_bbox,
            conda_env_path: self.conda_env_path.clone(),
        }
    }
    fn proc_opts(&self) -> NisarGslcProcessingOpts {
        NisarGslcProcessingOpts {
            multilook_x: self.multilook_x,
            multilook_y: self.multilook_y,
            goldstein_enabled: self.goldstein_enabled,
            unwrap_method: self.unwrap_method.clone(),
            coherence_threshold: self.coherence_threshold,
            streaming_mode: self.streaming_mode,
            tile_size: self.tile_size,
            tile_overlap: self.tile_overlap,
            ram_budget_mb: self.ram_budget_mb,
            unwrapper_backend: self.unwrapper_backend.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NisarGslcArtifactEntry {
    pub relative_path: String,
    pub size_bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone)]
pub struct NisarGslcQcReport(pub EngineQcReport);

impl Serialize for NisarGslcQcReport {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut val = serde_json::to_value(&self.0).map_err(serde::ser::Error::custom)?;
        let arts: Vec<_> = self
            .0
            .artifacts
            .iter()
            .cloned()
            .map(map_artifact_entry)
            .collect();
        let arts = serde_json::to_value(arts).map_err(serde::ser::Error::custom)?;
        if let Some(obj) = val.as_object_mut() {
            obj.insert("artifacts".into(), arts);
        }
        val.serialize(s)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct NisarGslcPairResponse {
    pub output_dir: String,
    pub mintpy_pair_dir: Option<String>,
    pub qc_report: NisarGslcQcReport,
    pub map_overlay_los_3857_data_url: Option<String>,
    pub map_overlay_phase_3857_data_url: Option<String>,
    pub map_overlay_coh_3857_data_url: Option<String>,
    pub wgs84_bbox: [f64; 4],
}

#[derive(Debug, Clone, Deserialize)]
pub struct NisarGslcSbasRequest {
    pub project_id: Option<String>,
    pub root_dir: Option<String>,
    pub frequency: String,
    pub polarization: String,
    pub aoi_wgs84_bbox: Option<[f64; 4]>,
    pub conda_env_path: Option<String>,
    pub multilook_x: Option<usize>,
    pub multilook_y: Option<usize>,
    pub goldstein_enabled: Option<bool>,
    pub unwrap_method: Option<String>,
    pub coherence_threshold: Option<f64>,
    pub epoch_h5_paths: Vec<String>,
    pub max_temporal_baseline_days: Option<f64>,
    pub k_nearest: Option<usize>,
    pub resume_skip_valid: Option<bool>,
    #[serde(default)]
    pub streaming_mode: Option<bool>,
    #[serde(default)]
    pub tile_size: Option<usize>,
    #[serde(default)]
    pub tile_overlap: Option<usize>,
    #[serde(default)]
    pub ram_budget_mb: Option<usize>,
    #[serde(default)]
    pub unwrapper_backend: Option<String>,
}

impl NisarGslcSbasRequest {
    fn common_opts(&self) -> NisarGslcCommonOpts {
        NisarGslcCommonOpts {
            project_id: self.project_id.clone(),
            root_dir: self.root_dir.clone(),
            frequency: self.frequency.clone(),
            polarization: self.polarization.clone(),
            aoi_wgs84_bbox: self.aoi_wgs84_bbox,
            conda_env_path: self.conda_env_path.clone(),
        }
    }
    fn proc_opts(&self) -> NisarGslcProcessingOpts {
        NisarGslcProcessingOpts {
            multilook_x: self.multilook_x,
            multilook_y: self.multilook_y,
            goldstein_enabled: self.goldstein_enabled,
            unwrap_method: self.unwrap_method.clone(),
            coherence_threshold: self.coherence_threshold,
            streaming_mode: self.streaming_mode,
            tile_size: self.tile_size,
            tile_overlap: self.tile_overlap,
            ram_budget_mb: self.ram_budget_mb,
            unwrapper_backend: self.unwrapper_backend.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct NisarGslcSbasResponse {
    pub output_dir: String,
    pub pair_count: usize,
    pub completed_pairs: usize,
    pub resumed_pairs: usize,
    pub mintpy_ready_dir: String,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NisarGslcCancelRequest {
    pub project_id: Option<String>,
    pub root_dir: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NisarGslcCancelResponse {
    pub cancelled: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct NisarGslcProgressEvent {
    pub stage: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pair_stem: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_pairs: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_pairs: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SbasRunSignatureFile {
    schema_version: u32,
    signature: String,
}

fn map_artifact_entry(e: EngineArtifactEntry) -> NisarGslcArtifactEntry {
    NisarGslcArtifactEntry {
        relative_path: e.rel_path,
        size_bytes: e.bytes,
        sha256: e.sha256,
    }
}

fn build_pair_response(res: NisarGslcPairResult, root: &Path) -> NisarGslcPairResponse {
    let wgs84_bbox = res.qc_report.wgs84_bbox;
    let out = &res.output_dir;
    let png = |n: &str| encode_safe_png_data_url(&out.join(n), Some(root));
    NisarGslcPairResponse {
        output_dir: out.to_string_lossy().into_owned(),
        mintpy_pair_dir: res
            .mintpy_pair_dir
            .map(|p| p.to_string_lossy().into_owned()),
        map_overlay_los_3857_data_url: png("los_displacement_map_3857.png"),
        map_overlay_phase_3857_data_url: png("wrapped_phase_map_3857.png"),
        map_overlay_coh_3857_data_url: png("coherence_map_3857.png"),
        qc_report: NisarGslcQcReport(res.qc_report),
        wgs84_bbox,
    }
}

// --- Validation, SBAS Signature, Python Resolution & Subprocess Execution ---

struct ValidatedRunParams {
    freq: &'static str,
    pol: &'static str,
    aoi_bbox: Option<[f64; 4]>,
    ml_x: usize,
    ml_y: usize,
    goldstein: GoldsteinConfig,
    unwrap: UnwrapConfig,
    streaming_mode: Option<bool>,
    tiled_unwrap: TiledUnwrapConfig,
}

fn validate_frequency(raw: &str) -> Result<&'static str, ShellError> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "A" | "FREQUENCYA" | "FREQ_A" => Ok("A"),
        "B" | "FREQUENCYB" | "FREQ_B" => Ok("B"),
        _ => Err(err(
            "NISAR_GSLC_PASS_OR_FREQ_MISMATCH",
            format!("Bad freq '{raw}'."),
        )),
    }
}

fn validate_polarization(raw: &str) -> Result<&'static str, ShellError> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "HH" => Ok("HH"),
        "VV" => Ok("VV"),
        _ => Err(err(
            "NISAR_GSLC_POL_UNSUPPORTED",
            format!("Bad pol '{raw}'."),
        )),
    }
}

fn validate_aoi_bbox(bbox: Option<[f64; 4]>) -> Result<Option<[f64; 4]>, ShellError> {
    let Some([w, s, e, n]) = bbox else {
        return Ok(None);
    };
    let ok = [w, s, e, n].iter().all(|v| v.is_finite())
        && (-180.0..=180.0).contains(&w)
        && (-180.0..=180.0).contains(&e)
        && (-90.0..=90.0).contains(&s)
        && (-90.0..=90.0).contains(&n)
        && w < e
        && s < n;
    ok.then_some(Some([w, s, e, n]))
        .ok_or_else(|| err("NISAR_GSLC_INVALID_AOI", "Invalid AOI."))
}

fn validate_run_params(
    c: &NisarGslcCommonOpts,
    p: &NisarGslcProcessingOpts,
) -> Result<ValidatedRunParams, ShellError> {
    let (ml_x, ml_y) = (p.multilook_x.unwrap_or(2), p.multilook_y.unwrap_or(2));
    if !(1..=64).contains(&ml_x) || !(1..=64).contains(&ml_y) {
        return Err(err("NISAR_GSLC_INVALID_INPUT", "multilook 1..=64."));
    }
    let coh = p.coherence_threshold.unwrap_or(0.25);
    if !coh.is_finite() || !(0.0..=1.0).contains(&coh) {
        return Err(err("NISAR_GSLC_INVALID_INPUT", "coherence [0,1]."));
    }
    let method = UnwrapMethod::parse(p.unwrap_method.as_deref().unwrap_or("mcf").trim())
        .map_err(|e| err("NISAR_GSLC_INVALID_INPUT", e.to_string()))?;
    let backend = match p.unwrapper_backend.as_deref() {
        Some(raw) if !raw.trim().is_empty() => TiledUnwrapperKind::parse(raw)
            .map_err(|e| err("NISAR_GSLC_INVALID_INPUT", e.to_string()))?,
        _ => TiledUnwrapperKind::RustMcfTile,
    };
    let unwrap = UnwrapConfig {
        method,
        coherence_threshold: coh,
        ..Default::default()
    };
    let mut tiled_unwrap = TiledUnwrapConfig {
        unwrap,
        backend,
        ..Default::default()
    };
    if let Some(ts) = p.tile_size {
        tiled_unwrap.tile_size = ts;
    }
    if let Some(ov) = p.tile_overlap {
        tiled_unwrap.tile_overlap = ov;
    }
    if let Some(ram) = p.ram_budget_mb {
        if ram < 512 {
            return Err(err("NISAR_GSLC_INVALID_INPUT", "ram_budget_mb >= 512."));
        }
        tiled_unwrap.ram_budget_mb = ram;
    }
    tiled_unwrap
        .validate()
        .map_err(|e| err("NISAR_GSLC_INVALID_INPUT", e.to_string()))?;
    Ok(ValidatedRunParams {
        freq: validate_frequency(&c.frequency)?,
        pol: validate_polarization(&c.polarization)?,
        aoi_bbox: validate_aoi_bbox(c.aoi_wgs84_bbox)?,
        ml_x,
        ml_y,
        goldstein: GoldsteinConfig {
            enabled: p.goldstein_enabled.unwrap_or(true),
            ..Default::default()
        },
        unwrap,
        streaming_mode: p.streaming_mode,
        tiled_unwrap,
    })
}

fn compute_sbas_signature(
    h5s: &[PathBuf],
    p: &ValidatedRunParams,
    max_dt: f64,
    k_nearest: usize,
    effective_streaming: bool,
) -> String {
    let mut entries: Vec<String> = h5s
        .iter()
        .map(|path| {
            let norm = fs::canonicalize(path).unwrap_or_else(|_| path.clone());
            let (len, secs, nanos) = fs::metadata(&norm)
                .ok()
                .map(|m| {
                    let (s, n) = m
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| (d.as_secs(), d.subsec_nanos()))
                        .unwrap_or((0, 0));
                    (m.len(), s, n)
                })
                .unwrap_or((0, 0, 0));
            format!("{}|{len}|{secs}:{nanos}", norm.to_string_lossy())
        })
        .collect();
    entries.sort();
    let mut hasher = Sha256::new();
    hasher.update(b"eostage-nisar-gslc-sbas-sig-v2|");
    for e in &entries {
        hasher.update(e.as_bytes());
        hasher.update(b";");
    }
    let aoi_str = p
        .aoi_bbox
        .map(|[w, s, e, n]| format!("{w:.6},{s:.6},{e:.6},{n:.6}"))
        .unwrap_or_else(|| "none".to_owned());
    let tiled_str = if effective_streaming {
        let mut tc = p.tiled_unwrap.clone();
        tc.unwrap = p.unwrap;
        tc.resume_skip_valid = true;
        tc.ram_budget_mb = insar_burst_l2::tiled_unwrap::DEFAULT_RAM_BUDGET_MB;
        serde_json::to_string(&tc).unwrap_or_else(|_| {
            format!(
                "{}x{}|{}",
                tc.tile_size,
                tc.tile_overlap,
                tc.backend.as_str()
            )
        })
    } else {
        "none".to_owned()
    };
    let params = format!(
        "f={}|pol={}|aoi={aoi_str}|ml={}x{}|g={}|u={}|coh={:.6}|dt={:.6}|k={k_nearest}|st={effective_streaming}|tiled={tiled_str}",
        p.freq,
        p.pol,
        p.ml_x,
        p.ml_y,
        p.goldstein.enabled,
        p.unwrap.method.as_str(),
        p.unwrap.coherence_threshold,
        max_dt,
    );
    hasher.update(params.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn remove_non_symlink_subdir(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if !meta.file_type().is_symlink() && meta.is_dir() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

fn remove_non_symlink_file(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if !meta.file_type().is_symlink() && meta.is_file() {
            let _ = fs::remove_file(path);
        }
    }
}

fn prepare_sbas_output_dir(out_dir: &Path, sig: &str, resume: bool) -> Result<bool, ShellError> {
    if !out_dir.is_dir() {
        return Ok(resume);
    }
    let sig_path = out_dir.join(SBAS_SIGNATURE_FILENAME);
    let stored = fs::symlink_metadata(&sig_path)
        .ok()
        .filter(|m| !m.file_type().is_symlink() && m.is_file())
        .and_then(|_| fs::read_to_string(&sig_path).ok())
        .and_then(|s| serde_json::from_str::<SbasRunSignatureFile>(&s).ok())
        .map(|f| f.signature);
    if stored.as_deref() == Some(sig) {
        return Ok(resume);
    }
    // Signature mismatch or legacy un-fingerprinted output: delete the old signature
    // and SBAS QC report FIRST so an interrupted/cancelled run can never look valid
    // if the user switches back to the previous parameters.
    remove_non_symlink_file(&sig_path);
    remove_non_symlink_file(&out_dir.join(NISAR_GSLC_SBAS_QC_FILENAME));
    remove_non_symlink_subdir(&out_dir.join("pairs"));
    remove_non_symlink_subdir(&out_dir.join("mintpy_ready"));
    if let Ok(rd) = fs::read_dir(out_dir) {
        for entry in rd.flatten().take(512) {
            remove_non_symlink_subdir(&entry.path());
        }
    }
    Ok(false)
}

fn is_protected_workspace_subdir(name: &str) -> bool {
    if name.starts_with('.') {
        return true;
    }
    matches!(
        name.to_ascii_lowercase().as_str(),
        "mintpy"
            | "mintpy_ready"
            | "pairs"
            | "aligned"
            | "pic"
            | "inputs"
            | "derived"
            | "exports"
            | "gacos"
            | "weather"
            | "eostage_meta"
            | "nisar_gunw_adapted"
            | "interferograms"
            | "hyp3"
    )
}

fn has_nisar_pair_dir_name(name: &str) -> bool {
    let rest = if let Some(r) = name.strip_prefix("NISAR_") {
        r
    } else if let Some(r) = name.strip_prefix("nisar_gslc_") {
        r
    } else {
        return false;
    };
    let date_tokens = rest
        .split(['_', '-'])
        .filter(|tok| {
            let bytes = tok.as_bytes();
            bytes.len() >= 8
                && bytes[..8].iter().all(|b| b.is_ascii_digit())
                && (bytes.len() == 8 || bytes[8] == b'T')
        })
        .count();
    date_tokens >= 2
}

fn dir_has_nisar_pair_markers(path: &Path, dir_name: &str) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return false;
    }
    let expected_txt = format!("{dir_name}.txt");
    let Ok(rd) = fs::read_dir(path) else {
        return false;
    };
    for entry in rd.flatten().take(128) {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() || !ft.is_file() {
            continue;
        }
        let fname = entry.file_name().to_string_lossy().into_owned();
        if fname.ends_with("_unw_phase.tif")
            || fname.ends_with("_unw_phase_clip.tif")
            || fname.ends_with("_corr.tif")
            || fname.ends_with("_corr_clip.tif")
            || fname.ends_with("_nisar_mintpy_meta.json")
            || fname == "unwrapped_phase_utm.tif"
            || fname == "pair_qc.json"
            || fname == "nisar_gslc_qc.json"
            || fname == ".eostage_pair_done"
            || fname == expected_txt
        {
            return true;
        }
    }
    false
}

fn is_managed_nisar_pair_dir(path: &Path, name: &str) -> bool {
    if is_protected_workspace_subdir(name) {
        return false;
    }
    has_nisar_pair_dir_name(name) || dir_has_nisar_pair_markers(path, name)
}

fn prune_stale_sbas_pairs(out_dir: &Path, mintpy_ready_dir: &Path, active_stems: &HashSet<String>) {
    // Real NISAR GSLC SBAS layout writes pair subdirectories directly under `out_dir/<pair_stem>`
    // alongside `mintpy_ready/<pair_stem>` (and legacy `out_dir/pairs/<pair_stem>` if any).
    // Strictly prune only recognized stale NISAR pair directories so MintPy workspace folders
    // (`mintpy/`, `aligned/`, `.eostage/`, `pic/`, `inputs/`, and user subdirs) are preserved.
    for container in [
        out_dir.to_path_buf(),
        out_dir.join("pairs"),
        mintpy_ready_dir.to_path_buf(),
    ] {
        let Ok(rd) = fs::read_dir(&container) else {
            continue;
        };
        for entry in rd.flatten().take(512) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if active_stems.contains(&name) {
                continue;
            }
            let p = entry.path();
            if is_managed_nisar_pair_dir(&p, &name) {
                remove_non_symlink_subdir(&p);
            }
        }
    }
}

fn write_sbas_signature(out_dir: &Path, sig: &str) -> Result<(), ShellError> {
    let payload = SbasRunSignatureFile {
        schema_version: 1,
        signature: sig.to_owned(),
    };
    let bytes = serde_json::to_vec_pretty(&payload).map_err(io_err)?;
    let target = out_dir.join(SBAS_SIGNATURE_FILENAME);
    let n = SCRATCH_NONCE.fetch_add(1, Ordering::Relaxed);
    let tmp = out_dir.join(format!(".tmp_sbas_sig_{}_{n}.json", std::process::id()));
    let res = fs::File::create(&tmp)
        .and_then(|mut f| f.write_all(&bytes).and_then(|_| f.sync_all()))
        .and_then(|_| fs::rename(&tmp, &target));
    if let Err(e) = res {
        let _ = fs::remove_file(&tmp);
        return Err(io_err(e));
    }
    Ok(())
}

fn parse_sbas_progress_message(msg: &str) -> (Option<String>, Option<usize>, Option<usize>) {
    let mut parts = msg.split('|');
    let Some(stem) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
        return (None, None, None);
    };
    let done = parts.next().and_then(|s| s.trim().parse::<usize>().ok());
    let total = parts.next().and_then(|s| s.trim().parse::<usize>().ok());
    if done.is_some() && total.is_some() && parts.next().is_none() {
        (Some(stem.to_owned()), done, total)
    } else {
        (None, None, None)
    }
}

fn normalize_windows_verbatim_path(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    match crate::workspace_commands::strip_windows_verbatim_disk_prefix(&s) {
        Ok(stripped) => PathBuf::from(stripped),
        Err(_) => path.to_path_buf(),
    }
}

fn is_windows_drive_abs(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn validate_conda_env_path(raw: &str) -> Result<PathBuf, ShellError> {
    if raw.chars().any(char::is_control) {
        return Err(err("NISAR_GSLC_UNSAFE_PATH", "Bad conda_env_path."));
    }
    let t = raw.trim();
    if t.is_empty() {
        return Err(err("NISAR_GSLC_UNSAFE_PATH", "Bad conda_env_path."));
    }
    let normalized = crate::workspace_commands::strip_windows_verbatim_disk_prefix(t)
        .map_err(|_| err("NISAR_GSLC_UNSAFE_PATH", "Bad conda_env_path."))?;
    let p = PathBuf::from(&normalized);
    let is_abs = p.is_absolute() || is_windows_drive_abs(&normalized);
    let bad = normalized.starts_with("\\\\")
        || normalized.starts_with("//")
        || !is_abs
        || p.components().any(|c| matches!(c, Component::ParentDir));
    if bad {
        return Err(err("NISAR_GSLC_UNSAFE_PATH", "Bad conda_env_path."));
    }
    Ok(p)
}

fn parse_iso8601_epoch_secs(raw: &str) -> Result<i64, ShellError> {
    let s = raw.trim();
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Ok(dt.timestamp());
    }
    let fmts = [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
    ];
    fmts.into_iter()
        .find_map(|f| chrono::NaiveDateTime::parse_from_str(s.trim_end_matches('Z'), f).ok())
        .map(|ndt| ndt.and_utc().timestamp())
        .ok_or_else(|| err("NISAR_GSLC_INVALID_META", format!("Bad time '{raw}'.")))
}

fn select_h5py_conda_env<'a>(
    envs: &'a [ExternalCondaEnvInfo],
    preferred: Option<&str>,
) -> Option<&'a ExternalCondaEnvInfo> {
    let has = |pkgs: &[String], k: &str| pkgs.iter().any(|p| p == k);
    let is_pref = |id: &str, name: &str| preferred.is_some_and(|p| id == p || name == p);
    [
        envs.iter()
            .find(|e| is_pref(&e.id, &e.name) && has(&e.geo_packages, "h5py")),
        envs.iter()
            .find(|e| has(&e.geo_packages, "h5py") && has(&e.geo_packages, "mintpy")),
        envs.iter().find(|e| has(&e.geo_packages, "h5py")),
    ]
    .into_iter()
    .flatten()
    .next()
}

fn resolve_python_for_nisar(
    data_dir: &Path,
    explicit: Option<&str>,
) -> Result<(PathBuf, PathBuf), ShellError> {
    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return resolve_conda_env_python(&validate_conda_env_path(raw)?)
            .map_err(|e| err("NISAR_GSLC_PYTHON_NOT_FOUND", e));
    }
    let prefs = load_external_gis_prefs(data_dir).unwrap_or_default();
    let envs = discover_conda_environments(&prefs, data_dir, false);
    let pref = prefs.preferred_conda_env.as_deref();
    let found = select_h5py_conda_env(&envs, pref)
        .and_then(|e| resolve_conda_env_python(Path::new(&e.env_prefix)).ok());
    found.ok_or_else(|| {
        err(
            "NISAR_GSLC_PYTHON_NOT_FOUND",
            "No Python environment with h5py installed was found. Install h5py or select a Conda environment containing h5py.",
        )
    })
}

fn materialize_extractor_script(data_dir: &Path) -> Result<PathBuf, ShellError> {
    let dir = data_dir.join("nisar_gslc");
    if let Ok(m) = fs::symlink_metadata(&dir) {
        if m.file_type().is_symlink() || !m.is_dir() {
            return Err(err("NISAR_GSLC_UNSAFE_PATH", "Symlink dir."));
        }
    } else {
        fs::create_dir_all(&dir).map_err(io_err)?;
    }
    let digest = Sha256::digest(EXTRACT_PY_SRC.as_bytes());
    let tag: String = digest[..6].iter().map(|b| format!("{b:02x}")).collect();
    let target = dir.join(format!("nisar_gslc_extract.{tag}.py"));
    if let Ok(m) = fs::symlink_metadata(&target) {
        return if !m.file_type().is_symlink() && m.is_file() {
            Ok(target)
        } else {
            Err(err("NISAR_GSLC_UNSAFE_PATH", "Symlink."))
        };
    }
    let n = SCRATCH_NONCE.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".tmp_ext_{}_{n}.py", std::process::id()));
    let res = fs::File::create(&tmp)
        .and_then(|mut f| {
            f.write_all(EXTRACT_PY_SRC.as_bytes())
                .and_then(|_| f.sync_all())
        })
        .and_then(|_| fs::rename(&tmp, &target));
    if let Err(e) = res {
        let _ = fs::remove_file(&tmp);
        return Err(io_err(e));
    }
    Ok(target)
}

fn parse_extractor_json_line(stdout: &str) -> Option<&str> {
    stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| l.starts_with('{') && l.ends_with('}'))
}

#[derive(Debug, Clone)]
struct InspectedGslc {
    meta: GslcGridMeta,
    slice_row_start: usize,
    slice_col_start: usize,
}

#[cfg(unix)]
fn configure_stream_child_platform(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
}

#[cfg(windows)]
fn configure_stream_child_platform(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(any(unix, windows)))]
fn configure_stream_child_platform(_cmd: &mut Command) {}

/// Child-process-backed HDF5 chunk-aligned strip stream reader (`--mode stream-strips`).
///
/// Maintains a bounded background `stderr` drain thread (preventing mid-stream `SIGPIPE` /
/// `BrokenPipeError` and 64 KiB pipe deadlocks) and registers its OS process group /
/// Windows Job Object with [`StreamChildRegistry`] so job cancellation immediately unblocks
/// stalled `stdout` reads without leaking orphan Python workers.
struct Hdf5StripChildReader {
    child: Child,
    stream: Hdf5StripStreamReader<BufReader<ChildStdout>>,
    stderr_thread: Option<std::thread::JoinHandle<String>>,
    registry: Option<(StreamChildRegistry, u64)>,
    target: StreamChildTarget,
    reaped: bool,
}

impl Hdf5StripChildReader {
    fn spawn_from_command(
        cmd: &mut Command,
        registry: Option<&StreamChildRegistry>,
        cancel: Option<&AtomicBool>,
    ) -> Result<Self, ShellError> {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Err(err("NISAR_GSLC_CANCELLED", "Cancelled."));
        }
        configure_stream_child_platform(cmd);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| err("NISAR_GSLC_EXTRACT_SPAWN_FAILED", e.to_string()))?;

        #[cfg(unix)]
        let target = {
            let raw_pid = child.id();
            if raw_pid > 0 && raw_pid <= i32::MAX as u32 {
                StreamChildTarget::UnixPgid(raw_pid as i32)
            } else {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err(
                    "NISAR_GSLC_EXTRACT_SPAWN_FAILED",
                    "Invalid stream-strips child PID.",
                ));
            }
        };
        #[cfg(windows)]
        let target = match WindowsStreamJobGuard::create_and_assign(&child) {
            Ok(job) => StreamChildTarget::WindowsJob(Arc::new(job)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        #[cfg(not(any(unix, windows)))]
        let target = StreamChildTarget::Unsupported;

        let reg_entry = registry.map(|r| (r.clone(), r.register(target.clone())));
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            target.terminate();
            let _ = child.kill();
            let _ = child.wait();
            if let Some((ref r, id)) = reg_entry {
                r.unregister(id);
            }
            return Err(err("NISAR_GSLC_CANCELLED", "Cancelled."));
        }

        let Some(stdout) = child.stdout.take() else {
            target.terminate();
            let _ = child.kill();
            let _ = child.wait();
            if let Some((ref r, id)) = reg_entry {
                r.unregister(id);
            }
            return Err(err(
                "NISAR_GSLC_EXTRACT_SPAWN_FAILED",
                "Missing piped stdout from stream-strips child.",
            ));
        };

        // Drain child stderr continuously on a bounded background thread (retaining up to 16 KiB
        // for diagnostics and discarding excess bytes) so `fd 2` never hits EPIPE/SIGPIPE or fills.
        let stderr_thread = child.stderr.take().map(|mut pipe| {
            std::thread::spawn(move || {
                let mut captured = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    match pipe.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if captured.len() < MAX_STREAM_STDERR_BYTES {
                                let take = (MAX_STREAM_STDERR_BYTES - captured.len()).min(n);
                                captured.extend_from_slice(&buf[..take]);
                            }
                        }
                    }
                }
                String::from_utf8_lossy(&captured).into_owned()
            })
        });

        match Hdf5StripStreamReader::open(BufReader::with_capacity(256 * 1024, stdout)) {
            Ok(stream) => Ok(Self {
                child,
                stream,
                stderr_thread,
                registry: reg_entry,
                target,
                reaped: false,
            }),
            Err(open_err) => {
                target.terminate();
                let _ = child.kill();
                let _ = child.wait();
                if let Some((ref r, id)) = reg_entry {
                    r.unregister(id);
                }
                let stderr_buf = stderr_thread
                    .and_then(|h| h.join().ok())
                    .unwrap_or_default();
                if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                    return Err(err("NISAR_GSLC_CANCELLED", "Cancelled."));
                }
                if let Some(line) = parse_extractor_json_line(&stderr_buf) {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(line) {
                        if v["ok"] == false {
                            let c = v["error_code"]
                                .as_str()
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or("NISAR_GSLC_EXTRACT_FAILED");
                            let m = v["message"]
                                .as_str()
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or("HDF5 stream-strips failed.");
                            return Err(err(c, m));
                        }
                    }
                }
                Err(map_engine_err(open_err))
            }
        }
    }

    fn finish_stream(&mut self) -> Result<(), ShellError> {
        let eof_res = self.stream.finish_and_verify_eof().map_err(map_engine_err);
        let status = self.child.wait().map_err(io_err)?;
        self.reaped = true;
        if let Some((ref r, id)) = self.registry.take() {
            r.unregister(id);
        }
        let stderr_buf = self
            .stderr_thread
            .take()
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        eof_res?;
        if !status.success() {
            if let Some(line) = parse_extractor_json_line(&stderr_buf) {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(line) {
                    if v["ok"] == false {
                        let c = v["error_code"]
                            .as_str()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or("NISAR_GSLC_EXTRACT_FAILED");
                        let m = v["message"]
                            .as_str()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or("HDF5 stream-strips failed.");
                        return Err(err(c, m));
                    }
                }
            }
            let tail: String = stderr_buf
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("unknown")
                .chars()
                .take(300)
                .collect();
            return Err(err(
                "NISAR_GSLC_EXTRACT_FAILED",
                format!("stream-strips exited with {:?}: {tail}", status.code()),
            ));
        }
        Ok(())
    }
}

impl Drop for Hdf5StripChildReader {
    fn drop(&mut self) {
        if let Some((ref r, id)) = self.registry.take() {
            r.unregister(id);
        }
        if !self.reaped {
            self.target.terminate();
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.reaped = true;
        }
        if let Some(h) = self.stderr_thread.take() {
            let _ = h.join();
        }
    }
}

impl ComplexGridReader for Hdf5StripChildReader {
    fn meta(&self) -> &GslcGridMeta {
        self.stream.meta()
    }

    fn read_window(
        &mut self,
        row_start: usize,
        nrows: usize,
        col_start: usize,
        ncols: usize,
        out: &mut Vec<Complex32>,
    ) -> Result<(), BurstL2Error> {
        self.stream
            .read_window(row_start, nrows, col_start, ncols, out)
    }
}

struct ExtractorCtx<'a> {
    env_prefix: &'a Path,
    python_exe: &'a Path,
    script: &'a Path,
    freq: &'static str,
    pol: &'static str,
    aoi_bbox: Option<[f64; 4]>,
    ctrl: &'a ProcessTreeController,
    stream_registry: Option<&'a StreamChildRegistry>,
}

impl ExtractorCtx<'_> {
    fn configure_python_env(&self, cmd: &mut Command) {
        apply_sanitized_subprocess_env(cmd, Some(self.python_exe));
        prepend_conda_env_path(cmd, self.env_prefix);
        for v in [
            "HDF5_PLUGIN_PATH",
            "HDF5_VOL_CONNECTOR",
            "HDF5_DRIVER",
            "HDF5_DRIVER_CONFIG",
            "HDF5_PLUGIN_PRELOAD",
        ] {
            cmd.env_remove(v);
        }
        cmd.envs([
            ("PYTHONNOUSERSITE", "1"),
            ("PYTHONUNBUFFERED", "1"),
            ("HDF5_USE_FILE_LOCKING", "FALSE"),
        ]);
        let sub = |a, b| {
            [a, b]
                .into_iter()
                .map(|r| self.env_prefix.join(r))
                .find(|d| d.is_dir())
        };
        if let Some(d) = sub("share/proj", "Library/share/proj") {
            cmd.env("PROJ_DATA", &d).env("PROJ_LIB", &d);
        }
        if let Some(d) = sub("share/gdal", "Library/share/gdal") {
            cmd.env("GDAL_DATA", &d);
        }
    }

    fn inspect_allow_large(
        &self,
        h5: &Path,
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<InspectedGslc, ShellError> {
        self.run_inner("inspect", h5, None, timeout, true, cancel)
    }

    fn run(
        &self,
        mode: &str,
        h5: &Path,
        out: Option<&Path>,
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<GslcGridMeta, ShellError> {
        Ok(self.run_inner(mode, h5, out, timeout, false, cancel)?.meta)
    }

    fn run_inner(
        &self,
        mode: &str,
        h5: &Path,
        out: Option<&Path>,
        timeout: Duration,
        allow_large: bool,
        cancel: Option<&AtomicBool>,
    ) -> Result<InspectedGslc, ShellError> {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Err(err("NISAR_GSLC_CANCELLED", "Cancelled."));
        }
        let mut cmd = Command::new(self.python_exe);
        cmd.arg("-s").arg(self.script).args([
            "--mode",
            mode,
            "--frequency",
            self.freq,
            "--polarization",
            self.pol,
        ]);
        if allow_large {
            cmd.arg("--allow-large");
        }
        let h5_arg = normalize_windows_verbatim_path(h5);
        cmd.arg("--input").arg(&h5_arg);
        if let Some(d) = out {
            let out_arg = normalize_windows_verbatim_path(d);
            cmd.arg("--output-dir").arg(&out_arg);
        }
        if let Some([w, s, e, n]) = self.aoi_bbox {
            cmd.arg(format!("--aoi-wgs84={w},{s},{e},{n}"));
        }
        self.configure_python_env(&mut cmd);
        let o = run_command_in_process_tree(&mut cmd, self.ctrl, timeout, None)
            .map_err(|e| err("NISAR_GSLC_EXTRACT_SPAWN_FAILED", e))?;
        if o.cancelled || cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Err(err("NISAR_GSLC_CANCELLED", "Cancelled."));
        }
        if o.timed_out {
            return Err(err("NISAR_GSLC_TIMEOUT", format!("{mode} timeout.")));
        }
        let stdout = String::from_utf8_lossy(&o.stdout);
        let line = parse_extractor_json_line(&stdout);
        if let Some(v) = line.and_then(|l| serde_json::from_str::<serde_json::Value>(l).ok()) {
            if v["ok"] == false {
                let c = v["error_code"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("NISAR_GSLC_EXTRACT_FAILED");
                let m = v["message"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("Extract failed.");
                return Err(err(c, m));
            }
        }
        if o.status_code != Some(0) {
            let s = String::from_utf8_lossy(&o.stderr);
            let tail: String = s
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("unknown")
                .chars()
                .take(300)
                .collect();
            return Err(err(
                "NISAR_GSLC_EXTRACT_FAILED",
                format!("{mode} ({:?}): {tail}", o.status_code),
            ));
        }
        let json_line = line.ok_or_else(|| err("NISAR_GSLC_EXTRACT_FAILED", "No JSON."))?;
        let raw_val: serde_json::Value = serde_json::from_str(json_line)
            .map_err(|e| err("NISAR_GSLC_INVALID_META", e.to_string()))?;
        let slice_row_start = raw_val["slice_row_start"].as_u64().unwrap_or(0) as usize;
        let slice_col_start = raw_val["slice_col_start"].as_u64().unwrap_or(0) as usize;
        let meta: GslcGridMeta = serde_json::from_value(raw_val)
            .map_err(|e| err("NISAR_GSLC_INVALID_META", e.to_string()))?;
        Ok(InspectedGslc {
            meta,
            slice_row_start,
            slice_col_start,
        })
    }

    /// Spawns a chunk-aligned HDF5 strip streamer (`--mode stream-strips`) directly over
    /// Zone-R HDF5 without materializing monolithic `complex_f32.bin` on disk.
    fn spawn_strip_reader(
        &self,
        h5: &Path,
        window: Option<[usize; 4]>,
        multilook_y: usize,
        cancel: Option<&AtomicBool>,
    ) -> Result<Hdf5StripChildReader, ShellError> {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Err(err("NISAR_GSLC_CANCELLED", "Cancelled."));
        }
        let mut cmd = Command::new(self.python_exe);
        cmd.arg("-s")
            .arg(self.script)
            .args([
                "--mode",
                "stream-strips",
                "--frequency",
                self.freq,
                "--polarization",
                self.pol,
                "--multilook-y",
            ])
            .arg(multilook_y.max(1).to_string());
        let h5_arg = normalize_windows_verbatim_path(h5);
        cmd.arg("--input").arg(&h5_arg);
        if let Some([r0, r1, c0, c1]) = window {
            cmd.args([
                "--row-start",
                &r0.to_string(),
                "--row-end",
                &r1.to_string(),
                "--col-start",
                &c0.to_string(),
                "--col-end",
                &c1.to_string(),
            ]);
        } else if let Some([w, s, e, n]) = self.aoi_bbox {
            cmd.arg(format!("--aoi-wgs84={w},{s},{e},{n}"));
        }
        self.configure_python_env(&mut cmd);
        Hdf5StripChildReader::spawn_from_command(&mut cmd, self.stream_registry, cancel)
    }
}

struct JobRuntime {
    project_id: String,
    canon_root: PathBuf,
    data_dir: PathBuf,
    job: ActiveNisarJob,
    _guard: JobGuard,
    env_prefix: PathBuf,
    python_exe: PathBuf,
    script: PathBuf,
    scratch: ScratchDirGuard,
}

impl JobRuntime {
    fn open(
        proj: &InsarProjectRuntimeState,
        data_dir: &Path,
        c: &NisarGslcCommonOpts,
        tag: &str,
    ) -> Result<Self, ShellError> {
        let (pid, rdir) = (c.project_id.as_deref(), c.root_dir.as_deref());
        let (project_id, canon_root) = resolve_canonical_project_root(proj, data_dir, pid, rdir)?;
        let (job, _guard) = try_claim_job(&project_id)?;
        sweep_orphan_scratch_dirs(&canon_root);
        let (env_prefix, python_exe) =
            resolve_python_for_nisar(data_dir, c.conda_env_path.as_deref())?;
        let script = materialize_extractor_script(data_dir)?;
        let n = SCRATCH_NONCE.fetch_add(1, Ordering::Relaxed);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            % 1_000_000;
        let slug = format!("{SCRATCH_DIR_PREFIX}{tag}_{}_{n}_{ts}", std::process::id());
        let dir = resolve_contained_output_dir(&canon_root, "03_Ifg_Stacks", &slug, true)?;
        fs::create_dir_all(&dir).map_err(io_err)?;
        Ok(Self {
            project_id,
            canon_root,
            data_dir: data_dir.to_path_buf(),
            job,
            _guard,
            env_prefix,
            python_exe,
            script,
            scratch: ScratchDirGuard(dir),
        })
    }
    fn is_cancelled(&self) -> bool {
        self.job.cancel_flag.load(Ordering::SeqCst)
    }
    fn ctx(&self, p: &ValidatedRunParams) -> ExtractorCtx<'_> {
        ExtractorCtx {
            env_prefix: &self.env_prefix,
            python_exe: &self.python_exe,
            script: &self.script,
            freq: p.freq,
            pol: p.pol,
            aoi_bbox: p.aoi_bbox,
            ctrl: &self.job.process_ctrl,
            stream_registry: Some(&self.job.stream_registry),
        }
    }
    fn extract(
        &self,
        ctx: &ExtractorCtx<'_>,
        h5: &Path,
        out: &Path,
    ) -> Result<GslcGridMeta, ShellError> {
        ctx.run(
            "extract",
            h5,
            Some(out),
            EXTRACT_TIMEOUT,
            Some(&self.job.cancel_flag),
        )
    }
    fn out_dir(&self, slug: &str) -> Result<PathBuf, ShellError> {
        resolve_contained_output_dir(&self.canon_root, "03_Ifg_Stacks", slug, true)
    }
    fn register(
        &self,
        proj: &InsarProjectRuntimeState,
        ifg: &IfgManifestRuntimeState,
        dir: &Path,
        name: &str,
        env: Option<String>,
        link_mintpy_workspace: bool,
    ) -> Result<(), ShellError> {
        if !dir.is_dir() {
            return Err(err(
                "NISAR_GSLC_IO_ERROR",
                format!("Missing MintPy output directory: {}", dir.display()),
            ));
        }
        let s = dir.to_string_lossy().into_owned();
        let imp = IfgImportLocalDirRequest {
            dir_path: s.clone(),
            stack_name: Some(name.into()),
            conda_env_path: env,
        };
        let stack = ifg.import_local_dir(&self.data_dir, &imp)?;
        let req = InsarProjectUpdateRecipeRequest {
            project_id: Some(self.project_id.clone()),
            linked_manifest_id: Some(Some(stack.stack_id)),
            linked_mintpy_workspace_dir: link_mintpy_workspace.then_some(Some(s)),
            ..Default::default()
        };
        let _ = update_project_recipe(proj, ifg, &self.data_dir, &req)?;
        Ok(())
    }
}

fn emit_evt(app: &tauri::AppHandle, evt: NisarGslcProgressEvent) {
    if let Ok(v) = serde_json::to_value(evt) {
        crate::emit_host_event(app, NISAR_GSLC_PROGRESS_EVENT, v);
    }
}

fn emit_progress(app: &tauri::AppHandle, stage: &str, p: f64, msg: impl Into<String>) {
    emit_evt(
        app,
        NisarGslcProgressEvent {
            stage: stage.into(),
            progress: Some(p),
            message: Some(msg.into()),
            pair_stem: None,
            completed_pairs: None,
            total_pairs: None,
        },
    );
}

// --- Tauri Command Entrypoints ---

#[tauri::command]
pub async fn preflight_nisar_gslc_pair(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    project_state: tauri::State<'_, InsarProjectRuntimeState>,
    request: NisarGslcPreflightRequest,
) -> Result<NisarGslcPreflightResponse, ShellError> {
    validate_application_window(&window)?;
    let data_dir = resolve_app_data_dir(&state);
    let proj = project_state.inner().clone();
    run_blocking(move || {
        let has_proj_scope = request
            .project_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
            || request
                .root_dir
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
        if has_proj_scope {
            let _ = resolve_canonical_project_root(
                &proj,
                &data_dir,
                request.project_id.as_deref(),
                request.root_dir.as_deref(),
            )?;
        }
        let m_h5 = validate_input_file_path("master_h5", &request.master_h5)?;
        let s_h5 = validate_input_file_path("secondary_h5", &request.secondary_h5)?;
        let (env_prefix, python_exe) =
            resolve_python_for_nisar(&data_dir, request.conda_env_path.as_deref())?;
        let script = materialize_extractor_script(&data_dir)?;
        let ctrl = ProcessTreeController::new();
        let ctx = ExtractorCtx {
            env_prefix: &env_prefix,
            python_exe: &python_exe,
            script: &script,
            freq: validate_frequency(&request.frequency)?,
            pol: validate_polarization(&request.polarization)?,
            aoi_bbox: validate_aoi_bbox(request.aoi_wgs84_bbox)?,
            ctrl: &ctrl,
            stream_registry: None,
        };
        let m = ctx.inspect_allow_large(&m_h5, INSPECT_TIMEOUT, None)?.meta;
        let s = ctx.inspect_allow_large(&s_h5, INSPECT_TIMEOUT, None)?.meta;
        let ov = validate_gslc_grid_pair_streaming(&m, &s)
            .map_err(|e| err(e.code.as_str(), e.message))?;
        let dt = (parse_iso8601_epoch_secs(&s.acq_time_utc)?
            - parse_iso8601_epoch_secs(&m.acq_time_utc)?) as f64
            / 86_400.0;
        if dt == 0.0 {
            return Err(err("NISAR_GSLC_ZERO_BASELINE", "Identical timestamps."));
        }
        let w = [m.wavelength_m, s.wavelength_m]
            .into_iter()
            .find(|v| *v > 0.0 && v.is_finite());
        let wavelength_m = w.unwrap_or(NISAR_L_BAND_DEFAULT_WAVELENGTH_M);
        let mut warnings = Vec::new();
        if ov.overlap_ratio < 0.80 {
            warnings.push(format!(
                "PARTIAL_GSLC_OVERLAP ({:.1}%)",
                ov.overlap_ratio * 100.0
            ));
        }
        if ov.width.saturating_mul(ov.height) > MAX_GSLC_PIXELS {
            warnings.push("STREAMING_TILED_MODE_REQUIRED".to_owned());
        }
        Ok(NisarGslcPreflightResponse {
            ok: true,
            epsg: ov.epsg,
            dx_m: ov.dx,
            dy_m: ov.dy_abs,
            wavelength_m,
            overlap_width: ov.width,
            overlap_height: ov.height,
            overlap_ratio: ov.overlap_ratio,
            temporal_baseline_days: dt,
            pass_direction: m.pass_direction,
            warnings,
        })
    })
    .await
}

/// Cleans up a freshly created timestamped single-pair output directory on ANY failure
/// (both cancellation and non-cancel errors) so `.tile_checkpoints/` never leaks in `03_Ifg_Stacks/`.
fn finalize_fresh_pair_run<T>(
    out_dir: &Path,
    cancelled: bool,
    res: Result<T, ShellError>,
) -> Result<T, ShellError> {
    match res {
        Ok(v) if !cancelled => Ok(v),
        Ok(_) => {
            remove_non_symlink_subdir(out_dir);
            Err(err("NISAR_GSLC_CANCELLED", "Cancelled."))
        }
        Err(e) => {
            remove_non_symlink_subdir(out_dir);
            if cancelled {
                Err(err("NISAR_GSLC_CANCELLED", "Cancelled."))
            } else {
                Err(e)
            }
        }
    }
}

/// Computes the congruent N-epoch global overlap window for streaming SBAS and enforces the
/// mandatory 20% minimum overlap ratio (`NISAR_GSLC_MIN_OVERLAP_RATIO`) and non-zero multilook dims.
fn compute_streaming_sbas_global_overlap(
    metas: &[&GslcGridMeta],
    ml_x: usize,
    ml_y: usize,
) -> Result<GslcOverlapWindow, ShellError> {
    let Some(ref_m) = metas.first().copied() else {
        return Err(err("NISAR_GSLC_INVALID_INPUT", "Need >= 2 epochs."));
    };
    let (ref_x, ref_y, dx, dy) = (ref_m.origin_x, ref_m.origin_y, ref_m.dx, -ref_m.dy);
    let mut gc0 = 0_i64;
    let mut gr0 = 0_i64;
    let mut gc1 = ref_m.width as i64;
    let mut gr1 = ref_m.height as i64;
    for g in metas.iter().skip(1) {
        let sx = ((g.origin_x - ref_x) / dx).round() as i64;
        let sy = ((ref_y - g.origin_y) / dy).round() as i64;
        gc0 = gc0.max(sx);
        gr0 = gr0.max(sy);
        gc1 = gc1.min(sx.saturating_add(g.width as i64));
        gr1 = gr1.min(sy.saturating_add(g.height as i64));
    }
    if gc1 <= gc0 || gr1 <= gr0 {
        return Err(err(
            "NISAR_GSLC_LOW_OVERLAP",
            "Global multi-epoch intersection is empty.",
        ));
    }
    let gw = (gc1 - gc0) as usize;
    let gh = (gr1 - gr0) as usize;
    let area = (gw as f64) * (gh as f64);
    let mut min_ratio = f64::INFINITY;
    for g in metas {
        let r = area / ((g.width as f64) * (g.height as f64));
        min_ratio = min_ratio.min(r);
    }
    if !min_ratio.is_finite() || min_ratio < NISAR_GSLC_MIN_OVERLAP_RATIO {
        return Err(err(
            "NISAR_GSLC_LOW_OVERLAP",
            format!(
                "Global multi-epoch overlap ratio {:.3} below {:.2} minimum.",
                min_ratio, NISAR_GSLC_MIN_OVERLAP_RATIO
            ),
        ));
    }
    if ml_x == 0 || ml_y == 0 || gw / ml_x == 0 || gh / ml_y == 0 {
        return Err(err(
            "NISAR_GSLC_LOW_OVERLAP",
            "Multilooked global multi-epoch intersection has zero dimension.",
        ));
    }
    Ok(GslcOverlapWindow {
        epsg: ref_m.epsg,
        origin_x: ref_x + (gc0 as f64) * dx,
        origin_y: ref_y - (gr0 as f64) * dy,
        dx,
        dy_abs: dy,
        width: gw,
        height: gh,
        master_col_offset: 0,
        master_row_offset: 0,
        secondary_col_offset: 0,
        secondary_row_offset: 0,
        overlap_ratio: min_ratio,
    })
}

#[tauri::command]
pub async fn run_nisar_gslc_pair(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, ApplicationServiceState>,
    project_state: tauri::State<'_, InsarProjectRuntimeState>,
    ifg_state: tauri::State<'_, IfgManifestRuntimeState>,
    request: NisarGslcPairRequest,
) -> Result<NisarGslcPairResponse, ShellError> {
    validate_application_window(&window)?;
    let data_dir = resolve_app_data_dir(&state);
    let (proj, ifg) = (project_state.inner().clone(), ifg_state.inner().clone());
    run_blocking(move || {
        let m_h5 = validate_input_file_path("master_h5", &request.master_h5)?;
        let s_h5 = validate_input_file_path("secondary_h5", &request.secondary_h5)?;
        let common = request.common_opts();
        let proc_opts = request.proc_opts();
        let p = validate_run_params(&common, &proc_opts)?;
        let export_mintpy = request.export_mintpy_compat.unwrap_or(true);
        let rt = JobRuntime::open(&proj, &data_dir, &common, "pair")?;
        let ctx = rt.ctx(&p);
        emit_progress(
            &app,
            "validate_grid",
            0.05,
            "Inspecting GSLC HDF5 metadata...",
        );
        let m_insp = ctx.inspect_allow_large(&m_h5, INSPECT_TIMEOUT, Some(&rt.job.cancel_flag))?;
        let s_insp = ctx.inspect_allow_large(&s_h5, INSPECT_TIMEOUT, Some(&rt.job.cancel_flag))?;
        let ov = validate_gslc_grid_pair_streaming(&m_insp.meta, &s_insp.meta)
            .map_err(|e| err(e.code.as_str(), e.message))?;
        let m_px = m_insp.meta.width.saturating_mul(m_insp.meta.height);
        let s_px = s_insp.meta.width.saturating_mul(s_insp.meta.height);
        let use_streaming =
            p.streaming_mode.unwrap_or(false) || m_px > MAX_GSLC_PIXELS || s_px > MAX_GSLC_PIXELS;

        let d = |g: &GslcGridMeta| {
            g.compact_date()
                .map_err(|e| err("NISAR_GSLC_INVALID_META", e.to_string()))
        };
        let ts = chrono::Utc::now().format("%Y%m%dT%H%M%S");
        let slug = format!(
            "nisar_gslc_{}_{}_{}_{}_{ts}",
            d(&m_insp.meta)?,
            d(&s_insp.meta)?,
            p.freq,
            p.pol
        );
        let out_dir = rt.out_dir(&slug)?;
        let app_cb = app.clone();
        let cb = move |st: StageProgress| {
            let pct = (0.15 + st.fraction.clamp(0.0, 1.0) * 0.85).clamp(0.0, 1.0);
            emit_progress(&app_cb, &st.stage, pct, st.message);
        };

        let res = if use_streaming {
            emit_progress(
                &app,
                "extract_h5",
                0.10,
                "Streaming chunk-aligned HDF5 strips...",
            );
            let m_win = [
                m_insp.slice_row_start + ov.master_row_offset,
                m_insp.slice_row_start + ov.master_row_offset + ov.height,
                m_insp.slice_col_start + ov.master_col_offset,
                m_insp.slice_col_start + ov.master_col_offset + ov.width,
            ];
            let s_win = [
                s_insp.slice_row_start + ov.secondary_row_offset,
                s_insp.slice_row_start + ov.secondary_row_offset + ov.height,
                s_insp.slice_col_start + ov.secondary_col_offset,
                s_insp.slice_col_start + ov.secondary_col_offset + ov.width,
            ];
            let mut m_stream =
                ctx.spawn_strip_reader(&m_h5, Some(m_win), p.ml_y, Some(&rt.job.cancel_flag))?;
            let mut s_stream =
                ctx.spawn_strip_reader(&s_h5, Some(s_win), p.ml_y, Some(&rt.job.cancel_flag))?;
            let backend = create_default_backend(p.tiled_unwrap.backend);
            let params = NisarGslcStreamingParams {
                output_dir: out_dir.clone(),
                protected_inputs: vec![m_h5.clone(), s_h5.clone()],
                multilook_x: p.ml_x,
                multilook_y: p.ml_y,
                coherence_window: [5, 5],
                goldstein: p.goldstein,
                tiled_unwrap: p.tiled_unwrap.clone(),
                export_mintpy_compat: export_mintpy,
                overwrite: true,
                target_window: None,
                tiff_options: StreamingTiffOptions::default(),
                overlap_ratio_override: Some(ov.overlap_ratio),
            };
            let run_res = engine_run_pair_streaming_with_readers(
                &mut m_stream,
                &mut s_stream,
                &params,
                backend.as_ref(),
                Some(&cb),
                Some(&rt.job.cancel_flag),
            )
            .map_err(map_engine_err)
            .and_then(|r| {
                m_stream.finish_stream()?;
                s_stream.finish_stream()?;
                Ok(r)
            });
            finalize_fresh_pair_run(&out_dir, rt.is_cancelled(), run_res)?
        } else {
            let (m_dir, s_dir) = (rt.scratch.0.join("master"), rt.scratch.0.join("secondary"));
            emit_progress(&app, "extract_h5", 0.08, "Extracting master GSLC...");
            let m = rt.extract(&ctx, &m_h5, &m_dir)?;
            emit_progress(&app, "extract_h5", 0.20, "Extracting secondary GSLC...");
            let s = rt.extract(&ctx, &s_h5, &s_dir)?;
            emit_progress(&app, "validate_grid", 0.30, "Validating UTM grid...");
            let _ = validate_gslc_grid_pair(&m, &s).map_err(|e| err(e.code.as_str(), e.message))?;
            let engine_req = NisarGslcIfgRequest {
                master_meta_json: m_dir.join("meta.json"),
                master_complex_bin: m_dir.join("complex_f32.bin"),
                secondary_meta_json: s_dir.join("meta.json"),
                secondary_complex_bin: s_dir.join("complex_f32.bin"),
                output_dir: out_dir.clone(),
                multilook_x: p.ml_x,
                multilook_y: p.ml_y,
                coherence_window: [5, 5],
                goldstein: p.goldstein,
                unwrap: p.unwrap,
                export_mintpy_compat: export_mintpy,
                overwrite: true,
                target_window: None,
                streaming_mode: false,
                tiled_unwrap: None,
            };
            let run_res =
                engine_run_pair_cancellable(&engine_req, Some(&cb), Some(&rt.job.cancel_flag))
                    .map_err(map_engine_err);
            finalize_fresh_pair_run(&out_dir, rt.is_cancelled(), run_res)?
        };
        if rt.is_cancelled() {
            remove_non_symlink_subdir(&out_dir);
            return Err(err("NISAR_GSLC_CANCELLED", "Cancelled."));
        }
        if export_mintpy {
            // Single-pair DInSAR registers its manifest without overwriting
            // the project-level multi-pair SBAS MintPy workspace directory.
            rt.register(
                &proj,
                &ifg,
                &res.output_dir.join("mintpy_compat"),
                &slug,
                request.conda_env_path,
                false,
            )?;
        }
        Ok(build_pair_response(res, &rt.canon_root))
    })
    .await
}

#[tauri::command]
pub async fn run_nisar_gslc_sbas(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, ApplicationServiceState>,
    project_state: tauri::State<'_, InsarProjectRuntimeState>,
    ifg_state: tauri::State<'_, IfgManifestRuntimeState>,
    request: NisarGslcSbasRequest,
) -> Result<NisarGslcSbasResponse, ShellError> {
    validate_application_window(&window)?;
    let data_dir = resolve_app_data_dir(&state);
    let (proj, ifg) = (project_state.inner().clone(), ifg_state.inner().clone());
    run_blocking(move || {
        if !(2..=MAX_SBAS_EPOCHS).contains(&request.epoch_h5_paths.len()) {
            return Err(err(
                "NISAR_GSLC_INVALID_INPUT",
                format!("Need 2..={MAX_SBAS_EPOCHS} epochs."),
            ));
        }
        let h5s: Vec<PathBuf> = request
            .epoch_h5_paths
            .iter()
            .enumerate()
            .map(|(i, r)| validate_input_file_path(&format!("epoch_h5_paths[{i}]"), r))
            .collect::<Result<_, _>>()?;
        let common = request.common_opts();
        let proc_opts = request.proc_opts();
        let p = validate_run_params(&common, &proc_opts)?;
        let max_dt = request.max_temporal_baseline_days.unwrap_or(60.0);
        let k_nearest = request.k_nearest.unwrap_or(3);
        if !max_dt.is_finite() || max_dt <= 0.0 || k_nearest == 0 {
            return Err(err(
                "NISAR_GSLC_INVALID_INPUT",
                "Invalid baseline/k_nearest.",
            ));
        }
        let resume = request.resume_skip_valid.unwrap_or(true);
        let rt = JobRuntime::open(&proj, &data_dir, &common, "sbas")?;
        let ctx = rt.ctx(&p);
        let mut inspected = Vec::with_capacity(h5s.len());
        let mut any_exceeds_64m = false;
        for (i, h5) in h5s.iter().enumerate() {
            let pct = (i as f64 / h5s.len() as f64) * 0.15;
            emit_progress(
                &app,
                "validate_grid",
                pct,
                format!("Inspecting epoch {}/{}...", i + 1, h5s.len()),
            );
            let info = ctx.inspect_allow_large(h5, INSPECT_TIMEOUT, Some(&rt.job.cancel_flag))?;
            if info.meta.width.saturating_mul(info.meta.height) > MAX_GSLC_PIXELS {
                any_exceeds_64m = true;
            }
            let secs = parse_iso8601_epoch_secs(&info.meta.acq_time_utc)?;
            inspected.push((h5.clone(), info, secs));
        }
        let use_streaming = p.streaming_mode.unwrap_or(false) || any_exceeds_64m;
        let sig = compute_sbas_signature(&h5s, &p, max_dt, k_nearest, use_streaming);
        let slug = format!("nisar_gslc_sbas_{}_{}", p.freq, p.pol);
        let out_dir = rt.out_dir(&slug)?;
        let effective_resume = prepare_sbas_output_dir(&out_dir, &sig, resume)?;

        let rep = if use_streaming {
            // Streaming SBAS: zero upfront N * 2.3 GB complex_f32.bin staging!
            // Stream each required pair on demand directly from Zone-R HDF5 files.
            run_streaming_h5_sbas(
                &inspected,
                &ctx,
                &p,
                max_dt,
                k_nearest,
                &out_dir,
                &sig,
                effective_resume,
                &app,
                Some(&rt.job.cancel_flag),
            )?
        } else {
            let mut epochs = Vec::with_capacity(h5s.len());
            for (i, h5) in h5s.iter().enumerate() {
                let pct = 0.15 + (i as f64 / h5s.len() as f64) * 0.25;
                emit_progress(
                    &app,
                    "extract_h5",
                    pct,
                    format!("Epoch {}/{}...", i + 1, h5s.len()),
                );
                let ep = rt.scratch.0.join(format!("epoch_{i:03}"));
                let _ = rt.extract(&ctx, h5, &ep)?;
                epochs.push(NisarGslcEpochInput {
                    meta_json: ep.join("meta.json"),
                    complex_bin: ep.join("complex_f32.bin"),
                });
            }
            let engine_req = EngineSbasRequest {
                epochs,
                output_dir: out_dir.clone(),
                max_temporal_baseline_days: max_dt,
                k_nearest,
                multilook_x: p.ml_x,
                multilook_y: p.ml_y,
                coherence_window: [5, 5],
                goldstein: p.goldstein,
                unwrap: p.unwrap,
                export_mintpy_compat: true,
                resume_skip_valid: effective_resume,
                overwrite: !effective_resume,
                streaming_mode: false,
                tiled_unwrap: None,
            };
            let app_cb = app.clone();
            let cb = move |st: StageProgress| {
                let is_pair_step =
                    matches!(st.stage.as_str(), "sbas_pair_done" | "sbas_resume_skip");
                let stage = if is_pair_step {
                    "export_geotiff"
                } else {
                    st.stage.as_str()
                };
                let pct = (0.40 + st.fraction.clamp(0.0, 1.0) * 0.60).clamp(0.0, 1.0);
                let (pair_stem, completed_pairs, total_pairs) = if is_pair_step {
                    parse_sbas_progress_message(&st.message)
                } else {
                    (None, None, None)
                };
                emit_evt(
                    &app_cb,
                    NisarGslcProgressEvent {
                        stage: stage.to_owned(),
                        progress: Some(pct),
                        message: Some(st.message),
                        pair_stem,
                        completed_pairs,
                        total_pairs,
                    },
                );
            };
            match engine_run_sbas_cancellable(&engine_req, Some(&cb), Some(&rt.job.cancel_flag)) {
                Ok(r) => r,
                Err(e) => {
                    if rt.is_cancelled() {
                        return Err(err("NISAR_GSLC_CANCELLED", "Cancelled."));
                    }
                    return Err(map_engine_err(e));
                }
            }
        };
        if rt.is_cancelled() {
            return Err(err("NISAR_GSLC_CANCELLED", "Cancelled."));
        }
        let active_stems: HashSet<String> = rep
            .pairs
            .iter()
            .flat_map(|pr| {
                let mut names = vec![pr.pair_stem.clone()];
                if let Some(bn) = Path::new(&pr.pair_dir).file_name().and_then(|s| s.to_str()) {
                    names.push(bn.to_owned());
                }
                names
            })
            .collect();
        prune_stale_sbas_pairs(&out_dir, Path::new(&rep.mintpy_ready_dir), &active_stems);
        write_sbas_signature(&out_dir, &sig)?;
        rt.register(
            &proj,
            &ifg,
            Path::new(&rep.mintpy_ready_dir),
            &slug,
            request.conda_env_path,
            true,
        )?;
        emit_evt(
            &app,
            NisarGslcProgressEvent {
                stage: "done".into(),
                progress: Some(1.0),
                message: Some("SBAS complete.".into()),
                pair_stem: None,
                completed_pairs: Some(rep.completed_pairs + rep.resumed_pairs),
                total_pairs: Some(rep.pair_count),
            },
        );
        Ok(NisarGslcSbasResponse {
            output_dir: rep.output_dir,
            pair_count: rep.pair_count,
            completed_pairs: rep.completed_pairs,
            resumed_pairs: rep.resumed_pairs,
            mintpy_ready_dir: rep.mintpy_ready_dir,
            warnings: rep.warnings,
        })
    })
    .await
}

#[allow(clippy::too_many_arguments)]
fn run_streaming_h5_sbas(
    raw_epochs: &[(PathBuf, InspectedGslc, i64)],
    ctx: &ExtractorCtx<'_>,
    p: &ValidatedRunParams,
    max_dt: f64,
    k_nearest: usize,
    out_dir: &Path,
    sbas_sig: &str,
    resume_skip_valid: bool,
    app: &tauri::AppHandle,
    cancel: Option<&AtomicBool>,
) -> Result<NisarGslcSbasReport, ShellError> {
    let t0 = Instant::now();
    let mut epochs: Vec<(PathBuf, InspectedGslc, i64)> = raw_epochs.to_vec();
    epochs.sort_by_key(|e| e.2);
    for ep in epochs.iter().skip(1) {
        validate_gslc_grid_pair_streaming(&epochs[0].1.meta, &ep.1.meta)
            .map_err(|e| err(e.code.as_str(), e.message))?;
    }
    // Compute congruent global multi-epoch intersection enforcing >=20% min overlap ratio.
    let meta_refs: Vec<&GslcGridMeta> = epochs.iter().map(|e| &e.1.meta).collect();
    let global_ov = compute_streaming_sbas_global_overlap(&meta_refs, p.ml_x, p.ml_y)?;
    let (dx, dy, gw, gh) = (
        global_ov.dx,
        global_ov.dy_abs,
        global_ov.width,
        global_ov.height,
    );

    let mut pairs = Vec::new();
    let mut seen_stems = HashSet::new();
    for i in 0..epochs.len() {
        let mut conn = 0usize;
        for j in (i + 1)..epochs.len() {
            let dt = (epochs[j].2 - epochs[i].2) as f64 / 86_400.0;
            if conn < k_nearest && dt > 0.0 && dt <= max_dt {
                validate_gslc_grid_pair_streaming(&epochs[i].1.meta, &epochs[j].1.meta)
                    .map_err(|e| err(e.code.as_str(), e.message))?;
                let mt = epochs[i]
                    .1
                    .meta
                    .compact_timestamp()
                    .map_err(map_engine_err)?;
                let st = epochs[j]
                    .1
                    .meta
                    .compact_timestamp()
                    .map_err(map_engine_err)?;
                let d_days = dt.abs().round().clamp(0.0, 999.0) as u32;
                let pair_stem = format!("NISAR_{mt}_{st}_{}_{}P{d_days:03}", p.freq, p.pol);
                if !seen_stems.insert(pair_stem.clone()) {
                    return Err(err(
                        "NISAR_GSLC_INVALID_INPUT",
                        format!("Duplicate SBAS pair_stem '{pair_stem}'."),
                    ));
                }
                pairs.push((i, j, dt, pair_stem));
                conn += 1;
            }
        }
    }
    if pairs.is_empty() {
        return Err(err("NISAR_GSLC_INVALID_INPUT", "No SBAS pairs formed."));
    }

    fs::create_dir_all(out_dir).map_err(io_err)?;
    let mp_root = out_dir.join("mintpy_ready");
    fs::create_dir_all(&mp_root).map_err(io_err)?;
    let backend = create_default_backend(p.tiled_unwrap.backend);

    let mut summaries = Vec::with_capacity(pairs.len());
    let mut completed_pairs = 0usize;
    let mut resumed_pairs = 0usize;
    let mut warnings = Vec::new();
    let total_pairs = pairs.len();

    for (idx, (mi, si, dt, pair_stem)) in pairs.into_iter().enumerate() {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Err(err("NISAR_GSLC_CANCELLED", "Cancelled."));
        }
        let pdir = out_dir.join(&pair_stem);
        let done_p = pdir.join(NISAR_GSLC_PAIR_DONE_FILENAME);
        let marker = format!("{pair_stem}|{sbas_sig}");
        let cached_qc = if resume_skip_valid {
            verify_completed_sbas_pair(&pdir, &mp_root, &pair_stem, &marker, true)
        } else {
            None
        };

        let (qc, was_resumed) = if let Some(qc) = cached_qc {
            resumed_pairs += 1;
            (qc, true)
        } else {
            let (m_h5, m_insp, _) = &epochs[mi];
            let (s_h5, s_insp, _) = &epochs[si];
            let m_c0 = ((global_ov.origin_x - m_insp.meta.origin_x) / dx).round() as usize;
            let m_r0 = ((m_insp.meta.origin_y - global_ov.origin_y) / dy).round() as usize;
            let s_c0 = ((global_ov.origin_x - s_insp.meta.origin_x) / dx).round() as usize;
            let s_r0 = ((s_insp.meta.origin_y - global_ov.origin_y) / dy).round() as usize;
            let m_win = [
                m_insp.slice_row_start + m_r0,
                m_insp.slice_row_start + m_r0 + gh,
                m_insp.slice_col_start + m_c0,
                m_insp.slice_col_start + m_c0 + gw,
            ];
            let s_win = [
                s_insp.slice_row_start + s_r0,
                s_insp.slice_row_start + s_r0 + gh,
                s_insp.slice_col_start + s_c0,
                s_insp.slice_col_start + s_c0 + gw,
            ];
            let mut m_stream = ctx.spawn_strip_reader(m_h5, Some(m_win), p.ml_y, cancel)?;
            let mut s_stream = ctx.spawn_strip_reader(s_h5, Some(s_win), p.ml_y, cancel)?;
            let params = NisarGslcStreamingParams {
                output_dir: pdir.clone(),
                protected_inputs: vec![m_h5.clone(), s_h5.clone()],
                multilook_x: p.ml_x,
                multilook_y: p.ml_y,
                coherence_window: [5, 5],
                goldstein: p.goldstein,
                tiled_unwrap: p.tiled_unwrap.clone(),
                export_mintpy_compat: true,
                overwrite: true,
                target_window: None,
                tiff_options: StreamingTiffOptions::default(),
                overlap_ratio_override: Some(global_ov.overlap_ratio),
            };
            let res = engine_run_pair_streaming_with_readers(
                &mut m_stream,
                &mut s_stream,
                &params,
                backend.as_ref(),
                None,
                cancel,
            )
            .map_err(map_engine_err)?;
            m_stream.finish_stream()?;
            s_stream.finish_stream()?;
            if let Some(ref mp) = res.mintpy_pair_dir {
                let dst = mp_root.join(&pair_stem);
                stage_mintpy_pair_atomic(mp, &dst).map_err(map_engine_err)?;
            }
            write_atomic_file_synced(&done_p, marker.as_bytes()).map_err(map_engine_err)?;
            completed_pairs += 1;
            warnings.extend(res.qc_report.warnings.clone());
            (res.qc_report, false)
        };

        let pct = (0.15 + ((idx + 1) as f64 / total_pairs.max(1) as f64) * 0.85).clamp(0.0, 1.0);
        emit_evt(
            app,
            NisarGslcProgressEvent {
                stage: "export_geotiff".into(),
                progress: Some(pct),
                message: Some(format!("{pair_stem}|{}|{total_pairs}", idx + 1)),
                pair_stem: Some(pair_stem.clone()),
                completed_pairs: Some(idx + 1),
                total_pairs: Some(total_pairs),
            },
        );
        summaries.push(NisarGslcSbasPairSummary {
            pair_stem,
            temporal_baseline_days: dt,
            resumed: was_resumed,
            mean_coherence: qc.mean_coherence,
            unwrapped_valid_ratio: qc.unwrap_qc.unwrapped_valid_ratio,
            pair_dir: pdir.display().to_string(),
        });
    }

    let report = NisarGslcSbasReport {
        schema_version: NISAR_GSLC_STREAM_SCHEMA_VERSION,
        output_dir: out_dir.display().to_string(),
        mintpy_ready_dir: mp_root.display().to_string(),
        epoch_count: epochs.len(),
        pair_count: total_pairs,
        completed_pairs,
        resumed_pairs,
        pairs: summaries,
        warnings,
        total_elapsed_ms: t0.elapsed().as_millis() as u64,
    };
    let jb = serde_json::to_vec_pretty(&report).map_err(io_err)?;
    write_atomic_file_synced(&out_dir.join(NISAR_GSLC_SBAS_QC_FILENAME), &jb)
        .map_err(map_engine_err)?;
    Ok(report)
}

#[tauri::command]
pub async fn cancel_nisar_gslc_job(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    project_state: tauri::State<'_, InsarProjectRuntimeState>,
    request: NisarGslcCancelRequest,
) -> Result<NisarGslcCancelResponse, ShellError> {
    validate_application_window(&window)?;
    let data_dir = resolve_app_data_dir(&state);
    let (project_id, _) = resolve_canonical_project_root(
        &project_state,
        &data_dir,
        request.project_id.as_deref(),
        request.root_dir.as_deref(),
    )?;
    Ok(NisarGslcCancelResponse {
        cancelled: cancel_job_by_key(&project_id),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_dir(tag: &str) -> PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("t")
            .as_nanos();
        let d =
            std::env::temp_dir().join(format!("eostage_nisar_{tag}_{}_{n}", std::process::id()));
        fs::create_dir_all(&d).expect("mkdir");
        d
    }

    #[test]
    fn wire_json_serde_parity_matches_nisar_gslc_client_ts() {
        let pre: NisarGslcPreflightRequest = serde_json::from_str(
            r#"{"project_id":"p","root_dir":"/tmp/p","master_h5":"/tmp/m.h5","secondary_h5":"/tmp/s.h5","frequency":"A","polarization":"HH","aoi_wgs84_bbox":[90.25,29.5,91.75,30.5],"conda_env_path":"/opt/env"}"#,
        ).expect("pre");
        assert_eq!(pre.frequency, "A");
        assert_eq!(pre.aoi_wgs84_bbox, Some([90.25, 29.5, 91.75, 30.5]));
        let pv = serde_json::to_value(NisarGslcPreflightResponse {
            ok: true,
            epsg: 32645,
            dx_m: 20.0,
            dy_m: 20.0,
            wavelength_m: NISAR_L_BAND_DEFAULT_WAVELENGTH_M,
            overlap_width: 512,
            overlap_height: 512,
            overlap_ratio: 1.0,
            temporal_baseline_days: 12.0,
            pass_direction: "ASCENDING".into(),
            warnings: vec![],
        })
        .expect("pv");
        for k in "ok epsg dx_m dy_m wavelength_m overlap_width overlap_height overlap_ratio temporal_baseline_days pass_direction warnings".split(' ') {
            assert!(pv.get(k).is_some(), "missing {k}");
        }
        let pair: NisarGslcPairRequest = serde_json::from_str(
            r#"{"master_h5":"/tmp/m.h5","secondary_h5":"/tmp/s.h5","frequency":"A","polarization":"VV","multilook_x":4,"multilook_y":4,"goldstein_enabled":true,"unwrap_method":"mcf","coherence_threshold":0.3,"export_mintpy_compat":true}"#,
        ).expect("pair");
        let sbas: NisarGslcSbasRequest = serde_json::from_str(
            r#"{"epoch_h5_paths":["/tmp/e1.h5","/tmp/e2.h5"],"frequency":"B","polarization":"HH","max_temporal_baseline_days":48.5,"k_nearest":2,"resume_skip_valid":true}"#,
        ).expect("sbas");
        let evt = serde_json::to_value(NisarGslcProgressEvent {
            stage: "unwrap".into(),
            progress: Some(0.75),
            message: Some("MCF".into()),
            pair_stem: Some("NISAR_20260112_20260124".into()),
            completed_pairs: Some(1),
            total_pairs: Some(3),
        })
        .expect("evt");
        assert_eq!(
            (
                pair.multilook_x,
                pair.coherence_threshold,
                sbas.epoch_h5_paths.len(),
                sbas.max_temporal_baseline_days
            ),
            (Some(4), Some(0.3), 2, Some(48.5))
        );
        assert_eq!(evt["stage"], "unwrap");
        assert_eq!(evt["completed_pairs"], 1);
    }

    #[test]
    fn artifact_entry_maps_engine_fields_to_frontend_wire_fields() {
        let e = EngineArtifactEntry {
            rel_path: "unwrapped_phase_utm.tif".into(),
            bytes: 16_384,
            sha256: "deadbeef".into(),
        };
        let v = serde_json::to_value(map_artifact_entry(e)).expect("ser");
        assert_eq!(v["relative_path"], "unwrapped_phase_utm.tif");
        assert_eq!(v["size_bytes"], 16_384);
        assert_eq!(v["sha256"], "deadbeef");
        assert!(v.get("rel_path").is_none() && v.get("bytes").is_none());
    }

    #[test]
    fn input_validators_reject_invalid_freq_pol_aoi_and_unsafe_paths() {
        assert_eq!(validate_frequency("a").expect("A"), "A");
        assert_eq!(validate_polarization("hh").expect("HH"), "HH");
        assert_eq!(
            validate_frequency("C").expect_err("bad freq").code,
            "NISAR_GSLC_PASS_OR_FREQ_MISMATCH"
        );
        assert_eq!(
            validate_polarization("HV").expect_err("bad pol").code,
            "NISAR_GSLC_POL_UNSUPPORTED"
        );
        assert!(validate_aoi_bbox(Some([90.0, 29.0, 91.0, 30.0])).is_ok());
        assert!(validate_aoi_bbox(Some([f64::NAN, 29.0, 91.0, 30.0])).is_err());
        assert!(validate_aoi_bbox(Some([91.0, 29.0, 90.0, 30.0])).is_err());
        for bad in [
            "relative/env",
            "/opt/../etc",
            "\\\\server\\share\\env",
            "/opt/conda\n/env",
        ] {
            assert!(validate_conda_env_path(bad).is_err());
        }
        for bad in [
            "/tmp/../etc/passwd",
            "relative.h5",
            "\\\\host\\share\\a.h5",
            "/tmp/bad\x00.h5",
        ] {
            assert!(validate_input_file_path("master_h5", bad).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn materialize_extractor_script_rejects_symlink_escape() {
        let (base, outside) = (temp_test_dir("sym_base"), temp_test_dir("sym_out"));
        std::os::unix::fs::symlink(&outside, base.join("nisar_gslc")).expect("symlink");
        let e = materialize_extractor_script(&base).expect_err("reject");
        assert_eq!(e.code, "NISAR_GSLC_UNSAFE_PATH");
        let _ = (fs::remove_dir_all(&base), fs::remove_dir_all(&outside));
    }

    #[test]
    fn active_job_guard_rejects_concurrent_duplicate_cross_engine_and_supports_cancellation() {
        let key = format!("test_nisar_job_{}", std::process::id());
        let (job, guard) = try_claim_job(&key).expect("claim");
        assert_eq!(
            try_claim_job(&key).err().expect("dup").code,
            "NISAR_GSLC_BUSY"
        );
        // Cross-engine contention with insar_burst_l2_cmd on same project_id must fail.
        assert!(try_claim_dinsar_run(&key).is_err());
        assert!(
            cancel_job_by_key(&key)
                && job.cancel_flag.load(Ordering::SeqCst)
                && job.process_ctrl.is_cancelled()
        );
        drop(guard);
        assert!(!cancel_job_by_key(&key));
        // If Sentinel-1 L2 engine holds the project lock, NISAR GSLC must reject as busy.
        let s1_guard = try_claim_dinsar_run(&key).expect("s1 claim");
        assert_eq!(
            try_claim_job(&key).err().expect("cross busy").code,
            "NISAR_GSLC_BUSY"
        );
        drop(s1_guard);
        assert!(try_claim_job(&key).is_ok());
    }

    #[test]
    fn extract_nisar_error_code_preserves_embedded_codes_and_falls_back() {
        assert_eq!(
            extract_nisar_error_code("InvalidInput: NISAR_GSLC_CRS_MISMATCH: epsg differs"),
            "NISAR_GSLC_CRS_MISMATCH"
        );
        assert_eq!(
            extract_nisar_error_code("NISAR_GSLC_CANCELLED: aborted"),
            "NISAR_GSLC_CANCELLED"
        );
        assert_eq!(
            extract_nisar_error_code("generic io failure"),
            "NISAR_GSLC_RUN_FAILED"
        );
    }

    #[test]
    fn sbas_signature_invalidates_stale_outputs_and_prunes_removed_pairs() {
        let base = temp_test_dir("sbas_sig");
        let out_dir = base.join("nisar_gslc_sbas_A_HH");
        // Real SBAS output layout writes pair directories directly under `out_dir/<pair_stem>`.
        let stale_pair = out_dir.join("NISAR_20260101_20260113");
        let keep_pair = out_dir.join("NISAR_20260112_20260124");
        let stale_mp = out_dir.join("mintpy_ready").join("NISAR_20260101_20260113");
        let keep_mp = out_dir.join("mintpy_ready").join("NISAR_20260112_20260124");
        fs::create_dir_all(&stale_pair).expect("mk1");
        fs::create_dir_all(&keep_pair).expect("mk2");
        fs::create_dir_all(&stale_mp).expect("mk3");
        fs::create_dir_all(&keep_mp).expect("mk4");
        fs::write(out_dir.join(NISAR_GSLC_SBAS_QC_FILENAME), "{}").expect("qc");
        write_sbas_signature(&out_dir, "sig-old").expect("sig");

        // Matching signature preserves resume=true.
        assert!(prepare_sbas_output_dir(&out_dir, "sig-old", true).expect("prep match"));
        assert!(stale_pair.is_dir() && keep_pair.is_dir());

        // Pruning removes stale pairs directly under `out_dir` AND `mintpy_ready`,
        // while preserving `mintpy_ready` container and active pair stems.
        let active: HashSet<String> = ["NISAR_20260112_20260124".to_owned()].into_iter().collect();
        prune_stale_sbas_pairs(&out_dir, &out_dir.join("mintpy_ready"), &active);
        assert!(!stale_pair.exists() && !stale_mp.exists());
        assert!(keep_pair.is_dir() && keep_mp.is_dir());

        // Changed signature deletes old signature + QC FIRST, disables resume, and wipes old pairs.
        assert!(!prepare_sbas_output_dir(&out_dir, "sig-new", true).expect("prep mismatch"));
        assert!(!out_dir.join(SBAS_SIGNATURE_FILENAME).exists());
        assert!(!out_dir.join(NISAR_GSLC_SBAS_QC_FILENAME).exists());
        assert!(!keep_pair.exists() && !keep_mp.exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sweep_orphan_scratch_dirs_removes_stale_scratch_only() {
        let base = temp_test_dir("sweep_scratch");
        let stacks = base.join("03_Ifg_Stacks");
        let orphan = stacks.join(".nisar_gslc_scratch_pair_999_0_123");
        let keep = stacks.join("nisar_gslc_20260112_20260124_A_HH_20261227T120000");
        fs::create_dir_all(&orphan).expect("mk orphan");
        fs::create_dir_all(&keep).expect("mk keep");
        sweep_orphan_scratch_dirs(&base);
        assert!(!orphan.exists());
        assert!(keep.is_dir());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn parse_sbas_progress_message_extracts_pair_counters() {
        let (stem, done, total) = parse_sbas_progress_message("NISAR_20260112_20260124_A_HH|2|5");
        assert_eq!(stem.as_deref(), Some("NISAR_20260112_20260124_A_HH"));
        assert_eq!((done, total), (Some(2), Some(5)));
        assert_eq!(
            parse_sbas_progress_message("plain message"),
            (None, None, None)
        );
    }

    #[test]
    fn synthetic_gslc_pair_executes_and_maps_wire_response_with_overlays() {
        let base = temp_test_dir("synth_pair");
        let canon = fs::canonicalize(&base).expect("canon");
        let stage = |name: &str, acq: &str, slope: f64| -> (PathBuf, PathBuf) {
            let meta = format!(
                r#"{{"epsg":32645,"origin_x":500000,"origin_y":3400000,"dx":20,"dy":-20,"width":32,"height":32,"wavelength_m":{NISAR_L_BAND_DEFAULT_WAVELENGTH_M},"pass_direction":"ASCENDING","track":128,"frame":42,"frequency":"A","polarization":"HH","acq_time_utc":"{acq}","incidence_deg":38,"heading_deg":-12}}"#
            );
            let (mp, bp) = (
                canon.join(format!("{name}.json")),
                canon.join(format!("{name}.bin")),
            );
            fs::write(&mp, meta).expect("write");
            let mut raw = Vec::with_capacity(32 * 32 * 8);
            for i in 0..(32 * 32) {
                let phi = slope * ((i / 32) + (i % 32)) as f64;
                raw.extend_from_slice(&(phi.cos() as f32).to_le_bytes());
                raw.extend_from_slice(&(phi.sin() as f32).to_le_bytes());
            }
            fs::write(&bp, raw).expect("write bin");
            (mp, bp)
        };
        let (m_meta, m_bin) = stage("master", "2026-01-12T01:00:00Z", 0.0);
        let (s_meta, s_bin) = stage("secondary", "2026-01-24T01:00:00Z", -0.04);
        let req = NisarGslcIfgRequest {
            master_meta_json: m_meta,
            master_complex_bin: m_bin,
            secondary_meta_json: s_meta,
            secondary_complex_bin: s_bin,
            output_dir: canon.join("out_pair"),
            multilook_x: 1,
            multilook_y: 1,
            coherence_window: [3, 3],
            goldstein: GoldsteinConfig {
                enabled: false,
                ..Default::default()
            },
            unwrap: UnwrapConfig {
                method: UnwrapMethod::Mcf,
                coherence_threshold: 0.25,
                min_component_pixels: 16,
                ..Default::default()
            },
            export_mintpy_compat: true,
            overwrite: true,
            target_window: None,
            streaming_mode: false,
            tiled_unwrap: None,
        };
        // Cooperative cancellation before pair starts must abort cleanly.
        let cancel_now = AtomicBool::new(true);
        let cancelled_err =
            engine_run_pair_cancellable(&req, None, Some(&cancel_now)).expect_err("must cancel");
        assert_eq!(
            extract_nisar_error_code(&cancelled_err.to_string()),
            "NISAR_GSLC_CANCELLED"
        );

        let resp = build_pair_response(
            engine_run_pair_cancellable(&req, None, None).expect("pair"),
            &canon,
        );
        assert!(resp.mintpy_pair_dir.is_some() && resp.qc_report.0.epsg == 32645);
        assert_eq!(resp.qc_report.0.unwrap_qc.unwrap_method, UnwrapMethod::Mcf);
        let urls = [
            &resp.map_overlay_los_3857_data_url,
            &resp.map_overlay_phase_3857_data_url,
            &resp.map_overlay_coh_3857_data_url,
        ];
        assert!(urls.iter().all(|u| u
            .as_deref()
            .is_some_and(|s| s.starts_with("data:image/png;base64,"))));
        let wire = serde_json::to_value(&resp).expect("ser");
        let art = &wire["qc_report"]["artifacts"][0];
        assert_eq!(wire["qc_report"]["unwrap_qc"]["unwrap_method"], "mcf");
        assert!(
            art["relative_path"].is_string()
                && art["size_bytes"].is_u64()
                && art["sha256"].is_string()
        );
        assert!(art.get("rel_path").is_none() && art.get("bytes").is_none());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn parse_extractor_json_line_skips_leading_warning_noise() {
        let noisy = "UserWarning: HDF5\n{\"ok\":false,\"error_code\":\"NISAR_GSLC_OOM_GUARD\",\"message\":\"big\"}\n";
        let v: serde_json::Value =
            serde_json::from_str(parse_extractor_json_line(noisy).expect("line")).expect("json");
        assert_eq!(v["ok"], false);
        assert_eq!(v["error_code"], "NISAR_GSLC_OOM_GUARD");
    }

    #[test]
    fn validate_conda_env_path_allows_windows_verbatim_disk_and_rejects_unc_and_device() {
        let ok = validate_conda_env_path(r"\\?\C:\conda\envs\nisar").expect("allow disk verbatim");
        assert_eq!(ok, PathBuf::from(r"C:\conda\envs\nisar"));
        assert_eq!(
            normalize_windows_verbatim_path(Path::new(r"\\?\D:\data\gslc.h5")),
            PathBuf::from(r"D:\data\gslc.h5")
        );
        for bad in [
            r"\\?\UNC\server\share\env",
            r"\\.\PhysicalDrive0",
            r"\\server\share\env",
            "//server/share/env",
        ] {
            let e = validate_conda_env_path(bad).expect_err("must reject UNC/device");
            assert_eq!(e.code, "NISAR_GSLC_UNSAFE_PATH");
        }
    }

    #[test]
    fn select_h5py_conda_env_fails_closed_when_no_env_has_h5py() {
        let mk = |name: &str, pkgs: &[&str]| ExternalCondaEnvInfo {
            id: name.to_owned(),
            name: name.to_owned(),
            source: "test".to_owned(),
            env_prefix: format!("/opt/{name}"),
            python_path: format!("/opt/{name}/bin/python"),
            python_version: Some("3.11".to_owned()),
            geo_packages: pkgs.iter().map(|s| (*s).to_owned()).collect(),
            verified: true,
            detail: String::new(),
        };
        let no_h5py = vec![mk("base", &["numpy"]), mk("mintpy_only", &["mintpy"])];
        assert!(select_h5py_conda_env(&no_h5py, Some("base")).is_none());

        let with_h5py = vec![mk("base", &["numpy"]), mk("nisar", &["h5py", "mintpy"])];
        assert_eq!(
            select_h5py_conda_env(&with_h5py, Some("base")).map(|e| e.name.as_str()),
            Some("nisar")
        );
    }

    #[cfg(unix)]
    #[test]
    fn sweep_orphan_scratch_dirs_skips_symlinked_stacks_container() {
        let base = temp_test_dir("sweep_symlink_container");
        let outside = temp_test_dir("sweep_outside");
        let sentinel = outside.join(".nisar_gslc_scratch_pair_1_0_0");
        fs::create_dir_all(&sentinel).expect("mk sentinel");
        std::os::unix::fs::symlink(&outside, base.join("03_Ifg_Stacks")).expect("symlink");

        sweep_orphan_scratch_dirs(&base);
        assert!(
            sentinel.is_dir(),
            "must not traverse symlinked 03_Ifg_Stacks"
        );

        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn prune_stale_sbas_pairs_preserves_mintpy_aligned_and_workspace_dirs() {
        let base = temp_test_dir("prune_preserve_ws");
        let out_dir = base.join("nisar_gslc_sbas_A_HH");
        let mp_ready = out_dir.join("mintpy_ready");

        // Active and stale NISAR pair directories.
        let active_pair = out_dir.join("NISAR_20260112_20260124");
        let active_mp = mp_ready.join("NISAR_20260112_20260124");
        let stale_named_pair = out_dir.join("NISAR_20260101_20260113");
        let stale_named_mp = mp_ready.join("NISAR_20260101_20260113");
        let stale_marker_mp = mp_ready.join("legacy_custom_pair");

        // Protected MintPy / workspace / user directories that MUST survive pruning.
        let mp_mintpy = mp_ready.join("mintpy");
        let mp_aligned = mp_ready.join("aligned");
        let mp_eostage = mp_ready.join(".eostage");
        let mp_pic = mp_ready.join("pic");
        let mp_inputs = mp_ready.join("inputs");
        let mp_user_notes = mp_ready.join("user_notes");
        let out_user_notes = out_dir.join("custom_exports");

        for d in [
            &active_pair,
            &active_mp,
            &stale_named_pair,
            &stale_named_mp,
            &stale_marker_mp,
            &mp_mintpy,
            &mp_aligned,
            &mp_eostage,
            &mp_pic,
            &mp_inputs,
            &mp_user_notes,
            &out_user_notes,
        ] {
            fs::create_dir_all(d).expect("mkdir");
        }
        // Put a recognized pair marker inside `legacy_custom_pair` so marker-based pruning catches it.
        fs::write(
            stale_marker_mp.join("legacy_custom_pair_unw_phase.tif"),
            b"stub",
        )
        .expect("w");
        // Put sentinel files inside protected workspace dirs.
        fs::write(mp_mintpy.join("smallbaselineApp.cfg"), b"cfg").expect("cfg");
        fs::write(mp_aligned.join("clip_manifest.json"), b"{}").expect("clip");

        let active: HashSet<String> = ["NISAR_20260112_20260124".to_owned()].into_iter().collect();
        prune_stale_sbas_pairs(&out_dir, &mp_ready, &active);

        assert!(active_pair.is_dir() && active_mp.is_dir());
        assert!(
            !stale_named_pair.exists(),
            "stale out_dir pair must be pruned"
        );
        assert!(
            !stale_named_mp.exists(),
            "stale mintpy_ready pair must be pruned"
        );
        assert!(
            !stale_marker_mp.exists(),
            "stale marker pair must be pruned"
        );

        assert!(
            mp_mintpy.join("smallbaselineApp.cfg").is_file(),
            "mintpy/ must survive"
        );
        assert!(
            mp_aligned.join("clip_manifest.json").is_file(),
            "aligned/ must survive"
        );
        assert!(mp_eostage.is_dir(), ".eostage/ must survive");
        assert!(mp_pic.is_dir(), "pic/ must survive");
        assert!(mp_inputs.is_dir(), "inputs/ must survive");
        assert!(
            mp_user_notes.is_dir(),
            "user subdir in mintpy_ready must survive"
        );
        assert!(
            out_user_notes.is_dir(),
            "user subdir in out_dir must survive"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn streaming_request_wire_options_and_v2_qc_report_serialization() {
        let pair: NisarGslcPairRequest = serde_json::from_str(
            r#"{"master_h5":"/tmp/m.h5","secondary_h5":"/tmp/s.h5","frequency":"A","polarization":"HH","streaming_mode":true,"tile_size":1024,"tile_overlap":128,"ram_budget_mb":2048,"unwrapper_backend":"rust_mcf_tile"}"#,
        )
        .expect("pair streaming");
        let common = pair.common_opts();
        let proc_opts = pair.proc_opts();
        let validated = validate_run_params(&common, &proc_opts).expect("validate streaming");
        assert_eq!(validated.streaming_mode, Some(true));
        assert_eq!(validated.tiled_unwrap.tile_size, 1024);
        assert_eq!(validated.tiled_unwrap.tile_overlap, 128);
        assert_eq!(validated.tiled_unwrap.ram_budget_mb, 2048);

        // Invalid tile_overlap (2*overlap >= tile_size) must fail closed.
        let bad_pair: NisarGslcPairRequest = serde_json::from_str(
            r#"{"master_h5":"/tmp/m.h5","secondary_h5":"/tmp/s.h5","frequency":"A","polarization":"HH","streaming_mode":true,"tile_size":512,"tile_overlap":256}"#,
        )
        .expect("bad pair");
        assert!(validate_run_params(&bad_pair.common_opts(), &bad_pair.proc_opts()).is_err());

        // End-to-end streaming pair with tiled unwrap populates v2 QC fields on wire response.
        let base = temp_test_dir("synth_stream_pair");
        let canon = fs::canonicalize(&base).expect("canon");
        let (w, h) = (128usize, 128usize);
        let stage = |name: &str, acq: &str, slope: f64| -> (PathBuf, PathBuf) {
            let meta = format!(
                r#"{{"epsg":32645,"origin_x":500000,"origin_y":3400000,"dx":20,"dy":-20,"width":{w},"height":{h},"wavelength_m":{NISAR_L_BAND_DEFAULT_WAVELENGTH_M},"pass_direction":"ASCENDING","track":128,"frame":42,"frequency":"A","polarization":"HH","acq_time_utc":"{acq}","incidence_deg":38,"heading_deg":-12}}"#
            );
            let (mp, bp) = (
                canon.join(format!("{name}.json")),
                canon.join(format!("{name}.bin")),
            );
            fs::write(&mp, meta).expect("write");
            let mut raw = Vec::with_capacity(w * h * 8);
            for r in 0..h {
                for c in 0..w {
                    let phi = slope * (r + c) as f64;
                    raw.extend_from_slice(&(phi.cos() as f32).to_le_bytes());
                    raw.extend_from_slice(&(phi.sin() as f32).to_le_bytes());
                }
            }
            fs::write(&bp, raw).expect("write bin");
            (mp, bp)
        };
        let (m_meta, m_bin) = stage("master", "2026-01-12T01:00:00Z", 0.0);
        let (s_meta, s_bin) = stage("secondary", "2026-01-24T01:00:00Z", -0.08);
        let mut tiled = TiledUnwrapConfig::for_small_grid_test(64, 16);
        tiled.unwrap.min_component_pixels = 32;
        let req = NisarGslcIfgRequest {
            master_meta_json: m_meta,
            master_complex_bin: m_bin,
            secondary_meta_json: s_meta,
            secondary_complex_bin: s_bin,
            output_dir: canon.join("out_stream_pair"),
            multilook_x: 1,
            multilook_y: 1,
            coherence_window: [5, 5],
            goldstein: GoldsteinConfig {
                enabled: true,
                patch_size: 32,
                overlap: 16,
                ..Default::default()
            },
            unwrap: tiled.unwrap,
            export_mintpy_compat: true,
            overwrite: true,
            target_window: None,
            streaming_mode: true,
            tiled_unwrap: Some(tiled),
        };
        let res = engine_run_pair_cancellable(&req, None, None).expect("streaming pair");
        let resp = build_pair_response(res, &canon);
        let wire = serde_json::to_value(&resp).expect("ser");
        assert_eq!(wire["qc_report"]["schema_version"], 2);
        assert_eq!(wire["qc_report"]["streaming_mode"], true);
        assert_eq!(wire["qc_report"]["tile_grid"], serde_json::json!([2, 2]));
        assert_eq!(wire["qc_report"]["seam_closure_residuals"], 0);
        assert!(
            wire["qc_report"]["seam_closure_loops_checked"]
                .as_u64()
                .unwrap_or(0)
                >= 1
        );
        assert!(resp
            .map_overlay_los_3857_data_url
            .as_deref()
            .is_some_and(|s| s.starts_with("data:image/png;base64,")));
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn f03_strip_child_drains_large_stderr_without_sigpipe_and_unblocks_on_cancel() {
        let py = if Path::new("/usr/bin/python3").exists() {
            "/usr/bin/python3"
        } else {
            "python3"
        };

        // 1. Mid-stream >80 KiB stderr spam between valid EOGSLC01 strips must NOT SIGPIPE or deadlock.
        let spam_script = r#"
import json, struct, sys
meta = json.dumps({
    "epsg": 32645, "origin_x": 500000.0, "origin_y": 3400000.0, "dx": 20.0, "dy": -20.0,
    "width": 4, "height": 4, "wavelength_m": 0.2384035, "pass_direction": "ASCENDING",
    "track": 1, "frame": 1, "frequency": "A", "polarization": "HH",
    "acq_time_utc": "2026-01-12T00:00:00Z"
}).encode("utf-8")
out = sys.stdout.buffer
out.write(b"EOGSLC01")
out.write(struct.pack("<BI", 1, len(meta)))
out.write(meta)
out.flush()
# Write 96 KiB (> 64 KiB OS pipe buffer) to stderr mid-stream.
for i in range(1536):
    sys.stderr.write(f"UserWarning: hdf5 strip warning line {i:04d} padding_padding_123456\n")
sys.stderr.flush()
payload = struct.pack("<ff", 1.5, -0.5) * 16
out.write(struct.pack("<BIIII", 2, 0, 4, 4, len(payload)))
out.write(payload)
out.write(struct.pack("<BIQ", 3, 4, len(payload)))
out.flush()
"#;
        let reg = StreamChildRegistry::default();
        let cancel = AtomicBool::new(false);
        let mut cmd = Command::new(py);
        cmd.args(["-c", spam_script]);
        let mut reader =
            Hdf5StripChildReader::spawn_from_command(&mut cmd, Some(&reg), Some(&cancel))
                .expect("spawn spam strip child");
        let mut px = Vec::new();
        reader.read_window(0, 4, 0, 4, &mut px).expect("read strip");
        reader.finish_stream().expect("finish without SIGPIPE");
        assert_eq!(px.len(), 16);
        assert_eq!(px[0], Complex32::new(1.5, -0.5));

        // 2. Stalled child blocked after META_JSON must be killed immediately by cancel_job_by_key.
        let stall_script = r#"
import json, struct, sys, time
meta = json.dumps({
    "epsg": 32645, "origin_x": 500000.0, "origin_y": 3400000.0, "dx": 20.0, "dy": -20.0,
    "width": 4, "height": 4, "wavelength_m": 0.2384035, "pass_direction": "ASCENDING",
    "track": 1, "frame": 1, "frequency": "A", "polarization": "HH",
    "acq_time_utc": "2026-01-12T00:00:00Z"
}).encode("utf-8")
out = sys.stdout.buffer
out.write(b"EOGSLC01")
out.write(struct.pack("<BI", 1, len(meta)))
out.write(meta)
out.flush()
time.sleep(60)
"#;
        let key = format!("test_f03_cancel_{}", std::process::id());
        let (job, _guard) = try_claim_job(&key).expect("claim job");
        let mut stall_cmd = Command::new(py);
        stall_cmd.args(["-c", stall_script]);
        let mut stall_reader = Hdf5StripChildReader::spawn_from_command(
            &mut stall_cmd,
            Some(&job.stream_registry),
            Some(&job.cancel_flag),
        )
        .expect("spawn stalled strip child");

        let key_bg = key.clone();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            assert!(cancel_job_by_key(&key_bg));
        });
        let started = Instant::now();
        let mut out_px = Vec::new();
        let read_res = stall_reader.read_window(0, 4, 0, 4, &mut out_px);
        canceller.join().expect("join canceller");
        assert!(read_res.is_err(), "cancelled stream read must error out");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "cancel took too long: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn f04_streaming_sbas_global_overlap_gate_and_corrupt_mintpy_resume_rejection() {
        let mk_meta = |ox: f64, oy: f64, w: usize, h: usize| -> GslcGridMeta {
            serde_json::from_str(&format!(
                r#"{{"epsg":32645,"origin_x":{ox},"origin_y":{oy},"dx":20,"dy":-20,"width":{w},"height":{h},"pass_direction":"ASCENDING","track":128,"frame":42,"frequency":"A","polarization":"HH","acq_time_utc":"2026-01-12T00:00:00Z"}}"#
            ))
            .expect("meta")
        };

        // 1. 3-epoch global overlap sliver (< 20%) MUST fail closed with NISAR_GSLC_LOW_OVERLAP.
        let m0 = mk_meta(500_000.0, 3_400_000.0, 100, 100);
        let m1 = mk_meta(501_200.0, 3_400_000.0, 100, 100); // shifted +60 cols -> 40% pairwise
        let m2 = mk_meta(501_200.0, 3_398_400.0, 100, 100); // shifted +60 cols, +80 rows -> 40x20 = 8% global!
        let err = compute_streaming_sbas_global_overlap(&[&m0, &m1, &m2], 2, 2)
            .expect_err("8% global overlap must fail closed");
        assert_eq!(err.code, "NISAR_GSLC_LOW_OVERLAP");

        // 2. Legitimate 35% overlap succeeds with real `overlap_ratio = 0.35` (NOT 1.0!).
        let m_ok = mk_meta(501_000.0, 3_399_400.0, 100, 100); // shifted +50 cols, +30 rows -> 50x70 = 35%
        let ov_ok = compute_streaming_sbas_global_overlap(&[&m0, &m_ok], 2, 2).expect("35% ok");
        assert!((ov_ok.overlap_ratio - 0.35).abs() < 1e-9);

        // 3. Shared `verify_completed_sbas_pair` rejects truncated/corrupted mintpy_ready artifacts!
        let base = temp_test_dir("f04_resume_verify");
        let canon = fs::canonicalize(&base).expect("canon");
        let (w, h) = (64usize, 64usize);
        let stage = |name: &str, acq: &str, slope: f64| -> (PathBuf, PathBuf) {
            let meta = format!(
                r#"{{"epsg":32645,"origin_x":500000,"origin_y":3400000,"dx":20,"dy":-20,"width":{w},"height":{h},"wavelength_m":{NISAR_L_BAND_DEFAULT_WAVELENGTH_M},"pass_direction":"ASCENDING","track":128,"frame":42,"frequency":"A","polarization":"HH","acq_time_utc":"{acq}","incidence_deg":38,"heading_deg":-12}}"#
            );
            let (mp, bp) = (
                canon.join(format!("{name}.json")),
                canon.join(format!("{name}.bin")),
            );
            fs::write(&mp, meta).expect("write");
            let mut raw = Vec::with_capacity(w * h * 8);
            for r in 0..h {
                for c in 0..w {
                    let phi = slope * (r + c) as f64;
                    raw.extend_from_slice(&(phi.cos() as f32).to_le_bytes());
                    raw.extend_from_slice(&(phi.sin() as f32).to_le_bytes());
                }
            }
            fs::write(&bp, raw).expect("write bin");
            (mp, bp)
        };
        let (m_meta, m_bin) = stage("m", "2026-01-12T01:00:00Z", 0.0);
        let (s_meta, s_bin) = stage("s", "2026-01-24T01:00:00Z", -0.04);
        let sbas_root = canon.join("sbas_out");
        let mp_root = sbas_root.join("mintpy_ready");
        fs::create_dir_all(&mp_root).expect("mk mp_root");
        let pair_stem = "NISAR_20260112T010000_20260124T010000_A_HHP012";
        let pdir = sbas_root.join(pair_stem);
        let req = NisarGslcIfgRequest {
            master_meta_json: m_meta,
            master_complex_bin: m_bin,
            secondary_meta_json: s_meta,
            secondary_complex_bin: s_bin,
            output_dir: pdir.clone(),
            multilook_x: 1,
            multilook_y: 1,
            coherence_window: [3, 3],
            goldstein: GoldsteinConfig {
                enabled: false,
                ..Default::default()
            },
            unwrap: UnwrapConfig {
                method: UnwrapMethod::Mcf,
                coherence_threshold: 0.25,
                min_component_pixels: 16,
                ..Default::default()
            },
            export_mintpy_compat: true,
            overwrite: true,
            target_window: None,
            streaming_mode: false,
            tiled_unwrap: None,
        };
        let res = engine_run_pair_cancellable(&req, None, None).expect("run pair");
        let mp_dst = mp_root.join(pair_stem);
        stage_mintpy_pair_atomic(res.mintpy_pair_dir.as_deref().expect("mp"), &mp_dst)
            .expect("atomic stage mp");
        let marker = format!("{pair_stem}|sig123");
        write_atomic_file_synced(&pdir.join(NISAR_GSLC_PAIR_DONE_FILENAME), marker.as_bytes())
            .expect("write done");

        // Intact pair passes SHA-256 verification.
        assert!(verify_completed_sbas_pair(&pdir, &mp_root, pair_stem, &marker, true).is_some());

        // Truncating a mintpy_ready *_clip.tif MUST reject resume (return None)!
        let unw_clip = mp_dst.join(format!("{pair_stem}_unw_phase_clip.tif"));
        fs::write(&unw_clip, b"truncated").expect("corrupt");
        assert!(
            verify_completed_sbas_pair(&pdir, &mp_root, pair_stem, &marker, true).is_none(),
            "corrupted mintpy_ready artifact must fail resume verification"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn f07_non_cancel_single_pair_error_cleans_up_fresh_timestamped_out_dir() {
        let base = temp_test_dir("f07_cleanup");
        let out_dir = base.join("nisar_gslc_20260112_20260124_A_HH_20261230T120000");
        let ckpt_dir = out_dir.join(".tile_checkpoints");
        fs::create_dir_all(&ckpt_dir).expect("mk ckpt");
        fs::write(ckpt_dir.join("tile_r000_c000.done.json"), b"{}").expect("w");

        // Non-cancel backend error MUST still remove the newly created timestamped out_dir!
        let res: Result<(), ShellError> = finalize_fresh_pair_run(
            &out_dir,
            false,
            Err(err(
                "NISAR_GSLC_BACKEND_UNAVAILABLE",
                "snaphu_tile unavailable",
            )),
        );
        let e = res.expect_err("must preserve backend error");
        assert_eq!(e.code, "NISAR_GSLC_BACKEND_UNAVAILABLE");
        assert!(
            !out_dir.exists(),
            "orphaned timestamped out_dir with .tile_checkpoints must be removed on non-cancel error"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sbas_signature_tracks_effective_streaming_and_full_tiled_unwrap_config() {
        let base = temp_test_dir("sbas_sig_tiled");
        let h5_a = base.join("a.h5");
        let h5_b = base.join("b.h5");
        fs::write(&h5_a, b"h5a").expect("w a");
        fs::write(&h5_b, b"h5b").expect("w b");
        let h5s = [h5_a, h5_b];

        let mut p = ValidatedRunParams {
            freq: "A",
            pol: "HH",
            aoi_bbox: None,
            ml_x: 2,
            ml_y: 2,
            goldstein: GoldsteinConfig::default(),
            unwrap: UnwrapConfig::default(),
            streaming_mode: None,
            tiled_unwrap: TiledUnwrapConfig::default(),
        };
        let sig_mono = compute_sbas_signature(&h5s, &p, 36.0, 3, false);
        let sig_stream = compute_sbas_signature(&h5s, &p, 36.0, 3, true);
        assert_ne!(
            sig_mono, sig_stream,
            "effective_streaming flip must change SBAS signature"
        );

        p.tiled_unwrap.seam_coherence_min = 0.55;
        let sig_seam = compute_sbas_signature(&h5s, &p, 36.0, 3, true);
        assert_ne!(
            sig_stream, sig_seam,
            "seam_coherence_min change must change SBAS signature"
        );

        p.tiled_unwrap.seam_coherence_min = TiledUnwrapConfig::default().seam_coherence_min;
        p.tiled_unwrap.tile_size = 1024;
        let sig_tile = compute_sbas_signature(&h5s, &p, 36.0, 3, true);
        assert_ne!(
            sig_stream, sig_tile,
            "tile_size change must change SBAS signature"
        );

        let _ = fs::remove_dir_all(&base);
    }
}
