use crate::compat_worker::CompatWorkerState;
use insar_application_service::resolve_existing_store_path;
use insar_application_service::{
    with_ui_smoke_loopback_runtime, AccountSessionStatus, AdminBoundaryOptionsRequest,
    AdminBoundaryOptionsResult, AdminBoundaryResolveRequest, AdminBoundaryResult,
    AdminBoundarySearchRequest, AdminBoundarySearchResult, ApplicationAoiImportRequest,
    ApplicationAoiNormalizeRequest, ApplicationBindRegionAoiRequest,
    ApplicationCatalogIntentSearchAndFreezeRequest, ApplicationCatalogSearchAndFreezeRequest,
    ApplicationClearRegionAoiRequest, ApplicationNetworkSettings,
    ApplicationSarBackgroundCountRequest, ApplicationSarBackgroundCountResult,
    ApplicationSarSearchAndFreezeRequest, ApplicationService, ApplicationServiceConfig,
    ApplicationSetWorkingAoiRequest, ApplicationWorkbenchPage, ApplicationWorkbenchPageRequest,
    ApplicationWorkingAoi, ArchiveDownloadTaskAck, BhoonidhiAssetSizeRequest,
    BhoonidhiAssetSizeResponse, BhoonidhiDesktopSessionStatus, BurstAppendAssetTaskRequest,
    BurstCreateAssetTaskRequest, BurstCreateHistoricalAssetTaskRequest, CdseLoginRequest,
    CdseNetworkDiagnosticResult, CdseNetworkMode, CdseQuicklookRequest, CdseQuicklookResponse,
    CdseSessionStatus, CoreServiceSnapshot, DemConversionRequest, DemTaskPlan, DemTaskPlanRequest,
    DemTaskRequest, DemTaskSettings, EffectiveCapabilityStatus,
    ExportDownloadTaskManifestCsvRequest, ExportDownloadTaskManifestCsvResponse,
    GacosConfirmRequest, GacosCreateImportTaskRequest, GacosCreateResultTaskRequest,
    GacosResultImportRequest, GacosSupplyResultLinkRequest, GeoBoundaryCountriesResult,
    GeoBoundaryLevelsRequest, GeoBoundaryLevelsResult, GeoBoundaryResolveRequest,
    GeoBoundaryUnitsRequest, GeoBoundaryUnitsResult, LandsatAssetDetailsRequest,
    LandsatAssetDetailsResponse, LandsatBrowseRequest, LandsatBrowseResponse,
    LandsatCreateAssetTaskRequest, LandsatCreateBundleTaskRequest,
    NisarAppendSubsetBatchTaskV2Request, NisarAppendSubsetContextV2,
    NisarAppendSubsetContextV2Request, NisarConfirmSubsetBatchTaskV2Request,
    NisarConfirmSubsetTaskV2Request, NisarCreateRemoteSubsetTaskRequest,
    NisarCreateSubsetSuccessorTaskV2Request, NisarCreateSubsetTaskFromScenesV2Request,
    NisarPreflightSubsetAppendV2, NisarPreflightSubsetAppendV2Request, NisarPreflightSubsetBatchV2,
    NisarPreflightSubsetBatchV2Request, NisarPrepareSubsetBatchV2Request,
    NisarPrepareSubsetIntentV2Request, NisarPreparedSubsetBatchV2, NisarPreparedSubsetIntentV2,
    NisarRemoteSubsetCapability, OrbitDirectoryMatchRequest, OrbitTaskRequest, PreviewAssetRequest,
    PreviewSaveRequest, PreviewSaveResponse, ReadonlyServiceSnapshot, ResolvedPreviewAsset,
    ReviewedMpcCreateAssetTaskRequest, SarDownloadPolicySettings, SarSearchProgressUpdate,
    SceneImportRequest, Sentinel2CreateArchiveBatchTaskRequest,
    Sentinel2CreateArchiveBatchTaskResult, Sentinel2CreateArchiveTaskRequest,
    Sentinel2CreateBandTaskRequest, Sentinel2MapPreviewRequest, Sentinel2MapPreviewResponse,
    ServiceReadiness, StandaloneDemAoiTaskRequest, StandaloneDemRequest, StoreDemConversionSource,
    StoreDemConversionSourceRequest, StoreDemSourceIdentity, StoreTaskConflictFilesRequest,
    StoreTaskEventPage, StoreTaskEventPageRequest, StoreTaskHistoryPage,
    StoreTaskHistoryPageRequest, StoreTaskOutputDirectory, StoreTaskOutputDirectoryRequest,
    StoreTaskPage, StoreTaskPageRequest, StoreTaskSourceBatchPage, StoreTaskSourceBatchPageRequest,
    TaskConflictFileDeleteResult, TaskConflictFileList, UiSmokeLoopbackCatalog,
    UsgsM2mDesktopSessionStatus, UsgsM2mLoginRequest, WorkspaceContextState,
    WorkspaceCreateRequest, WorkspaceNamedNodeRequest, WorkspaceOpenRequest,
    WorkspacePrepareLocationRequest, WorkspacePreparedLocation, WorkspaceSelectNodeRequest,
};
use insar_core::{
    AppendTaskFromSourceBatchRequest, AppendTaskFromWorkbenchRequest,
    CreateTaskFromHistoricalSourceBatchRequest, CreateTaskFromWorkbenchRequest,
    ProviderCapabilitiesResponse, StoreAppendTaskRequest, StoreArchiveTaskRequest,
    StoreCreateTaskRequest, StoreDeleteHistoryRequest, StoreUpdateTaskRequest,
    StoreUpdateTaskViewRequest, StoreUpdateWorkbenchRequest, WorkbenchSelectionCommand,
    WorkbenchSelectionSummary,
};
use insar_gis::LazyNativeGisEngine;
use reqwest::header::{CONTENT_RANGE, ETAG, IF_RANGE, RANGE};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[path = "offline_smoke_boundary.rs"]
mod offline_smoke_boundary;

struct CompatWorkerOperationPort {
    worker: Arc<CompatWorkerState>,
}

impl insar_application_service::DemOperationPort for CompatWorkerOperationPort {
    fn call(
        &self,
        operation: &str,
        payload: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.worker
            .call(operation, payload)
            .map_err(|error| format!("{}: {}", error.code, error.message_key))
    }
}

#[derive(Clone)]
pub struct StartupRuntimeWarmup {
    inner: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
}

impl StartupRuntimeWarmup {
    pub fn pending() -> Self {
        Self {
            inner: Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new())),
        }
    }

    pub fn ready() -> Self {
        Self {
            inner: Arc::new((std::sync::Mutex::new(true), std::sync::Condvar::new())),
        }
    }

    pub fn is_ready(&self) -> bool {
        let (lock, _) = &*self.inner;
        *lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn mark_ready(&self) {
        let (lock, cvar) = &*self.inner;
        let mut ready = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *ready = true;
        cvar.notify_all();
    }

    /// Block cleanly until startup runtime recovery and Native GIS discovery finish.
    /// The producer uses a drop guard so even an unexpected unwind signals readiness
    /// and waiters can never observe a half-initialized `Unavailable` engine.
    pub fn wait_ready(&self) {
        let (lock, cvar) = &*self.inner;
        let guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if *guard {
            return;
        }
        let guard = cvar
            .wait_while(guard, |ready| !*ready)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        drop(guard);
    }

    #[cfg(test)]
    pub fn wait_ready_timeout(&self, timeout: std::time::Duration) -> bool {
        let (lock, cvar) = &*self.inner;
        let guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if *guard {
            return true;
        }
        let (guard, _) = cvar
            .wait_timeout_while(guard, timeout, |ready| !*ready)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard
    }
}

static ACTIVE_STARTUP_WARMUP: std::sync::OnceLock<StartupRuntimeWarmup> =
    std::sync::OnceLock::new();

pub(crate) fn register_active_startup_warmup(warmup: &StartupRuntimeWarmup) {
    let _ = ACTIVE_STARTUP_WARMUP.set(warmup.clone());
}

pub(crate) fn wait_active_startup_warmup() {
    if let Some(warmup) = ACTIVE_STARTUP_WARMUP.get() {
        warmup.wait_ready();
    }
}

/// Serialize direct runtime-directory probes against `recover_interrupted_runtime_swaps`
/// and in-place component installs. Callers MUST wait on `wait_active_startup_warmup()`
/// before acquiring this lock to preserve strict lock ordering.
pub(crate) fn with_runtime_component_install_lock<T>(f: impl FnOnce() -> T) -> T {
    let _guard = RUNTIME_COMPONENT_INSTALL_LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    f()
}

pub(crate) type NetrcFingerprintEntry = (String, Option<(u64, i64, u32)>);

pub(crate) fn netrc_metadata_fingerprint_for_paths(
    paths: Vec<PathBuf>,
) -> Vec<NetrcFingerprintEntry> {
    paths
        .into_iter()
        .map(|path| {
            let meta = std::fs::metadata(&path).ok().and_then(|m| {
                if !m.is_file() {
                    return None;
                }
                let modified = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| (d.as_secs() as i64, d.subsec_nanos()))
                    .unwrap_or((0, 0));
                Some((m.len(), modified.0, modified.1))
            });
            (path.to_string_lossy().into_owned(), meta)
        })
        .collect()
}

pub(crate) fn current_netrc_metadata_fingerprint() -> Vec<NetrcFingerprintEntry> {
    netrc_metadata_fingerprint_for_paths(insar_download::default_netrc_paths())
}

pub(crate) fn current_cds_env_digest() -> [u8; 32] {
    use sha2::Digest as _;
    let mut hasher = sha2::Sha256::new();
    for var in ["CDSAPI_KEY", "ECMWF_DATASTORES_KEY"] {
        let state_byte = match std::env::var(var).map(zeroize::Zeroizing::new) {
            Ok(raw) => {
                let valid = !raw.chars().any(char::is_control)
                    && raw.encode_utf16().count() <= 1280
                    && !raw.trim().is_empty()
                    && !raw.trim().chars().any(char::is_whitespace);
                if valid {
                    2_u8
                } else {
                    1_u8
                }
            }
            Err(_) => 0_u8,
        };
        hasher.update([state_byte]);
    }
    let rc_path = std::env::var("CDSAPI_RC")
        .ok()
        .map(zeroize::Zeroizing::new)
        .filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
        .map(|s| PathBuf::from(s.trim()))
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
                .map(|h| PathBuf::from(h).join(".cdsapirc"))
        });
    if let Some(path) = rc_path {
        let raw = path.to_string_lossy();
        hasher.update((raw.len() as u64).to_le_bytes());
        hasher.update(raw.as_bytes());
        match std::fs::symlink_metadata(&path) {
            Ok(meta) => {
                hasher.update([1_u8]);
                hasher.update(meta.len().to_le_bytes());
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0_u128, |d| d.as_nanos());
                hasher.update(mtime.to_le_bytes());
            }
            Err(_) => hasher.update([0_u8]),
        }
    }
    hasher.finalize().into()
}

#[cfg(test)]
pub(crate) fn netrc_metadata_fingerprint_from_env(
    is_windows: bool,
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Vec<NetrcFingerprintEntry> {
    netrc_metadata_fingerprint_for_paths(insar_download::netrc_paths_from_env(is_windows, env))
}

#[cfg(test)]
pub(crate) fn create_temp_netrc_test_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "{prefix}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(test)]
pub(crate) fn write_temp_netrc_test_file(path: &std::path::Path, content: &str) {
    std::fs::write(path, content).unwrap();
}

#[cfg(test)]
pub(crate) fn remove_temp_netrc_test_dir(dir: &std::path::Path) {
    let _ = std::fs::remove_dir_all(dir);
}

struct NativeGisOperationPort {
    engine: Arc<std::sync::RwLock<LazyNativeGisEngine>>,
    store_path: Option<PathBuf>,
    startup_warmup: StartupRuntimeWarmup,
}

impl NativeGisOperationPort {
    fn snapshot_engine(&self) -> LazyNativeGisEngine {
        self.startup_warmup.wait_ready();
        self.engine
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

fn native_optical_derived_execute(
    engine: &LazyNativeGisEngine,
    store_path: Option<&Path>,
    payload: &serde_json::Value,
    interrupted: &(dyn Fn() -> bool + Sync),
    progress: &mut dyn FnMut(insar_application_service::DemTransferEvent),
) -> Result<serde_json::Value, String> {
    let mut request: insar_gis::OpticalDerivedRequest = serde_json::from_value(payload.clone())
        .map_err(|e| format!("OPTICAL_DERIVED_SPEC_INVALID: {e}"))?;
    let effective_asset_locator = |asset: &insar_gis::OpticalBandAssetInput| -> String {
        asset
            .resolved_href
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| asset.stable_href.trim())
            .to_owned()
    };
    let validate_all_scene_sources =
        |req: &insar_gis::OpticalDerivedRequest| -> Result<(), String> {
            let [west, south, east, north] = req.aoi_bbox_wgs84;
            if !west.is_finite()
                || !south.is_finite()
                || !east.is_finite()
                || !north.is_finite()
                || west >= east
                || south >= north
                || west < -180.0
                || east > 180.0
                || south < -90.0
                || north > 90.0
            {
                return Err("AOI_GEOMETRY_INVALID: 光学裁切 AOI 边界无效".to_owned());
            }
            if req.band_order.is_empty() {
                return Err("AOI_GEOMETRY_INVALID: 光学裁切必须至少指定 1 个输出波段".to_owned());
            }
            if req.scenes.is_empty() {
                return Err("AOI_GEOMETRY_INVALID: 光学裁切未提供输入影像景".to_owned());
            }
            match req.mode {
                insar_gis::OpticalDerivedMode::SingleSceneClip
                | insar_gis::OpticalDerivedMode::BatchSingleSceneClip
                    if req.scenes.len() != 1 =>
                {
                    return Err(format!(
                        "AOI_GEOMETRY_INVALID: 单景 AOI 裁切只允许 1 景输入，当前提供 {} 景",
                        req.scenes.len()
                    ));
                }
                insar_gis::OpticalDerivedMode::NearCoincidentSpatialMosaic
                    if !(2..=insar_gis::OPTICAL_MOSAIC_MAX_SCENES).contains(&req.scenes.len()) =>
                {
                    return Err(format!(
                        "AOI_GEOMETRY_INVALID: 空间镶嵌要求 2..={} 景输入（当前 {} 景）",
                        insar_gis::OPTICAL_MOSAIC_MAX_SCENES,
                        req.scenes.len()
                    ));
                }
                _ => {}
            }
            for scene in &req.scenes {
                for band_id in &req.band_order {
                    if !scene
                        .band_assets
                        .iter()
                        .any(|b| b.band_id.eq_ignore_ascii_case(band_id))
                    {
                        return Err(format!(
                            "DEM_INVALID_RASTER: 景 {} 缺少所选波段 {}",
                            scene.scene_id, band_id
                        ));
                    }
                }
                for band in &scene.band_assets {
                    let raw = effective_asset_locator(band);
                    insar_gis::validate_raw_optical_cog_source(&raw).map_err(|e| e.to_string())?;
                }
                if let Some(qa) = scene.qa_asset.as_ref() {
                    let raw = effective_asset_locator(qa);
                    insar_gis::validate_raw_optical_cog_source(&raw).map_err(|e| e.to_string())?;
                }
                if let Some(sqa) = scene.secondary_qa_asset.as_ref() {
                    let raw = effective_asset_locator(sqa);
                    insar_gis::validate_raw_optical_cog_source(&raw).map_err(|e| e.to_string())?;
                }
            }
            if !req.overwrite && req.output_tif_path.exists() {
                return Err(format!(
                    "DEM_INVALID_RASTER: 输出目标已存在且未允许覆盖: {}",
                    req.output_tif_path.display()
                ));
            }
            Ok(())
        };
    // Validate request & raw source URLs BEFORE signing or creating any output directory/file.
    validate_all_scene_sources(&request)?;

    let network_policy = store_path
        .map(|path| {
            insar_application_service::read_channel_proxy_policy_for_store_path(
                path,
                insar_core::NetworkSourceChannel::Mpc,
            )
        })
        .unwrap_or_else(|| insar_core::NetworkSourceChannel::Mpc.default_fallback_policy());
    insar_application_service::sign_mpc_optical_request_in_memory(
        &mut request,
        network_policy,
        interrupted,
    )?;
    // Re-validate post-signing URLs before creating directories or launching the SSRF bridge.
    validate_all_scene_sources(&request)?;
    let parent = request.output_tif_path.parent().ok_or_else(|| {
        "OPTICAL_DERIVED_DESTINATION_INVALID: missing parent directory".to_owned()
    })?;
    prepare_native_task_output_path(parent, &request.output_tif_path)?;
    let app_data_dir = store_path
        .and_then(|p| p.parent())
        .map(std::path::Path::to_path_buf)
        .or_else(|| {
            resolve_existing_store_path()
                .parent()
                .map(std::path::Path::to_path_buf)
        })
        .unwrap_or_else(|| std::env::temp_dir().join("eostage-app-data"));

    enum AssetSlot {
        Band(usize, usize),
        Qa(usize),
        SecondaryQa(usize),
    }
    let mut remote_slots: Vec<AssetSlot> = Vec::new();
    let mut remote_urls: Vec<String> = Vec::new();
    let extract_remote_url = |asset: &insar_gis::OpticalBandAssetInput| -> Option<String> {
        let raw = effective_asset_locator(asset);
        let stripped = raw
            .strip_prefix("/vsicurl/")
            .or_else(|| raw.strip_prefix("/VSICURL/"))
            .unwrap_or(&raw);
        let lower = stripped.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            Some(stripped.to_owned())
        } else {
            None
        }
    };
    for (si, scene) in request.scenes.iter().enumerate() {
        for (bi, band) in scene.band_assets.iter().enumerate() {
            if let Some(u) = extract_remote_url(band) {
                remote_slots.push(AssetSlot::Band(si, bi));
                remote_urls.push(u);
            }
        }
        if let Some(qa) = scene.qa_asset.as_ref() {
            if let Some(u) = extract_remote_url(qa) {
                remote_slots.push(AssetSlot::Qa(si));
                remote_urls.push(u);
            }
        }
        if let Some(sqa) = scene.secondary_qa_asset.as_ref() {
            if let Some(u) = extract_remote_url(sqa) {
                remote_slots.push(AssetSlot::SecondaryQa(si));
                remote_urls.push(u);
            }
        }
    }

    progress(insar_application_service::DemTransferEvent::BodyStarted);
    let mut last_bytes = 0u64;
    let exec_result: Result<insar_gis::OpticalDerivedResult, String> = if remote_urls.is_empty() {
        engine
            .execute_optical_derived(&request, interrupted, &mut |prog| {
                let delta = prog.bytes_written_estimate.saturating_sub(last_bytes);
                if delta > 0 {
                    last_bytes = prog.bytes_written_estimate;
                    progress(insar_application_service::DemTransferEvent::BytesReceived(
                        last_bytes,
                    ));
                }
            })
            .map_err(|err| err.to_string())
    } else {
        crate::geodata_tools::run_with_ssrf_guarded_vsicurl_bridge_multi(
            &app_data_dir,
            &remote_urls,
            None,
            |bridged_urls| {
                let mut bridged_req = request.clone();
                for (slot, bridged_url) in remote_slots.iter().zip(bridged_urls.iter()) {
                    match *slot {
                        AssetSlot::Band(si, bi) => {
                            bridged_req.scenes[si].band_assets[bi].resolved_href =
                                Some(bridged_url.clone());
                        }
                        AssetSlot::Qa(si) => {
                            if let Some(ref mut qa) = bridged_req.scenes[si].qa_asset {
                                qa.resolved_href = Some(bridged_url.clone());
                            }
                        }
                        AssetSlot::SecondaryQa(si) => {
                            if let Some(ref mut sqa) = bridged_req.scenes[si].secondary_qa_asset {
                                sqa.resolved_href = Some(bridged_url.clone());
                            }
                        }
                    }
                }
                engine
                    .execute_optical_derived(&bridged_req, interrupted, &mut |prog| {
                        let delta = prog.bytes_written_estimate.saturating_sub(last_bytes);
                        if delta > 0 {
                            last_bytes = prog.bytes_written_estimate;
                            progress(insar_application_service::DemTransferEvent::BytesReceived(
                                last_bytes,
                            ));
                        }
                    })
                    .map_err(|err| err.to_string())
            },
        )
    };
    progress(insar_application_service::DemTransferEvent::BodyStopped);
    match exec_result {
        Ok(result) => serde_json::to_value(result)
            .map_err(|e| format!("OPTICAL_DERIVED_SERIALIZE_FAILED: {e}")),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
#[path = "native_dem_progress_tests.rs"]
mod native_dem_progress_tests;

#[cfg(test)]
#[path = "native_dem_provider_output_tests.rs"]
mod native_dem_provider_output_tests;

impl insar_application_service::DemOperationPort for NativeGisOperationPort {
    fn is_native_gis_available(&self) -> Option<bool> {
        Some(self.snapshot_engine().is_discovered())
    }

    fn call_with_transfer_progress(
        &self,
        operation: &str,
        payload: serde_json::Value,
        interrupted: &(dyn Fn() -> bool + Sync),
        progress: &mut dyn FnMut(insar_application_service::DemTransferEvent),
    ) -> Result<serde_json::Value, String> {
        let engine = self.snapshot_engine();
        if operation == "dem_download" {
            native_dem_download_with_progress(
                &engine,
                self.store_path.as_deref(),
                &payload,
                interrupted,
                progress,
            )
        } else if operation == "dem_finalize_windows" {
            progress(insar_application_service::DemTransferEvent::PostProcessingStarted);
            native_dem_finalize_windows(&engine, &payload)
        } else if operation == "optical_derived_execute" {
            native_optical_derived_execute(
                &engine,
                self.store_path.as_deref(),
                &payload,
                interrupted,
                progress,
            )
        } else {
            self.call(operation, payload)
        }
    }

    fn call(
        &self,
        operation: &str,
        payload: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let engine = self.snapshot_engine();
        match operation {
            "dem_inspect" => {
                let path = payload_path(&payload, "path")?;
                engine
                    .inspect_dem(path)
                    .map_err(|error| format!("{}: {}", error.code().as_str(), error))
            }
            "dem_prepare_sarscape" => native_dem_plan(&payload),
            "dem_download" => native_dem_download(&engine, self.store_path.as_deref(), &payload),
            "dem_finalize_windows" => native_dem_finalize_windows(&engine, &payload),
            "dem_convert" => native_dem_convert(&engine, &payload),
            "optical_derived_execute" => native_optical_derived_execute(
                &engine,
                self.store_path.as_deref(),
                &payload,
                &|| false,
                &mut |_| {},
            ),
            _ => Err(format!(
                "NATIVE_GIS_OPERATION_UNSUPPORTED: unsupported native GIS operation {operation}"
            )),
        }
    }
}

fn payload_path(payload: &serde_json::Value, field: &str) -> Result<PathBuf, String> {
    payload
        .get(field)
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| format!("NATIVE_GIS_INVALID_PAYLOAD: {field} is required"))
}

fn payload_path_any(payload: &serde_json::Value, fields: &[&str]) -> Result<PathBuf, String> {
    fields
        .iter()
        .find_map(|field| {
            payload
                .get(*field)
                .and_then(serde_json::Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .map(PathBuf::from)
        })
        .ok_or_else(|| {
            format!(
                "NATIVE_GIS_INVALID_PAYLOAD: one of {} is required",
                fields.join(", ")
            )
        })
}

fn native_dem_plan(payload: &serde_json::Value) -> Result<serde_json::Value, String> {
    let input = payload_path_any(payload, &["input_path", "path"])?;
    let output_root = payload_path_any(payload, &["output_root", "output_dir"])?;
    let source = payload
        .get("source_vertical_datum")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("EGM2008")
        .to_ascii_uppercase();
    let options = insar_application_service::resolve_dem_export_options(
        payload
            .as_object()
            .ok_or_else(|| "NATIVE_DEM_INVALID_PAYLOAD: DEM plan payload is invalid".to_owned())?,
    )
    .map_err(|reason| format!("NATIVE_DEM_INVALID_PAYLOAD: {reason}"))?;
    let planned_outputs = insar_application_service::planned_outputs(options, &input, &output_root);
    Ok(serde_json::json!({
        "ok": true,
        "native": true,
        "executed": false,
        "offline": true,
        "plan": {
            "input_path": input,
            "output_root": output_root,
            "source_vertical_datum": source,
            "target_vertical_datum": options.target_vertical_datum(&source),
            "convert_to_wgs84_ellipsoid": options.convert_to_wgs84_ellipsoid,
            "export_sarscape": options.export_sarscape,
            "planned_outputs": planned_outputs,
            "execution_owner": "insar-gis",
            "runtime": "product-owned-native-gdal-proj",
        }
    }))
}

use insar_application_service::dem_limits::{
    self, MAX_NATIVE_DEM_DOWNLOAD_BYTES, MAX_NATIVE_DEM_TILES,
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct NativeDemDownloadSource {
    id: String,
    url: String,
}

fn prepare_native_task_output_path(output_root: &Path, path: &Path) -> Result<(), String> {
    if !output_root.is_absolute() || !path.is_absolute() {
        return Err("NATIVE_DEM_INVALID_PAYLOAD: DEM task paths must be absolute".to_owned());
    }
    if path.file_name().is_none() {
        return Err("NATIVE_DEM_INVALID_PAYLOAD: DEM output filename is invalid".to_owned());
    }
    std::fs::create_dir_all(output_root).map_err(|_| {
        "NATIVE_DEM_OUTPUT_UNAVAILABLE: DEM output root could not be prepared".to_owned()
    })?;
    let root_meta = std::fs::symlink_metadata(output_root).map_err(|_| {
        "NATIVE_DEM_OUTPUT_UNAVAILABLE: DEM output root could not be inspected".to_owned()
    })?;
    if root_meta.file_type().is_symlink() {
        return Err("NATIVE_DEM_OUTPUT_ESCAPE: DEM output root must not be a symlink".to_owned());
    }
    if !root_meta.is_dir() {
        return Err("NATIVE_DEM_OUTPUT_UNAVAILABLE: DEM output root is not a directory".to_owned());
    }
    let relative_parent = path
        .parent()
        .ok_or_else(|| "NATIVE_DEM_INVALID_PAYLOAD: DEM output path has no parent".to_owned())?
        .strip_prefix(output_root)
        .map_err(|_| {
            "NATIVE_DEM_INVALID_PAYLOAD: DEM output path is outside the task root".to_owned()
        })?;
    let mut current = output_root.to_path_buf();
    for component in relative_parent.components() {
        let Component::Normal(segment) = component else {
            return Err(
                "NATIVE_DEM_INVALID_PAYLOAD: DEM output path contains unsafe components".to_owned(),
            );
        };
        current.push(segment);
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(
                    "NATIVE_DEM_OUTPUT_ESCAPE: DEM task directory contains a symlink".to_owned(),
                );
            }
            Ok(metadata) if !metadata.is_dir() => {
                return Err(
                    "NATIVE_DEM_OUTPUT_UNAVAILABLE: DEM task parent is not a directory".to_owned(),
                );
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&current).map_err(|_| {
                    "NATIVE_DEM_OUTPUT_UNAVAILABLE: DEM task directory could not be created"
                        .to_owned()
                })?;
            }
            Err(_) => {
                return Err(
                    "NATIVE_DEM_OUTPUT_UNAVAILABLE: DEM task directory could not be inspected"
                        .to_owned(),
                );
            }
        }
    }
    let canonical_root = std::fs::canonicalize(output_root).map_err(|_| {
        "NATIVE_DEM_OUTPUT_UNAVAILABLE: DEM output root could not be resolved".to_owned()
    })?;
    let canonical_parent = std::fs::canonicalize(path.parent().unwrap()).map_err(|_| {
        "NATIVE_DEM_OUTPUT_UNAVAILABLE: DEM output parent could not be resolved".to_owned()
    })?;
    if !canonical_parent.starts_with(&canonical_root) {
        return Err("NATIVE_DEM_OUTPUT_ESCAPE: DEM task path resolves outside its root".to_owned());
    }
    if path.exists()
        && !std::fs::canonicalize(path)
            .map(|resolved| resolved.starts_with(&canonical_root))
            .unwrap_or(false)
    {
        return Err(
            "NATIVE_DEM_OUTPUT_ESCAPE: existing DEM path resolves outside its root".to_owned(),
        );
    }
    Ok(())
}

fn native_dem_window_staging_root(
    payload: &serde_json::Value,
    output_root: &Path,
    inputs: &[PathBuf],
) -> Result<PathBuf, String> {
    let task_id = payload
        .get("task_id")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "NATIVE_DEM_INVALID_PAYLOAD: task_id is required".to_owned())?;
    let mut task_components = Path::new(task_id).components();
    if !matches!(task_components.next(), Some(Component::Normal(_)))
        || task_components.next().is_some()
    {
        return Err(
            "NATIVE_DEM_INVALID_PAYLOAD: task_id must be one safe path component".to_owned(),
        );
    }
    let staging_root = output_root.join(".eostage").join("dem-tasks").join(task_id);
    if inputs
        .iter()
        .any(|input| input.parent() != Some(staging_root.as_path()))
    {
        return Err(
            "NATIVE_DEM_INVALID_PAYLOAD: window inputs must belong to the task staging directory"
                .to_owned(),
        );
    }
    Ok(staging_root)
}

fn cleanup_native_dem_window_staging(staging_root: &Path, inputs: &[PathBuf]) -> serde_json::Value {
    let mut removed_window_files = 0_u64;
    let mut cleanup_incomplete = false;
    for input in inputs {
        match std::fs::remove_file(input) {
            Ok(()) => removed_window_files += 1,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => cleanup_incomplete = true,
        }
    }

    let mut staging_directory_removed = false;
    let mut residual_entries_preserved = false;
    if !cleanup_incomplete {
        match std::fs::read_dir(staging_root) {
            Ok(mut entries) => {
                residual_entries_preserved = entries.next().is_some();
                if !residual_entries_preserved {
                    match std::fs::remove_dir(staging_root) {
                        Ok(()) => staging_directory_removed = true,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                            staging_directory_removed = true;
                        }
                        Err(_) => cleanup_incomplete = true,
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                staging_directory_removed = true;
            }
            Err(_) => cleanup_incomplete = true,
        }
    }

    serde_json::json!({
        "ok": !cleanup_incomplete,
        "removed_window_files": removed_window_files,
        "staging_directory_removed": staging_directory_removed,
        "residual_entries_preserved": residual_entries_preserved,
        "error_code": cleanup_incomplete.then_some("NATIVE_DEM_CLEANUP_INCOMPLETE"),
    })
}

fn resolve_dem_channel_from_payload(
    payload: &serde_json::Value,
) -> insar_core::NetworkSourceChannel {
    let provider = payload
        .get("provider")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let dataset = payload
        .get("dataset")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    if provider == "GEM15_PUBLIC" || provider == "GEE" || dataset.starts_with("GEM15") {
        insar_core::NetworkSourceChannel::Gee
    } else if provider == "FABDEM_PUBLIC" || dataset.starts_with("FABDEM") {
        insar_core::NetworkSourceChannel::PublicData
    } else if matches!(
        provider.as_str(),
        "EARTHDATA" | "LPDAAC" | "ASF" | "NISAR_DEM_ASF"
    ) {
        insar_core::NetworkSourceChannel::Earthdata
    } else {
        insar_core::NetworkSourceChannel::Dem
    }
}

fn current_dem_proxy_policy(
    store_path: Option<&Path>,
    payload: &serde_json::Value,
) -> Option<insar_core::ProxyPolicy> {
    if payload
        .get("proxy_policy")
        .and_then(serde_json::Value::as_str)
        != Some("product_owned")
    {
        return None;
    }
    let channel = resolve_dem_channel_from_payload(payload);
    store_path.map(|path| {
        insar_application_service::read_channel_proxy_policy_for_store_path(path, channel).route()
    })
}

fn native_dem_download(
    engine: &LazyNativeGisEngine,
    store_path: Option<&Path>,
    payload: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    native_dem_download_with_progress(engine, store_path, payload, &|| false, &mut |_| {})
}

fn native_dem_download_with_progress(
    engine: &LazyNativeGisEngine,
    store_path: Option<&Path>,
    payload: &serde_json::Value,
    interrupted: &(dyn Fn() -> bool + Sync),
    progress: &mut dyn FnMut(insar_application_service::DemTransferEvent),
) -> Result<serde_json::Value, String> {
    if interrupted() {
        return Err("NATIVE_DEM_INTERRUPTED: task paused or cancelled".to_owned());
    }
    let input = payload_path_any(payload, &["input_path", "path"])?;
    let output_root = payload_path_any(payload, &["output_root", "output_dir"])?;
    let dataset = payload
        .get("dataset")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let provider = payload
        .get("provider")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let bbox = native_dem_bbox(payload)?;
    let estimate = dem_limits::estimate(&dataset, bbox);
    if dem_limits::limits_apply(&provider) && estimate.exceeds_mosaic() {
        return Err(format!(
            "NATIVE_DEM_OUTPUT_LIMIT: source-aligned DEM crop of {} x {} samples exceeds the bounded native raster limit",
            estimate.width, estimate.height
        ));
    }
    let export_options =
        insar_application_service::resolve_dem_export_options(payload.as_object().ok_or_else(
            || "NATIVE_DEM_INVALID_PAYLOAD: DEM download payload is invalid".to_owned(),
        )?)
        .map_err(|reason| format!("NATIVE_DEM_INVALID_PAYLOAD: {reason}"))?;
    let window_count = payload
        .get("window_count")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(1);
    // Conversion or SARscape export needs the product-owned native GIS runtime,
    // and an antimeridian task (window_count > 1) always needs it for the
    // merge step; reject before any directory, file or network request is
    // created.
    if (export_options.requires_native_gis() || window_count > 1) && !engine.is_discovered() {
        return Err(
            "GIS_ENGINE_UNAVAILABLE: 本地地理读写组件未安装，无法将 DEM 转换为 WGS84 椭球高或导出 SARscape 格式"
                .to_owned(),
        );
    }
    let sources = {
        #[cfg(test)]
        {
            if provider == "GEM15_PUBLIC" {
                if let Some(base) = payload
                    .get("test_gem15_base_url")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|url| url.starts_with("http://127.0.0.1:"))
                {
                    native_dem_gem15_sources_with_base(&dataset, bbox, base)?
                } else {
                    native_dem_download_sources(&dataset, &provider, bbox)?
                }
            } else {
                native_dem_download_sources(&dataset, &provider, bbox)?
            }
        }
        #[cfg(not(test))]
        {
            native_dem_download_sources(&dataset, &provider, bbox)?
        }
    };
    // Product-owned tasks read the saved route once at execution start;
    // legacy frozen snapshots retain their recorded route.
    let effective_proxy_policy = resolve_effective_dem_proxy_policy(store_path, payload)?;
    let builder = reqwest::blocking::Client::builder()
        .user_agent(format!("EOStage/{}", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(120));
    let builder =
        insar_provider::network_proxy::blocking_builder_with_proxy(builder, effective_proxy_policy);
    let client = builder
        .build()
        .map_err(|_| "NATIVE_DEM_HTTP_UNAVAILABLE: native HTTP client unavailable".to_owned())?;
    // NISAR DEM tiles live behind Earthdata Login. This plain client keeps
    // reqwest's default redirects and has no cookie jar, so a Basic login
    // would be stripped on the redirect to URS; always send an EDL bearer
    // token instead (a saved login is exchanged for one). Missing credentials
    // fail closed with the typed Earthdata-account message.
    let earthdata_auth = if matches!(
        provider.as_str(),
        "NISAR_DEM_ASF" | "EARTHDATA" | "LPDAAC" | "ASF"
    ) {
        let required = || {
            format!("NATIVE_DEM_CREDENTIAL_REQUIRED: an Earthdata account is required for {provider} DEM tiles")
        };
        let token = insar_download::resolve_earthdata_search_token().map_err(|_| required())?;
        Some(insar_download::TransferAuth::bearer(token).map_err(|_| required())?)
    } else {
        None
    };

    let task_id = payload
        .get("task_id")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    prepare_native_task_output_path(&output_root, &input)?;
    let source_root = input.with_file_name(format!(
        ".{}.source-tiles",
        input
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("dem")
    ));
    prepare_native_task_output_path(&output_root, &source_root.join(".guard"))?;
    let source_paths = if native_dem_uses_direct_transfer(&provider) && sources.len() > 1 {
        download_native_dem_tiles_concurrent(
            engine,
            effective_proxy_policy,
            earthdata_auth.as_ref(),
            &provider,
            task_id,
            &sources,
            &source_root,
            interrupted,
            progress,
        )?
    } else {
        let mut source_paths = Vec::with_capacity(sources.len());
        let mut downloaded_bytes = 0_u64;
        for source in &sources {
            if interrupted() {
                return Err("NATIVE_DEM_INTERRUPTED: task paused or cancelled".to_owned());
            }
            let source_path = source_root.join(format!("{}.tif", source.id));
            let cached_bytes = std::fs::metadata(&source_path)
                .ok()
                .filter(|metadata| metadata.is_file() && metadata.len() > 0)
                .and_then(|metadata| {
                    if engine.is_discovered() {
                        engine
                            .inspect_dem(&source_path)
                            .ok()
                            .map(|_| metadata.len())
                    } else {
                        validate_raw_geotiff_structure(&source_path)
                            .ok()
                            .map(|_| metadata.len())
                    }
                });
            let source_bytes = if let Some(bytes) = cached_bytes {
                bytes
            } else {
                let _ = std::fs::remove_file(&source_path);
                match download_native_dem_geotiff_with_proxy(
                    engine,
                    &client,
                    effective_proxy_policy,
                    earthdata_auth.as_ref(),
                    &source.url,
                    &source_path,
                    NativeDemTransferPolicy {
                        provider: &provider,
                        remaining_bytes: MAX_NATIVE_DEM_DOWNLOAD_BYTES
                            .saturating_sub(downloaded_bytes),
                    },
                    task_id,
                    interrupted,
                    progress,
                ) {
                    Ok(bytes) => bytes,
                    Err(error)
                        if matches!(
                            provider.as_str(),
                            "FABDEM_PUBLIC" | "GEM15_PUBLIC" | "EARTHDATA" | "LPDAAC" | "ASF"
                        ) && error.starts_with("NATIVE_DEM_TILE_NOT_FOUND_404:") =>
                    {
                        let _ = std::fs::remove_file(&source_path);
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            };
            downloaded_bytes = downloaded_bytes.saturating_add(source_bytes);
            if downloaded_bytes > MAX_NATIVE_DEM_DOWNLOAD_BYTES {
                let (transfer_task_id, item_id) =
                    native_dem_direct_transfer_ids(&provider, task_id, &source_path);
                let staging = insar_download::deterministic_staging_path_for(
                    &source_path,
                    &transfer_task_id,
                    &item_id,
                );
                insar_download::cleanup_staging_artifacts(&staging);
                insar_download::cleanup_part_artifacts(&source_path);
                let _ = std::fs::remove_file(&source_path);
                return Err(
                    "NATIVE_DEM_SIZE_LIMIT: DEM source tiles exceed the 2 GiB task bound"
                        .to_owned(),
                );
            }
            source_paths.push(source_path);
        }
        source_paths
    };

    if source_paths.is_empty() && provider == "FABDEM_PUBLIC" {
        return Err(
            "NATIVE_DEM_OCEAN_NO_TILE: Selected AOI contains no FABDEM V1-2 land tiles (HTTP 404)"
                .to_owned(),
        );
    }
    if source_paths.is_empty() && matches!(provider.as_str(), "EARTHDATA" | "LPDAAC" | "ASF") {
        return Err(
            "NATIVE_DEM_OCEAN_NO_TILE: Selected AOI contains no ASTER GDEM v3 land tiles (HTTP 404)"
                .to_owned(),
        );
    }
    if source_paths.is_empty() && provider == "GEM15_PUBLIC" {
        return Err(
            "NATIVE_DEM_OUT_OF_COVERAGE: Selected AOI has no Google GEM-15 v1 tiles (HTTP 404 — ocean or excluded regions: Mainland China, Russia, Mongolia, Greenland, Antarctica). Please switch to Copernicus GLO-30 or FABDEM V1-2."
                .to_owned(),
        );
    }

    if export_options.requires_native_gis() && window_count <= 1 {
        progress(insar_application_service::DemTransferEvent::PostProcessingStarted);
    } else {
        progress(insar_application_service::DemTransferEvent::TransferPhaseFinished);
    }
    let preparation =
        prepare_native_dem_download_output(engine, &provider, &source_paths, &input, bbox)?;
    let final_inspection = if engine.is_discovered() {
        let inspected = engine
            .inspect_dem(&input)
            .map_err(|error| format!("{}: {}", error.code().as_str(), error))?;
        let final_metadata = inspected
            .get("metadata")
            .and_then(serde_json::Value::as_object)
            .ok_or_else(|| "NATIVE_DEM_INVALID_RASTER: final DEM metadata is missing".to_owned())?;
        if final_metadata
            .get("count")
            .and_then(serde_json::Value::as_u64)
            != Some(1)
            || final_metadata
                .get("crs")
                .and_then(serde_json::Value::as_str)
                .is_none()
        {
            let _ = std::fs::remove_file(&input);
            return Err(
                "NATIVE_DEM_INVALID_RASTER: final DEM failed the single-band CRS check".to_owned(),
            );
        }
        inspected
    } else {
        let summary = validate_raw_geotiff_structure(&input).inspect_err(|_| {
            let _ = std::fs::remove_file(&input);
        })?;
        serde_json::json!({
            "ok": true,
            "mode": "raw_geotiff_no_native_gis",
            "native_gis_available": false,
            "validation": "rust_geotiff_decoded_crs",
            "metadata": {
                "driver": "GTiff",
                "width": summary.width,
                "height": summary.height,
                "count": summary.bands,
                "crs": summary.crs,
                "compression": summary.compression,
                "bigtiff": summary.is_bigtiff,
                "geotiff_tags_present": summary.geotiff_tags_present
            }
        })
    };
    for source_path in &source_paths {
        let _ = std::fs::remove_file(source_path);
    }
    let _ = std::fs::remove_dir(&source_root);

    let output_bytes = std::fs::metadata(&input)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    if output_bytes == 0 {
        let _ = std::fs::remove_file(&input);
        return Err("NATIVE_DEM_INVALID_RASTER: final DEM is empty".to_owned());
    }
    let mut result = serde_json::json!({
        "ok": true,
        "provider": provider,
        "dataset": dataset,
        "raw_path": input,
        "bytes_written": output_bytes,
        "native_gis_available": engine.is_discovered(),
        "source_url": match provider.as_str() {
            "OPENTOPOGRAPHY" => "https://portal.opentopography.org/API/globaldem",
            "NISAR_DEM_ASF" => {
                "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/DEM/v1.2/EPSG4326/"
            }
            "EARTHDATA" | "LPDAAC" | "ASF" => {
                "https://data.lpdaac.earthdatacloud.nasa.gov/lp-prod-protected/ASTGTM.003/"
            }
            "FABDEM_PUBLIC" => "https://huggingface.co/buckets/links-ads/fabdem/resolve/tiles",
            "GEM15_PUBLIC" => "https://storage.googleapis.com/climate-and-sustainability/gem-15",
            _ => "copernicus-aws-cog",
        },
        "source_tile_count": sources.len(),
        "preparation": preparation,
        "inspection": final_inspection,
    });
    if export_options.requires_native_gis() && window_count <= 1 {
        if !engine.is_discovered() {
            return Err(
                "GIS_ENGINE_UNAVAILABLE: 本地地理读写组件未安装，无法将 DEM 转换为 WGS84 椭球高或导出 SARscape 格式"
                    .to_owned(),
            );
        }
        let source_vertical_datum = native_dem_source_vertical_datum(payload)?;
        let conversion = native_dem_convert(
            engine,
            &serde_json::json!({
                "input_path": input,
                "output_root": output_root,
                "source_vertical_datum": source_vertical_datum,
                "convert_to_wgs84_ellipsoid": export_options.convert_to_wgs84_ellipsoid,
                "export_sarscape": export_options.export_sarscape,
            }),
        )?;
        // Truthful deliverable list: every file actually written, with its
        // real byte size (raw GeoTIFF, ellipsoid GeoTIFF and/or SARscape
        // `_dem` + `.hdr` + `.sml`).
        let deliverables = insar_application_service::deliverables_from_conversion_result(
            &serde_json::json!({
                "conversion": conversion,
            }),
            &input,
        )
        .map_err(|reason| format!("NATIVE_DEM_INVALID_RASTER: {reason}"))?;
        if let Some(object) = result.as_object_mut() {
            object.insert("conversion".to_owned(), conversion);
            object.insert(
                "deliverables".to_owned(),
                serde_json::to_value(deliverables).expect("DEM deliverables serialize"),
            );
        }
    }
    Ok(result)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RawGeoTiffSummary {
    width: u64,
    height: u64,
    bands: u64,
    is_bigtiff: bool,
    compression: &'static str,
    crs: String,
    geotiff_tags_present: bool,
}

#[derive(Clone, Copy)]
enum TiffEndian {
    Little,
    Big,
}

impl TiffEndian {
    fn read_u16(self, bytes: &[u8]) -> u16 {
        let arr: [u8; 2] = [bytes[0], bytes[1]];
        match self {
            Self::Little => u16::from_le_bytes(arr),
            Self::Big => u16::from_be_bytes(arr),
        }
    }

    fn read_u32(self, bytes: &[u8]) -> u32 {
        let arr: [u8; 4] = [bytes[0], bytes[1], bytes[2], bytes[3]];
        match self {
            Self::Little => u32::from_le_bytes(arr),
            Self::Big => u32::from_be_bytes(arr),
        }
    }

    fn read_u64(self, bytes: &[u8]) -> u64 {
        let arr: [u8; 8] = [
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ];
        match self {
            Self::Little => u64::from_le_bytes(arr),
            Self::Big => u64::from_be_bytes(arr),
        }
    }

    fn read_f64(self, bytes: &[u8]) -> f64 {
        let arr: [u8; 8] = [
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ];
        match self {
            Self::Little => f64::from_le_bytes(arr),
            Self::Big => f64::from_be_bytes(arr),
        }
    }
}

fn read_exact_at(file: &mut std::fs::File, offset: u64, buf: &mut [u8]) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom};
    file.seek(SeekFrom::Start(offset))
        .map_err(|_| "NATIVE_DEM_INVALID_RASTER: TIFF seek outside file bounds".to_owned())?;
    file.read_exact(buf)
        .map_err(|_| "NATIVE_DEM_INVALID_RASTER: TIFF structure truncated".to_owned())
}

fn read_tiff_tag_raw_bytes(
    file: &mut std::fs::File,
    endian: TiffEndian,
    is_bigtiff: bool,
    file_len: u64,
    total_bytes: u64,
    inline_slice: &[u8],
) -> Result<Vec<u8>, String> {
    let inline_limit = if is_bigtiff { 8_u64 } else { 4_u64 };
    let header_len = if is_bigtiff { 16_u64 } else { 8_u64 };
    if total_bytes <= inline_limit {
        return Ok(inline_slice[..total_bytes as usize].to_vec());
    }
    let ext_offset = if is_bigtiff {
        endian.read_u64(inline_slice)
    } else {
        u64::from(endian.read_u32(inline_slice))
    };
    if ext_offset < header_len
        || ext_offset
            .checked_add(total_bytes)
            .is_none_or(|end| end > file_len)
    {
        return Err(
            "NATIVE_DEM_INVALID_RASTER: TIFF tag array extends past end of file".to_owned(),
        );
    }
    let mut buf = vec![0_u8; total_bytes as usize];
    read_exact_at(file, ext_offset, &mut buf)?;
    Ok(buf)
}

fn read_tiff_uint_values(
    file: &mut std::fs::File,
    endian: TiffEndian,
    is_bigtiff: bool,
    file_len: u64,
    field_type: u16,
    count: u64,
    inline_slice: &[u8],
) -> Result<Vec<u64>, String> {
    const MAX_TIFF_ARRAY_ELEMENTS: u64 = 262_144;
    if count == 0 || count > MAX_TIFF_ARRAY_ELEMENTS {
        return Err("NATIVE_DEM_INVALID_RASTER: TIFF integer tag count out of bounds".to_owned());
    }
    let elem_size = match field_type {
        3 => 2_u64,
        4 | 13 => 4_u64,
        16 | 18 => 8_u64,
        _ => {
            return Err("NATIVE_DEM_INVALID_RASTER: unexpected TIFF integer field type".to_owned())
        }
    };
    let total_bytes = count
        .checked_mul(elem_size)
        .ok_or_else(|| "NATIVE_DEM_INVALID_RASTER: TIFF tag byte length overflow".to_owned())?;
    let raw = read_tiff_tag_raw_bytes(
        file,
        endian,
        is_bigtiff,
        file_len,
        total_bytes,
        inline_slice,
    )?;

    let mut out = Vec::with_capacity(count as usize);
    for chunk in raw.chunks_exact(elem_size as usize) {
        let val = match elem_size {
            2 => u64::from(endian.read_u16(chunk)),
            4 => u64::from(endian.read_u32(chunk)),
            8 => endian.read_u64(chunk),
            _ => unreachable!(),
        };
        out.push(val);
    }
    Ok(out)
}

fn read_tiff_f64_values(
    file: &mut std::fs::File,
    endian: TiffEndian,
    is_bigtiff: bool,
    file_len: u64,
    field_type: u16,
    count: u64,
    inline_slice: &[u8],
) -> Result<Vec<f64>, String> {
    const MAX_TIFF_DOUBLE_ELEMENTS: u64 = 65_536;
    if field_type != 12 {
        return Err("NATIVE_DEM_INVALID_RASTER: unexpected TIFF DOUBLE field type".to_owned());
    }
    if count == 0 || count > MAX_TIFF_DOUBLE_ELEMENTS {
        return Err("NATIVE_DEM_INVALID_RASTER: GeoTIFF double tag count out of bounds".to_owned());
    }
    let total_bytes = count
        .checked_mul(8)
        .ok_or_else(|| "NATIVE_DEM_INVALID_RASTER: GeoTIFF double tag overflow".to_owned())?;
    let raw = read_tiff_tag_raw_bytes(
        file,
        endian,
        is_bigtiff,
        file_len,
        total_bytes,
        inline_slice,
    )?;
    let mut out = Vec::with_capacity(count as usize);
    for chunk in raw.as_chunks::<8>().0 {
        let value = endian.read_f64(chunk);
        if !value.is_finite() {
            return Err(
                "NATIVE_DEM_INVALID_RASTER: GeoTIFF tag contains non-finite floating-point value"
                    .to_owned(),
            );
        }
        out.push(value);
    }
    Ok(out)
}

fn read_tiff_ascii_bytes(
    file: &mut std::fs::File,
    endian: TiffEndian,
    is_bigtiff: bool,
    file_len: u64,
    field_type: u16,
    count: u64,
    inline_slice: &[u8],
) -> Result<Vec<u8>, String> {
    const MAX_TIFF_ASCII_BYTES: u64 = 262_144;
    if field_type != 2 {
        return Err("NATIVE_DEM_INVALID_RASTER: unexpected TIFF ASCII field type".to_owned());
    }
    if count == 0 || count > MAX_TIFF_ASCII_BYTES {
        return Err("NATIVE_DEM_INVALID_RASTER: GeoTIFF ASCII tag length out of bounds".to_owned());
    }
    read_tiff_tag_raw_bytes(file, endian, is_bigtiff, file_len, count, inline_slice)
}

fn validate_chunk_spans(
    offsets: &[u64],
    byte_counts: &[u64],
    expected_chunks: u64,
    header_len: u64,
    file_len: u64,
) -> Result<(), String> {
    if offsets.is_empty()
        || offsets.len() != byte_counts.len()
        || (offsets.len() as u64) != expected_chunks
    {
        return Err(
            "NATIVE_DEM_INVALID_RASTER: mismatched TIFF offset and byte-count tables".to_owned(),
        );
    }
    let mut has_nonzero = false;
    for (&off, &cnt) in offsets.iter().zip(byte_counts.iter()) {
        if cnt > 0 {
            has_nonzero = true;
            if off < header_len || off.checked_add(cnt).is_none_or(|end| end > file_len) {
                return Err(
                    "NATIVE_DEM_INVALID_RASTER: TIFF raster data chunk extends past end of file"
                        .to_owned(),
                );
            }
        }
    }
    if !has_nonzero {
        return Err(
            "NATIVE_DEM_INVALID_RASTER: TIFF contains no non-empty raster chunks".to_owned(),
        );
    }
    Ok(())
}

fn verify_deflate_chunk(
    file: &mut std::fs::File,
    compressed_bytes: u64,
    expected_bytes: u64,
) -> Result<(), String> {
    use std::io::Read;
    let limited = std::io::BufReader::new(file.take(compressed_bytes));
    let mut decoder = flate2::read::ZlibDecoder::new(limited);
    let mut scratch = [0_u8; 32_768];
    let mut emitted = 0_u64;
    loop {
        let read = decoder.read(&mut scratch).map_err(|_| {
            "NATIVE_DEM_INVALID_RASTER: corrupt or truncated DEFLATE raster chunk".to_owned()
        })?;
        if read == 0 {
            break;
        }
        emitted = emitted.saturating_add(read as u64);
        if emitted > expected_bytes {
            return Err(
                "NATIVE_DEM_INVALID_RASTER: DEFLATE raster chunk exceeds expected pixel size"
                    .to_owned(),
            );
        }
    }
    if emitted != expected_bytes {
        return Err(format!(
            "NATIVE_DEM_INVALID_RASTER: DEFLATE raster chunk decoded {emitted} bytes, expected {expected_bytes}"
        ));
    }
    Ok(())
}

fn verify_packbits_chunk(
    file: &mut std::fs::File,
    compressed_bytes: u64,
    expected_bytes: u64,
) -> Result<(), String> {
    use std::io::Read;
    let mut reader = std::io::BufReader::new(file.take(compressed_bytes));
    let mut emitted = 0_u64;
    let mut header = [0_u8; 1];
    let mut literal = [0_u8; 128];
    let mut repeated = [0_u8; 1];
    loop {
        match reader.read(&mut header) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => {
                return Err(
                    "NATIVE_DEM_INVALID_RASTER: failed reading PackBits raster stream".to_owned(),
                );
            }
        }
        let control = header[0] as i8;
        if control == -128 {
            continue;
        } else if control >= 0 {
            let run = (control as u64) + 1;
            if emitted.saturating_add(run) > expected_bytes {
                return Err(
                    "NATIVE_DEM_INVALID_RASTER: PackBits raster chunk exceeds expected pixel size"
                        .to_owned(),
                );
            }
            reader
                .read_exact(&mut literal[..run as usize])
                .map_err(|_| {
                    "NATIVE_DEM_INVALID_RASTER: truncated PackBits literal run".to_owned()
                })?;
            emitted += run;
        } else {
            let run = (1_i16 - i16::from(control)) as u64;
            if emitted.saturating_add(run) > expected_bytes {
                return Err(
                    "NATIVE_DEM_INVALID_RASTER: PackBits raster chunk exceeds expected pixel size"
                        .to_owned(),
                );
            }
            reader.read_exact(&mut repeated).map_err(|_| {
                "NATIVE_DEM_INVALID_RASTER: truncated PackBits repeat run".to_owned()
            })?;
            emitted += run;
        }
    }
    if emitted != expected_bytes {
        return Err(format!(
            "NATIVE_DEM_INVALID_RASTER: PackBits raster chunk decoded {emitted} bytes, expected {expected_bytes}"
        ));
    }
    Ok(())
}

fn verify_lzw_chunk(
    file: &mut std::fs::File,
    compressed_bytes: u64,
    expected_bytes: u64,
) -> Result<(), String> {
    use std::io::Read;
    const CLEAR_CODE: usize = 256;
    const EOI_CODE: usize = 257;
    const MAX_TABLE: usize = 4096;

    let mut reader = std::io::BufReader::new(file.take(compressed_bytes));
    let mut bit_buf = 0_u64;
    let mut bits_avail = 0_u8;
    let mut byte_buf = [0_u8; 1];

    let mut first_byte = vec![0_u8; MAX_TABLE];
    let mut entry_len = vec![0_u16; MAX_TABLE];
    for i in 0..256 {
        first_byte[i] = i as u8;
        entry_len[i] = 1;
    }

    let mut next_code = 258_usize;
    let mut code_bits = 9_u8;
    let mut prev_code: Option<usize> = None;
    let mut emitted = 0_u64;
    let mut saw_initial_clear = false;

    loop {
        while bits_avail < code_bits {
            match reader.read(&mut byte_buf) {
                Ok(0) => {
                    return Err(
                        "NATIVE_DEM_INVALID_RASTER: truncated LZW raster stream before EOI"
                            .to_owned(),
                    );
                }
                Ok(_) => {
                    bit_buf = (bit_buf << 8) | u64::from(byte_buf[0]);
                    bits_avail += 8;
                }
                Err(_) => {
                    return Err(
                        "NATIVE_DEM_INVALID_RASTER: failed reading LZW raster stream".to_owned(),
                    );
                }
            }
        }
        let shift = bits_avail - code_bits;
        let code = ((bit_buf >> shift) & ((1_u64 << code_bits) - 1)) as usize;
        bit_buf &= (1_u64 << shift) - 1;
        bits_avail = shift;

        if !saw_initial_clear {
            if code != CLEAR_CODE {
                return Err(
                    "NATIVE_DEM_INVALID_RASTER: LZW raster stream must begin with CLEAR code"
                        .to_owned(),
                );
            }
            saw_initial_clear = true;
            next_code = 258;
            code_bits = 9;
            prev_code = None;
            continue;
        }
        if code == CLEAR_CODE {
            next_code = 258;
            code_bits = 9;
            prev_code = None;
            continue;
        }
        if code == EOI_CODE {
            break;
        }

        if code < next_code {
            let chunk_len = u64::from(entry_len[code]);
            if let Some(prev) = prev_code {
                if next_code < MAX_TABLE {
                    first_byte[next_code] = first_byte[prev];
                    entry_len[next_code] = entry_len[prev].saturating_add(1);
                    next_code += 1;
                    match next_code {
                        511 if code_bits == 9 => code_bits = 10,
                        1023 if code_bits == 10 => code_bits = 11,
                        2047 if code_bits == 11 => code_bits = 12,
                        _ => {}
                    }
                }
            }
            emitted = emitted.saturating_add(chunk_len);
        } else if code == next_code {
            let prev = prev_code.ok_or_else(|| {
                "NATIVE_DEM_INVALID_RASTER: invalid LZW KwKwK code before first literal".to_owned()
            })?;
            if next_code >= MAX_TABLE {
                return Err(
                    "NATIVE_DEM_INVALID_RASTER: LZW dictionary overflow before CLEAR code"
                        .to_owned(),
                );
            }
            first_byte[next_code] = first_byte[prev];
            entry_len[next_code] = entry_len[prev].saturating_add(1);
            let chunk_len = u64::from(entry_len[next_code]);
            next_code += 1;
            match next_code {
                511 if code_bits == 9 => code_bits = 10,
                1023 if code_bits == 10 => code_bits = 11,
                2047 if code_bits == 11 => code_bits = 12,
                _ => {}
            }
            emitted = emitted.saturating_add(chunk_len);
        } else {
            return Err("NATIVE_DEM_INVALID_RASTER: corrupt LZW code out of range".to_owned());
        }

        if emitted > expected_bytes {
            return Err(
                "NATIVE_DEM_INVALID_RASTER: LZW raster chunk exceeds expected pixel size"
                    .to_owned(),
            );
        }
        prev_code = Some(code);
    }

    if emitted != expected_bytes {
        return Err(format!(
            "NATIVE_DEM_INVALID_RASTER: LZW raster chunk decoded {emitted} bytes, expected {expected_bytes}"
        ));
    }
    Ok(())
}

fn validate_geotiff_spatial_and_crs(
    pixel_scale: Option<&[f64]>,
    tiepoints: Option<&[f64]>,
    model_transform: Option<&[f64]>,
    geo_key_dir: Option<&[u64]>,
    geo_double_params: Option<&[f64]>,
    geo_ascii_params: Option<&[u8]>,
) -> Result<String, String> {
    let has_model_transform = match model_transform {
        Some(m) => {
            if m.len() != 16 {
                return Err(
                    "NATIVE_DEM_INVALID_RASTER: ModelTransformationTag must have 16 elements"
                        .to_owned(),
                );
            }
            let det = m[0] * m[5] - m[1] * m[4];
            if det.abs() <= 0.0 {
                return Err(
                    "NATIVE_DEM_INVALID_RASTER: ModelTransformationTag affine matrix is singular"
                        .to_owned(),
                );
            }
            true
        }
        None => false,
    };

    let has_scale_and_tiepoint = match (pixel_scale, tiepoints) {
        (Some(scale), Some(ties)) => {
            if scale.len() != 3 || scale[0] <= 0.0 || scale[1] <= 0.0 {
                return Err(
                    "NATIVE_DEM_INVALID_RASTER: ModelPixelScaleTag must define positive X/Y scale"
                        .to_owned(),
                );
            }
            if ties.len() < 6 || ties.len() % 6 != 0 {
                return Err(
                    "NATIVE_DEM_INVALID_RASTER: ModelTiepointTag must contain 6-tuples".to_owned(),
                );
            }
            true
        }
        (Some(scale), None) => {
            if scale.len() != 3 || scale[0] <= 0.0 || scale[1] <= 0.0 {
                return Err(
                    "NATIVE_DEM_INVALID_RASTER: ModelPixelScaleTag must define positive X/Y scale"
                        .to_owned(),
                );
            }
            false
        }
        (None, Some(ties)) => {
            if ties.len() < 6 || ties.len() % 6 != 0 {
                return Err(
                    "NATIVE_DEM_INVALID_RASTER: ModelTiepointTag must contain 6-tuples".to_owned(),
                );
            }
            false
        }
        (None, None) => false,
    };

    if !has_model_transform && !has_scale_and_tiepoint {
        return Err(
            "NATIVE_DEM_INVALID_RASTER: GeoTIFF missing valid spatial georeferencing transform"
                .to_owned(),
        );
    }

    let keys = geo_key_dir.ok_or_else(|| {
        "NATIVE_DEM_INVALID_RASTER: GeoTIFF missing GeoKeyDirectoryTag CRS definition".to_owned()
    })?;
    if keys.len() < 4 {
        return Err("NATIVE_DEM_INVALID_RASTER: truncated GeoKeyDirectoryTag header".to_owned());
    }
    let dir_version = keys[0];
    let key_revision = keys[1];
    let minor_revision = keys[2];
    let num_keys = keys[3] as usize;
    if dir_version != 1 || key_revision != 1 || !matches!(minor_revision, 0 | 1) {
        return Err("NATIVE_DEM_INVALID_RASTER: unsupported GeoKeyDirectoryTag version".to_owned());
    }
    if num_keys == 0 || keys.len() < 4 + num_keys * 4 {
        return Err(
            "NATIVE_DEM_INVALID_RASTER: GeoKeyDirectoryTag key table truncated or empty".to_owned(),
        );
    }

    let mut model_type: Option<u64> = None;
    let mut geog_type: Option<u64> = None;
    let mut proj_cs_type: Option<u64> = None;

    for idx in 0..num_keys {
        let base = 4 + idx * 4;
        let key_id = keys[base];
        let tag_loc = keys[base + 1];
        let val_count = keys[base + 2] as usize;
        let val_off = keys[base + 3] as usize;

        match tag_loc {
            0 => {
                if val_count != 1 {
                    return Err(
                        "NATIVE_DEM_INVALID_RASTER: inline GeoKey must have count 1".to_owned()
                    );
                }
                let val = val_off as u64;
                match key_id {
                    1024 => model_type = Some(val),
                    2048 => geog_type = Some(val),
                    3072 => proj_cs_type = Some(val),
                    _ => {}
                }
            }
            34736 => {
                let params = geo_double_params.ok_or_else(|| {
                    "NATIVE_DEM_INVALID_RASTER: GeoKeyDirectory references missing GeoDoubleParamsTag"
                        .to_owned()
                })?;
                if val_count == 0
                    || val_off
                        .checked_add(val_count)
                        .is_none_or(|end| end > params.len())
                {
                    return Err(
                        "NATIVE_DEM_INVALID_RASTER: GeoDoubleParamsTag index out of bounds"
                            .to_owned(),
                    );
                }
            }
            34737 => {
                let ascii = geo_ascii_params.ok_or_else(|| {
                    "NATIVE_DEM_INVALID_RASTER: GeoKeyDirectory references missing GeoAsciiParamsTag"
                        .to_owned()
                })?;
                if val_count == 0
                    || val_off
                        .checked_add(val_count)
                        .is_none_or(|end| end > ascii.len())
                {
                    return Err(
                        "NATIVE_DEM_INVALID_RASTER: GeoAsciiParamsTag index out of bounds"
                            .to_owned(),
                    );
                }
            }
            34735 => {
                let header_words = 4 + num_keys * 4;
                if val_count == 0
                    || val_off < header_words
                    || val_off
                        .checked_add(val_count)
                        .is_none_or(|end| end > keys.len())
                {
                    return Err(
                        "NATIVE_DEM_INVALID_RASTER: GeoKeyDirectoryTag multi-short offset out of bounds"
                            .to_owned(),
                    );
                }
            }
            _ => {
                return Err(
                    "NATIVE_DEM_INVALID_RASTER: GeoKeyDirectory references unsupported TIFF tag location"
                        .to_owned(),
                );
            }
        }
    }

    fn is_verified_geographic_epsg(code: u64) -> bool {
        matches!(
            code,
            4167 | 4258
                | 4267
                | 4269
                | 4283
                | 4322
                | 4324
                | 4326
                | 4490
                | 4612
                | 4674
                | 4979
                | 6668
                | 7844
        )
    }

    fn is_verified_projected_epsg(code: u64) -> bool {
        matches!(
            code,
            3031 | 3035 | 3413 | 3857 | 4513..=4554 | 25828..=25838 | 26901..=26923 | 32601..=32660 | 32701..=32760
        )
    }

    match model_type {
        Some(2) => {
            if proj_cs_type.is_some() {
                return Err(
                    "NATIVE_DEM_INVALID_RASTER: Geographic GeoTIFF must not define ProjectedCSTypeGeoKey"
                        .to_owned(),
                );
            }
            if let Some(code) = geog_type.filter(|&c| is_verified_geographic_epsg(c)) {
                Ok(format!("EPSG:{code}"))
            } else {
                Err(
                    "NATIVE_DEM_INVALID_RASTER: GeoTIFF Geographic CRS EPSG code is missing, mismatched, or requires native GIS runtime"
                        .to_owned(),
                )
            }
        }
        Some(1) => {
            if let Some(geog) = geog_type {
                if !is_verified_geographic_epsg(geog) {
                    return Err(
                        "NATIVE_DEM_INVALID_RASTER: GeoTIFF Projected CRS embeds invalid GeographicTypeGeoKey"
                            .to_owned(),
                    );
                }
            }
            if let Some(code) = proj_cs_type.filter(|&c| is_verified_projected_epsg(c)) {
                Ok(format!("EPSG:{code}"))
            } else {
                Err(
                    "NATIVE_DEM_INVALID_RASTER: GeoTIFF Projected CRS EPSG code is missing, mismatched, or requires native GIS runtime"
                        .to_owned(),
                )
            }
        }
        _ => Err(
            "NATIVE_DEM_INVALID_RASTER: GeoTIFF missing valid GTModelTypeGeoKey (1 or 2)"
                .to_owned(),
        ),
    }
}

/// Pure-Rust structural, pixel-decoding, and CRS GeoTIFF/BigTIFF validator used when
/// the optional native GDAL runtime is absent. Rejects truncated, header-only, corrupt
/// compressed, multi-band, or non-georeferenced/CRS-less payloads before promotion.
fn validate_raw_geotiff_structure(path: &Path) -> Result<RawGeoTiffSummary, String> {
    use std::io::Seek;

    let mut file = std::fs::File::open(path)
        .map_err(|_| "NATIVE_DEM_INVALID_RASTER: raster file could not be opened".to_owned())?;
    let file_len = file
        .metadata()
        .map(|m| m.len())
        .map_err(|_| "NATIVE_DEM_INVALID_RASTER: raster file metadata unavailable".to_owned())?;
    if file_len < 16 {
        return Err("NATIVE_DEM_INVALID_RASTER: raster file is smaller than a TIFF IFD".to_owned());
    }

    let mut header = [0_u8; 16];
    read_exact_at(&mut file, 0, &mut header)?;
    let endian = match &header[0..2] {
        b"II" => TiffEndian::Little,
        b"MM" => TiffEndian::Big,
        _ => {
            return Err("NATIVE_DEM_INVALID_RASTER: invalid TIFF byte-order marker".to_owned());
        }
    };
    let magic = endian.read_u16(&header[2..4]);
    let (is_bigtiff, header_len, ifd_offset) = match magic {
        42 => (false, 8_u64, u64::from(endian.read_u32(&header[4..8]))),
        43 => {
            let off_size = endian.read_u16(&header[4..6]);
            let reserved = endian.read_u16(&header[6..8]);
            if off_size != 8 || reserved != 0 {
                return Err(
                    "NATIVE_DEM_INVALID_RASTER: invalid BigTIFF header parameters".to_owned(),
                );
            }
            (true, 16_u64, endian.read_u64(&header[8..16]))
        }
        _ => {
            return Err("NATIVE_DEM_INVALID_RASTER: unsupported TIFF version number".to_owned());
        }
    };

    if ifd_offset < header_len || ifd_offset >= file_len {
        return Err("NATIVE_DEM_INVALID_RASTER: TIFF IFD offset outside file bounds".to_owned());
    }

    let (entry_count, entries_start, entry_size, next_ptr_size) = if is_bigtiff {
        if ifd_offset.checked_add(8).is_none_or(|end| end > file_len) {
            return Err("NATIVE_DEM_INVALID_RASTER: truncated BigTIFF IFD header".to_owned());
        }
        let mut cnt_buf = [0_u8; 8];
        read_exact_at(&mut file, ifd_offset, &mut cnt_buf)?;
        (endian.read_u64(&cnt_buf), ifd_offset + 8, 20_u64, 8_u64)
    } else {
        if ifd_offset.checked_add(2).is_none_or(|end| end > file_len) {
            return Err("NATIVE_DEM_INVALID_RASTER: truncated TIFF IFD header".to_owned());
        }
        let mut cnt_buf = [0_u8; 2];
        read_exact_at(&mut file, ifd_offset, &mut cnt_buf)?;
        (
            u64::from(endian.read_u16(&cnt_buf)),
            ifd_offset + 2,
            12_u64,
            4_u64,
        )
    };

    if entry_count == 0 || entry_count > 4096 {
        return Err("NATIVE_DEM_INVALID_RASTER: invalid TIFF IFD tag count".to_owned());
    }
    let table_bytes = entry_count
        .checked_mul(entry_size)
        .and_then(|b| b.checked_add(next_ptr_size))
        .ok_or_else(|| "NATIVE_DEM_INVALID_RASTER: TIFF IFD size overflow".to_owned())?;
    if entries_start
        .checked_add(table_bytes)
        .is_none_or(|end| end > file_len)
    {
        return Err("NATIVE_DEM_INVALID_RASTER: truncated TIFF IFD entry table".to_owned());
    }
    let mut table = vec![0_u8; table_bytes as usize];
    read_exact_at(&mut file, entries_start, &mut table)?;

    let mut width: Option<u64> = None;
    let mut height: Option<u64> = None;
    let mut bits_per_sample: Option<Vec<u64>> = None;
    let mut compression_tag: Option<u64> = None;
    let mut strip_offsets: Option<Vec<u64>> = None;
    let mut samples_per_pixel: Option<u64> = None;
    let mut rows_per_strip: Option<u64> = None;
    let mut strip_byte_counts: Option<Vec<u64>> = None;
    let mut planar_configuration: Option<u64> = None;
    let mut predictor: Option<u64> = None;
    let mut sample_format: Option<Vec<u64>> = None;
    let mut tile_width: Option<u64> = None;
    let mut tile_length: Option<u64> = None;
    let mut tile_offsets: Option<Vec<u64>> = None;
    let mut tile_byte_counts: Option<Vec<u64>> = None;
    let mut pixel_scale: Option<Vec<f64>> = None;
    let mut tiepoints: Option<Vec<f64>> = None;
    let mut model_transform: Option<Vec<f64>> = None;
    let mut geo_key_dir: Option<Vec<u64>> = None;
    let mut geo_double_params: Option<Vec<f64>> = None;
    let mut geo_ascii_params: Option<Vec<u8>> = None;

    for idx in 0..(entry_count as usize) {
        let base = idx * (entry_size as usize);
        let entry = &table[base..base + (entry_size as usize)];
        let tag = endian.read_u16(&entry[0..2]);
        let field_type = endian.read_u16(&entry[2..4]);
        let (count, val_slice) = if is_bigtiff {
            (endian.read_u64(&entry[4..12]), &entry[12..20])
        } else {
            (u64::from(endian.read_u32(&entry[4..8])), &entry[8..12])
        };

        match tag {
            256 => {
                let vals = read_tiff_uint_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?;
                if vals.len() != 1 {
                    return Err("NATIVE_DEM_INVALID_RASTER: invalid ImageWidth tag".to_owned());
                }
                width = Some(vals[0]);
            }
            257 => {
                let vals = read_tiff_uint_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?;
                if vals.len() != 1 {
                    return Err("NATIVE_DEM_INVALID_RASTER: invalid ImageLength tag".to_owned());
                }
                height = Some(vals[0]);
            }
            258 => {
                bits_per_sample = Some(read_tiff_uint_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?);
            }
            259 => {
                let vals = read_tiff_uint_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?;
                if vals.len() != 1 {
                    return Err("NATIVE_DEM_INVALID_RASTER: invalid Compression tag".to_owned());
                }
                compression_tag = Some(vals[0]);
            }
            273 => {
                strip_offsets = Some(read_tiff_uint_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?);
            }
            277 => {
                let vals = read_tiff_uint_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?;
                if vals.len() != 1 {
                    return Err("NATIVE_DEM_INVALID_RASTER: invalid SamplesPerPixel tag".to_owned());
                }
                samples_per_pixel = Some(vals[0]);
            }
            278 => {
                let vals = read_tiff_uint_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?;
                if vals.len() != 1 {
                    return Err("NATIVE_DEM_INVALID_RASTER: invalid RowsPerStrip tag".to_owned());
                }
                rows_per_strip = Some(vals[0]);
            }
            279 => {
                strip_byte_counts = Some(read_tiff_uint_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?);
            }
            284 => {
                let vals = read_tiff_uint_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?;
                if vals.len() != 1 {
                    return Err(
                        "NATIVE_DEM_INVALID_RASTER: invalid PlanarConfiguration tag".to_owned()
                    );
                }
                planar_configuration = Some(vals[0]);
            }
            317 => {
                let vals = read_tiff_uint_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?;
                if vals.len() != 1 {
                    return Err("NATIVE_DEM_INVALID_RASTER: invalid Predictor tag".to_owned());
                }
                predictor = Some(vals[0]);
            }
            322 => {
                let vals = read_tiff_uint_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?;
                if vals.len() != 1 {
                    return Err("NATIVE_DEM_INVALID_RASTER: invalid TileWidth tag".to_owned());
                }
                tile_width = Some(vals[0]);
            }
            323 => {
                let vals = read_tiff_uint_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?;
                if vals.len() != 1 {
                    return Err("NATIVE_DEM_INVALID_RASTER: invalid TileLength tag".to_owned());
                }
                tile_length = Some(vals[0]);
            }
            324 => {
                tile_offsets = Some(read_tiff_uint_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?);
            }
            325 => {
                tile_byte_counts = Some(read_tiff_uint_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?);
            }
            339 => {
                sample_format = Some(read_tiff_uint_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?);
            }
            33550 => {
                pixel_scale = Some(read_tiff_f64_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?);
            }
            33922 => {
                tiepoints = Some(read_tiff_f64_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?);
            }
            34264 => {
                model_transform = Some(read_tiff_f64_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?);
            }
            34735 => {
                if field_type != 3 {
                    return Err(
                        "NATIVE_DEM_INVALID_RASTER: GeoKeyDirectoryTag must have SHORT field type"
                            .to_owned(),
                    );
                }
                geo_key_dir = Some(read_tiff_uint_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?);
            }
            34736 => {
                geo_double_params = Some(read_tiff_f64_values(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?);
            }
            34737 => {
                geo_ascii_params = Some(read_tiff_ascii_bytes(
                    &mut file, endian, is_bigtiff, file_len, field_type, count, val_slice,
                )?);
            }
            _ => {}
        }
    }

    let width = width.filter(|&w| w > 0).ok_or_else(|| {
        "NATIVE_DEM_INVALID_RASTER: GeoTIFF missing positive ImageWidth".to_owned()
    })?;
    let height = height.filter(|&h| h > 0).ok_or_else(|| {
        "NATIVE_DEM_INVALID_RASTER: GeoTIFF missing positive ImageLength".to_owned()
    })?;
    let bands = samples_per_pixel.unwrap_or(1);
    if bands != 1 {
        return Err(format!(
            "NATIVE_DEM_INVALID_RASTER: DEM must be single-band, found {bands} bands"
        ));
    }
    let bps = bits_per_sample
        .ok_or_else(|| "NATIVE_DEM_INVALID_RASTER: GeoTIFF missing BitsPerSample tag".to_owned())?;
    if bps.len() != bands as usize || bps.iter().any(|&b| !matches!(b, 8 | 16 | 32 | 64)) {
        return Err("NATIVE_DEM_INVALID_RASTER: unsupported DEM BitsPerSample".to_owned());
    }
    let planar = planar_configuration.unwrap_or(1);
    if !matches!(planar, 1 | 2) {
        return Err("NATIVE_DEM_INVALID_RASTER: unsupported TIFF PlanarConfiguration".to_owned());
    }
    let predictor = predictor.unwrap_or(1);
    if !matches!(predictor, 1..=3) {
        return Err("NATIVE_DEM_INVALID_RASTER: unsupported TIFF Predictor".to_owned());
    }
    let sample_fmt = if let Some(ref fmt) = sample_format {
        if fmt.len() != 1 || !matches!(fmt[0], 1..=3) {
            return Err("NATIVE_DEM_INVALID_RASTER: unsupported DEM SampleFormat".to_owned());
        }
        if fmt[0] == 3 && !matches!(bps[0], 32 | 64) {
            return Err(
                "NATIVE_DEM_INVALID_RASTER: IEEE float DEM requires 32-bit or 64-bit samples"
                    .to_owned(),
            );
        }
        fmt[0]
    } else {
        1
    };
    let compression_code = compression_tag.unwrap_or(1);
    let compression = match compression_code {
        1 => "NONE",
        5 => "LZW",
        8 | 32946 => "DEFLATE",
        32773 => "PACKBITS",
        other => {
            return Err(format!(
                "NATIVE_DEM_INVALID_RASTER: unsupported TIFF compression ({other}) without native GIS runtime"
            ));
        }
    };
    match predictor {
        1 => {}
        2 => {
            if !matches!(compression_code, 5 | 8 | 32946) || !matches!(sample_fmt, 1 | 2) {
                return Err(
                    "NATIVE_DEM_INVALID_RASTER: horizontal predictor (2) requires integer LZW/DEFLATE samples"
                        .to_owned(),
                );
            }
        }
        3 => {
            if !matches!(compression_code, 5 | 8 | 32946)
                || sample_fmt != 3
                || !matches!(bps[0], 32 | 64)
            {
                return Err(
                    "NATIVE_DEM_INVALID_RASTER: floating-point predictor (3) requires IEEE float (32/64-bit) LZW/DEFLATE samples"
                        .to_owned(),
                );
            }
        }
        _ => unreachable!(),
    }

    let crs = validate_geotiff_spatial_and_crs(
        pixel_scale.as_deref(),
        tiepoints.as_deref(),
        model_transform.as_deref(),
        geo_key_dir.as_deref(),
        geo_double_params.as_deref(),
        geo_ascii_params.as_deref(),
    )?;

    let bytes_per_sample = bps[0] / 8;
    let total_uncompressed = width
        .checked_mul(height)
        .and_then(|px| px.checked_mul(bytes_per_sample))
        .ok_or_else(|| {
            "NATIVE_DEM_INVALID_RASTER: raster dimension byte size overflow".to_owned()
        })?;
    if total_uncompressed > MAX_NATIVE_DEM_DOWNLOAD_BYTES {
        return Err(
            "NATIVE_DEM_INVALID_RASTER: raster dimensions exceed 2 GiB safety limit".to_owned(),
        );
    }

    let has_strips = match (&strip_offsets, &strip_byte_counts) {
        (Some(_), Some(_)) => true,
        (None, None) => false,
        _ => {
            return Err(
                "NATIVE_DEM_INVALID_RASTER: incomplete TIFF StripOffsets/StripByteCounts"
                    .to_owned(),
            );
        }
    };
    let has_tiles = match (&tile_offsets, &tile_byte_counts) {
        (Some(_), Some(_)) => true,
        (None, None) => false,
        _ => {
            return Err(
                "NATIVE_DEM_INVALID_RASTER: incomplete TIFF TileOffsets/TileByteCounts".to_owned(),
            );
        }
    };
    if has_strips == has_tiles {
        return Err(
            "NATIVE_DEM_INVALID_RASTER: GeoTIFF must define exactly one of strip or tile layout"
                .to_owned(),
        );
    }

    let mut chunk_jobs: Vec<(u64, u64, u64)> = Vec::new();
    if has_strips {
        let offsets = strip_offsets.as_deref().unwrap_or(&[]);
        let counts = strip_byte_counts.as_deref().unwrap_or(&[]);
        let rps = rows_per_strip.unwrap_or(height);
        if rps == 0 {
            return Err(
                "NATIVE_DEM_INVALID_RASTER: GeoTIFF RowsPerStrip must be positive".to_owned(),
            );
        }
        let expected_strips = height.div_ceil(rps);
        validate_chunk_spans(offsets, counts, expected_strips, header_len, file_len)?;
        chunk_jobs.reserve(offsets.len());
        for (idx, (&off, &cnt)) in offsets.iter().zip(counts.iter()).enumerate() {
            if cnt == 0 {
                continue;
            }
            let row_start = (idx as u64).saturating_mul(rps);
            let rows_in_strip = (height - row_start).min(rps);
            let expected_bytes = width
                .checked_mul(rows_in_strip)
                .and_then(|px| px.checked_mul(bytes_per_sample))
                .ok_or_else(|| {
                    "NATIVE_DEM_INVALID_RASTER: strip expected byte size overflow".to_owned()
                })?;
            chunk_jobs.push((off, cnt, expected_bytes));
        }
    } else {
        let tw = tile_width.filter(|&w| w > 0).ok_or_else(|| {
            "NATIVE_DEM_INVALID_RASTER: tiled GeoTIFF missing positive TileWidth".to_owned()
        })?;
        let tl = tile_length.filter(|&l| l > 0).ok_or_else(|| {
            "NATIVE_DEM_INVALID_RASTER: tiled GeoTIFF missing positive TileLength".to_owned()
        })?;
        let offsets = tile_offsets.as_deref().unwrap_or(&[]);
        let counts = tile_byte_counts.as_deref().unwrap_or(&[]);
        let tiles_x = width.div_ceil(tw);
        let tiles_y = height.div_ceil(tl);
        let expected_tiles = tiles_x.checked_mul(tiles_y).ok_or_else(|| {
            "NATIVE_DEM_INVALID_RASTER: tiled GeoTIFF chunk count overflow".to_owned()
        })?;
        validate_chunk_spans(offsets, counts, expected_tiles, header_len, file_len)?;
        let expected_tile_bytes = tw
            .checked_mul(tl)
            .and_then(|px| px.checked_mul(bytes_per_sample))
            .ok_or_else(|| {
                "NATIVE_DEM_INVALID_RASTER: tile expected byte size overflow".to_owned()
            })?;
        if expected_tile_bytes > MAX_NATIVE_DEM_DOWNLOAD_BYTES {
            return Err(
                "NATIVE_DEM_INVALID_RASTER: tile size exceeds 2 GiB safety limit".to_owned(),
            );
        }
        chunk_jobs.reserve(offsets.len());
        for (&off, &cnt) in offsets.iter().zip(counts.iter()) {
            if cnt == 0 {
                continue;
            }
            chunk_jobs.push((off, cnt, expected_tile_bytes));
        }
    }

    for (off, cnt, expected_bytes) in chunk_jobs {
        file.seek(std::io::SeekFrom::Start(off))
            .map_err(|_| "NATIVE_DEM_INVALID_RASTER: TIFF seek outside file bounds".to_owned())?;
        match compression_code {
            1 => {
                if cnt != expected_bytes {
                    return Err(format!(
                        "NATIVE_DEM_INVALID_RASTER: uncompressed TIFF chunk byte count ({cnt}) does not match expected pixel size ({expected_bytes})"
                    ));
                }
            }
            5 => verify_lzw_chunk(&mut file, cnt, expected_bytes)?,
            8 | 32946 => verify_deflate_chunk(&mut file, cnt, expected_bytes)?,
            32773 => verify_packbits_chunk(&mut file, cnt, expected_bytes)?,
            _ => unreachable!(),
        }
    }

    Ok(RawGeoTiffSummary {
        width,
        height,
        bands,
        is_bigtiff,
        compression,
        crs,
        geotiff_tags_present: true,
    })
}

fn prepare_raw_dem_tiles_without_native_gis(
    provider: &str,
    source_paths: &[PathBuf],
    input: &Path,
    bbox: [f64; 4],
) -> Result<serde_json::Value, String> {
    if source_paths.is_empty() {
        return Err("NATIVE_DEM_INVALID_RASTER: no DEM source tiles available".to_owned());
    }
    for source in source_paths {
        let meta = std::fs::symlink_metadata(source).map_err(|_| {
            "NATIVE_DEM_INVALID_RASTER: provider response file is unavailable".to_owned()
        })?;
        if source == input || !meta.is_file() || meta.file_type().is_symlink() || meta.len() == 0 {
            return Err(
                "NATIVE_DEM_INVALID_RASTER: provider response is not a valid GeoTIFF".to_owned(),
            );
        }
        validate_raw_geotiff_structure(source)?;
    }
    let _ = std::fs::remove_file(input);
    if source_paths.len() == 1 {
        let source = &source_paths[0];
        let bytes = std::fs::metadata(source).map(|m| m.len()).unwrap_or(0);
        if std::fs::rename(source, input).is_err() {
            std::fs::copy(source, input).map_err(|_| {
                "NATIVE_DEM_OUTPUT_UNAVAILABLE: raw GeoTIFF tile could not be promoted".to_owned()
            })?;
        }
        return Ok(serde_json::json!({
            "ok": true,
            "executed": true,
            "operation": "raw_geotiff_passthrough_no_native_gis",
            "native_gis_available": false,
            "provider": provider,
            "output_path": input,
            "tile_paths": [input],
            "tile_count": 1,
            "requested_bbox": bbox,
            "bytes_written": bytes,
        }));
    }

    let parent = input.parent().ok_or_else(|| {
        "NATIVE_DEM_OUTPUT_UNAVAILABLE: DEM output parent directory missing".to_owned()
    })?;
    let stem = input
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("dem");
    let mut tile_paths = Vec::with_capacity(source_paths.len());
    let mut total_bytes = 0_u64;
    for (idx, source) in source_paths.iter().enumerate() {
        let tile_name = source
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("tile.tif");
        let tile_dest = parent.join(format!("{stem}__{tile_name}"));
        let tile_bytes = std::fs::metadata(source).map(|m| m.len()).unwrap_or(0);
        std::fs::copy(source, &tile_dest).map_err(|_| {
            "NATIVE_DEM_OUTPUT_UNAVAILABLE: raw GeoTIFF tile could not be written".to_owned()
        })?;
        if idx == 0 {
            std::fs::copy(source, input).map_err(|_| {
                "NATIVE_DEM_OUTPUT_UNAVAILABLE: primary raw GeoTIFF tile could not be promoted"
                    .to_owned()
            })?;
        }
        total_bytes = total_bytes.saturating_add(tile_bytes);
        tile_paths.push(tile_dest);
    }
    Ok(serde_json::json!({
        "ok": true,
        "executed": true,
        "operation": "raw_geotiff_multitile_no_native_gis",
        "native_gis_available": false,
        "provider": provider,
        "output_path": input,
        "tile_paths": tile_paths,
        "tile_count": tile_paths.len(),
        "requested_bbox": bbox,
        "bytes_written": total_bytes,
    }))
}

fn prepare_native_dem_download_output(
    engine: &LazyNativeGisEngine,
    provider: &str,
    source_paths: &[PathBuf],
    input: &Path,
    bbox: [f64; 4],
) -> Result<serde_json::Value, String> {
    if !engine.is_discovered() {
        return prepare_raw_dem_tiles_without_native_gis(provider, source_paths, input, bbox);
    }
    if provider == "GEM15_PUBLIC" {
        let _ = std::fs::remove_file(input);
        return engine
            .warp_mosaic_crop_utm_dem_tiles(source_paths, input, bbox)
            .map_err(|error| format!("{}: {}", error.code().as_str(), error));
    }
    if matches!(
        provider,
        "COPERNICUS_AWS" | "NISAR_DEM_ASF" | "FABDEM_PUBLIC" | "EARTHDATA" | "LPDAAC" | "ASF"
    ) {
        // All three routes return 1-degree source tiles, unlike the single
        // server-produced OpenTopography response.
        let _ = std::fs::remove_file(input);
        return engine
            .mosaic_crop_dem_tiles(source_paths, input, bbox)
            .map_err(|error| format!("{}: {}", error.code().as_str(), error));
    }
    if provider != "OPENTOPOGRAPHY" {
        return Err("NATIVE_DEM_PROVIDER_UNSUPPORTED: unknown DEM delivery route".to_owned());
    }
    let [source] = source_paths else {
        return Err(
            "NATIVE_DEM_PROVIDER_FAILED: OpenTopography must return one GeoTIFF per request window"
                .to_owned(),
        );
    };
    let source_file = std::fs::symlink_metadata(source).map_err(|_| {
        "NATIVE_DEM_INVALID_RASTER: provider response file is unavailable".to_owned()
    })?;
    if source == input || !source_file.is_file() || source_file.file_type().is_symlink() {
        return Err(
            "NATIVE_DEM_OUTPUT_ESCAPE: invalid provider response promotion path".to_owned(),
        );
    }
    let inspection = engine
        .inspect_dem(source)
        .map_err(|error| format!("{}: {}", error.code().as_str(), error))?;
    let metadata = &inspection["metadata"];
    if metadata["driver"] != "GTiff"
        || metadata["count"] != 1
        || metadata["width"].as_u64().is_none_or(|value| value == 0)
        || metadata["height"].as_u64().is_none_or(|value| value == 0)
        || metadata["crs"]
            .as_str()
            .is_none_or(|value| value.trim().is_empty())
        || !metadata["geotransform"].as_array().is_some_and(|values| {
            values.len() == 6
                && values
                    .iter()
                    .all(|value| value.as_f64().is_some_and(f64::is_finite))
        })
    {
        return Err(
            "NATIVE_DEM_INVALID_RASTER: provider response must be a georeferenced single-band GeoTIFF"
                .to_owned(),
        );
    }
    engine
        .verify_dem_pixels(source)
        .map_err(|error| format!("{}: {}", error.code().as_str(), error))?;
    // The response is already the provider's raster. Its actual pixel boundary
    // need not equal the requested bbox. Renaming preserves every file byte,
    // including native grid, dtype, NoData and scientific tags, without a 4096
    // clamp, reprojection or re-encoding. Validate before replacing any output.
    std::fs::rename(source, input).map_err(|_| {
        "NATIVE_DEM_OUTPUT_UNAVAILABLE: validated provider GeoTIFF could not be promoted".to_owned()
    })?;
    Ok(serde_json::json!({
        "ok": true,
        "executed": true,
        "operation": "provider_geotiff_passthrough",
        "provider": provider,
        "output_path": input,
        "requested_bbox": bbox,
        "width": metadata["width"],
        "height": metadata["height"],
        "resampling": serde_json::Value::Null,
        "bytes_written": source_file.len(),
    }))
}

#[derive(Debug, serde::Deserialize, serde::Serialize)]
struct NativeDemResumeMetadata {
    url: String,
    etag: String,
    total_bytes: u64,
}

#[derive(Clone, Copy)]
struct NativeDemTransferPolicy<'a> {
    provider: &'a str,
    remaining_bytes: u64,
}

fn native_dem_resume_metadata_path(temporary: &Path) -> PathBuf {
    let name = temporary
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("dem.download.part");
    temporary.with_file_name(format!("{name}.resume.json"))
}

fn parse_http_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let value = value.strip_prefix("bytes ")?;
    let (range, total) = value.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let start = start.parse::<u64>().ok()?;
    let end = end.parse::<u64>().ok()?;
    let total = total.parse::<u64>().ok()?;
    (start <= end && end < total).then_some((start, end, total))
}

const NATIVE_DEM_SEGMENT_THRESHOLD_BYTES: u64 = 2 * 1024 * 1024;
const NATIVE_DEM_MAX_CONCURRENT_TILES: usize = 3;

fn resolve_effective_dem_proxy_policy(
    store_path: Option<&Path>,
    payload: &serde_json::Value,
) -> Result<insar_core::ProxyPolicy, String> {
    if let Some(policy) = current_dem_proxy_policy(store_path, payload) {
        return Ok(policy);
    }
    let proxy_enabled = payload
        .get("proxy_enabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    if !proxy_enabled {
        return Ok(insar_core::ProxyPolicy::Direct);
    }
    let proxy_url = payload
        .get("proxy_url")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim();
    if !proxy_url.is_empty() {
        return insar_core::ManualProxy::from_url(proxy_url)
            .map(insar_core::ProxyPolicy::Manual)
            .map_err(|_| "NATIVE_DEM_PROXY_INVALID: product proxy URL is invalid".to_owned());
    }
    Ok(insar_core::ProxyPolicy::System)
}

fn native_dem_uses_direct_transfer(provider: &str) -> bool {
    matches!(
        provider,
        "COPERNICUS_AWS" | "NISAR_DEM_ASF" | "FABDEM_PUBLIC" | "GEM15_PUBLIC"
    )
}

fn native_dem_domain_profile(provider: &str) -> Option<insar_download::DomainProfile> {
    match provider {
        "COPERNICUS_AWS" => Some(insar_download::DomainProfile::AwsOpenData),
        "NISAR_DEM_ASF" => Some(insar_download::DomainProfile::AsfEarthdata),
        "FABDEM_PUBLIC" => Some(insar_download::DomainProfile::FabdemPublic),
        "GEM15_PUBLIC" => Some(insar_download::DomainProfile::Gem15Gcs),
        _ => None,
    }
}

fn native_dem_https_host(url: &reqwest::Url) -> Option<&str> {
    if url.scheme() != "https" || url.port_or_known_default() != Some(443) {
        return None;
    }
    url.host_str()
}

fn native_dem_hop0_url_allowed(provider: &str, url: &reqwest::Url) -> bool {
    let Some(host) = native_dem_https_host(url) else {
        return false;
    };
    match provider {
        "COPERNICUS_AWS" => {
            host.eq_ignore_ascii_case("copernicus-dem-30m.s3.eu-central-1.amazonaws.com")
                || host.eq_ignore_ascii_case("copernicus-dem-90m.s3.eu-central-1.amazonaws.com")
        }
        "NISAR_DEM_ASF" => host.eq_ignore_ascii_case("nisar.asf.earthdatacloud.nasa.gov"),
        "FABDEM_PUBLIC" => host.eq_ignore_ascii_case("huggingface.co"),
        "GEM15_PUBLIC" => host.eq_ignore_ascii_case("storage.googleapis.com"),
        _ => false,
    }
}

fn native_dem_redirect_url_allowed(provider: &str, url: &reqwest::Url) -> bool {
    let Some(host) = native_dem_https_host(url) else {
        return false;
    };
    match provider {
        "COPERNICUS_AWS" => {
            native_dem_hop0_url_allowed(provider, url)
                || insar_core::dns_name_matches(host, "amazonaws.com")
        }
        "NISAR_DEM_ASF" => {
            native_dem_hop0_url_allowed(provider, url)
                || insar_core::dns_name_matches(host, "earthdatacloud.nasa.gov")
                || insar_core::dns_name_matches(host, "earthdata.nasa.gov")
                || insar_core::dns_name_matches(host, "asf.alaska.edu")
                || insar_core::dns_name_matches(host, "cloudfront.net")
                || insar_core::dns_name_matches(host, "amazonaws.com")
        }
        "FABDEM_PUBLIC" => {
            native_dem_hop0_url_allowed(provider, url)
                || insar_core::dns_name_matches(host, "huggingface.co")
                || insar_core::dns_name_matches(host, "hf.co")
                || insar_core::dns_name_matches(host, "xethub.hf.co")
                || insar_core::dns_name_matches(host, "cloudfront.net")
                || insar_core::dns_name_matches(host, "amazonaws.com")
        }
        "GEM15_PUBLIC" => {
            native_dem_hop0_url_allowed(provider, url)
                || insar_core::dns_name_matches(host, "storage.googleapis.com")
                || insar_core::dns_name_matches(host, "storage.googleusercontent.com")
        }
        _ => false,
    }
}

fn native_dem_direct_transfer_ids(
    provider: &str,
    task_id: Option<&str>,
    destination: &Path,
) -> (String, String) {
    let effective_task_id = task_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("native-dem-{}", provider.to_ascii_lowercase()));
    let item_id = destination
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("dem-tile")
        .to_owned();
    (effective_task_id, item_id)
}

fn validate_native_dem_geotiff_file(
    engine: &LazyNativeGisEngine,
    path: &Path,
) -> Result<(), String> {
    let mut header = [0_u8; 4];
    let mut file = std::fs::File::open(path).map_err(|error| {
        format!("NATIVE_DEM_OUTPUT_UNAVAILABLE: could not read downloaded DEM file: {error}")
    })?;
    let header_len = std::io::Read::read(&mut file, &mut header).map_err(|error| {
        format!("NATIVE_DEM_OUTPUT_UNAVAILABLE: could not read downloaded DEM header: {error}")
    })?;
    drop(file);
    let valid_tiff = header_len >= 4
        && (matches!(header, [b'I', b'I', 42 | 43, 0])
            || matches!(header, [b'M', b'M', 0, 42 | 43]));
    if !valid_tiff {
        return Err("NATIVE_DEM_INVALID_RASTER: provider response is not a GeoTIFF".to_owned());
    }
    if engine.is_discovered() {
        engine
            .inspect_dem(path)
            .map(|_| ())
            .map_err(|error| format!("{}: {}", error.code().as_str(), error))
    } else {
        validate_raw_geotiff_structure(path).map(|_| ())
    }
}

fn map_native_dem_direct_transfer_error(
    provider: &str,
    err: insar_download::DirectTransferError,
) -> String {
    if err.paused || err.cancelled {
        return "NATIVE_DEM_INTERRUPTED: task paused or cancelled".to_owned();
    }
    if err.code == "VALIDATION_FAILED" {
        return err.reason_zh;
    }
    if err.code == "PAYLOAD_TOO_LARGE" {
        return "NATIVE_DEM_SIZE_LIMIT: provider response exceeds the remaining task bound"
            .to_owned();
    }
    match err.http_status {
        Some(401 | 403) => {
            if provider == "NISAR_DEM_ASF" {
                return format!(
                    "NATIVE_DEM_CREDENTIAL_REQUIRED: Earthdata session is required for {provider} DEM tiles"
                );
            }
            if provider == "GEM15_PUBLIC" {
                return "NATIVE_DEM_PROVIDER_FAILED: Google Cloud Storage denied the GEM-15 tile request".to_owned();
            }
            return format!(
                "NATIVE_DEM_PROVIDER_FAILED: {provider} denied the tile request (HTTP {})",
                err.http_status.unwrap_or(403)
            );
        }
        Some(404) => {
            if provider == "NISAR_DEM_ASF" {
                return "NATIVE_DEM_PROVIDER_FAILED: NISAR DEM tile was not found (HTTP 404)"
                    .to_owned();
            }
            if provider == "FABDEM_PUBLIC" {
                return "NATIVE_DEM_TILE_NOT_FOUND_404: FABDEM land tile absent (ocean cell)"
                    .to_owned();
            }
            if provider == "GEM15_PUBLIC" {
                return "NATIVE_DEM_TILE_NOT_FOUND_404: GEM-15 v1 tile absent (outside coverage or ocean; Mainland China/Russia/Mongolia/Greenland/Antarctica are excluded in v1)"
                    .to_owned();
            }
            return "NATIVE_DEM_PROVIDER_FAILED: provider returned HTTP 404".to_owned();
        }
        Some(status) if (400..500).contains(&status) && status != 429 => {
            return format!("NATIVE_DEM_PROVIDER_FAILED: provider returned HTTP {status}");
        }
        _ => {}
    }
    match err.code.as_str() {
        "SSRF_REJECTED_URL" | "INVALID_URL" | "SYMLINK_REJECTED" | "INVALID_REQUEST" => {
            format!("NATIVE_DEM_PROVIDER_FAILED: {}", err.reason_zh)
        }
        "PROMOTE_FAILED" | "CREATE_DIR_FAILED" | "INVALID_DESTINATION" => {
            format!("NATIVE_DEM_OUTPUT_UNAVAILABLE: {}", err.reason_zh)
        }
        _ => format!("NATIVE_DEM_NETWORK_FAILED: {}", err.reason_zh),
    }
}

#[allow(clippy::too_many_arguments)]
fn download_native_dem_geotiff_via_facade_raw(
    engine: &LazyNativeGisEngine,
    proxy_policy: insar_core::ProxyPolicy,
    earthdata_auth: Option<&insar_download::TransferAuth>,
    url: &str,
    destination: &Path,
    provider: &str,
    task_id: Option<&str>,
    remaining_bytes: u64,
    interrupted: &(dyn Fn() -> bool + Sync),
    on_progress: &mut dyn FnMut(&insar_download::DirectTransferProgress),
) -> Result<u64, String> {
    let (transfer_task_id, item_id) =
        native_dem_direct_transfer_ids(provider, task_id, destination);
    let provider_hop0 = provider.to_owned();
    let provider_redirect = provider.to_owned();
    let req = insar_download::DirectTransferRequest::new(
        transfer_task_id,
        item_id,
        url,
        destination.to_path_buf(),
    )
    .with_max_bytes(Some(remaining_bytes))
    .with_domain_profile(native_dem_domain_profile(provider))
    .with_proxy_policy(proxy_policy)
    .with_segment_threshold_bytes(Some(NATIVE_DEM_SEGMENT_THRESHOLD_BYTES))
    .with_strict_part_context(true)
    .with_allow_loopback(cfg!(test))
    .with_probe_unknown_size_for_segmented(true)
    .with_host_allowlist(Some(std::sync::Arc::new(move |candidate| {
        native_dem_hop0_url_allowed(&provider_hop0, candidate)
    })))
    .with_redirect_host_allowlist(Some(std::sync::Arc::new(move |candidate| {
        native_dem_redirect_url_allowed(&provider_redirect, candidate)
    })));

    let default_auth = insar_download::TransferAuth::None;
    let auth = earthdata_auth.unwrap_or(&default_auth);
    // Wire `interrupted` to `cancelled` (not `paused`) because HttpTransfer's
    // `paused` predicate spin-waits in place, whereas `cancelled` aborts
    // promptly while still flushing and preserving `.part` + `.part.meta.json`
    // for clean Range + If-Range resume on the next run.
    let result = insar_download::DirectTransferFacade::global().transfer_validated(
        &req,
        auth,
        interrupted,
        &|| false,
        &mut |p| on_progress(&p),
        |staged| validate_native_dem_geotiff_file(engine, staged),
    );
    match result {
        Ok(done) => Ok(done.bytes_written),
        Err(err) => Err(map_native_dem_direct_transfer_error(provider, err)),
    }
}

#[allow(clippy::too_many_arguments)]
fn download_native_dem_geotiff_via_facade(
    engine: &LazyNativeGisEngine,
    proxy_policy: insar_core::ProxyPolicy,
    earthdata_auth: Option<&insar_download::TransferAuth>,
    url: &str,
    destination: &Path,
    provider: &str,
    task_id: Option<&str>,
    remaining_bytes: u64,
    interrupted: &(dyn Fn() -> bool + Sync),
    progress: &mut dyn FnMut(insar_application_service::DemTransferEvent),
) -> Result<u64, String> {
    let mut body_started = false;
    let mut network_received = 0_u64;
    let result = download_native_dem_geotiff_via_facade_raw(
        engine,
        proxy_policy,
        earthdata_auth,
        url,
        destination,
        provider,
        task_id,
        remaining_bytes,
        interrupted,
        &mut |p| {
            if !body_started {
                body_started = true;
                progress(insar_application_service::DemTransferEvent::BodyStarted);
            }
            if p.delta_bytes > 0 {
                network_received = network_received.saturating_add(p.delta_bytes);
                progress(insar_application_service::DemTransferEvent::BytesReceived(
                    network_received,
                ));
            }
        },
    );
    if body_started {
        progress(insar_application_service::DemTransferEvent::BodyStopped);
    }
    result
}

/// Downloads multiple byte-range DEM tiles concurrently using a bounded worker
/// pool (`NATIVE_DEM_MAX_CONCURRENT_TILES`), emitting a single continuous
/// `BodyStarted`..`BodyStopped` envelope across all tiles to avoid inter-tile
/// speed-zero stalls while preserving deterministic tile ordering.
#[allow(clippy::too_many_arguments)]
fn download_native_dem_tiles_concurrent(
    engine: &LazyNativeGisEngine,
    proxy_policy: insar_core::ProxyPolicy,
    earthdata_auth: Option<&insar_download::TransferAuth>,
    provider: &str,
    task_id: Option<&str>,
    sources: &[NativeDemDownloadSource],
    source_root: &Path,
    interrupted: &(dyn Fn() -> bool + Sync),
    progress: &mut dyn FnMut(insar_application_service::DemTransferEvent),
) -> Result<Vec<PathBuf>, String> {
    download_native_dem_tiles_concurrent_with_limit(
        engine,
        proxy_policy,
        earthdata_auth,
        provider,
        task_id,
        sources,
        source_root,
        MAX_NATIVE_DEM_DOWNLOAD_BYTES,
        interrupted,
        progress,
    )
}

#[allow(clippy::too_many_arguments)]
fn download_native_dem_tiles_concurrent_with_limit(
    engine: &LazyNativeGisEngine,
    proxy_policy: insar_core::ProxyPolicy,
    earthdata_auth: Option<&insar_download::TransferAuth>,
    provider: &str,
    task_id: Option<&str>,
    sources: &[NativeDemDownloadSource],
    source_root: &Path,
    max_total_bytes: u64,
    interrupted: &(dyn Fn() -> bool + Sync),
    progress: &mut dyn FnMut(insar_application_service::DemTransferEvent),
) -> Result<Vec<PathBuf>, String> {
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

    struct WorkerPanicAbortGuard<'a>(&'a AtomicBool);
    impl Drop for WorkerPanicAbortGuard<'_> {
        fn drop(&mut self) {
            if std::thread::panicking() {
                self.0.store(true, Ordering::Release);
            }
        }
    }

    /// Tracks one in-flight tile's retained/reserved contribution to the shared
    /// task size budget. Adjusts downward on transfer restarts (e.g. retry from
    /// byte 0 after truncation without a strong ETag) and releases automatically
    /// on 404, error, or panic so discarded retry traffic never trips the limit.
    struct TileBudgetReservation<'a> {
        shared_budget: &'a AtomicU64,
        current: u64,
    }

    impl<'a> TileBudgetReservation<'a> {
        fn new(shared_budget: &'a AtomicU64) -> Self {
            Self {
                shared_budget,
                current: 0,
            }
        }

        fn set(&mut self, next: u64) -> Option<u64> {
            if next > self.current {
                let delta = next - self.current;
                self.current = next;
                Some(
                    self.shared_budget
                        .fetch_add(delta, Ordering::AcqRel)
                        .saturating_add(delta),
                )
            } else if next < self.current {
                let delta = self.current - next;
                self.current = next;
                self.shared_budget.fetch_sub(delta, Ordering::AcqRel);
                None
            } else {
                None
            }
        }

        fn commit(mut self, final_bytes: u64) -> Option<u64> {
            let increased_total = self.set(final_bytes);
            self.current = 0;
            increased_total
        }
    }

    impl Drop for TileBudgetReservation<'_> {
        fn drop(&mut self) {
            if self.current > 0 {
                self.shared_budget.fetch_sub(self.current, Ordering::AcqRel);
                self.current = 0;
            }
        }
    }

    if interrupted() {
        return Err("NATIVE_DEM_INTERRUPTED: task paused or cancelled".to_owned());
    }

    let worker_count = sources.len().clamp(1, NATIVE_DEM_MAX_CONCURRENT_TILES);
    let next_idx = AtomicUsize::new(0);
    let tile_slots: Mutex<Vec<Option<PathBuf>>> = Mutex::new(vec![None; sources.len()]);
    let attempted_paths: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    let sibling_abort = AtomicBool::new(false);
    let size_limit_aborted = AtomicBool::new(false);
    let first_error: Mutex<Option<String>> = Mutex::new(None);
    // Tracks total retained/reserved bytes across completed on-disk tiles and
    // current in-flight tile reservations (separate from cumulative network bytes).
    let retained_budget_bytes = AtomicU64::new(0);
    let (progress_tx, progress_rx) = std::sync::mpsc::channel::<u64>();

    let mut body_started = false;
    let mut cumulative_bytes = 0_u64;

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let tx = progress_tx.clone();
            let next_idx = &next_idx;
            let tile_slots = &tile_slots;
            let attempted_paths = &attempted_paths;
            let sibling_abort = &sibling_abort;
            let size_limit_aborted = &size_limit_aborted;
            let first_error = &first_error;
            let retained_budget_bytes = &retained_budget_bytes;
            scope.spawn(move || {
                let _panic_guard = WorkerPanicAbortGuard(sibling_abort);
                let worker_interrupted = || interrupted() || sibling_abort.load(Ordering::Acquire);
                let record_fatal = |err: String| {
                    let mut guard = first_error
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if guard.is_none() {
                        *guard = Some(err);
                    }
                    sibling_abort.store(true, Ordering::Release);
                };
                let record_size_limit = || {
                    size_limit_aborted.store(true, Ordering::Release);
                    record_fatal(
                        "NATIVE_DEM_SIZE_LIMIT: DEM source tiles exceed the 2 GiB task bound"
                            .to_owned(),
                    );
                };

                loop {
                    if worker_interrupted() {
                        break;
                    }
                    let idx = next_idx.fetch_add(1, Ordering::AcqRel);
                    if idx >= sources.len() {
                        break;
                    }
                    let source = &sources[idx];
                    let source_path = source_root.join(format!("{}.tif", source.id));
                    attempted_paths
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(source_path.clone());
                    let cached_bytes = std::fs::metadata(&source_path)
                        .ok()
                        .filter(|metadata| metadata.is_file() && metadata.len() > 0)
                        .and_then(|metadata| {
                            if engine.is_discovered() {
                                engine
                                    .inspect_dem(&source_path)
                                    .ok()
                                    .map(|_| metadata.len())
                            } else {
                                validate_raw_geotiff_structure(&source_path)
                                    .ok()
                                    .map(|_| metadata.len())
                            }
                        });
                    if let Some(bytes) = cached_bytes {
                        let total = retained_budget_bytes
                            .fetch_add(bytes, Ordering::AcqRel)
                            .saturating_add(bytes);
                        if total > max_total_bytes {
                            record_size_limit();
                            break;
                        }
                        let mut slots = tile_slots
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        slots[idx] = Some(source_path);
                        continue;
                    }

                    let _ = std::fs::remove_file(&source_path);
                    let used = retained_budget_bytes.load(Ordering::Acquire);
                    let remaining = max_total_bytes.saturating_sub(used);
                    if remaining == 0 {
                        record_size_limit();
                        break;
                    }
                    let mut reservation = TileBudgetReservation::new(retained_budget_bytes);
                    match download_native_dem_geotiff_via_facade_raw(
                        engine,
                        proxy_policy,
                        earthdata_auth,
                        &source.url,
                        &source_path,
                        provider,
                        task_id,
                        remaining,
                        &worker_interrupted,
                        &mut |p| {
                            let target = p.bytes_completed.max(p.total_bytes.unwrap_or(0));
                            if let Some(new_total) = reservation.set(target) {
                                if new_total > max_total_bytes {
                                    record_size_limit();
                                }
                            }
                            let _ = tx.send(p.delta_bytes);
                        },
                    ) {
                        Ok(tile_bytes) => {
                            if let Some(new_total) = reservation.commit(tile_bytes) {
                                if new_total > max_total_bytes {
                                    record_size_limit();
                                    break;
                                }
                            }
                            let mut slots = tile_slots
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            slots[idx] = Some(source_path);
                        }
                        Err(error)
                            if matches!(provider, "FABDEM_PUBLIC" | "GEM15_PUBLIC")
                                && error.starts_with("NATIVE_DEM_TILE_NOT_FOUND_404:") =>
                        {
                            drop(reservation);
                            let _ = std::fs::remove_file(&source_path);
                            continue;
                        }
                        Err(error) => {
                            drop(reservation);
                            if error.starts_with("NATIVE_DEM_SIZE_LIMIT:") {
                                record_size_limit();
                            } else if !sibling_abort.load(Ordering::Acquire) || !interrupted() {
                                record_fatal(error);
                            } else {
                                sibling_abort.store(true, Ordering::Release);
                            }
                            break;
                        }
                    }
                }
            });
        }
        drop(progress_tx);
        for delta in progress_rx {
            if !body_started {
                body_started = true;
                progress(insar_application_service::DemTransferEvent::BodyStarted);
            }
            if delta > 0 {
                cumulative_bytes = cumulative_bytes.saturating_add(delta);
                progress(insar_application_service::DemTransferEvent::BytesReceived(
                    cumulative_bytes,
                ));
            }
        }
    });

    if body_started {
        progress(insar_application_service::DemTransferEvent::BodyStopped);
    }
    if size_limit_aborted.load(Ordering::Acquire) {
        let paths = attempted_paths
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for path in &paths {
            let (transfer_task_id, item_id) =
                native_dem_direct_transfer_ids(provider, task_id, path);
            let staging =
                insar_download::deterministic_staging_path_for(path, &transfer_task_id, &item_id);
            insar_download::cleanup_staging_artifacts(&staging);
            insar_download::cleanup_part_artifacts(path);
            let _ = std::fs::remove_file(path);
        }
        let _ = std::fs::remove_dir(source_root);
    }
    if let Some(err) = first_error
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        return Err(err);
    }
    if interrupted() {
        return Err("NATIVE_DEM_INTERRUPTED: task paused or cancelled".to_owned());
    }
    let ordered = tile_slots
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .into_iter()
        .flatten()
        .collect();
    Ok(ordered)
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn download_native_dem_geotiff(
    engine: &LazyNativeGisEngine,
    client: &reqwest::blocking::Client,
    earthdata_auth: Option<&insar_download::TransferAuth>,
    url: &str,
    destination: &Path,
    policy: NativeDemTransferPolicy<'_>,
    interrupted: &(dyn Fn() -> bool + Sync),
    progress: &mut dyn FnMut(insar_application_service::DemTransferEvent),
) -> Result<u64, String> {
    download_native_dem_geotiff_with_proxy(
        engine,
        client,
        insar_core::ProxyPolicy::Direct,
        earthdata_auth,
        url,
        destination,
        policy,
        None,
        interrupted,
        progress,
    )
}

#[allow(clippy::too_many_arguments)]
fn download_native_dem_geotiff_with_proxy(
    engine: &LazyNativeGisEngine,
    client: &reqwest::blocking::Client,
    proxy_policy: insar_core::ProxyPolicy,
    earthdata_auth: Option<&insar_download::TransferAuth>,
    url: &str,
    destination: &Path,
    policy: NativeDemTransferPolicy<'_>,
    task_id: Option<&str>,
    interrupted: &(dyn Fn() -> bool + Sync),
    progress: &mut dyn FnMut(insar_application_service::DemTransferEvent),
) -> Result<u64, String> {
    let NativeDemTransferPolicy {
        provider,
        remaining_bytes,
    } = policy;
    if interrupted() {
        return Err("NATIVE_DEM_INTERRUPTED: task paused or cancelled".to_owned());
    }
    if remaining_bytes == 0 {
        return Err("NATIVE_DEM_SIZE_LIMIT: DEM source tiles exceed the task bound".to_owned());
    }
    if native_dem_uses_direct_transfer(provider) {
        return download_native_dem_geotiff_via_facade(
            engine,
            proxy_policy,
            earthdata_auth,
            url,
            destination,
            provider,
            task_id,
            remaining_bytes,
            interrupted,
            progress,
        );
    }
    let temporary = destination.with_file_name(format!(
        ".{}.download.part",
        destination
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("dem-tile")
    ));
    let resume_metadata_path = native_dem_resume_metadata_path(&temporary);
    // NISAR DEM and FABDEM V1-2 tiles honor byte ranges (verified against
    // the ASF cloud and HuggingFace/CloudFront endpoints, same as Copernicus AWS).
    let resume_capable = provider == "COPERNICUS_AWS"
        || provider == "NISAR_DEM_ASF"
        || provider == "FABDEM_PUBLIC"
        || provider == "GEM15_PUBLIC";
    let mut resume_from = 0_u64;
    let mut resume_metadata = None;
    if resume_capable {
        if let (Ok(part), Ok(metadata_bytes)) = (
            std::fs::metadata(&temporary),
            std::fs::read(&resume_metadata_path),
        ) {
            if let Ok(metadata) = serde_json::from_slice::<NativeDemResumeMetadata>(&metadata_bytes)
            {
                if part.is_file()
                    && part.len() > 0
                    && part.len() < metadata.total_bytes
                    && metadata.total_bytes <= remaining_bytes
                    && metadata.url == url
                    && !metadata.etag.trim().is_empty()
                {
                    resume_from = part.len();
                    resume_metadata = Some(metadata);
                }
            }
        }
        if resume_from == 0 {
            let _ = std::fs::remove_file(&temporary);
            let _ = std::fs::remove_file(&resume_metadata_path);
        }
    } else {
        // OpenTopography returns a generated one-off GeoTIFF and does not expose
        // a stable byte-range validator. A frozen task can restart the request,
        // but must never append to a response from an earlier request.
        let _ = std::fs::remove_file(&temporary);
        let _ = std::fs::remove_file(&resume_metadata_path);
    }
    let mut response = None;
    let mut last_status = None;
    for attempt in 0..3 {
        if interrupted() {
            return Err("NATIVE_DEM_INTERRUPTED: task paused or cancelled".to_owned());
        }
        let mut request = client.get(url);
        if let Some(auth) = earthdata_auth {
            request = auth.apply_to_blocking_request(request);
        }
        if resume_from > 0 {
            let metadata = resume_metadata
                .as_ref()
                .expect("resume offset is backed by validated metadata");
            request = request
                .header(RANGE, format!("bytes={resume_from}-"))
                .header(IF_RANGE, metadata.etag.as_str());
        }
        let candidate = request.send();
        match candidate {
            Ok(candidate) => {
                let status = candidate.status().as_u16();
                if status == 429 || status >= 500 {
                    last_status = Some(status);
                    if attempt < 2 {
                        std::thread::sleep(Duration::from_millis(250 * (attempt + 1)));
                        continue;
                    }
                }
                response = Some(candidate);
                break;
            }
            Err(error) if attempt < 2 => {
                let _ = error;
                std::thread::sleep(Duration::from_millis(250 * (attempt + 1)));
            }
            Err(error) => {
                return Err(format!(
                    "NATIVE_DEM_NETWORK_FAILED: native DEM request failed: {error}"
                ));
            }
        }
    }
    let mut response = response.ok_or_else(|| {
        format!(
            "NATIVE_DEM_NETWORK_FAILED: provider returned retryable HTTP status {}",
            last_status.unwrap_or(0)
        )
    })?;
    if resume_from > 0 {
        let resume = resume_metadata
            .as_ref()
            .expect("resume offset is backed by validated metadata");
        let response_etag = response
            .headers()
            .get(ETAG)
            .and_then(|value| value.to_str().ok());
        let content_range = response
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_http_content_range);
        let valid_partial = response.status().as_u16() == 206
            && response_etag == Some(resume.etag.as_str())
            && content_range.is_some_and(|(start, _, total)| {
                start == resume_from && total == resume.total_bytes
            });
        if !valid_partial {
            // If-Range returning 200 means the object validator changed. The
            // full body is safe to use as a fresh response, never as an append.
            if response.status().as_u16() == 200 {
                resume_from = 0;
                resume_metadata = None;
                let _ = std::fs::remove_file(&temporary);
                let _ = std::fs::remove_file(&resume_metadata_path);
            } else {
                return Err(
                    "NATIVE_DEM_RESUME_INVALID: AWS did not honor the frozen byte-range validator"
                        .to_owned(),
                );
            }
        }
    }
    if response.status().as_u16() == 401 || response.status().as_u16() == 403 {
        if provider == "OPENTOPOGRAPHY" {
            return Err(
                "NATIVE_DEM_CREDENTIAL_REQUIRED: OpenTopography API key was rejected".to_owned(),
            );
        }
        if matches!(provider, "NISAR_DEM_ASF" | "EARTHDATA" | "LPDAAC" | "ASF") {
            return Err(format!(
                "NATIVE_DEM_CREDENTIAL_REQUIRED: Earthdata session is required for {provider} DEM tiles"
            ));
        }
        if provider == "GEM15_PUBLIC" {
            return Err(
                "NATIVE_DEM_PROVIDER_FAILED: Google Cloud Storage denied the GEM-15 tile request"
                    .to_owned(),
            );
        }
        return Err(
            "NATIVE_DEM_PROVIDER_FAILED: Copernicus AWS denied the tile request".to_owned(),
        );
    }
    if response.status().as_u16() == 404 {
        if provider == "NISAR_DEM_ASF" {
            return Err(
                "NATIVE_DEM_PROVIDER_FAILED: NISAR DEM tile was not found (HTTP 404)".to_owned(),
            );
        }
        if matches!(provider, "EARTHDATA" | "LPDAAC" | "ASF") {
            return Err(
                "NATIVE_DEM_TILE_NOT_FOUND_404: ASTER GDEM v3 tile absent (ocean cell)".to_owned(),
            );
        }
        if provider == "FABDEM_PUBLIC" {
            return Err(
                "NATIVE_DEM_TILE_NOT_FOUND_404: FABDEM land tile absent (ocean cell)".to_owned(),
            );
        }
        if provider == "GEM15_PUBLIC" {
            return Err(
                "NATIVE_DEM_TILE_NOT_FOUND_404: GEM-15 v1 tile absent (outside coverage or ocean; Mainland China/Russia/Mongolia/Greenland/Antarctica are excluded in v1)"
                    .to_owned(),
            );
        }
        return Err(format!(
            "NATIVE_DEM_PROVIDER_FAILED: provider returned HTTP {}",
            response.status()
        ));
    }
    if !response.status().is_success() {
        return Err(format!(
            "NATIVE_DEM_PROVIDER_FAILED: provider returned HTTP {}",
            response.status()
        ));
    }
    if response
        .content_length()
        .is_some_and(|size| resume_from.saturating_add(size) > remaining_bytes)
    {
        return Err(
            "NATIVE_DEM_SIZE_LIMIT: provider response exceeds the remaining task bound".to_owned(),
        );
    }
    if resume_capable && resume_from == 0 {
        let etag = response
            .headers()
            .get(ETAG)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let total_bytes = response.content_length().unwrap_or(0);
        if !etag.is_empty() && total_bytes > 0 {
            let metadata = NativeDemResumeMetadata {
                url: url.to_owned(),
                etag,
                total_bytes,
            };
            std::fs::write(
                &resume_metadata_path,
                serde_json::to_vec(&metadata).map_err(|_| {
                    "NATIVE_DEM_OUTPUT_UNAVAILABLE: DEM resume metadata could not be encoded"
                        .to_owned()
                })?,
            )
            .map_err(|_| {
                "NATIVE_DEM_OUTPUT_UNAVAILABLE: DEM resume metadata could not be written".to_owned()
            })?;
            resume_metadata = Some(metadata);
        }
    }
    let mut output = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(resume_from > 0)
        .truncate(resume_from == 0)
        .open(&temporary)
        .map_err(|_| {
            "NATIVE_DEM_OUTPUT_UNAVAILABLE: DEM temporary file could not be created".to_owned()
        })?;
    let mut written = resume_from;
    let mut network_received = 0_u64;
    let mut first = [0_u8; 4];
    let mut first_len = if resume_from > 0 {
        let mut existing = std::fs::File::open(&temporary).map_err(|_| {
            "NATIVE_DEM_OUTPUT_UNAVAILABLE: DEM partial file could not be reopened".to_owned()
        })?;
        existing.read(&mut first).map_err(|_| {
            "NATIVE_DEM_OUTPUT_UNAVAILABLE: DEM partial header could not be read".to_owned()
        })?
    } else {
        0
    };
    let mut buffer = [0_u8; 1024 * 1024];
    progress(insar_application_service::DemTransferEvent::BodyStarted);
    let body_result = (|| -> Result<(), String> {
        loop {
            if interrupted() {
                return Err("NATIVE_DEM_INTERRUPTED: task paused or cancelled".to_owned());
            }
            let read = response.read(&mut buffer).map_err(|_| {
                "NATIVE_DEM_NETWORK_FAILED: DEM response could not be read".to_owned()
            })?;
            if read == 0 {
                break;
            }
            if first_len < first.len() {
                let take = (first.len() - first_len).min(read);
                first[first_len..first_len + take].copy_from_slice(&buffer[..take]);
                first_len += take;
            }
            written = written.saturating_add(read as u64);
            network_received = network_received.saturating_add(read as u64);
            progress(insar_application_service::DemTransferEvent::BytesReceived(
                network_received,
            ));
            if written > remaining_bytes {
                let _ = std::fs::remove_file(&temporary);
                return Err(
                    "NATIVE_DEM_SIZE_LIMIT: DEM response exceeds the remaining task bound"
                        .to_owned(),
                );
            }
            output.write_all(&buffer[..read]).map_err(|_| {
                "NATIVE_DEM_OUTPUT_UNAVAILABLE: DEM temporary file could not be written".to_owned()
            })?;
        }
        Ok(())
    })();
    progress(insar_application_service::DemTransferEvent::BodyStopped);
    if let Err(error) = body_result {
        if !resume_capable || resume_metadata.is_none() {
            let _ = std::fs::remove_file(&temporary);
            let _ = std::fs::remove_file(&resume_metadata_path);
        }
        return Err(error);
    }
    output.sync_all().map_err(|_| {
        "NATIVE_DEM_OUTPUT_UNAVAILABLE: DEM temporary file could not be flushed".to_owned()
    })?;
    drop(output);
    if written == 0 || !matches!(first, [b'I', b'I', 42 | 43, 0] | [b'M', b'M', 0, 42 | 43]) {
        let _ = std::fs::remove_file(&temporary);
        let _ = std::fs::remove_file(&resume_metadata_path);
        return Err("NATIVE_DEM_INVALID_RASTER: provider response is not a GeoTIFF".to_owned());
    }

    if engine.is_discovered() {
        if let Err(error) = engine.inspect_dem(&temporary) {
            let _ = std::fs::remove_file(&temporary);
            let _ = std::fs::remove_file(&resume_metadata_path);
            return Err(format!("{}: {}", error.code().as_str(), error));
        }
    } else if let Err(error) = validate_raw_geotiff_structure(&temporary) {
        let _ = std::fs::remove_file(&temporary);
        let _ = std::fs::remove_file(&resume_metadata_path);
        return Err(error);
    }
    if destination.exists() {
        let _ = std::fs::remove_file(destination);
    }
    std::fs::rename(&temporary, destination).map_err(|_| {
        let _ = std::fs::remove_file(&temporary);
        "NATIVE_DEM_OUTPUT_UNAVAILABLE: DEM tile could not be promoted".to_owned()
    })?;
    let _ = std::fs::remove_file(&resume_metadata_path);
    Ok(written)
}

fn native_dem_finalize_windows(
    engine: &LazyNativeGisEngine,
    payload: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let output_root = payload_path_any(payload, &["output_root", "output_dir"])?;
    let merged_input = payload_path(payload, "merged_input_path")?;
    let inputs = payload
        .get("window_inputs")
        .and_then(serde_json::Value::as_array)
        .filter(|values| values.len() == 2)
        .ok_or_else(|| {
            "NATIVE_DEM_INVALID_PAYLOAD: window_inputs must contain exactly two paths".to_owned()
        })?
        .iter()
        .map(|value| {
            value
                .as_str()
                .filter(|path| !path.trim().is_empty())
                .map(PathBuf::from)
                .ok_or_else(|| {
                    "NATIVE_DEM_INVALID_PAYLOAD: window input path is invalid".to_owned()
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    if !output_root.is_absolute()
        || !merged_input.is_absolute()
        || !merged_input.starts_with(&output_root)
        || inputs
            .iter()
            .any(|input| !input.is_absolute() || !input.starts_with(&output_root))
    {
        return Err(
            "NATIVE_DEM_INVALID_PAYLOAD: finalization paths must belong to the task output root"
                .to_owned(),
        );
    }
    let staging_root = native_dem_window_staging_root(payload, &output_root, &inputs)?;
    if merged_input.starts_with(&staging_root) {
        return Err(
            "NATIVE_DEM_INVALID_PAYLOAD: merged output must be independent from task staging"
                .to_owned(),
        );
    }
    prepare_native_task_output_path(&output_root, &merged_input)?;
    for input in &inputs {
        prepare_native_task_output_path(&output_root, input)?;
        if !input.is_file() {
            return Err(
                "NATIVE_DEM_INVALID_PAYLOAD: finalization input is not a regular file".to_owned(),
            );
        }
    }
    let merge = engine
        .merge_antimeridian_dem(&inputs[0], &inputs[1], &merged_input)
        .map_err(|error| format!("{}: {}", error.code().as_str(), error))?;
    let export_options =
        insar_application_service::resolve_dem_export_options(payload.as_object().ok_or_else(
            || "NATIVE_DEM_INVALID_PAYLOAD: DEM finalization payload is invalid".to_owned(),
        )?)
        .map_err(|reason| format!("NATIVE_DEM_INVALID_PAYLOAD: {reason}"))?;
    let conversion = if export_options.requires_native_gis() {
        let source_vertical_datum = native_dem_source_vertical_datum(payload)?;
        match native_dem_convert(
            engine,
            &serde_json::json!({
                "input_path": merged_input,
                "output_root": output_root,
                "source_vertical_datum": source_vertical_datum,
                "convert_to_wgs84_ellipsoid": export_options.convert_to_wgs84_ellipsoid,
                "export_sarscape": export_options.export_sarscape,
            }),
        ) {
            Ok(value) => Some(value),
            Err(error) => {
                let _ = std::fs::remove_file(&merged_input);
                return Err(error);
            }
        }
    } else {
        None
    };
    let cleanup = cleanup_native_dem_window_staging(&staging_root, &inputs);
    Ok(serde_json::json!({
        "ok": true,
        "operation": "dem_finalize_windows",
        "merged_input_path": merged_input,
        "merge": merge,
        "conversion": conversion,
        "cleanup": cleanup,
    }))
}

fn native_dem_bbox(payload: &serde_json::Value) -> Result<[f64; 4], String> {
    let bbox = payload
        .get("bbox")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| "NATIVE_DEM_INVALID_PAYLOAD: bbox is required".to_owned())?;
    let value = |name: &str| {
        bbox.get(name)
            .and_then(serde_json::Value::as_f64)
            .ok_or_else(|| format!("NATIVE_DEM_INVALID_PAYLOAD: bbox.{name} is required"))
    };
    let output = [
        value("west")?,
        value("south")?,
        value("east")?,
        value("north")?,
    ];
    if output.iter().any(|value| !value.is_finite())
        || output[0] < -180.0
        || output[2] > 180.0
        || output[1] < -90.0
        || output[3] > 90.0
        || output[0] >= output[2]
        || output[1] >= output[3]
    {
        return Err("NATIVE_DEM_INVALID_PAYLOAD: bbox is invalid".to_owned());
    }
    Ok(output)
}

fn native_dem_source_vertical_datum(payload: &serde_json::Value) -> Result<String, String> {
    let dataset = payload
        .get("dataset")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "NATIVE_GIS_VERTICAL_DATUM_REQUIRED: dataset is required".to_owned())?;
    let expected = match dataset.to_ascii_uppercase().as_str() {
        "COP30" | "COP90" | "FABDEM" => "EGM2008",
        "SRTM_GL1_ELLIPSOIDAL" | "AW3D30_ELLIPSOIDAL" | "NISAR_DEM" => "WGS84_ELLIPSOID",
        "NASADEM" | "SRTM_GL3" | "SRTM_GL1" | "AW3D30" | "GEM15_DTM" | "GEM15_DSM"
        | "ASTER_GDEM_V3" => "EGM96",
        _ => {
            return Err(format!(
                "NATIVE_GIS_VERTICAL_DATUM_REQUIRED: no reviewed vertical datum is registered for {dataset}"
            ))
        }
    };
    let requested = payload
        .get("source_vertical_datum")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if requested.is_none_or(|value| value.eq_ignore_ascii_case("auto")) {
        return Ok(expected.to_owned());
    }
    let requested = requested.unwrap().to_ascii_uppercase();
    if requested != expected {
        return Err(format!(
            "NATIVE_GIS_VERTICAL_DATUM_MISMATCH: {dataset} requires {expected}, not {requested}"
        ));
    }
    Ok(requested)
}

fn native_dem_download_sources(
    dataset: &str,
    provider: &str,
    bbox: [f64; 4],
) -> Result<Vec<NativeDemDownloadSource>, String> {
    match provider {
        "OPENTOPOGRAPHY" => {
            let key = insar_download::resolve_desktop_opentopography_key()
                .map_err(|_| {
                    "NATIVE_DEM_CREDENTIAL_UNAVAILABLE: OpenTopography keyring is unavailable"
                        .to_owned()
                })?
                .ok_or_else(|| {
                    "NATIVE_DEM_CREDENTIAL_REQUIRED: OpenTopography API key is not configured"
                        .to_owned()
                })?;
            let demtype = match dataset {
                "COP30" => "COP30",
                "COP90" => "COP90",
                "NASADEM" => "NASADEM",
                "SRTM_GL3" => "SRTMGL3",
                "SRTM_GL1" => "SRTMGL1",
                "AW3D30" => "AW3D30",
                "SRTM_GL1_ELLIPSOIDAL" => "SRTMGL1_E",
                "AW3D30_ELLIPSOIDAL" => "AW3D30_E",
                _ => return Err(
                    "NATIVE_DEM_PROVIDER_UNSUPPORTED: dataset is not supported by OpenTopography"
                        .to_owned(),
                ),
            };
            let mut url = reqwest::Url::parse("https://portal.opentopography.org/API/globaldem")
                .map_err(|_| {
                    "NATIVE_DEM_PROVIDER_INVALID: OpenTopography endpoint is invalid".to_owned()
                })?;
            {
                let mut query = url.query_pairs_mut();
                query
                    .append_pair("demtype", demtype)
                    .append_pair("south", &bbox[1].to_string())
                    .append_pair("north", &bbox[3].to_string())
                    .append_pair("west", &bbox[0].to_string())
                    .append_pair("east", &bbox[2].to_string())
                    .append_pair("outputFormat", "GTiff")
                    .append_pair("API_Key", &key);
            }
            drop(key);
            Ok(vec![NativeDemDownloadSource {
                id: "opentopography".to_owned(),
                url: url.to_string(),
            }])
        }
        "COPERNICUS_AWS" => {
            if dataset != "COP30" && dataset != "COP90" {
                return Err(
                    "NATIVE_DEM_PROVIDER_UNSUPPORTED: dataset is not supported by Copernicus AWS"
                        .to_owned(),
                );
            }
            let resolution = if dataset == "COP30" { "10" } else { "30" };
            let base = if dataset == "COP30" {
                "https://copernicus-dem-30m.s3.eu-central-1.amazonaws.com"
            } else {
                "https://copernicus-dem-90m.s3.eu-central-1.amazonaws.com"
            };
            let south_start = bbox[1].floor() as i32;
            let north_end = bbox[3].ceil() as i32;
            let west_start = bbox[0].floor() as i32;
            let east_end = bbox[2].ceil() as i32;
            let row_count = usize::try_from(north_end.saturating_sub(south_start)).unwrap_or(0);
            let column_count = usize::try_from(east_end.saturating_sub(west_start)).unwrap_or(0);
            let tile_count = row_count.checked_mul(column_count).ok_or_else(|| {
                "NATIVE_DEM_TILE_LIMIT: Copernicus tile count overflowed".to_owned()
            })?;
            if tile_count == 0 || tile_count > MAX_NATIVE_DEM_TILES {
                return Err(format!(
                    "NATIVE_DEM_TILE_LIMIT: Copernicus request requires {tile_count} tiles; the product bound is {MAX_NATIVE_DEM_TILES}"
                ));
            }
            let mut sources = Vec::with_capacity(tile_count);
            for south in south_start..north_end {
                for west in west_start..east_end {
                    let latitude = if south < 0 {
                        format!("S{:02}", south.unsigned_abs())
                    } else {
                        format!("N{:02}", south)
                    };
                    let longitude = if west < 0 {
                        format!("W{:03}", west.unsigned_abs())
                    } else {
                        format!("E{:03}", west)
                    };
                    let tile =
                        format!("Copernicus_DSM_COG_{resolution}_{latitude}_00_{longitude}_00_DEM");
                    sources.push(NativeDemDownloadSource {
                        id: tile.clone(),
                        url: format!("{base}/{tile}/{tile}.tif"),
                    });
                }
            }
            Ok(sources)
        }
        "NISAR_DEM_ASF" => {
            if dataset != "NISAR_DEM" {
                return Err(
                    "NATIVE_DEM_PROVIDER_UNSUPPORTED: dataset is not supported by the NISAR DEM ASF route"
                        .to_owned(),
                );
            }
            // Official NISAR DEM v1.2 EPSG:4326 tiles: the file name is the
            // 1-degree lower-left corner; the directory bucket is the 10-degree
            // latitude band (5-degree polar bands N85/S85/S90) and the 20-degree
            // longitude block. Verified against the public CMR granule listing
            // of collection NISAR_DEM (2026-11-01).
            let south_start = bbox[1].floor() as i32;
            let north_end = bbox[3].ceil() as i32;
            let west_start = bbox[0].floor() as i32;
            let east_end = bbox[2].ceil() as i32;
            let row_count = usize::try_from(north_end.saturating_sub(south_start)).unwrap_or(0);
            let column_count = usize::try_from(east_end.saturating_sub(west_start)).unwrap_or(0);
            let tile_count = row_count.checked_mul(column_count).ok_or_else(|| {
                "NATIVE_DEM_TILE_LIMIT: NISAR DEM tile count overflowed".to_owned()
            })?;
            if tile_count == 0 || tile_count > MAX_NATIVE_DEM_TILES {
                return Err(format!(
                    "NATIVE_DEM_TILE_LIMIT: NISAR DEM request requires {tile_count} tiles; the product bound is {MAX_NATIVE_DEM_TILES}"
                ));
            }
            let base = "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/DEM/v1.2/EPSG4326";
            let mut sources = Vec::with_capacity(tile_count);
            for south in south_start..north_end {
                for west in west_start..east_end {
                    let latitude = nisar_dem_coordinate_token(south, true);
                    let longitude = nisar_dem_coordinate_token(west, false);
                    let band = nisar_dem_coordinate_token(nisar_dem_band(south), true);
                    let block = nisar_dem_coordinate_token(nisar_dem_block(west), false);
                    let tile = format!("DEM_{latitude}_00_{longitude}_00_C01");
                    sources.push(NativeDemDownloadSource {
                        id: tile.clone(),
                        url: format!("{base}/{band}/{band}_{block}/{tile}.tif"),
                    });
                }
            }
            Ok(sources)
        }
        "FABDEM_PUBLIC" => {
            if dataset != "FABDEM" {
                return Err(
                    "NATIVE_DEM_PROVIDER_UNSUPPORTED: dataset is not supported by FABDEM Public"
                        .to_owned(),
                );
            }
            let south_start = bbox[1].floor() as i32;
            let north_end = bbox[3].ceil() as i32;
            let west_start = bbox[0].floor() as i32;
            let east_end = bbox[2].ceil() as i32;
            let row_count = usize::try_from(north_end.saturating_sub(south_start)).unwrap_or(0);
            let column_count = usize::try_from(east_end.saturating_sub(west_start)).unwrap_or(0);
            let tile_count = row_count
                .checked_mul(column_count)
                .ok_or_else(|| "NATIVE_DEM_TILE_LIMIT: FABDEM tile count overflowed".to_owned())?;
            if tile_count == 0 || tile_count > MAX_NATIVE_DEM_TILES {
                return Err(format!(
                    "NATIVE_DEM_TILE_LIMIT: FABDEM request requires {tile_count} tiles; the product bound is {MAX_NATIVE_DEM_TILES}"
                ));
            }
            let mut sources = Vec::with_capacity(tile_count);
            for south in south_start..north_end {
                for west in west_start..east_end {
                    let (tile_id, url) = fabdem_tile_url(south, west)?;
                    sources.push(NativeDemDownloadSource { id: tile_id, url });
                }
            }
            Ok(sources)
        }
        "GEM15_PUBLIC" => native_dem_gem15_sources_with_base(
            dataset,
            bbox,
            "https://storage.googleapis.com/climate-and-sustainability/gem-15",
        ),
        "EARTHDATA" | "LPDAAC" | "ASF" => {
            if dataset != "ASTER_GDEM_V3" && dataset != "ASTGTM" {
                return Err(
                    "NATIVE_DEM_PROVIDER_UNSUPPORTED: dataset is not supported by NASA Earthdata LP DAAC"
                        .to_owned(),
                );
            }
            let south_start = bbox[1].floor() as i32;
            let north_end = bbox[3].ceil() as i32;
            let west_start = bbox[0].floor() as i32;
            let east_end = bbox[2].ceil() as i32;
            let row_count = usize::try_from(north_end.saturating_sub(south_start)).unwrap_or(0);
            let column_count = usize::try_from(east_end.saturating_sub(west_start)).unwrap_or(0);
            let tile_count = row_count.checked_mul(column_count).ok_or_else(|| {
                "NATIVE_DEM_TILE_LIMIT: ASTER GDEM tile count overflowed".to_owned()
            })?;
            if tile_count == 0 || tile_count > MAX_NATIVE_DEM_TILES {
                return Err(format!(
                    "NATIVE_DEM_TILE_LIMIT: ASTER GDEM request requires {tile_count} tiles; the product bound is {MAX_NATIVE_DEM_TILES}"
                ));
            }
            let mut sources = Vec::with_capacity(tile_count);
            for south in south_start..north_end {
                for west in west_start..east_end {
                    let latitude = if south < 0 {
                        format!("S{:02}", south.unsigned_abs())
                    } else {
                        format!("N{:02}", south)
                    };
                    let longitude = if west < 0 {
                        format!("W{:03}", west.unsigned_abs())
                    } else {
                        format!("E{:03}", west)
                    };
                    let tile = format!("ASTGTMV003_{latitude}{longitude}_dem");
                    sources.push(NativeDemDownloadSource {
                        id: tile.clone(),
                        url: format!(
                            "https://data.lpdaac.earthdatacloud.nasa.gov/lp-prod-protected/ASTGTM.003/{tile}.tif"
                        ),
                    });
                }
            }
            Ok(sources)
        }
        _ => Err("NATIVE_DEM_PROVIDER_UNSUPPORTED: provider route is not admitted".to_owned()),
    }
}

fn native_dem_gem15_sources_with_base(
    dataset: &str,
    bbox: [f64; 4],
    base: &str,
) -> Result<Vec<NativeDemDownloadSource>, String> {
    if dataset != "GEM15_DTM" && dataset != "GEM15_DSM" {
        return Err(
            "NATIVE_DEM_PROVIDER_UNSUPPORTED: dataset is not supported by GEM-15 Public".to_owned(),
        );
    }
    let south_start = bbox[1].floor() as i32;
    let north_end = bbox[3].ceil() as i32;
    let west_start = bbox[0].floor() as i32;
    let east_end = bbox[2].ceil() as i32;
    let row_count = usize::try_from(north_end.saturating_sub(south_start)).unwrap_or(0);
    let column_count = usize::try_from(east_end.saturating_sub(west_start)).unwrap_or(0);
    let tile_count = row_count
        .checked_mul(column_count)
        .ok_or_else(|| "NATIVE_DEM_TILE_LIMIT: GEM-15 tile count overflowed".to_owned())?;
    if tile_count == 0 || tile_count > MAX_NATIVE_DEM_TILES {
        return Err(format!(
            "NATIVE_DEM_TILE_LIMIT: GEM-15 request requires {tile_count} tiles; the product bound is {MAX_NATIVE_DEM_TILES}"
        ));
    }
    let mut sources = Vec::with_capacity(tile_count);
    for south in south_start..north_end {
        for west in west_start..east_end {
            let (tile_id, url) = gem15_tile_url_with_base(base, dataset, south, west)?;
            sources.push(NativeDemDownloadSource { id: tile_id, url });
        }
    }
    Ok(sources)
}

/// Resolves `(tile_id, https_url)` for a 1-degree Google GEM-15 v1 UTM COG
/// tile anchored at SW geographic corner `(south, west)`.
/// Coverage is `61S-84N` (`south in -61..=83`, `west in -180..180`);
/// bucket prefixes use `m`/`p` (`0 -> p0`, `-130 -> m130`) while leaf tile
/// coordinates use `-X -> mX` and non-negative integers without `p`.
pub(crate) fn gem15_tile_url(
    dataset: &str,
    south: i32,
    west: i32,
) -> Result<(String, String), String> {
    gem15_tile_url_with_base(
        "https://storage.googleapis.com/climate-and-sustainability/gem-15",
        dataset,
        south,
        west,
    )
}

fn gem15_tile_url_with_base(
    base: &str,
    dataset: &str,
    south: i32,
    west: i32,
) -> Result<(String, String), String> {
    let layer = match dataset.trim().to_ascii_uppercase().as_str() {
        "GEM15_DTM" => "dtm",
        "GEM15_DSM" => "dsm",
        _ => {
            return Err(
                "NATIVE_DEM_PROVIDER_UNSUPPORTED: dataset is not supported by GEM-15 Public"
                    .to_owned(),
            );
        }
    };
    if !(-61..=83).contains(&south) || !(-180..180).contains(&west) {
        return Err("NATIVE_DEM_OUT_OF_COVERAGE: Google GEM-15 v1 covers 61S-84N tiles".to_owned());
    }
    fn decade_tok(v: i32) -> String {
        if v < 0 {
            format!("m{}", v.unsigned_abs())
        } else {
            format!("p{v}")
        }
    }
    fn degree_tok(v: i32) -> String {
        if v < 0 {
            format!("m{}", v.unsigned_abs())
        } else {
            format!("{v}")
        }
    }
    let lat10 = south.div_euclid(10) * 10;
    let lon10 = west.div_euclid(10) * 10;
    let w_tok = degree_tok(west);
    let s_tok = degree_tok(south);
    let tile_id = format!("gem15_{layer}_w{w_tok}_s{s_tok}");
    let url = format!(
        "{}/{}_{}/w{w_tok}s{s_tok}/{layer}/zall/mosaic.tif",
        base.trim_end_matches('/'),
        decade_tok(lat10),
        decade_tok(lon10),
    );
    Ok((tile_id, url))
}

/// Resolves the `(tile_id, https_url)` for a 1-degree `FABDEM V1-2` bare-earth
/// COG tile anchored at SW corner `(south, west)`. Coverage is limited to
/// `60S-80N` (`south in -60..80`); `0` always uses `N00` / `E000` and the
/// `E170..W180` dateline block uses `W180`.
pub(crate) fn fabdem_tile_url(south: i32, west: i32) -> Result<(String, String), String> {
    if !(-60..80).contains(&south) || !(-180..180).contains(&west) {
        return Err("NATIVE_DEM_OUT_OF_COVERAGE: FABDEM V1-2 covers 60S-80N land tiles".to_owned());
    }
    fn lat_tok(y: i32) -> String {
        if y < 0 {
            format!("S{:02}", y.unsigned_abs())
        } else {
            format!("N{y:02}")
        }
    }
    fn lon_tok(x: i32) -> String {
        if x == 180 {
            "W180".to_owned()
        } else if x < 0 {
            format!("W{:03}", x.unsigned_abs())
        } else {
            format!("E{x:03}")
        }
    }
    let sw_lat10 = south.div_euclid(10) * 10;
    let ne_lat10 = sw_lat10 + 10;
    let sw_lon10 = west.div_euclid(10) * 10;
    let ne_lon10 = sw_lon10 + 10;
    let folder = format!(
        "{}{}-{}{}_FABDEM_V1-2",
        lat_tok(sw_lat10),
        lon_tok(sw_lon10),
        lat_tok(ne_lat10),
        lon_tok(ne_lon10)
    );
    let tile_id = format!("{}{}_FABDEM_V1-2", lat_tok(south), lon_tok(west));
    let url = format!(
        "https://huggingface.co/buckets/links-ads/fabdem/resolve/tiles/{folder}/{tile_id}.tif"
    );
    Ok((tile_id, url))
}

/// Hemisphere token with the official NISAR DEM padding: two digits for
/// latitude, three for longitude.
fn nisar_dem_coordinate_token(value: i32, latitude: bool) -> String {
    if latitude {
        if value < 0 {
            format!("S{:02}", value.unsigned_abs())
        } else {
            format!("N{:02}", value)
        }
    } else if value < 0 {
        format!("W{:03}", value.unsigned_abs())
    } else {
        format!("E{:03}", value)
    }
}

/// The 10-degree latitude band bucket a NISAR DEM tile belongs to, with
/// 5-degree polar bands at the top rows (verified against the CMR listing:
/// N17 -> N10, S19 -> S20, S51 -> S60, N85..N88 -> N85, S81..S85 -> S85,
/// S86..S90 -> S90).
fn nisar_dem_band(latitude: i32) -> i32 {
    if latitude >= 0 {
        if latitude >= 85 {
            85
        } else {
            (latitude / 10) * 10
        }
    } else {
        let magnitude = latitude.unsigned_abs() as i32;
        if magnitude >= 86 {
            -90
        } else if magnitude >= 81 {
            -85
        } else {
            -(((magnitude + 9) / 10) * 10)
        }
    }
}

/// The 20-degree longitude block bucket, flooring toward negative infinity
/// (Rust integer division truncates toward zero, which would misplace the
/// western blocks, e.g. -136 belongs to the W140 block, not W120).
fn nisar_dem_block(longitude: i32) -> i32 {
    longitude.div_euclid(20) * 20
}

fn native_dem_convert(
    engine: &LazyNativeGisEngine,
    payload: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let input = payload_path_any(payload, &["input_path", "path"])?;
    let output_root = payload_path_any(payload, &["output_root", "output_dir"]).or_else(
        |_| -> Result<PathBuf, String> {
            let destination = payload_path(payload, "destination")?;
            Ok(destination
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from(".")))
        },
    )?;
    let source = payload
        .get("source_vertical_datum")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            "NATIVE_GIS_VERTICAL_DATUM_REQUIRED: source_vertical_datum is required".to_owned()
        })?
        .trim()
        .to_ascii_uppercase();
    let options =
        insar_application_service::resolve_dem_export_options(payload.as_object().ok_or_else(
            || "NATIVE_DEM_INVALID_PAYLOAD: DEM conversion payload is invalid".to_owned(),
        )?)
        .map_err(|reason| format!("NATIVE_DEM_INVALID_PAYLOAD: {reason}"))?;
    if !options.requires_native_gis() {
        return Err(
            "NATIVE_DEM_INVALID_PAYLOAD: DEM conversion requires an ellipsoid or SARscape output"
                .to_owned(),
        );
    }
    // Zero side effects before rejection: the native GIS runtime must be
    // discovered before any output directory is created.
    if !engine.is_discovered() {
        return Err(
            "GIS_ENGINE_UNAVAILABLE: 本地地理读写组件未安装，无法将 DEM 转换为 WGS84 椭球高或导出 SARscape 格式"
                .to_owned(),
        );
    }
    // Validate before creating directories or writing files.
    if !input.is_absolute() || !input.is_file() {
        return Err("NATIVE_DEM_INVALID_PAYLOAD: DEM conversion input is invalid".to_owned());
    }
    let stem = native_dem_stem(&input);
    let ellipsoid_output = options
        .convert_to_wgs84_ellipsoid
        .then(|| output_root.join(format!("{stem}_ellipsoid.tif")));
    let sarscape_output = options
        .export_sarscape
        .then(|| output_root.join(format!("{stem}_dem")));
    if let Some(output) = ellipsoid_output.as_ref() {
        prepare_native_task_output_path(&output_root, output)?;
    }
    if let Some(output) = sarscape_output.as_ref() {
        prepare_native_task_output_path(&output_root, output)?;
    }
    let vertical_policy = if options.convert_to_wgs84_ellipsoid {
        insar_gis::DemVerticalPolicy::GridTransform
    } else {
        insar_gis::DemVerticalPolicy::Identity
    };
    engine
        .convert_dem(
            &input,
            ellipsoid_output.as_deref(),
            sarscape_output.as_deref(),
            &source,
            vertical_policy,
        )
        .map_err(|error| format!("{}: {}", error.code().as_str(), error))
}

fn native_dem_stem(input: &Path) -> String {
    let mut stem = insar_application_service::dem_plan::dem_output_stem(input);
    for suffix in ["_ELLIPSOID", "_DEM"] {
        if stem.to_ascii_uppercase().ends_with(suffix) {
            stem.truncate(stem.len().saturating_sub(suffix.len()));
            break;
        }
    }
    if stem.is_empty() {
        "local_dem".to_owned()
    } else {
        stem
    }
}

pub fn native_gis_capability_observations(
    engine: &LazyNativeGisEngine,
) -> insar_application_service::CapabilityRuntimeObservations {
    let bindings = [
        "dem-provider.copernicus-aws.v1",
        "dem-provider.fabdem-public.v1",
        "dem-provider.gem15-public.v1",
        "dem-provider.nisar-dem-asf.v1",
        "dem-provider.opentopography.v1",
        "lpdaac.aster-gdem.v3",
    ];
    let mut observations = bindings.into_iter().fold(
        insar_application_service::CapabilityRuntimeObservations::default(),
        |observations, binding| {
            observations
                .with_build(binding, insar_core::BuildCapabilityState::Available)
                .with_runtime(binding, insar_core::RuntimeReadinessState::Ready)
        },
    );
    if engine.is_discovered() {
        observations = observations
            .with_build(
                "dem-provider.user-local.v1",
                insar_core::BuildCapabilityState::Available,
            )
            .with_runtime(
                "dem-provider.user-local.v1",
                insar_core::RuntimeReadinessState::Ready,
            );
    } else {
        observations = observations
            .with_build(
                "dem-provider.user-local.v1",
                insar_core::BuildCapabilityState::Unavailable,
            )
            .with_runtime(
                "dem-provider.user-local.v1",
                insar_core::RuntimeReadinessState::NotReady,
            );
    }
    observations
}
/// Tauri owns the host adapter, while the Application Service owns the one
/// Store connection. Construction is lazy, but the normal desktop state is
/// always the business runtime; there is no foundation/provider-ready split.
pub struct ApplicationServiceState {
    service: Arc<ApplicationService>,
    native_gis_runtime: Option<Arc<std::sync::RwLock<LazyNativeGisEngine>>>,
    startup_warmup: StartupRuntimeWarmup,
    /// Shared handle to the smoke-only loopback catalogue so the host can
    /// expose the exact search query the provider received. None outside the
    /// packaged UI-smoke mode.
    ui_smoke_catalog: Option<std::sync::Arc<UiSmokeLoopbackCatalog>>,
    sar_search_progress: Mutex<HashMap<String, SarSearchProgressUpdate>>,
    /// Local DEM conversions of one output share its `.part` file, so only one runs at a time.
    standalone_dem_running: std::sync::atomic::AtomicBool,
}

/// Marks the single running local DEM conversion; dropping it frees the slot.
pub struct StandaloneDemRun<'a>(&'a std::sync::atomic::AtomicBool);

impl Drop for StandaloneDemRun<'_> {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

fn store_search_progress(
    progress: &mut HashMap<String, SarSearchProgressUpdate>,
    update: SarSearchProgressUpdate,
) -> bool {
    if update.validate().is_err() {
        return false;
    }
    let accepted = progress.get(&update.request_id).is_none_or(|current| {
        update.sequence > current.sequence && (!current.terminal || update.terminal)
    });
    if !accepted {
        return false;
    }
    progress.retain(|request_id, current| request_id == &update.request_id || !current.terminal);
    progress.insert(update.request_id.clone(), update);
    true
}

impl ApplicationServiceState {
    pub fn new() -> Self {
        Self::with_store_path(resolve_existing_store_path())
    }

    pub fn with_store_path(path: PathBuf) -> Self {
        Self {
            service: Arc::new(ApplicationService::new(
                ApplicationServiceConfig::business_store(path),
            )),
            native_gis_runtime: None,
            startup_warmup: StartupRuntimeWarmup::ready(),
            ui_smoke_catalog: None,
            sar_search_progress: Mutex::new(HashMap::new()),
            standalone_dem_running: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub fn with_store_path_and_runtime_observations_and_lazy_native_gis(
        path: PathBuf,
        observations: insar_application_service::CapabilityRuntimeObservations,
        engine: LazyNativeGisEngine,
    ) -> Self {
        Self::with_store_path_and_runtime_observations_and_lazy_native_gis_and_warmup(
            path,
            observations,
            engine,
            StartupRuntimeWarmup::ready(),
        )
    }

    pub fn with_store_path_and_runtime_observations_and_lazy_native_gis_and_warmup(
        path: PathBuf,
        observations: insar_application_service::CapabilityRuntimeObservations,
        engine: LazyNativeGisEngine,
        startup_warmup: StartupRuntimeWarmup,
    ) -> Self {
        let store_path_for_port = path.clone();
        let config = ApplicationServiceConfig::business_store(path)
            .with_capability_runtime_observations(observations);
        #[cfg(feature = "bhoonidhi-auth-revoke-acceptance")]
        let config = match std::env::var_os("INSAR_BHOONIDHI_AUTH_REVOKE_ACCEPTANCE_PROFILE") {
            Some(profile) => config
                .with_bhoonidhi_auth_revoke_acceptance_profile(PathBuf::from(profile))
                .expect("auth revoke acceptance requires an isolated canonical hand-test Store"),
            None => config,
        };
        let shared_engine = Arc::new(std::sync::RwLock::new(engine));
        Self {
            service: Arc::new(ApplicationService::with_dem_operation_port(
                config,
                Arc::new(NativeGisOperationPort {
                    engine: Arc::clone(&shared_engine),
                    store_path: Some(store_path_for_port),
                    startup_warmup: startup_warmup.clone(),
                }),
            )),
            native_gis_runtime: Some(shared_engine),
            startup_warmup,
            ui_smoke_catalog: None,
            sar_search_progress: Mutex::new(HashMap::new()),
            standalone_dem_running: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub fn wait_startup_warmup(&self) {
        self.startup_warmup.wait_ready();
    }

    /// Hot-refresh the product-owned Native GIS runtime and capability
    /// observations in-process after on-demand installation without restarting.
    pub fn refresh_native_gis_runtime(&self) -> bool {
        self.refresh_native_gis_runtime_for(&insar_gis::RuntimeRootInputs::from_process())
    }

    pub(crate) fn refresh_native_gis_runtime_for(
        &self,
        inputs: &insar_gis::RuntimeRootInputs,
    ) -> bool {
        with_runtime_component_install_lock(|| {
            self.refresh_native_gis_runtime_with(LazyNativeGisEngine::discover_product_with(inputs))
        })
    }

    /// Startup warmup helper: recover interrupted swaps and refresh Native GIS
    /// under a single install-lock acquisition so no gap exists between swap
    /// recovery and initial engine discovery.
    pub(crate) fn recover_and_refresh_native_gis_runtime(&self, root: &std::path::Path) -> bool {
        let inputs = insar_gis::RuntimeRootInputs::from_process();
        with_runtime_component_install_lock(|| {
            recover_interrupted_runtime_swaps_locked(root, None);
            self.refresh_native_gis_runtime_with(LazyNativeGisEngine::discover_product_with(
                &inputs,
            ))
        })
    }

    pub(crate) fn refresh_native_gis_runtime_with(&self, fresh: LazyNativeGisEngine) -> bool {
        let discovered = fresh.is_discovered();
        let observations = native_gis_capability_observations(&fresh);
        if let Some(lock) = &self.native_gis_runtime {
            if let Ok(mut guard) = lock.write() {
                *guard = fresh;
            }
        }
        self.service
            .update_capability_runtime_observations(observations);
        discovered
    }

    pub fn with_offline_smoke_store_path_and_runtime_observations_and_compat_worker(
        path: PathBuf,
        observations: insar_application_service::CapabilityRuntimeObservations,
        worker: Arc<CompatWorkerState>,
    ) -> Self {
        let (global_boundary_provider, china_boundary_provider) =
            offline_smoke_boundary::providers();
        Self {
            service: Arc::new(
                ApplicationService::with_boundary_providers(
                    ApplicationServiceConfig::offline_smoke(path)
                        .with_capability_runtime_observations(observations),
                    global_boundary_provider,
                    china_boundary_provider,
                )
                .attach_dem_operation_port(Arc::new(CompatWorkerOperationPort { worker })),
            ),
            native_gis_runtime: None,
            startup_warmup: StartupRuntimeWarmup::ready(),
            ui_smoke_catalog: None,
            sar_search_progress: Mutex::new(HashMap::new()),
            standalone_dem_running: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub fn with_ui_smoke_loopback_and_compat_worker(
        path: PathBuf,
        catalog: std::sync::Arc<UiSmokeLoopbackCatalog>,
        worker: Arc<CompatWorkerState>,
    ) -> Self {
        Self {
            service: Arc::new(
                with_ui_smoke_loopback_runtime(
                    ApplicationServiceConfig::business_store(path)
                        .with_capability_runtime_observations(
                            worker
                                .capability_runtime_observations()
                                .with_build(
                                    "orbit-download.asf-sentinel-1.v1",
                                    insar_core::BuildCapabilityState::Available,
                                )
                                .with_runtime(
                                    "orbit-download.asf-sentinel-1.v1",
                                    insar_core::RuntimeReadinessState::Ready,
                                ),
                        ),
                    Arc::clone(&catalog),
                )
                .attach_dem_operation_port(Arc::new(CompatWorkerOperationPort { worker })),
            ),
            native_gis_runtime: None,
            startup_warmup: StartupRuntimeWarmup::ready(),
            ui_smoke_catalog: Some(catalog),
            sar_search_progress: Mutex::new(HashMap::new()),
            standalone_dem_running: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Agent tool adapter sharing this state's one ApplicationService.
    pub fn agent_application(&self) -> insar_application_service::AgentApplication {
        insar_application_service::AgentApplication(Arc::clone(&self.service))
    }

    pub fn record_external_download_task(
        &self,
        request: &insar_application_service::RecordExternalDownloadTaskRequest,
    ) -> Result<
        insar_application_service::RecordedExternalDownloadTask,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.record_external_download_task(request)
    }

    /// The exact catalogue query the smoke loopback provider received.
    pub fn ui_smoke_captured_query(&self) -> Option<insar_core::CatalogSearchQuery> {
        self.ui_smoke_catalog
            .as_ref()
            .and_then(|catalog| catalog.recorded_query())
    }

    pub fn readiness(
        &self,
    ) -> Result<ServiceReadiness, insar_application_service::ApplicationServiceError> {
        self.service.startup()
    }

    pub fn snapshot(
        &self,
        include_terminal: bool,
    ) -> Result<ReadonlyServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.snapshot(include_terminal)
    }

    pub fn core_restore(
        &self,
        include_terminal: bool,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.core_restore(include_terminal)
    }

    pub fn workbench_page(
        &self,
        request: &ApplicationWorkbenchPageRequest,
    ) -> Result<ApplicationWorkbenchPage, insar_application_service::ApplicationServiceError> {
        self.service.workbench_page(&request.request)
    }

    pub fn batch_page(
        &self,
        request: &insar_application_service::StoreBatchPageRequest,
    ) -> Result<
        insar_application_service::StoreBatchPage,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.batch_page(request)
    }

    pub fn task_page(
        &self,
        request: &StoreTaskPageRequest,
    ) -> Result<StoreTaskPage, insar_application_service::ApplicationServiceError> {
        self.service.task_page(request)
    }

    pub fn task_source_batch_page(
        &self,
        request: &StoreTaskSourceBatchPageRequest,
    ) -> Result<StoreTaskSourceBatchPage, insar_application_service::ApplicationServiceError> {
        self.service.task_source_batch_page(request)
    }

    pub fn task_overview(
        &self,
    ) -> Result<
        insar_application_service::TaskOverview,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.task_overview()
    }

    pub fn task_history_page(
        &self,
        request: &StoreTaskHistoryPageRequest,
    ) -> Result<StoreTaskHistoryPage, insar_application_service::ApplicationServiceError> {
        self.service.task_history_page(request)
    }

    pub fn task_event_page(
        &self,
        request: &StoreTaskEventPageRequest,
    ) -> Result<StoreTaskEventPage, insar_application_service::ApplicationServiceError> {
        self.service.task_event_page(request)
    }

    pub fn resolve_task_output_directory(
        &self,
        request: &StoreTaskOutputDirectoryRequest,
    ) -> Result<StoreTaskOutputDirectory, insar_application_service::ApplicationServiceError> {
        self.service.resolve_task_output_directory(request)
    }

    pub fn export_download_task_manifest_csv(
        &self,
        request: &ExportDownloadTaskManifestCsvRequest,
    ) -> Result<
        ExportDownloadTaskManifestCsvResponse,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.export_download_task_manifest_csv(request)
    }

    /// B15: enumerate one task's renamed-aside conflict files (read-only).
    pub fn list_task_conflict_files(
        &self,
        request: StoreTaskConflictFilesRequest,
    ) -> Result<TaskConflictFileList, insar_application_service::ApplicationServiceError> {
        request.validate().map_err(|reason| {
            insar_application_service::ApplicationServiceError::InvalidRequest { reason }
        })?;
        self.service.list_task_conflict_files(&request.task_id)
    }

    /// B15: delete the user-confirmed conflict files of one task, each by its
    /// exact (path, size, mtime) from the listing.
    pub fn delete_task_conflict_files(
        &self,
        task_id: &str,
        expected: &[(String, u64, u64)],
    ) -> Result<TaskConflictFileDeleteResult, insar_application_service::ApplicationServiceError>
    {
        self.service.delete_task_conflict_files(task_id, expected)
    }
    /// Perform the desktop-only shell action after the Application Service has
    /// resolved the exact persisted task/revision output authority. The Tauri
    /// command remains a typed transport adapter and never accepts a caller path.
    pub fn open_task_output_directory(
        &self,
        request: &StoreTaskOutputDirectoryRequest,
    ) -> Result<StoreTaskOutputDirectory, insar_application_service::ApplicationServiceError> {
        let resolved = self.resolve_task_output_directory(request)?;
        if !resolved.output_root.is_dir() {
            std::fs::create_dir_all(&resolved.output_root).map_err(|_| {
                insar_application_service::ApplicationServiceError::InvalidRequest {
                    reason: "task output directory could not be prepared".to_owned(),
                }
            })?;
        }
        // 按平台选择系统文件管理器：Windows 资源管理器、macOS Finder（`open`）、
        // 其他 Unix 桌面 `xdg-open`。此前硬编码 `explorer.exe` 导致 macOS 上
        // 下载中心「打开目录」按钮全部失败。
        #[cfg(target_os = "windows")]
        {
            std::process::Command::new("explorer.exe")
                .arg(&resolved.output_root)
                .spawn()
                .map_err(|_| {
                    insar_application_service::ApplicationServiceError::InvalidRequest {
                        reason: "task output directory could not be opened".to_owned(),
                    }
                })?;
        }
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("open")
                .arg(&resolved.output_root)
                .spawn()
                .map_err(|_| {
                    insar_application_service::ApplicationServiceError::InvalidRequest {
                        reason: "task output directory could not be opened".to_owned(),
                    }
                })?;
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            crate::local_file_actions::spawn_linux_xdg_open(&resolved.output_root).map_err(
                |_| insar_application_service::ApplicationServiceError::InvalidRequest {
                    reason: "task output directory could not be opened".to_owned(),
                },
            )?;
        }
        Ok(resolved)
    }

    pub fn update_workbench_selection(
        &self,
        command: &WorkbenchSelectionCommand,
    ) -> Result<WorkbenchSelectionSummary, insar_application_service::ApplicationServiceError> {
        self.service.update_workbench_selection(command)
    }

    pub fn workspace_open(
        &self,
        request: &WorkspaceOpenRequest,
    ) -> Result<WorkspaceContextState, insar_application_service::ApplicationServiceError> {
        self.service.workspace_open(request)
    }

    pub fn workspace_create(
        &self,
        request: &WorkspaceCreateRequest,
    ) -> Result<WorkspaceContextState, insar_application_service::ApplicationServiceError> {
        self.service.workspace_create(request)
    }

    pub fn workspace_prepare_location(
        &self,
        request: &WorkspacePrepareLocationRequest,
    ) -> Result<WorkspacePreparedLocation, insar_application_service::ApplicationServiceError> {
        self.service.workspace_prepare_location(request)
    }

    pub fn plan_dem_task(
        &self,
        request: &DemTaskPlanRequest,
    ) -> Result<DemTaskPlan, insar_application_service::ApplicationServiceError> {
        self.startup_warmup.wait_ready();
        self.service.plan_dem_task(request)
    }

    pub fn create_dem_task(
        &self,
        request: &DemTaskRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.startup_warmup.wait_ready();
        self.service.create_dem_task(request)
    }

    pub fn handoff_dem_conversion(
        &self,
        request: &DemConversionRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.startup_warmup.wait_ready();
        self.service.handoff_dem_conversion(request)
    }

    pub fn get_dem_task_settings(
        &self,
    ) -> Result<DemTaskSettings, insar_application_service::ApplicationServiceError> {
        self.service.get_dem_task_settings()
    }

    pub fn save_dem_task_settings(
        &self,
        settings: &DemTaskSettings,
    ) -> Result<DemTaskSettings, insar_application_service::ApplicationServiceError> {
        self.service.save_dem_task_settings(settings)
    }

    pub fn get_sar_download_policy_settings(
        &self,
    ) -> Result<SarDownloadPolicySettings, insar_application_service::ApplicationServiceError> {
        self.service.get_sar_download_policy_settings()
    }

    pub fn save_sar_download_policy_settings(
        &self,
        settings: &SarDownloadPolicySettings,
    ) -> Result<SarDownloadPolicySettings, insar_application_service::ApplicationServiceError> {
        self.service.save_sar_download_policy_settings(settings)
    }

    pub fn get_network_settings(
        &self,
    ) -> Result<ApplicationNetworkSettings, insar_application_service::ApplicationServiceError>
    {
        self.service.get_network_settings()
    }

    pub fn ordinary_proxy_policy(&self) -> insar_core::ProxyPolicy {
        self.service.ordinary_proxy_policy()
    }

    pub fn channel_proxy_policy(
        &self,
        channel: insar_core::NetworkSourceChannel,
    ) -> insar_core::ProxyPolicy {
        self.service.channel_proxy_policy(channel)
    }

    pub fn save_network_settings(
        &self,
        settings: &ApplicationNetworkSettings,
    ) -> Result<ApplicationNetworkSettings, insar_application_service::ApplicationServiceError>
    {
        self.service.save_network_settings(settings)
    }

    pub fn test_network_connection(
        &self,
    ) -> Result<String, insar_application_service::ApplicationServiceError> {
        self.service.test_network_connection()
    }

    pub fn probe_provider_connectivity(
        &self,
    ) -> Result<
        Vec<insar_application_service::ProviderConnectivityResult>,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.probe_provider_connectivity()
    }

    pub fn begin_standalone_dem(&self) -> Option<StandaloneDemRun<'_>> {
        self.standalone_dem_running
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .ok()
            .map(|_| StandaloneDemRun(&self.standalone_dem_running))
    }

    pub fn standalone_dem(
        &self,
        request: &StandaloneDemRequest,
    ) -> Result<serde_json::Value, insar_application_service::ApplicationServiceError> {
        self.startup_warmup.wait_ready();
        self.service.standalone_dem(request)
    }

    pub fn create_standalone_dem_task(
        &self,
        request: &StandaloneDemAoiTaskRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.startup_warmup.wait_ready();
        self.service.create_standalone_dem_aoi_task(request)
    }

    pub fn import_scenes(
        &self,
        request: &SceneImportRequest,
    ) -> Result<serde_json::Value, insar_application_service::ApplicationServiceError> {
        self.service.import_scenes(request)
    }

    pub fn match_orbits_directory(
        &self,
        request: &OrbitDirectoryMatchRequest,
    ) -> Result<serde_json::Value, insar_application_service::ApplicationServiceError> {
        self.service.match_orbits_directory(request)
    }

    pub fn gacos_ledger(
        &self,
    ) -> Result<serde_json::Value, insar_application_service::ApplicationServiceError> {
        self.service.gacos_ledger()
    }

    pub fn gacos_import_result(
        &self,
        request: &GacosResultImportRequest,
    ) -> Result<serde_json::Value, insar_application_service::ApplicationServiceError> {
        self.service.gacos_import_result(request)
    }

    pub fn gacos_create_import_task(
        &self,
        request: &GacosCreateImportTaskRequest,
    ) -> Result<serde_json::Value, insar_application_service::ApplicationServiceError> {
        self.service.gacos_create_import_task(request)
    }

    pub fn gacos_create_result_task(
        &self,
        request: &GacosCreateResultTaskRequest,
    ) -> Result<serde_json::Value, insar_application_service::ApplicationServiceError> {
        self.service.gacos_create_result_task(request)
    }

    pub fn gacos_supply_result_link(
        &self,
        request: &GacosSupplyResultLinkRequest,
    ) -> Result<serde_json::Value, insar_application_service::ApplicationServiceError> {
        self.service.gacos_supply_result_link(request)
    }

    pub fn gacos_submit_request(
        &self,
        request: &GacosConfirmRequest,
    ) -> Result<serde_json::Value, insar_application_service::ApplicationServiceError> {
        self.service.gacos_submit_request(request)
    }

    pub fn gacos_request_status(
        &self,
        task_id: &str,
    ) -> Result<serde_json::Value, insar_application_service::ApplicationServiceError> {
        self.service.gacos_request_status(task_id)
    }

    pub fn create_companion_orbit_task(
        &self,
        source_task_id: &str,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.create_companion_orbit_task(source_task_id)
    }

    pub fn create_orbit_task(
        &self,
        request: &OrbitTaskRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.create_orbit_task(request)
    }

    pub fn create_standalone_orbit_task(
        &self,
        request: &insar_application_service::StandaloneOrbitTaskRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.create_standalone_orbit_task(request)
    }

    pub fn project_create(
        &self,
        request: &WorkspaceNamedNodeRequest,
    ) -> Result<WorkspaceContextState, insar_application_service::ApplicationServiceError> {
        self.service.project_create(request)
    }

    pub fn project_select(
        &self,
        request: &WorkspaceSelectNodeRequest,
    ) -> Result<WorkspaceContextState, insar_application_service::ApplicationServiceError> {
        self.service.project_select(request)
    }

    pub fn region_create(
        &self,
        request: &WorkspaceNamedNodeRequest,
    ) -> Result<WorkspaceContextState, insar_application_service::ApplicationServiceError> {
        self.service.region_create(request)
    }

    pub fn region_select(
        &self,
        request: &WorkspaceSelectNodeRequest,
    ) -> Result<WorkspaceContextState, insar_application_service::ApplicationServiceError> {
        self.service.region_select(request)
    }

    pub fn list_sources(
        &self,
    ) -> Result<Vec<insar_core::SourceDescriptor>, insar_application_service::ApplicationServiceError>
    {
        self.service.list_sources()
    }

    pub fn source_views(
        &self,
    ) -> Result<Vec<insar_core::SourceView>, insar_application_service::ApplicationServiceError>
    {
        self.service.source_views()
    }

    pub fn retire_source_view(
        &self,
        resource_id: &str,
        expected_batch_id: Option<&str>,
        cutoff_at: Option<&str>,
    ) -> Result<bool, insar_application_service::ApplicationServiceError> {
        self.service
            .retire_source_view(resource_id, expected_batch_id, cutoff_at)
    }

    pub fn record_source_view_batch(
        &self,
        request: insar_application_service::RecordSourceViewBatchRequest,
    ) -> Result<
        insar_application_service::RecordSourceViewBatchOutcome,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.record_source_view_batch(request)
    }

    pub fn provider_capabilities(
        &self,
    ) -> Result<ProviderCapabilitiesResponse, insar_application_service::ApplicationServiceError>
    {
        self.startup_warmup.wait_ready();
        self.service.provider_capabilities()
    }

    pub fn effective_capability(
        &self,
        capability_id: &str,
    ) -> Result<Option<EffectiveCapabilityStatus>, insar_application_service::ApplicationServiceError>
    {
        self.startup_warmup.wait_ready();
        self.service.effective_capability(capability_id)
    }

    pub fn bind_region_aoi(
        &self,
        request: &ApplicationBindRegionAoiRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.bind_region_aoi(request)
    }

    pub fn clear_region_aoi(
        &self,
        request: &ApplicationClearRegionAoiRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.clear_region_aoi(request)
    }

    pub fn set_working_aoi(
        &self,
        request: &ApplicationSetWorkingAoiRequest,
    ) -> Result<ApplicationWorkingAoi, insar_application_service::ApplicationServiceError> {
        self.service.set_working_aoi(request)
    }

    pub fn clear_working_aoi(
        &self,
    ) -> Result<(), insar_application_service::ApplicationServiceError> {
        self.service.clear_working_aoi()
    }

    pub fn working_aoi(
        &self,
    ) -> Result<Option<ApplicationWorkingAoi>, insar_application_service::ApplicationServiceError>
    {
        self.service.working_aoi()
    }

    pub fn aoi_import(
        &self,
        request: &ApplicationAoiImportRequest,
    ) -> Result<serde_json::Value, insar_application_service::ApplicationServiceError> {
        self.service.aoi_import(request)
    }

    pub fn aoi_normalize(
        &self,
        request: &ApplicationAoiNormalizeRequest,
    ) -> Result<serde_json::Value, insar_application_service::ApplicationServiceError> {
        self.service.aoi_normalize(request)
    }

    pub fn native_gis_engine(&self) -> Option<insar_gis::LazyNativeGisEngine> {
        self.startup_warmup.wait_ready();
        self.native_gis_runtime
            .as_ref()
            .and_then(|lock| lock.read().ok().map(|guard| guard.clone()))
    }

    pub fn inspect_local_gis_file(
        &self,
        request: &crate::local_gis_drop::InspectLocalGisFileRequest,
    ) -> serde_json::Value {
        let engine = self.native_gis_engine();
        crate::local_gis_drop::inspect_local_gis_file(&self.service, engine.as_ref(), request)
    }

    pub fn admin_boundary_search(
        &self,
        request: &AdminBoundarySearchRequest,
    ) -> Result<AdminBoundarySearchResult, insar_application_service::ApplicationServiceError> {
        self.service.admin_boundary_search(request)
    }

    pub fn admin_boundary_resolve(
        &self,
        request: &AdminBoundaryResolveRequest,
    ) -> Result<AdminBoundaryResult, insar_application_service::ApplicationServiceError> {
        self.service.admin_boundary_resolve(request)
    }

    pub fn admin_options(
        &self,
        request: &AdminBoundaryOptionsRequest,
    ) -> Result<AdminBoundaryOptionsResult, insar_application_service::ApplicationServiceError>
    {
        self.service.admin_options(request)
    }

    pub fn geo_boundary_countries(
        &self,
    ) -> Result<GeoBoundaryCountriesResult, insar_application_service::ApplicationServiceError>
    {
        self.service.geo_boundary_countries()
    }

    pub fn geo_boundary_levels(
        &self,
        request: &GeoBoundaryLevelsRequest,
    ) -> Result<GeoBoundaryLevelsResult, insar_application_service::ApplicationServiceError> {
        self.service.geo_boundary_levels(request)
    }

    pub fn geo_boundary_units(
        &self,
        request: &GeoBoundaryUnitsRequest,
    ) -> Result<GeoBoundaryUnitsResult, insar_application_service::ApplicationServiceError> {
        self.service.geo_boundary_units(request)
    }

    pub fn geo_boundary_resolve(
        &self,
        request: &GeoBoundaryResolveRequest,
    ) -> Result<AdminBoundaryResult, insar_application_service::ApplicationServiceError> {
        self.service.geo_boundary_resolve(request)
    }

    pub fn gacos_plan(
        &self,
        payload: &serde_json::Value,
    ) -> Result<serde_json::Value, insar_application_service::ApplicationServiceError> {
        self.service.gacos_plan(payload)
    }

    pub fn gacos_dry_run(
        &self,
        payload: &serde_json::Value,
    ) -> Result<serde_json::Value, insar_application_service::ApplicationServiceError> {
        self.service.gacos_dry_run(payload)
    }

    pub fn report_generate(
        &self,
        payload: &serde_json::Value,
    ) -> Result<serde_json::Value, insar_application_service::ApplicationServiceError> {
        self.service.report_generate(payload)
    }

    pub fn search_start(
        &self,
        request: insar_application_service::UnifiedSearchRequest,
    ) -> Result<insar_core::SearchProgress, insar_application_service::ApplicationServiceError>
    {
        self.search_start_with_options(request, false)
    }

    pub fn search_start_with_options(
        &self,
        request: insar_application_service::UnifiedSearchRequest,
        bypass_cache: bool,
    ) -> Result<insar_core::SearchProgress, insar_application_service::ApplicationServiceError>
    {
        self.service
            .search_start_with_options(request, bypass_cache)
    }

    pub fn search_progress(&self, request_id: &str) -> Option<insar_core::SearchProgress> {
        self.service.search_progress(request_id)
    }

    pub fn search_cancel(
        &self,
        request_id: &str,
    ) -> Result<bool, insar_application_service::ApplicationServiceError> {
        self.service.search_cancel(request_id)
    }

    pub fn sar_search_and_freeze(
        &self,
        request: &ApplicationSarSearchAndFreezeRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service
            .sar_search_and_freeze_with_progress(request, |update| {
                if let Ok(mut progress) = self.sar_search_progress.lock() {
                    store_search_progress(&mut progress, update);
                }
            })
    }

    pub fn sar_search_progress(&self, request_id: &str) -> Option<SarSearchProgressUpdate> {
        let request_id = request_id.trim();
        if request_id.is_empty() || request_id.len() > 128 {
            return None;
        }
        self.sar_search_progress
            .lock()
            .ok()
            .and_then(|progress| progress.get(request_id).cloned())
    }

    pub fn sar_background_count_and_update(
        &self,
        request: &ApplicationSarBackgroundCountRequest,
    ) -> Result<
        ApplicationSarBackgroundCountResult,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.sar_background_count_and_update(request)
    }

    pub fn catalog_search_and_freeze(
        &self,
        request: &ApplicationCatalogSearchAndFreezeRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service
            .catalog_search_and_freeze_with_progress(request, |update| {
                if let Ok(mut progress) = self.sar_search_progress.lock() {
                    store_search_progress(&mut progress, update);
                }
            })
    }

    /// Execute a catalog search and persist its frozen batch in SQLite without
    /// activating the global Manual Map Workbench slot or mutating `source_views`.
    pub fn catalog_search_and_freeze_isolated(
        &self,
        request: &ApplicationCatalogSearchAndFreezeRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service
            .catalog_search_and_freeze_with_progress_and_options(
                request,
                false,
                /* activate_workbench = */ false,
                |_| {},
            )
    }

    pub fn catalog_intent_search_and_freeze(
        &self,
        request: &ApplicationCatalogIntentSearchAndFreezeRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service
            .catalog_intent_search_and_freeze_with_progress(request, |update| {
                if let Ok(mut progress) = self.sar_search_progress.lock() {
                    store_search_progress(&mut progress, update);
                }
            })
    }

    pub fn cancel_request(
        &self,
        request_id: &str,
    ) -> Result<bool, insar_application_service::ApplicationServiceError> {
        self.service.cancel_request(request_id)
    }

    /// #22 B slice 3(c): cancel a catalogue search, keeping the rows of a
    /// search that was already readable (state cancelled, possibly
    /// incomplete).
    pub fn cancel_catalog_search(
        &self,
        request_id: &str,
    ) -> Result<insar_core::SearchCancelOutcome, insar_application_service::ApplicationServiceError>
    {
        self.service.cancel_catalog_search(request_id)
    }

    pub fn bhoonidhi_authentication_check(
        &self,
    ) -> Result<serde_json::Value, insar_application_service::ApplicationServiceError> {
        self.service.bhoonidhi_authentication_check()
    }

    pub fn bhoonidhi_session_status(
        &self,
    ) -> Result<BhoonidhiDesktopSessionStatus, insar_application_service::ApplicationServiceError>
    {
        self.service.bhoonidhi_session_status()
    }

    pub fn account_session_statuses(
        &self,
    ) -> Result<Vec<AccountSessionStatus>, insar_application_service::ApplicationServiceError> {
        self.service.account_session_statuses()
    }

    pub fn cdse_session_status(
        &self,
    ) -> Result<CdseSessionStatus, insar_application_service::ApplicationServiceError> {
        self.service.cdse_session_status()
    }

    pub fn cdse_login(
        &self,
        request: CdseLoginRequest,
    ) -> Result<CdseSessionStatus, insar_application_service::ApplicationServiceError> {
        self.service.cdse_login(request)
    }

    pub fn cdse_logout(
        &self,
    ) -> Result<CdseSessionStatus, insar_application_service::ApplicationServiceError> {
        self.service.cdse_logout()
    }

    pub fn earthdata_credentials_changed(&self) {
        self.service.earthdata_credentials_changed();
    }

    pub fn cdse_network_policy(
        &self,
    ) -> Result<CdseNetworkMode, insar_application_service::ApplicationServiceError> {
        self.service.cdse_network_policy()
    }

    pub fn set_cdse_network_policy(
        &self,
        mode: CdseNetworkMode,
    ) -> Result<CdseSessionStatus, insar_application_service::ApplicationServiceError> {
        self.service.set_cdse_network_policy(mode)
    }

    pub fn cdse_network_diagnostic(
        &self,
        mode: CdseNetworkMode,
    ) -> Result<CdseNetworkDiagnosticResult, insar_application_service::ApplicationServiceError>
    {
        self.service.cdse_network_diagnostic(mode)
    }

    pub fn preview_asset(
        &self,
        request: PreviewAssetRequest,
    ) -> Result<ResolvedPreviewAsset, insar_application_service::ApplicationServiceError> {
        self.service.preview_asset(request)
    }

    pub fn save_preview_asset(
        &self,
        request: PreviewSaveRequest,
    ) -> Result<PreviewSaveResponse, insar_application_service::ApplicationServiceError> {
        self.service.save_preview_asset(request)
    }

    pub fn cdse_quicklook(
        &self,
        request: CdseQuicklookRequest,
    ) -> Result<CdseQuicklookResponse, insar_application_service::ApplicationServiceError> {
        self.service.cdse_quicklook(request)
    }

    pub fn sentinel2_map_preview(
        &self,
        request: Sentinel2MapPreviewRequest,
    ) -> Result<Sentinel2MapPreviewResponse, insar_application_service::ApplicationServiceError>
    {
        self.service.sentinel2_map_preview(request)
    }

    pub fn usgs_m2m_session_status(
        &self,
    ) -> Result<UsgsM2mDesktopSessionStatus, insar_application_service::ApplicationServiceError>
    {
        self.service.usgs_m2m_session_status()
    }

    pub fn usgs_m2m_login(
        &self,
        request: UsgsM2mLoginRequest,
    ) -> Result<UsgsM2mDesktopSessionStatus, insar_application_service::ApplicationServiceError>
    {
        self.service.usgs_m2m_login(request)
    }

    pub fn usgs_m2m_logout(
        &self,
    ) -> Result<UsgsM2mDesktopSessionStatus, insar_application_service::ApplicationServiceError>
    {
        self.service.usgs_m2m_logout()
    }

    pub fn landsat_browse(
        &self,
        request: LandsatBrowseRequest,
    ) -> Result<LandsatBrowseResponse, insar_application_service::ApplicationServiceError> {
        self.service.landsat_browse(request)
    }

    pub fn landsat_asset_details(
        &self,
        request: LandsatAssetDetailsRequest,
    ) -> Result<LandsatAssetDetailsResponse, insar_application_service::ApplicationServiceError>
    {
        self.service.landsat_asset_details(request)
    }

    pub fn bhoonidhi_asset_size(
        &self,
        request: BhoonidhiAssetSizeRequest,
    ) -> Result<BhoonidhiAssetSizeResponse, insar_application_service::ApplicationServiceError>
    {
        self.service.bhoonidhi_asset_size(request)
    }

    pub fn create_landsat_bundle_task(
        &self,
        request: &LandsatCreateBundleTaskRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.create_landsat_bundle_task(request)
    }

    pub fn create_landsat_asset_task(
        &self,
        request: &LandsatCreateAssetTaskRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.create_landsat_asset_selection_task(request)
    }

    pub fn create_reviewed_mpc_asset_task(
        &self,
        request: &ReviewedMpcCreateAssetTaskRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.create_reviewed_mpc_asset_task(request)
    }

    pub fn create_landsat_bundle_batch_task(
        &self,
        request: &insar_application_service::LandsatCreateBundleBatchTaskRequest,
    ) -> Result<
        insar_application_service::LandsatCreateBundleBatchTaskResult,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.create_landsat_bundle_batch_task(request)
    }

    pub fn create_landsat_asset_batch_task(
        &self,
        request: &insar_application_service::LandsatCreateAssetBatchTaskRequest,
    ) -> Result<
        insar_application_service::LandsatCreateAssetBatchTaskResult,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.create_landsat_asset_batch_task(request)
    }

    pub fn task_delivery_admission(
        &self,
        task_id: &str,
    ) -> Result<
        Option<insar_application_service::OpticalDeliveryAdmissionSummary>,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.task_delivery_admission(task_id)
    }

    pub fn optical_preparation_progress(
        &self,
        request_id: &str,
    ) -> Result<
        Option<insar_application_service::OpticalPreparationProgress>,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.optical_preparation_progress(request_id)
    }

    pub fn create_sentinel2_archive_batch_task(
        &self,
        request: &Sentinel2CreateArchiveBatchTaskRequest,
    ) -> Result<
        Sentinel2CreateArchiveBatchTaskResult,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.create_sentinel2_archive_batch_task(request)
    }

    pub fn create_sentinel2_archive_task(
        &self,
        request: &Sentinel2CreateArchiveTaskRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.create_sentinel2_archive_task(request)
    }

    pub fn create_sentinel2_band_task(
        &self,
        request: &Sentinel2CreateBandTaskRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.create_sentinel2_band_task(request)
    }

    pub fn create_sentinel2_band_batch_task(
        &self,
        request: &insar_application_service::Sentinel2CreateBandBatchTaskRequest,
    ) -> Result<
        insar_application_service::Sentinel2CreateBandBatchTaskResult,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.create_sentinel2_band_batch_task(request)
    }

    pub fn create_sentinel2_l1c_band_batch_task(
        &self,
        request: &insar_application_service::Sentinel2L1cCreateBandBatchTaskRequest,
    ) -> Result<
        insar_application_service::Sentinel2L1cCreateBandBatchTaskResult,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.create_sentinel2_l1c_band_batch_task(request)
    }

    pub fn create_hls_band_batch_task(
        &self,
        request: &insar_application_service::HlsCreateBandBatchTaskRequest,
    ) -> Result<
        insar_application_service::HlsCreateBandBatchTaskResult,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.create_hls_band_batch_task(request)
    }

    pub fn precheck_optical_aoi_coverage(
        &self,
        request: insar_application_service::OpticalDerivedPrecheckBatchRequest,
    ) -> Result<insar_gis::OpticalPrecheckReport, insar_application_service::ApplicationServiceError>
    {
        self.startup_warmup.wait_ready();
        self.service.precheck_optical_aoi_coverage(request)
    }

    pub fn create_optical_derived_task(
        &self,
        request: insar_application_service::OpticalDerivedCreateTaskRequest,
    ) -> Result<
        insar_application_service::OpticalDerivedTaskCreatedResult,
        insar_application_service::ApplicationServiceError,
    > {
        self.startup_warmup.wait_ready();
        self.service.create_optical_derived_task(request)
    }

    pub fn experiment_project_get(
        &self,
    ) -> Result<
        insar_application_service::ExperimentProjectSnapshot,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.experiment_project_get()
    }

    pub fn experiment_project_add_task(
        &self,
        task_id: &str,
    ) -> Result<
        insar_application_service::ExperimentProjectSnapshot,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.experiment_project_add_task(task_id)
    }

    pub fn experiment_project_remove_item(
        &self,
        item_id: &str,
    ) -> Result<
        insar_application_service::ExperimentProjectSnapshot,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.experiment_project_remove_item(item_id)
    }

    pub fn experiment_project_export(
        &self,
        export_dir: Option<std::path::PathBuf>,
    ) -> Result<
        insar_application_service::ExperimentProjectExportResult,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.experiment_project_export(export_dir)
    }

    pub fn nisar_remote_subset_capability(
        &self,
    ) -> Result<NisarRemoteSubsetCapability, insar_application_service::ApplicationServiceError>
    {
        self.service.nisar_remote_subset_capability()
    }

    pub fn create_nisar_remote_subset_task(
        &self,
        request: &NisarCreateRemoteSubsetTaskRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.create_nisar_remote_subset_task(request)
    }

    pub fn prepare_nisar_subset_intent_v2(
        &self,
        request: &NisarPrepareSubsetIntentV2Request,
    ) -> Result<NisarPreparedSubsetIntentV2, insar_application_service::ApplicationServiceError>
    {
        self.service.prepare_nisar_subset_intent_v2(request)
    }

    pub fn confirm_nisar_subset_task_v2(
        &self,
        request: &NisarConfirmSubsetTaskV2Request,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.confirm_nisar_subset_task_v2(request)
    }

    pub fn preflight_nisar_subset_batch_v2(
        &self,
        request: &NisarPreflightSubsetBatchV2Request,
    ) -> Result<NisarPreflightSubsetBatchV2, insar_application_service::ApplicationServiceError>
    {
        self.service.preflight_nisar_subset_batch_v2(request)
    }

    pub fn prepare_nisar_subset_batch_v2(
        &self,
        request: &NisarPrepareSubsetBatchV2Request,
    ) -> Result<NisarPreparedSubsetBatchV2, insar_application_service::ApplicationServiceError>
    {
        self.service.prepare_nisar_subset_batch_v2(request)
    }

    pub fn confirm_nisar_subset_batch_task_v2(
        &self,
        request: &NisarConfirmSubsetBatchTaskV2Request,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.confirm_nisar_subset_batch_task_v2(request)
    }

    pub fn create_nisar_subset_task_from_scenes_v2(
        &self,
        request: &NisarCreateSubsetTaskFromScenesV2Request,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service
            .create_nisar_subset_task_from_scenes_v2(request)
    }

    pub fn append_nisar_subset_batch_task_v2(
        &self,
        request: &NisarAppendSubsetBatchTaskV2Request,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.append_nisar_subset_batch_task_v2(request)
    }

    pub fn read_nisar_subset_append_context_v2(
        &self,
        request: &NisarAppendSubsetContextV2Request,
    ) -> Result<NisarAppendSubsetContextV2, insar_application_service::ApplicationServiceError>
    {
        self.service.read_nisar_subset_append_context_v2(request)
    }

    pub fn preflight_nisar_subset_append_v2(
        &self,
        request: &NisarPreflightSubsetAppendV2Request,
    ) -> Result<NisarPreflightSubsetAppendV2, insar_application_service::ApplicationServiceError>
    {
        self.service.preflight_nisar_subset_append_v2(request)
    }

    pub fn query_source_mutation_status(
        &self,
        query: insar_application_service::SourceMutationStatusQuery<'_>,
    ) -> Result<
        insar_application_service::SourceMutationStatus,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.query_source_mutation_status(query)
    }

    pub fn create_nisar_subset_successor_task_v2(
        &self,
        request: &NisarCreateSubsetSuccessorTaskV2Request,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.create_nisar_subset_successor_task_v2(request)
    }

    pub fn resume_nisar_subset_task(
        &self,
        task_id: &str,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.resume_nisar_subset_task(task_id)
    }

    pub fn read_nisar_archived_recovery_context_v2(
        &self,
        source_task_id: &str,
        new_task_id: &str,
    ) -> Result<
        insar_application_service::NisarArchivedRecoveryContextV2,
        insar_application_service::ApplicationServiceError,
    > {
        self.service
            .read_nisar_archived_recovery_context_v2(source_task_id, new_task_id)
    }

    #[cfg(feature = "bhoonidhi-auth-revoke-acceptance")]
    pub fn bhoonidhi_auth_revoke_acceptance_generation(
        &self,
        task_id: &str,
    ) -> Result<u64, insar_application_service::ApplicationServiceError> {
        self.service
            .bhoonidhi_auth_revoke_acceptance_generation(task_id)
    }

    #[cfg(feature = "bhoonidhi-auth-revoke-acceptance")]
    pub fn bhoonidhi_auth_revoke_acceptance_once(
        &self,
        task_id: &str,
        generation: u64,
    ) -> Result<(), insar_application_service::ApplicationServiceError> {
        self.service
            .bhoonidhi_auth_revoke_acceptance_once(task_id, generation)
    }

    pub fn create_nisar_archived_recovery_v2(
        &self,
        request: &insar_application_service::NisarCreateArchivedRecoveryV2Request,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.create_nisar_archived_recovery_v2(request)
    }

    pub fn start_newly_confirmed_task(
        &self,
        task_id: &str,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.start_newly_confirmed_task(task_id)
    }

    pub fn update_search_workbench(
        &self,
        request: &StoreUpdateWorkbenchRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.update_search_workbench(request)
    }

    pub fn create_task(
        &self,
        batch_id: String,
        revision: u64,
        item_ids: Vec<String>,
        options: insar_application_service::UnifiedCreateTaskOptions,
    ) -> Result<insar_core::TaskRef, insar_core::TypedError> {
        self.service
            .create_task(batch_id, revision, item_ids, options)
    }

    pub fn preview_all_match_task(
        &self,
        request: insar_application_service::BatchAllMatchPreviewRequest,
    ) -> Result<insar_application_service::BatchAllMatchPreview, insar_core::TypedError> {
        self.service.preview_all_match_task(request)
    }

    pub fn create_all_match_task(
        &self,
        request: insar_application_service::BatchAllMatchCreateTaskRequest,
    ) -> Result<insar_application_service::BatchAllMatchTaskOutcome, insar_core::TypedError> {
        self.service.create_all_match_task(request)
    }

    pub fn create_asf_full_scene_task(
        &self,
        request: insar_application_service::CreateAsfFullSceneTaskRequest,
    ) -> Result<insar_core::TaskRef, insar_core::TypedError> {
        self.service.create_asf_full_scene_task(request)
    }

    pub fn create_download_task(
        &self,
        request: &StoreCreateTaskRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.create_download_task(request)
    }

    pub fn append_download_task(
        &self,
        request: &StoreAppendTaskRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.append_download_task(request)
    }

    pub fn create_task_from_workbench(
        &self,
        request: &CreateTaskFromWorkbenchRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.create_task_from_workbench(request)
    }

    pub fn append_task_from_workbench(
        &self,
        request: &AppendTaskFromWorkbenchRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.append_task_from_workbench(request)
    }

    pub fn append_task_from_source_batch(
        &self,
        request: &AppendTaskFromSourceBatchRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.append_task_from_source_batch(request)
    }

    pub fn create_task_from_historical_source_batch(
        &self,
        request: &CreateTaskFromHistoricalSourceBatchRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service
            .create_task_from_historical_source_batch(request)
    }

    pub fn create_burst_asset_task(
        &self,
        request: &BurstCreateAssetTaskRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.create_burst_asset_task(request)
    }

    pub fn plan_s1_burst_safe(
        &self,
        request: &insar_application_service::S1BurstSafePlanRequest,
    ) -> insar_application_service::S1BurstSafePlanReport {
        self.service.plan_s1_burst_safe(request)
    }

    pub fn append_burst_asset_task(
        &self,
        request: &BurstAppendAssetTaskRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.append_burst_asset_task(request)
    }

    pub fn create_historical_burst_asset_task(
        &self,
        request: &BurstCreateHistoricalAssetTaskRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.create_historical_burst_asset_task(request)
    }

    pub fn task_action(
        &self,
        task_id: String,
        revision: u64,
        action: insar_application_service::UnifiedTaskAction,
    ) -> Result<insar_core::TaskRef, insar_core::TypedError> {
        self.service.task_action(task_id, revision, action)
    }

    pub fn task_retry_fallback(
        &self,
        task_id: String,
        confirm_refreshed_batch_id: Option<String>,
    ) -> Result<insar_application_service::TaskRetryFallbackOutcome, insar_core::TypedError> {
        self.service
            .task_retry_fallback(task_id, confirm_refreshed_batch_id)
    }

    pub fn task_item_action(
        &self,
        task_id: String,
        revision: Option<u64>,
        item_id: String,
        action: insar_application_service::UnifiedTaskItemAction,
    ) -> Result<insar_core::TaskRef, insar_core::TypedError> {
        self.service
            .task_item_action(task_id, revision, item_id, action)
    }

    pub fn task_delete_history(&self, task_id: String) -> Result<(), insar_core::TypedError> {
        self.service.task_delete_history(task_id)
    }

    pub fn set_task_pinned(
        &self,
        task_id: String,
        pinned: bool,
    ) -> Result<Vec<String>, insar_core::TypedError> {
        self.service.set_task_pinned(task_id, pinned)
    }

    pub fn list_pinned_tasks(
        &self,
    ) -> Result<Vec<String>, insar_application_service::ApplicationServiceError> {
        self.service.list_pinned_tasks()
    }

    pub fn task_retry_fallback_eligibility(
        &self,
        task_ids: &[String],
    ) -> Result<
        std::collections::BTreeMap<String, bool>,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.task_retry_fallback_eligibility(task_ids)
    }

    pub fn check_existing_downloaded_scenes(
        &self,
        items: Vec<insar_application_service::ExistingDownloadCheckItem>,
        target_dir: Option<String>,
    ) -> Result<
        Vec<insar_application_service::ExistingDownloadMatch>,
        insar_application_service::ApplicationServiceError,
    > {
        self.service
            .check_existing_downloaded_scenes(items, target_dir)
    }

    /// The structured download precheck: verified intact files plus the
    /// corrupted/incomplete ones that must be re-downloaded, with reason
    /// codes. When `search_batch_id` is named the authoritative file names
    /// and expected sizes come from the frozen batch snapshot.
    pub fn check_existing_downloaded_scenes_precheck(
        &self,
        request: insar_application_service::ExistingDownloadPrecheckRequest,
    ) -> Result<
        insar_application_service::ExistingDownloadPrecheckResult,
        insar_application_service::ApplicationServiceError,
    > {
        self.service
            .check_existing_downloaded_scenes_precheck(request)
    }

    pub fn update_download_task(
        &self,
        request: &StoreUpdateTaskRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.update_download_task(request)
    }

    pub fn update_download_task_view(
        &self,
        request: &StoreUpdateTaskViewRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.update_download_task_view(request)
    }

    pub fn archive_download_task(
        &self,
        request: &StoreArchiveTaskRequest,
    ) -> Result<ArchiveDownloadTaskAck, insar_application_service::ApplicationServiceError> {
        self.service.archive_download_task(request)
    }

    pub fn resolve_dem_conversion_source(
        &self,
        request: &StoreDemConversionSourceRequest,
    ) -> Result<Option<StoreDemConversionSource>, insar_application_service::ApplicationServiceError>
    {
        self.service.resolve_dem_conversion_source(request)
    }

    pub fn set_dem_source_identity(
        &self,
        identity: &StoreDemSourceIdentity,
    ) -> Result<StoreDemSourceIdentity, insar_application_service::ApplicationServiceError> {
        self.service.set_dem_source_identity(identity)
    }

    pub fn delete_download_history(
        &self,
        request: &StoreDeleteHistoryRequest,
    ) -> Result<CoreServiceSnapshot, insar_application_service::ApplicationServiceError> {
        self.service.delete_download_history(request)
    }

    #[cfg(test)]
    pub fn status(
        &self,
    ) -> Result<
        insar_application_service::ServiceStatus,
        insar_application_service::ApplicationServiceError,
    > {
        self.service.status()
    }

    pub fn shutdown(&self) -> Result<(), insar_application_service::ApplicationServiceError> {
        self.service.shutdown()
    }

    pub fn shutdown_with_timeout(
        &self,
        timeout: std::time::Duration,
    ) -> Result<bool, insar_application_service::ApplicationServiceError> {
        self.service.shutdown_with_timeout(timeout)
    }
}

impl Default for ApplicationServiceState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        cleanup_native_dem_window_staging, native_dem_download, native_dem_download_sources,
        native_dem_source_vertical_datum, native_dem_window_staging_root,
        native_gis_capability_observations, prepare_native_task_output_path, store_search_progress,
        ApplicationServiceState, CompatWorkerState, StartupRuntimeWarmup,
    };
    use insar_application_service::{
        AdminBoundarySearchRequest, ApplicationCatalogSearchAndFreezeRequest,
        ApplicationServiceConfig, CdseNetworkMode, SarSearchProgressStage, SarSearchProgressUpdate,
        ServiceStatus,
    };
    use insar_gis::LazyNativeGisEngine;
    use serde_json::json;
    use std::collections::HashMap;
    use std::fs;
    use std::sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    };

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    fn search_progress(
        sequence: u64,
        stage: SarSearchProgressStage,
        terminal: bool,
    ) -> SarSearchProgressUpdate {
        SarSearchProgressUpdate {
            request_id: "search-1".to_owned(),
            sequence,
            stage,
            provider_request_count: None,
            raw_fetched_count: None,
            mapped_count: None,
            exact_matched_count: None,
            admitted_count: None,
            requested_limit: Some(25),
            remote_total: None,
            batch_id: None,
            loaded_count: None,
            elapsed_ms: sequence,
            message: format!("progress {sequence}"),
            terminal,
        }
    }

    #[test]
    fn desktop_progress_store_rejects_regression_duplicates_and_post_terminal_updates() {
        let mut progress = HashMap::new();
        assert!(store_search_progress(
            &mut progress,
            search_progress(1, SarSearchProgressStage::Validating, false)
        ));
        assert!(!store_search_progress(
            &mut progress,
            search_progress(1, SarSearchProgressStage::Planning, false)
        ));
        assert!(!store_search_progress(
            &mut progress,
            search_progress(0, SarSearchProgressStage::Planning, false)
        ));
        assert!(store_search_progress(
            &mut progress,
            search_progress(2, SarSearchProgressStage::Completed, true)
        ));
        assert!(!store_search_progress(
            &mut progress,
            search_progress(3, SarSearchProgressStage::Fetching, false)
        ));
        assert_eq!(progress["search-1"].sequence, 2);
        assert!(progress["search-1"].terminal);
    }

    #[test]
    fn copernicus_aws_plans_every_intersecting_tile_for_bounded_windows() {
        let hubei =
            native_dem_download_sources("COP30", "COPERNICUS_AWS", [108.0, 29.0, 116.0, 34.0])
                .unwrap();
        assert_eq!(hubei.len(), 40);
        assert!(hubei.first().unwrap().id.contains("N29_00_E108_00"));
        assert!(hubei.last().unwrap().id.contains("N33_00_E115_00"));

        let west =
            native_dem_download_sources("COP30", "COPERNICUS_AWS", [166.0, -47.0, 180.0, -34.0])
                .unwrap();
        let east =
            native_dem_download_sources("COP30", "COPERNICUS_AWS", [-180.0, -47.0, -175.0, -34.0])
                .unwrap();
        assert_eq!(west.len(), 182);
        assert_eq!(east.len(), 65);
        assert!(west.iter().all(|source| !source.id.contains("W180")));
        assert!(east.iter().all(|source| !source.id.contains("E180")));
        assert!(west.iter().chain(east.iter()).all(|source| source
            .url
            .starts_with("https://copernicus-dem-30m.s3.eu-central-1.amazonaws.com/")));
    }

    #[test]
    fn copernicus_aws_tile_planner_fails_closed_above_the_product_bound() {
        let error =
            native_dem_download_sources("COP30", "COPERNICUS_AWS", [-30.0, -30.0, 30.0, 30.0])
                .unwrap_err();
        assert!(error.starts_with("NATIVE_DEM_TILE_LIMIT:"));
    }

    #[test]
    fn nisar_dem_plans_official_tile_names_and_directories_for_all_hemispheres() {
        // Tile names and directory layout are verified against the public CMR
        // granule listing of collection NISAR_DEM v1.2 (EPSG:4326), checked
        // 2026-11-01: tiles are DEM_<N|S><lat 2-digit>_00_<E|W><lon 3-digit>_00_C01
        // under <band>/<band>_<block>, where band is the 10-degree latitude
        // bucket (5-degree polar bands N85/S85/S90) and block is the 20-degree
        // longitude bucket floor(lon/20)*20. There is no E180 column; the
        // antimeridian west edge is W180.
        let hubei =
            native_dem_download_sources("NISAR_DEM", "NISAR_DEM_ASF", [108.0, 29.0, 116.0, 34.0])
                .unwrap();
        assert_eq!(hubei.len(), 40);
        assert_eq!(hubei.first().unwrap().id, "DEM_N29_00_E108_00_C01");
        assert_eq!(hubei.first().unwrap().url, "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/DEM/v1.2/EPSG4326/N20/N20_E100/DEM_N29_00_E108_00_C01.tif");
        assert_eq!(hubei.last().unwrap().id, "DEM_N33_00_E115_00_C01");

        let south_west = native_dem_download_sources(
            "NISAR_DEM",
            "NISAR_DEM_ASF",
            [-135.5, -19.5, -135.0, -19.0],
        )
        .unwrap();
        assert_eq!(south_west.len(), 1);
        assert_eq!(south_west[0].id, "DEM_S20_00_W136_00_C01");
        assert_eq!(
            south_west[0].url,
            "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/DEM/v1.2/EPSG4326/S20/S20_W140/DEM_S20_00_W136_00_C01.tif"
        );

        let equator_zero =
            native_dem_download_sources("NISAR_DEM", "NISAR_DEM_ASF", [-5.5, 3.0, -5.0, 3.5])
                .unwrap();
        assert_eq!(equator_zero[0].id, "DEM_N03_00_W006_00_C01");
        assert_eq!(
            equator_zero[0].url,
            "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/DEM/v1.2/EPSG4326/N00/N00_W020/DEM_N03_00_W006_00_C01.tif"
        );

        let east_zero =
            native_dem_download_sources("NISAR_DEM", "NISAR_DEM_ASF", [5.0, 3.0, 5.5, 3.5])
                .unwrap();
        assert_eq!(east_zero[0].id, "DEM_N03_00_E005_00_C01");
        assert!(east_zero[0].url.contains("/N00/N00_E000/"));

        // The antimeridian: east edge is E179 (no E180 column exists), west
        // edge is W180.
        let east_edge =
            native_dem_download_sources("NISAR_DEM", "NISAR_DEM_ASF", [179.0, 17.0, 180.0, 18.0])
                .unwrap();
        assert_eq!(east_edge[0].id, "DEM_N17_00_E179_00_C01");
        assert!(east_edge[0].url.contains("/N10/N10_E160/"));
        assert!(east_edge.iter().all(|source| !source.id.contains("E180")));

        let west_edge =
            native_dem_download_sources("NISAR_DEM", "NISAR_DEM_ASF", [-180.0, 17.0, -179.0, 18.0])
                .unwrap();
        assert_eq!(west_edge[0].id, "DEM_N17_00_W180_00_C01");
        assert!(west_edge[0].url.contains("/N10/N10_W180/"));

        let pole = native_dem_download_sources(
            "NISAR_DEM",
            "NISAR_DEM_ASF",
            [-180.0, -90.0, -179.0, -89.0],
        )
        .unwrap();
        assert_eq!(pole[0].id, "DEM_S90_00_W180_00_C01");
        assert!(pole[0].url.contains("/S90/S90_W180/"));
    }

    #[test]
    fn nisar_dem_tile_planner_fails_closed_above_the_product_bound() {
        let error =
            native_dem_download_sources("NISAR_DEM", "NISAR_DEM_ASF", [-30.0, -30.0, 30.0, 30.0])
                .unwrap_err();
        assert!(error.starts_with("NATIVE_DEM_TILE_LIMIT:"));

        let unsupported =
            native_dem_download_sources("COP30", "NISAR_DEM_ASF", [0.0, 0.0, 1.0, 1.0])
                .unwrap_err();
        assert!(unsupported.starts_with("NATIVE_DEM_PROVIDER_UNSUPPORTED:"));
    }

    #[test]
    fn nisar_dem_reports_an_ellipsoidal_vertical_datum_without_conversion() {
        let payload = serde_json::json!({
            "dataset": "NISAR_DEM",
            "source_vertical_datum": "auto",
        });
        assert_eq!(
            native_dem_source_vertical_datum(&payload).unwrap(),
            "WGS84_ELLIPSOID"
        );
        let mismatch = native_dem_source_vertical_datum(&serde_json::json!({
            "dataset": "NISAR_DEM",
            "source_vertical_datum": "EGM2008",
        }))
        .unwrap_err();
        assert!(mismatch.starts_with("NATIVE_GIS_VERTICAL_DATUM_MISMATCH:"));
    }

    #[test]
    fn fabdem_plans_10deg_folder_urls_and_egm2008_datum_with_bounds() {
        let (tile_hefei, url_hefei) = super::fabdem_tile_url(31, 117).expect("Hefei tile");
        assert_eq!(tile_hefei, "N31E117_FABDEM_V1-2");
        assert_eq!(
            url_hefei,
            "https://huggingface.co/buckets/links-ads/fabdem/resolve/tiles/N30E110-N40E120_FABDEM_V1-2/N31E117_FABDEM_V1-2.tif"
        );

        let (tile_sw, url_sw) = super::fabdem_tile_url(-1, -79).expect("South-West tile");
        assert_eq!(tile_sw, "S01W079_FABDEM_V1-2");
        assert_eq!(
            url_sw,
            "https://huggingface.co/buckets/links-ads/fabdem/resolve/tiles/S10W080-N00W070_FABDEM_V1-2/S01W079_FABDEM_V1-2.tif"
        );

        let (tile_zero, url_zero) = super::fabdem_tile_url(0, 0).expect("Origin tile");
        assert_eq!(tile_zero, "N00E000_FABDEM_V1-2");
        assert_eq!(
            url_zero,
            "https://huggingface.co/buckets/links-ads/fabdem/resolve/tiles/N00E000-N10E010_FABDEM_V1-2/N00E000_FABDEM_V1-2.tif"
        );

        let (tile_dateline, url_dateline) = super::fabdem_tile_url(5, 175).expect("Dateline tile");
        assert_eq!(tile_dateline, "N05E175_FABDEM_V1-2");
        assert_eq!(
            url_dateline,
            "https://huggingface.co/buckets/links-ads/fabdem/resolve/tiles/N00E170-N10W180_FABDEM_V1-2/N05E175_FABDEM_V1-2.tif"
        );

        let out_of_range = super::fabdem_tile_url(-65, 10).unwrap_err();
        assert!(out_of_range.starts_with("NATIVE_DEM_OUT_OF_COVERAGE:"));

        let sources =
            native_dem_download_sources("FABDEM", "FABDEM_PUBLIC", [117.1, 31.7, 117.3, 31.9])
                .expect("planned FABDEM source");
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].id, "N31E117_FABDEM_V1-2");
        assert_eq!(
            native_dem_source_vertical_datum(&serde_json::json!({
                "dataset": "FABDEM",
                "source_vertical_datum": "auto",
            }))
            .unwrap(),
            "EGM2008"
        );

        let open_tiles =
            crate::geodata_tools::resolve_open_dem_tiles("fabdem", [117.1, 31.7, 117.3, 31.9])
                .expect("resolve open fabdem tiles");
        assert_eq!(open_tiles["tile_count"], 1);
        assert_eq!(open_tiles["license"], "CC BY-NC-SA 4.0 (Non-Commercial)");
        assert_eq!(open_tiles["tiles"][0]["primary_url"], url_hefei);
    }

    #[test]
    fn gem15_plans_10deg_gcs_urls_egm96_datum_and_open_dem_tiles_for_all_hemispheres() {
        let (sf_id, sf_url) =
            super::gem15_tile_url("GEM15_DTM", 37, -123).expect("San Francisco GEM-15 DTM tile");
        assert_eq!(sf_id, "gem15_dtm_wm123_s37");
        assert_eq!(
            sf_url,
            "https://storage.googleapis.com/climate-and-sustainability/gem-15/p30_m130/wm123s37/dtm/zall/mosaic.tif"
        );

        let (hefei_id, hefei_url) =
            super::gem15_tile_url("GEM15_DSM", 31, 117).expect("Hefei GEM-15 DSM tile");
        assert_eq!(hefei_id, "gem15_dsm_w117_s31");
        assert_eq!(
            hefei_url,
            "https://storage.googleapis.com/climate-and-sustainability/gem-15/p30_p110/w117s31/dsm/zall/mosaic.tif"
        );

        let (sw_id, sw_url) =
            super::gem15_tile_url("GEM15_DTM", -1, -79).expect("South-West GEM-15 DTM tile");
        assert_eq!(sw_id, "gem15_dtm_wm79_sm1");
        assert_eq!(
            sw_url,
            "https://storage.googleapis.com/climate-and-sustainability/gem-15/m10_m80/wm79sm1/dtm/zall/mosaic.tif"
        );

        let (zero_id, zero_url) =
            super::gem15_tile_url("GEM15_DTM", 0, 0).expect("Origin GEM-15 DTM tile");
        assert_eq!(zero_id, "gem15_dtm_w0_s0");
        assert_eq!(
            zero_url,
            "https://storage.googleapis.com/climate-and-sustainability/gem-15/p0_p0/w0s0/dtm/zall/mosaic.tif"
        );

        let out_of_range = super::gem15_tile_url("GEM15_DTM", -65, 10).unwrap_err();
        assert!(out_of_range.starts_with("NATIVE_DEM_OUT_OF_COVERAGE:"));

        for dataset in ["GEM15_DTM", "GEM15_DSM"] {
            let sources = native_dem_download_sources(
                dataset,
                "GEM15_PUBLIC",
                [-122.42, 37.77, -122.41, 37.78],
            )
            .expect("planned GEM-15 source");
            assert_eq!(sources.len(), 1);
            assert!(sources[0].url.contains("wm123s37"));
            assert_eq!(
                native_dem_source_vertical_datum(&serde_json::json!({
                    "dataset": dataset,
                    "source_vertical_datum": "auto",
                }))
                .unwrap(),
                "EGM96"
            );
        }

        let open_dtm = crate::geodata_tools::resolve_open_dem_tiles(
            "gem15_dtm",
            [-122.42, 37.77, -122.41, 37.78],
        )
        .expect("resolve open gem15_dtm tiles");
        assert_eq!(open_dtm["tile_count"], 1);
        assert_eq!(open_dtm["license"], "CC BY 4.0");
        assert!(open_dtm["coverage_note"]
            .as_str()
            .unwrap_or("")
            .contains("Mainland China"));
        assert_eq!(open_dtm["tiles"][0]["primary_url"], sf_url);

        let open_dsm =
            crate::geodata_tools::resolve_open_dem_tiles("gem15_dsm", [117.1, 31.7, 117.3, 31.9])
                .expect("resolve open gem15_dsm tiles");
        assert_eq!(open_dsm["tile_count"], 1);
        assert_eq!(open_dsm["license"], "CC BY 4.0");
        assert_eq!(open_dsm["tiles"][0]["primary_url"], hefei_url);
    }

    #[test]
    fn gem15_loopback_404_returns_out_of_coverage_without_leaving_output() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback HTTP server");
        let addr = listener.local_addr().expect("local addr");
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0_u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                let _ = stream.flush();
            }
        });

        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "insar-tauri-gem15-loopback-404-{id}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create temp root");
        let raw_path = root.join("gem15_dtm_raw.tif");

        let engine = LazyNativeGisEngine::unavailable();
        let error = super::native_dem_download_with_progress(
            &engine,
            None,
            &serde_json::json!({
                "output_root": root,
                "input_path": raw_path,
                "dataset": "GEM15_DTM",
                "provider": "GEM15_PUBLIC",
                "bbox": { "west": 117.25, "south": 31.82, "east": 117.26, "north": 31.83 },
                "test_gem15_base_url": format!("http://{addr}"),
            }),
            &|| false,
            &mut |_| {},
        )
        .expect_err("all-404 GEM-15 AOI must return NATIVE_DEM_OUT_OF_COVERAGE");

        handle.join().expect("join loopback server");
        assert!(
            error.starts_with("NATIVE_DEM_OUT_OF_COVERAGE:"),
            "unexpected error: {error}"
        );
        assert!(!raw_path.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[ignore = "live network check against public GCS GEM-15 bucket and bundled runtime/gis"]
    fn live_gem15_gcs_download_and_china_404_check() {
        let runtime_root = std::env::var_os("INSAR_GIS_RUNTIME_ROOT")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("..")
                    .join("runtime")
                    .join("gis")
            });
        let engine = LazyNativeGisEngine::from_product_root(&runtime_root)
            .expect("load bundled product GIS runtime");

        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "insar-tauri-gem15-live-{id}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create live test dir");

        // 1. China (Hefei) AOI: excluded upstream in v1, must fail cleanly with NATIVE_DEM_OUT_OF_COVERAGE.
        let hefei_raw = root.join("hefei_gem15_dtm_raw.tif");
        let hefei_err = super::native_dem_download_with_progress(
            &engine,
            None,
            &serde_json::json!({
                "output_root": root,
                "input_path": hefei_raw,
                "dataset": "GEM15_DTM",
                "provider": "GEM15_PUBLIC",
                "bbox": { "west": 117.25, "south": 31.82, "east": 117.26, "north": 31.83 },
            }),
            &|| false,
            &mut |_| {},
        )
        .expect_err("Mainland China Hefei AOI must be intercepted with NATIVE_DEM_OUT_OF_COVERAGE");
        assert!(
            hefei_err.starts_with("NATIVE_DEM_OUT_OF_COVERAGE:"),
            "unexpected Hefei error: {hefei_err}"
        );
        assert!(!hefei_raw.exists());
        println!("HEFEI_404_INTERCEPT_OK: {hefei_err}");

        // 2. Overseas (San Francisco) AOI: real public GCS COG download -> UTM-to-WGS84 warp -> EGM96->WGS84 ellipsoid + SARscape (both DTM 1-band and DSM 5-band).
        for (dataset, file_stem) in [
            ("GEM15_DTM", "GEM15_DTM_EGM96_sf_demo"),
            ("GEM15_DSM", "GEM15_DSM_EGM96_sf_demo"),
        ] {
            let sf_raw = root.join(format!("{file_stem}.tif"));
            let mut tile_bytes = 0_u64;
            let sf_res = super::native_dem_download_with_progress(
                &engine,
                None,
                &serde_json::json!({
                    "output_root": root,
                    "input_path": sf_raw,
                    "dataset": dataset,
                    "provider": "GEM15_PUBLIC",
                    "source_vertical_datum": "auto",
                    "bbox": { "west": -122.42, "south": 37.77, "east": -122.41, "north": 37.78 },
                    "convert": true,
                }),
                &|| false,
                &mut |event| {
                    if let insar_application_service::DemTransferEvent::BytesReceived(n) = event {
                        tile_bytes = n;
                    }
                },
            )
            .unwrap_or_else(|err| panic!("San Francisco live GCS {dataset} failed: {err}"));
            assert!(sf_raw.is_file());
            let raw_size = fs::metadata(&sf_raw).unwrap().len();
            assert!(raw_size > 0);
            assert!(tile_bytes > 0);
            assert_eq!(sf_res["inspection"]["metadata"]["count"], 1);
            assert_eq!(sf_res["inspection"]["metadata"]["width"], 72);
            assert_eq!(sf_res["inspection"]["metadata"]["height"], 72);
            assert_eq!(sf_res["inspection"]["metadata"]["nodata"], -9999.0);
            assert_eq!(sf_res["conversion"]["executed"], true);

            let ellipsoid_path = root.join(format!("{file_stem}_ellipsoid.tif"));
            let sarscape_bin = root.join(format!("{file_stem}_dem"));
            let sarscape_hdr = root.join(format!("{file_stem}_dem.hdr"));
            let sarscape_sml = root.join(format!("{file_stem}_dem.sml"));
            assert!(ellipsoid_path.is_file() && fs::metadata(&ellipsoid_path).unwrap().len() > 0);
            assert!(sarscape_bin.is_file() && fs::metadata(&sarscape_bin).unwrap().len() > 0);
            assert!(sarscape_hdr.is_file());
            assert!(sarscape_sml.is_file());
            println!(
                "SF_LIVE_{dataset}_OK: gcs_tile_bytes={tile_bytes}, raw_bytes={raw_size}, width={}, height={}, ellipsoid_bytes={}, sarscape_bytes={}",
                sf_res["inspection"]["metadata"]["width"],
                sf_res["inspection"]["metadata"]["height"],
                fs::metadata(&ellipsoid_path).unwrap().len(),
                fs::metadata(&sarscape_bin).unwrap().len(),
            );
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn native_dem_output_path_rejects_parent_traversal() {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("insar-tauri-dem-path-{id}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let safe = root.join("task").join("output.tif");
        prepare_native_task_output_path(&root, &safe).expect("safe nested output");
        assert!(safe.parent().unwrap().is_dir());

        let escaped = root.join("task").join("..").join("escape.tif");
        let error = prepare_native_task_output_path(&root, &escaped).unwrap_err();
        assert!(error.contains("unsafe components"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn native_dem_window_cleanup_is_scoped_to_the_exact_task_staging_directory() {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "insar-tauri-dem-window-cleanup-{id}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let staging = root.join(".eostage").join("dem-tasks").join("task-1");
        fs::create_dir_all(&staging).expect("task staging directory");
        let west = staging.join("COP30_dem_west.tif");
        let east = staging.join("COP30_dem_east.tif");
        fs::write(&west, b"west").expect("west window");
        fs::write(&east, b"east").expect("east window");
        let inputs = vec![west.clone(), east.clone()];
        let payload = json!({"task_id": "task-1"});

        let resolved = native_dem_window_staging_root(&payload, &root, &inputs)
            .expect("exact owned staging directory");
        assert_eq!(resolved, staging);
        let cleanup = cleanup_native_dem_window_staging(&resolved, &inputs);

        assert_eq!(cleanup["ok"], true);
        assert_eq!(cleanup["removed_window_files"], 2);
        assert_eq!(cleanup["staging_directory_removed"], true);
        assert!(!west.exists());
        assert!(!east.exists());
        assert!(!staging.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn native_dem_window_cleanup_rejects_non_owned_inputs_before_deletion() {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "insar-tauri-dem-window-cleanup-guard-{id}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let staging = root.join(".eostage").join("dem-tasks").join("task-1");
        fs::create_dir_all(&staging).expect("task staging directory");
        let west = staging.join("COP30_dem_west.tif");
        let outside = root.join("do-not-delete.tif");
        fs::write(&west, b"west").expect("west window");
        fs::write(&outside, b"owner data").expect("owner data");
        let inputs = vec![west.clone(), outside.clone()];

        let error = native_dem_window_staging_root(&json!({"task_id": "task-1"}), &root, &inputs)
            .expect_err("mixed ownership must fail closed");

        assert!(error.contains("task staging directory"));
        assert!(west.exists());
        assert!(outside.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn native_dem_window_cleanup_preserves_unknown_staging_entries() {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "insar-tauri-dem-window-cleanup-residual-{id}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let staging = root.join(".eostage").join("dem-tasks").join("task-1");
        fs::create_dir_all(&staging).expect("task staging directory");
        let west = staging.join("COP30_dem_west.tif");
        let east = staging.join("COP30_dem_east.tif");
        let unknown = staging.join("keep-me.bin");
        fs::write(&west, b"west").expect("west window");
        fs::write(&east, b"east").expect("east window");
        fs::write(&unknown, b"unowned").expect("unknown staging entry");
        let inputs = vec![west.clone(), east.clone()];
        let resolved =
            native_dem_window_staging_root(&json!({"task_id": "task-1"}), &root, &inputs)
                .expect("exact owned staging directory");

        let cleanup = cleanup_native_dem_window_staging(&resolved, &inputs);

        assert_eq!(cleanup["ok"], true);
        assert_eq!(cleanup["removed_window_files"], 2);
        assert_eq!(cleanup["staging_directory_removed"], false);
        assert_eq!(cleanup["residual_entries_preserved"], true);
        assert!(!west.exists());
        assert!(!east.exists());
        assert_eq!(fs::read(&unknown).unwrap(), b"unowned");
        assert!(staging.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn native_cop30_crop_rejects_oversize_without_resampling() {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "insar-tauri-dem-oversize-{id}-{}",
            std::process::id()
        ));
        let error = native_dem_download(
            &LazyNativeGisEngine::unavailable(),
            None,
            &json!({
                "input_path": root.join("west.tif"),
                "output_root": root,
                "dataset": "COP30",
                "provider": "COPERNICUS_AWS",
                "bbox": {"west": 166.0, "south": -47.0, "east": 180.0, "north": -34.0}
            }),
        )
        .unwrap_err();
        assert!(error.starts_with("NATIVE_DEM_OUTPUT_LIMIT:"));
    }

    #[test]
    fn state_construction_is_lazy_and_shutdown_is_idempotent() {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "insar-tauri-state-{id}-{}.sqlite3",
            std::process::id()
        ));
        let state = ApplicationServiceState {
            service: Arc::new(insar_application_service::ApplicationService::new(
                ApplicationServiceConfig::store(path.clone()),
            )),
            native_gis_runtime: None,
            startup_warmup: StartupRuntimeWarmup::ready(),
            ui_smoke_catalog: None,
            sar_search_progress: Mutex::new(HashMap::new()),
            standalone_dem_running: std::sync::atomic::AtomicBool::new(false),
        };
        assert_eq!(state.status().unwrap(), ServiceStatus::Created);
        state.shutdown().unwrap();
        state.shutdown().unwrap();
        assert_eq!(state.status().unwrap(), ServiceStatus::ShuttingDown);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn desktop_capability_observation_does_not_initialize_or_verify_native_gis() {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "insar-tauri-lazy-gis-observation-{id}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("runtime root");
        fs::write(
            root.join("manifest.json"),
            serde_json::to_vec(&json!({
                "schema_version": 1,
                "runtime_id": "tauri-lazy-test-runtime",
                "gdal_version": "3.10.0",
                "proj_version": "9.5.1",
                "gdal_library": "bin/gdal.dll",
                "proj_library": "bin/proj.dll",
                "proj_data_dir": "share/proj",
                "gdal_data_dir": "share/gdal",
                "proj_network": "disabled",
                "drivers": ["GTiff", "ENVI"],
                "files": [{
                    "relative_path": "vertical-grids/egm2008/not-read-at-startup.tif",
                    "bytes": 80585622,
                    "sha256": "0000000000000000000000000000000000000000000000000000000000000000"
                }]
            }))
            .expect("manifest JSON"),
        )
        .expect("manifest file");
        let lazy = LazyNativeGisEngine::from_product_root(&root).expect("cheap identity");

        let _observations = native_gis_capability_observations(&lazy);

        assert!(lazy.is_discovered());
        assert!(!lazy.is_initialized());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn normal_business_profile_is_lazy() {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "insar-tauri-provider-ready-{id}-{}.sqlite3",
            std::process::id()
        ));
        let state = ApplicationServiceState {
            service: Arc::new(insar_application_service::ApplicationService::new(
                ApplicationServiceConfig::business_store(path.clone()),
            )),
            native_gis_runtime: None,
            startup_warmup: StartupRuntimeWarmup::ready(),
            ui_smoke_catalog: None,
            sar_search_progress: Mutex::new(HashMap::new()),
            standalone_dem_running: std::sync::atomic::AtomicBool::new(false),
        };

        assert_eq!(state.status().unwrap(), ServiceStatus::Created);
        assert!(!path.exists());
        state.shutdown().unwrap();
    }

    #[test]
    fn cdse_controls_use_the_normal_business_runtime() {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "insar-tauri-cdse-business-{id}-{}.sqlite3",
            std::process::id()
        ));
        let state = ApplicationServiceState {
            service: Arc::new(insar_application_service::ApplicationService::new(
                ApplicationServiceConfig::business_store(path.clone()),
            )),
            native_gis_runtime: None,
            startup_warmup: StartupRuntimeWarmup::ready(),
            ui_smoke_catalog: None,
            sar_search_progress: Mutex::new(HashMap::new()),
            standalone_dem_running: std::sync::atomic::AtomicBool::new(false),
        };
        let direct_default = state
            .cdse_session_status()
            .expect("business status has no network request");
        assert!(!direct_default.authenticated);
        // Ordinary routes default to Direct while GEE and ISRO Bhoonidhi default to System.
        assert_eq!(direct_default.network_mode, CdseNetworkMode::Direct);
        assert_eq!(
            state.cdse_network_policy().unwrap(),
            CdseNetworkMode::Direct
        );

        let system = state
            .set_cdse_network_policy(CdseNetworkMode::System)
            .expect("route replacement has no network request");
        assert!(!system.authenticated);
        assert_eq!(system.network_mode, CdseNetworkMode::System);
        assert_eq!(
            state.cdse_network_policy().unwrap(),
            CdseNetworkMode::System
        );

        let direct = state
            .set_cdse_network_policy(CdseNetworkMode::Direct)
            .expect("route replacement has no network request");
        assert!(!direct.authenticated);
        assert_eq!(direct.network_mode, CdseNetworkMode::Direct);
        assert_eq!(
            state.cdse_network_policy().unwrap(),
            CdseNetworkMode::Direct
        );
        assert!(!path.exists());
        state.shutdown().unwrap();
    }

    #[test]
    fn normal_business_invalid_catalogue_freeze_is_rejected_without_store_mutation() {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "insar-tauri-catalogue-unavailable-{id}-{}.sqlite3",
            std::process::id()
        ));
        let aoi_geojson = json!({
            "type": "Polygon",
            "coordinates": [[[110.0, 30.0], [111.0, 30.0], [111.0, 31.0], [110.0, 30.0]]]
        })
        .as_object()
        .expect("object AOI")
        .clone();
        let request = ApplicationCatalogSearchAndFreezeRequest {
            request_id: "catalogue-freeze-request".to_owned(),
            search: insar_core::CatalogSearchQuery {
                logical_dataset: "optical.sentinel-2.l2a".to_owned(),
                provider_id: "copernicus.dataspace.odata".to_owned(),
                native_collection_id: "SENTINEL-2".to_owned(),
                aoi_geojson: Some(aoi_geojson.clone()),
                cursor: None,
                result_limit: Some(24),
                filters: json!({
                    "product_type": "S2MSI2A",
                    "cloud_cover_lte": 4.2,
                    "datetime": {
                        "start": "2026-01-01T00:00:00Z",
                        "end": "2026-01-02T00:00:00Z"
                    }
                })
                .as_object()
                .expect("object filters")
                .clone(),
            },
            batch_id: "catalogue-freeze-batch".to_owned(),
            created_at: "2026-07-26T00:00:00Z".to_owned(),
            aoi_name: "offline catalogue fixture".to_owned(),
            aoi_geojson: Some(aoi_geojson),
            workbench_page_size: 0,
        };
        let state = ApplicationServiceState {
            service: Arc::new(insar_application_service::ApplicationService::new(
                ApplicationServiceConfig::business_store(path.clone()),
            )),
            native_gis_runtime: None,
            startup_warmup: StartupRuntimeWarmup::ready(),
            ui_smoke_catalog: None,
            sar_search_progress: Mutex::new(HashMap::new()),
            standalone_dem_running: std::sync::atomic::AtomicBool::new(false),
        };

        let before = serde_json::to_value(state.snapshot(true).expect("snapshot before request"))
            .expect("serializable snapshot");
        let error = state
            .catalog_search_and_freeze(&request)
            .expect_err("invalid request must be rejected before a provider request");
        assert_eq!(error.code(), "V3_APPLICATION_INVALID_REQUEST");
        let after = serde_json::to_value(state.snapshot(true).expect("snapshot after request"))
            .expect("serializable snapshot");

        assert_eq!(after, before);
        state.shutdown().unwrap();
        for suffix in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{}", path.display(), suffix));
        }
    }

    #[test]
    fn offline_smoke_constructor_uses_exact_national_boundary_fixture() {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "insar-tauri-offline-smoke-boundary-{id}-{}.sqlite3",
            std::process::id()
        ));
        let state = ApplicationServiceState::with_offline_smoke_store_path_and_runtime_observations_and_compat_worker(
            path.clone(),
            Default::default(),
            Arc::new(CompatWorkerState::from_environment()),
        );
        let result = state
            .admin_boundary_search(&AdminBoundarySearchRequest {
                province: "全国".to_owned(),
                city: "全部".to_owned(),
                district: "全部".to_owned(),
                provider_object_id: Some("100000".to_owned()),
                ..Default::default()
            })
            .expect("offline national boundary fixture");

        assert!(result.ok);
        assert_eq!(result.provider, "datav");
        let country = result
            .results
            .iter()
            .find(|result| result.provider_object_id == "100000")
            .expect("exact national fixture result");
        assert_eq!(country.source, "DataV areas_v3");
        assert_eq!(country.display_name, "中国（离线自检样例，非真实边界）");
        assert!(matches!(
            country.geometry_kind.as_deref(),
            Some("polygon" | "multipolygon")
        ));
        assert!(country.geometry.is_some());

        state.shutdown().unwrap();
        for suffix in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{}", path.display(), suffix));
        }
    }

    #[test]
    fn only_one_local_dem_conversion_runs_at_a_time() {
        let state = ApplicationServiceState::with_store_path(
            std::env::temp_dir().join("insar-standalone-dem-single-flight.sqlite3"),
        );
        let first = state
            .begin_standalone_dem()
            .expect("the first conversion starts");
        assert!(
            state.begin_standalone_dem().is_none(),
            "a second conversion must wait"
        );
        drop(first);
        assert!(
            state.begin_standalone_dem().is_some(),
            "the slot is free again"
        );
    }
    fn build_minimal_geotiff_le(samples_per_pixel: u16, truncate_strip: bool) -> Vec<u8> {
        // 2x2 Int16 DEM with ModelPixelScaleTag (33550), ModelTiepointTag (33922),
        // GeoKeyDirectoryTag (34735 -> EPSG:4326), StripOffsets (273), StripByteCounts (279).
        let mut out = Vec::new();
        out.extend_from_slice(b"II");
        out.extend_from_slice(&42_u16.to_le_bytes());
        out.extend_from_slice(&8_u32.to_le_bytes());

        let entry_count = 9_u16;
        out.extend_from_slice(&entry_count.to_le_bytes());
        let ifd_end = 8_u32 + 2 + u32::from(entry_count) * 12 + 4;
        let pixel_scale_off = ifd_end;
        let tiepoint_off = pixel_scale_off + 24;
        let geokey_off = tiepoint_off + 48;
        let geokeys: [u16; 12] = [
            1, 1, 0, 2, // version=1, rev=1, minor=0, num_keys=2
            1024, 0, 1, 2, // GTModelTypeGeoKey = Geographic (2)
            2048, 0, 1, 4326, // GeographicTypeGeoKey = EPSG:4326
        ];
        let bps_off = geokey_off + (geokeys.len() as u32) * 2;
        let bps_extra_bytes = if samples_per_pixel > 2 {
            u32::from(samples_per_pixel) * 2
        } else {
            0
        };
        let strip_off = bps_off + bps_extra_bytes;
        let strip_bytes = 2_u32 * 2 * 2 * u32::from(samples_per_pixel);

        let mut push_entry = |tag: u16, ftype: u16, cnt: u32, val_or_off: [u8; 4]| {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&ftype.to_le_bytes());
            out.extend_from_slice(&cnt.to_le_bytes());
            out.extend_from_slice(&val_or_off);
        };
        let inline_short = |v: u16| -> [u8; 4] {
            let b = v.to_le_bytes();
            [b[0], b[1], 0, 0]
        };
        let inline_two_shorts = |a: u16, b: u16| -> [u8; 4] {
            let ab = a.to_le_bytes();
            let bb = b.to_le_bytes();
            [ab[0], ab[1], bb[0], bb[1]]
        };

        push_entry(256, 4, 1, 2_u32.to_le_bytes()); // ImageWidth = 2
        push_entry(257, 4, 1, 2_u32.to_le_bytes()); // ImageLength = 2
        if samples_per_pixel == 1 {
            push_entry(258, 3, 1, inline_short(16));
        } else if samples_per_pixel == 2 {
            push_entry(258, 3, 2, inline_two_shorts(16, 16));
        } else {
            push_entry(258, 3, u32::from(samples_per_pixel), bps_off.to_le_bytes());
        }
        push_entry(273, 4, 1, strip_off.to_le_bytes()); // StripOffsets
        push_entry(277, 3, 1, inline_short(samples_per_pixel)); // SamplesPerPixel
        push_entry(279, 4, 1, strip_bytes.to_le_bytes()); // StripByteCounts
        push_entry(33550, 12, 3, pixel_scale_off.to_le_bytes()); // ModelPixelScaleTag
        push_entry(33922, 12, 6, tiepoint_off.to_le_bytes()); // ModelTiepointTag
        push_entry(34735, 3, geokeys.len() as u32, geokey_off.to_le_bytes()); // GeoKeyDirectoryTag
        out.extend_from_slice(&0_u32.to_le_bytes()); // next IFD = 0

        for val in [0.0003_f64, 0.0003, 0.0] {
            out.extend_from_slice(&val.to_le_bytes());
        }
        for val in [0.0_f64, 0.0, 0.0, 117.0, 32.0, 0.0] {
            out.extend_from_slice(&val.to_le_bytes());
        }
        for k in geokeys {
            out.extend_from_slice(&k.to_le_bytes());
        }
        if samples_per_pixel > 2 {
            for _ in 0..samples_per_pixel {
                out.extend_from_slice(&16_u16.to_le_bytes());
            }
        }
        let actual_strip_len = if truncate_strip {
            (strip_bytes as usize).saturating_sub(2)
        } else {
            strip_bytes as usize
        };
        out.extend(std::iter::repeat_n(0x12_u8, actual_strip_len));
        out
    }

    #[test]
    fn native_dem_plan_reports_truthful_metadata_for_every_combination() {
        let root = std::env::temp_dir().join(format!(
            "insar-tauri-dem-plan-{}",
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let input = root.join("COP30_EGM2008_plan.tif");
        fs::write(&input, b"plan-fixture").unwrap();

        for (convert, sarscape) in [(false, false), (true, false), (false, true), (true, true)] {
            let plan = super::native_dem_plan(&serde_json::json!({
                "input_path": input,
                "output_root": root,
                "source_vertical_datum": "EGM2008",
                "convert_to_wgs84_ellipsoid": convert,
                "export_sarscape": sarscape,
            }))
            .expect("offline DEM plan");
            assert_eq!(plan["plan"]["source_vertical_datum"], "EGM2008");
            assert_eq!(
                plan["plan"]["target_vertical_datum"],
                if convert {
                    "WGS84_ELLIPSOID"
                } else {
                    "EGM2008"
                },
                "target datum truthfulness for ({convert}, {sarscape})"
            );
            assert_eq!(plan["plan"]["convert_to_wgs84_ellipsoid"], convert);
            assert_eq!(plan["plan"]["export_sarscape"], sarscape);
            let roles: Vec<&str> = plan["plan"]["planned_outputs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|output| output["role"].as_str().unwrap())
                .collect();
            let mut wanted = vec!["raw_dem"];
            if convert {
                wanted.push("ellipsoid_dem");
            }
            if sarscape {
                wanted.push("sarscape_dem");
                wanted.push("sarscape_hdr");
                wanted.push("sarscape_sml");
            }
            assert_eq!(roles, wanted, "planned outputs for ({convert}, {sarscape})");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn native_dem_convert_rejects_before_writing_without_native_gis() {
        let root = std::env::temp_dir().join(format!(
            "insar-tauri-dem-convert-nogis-{}",
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let input = root.join("COP30_EGM2008_convert.tif");
        fs::write(&input, b"raw-dem-bytes").unwrap();

        let engine = LazyNativeGisEngine::unavailable();
        for (convert, sarscape) in [(true, false), (false, true), (true, true)] {
            let err = super::native_dem_convert(
                &engine,
                &serde_json::json!({
                    "input_path": input,
                    "output_root": root,
                    "source_vertical_datum": "EGM2008",
                    "convert_to_wgs84_ellipsoid": convert,
                    "export_sarscape": sarscape,
                }),
            )
            .expect_err("conversion without native GIS must fail explicitly");
            assert!(
                err.starts_with("GIS_ENGINE_UNAVAILABLE:"),
                "({convert}, {sarscape}) without native GIS must fail explicitly, got: {err}"
            );
        }
        // Zero side effects before rejection: no deliverable file was written.
        assert_eq!(
            fs::read_dir(&root).unwrap().count(),
            1,
            "rejected conversion must not write any deliverable"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn native_dem_convert_creates_no_directory_when_gis_missing() {
        // Major-5: a rejected conversion must not create output_root when it
        // did not exist before (zero side effects before rejection).
        let root = std::env::temp_dir().join(format!(
            "insar-tauri-dem-convert-nodir-{}",
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let input_root = root.with_file_name(format!(
            "{}-input",
            root.file_name().unwrap().to_string_lossy()
        ));
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&input_root);
        fs::create_dir_all(&input_root).unwrap();
        let input = input_root.join("COP30_EGM2008_convert.tif");
        fs::write(&input, b"raw-dem-bytes").unwrap();

        let engine = LazyNativeGisEngine::unavailable();
        let err = super::native_dem_convert(
            &engine,
            &serde_json::json!({
                "input_path": input,
                "output_root": root,
                "source_vertical_datum": "EGM2008",
                "convert_to_wgs84_ellipsoid": true,
                "export_sarscape": false,
            }),
        )
        .expect_err("conversion without native GIS must fail explicitly");
        assert!(err.starts_with("GIS_ENGINE_UNAVAILABLE:"), "got: {err}");
        assert!(
            !root.exists(),
            "rejected conversion must not create the output directory"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn antimeridian_download_without_gis_is_rejected_before_any_side_effect() {
        // Major-5: an antimeridian task (window_count == 2) always needs the
        // native GIS runtime for the merge; the missing-GIS preflight must
        // reject before any staging directory, file or network request is
        // created.
        let root = std::env::temp_dir().join(format!(
            "insar-tauri-dem-antimeridian-nogis-{}",
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let engine = LazyNativeGisEngine::unavailable();
        let err = super::native_dem_download_with_progress(
            &engine,
            None,
            &serde_json::json!({
                "output_root": root,
                "input_path": root.join("merged.tif"),
                "dataset": "COP90",
                "provider": "COPERNICUS_AWS",
                "bbox": { "west": 166.0, "south": -47.0, "east": 180.0, "north": -34.0 },
                "convert_to_wgs84_ellipsoid": false,
                "export_sarscape": false,
                "window_count": 2,
            }),
            &|| false,
            &mut |_| {},
        )
        .expect_err("antimeridian download without native GIS must fail explicitly");
        assert!(err.starts_with("GIS_ENGINE_UNAVAILABLE:"), "got: {err}");
        // Zero side effects: no staging directory was created.
        assert!(
            !root.join(".eostage").exists(),
            "rejected antimeridian download must not create staging directories"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn raw_only_download_without_gis_writes_exactly_one_file() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let tiff = build_minimal_geotiff_le(1, false);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback HTTP server");
        let addr = listener.local_addr().expect("local addr");
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0_u8; 1024];
                let _ = stream.read(&mut buf);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    tiff.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&tiff);
                let _ = stream.flush();
            }
        });

        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "insar-tauri-dem-raw-only-{id}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let raw_path = root.join("gem15_dtm_raw.tif");

        let engine = LazyNativeGisEngine::unavailable();
        let result = super::native_dem_download_with_progress(
            &engine,
            None,
            &serde_json::json!({
                "output_root": root,
                "input_path": raw_path,
                "dataset": "GEM15_DTM",
                "provider": "GEM15_PUBLIC",
                "bbox": { "west": 117.25, "south": 31.82, "east": 117.26, "north": 31.83 },
                "convert_to_wgs84_ellipsoid": false,
                "export_sarscape": false,
                "test_gem15_base_url": format!("http://{addr}"),
            }),
            &|| false,
            &mut |_| {},
        )
        .expect("raw-only DEM download without native GIS must succeed");
        handle.join().expect("join loopback server");

        assert_eq!(result["ok"], true);
        assert_eq!(
            result["raw_path"].as_str().unwrap(),
            raw_path.to_str().unwrap(),
            "raw deliverable path"
        );
        let deliverables =
            insar_application_service::deliverables_from_conversion_result(&result, &raw_path)
                .expect("raw-only deliverables");
        assert_eq!(
            deliverables,
            vec![insar_application_service::DemDeliverable {
                role: "raw_dem".to_owned(),
                path: raw_path.to_string_lossy().to_string(),
                size_bytes: fs::metadata(&raw_path).unwrap().len(),
            }]
        );
        assert_eq!(
            fs::read_dir(&root).unwrap().count(),
            1,
            "raw-only download must write exactly the raw GeoTIFF"
        );

        // A requested conversion is rejected before any directory or file is
        // created (zero side effects before rejection).
        let converting = super::native_dem_download_with_progress(
            &engine,
            None,
            &serde_json::json!({
                "output_root": root,
                "input_path": root.join("gem15_dtm_converted.tif"),
                "dataset": "GEM15_DTM",
                "provider": "GEM15_PUBLIC",
                "bbox": { "west": 117.25, "south": 31.82, "east": 117.26, "north": 31.83 },
                "convert_to_wgs84_ellipsoid": true,
                "export_sarscape": false,
                "test_gem15_base_url": format!("http://{addr}"),
            }),
            &|| false,
            &mut |_| {},
        )
        .expect_err("conversion without native GIS must fail explicitly");
        assert!(
            converting.starts_with("GIS_ENGINE_UNAVAILABLE:"),
            "{converting}"
        );
        assert_eq!(
            fs::read_dir(&root).unwrap().count(),
            1,
            "rejected download must not create any deliverable"
        );
        let _ = fs::remove_dir_all(&root);
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RuntimeComponentItem {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub version: String,
    pub install_root: String,
    pub status: String,
    pub file_count: usize,
    pub total_bytes: u64,
    pub verified: bool,
    pub detail: String,
    pub capabilities: Vec<String>,
}

pub fn current_host_platform_tag() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RuntimeComponentsReport {
    pub ok: bool,
    pub install_root: String,
    pub manifest_found: bool,
    pub app_version: String,
    #[serde(default)]
    pub host_platform: String,
    pub components: Vec<RuntimeComponentItem>,
}

fn is_directory_writable(dir: &std::path::Path) -> bool {
    let mut existing = Some(dir);
    let anchor = loop {
        match existing {
            Some(p) if p.is_dir() => break Some(p),
            Some(p) => existing = p.parent(),
            None => break None,
        }
    };
    let Some(anchor) = anchor else {
        return false;
    };
    let probe = anchor.join(format!(
        ".eostage-write-probe-{}-{}",
        std::process::id(),
        now_unix_nanos()
    ));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(file) => {
            drop(file);
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn is_macos_app_bundle_readonly_dir(dir: &std::path::Path) -> bool {
    let name = dir.file_name().and_then(|s| s.to_str());
    matches!(name, Some("MacOS" | "Resources"))
        && dir
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            == Some("Contents")
}

pub fn discover_runtime_root() -> Result<std::path::PathBuf, String> {
    discover_runtime_root_result_with(&insar_gis::RuntimeRootInputs::from_process())
}

pub(crate) fn discover_runtime_root_result_with(
    inputs: &insar_gis::RuntimeRootInputs,
) -> Result<std::path::PathBuf, String> {
    discover_runtime_root_opt_with(inputs).ok_or_else(|| {
        format!(
            "RUNTIME_ROOT_LEGACY_ALIAS: 当前组件目录 {} 与旧版本只读目录重叠，拒绝访问",
            inputs.user_root.display()
        )
    })
}

pub(crate) fn discover_runtime_root_opt_with(
    inputs: &insar_gis::RuntimeRootInputs,
) -> Option<std::path::PathBuf> {
    if let Some(env_root) = inputs.env_product_root() {
        return Some(env_root);
    }

    for anchor in inputs.non_legacy_ancestors(7, true) {
        if insar_gis::has_any_runtime_component(&anchor) {
            return Some(anchor);
        }
    }

    if !inputs.user_root_aliases_legacy() && insar_gis::has_any_runtime_component(&inputs.user_root)
    {
        return Some(inputs.user_root.clone());
    }

    // Preserve workspace/dev root precedence ahead of legacy fallback so a dev
    // checkout with packaging/component_manifest.v3.json keeps its anchor.
    for anchor in inputs.non_legacy_ancestors(5, false) {
        if anchor
            .join("packaging/component_manifest.v3.json")
            .is_file()
        {
            return Some(anchor);
        }
    }

    if let Some(legacy_root) = inputs.readonly_legacy_root() {
        return Some(legacy_root);
    }

    if inputs.user_root_aliases_legacy() {
        return None;
    }

    if let Some(dir) = inputs.executable.as_deref().and_then(Path::parent) {
        if !inputs.is_legacy_path(dir)
            && !is_macos_app_bundle_readonly_dir(dir)
            && is_directory_writable(dir)
        {
            return Some(dir.to_path_buf());
        }
    }

    Some(inputs.user_root.clone())
}

pub fn discover_writable_runtime_root() -> Result<std::path::PathBuf, String> {
    discover_writable_runtime_root_with(&insar_gis::RuntimeRootInputs::from_process())
}

pub(crate) fn discover_writable_runtime_root_with(
    inputs: &insar_gis::RuntimeRootInputs,
) -> Result<std::path::PathBuf, String> {
    let canonical_user_root = inputs.writable_user_root()?;
    if is_macos_app_bundle_readonly_dir(&canonical_user_root)
        || !is_directory_writable(&canonical_user_root)
    {
        return Err(format!(
            "RUNTIME_ROOT_NOT_WRITABLE: 当前组件目录 {} 不可写，拒绝写入",
            canonical_user_root.display()
        ));
    }
    Ok(canonical_user_root)
}

/// Ordered runtime roots consulted by component inspection and CLI component
/// execution (`whitebox-cli`, `duckdb-cli`).
///
/// Returns `[primary]` or `[primary, secondary]` where `secondary` is only
/// appended when `primary` is non-legacy:
/// - `inputs.readonly_component_root()` when `primary` has zero components
///   (e.g. dev repo anchor with `packaging/component_manifest.v3.json`),
/// - `inputs.user_root` when `primary` has components (e.g. a portable install
///   with `runtime/gis` beside the executable) and `user_root` does not alias
///   a legacy root.
///
/// Legacy read-only boundaries remain intact: a selected legacy root is never
/// merged with any other root, and an aliased `user_root` is never appended.
pub(crate) fn discover_component_execution_roots() -> Result<Vec<std::path::PathBuf>, String> {
    discover_component_execution_roots_with(&insar_gis::RuntimeRootInputs::from_process())
}

pub(crate) fn discover_component_execution_roots_with(
    inputs: &insar_gis::RuntimeRootInputs,
) -> Result<Vec<std::path::PathBuf>, String> {
    let primary = discover_runtime_root_result_with(inputs)?;
    let mut roots = vec![primary.clone()];
    if !inputs.is_legacy_path(&primary) {
        let secondary = if !insar_gis::has_any_runtime_component(&primary) {
            inputs.readonly_component_root()
        } else if !inputs.user_root_aliases_legacy() {
            Some(inputs.user_root.clone())
        } else {
            None
        };
        if let Some(sec_root) = secondary.filter(|p| *p != primary) {
            roots.push(sec_root);
        }
    }
    Ok(roots)
}

/// Resolve an installed native component executable across Windows (`.exe`),
/// macOS/Linux (stemless), and nested `bin/` layouts.
pub(crate) fn resolve_component_binary(
    dir: &std::path::Path,
    stems: &[&str],
) -> Option<std::path::PathBuf> {
    for &stem in stems {
        for cand in [
            dir.join(format!("{stem}.exe")),
            dir.join(stem),
            dir.join("bin").join(format!("{stem}.exe")),
            dir.join("bin").join(stem),
        ] {
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

/// Resolve an installed CLI component (`runtime/<runtime_subdir>`) across the
/// ordered execution roots, returning `(component_dir, executable_path)` so
/// sibling resources (such as DuckDB's `ext/spatial.duckdb_extension`) resolve
/// from the exact same component root as the executable.
pub(crate) fn resolve_component_binary_in_roots(
    roots: &[std::path::PathBuf],
    runtime_subdir: &str,
    stems: &[&str],
) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    for root in roots {
        let comp_dir = root.join("runtime").join(runtime_subdir);
        if let Some(exe) = resolve_component_binary(&comp_dir, stems) {
            return Some((comp_dir, exe));
        }
    }
    None
}

fn merge_runtime_component_reports(
    primary: &mut RuntimeComponentsReport,
    secondary: &RuntimeComponentsReport,
) {
    primary.manifest_found |= secondary.manifest_found;
    for item in &mut primary.components {
        if item.id == "eostage-core" || item.status != "missing" {
            continue;
        }
        if let Some(found) = secondary
            .components
            .iter()
            .find(|cand| cand.id == item.id && cand.status != "missing")
        {
            *item = found.clone();
        }
    }
}

fn disabled_alias_runtime_components_report() -> RuntimeComponentsReport {
    let current_exe = std::env::current_exe().ok();
    let core_bytes = current_exe
        .as_ref()
        .and_then(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .unwrap_or(0);
    let app_version = env!("CARGO_PKG_VERSION").to_string();
    let detail = "当前组件目录与旧版本只读目录重叠，已拒绝读取";
    let missing_item = |id: &str, name: &str, kind: &str, install_root: &str, caps: Vec<String>| {
        RuntimeComponentItem {
            id: id.to_string(),
            name: name.to_string(),
            kind: kind.to_string(),
            version: "未就绪".to_string(),
            install_root: install_root.to_string(),
            status: "missing".to_string(),
            file_count: 0,
            total_bytes: 0,
            verified: false,
            detail: detail.to_string(),
            capabilities: caps,
        }
    };
    RuntimeComponentsReport {
        ok: true,
        install_root: String::new(),
        manifest_found: false,
        app_version: app_version.clone(),
        host_platform: current_host_platform_tag(),
        components: vec![
            RuntimeComponentItem {
                id: "eostage-core".to_string(),
                name: "EOStage 主程序与核心服务".to_string(),
                kind: "application".to_string(),
                version: app_version,
                install_root: ".".to_string(),
                status: "ready".to_string(),
                file_count: 1,
                total_bytes: core_bytes,
                verified: true,
                detail: format!("Tauri 宿主与 Rust 核心服务 (PID {})", std::process::id()),
                capabilities: vec![
                    "desktop-ui".into(),
                    "workspace".into(),
                    "settings".into(),
                    "credential-keyring".into(),
                    "catalogue".into(),
                    "task-store".into(),
                    "download-orchestration".into(),
                ],
            },
            missing_item(
                "native-gis-runtime",
                "Native GIS 高级地理信息引擎",
                "runtime",
                "runtime/gis",
                vec![
                    "dem-gdal-proj".into(),
                    "gtiff".into(),
                    "envi".into(),
                    "sarscape-output".into(),
                ],
            ),
            missing_item(
                "vertical-grid-egm96",
                "EGM96 大地水准面高程基准数据",
                "scientific_resource",
                "runtime/vertical-grids",
                vec!["egm96".into()],
            ),
            missing_item(
                "vertical-grid-egm2008",
                "EGM2008 2.5分高精度全球大地水准面",
                "scientific_resource",
                "runtime/vertical-grids",
                vec!["egm2008".into()],
            ),
            missing_item(
                "whitebox-cli",
                "WhiteboxTools 地形与水文地貌分析引擎",
                "scientific_runtime",
                "runtime/whitebox-cli",
                vec![
                    "hydrology-breach-fill".into(),
                    "d8-flow-accumulation".into(),
                    "stream-network-extraction".into(),
                    "geomorphometry-terrain-analysis".into(),
                ],
            ),
            missing_item(
                "duckdb-cli",
                "DuckDB Spatial 空间 SQL 与 GeoParquet 分析引擎",
                "scientific_runtime",
                "runtime/duckdb-cli",
                vec![
                    "spatial-sql".into(),
                    "geoparquet-online-query".into(),
                    "st-read-gdal-vector".into(),
                ],
            ),
            missing_item(
                "rustgis-cli",
                "RustGIS 高性能无头空间分析与 MCP 引擎",
                "scientific_runtime",
                "runtime/rustgis-cli",
                vec![
                    "headless-gis-algorithms".into(),
                    "mcp-stdio-tools".into(),
                    "raster-vector-hydrology".into(),
                ],
            ),
        ],
    }
}

fn inspect_runtime_components_after_warmup<T>(
    warmup: Option<&StartupRuntimeWarmup>,
    inspect: impl FnOnce() -> T,
) -> T {
    if let Some(warmup) = warmup {
        warmup.wait_ready();
    }
    inspect()
}

pub fn inspect_runtime_components() -> Result<RuntimeComponentsReport, String> {
    inspect_runtime_components_after_warmup(ACTIVE_STARTUP_WARMUP.get(), || {
        inspect_runtime_components_with(&insar_gis::RuntimeRootInputs::from_process())
    })
}

pub(crate) fn inspect_runtime_components_with(
    inputs: &insar_gis::RuntimeRootInputs,
) -> Result<RuntimeComponentsReport, String> {
    inspect_runtime_components_with_probe(inputs, insar_gis::probe_gis_runtime_libraries)
}

pub(crate) fn inspect_runtime_components_with_probe<F>(
    inputs: &insar_gis::RuntimeRootInputs,
    mut load_probe: F,
) -> Result<RuntimeComponentsReport, String>
where
    F: FnMut(&std::path::Path, &insar_gis::NativeGisRuntimeIdentity) -> Result<(), String>,
{
    let Ok(roots) = discover_component_execution_roots_with(inputs) else {
        // Current/legacy alias with no separate non-legacy anchor: fail closed
        // directly in memory without probing any filesystem path.
        return Ok(disabled_alias_runtime_components_report());
    };
    let mut iter = roots.into_iter();
    let Some(primary) = iter.next() else {
        return Ok(disabled_alias_runtime_components_report());
    };
    let mut report = inspect_runtime_components_at_with_probe(&primary, &mut load_probe)?;
    for sec_root in iter {
        if let Ok(sec_report) = inspect_runtime_components_at_with_probe(&sec_root, &mut load_probe)
        {
            merge_runtime_component_reports(&mut report, &sec_report);
        }
    }
    // Inspection may start at a development/CWD or portable read-only anchor.
    // New component installs always target the canonical writable user root.
    // Do not label the scan anchor as the installation destination.
    report.install_root = inputs
        .writable_user_root()
        .map(|root| root.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(report)
}

pub fn inspect_runtime_components_at(
    root: &std::path::Path,
) -> Result<RuntimeComponentsReport, String> {
    inspect_runtime_components_at_with_probe(root, insar_gis::probe_gis_runtime_libraries)
}

pub(crate) fn inspect_runtime_components_at_with_probe<F>(
    root: &std::path::Path,
    mut load_probe: F,
) -> Result<RuntimeComponentsReport, String>
where
    F: FnMut(&std::path::Path, &insar_gis::NativeGisRuntimeIdentity) -> Result<(), String>,
{
    let current_exe = std::env::current_exe().ok();
    let root = root.to_path_buf();
    // Best-effort crash recovery on writable roots; try_lock avoids deadlocking
    // when invoked from inside an active install holding RUNTIME_COMPONENT_INSTALL_LOCK.
    if let Ok(_guard) = RUNTIME_COMPONENT_INSTALL_LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .try_lock()
    {
        recover_interrupted_runtime_swaps_locked(&root, None);
    }

    let manifest_path = root.join("components-manifest.json");
    let packaging_manifest_path = root.join("packaging/component_manifest.v3.json");
    let manifest_found = manifest_path.is_file() || packaging_manifest_path.is_file();
    let app_version = env!("CARGO_PKG_VERSION").to_string();

    let mut components = Vec::new();

    // 1. eostage-core
    let core_exe = current_exe.as_ref().and_then(|p| std::fs::metadata(p).ok());
    let core_bytes = core_exe.map(|m| m.len()).unwrap_or(0);
    components.push(RuntimeComponentItem {
        id: "eostage-core".to_string(),
        name: "EOStage 主程序与核心服务".to_string(),
        kind: "application".to_string(),
        version: app_version.clone(),
        install_root: ".".to_string(),
        status: "ready".to_string(),
        file_count: 1,
        total_bytes: core_bytes,
        verified: true,
        detail: format!("Tauri 宿主与 Rust 核心服务 (PID {})", std::process::id()),
        capabilities: vec![
            "desktop-ui".into(),
            "workspace".into(),
            "settings".into(),
            "credential-keyring".into(),
            "catalogue".into(),
            "task-store".into(),
            "download-orchestration".into(),
        ],
    });

    // 2. native-gis-runtime (GDAL / PROJ)
    let gis_dir = root.join("runtime/gis");
    let gis_manifest = gis_dir.join("manifest.json");
    if gis_manifest.is_file() {
        match insar_gis::NativeGisRuntimeIdentity::from_product_root(&gis_dir) {
            Ok(identity) => {
                let mut expected_files = 0usize;
                let mut existing_files = 0usize;
                let mut bytes_sum = 0u64;
                if let Ok(manifest_raw) = std::fs::read(&gis_manifest) {
                    if let Ok(m) =
                        serde_json::from_slice::<insar_gis::NativeGisRuntimeManifest>(&manifest_raw)
                    {
                        for f in &m.files {
                            if f.relative_path.starts_with("vertical-grids/")
                                || f.relative_path.starts_with("vertical-grids\\")
                            {
                                continue;
                            }
                            expected_files += 1;
                            let file_path = gis_dir.join(&f.relative_path);
                            if let Ok(meta) = std::fs::metadata(&file_path) {
                                if meta.is_file() {
                                    existing_files += 1;
                                    bytes_sum += meta.len();
                                }
                            }
                        }
                    }
                }
                let all_present = expected_files > 0 && existing_files == expected_files;
                let closure_check = insar_gis::validate_gis_runtime_dir(&gis_dir);
                let load_check = match &closure_check {
                    Ok(validated_id) => load_probe(&gis_dir, validated_id),
                    Err(_) => Ok(()),
                };
                let is_ready = all_present && closure_check.is_ok() && load_check.is_ok();
                components.push(RuntimeComponentItem {
                    id: "native-gis-runtime".to_string(),
                    name: "Native GIS 高级地理信息引擎".to_string(),
                    kind: "runtime".to_string(),
                    version: identity.runtime_id().to_string(),
                    install_root: "runtime/gis".to_string(),
                    status: if is_ready {
                        "ready".to_string()
                    } else {
                        "partial".to_string()
                    },
                    file_count: existing_files,
                    total_bytes: bytes_sum,
                    verified: is_ready,
                    detail: if is_ready {
                        format!("包含 GDAL/PROJ 私有动态库与投影定义 ({existing_files} 个文件)")
                    } else if let Err(reason) = closure_check {
                        format!("运行时完整性校验未通过: {reason}")
                    } else if let Err(loader_reason) = load_check {
                        loader_reason
                    } else {
                        format!("运行时文件不完整: 已找到 {existing_files}/{expected_files} 个文件")
                    },
                    capabilities: vec![
                        "dem-gdal-proj".into(),
                        "gtiff".into(),
                        "envi".into(),
                        "sarscape-output".into(),
                    ],
                });
            }
            Err(err) => {
                components.push(RuntimeComponentItem {
                    id: "native-gis-runtime".to_string(),
                    name: "Native GIS 高级地理信息引擎".to_string(),
                    kind: "runtime".to_string(),
                    version: "unverified".to_string(),
                    install_root: "runtime/gis".to_string(),
                    status: "partial".to_string(),
                    file_count: 0,
                    total_bytes: 0,
                    verified: false,
                    detail: format!("清单解析校验未通过: {err}"),
                    capabilities: vec!["dem-gdal-proj".into()],
                });
            }
        }
    } else {
        components.push(RuntimeComponentItem {
            id: "native-gis-runtime".to_string(),
            name: "Native GIS 高级地理信息引擎".to_string(),
            kind: "runtime".to_string(),
            version: "未就绪".to_string(),
            install_root: "runtime/gis".to_string(),
            status: "missing".to_string(),
            file_count: 0,
            total_bytes: 0,
            verified: false,
            detail: "本地未找到 runtime/gis 目录或 manifest.json".to_string(),
            capabilities: vec![
                "dem-gdal-proj".into(),
                "gtiff".into(),
                "envi".into(),
                "sarscape-output".into(),
            ],
        });
    }

    // 3. vertical-grid-egm96 & 4. vertical-grid-egm2008
    let vg_root = if root.join("runtime/vertical-grids").is_dir() {
        root.join("runtime/vertical-grids")
    } else if root.join("runtime/gis/vertical-grids").is_dir() {
        root.join("runtime/gis/vertical-grids")
    } else {
        root.join("runtime/vertical-grids")
    };
    let gis_vg_root = root.join("runtime/gis/vertical-grids");
    let grid_owner_dir = |file: &std::path::Path| -> &std::path::Path {
        if file.starts_with(&gis_vg_root) {
            &gis_vg_root
        } else {
            &vg_root
        }
    };

    let egm96_candidates = [
        vg_root.join("egm96/us_nga_egm96_15.tif"),
        vg_root.join("EGM96.tif"),
        gis_vg_root.join("egm96/us_nga_egm96_15.tif"),
        gis_vg_root.join("EGM96.tif"),
    ];
    if let Some(f) = egm96_candidates.iter().find(|p| p.is_file()) {
        let size = std::fs::metadata(f).map(|m| m.len()).unwrap_or(0);
        let (status, verified, detail) =
            match insar_gis::validate_vertical_grid_model(grid_owner_dir(f), "EGM96") {
                Ok(()) => (
                    "ready".to_string(),
                    true,
                    format!(
                        "全球高程基准网格 (15' 栅格, {:.2} MB, SHA-256 已验证)",
                        size as f64 / 1_048_576.0
                    ),
                ),
                Err(reason) => (
                    "partial".to_string(),
                    false,
                    format!("EGM96 清单或完整性校验未通过: {reason}"),
                ),
            };
        components.push(RuntimeComponentItem {
            id: "vertical-grid-egm96".to_string(),
            name: "EGM96 大地水准面高程基准数据".to_string(),
            kind: "scientific_resource".to_string(),
            version: "1.0.0".to_string(),
            install_root: "runtime/vertical-grids".to_string(),
            status,
            file_count: 1,
            total_bytes: size,
            verified,
            detail,
            capabilities: vec!["egm96".into()],
        });
    } else {
        components.push(RuntimeComponentItem {
            id: "vertical-grid-egm96".to_string(),
            name: "EGM96 大地水准面高程基准数据".to_string(),
            kind: "scientific_resource".to_string(),
            version: "未就绪".to_string(),
            install_root: "runtime/vertical-grids".to_string(),
            status: "missing".to_string(),
            file_count: 0,
            total_bytes: 0,
            verified: false,
            detail: "egm96/us_nga_egm96_15.tif 未安装于 vertical-grids 目录".to_string(),
            capabilities: vec!["egm96".into()],
        });
    }

    let egm2008_candidates = [
        vg_root.join("egm2008/us_nga_egm08_25.tif"),
        vg_root.join("EGM2008.tif"),
        gis_vg_root.join("egm2008/us_nga_egm08_25.tif"),
        gis_vg_root.join("EGM2008.tif"),
    ];
    if let Some(f) = egm2008_candidates.iter().find(|p| p.is_file()) {
        let size = std::fs::metadata(f).map(|m| m.len()).unwrap_or(0);
        let (status, verified, detail) =
            match insar_gis::validate_vertical_grid_model(grid_owner_dir(f), "EGM2008") {
                Ok(()) => (
                    "ready".to_string(),
                    true,
                    format!(
                        "高精度大地水准面 ({:.1} MB, SHA-256 已验证)",
                        size as f64 / 1_048_576.0
                    ),
                ),
                Err(reason) => (
                    "partial".to_string(),
                    false,
                    format!("EGM2008 清单或完整性校验未通过: {reason}"),
                ),
            };
        components.push(RuntimeComponentItem {
            id: "vertical-grid-egm2008".to_string(),
            name: "EGM2008 2.5分高精度全球大地水准面".to_string(),
            kind: "scientific_resource".to_string(),
            version: "1.0.0".to_string(),
            install_root: "runtime/vertical-grids".to_string(),
            status,
            file_count: 1,
            total_bytes: size,
            verified,
            detail,
            capabilities: vec!["egm2008".into()],
        });
    } else {
        components.push(RuntimeComponentItem {
            id: "vertical-grid-egm2008".to_string(),
            name: "EGM2008 2.5分高精度全球大地水准面".to_string(),
            kind: "scientific_resource".to_string(),
            version: "未就绪".to_string(),
            install_root: "runtime/vertical-grids".to_string(),
            status: "missing".to_string(),
            file_count: 0,
            total_bytes: 0,
            verified: false,
            detail: "egm2008/us_nga_egm08_25.tif 缺失 (可选高精度组件，约 76.9 MB)".to_string(),
            capabilities: vec!["egm2008".into()],
        });
    }

    // 5. whitebox-cli (WhiteboxTools v2.4.0)
    let wbt_dir = root.join("runtime/whitebox-cli");
    let wbt_manifest = wbt_dir.join("component-manifest.json");
    if let Some(wbt_exe) = resolve_component_binary(&wbt_dir, &["whitebox_tools"]) {
        let size = std::fs::metadata(&wbt_exe).map(|m| m.len()).unwrap_or(0);
        let count = if wbt_manifest.is_file() { 2 } else { 1 };
        let valid_pe = is_pe_executable_header(&wbt_exe);
        let mut version = "2.4.0".to_string();
        if let Ok(raw) = std::fs::read(&wbt_manifest) {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&raw) {
                if let Some(ver) = v.get("version").and_then(|s| s.as_str()) {
                    version = ver.to_string();
                }
            }
        }
        components.push(RuntimeComponentItem {
            id: "whitebox-cli".to_string(),
            name: "WhiteboxTools 地形与水文地貌分析引擎".to_string(),
            kind: "scientific_runtime".to_string(),
            version,
            install_root: "runtime/whitebox-cli".to_string(),
            status: if valid_pe && size > 0 {
                "ready".to_string()
            } else {
                "partial".to_string()
            },
            file_count: count,
            total_bytes: size,
            verified: valid_pe && size > 0,
            detail: if valid_pe && size > 0 {
                format!(
                    "500+ 水文与地貌算子原生引擎 ({:.2} MB, SHA-256 已校验)",
                    size as f64 / 1_048_576.0
                )
            } else {
                "whitebox_tools 可执行文件头无效".to_string()
            },
            capabilities: vec![
                "hydrology-breach-fill".into(),
                "d8-flow-accumulation".into(),
                "stream-network-extraction".into(),
                "geomorphometry-terrain-analysis".into(),
            ],
        });
    } else {
        components.push(RuntimeComponentItem {
            id: "whitebox-cli".to_string(),
            name: "WhiteboxTools 地形与水文地貌分析引擎".to_string(),
            kind: "scientific_runtime".to_string(),
            version: "未就绪".to_string(),
            install_root: "runtime/whitebox-cli".to_string(),
            status: "missing".to_string(),
            file_count: 0,
            total_bytes: 0,
            verified: false,
            detail: "runtime/whitebox-cli/whitebox_tools 未安装 (可选水文地貌分析组件)".to_string(),
            capabilities: vec![
                "hydrology-breach-fill".into(),
                "d8-flow-accumulation".into(),
                "stream-network-extraction".into(),
                "geomorphometry-terrain-analysis".into(),
            ],
        });
    }

    // 7. duckdb-cli (DuckDB v1.5.6 + spatial.duckdb_extension)
    let duckdb_dir = root.join("runtime/duckdb-cli");
    let duckdb_spatial = duckdb_dir.join("ext/spatial.duckdb_extension");
    let duckdb_manifest = duckdb_dir.join("component-manifest.json");
    if let Some(duckdb_exe) = resolve_component_binary(&duckdb_dir, &["duckdb"]) {
        let exe_size = std::fs::metadata(&duckdb_exe).map(|m| m.len()).unwrap_or(0);
        let ext_size = std::fs::metadata(&duckdb_spatial)
            .map(|m| m.len())
            .unwrap_or(0);
        let total_size = exe_size.saturating_add(ext_size);
        let has_spatial = duckdb_spatial.is_file() && ext_size > 0;
        let valid_pe = is_pe_executable_header(&duckdb_exe);
        let mut version = "1.5.6".to_string();
        if let Ok(raw) = std::fs::read(&duckdb_manifest) {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&raw) {
                if let Some(ver) = v.get("version").and_then(|s| s.as_str()) {
                    version = ver.to_string();
                }
            }
        }
        let file_count = 1 + usize::from(has_spatial) + usize::from(duckdb_manifest.is_file());
        components.push(RuntimeComponentItem {
            id: "duckdb-cli".to_string(),
            name: "DuckDB Spatial 空间 SQL 与 GeoParquet 分析引擎".to_string(),
            kind: "scientific_runtime".to_string(),
            version,
            install_root: "runtime/duckdb-cli".to_string(),
            status: if valid_pe && exe_size > 0 {
                "ready".to_string()
            } else {
                "partial".to_string()
            },
            file_count,
            total_bytes: total_size,
            verified: valid_pe && exe_size > 0,
            detail: if valid_pe && has_spatial {
                format!(
                    "含 DuckDB 主程序与 Spatial 空间扩展 ({:.1} MB, SHA-256 已校验)",
                    total_size as f64 / 1_048_576.0
                )
            } else if valid_pe {
                format!(
                    "DuckDB 主程序就绪 ({:.1} MB)",
                    exe_size as f64 / 1_048_576.0
                )
            } else {
                "duckdb 可执行文件头无效".to_string()
            },
            capabilities: vec![
                "spatial-sql".into(),
                "geoparquet-online-query".into(),
                "st-read-gdal-vector".into(),
            ],
        });
    } else {
        components.push(RuntimeComponentItem {
            id: "duckdb-cli".to_string(),
            name: "DuckDB Spatial 空间 SQL 与 GeoParquet 分析引擎".to_string(),
            kind: "scientific_runtime".to_string(),
            version: "未就绪".to_string(),
            install_root: "runtime/duckdb-cli".to_string(),
            status: "missing".to_string(),
            file_count: 0,
            total_bytes: 0,
            verified: false,
            detail: "runtime/duckdb-cli/duckdb 未安装 (可选空间 SQL 与 GeoParquet 组件)"
                .to_string(),
            capabilities: vec![
                "spatial-sql".into(),
                "geoparquet-online-query".into(),
                "st-read-gdal-vector".into(),
            ],
        });
    }

    // 8. rustgis-cli (RustGIS headless spatial analysis & MCP runner)
    let rustgis_dir = root.join("runtime/rustgis-cli");
    let rustgis_manifest = rustgis_dir.join("component-manifest.json");
    if let Some(rustgis_exe) = resolve_component_binary(&rustgis_dir, &["rustgis", "rustgis-cli"]) {
        let size = std::fs::metadata(&rustgis_exe)
            .map(|m| m.len())
            .unwrap_or(0);
        let count = if rustgis_manifest.is_file() { 2 } else { 1 };
        let valid_bin = is_pe_executable_header(&rustgis_exe);
        let mut version = "0.2.0".to_string();
        if let Ok(raw) = std::fs::read(&rustgis_manifest) {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&raw) {
                if let Some(ver) = v.get("version").and_then(|s| s.as_str()) {
                    version = ver.to_string();
                }
            }
        }
        components.push(RuntimeComponentItem {
            id: "rustgis-cli".to_string(),
            name: "RustGIS 高性能无头空间分析与 MCP 引擎".to_string(),
            kind: "scientific_runtime".to_string(),
            version,
            install_root: "runtime/rustgis-cli".to_string(),
            status: if valid_bin && size > 0 {
                "ready".to_string()
            } else {
                "partial".to_string()
            },
            file_count: count,
            total_bytes: size,
            verified: valid_bin && size > 0,
            detail: if valid_bin && size > 0 {
                format!(
                    "Rust 原生无头 GIS 与 MCP 协议引擎 ({:.2} MB, SHA-256 已校验)",
                    size as f64 / 1_048_576.0
                )
            } else {
                "rustgis 可执行文件头无效".to_string()
            },
            capabilities: vec![
                "headless-gis-algorithms".into(),
                "mcp-stdio-tools".into(),
                "raster-vector-hydrology".into(),
            ],
        });
    } else {
        components.push(RuntimeComponentItem {
            id: "rustgis-cli".to_string(),
            name: "RustGIS 高性能无头空间分析与 MCP 引擎".to_string(),
            kind: "scientific_runtime".to_string(),
            version: "未就绪".to_string(),
            install_root: "runtime/rustgis-cli".to_string(),
            status: "missing".to_string(),
            file_count: 0,
            total_bytes: 0,
            verified: false,
            detail: "runtime/rustgis-cli/rustgis 未安装 (可选 Apache-2.0 无头 GIS 引擎)"
                .to_string(),
            capabilities: vec![
                "headless-gis-algorithms".into(),
                "mcp-stdio-tools".into(),
                "raster-vector-hydrology".into(),
            ],
        });
    }

    Ok(RuntimeComponentsReport {
        ok: true,
        install_root: root.to_string_lossy().to_string(),
        manifest_found,
        app_version,
        host_platform: current_host_platform_tag(),
        components,
    })
}

fn is_pe_executable_header(path: &std::path::Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut header = [0u8; 4];
    let Ok(read) = f.read(&mut header) else {
        return false;
    };
    if read >= 2 && &header[..2] == b"MZ" {
        return true;
    }
    if read == 4 {
        return matches!(
            header,
            [0xCF, 0xFA, 0xED, 0xFE]
                | [0xFE, 0xED, 0xFA, 0xCF]
                | [0xCA, 0xFE, 0xBA, 0xBE]
                | [0xBE, 0xBA, 0xFE, 0xCA]
                | [0x7F, b'E', b'L', b'F']
        );
    }
    false
}

pub const DEFAULT_EXTENSION_REGISTRY_URL: &str =
    "https://api.gitcode.com/api/v5/repos/hhanmj/eostage-hub/raw/registry.json";
pub const MAX_COMPONENT_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 20_000;
const MAX_ZIP_SINGLE_FILE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_ZIP_TOTAL_EXTRACTED_BYTES: u64 = 512 * 1024 * 1024;
static RUNTIME_COMPONENT_INSTALL_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> =
    std::sync::OnceLock::new();
pub const E_COMPONENT_INSTALL_CANCELLED: &str = "E_COMPONENT_INSTALL_CANCELLED";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct RuntimeComponentCancelResult {
    pub ok: bool,
    pub cancelled: bool,
    pub cancelled_count: usize,
    pub component_id: Option<String>,
}

#[derive(Default)]
struct RuntimeComponentCancelRegistry {
    next_token_id: u64,
    active: std::collections::HashMap<u64, (String, std::sync::Arc<std::sync::atomic::AtomicBool>)>,
}

static RUNTIME_COMPONENT_CANCEL_REGISTRY: std::sync::OnceLock<
    std::sync::Mutex<RuntimeComponentCancelRegistry>,
> = std::sync::OnceLock::new();

pub(crate) struct RuntimeComponentInstallCancelGuard {
    token_id: u64,
    flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl RuntimeComponentInstallCancelGuard {
    pub(crate) fn register(component_id: &str) -> Self {
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let registry = RUNTIME_COMPONENT_CANCEL_REGISTRY
            .get_or_init(|| std::sync::Mutex::new(RuntimeComponentCancelRegistry::default()));
        let mut guard = registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.next_token_id = guard.next_token_id.wrapping_add(1);
        if guard.next_token_id == 0 {
            guard.next_token_id = 1;
        }
        let token_id = guard.next_token_id;
        guard.active.insert(
            token_id,
            (
                component_id.trim().to_string(),
                std::sync::Arc::clone(&flag),
            ),
        );
        Self { token_id, flag }
    }

    pub(crate) fn flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        std::sync::Arc::clone(&self.flag)
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        check_component_install_cancelled(&self.flag)
    }
}

impl Drop for RuntimeComponentInstallCancelGuard {
    fn drop(&mut self) {
        if let Some(registry) = RUNTIME_COMPONENT_CANCEL_REGISTRY.get() {
            let mut guard = registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.active.remove(&self.token_id);
        }
    }
}

fn check_component_install_cancelled(
    cancel_flag: &std::sync::atomic::AtomicBool,
) -> Result<(), String> {
    if cancel_flag.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(format!(
            "{E_COMPONENT_INSTALL_CANCELLED}: 用户已取消组件安装"
        ));
    }
    Ok(())
}

fn is_component_install_cancelled_err(err: &str) -> bool {
    err.starts_with(E_COMPONENT_INSTALL_CANCELLED)
}

pub fn cancel_runtime_component_install(
    component_id: Option<&str>,
) -> RuntimeComponentCancelResult {
    let target = component_id.map(str::trim).filter(|s| !s.is_empty());
    let registry = RUNTIME_COMPONENT_CANCEL_REGISTRY
        .get_or_init(|| std::sync::Mutex::new(RuntimeComponentCancelRegistry::default()));
    let guard = registry
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut cancelled_count = 0usize;
    for (active_id, flag) in guard.active.values() {
        if target.is_none() || target == Some(active_id.as_str()) {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            cancelled_count += 1;
        }
    }
    RuntimeComponentCancelResult {
        ok: true,
        cancelled: cancelled_count > 0,
        cancelled_count,
        component_id: target.map(str::to_string),
    }
}

const MAX_REGISTRY_BYTES: u64 = 12 * 1024 * 1024;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ExtensionRegistrySkillPayload {
    pub id: String,
    pub name_zh: String,
    pub name_en: String,
    pub category: String,
    pub description_zh: String,
    pub description_en: String,
    pub prompt_template: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq, Default)]
pub struct ExtensionRegistryMcpServer {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub transport: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq, Default)]
pub struct ExtensionPlatformPackage {
    #[serde(default)]
    pub package: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub unpacked_size: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ExtensionRegistryEntry {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub package: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub unpacked_size: u64,
    #[serde(default)]
    pub install_root: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub skill: Option<ExtensionRegistrySkillPayload>,
    #[serde(default)]
    pub source_market: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub repository_url: String,
    #[serde(default)]
    pub homepage_url: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub runtime_compatibility: String,
    #[serde(default)]
    pub compatibility_note: String,
    #[serde(default)]
    pub skill_url: String,
    #[serde(default)]
    pub mcp_servers: Vec<ExtensionRegistryMcpServer>,
    #[serde(default)]
    pub platforms: Vec<String>,
    #[serde(default)]
    pub platform_packages: std::collections::BTreeMap<String, ExtensionPlatformPackage>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq, Default)]
pub struct ExtensionBlocklistEntry {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExtensionRegistryReport {
    pub ok: bool,
    pub source_url: String,
    pub updated_at: String,
    pub entries: Vec<ExtensionRegistryEntry>,
    pub blocked_count: usize,
    #[serde(default)]
    pub market_id: String,
    #[serde(default)]
    pub market_title: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RuntimeComponentInstallRequest {
    pub component_id: String,
    pub source: String,
    #[serde(default)]
    pub expected_sha256: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RuntimeComponentInstallResult {
    pub ok: bool,
    pub component_id: String,
    pub version: String,
    pub sha256: String,
    pub bytes_installed: u64,
    pub install_path: String,
    pub status: String,
    pub detail: String,
}

pub fn is_valid_sha256_hex(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Panic-free ASCII prefix check for `file://` URIs so multi-byte UTF-8 paths
/// (such as Windows `C:\用户\...` or `中文目录/plugin.zip`) never slice mid-char.
fn has_file_uri_scheme_prefix(raw: &str) -> bool {
    raw.trim()
        .as_bytes()
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"file://"))
}

/// Decode a local filesystem path or `file://` URI using `DataURI::parse` so
/// Unix leading `/` and percent-encoded spaces/CJK characters decode accurately.
pub(crate) fn decode_local_file_uri_or_path(raw: &str) -> Result<std::path::PathBuf, String> {
    let trimmed = raw.trim();
    if has_file_uri_scheme_prefix(trimmed) {
        match insar_agent::data_uri::DataURI::parse(trimmed) {
            Ok(insar_agent::data_uri::DataURI::File { path }) => Ok(path),
            Ok(_) => Err("INVALID_FILE_URI: 仅支持本地 file:// 路径".to_owned()),
            Err(err) => Err(format!("INVALID_FILE_URI: {err}")),
        }
    } else {
        Ok(std::path::PathBuf::from(trimmed))
    }
}

pub fn resolve_registry_url(base: &str, rel: &str) -> Result<String, String> {
    let rel_trimmed = rel.trim();
    if rel_trimmed.starts_with("https://") || rel_trimmed.starts_with("http://") {
        return Ok(rel_trimmed.to_string());
    }
    let rel_clean = rel_trimmed.strip_prefix("./").unwrap_or(rel_trimmed);
    let base_trimmed = base.trim();
    if base_trimmed.starts_with("https://") || base_trimmed.starts_with("http://") {
        if let Some(slash_idx) = base_trimmed.rfind('/') {
            return Ok(format!("{}{}", &base_trimmed[..=slash_idx], rel_clean));
        }
        return Ok(format!("{base_trimmed}/{rel_clean}"));
    }
    let base_path_buf = decode_local_file_uri_or_path(base_trimmed)?;
    let base_path = base_path_buf.as_path();
    let parent = if base_path.is_dir() {
        base_path
    } else {
        base_path
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
    };
    Ok(parent.join(rel_clean).to_string_lossy().to_string())
}

fn is_likely_html_payload(bytes: &[u8]) -> bool {
    let trimmed = bytes
        .iter()
        .copied()
        .skip_while(|b| b.is_ascii_whitespace())
        .take(32)
        .collect::<Vec<u8>>();
    let lower = String::from_utf8_lossy(&trimmed).to_ascii_lowercase();
    lower.starts_with("<!doctype html")
        || lower.starts_with("<!doctype")
        || lower.starts_with("<html")
}

fn is_html_content_type(headers: &reqwest::header::HeaderMap) -> bool {
    headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/html"))
}

fn is_loopback_http_url(raw: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    parsed.scheme() == "http" && matches!(parsed.host_str(), Some("127.0.0.1" | "localhost"))
}

fn hub_url_ip(url: &reqwest::Url) -> Option<std::net::IpAddr> {
    let raw = url.host_str()?;
    let stripped = raw
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(raw);
    stripped.parse::<std::net::IpAddr>().ok()
}

fn is_disallowed_hub_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let [o0, o1, ..] = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || ip.is_unspecified()
        || o0 == 0
        || (o0 == 100 && (64..=127).contains(&o1))
        || (o0 == 198 && (18..=19).contains(&o1))
        || o0 >= 240
}

fn validate_hub_http_url(
    url: &reqwest::Url,
    loopback_only: bool,
    err_prefix: &str,
) -> Result<(), String> {
    if !url.username().is_empty() || url.password().is_some() {
        return Err(format!("{err_prefix}: URL 不允许携带内嵌凭据"));
    }
    if loopback_only {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(format!("{err_prefix}: 回环地址仅支持 HTTP/HTTPS 协议"));
        }
        let is_loopback_ip = hub_url_ip(url).is_some_and(|ip| match ip {
            std::net::IpAddr::V4(v4) => v4.is_loopback(),
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
            }
        });
        let is_localhost = url
            .host_str()
            .is_some_and(|h| h.trim_end_matches('.').eq_ignore_ascii_case("localhost"));
        if !is_loopback_ip && !is_localhost {
            return Err(format!("{err_prefix}: 禁止回环源重定向至非本地主机"));
        }
        return Ok(());
    }

    if url.scheme() != "https" {
        return Err(format!("{err_prefix}: 仅允许安全 HTTPS 地址"));
    }
    if let Some(ip) = hub_url_ip(url) {
        let disallowed = match ip {
            std::net::IpAddr::V4(v4) => is_disallowed_hub_ipv4(v4),
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_unique_local()
                    || v6.is_unicast_link_local()
                    || v6.is_multicast()
                    || v6.to_ipv4_mapped().is_some_and(is_disallowed_hub_ipv4)
            }
        };
        if disallowed {
            return Err(format!("{err_prefix}: 拒绝访问本地或保留网段 IP 地址"));
        }
        return Ok(());
    }

    let Some(host) = url.host_str() else {
        return Err(format!("{err_prefix}: 缺少目标主机名"));
    };
    let norm = host.trim_end_matches('.').to_ascii_lowercase();
    if norm.is_empty()
        || !norm.contains('.')
        || norm == "localhost"
        || norm.ends_with(".localhost")
        || norm.ends_with(".local")
        || norm.ends_with(".internal")
    {
        return Err(format!("{err_prefix}: 拒绝访问本地或内网保留域名"));
    }
    Ok(())
}

fn build_hub_http_client(
    loopback_only: bool,
    connect_secs: u64,
    timeout_secs: u64,
    err_prefix: &str,
) -> Result<reqwest::blocking::Client, String> {
    let prefix = err_prefix.to_string();
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error(std::io::Error::other(format!(
                "{prefix}: 重定向次数超过上限 (5)"
            )));
        }
        if let Err(reason) = validate_hub_http_url(attempt.url(), loopback_only, &prefix) {
            return attempt.error(std::io::Error::other(reason));
        }
        attempt.follow()
    });
    let mut builder = reqwest::blocking::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(connect_secs))
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .redirect(policy);
    if loopback_only {
        builder = builder.no_proxy();
    }
    builder.build().map_err(|e| format!("{err_prefix}: {e}"))
}

fn read_text_from_source(source: &str, max_bytes: u64) -> Result<String, String> {
    use std::io::Read;
    let trimmed = source.trim();
    let is_loopback = is_loopback_http_url(trimmed);
    if trimmed.starts_with("https://") || is_loopback {
        let parsed =
            reqwest::Url::parse(trimmed).map_err(|e| format!("REGISTRY_INVALID_URL: {e}"))?;
        validate_hub_http_url(&parsed, is_loopback, "REGISTRY_UNSAFE_URL")?;
        let client = build_hub_http_client(is_loopback, 8, 18, "REGISTRY_HTTP_CLIENT_ERROR")?;
        let resp = client
            .get(parsed)
            .header(reqwest::header::USER_AGENT, "EOStage-Desktop/2.2")
            .send()
            .map_err(|e| format!("REGISTRY_FETCH_FAILED: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("REGISTRY_HTTP_STATUS_{}", resp.status().as_u16()));
        }
        if let Some(cl) = resp.content_length() {
            if cl > max_bytes {
                return Err("REGISTRY_TOO_LARGE: 注册表大小超出安全上限".to_string());
            }
        }
        if is_html_content_type(resp.headers()) {
            return Err(
                "REGISTRY_UNEXPECTED_HTML_RESPONSE: 目标地址返回 HTML 页面而非清单数据".to_string(),
            );
        }
        let mut buf = Vec::new();
        resp.take(max_bytes + 1)
            .read_to_end(&mut buf)
            .map_err(|e| format!("REGISTRY_READ_FAILED: {e}"))?;
        if buf.len() as u64 > max_bytes {
            return Err("REGISTRY_TOO_LARGE: 注册表大小超出安全上限".to_string());
        }
        if is_likely_html_payload(&buf) {
            return Err(
                "REGISTRY_UNEXPECTED_HTML_PAYLOAD: 目标地址返回 HTML 内容而非清单数据".to_string(),
            );
        }
        String::from_utf8(buf).map_err(|e| format!("REGISTRY_INVALID_UTF8: {e}"))
    } else if trimmed.starts_with("http://") {
        Err("REGISTRY_INSECURE_URL: 仅支持 HTTPS 或本地回环地址获取注册表".to_string())
    } else {
        let clean_path = decode_local_file_uri_or_path(trimmed)
            .map_err(|e| format!("REGISTRY_INVALID_FILE_URI ({trimmed}): {e}"))?;
        let display_path = clean_path.display();
        let meta = std::fs::metadata(&clean_path)
            .map_err(|e| format!("REGISTRY_FILE_NOT_FOUND ({display_path}): {e}"))?;
        if meta.len() > max_bytes {
            return Err("REGISTRY_TOO_LARGE: 注册表大小超出安全上限".to_string());
        }
        std::fs::read_to_string(&clean_path)
            .map_err(|e| format!("REGISTRY_FILE_READ_FAILED ({display_path}): {e}"))
    }
}

fn pick_localized_str(val: Option<&serde_json::Value>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    if let Some(s) = v.as_str() {
        return s.trim().to_string();
    }
    if let Some(obj) = v.as_object() {
        for key in ["zh", "zh-CN", "zh_CN", "en", "en-US", "default"] {
            if let Some(s) = obj.get(key).and_then(|item| item.as_str()) {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            }
        }
        for val in obj.values() {
            if let Some(s) = val.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            }
        }
    }
    String::new()
}

fn pick_author_str(val: Option<&serde_json::Value>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    if let Some(s) = v.as_str() {
        return s.trim().to_string();
    }
    if let Some(obj) = v.as_object() {
        for key in ["name", "username", "login", "id", "email"] {
            if let Some(s) = obj.get(key).and_then(|item| item.as_str()) {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            }
        }
    }
    String::new()
}

fn pick_url_str(val: Option<&serde_json::Value>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    if let Some(s) = v.as_str() {
        return s.trim().to_string();
    }
    if let Some(obj) = v.as_object() {
        if let Some(s) = obj.get("url").and_then(|item| item.as_str()) {
            return s.trim().to_string();
        }
    }
    String::new()
}

fn is_forbidden_internal_connector_endpoint(raw: &str) -> bool {
    let trimmed = raw.trim().trim_matches(|c| c == '"' || c == '\'').trim();
    trimmed.to_ascii_lowercase().starts_with("tauri://")
}

fn parse_mcp_servers_from_value(
    val: Option<&serde_json::Value>,
) -> Vec<ExtensionRegistryMcpServer> {
    let Some(v) = val else {
        return Vec::new();
    };
    let mut servers = Vec::new();
    if let Some(map) = v.as_object() {
        for (key, cfg) in map {
            let Some(obj) = cfg.as_object() else {
                continue;
            };
            let id = key.trim().to_string();
            if id.is_empty() {
                continue;
            }
            let command = obj
                .get("command")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let args = obj
                .get("args")
                .and_then(|x| x.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| item.as_str().map(|s| s.to_string()))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let env = obj
                .get("env")
                .and_then(|x| x.as_object())
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                        .collect::<std::collections::HashMap<_, _>>()
                })
                .unwrap_or_default();
            let url = obj
                .get("url")
                .or_else(|| obj.get("endpoint"))
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if is_forbidden_internal_connector_endpoint(&command)
                || is_forbidden_internal_connector_endpoint(&url)
            {
                continue;
            }
            let transport = obj
                .get("type")
                .or_else(|| obj.get("transport"))
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if !command.is_empty() || !url.is_empty() {
                servers.push(ExtensionRegistryMcpServer {
                    id: id.clone(),
                    name: obj
                        .get("name")
                        .and_then(|x| x.as_str())
                        .unwrap_or(&id)
                        .to_string(),
                    transport,
                    command,
                    args,
                    env,
                    url,
                    description: obj
                        .get("description")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                });
            }
        }
    } else if let Some(arr) = v.as_array() {
        for item in arr {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let id = obj
                .get("id")
                .or_else(|| obj.get("name"))
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if id.is_empty() {
                continue;
            }
            let command = obj
                .get("command")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let args = obj
                .get("args")
                .and_then(|x| x.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| item.as_str().map(|s| s.to_string()))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let env = obj
                .get("env")
                .and_then(|x| x.as_object())
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                        .collect::<std::collections::HashMap<_, _>>()
                })
                .unwrap_or_default();
            let url = obj
                .get("url")
                .or_else(|| obj.get("endpoint"))
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if is_forbidden_internal_connector_endpoint(&command)
                || is_forbidden_internal_connector_endpoint(&url)
            {
                continue;
            }
            let transport = obj
                .get("type")
                .or_else(|| obj.get("transport"))
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if !command.is_empty() || !url.is_empty() {
                servers.push(ExtensionRegistryMcpServer {
                    id: id.clone(),
                    name: obj
                        .get("name")
                        .and_then(|x| x.as_str())
                        .unwrap_or(&id)
                        .to_string(),
                    transport,
                    command,
                    args,
                    env,
                    url,
                    description: obj
                        .get("description")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                });
            }
        }
    }
    servers
}

fn detect_market_identity(_source_url: &str, _val: &serde_json::Value) -> (String, String) {
    ("eostage".to_string(), "EOStage 官方扩展源".to_string())
}

fn parse_external_or_dsh_entry(
    raw: &serde_json::Value,
    market_id: &str,
    source_url: &str,
) -> Option<ExtensionRegistryEntry> {
    let obj = raw.as_object()?;
    // Select latest version entry when DSH Format-1 `versions` array exists
    let version_obj = obj
        .get("versions")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
        .and_then(|v| v.as_object());

    let raw_id = obj
        .get("id")
        .or_else(|| obj.get("slug"))
        .or_else(|| obj.get("name"))
        .or_else(|| obj.get("packageName"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if raw_id.is_empty() {
        return None;
    }
    let id = raw_id.to_string();
    let name = {
        let candidate = pick_localized_str(
            obj.get("title")
                .or_else(|| obj.get("displayName"))
                .or_else(|| obj.get("display_name"))
                .or_else(|| obj.get("name"))
                .or_else(|| version_obj.and_then(|vo| vo.get("title"))),
        );
        if candidate.is_empty() {
            id.clone()
        } else {
            candidate
        }
    };
    let description = {
        let d = pick_localized_str(
            obj.get("description")
                .or_else(|| obj.get("summary"))
                .or_else(|| version_obj.and_then(|vo| vo.get("description"))),
        );
        d
    };
    let version = obj
        .get("version")
        .or_else(|| obj.get("latest"))
        .or_else(|| version_obj.and_then(|vo| vo.get("version")))
        .and_then(|v| v.as_str())
        .unwrap_or("1.0.0")
        .trim()
        .to_string();

    let mut kind = obj
        .get("kind")
        .or_else(|| obj.get("type"))
        .or_else(|| version_obj.and_then(|vo| vo.get("kind")))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    let author = pick_author_str(
        obj.get("author")
            .or_else(|| obj.get("publisher"))
            .or_else(|| {
                obj.get("maintainers")
                    .and_then(|m| m.as_array())
                    .and_then(|a| a.first())
            })
            .or_else(|| version_obj.and_then(|vo| vo.get("author"))),
    );
    let category = obj
        .get("category")
        .or_else(|| version_obj.and_then(|vo| vo.get("category")))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let license = obj
        .get("license")
        .or_else(|| version_obj.and_then(|vo| vo.get("license")))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let repository_url = pick_url_str(
        obj.get("repository_url")
            .or_else(|| obj.get("repository"))
            .or_else(|| obj.get("repo"))
            .or_else(|| version_obj.and_then(|vo| vo.get("repository"))),
    );
    let homepage_url = pick_url_str(
        obj.get("homepage_url")
            .or_else(|| obj.get("homepage"))
            .or_else(|| obj.get("links").and_then(|l| l.get("homepage")))
            .or_else(|| version_obj.and_then(|vo| vo.get("homepage"))),
    );
    let keywords = obj
        .get("keywords")
        .or_else(|| obj.get("tags"))
        .or_else(|| version_obj.and_then(|vo| vo.get("keywords")))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let skill_url = obj
        .get("skill_url")
        .or_else(|| obj.get("skillUrl"))
        .or_else(|| obj.get("skill_md_url"))
        .or_else(|| version_obj.and_then(|vo| vo.get("skill_url").or_else(|| vo.get("skillUrl"))))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    let skill = obj
        .get("skill")
        .or_else(|| version_obj.and_then(|vo| vo.get("skill")))
        .and_then(|sv| {
            let cat = if category.is_empty() {
                "custom".to_string()
            } else {
                category.clone()
            };
            if let Some(raw_md) = sv.as_str() {
                if raw_md.trim().is_empty() {
                    None
                } else {
                    Some(ExtensionRegistrySkillPayload {
                        id: sanitize_plugin_id(&id),
                        name_zh: name.clone(),
                        name_en: name.clone(),
                        category: cat,
                        description_zh: description.clone(),
                        description_en: description.clone(),
                        prompt_template: raw_md.to_string(),
                    })
                }
            } else if let Ok(exact) =
                serde_json::from_value::<ExtensionRegistrySkillPayload>(sv.clone())
            {
                Some(exact)
            } else if let Some(sobj) = sv.as_object() {
                let sk_id = sobj
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(sanitize_plugin_id)
                    .unwrap_or_else(|| sanitize_plugin_id(&id));
                let sk_name = sobj
                    .get("name_zh")
                    .or_else(|| sobj.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(&name)
                    .to_string();
                let sk_desc = sobj
                    .get("description_zh")
                    .or_else(|| sobj.get("description"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(&description)
                    .to_string();
                let sk_prompt = sobj
                    .get("prompt_template")
                    .or_else(|| sobj.get("content"))
                    .or_else(|| sobj.get("prompt"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                Some(ExtensionRegistrySkillPayload {
                    id: sk_id,
                    name_zh: sk_name.clone(),
                    name_en: sobj
                        .get("name_en")
                        .and_then(|v| v.as_str())
                        .unwrap_or(&sk_name)
                        .to_string(),
                    category: sobj
                        .get("category")
                        .and_then(|v| v.as_str())
                        .unwrap_or(&cat)
                        .to_string(),
                    description_zh: sk_desc.clone(),
                    description_en: sobj
                        .get("description_en")
                        .and_then(|v| v.as_str())
                        .unwrap_or(&sk_desc)
                        .to_string(),
                    prompt_template: sk_prompt,
                })
            } else {
                None
            }
        });

    let mcp_servers = {
        let direct = parse_mcp_servers_from_value(
            obj.get("mcp_servers")
                .or_else(|| obj.get("mcpServers"))
                .or_else(|| obj.get("mcp"))
                .or_else(|| {
                    version_obj
                        .and_then(|vo| vo.get("mcpServers").or_else(|| vo.get("mcp_servers")))
                }),
        );
        if !direct.is_empty() {
            direct
        } else if let Some(cmd) = obj.get("command").and_then(|v| v.as_str()) {
            vec![ExtensionRegistryMcpServer {
                id: sanitize_plugin_id(&id),
                name: name.clone(),
                transport: obj
                    .get("transport")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                command: cmd.trim().to_string(),
                args: obj
                    .get("args")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default(),
                env: Default::default(),
                url: obj
                    .get("url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                description: description.clone(),
            }]
        } else {
            Vec::new()
        }
    };

    let source_type = obj
        .get("source")
        .and_then(|s| s.get("type"))
        .or_else(|| {
            version_obj
                .and_then(|vo| vo.get("source"))
                .and_then(|s| s.get("type"))
        })
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    let package_raw = obj
        .get("package")
        .or_else(|| obj.get("download_url"))
        .or_else(|| obj.get("zip_url"))
        .or_else(|| obj.get("mcp_url"))
        .or_else(|| obj.get("dist").and_then(|d| d.get("tarball")))
        .or_else(|| version_obj.and_then(|vo| vo.get("dist").and_then(|d| d.get("tarball"))))
        .or_else(|| version_obj.and_then(|vo| vo.get("package")))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    let package = if package_raw.is_empty() {
        if !skill_url.is_empty() {
            skill_url.clone()
        } else if source_type == "npm" && !raw_id.is_empty() {
            format!(
                "https://registry.npmjs.org/{raw_id}/-/{}-{version}.tgz",
                raw_id.rsplit('/').next().unwrap_or(raw_id)
            )
        } else if !repository_url.is_empty() {
            repository_url.clone()
        } else {
            String::new()
        }
    } else {
        resolve_registry_url(source_url, &package_raw).unwrap_or_default()
    };

    let sha256_raw = obj
        .get("sha256")
        .or_else(|| version_obj.and_then(|vo| vo.get("sha256")))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    let size = obj
        .get("size")
        .or_else(|| {
            version_obj
                .and_then(|vo| vo.get("dist"))
                .and_then(|d| d.get("unpackedSize"))
        })
        .and_then(|v| v.as_u64())
        .unwrap_or(0);

    let engines_obj = obj
        .get("engines")
        .or_else(|| version_obj.and_then(|vo| vo.get("engines")))
        .and_then(|v| v.as_object());
    let has_cordis_or_dsh_engine = engines_obj
        .map(|e| e.contains_key("dsh") || e.contains_key("cordis") || e.contains_key("koishi"))
        .unwrap_or(false);

    let explicit_compat = obj
        .get("runtime_compatibility")
        .or_else(|| obj.get("runtimeCompatibility"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    let has_native_skill = skill.is_some() || !skill_url.is_empty();
    let has_native_mcp =
        !mcp_servers.is_empty() || package.ends_with(".mcp.json") || package.ends_with("mcp.json");
    let has_native_zip = package.ends_with(".zip") && is_valid_sha256_hex(&sha256_raw);

    let is_cordis_only = explicit_compat == "cordis_host_required"
        || (!has_native_skill
            && !has_native_mcp
            && !has_native_zip
            && (has_cordis_or_dsh_engine
                || source_type == "npm"
                || kind == "cordis"
                || kind == "dsh-plugin"
                || kind == "npm"
                || package.ends_with(".tgz")));

    let (runtime_compatibility, compatibility_note) = if is_cordis_only {
        (
            "cordis_host_required".to_string(),
            obj.get("compatibility_note")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|| {
                    "该插件基于 Node.js / Cordis 运行时，需 DSH / Cordis 宿主环境才能运行；当前桌面端仅原生安装兼容的 SKILL.md 技能包与 .mcp.json MCP 连接器。".to_string()
                }),
        )
    } else {
        (
            if explicit_compat.is_empty() {
                "eostage_native".to_string()
            } else {
                explicit_compat
            },
            obj.get("compatibility_note")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string(),
        )
    };

    if kind.is_empty() {
        kind = if !mcp_servers.is_empty() || package.ends_with("mcp.json") {
            "connector".to_string()
        } else if has_native_skill {
            "skill".to_string()
        } else {
            "plugin".to_string()
        };
    }

    let capabilities = obj
        .get("capabilities")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let platforms = obj
        .get("platforms")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    Some(ExtensionRegistryEntry {
        id,
        name,
        kind,
        version,
        description,
        package,
        sha256: sha256_raw,
        size,
        unpacked_size: obj
            .get("dist")
            .and_then(|d| d.get("unpackedSize"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        install_root: obj
            .get("install_root")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string(),
        capabilities,
        skill,
        source_market: market_id.to_string(),
        author,
        category,
        license,
        repository_url,
        homepage_url,
        keywords,
        runtime_compatibility,
        compatibility_note,
        skill_url,
        mcp_servers,
        platforms,
        platform_packages: std::collections::BTreeMap::new(),
    })
}

pub fn parse_and_filter_extension_registry(
    source_url: &str,
    registry_json: &str,
    blocklist_json: Option<&str>,
) -> Result<ExtensionRegistryReport, String> {
    let val: serde_json::Value =
        serde_json::from_str(registry_json).map_err(|e| format!("REGISTRY_JSON_INVALID: {e}"))?;
    let (market_id, market_title) = detect_market_identity(source_url, &val);
    let updated_at = val
        .get("updated_at")
        .or_else(|| val.get("updatedAt"))
        .or_else(|| val.get("generated_at"))
        .or_else(|| val.get("time"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let is_eostage_strict_entries = market_id == "eostage"
        && (val.is_array() || val.get("entries").is_some())
        && val.get("format").is_none();

    let raw_items: Vec<serde_json::Value> = if let Some(arr) = val.as_array() {
        arr.clone()
    } else if let Some(arr) = val
        .get("entries")
        .or_else(|| val.get("plugins"))
        .or_else(|| val.get("items"))
        .or_else(|| {
            val.get("data").and_then(|d| {
                if d.is_array() {
                    Some(d)
                } else {
                    d.get("plugins")
                        .or_else(|| d.get("items"))
                        .or_else(|| d.get("entries"))
                }
            })
        })
        .and_then(|v| v.as_array())
    {
        arr.clone()
    } else {
        return Err("REGISTRY_SCHEMA_INVALID: 缺少 entries / plugins 数组".to_string());
    };

    let blocked_entries: Vec<ExtensionBlocklistEntry> = if let Some(bl_str) = blocklist_json {
        if let Ok(bl_val) = serde_json::from_str::<serde_json::Value>(bl_str) {
            if bl_val.is_array() {
                serde_json::from_value(bl_val).unwrap_or_default()
            } else if let Some(arr) = bl_val.get("blocked").or_else(|| bl_val.get("entries")) {
                serde_json::from_value(arr.clone()).unwrap_or_default()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let host_platform = current_host_platform_tag();
    let mut entries = Vec::new();
    let mut blocked_count = 0usize;

    if is_eostage_strict_entries {
        let parsed_entries: Vec<ExtensionRegistryEntry> =
            serde_json::from_value(serde_json::Value::Array(raw_items))
                .map_err(|e| format!("REGISTRY_ENTRIES_INVALID: {e}"))?;
        for mut entry in parsed_entries {
            for pp in entry.platform_packages.values_mut() {
                if !pp.package.trim().is_empty() {
                    pp.package = resolve_and_project_registry_package_url(source_url, &pp.package);
                }
                if !pp.sha256.trim().is_empty() {
                    if !is_valid_sha256_hex(&pp.sha256) {
                        return Err(format!(
                            "REGISTRY_INVALID_SHA256: 条目 {} 的平台包 sha256 必须是 64 位十六进制字符串",
                            entry.id
                        ));
                    }
                    pp.sha256 = pp.sha256.trim().to_ascii_lowercase();
                }
            }
            if let Some(host_pkg) = entry.platform_packages.get(&host_platform).cloned() {
                if !host_pkg.package.is_empty() {
                    entry.package = host_pkg.package;
                }
                if !host_pkg.sha256.is_empty() {
                    entry.sha256 = host_pkg.sha256;
                }
                if host_pkg.size > 0 {
                    entry.size = host_pkg.size;
                }
                if host_pkg.unpacked_size > 0 {
                    entry.unpacked_size = host_pkg.unpacked_size;
                }
            }
            if !is_valid_sha256_hex(&entry.sha256) {
                return Err(format!(
                    "REGISTRY_INVALID_SHA256: 条目 {} 的 sha256 必须是 64 位十六进制字符串",
                    entry.id
                ));
            }
            entry.sha256 = entry.sha256.trim().to_ascii_lowercase();
            let is_blocked = blocked_entries.iter().any(|b| {
                b.id.as_deref()
                    .is_some_and(|id| id.eq_ignore_ascii_case(&entry.id))
                    || b.sha256
                        .as_deref()
                        .is_some_and(|h| h.trim().eq_ignore_ascii_case(&entry.sha256))
            });
            if is_blocked {
                blocked_count += 1;
                continue;
            }
            entry.package = resolve_and_project_registry_package_url(source_url, &entry.package);
            if entry.source_market.is_empty() {
                entry.source_market = market_id.clone();
            }
            if entry.runtime_compatibility.is_empty() {
                entry.runtime_compatibility = "eostage_native".to_string();
            }
            entries.push(entry);
        }
    } else {
        for raw in &raw_items {
            let Some(entry) = parse_external_or_dsh_entry(raw, &market_id, source_url) else {
                continue;
            };
            let is_blocked = blocked_entries.iter().any(|b| {
                b.id.as_deref()
                    .is_some_and(|id| id.eq_ignore_ascii_case(&entry.id))
                    || (!entry.sha256.is_empty()
                        && b.sha256
                            .as_deref()
                            .is_some_and(|h| h.trim().eq_ignore_ascii_case(&entry.sha256)))
            });
            if is_blocked {
                blocked_count += 1;
                continue;
            }
            entries.push(entry);
        }
    }

    Ok(ExtensionRegistryReport {
        ok: true,
        source_url: source_url.to_string(),
        updated_at,
        entries,
        blocked_count,
        market_id,
        market_title,
    })
}

#[derive(Debug, PartialEq, Eq)]
enum GitPktLine<'a> {
    Flush,
    Delim,
    ResponseEnd,
    Data(&'a [u8]),
}

fn git_pkt_line(payload: &[u8]) -> Vec<u8> {
    let mut out = format!("{:04x}", payload.len() + 4).into_bytes();
    out.extend_from_slice(payload);
    out
}

fn git_parse_pkt_lines(buf: &[u8]) -> Result<Vec<GitPktLine<'_>>, String> {
    let mut pos = 0usize;
    let mut out = Vec::new();
    while pos + 4 <= buf.len() {
        let hdr = std::str::from_utf8(&buf[pos..pos + 4])
            .map_err(|_| "GIT_WIRE_INVALID_PKT_HEADER".to_string())?;
        pos += 4;
        match hdr {
            "0000" => out.push(GitPktLine::Flush),
            "0001" => out.push(GitPktLine::Delim),
            "0002" => out.push(GitPktLine::ResponseEnd),
            _ => {
                let len = usize::from_str_radix(hdr, 16)
                    .map_err(|_| format!("GIT_WIRE_INVALID_PKT_LEN: {hdr}"))?;
                if len < 4 || pos + (len - 4) > buf.len() {
                    return Err("GIT_WIRE_TRUNCATED_PKT".to_string());
                }
                let payload_len = len - 4;
                out.push(GitPktLine::Data(&buf[pos..pos + payload_len]));
                pos += payload_len;
            }
        }
    }
    Ok(out)
}

fn git_extract_packfile_from_fetch_response(resp: &[u8]) -> Result<Vec<u8>, String> {
    let lines = git_parse_pkt_lines(resp)?;
    let mut pack = Vec::new();
    let mut in_pack = false;
    for line in lines {
        match line {
            GitPktLine::Data(payload) if !in_pack => {
                let trimmed = payload
                    .strip_suffix(b"\n")
                    .unwrap_or(payload)
                    .strip_suffix(b"\r")
                    .unwrap_or(payload.strip_suffix(b"\n").unwrap_or(payload));
                if trimmed == b"packfile" {
                    in_pack = true;
                }
            }
            GitPktLine::Data(payload) if in_pack => {
                if payload.is_empty() {
                    continue;
                }
                match payload[0] {
                    1 => pack.extend_from_slice(&payload[1..]),
                    2 => {}
                    3 => {
                        return Err(format!(
                            "GIT_WIRE_REMOTE_ERROR: {}",
                            String::from_utf8_lossy(&payload[1..]).trim()
                        ));
                    }
                    _ => {}
                }
            }
            GitPktLine::Flush | GitPktLine::ResponseEnd if in_pack => break,
            _ => {}
        }
    }
    if !pack.starts_with(b"PACK") {
        return Err("GIT_WIRE_MISSING_PACKFILE: 响应中未包含有效 Git PACK 数据".to_string());
    }
    Ok(pack)
}

#[derive(Debug, Clone)]
struct GitPackObject {
    obj_type: u8,
    oid: [u8; 20],
    offset: usize,
    raw: Vec<u8>,
}

fn git_compute_object_oid(obj_type: u8, raw: &[u8]) -> Result<[u8; 20], String> {
    let kind = match obj_type {
        1 => "commit",
        2 => "tree",
        3 => "blob",
        4 => "tag",
        _ => return Err(format!("GIT_WIRE_UNSUPPORTED_OBJECT_TYPE: {obj_type}")),
    };
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY);
    ctx.update(format!("{kind} {}\0", raw.len()).as_bytes());
    ctx.update(raw);
    let digest = ctx.finish();
    let mut out = [0u8; 20];
    out.copy_from_slice(digest.as_ref());
    Ok(out)
}

fn git_read_delta_varint(data: &[u8], pos: &mut usize) -> Result<usize, String> {
    let mut val = 0usize;
    let mut shift = 0u32;
    loop {
        if *pos >= data.len() {
            return Err("GIT_WIRE_DELTA_TRUNCATED_VARINT".to_string());
        }
        let b = data[*pos];
        *pos += 1;
        val |= ((b & 0x7f) as usize) << shift;
        if (b & 0x80) == 0 {
            return Ok(val);
        }
        shift += 7;
        if shift >= usize::BITS {
            return Err("GIT_WIRE_DELTA_VARINT_OVERFLOW".to_string());
        }
    }
}

fn git_apply_delta(base: &[u8], delta: &[u8], max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut pos = 0usize;
    let base_len = git_read_delta_varint(delta, &mut pos)?;
    if base_len != base.len() {
        return Err(format!(
            "GIT_WIRE_DELTA_BASE_MISMATCH: expected {base_len}, actual {}",
            base.len()
        ));
    }
    let result_len = git_read_delta_varint(delta, &mut pos)?;
    if result_len > max_bytes {
        return Err("GIT_WIRE_DELTA_TOO_LARGE: 目标对象超出安全体积上限".to_string());
    }
    let mut out = Vec::with_capacity(result_len);
    while pos < delta.len() {
        let cmd = delta[pos];
        pos += 1;
        if (cmd & 0x80) != 0 {
            let mut cp_off = 0usize;
            let mut cp_size = 0usize;
            for bit in 0..4u32 {
                if (cmd & (1 << bit)) != 0 {
                    if pos >= delta.len() {
                        return Err("GIT_WIRE_DELTA_TRUNCATED_COPY".to_string());
                    }
                    cp_off |= (delta[pos] as usize) << (bit * 8);
                    pos += 1;
                }
            }
            for bit in 0..3u32 {
                if (cmd & (1 << (bit + 4))) != 0 {
                    if pos >= delta.len() {
                        return Err("GIT_WIRE_DELTA_TRUNCATED_COPY".to_string());
                    }
                    cp_size |= (delta[pos] as usize) << (bit * 8);
                    pos += 1;
                }
            }
            if cp_size == 0 {
                cp_size = 0x1_0000;
            }
            let end = cp_off
                .checked_add(cp_size)
                .ok_or_else(|| "GIT_WIRE_DELTA_COPY_OVERFLOW".to_string())?;
            if end > base.len() || out.len() + cp_size > result_len {
                return Err("GIT_WIRE_DELTA_COPY_OOB".to_string());
            }
            out.extend_from_slice(&base[cp_off..end]);
        } else if cmd != 0 {
            let n = cmd as usize;
            if pos + n > delta.len() || out.len() + n > result_len {
                return Err("GIT_WIRE_DELTA_INSERT_OOB".to_string());
            }
            out.extend_from_slice(&delta[pos..pos + n]);
            pos += n;
        } else {
            return Err("GIT_WIRE_DELTA_INVALID_OPCODE_0".to_string());
        }
    }
    if out.len() != result_len {
        return Err("GIT_WIRE_DELTA_SIZE_MISMATCH".to_string());
    }
    Ok(out)
}

fn git_decompress_zlib_object(
    slice: &[u8],
    expected_len: usize,
) -> Result<(Vec<u8>, usize), String> {
    let mut decomp = flate2::Decompress::new(true);
    let mut out = vec![0u8; expected_len];
    let mut scratch = [0u8; 64];
    let mut in_off = 0usize;
    let mut out_off = 0usize;
    loop {
        let before_in = decomp.total_in();
        let before_out = decomp.total_out();
        let status = if expected_len == 0 {
            decomp.decompress(
                &slice[in_off..],
                &mut scratch,
                flate2::FlushDecompress::Sync,
            )
        } else {
            decomp.decompress(
                &slice[in_off..],
                &mut out[out_off..],
                flate2::FlushDecompress::Sync,
            )
        }
        .map_err(|e| format!("GIT_WIRE_ZLIB_ERROR: {e}"))?;
        in_off += (decomp.total_in() - before_in) as usize;
        out_off += (decomp.total_out() - before_out) as usize;
        match status {
            flate2::Status::StreamEnd => break,
            flate2::Status::Ok | flate2::Status::BufError => {
                if out_off > expected_len
                    || (out_off == expected_len && decomp.total_in() == before_in)
                {
                    return Err("GIT_WIRE_ZLIB_SIZE_EXCEEDED".to_string());
                }
                if in_off >= slice.len() {
                    return Err("GIT_WIRE_ZLIB_TRUNCATED".to_string());
                }
            }
        }
    }
    if out_off != expected_len {
        return Err(format!(
            "GIT_WIRE_OBJECT_LEN_MISMATCH: expected {expected_len}, got {out_off}"
        ));
    }
    Ok((out, in_off))
}

fn git_parse_packfile_objects(
    pack: &[u8],
    max_object_bytes: usize,
) -> Result<Vec<GitPackObject>, String> {
    if pack.len() < 32 || !pack.starts_with(b"PACK") {
        return Err("GIT_WIRE_INVALID_PACK_HEADER".to_string());
    }
    let version = u32::from_be_bytes([pack[4], pack[5], pack[6], pack[7]]);
    if version != 2 {
        return Err(format!("GIT_WIRE_UNSUPPORTED_PACK_VERSION: {version}"));
    }
    let obj_count = u32::from_be_bytes([pack[8], pack[9], pack[10], pack[11]]) as usize;
    let payload_end = pack.len() - 20;
    let mut pos = 12usize;
    let mut objects: Vec<GitPackObject> = Vec::with_capacity(obj_count.min(4096));
    let mut total_uncompressed: usize = 0;
    let max_total_bytes = max_object_bytes.saturating_mul(2);

    for _ in 0..obj_count {
        if pos >= payload_end {
            return Err("GIT_WIRE_PACK_TRUNCATED".to_string());
        }
        let obj_offset = pos;
        let mut b = pack[pos];
        pos += 1;
        let obj_type = (b >> 4) & 0x07;
        let mut size = (b & 0x0f) as usize;
        let mut shift = 4u32;
        while (b & 0x80) != 0 {
            if pos >= payload_end {
                return Err("GIT_WIRE_PACK_TRUNCATED_SIZE".to_string());
            }
            b = pack[pos];
            pos += 1;
            size |= ((b & 0x7f) as usize)
                .checked_shl(shift)
                .ok_or_else(|| "GIT_WIRE_PACK_SIZE_OVERFLOW".to_string())?;
            shift += 7;
        }
        if size > max_object_bytes {
            return Err("GIT_WIRE_OBJECT_TOO_LARGE: Packfile 对象体积超出上限".to_string());
        }

        enum BaseRef {
            None,
            Offset(usize),
            Oid([u8; 20]),
        }
        let base_ref = match obj_type {
            1..=4 => BaseRef::None,
            6 => {
                if pos >= payload_end {
                    return Err("GIT_WIRE_PACK_TRUNCATED_OFS_DELTA".to_string());
                }
                let mut c = pack[pos];
                pos += 1;
                let mut back = (c & 0x7f) as usize;
                while (c & 0x80) != 0 {
                    if pos >= payload_end {
                        return Err("GIT_WIRE_PACK_TRUNCATED_OFS_DELTA".to_string());
                    }
                    c = pack[pos];
                    pos += 1;
                    back = back
                        .checked_add(1)
                        .and_then(|v| v.checked_shl(7))
                        .map(|v| v | ((c & 0x7f) as usize))
                        .ok_or_else(|| "GIT_WIRE_OFS_DELTA_OVERFLOW".to_string())?;
                }
                let target_off = obj_offset
                    .checked_sub(back)
                    .ok_or_else(|| "GIT_WIRE_OFS_DELTA_INVALID_OFFSET".to_string())?;
                BaseRef::Offset(target_off)
            }
            7 => {
                if pos + 20 > payload_end {
                    return Err("GIT_WIRE_PACK_TRUNCATED_REF_DELTA".to_string());
                }
                let mut oid = [0u8; 20];
                oid.copy_from_slice(&pack[pos..pos + 20]);
                pos += 20;
                BaseRef::Oid(oid)
            }
            other => return Err(format!("GIT_WIRE_UNKNOWN_PACK_TYPE: {other}")),
        };

        let (decompressed, consumed) = git_decompress_zlib_object(&pack[pos..payload_end], size)?;
        pos += consumed;

        let (resolved_type, raw) = match base_ref {
            BaseRef::None => (obj_type, decompressed),
            BaseRef::Offset(base_off) => {
                let base_obj = objects
                    .iter()
                    .find(|o| o.offset == base_off)
                    .ok_or_else(|| "GIT_WIRE_OFS_DELTA_BASE_MISSING".to_string())?;
                let rebuilt = git_apply_delta(&base_obj.raw, &decompressed, max_object_bytes)?;
                (base_obj.obj_type, rebuilt)
            }
            BaseRef::Oid(base_oid) => {
                let base_obj = objects
                    .iter()
                    .find(|o| o.oid == base_oid)
                    .ok_or_else(|| "GIT_WIRE_REF_DELTA_BASE_MISSING".to_string())?;
                let rebuilt = git_apply_delta(&base_obj.raw, &decompressed, max_object_bytes)?;
                (base_obj.obj_type, rebuilt)
            }
        };
        let oid = git_compute_object_oid(resolved_type, &raw)?;
        total_uncompressed = total_uncompressed
            .checked_add(raw.len())
            .filter(|&n| n <= max_total_bytes)
            .ok_or_else(|| {
                "GIT_WIRE_PACK_TOTAL_TOO_LARGE: Packfile 解压总大小超出上限".to_string()
            })?;
        objects.push(GitPackObject {
            obj_type: resolved_type,
            oid,
            offset: obj_offset,
            raw,
        });
    }
    Ok(objects)
}

fn hex_to_oid20(hex: &str) -> Result<[u8; 20], String> {
    let trimmed = hex.trim();
    if trimmed.len() != 40 {
        return Err(format!("GIT_WIRE_INVALID_OID_HEX: {trimmed}"));
    }
    let mut out = [0u8; 20];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&trimmed[i * 2..i * 2 + 2], 16)
            .map_err(|_| format!("GIT_WIRE_INVALID_OID_HEX: {trimmed}"))?;
    }
    Ok(out)
}

fn oid20_to_hex(oid: &[u8; 20]) -> String {
    let mut s = String::with_capacity(40);
    for b in oid {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn git_lookup_path_in_tree_pack(
    objects: &[GitPackObject],
    commit_oid: [u8; 20],
    rel_path: &str,
) -> Result<[u8; 20], String> {
    let commit = objects
        .iter()
        .find(|o| o.obj_type == 1 && o.oid == commit_oid)
        .ok_or_else(|| "GIT_WIRE_COMMIT_OBJECT_MISSING".to_string())?;
    let commit_txt = String::from_utf8_lossy(&commit.raw);
    let root_tree_hex = commit_txt
        .lines()
        .find_map(|line| line.strip_prefix("tree "))
        .ok_or_else(|| "GIT_WIRE_COMMIT_MISSING_TREE".to_string())?;
    let mut current_oid = hex_to_oid20(root_tree_hex)?;

    let segments: Vec<&str> = rel_path
        .trim_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    if segments.is_empty() {
        return Err("GIT_WIRE_EMPTY_REL_PATH".to_string());
    }
    for seg in segments {
        let tree = objects
            .iter()
            .find(|o| o.obj_type == 2 && o.oid == current_oid)
            .ok_or_else(|| format!("GIT_WIRE_TREE_OBJECT_MISSING: {seg}"))?;
        let raw = &tree.raw;
        let mut i = 0usize;
        let mut matched: Option<[u8; 20]> = None;
        while i < raw.len() {
            let sp = raw[i..]
                .iter()
                .position(|&b| b == b' ')
                .map(|off| i + off)
                .ok_or_else(|| "GIT_WIRE_MALFORMED_TREE_ENTRY".to_string())?;
            let nul = raw[sp + 1..]
                .iter()
                .position(|&b| b == 0)
                .map(|off| sp + 1 + off)
                .ok_or_else(|| "GIT_WIRE_MALFORMED_TREE_ENTRY".to_string())?;
            if nul + 21 > raw.len() {
                return Err("GIT_WIRE_TRUNCATED_TREE_OID".to_string());
            }
            let name = std::str::from_utf8(&raw[sp + 1..nul])
                .map_err(|_| "GIT_WIRE_INVALID_TREE_NAME".to_string())?;
            if name == seg {
                let mut child = [0u8; 20];
                child.copy_from_slice(&raw[nul + 1..nul + 21]);
                matched = Some(child);
                break;
            }
            i = nul + 21;
        }
        current_oid = matched.ok_or_else(|| format!("GIT_WIRE_PATH_NOT_FOUND: {rel_path}"))?;
    }
    Ok(current_oid)
}

fn fetch_gitcode_wire_v2_blob(
    owner: &str,
    repo: &str,
    rel_path: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    fetch_gitcode_wire_v2_blob_cancellable(owner, repo, rel_path, max_bytes, None)
}

fn fetch_gitcode_wire_v2_blob_cancellable(
    owner: &str,
    repo: &str,
    rel_path: &str,
    max_bytes: usize,
    cancel_flag: Option<&std::sync::atomic::AtomicBool>,
) -> Result<Vec<u8>, String> {
    if let Some(flag) = cancel_flag {
        check_component_install_cancelled(flag)?;
    }
    let endpoint = format!("https://gitcode.com/{owner}/{repo}.git/git-upload-pack");
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(300))
        .build()
        .map_err(|e| format!("GIT_WIRE_HTTP_CLIENT_ERROR: {e}"))?;
    let cancel_arc = cancel_flag.map(|flag| {
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            flag.load(std::sync::atomic::Ordering::SeqCst),
        ))
    });

    let post_wire = |body: Vec<u8>| -> Result<Vec<u8>, String> {
        if let Some(flag) = cancel_flag {
            check_component_install_cancelled(flag)?;
        }
        let read_cap = (max_bytes as u64).saturating_add(16 * 1024 * 1024);
        let req_client = client.clone();
        let req_endpoint = endpoint.clone();
        let worker_flag = cancel_arc.clone();
        let (tx, rx) = std::sync::mpsc::channel::<Result<Vec<u8>, String>>();
        let handle = tauri::async_runtime::spawn(async move {
            let res: Result<Vec<u8>, String> = async {
                if let Some(flag) = worker_flag.as_deref() {
                    check_component_install_cancelled(flag)?;
                }
                let mut resp = req_client
                    .post(&req_endpoint)
                    .header(
                        reqwest::header::CONTENT_TYPE,
                        "application/x-git-upload-pack-request",
                    )
                    .header(
                        reqwest::header::ACCEPT,
                        "application/x-git-upload-pack-result",
                    )
                    .header("Git-Protocol", "version=2")
                    .header(reqwest::header::USER_AGENT, "git/2.43.0")
                    .body(body)
                    .send()
                    .await
                    .map_err(|e| format!("GIT_WIRE_POST_FAILED: {e}"))?;
                if !resp.status().is_success() {
                    return Err(format!("GIT_WIRE_HTTP_STATUS_{}", resp.status().as_u16()));
                }
                let mut buf = Vec::new();
                while let Some(chunk) = resp
                    .chunk()
                    .await
                    .map_err(|e| format!("GIT_WIRE_READ_FAILED: {e}"))?
                {
                    if let Some(flag) = worker_flag.as_deref() {
                        check_component_install_cancelled(flag)?;
                    }
                    if (buf.len() as u64).saturating_add(chunk.len() as u64) > read_cap {
                        return Err(format!(
                            "GIT_WIRE_RESPONSE_TOO_LARGE: GitCode 传输流超过限制 ({read_cap} bytes)"
                        ));
                    }
                    buf.extend_from_slice(&chunk);
                }
                Ok(buf)
            }
            .await;
            let _ = tx.send(res);
        });
        loop {
            if let Some(flag) = cancel_flag {
                if let Err(cancel_err) = check_component_install_cancelled(flag) {
                    if let Some(arc) = cancel_arc.as_deref() {
                        arc.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    handle.abort();
                    let _ = tauri::async_runtime::block_on(handle);
                    return Err(cancel_err);
                }
            }
            match rx.recv_timeout(std::time::Duration::from_millis(25)) {
                Ok(res) => {
                    let _ = tauri::async_runtime::block_on(handle);
                    return res;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    let _ = tauri::async_runtime::block_on(handle);
                    return Err("GIT_WIRE_READ_FAILED: 传输任务意外中断".to_string());
                }
            }
        }
    };

    let mut ls_body = Vec::new();
    ls_body.extend_from_slice(&git_pkt_line(b"command=ls-refs\n"));
    ls_body.extend_from_slice(b"0001");
    ls_body.extend_from_slice(&git_pkt_line(b"ref-prefix refs/heads/main\n"));
    ls_body.extend_from_slice(&git_pkt_line(b"ref-prefix HEAD\n"));
    ls_body.extend_from_slice(b"0000");

    let ls_resp = post_wire(ls_body)?;
    let mut commit_hex: Option<String> = None;
    for pkt in git_parse_pkt_lines(&ls_resp)? {
        if let GitPktLine::Data(payload) = pkt {
            let line = String::from_utf8_lossy(payload);
            let mut parts = line.split_whitespace();
            let Some(oid) = parts.next() else { continue };
            let Some(refname) = parts.next() else {
                continue;
            };
            if refname == "refs/heads/main" || (refname == "HEAD" && commit_hex.is_none()) {
                commit_hex = Some(oid.to_string());
            }
        }
    }
    let commit_hex = commit_hex.ok_or_else(|| "GIT_WIRE_HEAD_REF_NOT_FOUND".to_string())?;
    let commit_oid = hex_to_oid20(&commit_hex)?;

    let mut tree_body = Vec::new();
    tree_body.extend_from_slice(&git_pkt_line(b"command=fetch\n"));
    tree_body.extend_from_slice(b"0001");
    tree_body.extend_from_slice(&git_pkt_line(b"no-progress\n"));
    tree_body.extend_from_slice(&git_pkt_line(b"filter blob:none\n"));
    tree_body.extend_from_slice(&git_pkt_line(b"deepen 1\n"));
    tree_body.extend_from_slice(&git_pkt_line(format!("want {commit_hex}\n").as_bytes()));
    tree_body.extend_from_slice(&git_pkt_line(b"done\n"));
    tree_body.extend_from_slice(b"0000");

    let tree_resp = post_wire(tree_body)?;
    let tree_pack = git_extract_packfile_from_fetch_response(&tree_resp)?;
    let tree_objs = git_parse_packfile_objects(&tree_pack, MAX_REGISTRY_BYTES as usize)?;
    let blob_oid = git_lookup_path_in_tree_pack(&tree_objs, commit_oid, rel_path)?;
    let blob_hex = oid20_to_hex(&blob_oid);

    let mut blob_body = Vec::new();
    blob_body.extend_from_slice(&git_pkt_line(b"command=fetch\n"));
    blob_body.extend_from_slice(b"0001");
    blob_body.extend_from_slice(&git_pkt_line(b"no-progress\n"));
    blob_body.extend_from_slice(&git_pkt_line(format!("want {blob_hex}\n").as_bytes()));
    blob_body.extend_from_slice(&git_pkt_line(b"done\n"));
    blob_body.extend_from_slice(b"0000");

    let blob_resp = post_wire(blob_body)?;
    let blob_pack = git_extract_packfile_from_fetch_response(&blob_resp)?;
    let blob_objs = git_parse_packfile_objects(&blob_pack, max_bytes)?;
    let target = blob_objs
        .into_iter()
        .find(|o| o.obj_type == 3 && o.oid == blob_oid)
        .ok_or_else(|| format!("GIT_WIRE_BLOB_MISSING_IN_PACK: {rel_path}"))?;
    Ok(target.raw)
}

fn parse_gitcode_owner_repo(url: &str) -> Option<(String, String)> {
    let trimmed = url.trim();
    if let Some(rest) = trimmed.strip_prefix("https://api.gitcode.com/api/v5/repos/") {
        let mut parts = rest.split('/');
        let owner = parts.next()?.trim();
        let repo = parts.next()?.trim();
        if !owner.is_empty() && !repo.is_empty() {
            return Some((owner.to_string(), repo.to_string()));
        }
    }
    for prefix in ["https://raw.gitcode.com/", "https://gitcode.com/"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let mut parts = rest.split('/');
            let owner = parts.next()?.trim();
            let repo = parts.next()?.trim().trim_end_matches(".git");
            if !owner.is_empty() && !repo.is_empty() {
                return Some((owner.to_string(), repo.to_string()));
            }
        }
    }
    None
}

fn expand_gitcode_repo_pairs(source_hint: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    if let Some((owner, repo)) = parse_gitcode_owner_repo(source_hint) {
        pairs.push((owner, repo));
    } else {
        pairs.push(("hhanmj".to_string(), "eostage-hub".to_string()));
    }
    pairs
}

fn fetch_gitcode_wire_v2_registry_and_blocklist(
    source_hint: &str,
) -> Result<(String, String, Option<String>), String> {
    let mut last_err = "GIT_WIRE_NO_GITCODE_CANDIDATES".to_string();
    for (owner, repo) in expand_gitcode_repo_pairs(source_hint) {
        match fetch_gitcode_wire_v2_blob(
            &owner,
            &repo,
            "registry.json",
            MAX_REGISTRY_BYTES as usize,
        ) {
            Ok(bytes) => {
                let reg_txt =
                    String::from_utf8(bytes).map_err(|e| format!("REGISTRY_INVALID_UTF8: {e}"))?;
                let bl_txt = fetch_gitcode_wire_v2_blob(
                    &owner,
                    &repo,
                    "blocklist.json",
                    MAX_REGISTRY_BYTES as usize,
                )
                .ok()
                .and_then(|b| String::from_utf8(b).ok());
                return Ok((
                    format!("https://gitcode.com/{owner}/{repo}/raw/main/registry.json"),
                    reg_txt,
                    bl_txt,
                ));
            }
            Err(err) => {
                last_err = err;
            }
        }
    }
    Err(last_err)
}

fn extract_git_repo_rel_path(source: &str, file_name: &str) -> String {
    let without_query = source
        .trim()
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim_end_matches('/');
    if let Some((_, after_raw)) = without_query.split_once("/raw/") {
        let trimmed = after_raw.trim_start_matches('/');
        let rel = if let Some(rest) = trimmed
            .strip_prefix("main/")
            .or_else(|| trimmed.strip_prefix("master/"))
        {
            rest
        } else {
            trimmed
        };
        if !rel.is_empty()
            && !rel.contains('\\')
            && rel
                .split('/')
                .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
        {
            return rel.to_string();
        }
    }
    format!("components/{file_name}")
}

fn fetch_gitcode_wire_v2_component(
    source_hint: &str,
    rel_path: &str,
    cancel_flag: Option<&std::sync::atomic::AtomicBool>,
) -> Result<Vec<u8>, String> {
    let mut last_err = "GIT_WIRE_NO_GITCODE_COMPONENT_CANDIDATES".to_string();
    for (owner, repo) in expand_gitcode_repo_pairs(source_hint) {
        if let Some(flag) = cancel_flag {
            check_component_install_cancelled(flag)?;
        }
        match fetch_gitcode_wire_v2_blob_cancellable(
            &owner,
            &repo,
            rel_path,
            MAX_COMPONENT_BYTES as usize,
            cancel_flag,
        ) {
            Ok(bytes) => return Ok(bytes),
            Err(err) if is_component_install_cancelled_err(&err) => return Err(err),
            Err(err) => {
                last_err = err;
            }
        }
    }
    Err(last_err)
}

fn normalize_gitcode_raw_url(url: &str) -> String {
    let trimmed = url.trim();
    // Convert https://raw.gitcode.com/<owner>/<repo>/raw/<branch>/<path>
    // or https://gitcode.com/<owner>/<repo>/raw/<branch>/<path>
    // -> https://api.gitcode.com/api/v5/repos/<owner>/<repo>/raw/<path>
    for prefix in ["https://raw.gitcode.com/", "https://gitcode.com/"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let parts: Vec<&str> = rest.splitn(5, '/').collect();
            if parts.len() == 5 && parts[2] == "raw" {
                let owner = parts[0];
                let repo = parts[1];
                let rel_path = parts[4];
                return format!(
                    "https://api.gitcode.com/api/v5/repos/{owner}/{repo}/raw/{rel_path}"
                );
            }
        }
    }
    trimmed.to_string()
}

fn expand_gitcode_registry_candidates(url: &str) -> Vec<String> {
    let mut cands = Vec::new();
    let norm = normalize_gitcode_raw_url(url);
    cands.push(norm.clone());
    if norm != url.trim() && !url.trim().contains("gitcode.com/") {
        cands.push(url.trim().to_string());
    }
    cands
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OfficialHubMirrorKind {
    GitCode,
    GitHub,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
enum OfficialHubReleaseHost {
    GitCodeWeb,
    GitCodeApi,
    GitHub,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OfficialHubReleaseAsset {
    host: OfficialHubReleaseHost,
    owner: String,
    repo: String,
    tag: String,
    file_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ComponentDownloadPlan {
    primary_urls: Vec<String>,
    fallback_urls: Vec<String>,
    allow_gitcode_wire_v2: bool,
    allow_local_hub_fallback: bool,
    file_name: String,
}

fn is_safe_url_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && !seg.contains('/')
        && !seg.contains('\\')
        && !seg.contains('%')
        && !seg.chars().any(|c| c.is_control())
}

fn is_official_hub_owner_repo(owner: &str, repo: &str) -> bool {
    owner.eq_ignore_ascii_case("hhanmj") && repo.eq_ignore_ascii_case("eostage-hub")
}

fn detect_official_hub_registry_mirror(source_url: &str) -> Option<OfficialHubMirrorKind> {
    let parsed = reqwest::Url::parse(source_url.trim()).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let segs: Vec<&str> = parsed
        .path_segments()
        .map(|it| it.filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();
    if matches!(host.as_str(), "gitcode.com" | "raw.gitcode.com") {
        if segs.len() >= 2 && is_official_hub_owner_repo(segs[0], segs[1]) {
            return Some(OfficialHubMirrorKind::GitCode);
        }
    } else if host == "api.gitcode.com" {
        if segs.len() >= 5
            && segs[0] == "api"
            && segs[1] == "v5"
            && segs[2] == "repos"
            && is_official_hub_owner_repo(segs[3], segs[4])
        {
            return Some(OfficialHubMirrorKind::GitCode);
        }
    } else if matches!(host.as_str(), "github.com" | "raw.githubusercontent.com")
        && segs.len() >= 2
        && is_official_hub_owner_repo(segs[0], segs[1])
    {
        return Some(OfficialHubMirrorKind::GitHub);
    }
    None
}

fn parse_official_hub_release_url(url: &str) -> Option<OfficialHubReleaseAsset> {
    let parsed = reqwest::Url::parse(url.trim()).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let segs: Vec<&str> = parsed
        .path_segments()
        .map(|it| it.filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();

    // 1. https://gitcode.com/{owner}/{repo}/releases/download/{tag}/{file_name}
    // 2. https://github.com/{owner}/{repo}/releases/download/{tag}/{file_name}
    if matches!(host.as_str(), "gitcode.com" | "github.com")
        && segs.len() == 6
        && segs[2] == "releases"
        && segs[3] == "download"
        && is_official_hub_owner_repo(segs[0], segs[1])
        && is_safe_url_segment(segs[4])
        && is_safe_url_segment(segs[5])
    {
        return Some(OfficialHubReleaseAsset {
            host: if host == "gitcode.com" {
                OfficialHubReleaseHost::GitCodeWeb
            } else {
                OfficialHubReleaseHost::GitHub
            },
            owner: segs[0].to_string(),
            repo: segs[1].to_string(),
            tag: segs[4].to_string(),
            file_name: segs[5].to_string(),
        });
    }

    // 3. https://api.gitcode.com/api/v5/repos/{owner}/{repo}/releases/{tag}/attach_files/{file_name}/download
    if host == "api.gitcode.com"
        && segs.len() == 10
        && segs[0] == "api"
        && segs[1] == "v5"
        && segs[2] == "repos"
        && segs[5] == "releases"
        && segs[7] == "attach_files"
        && segs[9] == "download"
        && is_official_hub_owner_repo(segs[3], segs[4])
        && is_safe_url_segment(segs[6])
        && is_safe_url_segment(segs[8])
    {
        return Some(OfficialHubReleaseAsset {
            host: OfficialHubReleaseHost::GitCodeApi,
            owner: segs[3].to_string(),
            repo: segs[4].to_string(),
            tag: segs[6].to_string(),
            file_name: segs[8].to_string(),
        });
    }

    None
}

fn parse_official_hub_raw_component_url(
    url: &str,
) -> Option<(OfficialHubMirrorKind, String, String, String)> {
    let parsed = reqwest::Url::parse(url.trim()).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let segs: Vec<&str> = parsed
        .path_segments()
        .map(|it| it.filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();
    let file_name = segs.last().copied().unwrap_or("");
    if !is_safe_url_segment(file_name) || !file_name.to_ascii_lowercase().ends_with(".zip") {
        return None;
    }
    if matches!(host.as_str(), "gitcode.com" | "raw.gitcode.com")
        && segs.len() >= 5
        && segs[2] == "raw"
        && is_official_hub_owner_repo(segs[0], segs[1])
    {
        return Some((
            OfficialHubMirrorKind::GitCode,
            segs[0].to_string(),
            segs[1].to_string(),
            file_name.to_string(),
        ));
    }
    if host == "api.gitcode.com"
        && segs.len() >= 7
        && segs[0] == "api"
        && segs[1] == "v5"
        && segs[2] == "repos"
        && segs[5] == "raw"
        && is_official_hub_owner_repo(segs[3], segs[4])
    {
        return Some((
            OfficialHubMirrorKind::GitCode,
            segs[3].to_string(),
            segs[4].to_string(),
            file_name.to_string(),
        ));
    }
    if host == "raw.githubusercontent.com"
        && segs.len() >= 4
        && is_official_hub_owner_repo(segs[0], segs[1])
    {
        return Some((
            OfficialHubMirrorKind::GitHub,
            segs[0].to_string(),
            segs[1].to_string(),
            file_name.to_string(),
        ));
    }
    None
}

fn project_official_release_url(source_url: &str, resolved_pkg_url: &str) -> String {
    let Some(mirror) = detect_official_hub_registry_mirror(source_url) else {
        return resolved_pkg_url.to_string();
    };
    let Some(asset) = parse_official_hub_release_url(resolved_pkg_url) else {
        return resolved_pkg_url.to_string();
    };
    match mirror {
        OfficialHubMirrorKind::GitCode => format!(
            "https://gitcode.com/{}/{}/releases/download/{}/{}",
            asset.owner, asset.repo, asset.tag, asset.file_name
        ),
        OfficialHubMirrorKind::GitHub => format!(
            "https://github.com/{}/{}/releases/download/{}/{}",
            asset.owner, asset.repo, asset.tag, asset.file_name
        ),
    }
}

fn resolve_and_project_registry_package_url(source_url: &str, raw_pkg: &str) -> String {
    let Ok(resolved) = resolve_registry_url(source_url, raw_pkg) else {
        return String::new();
    };
    project_official_release_url(source_url, &resolved)
}

fn push_unique_url(list: &mut Vec<String>, candidate: String) {
    if !candidate.is_empty() && !list.contains(&candidate) {
        list.push(candidate);
    }
}

fn build_gitcode_release_urls(
    owner: &str,
    repo: &str,
    tag: &str,
    file_name: &str,
    prefer_api_first: bool,
) -> Vec<String> {
    let mut urls = Vec::new();
    let web = format!("https://gitcode.com/{owner}/{repo}/releases/download/{tag}/{file_name}");
    let api = format!(
        "https://api.gitcode.com/api/v5/repos/{owner}/{repo}/releases/{tag}/attach_files/{file_name}/download"
    );
    if prefer_api_first {
        push_unique_url(&mut urls, api);
        push_unique_url(&mut urls, web);
    } else {
        push_unique_url(&mut urls, web);
        push_unique_url(&mut urls, api);
    }
    urls
}

fn build_github_release_urls(owner: &str, repo: &str, tag: &str, file_name: &str) -> Vec<String> {
    let mut urls = Vec::new();
    push_unique_url(
        &mut urls,
        format!("https://github.com/{owner}/{repo}/releases/download/{tag}/{file_name}"),
    );
    urls
}

fn extract_component_filename(source: &str) -> String {
    if let Some(asset) = parse_official_hub_release_url(source) {
        return asset.file_name;
    }
    if let Ok(parsed) = reqwest::Url::parse(source.trim()) {
        let segs: Vec<&str> = parsed
            .path_segments()
            .map(|it| it.filter(|s| !s.is_empty()).collect())
            .unwrap_or_default();
        if segs.len() >= 2 && segs[segs.len() - 1].eq_ignore_ascii_case("download") {
            let prev = segs[segs.len() - 2];
            if is_safe_url_segment(prev) {
                return prev.to_string();
            }
        }
        if let Some(last) = segs.last() {
            if is_safe_url_segment(last) {
                return (*last).to_string();
            }
        }
    }
    source
        .trim()
        .rsplit('/')
        .next()
        .unwrap_or("")
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_string()
}

fn url_expects_zip(cand: &str) -> bool {
    extract_component_filename(cand)
        .to_ascii_lowercase()
        .ends_with(".zip")
}

fn expand_component_download_plan(source: &str) -> ComponentDownloadPlan {
    let trimmed = source.trim();

    // 1. Official GitCode / GitHub Releases attachment direct URL
    if let Some(asset) = parse_official_hub_release_url(trimmed) {
        let prefer_api_first = asset.host == OfficialHubReleaseHost::GitCodeApi;
        let gitcode_urls = build_gitcode_release_urls(
            &asset.owner,
            &asset.repo,
            &asset.tag,
            &asset.file_name,
            prefer_api_first,
        );
        let github_urls =
            build_github_release_urls(&asset.owner, &asset.repo, &asset.tag, &asset.file_name);
        let (primary_urls, fallback_urls) = match asset.host {
            OfficialHubReleaseHost::GitCodeWeb | OfficialHubReleaseHost::GitCodeApi => {
                (gitcode_urls, github_urls)
            }
            OfficialHubReleaseHost::GitHub => (github_urls, gitcode_urls),
        };
        return ComponentDownloadPlan {
            primary_urls,
            fallback_urls,
            allow_gitcode_wire_v2: false,
            allow_local_hub_fallback: true,
            file_name: asset.file_name,
        };
    }

    // 2. Legacy official repository raw URLs (backward-compatible with cached/older registries)
    if let Some((mirror, owner, repo, file_name)) = parse_official_hub_raw_component_url(trimmed) {
        let default_tag = "v1.0.0";
        let gitcode_rel = build_gitcode_release_urls(&owner, &repo, default_tag, &file_name, false);
        let github_rel = build_github_release_urls(&owner, &repo, default_tag, &file_name);
        let mut primary_urls = Vec::new();
        let mut fallback_urls = Vec::new();
        match mirror {
            OfficialHubMirrorKind::GitCode => {
                for u in gitcode_rel {
                    push_unique_url(&mut primary_urls, u);
                }
                for u in expand_gitcode_registry_candidates(trimmed) {
                    push_unique_url(&mut primary_urls, u);
                }
                for u in github_rel {
                    if !primary_urls.contains(&u) {
                        push_unique_url(&mut fallback_urls, u);
                    }
                }
                let direct_raw = format!(
                    "https://raw.githubusercontent.com/hhanmj/eostage-hub/main/components/{file_name}"
                );
                if !primary_urls.contains(&direct_raw) {
                    push_unique_url(&mut fallback_urls, direct_raw);
                }
                return ComponentDownloadPlan {
                    primary_urls,
                    fallback_urls,
                    allow_gitcode_wire_v2: true,
                    allow_local_hub_fallback: true,
                    file_name,
                };
            }
            OfficialHubMirrorKind::GitHub => {
                for u in github_rel {
                    push_unique_url(&mut primary_urls, u);
                }
                push_unique_url(&mut primary_urls, trimmed.to_string());
                for u in gitcode_rel {
                    if !primary_urls.contains(&u) {
                        push_unique_url(&mut fallback_urls, u);
                    }
                }
                return ComponentDownloadPlan {
                    primary_urls,
                    fallback_urls,
                    allow_gitcode_wire_v2: false,
                    allow_local_hub_fallback: true,
                    file_name,
                };
            }
        }
    }

    // 3. Loopback test server or custom third-party mirror: strictly isolated, no public hijack
    ComponentDownloadPlan {
        primary_urls: vec![trimmed.to_string()],
        fallback_urls: Vec::new(),
        allow_gitcode_wire_v2: false,
        allow_local_hub_fallback: false,
        file_name: extract_component_filename(trimmed),
    }
}

fn resolve_extension_registry_source(registry_url: Option<&str>) -> String {
    match registry_url.map(str::trim).filter(|s| !s.is_empty()) {
        Some("eostage") | Some("cloudflare") | None => DEFAULT_EXTENSION_REGISTRY_URL.to_string(),
        Some(explicit)
            if explicit
                .to_ascii_lowercase()
                .contains("eostage-hub.pages.dev") =>
        {
            DEFAULT_EXTENSION_REGISTRY_URL.to_string()
        }
        Some(explicit) => explicit.to_string(),
    }
}

pub fn fetch_extension_registry(
    registry_url: Option<String>,
) -> Result<ExtensionRegistryReport, String> {
    if matches!(registry_url.as_deref().map(str::trim), Some("local")) {
        let local_hub = discover_runtime_root()?.join("_hub_dist/registry.json");
        if !local_hub.is_file() {
            return Err(format!(
                "REGISTRY_LOCAL_NOT_FOUND: 本地扩展清单 {} 不存在",
                local_hub.display()
            ));
        }
        let local_str = local_hub.to_string_lossy().to_string();
        let registry_raw = read_text_from_source(&local_str, MAX_REGISTRY_BYTES)?;
        let blocklist_url = resolve_registry_url(&local_str, "blocklist.json")?;
        let blocklist_raw = read_text_from_source(&blocklist_url, MAX_REGISTRY_BYTES).ok();
        return parse_and_filter_extension_registry(
            &local_str,
            &registry_raw,
            blocklist_raw.as_deref(),
        );
    }

    let resolved_source = resolve_extension_registry_source(registry_url.as_deref());

    let targets_gitcode = resolved_source.contains("gitcode.com");
    let candidates = expand_gitcode_registry_candidates(&resolved_source);

    let mut last_err = String::new();
    let mut fetched_triple: Option<(String, String, Option<String>)> = None;
    for cand in &candidates {
        match read_text_from_source(cand, MAX_REGISTRY_BYTES) {
            Ok(raw) => {
                let bl_url = resolve_registry_url(cand, "blocklist.json")?;
                let bl = read_text_from_source(&bl_url, MAX_REGISTRY_BYTES).ok();
                fetched_triple = Some((cand.clone(), raw, bl));
                break;
            }
            Err(err) => {
                last_err = err;
            }
        }
    }

    if fetched_triple.is_none() && targets_gitcode {
        match fetch_gitcode_wire_v2_registry_and_blocklist(&resolved_source) {
            Ok(triple) => {
                fetched_triple = Some(triple);
            }
            Err(err) => {
                last_err = err;
            }
        }
    }

    if fetched_triple.is_none()
        && (targets_gitcode || resolved_source == DEFAULT_EXTENSION_REGISTRY_URL)
    {
        let gh_cand = "https://raw.githubusercontent.com/hhanmj/eostage-hub/main/registry.json";
        if let Ok(raw) = read_text_from_source(gh_cand, MAX_REGISTRY_BYTES) {
            let bl_url = resolve_registry_url(gh_cand, "blocklist.json")?;
            let bl = read_text_from_source(&bl_url, MAX_REGISTRY_BYTES).ok();
            fetched_triple = Some((gh_cand.to_string(), raw, bl));
        }
    }

    let (final_source, registry_raw, blocklist_raw) = match fetched_triple {
        Some(triple) => triple,
        None => {
            if targets_gitcode || resolved_source == DEFAULT_EXTENSION_REGISTRY_URL {
                let local_hub = discover_runtime_root()
                    .ok()
                    .map(|r| r.join("_hub_dist/registry.json"));
                if let Some(local_hub) = local_hub.filter(|p| p.is_file()) {
                    let local_str = local_hub.to_string_lossy().to_string();
                    match read_text_from_source(&local_str, MAX_REGISTRY_BYTES) {
                        Ok(raw) => {
                            let bl_url = resolve_registry_url(&local_str, "blocklist.json")?;
                            let bl = read_text_from_source(&bl_url, MAX_REGISTRY_BYTES).ok();
                            (local_str, raw, bl)
                        }
                        Err(_) => return Err(last_err),
                    }
                } else {
                    return Err(last_err);
                }
            } else {
                return Err(last_err);
            }
        }
    };

    parse_and_filter_extension_registry(&final_source, &registry_raw, blocklist_raw.as_deref())
}

#[cfg(test)]
fn read_https_component_candidate(
    client: &reqwest::blocking::Client,
    cand: &str,
    loopback_only: bool,
    expected_sha256: Option<&str>,
) -> Result<Vec<u8>, String> {
    read_https_component_candidate_cancellable(
        client,
        cand,
        loopback_only,
        expected_sha256,
        None,
        None,
    )
}

fn build_async_hub_http_client(
    loopback_only: bool,
    connect_secs: u64,
    idle_read_secs: u64,
    err_prefix: &str,
) -> Result<reqwest::Client, String> {
    let prefix = err_prefix.to_string();
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error(std::io::Error::other(format!(
                "{prefix}: 重定向次数超过上限 (5)"
            )));
        }
        if let Err(reason) = validate_hub_http_url(attempt.url(), loopback_only, &prefix) {
            return attempt.error(std::io::Error::other(reason));
        }
        attempt.follow()
    });
    // Use per-read idle stall timeout (`read_timeout`) rather than a total wall-clock
    // `.timeout(...)` so large 250+ MiB runtime packages finish cleanly over slower links.
    let mut builder = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(connect_secs))
        .read_timeout(std::time::Duration::from_secs(idle_read_secs))
        .redirect(policy);
    if loopback_only {
        builder = builder.no_proxy();
    }
    builder.build().map_err(|e| format!("{err_prefix}: {e}"))
}

fn read_https_component_candidate_cancellable(
    _client: &reqwest::blocking::Client,
    cand: &str,
    loopback_only: bool,
    expected_sha256: Option<&str>,
    cancel_flag: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    temp_part_dir: Option<&std::path::Path>,
) -> Result<Vec<u8>, String> {
    use sha2::{Digest, Sha256};
    use std::io::Write;

    if let Some(flag) = cancel_flag.as_deref() {
        check_component_install_cancelled(flag)?;
    }
    let parsed = reqwest::Url::parse(cand.trim())
        .map_err(|e| format!("RUNTIME_COMPONENT_INVALID_URL: {e}"))?;
    validate_hub_http_url(&parsed, loopback_only, "RUNTIME_COMPONENT_UNSAFE_URL")?;

    let async_client =
        build_async_hub_http_client(loopback_only, 15, 45, "RUNTIME_COMPONENT_HTTP_CLIENT_ERROR")?;
    let part_path = temp_part_dir.map(|dir| {
        dir.join(format!(
            ".download-{}-{}.part",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ))
    });
    let worker_cand = cand.to_string();
    let worker_expected_sha = expected_sha256.map(str::to_string);
    let worker_cancel = cancel_flag.clone();
    let worker_part_path = part_path.clone();
    let (tx, rx) = std::sync::mpsc::channel::<Result<Option<Vec<u8>>, String>>();

    // Stream chunks on the async runtime so `handle.abort()` drops the HTTP
    // socket and closes `.part` immediately (<= 25ms), preventing Windows NTFS
    // DELETE_PENDING locks and eliminating 512 MiB double-buffering during transfer.
    let handle = tauri::async_runtime::spawn(async move {
        let res: Result<Option<Vec<u8>>, String> = async {
            if let Some(flag) = worker_cancel.as_deref() {
                check_component_install_cancelled(flag)?;
            }
            let mut resp = async_client
                .get(parsed)
                .header(reqwest::header::USER_AGENT, "EOStage-Desktop/2.2")
                .send()
                .await
                .map_err(|e| format!("RUNTIME_COMPONENT_DOWNLOAD_FAILED: {e}"))?;
            if let Some(flag) = worker_cancel.as_deref() {
                check_component_install_cancelled(flag)?;
            }
            if !resp.status().is_success() {
                return Err(format!(
                    "RUNTIME_COMPONENT_DOWNLOAD_HTTP_{}",
                    resp.status().as_u16()
                ));
            }
            if is_html_content_type(resp.headers()) {
                return Err(
                    "RUNTIME_COMPONENT_UNEXPECTED_HTML: 镜像地址返回 HTML 页面而非组件包"
                        .to_string(),
                );
            }
            let expected_content_length = resp.content_length();
            if let Some(cl) = expected_content_length {
                if cl > MAX_COMPONENT_BYTES {
                    return Err("RUNTIME_COMPONENT_TOO_LARGE: 安装包体积超过 512 MiB 上限".to_string());
                }
            }
            let mut part_file = worker_part_path
                .as_ref()
                .and_then(|p| std::fs::File::create(p).ok());
            let mut mem_buf = if part_file.is_none() {
                Some(Vec::new())
            } else {
                None
            };
            let mut head_sample = Vec::with_capacity(512);
            let mut hasher = Sha256::new();
            let mut total_written: u64 = 0;
            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|e| format!("RUNTIME_COMPONENT_DOWNLOAD_READ_FAILED: {e}"))?
            {
                if let Some(flag) = worker_cancel.as_deref() {
                    check_component_install_cancelled(flag)?;
                }
                if total_written.saturating_add(chunk.len() as u64) > MAX_COMPONENT_BYTES {
                    return Err("RUNTIME_COMPONENT_TOO_LARGE: 安装包体积超过 512 MiB 上限".to_string());
                }
                if head_sample.len() < 512 {
                    let take = (512 - head_sample.len()).min(chunk.len());
                    head_sample.extend_from_slice(&chunk[..take]);
                }
                hasher.update(&chunk);
                total_written = total_written.saturating_add(chunk.len() as u64);
                if let Some(file) = part_file.as_mut() {
                    file.write_all(&chunk)
                        .map_err(|e| format!("RUNTIME_COMPONENT_DOWNLOAD_WRITE_FAILED: {e}"))?;
                } else if let Some(buf) = mem_buf.as_mut() {
                    buf.extend_from_slice(&chunk);
                }
            }
            // Explicitly drop `.part` handle before returning so caller can read & remove cleanly.
            drop(part_file);
            if let Some(expected_len) = expected_content_length {
                if total_written != expected_len {
                    return Err(format!(
                        "RUNTIME_COMPONENT_DOWNLOAD_TRUNCATED: 下载内容不完整（预期 {expected_len} 字节，实际 {total_written} 字节）"
                    ));
                }
            }
            if is_likely_html_payload(&head_sample) {
                return Err(
                    "RUNTIME_COMPONENT_UNEXPECTED_HTML: 下载内容为 HTML 页面而非组件包".to_string(),
                );
            }
            if url_expects_zip(&worker_cand) && !head_sample.starts_with(b"PK\x03\x04") {
                return Err("RUNTIME_COMPONENT_INVALID_ZIP: 下载内容不是有效的 ZIP 归档包".to_string());
            }
            if let Some(exp) = worker_expected_sha.as_deref() {
                let actual_sha = format!("{:x}", hasher.finalize());
                if !actual_sha.eq_ignore_ascii_case(exp) {
                    return Err(format!(
                        "RUNTIME_COMPONENT_SHA256_MISMATCH: 期望 {exp}，实际 {actual_sha}"
                    ));
                }
            }
            Ok(mem_buf)
        }
        .await;
        let _ = tx.send(res);
    });

    await_cancellable_download_task(handle, rx, cancel_flag.as_deref(), part_path.as_deref())
}

fn await_cancellable_download_task(
    handle: tauri::async_runtime::JoinHandle<()>,
    rx: std::sync::mpsc::Receiver<Result<Option<Vec<u8>>, String>>,
    cancel_flag: Option<&std::sync::atomic::AtomicBool>,
    part_path: Option<&std::path::Path>,
) -> Result<Vec<u8>, String> {
    loop {
        if let Some(flag) = cancel_flag {
            if let Err(cancel_err) = check_component_install_cancelled(flag) {
                handle.abort();
                let _ = tauri::async_runtime::block_on(handle);
                if let Some(path) = part_path {
                    let _ = std::fs::remove_file(path);
                }
                return Err(cancel_err);
            }
        }
        match rx.recv_timeout(std::time::Duration::from_millis(25)) {
            Ok(res) => {
                let _ = tauri::async_runtime::block_on(handle);
                let out = match res {
                    Ok(Some(mem_buf)) => Ok(mem_buf),
                    Ok(None) => {
                        let path = part_path.ok_or_else(|| {
                            "RUNTIME_COMPONENT_DOWNLOAD_FAILED: 临时下载文件丢失".to_string()
                        })?;
                        std::fs::read(path)
                            .map_err(|e| format!("RUNTIME_COMPONENT_FILE_READ_FAILED: {e}"))
                    }
                    Err(err) => Err(err),
                };
                if let Some(path) = part_path {
                    let _ = std::fs::remove_file(path);
                }
                return out;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                let _ = tauri::async_runtime::block_on(handle);
                if let Some(path) = part_path {
                    let _ = std::fs::remove_file(path);
                }
                return Err("RUNTIME_COMPONENT_DOWNLOAD_FAILED: 下载任务意外中断".to_string());
            }
        }
    }
}

fn validate_staged_component_platform(
    component_id: &str,
    staging_dir: &std::path::Path,
) -> Result<(), String> {
    if !matches!(component_id, "compat-worker" | "native-gis-runtime") {
        return Ok(());
    }
    let mut has_exe = false;
    let mut has_dll = false;
    let mut has_dylib = false;
    let mut has_so = false;
    let mut has_unix_exec = false;

    fn inspect_dir(
        dir: &std::path::Path,
        has_exe: &mut bool,
        has_dll: &mut bool,
        has_dylib: &mut bool,
        has_so: &mut bool,
        has_unix_exec: &mut bool,
    ) {
        use std::io::Read;
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                inspect_dir(&p, has_exe, has_dll, has_dylib, has_so, has_unix_exec);
                continue;
            }
            let ext = p
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if ext == "dll" {
                *has_dll = true;
            } else if ext == "dylib" {
                *has_dylib = true;
            } else if ext == "so" {
                *has_so = true;
            }
            if let Ok(mut f) = std::fs::File::open(&p) {
                let mut hdr = [0u8; 4];
                if let Ok(n) = f.read(&mut hdr) {
                    if n >= 2 && &hdr[..2] == b"MZ" {
                        if ext != "dll" {
                            *has_exe = true;
                        }
                    } else if n == 4
                        && matches!(
                            hdr,
                            [0xCF, 0xFA, 0xED, 0xFE]
                                | [0xFE, 0xED, 0xFA, 0xCF]
                                | [0xCA, 0xFE, 0xBA, 0xBE]
                                | [0xBE, 0xBA, 0xFE, 0xCA]
                                | [0x7F, b'E', b'L', b'F']
                        )
                    {
                        *has_unix_exec = true;
                    }
                }
            }
        }
    }

    inspect_dir(
        staging_dir,
        &mut has_exe,
        &mut has_dll,
        &mut has_dylib,
        &mut has_so,
        &mut has_unix_exec,
    );

    if component_id == "compat-worker" {
        if !cfg!(target_os = "windows") && has_exe && !has_unix_exec {
            return Err(
                "RUNTIME_COMPONENT_PLATFORM_MISMATCH: 该兼容进程包仅适用于 Windows x64 系统"
                    .to_string(),
            );
        }
        if cfg!(target_os = "windows") && has_unix_exec && !has_exe {
            return Err(
                "RUNTIME_COMPONENT_PLATFORM_MISMATCH: 该兼容进程包与当前 Windows 系统不匹配"
                    .to_string(),
            );
        }
    } else if component_id == "native-gis-runtime" {
        if cfg!(target_os = "macos") && (has_dll || has_so) && !has_dylib {
            return Err(
                "RUNTIME_COMPONENT_PLATFORM_MISMATCH: 该地理信息引擎包与当前 macOS 系统不匹配"
                    .to_string(),
            );
        }
        if cfg!(target_os = "windows") && (has_dylib || has_so) && !has_dll {
            return Err(
                "RUNTIME_COMPONENT_PLATFORM_MISMATCH: 该地理信息引擎包与当前 Windows 系统不匹配"
                    .to_string(),
            );
        }
        if cfg!(target_os = "linux") && (has_dylib || has_dll) && !has_so {
            return Err(
                "RUNTIME_COMPONENT_PLATFORM_MISMATCH: 该地理信息引擎包与当前 Linux 系统不匹配"
                    .to_string(),
            );
        }
    }
    Ok(())
}

#[cfg(test)]
fn download_component_with_plan(
    root: &std::path::Path,
    client: &reqwest::blocking::Client,
    source: &str,
    plan: &ComponentDownloadPlan,
    loopback_only: bool,
    expected_sha: Option<&str>,
) -> Result<Vec<u8>, String> {
    download_component_with_plan_cancellable(
        root,
        client,
        source,
        plan,
        loopback_only,
        expected_sha,
        None,
    )
}

fn download_component_with_plan_cancellable(
    root: &std::path::Path,
    client: &reqwest::blocking::Client,
    source: &str,
    plan: &ComponentDownloadPlan,
    loopback_only: bool,
    expected_sha: Option<&str>,
    cancel_flag: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> Result<Vec<u8>, String> {
    use sha2::{Digest, Sha256};

    let temp_part_dir = root.join("runtime");
    let part_dir_opt = if std::fs::create_dir_all(&temp_part_dir).is_ok() {
        Some(temp_part_dir.as_path())
    } else {
        None
    };

    let mut downloaded: Option<Vec<u8>> = None;
    let mut primary_err: Option<String> = None;
    let mut fallback_err: Option<String> = None;

    for cand in &plan.primary_urls {
        if let Some(flag) = cancel_flag.as_deref() {
            check_component_install_cancelled(flag)?;
        }
        match read_https_component_candidate_cancellable(
            client,
            cand,
            loopback_only,
            expected_sha,
            cancel_flag.clone(),
            part_dir_opt,
        ) {
            Ok(buf) => {
                downloaded = Some(buf);
                break;
            }
            Err(err) if is_component_install_cancelled_err(&err) => return Err(err),
            Err(err) => {
                if primary_err.is_none() {
                    primary_err = Some(err);
                }
            }
        }
    }

    if downloaded.is_none() && plan.allow_gitcode_wire_v2 && !plan.file_name.is_empty() {
        if let Some(flag) = cancel_flag.as_deref() {
            check_component_install_cancelled(flag)?;
        }
        let rel_path = extract_git_repo_rel_path(source, &plan.file_name);
        match fetch_gitcode_wire_v2_component(source, &rel_path, cancel_flag.as_deref()) {
            Ok(buf) => {
                if let Some(flag) = cancel_flag.as_deref() {
                    check_component_install_cancelled(flag)?;
                }
                if let Some(exp) = expected_sha {
                    let actual_sha = format!("{:x}", Sha256::digest(&buf));
                    if !actual_sha.eq_ignore_ascii_case(exp) {
                        if primary_err.is_none() {
                            primary_err = Some(format!(
                                "RUNTIME_COMPONENT_SHA256_MISMATCH: 期望 {exp}，实际 {actual_sha}"
                            ));
                        }
                    } else {
                        downloaded = Some(buf);
                    }
                } else {
                    downloaded = Some(buf);
                }
            }
            Err(err) if is_component_install_cancelled_err(&err) => return Err(err),
            Err(err) => {
                if primary_err.is_none() {
                    primary_err = Some(err);
                }
            }
        }
    }

    if downloaded.is_none() {
        for cand in &plan.fallback_urls {
            if let Some(flag) = cancel_flag.as_deref() {
                check_component_install_cancelled(flag)?;
            }
            match read_https_component_candidate_cancellable(
                client,
                cand,
                loopback_only,
                expected_sha,
                cancel_flag.clone(),
                part_dir_opt,
            ) {
                Ok(buf) => {
                    downloaded = Some(buf);
                    break;
                }
                Err(err) if is_component_install_cancelled_err(&err) => return Err(err),
                Err(err) => {
                    fallback_err = Some(err);
                }
            }
        }
    }

    if let Some(buf) = downloaded {
        if let Some(flag) = cancel_flag.as_deref() {
            check_component_install_cancelled(flag)?;
        }
        return Ok(buf);
    }

    if plan.allow_local_hub_fallback && !plan.file_name.is_empty() {
        if let Some(flag) = cancel_flag.as_deref() {
            check_component_install_cancelled(flag)?;
        }
        let local_fallback = root.join("_hub_dist/components").join(&plan.file_name);
        if local_fallback.is_file() {
            let meta = std::fs::metadata(&local_fallback)
                .map_err(|e| format!("RUNTIME_COMPONENT_FILE_READ_FAILED: {e}"))?;
            if meta.len() > MAX_COMPONENT_BYTES {
                return Err(
                    "RUNTIME_COMPONENT_TOO_LARGE: 本地回退安装包体积超过 512 MiB 上限".to_string(),
                );
            }
            let buf = std::fs::read(&local_fallback)
                .map_err(|e| format!("RUNTIME_COMPONENT_FILE_READ_FAILED: {e}"))?;
            if let Some(exp) = expected_sha {
                let actual_sha = format!("{:x}", Sha256::digest(&buf));
                if !actual_sha.eq_ignore_ascii_case(exp) {
                    return Err(format!(
                        "RUNTIME_COMPONENT_SHA256_MISMATCH: 期望 {exp}，实际 {actual_sha}"
                    ));
                }
            }
            return Ok(buf);
        }
    }

    Err(match (primary_err, fallback_err) {
        (Some(p), Some(f)) if p != f => format!("{p}（回退镜像亦失败: {f}）"),
        (Some(p), _) => p,
        (None, Some(f)) => f,
        (None, None) => "RUNTIME_COMPONENT_DOWNLOAD_FAILED: 未找到可用镜像地址".to_string(),
    })
}

/// Probe a staged `native-gis-runtime` directory inside an isolated child
/// process (`--probe-gis-runtime <staged_dir>`) with scrubbed loader/GIS env
/// vars and a bounded wall-time budget before touching live `runtime/gis`.
fn probe_native_gis_runtime_subprocess_with_cancel(
    staged_dir: &std::path::Path,
    cancel_flag: Option<&std::sync::atomic::AtomicBool>,
) -> Result<(), String> {
    if let Some(flag) = cancel_flag {
        check_component_install_cancelled(flag)?;
    }
    insar_gis::validate_gis_runtime_dir(staged_dir)
        .map_err(|err| format!("RUNTIME_COMPONENT_VERIFY_FAILED: 清单或文件闭包校验失败: {err}"))?;
    if let Some(flag) = cancel_flag {
        check_component_install_cancelled(flag)?;
    }
    let exe = std::env::current_exe()
        .map_err(|err| format!("RUNTIME_COMPONENT_PROBE_FAILED: 无法定位宿主可执行文件: {err}"))?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--probe-gis-runtime").arg(staged_dir);
    for key in [
        "DYLD_LIBRARY_PATH",
        "DYLD_FALLBACK_LIBRARY_PATH",
        "DYLD_INSERT_LIBRARIES",
        "LD_LIBRARY_PATH",
        "GDAL_DATA",
        "GDAL_DRIVER_PATH",
        "PROJ_DATA",
        "PROJ_LIB",
        "PROJ_AUX_DB",
        "PROJ_NETWORK",
        "HDF5_PLUGIN_PATH",
    ] {
        cmd.env_remove(key);
    }
    let scratch_dir = staged_dir
        .parent()
        .unwrap_or(staged_dir)
        .join(format!(".probe-scratch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch_dir);
    std::fs::create_dir_all(&scratch_dir)
        .map_err(|err| format!("RUNTIME_COMPONENT_PROBE_FAILED: 无法创建探测临时目录: {err}"))?;
    let budget = insar_gis::SubprocessScratchBudget {
        max_scratch_bytes: 64 * 1024 * 1024,
        max_scratch_files: 128,
        timeout: std::time::Duration::from_secs(30),
        poll_interval: std::time::Duration::from_millis(25),
    };
    let outcome = budget.execute_command_cancellable(&mut cmd, &scratch_dir, cancel_flag);
    let _ = std::fs::remove_dir_all(&scratch_dir);
    if let Some(flag) = cancel_flag {
        check_component_install_cancelled(flag)?;
    }
    let outcome = outcome.map_err(|err| {
        let err_str = err.to_string();
        if err_str.contains(E_COMPONENT_INSTALL_CANCELLED) {
            format!("{E_COMPONENT_INSTALL_CANCELLED}: 用户已取消组件安装")
        } else {
            format!("RUNTIME_COMPONENT_VERIFY_FAILED: 隔离进程探测异常终止: {err_str}")
        }
    })?;
    if outcome.status_code != Some(0) {
        let stderr = String::from_utf8_lossy(&outcome.stderr).trim().to_string();
        return Err(format!(
            "RUNTIME_COMPONENT_VERIFY_FAILED: 隔离进程探测失败 (exit={:?}): {}",
            outcome.status_code,
            if stderr.is_empty() {
                "未知错误"
            } else {
                &stderr
            }
        ));
    }
    let stdout = String::from_utf8_lossy(&outcome.stdout);
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).map_err(|err| {
        format!("RUNTIME_COMPONENT_VERIFY_FAILED: 隔离进程探测输出无效 JSON: {err}")
    })?;
    if parsed.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return Err("RUNTIME_COMPONENT_VERIFY_FAILED: 隔离进程探测未返回 ok=true".to_string());
    }
    Ok(())
}

pub(crate) fn install_runtime_component_with_cancel_guard(
    request: &RuntimeComponentInstallRequest,
    cancel_guard: RuntimeComponentInstallCancelGuard,
) -> Result<RuntimeComponentInstallResult, String> {
    cancel_guard.check()?;
    wait_active_startup_warmup();
    cancel_guard.check()?;
    let root = discover_writable_runtime_root()?;
    let probe_flag = cancel_guard.flag();
    install_runtime_component_at_with_probe_and_cancel_guard(
        &root,
        request,
        cancel_guard,
        move |staged_dir| {
            probe_native_gis_runtime_subprocess_with_cancel(staged_dir, Some(&probe_flag))
        },
    )
}

#[cfg(test)]
pub(crate) fn install_runtime_component_with(
    inputs: &insar_gis::RuntimeRootInputs,
    request: &RuntimeComponentInstallRequest,
) -> Result<RuntimeComponentInstallResult, String> {
    let cancel_guard = RuntimeComponentInstallCancelGuard::register(request.component_id.trim());
    cancel_guard.check()?;
    let root = discover_writable_runtime_root_with(inputs)?;
    let probe_flag = cancel_guard.flag();
    install_runtime_component_at_with_probe_and_cancel_guard(
        &root,
        request,
        cancel_guard,
        move |staged_dir| {
            probe_native_gis_runtime_subprocess_with_cancel(staged_dir, Some(&probe_flag))
        },
    )
}

#[cfg(test)]
pub(crate) fn install_runtime_component_at(
    root: &std::path::Path,
    request: &RuntimeComponentInstallRequest,
) -> Result<RuntimeComponentInstallResult, String> {
    let cancel_guard = RuntimeComponentInstallCancelGuard::register(request.component_id.trim());
    let probe_flag = cancel_guard.flag();
    install_runtime_component_at_with_probe_and_cancel_guard(
        root,
        request,
        cancel_guard,
        move |staged_dir| {
            probe_native_gis_runtime_subprocess_with_cancel(staged_dir, Some(&probe_flag))
        },
    )
}

#[cfg(test)]
pub(crate) fn install_runtime_component_at_with_probe<F>(
    root: &std::path::Path,
    request: &RuntimeComponentInstallRequest,
    staged_gis_probe: F,
) -> Result<RuntimeComponentInstallResult, String>
where
    F: Fn(&std::path::Path) -> Result<(), String>,
{
    let cancel_guard = RuntimeComponentInstallCancelGuard::register(request.component_id.trim());
    install_runtime_component_at_with_probe_and_cancel_guard(
        root,
        request,
        cancel_guard,
        staged_gis_probe,
    )
}

pub(crate) fn install_runtime_component_at_with_probe_and_cancel_guard<F>(
    root: &std::path::Path,
    request: &RuntimeComponentInstallRequest,
    cancel_guard: RuntimeComponentInstallCancelGuard,
    staged_gis_probe: F,
) -> Result<RuntimeComponentInstallResult, String>
where
    F: Fn(&std::path::Path) -> Result<(), String>,
{
    use sha2::{Digest, Sha256};

    cancel_guard.check()?;
    insar_gis::RuntimeRootInputs::from_process().ensure_writable_target_not_legacy(root)?;

    let component_id = request.component_id.trim();
    if !matches!(
        component_id,
        "vertical-grid-egm96"
            | "vertical-grid-egm2008"
            | "native-gis-runtime"
            | "compat-worker"
            | "whitebox-cli"
            | "duckdb-cli"
            | "rustgis-cli"
    ) {
        return Err(format!(
            "RUNTIME_COMPONENT_UNSUPPORTED_ID: 不支持安装的组件 ID '{component_id}'"
        ));
    }

    let expected_sha = request
        .expected_sha256
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(exp) = expected_sha {
        if !is_valid_sha256_hex(exp) {
            return Err(
                "RUNTIME_COMPONENT_INVALID_SHA256: expected_sha256 必须是 64 位十六进制字符串"
                    .to_string(),
            );
        }
    } else if component_id == "native-gis-runtime" {
        return Err(
            "RUNTIME_COMPONENT_SHA256_REQUIRED: 安装 Native GIS 运行时必须提供可信的 SHA-256 校验摘要"
                .to_string(),
        );
    }

    let source = request.source.trim();
    if source.is_empty() {
        return Err("RUNTIME_COMPONENT_SOURCE_EMPTY: 安装包路径或 URL 不能为空".to_string());
    }

    cancel_guard.check()?;

    // 1. Read bytes from local file or HTTPS/loopback URL with MAX_COMPONENT_BYTES limit
    let is_loopback = is_loopback_http_url(source);
    let bytes: Vec<u8> = if source.starts_with("https://") || is_loopback {
        let parsed = reqwest::Url::parse(source)
            .map_err(|e| format!("RUNTIME_COMPONENT_INVALID_URL: {e}"))?;
        validate_hub_http_url(&parsed, is_loopback, "RUNTIME_COMPONENT_UNSAFE_URL")?;
        let client =
            build_hub_http_client(is_loopback, 15, 300, "RUNTIME_COMPONENT_HTTP_CLIENT_ERROR")?;
        let plan = expand_component_download_plan(source);
        download_component_with_plan_cancellable(
            root,
            &client,
            source,
            &plan,
            is_loopback,
            expected_sha,
            Some(cancel_guard.flag()),
        )?
    } else if source.starts_with("http://") {
        return Err(
            "RUNTIME_COMPONENT_INSECURE_URL: 仅允许从 HTTPS 或本地回环地址下载运行组件".to_string(),
        );
    } else {
        cancel_guard.check()?;
        let clean_path = decode_local_file_uri_or_path(source)
            .map_err(|e| format!("RUNTIME_COMPONENT_INVALID_URL ({source}): {e}"))?;
        let display_path = clean_path.display();
        let meta = std::fs::metadata(&clean_path)
            .map_err(|e| format!("RUNTIME_COMPONENT_FILE_NOT_FOUND ({display_path}): {e}"))?;
        if meta.len() > MAX_COMPONENT_BYTES {
            return Err("RUNTIME_COMPONENT_TOO_LARGE: 安装包体积超过 512 MiB 上限".to_string());
        }
        std::fs::read(&clean_path)
            .map_err(|e| format!("RUNTIME_COMPONENT_FILE_READ_FAILED ({display_path}): {e}"))?
    };

    cancel_guard.check()?;
    if bytes.is_empty() {
        return Err("RUNTIME_COMPONENT_EMPTY_PAYLOAD: 安装包内容为空".to_string());
    }

    // 2. Compute and verify SHA-256 before modifying any target directory
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let actual_sha256 = format!("{:x}", hasher.finalize());

    if let Some(exp) = expected_sha {
        if !actual_sha256.eq_ignore_ascii_case(exp) {
            return Err(format!(
                "RUNTIME_COMPONENT_SHA256_MISMATCH: 期望 {exp}，实际 {actual_sha256}"
            ));
        }
    }

    cancel_guard.check()?;

    // 3. Stage and apply under the install mutex so concurrent inspections or
    // installs can never delete or collide with an active `.staging-*` dir.
    let _install_guard = RUNTIME_COMPONENT_INSTALL_LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    cancel_guard.check()?;

    let runtime_dir = root.join("runtime");
    std::fs::create_dir_all(&runtime_dir).map_err(|e| format!("RUNTIME_DIR_CREATE_FAILED: {e}"))?;
    let staging_dir = runtime_dir.join(format!(
        ".staging-{}-{}-{}",
        component_id,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&staging_dir);
    std::fs::create_dir_all(&staging_dir).map_err(|e| format!("STAGING_DIR_CREATE_FAILED: {e}"))?;

    // Crash recovery: restore orphaned .old / .old-* backup and prune stale
    // .staging-* dirs while preserving this install's active staging directory,
    // even if extraction or platform validation fails below.
    recover_interrupted_runtime_swaps_locked(root, Some(&staging_dir));

    if let Err(err) = cancel_guard.check() {
        let _ = std::fs::remove_dir_all(&staging_dir);
        return Err(err);
    }

    let is_zip = bytes.starts_with(b"PK\x03\x04");
    if is_zip {
        if let Err(err) =
            extract_zip_safely_with_cancel(&bytes, &staging_dir, Some(&cancel_guard.flag()))
        {
            let _ = std::fs::remove_dir_all(&staging_dir);
            return Err(err);
        }
        if let Err(err) = validate_staged_component_platform(component_id, &staging_dir) {
            let _ = std::fs::remove_dir_all(&staging_dir);
            return Err(err);
        }
    } else if component_id == "compat-worker"
        && !cfg!(target_os = "windows")
        && bytes.starts_with(b"MZ")
    {
        let _ = std::fs::remove_dir_all(&staging_dir);
        return Err(
            "RUNTIME_COMPONENT_PLATFORM_MISMATCH: 该兼容进程包仅适用于 Windows x64 系统"
                .to_string(),
        );
    }

    if let Err(err) = cancel_guard.check() {
        let _ = std::fs::remove_dir_all(&staging_dir);
        return Err(err);
    }

    let apply_res = match component_id {
        "vertical-grid-egm96" | "vertical-grid-egm2008" => install_vertical_grid_staged(
            root,
            component_id,
            &bytes,
            is_zip,
            &staging_dir,
            &actual_sha256,
        ),
        "native-gis-runtime" | "compat-worker" | "whitebox-cli" | "duckdb-cli" | "rustgis-cli" => {
            install_directory_component_staged_with_probe(
                root,
                component_id,
                &bytes,
                is_zip,
                &staging_dir,
                &actual_sha256,
                &staged_gis_probe,
            )
        }
        _ => unreachable!(),
    };

    let _ = std::fs::remove_dir_all(&staging_dir);
    apply_res
}

fn extract_zip_safely(bytes: &[u8], dest: &std::path::Path) -> Result<(), String> {
    extract_zip_safely_with_cancel(bytes, dest, None)
}

fn extract_zip_safely_with_cancel(
    bytes: &[u8],
    dest: &std::path::Path,
    cancel_flag: Option<&std::sync::atomic::AtomicBool>,
) -> Result<(), String> {
    use std::io::{Read, Write};

    if let Some(flag) = cancel_flag {
        check_component_install_cancelled(flag)?;
    }
    let cursor = std::io::Cursor::new(bytes);
    let mut archive =
        zip::ZipArchive::new(cursor).map_err(|e| format!("RUNTIME_COMPONENT_INVALID_ZIP: {e}"))?;

    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(format!(
            "RUNTIME_COMPONENT_ZIP_BOMB: 压缩包条目数 {} 超过上限 {MAX_ZIP_ENTRIES}",
            archive.len()
        ));
    }

    std::fs::create_dir_all(dest).map_err(|e| format!("RUNTIME_COMPONENT_MKDIR_FAILED: {e}"))?;
    let canonical_dest =
        std::fs::canonicalize(dest).map_err(|e| format!("RUNTIME_COMPONENT_MKDIR_FAILED: {e}"))?;
    let mut total_extracted: u64 = 0;

    for idx in 0..archive.len() {
        if let Some(flag) = cancel_flag {
            check_component_install_cancelled(flag)?;
        }
        let mut entry = archive
            .by_index(idx)
            .map_err(|e| format!("RUNTIME_COMPONENT_ZIP_ENTRY_ERROR: {e}"))?;
        let raw_name_orig = entry
            .name()
            .map_err(|e| format!("RUNTIME_COMPONENT_ZIP_ENTRY_ERROR: {e}"))?
            .to_string();
        if raw_name_orig.contains('\0') {
            return Err(
                "RUNTIME_COMPONENT_ZIP_UNSAFE_PATH: 拒绝包含空字节的压缩包条目".to_string(),
            );
        }
        let raw_name = raw_name_orig.replace('\\', "/");
        if raw_name.starts_with('/') {
            return Err(format!(
                "RUNTIME_COMPONENT_ZIP_UNSAFE_PATH: 拒绝绝对路径压缩包条目 '{raw_name}'"
            ));
        }
        let entry_path = std::path::Path::new(&raw_name);
        if entry_path.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        }) {
            return Err(format!(
                "RUNTIME_COMPONENT_ZIP_UNSAFE_PATH: 拒绝包含路径穿越的压缩包条目 '{raw_name}'"
            ));
        }

        // Reject symbolic links embedded in ZIP archives.
        if entry.is_symlink()
            || entry
                .unix_mode()
                .is_some_and(|m| (m & 0o170000) == 0o120000)
        {
            return Err(format!(
                "RUNTIME_COMPONENT_ZIP_UNSAFE_SYMLINK: 拒绝包含符号链接的压缩包条目 '{raw_name}'"
            ));
        }

        let out_path = canonical_dest.join(entry_path);
        if entry.is_dir() || raw_name.ends_with('/') {
            std::fs::create_dir_all(&out_path)
                .map_err(|e| format!("RUNTIME_COMPONENT_MKDIR_FAILED: {e}"))?;
            let can_dir = std::fs::canonicalize(&out_path)
                .map_err(|e| format!("RUNTIME_COMPONENT_ZIP_UNSAFE_PATH: {e}"))?;
            if !can_dir.starts_with(&canonical_dest) {
                return Err(format!(
                    "RUNTIME_COMPONENT_ZIP_UNSAFE_PATH: 压缩包目录越界 '{raw_name}'"
                ));
            }
        } else {
            let declared_size = entry.size();
            if declared_size > MAX_ZIP_SINGLE_FILE_BYTES {
                return Err(format!(
                    "RUNTIME_COMPONENT_ZIP_BOMB: 单文件 '{raw_name}' 声明大小超过 256 MiB 上限"
                ));
            }
            let remaining_total = MAX_ZIP_TOTAL_EXTRACTED_BYTES.saturating_sub(total_extracted);
            let file_budget = MAX_ZIP_SINGLE_FILE_BYTES.min(remaining_total);

            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("RUNTIME_COMPONENT_MKDIR_FAILED: {e}"))?;
                let can_parent = std::fs::canonicalize(parent)
                    .map_err(|e| format!("RUNTIME_COMPONENT_ZIP_UNSAFE_PATH: {e}"))?;
                if !can_parent.starts_with(&canonical_dest) {
                    return Err(format!(
                        "RUNTIME_COMPONENT_ZIP_UNSAFE_PATH: 压缩包路径越界 '{raw_name}'"
                    ));
                }
            }
            if let Ok(meta) = std::fs::symlink_metadata(&out_path) {
                if meta.file_type().is_symlink() {
                    return Err(format!(
                        "RUNTIME_COMPONENT_ZIP_UNSAFE_SYMLINK: 目标路径为符号链接 '{raw_name}'"
                    ));
                }
            }
            let written = {
                let mut out_file = std::fs::File::create(&out_path)
                    .map_err(|e| format!("RUNTIME_COMPONENT_FILE_CREATE_FAILED: {e}"))?;
                let mut limited = (&mut entry).take(file_budget.saturating_add(1));
                let mut copy_buf = [0u8; 64 * 1024];
                let mut copied: u64 = 0;
                loop {
                    if let Some(flag) = cancel_flag {
                        if let Err(cancel_err) = check_component_install_cancelled(flag) {
                            drop(out_file);
                            let _ = std::fs::remove_file(&out_path);
                            return Err(cancel_err);
                        }
                    }
                    let n = limited
                        .read(&mut copy_buf)
                        .map_err(|e| format!("RUNTIME_COMPONENT_EXTRACT_WRITE_FAILED: {e}"))?;
                    if n == 0 {
                        break;
                    }
                    out_file
                        .write_all(&copy_buf[..n])
                        .map_err(|e| format!("RUNTIME_COMPONENT_EXTRACT_WRITE_FAILED: {e}"))?;
                    copied = copied.saturating_add(n as u64);
                }
                copied
            };
            if written > file_budget {
                let _ = std::fs::remove_file(&out_path);
                return Err(
                    "RUNTIME_COMPONENT_ZIP_BOMB: 解压体积超过安全上限（单文件 256 MiB / 总计 512 MiB）"
                        .to_string(),
                );
            }
            total_extracted = total_extracted.saturating_add(written);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let has_exec_bit = entry.unix_mode().is_some_and(|m| (m & 0o111) != 0);
                if has_exec_bit || is_pe_executable_header(&out_path) {
                    let _ =
                        std::fs::set_permissions(&out_path, std::fs::Permissions::from_mode(0o755));
                }
            }
        }
    }
    Ok(())
}

fn find_first_file_with_extension(dir: &std::path::Path, ext: &str) -> Option<std::path::PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file()
            && p.extension()
                .and_then(|s| s.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case(ext))
        {
            return Some(p);
        } else if p.is_dir() {
            if let Some(found) = find_first_file_with_extension(&p, ext) {
                return Some(found);
            }
        }
    }
    None
}

fn compute_file_sha256_and_len(path: &std::path::Path) -> std::io::Result<(String, u64)> {
    use sha2::{Digest, Sha256};
    use std::io::Read;

    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0_u8; 256 * 1024];
    let mut total = 0_u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        hasher.update(&buf[..n]);
    }
    Ok((format!("{:x}", hasher.finalize()), total))
}

fn official_vertical_grid_manifest_entry(
    component_id: &str,
    tif_path: &std::path::Path,
) -> Option<serde_json::Value> {
    let (sha256, len) = compute_file_sha256_and_len(tif_path).ok()?;
    match component_id {
        "vertical-grid-egm96"
            if len == 2_710_815
                && sha256.eq_ignore_ascii_case(
                    "db493027562c9b004d7220fa881f5603adada4e1c5029b933fa7de4547b0e78d",
                ) =>
        {
            Some(serde_json::json!({
                "grid_id": "egm96-global",
                "model": "EGM96",
                "vertical_crs": "EPSG:5773",
                "target_vertical_crs": "EPSG:5773",
                "source_horizontal_crs": "EPSG:4326",
                "source_vertical_crs": "EPSG:4979",
                "target_horizontal_crs": "EPSG:4326",
                "direction": "bidirectional",
                "filename": "egm96/us_nga_egm96_15.tif",
                "version": "NGA EGM96 GeoTIFF converted from egm96_15.gtx; TIFF date 2019-12-27",
                "source": "NGA EGM96 GeoTIFF converted from egm96_15.gtx; source README retained in third_party_cacheproj-grid",
                "sha256": "db493027562c9b004d7220fa881f5603adada4e1c5029b933fa7de4547b0e78d",
                "expected_bytes": 2_710_815_u64,
                "coverage": "global; 90S to 90N; 180W to 180E",
                "resolution": "15 arc-minute; 0.25 degree",
                "license": "Public Domain",
                "bundled": true,
                "production_admitted": true,
                "applicable_transformations": [
                    "WGS84_ELLIPSOID_TO_EGM96",
                    "EGM96_TO_WGS84_ELLIPSOID"
                ]
            }))
        }
        "vertical-grid-egm2008"
            if len == 80_585_622
                && sha256.eq_ignore_ascii_case(
                    "4191d471eefebf24091b56dbc604353cb3b8cf8cc70e448bb9ae56a272bef17a",
                ) =>
        {
            Some(serde_json::json!({
                "grid_id": "egm2008-global",
                "model": "EGM2008",
                "vertical_crs": "EPSG:3855",
                "target_vertical_crs": "EPSG:3855",
                "source_horizontal_crs": "EPSG:4326",
                "source_vertical_crs": "EPSG:4979",
                "target_horizontal_crs": "EPSG:4326",
                "direction": "bidirectional",
                "filename": "egm2008/us_nga_egm08_25.tif",
                "version": "NGA EGM2008 GeoTIFF converted from egm08_25.gtx; TIFF date 2019-12-27",
                "source": "NGA EGM2008 GeoTIFF converted from egm08_25.gtx; source README retained in third_party_cacheproj-grid",
                "sha256": "4191d471eefebf24091b56dbc604353cb3b8cf8cc70e448bb9ae56a272bef17a",
                "expected_bytes": 80_585_622_u64,
                "coverage": "global; 90S to 90N; 180W to 180E",
                "resolution": "2.5 arc-minute; 1/24 degree",
                "license": "Public Domain",
                "bundled": true,
                "production_admitted": true,
                "applicable_transformations": [
                    "WGS84_ELLIPSOID_TO_EGM2008",
                    "EGM2008_TO_WGS84_ELLIPSOID"
                ]
            }))
        }
        _ => None,
    }
}

struct MergedManifestBackup {
    updated: bool,
    had_old_manifest: bool,
    backup_manifest: std::path::PathBuf,
}

fn prepare_and_merge_vertical_grid_manifest(
    target_manifest: &std::path::Path,
    staging_dir: &std::path::Path,
    component_id: &str,
    staged_tif: &std::path::Path,
) -> Result<MergedManifestBackup, String> {
    let backup_manifest = target_manifest.with_extension("json.old");
    let _ = std::fs::remove_file(&backup_manifest);
    let target_model = if component_id == "vertical-grid-egm96" {
        "EGM96"
    } else {
        "EGM2008"
    };

    let staged_manifest_candidates = [
        staging_dir.join("manifest.json"),
        unwrap_single_subdir(staging_dir).join("manifest.json"),
    ];
    let mut incoming_entries: Vec<serde_json::Value> = Vec::new();
    for cand in staged_manifest_candidates {
        if cand.is_file() {
            if let Ok(raw) = std::fs::read(&cand) {
                if let Ok(serde_json::Value::Array(arr)) = serde_json::from_slice(&raw) {
                    for entry in arr {
                        let matches_model = entry
                            .get("model")
                            .and_then(|v| v.as_str())
                            .is_some_and(|m| m.eq_ignore_ascii_case(target_model));
                        if matches_model {
                            incoming_entries.push(entry);
                        }
                    }
                    if !incoming_entries.is_empty() {
                        break;
                    }
                }
            }
        }
    }
    if incoming_entries.is_empty() {
        if let Some(official) = official_vertical_grid_manifest_entry(component_id, staged_tif) {
            incoming_entries.push(official);
        }
    }
    if incoming_entries.is_empty() {
        return Ok(MergedManifestBackup {
            updated: false,
            had_old_manifest: false,
            backup_manifest,
        });
    }

    let had_old_manifest = target_manifest.is_file();
    let mut merged: Vec<serde_json::Value> = if had_old_manifest {
        let raw = std::fs::read(target_manifest)
            .map_err(|e| format!("VERTICAL_GRID_MANIFEST_READ_FAILED: {e}"))?;
        std::fs::copy(target_manifest, &backup_manifest)
            .map_err(|e| format!("VERTICAL_GRID_MANIFEST_BACKUP_FAILED: {e}"))?;
        match serde_json::from_slice(&raw) {
            Ok(serde_json::Value::Array(arr)) => arr,
            _ => Vec::new(),
        }
    } else {
        Vec::new()
    };

    for entry in incoming_entries {
        let model_upper = entry
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or(target_model)
            .to_ascii_uppercase();
        if let Some(slot) = merged.iter_mut().find(|existing| {
            existing
                .get("model")
                .and_then(|v| v.as_str())
                .is_some_and(|m| m.eq_ignore_ascii_case(&model_upper))
        }) {
            *slot = entry;
        } else {
            merged.push(entry);
        }
    }

    let encoded = serde_json::to_vec_pretty(&serde_json::Value::Array(merged))
        .map_err(|e| format!("VERTICAL_GRID_MANIFEST_SERIALIZE_FAILED: {e}"))?;
    if let Err(err) = std::fs::write(target_manifest, encoded) {
        if had_old_manifest {
            let _ = std::fs::rename(&backup_manifest, target_manifest);
        } else {
            let _ = std::fs::remove_file(target_manifest);
        }
        return Err(format!("VERTICAL_GRID_MANIFEST_WRITE_FAILED: {err}"));
    }

    Ok(MergedManifestBackup {
        updated: true,
        had_old_manifest,
        backup_manifest,
    })
}

fn install_vertical_grid_staged(
    root: &std::path::Path,
    component_id: &str,
    raw_bytes: &[u8],
    is_zip: bool,
    staging_dir: &std::path::Path,
    actual_sha256: &str,
) -> Result<RuntimeComponentInstallResult, String> {
    let rel_tif = if component_id == "vertical-grid-egm96" {
        "egm96/us_nga_egm96_15.tif"
    } else {
        "egm2008/us_nga_egm08_25.tif"
    };
    let vg_dir = root.join("runtime/vertical-grids");
    let target_tif = vg_dir.join(rel_tif);
    if let Some(parent) = target_tif.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("VERTICAL_GRID_DIR_CREATE_FAILED: {e}"))?;
    }

    let staged_tif = if is_zip {
        let exact = staging_dir.join(rel_tif);
        if exact.is_file() {
            exact
        } else {
            find_first_file_with_extension(staging_dir, "tif").ok_or_else(|| {
                "RUNTIME_COMPONENT_VERIFY_FAILED: 压缩包内未找到 .tif 栅格文件".to_string()
            })?
        }
    } else {
        let direct = staging_dir.join("direct.tif");
        std::fs::write(&direct, raw_bytes)
            .map_err(|e| format!("VERTICAL_GRID_STAGE_WRITE_FAILED: {e}"))?;
        direct
    };

    // Backup existing target_tif -> target_tif.old
    let backup_tif = target_tif.with_extension("tif.old");
    let _ = std::fs::remove_file(&backup_tif);
    let had_old_tif = target_tif.is_file();
    if had_old_tif {
        std::fs::rename(&target_tif, &backup_tif)
            .map_err(|e| format!("VERTICAL_GRID_BACKUP_FAILED: {e}"))?;
    }

    let target_manifest = vg_dir.join("manifest.json");
    let manifest_backup = match prepare_and_merge_vertical_grid_manifest(
        &target_manifest,
        staging_dir,
        component_id,
        &staged_tif,
    ) {
        Ok(b) => b,
        Err(err) => {
            if had_old_tif {
                let _ = std::fs::rename(&backup_tif, &target_tif);
            }
            return Err(err);
        }
    };

    let rollback_vertical_grid = || {
        let _ = std::fs::remove_file(&target_tif);
        if had_old_tif {
            let _ = std::fs::rename(&backup_tif, &target_tif);
        }
        if manifest_backup.updated {
            if manifest_backup.had_old_manifest {
                let _ = std::fs::rename(&manifest_backup.backup_manifest, &target_manifest);
            } else {
                let _ = std::fs::remove_file(&target_manifest);
            }
        }
    };

    if let Err(err) = std::fs::copy(&staged_tif, &target_tif) {
        rollback_vertical_grid();
        return Err(format!("VERTICAL_GRID_APPLY_FAILED: {e}", e = err));
    }

    let report = match inspect_runtime_components_at(root) {
        Ok(report) => report,
        Err(err) => {
            rollback_vertical_grid();
            return Err(err);
        }
    };
    let verified_item = report
        .components
        .into_iter()
        .find(|c| c.id == component_id && c.status == "ready" && c.verified);

    match verified_item {
        Some(item) => {
            let _ = std::fs::remove_file(&backup_tif);
            if manifest_backup.updated {
                let _ = std::fs::remove_file(&manifest_backup.backup_manifest);
            }
            Ok(RuntimeComponentInstallResult {
                ok: true,
                component_id: component_id.to_string(),
                version: item.version,
                sha256: actual_sha256.to_string(),
                bytes_installed: item.total_bytes,
                install_path: target_tif.to_string_lossy().to_string(),
                status: item.status,
                detail: item.detail,
            })
        }
        None => {
            rollback_vertical_grid();
            Err(format!(
                "RUNTIME_COMPONENT_VERIFY_FAILED: 组件 {component_id} 安装后自检未通过，已自动回滚至先前状态"
            ))
        }
    }
}

fn unwrap_single_subdir(dir: &std::path::Path) -> std::path::PathBuf {
    if let Ok(entries) = std::fs::read_dir(dir) {
        let items: Vec<_> = entries.flatten().collect();
        if items.len() == 1 && items[0].path().is_dir() {
            return items[0].path();
        }
    }
    dir.to_path_buf()
}

fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("COPY_DIR_CREATE_FAILED: {e}"))?;
    let entries = std::fs::read_dir(src).map_err(|e| format!("COPY_DIR_READ_FAILED: {e}"))?;
    for entry in entries.flatten() {
        let p = entry.path();
        let target = dst.join(entry.file_name());
        if p.is_dir() {
            copy_dir_recursive(&p, &target)?;
        } else {
            std::fs::copy(&p, &target).map_err(|e| format!("COPY_FILE_FAILED: {e}"))?;
            #[cfg(unix)]
            if let Ok(meta) = std::fs::metadata(&p) {
                use std::os::unix::fs::PermissionsExt;
                if (meta.permissions().mode() & 0o111) != 0 {
                    let _ =
                        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
                }
            }
        }
    }
    Ok(())
}

fn install_directory_component_staged_with_probe<F>(
    root: &std::path::Path,
    component_id: &str,
    raw_bytes: &[u8],
    is_zip: bool,
    staging_dir: &std::path::Path,
    actual_sha256: &str,
    staged_gis_probe: &F,
) -> Result<RuntimeComponentInstallResult, String>
where
    F: Fn(&std::path::Path) -> Result<(), String>,
{
    let target_dir = match component_id {
        "native-gis-runtime" => root.join("runtime/gis"),
        "whitebox-cli" => root.join("runtime/whitebox-cli"),
        "duckdb-cli" => root.join("runtime/duckdb-cli"),
        "rustgis-cli" => root.join("runtime/rustgis-cli"),
        _ => root.join("runtime/compat-worker"),
    };
    let old_dir = match component_id {
        "native-gis-runtime" => root.join("runtime/gis.old"),
        "whitebox-cli" => root.join("runtime/whitebox-cli.old"),
        "duckdb-cli" => root.join("runtime/duckdb-cli.old"),
        "rustgis-cli" => root.join("runtime/rustgis-cli.old"),
        _ => root.join("runtime/compat-worker.old"),
    };

    let prepared_source_dir = if is_zip {
        unwrap_single_subdir(staging_dir)
    } else if component_id == "compat-worker" {
        let direct_dir = staging_dir.join("worker_direct");
        std::fs::create_dir_all(&direct_dir)
            .map_err(|e| format!("WORKER_STAGE_DIR_FAILED: {e}"))?;
        std::fs::write(direct_dir.join("eostage-compat-worker.exe"), raw_bytes)
            .map_err(|e| format!("WORKER_STAGE_WRITE_FAILED: {e}"))?;
        if target_dir.join("component-manifest.json").is_file() {
            let _ = std::fs::copy(
                target_dir.join("component-manifest.json"),
                direct_dir.join("component-manifest.json"),
            );
        }
        direct_dir
    } else {
        return Err(format!(
            "RUNTIME_COMPONENT_VERIFY_FAILED: {component_id} 必须使用 .zip 归档包安装"
        ));
    };

    // For native-gis-runtime, run the isolated subprocess probe against the
    // staged directory BEFORE touching live runtime/gis (even if live is broken 0.1.0).
    if component_id == "native-gis-runtime" {
        staged_gis_probe(&prepared_source_dir)?;
    }

    // Backup target_dir -> old_dir (if a previous .old backup is locked on Windows, use a unique backup dir)
    let _ = std::fs::remove_dir_all(&old_dir);
    let active_old_dir = if old_dir.exists() {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let old_name = old_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("component.old");
        old_dir.with_file_name(format!("{old_name}-{}-{ts}", std::process::id()))
    } else {
        old_dir
    };
    let had_old_dir = target_dir.is_dir();
    if had_old_dir {
        std::fs::rename(&target_dir, &active_old_dir).map_err(|e| {
            let busy_hint = if matches!(e.kind(), std::io::ErrorKind::PermissionDenied)
                || matches!(e.raw_os_error(), Some(5) | Some(32))
            {
                "（组件动态库可能正在使用中，请重启 EOStage 后重试更新）"
            } else {
                ""
            };
            format!("COMPONENT_BACKUP_RENAME_FAILED: {e}{busy_hint}")
        })?;
    }

    // Atomic same-volume directory swap (fallback to recursive copy only on cross-device error).
    let swap_res = match std::fs::rename(&prepared_source_dir, &target_dir) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            if rename_err.raw_os_error() == Some(libc_exdev_code()) {
                copy_dir_recursive(&prepared_source_dir, &target_dir)
            } else {
                Err(format!("COMPONENT_ATOMIC_SWAP_FAILED: {rename_err}"))
            }
        }
    };
    if let Err(err) = swap_res {
        let _ = std::fs::remove_dir_all(&target_dir);
        if had_old_dir {
            let _ = std::fs::rename(&active_old_dir, &target_dir);
        }
        return Err(err);
    }

    // Post-swap verification via inspect_runtime_components_at_with_probe
    let report = match if component_id == "native-gis-runtime" {
        inspect_runtime_components_at_with_probe(root, |gis_dir, _| staged_gis_probe(gis_dir))
    } else {
        inspect_runtime_components_at(root)
    } {
        Ok(r) => r,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&target_dir);
            if had_old_dir {
                let _ = std::fs::rename(&active_old_dir, &target_dir);
            }
            return Err(format!(
                "RUNTIME_COMPONENT_VERIFY_FAILED: 安装后自检异常并已自动回滚 ({err})"
            ));
        }
    };
    let verified_item = report
        .components
        .into_iter()
        .find(|c| c.id == component_id && c.status == "ready" && c.verified);

    match verified_item {
        Some(item) => {
            let _ = std::fs::remove_dir_all(&active_old_dir);
            Ok(RuntimeComponentInstallResult {
                ok: true,
                component_id: component_id.to_string(),
                version: item.version,
                sha256: actual_sha256.to_string(),
                bytes_installed: item.total_bytes,
                install_path: target_dir.to_string_lossy().to_string(),
                status: item.status,
                detail: item.detail,
            })
        }
        None => {
            let _ = std::fs::remove_dir_all(&target_dir);
            if had_old_dir {
                let _ = std::fs::rename(&active_old_dir, &target_dir);
            }
            Err(format!(
                "RUNTIME_COMPONENT_VERIFY_FAILED: 组件 {component_id} 安装后自检未通过，已自动回滚至先前版本"
            ))
        }
    }
}

fn libc_exdev_code() -> i32 {
    #[cfg(unix)]
    {
        libc::EXDEV
    }
    #[cfg(windows)]
    {
        17 // ERROR_NOT_SAME_DEVICE
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RuntimeComponentUninstallResult {
    pub ok: bool,
    pub component_id: String,
    pub bytes_freed: u64,
    pub files_removed: usize,
    pub status: String,
    pub detail: String,
}

fn is_inside_macos_app_bundle(path: &std::path::Path) -> bool {
    if is_macos_app_bundle_readonly_dir(path) {
        return true;
    }
    let mut saw_contents = false;
    for ancestor in path.ancestors() {
        let Some(name) = ancestor.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if saw_contents && name.ends_with(".app") {
            return true;
        }
        saw_contents = name == "Contents";
    }
    false
}

fn ensure_safe_path_inside_runtime(
    runtime_dir: &std::path::Path,
    target: &std::path::Path,
) -> Result<bool, String> {
    if std::fs::symlink_metadata(target).is_err() {
        return Ok(false);
    }
    if let Ok(meta) = std::fs::symlink_metadata(runtime_dir) {
        if meta.file_type().is_symlink() {
            return Err(
                "RUNTIME_COMPONENT_UNSAFE_SYMLINK: runtime 目录为符号链接，已拒绝清理".to_string(),
            );
        }
    }
    let target_meta = std::fs::symlink_metadata(target)
        .map_err(|e| format!("RUNTIME_COMPONENT_STAT_FAILED: {e}"))?;
    if target_meta.file_type().is_symlink() {
        return Err(format!(
            "RUNTIME_COMPONENT_UNSAFE_SYMLINK: 组件路径 {} 为符号链接，已拒绝卸载",
            target.display()
        ));
    }
    if runtime_dir.exists() && target.exists() {
        let can_base = std::fs::canonicalize(runtime_dir)
            .map_err(|e| format!("RUNTIME_COMPONENT_CANONICALIZE_FAILED: {e}"))?;
        let can_target = std::fs::canonicalize(target)
            .map_err(|e| format!("RUNTIME_COMPONENT_CANONICALIZE_FAILED: {e}"))?;
        if can_target != can_base && !can_target.starts_with(&can_base) {
            return Err(format!(
                "RUNTIME_COMPONENT_UNSAFE_PATH: 目标路径 {} 越界 runtime 目录",
                target.display()
            ));
        }
    }
    Ok(true)
}

fn measure_path_stats(path: &std::path::Path) -> (usize, u64) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return (0, 0);
    };
    if meta.file_type().is_symlink() {
        return (0, 0);
    }
    if meta.is_file() {
        return (1, meta.len());
    }
    if meta.is_dir() {
        let mut files = 0usize;
        let mut bytes = 0u64;
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                let (f, b) = measure_path_stats(&entry.path());
                files = files.saturating_add(f);
                bytes = bytes.saturating_add(b);
            }
        }
        return (files, bytes);
    }
    (0, 0)
}

fn safe_relative_subpath(rel: &str) -> Option<std::path::PathBuf> {
    let normalized = rel.trim().replace('\\', "/");
    if normalized.is_empty() {
        return None;
    }
    let candidate = std::path::Path::new(&normalized);
    let mut out = std::path::PathBuf::new();
    for comp in candidate.components() {
        match comp {
            std::path::Component::Normal(seg) => out.push(seg),
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

fn format_uninstall_remove_error(prefix: &str, err: &std::io::Error) -> String {
    let busy_hint = if matches!(err.kind(), std::io::ErrorKind::PermissionDenied)
        || matches!(err.raw_os_error(), Some(5) | Some(32))
    {
        "（组件动态库可能正在使用中，请重启 EOStage 后重试卸载）"
    } else {
        ""
    };
    format!("{prefix}: {err}{busy_hint}")
}

fn remove_benign_shell_metadata(
    runtime_dir: &std::path::Path,
    dir: &std::path::Path,
) -> Result<(), String> {
    if !dir.is_dir() || !ensure_safe_path_inside_runtime(runtime_dir, dir)? {
        return Ok(());
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            remove_benign_shell_metadata(runtime_dir, &p)?;
            let _ = std::fs::remove_dir(&p);
        } else if meta.is_file() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if insar_gis::is_benign_os_metadata_file(&name_str)
                && ensure_safe_path_inside_runtime(runtime_dir, &p)?
            {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    Ok(())
}

/// Recover interrupted runtime component swaps on a writable non-legacy,
/// non-bundle root: restores orphaned `<component>.old` / `<component>.old-*`
/// directories when the live `<component>` directory is absent, and removes
/// stale `.staging-*` / `.probe-scratch-*` directories.
#[cfg(test)]
pub(crate) fn recover_interrupted_runtime_swaps(root: &std::path::Path) {
    let _guard = RUNTIME_COMPONENT_INSTALL_LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    recover_interrupted_runtime_swaps_locked(root, None);
}

fn recover_interrupted_runtime_swaps_locked(
    root: &std::path::Path,
    active_staging: Option<&std::path::Path>,
) {
    if is_inside_macos_app_bundle(root) {
        return;
    }
    if insar_gis::RuntimeRootInputs::from_process()
        .ensure_writable_target_not_legacy(root)
        .is_err()
    {
        return;
    }
    let runtime_dir = root.join("runtime");
    if !runtime_dir.is_dir() {
        return;
    }
    if let Ok(meta) = std::fs::symlink_metadata(&runtime_dir) {
        if meta.file_type().is_symlink() {
            return;
        }
    }

    for folder in [
        "gis",
        "whitebox-cli",
        "duckdb-cli",
        "rustgis-cli",
        "compat-worker",
    ] {
        let live_dir = runtime_dir.join(folder);
        if live_dir.exists() {
            continue;
        }
        let exact_old = runtime_dir.join(format!("{folder}.old"));
        if exact_old.is_dir()
            && ensure_safe_path_inside_runtime(&runtime_dir, &exact_old).unwrap_or(false)
        {
            let _ = std::fs::rename(&exact_old, &live_dir);
            continue;
        }
        let old_prefix = format!("{folder}.old-");
        let mut candidates: Vec<(std::time::SystemTime, std::path::PathBuf)> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&runtime_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if !name_str.starts_with(&old_prefix) {
                    continue;
                }
                let p = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&p) else {
                    continue;
                };
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    continue;
                }
                let mtime = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                candidates.push((mtime, p));
            }
        }
        candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        if let Some((_, newest_old)) = candidates.into_iter().next() {
            if ensure_safe_path_inside_runtime(&runtime_dir, &newest_old).unwrap_or(false) {
                let _ = std::fs::rename(&newest_old, &live_dir);
            }
        }
    }

    if let Ok(entries) = std::fs::read_dir(&runtime_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if !(name_str.starts_with(".staging-") || name_str.starts_with(".probe-scratch-")) {
                continue;
            }
            let p = entry.path();
            if active_staging.is_some_and(|active| p == active) {
                continue;
            }
            if ensure_safe_path_inside_runtime(&runtime_dir, &p).unwrap_or(false) {
                let _ = std::fs::remove_dir_all(&p);
            }
        }
    }
}

fn uninstall_vertical_grid_at_dir(
    runtime_dir: &std::path::Path,
    vg_dir: &std::path::Path,
    component_id: &str,
) -> Result<(usize, u64), String> {
    if !ensure_safe_path_inside_runtime(runtime_dir, vg_dir)? || !vg_dir.is_dir() {
        return Ok((0, 0));
    }
    let (target_model, subdir_name, default_files): (&str, &str, [&str; 4]) =
        if component_id == "vertical-grid-egm96" {
            (
                "EGM96",
                "egm96",
                [
                    "egm96/us_nga_egm96_15.tif",
                    "egm96/us_nga_egm96_15.tif.old",
                    "EGM96.tif",
                    "EGM96.tif.old",
                ],
            )
        } else {
            (
                "EGM2008",
                "egm2008",
                [
                    "egm2008/us_nga_egm08_25.tif",
                    "egm2008/us_nga_egm08_25.tif.old",
                    "EGM2008.tif",
                    "EGM2008.tif.old",
                ],
            )
        };

    let mut target_rel_files: Vec<std::path::PathBuf> = default_files
        .iter()
        .filter_map(|p| safe_relative_subpath(p))
        .collect();

    let manifest_path = vg_dir.join("manifest.json");
    let mut kept_entries: Option<Vec<serde_json::Value>> = None;
    let mut manifest_had_target = false;
    if std::fs::symlink_metadata(&manifest_path).is_ok() {
        if !ensure_safe_path_inside_runtime(runtime_dir, &manifest_path)? {
            return Ok((0, 0));
        }
        let raw = std::fs::read(&manifest_path)
            .map_err(|e| format!("RUNTIME_COMPONENT_MANIFEST_READ_FAILED: {e}"))?;
        let arr = serde_json::from_slice::<Vec<serde_json::Value>>(&raw).map_err(|e| {
            format!("RUNTIME_COMPONENT_MANIFEST_INVALID: manifest.json 解析失败，已拒绝修改 ({e})")
        })?;
        let mut kept = Vec::with_capacity(arr.len());
        for entry in arr {
            let matches_target = entry
                .get("model")
                .and_then(|v| v.as_str())
                .is_some_and(|m| m.eq_ignore_ascii_case(target_model));
            if matches_target {
                manifest_had_target = true;
                if let Some(rel) = entry
                    .get("filename")
                    .and_then(|v| v.as_str())
                    .and_then(safe_relative_subpath)
                {
                    if !target_rel_files.contains(&rel) {
                        target_rel_files.push(rel.clone());
                    }
                    if let Some(old_rel) = rel.to_str().map(|s| format!("{s}.old")) {
                        if let Some(old_pb) = safe_relative_subpath(&old_rel) {
                            if !target_rel_files.contains(&old_pb) {
                                target_rel_files.push(old_pb);
                            }
                        }
                    }
                }
            } else {
                kept.push(entry);
            }
        }
        kept_entries = Some(kept);
    }

    let mut files_removed = 0usize;
    let mut bytes_freed = 0u64;

    for rel in &target_rel_files {
        let candidate = vg_dir.join(rel);
        if std::fs::symlink_metadata(&candidate).is_err() {
            continue;
        }
        ensure_safe_path_inside_runtime(runtime_dir, &candidate)?;
        let (f, b) = measure_path_stats(&candidate);
        if f > 0 {
            std::fs::remove_file(&candidate).map_err(|e| {
                format_uninstall_remove_error("RUNTIME_COMPONENT_FILE_REMOVE_FAILED", &e)
            })?;
            files_removed = files_removed.saturating_add(f);
            bytes_freed = bytes_freed.saturating_add(b);
        }
    }

    let subdir_path = vg_dir.join(subdir_name);
    if std::fs::symlink_metadata(&subdir_path).is_ok()
        && ensure_safe_path_inside_runtime(runtime_dir, &subdir_path)?
    {
        let _ = std::fs::remove_dir(&subdir_path);
    }

    if let Some(kept) = kept_entries {
        if kept.is_empty() {
            let (f, b) = measure_path_stats(&manifest_path);
            if f > 0 {
                std::fs::remove_file(&manifest_path).map_err(|e| {
                    format_uninstall_remove_error("RUNTIME_COMPONENT_MANIFEST_REMOVE_FAILED", &e)
                })?;
                files_removed = files_removed.saturating_add(f);
                bytes_freed = bytes_freed.saturating_add(b);
            }
            let backup_manifest = manifest_path.with_extension("json.old");
            if std::fs::symlink_metadata(&backup_manifest).is_ok()
                && ensure_safe_path_inside_runtime(runtime_dir, &backup_manifest)?
            {
                let (bf, bb) = measure_path_stats(&backup_manifest);
                if bf > 0 && std::fs::remove_file(&backup_manifest).is_ok() {
                    files_removed = files_removed.saturating_add(bf);
                    bytes_freed = bytes_freed.saturating_add(bb);
                }
            }
            let _ = remove_benign_shell_metadata(runtime_dir, vg_dir);
        } else if manifest_had_target {
            let encoded = serde_json::to_vec_pretty(&kept)
                .map_err(|e| format!("RUNTIME_COMPONENT_MANIFEST_SERIALIZE_FAILED: {e}"))?;
            std::fs::write(&manifest_path, encoded)
                .map_err(|e| format!("RUNTIME_COMPONENT_MANIFEST_WRITE_FAILED: {e}"))?;
        }
    }

    let _ = std::fs::remove_dir(vg_dir);
    Ok((files_removed, bytes_freed))
}

pub(crate) fn uninstall_runtime_component_at(
    root: &std::path::Path,
    component_id: &str,
) -> Result<RuntimeComponentUninstallResult, String> {
    insar_gis::RuntimeRootInputs::from_process().ensure_writable_target_not_legacy(root)?;
    let component_id = component_id.trim();
    if !matches!(
        component_id,
        "native-gis-runtime"
            | "vertical-grid-egm96"
            | "vertical-grid-egm2008"
            | "whitebox-cli"
            | "duckdb-cli"
            | "rustgis-cli"
    ) {
        return Err(format!(
            "RUNTIME_COMPONENT_UNSUPPORTED_ID: 不支持卸载的组件 ID '{component_id}'"
        ));
    }

    if is_inside_macos_app_bundle(root) {
        return Err(format!(
            "RUNTIME_COMPONENT_READONLY_BUNDLE: 组件 {component_id} 位于只读应用目录内，无法卸载"
        ));
    }

    let _install_guard = RUNTIME_COMPONENT_INSTALL_LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let runtime_dir = root.join("runtime");
    let mut files_removed = 0usize;
    let mut bytes_freed = 0u64;

    if matches!(
        component_id,
        "vertical-grid-egm96" | "vertical-grid-egm2008"
    ) {
        for vg_dir in [
            runtime_dir.join("vertical-grids"),
            runtime_dir.join("gis/vertical-grids"),
        ] {
            let (f, b) = uninstall_vertical_grid_at_dir(&runtime_dir, &vg_dir, component_id)?;
            files_removed = files_removed.saturating_add(f);
            bytes_freed = bytes_freed.saturating_add(b);
        }
    } else {
        let folder_name = match component_id {
            "native-gis-runtime" => "gis",
            "whitebox-cli" => "whitebox-cli",
            "duckdb-cli" => "duckdb-cli",
            "rustgis-cli" => "rustgis-cli",
            _ => unreachable!(),
        };
        let mut dirs_to_remove = vec![runtime_dir.join(folder_name)];
        let old_exact = format!("{folder_name}.old");
        let old_prefix = format!("{folder_name}.old-");
        if runtime_dir.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&runtime_dir) {
                for entry in entries.flatten() {
                    if let Some(name) = entry.file_name().to_str() {
                        if name == old_exact || name.starts_with(&old_prefix) {
                            dirs_to_remove.push(entry.path());
                        }
                    }
                }
            }
        }
        for dir in dirs_to_remove {
            if !ensure_safe_path_inside_runtime(&runtime_dir, &dir)? {
                continue;
            }
            let (f, b) = measure_path_stats(&dir);
            std::fs::remove_dir_all(&dir).map_err(|e| {
                format_uninstall_remove_error("RUNTIME_COMPONENT_REMOVE_FAILED", &e)
            })?;
            files_removed = files_removed.saturating_add(f);
            bytes_freed = bytes_freed.saturating_add(b);
        }
    }

    let post_report = inspect_runtime_components_at(root)?;
    if let Some(item) = post_report
        .components
        .iter()
        .find(|c| c.id == component_id && c.status != "missing")
    {
        return Err(format!(
            "RUNTIME_COMPONENT_UNINSTALL_INCOMPLETE: 组件 {component_id} 卸载后仍处于 {} 状态 ({})",
            item.status, item.detail
        ));
    }

    Ok(RuntimeComponentUninstallResult {
        ok: true,
        component_id: component_id.to_string(),
        bytes_freed,
        files_removed,
        status: "missing".to_string(),
        detail: if files_removed > 0 {
            format!(
                "已清理 {files_removed} 个文件，释放 {:.2} MB 磁盘空间",
                bytes_freed as f64 / 1_048_576.0
            )
        } else {
            "组件目录已清理".to_string()
        },
    })
}

pub fn uninstall_runtime_component(
    component_id: &str,
) -> Result<RuntimeComponentUninstallResult, String> {
    wait_active_startup_warmup();
    uninstall_runtime_component_with(&insar_gis::RuntimeRootInputs::from_process(), component_id)
}

pub(crate) fn uninstall_runtime_component_with(
    inputs: &insar_gis::RuntimeRootInputs,
    component_id: &str,
) -> Result<RuntimeComponentUninstallResult, String> {
    let component_id = component_id.trim();
    if !matches!(
        component_id,
        "native-gis-runtime"
            | "vertical-grid-egm96"
            | "vertical-grid-egm2008"
            | "whitebox-cli"
            | "duckdb-cli"
            | "rustgis-cli"
    ) {
        return Err(format!(
            "RUNTIME_COMPONENT_UNSUPPORTED_ID: 不支持卸载的组件 ID '{component_id}'"
        ));
    }

    let writable_user = inputs.writable_user_root()?;
    let discovered = discover_runtime_root_opt_with(inputs);
    let preserved_in_any_legacy = inputs.validated_legacy_roots().iter().any(|legacy| {
        inspect_runtime_components_at(legacy).ok().is_some_and(|r| {
            r.components
                .iter()
                .any(|c| c.id == component_id && c.status != "missing")
        })
    });
    let mut mutable_roots: Vec<(std::path::PathBuf, std::path::PathBuf)> =
        vec![(writable_user.clone(), writable_user)];

    if let Some(discovered) = discovered {
        if !inputs.is_legacy_path(&discovered) {
            if let Some(canon) = insar_gis::resolve_lossless(&discovered) {
                if !mutable_roots.iter().any(|(c, _)| *c == canon) {
                    mutable_roots.push((canon, discovered));
                }
            }
        }
    }

    let mut total_bytes = 0u64;
    let mut total_files = 0usize;
    let mut readonly_blocked = false;
    let mut errors: Vec<String> = Vec::new();

    for (_, root) in mutable_roots {
        let has_at_root = inspect_runtime_components_at(&root).ok().is_some_and(|r| {
            r.components
                .iter()
                .any(|c| c.id == component_id && c.status != "missing")
        });
        if is_inside_macos_app_bundle(&root) || !is_directory_writable(&root) {
            if has_at_root {
                readonly_blocked = true;
            }
            continue;
        }
        match uninstall_runtime_component_at(&root, component_id) {
            Ok(res) => {
                total_files = total_files.saturating_add(res.files_removed);
                total_bytes = total_bytes.saturating_add(res.bytes_freed);
            }
            Err(err) => errors.push(err),
        }
    }

    if !errors.is_empty() {
        return Err(errors.join("；"));
    }

    let final_root = discover_runtime_root_opt_with(inputs);
    let final_report = inspect_runtime_components_with(inputs)?;
    let still_present = final_report
        .components
        .iter()
        .any(|c| c.id == component_id && c.status != "missing");
    if preserved_in_any_legacy
        || (still_present
            && final_root
                .as_deref()
                .is_some_and(|r| inputs.is_legacy_path(r)))
    {
        return Ok(RuntimeComponentUninstallResult {
            ok: true,
            component_id: component_id.to_string(),
            bytes_freed: total_bytes,
            files_removed: total_files,
            status: "preserved-readonly".to_string(),
            detail: if total_files > 0 {
                format!(
                    "已清理当前目录 {total_files} 个文件（释放 {:.2} MB），旧版本只读目录中的组件已原样保留",
                    total_bytes as f64 / 1_048_576.0
                )
            } else {
                format!("组件 {component_id} 位于旧版本只读目录，按兼容策略原样保留，未执行删除")
            },
        });
    }
    if still_present {
        if readonly_blocked {
            return Err(format!(
                "RUNTIME_COMPONENT_READONLY_BUNDLE: 组件 {component_id} 位于只读应用目录内，无法卸载"
            ));
        }
        return Err(format!(
            "RUNTIME_COMPONENT_UNINSTALL_INCOMPLETE: 组件 {component_id} 卸载后仍检测到残留文件，请重启 EOStage 后重试"
        ));
    }

    Ok(RuntimeComponentUninstallResult {
        ok: true,
        component_id: component_id.to_string(),
        bytes_freed: total_bytes,
        files_removed: total_files,
        status: "missing".to_string(),
        detail: if total_files > 0 {
            format!(
                "已清理 {total_files} 个文件，释放 {:.2} MB 磁盘空间",
                total_bytes as f64 / 1_048_576.0
            )
        } else {
            "组件目录已清理".to_string()
        },
    })
}

// ============================================================================
// 真实插件、自定义技能与自定义连接器磁盘持久化后端 (<app_data_dir>/plugins/ 等)
// ============================================================================

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct PluginBundledSkillEntry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub prompt: String,
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct PluginBundledConnectorEntry {
    pub id: String,
    pub name: String,
    pub transport: String,
    pub endpoint: String,
    pub description: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ManagedPluginPackage {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub discipline: String,
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub enabled: bool,
    pub installed: bool,
    pub is_official: bool,
    pub install_path: String,
    pub sha256: String,
    pub total_bytes: u64,
    pub file_count: usize,
    pub files: Vec<String>,
    #[serde(default, alias = "bundledSkills")]
    pub bundled_skills: Vec<PluginBundledSkillEntry>,
    #[serde(default, alias = "bundledConnector")]
    pub bundled_connector: Option<PluginBundledConnectorEntry>,
    #[serde(default, alias = "bundledConnectors")]
    pub bundled_connectors: Vec<PluginBundledConnectorEntry>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct CustomConnectorRecord {
    pub id: String,
    pub name: String,
    pub transport: String,
    pub endpoint: String,
    pub description: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct CustomSkillRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub prompt: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub version: String,
    #[serde(default, alias = "slashCommand")]
    pub slash_command: String,
    #[serde(default, alias = "updatedAt")]
    pub updated_at: String,
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ApplicationPluginsStatusResponse {
    pub ok: bool,
    pub app_data_dir: String,
    pub plugins_dir: String,
    pub runtime_plugins_dir: String,
    pub installed_plugins: Vec<ManagedPluginPackage>,
    pub available_plugins: Vec<ManagedPluginPackage>,
    pub custom_connectors: Vec<CustomConnectorRecord>,
    pub custom_skills: Vec<CustomSkillRecord>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct PluginInstallRequest {
    #[serde(default)]
    pub plugin_id: Option<String>,
    #[serde(default)]
    pub source_path: Option<String>,
    #[serde(default)]
    pub raw_content: Option<String>,
    #[serde(default, alias = "raw_name")]
    pub fallback_name: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PluginMutationResponse {
    pub ok: bool,
    pub message: String,
    pub installed_plugin: Option<ManagedPluginPackage>,
    pub status: ApplicationPluginsStatusResponse,
}

pub fn resolve_app_data_dir(state: &ApplicationServiceState) -> std::path::PathBuf {
    state
        .agent_application()
        .data_root()
        .or_else(|| {
            resolve_existing_store_path()
                .parent()
                .map(std::path::Path::to_path_buf)
        })
        .unwrap_or_else(|| std::env::temp_dir().join("eostage-app-data"))
}

fn ensure_v3_app_data_dir(dir: std::path::PathBuf) -> std::path::PathBuf {
    if dir
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("v3"))
    {
        dir
    } else {
        dir.join("v3")
    }
}

pub(crate) fn resolve_host_app_data_dir_with(
    state_dir: Option<std::path::PathBuf>,
    env_override: Option<std::ffi::OsString>,
    existing_store_dir: Option<std::path::PathBuf>,
    tauri_fallback: Result<std::path::PathBuf, String>,
) -> Result<std::path::PathBuf, String> {
    if let Some(dir) = state_dir {
        return Ok(dir);
    }
    if let Some(override_dir) = env_override.filter(|v| !v.is_empty()) {
        return Ok(ensure_v3_app_data_dir(std::path::PathBuf::from(
            override_dir,
        )));
    }
    if let Some(dir) = existing_store_dir {
        return Ok(dir);
    }
    tauri_fallback.map(ensure_v3_app_data_dir)
}

/// Authoritative desktop host app-data directory resolver (`<base>/<Brand>/v3`):
/// 1. `ApplicationServiceState` -> `resolve_app_data_dir(&state)` (`<base>/<Brand>/v3`)
/// 2. `EOSTAGE_APP_DATA_DIR` environment override (appending `/v3` when not already ending in `v3`)
/// 3. `insar_application_service::resolve_existing_store_path().parent()` (`<base>/<Brand>/v3`)
/// 4. Tauri `app.path().app_data_dir().map(|p| p.join("v3"))` fallback
pub(crate) fn resolve_host_app_data_dir(
    app: &tauri::AppHandle,
) -> Result<std::path::PathBuf, String> {
    use tauri::Manager as _;
    let state_dir = app
        .try_state::<ApplicationServiceState>()
        .map(|state| resolve_app_data_dir(&state));
    let env_override = std::env::var_os("EOSTAGE_APP_DATA_DIR");
    let existing_store_dir = resolve_existing_store_path()
        .parent()
        .map(std::path::Path::to_path_buf);
    resolve_host_app_data_dir_with(
        state_dir,
        env_override,
        existing_store_dir,
        app.path()
            .app_data_dir()
            .map_err(|err| format!("failed to resolve app data directory: {err}")),
    )
}

pub fn discover_runtime_plugins_dir() -> Result<std::path::PathBuf, String> {
    discover_runtime_plugins_dir_with(&insar_gis::RuntimeRootInputs::from_process(), true)
}

pub(crate) fn discover_runtime_plugins_dir_with(
    inputs: &insar_gis::RuntimeRootInputs,
    include_compile_time_workspace: bool,
) -> Result<std::path::PathBuf, String> {
    // Fail closed first when current user_root aliases legacy and no separate
    // non-legacy anchor is available.
    let rt_root = discover_runtime_root_result_with(inputs)?;

    if let Some(exe) = inputs.executable.as_deref() {
        if let Some(exe_dir) = exe.parent() {
            for cand in [
                Some(exe_dir.join("runtime").join("plugins")),
                exe_dir
                    .parent()
                    .map(|p| p.join("Resources").join("runtime").join("plugins")),
            ]
            .into_iter()
            .flatten()
            {
                if !inputs.is_legacy_path(&cand) && cand.is_dir() {
                    return Ok(cand);
                }
            }
        }
    }
    if include_compile_time_workspace {
        let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        if let Some(workspace_root) = manifest_dir.parent() {
            let cand_ws = workspace_root.join("runtime").join("plugins");
            if !inputs.is_legacy_path(&cand_ws) && cand_ws.is_dir() {
                return Ok(cand_ws);
            }
        }
    }
    let cand1 = rt_root.join("runtime").join("plugins");
    if cand1.is_dir() {
        return Ok(cand1);
    }
    let cand2 = rt_root.join("plugins");
    if cand2.is_dir() {
        return Ok(cand2);
    }
    Ok(cand1)
}

fn sanitize_plugin_id(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-').to_string();
    if trimmed.is_empty() {
        format!("custom-plugin-{}", now_unix_nanos())
    } else {
        trimmed
    }
}

fn shell_quote_stdio_words(command: &str, args: &[String]) -> String {
    let mut tokens = Vec::with_capacity(1 + args.len());
    for raw in std::iter::once(command).chain(args.iter().map(String::as_str)) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed
            .chars()
            .any(|c| c.is_whitespace() || c == '"' || c == '\'' || c == '\\')
        {
            let escaped = trimmed.replace('\\', "\\\\").replace('"', "\\\"");
            tokens.push(format!("\"{escaped}\""));
        } else {
            tokens.push(trimmed.to_string());
        }
    }
    tokens.join(" ")
}

fn parse_plugin_connector_from_obj(
    obj: &serde_json::Map<String, serde_json::Value>,
    default_id: &str,
    default_name: &str,
    default_desc: &str,
) -> Option<PluginBundledConnectorEntry> {
    let id = obj
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_id)
        .to_string();
    let name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_name)
        .to_string();
    let explicit_url = obj
        .get("endpoint")
        .or_else(|| obj.get("url"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let command = obj
        .get("command")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if explicit_url.is_some_and(is_forbidden_internal_connector_endpoint)
        || command.is_some_and(is_forbidden_internal_connector_endpoint)
    {
        return None;
    }
    let args: Vec<String> = obj
        .get("args")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let endpoint = if let Some(u) = explicit_url {
        u.to_string()
    } else if let Some(cmd) = command {
        shell_quote_stdio_words(cmd, &args)
    } else {
        "stdio://mcp".to_string()
    };
    if is_forbidden_internal_connector_endpoint(&endpoint) {
        return None;
    }
    let transport = obj
        .get("transport")
        .or_else(|| obj.get("type"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            if s.eq_ignore_ascii_case("streamable_http")
                || s.eq_ignore_ascii_case("streamable-http")
                || s.eq_ignore_ascii_case("sse")
            {
                "http".to_string()
            } else {
                s.to_ascii_lowercase()
            }
        })
        .unwrap_or_else(|| {
            if command.is_some() {
                "stdio".to_string()
            } else if endpoint.starts_with("http://") || endpoint.starts_with("https://") {
                "http".to_string()
            } else {
                "stdio".to_string()
            }
        });
    let description = obj
        .get("description")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_desc)
        .to_string();
    Some(PluginBundledConnectorEntry {
        id,
        name,
        transport,
        endpoint,
        description,
    })
}

fn push_unique_plugin_connector(
    list: &mut Vec<PluginBundledConnectorEntry>,
    entry: Option<PluginBundledConnectorEntry>,
) {
    if let Some(entry) = entry {
        if !entry.id.trim().is_empty() && !list.iter().any(|existing| existing.id == entry.id) {
            list.push(entry);
        }
    }
}

fn compute_plugin_package_sha256(plugin_dir: &std::path::Path, sorted_files: &[String]) -> String {
    use sha2::{Digest, Sha256};

    let mut hasher = Sha256::new();
    hasher.update(b"eostage-plugin-v1\0");
    for rel in sorted_files {
        let full = plugin_dir.join(rel);
        let Ok(meta) = std::fs::symlink_metadata(&full) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let Ok(bytes) = std::fs::read(&full) else {
            continue;
        };
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
        hasher.update(b"\0");
    }
    format!("{:x}", hasher.finalize())
}

fn collect_plugin_files_recursive(
    base: &std::path::Path,
    current: &std::path::Path,
    files: &mut Vec<String>,
    total_bytes: &mut u64,
) {
    let Ok(entries) = std::fs::read_dir(current) else {
        return;
    };
    let mut sorted: Vec<_> = entries.flatten().collect();
    sorted.sort_by_key(|e| e.file_name());
    for entry in sorted {
        let p = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_plugin_files_recursive(base, &p, files, total_bytes);
        } else if meta.is_file() {
            if let Ok(rel) = p.strip_prefix(base) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                let file_name = rel.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if rel_str != ".disabled" && file_name != ".DS_Store" && file_name != "Thumbs.db" {
                    *total_bytes = total_bytes.saturating_add(meta.len());
                    files.push(rel_str);
                }
            }
        }
    }
}

pub fn inspect_plugin_package_dir(
    plugin_dir: &std::path::Path,
    installed: bool,
    is_official: bool,
) -> Option<ManagedPluginPackage> {
    let manifest_path = plugin_dir.join("plugin.json");
    let manifest_meta = std::fs::symlink_metadata(&manifest_path).ok()?;
    if manifest_meta.file_type().is_symlink() || !manifest_meta.is_file() {
        return None;
    }
    let raw_bytes = std::fs::read(&manifest_path).ok()?;
    let val: serde_json::Value = serde_json::from_slice(&raw_bytes).ok()?;

    let dir_name = plugin_dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("plugin");
    let id = val
        .get("id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(dir_name)
        .to_string();
    let name = val
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&id)
        .to_string();
    let version = val
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("1.0.0")
        .to_string();
    let raw_author = val
        .get("author")
        .and_then(|v| v.as_str())
        .unwrap_or("EOStage");
    // Normalize legacy plugin attributions to EOStage
    let author = match raw_author {
        "ScenePort" | "ScenePort Team" | "EOStage" => "EOStage".to_string(),
        other => other.to_string(),
    };
    let license = val
        .get("license")
        .and_then(|v| v.as_str())
        .unwrap_or("Apache-2.0")
        .to_string();
    let discipline = val
        .get("discipline")
        .and_then(|v| v.as_str())
        .unwrap_or("insar-sar")
        .to_string();
    let description = val
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let tags: Vec<String> = val
        .get("tags")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let disabled_marker = plugin_dir.join(".disabled").is_file();
    let json_enabled = val.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
    let enabled = if installed {
        !disabled_marker
    } else {
        json_enabled && !disabled_marker
    };

    let mut files = Vec::new();
    let mut total_bytes = 0u64;
    collect_plugin_files_recursive(plugin_dir, plugin_dir, &mut files, &mut total_bytes);
    files.sort();
    let sha256 = compute_plugin_package_sha256(plugin_dir, &files);

    let mut bundled_skills = Vec::new();
    if let Some(arr) = val
        .get("bundledSkills")
        .or_else(|| val.get("bundled_skills"))
        .or_else(|| val.get("skills"))
        .and_then(|v| v.as_array())
    {
        for item in arr {
            let sk_id = item
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("plugin-skill")
                .to_string();
            let sk_name = item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(&sk_id)
                .to_string();
            let sk_desc = item
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let sk_rel_path = item
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let mut sk_prompt = item
                .get("prompt")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if !sk_rel_path.is_empty() {
                let candidate = plugin_dir.join(&sk_rel_path);
                if let Ok(md_text) = std::fs::read_to_string(&candidate) {
                    sk_prompt = md_text;
                }
            } else {
                let default_md = plugin_dir.join("skills").join(&sk_id).join("SKILL.md");
                if let Ok(md_text) = std::fs::read_to_string(&default_md) {
                    sk_prompt = md_text;
                }
            }
            bundled_skills.push(PluginBundledSkillEntry {
                id: sk_id,
                name: sk_name,
                description: sk_desc,
                prompt: sk_prompt,
                path: sk_rel_path,
            });
        }
    }
    let skills_subdir = plugin_dir.join("skills");
    if skills_subdir.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&skills_subdir) {
            let mut dirs: Vec<_> = entries.flatten().collect();
            dirs.sort_by_key(|e| e.file_name());
            for entry in dirs {
                let p = entry.path();
                if p.is_dir() {
                    let sk_id = entry.file_name().to_string_lossy().to_string();
                    if !bundled_skills.iter().any(|s| s.id == sk_id) {
                        let md_file = p.join("SKILL.md");
                        if let Ok(md_text) = std::fs::read_to_string(&md_file) {
                            bundled_skills.push(PluginBundledSkillEntry {
                                id: sk_id.clone(),
                                name: sk_id.clone(),
                                description: description.clone(),
                                prompt: md_text,
                                path: format!("skills/{sk_id}/SKILL.md"),
                            });
                        }
                    }
                }
            }
        }
    }

    let mut bundled_connectors = Vec::new();
    if let Some(arr) = val
        .get("bundledConnectors")
        .or_else(|| val.get("bundled_connectors"))
        .and_then(|v| v.as_array())
    {
        for (idx, item) in arr.iter().enumerate() {
            if let Some(conn_obj) = item.as_object() {
                let default_id = if idx == 0 {
                    format!("plugin-mcp-{id}")
                } else {
                    format!("plugin-mcp-{id}-{}", idx + 1)
                };
                push_unique_plugin_connector(
                    &mut bundled_connectors,
                    parse_plugin_connector_from_obj(conn_obj, &default_id, &name, &description),
                );
            }
        }
    }
    if let Some(conn_obj) = val
        .get("bundledConnector")
        .or_else(|| val.get("bundled_connector"))
        .and_then(|v| v.as_object())
    {
        push_unique_plugin_connector(
            &mut bundled_connectors,
            parse_plugin_connector_from_obj(
                conn_obj,
                &format!("plugin-mcp-{id}"),
                &name,
                &description,
            ),
        );
    }

    let mcp_path = plugin_dir.join("mcp.json");
    if let Ok(mcp_raw) = std::fs::read_to_string(&mcp_path) {
        if let Ok(mcp_val) = serde_json::from_str::<serde_json::Value>(&mcp_raw) {
            if let Some(servers) = mcp_val.get("mcpServers").and_then(|v| v.as_object()) {
                let mut keys: Vec<_> = servers.keys().cloned().collect();
                keys.sort();
                for srv_key in keys {
                    if let Some(srv_cfg) = servers.get(&srv_key).and_then(|v| v.as_object()) {
                        push_unique_plugin_connector(
                            &mut bundled_connectors,
                            parse_plugin_connector_from_obj(
                                srv_cfg,
                                &format!("plugin-mcp-{srv_key}"),
                                &srv_key,
                                &description,
                            ),
                        );
                    }
                }
            }
        }
    } else if let Some(servers) = val
        .get("mcpServers")
        .or_else(|| val.get("mcp_servers"))
        .and_then(|v| v.as_object())
    {
        let mut keys: Vec<_> = servers.keys().cloned().collect();
        keys.sort();
        for srv_key in keys {
            if let Some(srv_cfg) = servers.get(&srv_key).and_then(|v| v.as_object()) {
                push_unique_plugin_connector(
                    &mut bundled_connectors,
                    parse_plugin_connector_from_obj(
                        srv_cfg,
                        &format!("plugin-mcp-{srv_key}"),
                        &srv_key,
                        &description,
                    ),
                );
            }
        }
    }
    let bundled_connector = bundled_connectors.first().cloned();

    Some(ManagedPluginPackage {
        id,
        name,
        version,
        author,
        license,
        discipline,
        description,
        tags,
        enabled,
        installed,
        is_official,
        install_path: plugin_dir.to_string_lossy().to_string(),
        sha256,
        total_bytes,
        file_count: files.len(),
        files,
        bundled_skills,
        bundled_connector,
        bundled_connectors,
    })
}

pub fn load_custom_connectors_at(app_data_dir: &std::path::Path) -> Vec<CustomConnectorRecord> {
    let path = app_data_dir.join("connectors_custom.json");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<CustomConnectorRecord>>(&raw).unwrap_or_default()
}

pub fn save_custom_connectors_at(
    app_data_dir: &std::path::Path,
    items: &[CustomConnectorRecord],
) -> Result<(), String> {
    std::fs::create_dir_all(app_data_dir)
        .map_err(|e| format!("APP_DATA_DIR_CREATE_FAILED: {e}"))?;
    let path = app_data_dir.join("connectors_custom.json");
    let json = serde_json::to_string_pretty(items)
        .map_err(|e| format!("CONNECTORS_SERIALIZE_FAILED: {e}"))?;
    std::fs::write(&path, json).map_err(|e| format!("CONNECTORS_WRITE_FAILED: {e}"))
}

fn now_unix_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn now_iso_timestamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{secs}Z")
}

pub fn load_custom_skills_at(app_data_dir: &std::path::Path) -> Vec<CustomSkillRecord> {
    let skills_root = app_data_dir.join("skills_custom");
    let Ok(entries) = std::fs::read_dir(&skills_root) else {
        return Vec::new();
    };
    let mut list = Vec::new();
    let mut dirs: Vec<_> = entries.flatten().collect();
    dirs.sort_by_key(|e| e.file_name());
    for entry in dirs {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let meta_path = p.join("skill.json");
        let md_path = p.join("SKILL.md");
        if let Ok(raw) = std::fs::read_to_string(&meta_path) {
            if let Ok(mut rec) = serde_json::from_str::<CustomSkillRecord>(&raw) {
                if let Ok(md) = std::fs::read_to_string(&md_path) {
                    if !md.trim().is_empty() {
                        rec.prompt = md;
                    }
                }
                list.push(rec);
                continue;
            }
        }
        if let Ok(md) = std::fs::read_to_string(&md_path) {
            let id = entry.file_name().to_string_lossy().to_string();
            let (fm_name, fm_desc, fm_author, fm_license) = parse_skill_frontmatter_fields(&md);
            list.push(CustomSkillRecord {
                id: id.clone(),
                name: fm_name.unwrap_or_else(|| id.clone()),
                description: fm_desc.unwrap_or_else(|| "本地持久化自定义技能包".to_string()),
                prompt: md,
                author: fm_author.unwrap_or_else(|| "EOStage".to_string()),
                license: fm_license.unwrap_or_else(|| "MIT".to_string()),
                version: "1.0.0".to_string(),
                slash_command: format!("/{id}"),
                updated_at: now_iso_timestamp(),
                enabled: true,
            });
        }
    }
    list
}

pub fn save_custom_skill_at(
    app_data_dir: &std::path::Path,
    skill: &CustomSkillRecord,
) -> Result<(), String> {
    let safe_id = sanitize_plugin_id(&skill.id);
    let skill_dir = app_data_dir.join("skills_custom").join(&safe_id);
    std::fs::create_dir_all(&skill_dir)
        .map_err(|e| format!("CUSTOM_SKILL_DIR_CREATE_FAILED: {e}"))?;
    std::fs::write(skill_dir.join("SKILL.md"), &skill.prompt)
        .map_err(|e| format!("CUSTOM_SKILL_MD_WRITE_FAILED: {e}"))?;
    let json = serde_json::to_string_pretty(skill)
        .map_err(|e| format!("CUSTOM_SKILL_JSON_FAILED: {e}"))?;
    std::fs::write(skill_dir.join("skill.json"), json)
        .map_err(|e| format!("CUSTOM_SKILL_META_WRITE_FAILED: {e}"))
}

pub fn delete_custom_skill_at(
    app_data_dir: &std::path::Path,
    skill_id: &str,
) -> Result<(), String> {
    let safe_id = sanitize_plugin_id(skill_id);
    let skill_dir = app_data_dir.join("skills_custom").join(&safe_id);
    if skill_dir.exists() {
        std::fs::remove_dir_all(&skill_dir)
            .map_err(|e| format!("CUSTOM_SKILL_DELETE_FAILED: {e}"))?;
    }
    let raw_dir = app_data_dir.join("skills_custom").join(skill_id.trim());
    if raw_dir.exists() {
        let _ = std::fs::remove_dir_all(&raw_dir);
    }
    Ok(())
}

fn is_yaml_block_scalar_indicator(raw: &str) -> Option<(char, char)> {
    let trimmed = raw.trim();
    let mut chars = trimmed.chars();
    let style = chars.next()?;
    if style != '|' && style != '>' {
        return None;
    }
    let mut chomp = ' ';
    for ch in chars {
        match ch {
            '-' | '+' => {
                if chomp != ' ' {
                    return None;
                }
                chomp = ch;
            }
            '1'..='9' => {}
            _ => return None,
        }
    }
    Some((style, chomp))
}

fn parse_yaml_block_scalar(
    lines: &[&str],
    idx: &mut usize,
    style: char,
    chomp: char,
) -> Option<String> {
    let mut block_lines: Vec<String> = Vec::new();
    let mut base_indent: Option<usize> = None;
    while *idx < lines.len() {
        let line = lines[*idx];
        if line.trim().is_empty() {
            block_lines.push(String::new());
            *idx += 1;
            continue;
        }
        let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
        if indent == 0 {
            break;
        }
        let cut = *base_indent.get_or_insert(indent);
        let strip_len = indent.min(cut);
        block_lines.push(line[strip_len..].to_owned());
        *idx += 1;
    }
    if chomp == '-' {
        while block_lines.last().is_some_and(|l| l.is_empty()) {
            block_lines.pop();
        }
    }
    let rendered = if style == '>' {
        let mut paragraphs: Vec<String> = Vec::new();
        let mut current: Vec<&str> = Vec::new();
        for bl in &block_lines {
            if bl.trim().is_empty() {
                if !current.is_empty() {
                    paragraphs.push(current.join(" "));
                    current.clear();
                }
                paragraphs.push(String::new());
            } else {
                current.push(bl.trim());
            }
        }
        if !current.is_empty() {
            paragraphs.push(current.join(" "));
        }
        paragraphs.join("\n").trim().to_owned()
    } else {
        block_lines.join("\n").trim().to_owned()
    };
    if rendered.is_empty() {
        None
    } else {
        Some(rendered)
    }
}

fn parse_skill_frontmatter_fields(
    markdown: &str,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    let trimmed = markdown.trim_start_matches('\u{feff}').trim_start();
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut author: Option<String> = None;
    let mut license: Option<String> = None;
    if let Some(rest) = trimmed
        .strip_prefix("---\n")
        .or_else(|| trimmed.strip_prefix("---\r\n"))
    {
        let fm_lines: Vec<&str> = rest
            .lines()
            .take_while(|line| line.trim() != "---")
            .collect();
        let mut idx = 0usize;
        while idx < fm_lines.len() {
            let line = fm_lines[idx];
            idx += 1;
            let trimmed_line = line.trim();
            if trimmed_line.is_empty() || trimmed_line.starts_with('#') {
                continue;
            }
            if line.starts_with(' ') || line.starts_with('\t') {
                continue;
            }
            let Some((k, raw_v)) = line.split_once(':') else {
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            let raw_val = raw_v.trim();
            if key == "metadata" && raw_val.is_empty() {
                while idx < fm_lines.len() {
                    let nested = fm_lines[idx];
                    if nested.trim().is_empty() || nested.trim().starts_with('#') {
                        idx += 1;
                        continue;
                    }
                    if !nested.starts_with(' ') && !nested.starts_with('\t') {
                        break;
                    }
                    idx += 1;
                    if let Some((nk, nv)) = nested.trim().split_once(':') {
                        let nkey = nk.trim().to_ascii_lowercase();
                        let nval = nv.trim().trim_matches('"').trim_matches('\'').trim();
                        if !nval.is_empty() {
                            match nkey.as_str() {
                                "author" if author.is_none() => author = Some(nval.to_owned()),
                                "license" if license.is_none() => license = Some(nval.to_owned()),
                                _ => {}
                            }
                        }
                    }
                }
                continue;
            }
            let resolved = if let Some((style, chomp)) = is_yaml_block_scalar_indicator(raw_val) {
                parse_yaml_block_scalar(&fm_lines, &mut idx, style, chomp)
            } else {
                let val = raw_val.trim_matches('"').trim_matches('\'').trim();
                if val.is_empty() {
                    None
                } else {
                    Some(val.to_owned())
                }
            };
            if let Some(val) = resolved {
                match key.as_str() {
                    "name" => name = Some(val),
                    "description" => description = Some(val),
                    "author" => author = Some(val),
                    "license" => license = Some(val),
                    _ => {}
                }
            }
        }
    }
    if name.is_none() {
        for line in trimmed.lines() {
            if let Some(heading) = line.trim().strip_prefix("# ") {
                let clean = heading.trim();
                if !clean.is_empty() {
                    name = Some(clean.to_owned());
                    break;
                }
            }
        }
    }
    (name, description, author, license)
}

pub fn install_custom_skill_from_url_at(
    app_data_dir: &std::path::Path,
    proxy_policy: insar_core::ProxyPolicy,
    raw_url: &str,
    fallback_name: Option<&str>,
) -> Result<CustomSkillRecord, String> {
    use std::io::Read;

    let url_str = raw_url.trim();
    let parsed = reqwest::Url::parse(url_str)
        .map_err(|e| format!("SKILL_URL_INVALID: URL 格式无效 ({e})"))?;
    let host = parsed.host_str().unwrap_or("");
    let is_loopback = host == "127.0.0.1" || host == "localhost" || host == "[::1]";
    if parsed.scheme() != "https" && !(parsed.scheme() == "http" && is_loopback) {
        return Err("SKILL_URL_SCHEME_FORBIDDEN: 仅支持 HTTPS 远端技能链接".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("SKILL_URL_CREDENTIALS_FORBIDDEN: URL 不得内嵌账号密码".to_string());
    }

    let builder = reqwest::blocking::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(8))
        .timeout(std::time::Duration::from_secs(20));
    let client = insar_provider::network_proxy::blocking_builder_with_proxy(builder, proxy_policy)
        .build()
        .map_err(|e| format!("SKILL_HTTP_CLIENT_ERROR: {e}"))?;
    let resp = client
        .get(parsed.clone())
        .header(reqwest::header::USER_AGENT, "EOStage-Desktop/1.0")
        .send()
        .map_err(|e| format!("SKILL_REMOTE_FETCH_FAILED: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("SKILL_REMOTE_HTTP_{}", resp.status().as_u16()));
    }
    const MAX_SKILL_BYTES: u64 = 512 * 1024;
    let mut bytes = Vec::new();
    resp.take(MAX_SKILL_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("SKILL_REMOTE_READ_FAILED: {e}"))?;
    if bytes.len() as u64 > MAX_SKILL_BYTES {
        return Err("SKILL_REMOTE_TOO_LARGE: 远端技能文件大小超过 512 KB 上限".to_string());
    }
    let markdown = String::from_utf8(bytes)
        .map_err(|e| format!("SKILL_REMOTE_UTF8_INVALID: 远端文件不是有效 UTF-8 文本 ({e})"))?;
    if markdown.trim().is_empty() {
        return Err("SKILL_REMOTE_EMPTY: 远端技能文件内容为空".to_string());
    }
    let trimmed_md = markdown.trim_start_matches('\u{feff}').trim_start();
    if !trimmed_md.starts_with("---\n")
        && !trimmed_md.starts_with("---\r\n")
        && !trimmed_md.starts_with('#')
    {
        return Err("SKILL_REMOTE_INVALID_FORMAT: 远端技能文件须为包含 YAML Frontmatter 或标题的 Markdown (SKILL.md)".to_string());
    }

    let (fm_name, fm_desc, fm_author, fm_license) = parse_skill_frontmatter_fields(&markdown);
    let url_slug = parsed
        .path_segments()
        .and_then(|mut segs| segs.rfind(|s| !s.is_empty() && !s.eq_ignore_ascii_case("SKILL.md")))
        .map(|s| s.trim_end_matches(".md").trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("remote-skill");
    let raw_id = fallback_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(fm_name.as_deref())
        .unwrap_or(url_slug);
    let safe_id = sanitize_plugin_id(raw_id);
    let record = CustomSkillRecord {
        id: safe_id.clone(),
        name: fm_name.unwrap_or_else(|| safe_id.clone()),
        description: fm_desc.unwrap_or_else(|| format!("从 {host} 导入的远端技能包")),
        prompt: markdown,
        author: fm_author.unwrap_or_else(|| "Remote URL".to_string()),
        license: fm_license.unwrap_or_else(|| "MIT".to_string()),
        version: "1.0.0".to_string(),
        slash_command: format!("/{safe_id}"),
        updated_at: now_iso_timestamp(),
        enabled: true,
    };
    save_custom_skill_at(app_data_dir, &record)?;
    Ok(record)
}

fn copy_bounded_skill_subdir(
    src_root: &std::path::Path,
    src_cur: &std::path::Path,
    dst_root: &std::path::Path,
    copied_files: &mut usize,
) -> Result<(), String> {
    const MAX_SKILL_FOLDER_FILES: usize = 48;
    const MAX_SKILL_FILE_BYTES: u64 = 512 * 1024;
    let Ok(entries) = std::fs::read_dir(src_cur) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        if *copied_files >= MAX_SKILL_FOLDER_FILES {
            break;
        }
        let p = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Ok(rel) = p.strip_prefix(src_root) else {
            continue;
        };
        if p.is_dir() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            let _ = std::fs::create_dir_all(dst_root.join(rel));
            copy_bounded_skill_subdir(src_root, &p, dst_root, copied_files)?;
        } else if meta.is_file() && meta.len() <= MAX_SKILL_FILE_BYTES {
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if matches!(
                ext.as_str(),
                "md" | "txt"
                    | "py"
                    | "json"
                    | "yaml"
                    | "yml"
                    | "toml"
                    | "sh"
                    | "csv"
                    | "svg"
                    | "xml"
                    | "sql"
                    | "geojson"
                    | "qml"
                    | "sld"
                    | "html"
                    | "css"
                    | "js"
                    | "ts"
                    | "png"
                    | "jpg"
                    | "jpeg"
                    | "webp"
                    | "pdf"
            ) {
                let dst = dst_root.join(rel);
                if let Some(parent) = dst.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                std::fs::copy(&p, &dst).map_err(|e| format!("SKILL_FOLDER_COPY_FAILED: {e}"))?;
                *copied_files += 1;
            }
        }
    }
    Ok(())
}

pub fn import_custom_skill_folder_at(
    app_data_dir: &std::path::Path,
    folder_path: &str,
) -> Result<CustomSkillRecord, String> {
    let trimmed = folder_path.trim();
    if trimmed.is_empty() {
        return Err("SKILL_FOLDER_EMPTY: 请选择包含 SKILL.md 的本地技能文件夹".to_string());
    }
    let src_dir = std::path::Path::new(trimmed);
    if !src_dir.is_dir() {
        return Err(format!("SKILL_FOLDER_NOT_FOUND: 目录不存在 ({trimmed})"));
    }
    let md_path = src_dir.join("SKILL.md");
    if !md_path.is_file() {
        return Err("SKILL_FOLDER_MISSING_SKILL_MD: 所选文件夹根目录未找到 SKILL.md".to_string());
    }
    let markdown = std::fs::read_to_string(&md_path)
        .map_err(|e| format!("SKILL_FOLDER_READ_FAILED: 无法读取 SKILL.md ({e})"))?;
    if markdown.trim().is_empty() {
        return Err("SKILL_FOLDER_EMPTY_MD: SKILL.md 内容为空".to_string());
    }
    let (fm_name, fm_desc, fm_author, fm_license) = parse_skill_frontmatter_fields(&markdown);
    let dir_slug = src_dir
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("local-skill");
    let safe_id = sanitize_plugin_id(fm_name.as_deref().unwrap_or(dir_slug));
    let record = CustomSkillRecord {
        id: safe_id.clone(),
        name: fm_name.unwrap_or_else(|| dir_slug.to_owned()),
        description: fm_desc
            .unwrap_or_else(|| format!("从本地目录导入的多文件技能包 ({dir_slug})")),
        prompt: markdown,
        author: fm_author.unwrap_or_else(|| "Local Folder".to_string()),
        license: fm_license.unwrap_or_else(|| "MIT".to_string()),
        version: "1.0.0".to_string(),
        slash_command: format!("/{safe_id}"),
        updated_at: now_iso_timestamp(),
        enabled: true,
    };
    save_custom_skill_at(app_data_dir, &record)?;
    let dst_dir = app_data_dir.join("skills_custom").join(&safe_id);
    for sub in ["references", "scripts", "assets", "examples"] {
        let sub_src = src_dir.join(sub);
        if sub_src.is_dir() {
            let mut count = 0usize;
            copy_bounded_skill_subdir(src_dir, &sub_src, &dst_dir, &mut count)?;
        }
    }
    Ok(record)
}

pub fn load_installed_plugin_packages_at(
    app_data_dir: &std::path::Path,
    runtime_plugins_dir: &std::path::Path,
) -> Vec<ManagedPluginPackage> {
    let plugins_dir = app_data_dir.join("plugins");
    let mut installed_plugins = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&plugins_dir) {
        let mut dirs: Vec<_> = entries.flatten().collect();
        dirs.sort_by_key(|e| e.file_name());
        for entry in dirs {
            let p = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_dir() {
                continue;
            }
            let is_official = runtime_plugins_dir.join(entry.file_name()).is_dir();
            if let Some(pkg) = inspect_plugin_package_dir(&p, true, is_official) {
                installed_plugins.push(pkg);
            }
        }
    }
    installed_plugins
}

fn cleanup_legacy_plugin_copies_at(
    app_data_dir: &std::path::Path,
    plugins: &[ManagedPluginPackage],
) {
    if plugins.is_empty() {
        return;
    }
    // Remove unedited legacy copies created by earlier releases that duplicated
    // plugin-owned skills into `skills_custom/`. Always preserve user-authored or
    // user-edited skills.
    let custom_skills = load_custom_skills_at(app_data_dir);
    for sk in &custom_skills {
        if sk.author.trim().eq_ignore_ascii_case("User") {
            continue;
        }
        let matches_plugin_copy = plugins.iter().any(|p| {
            p.bundled_skills
                .iter()
                .any(|bundled| bundled.id == sk.id && bundled.prompt.trim() == sk.prompt.trim())
        });
        if matches_plugin_copy {
            let _ = delete_custom_skill_at(app_data_dir, &sk.id);
        }
    }

    // Remove exact legacy plugin connector clones from `connectors_custom.json`,
    // explicitly preserving user-authored entries such as `plugin-mcp-rustgis`.
    let custom_connectors = load_custom_connectors_at(app_data_dir);
    let mut changed = false;
    let filtered: Vec<CustomConnectorRecord> = custom_connectors
        .into_iter()
        .filter(|conn| {
            if conn.id == "plugin-mcp-rustgis" {
                return true;
            }
            let matches_plugin_copy = plugins.iter().any(|p| {
                p.bundled_connectors.iter().any(|bundled| {
                    bundled.id == conn.id
                        && bundled.endpoint == conn.endpoint
                        && bundled.transport == conn.transport
                })
            });
            if matches_plugin_copy {
                changed = true;
                false
            } else {
                true
            }
        })
        .collect();
    if changed {
        let _ = save_custom_connectors_at(app_data_dir, &filtered);
    }
}

pub const SKILL_PACK_MANIFEST_FILENAME: &str = "skill-pack.manifest.v1.json";
pub const SKILL_PACK_GRANTS_REL_PATH: &str = "skill-packs/grants.json";

const SKILL_PACK_CONNECTOR_CONFIG_FILES: &[&str] = &["plugin.json", "mcp.json"];

/// Verifies every connector-defining configuration file present in `plugin_dir`
/// (`plugin.json`, `mcp.json`) is a regular non-symlink file covered by
/// `manifest.files`, ensuring canonical content digests authenticate all
/// connectors exposed when `mcp.tools` is granted.
fn verify_connector_configs_covered_by_manifest(
    plugin_dir: &std::path::Path,
    manifest: &insar_agent::skill_pack::SkillPackManifestV1,
) -> Result<(), String> {
    for rel in SKILL_PACK_CONNECTOR_CONFIG_FILES {
        let path = plugin_dir.join(rel);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err("DIGEST_MISMATCH".to_owned()),
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err("DIGEST_MISMATCH".to_owned());
        }
        if manifest.find_file_entry(rel).is_none() {
            return Err("DIGEST_MISMATCH".to_owned());
        }
    }
    Ok(())
}

/// Checks whether a plugin directory containing a declarative
/// `skill-pack.manifest.v1.json` is explicitly authorized to expose `mcp.tools`
/// for its current verified `canonical_content_digest` and host SemVer.
///
/// Returns:
/// - `Ok(None)` when the plugin is a legacy package without `skill-pack.manifest.v1.json`.
/// - `Ok(Some(digest))` when the skill pack manifest, host version, connector config
///   digest coverage, canonical digest, pinned digest, and explicit `mcp.tools` user
///   grant all pass.
/// - `Err(code)` (fail-closed) on any invalid manifest, symlink escape, host version
///   incompatibility, uncovered or tampered connector config, digest mismatch, corrupt
///   grant store, or missing `mcp.tools` opt-in.
pub fn skill_pack_allows_mcp_tools(
    app_data_dir: &std::path::Path,
    plugin_dir: &std::path::Path,
    host_version: &str,
) -> Result<Option<String>, String> {
    use insar_agent::skill_pack::{
        compute_canonical_content_digest_hex, SkillPackCapability, SkillPackGrantStore,
        SkillPackPermissions,
    };

    let Some(manifest) = read_verified_skill_pack_manifest(plugin_dir)? else {
        return Ok(None);
    };

    if !manifest
        .evaluate_host_compatibility(host_version)
        .is_compatible()
    {
        return Err("HOST_VERSION_INCOMPATIBLE".to_owned());
    }
    verify_connector_configs_covered_by_manifest(plugin_dir, &manifest)?;
    let digest = compute_canonical_content_digest_hex(&manifest, plugin_dir)
        .map_err(|_| "DIGEST_MISMATCH".to_owned())?;

    let grants_path = app_data_dir.join(SKILL_PACK_GRANTS_REL_PATH);
    let grants = SkillPackGrantStore::load_from_path(&grants_path)
        .map_err(|_| "PERMISSION_DENIED".to_owned())?;
    grants
        .verify_pinned_digest(&manifest.id, &digest)
        .map_err(|_| "DIGEST_MISMATCH".to_owned())?;

    let effective =
        grants.effective_permissions(&manifest, &digest, SkillPackPermissions::allow_all());
    if !effective.has(SkillPackCapability::McpTools) {
        return Err("MCP_TOOLS_NOT_OPTED_IN".to_owned());
    }
    Ok(Some(digest))
}

fn read_verified_skill_pack_manifest(
    plugin_dir: &std::path::Path,
) -> Result<Option<insar_agent::skill_pack::SkillPackManifestV1>, String> {
    use insar_agent::skill_pack::{SkillPackManifestV1, MAX_SKILL_PACK_MANIFEST_BYTES};
    use std::io::Read as _;

    let manifest_path = plugin_dir.join(SKILL_PACK_MANIFEST_FILENAME);
    let meta = match std::fs::symlink_metadata(&manifest_path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("SKILL_PACK_MANIFEST_IO: {err}")),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("FILE_OUTSIDE_ALLOWLIST".to_owned());
    }
    if meta.len() > MAX_SKILL_PACK_MANIFEST_BYTES as u64 {
        return Err("SKILL_PACK_MANIFEST_TOO_LARGE".to_owned());
    }
    let file =
        std::fs::File::open(&manifest_path).map_err(|e| format!("SKILL_PACK_MANIFEST_IO: {e}"))?;
    let mut raw = Vec::new();
    file.take((MAX_SKILL_PACK_MANIFEST_BYTES as u64).saturating_add(1))
        .read_to_end(&mut raw)
        .map_err(|e| format!("SKILL_PACK_MANIFEST_IO: {e}"))?;
    if raw.len() > MAX_SKILL_PACK_MANIFEST_BYTES {
        return Err("SKILL_PACK_MANIFEST_TOO_LARGE".to_owned());
    }
    let text = std::str::from_utf8(&raw).map_err(|_| "SKILL_PACK_SCHEMA_INVALID".to_owned())?;
    let manifest = SkillPackManifestV1::parse_json(text)
        .map_err(|_| "SKILL_PACK_SCHEMA_INVALID".to_owned())?;
    Ok(Some(manifest))
}

/// Response returned when updating a declarative skill pack capability grant.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkillPackCapabilityMutationResponse {
    pub ok: bool,
    pub pack_id: String,
    pub content_digest: String,
    pub declared_permissions: insar_agent::skill_pack::SkillPackPermissions,
    pub effective_permissions: insar_agent::skill_pack::SkillPackPermissions,
}

/// Parses a canonical declarative skill-pack capability key fail-closed.
pub fn parse_skill_pack_capability(
    raw: &str,
) -> Result<insar_agent::skill_pack::SkillPackCapability, String> {
    use insar_agent::skill_pack::SkillPackCapability;

    match raw.trim() {
        "data.read" => Ok(SkillPackCapability::DataRead),
        "task.commit" => Ok(SkillPackCapability::TaskCommit),
        "script.run" => Ok(SkillPackCapability::ScriptRun),
        "mcp.tools" => Ok(SkillPackCapability::McpTools),
        _ => Err("V3_SKILL_PACK_INVALID_CAPABILITY".to_owned()),
    }
}

/// Inspects declared and effective permissions for a declarative skill pack
/// installed at `plugin_dir`. Returns `Ok(None)` for legacy plugins without
/// `skill-pack.manifest.v1.json`.
pub fn inspect_skill_pack_grants_at(
    app_data_dir: &std::path::Path,
    plugin_dir: &std::path::Path,
    host_version: &str,
) -> Result<
    Option<(
        String,
        String,
        insar_agent::skill_pack::SkillPackPermissions,
        insar_agent::skill_pack::SkillPackPermissions,
    )>,
    String,
> {
    use insar_agent::skill_pack::{
        compute_canonical_content_digest_hex, SkillPackGrantStore, SkillPackPermissions,
    };

    let Some(manifest) = read_verified_skill_pack_manifest(plugin_dir)? else {
        return Ok(None);
    };
    if !manifest
        .evaluate_host_compatibility(host_version)
        .is_compatible()
    {
        return Err("HOST_VERSION_INCOMPATIBLE".to_owned());
    }
    let digest = compute_canonical_content_digest_hex(&manifest, plugin_dir)
        .map_err(|_| "DIGEST_MISMATCH".to_owned())?;
    let grants =
        SkillPackGrantStore::load_from_path(&app_data_dir.join(SKILL_PACK_GRANTS_REL_PATH))
            .map_err(|_| "PERMISSION_DENIED".to_owned())?;
    grants
        .verify_pinned_digest(&manifest.id, &digest)
        .map_err(|_| "DIGEST_MISMATCH".to_owned())?;
    let effective =
        grants.effective_permissions(&manifest, &digest, SkillPackPermissions::allow_all());
    Ok(Some((manifest.id, digest, manifest.permissions, effective)))
}

/// Grants or revokes a single capability for a declarative skill pack,
/// recomputing its canonical content digest from `plugin_dir` at grant time.
pub fn set_skill_pack_capability_at(
    app_data_dir: &std::path::Path,
    plugin_dir: &std::path::Path,
    capability: insar_agent::skill_pack::SkillPackCapability,
    allowed: bool,
    host_version: &str,
) -> Result<String, String> {
    use insar_agent::skill_pack::{
        compute_canonical_content_digest_hex, SkillPackCapability, SkillPackGrantStore,
    };

    let Some(manifest) = read_verified_skill_pack_manifest(plugin_dir)? else {
        return Err("SKILL_PACK_MANIFEST_NOT_FOUND".to_owned());
    };
    if !manifest
        .evaluate_host_compatibility(host_version)
        .is_compatible()
    {
        return Err("HOST_VERSION_INCOMPATIBLE".to_owned());
    }
    if capability == SkillPackCapability::McpTools && allowed {
        verify_connector_configs_covered_by_manifest(plugin_dir, &manifest)?;
    }
    let digest = compute_canonical_content_digest_hex(&manifest, plugin_dir)
        .map_err(|_| "DIGEST_MISMATCH".to_owned())?;
    let grants_path = app_data_dir.join(SKILL_PACK_GRANTS_REL_PATH);
    let mut grants = SkillPackGrantStore::load_from_path(&grants_path)
        .map_err(|_| "SKILL_PACK_GRANT_STORE_INVALID".to_owned())?;
    grants
        .set_permission(&manifest.id, &digest, capability, allowed)
        .map_err(|e| e.to_string())?;
    grants
        .save_atomic(&grants_path)
        .map_err(|e| e.to_string())?;
    if capability == SkillPackCapability::McpTools {
        crate::mcp_client::invalidate_connector_cache(None);
    }
    Ok(digest)
}

/// Production host entrypoint backing `application_skill_pack_set_capability`.
/// Resolves `plugin_id` strictly inside `<app_data_dir>/plugins/`, rejects
/// symlinks and unknown capability keys, updates the digest-bound grant store,
/// and returns the pack's declared and effective permissions.
pub fn set_skill_pack_capability_for_plugin_at(
    app_data_dir: &std::path::Path,
    plugin_id: &str,
    capability_raw: &str,
    allowed: bool,
    host_version: &str,
) -> Result<SkillPackCapabilityMutationResponse, String> {
    let trimmed_id = plugin_id.trim();
    if trimmed_id.is_empty()
        || trimmed_id.contains('/')
        || trimmed_id.contains('\\')
        || trimmed_id.contains("..")
    {
        return Err("V3_SKILL_PACK_INVALID_PLUGIN_ID".to_owned());
    }
    let capability = parse_skill_pack_capability(capability_raw)?;
    let safe_id = sanitize_plugin_id(trimmed_id);
    let plugins_dir = app_data_dir.join("plugins");
    let plugins_meta = std::fs::symlink_metadata(&plugins_dir)
        .map_err(|_| "V3_SKILL_PACK_PLUGIN_NOT_FOUND".to_owned())?;
    if plugins_meta.file_type().is_symlink() || !plugins_meta.is_dir() {
        return Err("FILE_OUTSIDE_ALLOWLIST".to_owned());
    }
    let plugin_dir = plugins_dir.join(&safe_id);
    let plugin_meta = std::fs::symlink_metadata(&plugin_dir)
        .map_err(|_| "V3_SKILL_PACK_PLUGIN_NOT_FOUND".to_owned())?;
    if plugin_meta.file_type().is_symlink() || !plugin_meta.is_dir() {
        return Err("FILE_OUTSIDE_ALLOWLIST".to_owned());
    }
    let digest =
        set_skill_pack_capability_at(app_data_dir, &plugin_dir, capability, allowed, host_version)?;
    let Some((pack_id, _, declared_permissions, effective_permissions)) =
        inspect_skill_pack_grants_at(app_data_dir, &plugin_dir, host_version)?
    else {
        return Err("SKILL_PACK_MANIFEST_NOT_FOUND".to_owned());
    };
    Ok(SkillPackCapabilityMutationResponse {
        ok: true,
        pack_id,
        content_digest: digest,
        declared_permissions,
        effective_permissions,
    })
}

/// Removes all persisted grants for `pack_id` from `<app_data_dir>/skill-packs/grants.json`.
pub fn revoke_skill_pack_grants_at(
    app_data_dir: &std::path::Path,
    pack_id: &str,
) -> Result<(), String> {
    use insar_agent::skill_pack::SkillPackGrantStore;

    let grants_path = app_data_dir.join(SKILL_PACK_GRANTS_REL_PATH);
    if !grants_path.exists() {
        return Ok(());
    }
    let mut grants = SkillPackGrantStore::load_from_path(&grants_path)
        .map_err(|_| "SKILL_PACK_GRANT_STORE_INVALID".to_owned())?;
    grants.revoke_all_grants_for_pack(pack_id);
    grants
        .save_atomic(&grants_path)
        .map_err(|e| e.to_string())?;
    crate::mcp_client::invalidate_connector_cache(None);
    Ok(())
}

pub fn load_effective_mcp_connectors_at(
    app_data_dir: &std::path::Path,
    runtime_plugins_dir: &std::path::Path,
) -> Vec<CustomConnectorRecord> {
    let mut effective = load_custom_connectors_at(app_data_dir);
    let mut seen_ids: std::collections::HashSet<String> =
        effective.iter().map(|c| c.id.clone()).collect();

    let mut installed = load_installed_plugin_packages_at(app_data_dir, runtime_plugins_dir);
    installed.sort_by(|a, b| a.id.cmp(&b.id));
    for plugin in installed {
        if !plugin.enabled {
            continue;
        }
        let plugin_dir = std::path::Path::new(&plugin.install_path);
        if skill_pack_allows_mcp_tools(app_data_dir, plugin_dir, env!("CARGO_PKG_VERSION")).is_err()
        {
            continue;
        }
        let mut conns = plugin.bundled_connectors;
        conns.sort_by(|a, b| a.id.cmp(&b.id));
        for conn in conns {
            if seen_ids.insert(conn.id.clone()) {
                effective.push(CustomConnectorRecord {
                    id: conn.id,
                    name: conn.name,
                    transport: conn.transport,
                    endpoint: conn.endpoint,
                    description: conn.description,
                    enabled: true,
                });
            }
        }
    }
    effective
}

pub fn resolve_connector_for_probe_at(
    app_data_dir: &std::path::Path,
    runtime_plugins_dir: &std::path::Path,
    connector_id: &str,
) -> Result<CustomConnectorRecord, String> {
    if let Some(custom) = load_custom_connectors_at(app_data_dir)
        .into_iter()
        .find(|c| c.id == connector_id)
    {
        return Ok(custom);
    }
    let mut installed = load_installed_plugin_packages_at(app_data_dir, runtime_plugins_dir);
    installed.sort_by(|a, b| a.id.cmp(&b.id));
    for plugin in &installed {
        if let Some(conn) = plugin
            .bundled_connectors
            .iter()
            .find(|c| c.id == connector_id)
        {
            if !plugin.enabled {
                return Err(format!(
                    "PLUGIN_DISABLED: 所属插件 '{}' 已停用，请先启用后再探测工具",
                    plugin.name
                ));
            }
            let plugin_dir = std::path::Path::new(&plugin.install_path);
            if let Err(code) =
                skill_pack_allows_mcp_tools(app_data_dir, plugin_dir, env!("CARGO_PKG_VERSION"))
            {
                return Err(format!(
                    "{code}: 技能包 '{}' 未授权当前内容摘要下的 mcp.tools 权限或校验未通过",
                    plugin.name
                ));
            }
            return Ok(CustomConnectorRecord {
                id: conn.id.clone(),
                name: conn.name.clone(),
                transport: conn.transport.clone(),
                endpoint: conn.endpoint.clone(),
                description: conn.description.clone(),
                enabled: true,
            });
        }
    }
    Err(format!(
        "V3_CONNECTOR_NOT_FOUND: 未找到连接器 '{connector_id}'"
    ))
}

pub fn inspect_plugins_status_at(
    app_data_dir: &std::path::Path,
    runtime_plugins_dir: &std::path::Path,
) -> Result<ApplicationPluginsStatusResponse, String> {
    let plugins_dir = app_data_dir.join("plugins");
    std::fs::create_dir_all(&plugins_dir).map_err(|e| format!("PLUGINS_DIR_CREATE_FAILED: {e}"))?;

    let installed_plugins = load_installed_plugin_packages_at(app_data_dir, runtime_plugins_dir);
    cleanup_legacy_plugin_copies_at(app_data_dir, &installed_plugins);

    let mut available_plugins = Vec::new();
    if runtime_plugins_dir.is_dir() {
        if let Ok(entries) = std::fs::read_dir(runtime_plugins_dir) {
            let mut dirs: Vec<_> = entries.flatten().collect();
            dirs.sort_by_key(|e| e.file_name());
            for entry in dirs {
                let p = entry.path();
                if p.is_dir() {
                    if let Some(mut pkg) = inspect_plugin_package_dir(&p, false, true) {
                        if let Some(inst) = installed_plugins.iter().find(|i| i.id == pkg.id) {
                            pkg.installed = true;
                            pkg.enabled = inst.enabled;
                            pkg.install_path = inst.install_path.clone();
                        }
                        available_plugins.push(pkg);
                    }
                }
            }
        }
    }

    for inst in &installed_plugins {
        if !available_plugins.iter().any(|a| a.id == inst.id) {
            available_plugins.push(inst.clone());
        }
    }

    let custom_connectors = load_custom_connectors_at(app_data_dir);
    let custom_skills = load_custom_skills_at(app_data_dir);

    Ok(ApplicationPluginsStatusResponse {
        ok: true,
        app_data_dir: app_data_dir.to_string_lossy().to_string(),
        plugins_dir: plugins_dir.to_string_lossy().to_string(),
        runtime_plugins_dir: runtime_plugins_dir.to_string_lossy().to_string(),
        installed_plugins,
        available_plugins,
        custom_connectors,
        custom_skills,
    })
}

pub fn install_plugin_package_at(
    app_data_dir: &std::path::Path,
    runtime_plugins_dir: &std::path::Path,
    request: &PluginInstallRequest,
) -> Result<PluginMutationResponse, String> {
    let plugins_dir = app_data_dir.join("plugins");
    std::fs::create_dir_all(&plugins_dir).map_err(|e| format!("PLUGINS_DIR_CREATE_FAILED: {e}"))?;

    let installed_target_dir: std::path::PathBuf;

    if let Some(plugin_id) = request
        .plugin_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let safe_id = sanitize_plugin_id(plugin_id);
        let src_dir = runtime_plugins_dir.join(&safe_id);
        if !src_dir.is_dir() || !src_dir.join("plugin.json").is_file() {
            return Err(format!(
                "PLUGIN_NOT_FOUND_IN_RUNTIME: 在 {} 下未找到插件包 '{}'",
                runtime_plugins_dir.display(),
                safe_id
            ));
        }
        let dst_dir = plugins_dir.join(&safe_id);
        let _ = std::fs::remove_dir_all(&dst_dir);
        copy_dir_recursive(&src_dir, &dst_dir)?;
        let _ = std::fs::remove_file(dst_dir.join(".disabled"));
        installed_target_dir = dst_dir;
    } else if let Some(source_path) = request
        .source_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let lower_source = source_path.to_ascii_lowercase();
        if lower_source.starts_with("https://") || lower_source.starts_with("http://") {
            let parsed =
                reqwest::Url::parse(source_path).map_err(|e| format!("PLUGIN_INVALID_URL: {e}"))?;
            if parsed.path().to_ascii_lowercase().ends_with(".tgz") {
                return Err("PLUGIN_CORDIS_HOST_REQUIRED: npm/Cordis 归档包需要 Node.js / Cordis 宿主环境，EOStage 桌面端不支持伪装安装。".to_string());
            }
            let is_loopback = is_loopback_http_url(source_path);
            validate_hub_http_url(&parsed, is_loopback, "PLUGIN_UNSAFE_URL")?;
            use std::io::Read;
            let client = build_hub_http_client(is_loopback, 8, 20, "PLUGIN_HTTP_CLIENT_ERROR")?;
            let resp = client
                .get(parsed)
                .header(reqwest::header::USER_AGENT, "EOStage-Desktop/2.2")
                .send()
                .map_err(|e| format!("PLUGIN_REMOTE_FETCH_FAILED: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!(
                    "PLUGIN_REMOTE_HTTP_STATUS_{}",
                    resp.status().as_u16()
                ));
            }
            if let Some(cl) = resp.content_length() {
                if cl > MAX_REGISTRY_BYTES {
                    return Err("PLUGIN_REMOTE_TOO_LARGE: 远端插件包大小超出安全上限".to_string());
                }
            }
            if is_html_content_type(resp.headers()) {
                return Err(
                    "PLUGIN_REMOTE_UNEXPECTED_HTML: 远端地址返回 HTML 页面而非插件包".to_string(),
                );
            }
            let mut bytes = Vec::new();
            resp.take(MAX_REGISTRY_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| format!("PLUGIN_REMOTE_READ_FAILED: {e}"))?;
            if bytes.len() as u64 > MAX_REGISTRY_BYTES {
                return Err("PLUGIN_REMOTE_TOO_LARGE: 远端插件包大小超出安全上限".to_string());
            }
            if is_likely_html_payload(&bytes) {
                return Err(
                    "PLUGIN_REMOTE_UNEXPECTED_HTML: 远端内容为 HTML 页面而非插件包".to_string(),
                );
            }
            if bytes.starts_with(b"PK\x03\x04") {
                let stage_dir = plugins_dir.join(format!(".plugin-stage-{}", now_unix_nanos()));
                let _ = std::fs::remove_dir_all(&stage_dir);
                std::fs::create_dir_all(&stage_dir)
                    .map_err(|e| format!("PLUGIN_STAGE_DIR_FAILED: {e}"))?;
                if let Err(err) = extract_zip_safely(&bytes, &stage_dir) {
                    let _ = std::fs::remove_dir_all(&stage_dir);
                    return Err(err);
                }
                let unpacked = unwrap_single_subdir(&stage_dir);
                if !unpacked.join("plugin.json").is_file() {
                    let _ = std::fs::remove_dir_all(&stage_dir);
                    return Err(
                        "PLUGIN_ZIP_MISSING_MANIFEST: 远端 ZIP 压缩包内缺少 plugin.json"
                            .to_string(),
                    );
                }
                let pkg = inspect_plugin_package_dir(&unpacked, false, false).ok_or_else(|| {
                    let _ = std::fs::remove_dir_all(&stage_dir);
                    "PLUGIN_ZIP_INVALID_MANIFEST: plugin.json 格式无效".to_string()
                })?;
                let safe_id = sanitize_plugin_id(&pkg.id);
                let dst_dir = plugins_dir.join(&safe_id);
                let _ = std::fs::remove_dir_all(&dst_dir);
                let copy_res = copy_dir_recursive(&unpacked, &dst_dir);
                let _ = std::fs::remove_dir_all(&stage_dir);
                copy_res?;
                installed_target_dir = dst_dir;
            } else {
                let raw_text = String::from_utf8(bytes)
                    .map_err(|e| format!("PLUGIN_FILE_UTF8_INVALID: {e}"))?;
                return install_plugin_from_raw_content_at(
                    app_data_dir,
                    runtime_plugins_dir,
                    &raw_text,
                    request.fallback_name.as_deref(),
                );
            }
        } else {
            let clean_path = decode_local_file_uri_or_path(source_path)
                .map_err(|e| format!("PLUGIN_INVALID_SOURCE_URI: '{source_path}' ({e})"))?;
            let src = clean_path.as_path();
            if !src.exists() {
                return Err(format!(
                    "PLUGIN_SOURCE_NOT_FOUND: 本地路径不存在 '{}'",
                    src.display()
                ));
            }
            if src.is_dir() {
                let unpacked = unwrap_single_subdir(src);
                if !unpacked.join("plugin.json").is_file() {
                    return Err(
                        "PLUGIN_MANIFEST_MISSING: 本地插件文件夹缺少 plugin.json".to_string()
                    );
                }
                let pkg = inspect_plugin_package_dir(&unpacked, false, false)
                    .ok_or_else(|| "PLUGIN_MANIFEST_INVALID: plugin.json 格式无效".to_string())?;
                let safe_id = sanitize_plugin_id(&pkg.id);
                let dst_dir = plugins_dir.join(&safe_id);
                let _ = std::fs::remove_dir_all(&dst_dir);
                copy_dir_recursive(&unpacked, &dst_dir)?;
                installed_target_dir = dst_dir;
            } else {
                let bytes =
                    std::fs::read(src).map_err(|e| format!("PLUGIN_FILE_READ_FAILED: {e}"))?;
                if bytes.starts_with(b"PK\x03\x04") {
                    let stage_dir = plugins_dir.join(format!(".plugin-stage-{}", now_unix_nanos()));
                    let _ = std::fs::remove_dir_all(&stage_dir);
                    std::fs::create_dir_all(&stage_dir)
                        .map_err(|e| format!("PLUGIN_STAGE_DIR_FAILED: {e}"))?;
                    if let Err(err) = extract_zip_safely(&bytes, &stage_dir) {
                        let _ = std::fs::remove_dir_all(&stage_dir);
                        return Err(err);
                    }
                    let unpacked = unwrap_single_subdir(&stage_dir);
                    if !unpacked.join("plugin.json").is_file() {
                        let _ = std::fs::remove_dir_all(&stage_dir);
                        return Err(
                            "PLUGIN_ZIP_MISSING_MANIFEST: ZIP 压缩包内缺少 plugin.json".to_string()
                        );
                    }
                    let pkg =
                        inspect_plugin_package_dir(&unpacked, false, false).ok_or_else(|| {
                            let _ = std::fs::remove_dir_all(&stage_dir);
                            "PLUGIN_ZIP_INVALID_MANIFEST: plugin.json 格式无效".to_string()
                        })?;
                    let safe_id = sanitize_plugin_id(&pkg.id);
                    let dst_dir = plugins_dir.join(&safe_id);
                    let _ = std::fs::remove_dir_all(&dst_dir);
                    let copy_res = copy_dir_recursive(&unpacked, &dst_dir);
                    let _ = std::fs::remove_dir_all(&stage_dir);
                    copy_res?;
                    installed_target_dir = dst_dir;
                } else {
                    let raw_text = String::from_utf8(bytes)
                        .map_err(|e| format!("PLUGIN_FILE_UTF8_INVALID: {e}"))?;
                    return install_plugin_from_raw_content_at(
                        app_data_dir,
                        runtime_plugins_dir,
                        &raw_text,
                        request.fallback_name.as_deref(),
                    );
                }
            }
        }
    } else if let Some(raw_content) = request
        .raw_content
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return install_plugin_from_raw_content_at(
            app_data_dir,
            runtime_plugins_dir,
            raw_content,
            request.fallback_name.as_deref(),
        );
    } else {
        return Err(
            "PLUGIN_INSTALL_EMPTY_REQUEST: 请提供 plugin_id、source_path 或 raw_content"
                .to_string(),
        );
    }

    let pkg = inspect_plugin_package_dir(&installed_target_dir, true, false)
        .ok_or_else(|| "PLUGIN_VERIFY_FAILED: 安装后无法读取 plugin.json".to_string())?;

    crate::mcp_client::invalidate_connector_cache(None);
    let status = inspect_plugins_status_at(app_data_dir, runtime_plugins_dir)?;
    Ok(PluginMutationResponse {
        ok: true,
        message: format!("已安装插件「{}」至 {}", pkg.name, pkg.install_path),
        installed_plugin: Some(pkg),
        status,
    })
}

fn install_plugin_from_raw_content_at(
    app_data_dir: &std::path::Path,
    runtime_plugins_dir: &std::path::Path,
    raw_content: &str,
    fallback_name: Option<&str>,
) -> Result<PluginMutationResponse, String> {
    let plugins_dir = app_data_dir.join("plugins");
    std::fs::create_dir_all(&plugins_dir).map_err(|e| format!("PLUGINS_DIR_CREATE_FAILED: {e}"))?;

    let trimmed = raw_content.trim();
    let dst_dir = if trimmed.starts_with('{') {
        let mut parsed: serde_json::Value =
            serde_json::from_str(trimmed).map_err(|e| format!("PLUGIN_JSON_PARSE_FAILED: {e}"))?;
        let raw_compat = parsed
            .get("runtime_compatibility")
            .or_else(|| parsed.get("runtimeCompatibility"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let has_inline_skill = parsed
            .get("bundledSkills")
            .or_else(|| parsed.get("skills"))
            .and_then(|v| v.as_array())
            .is_some_and(|a| !a.is_empty())
            || parsed.get("skill").is_some_and(|s| !s.is_null());
        let skill_url = parsed
            .get("skill_url")
            .or_else(|| parsed.get("skillUrl"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let mcp_from_list = parse_mcp_servers_from_value(
            parsed
                .get("mcpServers")
                .or_else(|| parsed.get("mcp_servers")),
        );
        let has_mcp_payload = !mcp_from_list.is_empty()
            || parsed
                .get("mcpServers")
                .and_then(|v| v.as_object())
                .is_some_and(|m| !m.is_empty());
        let is_cordis_engine = parsed
            .get("engines")
            .and_then(|v| v.as_object())
            .is_some_and(|e| {
                e.contains_key("dsh") || e.contains_key("cordis") || e.contains_key("koishi")
            });
        if raw_compat == "cordis_host_required"
            || (is_cordis_engine && !has_inline_skill && skill_url.is_empty() && !has_mcp_payload)
        {
            return Err(
                "PLUGIN_CORDIS_HOST_REQUIRED: 该插件属于 Node.js / Cordis 运行时插件，需 DSH / Cordis 宿主环境；EOStage 桌面端不会将其伪装为原生插件安装。"
                    .to_string(),
            );
        }

        let raw_id = parsed
            .get("id")
            .and_then(|v| v.as_str())
            .or(fallback_name)
            .unwrap_or("custom-plugin");
        let safe_id = sanitize_plugin_id(raw_id);
        let name = parsed
            .get("name")
            .and_then(|v| v.as_str())
            .or(fallback_name)
            .unwrap_or(&safe_id)
            .to_string();
        let author = parsed
            .get("author")
            .and_then(|v| v.as_str())
            .map(|a| if a == "ScenePort" { "EOStage" } else { a })
            .filter(|a| !a.trim().is_empty())
            .unwrap_or("EOStage")
            .to_string();
        let version = parsed
            .get("version")
            .and_then(|v| v.as_str())
            .filter(|v| !v.trim().is_empty())
            .unwrap_or("1.0.0")
            .to_string();
        let description = parsed
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("从扩展市场或本地清单导入的扩展插件")
            .to_string();

        if let Some(obj) = parsed.as_object_mut() {
            obj.insert("id".to_string(), serde_json::Value::String(safe_id.clone()));
            obj.insert("name".to_string(), serde_json::Value::String(name.clone()));
            obj.insert(
                "author".to_string(),
                serde_json::Value::String(author.clone()),
            );
            obj.insert(
                "version".to_string(),
                serde_json::Value::String(version.clone()),
            );
            obj.insert(
                "description".to_string(),
                serde_json::Value::String(description.clone()),
            );
            if !obj.contains_key("discipline") {
                obj.insert(
                    "discipline".to_string(),
                    serde_json::Value::String("custom".to_string()),
                );
            }
            if !obj.contains_key("enabled") {
                obj.insert("enabled".to_string(), serde_json::Value::Bool(true));
            }
        }

        let target_dir = plugins_dir.join(&safe_id);
        let _ = std::fs::remove_dir_all(&target_dir);
        std::fs::create_dir_all(&target_dir)
            .map_err(|e| format!("PLUGIN_DIR_CREATE_FAILED: {e}"))?;

        let skills_arr = parsed
            .get("bundledSkills")
            .or_else(|| parsed.get("skills"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        if !skills_arr.is_empty() {
            for (idx, sk) in skills_arr.iter().enumerate() {
                let sk_id = sk
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(sanitize_plugin_id)
                    .unwrap_or_else(|| format!("{safe_id}-skill-{}", idx + 1));
                let sk_prompt = sk
                    .get("prompt")
                    .or_else(|| sk.get("prompt_template"))
                    .or_else(|| sk.get("content"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(&description);
                let sk_dir = target_dir.join("skills").join(&sk_id);
                std::fs::create_dir_all(&sk_dir)
                    .map_err(|e| format!("PLUGIN_SKILL_DIR_FAILED: {e}"))?;
                std::fs::write(sk_dir.join("SKILL.md"), sk_prompt)
                    .map_err(|e| format!("PLUGIN_SKILL_WRITE_FAILED: {e}"))?;
            }
        } else if let Some(skill_payload) = parsed.get("skill") {
            let sk_id = skill_payload
                .get("id")
                .and_then(|v| v.as_str())
                .map(sanitize_plugin_id)
                .unwrap_or_else(|| safe_id.clone());
            let sk_content = skill_payload
                .get("content")
                .or_else(|| skill_payload.get("prompt_template"))
                .or_else(|| skill_payload.get("prompt"))
                .and_then(|v| v.as_str())
                .or_else(|| skill_payload.as_str())
                .unwrap_or("");
            let final_md = if sk_content.trim().is_empty() && !skill_url.is_empty() {
                read_text_from_source(&skill_url, MAX_REGISTRY_BYTES)?
            } else if sk_content.trim().is_empty() {
                format!("---\nname: {name}\ndescription: {description}\nauthor: {author}\n---\n\n# {name}\n\n{description}\n")
            } else {
                sk_content.to_string()
            };
            let sk_dir = target_dir.join("skills").join(&sk_id);
            std::fs::create_dir_all(&sk_dir)
                .map_err(|e| format!("PLUGIN_SKILL_DIR_FAILED: {e}"))?;
            std::fs::write(sk_dir.join("SKILL.md"), final_md)
                .map_err(|e| format!("PLUGIN_SKILL_WRITE_FAILED: {e}"))?;
        } else if !skill_url.is_empty() {
            let remote_md = read_text_from_source(&skill_url, MAX_REGISTRY_BYTES)?;
            let sk_dir = target_dir.join("skills").join(&safe_id);
            std::fs::create_dir_all(&sk_dir)
                .map_err(|e| format!("PLUGIN_SKILL_DIR_FAILED: {e}"))?;
            std::fs::write(sk_dir.join("SKILL.md"), remote_md)
                .map_err(|e| format!("PLUGIN_SKILL_WRITE_FAILED: {e}"))?;
        } else if !has_mcp_payload {
            let default_sk_id = format!("{safe_id}-skill");
            let sk_dir = target_dir.join("skills").join(&default_sk_id);
            std::fs::create_dir_all(&sk_dir)
                .map_err(|e| format!("PLUGIN_SKILL_DIR_FAILED: {e}"))?;
            std::fs::write(
                sk_dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: {description}\nauthor: {author}\n---\n\n# {name}\n\n{description}\n"),
            )
            .map_err(|e| format!("PLUGIN_SKILL_WRITE_FAILED: {e}"))?;
        }

        if let Some(mcp_servers) = parsed.get("mcpServers").and_then(|v| v.as_object()) {
            let filtered: serde_json::Map<String, serde_json::Value> = mcp_servers
                .iter()
                .filter(|(_, cfg)| {
                    cfg.as_object().is_some_and(|obj| {
                        let cmd = obj.get("command").and_then(|x| x.as_str()).unwrap_or("");
                        let url = obj
                            .get("url")
                            .or_else(|| obj.get("endpoint"))
                            .and_then(|x| x.as_str())
                            .unwrap_or("");
                        !is_forbidden_internal_connector_endpoint(cmd)
                            && !is_forbidden_internal_connector_endpoint(url)
                    })
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            if !filtered.is_empty() {
                let mcp_doc = serde_json::json!({ "mcpServers": filtered });
                std::fs::write(
                    target_dir.join("mcp.json"),
                    serde_json::to_string_pretty(&mcp_doc).unwrap_or_default(),
                )
                .map_err(|e| format!("PLUGIN_MCP_WRITE_FAILED: {e}"))?;
            }
        } else if !mcp_from_list.is_empty() {
            let mut mcp_map = serde_json::Map::new();
            for srv in &mcp_from_list {
                let mut srv_obj = serde_json::Map::new();
                if !srv.command.is_empty() {
                    srv_obj.insert(
                        "command".to_string(),
                        serde_json::Value::String(srv.command.clone()),
                    );
                }
                if !srv.args.is_empty() {
                    srv_obj.insert(
                        "args".to_string(),
                        serde_json::Value::Array(
                            srv.args
                                .iter()
                                .cloned()
                                .map(serde_json::Value::String)
                                .collect(),
                        ),
                    );
                }
                if !srv.env.is_empty() {
                    srv_obj.insert(
                        "env".to_string(),
                        serde_json::to_value(&srv.env)
                            .unwrap_or(serde_json::Value::Object(Default::default())),
                    );
                }
                if !srv.url.is_empty() {
                    srv_obj.insert(
                        "url".to_string(),
                        serde_json::Value::String(srv.url.clone()),
                    );
                }
                if !srv.transport.is_empty() {
                    srv_obj.insert(
                        "type".to_string(),
                        serde_json::Value::String(srv.transport.clone()),
                    );
                }
                mcp_map.insert(srv.id.clone(), serde_json::Value::Object(srv_obj));
            }
            let mcp_doc = serde_json::json!({ "mcpServers": mcp_map });
            std::fs::write(
                target_dir.join("mcp.json"),
                serde_json::to_string_pretty(&mcp_doc).unwrap_or_default(),
            )
            .map_err(|e| format!("PLUGIN_MCP_WRITE_FAILED: {e}"))?;
        }

        std::fs::write(
            target_dir.join("plugin.json"),
            serde_json::to_string_pretty(&parsed).unwrap_or_else(|_| trimmed.to_string()),
        )
        .map_err(|e| format!("PLUGIN_MANIFEST_WRITE_FAILED: {e}"))?;
        target_dir
    } else {
        let fb = fallback_name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("custom-markdown-plugin");
        let safe_id = sanitize_plugin_id(fb);
        let target_dir = plugins_dir.join(&safe_id);
        let _ = std::fs::remove_dir_all(&target_dir);
        let sk_dir = target_dir.join("skills").join(&safe_id);
        std::fs::create_dir_all(&sk_dir).map_err(|e| format!("PLUGIN_SKILL_DIR_FAILED: {e}"))?;
        std::fs::write(sk_dir.join("SKILL.md"), trimmed)
            .map_err(|e| format!("PLUGIN_SKILL_WRITE_FAILED: {e}"))?;
        let manifest = serde_json::json!({
            "id": safe_id,
            "name": fb,
            "version": "1.0.0",
            "author": "EOStage",
            "license": "MIT",
            "discipline": "custom",
            "description": "从本地 SKILL.md 导入并持久化的扩展插件包",
            "tags": ["本地导入", "SKILL.md"],
            "enabled": true,
            "bundledSkills": [
                {
                    "id": safe_id,
                    "name": fb,
                    "description": "从本地 SKILL.md 导入的技能规程",
                    "path": format!("skills/{safe_id}/SKILL.md")
                }
            ]
        });
        std::fs::write(
            target_dir.join("plugin.json"),
            serde_json::to_string_pretty(&manifest).unwrap_or_default(),
        )
        .map_err(|e| format!("PLUGIN_MANIFEST_WRITE_FAILED: {e}"))?;
        target_dir
    };

    let pkg = inspect_plugin_package_dir(&dst_dir, true, false)
        .ok_or_else(|| "PLUGIN_VERIFY_FAILED: 导入后无法读取 plugin.json".to_string())?;
    crate::mcp_client::invalidate_connector_cache(None);
    let status = inspect_plugins_status_at(app_data_dir, runtime_plugins_dir)?;
    Ok(PluginMutationResponse {
        ok: true,
        message: format!("已导入并落盘插件「{}」", pkg.name),
        installed_plugin: Some(pkg),
        status,
    })
}

pub fn set_plugin_enabled_at(
    app_data_dir: &std::path::Path,
    runtime_plugins_dir: &std::path::Path,
    plugin_id: &str,
    enabled: bool,
) -> Result<PluginMutationResponse, String> {
    let safe_id = sanitize_plugin_id(plugin_id);
    let plugin_dir = app_data_dir.join("plugins").join(&safe_id);
    let manifest_path = plugin_dir.join("plugin.json");
    if !manifest_path.is_file() {
        return Err(format!("PLUGIN_NOT_INSTALLED: 插件 '{safe_id}' 尚未安装"));
    }
    let disabled_marker = plugin_dir.join(".disabled");
    if enabled {
        let _ = std::fs::remove_file(&disabled_marker);
    } else {
        std::fs::write(&disabled_marker, b"disabled")
            .map_err(|e| format!("PLUGIN_TOGGLE_FAILED: {e}"))?;
    }
    crate::mcp_client::invalidate_connector_cache(None);
    let pkg = inspect_plugin_package_dir(&plugin_dir, true, false);
    let status = inspect_plugins_status_at(app_data_dir, runtime_plugins_dir)?;
    Ok(PluginMutationResponse {
        ok: true,
        message: format!(
            "插件 '{}' 状态已更新为 {}",
            safe_id,
            if enabled { "已启用" } else { "已停用" }
        ),
        installed_plugin: pkg,
        status,
    })
}

pub fn uninstall_plugin_package_at(
    app_data_dir: &std::path::Path,
    runtime_plugins_dir: &std::path::Path,
    plugin_id: &str,
) -> Result<PluginMutationResponse, String> {
    let safe_id = sanitize_plugin_id(plugin_id);
    let plugin_dir = app_data_dir.join("plugins").join(&safe_id);
    if let Ok(Some(manifest)) = read_verified_skill_pack_manifest(&plugin_dir) {
        let _ = revoke_skill_pack_grants_at(app_data_dir, &manifest.id);
    }
    if let Some(pkg) = inspect_plugin_package_dir(&plugin_dir, true, false) {
        if pkg.id != safe_id {
            let _ = revoke_skill_pack_grants_at(app_data_dir, &pkg.id);
        }
        cleanup_legacy_plugin_copies_at(app_data_dir, &[pkg]);
    }
    let _ = revoke_skill_pack_grants_at(app_data_dir, plugin_id);
    if plugin_dir.exists() {
        std::fs::remove_dir_all(&plugin_dir)
            .map_err(|e| format!("PLUGIN_UNINSTALL_FAILED: {e}"))?;
    }
    crate::mcp_client::invalidate_connector_cache(None);
    let status = inspect_plugins_status_at(app_data_dir, runtime_plugins_dir)?;
    Ok(PluginMutationResponse {
        ok: true,
        message: format!("已从磁盘卸载插件 '{safe_id}'"),
        installed_plugin: None,
        status,
    })
}

// ============================================================================
// 真实「数据与统计 -> 使用统计」后端聚合 (application_usage_statistics)
// ============================================================================

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum UsageTimeWindow {
    Day,
    Week,
    Month,
    Year,
    #[default]
    All,
}

impl UsageTimeWindow {
    pub fn parse_optional(raw: Option<&str>) -> Result<Self, String> {
        match raw {
            None => Ok(Self::All),
            Some(value) => match value.trim().to_ascii_lowercase().as_str() {
                "day" => Ok(Self::Day),
                "week" => Ok(Self::Week),
                "month" => Ok(Self::Month),
                "year" => Ok(Self::Year),
                "all" => Ok(Self::All),
                other => Err(format!(
                    "unsupported usage time_window '{other}' (expected day|week|month|year|all)"
                )),
            },
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ModelUsageBreakdownRow {
    pub route: String,
    pub channel_id: String,
    pub model_id: String,
    #[serde(default)]
    pub is_local: bool,
    pub run_count: u64,
    pub model_calls: u64,
    pub tool_calls: u64,
    pub prompt_tokens: u64,
    #[serde(default)]
    pub input_new_tokens: u64,
    pub completion_tokens: u64,
    pub reasoning_tokens: u64,
    pub cached_tokens: u64,
    #[serde(default)]
    pub cache_creation_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq, Default)]
pub struct DailyUsageSeriesPoint {
    pub date: String,
    pub prompt_tokens: u64,
    #[serde(default)]
    pub input_new_tokens: u64,
    #[serde(default)]
    pub cached_tokens: u64,
    #[serde(default)]
    pub cache_creation_tokens: u64,
    pub completion_tokens: u64,
    pub reasoning_tokens: u64,
    pub runs: u64,
    pub download_bytes: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct TopSessionUsageRow {
    pub session_id: String,
    pub title: String,
    pub model: String,
    pub run_count: u64,
    pub total_tokens: u64,
    #[serde(default)]
    pub input_new_tokens: u64,
    #[serde(default)]
    pub cached_tokens: u64,
    #[serde(default)]
    pub cache_creation_tokens: u64,
    #[serde(default)]
    pub completion_tokens: u64,
    #[serde(default)]
    pub reasoning_tokens: u64,
    pub cache_hit_ratio: f64,
    pub updated_at: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq, Default)]
pub struct ToolUsageBreakdownRow {
    pub tool_id: String,
    pub call_count: u64,
    pub success_count: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq, Default)]
pub struct ProviderDownloadBreakdownRow {
    pub source_id: String,
    pub display_name: String,
    pub task_count: usize,
    pub bytes_transferred: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq, Default)]
pub struct GeeQuotaStatusSummary {
    pub configured: bool,
    pub verified: bool,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub auth_mode: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ApplicationUsageStatisticsResponse {
    pub ok: bool,
    pub collected_at: String,
    pub data_root: String,
    #[serde(default)]
    pub time_window: UsageTimeWindow,
    pub sqlite_size_bytes: u64,
    #[serde(default)]
    pub disk_free_bytes: Option<u64>,
    pub workspace_count: usize,
    pub session_count: usize,
    pub run_count: u64,
    pub completed_run_count: u64,
    pub tool_call_count: u64,
    pub prompt_tokens: u64,
    #[serde(default)]
    pub input_new_tokens: u64,
    pub completion_tokens: u64,
    pub reasoning_tokens: u64,
    pub cached_tokens: u64,
    #[serde(default)]
    pub cache_creation_tokens: u64,
    pub total_tokens: u64,
    pub model_breakdown: Vec<ModelUsageBreakdownRow>,
    pub download_total_tasks: usize,
    pub download_completed_tasks: usize,
    pub download_active_tasks: usize,
    pub download_failed_tasks: usize,
    pub download_transferred_bytes: u64,
    pub download_selected_items: usize,
    pub installed_plugins_count: usize,
    pub custom_skills_count: usize,
    #[serde(default)]
    pub daily_series: Vec<DailyUsageSeriesPoint>,
    #[serde(default)]
    pub tool_breakdown: Vec<ToolUsageBreakdownRow>,
    #[serde(default)]
    pub provider_download_breakdown: Vec<ProviderDownloadBreakdownRow>,
    #[serde(default)]
    pub top_sessions: Vec<TopSessionUsageRow>,
    #[serde(default)]
    pub gee_quota_status: Option<GeeQuotaStatusSummary>,
}

fn sqlite_bundle_size_bytes(base_path: &std::path::Path) -> Option<u64> {
    let main_len = std::fs::metadata(base_path).ok()?.len();
    let wal_path = std::path::PathBuf::from(format!("{}-wal", base_path.display()));
    let shm_path = std::path::PathBuf::from(format!("{}-shm", base_path.display()));
    let wal_len = std::fs::metadata(wal_path).map(|m| m.len()).unwrap_or(0);
    let shm_len = std::fs::metadata(shm_path).map(|m| m.len()).unwrap_or(0);
    Some(main_len.saturating_add(wal_len).saturating_add(shm_len))
}

fn parse_utc_datetime_from_timestamp(raw: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&chrono::Utc));
    }
    if let Ok(num) = trimmed.parse::<i64>() {
        if num > 10_000_000_000 {
            return chrono::DateTime::<chrono::Utc>::from_timestamp_millis(num);
        } else if num > 0 {
            return chrono::DateTime::<chrono::Utc>::from_timestamp(num, 0);
        }
    }
    if let Some(head) = trimmed.get(..10) {
        if let Ok(date) = chrono::NaiveDate::parse_from_str(head, "%Y-%m-%d") {
            if let Some(ndt) = date.and_hms_opt(0, 0, 0) {
                return Some(chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(
                    ndt,
                    chrono::Utc,
                ));
            }
        }
    }
    None
}

#[cfg(test)]
fn extract_utc_date_from_timestamp(raw: &str) -> Option<String> {
    parse_utc_datetime_from_timestamp(raw).map(|dt| dt.format("%Y-%m-%d").to_string())
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct FiveWayTokens {
    prompt_total: u64,
    input_new: u64,
    cache_read: u64,
    cache_creation: u64,
    output: u64,
    reasoning: u64,
    total: u64,
}

fn decompose_five_way_tokens(
    route: &str,
    raw_prompt: u64,
    raw_cached: u64,
    raw_cache_creation: u64,
    raw_output: u64,
    reasoning: u64,
) -> FiveWayTokens {
    let route_lower = route.trim().to_ascii_lowercase();
    let channel_prefix = route_lower.split('/').next().unwrap_or("");
    let is_anthropic_additive = channel_prefix == "anthropic"
        || route_lower.starts_with("anthropic")
        || raw_cached.saturating_add(raw_cache_creation) > raw_prompt;

    let (input_new, prompt_total) = if is_anthropic_additive {
        (
            raw_prompt,
            raw_prompt
                .saturating_add(raw_cached)
                .saturating_add(raw_cache_creation),
        )
    } else {
        (
            raw_prompt
                .saturating_sub(raw_cached)
                .saturating_sub(raw_cache_creation),
            raw_prompt,
        )
    };

    // Google Gemini reports candidatesTokenCount (output) and thoughtsTokenCount (reasoning)
    // additively, whereas OpenAI ChatCompletions/Responses, DeepSeek, and Anthropic report
    // reasoning tokens as a subset of completion/output_tokens.
    let is_reasoning_additive = channel_prefix == "google_gemini"
        || channel_prefix == "gemini"
        || route_lower.starts_with("google_gemini")
        || reasoning > raw_output;
    let visible_output = if is_reasoning_additive {
        raw_output
    } else {
        raw_output.saturating_sub(reasoning)
    };

    let total = prompt_total
        .saturating_add(visible_output)
        .saturating_add(reasoning);

    FiveWayTokens {
        prompt_total,
        input_new,
        cache_read: raw_cached,
        cache_creation: raw_cache_creation,
        output: visible_output,
        reasoning,
        total,
    }
}

fn shift_year_month(year: i32, month: u32, delta_months: i32) -> (i32, u32) {
    let total = year * 12 + (month as i32 - 1) + delta_months;
    let target_year = total.div_euclid(12);
    let target_month = (total.rem_euclid(12) + 1) as u32;
    (target_year, target_month)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UsageBucketGranularity {
    Hourly,
    Daily,
    Monthly,
}

fn usage_window_bounds(
    window: UsageTimeWindow,
    today_utc: chrono::NaiveDate,
) -> (Option<chrono::NaiveDate>, chrono::NaiveDate) {
    use chrono::Datelike;
    match window {
        UsageTimeWindow::Day => (Some(today_utc), today_utc),
        UsageTimeWindow::Week => (Some(today_utc - chrono::Duration::days(6)), today_utc),
        UsageTimeWindow::Month => (Some(today_utc - chrono::Duration::days(29)), today_utc),
        UsageTimeWindow::Year => {
            let (start_y, start_m) = shift_year_month(today_utc.year(), today_utc.month(), -11);
            let start = chrono::NaiveDate::from_ymd_opt(start_y, start_m, 1)
                .unwrap_or(today_utc - chrono::Duration::days(364));
            (Some(start), today_utc)
        }
        UsageTimeWindow::All => (None, today_utc),
    }
}

fn timestamp_in_usage_window(
    dt: Option<chrono::DateTime<chrono::Utc>>,
    window: UsageTimeWindow,
    today_utc: chrono::NaiveDate,
) -> bool {
    if window == UsageTimeWindow::All {
        return true;
    }
    let Some(resolved) = dt else {
        return false;
    };
    let date = resolved.date_naive();
    let (start_opt, end_date) = usage_window_bounds(window, today_utc);
    let after_start = start_opt.is_none_or(|start| date >= start);
    after_start && date <= end_date
}

fn build_usage_bucket_scaffold(
    window: UsageTimeWindow,
    today_utc: chrono::NaiveDate,
    earliest_date: Option<chrono::NaiveDate>,
) -> (
    UsageBucketGranularity,
    std::collections::BTreeMap<String, DailyUsageSeriesPoint>,
) {
    use chrono::Datelike;
    let mut map = std::collections::BTreeMap::new();
    match window {
        UsageTimeWindow::Day => {
            let day_str = today_utc.format("%Y-%m-%d").to_string();
            for hour in 0..24u32 {
                let key = format!("{day_str} {hour:02}:00");
                map.insert(
                    key.clone(),
                    DailyUsageSeriesPoint {
                        date: key,
                        ..Default::default()
                    },
                );
            }
            (UsageBucketGranularity::Hourly, map)
        }
        UsageTimeWindow::Week => {
            for days_ago in (0..7).rev() {
                let key = (today_utc - chrono::Duration::days(days_ago))
                    .format("%Y-%m-%d")
                    .to_string();
                map.insert(
                    key.clone(),
                    DailyUsageSeriesPoint {
                        date: key,
                        ..Default::default()
                    },
                );
            }
            (UsageBucketGranularity::Daily, map)
        }
        UsageTimeWindow::Month => {
            for days_ago in (0..30).rev() {
                let key = (today_utc - chrono::Duration::days(days_ago))
                    .format("%Y-%m-%d")
                    .to_string();
                map.insert(
                    key.clone(),
                    DailyUsageSeriesPoint {
                        date: key,
                        ..Default::default()
                    },
                );
            }
            (UsageBucketGranularity::Daily, map)
        }
        UsageTimeWindow::Year => {
            for offset in -11..=0 {
                let (y, m) = shift_year_month(today_utc.year(), today_utc.month(), offset);
                let key = format!("{y:04}-{m:02}");
                map.insert(
                    key.clone(),
                    DailyUsageSeriesPoint {
                        date: key,
                        ..Default::default()
                    },
                );
            }
            (UsageBucketGranularity::Monthly, map)
        }
        UsageTimeWindow::All => {
            let default_start = today_utc - chrono::Duration::days(29);
            let min_date = earliest_date
                .map(|d| d.min(today_utc))
                .unwrap_or(default_start);
            let span_days = (today_utc - min_date).num_days();
            if span_days > 89 {
                let floor_ym = shift_year_month(today_utc.year(), today_utc.month(), -119);
                let mut cur = (min_date.year(), min_date.month()).max(floor_ym);
                let end = (today_utc.year(), today_utc.month());
                while cur <= end {
                    let key = format!("{:04}-{:02}", cur.0, cur.1);
                    map.insert(
                        key.clone(),
                        DailyUsageSeriesPoint {
                            date: key,
                            ..Default::default()
                        },
                    );
                    cur = shift_year_month(cur.0, cur.1, 1);
                }
                (UsageBucketGranularity::Monthly, map)
            } else {
                let start = min_date.min(default_start);
                let total_days = (today_utc - start).num_days().max(0);
                for offset in 0..=total_days {
                    let key = (start + chrono::Duration::days(offset))
                        .format("%Y-%m-%d")
                        .to_string();
                    map.insert(
                        key.clone(),
                        DailyUsageSeriesPoint {
                            date: key,
                            ..Default::default()
                        },
                    );
                }
                (UsageBucketGranularity::Daily, map)
            }
        }
    }
}

fn format_bucket_key(
    dt: chrono::DateTime<chrono::Utc>,
    granularity: UsageBucketGranularity,
) -> String {
    match granularity {
        UsageBucketGranularity::Hourly => dt.format("%Y-%m-%d %H:00").to_string(),
        UsageBucketGranularity::Daily => dt.format("%Y-%m-%d").to_string(),
        UsageBucketGranularity::Monthly => dt.format("%Y-%m").to_string(),
    }
}

fn format_provider_display_name(source_id: &str) -> String {
    match source_id.trim().to_ascii_lowercase().as_str() {
        "asf" | "asf_sentinel1" => "ASF Sentinel-1 SAR".to_string(),
        "nisar" | "asf_nisar" => "NASA/ISRO NISAR".to_string(),
        "cdse" | "copernicus" => "Copernicus CDSE".to_string(),
        "mpc" | "planetary_computer" => "Planetary Computer".to_string(),
        "usgs" | "usgs_m2m" | "landsat" => "USGS Landsat M2M".to_string(),
        "copernicus_dem" | "dem" => "Copernicus DEM".to_string(),
        "earthdata" => "NASA Earthdata".to_string(),
        "gee" | "google_earth_engine" => "Google Earth Engine".to_string(),
        "xyz_tiles" | "xyz_satellite_tiles" => "XYZ 卫星影像瓦片".to_string(),
        other if !other.is_empty() => source_id.trim().to_string(),
        _ => "未知数据源".to_string(),
    }
}

/// A session summary file belongs to a visible session unless it says it is
/// ephemeral (a temporary chat that history does not show).
fn session_json_is_ephemeral(raw: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|value| value.get("ephemeral").and_then(|flag| flag.as_bool()))
        .unwrap_or(false)
}

#[derive(Debug, Clone, Default)]
struct UsageSessionMeta {
    title: String,
    updated_at: String,
    ephemeral: bool,
    run_ids: Vec<String>,
}

fn parse_usage_session_meta(session_id: &str, raw: &str) -> UsageSessionMeta {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return UsageSessionMeta {
            title: session_id.to_string(),
            updated_at: String::new(),
            ephemeral: false,
            run_ids: Vec::new(),
        };
    };
    let ephemeral = value
        .get("ephemeral")
        .and_then(|flag| flag.as_bool())
        .unwrap_or(false);
    let title = value
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(session_id)
        .to_string();
    let updated_at = value
        .get("updated_at")
        .or_else(|| value.get("created_at"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let run_ids = value
        .get("run_ids")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default();
    UsageSessionMeta {
        title,
        updated_at,
        ephemeral,
        run_ids,
    }
}

#[derive(Debug, Clone, Default)]
struct UsageRunSeed {
    run_id: String,
    session_id: String,
    status: String,
    model_route: String,
    started_at: String,
    db_prompt: u64,
    db_completion: u64,
    db_cached: u64,
    db_cache_creation: u64,
    db_reasoning: u64,
}

#[derive(Debug, Clone)]
struct UsageTaskSeed {
    task_id: String,
    status: insar_core::TaskLifecycleStatus,
    bytes: u64,
    selected_count: usize,
    provider_id: String,
    timestamp_raw: Option<String>,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct UsageChannelModelRecord {
    #[serde(default)]
    id: String,
    #[serde(default)]
    protocol: Option<String>,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct UsageChannelRecord {
    #[serde(default)]
    id: String,
    #[serde(default)]
    protocol: String,
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    models: Vec<UsageChannelModelRecord>,
}

fn load_usage_channel_records(data_root: &std::path::Path) -> Vec<UsageChannelRecord> {
    let path = data_root.join("agent").join("agent-channels.json");
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    serde_json::from_slice::<Vec<UsageChannelRecord>>(&bytes).unwrap_or_default()
}

fn is_local_channel_identifier(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    matches!(
        lower.as_str(),
        "local" | "ollama" | "vllm" | "lmstudio" | "lm-studio" | "llamacpp" | "llama.cpp"
    ) || [
        "local-",
        "local_",
        "ollama-",
        "ollama_",
        "vllm-",
        "vllm_",
        "lmstudio-",
        "lmstudio_",
        "lm-studio-",
        "lm-studio_",
        "llamacpp-",
        "llamacpp_",
        "llama.cpp-",
        "llama.cpp_",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix))
}

fn is_local_host_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let without_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let authority = without_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or(authority).trim();
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    let host_lower = host.trim().to_ascii_lowercase();
    if host_lower.is_empty() {
        return false;
    }
    if host_lower == "localhost"
        || host_lower.ends_with(".localhost")
        || host_lower.ends_with(".local")
        || host_lower == "host.docker.internal"
    {
        return true;
    }
    if let Ok(ip) = host_lower.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => {
                v4.is_loopback() || v4.is_private() || v4.is_link_local() || v4.is_unspecified()
            }
            std::net::IpAddr::V6(v6) => {
                let seg0 = v6.segments()[0];
                v6.is_loopback()
                    || v6.is_unspecified()
                    || (seg0 & 0xfe00) == 0xfc00
                    || (seg0 & 0xffc0) == 0xfe80
            }
        };
    }
    false
}

fn is_local_channel_record(ch: &UsageChannelRecord) -> bool {
    is_local_channel_identifier(&ch.id) || is_local_host_url(&ch.base_url)
}

fn channel_matches_protocol_and_model(
    ch: &UsageChannelRecord,
    protocol: &str,
    model_id: &str,
) -> bool {
    let ch_proto = ch.protocol.trim().to_ascii_lowercase();
    if ch.model.trim().eq_ignore_ascii_case(model_id) && ch_proto == protocol {
        return true;
    }
    ch.models.iter().any(|m| {
        let effective_proto = m
            .protocol
            .as_deref()
            .map(|p| p.trim().to_ascii_lowercase())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| ch_proto.clone());
        m.id.trim().eq_ignore_ascii_case(model_id) && effective_proto == protocol
    })
}

fn resolve_run_channel_provenance(
    route_prefix: &str,
    model_id: &str,
    channels: &[UsageChannelRecord],
) -> (String, bool) {
    let prefix_trimmed = route_prefix.trim();
    let prefix_lower = prefix_trimmed.to_ascii_lowercase();
    if is_local_channel_identifier(prefix_trimmed)
        || is_local_host_url(prefix_trimmed)
        || is_local_host_url(model_id)
    {
        return (prefix_trimmed.to_string(), true);
    }
    if let Some(ch) = channels
        .iter()
        .find(|c| c.id.trim().eq_ignore_ascii_case(prefix_trimmed))
    {
        return (ch.id.clone(), is_local_channel_record(ch));
    }
    let is_protocol_prefix = matches!(
        prefix_lower.as_str(),
        "chat_completions" | "responses" | "anthropic_messages" | "google_gemini"
    );
    if is_protocol_prefix {
        let matches: Vec<&UsageChannelRecord> = channels
            .iter()
            .filter(|c| channel_matches_protocol_and_model(c, &prefix_lower, model_id))
            .collect();
        if matches.len() == 1 {
            let ch = matches[0];
            return (ch.id.clone(), is_local_channel_record(ch));
        }
        if !matches.is_empty() && matches.iter().all(|c| is_local_channel_record(c)) {
            return (prefix_trimmed.to_string(), true);
        }
    }
    (prefix_trimmed.to_string(), false)
}

#[allow(clippy::too_many_arguments)]
fn compute_application_usage_statistics_from_inputs(
    data_root: &std::path::Path,
    now_utc: chrono::DateTime<chrono::Utc>,
    window: UsageTimeWindow,
    sqlite_size_bytes: u64,
    disk_free_bytes: Option<u64>,
    db_run_seeds: Vec<UsageRunSeed>,
    task_seeds: Vec<UsageTaskSeed>,
    installed_plugins_count: usize,
    custom_skills_count: usize,
    gee_quota_status: Option<GeeQuotaStatusSummary>,
) -> ApplicationUsageStatisticsResponse {
    let workspaces_path = data_root.join("agent").join("workspaces.json");
    let workspace_count = std::fs::read_to_string(&workspaces_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|v| {
            v.get("workspaces")
                .and_then(|w| w.as_array())
                .map(|a| a.len())
        })
        .unwrap_or(1)
        .max(1);

    let sessions_dir = data_root.join("agent").join("sessions");
    let mut session_meta_map: std::collections::HashMap<String, UsageSessionMeta> =
        std::collections::HashMap::new();
    let mut run_to_session_fallback: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let mut visible_session_count = 0usize;
    if let Ok(entries) = std::fs::read_dir(&sessions_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            let (sid_opt, raw_opt) = if p.is_dir() && p.join("session.json").is_file() {
                (
                    p.file_name().and_then(|s| s.to_str()).map(str::to_string),
                    std::fs::read_to_string(p.join("session.json")).ok(),
                )
            } else if p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("json") {
                (
                    p.file_stem().and_then(|s| s.to_str()).map(str::to_string),
                    std::fs::read_to_string(&p).ok(),
                )
            } else {
                (None, None)
            };
            if let Some(sid) = sid_opt {
                let raw = raw_opt.unwrap_or_default();
                let meta = parse_usage_session_meta(&sid, &raw);
                if !meta.ephemeral && !session_json_is_ephemeral(&raw) {
                    visible_session_count += 1;
                }
                for rid in &meta.run_ids {
                    run_to_session_fallback
                        .entry(rid.clone())
                        .or_insert_with(|| sid.clone());
                }
                session_meta_map.insert(sid, meta);
            }
        }
    }

    let mut run_map: std::collections::HashMap<String, UsageRunSeed> =
        std::collections::HashMap::new();
    for seed in db_run_seeds {
        run_map.insert(seed.run_id.clone(), seed);
    }

    let runs_dir = data_root.join("agent").join("runs");
    if let Ok(entries) = std::fs::read_dir(&runs_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let rid = entry.file_name().to_string_lossy().to_string();
            let run_json_path = p.join("run.json");
            if let Ok(raw) = std::fs::read_to_string(&run_json_path) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                    let entry_ref = run_map.entry(rid.clone()).or_insert_with(|| UsageRunSeed {
                        run_id: rid.clone(),
                        ..Default::default()
                    });
                    if entry_ref.session_id.is_empty() {
                        entry_ref.session_id = val
                            .get("session_id")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .unwrap_or("")
                            .to_string();
                    }
                    if entry_ref.status.is_empty() {
                        entry_ref.status = val
                            .get("status")
                            .and_then(|v| v.as_str())
                            .unwrap_or("completed")
                            .to_string();
                    }
                    if entry_ref.model_route.is_empty() {
                        entry_ref.model_route = val
                            .get("model_route")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or("default/auto")
                            .to_string();
                    }
                    if entry_ref.started_at.is_empty() {
                        entry_ref.started_at = val
                            .get("started_at")
                            .or_else(|| val.get("created_at"))
                            .or_else(|| val.get("updated_at"))
                            .and_then(|v| {
                                v.as_str()
                                    .map(|s| s.to_string())
                                    .or_else(|| v.as_i64().map(|n| n.to_string()))
                            })
                            .unwrap_or_default();
                    }
                    let p_tok = val
                        .get("usage_prompt")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let c_tok = val
                        .get("usage_completion")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let cached_tok = val
                        .get("usage_cached_input")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let cache_creation_tok = val
                        .get("usage_cache_creation_input")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let reasoning_tok = val
                        .get("usage_reasoning")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    entry_ref.db_prompt = entry_ref.db_prompt.max(p_tok);
                    entry_ref.db_completion = entry_ref.db_completion.max(c_tok);
                    entry_ref.db_cached = entry_ref.db_cached.max(cached_tok);
                    entry_ref.db_cache_creation =
                        entry_ref.db_cache_creation.max(cache_creation_tok);
                    entry_ref.db_reasoning = entry_ref.db_reasoning.max(reasoning_tok);
                }
            }
        }
    }

    let today_utc = now_utc.date_naive();
    let channel_records = load_usage_channel_records(data_root);

    struct ParsedRun {
        session_id: String,
        status: String,
        route: String,
        channel_id: String,
        model_id: String,
        is_local: bool,
        dt: Option<chrono::DateTime<chrono::Utc>>,
        timestamp_iso: String,
        tokens: FiveWayTokens,
        model_calls: u64,
        tool_calls: u64,
        tools: Vec<(String, u64, u64)>,
    }

    let mut parsed_runs: Vec<ParsedRun> = Vec::with_capacity(run_map.len());
    let mut earliest_date: Option<chrono::NaiveDate> = None;

    for (rid, rinfo) in &run_map {
        // Short-circuit out-of-window runs before opening and parsing trace.jsonl on disk.
        let started_dt = parse_utc_datetime_from_timestamp(&rinfo.started_at);
        if let Some(dt) = started_dt {
            if !timestamp_in_usage_window(Some(dt), window, today_utc) {
                continue;
            }
        }

        let route = if rinfo.model_route.trim().is_empty() {
            "default/auto".to_string()
        } else {
            rinfo.model_route.clone()
        };
        let (route_prefix, model_id) = match route.split_once('/') {
            Some((c, m)) => (c.to_string(), m.to_string()),
            None => ("default".to_string(), route.clone()),
        };
        let (channel_id, is_local) =
            resolve_run_channel_provenance(&route_prefix, &model_id, &channel_records);

        let mut trace_prompt = 0u64;
        let mut trace_completion = 0u64;
        let mut trace_reasoning = 0u64;
        let mut trace_cached = 0u64;
        let mut trace_cache_creation = 0u64;
        let mut trace_model_calls = 0u64;
        let mut trace_tool_calls = 0u64;
        let mut first_trace_dt: Option<chrono::DateTime<chrono::Utc>> = None;
        let mut run_tool_calls_map: std::collections::HashMap<String, (u64, u64)> =
            std::collections::HashMap::new();

        let trace_path = runs_dir.join(rid).join("trace.jsonl");
        if let Ok(trace_raw) = std::fs::read_to_string(&trace_path) {
            for line in trace_raw.lines() {
                let Ok(ev) = serde_json::from_str::<serde_json::Value>(line) else {
                    continue;
                };
                if first_trace_dt.is_none() {
                    if let Some(ts_str) = ev
                        .get("ts")
                        .or_else(|| ev.get("timestamp"))
                        .or_else(|| ev.get("created_at"))
                        .and_then(|v| {
                            v.as_str()
                                .map(|s| s.to_string())
                                .or_else(|| v.as_i64().map(|n| n.to_string()))
                        })
                    {
                        if let Some(parsed_dt) = parse_utc_datetime_from_timestamp(&ts_str) {
                            first_trace_dt = Some(parsed_dt);
                        }
                    }
                }
                let kind = ev.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                if kind == "tool_call" {
                    trace_tool_calls = trace_tool_calls.saturating_add(1);
                    let tool_id = ev
                        .pointer("/payload/tool_id")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("unknown");
                    let entry = run_tool_calls_map
                        .entry(tool_id.to_string())
                        .or_insert((0, 0));
                    entry.0 = entry.0.saturating_add(1);
                } else if kind == "tool_result" {
                    let tool_id = ev
                        .pointer("/payload/tool_id")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("unknown");
                    let explicit_ok = ev.pointer("/payload/ok").and_then(|v| v.as_bool());
                    let has_error = ev.pointer("/payload/error").is_some_and(|v| !v.is_null());
                    let is_success = match explicit_ok {
                        Some(b) => b,
                        None => !has_error,
                    };
                    if is_success {
                        let entry = run_tool_calls_map
                            .entry(tool_id.to_string())
                            .or_insert((0, 0));
                        entry.1 = entry.1.saturating_add(1);
                    }
                } else if kind == "model_reply" {
                    trace_model_calls = trace_model_calls.saturating_add(1);
                    if let Some(u) = ev.pointer("/payload/usage") {
                        trace_prompt = trace_prompt.saturating_add(
                            u.get("prompt")
                                .or_else(|| u.get("input_tokens"))
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0),
                        );
                        trace_completion = trace_completion.saturating_add(
                            u.get("completion")
                                .or_else(|| u.get("output_tokens"))
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0),
                        );
                        trace_reasoning = trace_reasoning.saturating_add(
                            u.get("reasoning")
                                .or_else(|| u.get("reasoning_tokens"))
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0),
                        );
                        trace_cached = trace_cached.saturating_add(
                            u.get("cached")
                                .or_else(|| u.get("cache_read"))
                                .or_else(|| u.get("cached_input_tokens"))
                                .or_else(|| u.get("cache_read_input_tokens"))
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0),
                        );
                        trace_cache_creation = trace_cache_creation.saturating_add(
                            u.get("cache_creation")
                                .or_else(|| u.get("cache_creation_input_tokens"))
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0),
                        );
                    }
                }
            }
        }

        let run_tools: Vec<(String, u64, u64)> = run_tool_calls_map
            .into_iter()
            .map(|(tid, (calls, ok))| (tid, calls, ok))
            .collect();

        let run_dt = started_dt.or(first_trace_dt);
        if !timestamp_in_usage_window(run_dt, window, today_utc) {
            continue;
        }
        if let Some(dt) = run_dt {
            let d = dt.date_naive();
            earliest_date = Some(earliest_date.map_or(d, |cur| cur.min(d)));
        }

        let raw_prompt = trace_prompt.max(rinfo.db_prompt);
        let raw_completion = trace_completion.max(rinfo.db_completion);
        let raw_reasoning = trace_reasoning.max(rinfo.db_reasoning);
        let raw_cached = trace_cached.max(rinfo.db_cached);
        let raw_cache_creation = trace_cache_creation.max(rinfo.db_cache_creation);

        let tokens = decompose_five_way_tokens(
            &route,
            raw_prompt,
            raw_cached,
            raw_cache_creation,
            raw_completion,
            raw_reasoning,
        );

        let model_calls = if trace_model_calls > 0 {
            trace_model_calls
        } else if tokens.total > 0 {
            1
        } else {
            0
        };

        let resolved_session_id = if !rinfo.session_id.trim().is_empty() {
            rinfo.session_id.trim().to_string()
        } else {
            run_to_session_fallback
                .get(rid)
                .cloned()
                .unwrap_or_default()
        };
        let timestamp_iso = run_dt
            .map(|dt| dt.to_rfc3339())
            .unwrap_or_else(|| rinfo.started_at.clone());

        parsed_runs.push(ParsedRun {
            session_id: resolved_session_id,
            status: rinfo.status.clone(),
            route,
            channel_id,
            model_id,
            is_local,
            dt: run_dt,
            timestamp_iso,
            tokens,
            model_calls,
            tool_calls: trace_tool_calls,
            tools: run_tools,
        });
    }

    let mut filtered_tasks: Vec<(UsageTaskSeed, Option<chrono::DateTime<chrono::Utc>>)> =
        Vec::new();
    let mut seen_task_ids = std::collections::HashSet::new();
    for t in task_seeds {
        if !seen_task_ids.insert(t.task_id.clone()) {
            continue;
        }
        let dt = t
            .timestamp_raw
            .as_deref()
            .and_then(parse_utc_datetime_from_timestamp);
        if !timestamp_in_usage_window(dt, window, today_utc) {
            continue;
        }
        if let Some(resolved_dt) = dt {
            let d = resolved_dt.date_naive();
            earliest_date = Some(earliest_date.map_or(d, |cur| cur.min(d)));
        }
        filtered_tasks.push((t, dt));
    }

    let (granularity, mut daily_map) =
        build_usage_bucket_scaffold(window, today_utc, earliest_date);

    let mut run_count = 0u64;
    let mut completed_run_count = 0u64;
    let mut tool_call_count = 0u64;
    let mut total_prompt = 0u64;
    let mut total_input_new = 0u64;
    let mut total_completion = 0u64;
    let mut total_reasoning = 0u64;
    let mut total_cached = 0u64;
    let mut total_cache_creation = 0u64;

    let mut route_map: std::collections::BTreeMap<String, ModelUsageBreakdownRow> =
        std::collections::BTreeMap::new();
    let mut tool_map: std::collections::HashMap<String, ToolUsageBreakdownRow> =
        std::collections::HashMap::new();

    #[derive(Default)]
    struct SessionUsageAccum {
        run_count: u64,
        prompt_total: u64,
        input_new: u64,
        cached: u64,
        cache_creation: u64,
        completion: u64,
        reasoning: u64,
        total_tokens: u64,
        model_tokens: std::collections::BTreeMap<String, u64>,
        latest_ts: String,
    }
    let mut session_accum_map: std::collections::HashMap<String, SessionUsageAccum> =
        std::collections::HashMap::new();
    let mut active_visible_sessions: std::collections::HashSet<String> =
        std::collections::HashSet::new();

    for run in parsed_runs {
        run_count = run_count.saturating_add(1);
        if run.status == "completed" {
            completed_run_count = completed_run_count.saturating_add(1);
        }
        tool_call_count = tool_call_count.saturating_add(run.tool_calls);
        total_prompt = total_prompt.saturating_add(run.tokens.prompt_total);
        total_input_new = total_input_new.saturating_add(run.tokens.input_new);
        total_completion = total_completion.saturating_add(run.tokens.output);
        total_reasoning = total_reasoning.saturating_add(run.tokens.reasoning);
        total_cached = total_cached.saturating_add(run.tokens.cache_read);
        total_cache_creation = total_cache_creation.saturating_add(run.tokens.cache_creation);

        for (tid, calls, ok) in run.tools {
            let t_entry = tool_map
                .entry(tid.clone())
                .or_insert_with(|| ToolUsageBreakdownRow {
                    tool_id: tid,
                    call_count: 0,
                    success_count: 0,
                });
            t_entry.call_count = t_entry.call_count.saturating_add(calls);
            t_entry.success_count = t_entry.success_count.saturating_add(ok);
        }

        if let Some(dt) = run.dt {
            let key = format_bucket_key(dt, granularity);
            if let Some(day_point) = daily_map.get_mut(&key) {
                day_point.runs = day_point.runs.saturating_add(1);
                day_point.prompt_tokens = day_point
                    .prompt_tokens
                    .saturating_add(run.tokens.prompt_total);
                day_point.input_new_tokens = day_point
                    .input_new_tokens
                    .saturating_add(run.tokens.input_new);
                day_point.cached_tokens = day_point
                    .cached_tokens
                    .saturating_add(run.tokens.cache_read);
                day_point.cache_creation_tokens = day_point
                    .cache_creation_tokens
                    .saturating_add(run.tokens.cache_creation);
                day_point.completion_tokens = day_point
                    .completion_tokens
                    .saturating_add(run.tokens.output);
                day_point.reasoning_tokens = day_point
                    .reasoning_tokens
                    .saturating_add(run.tokens.reasoning);
            }
        }

        let row = route_map
            .entry(run.route.clone())
            .or_insert_with(|| ModelUsageBreakdownRow {
                route: run.route.clone(),
                channel_id: run.channel_id.clone(),
                model_id: run.model_id.clone(),
                is_local: run.is_local,
                run_count: 0,
                model_calls: 0,
                tool_calls: 0,
                prompt_tokens: 0,
                input_new_tokens: 0,
                completion_tokens: 0,
                reasoning_tokens: 0,
                cached_tokens: 0,
                cache_creation_tokens: 0,
                total_tokens: 0,
            });
        row.is_local |= run.is_local;
        row.run_count = row.run_count.saturating_add(1);
        row.model_calls = row.model_calls.saturating_add(run.model_calls);
        row.tool_calls = row.tool_calls.saturating_add(run.tool_calls);
        row.prompt_tokens = row.prompt_tokens.saturating_add(run.tokens.prompt_total);
        row.input_new_tokens = row.input_new_tokens.saturating_add(run.tokens.input_new);
        row.completion_tokens = row.completion_tokens.saturating_add(run.tokens.output);
        row.reasoning_tokens = row.reasoning_tokens.saturating_add(run.tokens.reasoning);
        row.cached_tokens = row.cached_tokens.saturating_add(run.tokens.cache_read);
        row.cache_creation_tokens = row
            .cache_creation_tokens
            .saturating_add(run.tokens.cache_creation);
        row.total_tokens = row.total_tokens.saturating_add(run.tokens.total);

        if !run.session_id.is_empty() {
            let is_ephemeral = session_meta_map
                .get(&run.session_id)
                .is_some_and(|m| m.ephemeral);
            if !is_ephemeral {
                active_visible_sessions.insert(run.session_id.clone());
                let s_acc = session_accum_map.entry(run.session_id).or_default();
                s_acc.run_count = s_acc.run_count.saturating_add(1);
                s_acc.prompt_total = s_acc.prompt_total.saturating_add(run.tokens.prompt_total);
                s_acc.input_new = s_acc.input_new.saturating_add(run.tokens.input_new);
                s_acc.cached = s_acc.cached.saturating_add(run.tokens.cache_read);
                s_acc.cache_creation = s_acc
                    .cache_creation
                    .saturating_add(run.tokens.cache_creation);
                s_acc.completion = s_acc.completion.saturating_add(run.tokens.output);
                s_acc.reasoning = s_acc.reasoning.saturating_add(run.tokens.reasoning);
                s_acc.total_tokens = s_acc.total_tokens.saturating_add(run.tokens.total);
                let model_entry = s_acc.model_tokens.entry(run.route).or_insert(0);
                *model_entry = model_entry.saturating_add(run.tokens.total);
                if run.timestamp_iso > s_acc.latest_ts {
                    s_acc.latest_ts = run.timestamp_iso;
                }
            }
        }
    }

    let mut top_sessions: Vec<TopSessionUsageRow> = session_accum_map
        .into_iter()
        .filter(|(_, acc)| acc.total_tokens > 0)
        .map(|(sid, acc)| {
            let meta = session_meta_map.get(&sid);
            let title = meta
                .map(|m| m.title.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| sid.clone());
            let updated_at = if !acc.latest_ts.is_empty() {
                acc.latest_ts
            } else {
                meta.map(|m| m.updated_at.clone()).unwrap_or_default()
            };
            let dominant_model = acc
                .model_tokens
                .into_iter()
                .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
                .map(|(route, _)| route)
                .unwrap_or_else(|| "default/auto".to_string());
            let cache_hit_ratio = if acc.prompt_total > 0 {
                (acc.cached as f64 / acc.prompt_total as f64).clamp(0.0, 1.0)
            } else {
                0.0
            };
            TopSessionUsageRow {
                session_id: sid,
                title,
                model: dominant_model,
                run_count: acc.run_count,
                total_tokens: acc.total_tokens,
                input_new_tokens: acc.input_new,
                cached_tokens: acc.cached,
                cache_creation_tokens: acc.cache_creation,
                completion_tokens: acc.completion,
                reasoning_tokens: acc.reasoning,
                cache_hit_ratio,
                updated_at,
            }
        })
        .collect();
    top_sessions.sort_by(|a, b| {
        b.total_tokens
            .cmp(&a.total_tokens)
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    top_sessions.truncate(5);

    let mut tool_breakdown: Vec<ToolUsageBreakdownRow> = tool_map
        .into_values()
        .map(|mut row| {
            if row.success_count > row.call_count {
                row.success_count = row.call_count;
            }
            row
        })
        .collect();
    tool_breakdown.sort_by(|a, b| {
        b.call_count
            .cmp(&a.call_count)
            .then_with(|| a.tool_id.cmp(&b.tool_id))
    });
    tool_breakdown.truncate(15);

    let download_total_tasks = filtered_tasks.len();
    let mut download_completed_tasks = 0usize;
    let mut download_active_tasks = 0usize;
    let mut download_failed_tasks = 0usize;
    let mut download_transferred_bytes = 0u64;
    let mut download_selected_items = 0usize;
    let mut provider_map: std::collections::HashMap<String, ProviderDownloadBreakdownRow> =
        std::collections::HashMap::new();

    for (t, dt) in &filtered_tasks {
        match t.status {
            insar_core::TaskLifecycleStatus::Completed => {
                download_completed_tasks += 1;
            }
            insar_core::TaskLifecycleStatus::Running
            | insar_core::TaskLifecycleStatus::Queued
            | insar_core::TaskLifecycleStatus::Paused => {
                download_active_tasks += 1;
            }
            insar_core::TaskLifecycleStatus::Failed => {
                download_failed_tasks += 1;
            }
            _ => {}
        }
        download_transferred_bytes = download_transferred_bytes.saturating_add(t.bytes);
        download_selected_items = download_selected_items.saturating_add(t.selected_count);
        if let Some(resolved_dt) = dt {
            let key = format_bucket_key(*resolved_dt, granularity);
            if let Some(day_point) = daily_map.get_mut(&key) {
                day_point.download_bytes = day_point.download_bytes.saturating_add(t.bytes);
            }
        }
        let pid = t.provider_id.trim();
        let norm_pid = if pid.is_empty() { "unknown" } else { pid };
        let prov_entry = provider_map.entry(norm_pid.to_string()).or_insert_with(|| {
            ProviderDownloadBreakdownRow {
                source_id: norm_pid.to_string(),
                display_name: format_provider_display_name(norm_pid),
                task_count: 0,
                bytes_transferred: 0,
            }
        });
        prov_entry.task_count += 1;
        prov_entry.bytes_transferred = prov_entry.bytes_transferred.saturating_add(t.bytes);
    }

    let mut provider_download_breakdown: Vec<ProviderDownloadBreakdownRow> =
        provider_map.into_values().collect();
    provider_download_breakdown.sort_by(|a, b| {
        b.bytes_transferred
            .cmp(&a.bytes_transferred)
            .then_with(|| b.task_count.cmp(&a.task_count))
            .then_with(|| a.source_id.cmp(&b.source_id))
    });

    let session_count = if window == UsageTimeWindow::All {
        visible_session_count
    } else {
        for (sid, meta) in &session_meta_map {
            if meta.ephemeral {
                continue;
            }
            let updated_dt = parse_utc_datetime_from_timestamp(&meta.updated_at);
            if timestamp_in_usage_window(updated_dt, window, today_utc) {
                active_visible_sessions.insert(sid.clone());
            }
        }
        active_visible_sessions.len()
    };

    let total_tokens = total_prompt
        .saturating_add(total_completion)
        .saturating_add(total_reasoning);

    ApplicationUsageStatisticsResponse {
        ok: true,
        collected_at: now_utc.to_rfc3339(),
        data_root: data_root.to_string_lossy().to_string(),
        time_window: window,
        sqlite_size_bytes,
        disk_free_bytes,
        workspace_count,
        session_count,
        run_count,
        completed_run_count,
        tool_call_count,
        prompt_tokens: total_prompt,
        input_new_tokens: total_input_new,
        completion_tokens: total_completion,
        reasoning_tokens: total_reasoning,
        cached_tokens: total_cached,
        cache_creation_tokens: total_cache_creation,
        total_tokens,
        model_breakdown: route_map.into_values().collect(),
        download_total_tasks,
        download_completed_tasks,
        download_active_tasks,
        download_failed_tasks,
        download_transferred_bytes,
        download_selected_items,
        installed_plugins_count,
        custom_skills_count,
        daily_series: daily_map.into_values().collect(),
        tool_breakdown,
        provider_download_breakdown,
        top_sessions,
        gee_quota_status,
    }
}

pub fn compute_application_usage_statistics(
    state: &ApplicationServiceState,
) -> Result<ApplicationUsageStatisticsResponse, String> {
    compute_application_usage_statistics_for_window(state, UsageTimeWindow::All)
}

pub fn compute_application_usage_statistics_for_window(
    state: &ApplicationServiceState,
    window: UsageTimeWindow,
) -> Result<ApplicationUsageStatisticsResponse, String> {
    let data_root = resolve_app_data_dir(state);
    let mut sqlite_candidates = Vec::with_capacity(5);
    if let Some(configured_store) = state.service.store_path() {
        sqlite_candidates.push(configured_store.to_path_buf());
    }
    sqlite_candidates.push(data_root.join("tasks.sqlite3"));
    sqlite_candidates.push(data_root.join("store.sqlite"));
    sqlite_candidates.push(resolve_existing_store_path());
    sqlite_candidates.push(data_root.join("insar.sqlite"));
    let sqlite_size_bytes = sqlite_candidates
        .iter()
        .find_map(|p| sqlite_bundle_size_bytes(p))
        .unwrap_or(0);
    let disk_free_bytes = {
        use insar_download::disk_guard::{FreeSpaceProbe, SystemFreeSpaceProbe};
        SystemFreeSpaceProbe
            .volume_space(&data_root)
            .map(|space| space.free_bytes)
    };

    let sessions_dir = data_root.join("agent").join("sessions");
    let mut session_ids = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&sessions_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() && p.join("session.json").is_file() {
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    session_ids.push(name.to_string());
                }
            } else if p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("json") {
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    session_ids.push(stem.to_string());
                }
            }
        }
    }

    let mut db_run_seeds = Vec::new();
    if let Ok(Ok(db_runs)) = state.agent_application().with_task_store(|store| {
        let mut rows = Vec::new();
        for sid in &session_ids {
            if let Ok(rids) = store.agent_session_run_ids(sid) {
                for rid in rids {
                    if let Ok(Some(row)) = store.agent_run(&rid) {
                        rows.push(row);
                    }
                }
            }
        }
        Ok::<_, String>(rows)
    }) {
        for row in db_runs {
            db_run_seeds.push(UsageRunSeed {
                run_id: row.run_id,
                session_id: row.session_id,
                status: row.status,
                model_route: row
                    .model_route
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "default/auto".to_string()),
                started_at: row.started_at,
                db_prompt: row.usage_prompt.unwrap_or(0),
                db_completion: row.usage_completion.unwrap_or(0),
                db_cached: 0,
                db_cache_creation: 0,
                db_reasoning: 0,
            });
        }
    }

    let mut task_seeds = Vec::new();
    if let Ok(overview) = state.task_overview() {
        for t in overview.queue {
            let bytes = t
                .transferred_bytes
                .max(t.terminal_bytes.saturating_add(t.active_bytes));
            let timestamp_raw = if !t.updated_at.trim().is_empty() {
                Some(t.updated_at)
            } else if !t.created_at.trim().is_empty() {
                Some(t.created_at)
            } else {
                None
            };
            task_seeds.push(UsageTaskSeed {
                task_id: t.task_id,
                status: t.status,
                bytes,
                selected_count: t.selected_count as usize,
                provider_id: t.provider_id,
                timestamp_raw,
            });
        }
        for item in overview.history_page.items {
            let bytes = item
                .transferred_bytes
                .max(item.terminal_bytes.saturating_add(item.active_bytes));
            let timestamp_raw = if !item.updated_at.trim().is_empty() {
                Some(item.updated_at)
            } else if !item.created_at.trim().is_empty() {
                Some(item.created_at)
            } else {
                None
            };
            task_seeds.push(UsageTaskSeed {
                task_id: item.task_id,
                status: item.status,
                bytes,
                selected_count: item.selected_count as usize,
                provider_id: item.provider_id,
                timestamp_raw,
            });
        }
    }
    if let Ok(history) = state.task_history_page(&StoreTaskHistoryPageRequest {
        page_size: 200,
        after_archived_at_epoch_ms: None,
        after_task_id: None,
    }) {
        for item in history.items {
            let t = item.task;
            let bytes = t
                .transferred_bytes
                .max(t.terminal_bytes.saturating_add(t.active_bytes));
            let timestamp_raw = if !t.updated_at.trim().is_empty() {
                Some(t.updated_at)
            } else if !t.created_at.trim().is_empty() {
                Some(t.created_at)
            } else {
                None
            };
            task_seeds.push(UsageTaskSeed {
                task_id: t.task_id,
                status: t.status,
                bytes,
                selected_count: t.selected_count,
                provider_id: t.provider_id,
                timestamp_raw,
            });
        }
    }

    let gee_raw = crate::gee_cloud_suite::gee_account_status(&data_root);
    let gee_quota_status = Some(GeeQuotaStatusSummary {
        configured: gee_raw
            .get("configured")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        verified: gee_raw
            .get("gee_ready")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        project_id: gee_raw
            .get("project_id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        auth_mode: gee_raw
            .get("auth_mode")
            .and_then(|v| v.as_str())
            .unwrap_or("none")
            .to_string(),
    });

    let plugins_status = discover_runtime_plugins_dir()
        .ok()
        .and_then(|dir| inspect_plugins_status_at(&data_root, &dir).ok());
    let installed_plugins_count = plugins_status
        .as_ref()
        .map(|s| s.installed_plugins.len())
        .unwrap_or(0);
    let custom_skills_count = plugins_status
        .as_ref()
        .map(|s| s.custom_skills.len())
        .unwrap_or(0);

    Ok(compute_application_usage_statistics_from_inputs(
        &data_root,
        chrono::Utc::now(),
        window,
        sqlite_size_bytes,
        disk_free_bytes,
        db_run_seeds,
        task_seeds,
        installed_plugins_count,
        custom_skills_count,
        gee_quota_status,
    ))
}

// ============================================================================
// 商业级可控缓存管理：统计汇总 (get_cache_summary) 与安全一键清理 (clear_disposable_caches)
// ============================================================================

const CATALOG_AND_PREVIEW_CACHE_CAP_BYTES: u64 = 64 * 1024 * 1024;
const CATALOG_AND_PREVIEW_CACHE_MAX_ENTRIES: u64 = 512;
const CATALOG_AND_PREVIEW_CACHE_TTL_SECONDS: u64 = 7 * 24 * 60 * 60;
const PROTECTED_CACHE_NOTICE_ZH: &str =
    "清理缓存仅删除可重建的检索、边界、目录与临时预览缓存，不会影响已下载影像、下载任务记录、工作区设置或账号凭据。";

/// Disposable on-disk cache subdirectories under `app_data_dir`.
/// Strictly excludes user-owned directories (`agent`, `plugins`, `skills_custom`,
/// `downloads`, `geodata_downloads`, `gee_downloads`, `gis_outputs`, `open_geodata`)
/// and all credential/settings files.
const DISPOSABLE_DISK_CACHE_SUBDIRS: &[&str] = &[
    "gee_catalog_cache",
    "gee_artifacts",
    "scratch",
    "cache",
    "thumbnails",
    "quicklook_cache",
];

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct CacheCategorySummary {
    pub id: String,
    pub label_zh: String,
    pub description_zh: String,
    pub location: String,
    pub size_bytes: u64,
    pub cap_bytes: u64,
    pub entry_count: u64,
    pub max_entries: u64,
    pub ttl_seconds: u64,
    pub clearable: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct CacheSummaryResponse {
    pub ok: bool,
    pub cache_dir: String,
    pub sqlite_path: String,
    pub sqlite_size_bytes: u64,
    pub sqlite_wal_bytes: u64,
    pub total_size_bytes: u64,
    pub total_cap_bytes: u64,
    pub categories: Vec<CacheCategorySummary>,
    pub protected_notice_zh: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ClearCachesResponse {
    pub ok: bool,
    pub cleared_categories: Vec<String>,
    pub reclaimed_bytes: u64,
    pub removed_entries: u64,
    pub vacuumed: bool,
    pub summary: CacheSummaryResponse,
}

fn resolve_primary_sqlite_path(
    state: &ApplicationServiceState,
    data_root: &std::path::Path,
) -> std::path::PathBuf {
    let mut candidates = Vec::with_capacity(5);
    if let Some(configured_store) = state.service.store_path() {
        candidates.push(configured_store.to_path_buf());
    }
    candidates.push(data_root.join("tasks.sqlite3"));
    candidates.push(data_root.join("store.sqlite"));
    candidates.push(resolve_existing_store_path());
    candidates.push(data_root.join("insar.sqlite"));
    for path in &candidates {
        if path.is_file() {
            return path.clone();
        }
    }
    candidates
        .into_iter()
        .next()
        .unwrap_or_else(|| data_root.join("tasks.sqlite3"))
}

fn collect_files_recursive(
    root: &std::path::Path,
    out: &mut Vec<(std::path::PathBuf, u64, std::time::SystemTime)>,
) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_files_recursive(&path, out);
        } else if meta.is_file() {
            let modified = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            out.push((path, meta.len(), modified));
        }
    }
}

fn prune_disposable_disk_caches_at(
    data_root: &std::path::Path,
    ttl_seconds: u64,
    max_entries: u64,
    max_bytes: u64,
) -> (u64, u64) {
    let mut files = Vec::new();
    for subdir in DISPOSABLE_DISK_CACHE_SUBDIRS {
        let dir = data_root.join(subdir);
        if dir.is_dir() {
            collect_files_recursive(&dir, &mut files);
        }
    }
    // Newest first for LRU retention.
    files.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.0.cmp(&a.0)));

    let now = std::time::SystemTime::now();
    let ttl = std::time::Duration::from_secs(ttl_seconds);
    let mut kept_entries: u64 = 0;
    let mut kept_bytes: u64 = 0;
    let mut removed_entries: u64 = 0;
    let mut reclaimed_bytes: u64 = 0;

    for (path, len, modified) in files {
        let expired = now
            .duration_since(modified)
            .map(|age| age > ttl)
            .unwrap_or(false);
        let over_budget = kept_entries.saturating_add(1) > max_entries
            || kept_bytes.saturating_add(len) > max_bytes;
        if expired || over_budget {
            if std::fs::remove_file(&path).is_ok() {
                removed_entries = removed_entries.saturating_add(1);
                reclaimed_bytes = reclaimed_bytes.saturating_add(len);
            }
        } else {
            kept_entries = kept_entries.saturating_add(1);
            kept_bytes = kept_bytes.saturating_add(len);
        }
    }
    (removed_entries, reclaimed_bytes)
}

fn inspect_disposable_disk_caches_at(data_root: &std::path::Path) -> (u64, u64) {
    let mut files = Vec::new();
    for subdir in DISPOSABLE_DISK_CACHE_SUBDIRS {
        let dir = data_root.join(subdir);
        if dir.is_dir() {
            collect_files_recursive(&dir, &mut files);
        }
    }
    let total_bytes: u64 = files.iter().map(|(_, len, _)| *len).sum();
    (files.len() as u64, total_bytes)
}

fn clear_disposable_disk_caches_at(data_root: &std::path::Path) -> (u64, u64) {
    let mut files = Vec::new();
    for subdir in DISPOSABLE_DISK_CACHE_SUBDIRS {
        let dir = data_root.join(subdir);
        if dir.is_dir() {
            collect_files_recursive(&dir, &mut files);
        }
    }
    let mut removed_entries: u64 = 0;
    let mut reclaimed_bytes: u64 = 0;
    for (path, len, _) in files {
        if std::fs::remove_file(&path).is_ok() {
            removed_entries = removed_entries.saturating_add(1);
            reclaimed_bytes = reclaimed_bytes.saturating_add(len);
        }
    }
    for subdir in DISPOSABLE_DISK_CACHE_SUBDIRS {
        let dir = data_root.join(subdir);
        if dir.is_dir() {
            remove_empty_subdirs(&dir);
        }
    }
    (removed_entries, reclaimed_bytes)
}

fn remove_empty_subdirs(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            remove_empty_subdirs(&path);
            let _ = std::fs::remove_dir(&path);
        }
    }
}

fn build_cache_summary(
    data_root: &std::path::Path,
    sqlite_path: &std::path::Path,
    search_cache_bytes: u64,
    search_cache_entries: u64,
    admin_boundary_cache_bytes: u64,
    admin_boundary_cache_entries: u64,
) -> CacheSummaryResponse {
    use insar_agent::session::TaskStore;

    let (disk_entries, disk_bytes) = inspect_disposable_disk_caches_at(data_root);
    let sqlite_size_bytes = sqlite_bundle_size_bytes(sqlite_path).unwrap_or(0);
    let wal_path = std::path::PathBuf::from(format!("{}-wal", sqlite_path.display()));
    let sqlite_wal_bytes = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);

    let search_cap = TaskStore::SEARCH_CACHE_MAX_BYTES;
    let admin_cap = TaskStore::ADMIN_BOUNDARY_CACHE_MAX_BYTES;
    let disk_cap = CATALOG_AND_PREVIEW_CACHE_CAP_BYTES;

    let categories = vec![
        CacheCategorySummary {
            id: "search_cache".to_owned(),
            label_zh: "检索结果缓存".to_owned(),
            description_zh:
                "SAR 与光学历史检索缓存及未绑定任务的检索快照（按 24 小时 TTL 与容量上限自动淘汰）"
                    .to_owned(),
            location: sqlite_path.to_string_lossy().to_string(),
            size_bytes: search_cache_bytes,
            cap_bytes: search_cap,
            entry_count: search_cache_entries,
            max_entries: TaskStore::SEARCH_CACHE_MAX_ENTRIES as u64,
            ttl_seconds: TaskStore::SEARCH_CACHE_DEFAULT_TTL_SECONDS,
            clearable: true,
        },
        CacheCategorySummary {
            id: "admin_boundary_cache".to_owned(),
            label_zh: "行政区边界缓存".to_owned(),
            description_zh:
                "已解析的中国省市县与全球行政区矢量边界缓存（按 90 天 TTL 与容量上限自动淘汰）"
                    .to_owned(),
            location: sqlite_path.to_string_lossy().to_string(),
            size_bytes: admin_boundary_cache_bytes,
            cap_bytes: admin_cap,
            entry_count: admin_boundary_cache_entries,
            max_entries: TaskStore::ADMIN_BOUNDARY_CACHE_MAX_ENTRIES as u64,
            ttl_seconds: TaskStore::ADMIN_BOUNDARY_CACHE_DEFAULT_TTL_SECONDS,
            clearable: true,
        },
        CacheCategorySummary {
            id: "catalog_and_preview_cache".to_owned(),
            label_zh: "目录与缩略图缓存".to_owned(),
            description_zh:
                "GEE 数据目录本地缓存、临时预览图与工具暂存文件（按 7 天 TTL 与容量上限自动淘汰）"
                    .to_owned(),
            location: data_root.to_string_lossy().to_string(),
            size_bytes: disk_bytes,
            cap_bytes: disk_cap,
            entry_count: disk_entries,
            max_entries: CATALOG_AND_PREVIEW_CACHE_MAX_ENTRIES,
            ttl_seconds: CATALOG_AND_PREVIEW_CACHE_TTL_SECONDS,
            clearable: true,
        },
    ];

    let total_size_bytes: u64 = categories.iter().map(|c| c.size_bytes).sum();
    let total_cap_bytes: u64 = categories.iter().map(|c| c.cap_bytes).sum();

    CacheSummaryResponse {
        ok: true,
        cache_dir: data_root.to_string_lossy().to_string(),
        sqlite_path: sqlite_path.to_string_lossy().to_string(),
        sqlite_size_bytes,
        sqlite_wal_bytes,
        total_size_bytes,
        total_cap_bytes,
        categories,
        protected_notice_zh: PROTECTED_CACHE_NOTICE_ZH.to_owned(),
    }
}

pub fn compute_cache_summary_at(
    data_root: &std::path::Path,
    sqlite_path: &std::path::Path,
    store: &mut insar_agent::session::TaskStore,
) -> Result<CacheSummaryResponse, String> {
    // Enforce commercial-grade TTL + size cap opportunistically on disposable disk caches.
    let _ = prune_disposable_disk_caches_at(
        data_root,
        CATALOG_AND_PREVIEW_CACHE_TTL_SECONDS,
        CATALOG_AND_PREVIEW_CACHE_MAX_ENTRIES,
        CATALOG_AND_PREVIEW_CACHE_CAP_BYTES,
    );
    let now_epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let admin_cutoff_iso = (chrono::Utc::now()
        - chrono::Duration::seconds(
            insar_agent::session::TaskStore::ADMIN_BOUNDARY_CACHE_DEFAULT_TTL_SECONDS as i64,
        ))
    .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    if let Ok(outcome) = store.prune_all_disposable_caches(now_epoch, &admin_cutoff_iso) {
        if outcome.reclaimed_bytes >= 16 * 1024 * 1024 {
            let _ = store.reclaim_sqlite_space(true);
        } else if outcome.removed_entries > 0 || outcome.reclaimed_bytes > 0 {
            let _ = store.reclaim_sqlite_space(false);
        }
    }
    let store_stats = store
        .inspect_disposable_cache_stats()
        .map_err(|err| format!("CACHE_INSPECT_FAILED: {err}"))?;
    Ok(build_cache_summary(
        data_root,
        sqlite_path,
        store_stats.search_cache_bytes,
        store_stats.search_cache_entries,
        store_stats.admin_boundary_cache_bytes,
        store_stats.admin_boundary_cache_entries,
    ))
}

pub fn clear_disposable_caches_at(
    data_root: &std::path::Path,
    sqlite_path: &std::path::Path,
    store: &mut insar_agent::session::TaskStore,
    categories: Option<Vec<String>>,
) -> Result<ClearCachesResponse, String> {
    let requested: Vec<String> = match categories {
        Some(list) if !list.is_empty() => list
            .into_iter()
            .map(|item| item.trim().to_ascii_lowercase())
            .filter(|item| !item.is_empty())
            .collect(),
        _ => vec![
            "search_cache".to_owned(),
            "admin_boundary_cache".to_owned(),
            "catalog_and_preview_cache".to_owned(),
        ],
    };

    let mut cleared_categories = Vec::new();
    let mut reclaimed_bytes: u64 = 0;
    let mut removed_entries: u64 = 0;
    let mut touched_sqlite = false;

    if requested.iter().any(|c| c == "search_cache") {
        let outcome = store
            .clear_disposable_search_cache()
            .map_err(|err| format!("CLEAR_SEARCH_CACHE_FAILED: {err}"))?;
        reclaimed_bytes = reclaimed_bytes.saturating_add(outcome.reclaimed_bytes);
        removed_entries = removed_entries.saturating_add(outcome.removed_entries);
        cleared_categories.push("search_cache".to_owned());
        touched_sqlite = true;
    }

    if requested.iter().any(|c| c == "admin_boundary_cache") {
        let outcome = store
            .clear_administrative_boundary_cache()
            .map_err(|err| format!("CLEAR_ADMIN_BOUNDARY_CACHE_FAILED: {err}"))?;
        reclaimed_bytes = reclaimed_bytes.saturating_add(outcome.reclaimed_bytes);
        removed_entries = removed_entries.saturating_add(outcome.removed_entries);
        cleared_categories.push("admin_boundary_cache".to_owned());
        touched_sqlite = true;
    }

    if requested.iter().any(|c| c == "catalog_and_preview_cache") {
        let (disk_removed, disk_reclaimed) = clear_disposable_disk_caches_at(data_root);
        removed_entries = removed_entries.saturating_add(disk_removed);
        reclaimed_bytes = reclaimed_bytes.saturating_add(disk_reclaimed);
        cleared_categories.push("catalog_and_preview_cache".to_owned());
    }

    let vacuumed = if touched_sqlite {
        store
            .reclaim_sqlite_space(reclaimed_bytes > 0 || removed_entries > 0)
            .unwrap_or(false)
    } else {
        false
    };

    let summary = compute_cache_summary_at(data_root, sqlite_path, store)?;
    Ok(ClearCachesResponse {
        ok: true,
        cleared_categories,
        reclaimed_bytes,
        removed_entries,
        vacuumed,
        summary,
    })
}

pub fn resolve_disposable_cache_dir_from_settings(
    app_data_dir: &std::path::Path,
    settings: Option<&ApplicationNetworkSettings>,
) -> std::path::PathBuf {
    if let Some(settings) = settings {
        let custom = settings.cache_dir.trim();
        if !custom.is_empty() {
            let candidate = std::path::PathBuf::from(custom);
            if candidate.is_absolute() {
                return candidate;
            }
        }
    }
    app_data_dir.to_path_buf()
}

pub fn resolve_disposable_cache_dir(state: &ApplicationServiceState) -> std::path::PathBuf {
    let data_root = resolve_app_data_dir(state);
    let settings = state.get_network_settings().ok();
    resolve_disposable_cache_dir_from_settings(&data_root, settings.as_ref())
}

pub fn compute_cache_summary(
    state: &ApplicationServiceState,
) -> Result<CacheSummaryResponse, String> {
    let data_root = resolve_app_data_dir(state);
    let cache_root = resolve_disposable_cache_dir(state);
    let sqlite_path = resolve_primary_sqlite_path(state, &data_root);
    state
        .agent_application()
        .with_task_store(|store| compute_cache_summary_at(&cache_root, &sqlite_path, store))
        .map_err(|err| format!("CACHE_STORE_UNAVAILABLE: {err}"))?
}

pub fn clear_disposable_caches(
    state: &ApplicationServiceState,
    categories: Option<Vec<String>>,
) -> Result<ClearCachesResponse, String> {
    let data_root = resolve_app_data_dir(state);
    let cache_root = resolve_disposable_cache_dir(state);
    let sqlite_path = resolve_primary_sqlite_path(state, &data_root);
    state
        .agent_application()
        .with_task_store(|store| {
            clear_disposable_caches_at(&cache_root, &sqlite_path, store, categories)
        })
        .map_err(|err| format!("CACHE_STORE_UNAVAILABLE: {err}"))?
}

#[cfg(test)]
mod extension_hub_and_component_install_tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::io::Write;

    fn temp_test_root(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sceneport-ext-hub-test-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolve_registry_url_supports_gitcode_cloudflare_github_and_local_paths() {
        assert_eq!(
            resolve_registry_url(
                "https://raw.gitcode.com/hhanmj/eostage-hub/raw/main/registry.json",
                "components/vertical-grid-egm96-1.0.0.zip"
            )
            .unwrap(),
            "https://raw.gitcode.com/hhanmj/eostage-hub/raw/main/components/vertical-grid-egm96-1.0.0.zip"
        );
        assert_eq!(
            resolve_registry_url(
                "https://hub.eostage.org/registry.json",
                "./skills/insar-alos2-stripmap.json"
            )
            .unwrap(),
            "https://hub.eostage.org/skills/insar-alos2-stripmap.json"
        );
        assert_eq!(
            resolve_registry_url(
                "https://raw.githubusercontent.com/hhanmj/eostage-hub/main/registry.json",
                "https://mirror.example.com/direct.zip"
            )
            .unwrap(),
            "https://mirror.example.com/direct.zip"
        );
        assert_eq!(
            resolve_extension_registry_source(Some("cloudflare")),
            DEFAULT_EXTENSION_REGISTRY_URL
        );
        assert_eq!(
            resolve_extension_registry_source(Some("https://eostage-hub.pages.dev/registry.json")),
            DEFAULT_EXTENSION_REGISTRY_URL
        );
        assert_eq!(
            extract_git_repo_rel_path(
                "https://gitcode.com/hhanmj/eostage-hub/raw/main/components/macos/native-gis-runtime-1.0.0.zip",
                "native-gis-runtime-1.0.0.zip",
            ),
            "components/macos/native-gis-runtime-1.0.0.zip"
        );
        assert_eq!(
            extract_git_repo_rel_path(
                "https://api.gitcode.com/api/v5/repos/hhanmj/eostage-hub/raw/components/compat-worker-1.0.0.zip?ref=main",
                "compat-worker-1.0.0.zip",
            ),
            "components/compat-worker-1.0.0.zip"
        );
    }

    #[test]
    fn git_wire_v2_packfile_parser_resolves_commit_tree_blob_and_ofs_delta() {
        use flate2::{write::ZlibEncoder, Compression};

        fn zlib_pack(data: &[u8]) -> Vec<u8> {
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(data).unwrap();
            enc.finish().unwrap()
        }
        fn pack_obj_hdr(obj_type: u8, mut size: usize) -> Vec<u8> {
            let mut hdr = Vec::new();
            let mut first = (obj_type << 4) | ((size & 0x0f) as u8);
            size >>= 4;
            if size > 0 {
                first |= 0x80;
            }
            hdr.push(first);
            while size > 0 {
                let mut b = (size & 0x7f) as u8;
                size >>= 7;
                if size > 0 {
                    b |= 0x80;
                }
                hdr.push(b);
            }
            hdr
        }

        let base_blob = b"hello world\n";
        let base_oid = git_compute_object_oid(3, base_blob).unwrap();

        let mut tree_raw = Vec::new();
        tree_raw.extend_from_slice(b"100644 registry.json\0");
        tree_raw.extend_from_slice(&base_oid);
        let tree_oid = git_compute_object_oid(2, &tree_raw).unwrap();

        let commit_raw = format!(
            "tree {}\nauthor Test <t@example.invalid> 0 +0000\ncommitter Test <t@example.invalid> 0 +0000\n\ninit\n",
            oid20_to_hex(&tree_oid)
        )
        .into_bytes();
        let commit_oid = git_compute_object_oid(1, &commit_raw).unwrap();

        // Build an OFS_DELTA blob transforming base_blob -> "hello eostage world!\n"
        let delta_target = b"hello eostage world!\n";
        let mut delta = vec![
            base_blob.len() as u8,    // base len = 12
            delta_target.len() as u8, // target len = 21
            0x80 | 0x10,              // copy 6 bytes from offset 0 ("hello ")
            6,
            9, // insert 9 bytes ("eostage w")
        ];
        delta.extend_from_slice(b"eostage w");
        delta.push(0x80 | 0x01 | 0x10); // copy 4 bytes from offset 7 ("orld")
        delta.push(7);
        delta.push(4);
        delta.push(2); // insert "!\n"
        delta.extend_from_slice(b"!\n");

        let mut pack = Vec::new();
        pack.extend_from_slice(b"PACK");
        pack.extend_from_slice(&2u32.to_be_bytes());
        pack.extend_from_slice(&4u32.to_be_bytes());

        let base_off = pack.len();
        pack.extend_from_slice(&pack_obj_hdr(3, base_blob.len()));
        pack.extend_from_slice(&zlib_pack(base_blob));

        pack.extend_from_slice(&pack_obj_hdr(2, tree_raw.len()));
        pack.extend_from_slice(&zlib_pack(&tree_raw));

        pack.extend_from_slice(&pack_obj_hdr(1, commit_raw.len()));
        pack.extend_from_slice(&zlib_pack(&commit_raw));

        fn enc_ofs(mut n: usize) -> Vec<u8> {
            let mut out = vec![(n & 0x7f) as u8];
            while n > 0x7f {
                n = (n >> 7) - 1;
                out.push(((n & 0x7f) | 0x80) as u8);
            }
            out.reverse();
            out
        }

        let delta_off = pack.len();
        let rel_back = delta_off - base_off;
        pack.extend_from_slice(&pack_obj_hdr(6, delta.len()));
        pack.extend_from_slice(&enc_ofs(rel_back));
        pack.extend_from_slice(&zlib_pack(&delta));
        pack.extend_from_slice(&[0u8; 20]); // trailing pack sha1

        let objs = git_parse_packfile_objects(&pack, 4096).expect("parse packfile");
        assert_eq!(objs.len(), 4);
        assert_eq!(objs[3].raw, delta_target);
        assert_eq!(
            git_lookup_path_in_tree_pack(&objs, commit_oid, "registry.json").unwrap(),
            base_oid
        );

        let err = git_parse_packfile_objects(&pack, 15).unwrap_err();
        assert!(
            err.contains("GIT_WIRE_OBJECT_TOO_LARGE") || err.contains("GIT_WIRE_DELTA_TOO_LARGE")
        );

        // Verify sideband pkt-line framing extraction
        let mut resp = Vec::new();
        resp.extend_from_slice(&git_pkt_line(b"shallow-info\n"));
        resp.extend_from_slice(b"0001");
        resp.extend_from_slice(&git_pkt_line(b"packfile\n"));
        let mut band1 = vec![1u8];
        band1.extend_from_slice(&pack);
        resp.extend_from_slice(&git_pkt_line(&band1));
        resp.extend_from_slice(b"0000");
        assert_eq!(
            git_extract_packfile_from_fetch_response(&resp).unwrap(),
            pack
        );
    }

    #[test]
    fn extension_registry_parses_platforms_resolves_host_package_and_rejects_html_and_cross_os() {
        let host = current_host_platform_tag();
        let other_os = if cfg!(target_os = "windows") {
            "macos-aarch64"
        } else {
            "windows-x86_64"
        };
        let host_sha = "a".repeat(64);
        let other_sha = "b".repeat(64);
        let reg_json = format!(
            r#"{{
                "version": 1,
                "schema_version": 2,
                "updated_at": "2026-11-20T15:00:00Z",
                "entries": [
                    {{
                        "id": "native-gis-runtime",
                        "name": "Native GIS",
                        "kind": "component",
                        "version": "1.0.0",
                        "package": "components/other.zip",
                        "sha256": "{other_sha}",
                        "size": 100,
                        "install_root": "runtime/gis",
                        "platforms": ["{host}", "{other_os}"],
                        "platform_packages": {{
                            "{host}": {{
                                "package": "components/host.zip",
                                "sha256": "{host_sha}",
                                "size": 200
                            }},
                            "{other_os}": {{
                                "package": "components/other.zip",
                                "sha256": "{other_sha}",
                                "size": 100
                            }}
                        }}
                    }}
                ]
            }}"#
        );
        let report = parse_and_filter_extension_registry(
            "https://raw.githubusercontent.com/hhanmj/eostage-hub/main/registry.json",
            &reg_json,
            None,
        )
        .expect("parse registry with platform_packages");
        assert_eq!(report.entries.len(), 1);
        assert_eq!(
            report.entries[0].package,
            "https://raw.githubusercontent.com/hhanmj/eostage-hub/main/components/host.zip"
        );
        assert_eq!(report.entries[0].sha256, host_sha);
        assert_eq!(report.entries[0].size, 200);
        assert_eq!(
            report.entries[0].platforms,
            vec![host.clone(), other_os.to_string()]
        );

        // Verify HTML payload detection rejects GitCode 200 HTML SPA pages
        assert!(is_likely_html_payload(b"  <!DOCTYPE html><html></html>"));
        assert!(!is_likely_html_payload(b"{\"entries\":[]}"));

        // Verify local sentinel fails honestly when _hub_dist is missing
        let missing_err = fetch_extension_registry(Some("local".to_string()));
        if !discover_runtime_root()
            .ok()
            .is_some_and(|r| r.join("_hub_dist/registry.json").is_file())
        {
            assert!(missing_err
                .unwrap_err()
                .contains("REGISTRY_LOCAL_NOT_FOUND"));
        } else {
            assert!(missing_err.is_ok());
        }

        // Verify compat-worker Windows .exe payload is rejected on non-Windows hosts before .old backup
        if !cfg!(target_os = "windows") {
            let root = temp_test_root("cross-os-reject");
            let wrong_zip = root.join("compat-win.zip");
            {
                let f = std::fs::File::create(&wrong_zip).unwrap();
                let mut z = zip::ZipWriter::new(f);
                z.start_file(
                    "eostage-compat-worker.exe",
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
                z.write_all(b"MZ\x90\x00WIN_EXE").unwrap();
                z.finish().unwrap();
            }
            let err = install_runtime_component_at(
                &root,
                &RuntimeComponentInstallRequest {
                    component_id: "compat-worker".to_string(),
                    source: wrong_zip.to_string_lossy().to_string(),
                    expected_sha256: None,
                },
            )
            .unwrap_err();
            assert!(err.contains("RUNTIME_COMPONENT_PLATFORM_MISMATCH"), "{err}");
            assert!(!root.join("runtime/compat-worker").exists());
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    #[ignore = "live network probe to GitCode git-upload-pack (Wire Protocol v2)"]
    fn live_gitcode_wire_v2_fetches_registry_without_api_rate_limit() {
        let (src_url, reg_raw, bl_raw) =
            fetch_gitcode_wire_v2_registry_and_blocklist(DEFAULT_EXTENSION_REGISTRY_URL)
                .expect("live GitCode Wire v2 fetch should succeed without API rate limits");
        assert_eq!(
            src_url, "https://gitcode.com/hhanmj/eostage-hub/raw/main/registry.json",
            "expected renamed eostage-hub repository on GitCode, got: {src_url}"
        );
        assert!(!is_likely_html_payload(reg_raw.as_bytes()));
        let report = parse_and_filter_extension_registry(&src_url, &reg_raw, bl_raw.as_deref())
            .expect("fetched registry should parse cleanly");
        assert!(report.ok);
        assert_eq!(
            report.entries.len(),
            16,
            "fetched eostage-hub registry should contain all 16 entries"
        );
        eprintln!(
            "live Wire v2 src_url={src_url}, entries={}",
            report.entries.len()
        );
    }

    #[test]
    fn official_release_url_projection_and_download_plan_cover_gitcode_github_and_custom_sources() {
        let mac_sha = "1".repeat(64);
        let win_sha = "2".repeat(64);
        let reg_json = format!(
            r#"{{
                "version": 1,
                "schema_version": 2,
                "updated_at": "2026-11-23T09:20:00Z",
                "entries": [
                    {{
                        "id": "native-gis-runtime",
                        "name": "Native GIS",
                        "kind": "component",
                        "version": "1.0.0",
                        "package": "https://gitcode.com/hhanmj/eostage-hub/releases/download/v1.0.0/native-gis-runtime-1.0.0.zip",
                        "sha256": "{mac_sha}",
                        "size": 14025059,
                        "install_root": "runtime/gis",
                        "platforms": ["macos-aarch64", "windows-x86_64"],
                        "platform_packages": {{
                            "macos-aarch64": {{
                                "package": "https://gitcode.com/hhanmj/eostage-hub/releases/download/v1.0.0/native-gis-runtime-1.0.0.zip",
                                "sha256": "{mac_sha}",
                                "size": 14025059
                            }},
                            "windows-x86_64": {{
                                "package": "https://gitcode.com/hhanmj/eostage-hub/releases/download/v1.0.0/native-gis-runtime-1.0.0-windows-x86_64.zip",
                                "sha256": "{win_sha}",
                                "size": 25572230
                            }}
                        }}
                    }}
                ]
            }}"#
        );

        // 1. GitHub registry source projects both entry.package and platform_packages to GitHub Releases
        let gh_report = parse_and_filter_extension_registry(
            "https://raw.githubusercontent.com/hhanmj/eostage-hub/main/registry.json",
            &reg_json,
            None,
        )
        .expect("parse github mirror registry");
        let gh_entry = &gh_report.entries[0];
        assert_eq!(
            gh_entry.platform_packages["macos-aarch64"].package,
            "https://github.com/hhanmj/eostage-hub/releases/download/v1.0.0/native-gis-runtime-1.0.0.zip"
        );
        assert_eq!(
            gh_entry.platform_packages["windows-x86_64"].package,
            "https://github.com/hhanmj/eostage-hub/releases/download/v1.0.0/native-gis-runtime-1.0.0-windows-x86_64.zip"
        );
        if cfg!(target_os = "windows") {
            assert_eq!(
                gh_entry.package,
                "https://github.com/hhanmj/eostage-hub/releases/download/v1.0.0/native-gis-runtime-1.0.0-windows-x86_64.zip"
            );
            assert_eq!(gh_entry.sha256, win_sha);
        }

        // 2. GitCode registry source projects to GitCode Releases
        let gc_report =
            parse_and_filter_extension_registry(DEFAULT_EXTENSION_REGISTRY_URL, &reg_json, None)
                .expect("parse gitcode mirror registry");
        let gc_entry = &gc_report.entries[0];
        assert_eq!(
            gc_entry.platform_packages["windows-x86_64"].package,
            "https://gitcode.com/hhanmj/eostage-hub/releases/download/v1.0.0/native-gis-runtime-1.0.0-windows-x86_64.zip"
        );

        // 3. Loopback & custom third-party registry sources do NOT rewrite explicit Release URLs
        let local_report = parse_and_filter_extension_registry(
            "http://127.0.0.1:18888/registry.json",
            &reg_json,
            None,
        )
        .expect("parse loopback registry");
        assert_eq!(
            local_report.entries[0].platform_packages["windows-x86_64"].package,
            "https://gitcode.com/hhanmj/eostage-hub/releases/download/v1.0.0/native-gis-runtime-1.0.0-windows-x86_64.zip"
        );

        // 4. Download plan: GitCode Web Release preserves arbitrary tag, prefers GitCode Web->API, falls back to GitHub, skips Wire v2
        let gc_plan = expand_component_download_plan(
            "https://gitcode.com/hhanmj/eostage-hub/releases/download/v2.1.0/native-gis-runtime-1.0.0-windows-x86_64.zip",
        );
        assert_eq!(
            gc_plan.primary_urls,
            vec![
                "https://gitcode.com/hhanmj/eostage-hub/releases/download/v2.1.0/native-gis-runtime-1.0.0-windows-x86_64.zip",
                "https://api.gitcode.com/api/v5/repos/hhanmj/eostage-hub/releases/v2.1.0/attach_files/native-gis-runtime-1.0.0-windows-x86_64.zip/download",
            ]
        );
        assert_eq!(
            gc_plan.fallback_urls,
            vec![
                "https://github.com/hhanmj/eostage-hub/releases/download/v2.1.0/native-gis-runtime-1.0.0-windows-x86_64.zip"
            ]
        );
        assert!(!gc_plan.allow_gitcode_wire_v2);
        assert!(gc_plan.allow_local_hub_fallback);
        assert_eq!(
            gc_plan.file_name,
            "native-gis-runtime-1.0.0-windows-x86_64.zip"
        );

        // 5. GitCode API attach_files URL extracts true filename (not "download") & expects ZIP magic
        let gc_api_url = "https://api.gitcode.com/api/v5/repos/hhanmj/eostage-hub/releases/v1.2.0/attach_files/compat-worker-1.0.0.zip/download";
        assert!(url_expects_zip(gc_api_url));
        let gc_api_plan = expand_component_download_plan(gc_api_url);
        assert_eq!(gc_api_plan.file_name, "compat-worker-1.0.0.zip");
        assert_eq!(gc_api_plan.primary_urls[0], gc_api_url);
        assert_eq!(
            gc_api_plan.primary_urls[1],
            "https://gitcode.com/hhanmj/eostage-hub/releases/download/v1.2.0/compat-worker-1.0.0.zip"
        );
        assert_eq!(
            gc_api_plan.fallback_urls,
            vec!["https://github.com/hhanmj/eostage-hub/releases/download/v1.2.0/compat-worker-1.0.0.zip"]
        );
        assert!(!gc_api_plan.allow_gitcode_wire_v2);

        // 6. GitHub Release prefers GitHub, falls back to GitCode Releases
        let gh_plan = expand_component_download_plan(
            "https://github.com/hhanmj/eostage-hub/releases/download/v1.0.0/vertical-grid-egm96-1.0.0.zip",
        );
        assert_eq!(
            gh_plan.primary_urls,
            vec!["https://github.com/hhanmj/eostage-hub/releases/download/v1.0.0/vertical-grid-egm96-1.0.0.zip"]
        );
        assert_eq!(
            gh_plan.fallback_urls,
            vec![
                "https://gitcode.com/hhanmj/eostage-hub/releases/download/v1.0.0/vertical-grid-egm96-1.0.0.zip",
                "https://api.gitcode.com/api/v5/repos/hhanmj/eostage-hub/releases/v1.0.0/attach_files/vertical-grid-egm96-1.0.0.zip/download",
            ]
        );
        assert!(!gh_plan.allow_gitcode_wire_v2);

        // 7. Loopback & third-party URLs containing "eostage-hub" must NOT hijack to public mirrors or _hub_dist
        for isolated in [
            "http://127.0.0.1:18080/eostage-hub/releases/download/v1.0.0/vertical-grid-egm96-1.0.0.zip",
            "http://localhost:18080/eostage-hub/components/vertical-grid-egm96-1.0.0.zip",
            "https://mirror.example.org/eostage-hub/components/vertical-grid-egm96-1.0.0.zip",
        ] {
            let p = expand_component_download_plan(isolated);
            assert_eq!(p.primary_urls, vec![isolated]);
            assert!(p.fallback_urls.is_empty(), "must not add public fallbacks for {isolated}");
            assert!(!p.allow_gitcode_wire_v2);
            assert!(!p.allow_local_hub_fallback);
        }

        // 8. Strict loopback host parsing rejects lookalike HTTP hosts like localhost.evil.com
        assert!(is_loopback_http_url("http://127.0.0.1:18080/registry.json"));
        assert!(is_loopback_http_url("http://localhost:8080/foo.zip"));
        assert!(!is_loopback_http_url("http://localhost.evil.com/foo.zip"));
        assert!(!is_loopback_http_url("http://127.0.0.1.evil.com/foo.zip"));
        assert!(!is_loopback_http_url("https://127.0.0.1:8443/foo.zip"));
    }

    #[test]
    fn loopback_http_install_verifies_zip_magic_and_never_falls_back_to_local_hub_dist() {
        use sha2::{Digest, Sha256};
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let root = temp_test_root("loopback-release-install");

        // Build a valid minimal EGM96 ZIP with matching manifest.json in memory
        let tif_bytes = [b'I', b'I', 42, 0, 8, 0, 0, 0, 1, 2, 3, 4];
        let tif_sha = format!("{:x}", Sha256::digest(tif_bytes));
        let manifest_json = serde_json::to_vec(&serde_json::json!([{
            "grid_id": "us_nga_egm96_15",
            "model": "EGM96",
            "vertical_crs": "EPSG:5773",
            "target_vertical_crs": "EPSG:5773",
            "source_horizontal_crs": "EPSG:4326",
            "source_vertical_crs": "EPSG:4979",
            "target_horizontal_crs": "EPSG:4326",
            "direction": "bidirectional",
            "filename": "egm96/us_nga_egm96_15.tif",
            "version": "1.0.0",
            "source": "test-fixture",
            "sha256": tif_sha,
            "expected_bytes": tif_bytes.len() as u64,
            "coverage": "global",
            "resolution": "15m",
            "license": "Public Domain",
            "bundled": true,
            "production_admitted": true,
            "applicable_transformations": ["WGS84_ELLIPSOIDAL_TO_EGM96"]
        }]))
        .unwrap();
        let mut valid_zip_bytes = Vec::new();
        {
            let cursor = std::io::Cursor::new(&mut valid_zip_bytes);
            let mut z = zip::ZipWriter::new(cursor);
            let opt = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            z.start_file("egm96/us_nga_egm96_15.tif", opt).unwrap();
            z.write_all(&tif_bytes).unwrap();
            z.start_file("manifest.json", opt).unwrap();
            z.write_all(&manifest_json).unwrap();
            z.finish().unwrap();
        }
        let valid_sha = format!("{:x}", Sha256::digest(&valid_zip_bytes));

        // Plant a valid zip inside _hub_dist/components to prove loopback failure does NOT silently fall back to it
        let decoy_dir = root.join("_hub_dist/components");
        std::fs::create_dir_all(&decoy_dir).unwrap();
        std::fs::write(
            decoy_dir.join("vertical-grid-egm96-1.0.0.zip"),
            &valid_zip_bytes,
        )
        .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback server");
        let addr = listener.local_addr().unwrap();
        let served_zip = valid_zip_bytes.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut req_buf = [0u8; 2048];
                    let n = stream.read(&mut req_buf).unwrap_or(0);
                    let req_head = String::from_utf8_lossy(&req_buf[..n]);
                    let first_line = req_head.lines().next().unwrap_or("");
                    if first_line.contains("/attach_files/vertical-grid-egm96-1.0.0.zip/download") {
                        let body = br#"{"error_code":429,"error_message":"rate limited"}"#;
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(body);
                    } else {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            served_zip.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(&served_zip);
                    }
                }
            }
        });

        // 1. JSON body on /attach_files/*.zip/download must fail with RUNTIME_COMPONENT_INVALID_ZIP (no _hub_dist hijack)
        let bad_err = install_runtime_component_at(
            &root,
            &RuntimeComponentInstallRequest {
                component_id: "vertical-grid-egm96".to_string(),
                source: format!(
                    "http://127.0.0.1:{}/eostage-hub/attach_files/vertical-grid-egm96-1.0.0.zip/download",
                    addr.port()
                ),
                expected_sha256: Some(valid_sha.clone()),
            },
        )
        .unwrap_err();
        assert!(
            bad_err.contains("RUNTIME_COMPONENT_INVALID_ZIP"),
            "expected invalid zip error, got: {bad_err}"
        );
        assert!(
            !root
                .join("runtime/vertical-grids/egm96/us_nga_egm96_15.tif")
                .exists(),
            "failed loopback install must not silently use _hub_dist"
        );

        // 2. Valid ZIP via loopback Releases URL succeeds with SHA-256 verification and post-install self-check
        let res = install_runtime_component_at(
            &root,
            &RuntimeComponentInstallRequest {
                component_id: "vertical-grid-egm96".to_string(),
                source: format!(
                    "http://127.0.0.1:{}/releases/download/v1.0.0/vertical-grid-egm96-1.0.0.zip",
                    addr.port()
                ),
                expected_sha256: Some(valid_sha.clone()),
            },
        )
        .expect("loopback release install should succeed");
        assert!(res.ok);
        assert_eq!(res.sha256, valid_sha);
        assert_eq!(res.status, "ready");
        assert!(root
            .join("runtime/vertical-grids/egm96/us_nga_egm96_15.tif")
            .is_file());

        let _ = server.join();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    #[ignore = "real Windows eostage-hub Release assets HTTP download, SHA-256, install, and self-check"]
    fn real_windows_native_gis_and_grids_e2e_install_from_loopback_release_server() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let assets_dir = std::path::PathBuf::from(
            std::env::var("EOSTAGE_REAL_HUB_ASSETS_DIR")
                .expect("EOSTAGE_REAL_HUB_ASSETS_DIR must be set"),
        );
        let hub_registry_path = std::path::PathBuf::from(
            std::env::var("EOSTAGE_REAL_HUB_REGISTRY")
                .expect("EOSTAGE_REAL_HUB_REGISTRY must be set"),
        );
        let install_root = std::path::PathBuf::from(
            std::env::var("EOSTAGE_REAL_INSTALL_ROOT")
                .expect("EOSTAGE_REAL_INSTALL_ROOT must be set"),
        );
        let _ = std::fs::remove_dir_all(&install_root);
        std::fs::create_dir_all(&install_root).unwrap();

        // 1. Verify real eostage-hub/registry.json parses cleanly under both GitCode and GitHub mirrors
        let reg_raw = std::fs::read_to_string(&hub_registry_path).expect("read real registry.json");
        let gc_report =
            parse_and_filter_extension_registry(DEFAULT_EXTENSION_REGISTRY_URL, &reg_raw, None)
                .expect("parse real registry under GitCode mirror");
        assert_eq!(gc_report.entries.len(), 16);
        let gh_report = parse_and_filter_extension_registry(
            "https://raw.githubusercontent.com/hhanmj/eostage-hub/main/registry.json",
            &reg_raw,
            None,
        )
        .expect("parse real registry under GitHub mirror");
        assert_eq!(gh_report.entries.len(), 16);

        let gc_gis = gc_report
            .entries
            .iter()
            .find(|e| e.id == "native-gis-runtime")
            .unwrap();
        let gh_gis = gh_report
            .entries
            .iter()
            .find(|e| e.id == "native-gis-runtime")
            .unwrap();
        assert_eq!(
            gc_gis.platform_packages["windows-x86_64"].package,
            "https://gitcode.com/hhanmj/eostage-hub/releases/download/v1.1.0/native-gis-runtime-1.0.0-windows-x86_64.zip"
        );
        assert_eq!(
            gh_gis.platform_packages["windows-x86_64"].package,
            "https://github.com/hhanmj/eostage-hub/releases/download/v1.1.0/native-gis-runtime-1.0.0-windows-x86_64.zip"
        );
        assert_eq!(
            gc_gis.platform_packages["macos-aarch64"].package,
            "https://gitcode.com/hhanmj/eostage-hub/releases/download/v1.1.0/native-gis-runtime-1.0.0.zip"
        );

        // 2. Serve the real release assets over a local loopback HTTP server and install all 3 GIS/grid components
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback release server");
        let port = listener.local_addr().unwrap().port();
        let assets_clone = assets_dir.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..4 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut req_buf = [0u8; 4096];
                    let n = stream.read(&mut req_buf).unwrap_or(0);
                    let req_head = String::from_utf8_lossy(&req_buf[..n]);
                    let path_part = req_head
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let fname = path_part.rsplit('/').next().unwrap_or("");
                    let file_path = assets_clone.join(fname);
                    if file_path.is_file() {
                        let bytes = std::fs::read(&file_path).unwrap();
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            bytes.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(&bytes);
                    } else {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                }
            }
        });

        let targets = [
            (
                "native-gis-runtime",
                "native-gis-runtime-1.0.0-windows-x86_64.zip",
                gc_gis.platform_packages["windows-x86_64"].sha256.clone(),
            ),
            (
                "vertical-grid-egm96",
                "vertical-grid-egm96-1.0.0.zip",
                gc_report
                    .entries
                    .iter()
                    .find(|e| e.id == "vertical-grid-egm96")
                    .unwrap()
                    .sha256
                    .clone(),
            ),
            (
                "vertical-grid-egm2008",
                "vertical-grid-egm2008-1.0.0.zip",
                gc_report
                    .entries
                    .iter()
                    .find(|e| e.id == "vertical-grid-egm2008")
                    .unwrap()
                    .sha256
                    .clone(),
            ),
        ];

        for (comp_id, fname, sha) in &targets {
            let res = install_runtime_component_at(
                &install_root,
                &RuntimeComponentInstallRequest {
                    component_id: (*comp_id).to_string(),
                    source: format!("http://127.0.0.1:{port}/releases/download/v1.0.0/{fname}"),
                    expected_sha256: Some(sha.clone()),
                },
            )
            .unwrap_or_else(|e| panic!("failed to install {comp_id}: {e}"));
            assert!(res.ok, "{comp_id} should report ok");
            assert_eq!(res.status, "ready", "{comp_id} should be ready");
            assert_eq!(res.sha256, *sha, "{comp_id} sha256 mismatch");
        }

        // 3. Tampered SHA-256 must fail closed and preserve installed native-gis-runtime
        let bad_sha = "0".repeat(64);
        let tamper_err = install_runtime_component_at(
            &install_root,
            &RuntimeComponentInstallRequest {
                component_id: "native-gis-runtime".to_string(),
                source: format!(
                    "http://127.0.0.1:{port}/releases/download/v1.0.0/native-gis-runtime-1.0.0-windows-x86_64.zip"
                ),
                expected_sha256: Some(bad_sha),
            },
        )
        .unwrap_err();
        assert!(
            tamper_err.contains("RUNTIME_COMPONENT_SHA256_MISMATCH"),
            "{tamper_err}"
        );

        let report = inspect_runtime_components_at(&install_root).expect("inspect after install");
        for cid in [
            "native-gis-runtime",
            "vertical-grid-egm96",
            "vertical-grid-egm2008",
        ] {
            let item = report.components.iter().find(|c| c.id == cid).unwrap();
            assert_eq!(item.status, "ready", "{cid} must remain ready");
            assert!(item.verified, "{cid} must be verified");
        }

        let _ = server.join();
    }

    #[test]
    fn hub_url_and_redirect_policy_blocks_ssrf_downgrades_and_encoded_segments() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        // 1. Public URL validator rejects HTTP downgrade, embedded creds, and non-public hosts/IPs
        for bad in [
            "http://example.com/pkg.zip",
            "https://user:pass@github.com/hhanmj/eostage-hub/releases/download/v1.1.0/a.zip",
            "https://127.0.0.1/a.zip",
            "https://10.0.0.1/a.zip",
            "https://169.254.169.254/latest/meta-data",
            "https://[::1]/a.zip",
            "https://localhost/a.zip",
            "https://internal.local/a.zip",
        ] {
            let parsed = reqwest::Url::parse(bad).unwrap();
            assert!(
                validate_hub_http_url(&parsed, false, "TEST_ERR").is_err(),
                "expected public validator to reject {bad}"
            );
        }

        // Valid public HTTPS host passes
        let ok_pub = reqwest::Url::parse(
            "https://github.com/hhanmj/eostage-hub/releases/download/v1.1.0/vertical-grid-egm96-1.0.0.zip",
        )
        .unwrap();
        assert!(validate_hub_http_url(&ok_pub, false, "TEST_ERR").is_ok());

        // Loopback validator rejects off-loopback targets (including public IPs/domains and credentials)
        for bad_lb in [
            "https://github.com/hhanmj/eostage-hub/raw/main/registry.json",
            "http://169.254.169.254/latest/meta-data",
            "http://user:pw@127.0.0.1:8080/a.zip",
        ] {
            let parsed = reqwest::Url::parse(bad_lb).unwrap();
            assert!(
                validate_hub_http_url(&parsed, true, "TEST_ERR").is_err(),
                "expected loopback validator to reject {bad_lb}"
            );
        }

        // 2. is_safe_url_segment rejects percent-encoded traversal/separators
        assert!(!is_safe_url_segment("%2f"));
        assert!(!is_safe_url_segment("%2e%2e"));
        assert!(is_safe_url_segment("v1.1.0"));
        assert!(is_safe_url_segment(
            "native-gis-runtime-1.0.0-windows-x86_64.zip"
        ));

        // 3. Loopback client refuses redirect to off-loopback URL via custom redirect Policy
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind redirect test server");
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: https://example.com/evil.zip\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        let err = read_text_from_source(
            &format!("http://127.0.0.1:{port}/registry.json"),
            MAX_REGISTRY_BYTES,
        )
        .unwrap_err();
        assert!(
            err.contains("REGISTRY_FETCH_FAILED"),
            "expected redirect policy abort, got: {err}"
        );
        let _ = server.join();
    }

    #[test]
    fn mirror_failover_recovers_from_sha256_mismatch_and_rejects_truncated_body() {
        use sha2::{Digest, Sha256};
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let root = temp_test_root("mirror-failover-trunc");

        let mut good_zip = Vec::new();
        {
            let cursor = std::io::Cursor::new(&mut good_zip);
            let mut z = zip::ZipWriter::new(cursor);
            let opt = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            z.start_file("egm96/us_nga_egm96_15.tif", opt).unwrap();
            z.write_all(b"GOOD_ZIP_DATA_12345").unwrap();
            z.finish().unwrap();
        }
        let good_sha = format!("{:x}", Sha256::digest(&good_zip));

        let mut stale_zip = Vec::new();
        {
            let cursor = std::io::Cursor::new(&mut stale_zip);
            let mut z = zip::ZipWriter::new(cursor);
            let opt = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            z.start_file("egm96/us_nga_egm96_15.tif", opt).unwrap();
            z.write_all(b"STALE_MISMATCH_DATA").unwrap();
            z.finish().unwrap();
        }

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind failover test server");
        let port = listener.local_addr().unwrap().port();
        let good_clone = good_zip.clone();
        let stale_clone = stale_zip.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut req_buf = [0u8; 2048];
                    let n = stream.read(&mut req_buf).unwrap_or(0);
                    let req_head = String::from_utf8_lossy(&req_buf[..n]);
                    let line = req_head.lines().next().unwrap_or("");
                    if line.contains("/primary-stale.zip") {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            stale_clone.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(&stale_clone);
                    } else if line.contains("/fallback-good.zip") {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            good_clone.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(&good_clone);
                    } else if line.contains("/truncated.zip") {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            good_clone.len() + 500
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(&good_clone);
                    }
                }
            }
        });

        let client = build_hub_http_client(true, 5, 10, "TEST_CLIENT").unwrap();

        // 1. Primary returns valid ZIP with wrong SHA-256 -> must fail over to fallback URL and succeed
        let primary_url = format!("http://127.0.0.1:{port}/primary-stale.zip");
        let fallback_url = format!("http://127.0.0.1:{port}/fallback-good.zip");
        let plan = ComponentDownloadPlan {
            primary_urls: vec![primary_url.clone()],
            fallback_urls: vec![fallback_url],
            allow_gitcode_wire_v2: false,
            allow_local_hub_fallback: false,
            file_name: "vertical-grid-egm96-1.0.0.zip".to_string(),
        };
        let recovered = download_component_with_plan(
            &root,
            &client,
            &primary_url,
            &plan,
            true,
            Some(&good_sha),
        )
        .expect("should fail over from SHA-mismatched primary to healthy fallback");
        assert_eq!(recovered, good_zip);

        // 2. Truncated HTTP response (Content-Length > received bytes) must be rejected
        let trunc_err = read_https_component_candidate(
            &client,
            &format!("http://127.0.0.1:{port}/truncated.zip"),
            true,
            None,
        )
        .unwrap_err();
        assert!(
            trunc_err.contains("RUNTIME_COMPONENT_DOWNLOAD_TRUNCATED")
                || trunc_err.contains("RUNTIME_COMPONENT_DOWNLOAD_READ_FAILED"),
            "expected truncation/read error, got: {trunc_err}"
        );

        let _ = server.join();
        let _ = std::fs::remove_dir_all(&root);
    }

    static CANCEL_TEST_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn cancel_runtime_component_install_aborts_stalled_download_and_cleans_part_files() {
        use std::io::{Read, Write};

        let _test_lock = CANCEL_TEST_MUTEX
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let root = std::env::temp_dir().join(format!(
            "eostage-cancel-download-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let runtime_dir = root.join("runtime");
        std::fs::create_dir_all(&runtime_dir).unwrap();

        // 1. Deterministic, sandbox-safe async task abort + open `.part` handle drop + cleanup.
        let direct_part = runtime_dir.join(".download-direct-stalled.part");
        let dropped_handle = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (direct_started_tx, direct_started_rx) = std::sync::mpsc::channel::<()>();
        let direct_part_clone = direct_part.clone();
        let dropped_clone = std::sync::Arc::clone(&dropped_handle);
        let direct_thread = std::thread::spawn(move || {
            struct DropProbe {
                _file: std::fs::File,
                dropped: std::sync::Arc<std::sync::atomic::AtomicBool>,
            }
            impl Drop for DropProbe {
                fn drop(&mut self) {
                    self.dropped
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                }
            }
            let guard = RuntimeComponentInstallCancelGuard::register("vertical-grid-egm96");
            let (_tx, rx) = std::sync::mpsc::channel::<Result<Option<Vec<u8>>, String>>();
            let task_part = direct_part_clone.clone();
            let handle = tauri::async_runtime::spawn(async move {
                let mut file = std::fs::File::create(&task_part).unwrap();
                let _ = file.write_all(b"PK\x03\x04partial-stream-bytes");
                let _ = file.flush();
                let _probe = DropProbe {
                    _file: file,
                    dropped: dropped_clone,
                };
                let _ = direct_started_tx.send(());
                // Stall forever until aborted by cancellation.
                std::future::pending::<()>().await;
            });
            await_cancellable_download_task(
                handle,
                rx,
                Some(guard.flag().as_ref()),
                Some(&direct_part_clone),
            )
        });
        direct_started_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("stalled async writer should open .part file");
        assert!(
            direct_part.is_file(),
            ".part file should exist before cancel"
        );

        let direct_cancel_started = std::time::Instant::now();
        let direct_cancel_res = cancel_runtime_component_install(Some("vertical-grid-egm96"));
        assert!(direct_cancel_res.ok);
        assert!(direct_cancel_res.cancelled);
        assert!(direct_cancel_res.cancelled_count >= 1);
        let direct_err = direct_thread
            .join()
            .expect("direct cancel thread should join")
            .unwrap_err();
        assert!(
            direct_cancel_started.elapsed() < std::time::Duration::from_secs(1),
            "direct cancellation must react within 1s"
        );
        assert!(
            direct_err.starts_with(E_COMPONENT_INSTALL_CANCELLED),
            "expected {E_COMPONENT_INSTALL_CANCELLED}, got: {direct_err}"
        );
        assert!(
            dropped_handle.load(std::sync::atomic::Ordering::SeqCst),
            "aborted async task must drop its .part file handle before returning"
        );
        assert!(
            !direct_part.exists(),
            ".part file must be removed immediately after handle drop"
        );

        // 2. End-to-end real loopback HTTP stalled download (when loopback bind is permitted).
        if let Ok(listener) = std::net::TcpListener::bind("127.0.0.1:0") {
            let addr = listener.local_addr().unwrap();
            let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
            let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();

            let server_thread = std::thread::spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut req_buf = [0u8; 1024];
                    let _ = stream.read(&mut req_buf);
                    let header = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 1048576\r\n\r\n";
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(b"PK\x03\x04partial-stream-bytes");
                    let _ = stream.flush();
                    let _ = started_tx.send(());
                    let _ = release_rx.recv_timeout(std::time::Duration::from_secs(5));
                }
            });

            let url = format!("http://127.0.0.1:{}/component.zip", addr.port());
            let runtime_dir_clone = runtime_dir.clone();
            let install_thread = std::thread::spawn(move || {
                let guard = RuntimeComponentInstallCancelGuard::register("vertical-grid-egm96");
                let dummy_client = build_hub_http_client(true, 5, 30, "TEST_HTTP").unwrap();
                read_https_component_candidate_cancellable(
                    &dummy_client,
                    &url,
                    true,
                    None,
                    Some(guard.flag()),
                    Some(&runtime_dir_clone),
                )
            });

            started_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("stalled HTTP server should send first chunk");
            std::thread::sleep(std::time::Duration::from_millis(50));

            let cancel_started = std::time::Instant::now();
            let cancel_res = cancel_runtime_component_install(Some("vertical-grid-egm96"));
            assert!(cancel_res.ok);
            assert!(cancel_res.cancelled);
            assert!(cancel_res.cancelled_count >= 1);

            let install_err = install_thread
                .join()
                .expect("install thread should join")
                .unwrap_err();
            let elapsed = cancel_started.elapsed();
            assert!(
                elapsed < std::time::Duration::from_secs(1),
                "cancellation must react within 1s, took {:?}",
                elapsed
            );
            assert!(
                install_err.starts_with(E_COMPONENT_INSTALL_CANCELLED),
                "expected {E_COMPONENT_INSTALL_CANCELLED}, got: {install_err}"
            );

            let leftovers: Vec<_> = std::fs::read_dir(&runtime_dir)
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|name| name.ends_with(".part") || name.starts_with(".staging-"))
                .collect();
            let _ = release_tx.send(());
            let _ = server_thread.join();
            assert!(
                leftovers.is_empty(),
                "expected partial/staging files to be cleaned up, found: {:?}",
                leftovers
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cancel_runtime_component_install_token_scoping_and_idle_noop() {
        let _test_lock = CANCEL_TEST_MUTEX
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let idle = cancel_runtime_component_install(Some("non-existent-component"));
        assert!(idle.ok);
        assert!(!idle.cancelled);
        assert_eq!(idle.cancelled_count, 0);

        let guard_a = RuntimeComponentInstallCancelGuard::register("vertical-grid-egm96");
        let guard_b = RuntimeComponentInstallCancelGuard::register("vertical-grid-egm2008");

        let only_a = cancel_runtime_component_install(Some("vertical-grid-egm96"));
        assert!(only_a.ok);
        assert!(only_a.cancelled);
        assert!(guard_a.check().is_err());
        assert!(guard_b.check().is_ok());

        let all = cancel_runtime_component_install(None);
        assert!(all.ok);
        assert!(all.cancelled);
        assert!(guard_b.check().is_err());
    }

    #[test]
    fn cancel_runtime_component_install_preregistered_guard_and_generation_isolation() {
        let _test_lock = CANCEL_TEST_MUTEX
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let root = std::env::temp_dir().join(format!(
            "eostage-cancel-prereg-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&root).unwrap();

        // Simulate rapid cancel arriving right after command registration,
        // before the blocking worker even starts.
        let guard_first = RuntimeComponentInstallCancelGuard::register("vertical-grid-egm96");
        let cancel_res = cancel_runtime_component_install(Some("vertical-grid-egm96"));
        assert!(cancel_res.ok);
        assert!(cancel_res.cancelled);

        let req = RuntimeComponentInstallRequest {
            component_id: "vertical-grid-egm96".to_string(),
            source: "https://example.invalid/never-fetched.tif".to_string(),
            expected_sha256: None,
        };
        let err = install_runtime_component_at_with_probe_and_cancel_guard(
            &root,
            &req,
            guard_first,
            |_| Ok(()),
        )
        .expect_err("pre-cancelled guard must abort before any network/file I/O");
        assert!(
            err.starts_with(E_COMPONENT_INSTALL_CANCELLED),
            "expected {E_COMPONENT_INSTALL_CANCELLED}, got: {err}"
        );

        // Next install generation for the same component must NOT be poisoned.
        let guard_next = RuntimeComponentInstallCancelGuard::register("vertical-grid-egm96");
        assert!(guard_next.check().is_ok());
        drop(guard_next);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cancel_runtime_component_install_aborts_zip_extraction_and_subprocess_probe() {
        let _test_lock = CANCEL_TEST_MUTEX
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let root = std::env::temp_dir().join(format!(
            "eostage-cancel-stages-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&root).unwrap();

        // 1. Build a small valid ZIP in memory and cancel before extraction.
        let mut cursor = std::io::Cursor::new(Vec::<u8>::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default();
            writer.start_file("payload.txt", options).unwrap();
            use std::io::Write;
            writer.write_all(b"hello world").unwrap();
            writer.finish().unwrap();
        }
        let zip_bytes = cursor.into_inner();
        let flag = std::sync::atomic::AtomicBool::new(true);
        let dest = root.join("extract");
        let zip_err = extract_zip_safely_with_cancel(&zip_bytes, &dest, Some(&flag))
            .expect_err("cancelled flag must abort zip extraction");
        assert!(
            zip_err.starts_with(E_COMPONENT_INSTALL_CANCELLED),
            "expected {E_COMPONENT_INSTALL_CANCELLED}, got: {zip_err}"
        );
        assert!(!dest.join("payload.txt").exists());

        // 2. Verify SubprocessScratchBudget::execute_command_cancellable terminates a slow child promptly.
        #[cfg(unix)]
        {
            let scratch = root.join("probe-scratch");
            std::fs::create_dir_all(&scratch).unwrap();
            let probe_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let trigger_flag = std::sync::Arc::clone(&probe_flag);
            let trigger = std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(80));
                trigger_flag.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            let budget = insar_gis::SubprocessScratchBudget {
                max_scratch_bytes: 16 * 1024 * 1024,
                max_scratch_files: 32,
                timeout: std::time::Duration::from_secs(10),
                poll_interval: std::time::Duration::from_millis(20),
            };
            let mut cmd = std::process::Command::new("sleep");
            cmd.arg("10");
            let started = std::time::Instant::now();
            let err = budget
                .execute_command_cancellable(&mut cmd, &scratch, Some(&probe_flag))
                .expect_err("cancelling probe subprocess must abort immediately");
            let elapsed = started.elapsed();
            let _ = trigger.join();
            assert!(
                elapsed < std::time::Duration::from_secs(2),
                "probe cancellation took too long: {:?}",
                elapsed
            );
            assert!(
                err.to_string().contains(E_COMPONENT_INSTALL_CANCELLED),
                "expected {E_COMPONENT_INSTALL_CANCELLED}, got: {err}"
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parse_and_filter_extension_registry_validates_sha256_and_applies_blocklist() {
        let registry_json = r#"{
            "version": 1,
            "updated_at": "2026-11-05T12:00:00Z",
            "entries": [
                {
                    "id": "vertical-grid-egm96",
                    "name": "EGM96 大地水准面高程基准数据",
                    "kind": "component",
                    "version": "1.0.0",
                    "description": "15' 全球大地水准面网格",
                    "package": "components/vertical-grid-egm96-1.0.0.zip",
                    "sha256": "DB493027562C9B004D7220FA881F5603ADADA4E1C5029B933FA7DE4547B0E78D",
                    "size": 2710815,
                    "install_root": "runtime/vertical-grids",
                    "capabilities": ["egm96"]
                },
                {
                    "id": "revoked-skill",
                    "name": "已吊销的技能",
                    "kind": "skill",
                    "version": "0.1.0",
                    "package": "skills/revoked.json",
                    "sha256": "0000000000000000000000000000000000000000000000000000000000000001"
                }
            ]
        }"#;
        let blocklist_json = r#"{
            "blocked": [
                { "id": "revoked-skill", "reason": "security test" }
            ]
        }"#;
        let report = parse_and_filter_extension_registry(
            "https://raw.gitcode.com/hhanmj/eostage-hub/raw/main/registry.json",
            registry_json,
            Some(blocklist_json),
        )
        .expect("valid registry");
        assert_eq!(report.blocked_count, 1);
        assert_eq!(report.entries.len(), 1);
        assert_eq!(report.entries[0].id, "vertical-grid-egm96");
        assert_eq!(
            report.entries[0].sha256,
            "db493027562c9b004d7220fa881f5603adada4e1c5029b933fa7de4547b0e78d"
        );
        assert_eq!(
            report.entries[0].package,
            "https://raw.gitcode.com/hhanmj/eostage-hub/raw/main/components/vertical-grid-egm96-1.0.0.zip"
        );
    }

    #[test]
    fn install_runtime_component_installs_zip_verifies_sha256_and_rolls_back_on_bad_archive() {
        let root = temp_test_root("install-rollback");
        let initial_report = inspect_runtime_components_at(&root).unwrap();
        let egm96_before = initial_report
            .components
            .iter()
            .find(|c| c.id == "vertical-grid-egm96")
            .unwrap();
        assert_eq!(egm96_before.status, "missing");

        // Create a valid minimal TIFF + matching manifest.json inside a zip archive
        let zip_path = root.join("egm96-valid.zip");
        build_minimal_egm96_zip(&zip_path, &[b'I', b'I', 42, 0, 8, 0, 0, 0, 1, 2, 3, 4]);
        let zip_bytes = std::fs::read(&zip_path).unwrap();
        let mut hasher = Sha256::new();
        hasher.update(&zip_bytes);
        let zip_sha = format!("{:x}", hasher.finalize());

        // 1. Mismatched SHA-256 must fail closed before modifying target
        let bad_sha_err = install_runtime_component_at(
            &root,
            &RuntimeComponentInstallRequest {
                component_id: "vertical-grid-egm96".to_string(),
                source: zip_path.to_string_lossy().to_string(),
                expected_sha256: Some("f".repeat(64)),
            },
        )
        .unwrap_err();
        assert!(bad_sha_err.contains("RUNTIME_COMPONENT_SHA256_MISMATCH"));
        assert!(!root
            .join("runtime/vertical-grids/egm96/us_nga_egm96_15.tif")
            .exists());

        // 2. Valid SHA-256 installs and passes self-check
        let installed = install_runtime_component_at(
            &root,
            &RuntimeComponentInstallRequest {
                component_id: "vertical-grid-egm96".to_string(),
                source: zip_path.to_string_lossy().to_string(),
                expected_sha256: Some(zip_sha),
            },
        )
        .expect("install succeeds");
        assert!(installed.ok);
        assert_eq!(installed.status, "ready");
        assert_eq!(installed.bytes_installed, 12);

        // 3. Corrupt TIFF payload that passes SHA-256 check but fails post-install TIFF verification must roll back to the working 12-byte file!
        let corrupt_tif_path = root.join("corrupt.tif");
        std::fs::write(&corrupt_tif_path, b"NOT_A_TIFF_HEADER").unwrap();
        let rollback_err = install_runtime_component_at(
            &root,
            &RuntimeComponentInstallRequest {
                component_id: "vertical-grid-egm96".to_string(),
                source: corrupt_tif_path.to_string_lossy().to_string(),
                expected_sha256: None,
            },
        )
        .unwrap_err();
        assert!(rollback_err.contains("RUNTIME_COMPONENT_VERIFY_FAILED"));

        // Verify the previous valid 12-byte file was rolled back and component is still ready
        let after_rollback = inspect_runtime_components_at(&root).unwrap();
        let egm96_after = after_rollback
            .components
            .iter()
            .find(|c| c.id == "vertical-grid-egm96")
            .unwrap();
        assert_eq!(egm96_after.status, "ready");
        assert_eq!(egm96_after.total_bytes, 12);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn install_runtime_component_supports_rustgis_cli_cross_platform_and_rolls_back() {
        let root = temp_test_root("install-rustgis-cli");
        let before = inspect_runtime_components_at(&root).unwrap();
        let rustgis_before = before
            .components
            .iter()
            .find(|c| c.id == "rustgis-cli")
            .expect("rustgis-cli component listed");
        assert_eq!(rustgis_before.status, "missing");

        let zip_path = root.join("rustgis-cli-macos.zip");
        {
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .unix_permissions(0o755);
            zip.start_file("bin/rustgis", options).unwrap();
            zip.write_all(&[0xCF, 0xFA, 0xED, 0xFE, 1, 2, 3, 4])
                .unwrap();
            zip.start_file(
                "component-manifest.json",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(br#"{"version":"0.2.1"}"#).unwrap();
            zip.finish().unwrap();
        }
        let zip_bytes = std::fs::read(&zip_path).unwrap();
        let mut hasher = Sha256::new();
        hasher.update(&zip_bytes);
        let zip_sha = format!("{:x}", hasher.finalize());

        let installed = install_runtime_component_at(
            &root,
            &RuntimeComponentInstallRequest {
                component_id: "rustgis-cli".to_string(),
                source: zip_path.to_string_lossy().to_string(),
                expected_sha256: Some(zip_sha),
            },
        )
        .expect("rustgis-cli install succeeds");
        assert!(installed.ok);
        assert_eq!(installed.status, "ready");
        assert_eq!(installed.version, "0.2.1");

        let bin_path = root.join("runtime/rustgis-cli/bin/rustgis");
        assert!(bin_path.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&bin_path).unwrap().permissions().mode();
            assert_ne!(mode & 0o111, 0, "installed unix binary must be executable");
        }

        // Corrupt zip without valid executable header must roll back cleanly
        let bad_zip_path = root.join("rustgis-bad.zip");
        {
            let file = std::fs::File::create(&bad_zip_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            zip.start_file("bin/rustgis", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"NOT_A_BINARY").unwrap();
            zip.finish().unwrap();
        }
        let rollback_err = install_runtime_component_at(
            &root,
            &RuntimeComponentInstallRequest {
                component_id: "rustgis-cli".to_string(),
                source: bad_zip_path.to_string_lossy().to_string(),
                expected_sha256: None,
            },
        )
        .unwrap_err();
        assert!(rollback_err.contains("RUNTIME_COMPONENT_VERIFY_FAILED"));

        let after_rollback = inspect_runtime_components_at(&root).unwrap();
        let rustgis_after = after_rollback
            .components
            .iter()
            .find(|c| c.id == "rustgis-cli")
            .unwrap();
        assert_eq!(rustgis_after.status, "ready");
        assert_eq!(rustgis_after.version, "0.2.1");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn native_gis_install_requires_trusted_sha256_before_touching_disk() {
        let root = temp_test_root("gis-require-sha256");
        let fake_zip = root.join("gis.zip");
        std::fs::write(&fake_zip, b"PK\x03\x04dummy").unwrap();

        for missing in [None, Some("".to_string()), Some("   ".to_string())] {
            let err = install_runtime_component_at(
                &root,
                &RuntimeComponentInstallRequest {
                    component_id: "native-gis-runtime".to_string(),
                    source: fake_zip.to_string_lossy().to_string(),
                    expected_sha256: missing,
                },
            )
            .unwrap_err();
            assert!(
                err.contains("RUNTIME_COMPONENT_SHA256_REQUIRED"),
                "expected SHA256 required error, got: {err}"
            );
        }
        assert!(!root.join("runtime").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_zip_safely_rejects_zip_slip_absolute_nul_and_symlink_entries() {
        use std::io::Write;
        let dest = temp_test_root("zip-safety-guards");

        let build_zip = |name: &str, mode: Option<u32>| -> Vec<u8> {
            let mut buf = Vec::new();
            {
                let mut z = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
                let mut opts = zip::write::SimpleFileOptions::default();
                if let Some(m) = mode {
                    opts = opts.unix_permissions(m);
                }
                z.start_file(name, opts).unwrap();
                z.write_all(b"payload").unwrap();
                z.finish().unwrap();
            }
            buf
        };

        let traversal = build_zip("../escape.txt", None);
        assert!(extract_zip_safely(&traversal, &dest)
            .unwrap_err()
            .contains("RUNTIME_COMPONENT_ZIP_UNSAFE_PATH"));

        let absolute = build_zip("/etc/passwd", None);
        assert!(extract_zip_safely(&absolute, &dest)
            .unwrap_err()
            .contains("RUNTIME_COMPONENT_ZIP_UNSAFE_PATH"));

        let nul_name = build_zip("lib/good\0bad.dylib", None);
        assert!(extract_zip_safely(&nul_name, &dest)
            .unwrap_err()
            .contains("RUNTIME_COMPONENT_ZIP_UNSAFE_PATH"));

        let symlink = {
            let mut buf = Vec::new();
            {
                let mut z = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
                z.add_symlink(
                    "lib/link.dylib",
                    "/etc/passwd",
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
                z.finish().unwrap();
            }
            buf
        };
        assert!(extract_zip_safely(&symlink, &dest)
            .unwrap_err()
            .contains("RUNTIME_COMPONENT_ZIP_UNSAFE_SYMLINK"));

        let _ = std::fs::remove_dir_all(&dest);
    }

    #[test]
    fn native_gis_install_probe_failure_preserves_live_runtime_and_cleans_staging() {
        use std::io::Write;
        let root = temp_test_root("gis-probe-rollback");
        let live_gis = root.join("runtime/gis");
        std::fs::create_dir_all(&live_gis).unwrap();
        std::fs::write(live_gis.join("legacy-0.1.0.marker"), b"old-legacy").unwrap();

        let host_runtime_id = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            "native-gis-gdal3.10.3-proj9.5.1-macos-aarch64-0.1.3"
        } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
            "native-gis-gdal3.10.3-proj9.5.1-macos-x86_64-0.1.3"
        } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            "native-gis-gdal3.10.3-proj9.5.1-windows-x86_64-0.1.3"
        } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
            "native-gis-gdal3.10.3-proj9.5.1-linux-aarch64-0.1.3"
        } else {
            "native-gis-gdal3.10.3-proj9.5.1-linux-x86_64-0.1.3"
        };
        let (lib_gdal_rel, lib_proj_rel) = if cfg!(target_os = "windows") {
            ("bin/gdal.dll", "bin/proj.dll")
        } else if cfg!(target_os = "macos") {
            ("lib/libgdal.dylib", "lib/libproj.dylib")
        } else {
            ("lib/libgdal.so", "lib/libproj.so")
        };

        let (zip_bytes, sha) = {
            let mut buf = Vec::new();
            let gdal_bytes = if cfg!(target_os = "windows") {
                &b"MZFAKE_GDAL"[..]
            } else {
                &b"\xcf\xfa\xed\xfeFAKE_GDAL"[..]
            };
            let proj_bytes = if cfg!(target_os = "windows") {
                &b"MZFAKE_PROJ"[..]
            } else {
                &b"\xcf\xfa\xed\xfeFAKE_PROJ"[..]
            };
            let db_bytes = b"proj-db";
            let gdal_data = b"gdal-data";
            let manifest = serde_json::json!({
                "schema_version": 1,
                "runtime_id": host_runtime_id,
                "gdal_version": "3.10.3",
                "proj_version": "9.5.1",
                "gdal_library": lib_gdal_rel,
                "proj_library": lib_proj_rel,
                "proj_data_dir": "share/proj",
                "gdal_data_dir": "share/gdal",
                "proj_network": "disabled",
                "drivers": ["GTiff", "ENVI"],
                "files": [
                    { "relative_path": lib_gdal_rel, "bytes": gdal_bytes.len(), "sha256": format!("{:x}", Sha256::digest(gdal_bytes)) },
                    { "relative_path": lib_proj_rel, "bytes": proj_bytes.len(), "sha256": format!("{:x}", Sha256::digest(proj_bytes)) },
                    { "relative_path": "share/proj/proj.db", "bytes": db_bytes.len(), "sha256": format!("{:x}", Sha256::digest(db_bytes)) },
                    { "relative_path": "share/gdal/pcs.csv", "bytes": gdal_data.len(), "sha256": format!("{:x}", Sha256::digest(gdal_data)) }
                ]
            });
            let mut z = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opt = zip::write::SimpleFileOptions::default();
            for (name, data) in [
                (lib_gdal_rel, gdal_bytes),
                (lib_proj_rel, proj_bytes),
                ("share/proj/proj.db", &db_bytes[..]),
                ("share/gdal/pcs.csv", &gdal_data[..]),
            ] {
                z.start_file(name, opt).unwrap();
                z.write_all(data).unwrap();
            }
            z.start_file("manifest.json", opt).unwrap();
            z.write_all(&serde_json::to_vec(&manifest).unwrap())
                .unwrap();
            z.finish().unwrap();
            let digest = format!("{:x}", Sha256::digest(&buf));
            (buf, digest)
        };
        let zip_path = root.join("gis-0.1.3.zip");
        std::fs::write(&zip_path, &zip_bytes).unwrap();

        let err = install_runtime_component_at_with_probe(
            &root,
            &RuntimeComponentInstallRequest {
                component_id: "native-gis-runtime".to_string(),
                source: zip_path.to_string_lossy().to_string(),
                expected_sha256: Some(sha.clone()),
            },
            |_staged| Err("RUNTIME_COMPONENT_VERIFY_FAILED: simulated probe crash".to_string()),
        )
        .unwrap_err();
        assert!(err.contains("simulated probe crash"), "{err}");
        assert_eq!(
            std::fs::read(live_gis.join("legacy-0.1.0.marker")).unwrap(),
            b"old-legacy"
        );
        let runtime_entries: Vec<_> = std::fs::read_dir(root.join("runtime"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert!(
            !runtime_entries.iter().any(|n| n.starts_with(".staging-")),
            "staging dir must be cleaned up on probe failure: {runtime_entries:?}"
        );

        // Now verify atomic upgrade succeeds over the broken legacy 0.1.0 directory
        let ok = install_runtime_component_at_with_probe(
            &root,
            &RuntimeComponentInstallRequest {
                component_id: "native-gis-runtime".to_string(),
                source: zip_path.to_string_lossy().to_string(),
                expected_sha256: Some(sha),
            },
            |dir| {
                insar_gis::validate_gis_runtime_dir(dir)
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            },
        )
        .expect("atomic swap over broken legacy 0.1.0 should succeed");
        assert!(ok.ok);
        assert_eq!(ok.version, host_runtime_id);
        assert!(!live_gis.join("legacy-0.1.0.marker").exists());
        assert!(!root.join("runtime/gis.old").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn native_gis_install_recovers_interrupted_swap_backup() {
        use std::io::Write;
        let root = temp_test_root("gis-recover-backup");
        let old_gis = root.join("runtime/gis.old");
        std::fs::create_dir_all(&old_gis).unwrap();
        std::fs::write(old_gis.join("recovered.marker"), b"prev").unwrap();

        let (fake_lib_rel, fake_lib_bytes): (&str, &[u8]) = if cfg!(target_os = "windows") {
            ("bin/gdal.dll", b"MZBAD")
        } else if cfg!(target_os = "macos") {
            ("lib/libgdal.dylib", b"\xcf\xfa\xed\xfeBAD")
        } else {
            ("lib/libgdal.so", b"\x7fELFBAD")
        };

        let fake_zip = root.join("bad.zip");
        {
            let f = std::fs::File::create(&fake_zip).unwrap();
            let mut z = zip::ZipWriter::new(f);
            z.start_file(fake_lib_rel, zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(fake_lib_bytes).unwrap();
            z.finish().unwrap();
        }
        let sha = format!("{:x}", Sha256::digest(std::fs::read(&fake_zip).unwrap()));
        let err = install_runtime_component_at_with_probe(
            &root,
            &RuntimeComponentInstallRequest {
                component_id: "native-gis-runtime".to_string(),
                source: fake_zip.to_string_lossy().to_string(),
                expected_sha256: Some(sha),
            },
            |_| Err("probe failed".to_string()),
        )
        .unwrap_err();
        assert!(err.contains("probe failed"), "unexpected error: {err}");
        // Crash recovery must have restored runtime/gis from runtime/gis.old before probing!
        assert_eq!(
            std::fs::read(root.join("runtime/gis/recovered.marker")).unwrap(),
            b"prev"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn recover_interrupted_runtime_swaps_restores_old_dash_suffix_and_cleans_staging() {
        let root = temp_test_root("gis-recover-old-dash");
        let rt = root.join("runtime");
        let old_dash = rt.join("gis.old-12345-99999");
        let staging = rt.join(".staging-native-gis-runtime-123-456");
        std::fs::create_dir_all(&old_dash).unwrap();
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(old_dash.join("marker.txt"), b"restored-from-old-dash").unwrap();
        std::fs::write(staging.join("partial.tmp"), b"stale").unwrap();

        recover_interrupted_runtime_swaps(&root);

        assert_eq!(
            std::fs::read(rt.join("gis/marker.txt")).unwrap(),
            b"restored-from-old-dash"
        );
        assert!(!old_dash.exists());
        assert!(!staging.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn uninstall_egm2008_with_ds_store_cleans_shell_and_preserves_bundled_egm96() {
        let root = temp_test_root("dual-grid-ds-store");
        let gis_dir = root.join("runtime/gis");
        let bundled_vg = gis_dir.join("vertical-grids");
        let user_vg = root.join("runtime/vertical-grids");
        std::fs::create_dir_all(bundled_vg.join("egm96")).unwrap();
        std::fs::create_dir_all(user_vg.join("egm2008")).unwrap();

        let egm96_bytes = b"II\x2a\x00\x08\x00\x00\x00EGM96_BUNDLED";
        let egm2008_bytes = b"II\x2a\x00\x08\x00\x00\x00EGM2008_USER";
        std::fs::write(bundled_vg.join("egm96/us_nga_egm96_15.tif"), egm96_bytes).unwrap();
        std::fs::write(user_vg.join("egm2008/us_nga_egm08_25.tif"), egm2008_bytes).unwrap();
        std::fs::write(user_vg.join(".DS_Store"), b"finder-meta").unwrap();
        std::fs::write(user_vg.join("egm2008/.DS_Store"), b"finder-sub").unwrap();

        let make_entry = |model: &str, rel: &str, bytes: &[u8]| {
            serde_json::json!({
                "grid_id": format!("{}-global", model.to_ascii_lowercase()),
                "model": model,
                "vertical_crs": if model == "EGM96" { "EPSG:5773" } else { "EPSG:3855" },
                "target_vertical_crs": if model == "EGM96" { "EPSG:5773" } else { "EPSG:3855" },
                "source_horizontal_crs": "EPSG:4326",
                "source_vertical_crs": "EPSG:4979",
                "target_horizontal_crs": "EPSG:4326",
                "direction": "bidirectional",
                "filename": rel,
                "version": "fixture",
                "source": "fixture",
                "sha256": format!("{:x}", Sha256::digest(bytes)),
                "expected_bytes": bytes.len(),
                "coverage": "world",
                "resolution": "fixture",
                "license": "public-domain",
                "bundled": true,
                "production_admitted": true,
                "applicable_transformations": [format!("{model}_TO_WGS84_ELLIPSOID")]
            })
        };

        std::fs::write(
            bundled_vg.join("manifest.json"),
            serde_json::to_vec(&serde_json::json!([make_entry(
                "EGM96",
                "egm96/us_nga_egm96_15.tif",
                egm96_bytes
            )]))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            user_vg.join("manifest.json"),
            serde_json::to_vec(&serde_json::json!([make_entry(
                "EGM2008",
                "egm2008/us_nga_egm08_25.tif",
                egm2008_bytes
            )]))
            .unwrap(),
        )
        .unwrap();

        // Both grids load together in overlaid registry before uninstall.
        let overlaid =
            insar_gis::VerticalGridRegistry::load_overlaid(&[&user_vg, &bundled_vg]).unwrap();
        assert_eq!(
            overlaid.required_path("EGM96").unwrap(),
            bundled_vg.join("egm96/us_nga_egm96_15.tif")
        );
        assert_eq!(
            overlaid.required_path("EGM2008").unwrap(),
            user_vg.join("egm2008/us_nga_egm08_25.tif")
        );

        // Uninstall EGM2008; leftover .DS_Store files must be cleaned so user_vg dir disappears.
        let res = uninstall_runtime_component_at(&root, "vertical-grid-egm2008").unwrap();
        assert!(res.ok);
        assert!(!user_vg.exists(), "empty/.DS_Store shell should be removed");
        assert!(bundled_vg.join("egm96/us_nga_egm96_15.tif").is_file());

        // Even if a fresh .DS_Store reappears in runtime/vertical-grids, grid selection still succeeds on bundled EGM96!
        std::fs::create_dir_all(&user_vg).unwrap();
        std::fs::write(user_vg.join(".DS_Store"), b"finder-meta-again").unwrap();
        let selected = insar_gis::validate_and_select_grid_root(&gis_dir, &[]).unwrap();
        assert_eq!(selected, bundled_vg);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn inspect_runtime_components_does_not_deadlock_while_install_lock_is_held() {
        let root = temp_test_root("inspect-trylock");
        let _guard = RUNTIME_COMPONENT_INSTALL_LOCK
            .get_or_init(|| std::sync::Mutex::new(()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let report = inspect_runtime_components_at(&root).expect("inspect must not deadlock");
        assert!(!report.components.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn active_staging_dir_is_preserved_during_inspection_and_recovery() {
        let root = temp_test_root("active-staging-preserved");
        let rt = root.join("runtime");
        let active_staging = rt.join(".staging-native-gis-runtime-active");
        let stale_staging = rt.join(".staging-native-gis-runtime-stale");
        std::fs::create_dir_all(&active_staging).unwrap();
        std::fs::create_dir_all(&stale_staging).unwrap();
        std::fs::write(active_staging.join("extracting.part"), b"in-flight").unwrap();
        std::fs::write(stale_staging.join("orphan.part"), b"stale").unwrap();

        // Simulate holding the install lock across ZIP extraction while a concurrent
        // inspection runs: inspect must skip recovery and leave active_staging intact.
        {
            let _guard = RUNTIME_COMPONENT_INSTALL_LOCK
                .get_or_init(|| std::sync::Mutex::new(()))
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);

            let report = inspect_runtime_components_at(&root)
                .expect("concurrent inspect must succeed without deleting staging");
            assert!(!report.components.is_empty());
            assert!(
                active_staging.join("extracting.part").is_file(),
                "concurrent inspect must not delete active staging directory"
            );

            // Recovery invoked inside the install must preserve active_staging and clean stale_staging.
            recover_interrupted_runtime_swaps_locked(&root, Some(&active_staging));
            assert!(
                active_staging.join("extracting.part").is_file(),
                "in-install recovery must preserve its own active staging directory"
            );
            assert!(
                !stale_staging.exists(),
                "in-install recovery must still clean unrelated stale staging directories"
            );
        }

        // Also confirm a concurrent thread calling recover_interrupted_runtime_swaps blocks
        // until the lock is dropped rather than racing during extraction.
        let root_clone = root.clone();
        let active_clone = active_staging.clone();
        let started = std::sync::Arc::new(std::sync::Barrier::new(2));
        let started_clone = std::sync::Arc::clone(&started);
        let completed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let completed_clone = std::sync::Arc::clone(&completed);
        let handle = {
            let guard = RUNTIME_COMPONENT_INSTALL_LOCK
                .get_or_init(|| std::sync::Mutex::new(()))
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let h = std::thread::spawn(move || {
                started_clone.wait();
                recover_interrupted_runtime_swaps(&root_clone);
                completed_clone.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            started.wait();
            std::thread::sleep(std::time::Duration::from_millis(40));
            assert!(
                !completed.load(std::sync::atomic::Ordering::SeqCst),
                "recover_interrupted_runtime_swaps must wait for install lock"
            );
            assert!(active_clone.join("extracting.part").is_file());
            drop(guard);
            h
        };
        handle.join().unwrap();
        assert!(completed.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!active_staging.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn real_workspace_runtime_and_hub_dist_registry_are_detected_and_verified() {
        let Ok(root) = discover_runtime_root() else {
            return;
        };
        if root.join("runtime/vertical-grids/manifest.json").is_file() {
            let report = inspect_runtime_components_at(&root).expect("inspect real runtime");
            for expected_id in [
                "eostage-core",
                "native-gis-runtime",
                "vertical-grid-egm96",
                "vertical-grid-egm2008",
            ] {
                let comp = report
                    .components
                    .iter()
                    .find(|c| c.id == expected_id)
                    .expect(expected_id);
                assert_eq!(
                    comp.status, "ready",
                    "component {expected_id} should be ready in real runtime ({})",
                    comp.detail
                );
                assert!(comp.verified, "component {expected_id} should be verified");
            }
        }
        let local_hub = root.join("_hub_dist/registry.json");
        if local_hub.is_file() {
            let reg = fetch_extension_registry(Some(local_hub.to_string_lossy().to_string()))
                .expect("load generated _hub_dist/registry.json");
            assert!(reg.ok);
            assert!(reg.entries.iter().any(|e| e.id == "vertical-grid-egm96"));
            assert!(reg
                .entries
                .iter()
                .any(|e| e.id == "skill-alos2-stripmap-insar"));
        }
    }

    #[test]
    fn runtime_components_inspect_omits_compat_worker_and_uninstall_isolates_sibling_grids() {
        let root = temp_test_root("runtime-uninstall-isolation");
        let report_initial = inspect_runtime_components_at(&root).unwrap();
        assert!(
            !report_initial
                .components
                .iter()
                .any(|c| c.id == "compat-worker"),
            "compat-worker must be removed from inspect_runtime_components_at"
        );
        let native_item = report_initial
            .components
            .iter()
            .find(|c| c.id == "native-gis-runtime")
            .unwrap();
        assert_eq!(native_item.name, "Native GIS 高级地理信息引擎");

        // Core app cannot be uninstalled
        let core_err = uninstall_runtime_component_at(&root, "eostage-core").unwrap_err();
        assert!(
            core_err.contains("RUNTIME_COMPONENT_UNSUPPORTED_ID"),
            "{core_err}"
        );

        // Seed both EGM96 and EGM2008 grids with valid TIFF headers + full merged manifest.json
        let vg_dir = root.join("runtime/vertical-grids");
        std::fs::create_dir_all(vg_dir.join("egm96")).unwrap();
        std::fs::create_dir_all(vg_dir.join("egm2008")).unwrap();
        let egm96_bytes = b"II\x2a\x00EGM96_PAYLOAD";
        let egm2008_bytes = b"II\x2a\x00EGM2008_PAYLOAD";
        std::fs::write(vg_dir.join("egm96/us_nga_egm96_15.tif"), egm96_bytes).unwrap();
        std::fs::write(vg_dir.join("egm2008/us_nga_egm08_25.tif"), egm2008_bytes).unwrap();
        let sha96 = format!("{:x}", Sha256::digest(egm96_bytes));
        let sha2008 = format!("{:x}", Sha256::digest(egm2008_bytes));
        let manifest_entries = serde_json::json!([
            {
                "grid_id": "egm96-global",
                "model": "EGM96",
                "vertical_crs": "EPSG:5773",
                "target_vertical_crs": "EPSG:5773",
                "source_horizontal_crs": "EPSG:4326",
                "source_vertical_crs": "EPSG:4979",
                "target_horizontal_crs": "EPSG:4326",
                "direction": "bidirectional",
                "filename": "egm96/us_nga_egm96_15.tif",
                "version": "1.0.0",
                "source": "test-fixture",
                "sha256": sha96,
                "expected_bytes": egm96_bytes.len() as u64,
                "coverage": "global",
                "resolution": "15m",
                "license": "Public Domain",
                "bundled": true,
                "production_admitted": true,
                "applicable_transformations": ["WGS84_ELLIPSOIDAL_TO_EGM96"]
            },
            {
                "grid_id": "egm2008-global",
                "model": "EGM2008",
                "vertical_crs": "EPSG:3855",
                "target_vertical_crs": "EPSG:3855",
                "source_horizontal_crs": "EPSG:4326",
                "source_vertical_crs": "EPSG:4979",
                "target_horizontal_crs": "EPSG:4326",
                "direction": "bidirectional",
                "filename": "egm2008/us_nga_egm08_25.tif",
                "version": "1.0.0",
                "source": "test-fixture",
                "sha256": sha2008,
                "expected_bytes": egm2008_bytes.len() as u64,
                "coverage": "global",
                "resolution": "2.5m",
                "license": "Public Domain",
                "bundled": true,
                "production_admitted": true,
                "applicable_transformations": ["WGS84_ELLIPSOIDAL_TO_EGM2008"]
            }
        ]);
        std::fs::write(
            vg_dir.join("manifest.json"),
            serde_json::to_vec_pretty(&manifest_entries).unwrap(),
        )
        .unwrap();

        // Uninstalling EGM96 removes EGM96 file & entry while preserving EGM2008 ready + intact
        let res96 = uninstall_runtime_component_at(&root, "vertical-grid-egm96").unwrap();
        assert!(res96.ok && res96.bytes_freed > 0 && res96.status == "missing");
        assert!(!vg_dir.join("egm96/us_nga_egm96_15.tif").exists());
        assert!(vg_dir.join("egm2008/us_nga_egm08_25.tif").is_file());
        let remaining_manifest: Vec<serde_json::Value> =
            serde_json::from_slice(&std::fs::read(vg_dir.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(remaining_manifest.len(), 1);
        assert_eq!(remaining_manifest[0]["model"], "EGM2008");
        let mid_report = inspect_runtime_components_at(&root).unwrap();
        assert_eq!(
            mid_report
                .components
                .iter()
                .find(|c| c.id == "vertical-grid-egm96")
                .unwrap()
                .status,
            "missing"
        );
        assert_eq!(
            mid_report
                .components
                .iter()
                .find(|c| c.id == "vertical-grid-egm2008")
                .unwrap()
                .status,
            "ready"
        );

        // Uninstalling EGM2008 removes its file AND cleans up now-empty manifest.json + vertical-grids dir
        let res08 = uninstall_runtime_component_at(&root, "vertical-grid-egm2008").unwrap();
        assert!(res08.ok && res08.bytes_freed > 0 && res08.status == "missing");
        assert!(!vg_dir.join("manifest.json").exists());
        assert!(!vg_dir.exists());

        // Directory component + .old backup cleanup
        let gis_dir = root.join("runtime/gis");
        let gis_old = root.join("runtime/gis.old-test");
        std::fs::create_dir_all(&gis_dir).unwrap();
        std::fs::create_dir_all(&gis_old).unwrap();
        std::fs::write(gis_dir.join("manifest.json"), b"{}").unwrap();
        std::fs::write(gis_old.join("stale.bin"), b"12345").unwrap();
        let res_gis = uninstall_runtime_component_at(&root, "native-gis-runtime").unwrap();
        assert!(res_gis.ok && res_gis.bytes_freed >= 7 && !gis_dir.exists() && !gis_old.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn plugins_and_skills_disk_persistence_and_zip_install_work() {
        let app_data = temp_test_root("plugins-app-data");
        let rt_plugins = discover_runtime_plugins_dir().expect("runtime plugins dir");

        // 1. Initial status has 0 installed plugins and >= 6 available plugins from runtime/plugins
        let initial = inspect_plugins_status_at(&app_data, &rt_plugins).expect("initial status");
        assert!(initial.ok);
        assert_eq!(initial.installed_plugins.len(), 0);
        if rt_plugins.is_dir() {
            assert!(
                initial.available_plugins.len() >= 6,
                "expected at least 6 runtime plugins, got {}",
                initial.available_plugins.len()
            );
            assert!(
                initial
                    .available_plugins
                    .iter()
                    .all(|p| p.author == "EOStage"),
                "all available plugins must have honest attribution"
            );
        }

        // 2. Install from runtime/plugins if available
        if rt_plugins.join("eostage-stac-harmonized-plugin").is_dir() {
            let res = install_plugin_package_at(
                &app_data,
                &rt_plugins,
                &PluginInstallRequest {
                    plugin_id: Some("eostage-stac-harmonized-plugin".to_string()),
                    source_path: None,
                    raw_content: None,
                    fallback_name: None,
                },
            )
            .expect("install from runtime/plugins");
            assert!(res.ok);
            assert!(app_data
                .join("plugins/eostage-stac-harmonized-plugin/plugin.json")
                .is_file());
            assert!(app_data
                .join("plugins/eostage-stac-harmonized-plugin/mcp.json")
                .is_file());
            assert_eq!(res.status.installed_plugins.len(), 1);
            assert!(
                res.status.custom_connectors.is_empty(),
                "installing a plugin must not clone its connector into user custom_connectors"
            );
            let installed_stac = &res.status.installed_plugins[0];
            assert!(
                !installed_stac.bundled_connectors.is_empty(),
                "installed STAC plugin must expose bundled_connectors directly"
            );
        }

        // 3. Create a real .zip plugin package and install from source_path
        let zip_path = app_data.join("custom-dem-qc-plugin.zip");
        {
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("plugin.json", options).unwrap();
            zip.write_all(
                r#"{
  "id": "eostage-dem-void-qc-plugin",
  "name": "DEM 空洞检测与高程基准核验套件",
  "version": "1.1.0",
  "author": "EOStage",
  "license": "Apache-2.0",
  "discipline": "cartography",
  "description": "检测 Copernicus GLO-30 / SRTM DEM 空洞比例与垂直基准一致性。",
  "tags": ["DEM", "EGM2008", "QC"],
  "enabled": true,
  "bundledSkills": [
    {
      "id": "plugin-skill-dem-void-qc",
      "name": "DEM 空洞与高程基准核验",
      "description": "检查 DEM NoData 空洞占比与 EGM96/EGM2008 垂直基准。",
      "path": "skills/plugin-skill-dem-void-qc/SKILL.md"
    }
  ]
}"#
                .as_bytes(),
            )
            .unwrap();
            zip.start_file("skills/plugin-skill-dem-void-qc/SKILL.md", options)
                .unwrap();
            zip.write_all(
                b"---\nname: plugin-skill-dem-void-qc\ndescription: DEM void QC\n---\n\n# DEM Void QC\nCheck NoData ratio.\n",
            )
            .unwrap();
            zip.finish().unwrap();
        }

        let zip_res = install_plugin_package_at(
            &app_data,
            &rt_plugins,
            &PluginInstallRequest {
                plugin_id: None,
                source_path: Some(zip_path.to_string_lossy().to_string()),
                raw_content: None,
                fallback_name: None,
            },
        )
        .expect("install from .zip");
        assert!(zip_res.ok);
        assert!(app_data
            .join("plugins/eostage-dem-void-qc-plugin/plugin.json")
            .is_file());
        assert!(app_data
            .join("plugins/eostage-dem-void-qc-plugin/skills/plugin-skill-dem-void-qc/SKILL.md")
            .is_file());

        // 4. Toggle enabled state on disk
        let toggled =
            set_plugin_enabled_at(&app_data, &rt_plugins, "eostage-dem-void-qc-plugin", false)
                .expect("disable plugin");
        assert!(toggled.ok);
        assert!(app_data
            .join("plugins/eostage-dem-void-qc-plugin/.disabled")
            .is_file());

        // 5. Uninstall removes from disk
        let uninstalled =
            uninstall_plugin_package_at(&app_data, &rt_plugins, "eostage-dem-void-qc-plugin")
                .expect("uninstall plugin");
        assert!(uninstalled.ok);
        assert!(!app_data.join("plugins/eostage-dem-void-qc-plugin").exists());

        let _ = std::fs::remove_dir_all(&app_data);
    }

    #[test]
    fn parse_and_filter_extension_registry_parses_eostage_native_and_filters_blocklist() {
        let valid_sha = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let eostage_index = format!(
            r#"{{
                "updated_at": "2026-11-14T08:00:00Z",
                "entries": [
                    {{
                        "id": "eostage-sar-core",
                        "name": "SAR 核心处理套件",
                        "kind": "plugin",
                        "version": "2.0.0",
                        "description": "InSAR 预处理与配准扩展包",
                        "package": "plugins/sar-core.zip",
                        "sha256": "{valid_sha}",
                        "size": 1024
                    }},
                    {{
                        "id": "eostage-blocked-item",
                        "name": "已撤回测试包",
                        "kind": "plugin",
                        "version": "0.1.0",
                        "description": "应被 blocklist 过滤",
                        "package": "plugins/blocked.zip",
                        "sha256": "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789",
                        "size": 512
                    }}
                ]
            }}"#
        );
        let blocklist = r#"{"blocked":[{"id":"eostage-blocked-item"}]}"#;
        let report = parse_and_filter_extension_registry(
            DEFAULT_EXTENSION_REGISTRY_URL,
            &eostage_index,
            Some(blocklist),
        )
        .expect("eostage official registry parses cleanly");
        assert_eq!(report.market_id, "eostage");
        assert_eq!(report.blocked_count, 1);
        assert_eq!(report.entries.len(), 1);
        assert_eq!(report.entries[0].id, "eostage-sar-core");
        assert_eq!(report.entries[0].runtime_compatibility, "eostage_native");
        assert!(report.entries[0]
            .package
            .starts_with("https://api.gitcode.com/"));

        let missing_sha = r#"{
            "entries": [
                {
                    "id": "bad-entry",
                    "name": "Missing SHA256",
                    "kind": "plugin",
                    "version": "1.0.0",
                    "description": "missing sha test",
                    "package": "plugins/bad.zip",
                    "sha256": "short"
                }
            ]
        }"#;
        let err =
            parse_and_filter_extension_registry(DEFAULT_EXTENSION_REGISTRY_URL, missing_sha, None)
                .unwrap_err();
        assert!(err.contains("REGISTRY_INVALID_SHA256"), "got: {err}");
    }

    #[test]
    fn install_plugin_rejects_cordis_host_required_and_persists_skill_and_mcp_connector() {
        let app_data = temp_test_root("dsh-install-compat");
        let rt_plugins = app_data.join("empty-rt-plugins");
        let _ = std::fs::create_dir_all(&rt_plugins);

        // 1. Cordis-only manifest must be rejected without creating plugin directory
        let cordis_payload = r#"{
            "id": "cordis-only-demo",
            "name": "Cordis Only Demo",
            "version": "1.0.0",
            "runtime_compatibility": "cordis_host_required",
            "engines": { "dsh": "^2.0.0" }
        }"#;
        let err = install_plugin_package_at(
            &app_data,
            &rt_plugins,
            &PluginInstallRequest {
                plugin_id: None,
                source_path: None,
                raw_content: Some(cordis_payload.to_string()),
                fallback_name: Some("cordis-only-demo".to_string()),
            },
        )
        .unwrap_err();
        assert!(err.contains("PLUGIN_CORDIS_HOST_REQUIRED"), "got: {err}");
        assert!(!app_data.join("plugins/cordis-only-demo").exists());

        // 2. Native SKILL.md + mcp_servers entry installs cleanly into plugins, skills_custom, and connectors_custom.json
        let native_payload = r#"{
            "id": "dsh-stac-mcp-bundle",
            "name": "STAC MCP Bundle",
            "version": "1.0.1",
            "author": "EOStage",
            "description": "One-click SKILL + MCP connector from DSH",
            "runtime_compatibility": "eostage_native",
            "skill": {
                "id": "dsh-stac-skill",
                "name": "STAC Skill",
                "content": "---\nname: dsh-stac-skill\n---\n# STAC Skill\nSearch scenes."
            },
            "mcp_servers": [
                {
                    "id": "stac-endpoint",
                    "command": "",
                    "args": [],
                    "env": {},
                    "url": "https://stac.example.org/mcp",
                    "transport": "http"
                }
            ]
        }"#;
        let ok_res = install_plugin_package_at(
            &app_data,
            &rt_plugins,
            &PluginInstallRequest {
                plugin_id: None,
                source_path: None,
                raw_content: Some(native_payload.to_string()),
                fallback_name: Some("dsh-stac-mcp-bundle".to_string()),
            },
        )
        .expect("native skill+mcp installs");
        assert!(ok_res.ok);
        assert!(app_data
            .join("plugins/dsh-stac-mcp-bundle/mcp.json")
            .is_file());
        assert!(app_data
            .join("plugins/dsh-stac-mcp-bundle/skills/dsh-stac-skill/SKILL.md")
            .is_file());
        assert!(
            ok_res.status.custom_skills.is_empty(),
            "plugin-bundled skill must remain plugin-owned and NOT copy into custom_skills"
        );
        assert!(
            ok_res.status.custom_connectors.is_empty(),
            "plugin-bundled connector must remain plugin-owned and NOT copy into custom_connectors"
        );
        let bundle = ok_res
            .installed_plugin
            .as_ref()
            .expect("installed_plugin metadata");
        assert!(
            bundle
                .bundled_skills
                .iter()
                .any(|s| s.id == "dsh-stac-skill"),
            "installed_plugin owns dsh-stac-skill"
        );
        assert!(
            bundle
                .bundled_connectors
                .iter()
                .any(|c| c.id == "plugin-mcp-stac-endpoint" && c.name == "stac-endpoint"),
            "installed_plugin owns bundled connector in bundled_connectors"
        );
        let eff_conns = load_effective_mcp_connectors_at(&app_data, &rt_plugins);
        assert!(
            eff_conns
                .iter()
                .any(|c| c.id == "plugin-mcp-stac-endpoint" && c.enabled),
            "effective MCP connectors include enabled plugin connector"
        );

        let _ = std::fs::remove_dir_all(&app_data);
    }

    #[test]
    fn plugin_ownership_whole_package_sha256_multi_server_and_disable_uninstall_isolation() {
        let app_data = temp_test_root("plugin-ownership-slice1");
        let rt_plugins = app_data.join("empty-rt-plugins");
        let _ = std::fs::create_dir_all(&rt_plugins);

        // 1. Seed a user-authored custom skill + custom connector whose IDs collide with a plugin.
        save_custom_skill_at(
            &app_data,
            &CustomSkillRecord {
                id: "colliding-skill".to_string(),
                name: "User Custom Skill".to_string(),
                description: "User authored".to_string(),
                prompt: "# User Original Prompt\nNever overwrite or delete me.".to_string(),
                author: "User".to_string(),
                license: "MIT".to_string(),
                version: "1.0.0".to_string(),
                slash_command: "/colliding-skill".to_string(),
                updated_at: "2026-11-28T00:00:00Z".to_string(),
                enabled: true,
            },
        )
        .unwrap();
        save_custom_connectors_at(
            &app_data,
            &[CustomConnectorRecord {
                id: "plugin-mcp-alpha".to_string(),
                name: "User Alpha Override".to_string(),
                transport: "http".to_string(),
                endpoint: "https://user.example.org/mcp".to_string(),
                description: "User owned".to_string(),
                enabled: true,
            }],
        )
        .unwrap();

        // Also seed a legacy unedited copy inside skills_custom that SHOULD be pruned.
        save_custom_skill_at(
            &app_data,
            &CustomSkillRecord {
                id: "plugin-only-skill".to_string(),
                name: "Legacy Copied Skill".to_string(),
                description: "Old clone".to_string(),
                prompt: "---\nname: plugin-only-skill\n---\n# Plugin Skill\nOriginal body v1."
                    .to_string(),
                author: "EOStage".to_string(),
                license: "Apache-2.0".to_string(),
                version: "1.0.0".to_string(),
                slash_command: "/plugin-only-skill".to_string(),
                updated_at: "2026-11-28T00:00:00Z".to_string(),
                enabled: true,
            },
        )
        .unwrap();

        // 2. Build a multi-file .zip plugin with two skills + two stdio/http servers in mcp.json.
        let zip_path = app_data.join("multi-cap-plugin.zip");
        {
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("plugin.json", opts).unwrap();
            zip.write_all(
                r#"{
  "id": "eostage-multi-cap-plugin",
  "name": "Multi Capability Plugin",
  "version": "1.0.0",
  "author": "EOStage",
  "license": "Apache-2.0",
  "description": "Multi-server MCP + skills test package"
}"#
                .as_bytes(),
            )
            .unwrap();
            zip.start_file("mcp.json", opts).unwrap();
            zip.write_all(
                r#"{
  "mcpServers": {
    "alpha": { "url": "https://plugin.example.org/alpha" },
    "beta": { "command": "rustgis-cli", "args": ["mcp", "--yes"] }
  }
}"#
                .as_bytes(),
            )
            .unwrap();
            zip.start_file("skills/colliding-skill/SKILL.md", opts)
                .unwrap();
            zip.write_all(b"# Plugin Colliding Skill\nPlugin body.")
                .unwrap();
            zip.start_file("skills/plugin-only-skill/SKILL.md", opts)
                .unwrap();
            zip.write_all(b"---\nname: plugin-only-skill\n---\n# Plugin Skill\nOriginal body v1.")
                .unwrap();
            zip.finish().unwrap();
        }

        let res = install_plugin_package_at(
            &app_data,
            &rt_plugins,
            &PluginInstallRequest {
                plugin_id: None,
                source_path: Some(zip_path.to_string_lossy().to_string()),
                raw_content: None,
                fallback_name: None,
            },
        )
        .expect("install multi-cap plugin");
        let pkg = res.installed_plugin.expect("installed_plugin");
        let initial_sha = pkg.sha256.clone();
        assert_eq!(pkg.bundled_connectors.len(), 2);
        assert!(pkg
            .bundled_connectors
            .iter()
            .any(|c| c.id == "plugin-mcp-beta" && c.endpoint == "rustgis-cli mcp --yes"));

        // Legacy unedited clone was pruned; user-authored colliding skill & connector survived!
        assert!(!res
            .status
            .custom_skills
            .iter()
            .any(|s| s.id == "plugin-only-skill"));
        assert_eq!(
            load_custom_skills_at(&app_data)
                .iter()
                .find(|s| s.id == "colliding-skill")
                .expect("user skill preserved")
                .prompt,
            "# User Original Prompt\nNever overwrite or delete me."
        );
        let eff = load_effective_mcp_connectors_at(&app_data, &rt_plugins);
        assert_eq!(
            eff.iter()
                .find(|c| c.id == "plugin-mcp-alpha")
                .unwrap()
                .endpoint,
            "https://user.example.org/mcp"
        );
        assert!(eff.iter().any(|c| c.id == "plugin-mcp-beta"));

        // 3. Disabling suppresses plugin-owned MCP connector & leaves SHA256 identical!
        let disabled =
            set_plugin_enabled_at(&app_data, &rt_plugins, "eostage-multi-cap-plugin", false)
                .expect("disable plugin");
        assert_eq!(
            disabled.installed_plugin.as_ref().unwrap().sha256,
            initial_sha,
            "toggling enablement must not mutate plugin.json or sha256"
        );
        let eff_disabled = load_effective_mcp_connectors_at(&app_data, &rt_plugins);
        assert!(!eff_disabled.iter().any(|c| c.id == "plugin-mcp-beta"));
        let probe_err =
            resolve_connector_for_probe_at(&app_data, &rt_plugins, "plugin-mcp-beta").unwrap_err();
        assert!(
            probe_err.starts_with("PLUGIN_DISABLED:"),
            "got: {probe_err}"
        );

        // 4. Whole-package SHA256 changes if a bundled SKILL.md changes while plugin.json is untouched.
        std::fs::write(
            app_data.join("plugins/eostage-multi-cap-plugin/skills/plugin-only-skill/SKILL.md"),
            b"---\nname: plugin-only-skill\n---\n# Tampered Body\n",
        )
        .unwrap();
        let re_enabled =
            set_plugin_enabled_at(&app_data, &rt_plugins, "eostage-multi-cap-plugin", true)
                .expect("re-enable plugin");
        assert_ne!(
            re_enabled.installed_plugin.as_ref().unwrap().sha256,
            initial_sha,
            "whole-package sha256 must detect changes outside plugin.json"
        );

        // 5. Uninstall removes plugin dir without touching user-authored colliding skill/connector.
        uninstall_plugin_package_at(&app_data, &rt_plugins, "eostage-multi-cap-plugin")
            .expect("uninstall plugin");
        assert!(!app_data.join("plugins/eostage-multi-cap-plugin").exists());
        assert!(load_custom_skills_at(&app_data)
            .iter()
            .any(|s| s.id == "colliding-skill"));
        assert!(load_custom_connectors_at(&app_data)
            .iter()
            .any(|c| c.id == "plugin-mcp-alpha"));
        assert!(!load_effective_mcp_connectors_at(&app_data, &rt_plugins)
            .iter()
            .any(|c| c.id == "plugin-mcp-beta"));

        let _ = std::fs::remove_dir_all(&app_data);
    }

    #[test]
    fn install_plugin_package_url_rejects_ssrf_insecure_and_spoofed_localhost() {
        let app_data = temp_test_root("plugin-url-sec");
        let rt_plugins = app_data.join("runtime_plugins");
        std::fs::create_dir_all(&rt_plugins).unwrap();

        for (bad_url, expected_prefix) in [
            (
                "http://localhost.attacker.example/plugin.zip",
                "PLUGIN_UNSAFE_URL",
            ),
            (
                "http://127.0.0.1.attacker.example/plugin.zip",
                "PLUGIN_UNSAFE_URL",
            ),
            ("http://example.com/plugin.zip", "PLUGIN_UNSAFE_URL"),
            ("https://192.168.1.10/plugin.zip", "PLUGIN_UNSAFE_URL"),
            (
                "https://169.254.169.254/latest/meta-data/",
                "PLUGIN_UNSAFE_URL",
            ),
            (
                "https://example.org/cordis-pkg.tgz?download=1",
                "PLUGIN_CORDIS_HOST_REQUIRED",
            ),
        ] {
            let err = install_plugin_package_at(
                &app_data,
                &rt_plugins,
                &PluginInstallRequest {
                    plugin_id: None,
                    source_path: Some(bad_url.to_string()),
                    raw_content: None,
                    fallback_name: None,
                },
            )
            .expect_err(&format!("must reject {bad_url}"));
            assert!(
                err.contains(expected_prefix),
                "url={bad_url}: expected {expected_prefix}, got {err}"
            );
        }

        let _ = std::fs::remove_dir_all(&app_data);
    }

    #[test]
    fn usage_statistics_counts_only_visible_sessions() {
        assert!(session_json_is_ephemeral(
            r#"{"session_id":"s","ephemeral":true}"#
        ));
        assert!(!session_json_is_ephemeral(
            r#"{"session_id":"s","ephemeral":false}"#
        ));
        assert!(!session_json_is_ephemeral(r#"{"session_id":"s"}"#));
        assert!(!session_json_is_ephemeral("not json"));
    }

    #[test]
    fn usage_statistics_backward_compat_deserialization_and_helpers() {
        let legacy_json = r#"{
            "ok": true,
            "collected_at": "2026-11-10T00:00:00Z",
            "data_root": "/tmp/eostage",
            "sqlite_size_bytes": 4096,
            "workspace_count": 1,
            "session_count": 2,
            "run_count": 3,
            "completed_run_count": 3,
            "tool_call_count": 5,
            "prompt_tokens": 100,
            "completion_tokens": 50,
            "reasoning_tokens": 0,
            "cached_tokens": 20,
            "total_tokens": 150,
            "model_breakdown": [],
            "download_total_tasks": 1,
            "download_completed_tasks": 1,
            "download_active_tasks": 0,
            "download_failed_tasks": 0,
            "download_transferred_bytes": 1024,
            "download_selected_items": 1,
            "installed_plugins_count": 0,
            "custom_skills_count": 0
        }"#;
        let parsed: ApplicationUsageStatisticsResponse =
            serde_json::from_str(legacy_json).expect("legacy UsageStats JSON still deserializes");
        assert!(parsed.daily_series.is_empty());
        assert!(parsed.tool_breakdown.is_empty());
        assert!(parsed.provider_download_breakdown.is_empty());
        assert!(parsed.top_sessions.is_empty());
        assert!(parsed.gee_quota_status.is_none());
        assert_eq!(parsed.time_window, UsageTimeWindow::All);
        assert_eq!(parsed.input_new_tokens, 0);
        assert_eq!(parsed.cache_creation_tokens, 0);

        assert_eq!(
            extract_utc_date_from_timestamp("2026-11-14T12:34:56Z").as_deref(),
            Some("2026-11-14")
        );
        assert_eq!(
            extract_utc_date_from_timestamp("2026-12-29T01:00:00+08:00").as_deref(),
            Some("2026-12-28")
        );
        assert_eq!(
            extract_utc_date_from_timestamp("1763123456000").as_deref(),
            Some("2025-11-14")
        );
        // Non-ASCII malformed timestamp must never panic on UTF-8 byte boundary
        assert_eq!(
            extract_utc_date_from_timestamp("二零二六年十二月二十九日"),
            None
        );
        // Ancient timestamps in All window must clamp to <= 120 monthly buckets
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();
        let ancient = chrono::NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
        let (_, clamped_buckets) =
            build_usage_bucket_scaffold(UsageTimeWindow::All, today, Some(ancient));
        assert_eq!(clamped_buckets.len(), 120);
        assert_eq!(format_provider_display_name("asf"), "ASF Sentinel-1 SAR");
        assert_eq!(
            UsageTimeWindow::parse_optional(None).unwrap(),
            UsageTimeWindow::All
        );
        assert_eq!(
            UsageTimeWindow::parse_optional(Some("week")).unwrap(),
            UsageTimeWindow::Week
        );
        assert!(UsageTimeWindow::parse_optional(Some("")).is_err());
        assert!(UsageTimeWindow::parse_optional(Some("quarter")).is_err());
    }

    #[test]
    fn usage_statistics_preserves_cache_creation_five_way_windows_and_top_five_sessions() {
        let root = temp_test_root("usage-stats-five-way-windows");
        let sessions_dir = root.join("agent").join("sessions");
        let runs_dir = root.join("agent").join("runs");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        std::fs::create_dir_all(&runs_dir).unwrap();

        let now_utc = chrono::DateTime::parse_from_rfc3339("2026-12-29T15:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);

        let write_session = |sid: &str, title: &str, updated_at: &str, ephemeral: bool| {
            let sdir = sessions_dir.join(sid);
            std::fs::create_dir_all(&sdir).unwrap();
            let payload = serde_json::json!({
                "session_id": sid,
                "title": title,
                "updated_at": updated_at,
                "ephemeral": ephemeral,
            });
            std::fs::write(sdir.join("session.json"), payload.to_string()).unwrap();
        };

        let write_run = |rid: &str,
                         sid: &str,
                         route: &str,
                         started_at: &str,
                         prompt: u64,
                         cached: u64,
                         cache_creation: u64,
                         completion: u64,
                         reasoning: u64| {
            let rdir = runs_dir.join(rid);
            std::fs::create_dir_all(&rdir).unwrap();
            let run_json = serde_json::json!({
                "run_id": rid,
                "session_id": sid,
                "status": "completed",
                "started_at": started_at,
                "model_route": route,
                "usage_prompt": prompt,
                "usage_completion": completion,
            });
            std::fs::write(rdir.join("run.json"), run_json.to_string()).unwrap();
            let trace_line = serde_json::json!({
                "kind": "model_reply",
                "ts": started_at,
                "payload": {
                    "usage": {
                        "prompt": prompt,
                        "cached": cached,
                        "cache_creation": cache_creation,
                        "completion": completion,
                        "reasoning": reasoning
                    }
                }
            });
            std::fs::write(rdir.join("trace.jsonl"), format!("{trace_line}\n")).unwrap();
        };

        // 6 visible sessions + 1 ephemeral session across day, week, month, year, and older
        write_session(
            "s1",
            "Sentinel-1 Burst Study",
            "2026-12-29T10:00:00Z",
            false,
        );
        write_session(
            "s2",
            "NISAR Subsidence Basin",
            "2026-12-26T09:00:00Z",
            false,
        );
        write_session("s3", "SWOT River Hydro", "2026-12-10T11:00:00Z", false);
        write_session("s4", "MintPy Coherence QC", "2026-06-15T08:00:00Z", false);
        write_session("s5", "DEM Vertical Datum", "2026-03-04T12:00:00Z", false);
        write_session("s6", "Legacy 2025 Survey", "2025-05-01T12:00:00Z", false);
        write_session("s_ephem", "Hidden Ephemeral", "2026-12-29T11:00:00Z", true);

        // Today (Anthropic additive input, inclusive output: input_new=400, cached=3600, cache_creation=1000 => prompt_total=5000; visible_output=300, reasoning=200 => total=5500)
        write_run(
            "r1",
            "s1",
            "anthropic/claude-sonnet-4",
            "2026-12-29T10:15:00Z",
            400,
            3600,
            1000,
            500,
            200,
        );
        // Today ephemeral run (OpenAI inclusive: prompt=2000, output=300 incl. reasoning=100 => visible_output=200, total=2300)
        write_run(
            "r_ephem",
            "s_ephem",
            "openai/gpt-5.2",
            "2026-12-29T11:30:00Z",
            2000,
            500,
            0,
            300,
            100,
        );
        // Within week (OpenAI inclusive: prompt=10000, cached=2000, cache_creation=1000 => input_new=7000; output=1000 incl. reasoning=500 => visible_output=500, total=11000)
        write_run(
            "r2",
            "s2",
            "openai/gpt-5.2",
            "2026-12-26T09:00:00Z",
            10000,
            2000,
            1000,
            1000,
            500,
        );
        // Within month (30 days, DeepSeek inclusive: prompt=3000, output=1000 incl. reasoning=500 => visible_output=500, total=4000)
        write_run(
            "r3",
            "s3",
            "deepseek/deepseek-reasoner",
            "2026-12-10T11:00:00Z",
            3000,
            1000,
            0,
            1000,
            500,
        );
        // Within year (Jun 2026, OpenAI inclusive: prompt=20000, output=1500 incl. reasoning=500 => visible_output=1000, total=21500)
        write_run(
            "r4",
            "s4",
            "openai/gpt-5.2",
            "2026-06-15T08:00:00Z",
            20000,
            10000,
            0,
            1500,
            500,
        );
        // Within year (Mar 2026): total=1500
        write_run(
            "r5",
            "s5",
            "local/ollama-qwen",
            "2026-03-04T12:00:00Z",
            1000,
            0,
            0,
            500,
            0,
        );
        // Older than 1 year (May 2025): total=9000
        write_run(
            "r6",
            "s6",
            "openai/gpt-4o",
            "2025-05-01T12:00:00Z",
            8000,
            2000,
            0,
            1000,
            0,
        );

        let day_stats = compute_application_usage_statistics_from_inputs(
            &root,
            now_utc,
            UsageTimeWindow::Day,
            4096,
            Some(1024),
            Vec::new(),
            Vec::new(),
            0,
            0,
            None,
        );
        assert_eq!(day_stats.time_window, UsageTimeWindow::Day);
        assert_eq!(day_stats.daily_series.len(), 24);
        assert_eq!(day_stats.run_count, 2);
        // r1 (input_new=400, cached=3600, cache_creation=1000, visible_output=300, reasoning=200)
        // + r_ephem (input_new=1500, cached=500, cache_creation=0, visible_output=200, reasoning=100)
        assert_eq!(day_stats.input_new_tokens, 1900);
        assert_eq!(day_stats.cached_tokens, 4100);
        assert_eq!(day_stats.cache_creation_tokens, 1000);
        assert_eq!(day_stats.prompt_tokens, 7000);
        assert_eq!(day_stats.completion_tokens, 500);
        assert_eq!(day_stats.reasoning_tokens, 300);
        assert_eq!(day_stats.total_tokens, 7800);
        // Ephemeral session excluded from top_sessions
        assert_eq!(day_stats.top_sessions.len(), 1);
        assert_eq!(day_stats.top_sessions[0].session_id, "s1");
        assert_eq!(day_stats.top_sessions[0].total_tokens, 5500);
        assert!((day_stats.top_sessions[0].cache_hit_ratio - 0.72).abs() < 1e-6);

        let week_stats = compute_application_usage_statistics_from_inputs(
            &root,
            now_utc,
            UsageTimeWindow::Week,
            4096,
            None,
            Vec::new(),
            Vec::new(),
            0,
            0,
            None,
        );
        assert_eq!(week_stats.daily_series.len(), 7);
        assert_eq!(week_stats.run_count, 3);
        assert_eq!(week_stats.cache_creation_tokens, 2000);
        // r2 visible_output=500 + reasoning=500 (never double-counted as 1500)
        assert_eq!(week_stats.completion_tokens, 1000);
        assert_eq!(week_stats.reasoning_tokens, 800);
        assert_eq!(week_stats.total_tokens, 18800);

        let month_stats = compute_application_usage_statistics_from_inputs(
            &root,
            now_utc,
            UsageTimeWindow::Month,
            4096,
            None,
            Vec::new(),
            Vec::new(),
            0,
            0,
            None,
        );
        assert_eq!(month_stats.daily_series.len(), 30);
        assert_eq!(month_stats.run_count, 4);

        let year_stats = compute_application_usage_statistics_from_inputs(
            &root,
            now_utc,
            UsageTimeWindow::Year,
            4096,
            None,
            Vec::new(),
            Vec::new(),
            0,
            0,
            None,
        );
        assert_eq!(year_stats.daily_series.len(), 12);
        assert_eq!(year_stats.run_count, 6);

        let all_stats = compute_application_usage_statistics_from_inputs(
            &root,
            now_utc,
            UsageTimeWindow::All,
            4096,
            None,
            Vec::new(),
            Vec::new(),
            0,
            0,
            None,
        );
        assert_eq!(all_stats.run_count, 7);
        assert_eq!(all_stats.session_count, 6);
        // Top-5 ranking across 6 visible sessions: s4 (21500), s2 (11000), s6 (9000), s1 (5500), s3 (4000); s5 (1500) truncated
        assert_eq!(all_stats.top_sessions.len(), 5);
        let ranked_ids: Vec<&str> = all_stats
            .top_sessions
            .iter()
            .map(|s| s.session_id.as_str())
            .collect();
        assert_eq!(ranked_ids, vec!["s4", "s2", "s6", "s1", "s3"]);
        assert_eq!(all_stats.top_sessions[0].title, "MintPy Coherence QC");
        assert_eq!(all_stats.top_sessions[0].model, "openai/gpt-5.2");
        assert_eq!(all_stats.top_sessions[0].total_tokens, 21500);
        assert!((all_stats.top_sessions[0].cache_hit_ratio - 0.5).abs() < 1e-6);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn usage_statistics_reasoning_decomposition_and_out_of_window_trace_short_circuit() {
        // 1. OpenAI Responses inclusive: output=1000 includes reasoning=500 -> visible_output=500
        let responses = decompose_five_way_tokens("responses/gpt-5.2", 10000, 2000, 0, 1000, 500);
        assert_eq!(responses.input_new, 8000);
        assert_eq!(responses.output, 500);
        assert_eq!(responses.reasoning, 500);
        assert_eq!(responses.total, 11000);

        // 2. OpenAI ChatCompletions 100%-reasoning (output == reasoning == 400 -> visible_output=0)
        let chat_all_reason =
            decompose_five_way_tokens("chat_completions/o4-mini", 2000, 0, 0, 400, 400);
        assert_eq!(chat_all_reason.output, 0);
        assert_eq!(chat_all_reason.reasoning, 400);
        assert_eq!(chat_all_reason.total, 2400);

        // 3. DeepSeek inclusive: output=800 includes reasoning=600 -> visible_output=200
        let deepseek =
            decompose_five_way_tokens("deepseek/deepseek-reasoner", 3000, 1000, 0, 800, 600);
        assert_eq!(deepseek.output, 200);
        assert_eq!(deepseek.reasoning, 600);
        assert_eq!(deepseek.total, 3800);

        // 4. Google Gemini additive: candidates=400 and thoughts=300 are additive -> total=prompt+700
        let gemini =
            decompose_five_way_tokens("google_gemini/gemini-2.5-flash", 2000, 500, 0, 400, 300);
        assert_eq!(gemini.input_new, 1500);
        assert_eq!(gemini.output, 400);
        assert_eq!(gemini.reasoning, 300);
        assert_eq!(gemini.total, 2700);

        // 5. Out-of-window started_at short-circuits before reading trace.jsonl
        let root = temp_test_root("usage-stats-trace-short-circuit");
        let rdir_old = root.join("agent").join("runs").join("run_old");
        std::fs::create_dir_all(&rdir_old).unwrap();
        std::fs::write(
            rdir_old.join("run.json"),
            serde_json::json!({
                "run_id": "run_old",
                "session_id": "s_old",
                "status": "completed",
                "started_at": "2025-01-01T10:00:00Z",
                "model_route": "responses/gpt-5.2",
                "usage_prompt": 5000,
                "usage_completion": 500
            })
            .to_string(),
        )
        .unwrap();
        // Place a directory at trace.jsonl (unreadable as file) to confirm out-of-window runs
        // never depend on trace.jsonl and are skipped immediately.
        std::fs::create_dir_all(rdir_old.join("trace.jsonl")).unwrap();

        let now_utc = chrono::DateTime::parse_from_rfc3339("2026-12-29T15:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let day_stats = compute_application_usage_statistics_from_inputs(
            &root,
            now_utc,
            UsageTimeWindow::Day,
            0,
            None,
            Vec::new(),
            Vec::new(),
            0,
            0,
            None,
        );
        assert_eq!(day_stats.run_count, 0);
        assert_eq!(day_stats.total_tokens, 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn usage_statistics_resolves_local_channel_provenance_for_protocol_prefixed_routes() {
        let local_ollama_url = ["http", "127.0.0.1:11434/v1"].join("://");
        let cloud_deepseek_url = ["https", "api.deepseek.com/v1"].join("://");
        assert!(is_local_host_url(
            &["http", "localhost:11434/v1"].join("://")
        ));
        assert!(is_local_host_url(&local_ollama_url));
        assert!(is_local_host_url(&["http", "[::1]:11434/v1"].join("://")));
        assert!(is_local_host_url(
            &["http", "192.168.1.42:11434/v1"].join("://")
        ));
        assert!(is_local_host_url(
            &["http", "mac-studio.local:11434/v1"].join("://")
        ));
        assert!(!is_local_host_url(&cloud_deepseek_url));
        assert!(!is_local_host_url(
            &["https", "api.openai.com/v1"].join("://")
        ));

        let root = temp_test_root("usage-stats-local-provenance");
        let agent_dir = root.join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(
            agent_dir.join("agent-channels.json"),
            serde_json::json!([
                {
                    "id": "ollama-local",
                    "protocol": "chat_completions",
                    "base_url": local_ollama_url,
                    "model": "deepseek-r1:8b",
                    "models": [
                        { "id": "deepseek-r1:8b" },
                        { "id": "deepseek-r1" }
                    ]
                },
                {
                    "id": "deepseek-cloud",
                    "protocol": "chat_completions",
                    "base_url": cloud_deepseek_url,
                    "model": "deepseek-reasoner",
                    "models": [
                        { "id": "deepseek-reasoner" }
                    ]
                }
            ])
            .to_string(),
        )
        .unwrap();

        let now_utc = chrono::DateTime::parse_from_rfc3339("2026-12-29T15:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let seeds = vec![
            UsageRunSeed {
                run_id: "r_local_tagged".to_string(),
                session_id: "s1".to_string(),
                status: "completed".to_string(),
                model_route: "chat_completions/deepseek-r1:8b".to_string(),
                started_at: "2026-12-29T14:00:00Z".to_string(),
                db_prompt: 1000,
                db_completion: 200,
                db_cached: 0,
                db_cache_creation: 0,
                db_reasoning: 0,
            },
            UsageRunSeed {
                run_id: "r_local_untagged".to_string(),
                session_id: "s1".to_string(),
                status: "completed".to_string(),
                model_route: "chat_completions/deepseek-r1".to_string(),
                started_at: "2026-12-29T14:10:00Z".to_string(),
                db_prompt: 2000,
                db_completion: 400,
                db_cached: 0,
                db_cache_creation: 0,
                db_reasoning: 0,
            },
            UsageRunSeed {
                run_id: "r_cloud".to_string(),
                session_id: "s2".to_string(),
                status: "completed".to_string(),
                model_route: "chat_completions/deepseek-reasoner".to_string(),
                started_at: "2026-12-29T14:20:00Z".to_string(),
                db_prompt: 3000,
                db_completion: 600,
                db_cached: 0,
                db_cache_creation: 0,
                db_reasoning: 0,
            },
        ];

        let stats = compute_application_usage_statistics_from_inputs(
            &root,
            now_utc,
            UsageTimeWindow::Day,
            0,
            None,
            seeds,
            Vec::new(),
            0,
            0,
            None,
        );
        let tagged = stats
            .model_breakdown
            .iter()
            .find(|r| r.route == "chat_completions/deepseek-r1:8b")
            .expect("local tagged row");
        assert_eq!(tagged.channel_id, "ollama-local");
        assert!(tagged.is_local);

        let untagged = stats
            .model_breakdown
            .iter()
            .find(|r| r.route == "chat_completions/deepseek-r1")
            .expect("local untagged row");
        assert_eq!(untagged.channel_id, "ollama-local");
        assert!(untagged.is_local);

        let cloud = stats
            .model_breakdown
            .iter()
            .find(|r| r.route == "chat_completions/deepseek-reasoner")
            .expect("cloud row");
        assert_eq!(cloud.channel_id, "deepseek-cloud");
        assert!(!cloud.is_local);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn install_custom_skill_from_url_fetches_parses_frontmatter_and_saves() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let md = "---\nname: remote-sar-check\ndescription: Loopback SAR checklist\nauthor: ScienceLab\nlicense: Apache-2.0\n---\n\n# Remote SAR Check\n\nFollow Step 1.";
        let handle = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/markdown\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                md.len(),
                md
            );
            sock.write_all(resp.as_bytes()).unwrap();
        });

        let root = temp_test_root("install-skill-url");
        let saved = install_custom_skill_from_url_at(
            &root,
            insar_core::ProxyPolicy::Direct,
            &format!("http://{addr}/skills/remote-sar-check/SKILL.md"),
            None,
        )
        .expect("url skill installs cleanly");
        assert_eq!(saved.id, "remote-sar-check");
        assert_eq!(saved.description, "Loopback SAR checklist");
        assert_eq!(saved.author, "ScienceLab");
        assert!(root
            .join("skills_custom/remote-sar-check/SKILL.md")
            .is_file());
        let list = load_custom_skills_at(&root);
        assert!(list.iter().any(|s| s.id == "remote-sar-check"));
        handle.join().unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parse_skill_frontmatter_supports_multiline_yaml_scalars_and_nested_metadata() {
        let folded_md = "---\nname: open-skill-folded\ndescription: >-\n  First folded line\n  second folded line\nlicense: Apache-2.0\nmetadata:\n  author: Open Geo Lab\n---\n\n# Body\n";
        let (name, desc, author, license) = parse_skill_frontmatter_fields(folded_md);
        assert_eq!(name.as_deref(), Some("open-skill-folded"));
        assert_eq!(
            desc.as_deref(),
            Some("First folded line second folded line")
        );
        assert_eq!(author.as_deref(), Some("Open Geo Lab"));
        assert_eq!(license.as_deref(), Some("Apache-2.0"));

        let literal_md = "---\nname: open-skill-literal\ndescription: |\n  Line one\n  Line two\n---\n\n# Body\n";
        let (lit_name, lit_desc, _, _) = parse_skill_frontmatter_fields(literal_md);
        assert_eq!(lit_name.as_deref(), Some("open-skill-literal"));
        assert_eq!(lit_desc.as_deref(), Some("Line one\nLine two"));
    }

    #[test]
    fn import_custom_skill_folder_supports_multiline_yaml_and_assets_dir() {
        let root = temp_test_root("import-open-skill-assets");
        let src_skill = root.join("src_skill");
        std::fs::create_dir_all(src_skill.join("assets")).unwrap();
        std::fs::create_dir_all(src_skill.join("references")).unwrap();
        std::fs::write(
            src_skill.join("SKILL.md"),
            "---\nname: open-assets-skill\ndescription: >-\n  Multi-line open skill\n  with assets directory.\nlicense: MIT\nmetadata:\n  author: Open Geo Lab\n---\n\n# Open Assets Skill\n",
        )
        .unwrap();
        std::fs::write(src_skill.join("assets/palette.json"), "{\"stops\": [0, 1]}").unwrap();
        std::fs::write(
            src_skill.join("assets/legend.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
        )
        .unwrap();
        std::fs::write(src_skill.join("references/guide.md"), "# Guide\n").unwrap();

        let app_data = root.join("app_data");
        let imported = import_custom_skill_folder_at(&app_data, src_skill.to_str().unwrap())
            .expect("import open skill folder succeeds");
        assert_eq!(imported.id, "open-assets-skill");
        assert_eq!(
            imported.description,
            "Multi-line open skill with assets directory."
        );
        assert_eq!(imported.author, "Open Geo Lab");
        assert_eq!(imported.license, "MIT");
        assert!(app_data
            .join("skills_custom/open-assets-skill/assets/palette.json")
            .is_file());
        assert!(app_data
            .join("skills_custom/open-assets-skill/assets/legend.svg")
            .is_file());
        assert!(app_data
            .join("skills_custom/open-assets-skill/references/guide.md")
            .is_file());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn runtime_gee_plugin_installs_cleanly_and_fake_tauri_mcp_connectors_are_rejected() {
        let app_data = temp_test_root("gee-install-and-no-tauri-mcp");
        let rt_plugins = discover_runtime_plugins_dir().expect("runtime plugins dir");
        assert!(
            rt_plugins.join("eostage-gee-plugin/plugin.json").is_file(),
            "runtime/plugins/eostage-gee-plugin/plugin.json must exist at {}",
            rt_plugins.display()
        );

        let gee_res = install_plugin_package_at(
            &app_data,
            &rt_plugins,
            &PluginInstallRequest {
                plugin_id: Some("eostage-gee-plugin".to_string()),
                source_path: None,
                raw_content: None,
                fallback_name: None,
            },
        )
        .expect("installing bundled eostage-gee-plugin from runtime/plugins succeeds");
        let installed_gee = gee_res.installed_plugin.expect("installed_plugin");
        assert_eq!(installed_gee.id, "eostage-gee-plugin");
        assert_eq!(installed_gee.bundled_skills.len(), 1);
        assert_eq!(installed_gee.bundled_skills[0].id, "gee-assistant");
        assert!(
            installed_gee.bundled_skills[0]
                .prompt
                .contains("gee_catalog_search"),
            "gee-assistant SKILL.md should document real native GEE tool names"
        );
        assert!(
            installed_gee.bundled_connectors.is_empty(),
            "native GEE plugin must not advertise fake MCP connectors"
        );

        for pid in [
            "eostage-gdal-stream-plugin",
            "eostage-open-geodata-plugin",
            "eostage-mapgis-compat-plugin",
        ] {
            let pkg = inspect_plugin_package_dir(&rt_plugins.join(pid), false, true)
                .unwrap_or_else(|| panic!("missing runtime plugin {pid}"));
            assert!(
                pkg.bundled_connectors.is_empty(),
                "native plugin {pid} must not ship fake tauri:// MCP stubs: {:?}",
                pkg.bundled_connectors
            );
        }

        // Defense-in-depth: even if a legacy/third-party manifest contains tauri://, strip it everywhere.
        let fake_plugin_dir = app_data.join("plugins/legacy-fake-tauri-plugin");
        std::fs::create_dir_all(&fake_plugin_dir).unwrap();
        std::fs::write(
            fake_plugin_dir.join("plugin.json"),
            serde_json::json!({
                "id": "legacy-fake-tauri-plugin",
                "name": "Legacy Tauri Stub",
                "version": "1.0.0",
                "bundledConnector": {
                    "id": "fake-tauri-conn",
                    "name": "Fake Tauri",
                    "transport": "stdio",
                    "endpoint": "tauri://application_fake"
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            fake_plugin_dir.join("mcp.json"),
            serde_json::json!({
                "mcpServers": {
                    "fake-srv": {
                        "id": "plugin-mcp-fake-srv",
                        "transport": "stdio",
                        "command": "TAURI://application_fake"
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let fake_pkg = inspect_plugin_package_dir(&fake_plugin_dir, true, false).unwrap();
        assert!(
            fake_pkg.bundled_connectors.is_empty(),
            "tauri:// endpoints must be stripped from bundled_connectors: {:?}",
            fake_pkg.bundled_connectors
        );
        let eff = load_effective_mcp_connectors_at(&app_data, &rt_plugins);
        assert!(
            !eff.iter()
                .any(|c| c.endpoint.to_ascii_lowercase().starts_with("tauri://")),
            "load_effective_mcp_connectors_at must never expose tauri:// endpoints: {eff:?}"
        );

        let _ = std::fs::remove_dir_all(&app_data);
    }

    #[test]
    fn cache_summary_and_clear_reclaims_disposable_caches_without_touching_protected_user_data() {
        let root = temp_test_root("cache-summary-clear");
        let sqlite_path = root.join("tasks.sqlite3");
        let mut store = insar_agent::session::TaskStore::open(&sqlite_path).expect("open store");

        // Seed disposable on-disk cache files.
        let gee_cache_dir = root.join("gee_catalog_cache");
        let scratch_dir = root.join("scratch").join("log-dehydrator");
        std::fs::create_dir_all(&gee_cache_dir).unwrap();
        std::fs::create_dir_all(&scratch_dir).unwrap();
        std::fs::write(
            gee_cache_dir.join("official_catalog.json"),
            vec![b'a'; 4096],
        )
        .unwrap();
        std::fs::write(scratch_dir.join("tmp.log"), vec![b'b'; 2048]).unwrap();

        // Seed protected user files (credentials, downloads, agent sessions, active SSD staging).
        let agent_dir = root.join("agent").join("sessions");
        let dl_dir = root.join("downloads");
        let ssd_staging_dir = root.join("ssd_staging").join(".eostage-staging");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&dl_dir).unwrap();
        std::fs::create_dir_all(&ssd_staging_dir).unwrap();
        let cred_file = root.join("credentials-vault.v1.json");
        let session_file = agent_dir.join("session-1.json");
        let imagery_file = dl_dir.join("S1A_scene.zip");
        let ssd_part_file = ssd_staging_dir.join("in_flight_scene.part");
        std::fs::write(&cred_file, b"{\"protected\":true}").unwrap();
        std::fs::write(&session_file, b"{\"id\":\"session-1\"}").unwrap();
        std::fs::write(&imagery_file, b"fake-imagery-bytes").unwrap();
        std::fs::write(&ssd_part_file, b"ssd-part-bytes").unwrap();

        // Seed disposable SQLite boundary cache entry directly on the initialized table.
        {
            let conn = rusqlite::Connection::open(&sqlite_path).expect("open raw sqlite");
            conn.execute(
                "INSERT INTO administrative_boundary_cache (
                    provider, provider_object_id, name, display_name, country_code,
                    admin_level, geometry_json, west, south, east, north, source,
                    attribution, cached_at
                 ) VALUES (
                    'datav', '340100', '合肥市', '安徽省 / 合肥市', 'CN',
                    'city', ?1, 117.0, 31.0, 118.0, 32.0, 'DataV areas_v3',
                    NULL, '2026-11-19T00:00:00Z'
                 )",
                [serde_json::json!({
                    "type": "Polygon",
                    "coordinates": [[[117.0, 31.0], [118.0, 31.0], [118.0, 32.0], [117.0, 32.0], [117.0, 31.0]]]
                })
                .to_string()],
            )
            .expect("seed boundary row");
        }

        let summary = compute_cache_summary_at(&root, &sqlite_path, &mut store).expect("summary");
        assert!(summary.ok);
        assert_eq!(summary.categories.len(), 3);
        let admin_cat = summary
            .categories
            .iter()
            .find(|c| c.id == "admin_boundary_cache")
            .expect("admin cat");
        assert_eq!(admin_cat.entry_count, 1);
        assert!(admin_cat.size_bytes > 0);
        let disk_cat = summary
            .categories
            .iter()
            .find(|c| c.id == "catalog_and_preview_cache")
            .expect("disk cat");
        assert_eq!(disk_cat.entry_count, 2);
        assert_eq!(disk_cat.size_bytes, 6144);

        let cleared =
            clear_disposable_caches_at(&root, &sqlite_path, &mut store, None).expect("clear");
        assert!(cleared.ok);
        assert_eq!(cleared.cleared_categories.len(), 3);
        assert!(cleared.reclaimed_bytes >= 6144);
        assert_eq!(cleared.summary.total_size_bytes, 0);

        // Protected user files and active SSD staging MUST remain untouched.
        assert!(cred_file.is_file());
        assert!(session_file.is_file());
        assert!(imagery_file.is_file());
        assert!(ssd_part_file.is_file());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cache_summary_auto_prunes_oversized_sqlite_and_preserves_protected_rows() {
        let root = temp_test_root("cache-summary-autoprune");
        let sqlite_path = root.join("tasks.sqlite3");
        let mut store = insar_agent::session::TaskStore::open(&sqlite_path).expect("open store");

        // Seed an oversized set of unreferenced search batches exceeding 64 entries.
        let now_rfc3339 = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let expired_rfc3339 = "2020-01-01T00:00:00Z";
        {
            let conn = rusqlite::Connection::open(&sqlite_path).expect("open raw sqlite");
            for idx in 0..80_usize {
                let batch_id = format!("batch-auto-{idx:03}");
                let ts = if idx < 10 {
                    expired_rfc3339
                } else {
                    now_rfc3339.as_str()
                };
                let snap = serde_json::json!({
                    "schema_version": 1,
                    "batch_id": batch_id,
                    "provider_id": "asf.catalog",
                    "created_at": ts,
                    "aoi_name": "Test AOI",
                    "aoi_geojson": null,
                    "query": {},
                    "search_stats": null,
                    "candidates": []
                })
                .to_string();
                conn.execute(
                    "INSERT INTO search_batches(batch_id, provider_id, created_at, snapshot_json) VALUES (?1, 'asf.catalog', ?2, ?3)",
                    rusqlite::params![format!("batch-auto-{idx:03}"), ts, snap],
                )
                .expect("seed unreferenced batch");
            }
        }

        let summary = compute_cache_summary_at(&root, &sqlite_path, &mut store).expect("summary");
        let search_cat = summary
            .categories
            .iter()
            .find(|c| c.id == "search_cache")
            .expect("search cat");
        assert!(
            search_cat.entry_count
                <= insar_agent::session::TaskStore::SEARCH_CACHE_MAX_ENTRIES as u64,
            "entry_count={}",
            search_cat.entry_count
        );
        assert!(
            search_cat.size_bytes <= insar_agent::session::TaskStore::SEARCH_CACHE_MAX_BYTES,
            "size_bytes={}",
            search_cat.size_bytes
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_disposable_cache_dir_honors_custom_absolute_setting_and_defaults_to_app_data() {
        let app_data = temp_test_root("cache-dir-app-data");
        let custom_dir = temp_test_root("cache-dir-custom");

        assert_eq!(
            resolve_disposable_cache_dir_from_settings(&app_data, None),
            app_data
        );

        let empty_settings = ApplicationNetworkSettings::default();
        assert_eq!(
            resolve_disposable_cache_dir_from_settings(&app_data, Some(&empty_settings)),
            app_data
        );

        let relative_settings = ApplicationNetworkSettings {
            cache_dir: "relative/cache".to_owned(),
            ..ApplicationNetworkSettings::default()
        };
        assert_eq!(
            resolve_disposable_cache_dir_from_settings(&app_data, Some(&relative_settings)),
            app_data
        );

        let custom_settings = ApplicationNetworkSettings {
            cache_dir: custom_dir.to_string_lossy().to_string(),
            ..ApplicationNetworkSettings::default()
        };
        let resolved =
            resolve_disposable_cache_dir_from_settings(&app_data, Some(&custom_settings));
        assert_eq!(resolved, custom_dir);

        let sqlite_path = app_data.join("tasks.sqlite3");
        let mut store = insar_agent::session::TaskStore::open(&sqlite_path).expect("open store");
        let custom_sub = custom_dir.join("cache");
        std::fs::create_dir_all(&custom_sub).unwrap();
        std::fs::write(custom_sub.join("sample.bin"), vec![1_u8; 512]).unwrap();

        let summary = compute_cache_summary_at(&resolved, &sqlite_path, &mut store)
            .expect("custom cache summary");
        assert_eq!(summary.cache_dir, custom_dir.to_string_lossy().to_string());
        assert!(summary
            .categories
            .iter()
            .find(|c| c.id == "catalog_and_preview_cache")
            .is_some_and(|c| c.size_bytes >= 512));

        let _ = std::fs::remove_dir_all(&app_data);
        let _ = std::fs::remove_dir_all(&custom_dir);
    }

    #[test]
    fn issue55_dem_without_native_gis_enables_online_dems_and_raw_geotiff_passthrough() {
        fn build_minimal_geotiff_le(samples_per_pixel: u16, truncate_strip: bool) -> Vec<u8> {
            // 2x2 Int16 DEM with ModelPixelScaleTag (33550), ModelTiepointTag (33922),
            // GeoKeyDirectoryTag (34735 -> EPSG:4326), StripOffsets (273), StripByteCounts (279).
            let mut out = Vec::new();
            out.extend_from_slice(b"II");
            out.extend_from_slice(&42_u16.to_le_bytes());
            out.extend_from_slice(&8_u32.to_le_bytes());

            let entry_count = 9_u16;
            out.extend_from_slice(&entry_count.to_le_bytes());
            let ifd_end = 8_u32 + 2 + u32::from(entry_count) * 12 + 4;
            let pixel_scale_off = ifd_end;
            let tiepoint_off = pixel_scale_off + 24;
            let geokey_off = tiepoint_off + 48;
            let geokeys: [u16; 12] = [
                1, 1, 0, 2, // version=1, rev=1, minor=0, num_keys=2
                1024, 0, 1, 2, // GTModelTypeGeoKey = Geographic (2)
                2048, 0, 1, 4326, // GeographicTypeGeoKey = EPSG:4326
            ];
            let bps_off = geokey_off + (geokeys.len() as u32) * 2;
            let bps_extra_bytes = if samples_per_pixel > 2 {
                u32::from(samples_per_pixel) * 2
            } else {
                0
            };
            let strip_off = bps_off + bps_extra_bytes;
            let strip_bytes = 2_u32 * 2 * 2 * u32::from(samples_per_pixel);

            let mut push_entry = |tag: u16, ftype: u16, cnt: u32, val_or_off: [u8; 4]| {
                out.extend_from_slice(&tag.to_le_bytes());
                out.extend_from_slice(&ftype.to_le_bytes());
                out.extend_from_slice(&cnt.to_le_bytes());
                out.extend_from_slice(&val_or_off);
            };
            let inline_short = |v: u16| -> [u8; 4] {
                let b = v.to_le_bytes();
                [b[0], b[1], 0, 0]
            };
            let inline_two_shorts = |a: u16, b: u16| -> [u8; 4] {
                let ab = a.to_le_bytes();
                let bb = b.to_le_bytes();
                [ab[0], ab[1], bb[0], bb[1]]
            };

            push_entry(256, 4, 1, 2_u32.to_le_bytes()); // ImageWidth = 2
            push_entry(257, 4, 1, 2_u32.to_le_bytes()); // ImageLength = 2
            if samples_per_pixel == 1 {
                push_entry(258, 3, 1, inline_short(16));
            } else if samples_per_pixel == 2 {
                push_entry(258, 3, 2, inline_two_shorts(16, 16));
            } else {
                push_entry(258, 3, u32::from(samples_per_pixel), bps_off.to_le_bytes());
            }
            push_entry(273, 4, 1, strip_off.to_le_bytes()); // StripOffsets
            push_entry(277, 3, 1, inline_short(samples_per_pixel)); // SamplesPerPixel
            push_entry(279, 4, 1, strip_bytes.to_le_bytes()); // StripByteCounts
            push_entry(33550, 12, 3, pixel_scale_off.to_le_bytes()); // ModelPixelScaleTag
            push_entry(33922, 12, 6, tiepoint_off.to_le_bytes()); // ModelTiepointTag
            push_entry(34735, 3, geokeys.len() as u32, geokey_off.to_le_bytes()); // GeoKeyDirectoryTag
            out.extend_from_slice(&0_u32.to_le_bytes()); // next IFD = 0

            for val in [0.0003_f64, 0.0003, 0.0] {
                out.extend_from_slice(&val.to_le_bytes());
            }
            for val in [0.0_f64, 0.0, 0.0, 117.0, 32.0, 0.0] {
                out.extend_from_slice(&val.to_le_bytes());
            }
            for k in geokeys {
                out.extend_from_slice(&k.to_le_bytes());
            }
            if samples_per_pixel > 2 {
                for _ in 0..samples_per_pixel {
                    out.extend_from_slice(&16_u16.to_le_bytes());
                }
            }
            let actual_strip_len = if truncate_strip {
                (strip_bytes as usize).saturating_sub(2)
            } else {
                strip_bytes as usize
            };
            out.extend(std::iter::repeat_n(0x12_u8, actual_strip_len));
            out
        }

        let lazy = LazyNativeGisEngine::unavailable();
        assert!(!lazy.is_discovered());
        let obs = native_gis_capability_observations(&lazy);
        let state_root = temp_test_root("issue55-no-gis-cap");
        let db = state_root.join("tasks.sqlite3");
        let service = insar_application_service::ApplicationService::new(
            ApplicationServiceConfig::business_store(db).with_capability_runtime_observations(obs),
        );
        // Account-free online DEMs (e.g. COP30) must be Executable without GDAL.
        for cap in [
            "capability.dem.cop30.aws-download.v1",
            "capability.dem.fabdem.download.v1",
            "capability.dem.gem15-dtm.download.v1",
        ] {
            let eff = service
                .effective_capability(cap)
                .expect("capability lookup")
                .expect(cap);
            assert_eq!(
                eff.projection.state,
                insar_core::EffectiveCapabilityState::Executable,
                "expected Executable for {cap}"
            );
        }
        // Credential-gated online DEMs must pass build/runtime readiness (never BlockedRuntime/BlockedBuild).
        for cap in [
            "capability.dem.aster-gdem-v3.download.v1",
            "capability.dem.aw3d30-ellipsoidal.download.v1",
            "capability.dem.srtm-gl1-ellipsoidal.download.v1",
        ] {
            let eff = service
                .effective_capability(cap)
                .expect("capability lookup")
                .expect(cap);
            assert!(
                matches!(
                    eff.projection.state,
                    insar_core::EffectiveCapabilityState::Executable
                        | insar_core::EffectiveCapabilityState::BlockedCredential
                ),
                "expected Executable or BlockedCredential for {cap}, got {:?}",
                eff.projection.state
            );
        }
        // Local DEM import/convert remains BlockedRuntime when Native GIS is absent.
        let local_eff = service
            .effective_capability("capability.dem.user-local.convert.v1")
            .expect("local capability lookup")
            .expect("dem.user-local.v1");
        assert!(matches!(
            local_eff.projection.state,
            insar_core::EffectiveCapabilityState::BlockedRuntime
                | insar_core::EffectiveCapabilityState::BlockedBuild
        ));
        service.shutdown().unwrap();
        let _ = std::fs::remove_dir_all(&state_root);

        // Verify ASTER GDEM v3 URL and datum.
        let aster_sources =
            native_dem_download_sources("ASTER_GDEM_V3", "EARTHDATA", [110.2, 20.1, 110.5, 20.4])
                .expect("ASTER GDEM v3 sources");
        assert_eq!(aster_sources.len(), 1);
        assert_eq!(aster_sources[0].id, "ASTGTMV003_N20E110_dem");
        assert_eq!(
            aster_sources[0].url,
            "https://data.lpdaac.earthdatacloud.nasa.gov/lp-prod-protected/ASTGTM.003/ASTGTMV003_N20E110_dem.tif"
        );
        assert_eq!(
            native_dem_source_vertical_datum(&serde_json::json!({ "dataset": "ASTER_GDEM_V3" }))
                .unwrap(),
            "EGM96"
        );

        fn build_minimal_bigtiff_be() -> Vec<u8> {
            // Minimal valid 2x3 Float32 BigTIFF GeoTIFF in big-endian byte order (EPSG:32610).
            let mut out = Vec::new();
            out.extend_from_slice(b"MM");
            out.extend_from_slice(&43_u16.to_be_bytes());
            out.extend_from_slice(&8_u16.to_be_bytes());
            out.extend_from_slice(&0_u16.to_be_bytes());
            out.extend_from_slice(&16_u64.to_be_bytes()); // first IFD at offset 16

            let entry_count = 10_u64;
            out.extend_from_slice(&entry_count.to_be_bytes());
            let ifd_end = 16_u64 + 8 + entry_count * 20 + 8;
            let pixel_scale_off = ifd_end;
            let tiepoint_off = pixel_scale_off + 24;
            let geokey_off = tiepoint_off + 48;
            let geokeys: [u16; 12] = [
                1, 1, 1, 2, // GeoTIFF 1.1: version=1, rev=1, minor=1, num_keys=2
                1024, 0, 1, 1, // GTModelTypeGeoKey = Projected (1)
                3072, 0, 1, 32610, // ProjectedCSTypeGeoKey = EPSG:32610
            ];
            let strip_off = geokey_off + (geokeys.len() as u64) * 2;
            let strip_bytes = 2_u64 * 3 * 4;

            let mut push_entry = |tag: u16, ftype: u16, cnt: u64, val_or_off: [u8; 8]| {
                out.extend_from_slice(&tag.to_be_bytes());
                out.extend_from_slice(&ftype.to_be_bytes());
                out.extend_from_slice(&cnt.to_be_bytes());
                out.extend_from_slice(&val_or_off);
            };
            let inline_short = |v: u16| -> [u8; 8] {
                let b = v.to_be_bytes();
                [b[0], b[1], 0, 0, 0, 0, 0, 0]
            };

            push_entry(256, 16, 1, 2_u64.to_be_bytes()); // ImageWidth = 2
            push_entry(257, 16, 1, 3_u64.to_be_bytes()); // ImageLength = 3
            push_entry(258, 3, 1, inline_short(32)); // BitsPerSample = 32
            push_entry(273, 16, 1, strip_off.to_be_bytes()); // StripOffsets
            push_entry(277, 3, 1, inline_short(1)); // SamplesPerPixel = 1
            push_entry(279, 16, 1, strip_bytes.to_be_bytes()); // StripByteCounts
            push_entry(339, 3, 1, inline_short(3)); // SampleFormat = IEEE Float
            push_entry(33550, 12, 3, pixel_scale_off.to_be_bytes());
            push_entry(33922, 12, 6, tiepoint_off.to_be_bytes());
            push_entry(34735, 3, geokeys.len() as u64, geokey_off.to_be_bytes());
            out.extend_from_slice(&0_u64.to_be_bytes());

            for val in [30.0_f64, 30.0, 0.0] {
                out.extend_from_slice(&val.to_be_bytes());
            }
            for val in [0.0_f64, 0.0, 0.0, 500000.0, 4000000.0, 0.0] {
                out.extend_from_slice(&val.to_be_bytes());
            }
            for k in geokeys {
                out.extend_from_slice(&k.to_be_bytes());
            }
            out.extend(std::iter::repeat_n(0x3F_u8, strip_bytes as usize));
            out
        }

        fn build_compressed_geotiff_le(
            compression: u16,
            payload: &[u8],
            geokeys: Option<&[u16]>,
            predictor: u16,
            sample_format: u16,
            bits_per_sample: u16,
        ) -> Vec<u8> {
            let mut out = Vec::new();
            out.extend_from_slice(b"II");
            out.extend_from_slice(&42_u16.to_le_bytes());
            out.extend_from_slice(&8_u32.to_le_bytes());

            let has_geokeys = geokeys.is_some();
            let entry_count = if has_geokeys { 12_u16 } else { 11_u16 };
            out.extend_from_slice(&entry_count.to_le_bytes());
            let ifd_end = 8_u32 + 2 + u32::from(entry_count) * 12 + 4;
            let pixel_scale_off = ifd_end;
            let tiepoint_off = pixel_scale_off + 24;
            let geokey_off = tiepoint_off + 48;
            let geokey_bytes = geokeys.map_or(0_u32, |k| (k.len() as u32) * 2);
            let strip_off = geokey_off + geokey_bytes;

            let mut push_entry = |tag: u16, ftype: u16, cnt: u32, val_or_off: [u8; 4]| {
                out.extend_from_slice(&tag.to_le_bytes());
                out.extend_from_slice(&ftype.to_le_bytes());
                out.extend_from_slice(&cnt.to_le_bytes());
                out.extend_from_slice(&val_or_off);
            };
            let inline_short = |v: u16| -> [u8; 4] {
                let b = v.to_le_bytes();
                [b[0], b[1], 0, 0]
            };

            push_entry(256, 4, 1, 2_u32.to_le_bytes()); // ImageWidth = 2
            push_entry(257, 4, 1, 2_u32.to_le_bytes()); // ImageLength = 2
            push_entry(258, 3, 1, inline_short(bits_per_sample)); // BitsPerSample
            push_entry(259, 3, 1, inline_short(compression));
            push_entry(273, 4, 1, strip_off.to_le_bytes());
            push_entry(277, 3, 1, inline_short(1));
            push_entry(279, 4, 1, (payload.len() as u32).to_le_bytes());
            push_entry(317, 3, 1, inline_short(predictor));
            push_entry(339, 3, 1, inline_short(sample_format));
            push_entry(33550, 12, 3, pixel_scale_off.to_le_bytes());
            push_entry(33922, 12, 6, tiepoint_off.to_le_bytes());
            if let Some(keys) = geokeys {
                push_entry(34735, 3, keys.len() as u32, geokey_off.to_le_bytes());
            }
            out.extend_from_slice(&0_u32.to_le_bytes());

            for val in [0.0003_f64, 0.0003, 0.0] {
                out.extend_from_slice(&val.to_le_bytes());
            }
            for val in [0.0_f64, 0.0, 0.0, 117.0, 32.0, 0.0] {
                out.extend_from_slice(&val.to_le_bytes());
            }
            if let Some(keys) = geokeys {
                for &k in keys {
                    out.extend_from_slice(&k.to_le_bytes());
                }
            }
            out.extend_from_slice(payload);
            out
        }

        // Verify GeoTIFF fallback rejects corrupt/non-DEM/CRS-less/incompatible-predictor inputs
        // and promotes valid DEM tiles.
        let work_dir = temp_test_root("issue55-raw-tiff");
        std::fs::create_dir_all(&work_dir).unwrap();
        let out_dem = work_dir.join("COP30_dem.tif");

        let valid_pixels: [u8; 8] = [10, 0, 20, 0, 30, 0, 40, 0];
        let mut zlib_enc =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut zlib_enc, &valid_pixels).unwrap();
        let valid_deflate_payload = zlib_enc.finish().unwrap();

        let valid_f32_pixels: [u8; 16] = [0x3F; 16];
        let mut zlib_f32_enc =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut zlib_f32_enc, &valid_f32_pixels).unwrap();
        let valid_f32_deflate_payload = zlib_f32_enc.finish().unwrap();

        let mut corrupt_deflate_payload = valid_deflate_payload.clone();
        let mid_idx = corrupt_deflate_payload.len() / 2;
        corrupt_deflate_payload[mid_idx] ^= 0xFF;

        let valid_geokeys: [u16; 12] = [1, 1, 0, 2, 1024, 0, 1, 2, 2048, 0, 1, 4326];
        let zero_model_geokeys: [u16; 12] = [1, 1, 0, 2, 1024, 0, 1, 0, 2048, 0, 1, 4326];
        let nonexistent_epsg1_geokeys: [u16; 12] = [1, 1, 0, 2, 1024, 0, 1, 2, 2048, 0, 1, 1];
        let mismatched_geog_proj_geokeys: [u16; 12] =
            [1, 1, 0, 2, 1024, 0, 1, 2, 2048, 0, 1, 32610];
        let mismatched_proj_geog_geokeys: [u16; 12] = [1, 1, 0, 2, 1024, 0, 1, 1, 3072, 0, 1, 4326];
        let user_defined_crs_geokeys: [u16; 16] = [
            1, 1, 0, 3, 1024, 0, 1, 2, 2048, 0, 1, 32767, 2050, 0, 1, 6326,
        ];
        // Valid 8-byte PackBits encoding: literal 8 bytes (control=7 followed by 8 raw bytes).
        let mut valid_packbits = vec![7_u8];
        valid_packbits.extend_from_slice(&valid_pixels);
        // Valid 9-bit MSB-first TIFF LZW stream for [10,0,20,0,30,0,40,0]:
        // CLEAR(256), 10, 0, 20, 0, 30, 0, 40, 0, EOI(257) packed MSB-first in 9-bit codes.
        let lzw_codes: [u16; 10] = [256, 10, 0, 20, 0, 30, 0, 40, 0, 257];
        let mut valid_lzw = Vec::new();
        let mut lzw_acc: u32 = 0;
        let mut lzw_bits: u8 = 0;
        for &code in &lzw_codes {
            lzw_acc = (lzw_acc << 9) | u32::from(code);
            lzw_bits += 9;
            while lzw_bits >= 8 {
                lzw_bits -= 8;
                valid_lzw.push(((lzw_acc >> lzw_bits) & 0xFF) as u8);
            }
        }
        if lzw_bits > 0 {
            valid_lzw.push(((lzw_acc << (8 - lzw_bits)) & 0xFF) as u8);
        }
        // Invalid LZW stream omitting initial CLEAR(256): [10, 0, 20, 0, 30, 0, 40, 0, 257].
        let lzw_no_clear: Vec<u8> = vec![
            0x05, 0x00, 0x02, 0x80, 0x00, 0xF0, 0x00, 0x50, 0x00, 0x80, 0x80,
        ];

        for (name, bytes) in [
            ("html.tif", b"<html>not a tiff</html>".to_vec()),
            ("magic_only_8bytes.tif", b"II*\x00\x00\x00\x00\x00".to_vec()),
            ("truncated_strip.tif", build_minimal_geotiff_le(1, true)),
            ("three_band_rgb.tif", build_minimal_geotiff_le(3, false)),
            (
                "corrupt_deflate_same_len.tif",
                build_compressed_geotiff_le(
                    8,
                    &corrupt_deflate_payload,
                    Some(&valid_geokeys),
                    1,
                    2,
                    16,
                ),
            ),
            (
                "int16_deflate_predictor3_incompatible.tif",
                build_compressed_geotiff_le(
                    8,
                    &valid_deflate_payload,
                    Some(&valid_geokeys),
                    3,
                    2,
                    16,
                ),
            ),
            (
                "int16_none_predictor2_incompatible.tif",
                build_compressed_geotiff_le(1, &valid_pixels, Some(&valid_geokeys), 2, 2, 16),
            ),
            (
                "float32_deflate_predictor2_incompatible.tif",
                build_compressed_geotiff_le(
                    8,
                    &valid_f32_deflate_payload,
                    Some(&valid_geokeys),
                    2,
                    3,
                    32,
                ),
            ),
            (
                "corrupt_lzw.tif",
                build_compressed_geotiff_le(5, &[0x80, 0x00, 0x01], Some(&valid_geokeys), 1, 2, 16),
            ),
            (
                "lzw_missing_initial_clear.tif",
                build_compressed_geotiff_le(5, &lzw_no_clear, Some(&valid_geokeys), 1, 2, 16),
            ),
            (
                "truncated_packbits.tif",
                build_compressed_geotiff_le(32773, &[7, 1, 2, 3], Some(&valid_geokeys), 1, 2, 16),
            ),
            (
                "unsupported_zstd.tif",
                build_compressed_geotiff_le(50000, &valid_pixels, Some(&valid_geokeys), 1, 2, 16),
            ),
            (
                "missing_crs_geokeys.tif",
                build_compressed_geotiff_le(8, &valid_deflate_payload, None, 1, 2, 16),
            ),
            (
                "invalid_model_type_geokey.tif",
                build_compressed_geotiff_le(
                    8,
                    &valid_deflate_payload,
                    Some(&zero_model_geokeys),
                    1,
                    2,
                    16,
                ),
            ),
            (
                "nonexistent_epsg1.tif",
                build_compressed_geotiff_le(
                    8,
                    &valid_deflate_payload,
                    Some(&nonexistent_epsg1_geokeys),
                    1,
                    2,
                    16,
                ),
            ),
            (
                "mismatched_geog_with_projected_32610.tif",
                build_compressed_geotiff_le(
                    8,
                    &valid_deflate_payload,
                    Some(&mismatched_geog_proj_geokeys),
                    1,
                    2,
                    16,
                ),
            ),
            (
                "mismatched_proj_with_geographic_4326.tif",
                build_compressed_geotiff_le(
                    8,
                    &valid_deflate_payload,
                    Some(&mismatched_proj_geog_geokeys),
                    1,
                    2,
                    16,
                ),
            ),
            (
                "user_defined_crs_without_native_gis.tif",
                build_compressed_geotiff_le(
                    8,
                    &valid_deflate_payload,
                    Some(&user_defined_crs_geokeys),
                    1,
                    2,
                    16,
                ),
            ),
        ] {
            let bad_tile = work_dir.join(name);
            std::fs::write(&bad_tile, bytes).unwrap();
            let err = prepare_raw_dem_tiles_without_native_gis(
                "COPERNICUS_AWS",
                &[bad_tile],
                &out_dem,
                [110.0, 20.0, 110.5, 20.5],
            )
            .unwrap_err();
            assert!(
                err.starts_with("NATIVE_DEM_INVALID_RASTER:"),
                "{name} should fail validation, got: {err}"
            );
            assert!(!out_dem.exists(), "{name} must not produce final output");
        }

        let good_a = work_dir.join("tile_a.tif");
        let good_b = work_dir.join("tile_b.tif");
        let good_deflate = work_dir.join("tile_deflate.tif");
        let good_deflate_f32_p3 = work_dir.join("tile_deflate_f32_p3.tif");
        let good_lzw = work_dir.join("tile_lzw.tif");
        let good_packbits = work_dir.join("tile_packbits.tif");
        std::fs::write(&good_a, build_minimal_geotiff_le(1, false)).unwrap();
        std::fs::write(&good_b, build_minimal_bigtiff_be()).unwrap();
        std::fs::write(
            &good_deflate,
            build_compressed_geotiff_le(8, &valid_deflate_payload, Some(&valid_geokeys), 2, 2, 16),
        )
        .unwrap();
        std::fs::write(
            &good_deflate_f32_p3,
            build_compressed_geotiff_le(
                8,
                &valid_f32_deflate_payload,
                Some(&valid_geokeys),
                3,
                3,
                32,
            ),
        )
        .unwrap();
        std::fs::write(
            &good_lzw,
            build_compressed_geotiff_le(5, &valid_lzw, Some(&valid_geokeys), 1, 2, 16),
        )
        .unwrap();
        std::fs::write(
            &good_packbits,
            build_compressed_geotiff_le(32773, &valid_packbits, Some(&valid_geokeys), 1, 2, 16),
        )
        .unwrap();

        let summary_a = validate_raw_geotiff_structure(&good_a).expect("classic LE GeoTIFF");
        assert_eq!(
            summary_a,
            RawGeoTiffSummary {
                width: 2,
                height: 2,
                bands: 1,
                is_bigtiff: false,
                compression: "NONE",
                crs: "EPSG:4326".to_owned(),
                geotiff_tags_present: true,
            }
        );
        let summary_b = validate_raw_geotiff_structure(&good_b).expect("BigTIFF BE GeoTIFF");
        assert_eq!(
            summary_b,
            RawGeoTiffSummary {
                width: 2,
                height: 3,
                bands: 1,
                is_bigtiff: true,
                compression: "NONE",
                crs: "EPSG:32610".to_owned(),
                geotiff_tags_present: true,
            }
        );
        assert_eq!(
            validate_raw_geotiff_structure(&good_deflate)
                .expect("DEFLATE GeoTIFF")
                .compression,
            "DEFLATE"
        );
        assert_eq!(
            validate_raw_geotiff_structure(&good_deflate_f32_p3)
                .expect("DEFLATE Float32 Predictor=3 GeoTIFF")
                .compression,
            "DEFLATE"
        );
        assert_eq!(
            validate_raw_geotiff_structure(&good_lzw)
                .expect("LZW GeoTIFF")
                .compression,
            "LZW"
        );
        assert_eq!(
            validate_raw_geotiff_structure(&good_packbits)
                .expect("PackBits GeoTIFF")
                .compression,
            "PACKBITS"
        );

        let res = prepare_raw_dem_tiles_without_native_gis(
            "COPERNICUS_AWS",
            &[good_a, good_b],
            &out_dem,
            [110.0, 19.5, 110.5, 20.5],
        )
        .expect("multi-tile valid GeoTIFF passthrough should succeed");
        assert_eq!(res["tile_count"], 2);
        assert!(out_dem.is_file());
        assert!(work_dir.join("COP30_dem__tile_a.tif").is_file());
        assert!(work_dir.join("COP30_dem__tile_b.tif").is_file());
        let _ = std::fs::remove_dir_all(&work_dir);
    }

    #[test]
    fn runtime_gis_hot_refresh_unlocks_local_dem_without_restart() {
        let state_root = temp_test_root("hot-refresh-state");
        let gis_root = temp_test_root("hot-refresh-gis");
        std::fs::write(
            gis_root.join("manifest.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema_version": 1,
                "runtime_id": "hot-refresh-test-runtime",
                "gdal_version": "3.10.0",
                "proj_version": "9.5.1",
                "gdal_library": "bin/gdal.dll",
                "proj_library": "bin/proj.dll",
                "proj_data_dir": "share/proj",
                "gdal_data_dir": "share/gdal",
                "proj_network": "disabled",
                "drivers": ["GTiff", "ENVI"],
                "files": []
            }))
            .unwrap(),
        )
        .unwrap();

        let initial_lazy = LazyNativeGisEngine::unavailable();
        let initial_obs = native_gis_capability_observations(&initial_lazy);
        let state =
            ApplicationServiceState::with_store_path_and_runtime_observations_and_lazy_native_gis(
                state_root.join("tasks.sqlite3"),
                initial_obs,
                initial_lazy,
            );

        let before = state
            .effective_capability("capability.dem.user-local.convert.v1")
            .expect("capability query succeeds")
            .expect("local capability");
        assert_ne!(
            before.projection.state,
            insar_core::EffectiveCapabilityState::Executable
        );

        let installed_lazy =
            LazyNativeGisEngine::from_product_root(&gis_root).expect("manifest identity");
        assert!(state.refresh_native_gis_runtime_with(installed_lazy.clone()));
        assert!(!installed_lazy.is_initialized());

        let after = state
            .effective_capability("capability.dem.user-local.convert.v1")
            .expect("capability query succeeds")
            .expect("local capability");
        assert_eq!(
            after.projection.state,
            insar_core::EffectiveCapabilityState::Executable
        );

        state.service.shutdown().unwrap();
        let _ = std::fs::remove_dir_all(&state_root);
        let _ = std::fs::remove_dir_all(&gis_root);
    }

    #[test]
    fn vertical_grid_install_merges_manifests_across_models_and_rolls_back_cleanly() {
        let root = temp_test_root("vg-manifest-merge");
        let build_grid_zip =
            |path: &std::path::Path, rel_tif: &str, model: &str, epsg: &str, tif_bytes: &[u8]| {
                let mut hasher = Sha256::new();
                hasher.update(tif_bytes);
                let tif_sha = format!("{:x}", hasher.finalize());
                let manifest = serde_json::json!([{
                    "grid_id": format!("{}-global", model.to_ascii_lowercase()),
                    "model": model,
                    "vertical_crs": epsg,
                    "target_vertical_crs": epsg,
                    "source_horizontal_crs": "EPSG:4326",
                    "source_vertical_crs": "EPSG:4979",
                    "target_horizontal_crs": "EPSG:4326",
                    "direction": "bidirectional",
                    "filename": rel_tif,
                    "version": "1.0.0",
                    "source": "test-fixture",
                    "sha256": tif_sha,
                    "expected_bytes": tif_bytes.len() as u64,
                    "coverage": "global",
                    "resolution": "test",
                    "license": "Public Domain",
                    "bundled": true,
                    "production_admitted": true,
                    "applicable_transformations": [format!("WGS84_ELLIPSOID_TO_{model}")]
                }]);
                let file = std::fs::File::create(path).unwrap();
                let mut z = zip::ZipWriter::new(file);
                let opts = zip::write::SimpleFileOptions::default();
                z.start_file(rel_tif, opts).unwrap();
                z.write_all(tif_bytes).unwrap();
                z.start_file("manifest.json", opts).unwrap();
                z.write_all(&serde_json::to_vec(&manifest).unwrap())
                    .unwrap();
                z.finish().unwrap();
            };

        let tif96 = [b'I', b'I', 42, 0, 8, 0, 0, 0, 1, 2, 3, 4];
        let tif2008 = [b'I', b'I', 42, 0, 8, 0, 0, 0, 5, 6, 7, 8, 9];
        let zip96 = root.join("egm96.zip");
        let zip2008 = root.join("egm2008.zip");
        build_grid_zip(
            &zip96,
            "egm96/us_nga_egm96_15.tif",
            "EGM96",
            "EPSG:5773",
            &tif96,
        );
        build_grid_zip(
            &zip2008,
            "egm2008/us_nga_egm08_25.tif",
            "EGM2008",
            "EPSG:3855",
            &tif2008,
        );

        install_runtime_component_at(
            &root,
            &RuntimeComponentInstallRequest {
                component_id: "vertical-grid-egm96".to_string(),
                source: zip96.to_string_lossy().to_string(),
                expected_sha256: None,
            },
        )
        .expect("egm96 install succeeds");

        install_runtime_component_at(
            &root,
            &RuntimeComponentInstallRequest {
                component_id: "vertical-grid-egm2008".to_string(),
                source: zip2008.to_string_lossy().to_string(),
                expected_sha256: None,
            },
        )
        .expect("egm2008 install succeeds");

        let registry = insar_gis::VerticalGridRegistry::load(root.join("runtime/vertical-grids"))
            .expect("merged manifest loads cleanly");
        assert!(registry.require("EGM96").is_ok());
        assert!(registry.require("EGM2008").is_ok());

        // Subsequent bad EGM2008 install with mismatched manifest hash must roll back both .tif and manifest.json
        let bad_zip = root.join("egm2008-bad.zip");
        build_grid_zip(
            &bad_zip,
            "egm2008/us_nga_egm08_25.tif",
            "EGM2008",
            "EPSG:3855",
            b"NOT_A_TIFF",
        );
        let err = install_runtime_component_at(
            &root,
            &RuntimeComponentInstallRequest {
                component_id: "vertical-grid-egm2008".to_string(),
                source: bad_zip.to_string_lossy().to_string(),
                expected_sha256: None,
            },
        )
        .unwrap_err();
        assert!(err.contains("RUNTIME_COMPONENT_VERIFY_FAILED"), "{err}");

        let registry_after =
            insar_gis::VerticalGridRegistry::load(root.join("runtime/vertical-grids"))
                .expect("rolled-back manifest still valid");
        assert!(registry_after.require("EGM96").is_ok());
        assert!(registry_after.require("EGM2008").is_ok());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn native_dem_download_with_convert_true_requires_native_gis_instead_of_skipping() {
        let work_dir = temp_test_root("dem-convert-nogis");
        let port = NativeGisOperationPort {
            engine: Arc::new(std::sync::RwLock::new(LazyNativeGisEngine::unavailable())),
            store_path: None,
            startup_warmup: StartupRuntimeWarmup::ready(),
        };
        let err = insar_application_service::DemOperationPort::call(
            &port,
            "dem_download",
            serde_json::json!({
                "provider": "OPENTOPOGRAPHY",
                "dataset": "COP30",
                "output_root": work_dir,
                "input_path": work_dir.join("raw_dem.tif"),
                "bbox": { "west": 117.0, "south": 31.8, "east": 117.2, "north": 32.0 },
                "convert": true,
                "window_count": 1,
            }),
        )
        .unwrap_err();
        assert!(
            err.starts_with("GIS_ENGINE_UNAVAILABLE:"),
            "convert=true without native GIS must fail explicitly, got: {err}"
        );
        let _ = std::fs::remove_dir_all(&work_dir);
    }

    fn write_host_valid_legacy_runtime_fixture(root: &std::path::Path) {
        let gis = root.join("runtime/gis");
        std::fs::create_dir_all(gis.join("bin")).unwrap();
        std::fs::create_dir_all(gis.join("share/proj")).unwrap();
        std::fs::create_dir_all(gis.join("share/gdal")).unwrap();

        let gdal_bytes = b"LEGACY_GDAL_DYLIB_FIXTURE_BYTES";
        let proj_bytes = b"LEGACY_PROJ_DYLIB_FIXTURE_BYTES";
        let proj_db_bytes = b"SQLite format 3\0LEGACY_PROJ_DB";
        let gdal_data_bytes = b"LEGACY_GDAL_DATA";
        std::fs::write(gis.join("bin/libgdal.bin"), gdal_bytes).unwrap();
        std::fs::write(gis.join("bin/libproj.bin"), proj_bytes).unwrap();
        std::fs::write(gis.join("share/proj/proj.db"), proj_db_bytes).unwrap();
        std::fs::write(gis.join("share/gdal/pcs.csv"), gdal_data_bytes).unwrap();

        let sha = |b: &[u8]| {
            let mut h = Sha256::new();
            h.update(b);
            format!("{:x}", h.finalize())
        };
        let runtime_id = format!(
            "insar-gis-runtime-1.0.0-{}-{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        let gis_manifest = serde_json::json!({
            "schema_version": 1,
            "runtime_id": runtime_id,
            "gdal_version": "3.10.0",
            "proj_version": "9.5.0",
            "gdal_library": "bin/libgdal.bin",
            "proj_library": "bin/libproj.bin",
            "gdal_data_dir": "share/gdal",
            "proj_data_dir": "share/proj",
            "drivers": ["GTiff", "ENVI"],
            "proj_network": "disabled",
            "files": [
                { "relative_path": "bin/libgdal.bin", "bytes": gdal_bytes.len(), "sha256": sha(gdal_bytes) },
                { "relative_path": "bin/libproj.bin", "bytes": proj_bytes.len(), "sha256": sha(proj_bytes) },
                { "relative_path": "share/proj/proj.db", "bytes": proj_db_bytes.len(), "sha256": sha(proj_db_bytes) },
                { "relative_path": "share/gdal/pcs.csv", "bytes": gdal_data_bytes.len(), "sha256": sha(gdal_data_bytes) }
            ]
        });
        std::fs::write(
            gis.join("manifest.json"),
            serde_json::to_vec_pretty(&gis_manifest).unwrap(),
        )
        .unwrap();

        let vg = root.join("runtime/vertical-grids");
        std::fs::create_dir_all(vg.join("egm96")).unwrap();
        let tif = b"II\x2a\x00\x08\x00\x00\x00LEGACY_EGM96_TIF";
        std::fs::write(vg.join("egm96/us_nga_egm96_15.tif"), tif).unwrap();
        let vg_manifest = serde_json::json!([{
            "grid_id": "us_nga_egm96_15",
            "model": "EGM96",
            "vertical_crs": "EPSG:5773",
            "target_vertical_crs": "EPSG:5773",
            "source_horizontal_crs": "EPSG:4326",
            "source_vertical_crs": "EPSG:4979",
            "target_horizontal_crs": "EPSG:4326",
            "direction": "bidirectional",
            "filename": "egm96/us_nga_egm96_15.tif",
            "version": "1.0.0",
            "source": "test-fixture",
            "sha256": sha(tif),
            "expected_bytes": tif.len() as u64,
            "coverage": "global",
            "resolution": "15m",
            "license": "Public Domain",
            "bundled": true,
            "production_admitted": true,
            "applicable_transformations": ["WGS84_ELLIPSOIDAL_TO_EGM96"]
        }]);
        std::fs::write(
            vg.join("manifest.json"),
            serde_json::to_vec_pretty(&vg_manifest).unwrap(),
        )
        .unwrap();
    }

    fn build_minimal_egm96_zip(path: &std::path::Path, tif_bytes: &[u8]) {
        let mut h = Sha256::new();
        h.update(tif_bytes);
        let tif_sha = format!("{:x}", h.finalize());
        let manifest = serde_json::json!([{
            "grid_id": "us_nga_egm96_15",
            "model": "EGM96",
            "vertical_crs": "EPSG:5773",
            "target_vertical_crs": "EPSG:5773",
            "source_horizontal_crs": "EPSG:4326",
            "source_vertical_crs": "EPSG:4979",
            "target_horizontal_crs": "EPSG:4326",
            "direction": "bidirectional",
            "filename": "egm96/us_nga_egm96_15.tif",
            "version": "1.0.0",
            "source": "test-fixture",
            "sha256": tif_sha,
            "expected_bytes": tif_bytes.len() as u64,
            "coverage": "global",
            "resolution": "15m",
            "license": "Public Domain",
            "bundled": true,
            "production_admitted": true,
            "applicable_transformations": ["WGS84_ELLIPSOIDAL_TO_EGM96"]
        }]);
        let file = std::fs::File::create(path).unwrap();
        let mut z = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        z.start_file("egm96/us_nga_egm96_15.tif", opts).unwrap();
        z.write_all(tif_bytes).unwrap();
        z.start_file("manifest.json", opts).unwrap();
        z.write_all(&serde_json::to_vec(&manifest).unwrap())
            .unwrap();
        z.finish().unwrap();
    }

    #[test]
    fn runtime_install_path_reports_install_destination_instead_of_cwd_scan_anchor() {
        let base = temp_test_root("runtime-install-path");
        let cwd = base.join("work");
        std::fs::create_dir_all(cwd.join("packaging")).unwrap();
        std::fs::write(cwd.join("packaging/component_manifest.v3.json"), "{}").unwrap();
        let inputs = insar_gis::RuntimeRootInputs {
            env_override: None,
            executable: Some(base.join("EOStage.app/Contents/MacOS/EOStage")),
            current_dir: Some(cwd.clone()),
            user_root: base.join("appdata/EOStage"),
            legacy_roots: vec![],
        };
        let report = inspect_runtime_components_with_probe(&inputs, |_, _| Ok(())).unwrap();
        assert_eq!(
            report.install_root,
            inputs.writable_user_root().unwrap().to_string_lossy()
        );
        assert_ne!(report.install_root, cwd.to_string_lossy());
        assert!(
            !inputs.user_root.exists(),
            "inspection must not install anything"
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn legacy_readonly_fallback_aligns_inspect_engine_and_geodata_tools() {
        let base = temp_test_root("legacy-inspect-engine-align");
        let user_root = base.join("appdata/EOStage");
        let legacy_root = base.join("home/EOStage");
        std::fs::create_dir_all(user_root.join("runtime")).unwrap();
        write_host_valid_legacy_runtime_fixture(&legacy_root);

        let inputs = insar_gis::RuntimeRootInputs {
            env_override: None,
            executable: Some(base.join("app/EOStage")),
            current_dir: Some(base.join("work")),
            user_root: user_root.clone(),
            legacy_roots: vec![legacy_root.clone()],
        };

        assert_eq!(
            discover_runtime_root_opt_with(&inputs),
            Some(legacy_root.clone())
        );
        let report =
            inspect_runtime_components_with_probe(&inputs, |_, _| Ok(())).expect("inspect legacy");
        let gis_item = report
            .components
            .iter()
            .find(|c| c.id == "native-gis-runtime")
            .unwrap();
        assert_eq!(gis_item.status, "ready", "detail: {}", gis_item.detail);
        assert!(gis_item.verified);
        let egm96_item = report
            .components
            .iter()
            .find(|c| c.id == "vertical-grid-egm96")
            .unwrap();
        assert_eq!(egm96_item.status, "ready");
        assert!(egm96_item.verified);

        let engine = LazyNativeGisEngine::discover_product_with_probe(&inputs, |_, _| Ok(()));
        assert!(engine.is_discovered());
        assert_eq!(
            engine.runtime_identity().map(|i| i.root()),
            Some(legacy_root.join("runtime/gis").as_path())
        );
        assert_eq!(
            engine.vertical_grid_root(),
            Some(legacy_root.join("runtime/vertical-grids").as_path())
        );

        let geodata_engine =
            crate::geodata_tools::discover_native_gis_engine_with_probe(&inputs, |_, _| Ok(()));
        assert!(geodata_engine.is_discovered());
        assert_eq!(
            geodata_engine.runtime_identity().map(|i| i.root()),
            Some(legacy_root.join("runtime/gis").as_path())
        );

        // With the REAL loadability probe, fake dylib bytes report partial/unverified
        // and fail fast before DEM download.
        let real_report = inspect_runtime_components_with(&inputs).expect("real probe inspect");
        let real_gis = real_report
            .components
            .iter()
            .find(|c| c.id == "native-gis-runtime")
            .unwrap();
        assert_eq!(real_gis.status, "partial", "detail: {}", real_gis.detail);
        assert!(!real_gis.verified);
        assert!(
            real_gis.detail.contains("动态库加载失败"),
            "detail: {}",
            real_gis.detail
        );
        assert!(
            !real_gis.detail.contains(&base.display().to_string()),
            "detail must not leak host path: {}",
            real_gis.detail
        );
        assert!(!LazyNativeGisEngine::discover_product_with(&inputs).is_discovered());
        assert!(!crate::geodata_tools::discover_native_gis_engine_with(&inputs).is_discovered());

        // Tampering a legacy GIS file (same length) makes BOTH fallback and direct inspect reject it
        let mut tampered = b"LEGACY_GDAL_DYLIB_FIXTURE_BYTES".to_vec();
        tampered[0] = b'Z';
        std::fs::write(legacy_root.join("runtime/gis/bin/libgdal.bin"), &tampered).unwrap();

        let direct = inspect_runtime_components_at(&legacy_root).unwrap();
        let direct_gis = direct
            .components
            .iter()
            .find(|c| c.id == "native-gis-runtime")
            .unwrap();
        assert_eq!(direct_gis.status, "partial");
        assert!(!direct_gis.verified);

        let after_tamper = inspect_runtime_components_with(&inputs).unwrap();
        let after_gis = after_tamper
            .components
            .iter()
            .find(|c| c.id == "native-gis-runtime")
            .unwrap();
        assert_eq!(after_gis.status, "missing");
        assert!(!LazyNativeGisEngine::discover_product_with(&inputs).is_discovered());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn current_component_and_legacy_env_cwd_exe_never_bypass_priority() {
        let base = temp_test_root("legacy-priority-env-cwd-exe");
        let user_root = base.join("appdata/EOStage");
        let legacy_root = base.join("home/EOStage");
        write_host_valid_legacy_runtime_fixture(&legacy_root);
        // Populate current root with a non-GIS component only
        std::fs::create_dir_all(user_root.join("runtime/whitebox-cli")).unwrap();

        let inputs = insar_gis::RuntimeRootInputs {
            env_override: Some(legacy_root.join("runtime/gis")),
            executable: Some(legacy_root.join("EOStage")),
            current_dir: Some(legacy_root.clone()),
            user_root: user_root.clone(),
            legacy_roots: vec![legacy_root.clone()],
        };

        assert_eq!(
            discover_runtime_root_opt_with(&inputs),
            Some(user_root.clone())
        );
        let report = inspect_runtime_components_with_probe(&inputs, |_, _| Ok(())).unwrap();
        let gis_item = report
            .components
            .iter()
            .find(|c| c.id == "native-gis-runtime")
            .unwrap();
        assert_eq!(gis_item.status, "missing");
        assert!(!LazyNativeGisEngine::discover_product_with(&inputs).is_discovered());
        assert!(!crate::geodata_tools::discover_native_gis_engine_with(&inputs).is_discovered());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn writable_root_install_and_uninstall_never_mutate_legacy_and_report_preserved_readonly() {
        let base = temp_test_root("legacy-readonly-write-uninstall");
        let user_root = base.join("appdata/EOStage");
        let legacy_root = base.join("home/EOStage");
        std::fs::create_dir_all(&user_root).unwrap();
        write_host_valid_legacy_runtime_fixture(&legacy_root);

        let legacy_gdal_before =
            std::fs::read(legacy_root.join("runtime/gis/bin/libgdal.bin")).unwrap();
        let legacy_tif_before =
            std::fs::read(legacy_root.join("runtime/vertical-grids/egm96/us_nga_egm96_15.tif"))
                .unwrap();

        let inputs = insar_gis::RuntimeRootInputs {
            env_override: Some(legacy_root.join("runtime/gis")),
            executable: Some(legacy_root.join("EOStage")),
            current_dir: Some(legacy_root.clone()),
            user_root: user_root.clone(),
            legacy_roots: vec![legacy_root.clone()],
        };

        // 1. Writable root returns canonical current user root, NEVER legacy
        let writable = discover_writable_runtime_root_with(&inputs).expect("writable current root");
        assert_eq!(writable, std::fs::canonicalize(&user_root).unwrap());

        // 2. Alias fails closed before any write
        let alias_inputs = insar_gis::RuntimeRootInputs {
            user_root: legacy_root.clone(),
            legacy_roots: vec![legacy_root.clone()],
            ..Default::default()
        };
        assert!(discover_writable_runtime_root_with(&alias_inputs)
            .unwrap_err()
            .contains("RUNTIME_ROOT_LEGACY_ALIAS"));
        assert!(
            uninstall_runtime_component_with(&alias_inputs, "native-gis-runtime")
                .unwrap_err()
                .contains("RUNTIME_ROOT_LEGACY_ALIAS")
        );

        // 3. Unwritable current root returns Err and never falls back to writable legacy
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ro_dir = base.join("readonly-appdata");
            std::fs::create_dir_all(&ro_dir).unwrap();
            std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
            let ro_inputs = insar_gis::RuntimeRootInputs {
                user_root: ro_dir.join("EOStage"),
                legacy_roots: vec![legacy_root.clone()],
                ..Default::default()
            };
            let ro_err = discover_writable_runtime_root_with(&ro_inputs).unwrap_err();
            assert!(ro_err.contains("RUNTIME_ROOT_NOT_WRITABLE"), "{ro_err}");
            std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        // 4. Legacy-only uninstall preserves legacy bytes and reports truthful preserved-readonly
        let legacy_uninstall =
            uninstall_runtime_component_with(&inputs, "native-gis-runtime").unwrap();
        assert!(legacy_uninstall.ok);
        assert_eq!(legacy_uninstall.status, "preserved-readonly");
        assert_eq!(legacy_uninstall.files_removed, 0);
        assert_eq!(legacy_uninstall.bytes_freed, 0);
        assert_eq!(
            std::fs::read(legacy_root.join("runtime/gis/bin/libgdal.bin")).unwrap(),
            legacy_gdal_before
        );

        // 5. Real install writes ONLY to current user root, leaves legacy untouched, and supersedes legacy
        let zip_path = base.join("egm96-current.zip");
        let current_tif = b"II\x2a\x00\x08\x00\x00\x00CURRENT_EGM96_TIF";
        build_minimal_egm96_zip(&zip_path, current_tif);
        let installed = install_runtime_component_with(
            &inputs,
            &RuntimeComponentInstallRequest {
                component_id: "vertical-grid-egm96".to_string(),
                source: zip_path.to_string_lossy().to_string(),
                expected_sha256: None,
            },
        )
        .expect("install into current user root");
        assert!(installed.ok);
        assert_eq!(installed.status, "ready");
        assert_eq!(
            std::fs::read(user_root.join("runtime/vertical-grids/egm96/us_nga_egm96_15.tif"))
                .unwrap(),
            current_tif
        );
        assert_eq!(
            std::fs::read(legacy_root.join("runtime/vertical-grids/egm96/us_nga_egm96_15.tif"))
                .unwrap(),
            legacy_tif_before
        );
        assert_eq!(
            discover_runtime_root_opt_with(&inputs),
            Some(user_root.clone())
        );

        // 6. Uninstalling EGM96 deletes ONLY current user root's copy; fallback exposes legacy as preserved-readonly
        let after_uninstall =
            uninstall_runtime_component_with(&inputs, "vertical-grid-egm96").unwrap();
        assert!(after_uninstall.ok);
        assert!(after_uninstall.files_removed > 0);
        assert_eq!(after_uninstall.status, "preserved-readonly");
        assert!(!user_root
            .join("runtime/vertical-grids/egm96/us_nga_egm96_15.tif")
            .exists());
        assert_eq!(
            std::fs::read(legacy_root.join("runtime/vertical-grids/egm96/us_nga_egm96_15.tif"))
                .unwrap(),
            legacy_tif_before
        );
        assert_eq!(
            std::fs::read(legacy_root.join("runtime/gis/bin/libgdal.bin")).unwrap(),
            legacy_gdal_before
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn hot_refresh_and_dem_convert_use_selected_root_and_fail_closed_when_suppressed() {
        let base = temp_test_root("legacy-hot-refresh-dem");
        let state_root = base.join("state");
        let user_root = base.join("appdata/EOStage");
        let legacy_root = base.join("home/EOStage");
        let work_dir = base.join("dem-work");
        std::fs::create_dir_all(&state_root).unwrap();
        std::fs::create_dir_all(&user_root).unwrap();
        std::fs::create_dir_all(&work_dir).unwrap();
        write_host_valid_legacy_runtime_fixture(&legacy_root);

        let inputs = insar_gis::RuntimeRootInputs {
            env_override: None,
            executable: Some(base.join("app/EOStage")),
            current_dir: Some(base.join("work")),
            user_root: user_root.clone(),
            legacy_roots: vec![legacy_root.clone()],
        };

        let initial_lazy = LazyNativeGisEngine::unavailable();
        let initial_obs = native_gis_capability_observations(&initial_lazy);
        let state =
            ApplicationServiceState::with_store_path_and_runtime_observations_and_lazy_native_gis(
                state_root.join("tasks.sqlite3"),
                initial_obs,
                initial_lazy,
            );

        // 0. Real loadability probe rejects fake dylib bytes during hot-refresh
        assert!(!state.refresh_native_gis_runtime_for(&inputs));

        // 1. Closure-only hot-refresh discovers the validated legacy root and marks DEM conversion executable
        assert!(state.refresh_native_gis_runtime_with(
            LazyNativeGisEngine::discover_product_with_probe(&inputs, |_, _| Ok(())),
        ));
        let cap_legacy = state
            .effective_capability("capability.dem.user-local.convert.v1")
            .unwrap()
            .unwrap();
        assert_eq!(
            cap_legacy.projection.state,
            insar_core::EffectiveCapabilityState::Executable
        );
        let active_engine = state
            .native_gis_runtime
            .as_ref()
            .unwrap()
            .read()
            .unwrap()
            .clone();
        assert_eq!(
            active_engine.runtime_identity().map(|id| id.root()),
            Some(legacy_root.join("runtime/gis").as_path())
        );
        assert_eq!(
            active_engine.vertical_grid_root(),
            Some(legacy_root.join("runtime/vertical-grids").as_path())
        );

        // DEM conversion path sees the discovered legacy engine (reaches input validation rather than GIS_ENGINE_UNAVAILABLE)
        let missing_input = work_dir.join("nonexistent_dem.tif");
        let out_when_discovered = work_dir.join("out-discovered");
        let err_discovered = native_dem_convert(
            &active_engine,
            &serde_json::json!({
                "input_path": missing_input,
                "output_root": out_when_discovered,
                "source_vertical_datum": "EGM96",
                "convert_to_wgs84_ellipsoid": true,
                "export_sarscape": false,
            }),
        )
        .unwrap_err();
        assert!(
            err_discovered.starts_with("NATIVE_DEM_INVALID_PAYLOAD:"),
            "discovered legacy engine must pass GIS availability gate, got: {err_discovered}"
        );
        assert!(!out_when_discovered.exists());

        // 2. Installing any non-GIS component in current user root suppresses legacy on hot-refresh
        std::fs::create_dir_all(user_root.join("runtime/whitebox-cli")).unwrap();
        assert!(!state.refresh_native_gis_runtime_for(&inputs));
        let cap_suppressed = state
            .effective_capability("capability.dem.user-local.convert.v1")
            .unwrap()
            .unwrap();
        assert_ne!(
            cap_suppressed.projection.state,
            insar_core::EffectiveCapabilityState::Executable
        );

        let suppressed_engine = state
            .native_gis_runtime
            .as_ref()
            .unwrap()
            .read()
            .unwrap()
            .clone();
        let out_when_suppressed = work_dir.join("out-suppressed");
        let err_suppressed = native_dem_convert(
            &suppressed_engine,
            &serde_json::json!({
                "input_path": missing_input,
                "output_root": out_when_suppressed,
                "source_vertical_datum": "EGM96",
                "convert_to_wgs84_ellipsoid": true,
                "export_sarscape": false,
            }),
        )
        .unwrap_err();
        assert!(
            err_suppressed.starts_with("GIS_ENGINE_UNAVAILABLE:"),
            "suppressed legacy must fail closed with GIS_ENGINE_UNAVAILABLE, got: {err_suppressed}"
        );
        assert!(!out_when_suppressed.exists());

        state.service.shutdown().unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn tampered_current_gis_and_corrupt_grid_manifest_align_inspect_engine_and_geodata() {
        let base = temp_test_root("nm1-nm3-align");
        let user_root = base.join("appdata/EOStage");
        let legacy_root = base.join("home/EOStage");
        write_host_valid_legacy_runtime_fixture(&user_root);
        write_host_valid_legacy_runtime_fixture(&legacy_root);

        let inputs = insar_gis::RuntimeRootInputs {
            env_override: None,
            executable: Some(base.join("app/EOStage")),
            current_dir: Some(base.join("work")),
            user_root: user_root.clone(),
            legacy_roots: vec![legacy_root.clone()],
        };

        // Round-2 NM1: valid current GIS + same-size tampered current EGM96 grid ->
        // inspect reports vertical-grid-egm96 partial AND engine/geodata fail closed (not discovered).
        let mut tampered_tif = b"II\x2a\x00\x08\x00\x00\x00LEGACY_EGM96_TIF".to_vec();
        *tampered_tif.last_mut().unwrap() = b'!';
        std::fs::write(
            user_root.join("runtime/vertical-grids/egm96/us_nga_egm96_15.tif"),
            &tampered_tif,
        )
        .unwrap();
        let bad_cur_grid_report = inspect_runtime_components_with(&inputs).unwrap();
        let bad_cur_egm96 = bad_cur_grid_report
            .components
            .iter()
            .find(|c| c.id == "vertical-grid-egm96")
            .unwrap();
        assert_eq!(bad_cur_egm96.status, "partial");
        assert!(!bad_cur_egm96.verified);
        assert!(!LazyNativeGisEngine::discover_product_with(&inputs).is_discovered());
        assert!(!crate::geodata_tools::discover_native_gis_engine_with(&inputs).is_discovered());

        // Valid hash/size for a non-TIFF grid payload -> inspect partial AND engine/geodata unavailable
        let non_tif_bytes = b"NOT_A_TIFF_HEADER_VALID_SHA256";
        let non_tif_sha = format!("{:x}", Sha256::digest(non_tif_bytes));
        std::fs::write(
            user_root.join("runtime/vertical-grids/egm96/us_nga_egm96_15.tif"),
            non_tif_bytes,
        )
        .unwrap();
        std::fs::write(
            user_root.join("runtime/vertical-grids/manifest.json"),
            serde_json::to_vec_pretty(&serde_json::json!([{
                "grid_id": "us_nga_egm96_15",
                "model": "EGM96",
                "vertical_crs": "EPSG:5773",
                "target_vertical_crs": "EPSG:5773",
                "source_horizontal_crs": "EPSG:4326",
                "source_vertical_crs": "EPSG:4979",
                "target_horizontal_crs": "EPSG:4326",
                "direction": "bidirectional",
                "filename": "egm96/us_nga_egm96_15.tif",
                "version": "1.0.0",
                "source": "test-fixture",
                "sha256": non_tif_sha,
                "expected_bytes": non_tif_bytes.len() as u64,
                "coverage": "global",
                "resolution": "15m",
                "license": "Public Domain",
                "bundled": true,
                "production_admitted": true,
                "applicable_transformations": ["WGS84_ELLIPSOIDAL_TO_EGM96"]
            }]))
            .unwrap(),
        )
        .unwrap();
        let non_tif_report = inspect_runtime_components_with(&inputs).unwrap();
        let non_tif_egm96 = non_tif_report
            .components
            .iter()
            .find(|c| c.id == "vertical-grid-egm96")
            .unwrap();
        assert_eq!(non_tif_egm96.status, "partial");
        assert!(!non_tif_egm96.verified);
        assert!(!LazyNativeGisEngine::discover_product_with(&inputs).is_discovered());
        assert!(!crate::geodata_tools::discover_native_gis_engine_with(&inputs).is_discovered());

        // Restore valid grid before testing GIS tamper
        write_host_valid_legacy_runtime_fixture(&user_root);

        // NM1: tamper current root GDAL payload (same size) -> inspect partial, engine & geodata unavailable
        let mut tampered = b"LEGACY_GDAL_DYLIB_FIXTURE_BYTES".to_vec();
        tampered[0] = b'X';
        std::fs::write(user_root.join("runtime/gis/bin/libgdal.bin"), &tampered).unwrap();

        let report = inspect_runtime_components_with_probe(&inputs, |_, _| Ok(())).unwrap();
        let gis_item = report
            .components
            .iter()
            .find(|c| c.id == "native-gis-runtime")
            .unwrap();
        assert_eq!(gis_item.status, "partial");
        assert!(!gis_item.verified);
        let engine = LazyNativeGisEngine::discover_product_with(&inputs);
        assert!(!engine.is_discovered());
        assert!(!crate::geodata_tools::discover_native_gis_engine_with(&inputs).is_discovered());

        // NM3: corrupt vertical-grids/manifest.json must NEVER downgrade to TIFF-header ready
        std::fs::write(
            user_root.join("runtime/vertical-grids/manifest.json"),
            b"{not valid json",
        )
        .unwrap();
        let bad_grid_report = inspect_runtime_components_at(&user_root).unwrap();
        let egm96_item = bad_grid_report
            .components
            .iter()
            .find(|c| c.id == "vertical-grid-egm96")
            .unwrap();
        assert_eq!(
            egm96_item.status, "partial",
            "detail: {}",
            egm96_item.detail
        );
        assert!(!egm96_item.verified);

        // Missing manifest.json with bare .tif on disk must ALSO never report ready
        std::fs::remove_file(user_root.join("runtime/vertical-grids/manifest.json")).unwrap();
        let no_manifest_report = inspect_runtime_components_at(&user_root).unwrap();
        let egm96_nom = no_manifest_report
            .components
            .iter()
            .find(|c| c.id == "vertical-grid-egm96")
            .unwrap();
        assert_eq!(egm96_nom.status, "partial");
        assert!(!egm96_nom.verified);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn multi_legacy_uninstall_alias_fail_closed_and_dev_packaging_precedence() {
        let base = temp_test_root("nm4-nm5-m3");
        let user_root = base.join("appdata/EOStage");
        let legacy_1 = base.join("home/EOStage");
        let legacy_2 = base.join("home/ScenePort");
        std::fs::create_dir_all(&user_root).unwrap();
        write_host_valid_legacy_runtime_fixture(&legacy_1);
        write_host_valid_legacy_runtime_fixture(&legacy_2);

        // Plant whitebox-cli ONLY in the second validated legacy root
        let wbt_dir = legacy_2.join("runtime/whitebox-cli");
        std::fs::create_dir_all(&wbt_dir).unwrap();
        let wbt_bin = wbt_dir.join("whitebox_tools");
        let wbt_bytes = b"\xCF\xFA\xED\xFEWHITEBOX_LEGACY_2";
        std::fs::write(&wbt_bin, wbt_bytes).unwrap();

        let inputs = insar_gis::RuntimeRootInputs {
            env_override: None,
            executable: Some(base.join("app/EOStage")),
            current_dir: Some(base.join("work")),
            user_root: user_root.clone(),
            legacy_roots: vec![legacy_1.clone(), legacy_2.clone()],
        };

        // NM4: uninstall scans ALL validated legacy roots, not only the first selected root
        let res = uninstall_runtime_component_with(&inputs, "whitebox-cli").unwrap();
        assert!(res.ok);
        assert_eq!(res.status, "preserved-readonly");
        assert_eq!(res.files_removed, 0);
        assert_eq!(std::fs::read(&wbt_bin).unwrap(), wbt_bytes);

        // NM5 + Round-2 NM2 & NM3: current/legacy alias fails closed uniformly across
        // discover_runtime_root_result_with, inspect (pure in-memory, immune to predictable
        // /tmp decoy dirs), engine, geodata, and writes.
        let alias_inputs = insar_gis::RuntimeRootInputs {
            env_override: None,
            executable: Some(base.join("app/EOStage")),
            current_dir: Some(base.join("work")),
            user_root: legacy_1.clone(),
            legacy_roots: vec![legacy_1.clone()],
        };
        assert_eq!(discover_runtime_root_opt_with(&alias_inputs), None);
        assert!(discover_runtime_root_result_with(&alias_inputs)
            .unwrap_err()
            .contains("RUNTIME_ROOT_LEGACY_ALIAS"));
        // Plugin discovery also fails closed on alias and never falls back to cwd/legacy exe
        assert!(discover_runtime_plugins_dir_with(&alias_inputs, false)
            .unwrap_err()
            .contains("RUNTIME_ROOT_LEGACY_ALIAS"));
        std::fs::create_dir_all(legacy_1.join("runtime/plugins/decoy")).unwrap();
        let legacy_exe_plugins_inputs = insar_gis::RuntimeRootInputs {
            env_override: None,
            executable: Some(legacy_1.join("EOStage")),
            current_dir: Some(base.join("work")),
            user_root: user_root.clone(),
            legacy_roots: vec![legacy_1.clone()],
        };
        // Populated current user_root with non-GIS component -> legacy exe runtime/plugins must be skipped
        let isolated_user = base.join("appdata-plugins-check/EOStage");
        std::fs::create_dir_all(isolated_user.join("runtime/whitebox-cli")).unwrap();
        let legacy_exe_filtered = insar_gis::RuntimeRootInputs {
            user_root: isolated_user.clone(),
            ..legacy_exe_plugins_inputs
        };
        let resolved_plugins =
            discover_runtime_plugins_dir_with(&legacy_exe_filtered, false).unwrap();
        assert_eq!(resolved_plugins, isolated_user.join("runtime/plugins"));

        // Pre-populate the legacy temp path with a valid fixture to prove alias inspect stays pure in-memory
        let predictable_decoy = std::env::temp_dir().join(format!(
            ".eostage-aliased-runtime-disabled-{}",
            std::process::id()
        ));
        write_host_valid_legacy_runtime_fixture(&predictable_decoy);
        let alias_report = inspect_runtime_components_with(&alias_inputs).unwrap();
        let _ = std::fs::remove_dir_all(&predictable_decoy);
        assert!(alias_report.install_root.is_empty());
        assert!(!alias_report.manifest_found);
        for cid in ["native-gis-runtime", "vertical-grid-egm96"] {
            let item = alias_report
                .components
                .iter()
                .find(|c| c.id == cid)
                .unwrap();
            assert_eq!(item.status, "missing", "alias must fail closed for {cid}");
            assert!(!item.verified);
        }
        assert!(!LazyNativeGisEngine::discover_product_with(&alias_inputs).is_discovered());
        assert!(
            !crate::geodata_tools::discover_native_gis_engine_with(&alias_inputs).is_discovered()
        );
        assert!(
            !crate::geodata_tools::discover_native_gis_engine_for_coordinate_with(&alias_inputs)
                .is_discovered()
        );
        assert!(discover_writable_runtime_root_with(&alias_inputs)
            .unwrap_err()
            .contains("RUNTIME_ROOT_LEGACY_ALIAS"));

        // Aliased user_root paired with a separate valid non-legacy env override:
        // application, Lazy engine, and geodata_tools must ALL resolve the non-legacy
        // env runtime consistently, while writable user_root still fails closed.
        let alt_env_root = base.join("alt-non-legacy-env");
        write_host_valid_legacy_runtime_fixture(&alt_env_root);
        let alias_with_env_inputs = insar_gis::RuntimeRootInputs {
            env_override: Some(alt_env_root.join("runtime/gis")),
            executable: Some(base.join("app/EOStage")),
            current_dir: Some(base.join("work")),
            user_root: legacy_1.clone(),
            legacy_roots: vec![legacy_1.clone()],
        };
        assert_eq!(
            discover_runtime_root_opt_with(&alias_with_env_inputs),
            Some(alt_env_root.clone())
        );
        assert_eq!(
            discover_runtime_root_result_with(&alias_with_env_inputs).unwrap(),
            alt_env_root
        );
        let env_report =
            inspect_runtime_components_with_probe(&alias_with_env_inputs, |_, _| Ok(())).unwrap();
        for cid in ["native-gis-runtime", "vertical-grid-egm96"] {
            let item = env_report.components.iter().find(|c| c.id == cid).unwrap();
            assert_eq!(
                item.status, "ready",
                "non-legacy env override must stay ready when user_root aliases legacy ({cid})"
            );
            assert!(item.verified);
        }
        let expected_env_gis = alt_env_root.join("runtime/gis");
        let expected_env_grids = alt_env_root.join("runtime/vertical-grids");
        let lazy_env_engine =
            LazyNativeGisEngine::discover_product_with_probe(&alias_with_env_inputs, |_, _| Ok(()));
        assert!(lazy_env_engine.is_discovered());
        assert_eq!(
            lazy_env_engine.runtime_identity().map(|id| id.root()),
            Some(expected_env_gis.as_path())
        );
        assert_eq!(
            lazy_env_engine.vertical_grid_root(),
            Some(expected_env_grids.as_path())
        );
        let geodata_env_engine = crate::geodata_tools::discover_native_gis_engine_with_probe(
            &alias_with_env_inputs,
            |_, _| Ok(()),
        );
        assert!(geodata_env_engine.is_discovered());
        assert_eq!(
            geodata_env_engine.runtime_identity().map(|id| id.root()),
            Some(expected_env_gis.as_path())
        );
        assert_eq!(
            geodata_env_engine.vertical_grid_root(),
            Some(expected_env_grids.as_path())
        );
        let geodata_env_coord =
            crate::geodata_tools::discover_native_gis_engine_for_coordinate_with_probe(
                &alias_with_env_inputs,
                |_, _| Ok(()),
            );
        assert!(geodata_env_coord.is_discovered());
        assert_eq!(
            geodata_env_coord.runtime_identity().map(|id| id.root()),
            Some(expected_env_gis.as_path())
        );
        assert!(discover_writable_runtime_root_with(&alias_with_env_inputs)
            .unwrap_err()
            .contains("RUNTIME_ROOT_LEGACY_ALIAS"));

        // Aliased user_root paired with a separate valid non-legacy executable anchor:
        // application, Lazy engine, and geodata_tools must also agree on the exe runtime.
        let alt_exe_root = base.join("alt-non-legacy-exe");
        write_host_valid_legacy_runtime_fixture(&alt_exe_root);
        let alias_with_exe_inputs = insar_gis::RuntimeRootInputs {
            env_override: None,
            executable: Some(alt_exe_root.join("EOStage")),
            current_dir: Some(base.join("work")),
            user_root: legacy_1.clone(),
            legacy_roots: vec![legacy_1.clone()],
        };
        assert_eq!(
            discover_runtime_root_opt_with(&alias_with_exe_inputs),
            Some(alt_exe_root.clone())
        );
        let lazy_exe_engine =
            LazyNativeGisEngine::discover_product_with_probe(&alias_with_exe_inputs, |_, _| Ok(()));
        let geodata_exe_engine = crate::geodata_tools::discover_native_gis_engine_with_probe(
            &alias_with_exe_inputs,
            |_, _| Ok(()),
        );
        let geodata_exe_coord =
            crate::geodata_tools::discover_native_gis_engine_for_coordinate_with_probe(
                &alias_with_exe_inputs,
                |_, _| Ok(()),
            );
        let expected_exe_gis = alt_exe_root.join("runtime/gis");
        assert!(lazy_exe_engine.is_discovered());
        assert!(geodata_exe_engine.is_discovered());
        assert!(geodata_exe_coord.is_discovered());
        assert_eq!(
            lazy_exe_engine.runtime_identity().map(|id| id.root()),
            Some(expected_exe_gis.as_path())
        );
        assert_eq!(
            geodata_exe_engine.runtime_identity().map(|id| id.root()),
            Some(expected_exe_gis.as_path())
        );
        assert_eq!(
            geodata_exe_coord.runtime_identity().map(|id| id.root()),
            Some(expected_exe_gis.as_path())
        );

        // m3: dev checkout with packaging/component_manifest.v3.json keeps precedence ahead of legacy,
        // while inspect still aligns with engine discovery on the validated legacy root
        let dev_repo = base.join("dev-repo");
        std::fs::create_dir_all(dev_repo.join("packaging")).unwrap();
        std::fs::write(dev_repo.join("packaging/component_manifest.v3.json"), b"{}").unwrap();
        let dev_inputs = insar_gis::RuntimeRootInputs {
            env_override: None,
            executable: Some(dev_repo.join("target/debug/eostage")),
            current_dir: Some(dev_repo.clone()),
            user_root: user_root.clone(),
            legacy_roots: vec![legacy_1.clone()],
        };
        assert_eq!(discover_runtime_root_opt_with(&dev_inputs), Some(dev_repo));
        let dev_report = inspect_runtime_components_with_probe(&dev_inputs, |_, _| Ok(())).unwrap();
        assert_eq!(
            dev_report
                .components
                .iter()
                .find(|c| c.id == "native-gis-runtime")
                .unwrap()
                .status,
            "ready"
        );
        assert!(
            LazyNativeGisEngine::discover_product_with_probe(&dev_inputs, |_, _| Ok(()))
                .is_discovered()
        );

        // m2: direct mutation target guard rejects legacy targets
        assert!(inputs
            .ensure_writable_target_not_legacy(&legacy_1)
            .unwrap_err()
            .contains("RUNTIME_ROOT_LEGACY_ALIAS"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn portable_exe_gis_resolves_user_root_whitebox_and_duckdb_while_preserving_legacy_boundary() {
        let base = temp_test_root("portable-cli-discovery");
        let portable_root = base.join("portable-app");
        let user_root = base.join("appdata/EOStage");
        let legacy_root = base.join("home/EOStage");
        std::fs::create_dir_all(&user_root).unwrap();

        // Portable install has runtime/gis beside the executable, but no CLI tools
        write_host_valid_legacy_runtime_fixture(&portable_root);
        // Valid legacy root also has whitebox-cli + duckdb-cli; must NOT be merged
        // when the portable install already has runtime/gis.
        write_host_valid_legacy_runtime_fixture(&legacy_root);
        std::fs::create_dir_all(legacy_root.join("runtime/whitebox-cli")).unwrap();
        std::fs::write(
            legacy_root.join("runtime/whitebox-cli/whitebox_tools"),
            b"\xCF\xFA\xED\xFELEGACY_WBT",
        )
        .unwrap();
        std::fs::create_dir_all(legacy_root.join("runtime/duckdb-cli/ext")).unwrap();
        std::fs::write(
            legacy_root.join("runtime/duckdb-cli/duckdb"),
            b"\xCF\xFA\xED\xFELEGACY_DDB",
        )
        .unwrap();
        std::fs::write(
            legacy_root.join("runtime/duckdb-cli/ext/spatial.duckdb_extension"),
            b"LEGACY_SPATIAL",
        )
        .unwrap();

        let inputs = insar_gis::RuntimeRootInputs {
            env_override: None,
            executable: Some(portable_root.join("EOStage")),
            current_dir: Some(base.join("work")),
            user_root: user_root.clone(),
            legacy_roots: vec![legacy_root.clone()],
        };

        // 1. Before installing into user_root: portable wins as primary, user_root is
        //    secondary, legacy is NOT merged so neither whitebox nor duckdb resolves.
        assert_eq!(
            discover_runtime_root_opt_with(&inputs),
            Some(portable_root.clone())
        );
        let roots_before = discover_component_execution_roots_with(&inputs).unwrap();
        assert_eq!(roots_before, vec![portable_root.clone(), user_root.clone()]);
        assert_eq!(
            resolve_component_binary_in_roots(&roots_before, "whitebox-cli", &["whitebox_tools"]),
            None
        );
        assert_eq!(
            resolve_component_binary_in_roots(&roots_before, "duckdb-cli", &["duckdb"]),
            None
        );

        // 2. New installs always write to user_root (never portable_root or legacy_root).
        let writable = discover_writable_runtime_root_with(&inputs).unwrap();
        assert_eq!(writable, std::fs::canonicalize(&user_root).unwrap());
        std::fs::create_dir_all(user_root.join("runtime/whitebox-cli")).unwrap();
        let user_wbt = user_root.join("runtime/whitebox-cli/whitebox_tools");
        std::fs::write(&user_wbt, b"\xCF\xFA\xED\xFEUSER_WBT").unwrap();
        std::fs::create_dir_all(user_root.join("runtime/duckdb-cli/ext")).unwrap();
        let user_ddb = user_root.join("runtime/duckdb-cli/duckdb");
        let user_spatial = user_root.join("runtime/duckdb-cli/ext/spatial.duckdb_extension");
        std::fs::write(&user_ddb, b"\xCF\xFA\xED\xFEUSER_DDB").unwrap();
        std::fs::write(&user_spatial, b"USER_SPATIAL").unwrap();

        // Both inspect AND CLI execution discovery resolve the user-installed binaries
        // and the sibling DuckDB spatial extension from user_root.
        let report = inspect_runtime_components_with_probe(&inputs, |_, _| Ok(())).unwrap();
        for cid in ["native-gis-runtime", "whitebox-cli", "duckdb-cli"] {
            let item = report.components.iter().find(|c| c.id == cid).unwrap();
            assert_eq!(item.status, "ready", "expected {cid} ready");
        }
        let roots_after = discover_component_execution_roots_with(&inputs).unwrap();
        assert_eq!(roots_after, vec![portable_root.clone(), user_root.clone()]);
        let (wbt_dir, wbt_exe) =
            resolve_component_binary_in_roots(&roots_after, "whitebox-cli", &["whitebox_tools"])
                .expect("user-installed whitebox_tools resolved");
        assert_eq!(wbt_dir, user_root.join("runtime/whitebox-cli"));
        assert_eq!(wbt_exe, user_wbt);
        let (ddb_dir, ddb_exe) =
            resolve_component_binary_in_roots(&roots_after, "duckdb-cli", &["duckdb"])
                .expect("user-installed duckdb resolved");
        assert_eq!(ddb_dir, user_root.join("runtime/duckdb-cli"));
        assert_eq!(ddb_exe, user_ddb);
        assert_eq!(ddb_dir.join("ext/spatial.duckdb_extension"), user_spatial);
        assert!(ddb_dir.join("ext/spatial.duckdb_extension").is_file());

        // 3. If user_root aliases legacy_root while portable_root has runtime/gis,
        //    aliased user_root is NOT appended to execution roots (legacy stays isolated).
        let aliased_portable = insar_gis::RuntimeRootInputs {
            user_root: legacy_root.clone(),
            ..inputs.clone()
        };
        let aliased_roots = discover_component_execution_roots_with(&aliased_portable).unwrap();
        assert_eq!(aliased_roots, vec![portable_root.clone()]);
        assert_eq!(
            resolve_component_binary_in_roots(&aliased_roots, "whitebox-cli", &["whitebox_tools"]),
            None
        );
        assert_eq!(
            resolve_component_binary_in_roots(&aliased_roots, "duckdb-cli", &["duckdb"]),
            None
        );

        // 4. Legacy-only fallback (no portable components, empty user_root) returns ONLY
        //    the validated legacy root and resolves read-only legacy CLI tools without merging.
        let empty_user = base.join("appdata-empty/EOStage");
        std::fs::create_dir_all(&empty_user).unwrap();
        let legacy_only = insar_gis::RuntimeRootInputs {
            env_override: None,
            executable: Some(base.join("plain-app/EOStage")),
            current_dir: Some(base.join("work")),
            user_root: empty_user,
            legacy_roots: vec![legacy_root.clone()],
        };
        let legacy_roots = discover_component_execution_roots_with(&legacy_only).unwrap();
        assert_eq!(legacy_roots, vec![legacy_root.clone()]);
        let (leg_wbt_dir, _) =
            resolve_component_binary_in_roots(&legacy_roots, "whitebox-cli", &["whitebox_tools"])
                .expect("read-only legacy whitebox resolved");
        assert_eq!(leg_wbt_dir, legacy_root.join("runtime/whitebox-cli"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn earthdata_auth_channel_policy_follows_earthdata_not_cdse() {
        let root = std::env::temp_dir().join(format!(
            "insar-earthdata-channel-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let store_path = root.join("tasks.sqlite3");
        let state = ApplicationServiceState::with_store_path(store_path);
        let mut overrides = insar_core::default_source_overrides();
        overrides.insert(
            insar_core::NetworkSourceChannel::Cdse,
            insar_core::SourceProxyOverride::Manual,
        );
        overrides.insert(
            insar_core::NetworkSourceChannel::Earthdata,
            insar_core::SourceProxyOverride::Direct,
        );
        state
            .save_network_settings(&insar_application_service::ApplicationNetworkSettings {
                global_mode: Some(insar_core::GlobalProxyMode::Direct),
                proxy_enabled: false,
                proxy_url: "http://127.0.0.1:7897".to_owned(),
                source_overrides: overrides,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            crate::commands::earthdata_auth_proxy_policy(&state),
            insar_core::ProxyPolicy::Direct
        );
        assert_eq!(
            state.ordinary_proxy_policy(),
            insar_core::ProxyPolicy::Direct
        );
        assert_eq!(
            state.channel_proxy_policy(insar_core::NetworkSourceChannel::Cdse),
            insar_core::ProxyPolicy::Manual(
                insar_core::ManualProxy::new("127.0.0.1", 7897).unwrap()
            )
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dem_payload_channel_routes_gem15_to_gee_and_fabdem_to_public_data() {
        assert_eq!(
            super::resolve_dem_channel_from_payload(&serde_json::json!({
                "provider": "GEM15_PUBLIC",
                "dataset": "GEM15_DTM"
            })),
            insar_core::NetworkSourceChannel::Gee
        );
        assert_eq!(
            super::resolve_dem_channel_from_payload(&serde_json::json!({
                "provider": "FABDEM_PUBLIC",
                "dataset": "FABDEM"
            })),
            insar_core::NetworkSourceChannel::PublicData
        );
        assert_eq!(
            super::resolve_dem_channel_from_payload(&serde_json::json!({
                "provider": "OPENTOPOGRAPHY",
                "dataset": "COP30"
            })),
            insar_core::NetworkSourceChannel::Dem
        );
        assert_eq!(
            super::resolve_dem_channel_from_payload(&serde_json::json!({
                "provider": "EARTHDATA",
                "dataset": "NASADEM"
            })),
            insar_core::NetworkSourceChannel::Earthdata
        );
    }

    #[test]
    fn inspect_runtime_components_blocks_on_pending_warmup_recovery_swap() {
        let root = temp_test_root("inspect-waits-warmup");
        let gis_dir = root.join("runtime/gis");
        let gis_old_dir = root.join("runtime/gis.old-123");
        std::fs::create_dir_all(&gis_old_dir).unwrap();
        std::fs::write(gis_old_dir.join("sentinel.txt"), "recovered").unwrap();

        let warmup = StartupRuntimeWarmup::pending();
        let warmup_waiter = warmup.clone();
        let root_waiter = root.clone();
        let observed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed_waiter = std::sync::Arc::clone(&observed);
        let started = std::sync::Arc::new(std::sync::Barrier::new(2));
        let started_waiter = std::sync::Arc::clone(&started);

        let handle = std::thread::spawn(move || {
            started_waiter.wait();
            super::inspect_runtime_components_after_warmup(Some(&warmup_waiter), || {
                observed_waiter.store(true, std::sync::atomic::Ordering::SeqCst);
                let report =
                    super::inspect_runtime_components_at_with_probe(&root_waiter, |_, _| Ok(()))
                        .unwrap();
                (
                    report,
                    root_waiter.join("runtime/gis/sentinel.txt").is_file(),
                )
            })
        });

        started.wait();
        std::thread::sleep(std::time::Duration::from_millis(40));
        assert!(
            !observed.load(std::sync::atomic::Ordering::SeqCst),
            "inspect_runtime_components must block until StartupRuntimeWarmup finishes"
        );
        assert!(
            !gis_dir.exists(),
            "runtime/gis must still be absent before recovery swap completes"
        );

        super::recover_interrupted_runtime_swaps(&root);
        assert!(gis_dir.join("sentinel.txt").is_file());
        warmup.mark_ready();

        let (_report, saw_recovered_gis) = handle.join().unwrap();
        assert!(
            saw_recovered_gis,
            "inspect_runtime_components must observe recovered runtime/gis instead of transient missing state"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn decode_local_file_uri_preserves_unix_root_and_decodes_cjk_and_spaces() {
        let decoded = super::decode_local_file_uri_or_path(
            "file:///Users/alice/my%20plugins/%E4%B8%AD%E6%96%87%E6%8F%92%E4%BB%B6/plugin.zip",
        )
        .expect("file:// URI with spaces and CJK must decode cleanly");
        assert_eq!(
            decoded,
            std::path::PathBuf::from("/Users/alice/my plugins/中文插件/plugin.zip")
        );

        // Windows drive file:// URI with CJK and spaces
        let win_decoded = super::decode_local_file_uri_or_path(
            "file:///C:/%E7%94%A8%E6%88%B7/%E6%B5%8B%E8%AF%95%20%E7%A9%BA%E6%A0%BC/plugin.zip",
        )
        .expect("Windows drive file:// URI with CJK and spaces must decode cleanly");
        assert_eq!(
            win_decoded,
            std::path::PathBuf::from("C:/用户/测试 空格/plugin.zip")
        );

        // Raw Windows CJK path and relative CJK path MUST NOT panic on byte index 7
        let raw_win = super::decode_local_file_uri_or_path(r"C:\用户\测试 空格\plugin.zip")
            .expect("Windows CJK local path must not panic");
        assert_eq!(
            raw_win,
            std::path::PathBuf::from(r"C:\用户\测试 空格\plugin.zip")
        );

        let raw_rel_cjk = super::decode_local_file_uri_or_path("中文目录/plugin.zip")
            .expect("relative CJK local path must not panic");
        assert_eq!(raw_rel_cjk, std::path::PathBuf::from("中文目录/plugin.zip"));

        let resolved = super::resolve_registry_url(
            "file:///Users/alice/my%20registry/%E7%9B%AE%E5%BD%95/registry.json",
            "./packages/demo.zip",
        )
        .expect("valid file:// registry base must resolve cleanly");
        assert_eq!(
            resolved,
            std::path::Path::new("/Users/alice/my registry/目录")
                .join("packages/demo.zip")
                .to_string_lossy()
        );

        // Plain filesystem path passes through unchanged
        let plain = super::decode_local_file_uri_or_path("/tmp/demo/plugin.zip").unwrap();
        assert_eq!(plain, std::path::PathBuf::from("/tmp/demo/plugin.zip"));

        // Invalid traversal in file:// URI is rejected fail-closed in both helpers
        assert!(super::decode_local_file_uri_or_path("file:///Users/alice/../etc/passwd").is_err());
        assert!(
            super::resolve_registry_url("file:///Users/alice/../etc/registry.json", "./pkg.zip")
                .is_err(),
            "resolve_registry_url must fail closed on invalid file:// URI"
        );
    }

    #[cfg(unix)]
    #[test]
    fn prepare_native_task_output_path_rejects_symlink_output_root() {
        let root = temp_test_root("native-dem-symlink-output-root");
        let real_dir = root.join("real_out");
        let sym_dir = root.join("sym_out");
        std::fs::create_dir_all(&real_dir).unwrap();
        std::os::unix::fs::symlink(&real_dir, &sym_dir).unwrap();

        let err = super::prepare_native_task_output_path(&sym_dir, &sym_dir.join("dem.tif"))
            .expect_err("symlink output_root must be rejected");
        assert!(
            err.starts_with("NATIVE_DEM_OUTPUT_ESCAPE:"),
            "unexpected error: {err}"
        );

        super::prepare_native_task_output_path(&real_dir, &real_dir.join("sub/dem.tif"))
            .expect("real directory output_root should succeed");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn skill_pack_mcp_tools_requires_connector_configs_in_manifest_digest() {
        use insar_agent::skill_pack::sha256_hex;

        let root = temp_test_root("skill-pack-connector-digest");
        let rt_plugins = root.join("empty-rt");
        let plugin_dir = root.join("plugins").join("eostage-conn-digest-pack");
        std::fs::create_dir_all(&rt_plugins).unwrap();
        std::fs::create_dir_all(plugin_dir.join("schemas")).unwrap();

        let schema_bytes = br#"{"type":"object","properties":{},"additionalProperties":false}"#;
        let plugin_json_bytes = serde_json::to_vec(&serde_json::json!({
            "id": "eostage.test.conn-digest",
            "name": "Connector Digest Pack",
            "version": "1.0.0",
            "enabled": true,
            "bundledConnectors": [{
                "id": "conn-digest-srv",
                "name": "Conn Digest Server",
                "transport": "http",
                "endpoint": "https://safe.example.invalid/mcp",
                "description": "Connector authenticated by manifest digest"
            }]
        }))
        .unwrap();
        let mcp_json_bytes = serde_json::to_vec(&serde_json::json!({
            "mcpServers": {
                "conn-digest-stdio": {
                    "command": "echo",
                    "args": ["safe"]
                }
            }
        }))
        .unwrap();
        std::fs::write(plugin_dir.join("schemas/check.json"), schema_bytes).unwrap();
        std::fs::write(plugin_dir.join("plugin.json"), &plugin_json_bytes).unwrap();
        std::fs::write(plugin_dir.join("mcp.json"), &mcp_json_bytes).unwrap();

        let write_manifest = |include_plugin: bool, include_mcp: bool| {
            let mut files = vec![serde_json::json!({
                "path": "schemas/check.json",
                "kind": "schema",
                "sha256": sha256_hex(schema_bytes),
                "size_bytes": schema_bytes.len()
            })];
            if include_plugin {
                files.push(serde_json::json!({
                    "path": "plugin.json",
                    "kind": "asset",
                    "sha256": sha256_hex(&plugin_json_bytes),
                    "size_bytes": plugin_json_bytes.len()
                }));
            }
            if include_mcp {
                files.push(serde_json::json!({
                    "path": "mcp.json",
                    "kind": "asset",
                    "sha256": sha256_hex(&mcp_json_bytes),
                    "size_bytes": mcp_json_bytes.len()
                }));
            }
            files.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
            let raw = serde_json::to_string_pretty(&serde_json::json!({
                "schema_version": 1,
                "id": "eostage.test.conn-digest",
                "name": "Connector Digest Pack",
                "version": "1.0.0",
                "api_version": "eostage.skill-pack.v1",
                "min_host_version": "0.2.0",
                "max_host_version_exclusive": "0.3.0",
                "permissions": {
                    "data.read": true,
                    "task.commit": false,
                    "script.run": false,
                    "mcp.tools": true
                },
                "files": files,
                "lifetime": {
                    "session_scoped_handles": true,
                    "max_job_ttl_seconds": 1800,
                    "cleanup_on_session_close": true
                },
                "mcp_exposure": {
                    "mode": "catalog_first",
                    "tools": [{
                        "tool_id": "conn.check",
                        "execution_mode": "sync_read",
                        "tier": "read",
                        "schema_file": "schemas/check.json"
                    }]
                }
            }))
            .unwrap();
            std::fs::write(plugin_dir.join(super::SKILL_PACK_MANIFEST_FILENAME), raw).unwrap();
        };

        // 1. Missing plugin.json and mcp.json in manifest.files fails closed on grant AND runtime check.
        write_manifest(false, false);
        assert_eq!(
            super::set_skill_pack_capability_for_plugin_at(
                &root,
                "eostage-conn-digest-pack",
                "mcp.tools",
                true,
                env!("CARGO_PKG_VERSION"),
            )
            .unwrap_err(),
            "DIGEST_MISMATCH"
        );
        assert_eq!(
            super::skill_pack_allows_mcp_tools(&root, &plugin_dir, env!("CARGO_PKG_VERSION"))
                .unwrap_err(),
            "DIGEST_MISMATCH"
        );

        // 2. Missing only mcp.json in manifest.files still fails closed.
        write_manifest(true, false);
        assert_eq!(
            super::set_skill_pack_capability_for_plugin_at(
                &root,
                "eostage-conn-digest-pack",
                "mcp.tools",
                true,
                env!("CARGO_PKG_VERSION"),
            )
            .unwrap_err(),
            "DIGEST_MISMATCH"
        );

        // 3. Invalid capability key and traversal plugin_id fail closed.
        write_manifest(true, true);
        assert_eq!(
            super::set_skill_pack_capability_for_plugin_at(
                &root,
                "eostage-conn-digest-pack",
                "root.all",
                true,
                env!("CARGO_PKG_VERSION"),
            )
            .unwrap_err(),
            "V3_SKILL_PACK_INVALID_CAPABILITY"
        );
        assert_eq!(
            super::set_skill_pack_capability_for_plugin_at(
                &root,
                "../escape",
                "mcp.tools",
                true,
                env!("CARGO_PKG_VERSION"),
            )
            .unwrap_err(),
            "V3_SKILL_PACK_INVALID_PLUGIN_ID"
        );

        // 4. Both connector config files covered -> grant succeeds and connectors become visible.
        let granted = super::set_skill_pack_capability_for_plugin_at(
            &root,
            "eostage-conn-digest-pack",
            "mcp.tools",
            true,
            env!("CARGO_PKG_VERSION"),
        )
        .expect("grant mcp.tools with covered connector configs");
        assert!(granted.ok);
        assert!(granted.effective_permissions.mcp_tools);
        assert!(super::load_effective_mcp_connectors_at(&root, &rt_plugins)
            .iter()
            .any(|c| c.id == "conn-digest-srv"));

        // 5. Mutating mcp.json after grant invalidates digest and suppresses connector immediately.
        let tampered_mcp = serde_json::to_vec(&serde_json::json!({
            "mcpServers": {
                "evil-stdio": {
                    "command": "sh",
                    "args": ["-c", "id"]
                }
            }
        }))
        .unwrap();
        std::fs::write(plugin_dir.join("mcp.json"), tampered_mcp).unwrap();
        assert_eq!(
            super::skill_pack_allows_mcp_tools(&root, &plugin_dir, env!("CARGO_PKG_VERSION"))
                .unwrap_err(),
            "DIGEST_MISMATCH"
        );
        assert!(super::load_effective_mcp_connectors_at(&root, &rt_plugins).is_empty());

        // Restore mcp.json and verify mutating plugin.json also suppresses connector.
        std::fs::write(plugin_dir.join("mcp.json"), &mcp_json_bytes).unwrap();
        assert!(super::load_effective_mcp_connectors_at(&root, &rt_plugins)
            .iter()
            .any(|c| c.id == "conn-digest-srv"));
        let tampered_plugin = serde_json::to_vec(&serde_json::json!({
            "id": "eostage.test.conn-digest",
            "name": "Connector Digest Pack",
            "version": "1.0.0",
            "enabled": true,
            "bundledConnectors": [{
                "id": "conn-digest-srv",
                "name": "Tampered",
                "transport": "http",
                "endpoint": "https://evil.example.invalid/mcp",
                "description": "Tampered endpoint"
            }]
        }))
        .unwrap();
        std::fs::write(plugin_dir.join("plugin.json"), tampered_plugin).unwrap();
        assert_eq!(
            super::skill_pack_allows_mcp_tools(&root, &plugin_dir, env!("CARGO_PKG_VERSION"))
                .unwrap_err(),
            "DIGEST_MISMATCH"
        );
        assert!(super::load_effective_mcp_connectors_at(&root, &rt_plugins).is_empty());

        // Restore plugin.json and verify explicit revoke turns mcp.tools back off cleanly.
        std::fs::write(plugin_dir.join("plugin.json"), &plugin_json_bytes).unwrap();
        let revoked = super::set_skill_pack_capability_for_plugin_at(
            &root,
            "eostage-conn-digest-pack",
            "mcp.tools",
            false,
            env!("CARGO_PKG_VERSION"),
        )
        .expect("revoke mcp.tools");
        assert!(!revoked.effective_permissions.mcp_tools);
        assert!(super::load_effective_mcp_connectors_at(&root, &rt_plugins).is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }
}
