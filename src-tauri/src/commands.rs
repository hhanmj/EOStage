use crate::agent::{agent_error, AgentHostState};
use crate::application::ApplicationServiceState;
use crate::error::{
    SarSearchDateRangeDiagnostic, SarSearchFailureDiagnostic, SarSearchFilterDiagnostic,
    SarSearchQueryShapeDiagnostic, SarSearchRangeDiagnostic,
};
use crate::ui_smoke::{UiSmokeReport, UiSmokeState};
use crate::{
    desktop_app_info, is_allowed_desktop_origin, is_allowed_desktop_window_label, AppInfo,
    ShellError,
};
use insar_application_service::{
    AccountSessionStatus, AdminBoundaryOptionsRequest, AdminBoundaryOptionsResult,
    AdminBoundaryResolveRequest, AdminBoundaryResult, AdminBoundarySearchRequest,
    AdminBoundarySearchResult, ApplicationAoiImportRequest, ApplicationAoiNormalizeRequest,
    ApplicationBindRegionAoiRequest, ApplicationCatalogIntentSearchAndFreezeRequest,
    ApplicationCatalogSearchAndFreezeRequest, ApplicationClearRegionAoiRequest,
    ApplicationNetworkSettings, ApplicationSarBackgroundCountRequest,
    ApplicationSarBackgroundCountResult, ApplicationSarSearchAndFreezeRequest,
    ApplicationServiceError, ApplicationSetWorkingAoiRequest, ApplicationWorkbenchPageRequest,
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
    PreviewSaveRequest, PreviewSaveResponse, ProviderConnectivityResult, ResolvedPreviewAsset,
    ReviewedMpcCreateAssetTaskRequest, S1BurstSafePlanReport, S1BurstSafePlanRequest,
    SarDownloadPolicySettings, SarSearchProgressUpdate, SceneImportRequest,
    Sentinel2CreateArchiveBatchTaskRequest, Sentinel2CreateArchiveBatchTaskResult,
    Sentinel2CreateArchiveTaskRequest, Sentinel2CreateBandTaskRequest, Sentinel2MapPreviewRequest,
    Sentinel2MapPreviewResponse, StandaloneDemAoiTaskRequest, StandaloneDemRequest,
    StandaloneOrbitTaskRequest, StoreDemConversionSource, StoreDemConversionSourceRequest,
    StoreDemSourceIdentity, StoreTaskConflictFilesRequest, StoreTaskEventPage,
    StoreTaskEventPageRequest, StoreTaskHistoryPage, StoreTaskHistoryPageRequest,
    StoreTaskOutputDirectoryRequest, StoreTaskSourceBatchPage, StoreTaskSourceBatchPageRequest,
    TaskConflictFileDeleteResult, TaskConflictFileExpectation, TaskConflictFileList,
    UsgsM2mDesktopSessionStatus, UsgsM2mLoginRequest, WorkspaceCreateRequest,
    WorkspaceNamedNodeRequest, WorkspaceOpenRequest, WorkspacePrepareLocationRequest,
    WorkspacePreparedLocation, WorkspaceSelectNodeRequest,
};
use insar_core::{
    AppendTaskFromSourceBatchRequest, AppendTaskFromWorkbenchRequest,
    CreateTaskFromHistoricalSourceBatchRequest, CreateTaskFromWorkbenchRequest,
    ProviderCapabilitiesResponse, StoreAppendTaskRequest, StoreArchiveTaskRequest,
    StoreCreateTaskRequest, StoreDeleteHistoryRequest, StoreTaskPage, StoreTaskPageRequest,
    StoreUpdateTaskRequest, StoreUpdateTaskViewRequest, StoreUpdateWorkbenchRequest,
    WorkbenchSelectionCommand, WorkbenchSelectionSummary,
};
use insar_download::{
    clear_desktop_bhoonidhi, clear_desktop_cds_key, clear_desktop_cdse, clear_desktop_earthdata,
    clear_desktop_gacos_email, clear_desktop_opentopography_key, clear_desktop_usgs,
    desktop_bhoonidhi_status, desktop_cds_status, desktop_cdse_status, desktop_earthdata_status,
    desktop_gacos_status, desktop_opentopography_status, desktop_usgs_status,
    resolve_desktop_cdse_login, resolve_desktop_usgs_login, resolve_earthdata_credential,
    store_desktop_bhoonidhi_login, store_desktop_cds_key, store_desktop_cdse_login,
    store_desktop_earthdata_login, store_desktop_earthdata_token, store_desktop_gacos_email,
    store_desktop_opentopography_key, store_desktop_usgs_login, DesktopCredentialError,
    EarthdataAuthProbeOutcome, EarthdataCredentialError, EarthdataCredentialSource, HttpTransfer,
    TransferOptions,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;
use tauri::{Emitter, Manager};

#[tauri::command]
pub fn ui_smoke_status(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, UiSmokeState>,
) -> Result<bool, ShellError> {
    if let Err(error) = validate_application_window(&window) {
        eprintln!("UI_SMOKE_STATUS_VALIDATE_ERROR:{}", error.code);
        return Err(error);
    }
    if !state.is_enabled() {
        eprintln!("UI_SMOKE_STATUS_DISABLED");
        return Err(ShellError::new(
            "UI_SMOKE_NOT_ENABLED",
            "ui_smoke.not_enabled",
        ));
    }
    eprintln!("UI_SMOKE_STATUS_ENABLED");
    Ok(true)
}

#[tauri::command]
pub fn ui_smoke_report(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, UiSmokeState>,
    report: UiSmokeReport,
) -> Result<(), ShellError> {
    validate_application_window(&window)?;
    let output_report = report.clone();
    state
        .accept(report)
        .map_err(|code| ShellError::with_code(code, "ui_smoke.report_rejected"))?;
    println!(
        "{}",
        serde_json::to_string(&serde_json::json!({ "ok": true, "ui_smoke": output_report }))
            .expect("UI smoke report serializes")
    );
    use std::io::Write;
    let _ = std::io::stdout().flush();
    window.app_handle().exit(0);
    Ok(())
}

#[tauri::command]
pub async fn ui_smoke_phase(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, UiSmokeState>,
) -> Result<String, ShellError> {
    #[cfg(target_os = "macos")]
    if crate::macos_cdp_bridge::is_active() && !state.is_enabled() {
        return tauri::async_runtime::spawn_blocking(crate::macos_cdp_bridge::pop_next_request)
            .await
            .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"));
    }
    if let Err(error) = validate_application_window(&window) {
        eprintln!("UI_SMOKE_PHASE_VALIDATE_ERROR:{}", error.code);
        return Err(error);
    }
    if !state.is_enabled() {
        eprintln!("UI_SMOKE_PHASE_DISABLED");
        return Err(ShellError::new(
            "UI_SMOKE_NOT_ENABLED",
            "ui_smoke.not_enabled",
        ));
    }
    let phase = state.phase().as_str().to_owned();
    eprintln!("UI_SMOKE_PHASE:{}", phase);
    Ok(phase)
}

#[tauri::command]
pub fn ui_smoke_checkpoint(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, UiSmokeState>,
    step: String,
) -> Result<(), ShellError> {
    #[cfg(target_os = "macos")]
    if let Some(payload) = step.strip_prefix("__eostage_cdp_reply__:") {
        crate::macos_cdp_bridge::deliver_reply(payload);
        return Ok(());
    }
    validate_application_window(&window)?;
    if !state.is_enabled() {
        return Err(ShellError::new(
            "UI_SMOKE_NOT_ENABLED",
            "ui_smoke.not_enabled",
        ));
    }
    state.checkpoint(step.clone());
    eprintln!("UI_SMOKE_CHECKPOINT:{step}");
    Ok(())
}

#[tauri::command]
pub fn ui_smoke_captured_search_query(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    ui_smoke: tauri::State<'_, UiSmokeState>,
) -> Result<Option<insar_core::CatalogSearchQuery>, ShellError> {
    validate_application_window(&window)?;
    if !ui_smoke.is_enabled() {
        return Err(ShellError::new(
            "UI_SMOKE_NOT_ENABLED",
            "ui_smoke.not_enabled",
        ));
    }
    state
        .ui_smoke_captured_query()
        .ok_or_else(|| ShellError::new("UI_SMOKE_NO_QUERY", "ui_smoke.no_query"))
        .map(Some)
}

#[tauri::command]
pub fn ui_smoke_phase_a_complete(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, UiSmokeState>,
) -> Result<(), ShellError> {
    validate_application_window(&window)?;
    if !state.is_enabled() || state.phase() != crate::ui_smoke::UiSmokePhase::PhaseA {
        return Err(ShellError::new(
            "UI_SMOKE_PHASE_MISMATCH",
            "ui_smoke.phase_mismatch",
        ));
    }
    state.complete_phase_a();
    eprintln!("UI_SMOKE_PHASE_A_COMPLETE_REQUESTED");
    println!("UI_SMOKE_PHASE_A_COMPLETE");
    use std::io::Write;
    let _ = std::io::stdout().flush();
    window.app_handle().exit(0);
    Ok(())
}

#[derive(Default)]
#[cfg_attr(windows, allow(dead_code))]
pub struct SavedWindowBounds(
    pub std::sync::Mutex<Option<(tauri::PhysicalPosition<i32>, tauri::PhysicalSize<u32>)>>,
);

#[tauri::command]
pub fn shell_app_info(window: tauri::WebviewWindow) -> Result<AppInfo, ShellError> {
    validate_application_window(&window)?;
    let package = window.app_handle().package_info();
    Ok(desktop_app_info(
        package.name.clone(),
        package.version.to_string(),
    ))
}

#[tauri::command]
pub fn shell_window_toggle_maximize(
    window: tauri::WebviewWindow,
    saved: tauri::State<'_, SavedWindowBounds>,
) -> Result<bool, ShellError> {
    validate_application_window(&window)?;
    #[cfg(windows)]
    {
        let _ = &saved;
        let currently_max = window.is_maximized().unwrap_or(false);
        if currently_max {
            window
                .unmaximize()
                .map_err(|_| ShellError::new("WINDOW_UNMAXIMIZE_FAILED", "window.unmaximize"))?;
            Ok(false)
        } else {
            window
                .maximize()
                .map_err(|_| ShellError::new("WINDOW_MAXIMIZE_FAILED", "window.maximize"))?;
            Ok(true)
        }
    }
    #[cfg(not(windows))]
    {
        let monitor = window
            .current_monitor()
            .ok()
            .flatten()
            .or_else(|| window.primary_monitor().ok().flatten());
        let scale = monitor
            .as_ref()
            .map(|m| m.scale_factor())
            .unwrap_or_else(|| window.scale_factor().unwrap_or(1.0))
            .max(1.0);
        let cur_size = window.outer_size().unwrap_or_else(|_| {
            tauri::PhysicalSize::new((1320.0 * scale) as u32, (880.0 * scale) as u32)
        });
        let cur_pos = window
            .outer_position()
            .unwrap_or_else(|_| tauri::PhysicalPosition::new(0, 0));
        let work_area = monitor.as_ref().map(|m| *m.work_area());

        let is_currently_zoomed = window.is_maximized().unwrap_or(false)
            || work_area.is_some_and(|wa| {
                cur_size.width as f64 >= wa.size.width as f64 * 0.93
                    && cur_size.height as f64 >= wa.size.height as f64 * 0.90
            });

        if is_currently_zoomed {
            if window.is_maximized().unwrap_or(false) {
                let _ = window.unmaximize();
            }
            let cached = saved.0.lock().ok().and_then(|mut guard| guard.take());
            let (restore_pos, restore_size) = if let Some((p, s)) = cached.filter(|(_, s)| {
                work_area.is_none_or(|wa| {
                    (s.width as f64) < wa.size.width as f64 * 0.92
                        || (s.height as f64) < wa.size.height as f64 * 0.89
                })
            }) {
                (p, s)
            } else if let Some(wa) = work_area {
                let min_w = (920.0 * scale).round() as u32;
                let min_h = (620.0 * scale).round() as u32;
                let target_w = ((1320.0 * scale).round() as u32)
                    .min(((wa.size.width as f64) * 0.82).round() as u32)
                    .max(min_w.min(wa.size.width));
                let target_h = ((880.0 * scale).round() as u32)
                    .min(((wa.size.height as f64) * 0.82).round() as u32)
                    .max(min_h.min(wa.size.height));
                let x = wa.position.x + ((wa.size.width.saturating_sub(target_w)) / 2) as i32;
                let y = wa.position.y + ((wa.size.height.saturating_sub(target_h)) / 2) as i32;
                (
                    tauri::PhysicalPosition::new(x, y),
                    tauri::PhysicalSize::new(target_w, target_h),
                )
            } else {
                (
                    tauri::PhysicalPosition::new(80, 60),
                    tauri::PhysicalSize::new((1200.0 * scale) as u32, (800.0 * scale) as u32),
                )
            };
            let _ = window.set_size(tauri::Size::Physical(restore_size));
            let _ = window.set_position(tauri::Position::Physical(restore_pos));
            Ok(false)
        } else {
            if let Ok(mut guard) = saved.0.lock() {
                *guard = Some((cur_pos, cur_size));
            }
            if let Some(wa) = work_area {
                let _ = window.set_position(tauri::Position::Physical(wa.position));
                let _ = window.set_size(tauri::Size::Physical(wa.size));
            } else {
                let _ = window.maximize();
            }
            Ok(true)
        }
    }
}

#[tauri::command]
pub async fn application_service_readiness(
    window: tauri::WebviewWindow,
) -> Result<insar_application_service::ServiceReadiness, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    // Readiness may read the platform credential store on a cold or
    // invalidated presence cache; never block the Tauri UI thread on it.
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .readiness()
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_core_restore(
    window: tauri::WebviewWindow,
    include_terminal: Option<bool>,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    // Store reads can wait behind a task/selection writer. Keep the wait and
    // projection off the window thread, not just the frontend Promise.
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .core_restore(include_terminal.unwrap_or(false))
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_workbench_page(
    window: tauri::WebviewWindow,
    request: ApplicationWorkbenchPageRequest,
) -> Result<insar_application_service::ApplicationWorkbenchPage, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .workbench_page(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_batch_page(
    window: tauri::WebviewWindow,
    batch_id: String,
    revision: u64,
    page: u64,
    page_size: u64,
) -> Result<insar_application_service::StoreBatchPage, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .batch_page(&insar_application_service::StoreBatchPageRequest {
                batch_id,
                revision,
                page,
                page_size,
            })
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_download_task_page(
    window: tauri::WebviewWindow,
    request: StoreTaskPageRequest,
) -> Result<StoreTaskPage, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .task_page(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_load_task_source_batch_page(
    window: tauri::WebviewWindow,
    request: StoreTaskSourceBatchPageRequest,
) -> Result<StoreTaskSourceBatchPage, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .task_source_batch_page(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_task_overview(
    window: tauri::WebviewWindow,
) -> Result<insar_application_service::TaskOverview, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .task_overview()
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_download_history_page(
    window: tauri::WebviewWindow,
    request: StoreTaskHistoryPageRequest,
) -> Result<StoreTaskHistoryPage, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .task_history_page(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_download_task_event_page(
    window: tauri::WebviewWindow,
    request: StoreTaskEventPageRequest,
) -> Result<StoreTaskEventPage, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .task_event_page(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct OpenTaskOutputDirectoryAck {
    pub task_id: String,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct OpenExternalUrlAck {
    pub url: String,
}

/// B15: the confirmed conflict files of one task, each by its exact
/// (relative path, size, mtime) from the listing the user saw.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct DeleteTaskConflictFilesRequest {
    pub task_id: String,
    pub expected: Vec<TaskConflictFileExpectation>,
}

fn task_conflict_expectations(
    expected: &[TaskConflictFileExpectation],
) -> Result<Vec<(String, u64, u64)>, ShellError> {
    if expected.len() > 10_000 {
        return Err(ShellError::application_service(
            "V3_APPLICATION_CONFLICT_CLEANUP_LIMIT",
        ));
    }
    let mut pairs = Vec::with_capacity(expected.len());
    for item in expected {
        item.validate().map_err(|_| {
            ShellError::application_service("V3_APPLICATION_CONFLICT_CLEANUP_INVALID")
        })?;
        pairs.push((
            item.path.clone(),
            item.size_bytes,
            item.modified_at_epoch_ms,
        ));
    }
    Ok(pairs)
}

#[tauri::command]
pub async fn application_list_task_conflict_files(
    window: tauri::WebviewWindow,
    request: StoreTaskConflictFilesRequest,
) -> Result<TaskConflictFileList, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .list_task_conflict_files(request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_delete_task_conflict_files(
    window: tauri::WebviewWindow,
    request: DeleteTaskConflictFilesRequest,
) -> Result<TaskConflictFileDeleteResult, ShellError> {
    validate_application_window(&window)?;
    let expected = task_conflict_expectations(&request.expected)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .delete_task_conflict_files(&request.task_id, &expected)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub fn application_open_external_url(
    window: tauri::WebviewWindow,
    url: String,
) -> Result<OpenExternalUrlAck, ShellError> {
    validate_application_window(&window)?;
    let normalized = url.trim();
    if normalized.len() > 4_096
        || normalized.chars().any(char::is_control)
        || !(normalized.starts_with("https://") || normalized.starts_with("http://"))
    {
        return Err(ShellError::new("GUI003", "shell.external_url_not_allowed"));
    }

    if !crate::oauth_login::has_recent_or_active_native_pkce_session()
        && crate::external_url::is_local_oauth_authorize_url(normalized)
    {
        crate::external_url::spawn_oauth_loopback_listener(window.clone());
    }

    crate::external_url::open_in_default_browser(normalized)
        .map_err(|_| ShellError::new("GUI003", "shell.external_url_open_failed"))?;
    Ok(OpenExternalUrlAck {
        url: normalized.to_owned(),
    })
}

#[tauri::command]
pub async fn application_open_download_task_output(
    window: tauri::WebviewWindow,
    request: StoreTaskOutputDirectoryRequest,
) -> Result<OpenTaskOutputDirectoryAck, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let resolved = app
            .state::<ApplicationServiceState>()
            .open_task_output_directory(&request)
            .map_err(application_error)?;
        Ok(OpenTaskOutputDirectoryAck {
            task_id: resolved.task_id,
            revision: resolved.revision,
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_export_download_task_manifest_csv(
    window: tauri::WebviewWindow,
    request: ExportDownloadTaskManifestCsvRequest,
) -> Result<ExportDownloadTaskManifestCsvResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .export_download_task_manifest_csv(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub fn application_aoi_import(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request: ApplicationAoiImportRequest,
) -> Result<Value, ShellError> {
    validate_application_window(&window)?;
    state.aoi_import(&request).map_err(application_error)
}

#[tauri::command]
pub async fn application_aoi_normalize(
    window: tauri::WebviewWindow,
    request: ApplicationAoiNormalizeRequest,
) -> Result<Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .aoi_normalize(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_inspect_local_gis_file(
    window: tauri::WebviewWindow,
    request: crate::local_gis_drop::InspectLocalGisFileRequest,
) -> Result<Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        Ok(app
            .state::<ApplicationServiceState>()
            .inspect_local_gis_file(&request))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_admin_boundary_search(
    window: tauri::WebviewWindow,
    request: AdminBoundarySearchRequest,
) -> Result<AdminBoundarySearchResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .admin_boundary_search(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_admin_boundary_resolve(
    window: tauri::WebviewWindow,
    request: AdminBoundaryResolveRequest,
) -> Result<AdminBoundaryResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .admin_boundary_resolve(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_admin_options(
    window: tauri::WebviewWindow,
    request: AdminBoundaryOptionsRequest,
) -> Result<AdminBoundaryOptionsResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .admin_options(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_geo_boundary_countries(
    window: tauri::WebviewWindow,
) -> Result<GeoBoundaryCountriesResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .geo_boundary_countries()
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_geo_boundary_levels(
    window: tauri::WebviewWindow,
    request: GeoBoundaryLevelsRequest,
) -> Result<GeoBoundaryLevelsResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .geo_boundary_levels(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_geo_boundary_units(
    window: tauri::WebviewWindow,
    request: GeoBoundaryUnitsRequest,
) -> Result<GeoBoundaryUnitsResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .geo_boundary_units(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_geo_boundary_resolve(
    window: tauri::WebviewWindow,
    request: GeoBoundaryResolveRequest,
) -> Result<AdminBoundaryResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .geo_boundary_resolve(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub fn application_gacos_plan(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    payload: Value,
) -> Result<Value, ShellError> {
    validate_application_window(&window)?;
    state.gacos_plan(&payload).map_err(application_error)
}

#[tauri::command]
pub fn application_gacos_dry_run(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    payload: Value,
) -> Result<Value, ShellError> {
    validate_application_window(&window)?;
    state.gacos_dry_run(&payload).map_err(application_error)
}

#[tauri::command]
pub async fn application_gacos_submit_request(
    window: tauri::WebviewWindow,
    request: GacosConfirmRequest,
) -> Result<Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .gacos_submit_request(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| {
        ShellError::with_code("GACOS_TASK_FAILED", "application_service.gacos_task_failed")
    })?
}

#[tauri::command]
pub async fn application_gacos_request_status(
    window: tauri::WebviewWindow,
    task_id: String,
) -> Result<Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .gacos_request_status(&task_id)
            .map_err(application_error)
    })
    .await
    .map_err(|_| {
        ShellError::with_code("GACOS_TASK_FAILED", "application_service.gacos_task_failed")
    })?
}

#[tauri::command]
pub fn application_gacos_ledger(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
) -> Result<Value, ShellError> {
    validate_application_window(&window)?;
    state.gacos_ledger().map_err(application_error)
}

#[tauri::command]
pub fn application_gacos_import_result(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request: GacosResultImportRequest,
) -> Result<Value, ShellError> {
    validate_application_window(&window)?;
    state
        .gacos_import_result(&request)
        .map_err(application_error)
}

#[tauri::command]
pub async fn application_gacos_create_import_task(
    window: tauri::WebviewWindow,
    request: GacosCreateImportTaskRequest,
) -> Result<Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .gacos_create_import_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| {
        ShellError::with_code("GACOS_TASK_FAILED", "application_service.gacos_task_failed")
    })?
}

#[tauri::command]
pub async fn application_gacos_create_result_task(
    window: tauri::WebviewWindow,
    request: GacosCreateResultTaskRequest,
) -> Result<Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .gacos_create_result_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| {
        ShellError::with_code("GACOS_TASK_FAILED", "application_service.gacos_task_failed")
    })?
}

#[tauri::command]
pub async fn application_gacos_supply_result_link(
    window: tauri::WebviewWindow,
    request: GacosSupplyResultLinkRequest,
) -> Result<Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .gacos_supply_result_link(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| {
        ShellError::with_code("GACOS_TASK_FAILED", "application_service.gacos_task_failed")
    })?
}

#[tauri::command]
pub fn application_report_generate(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    payload: Value,
) -> Result<Value, ShellError> {
    validate_application_window(&window)?;
    state.report_generate(&payload).map_err(application_error)
}

#[tauri::command]
pub async fn application_update_workbench_selection(
    window: tauri::WebviewWindow,
    command: WorkbenchSelectionCommand,
) -> Result<WorkbenchSelectionSummary, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .update_workbench_selection(&command)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub fn application_workspace_open(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request: WorkspaceOpenRequest,
) -> Result<insar_core::WorkspaceContextState, ShellError> {
    validate_application_window(&window)?;
    state.workspace_open(&request).map_err(application_error)
}

#[tauri::command]
pub fn application_workspace_create(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request: WorkspaceCreateRequest,
) -> Result<insar_core::WorkspaceContextState, ShellError> {
    validate_application_window(&window)?;
    state.workspace_create(&request).map_err(application_error)
}

#[tauri::command]
pub fn application_workspace_prepare_location(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request: WorkspacePrepareLocationRequest,
) -> Result<WorkspacePreparedLocation, ShellError> {
    validate_application_window(&window)?;
    state
        .workspace_prepare_location(&request)
        .map_err(application_error)
}

#[tauri::command]
pub fn application_project_create(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request: WorkspaceNamedNodeRequest,
) -> Result<insar_core::WorkspaceContextState, ShellError> {
    validate_application_window(&window)?;
    state.project_create(&request).map_err(application_error)
}

#[tauri::command]
pub fn application_project_select(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request: WorkspaceSelectNodeRequest,
) -> Result<insar_core::WorkspaceContextState, ShellError> {
    validate_application_window(&window)?;
    state.project_select(&request).map_err(application_error)
}

#[tauri::command]
pub fn application_region_create(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request: WorkspaceNamedNodeRequest,
) -> Result<insar_core::WorkspaceContextState, ShellError> {
    validate_application_window(&window)?;
    state.region_create(&request).map_err(application_error)
}

#[tauri::command]
pub fn application_region_select(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request: WorkspaceSelectNodeRequest,
) -> Result<insar_core::WorkspaceContextState, ShellError> {
    validate_application_window(&window)?;
    state.region_select(&request).map_err(application_error)
}

#[tauri::command]
pub fn application_bind_region_aoi(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request: ApplicationBindRegionAoiRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    state.bind_region_aoi(&request).map_err(application_error)
}

#[tauri::command]
pub fn application_clear_region_aoi(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request: ApplicationClearRegionAoiRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    state.clear_region_aoi(&request).map_err(application_error)
}

#[tauri::command]
pub fn application_set_working_aoi(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request: ApplicationSetWorkingAoiRequest,
) -> Result<ApplicationWorkingAoi, ShellError> {
    validate_application_window(&window)?;
    let aoi = state.set_working_aoi(&request).map_err(application_error)?;
    // Best-effort non-fatal mirror into active V2 workspace spatial context
    // after `set_working_aoi` releases the shared application store lock.
    crate::workspace_commands::mirror_working_aoi_from_app(window.app_handle(), &aoi);
    crate::emit_host_event(
        window.app_handle(),
        "workbench:aoi-changed",
        serde_json::json!({
            "state": "present",
            "display_name": aoi.display_name,
            "bbox": aoi.bbox,
            "updated_by": "manual",
        }),
    );
    Ok(aoi)
}

#[tauri::command]
pub fn application_clear_working_aoi(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
) -> Result<(), ShellError> {
    validate_application_window(&window)?;
    state.clear_working_aoi().map_err(application_error)?;
    // Best-effort non-fatal clear of AOI fields on the active V2 workspace
    // spatial context after `clear_working_aoi` releases the shared application store lock.
    crate::workspace_commands::clear_working_aoi_from_app(window.app_handle());
    crate::emit_host_event(
        window.app_handle(),
        "workbench:aoi-changed",
        serde_json::json!({
            "state": "empty",
            "display_name": serde_json::Value::Null,
            "bbox": serde_json::Value::Null,
            "updated_by": "manual",
        }),
    );
    Ok(())
}

#[tauri::command]
pub fn application_working_aoi(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
) -> Result<Option<ApplicationWorkingAoi>, ShellError> {
    validate_application_window(&window)?;
    state.working_aoi().map_err(application_error)
}

#[tauri::command]
pub async fn application_plan_dem_task(
    window: tauri::WebviewWindow,
    request: DemTaskPlanRequest,
) -> Result<DemTaskPlan, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .plan_dem_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_dem_task(
    window: tauri::WebviewWindow,
    request: DemTaskRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_dem_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_handoff_dem_conversion(
    window: tauri::WebviewWindow,
    request: DemConversionRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .handoff_dem_conversion(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_resolve_dem_conversion_source(
    window: tauri::WebviewWindow,
    request: StoreDemConversionSourceRequest,
) -> Result<Option<StoreDemConversionSource>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .resolve_dem_conversion_source(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_set_dem_source_identity(
    window: tauri::WebviewWindow,
    identity: StoreDemSourceIdentity,
) -> Result<StoreDemSourceIdentity, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .set_dem_source_identity(&identity)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_get_dem_task_settings(
    window: tauri::WebviewWindow,
) -> Result<DemTaskSettings, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .get_dem_task_settings()
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_save_dem_task_settings(
    window: tauri::WebviewWindow,
    settings: DemTaskSettings,
) -> Result<DemTaskSettings, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .save_dem_task_settings(&settings)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub fn application_get_sar_download_policy_settings(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
) -> Result<SarDownloadPolicySettings, ShellError> {
    validate_application_window(&window)?;
    state
        .get_sar_download_policy_settings()
        .map_err(application_error)
}

#[tauri::command]
pub fn application_save_sar_download_policy_settings(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    settings: SarDownloadPolicySettings,
) -> Result<SarDownloadPolicySettings, ShellError> {
    validate_application_window(&window)?;
    state
        .save_sar_download_policy_settings(&settings)
        .map_err(application_error)
}

#[tauri::command]
pub fn application_get_network_settings(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
) -> Result<ApplicationNetworkSettings, ShellError> {
    validate_application_window(&window)?;
    state.get_network_settings().map_err(application_error)
}

#[tauri::command]
pub fn application_save_network_settings(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    settings: ApplicationNetworkSettings,
) -> Result<ApplicationNetworkSettings, ShellError> {
    validate_application_window(&window)?;
    state
        .save_network_settings(&settings)
        .map_err(application_error)
}

#[tauri::command]
pub async fn application_test_network_connection(
    window: tauri::WebviewWindow,
) -> Result<String, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .test_network_connection()
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_probe_provider_connectivity(
    window: tauri::WebviewWindow,
) -> Result<Vec<ProviderConnectivityResult>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .probe_provider_connectivity()
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_standalone_dem(
    window: tauri::WebviewWindow,
    request: StandaloneDemRequest,
) -> Result<Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let Some(_run) = state.begin_standalone_dem() else {
            return Err(ShellError::application_service("STANDALONE_DEM_BUSY"));
        };
        state.standalone_dem(&request).map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_standalone_dem_task(
    window: tauri::WebviewWindow,
    request: StandaloneDemAoiTaskRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_standalone_dem_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_import_scenes(
    window: tauri::WebviewWindow,
    request: SceneImportRequest,
) -> Result<Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .import_scenes(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_match_orbits_directory(
    window: tauri::WebviewWindow,
    request: OrbitDirectoryMatchRequest,
) -> Result<Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .match_orbits_directory(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_companion_orbit_task(
    window: tauri::WebviewWindow,
    source_task_id: String,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_companion_orbit_task(&source_task_id)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_orbit_task(
    window: tauri::WebviewWindow,
    request: OrbitTaskRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_orbit_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_standalone_orbit_task(
    window: tauri::WebviewWindow,
    request: StandaloneOrbitTaskRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_standalone_orbit_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_list_sources(
    window: tauri::WebviewWindow,
) -> Result<Vec<insar_core::SourceDescriptor>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .list_sources()
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_source_views(
    window: tauri::WebviewWindow,
) -> Result<Vec<insar_core::SourceView>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .source_views()
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_retire_source_view(
    window: tauri::WebviewWindow,
    resource_id: String,
    expected_batch_id: Option<String>,
    cutoff_at: Option<String>,
) -> Result<bool, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .retire_source_view(
                &resource_id,
                expected_batch_id.as_deref(),
                cutoff_at.as_deref(),
            )
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_record_source_view_batch(
    window: tauri::WebviewWindow,
    request: insar_application_service::RecordSourceViewBatchRequest,
) -> Result<insar_application_service::RecordSourceViewBatchOutcome, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .record_source_view_batch(request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_provider_capabilities(
    window: tauri::WebviewWindow,
) -> Result<ProviderCapabilitiesResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .provider_capabilities()
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Read-only typed capability projection. It does not search, authenticate,
/// download, mutate Store state, or alter product policy.
#[tauri::command]
pub async fn application_effective_capability(
    window: tauri::WebviewWindow,
    capability_id: String,
) -> Result<Option<EffectiveCapabilityStatus>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .effective_capability(&capability_id)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_search_start(
    window: tauri::WebviewWindow,
    request: insar_application_service::UnifiedSearchRequest,
    bypass_cache: Option<bool>,
) -> Result<insar_core::SearchProgress, ShellError> {
    // 检索启动需要获取 Store/运行时锁；批量建任务或调度器持锁时若在主线程
    // 同步等待会冻结整个 WebView（地图台卡死）。改为后台阻塞线程执行。
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let bypass_cache = bypass_cache.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .search_start_with_options(request, bypass_cache)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_search_progress(
    window: tauri::WebviewWindow,
    request_id: String,
) -> Result<Option<insar_core::SearchProgress>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .search_progress(&request_id)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))
}

#[tauri::command]
pub async fn application_search_cancel(
    window: tauri::WebviewWindow,
    request_id: String,
) -> Result<bool, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .search_cancel(&request_id)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_sar_search_and_freeze(
    window: tauri::WebviewWindow,
    request: ApplicationSarSearchAndFreezeRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .sar_search_and_freeze(&request)
            .map_err(|error| application_sar_error(&request, error))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub fn application_sar_search_progress(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request_id: String,
) -> Result<Option<SarSearchProgressUpdate>, ShellError> {
    validate_application_window(&window)?;
    Ok(state.sar_search_progress(&request_id))
}

#[tauri::command]
pub async fn application_sar_background_count(
    window: tauri::WebviewWindow,
    request: ApplicationSarBackgroundCountRequest,
) -> Result<ApplicationSarBackgroundCountResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .sar_background_count_and_update(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_catalog_search_and_freeze(
    window: tauri::WebviewWindow,
    request: ApplicationCatalogSearchAndFreezeRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .catalog_search_and_freeze(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Issue #3 R2 B4: route-neutral catalogue intent. Planning and the
/// existing catalogue path run off the Tauri main thread like the seed form.
#[tauri::command]
pub async fn application_catalog_intent_search_and_freeze(
    window: tauri::WebviewWindow,
    request: ApplicationCatalogIntentSearchAndFreezeRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .catalog_intent_search_and_freeze(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// #22 B slice 3(c): cancel a catalogue search. A search that already
/// showed its first page keeps the arrived rows (state cancelled, possibly
/// incomplete); sealing them runs off the Tauri main thread.
#[tauri::command]
pub async fn application_cancel_catalog_search(
    window: tauri::WebviewWindow,
    request_id: String,
) -> Result<insar_core::SearchCancelOutcome, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .cancel_catalog_search(&request_id)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub fn application_cancel_request(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request_id: String,
) -> Result<bool, ShellError> {
    validate_application_window(&window)?;
    state.cancel_request(&request_id).map_err(application_error)
}

#[tauri::command]
pub async fn application_account_session_statuses(
    window: tauri::WebviewWindow,
) -> Result<Vec<AccountSessionStatus>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .account_session_statuses()
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_cdse_session_status(
    window: tauri::WebviewWindow,
) -> Result<CdseSessionStatus, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .cdse_session_status()
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub fn application_cdse_login(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request: CdseLoginRequest,
) -> Result<CdseSessionStatus, ShellError> {
    validate_application_window(&window)?;
    let CdseLoginRequest {
        username,
        password,
        totp,
    } = request;
    let request = if username.trim().is_empty() && password.is_empty() {
        let (username, password) = resolve_desktop_cdse_login().map_err(credential_error)?;
        CdseLoginRequest {
            username: username.to_string(),
            password: password.to_string(),
            totp,
        }
    } else {
        CdseLoginRequest {
            username,
            password,
            totp,
        }
    };
    invalidate_credential_status_cache();
    let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
    let status = state.cdse_login(request).map_err(application_error)?;
    Ok(status)
}

#[tauri::command]
pub fn application_cdse_logout(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
) -> Result<CdseSessionStatus, ShellError> {
    validate_application_window(&window)?;
    invalidate_credential_status_cache();
    let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
    let status = state.cdse_logout().map_err(application_error)?;
    Ok(status)
}

#[tauri::command]
pub fn application_cdse_network_policy(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
) -> Result<CdseNetworkMode, ShellError> {
    validate_application_window(&window)?;
    state.cdse_network_policy().map_err(application_error)
}

#[tauri::command]
pub fn application_set_cdse_network_policy(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    mode: CdseNetworkMode,
) -> Result<CdseSessionStatus, ShellError> {
    validate_application_window(&window)?;
    state
        .set_cdse_network_policy(mode)
        .map_err(application_error)
}

#[tauri::command]
pub fn application_cdse_network_diagnostic(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    mode: CdseNetworkMode,
) -> Result<CdseNetworkDiagnosticResult, ShellError> {
    validate_application_window(&window)?;
    state
        .cdse_network_diagnostic(mode)
        .map_err(application_error)
}

#[tauri::command]
pub async fn application_preview_asset(
    window: tauri::WebviewWindow,
    request: PreviewAssetRequest,
) -> Result<ResolvedPreviewAsset, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .preview_asset(request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub fn application_save_preview_asset(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request: PreviewSaveRequest,
) -> Result<PreviewSaveResponse, ShellError> {
    validate_application_window(&window)?;
    state.save_preview_asset(request).map_err(application_error)
}

#[tauri::command]
pub async fn application_cdse_quicklook(
    window: tauri::WebviewWindow,
    request: CdseQuicklookRequest,
) -> Result<CdseQuicklookResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .cdse_quicklook(request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_sentinel2_map_preview(
    window: tauri::WebviewWindow,
    request: Sentinel2MapPreviewRequest,
) -> Result<Sentinel2MapPreviewResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .sentinel2_map_preview(request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_usgs_session_status(
    window: tauri::WebviewWindow,
) -> Result<UsgsM2mDesktopSessionStatus, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .usgs_m2m_session_status()
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_usgs_login(
    window: tauri::WebviewWindow,
    request: UsgsM2mLoginRequest,
) -> Result<UsgsM2mDesktopSessionStatus, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    // Login performs network I/O and a USGS failure can run the bounded
    // on-failure probe; keep it off the Tauri UI thread.
    tauri::async_runtime::spawn_blocking(move || {
        let UsgsM2mLoginRequest {
            username,
            application_token,
        } = request;
        let request = if username.trim().is_empty() && application_token.is_empty() {
            let (username, application_token) =
                resolve_desktop_usgs_login().map_err(credential_error)?;
            UsgsM2mLoginRequest {
                username: username.to_string(),
                application_token: application_token.to_string(),
            }
        } else {
            UsgsM2mLoginRequest {
                username,
                application_token,
            }
        };
        invalidate_credential_status_cache();
        let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
        app.state::<ApplicationServiceState>()
            .usgs_m2m_login(request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_usgs_logout(
    window: tauri::WebviewWindow,
) -> Result<UsgsM2mDesktopSessionStatus, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        invalidate_credential_status_cache();
        let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
        app.state::<ApplicationServiceState>()
            .usgs_m2m_logout()
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_landsat_browse(
    window: tauri::WebviewWindow,
    request: LandsatBrowseRequest,
) -> Result<LandsatBrowseResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .landsat_browse(request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_landsat_asset_details(
    window: tauri::WebviewWindow,
    request: LandsatAssetDetailsRequest,
) -> Result<LandsatAssetDetailsResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .landsat_asset_details(request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_bhoonidhi_asset_size(
    window: tauri::WebviewWindow,
    request: BhoonidhiAssetSizeRequest,
) -> Result<BhoonidhiAssetSizeResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .bhoonidhi_asset_size(request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_landsat_bundle_task(
    window: tauri::WebviewWindow,
    request: LandsatCreateBundleTaskRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_landsat_bundle_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[derive(Clone, Debug, Serialize)]
pub struct DesktopEarthdataInput {
    pub mode: &'static str,
    pub token: &'static str,
    pub username: &'static str,
    pub password: &'static str,
}

#[derive(Clone, Debug, Serialize)]
pub struct DesktopCredentialStatus {
    pub ok: bool,
    pub cdse: String,
    pub usgs: String,
    pub earthdata: String,
    pub earthdata_input: DesktopEarthdataInput,
    pub bhoonidhi: String,
    pub opentopography: String,
    pub gacos: String,
    pub cds: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct DesktopCredentialMutation {
    pub ok: bool,
    pub status: DesktopCredentialStatus,
    pub removed: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct DesktopEarthdataAuth {
    pub ok: bool,
    pub configured: bool,
    pub status: &'static str,
    pub message: &'static str,
}

use crate::application::{
    current_cds_env_digest, current_netrc_metadata_fingerprint, NetrcFingerprintEntry,
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct CredentialEnvKey {
    vault_path: Option<String>,
    local_app_data: Option<String>,
    home: Option<String>,
    isolate_empty_keychain: Option<String>,
    earthdata_env_digest: [u8; 32],
    netrc_fingerprint: Vec<NetrcFingerprintEntry>,
    cds_env_digest: [u8; 32],
}

fn current_credential_env_key() -> CredentialEnvKey {
    use sha2::Digest as _;
    let env_opt = |name: &str| std::env::var(name).ok();
    let vault_path = env_opt("EOSTAGE_MAC_CREDENTIAL_VAULT_PATH");
    let local_app_data = env_opt("LOCALAPPDATA");
    let home = env_opt("HOME");
    let isolate_empty_keychain = env_opt("EOSTAGE_ISOLATE_EMPTY_KEYCHAIN");

    let mut hasher = sha2::Sha256::new();
    let token_present = env_opt("EARTHDATA_TOKEN").is_some_and(|v| !v.trim().is_empty());
    hasher.update([u8::from(token_present)]);
    let username = env_opt("INSAR_EARTHDATA_USERNAME")
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_default();
    hasher.update((username.len() as u64).to_le_bytes());
    hasher.update(username.as_bytes());
    let password_present = env_opt("INSAR_EARTHDATA_PASSWORD").is_some_and(|v| !v.is_empty());
    hasher.update([u8::from(password_present)]);
    let earthdata_env_digest: [u8; 32] = hasher.finalize().into();

    let netrc_fingerprint = current_netrc_metadata_fingerprint();
    let cds_env_digest = current_cds_env_digest();

    CredentialEnvKey {
        vault_path,
        local_app_data,
        home,
        isolate_empty_keychain,
        earthdata_env_digest,
        netrc_fingerprint,
        cds_env_digest,
    }
}

fn credential_status_is_cacheable(status: &DesktopCredentialStatus) -> bool {
    ![
        status.earthdata.as_str(),
        status.cdse.as_str(),
        status.usgs.as_str(),
        status.bhoonidhi.as_str(),
        status.opentopography.as_str(),
        status.gacos.as_str(),
        status.cds.as_str(),
    ]
    .contains(&"unavailable")
}

struct CachedCredentialSnapshot {
    generation: u64,
    env_key: CredentialEnvKey,
    status: DesktopCredentialStatus,
}

struct SingleflightResetGuard<'a> {
    loading: &'a std::sync::Mutex<bool>,
    load_done: &'a std::sync::Condvar,
}

impl Drop for SingleflightResetGuard<'_> {
    fn drop(&mut self) {
        let mut active = self
            .loading
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *active = false;
        self.load_done.notify_all();
    }
}

struct CredentialStatusCache {
    generation: std::sync::atomic::AtomicU64,
    snapshot: std::sync::RwLock<Option<CachedCredentialSnapshot>>,
    loading: std::sync::Mutex<bool>,
    load_done: std::sync::Condvar,
}

impl CredentialStatusCache {
    const fn new() -> Self {
        Self {
            generation: std::sync::atomic::AtomicU64::new(0),
            snapshot: std::sync::RwLock::new(None),
            loading: std::sync::Mutex::new(false),
            load_done: std::sync::Condvar::new(),
        }
    }

    fn invalidate(&self) {
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut guard = self
            .snapshot
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = None;
    }

    fn try_get_cached(
        &self,
        gen: u64,
        env_key: &CredentialEnvKey,
    ) -> Option<DesktopCredentialStatus> {
        let guard = self
            .snapshot
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.as_ref().and_then(|cached| {
            (cached.generation == gen && &cached.env_key == env_key).then(|| cached.status.clone())
        })
    }

    fn get_or_load(
        &self,
        env_key_fn: impl Fn() -> CredentialEnvKey,
        loader: impl FnOnce() -> DesktopCredentialStatus,
    ) -> DesktopCredentialStatus {
        let env_key = env_key_fn();
        let gen = self.generation.load(std::sync::atomic::Ordering::SeqCst);
        if let Some(status) = self.try_get_cached(gen, &env_key) {
            return status;
        }

        // Singleflight coordination: concurrent cold misses share one parallel
        // 6-way OS Keychain load instead of spawning 6 * N threads.
        let mut loading_guard = self
            .loading
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while *loading_guard {
            loading_guard = self
                .load_done
                .wait(loading_guard)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let next_env_key = env_key_fn();
            let next_gen = self.generation.load(std::sync::atomic::Ordering::SeqCst);
            if let Some(status) = self.try_get_cached(next_gen, &next_env_key) {
                return status;
            }
        }

        let load_env_key = env_key_fn();
        let load_gen = self.generation.load(std::sync::atomic::Ordering::SeqCst);
        if let Some(status) = self.try_get_cached(load_gen, &load_env_key) {
            return status;
        }
        *loading_guard = true;
        drop(loading_guard);
        let _reset = SingleflightResetGuard {
            loading: &self.loading,
            load_done: &self.load_done,
        };

        let fresh = loader();
        if credential_status_is_cacheable(&fresh)
            && self.generation.load(std::sync::atomic::Ordering::SeqCst) == load_gen
            && env_key_fn() == load_env_key
        {
            let mut guard = self
                .snapshot
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if self.generation.load(std::sync::atomic::Ordering::SeqCst) == load_gen {
                *guard = Some(CachedCredentialSnapshot {
                    generation: load_gen,
                    env_key: load_env_key,
                    status: fresh.clone(),
                });
            }
        }
        fresh
    }
}

struct InvalidateCredentialCacheOnDrop;

impl Drop for InvalidateCredentialCacheOnDrop {
    fn drop(&mut self) {
        invalidate_credential_status_cache();
    }
}

static CREDENTIAL_STATUS_CACHE: CredentialStatusCache = CredentialStatusCache::new();

pub(crate) fn invalidate_credential_status_cache() {
    CREDENTIAL_STATUS_CACHE.invalidate();
}

fn load_credential_status_parallel<F1, F2, F3, F4, F5, F6, F7>(
    earthdata_fn: F1,
    cdse_fn: F2,
    usgs_fn: F3,
    bhoonidhi_fn: F4,
    opentopography_fn: F5,
    gacos_fn: F6,
    cds_fn: F7,
) -> DesktopCredentialStatus
where
    F1: FnOnce() -> String + Send,
    F2: FnOnce() -> String + Send,
    F3: FnOnce() -> String + Send,
    F4: FnOnce() -> String + Send,
    F5: FnOnce() -> String + Send,
    F6: FnOnce() -> String + Send,
    F7: FnOnce() -> String + Send,
{
    let (earthdata, cdse, usgs, bhoonidhi, opentopography, gacos, cds) =
        std::thread::scope(|scope| {
            let h_earthdata = scope.spawn(earthdata_fn);
            let h_cdse = scope.spawn(cdse_fn);
            let h_usgs = scope.spawn(usgs_fn);
            let h_bhoonidhi = scope.spawn(bhoonidhi_fn);
            let h_opentopography = scope.spawn(opentopography_fn);
            let h_gacos = scope.spawn(gacos_fn);
            let h_cds = scope.spawn(cds_fn);
            (
                h_earthdata
                    .join()
                    .unwrap_or_else(|_| "unavailable".to_owned()),
                h_cdse.join().unwrap_or_else(|_| "unavailable".to_owned()),
                h_usgs.join().unwrap_or_else(|_| "unavailable".to_owned()),
                h_bhoonidhi
                    .join()
                    .unwrap_or_else(|_| "unavailable".to_owned()),
                h_opentopography
                    .join()
                    .unwrap_or_else(|_| "unavailable".to_owned()),
                h_gacos.join().unwrap_or_else(|_| "unavailable".to_owned()),
                h_cds.join().unwrap_or_else(|_| "unavailable".to_owned()),
            )
        });
    let mode = if earthdata == "token" || earthdata == "env-token" {
        "token"
    } else if earthdata.starts_with("login:") {
        "login"
    } else if earthdata == "netrc" {
        "netrc"
    } else {
        "none"
    };
    DesktopCredentialStatus {
        ok: true,
        cdse,
        usgs,
        earthdata,
        earthdata_input: DesktopEarthdataInput {
            mode,
            token: "",
            username: "",
            password: "",
        },
        bhoonidhi,
        opentopography,
        gacos,
        cds,
    }
}

fn credential_status_payload() -> DesktopCredentialStatus {
    CREDENTIAL_STATUS_CACHE.get_or_load(current_credential_env_key, || {
        load_credential_status_parallel(
            desktop_earthdata_status,
            desktop_cdse_status,
            desktop_usgs_status,
            desktop_bhoonidhi_status,
            desktop_opentopography_status,
            desktop_gacos_status,
            desktop_cds_status,
        )
    })
}

fn credential_error(error: DesktopCredentialError) -> ShellError {
    ShellError::new(error.code(), error.reason_zh())
}

fn credential_mutation(removed: bool) -> DesktopCredentialMutation {
    invalidate_credential_status_cache();
    DesktopCredentialMutation {
        ok: true,
        status: credential_status_payload(),
        removed,
    }
}

#[tauri::command]
pub async fn credential_status(
    window: tauri::WebviewWindow,
) -> Result<DesktopCredentialStatus, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(credential_status_payload)
        .await
        .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))
}

#[tauri::command]
pub async fn credential_bhoonidhi_auth(window: tauri::WebviewWindow) -> Result<Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .bhoonidhi_authentication_check()
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn credential_bhoonidhi_session_status(
    window: tauri::WebviewWindow,
) -> Result<BhoonidhiDesktopSessionStatus, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .bhoonidhi_session_status()
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[cfg(feature = "bhoonidhi-auth-revoke-acceptance")]
#[tauri::command]
pub fn acceptance_bhoonidhi_auth_generation(
    window: tauri::WebviewWindow,
    task_id: String,
) -> Result<u64, ShellError> {
    validate_application_window(&window)?;
    window
        .app_handle()
        .state::<ApplicationServiceState>()
        .bhoonidhi_auth_revoke_acceptance_generation(&task_id)
        .map_err(application_error)
}

#[cfg(feature = "bhoonidhi-auth-revoke-acceptance")]
#[tauri::command]
pub async fn acceptance_bhoonidhi_auth_revoke_once(
    window: tauri::WebviewWindow,
    task_id: String,
    generation: u64,
) -> Result<(), ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .bhoonidhi_auth_revoke_acceptance_once(&task_id, generation)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

// Intentionally not Debug: this one-shot IPC response contains a selected secret.
#[derive(Serialize)]
pub struct DesktopCredentialReveal {
    pub ok: bool,
    pub value: Option<String>,
}

#[tauri::command]
pub fn credential_reveal(
    window: tauri::WebviewWindow,
    field: insar_download::DesktopCredentialField,
) -> Result<DesktopCredentialReveal, ShellError> {
    validate_application_window(&window)?;
    let value = insar_download::reveal_desktop_credential_field(field).map_err(credential_error)?;
    Ok(DesktopCredentialReveal {
        ok: true,
        value: value.map(|value| value.to_string()),
    })
}

#[tauri::command]
pub async fn credential_read_for_edit(
    window: tauri::WebviewWindow,
    field: insar_download::DesktopCredentialField,
) -> Result<DesktopCredentialReveal, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let value =
            insar_download::read_desktop_credential_for_edit(field).map_err(credential_error)?;
        Ok(DesktopCredentialReveal {
            ok: true,
            value: value.map(|value| value.to_string()),
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Explicit desktop-window credential read for an existing saved model channel key
/// (Owner requirement 2026-11-12 #3: saved channel keys stay visible/masked in Settings
/// instead of disappearing into an empty box after save; status polling via `agent_channels_get`
/// continues to project only `key_ready: bool`).
#[tauri::command]
pub async fn credential_agent_channel_key_read(
    window: tauri::WebviewWindow,
    channel_id: String,
) -> Result<DesktopCredentialReveal, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let trimmed = channel_id.trim();
        if trimmed.is_empty() {
            return Ok(DesktopCredentialReveal {
                ok: true,
                value: None,
            });
        }
        if insar_agent_model::channels::is_reserved_channel_id(trimmed)
            || crate::eostage_account::is_official_channel_id(trimmed)
        {
            return Err(agent_error(insar_agent::session::HostError::Invalid));
        }
        let is_saved_channel = app
            .state::<AgentHostState>()
            .has_saved_channel(trimmed)
            .map_err(agent_error)?;
        if !is_saved_channel {
            return Err(agent_error(insar_agent::session::HostError::NotFound));
        }
        let value = insar_download::with_desktop_agent_model_key(trimmed, |key| key.to_owned())
            .map_err(credential_error)?;
        if crate::oauth_login::classify_channel_secret_auth_meta(value.as_deref()).auth_kind
            == "subscription"
        {
            return Ok(DesktopCredentialReveal {
                ok: true,
                value: None,
            });
        }
        Ok(DesktopCredentialReveal { ok: true, value })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[derive(Serialize)]
pub struct DesktopCredentialEditAcknowledgement {
    pub ok: bool,
}

#[tauri::command]
pub async fn credential_update_field(
    window: tauri::WebviewWindow,
    field: insar_download::DesktopCredentialField,
    value: String,
) -> Result<DesktopCredentialEditAcknowledgement, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        invalidate_credential_status_cache();
        let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
        insar_download::update_desktop_credential_field(field, value).map_err(credential_error)?;
        if matches!(
            field,
            insar_download::DesktopCredentialField::EarthdataUsername
                | insar_download::DesktopCredentialField::EarthdataPassword
                | insar_download::DesktopCredentialField::EarthdataToken
        ) {
            if let Some(hyp3) = app.try_state::<crate::hyp3::Hyp3RuntimeState>() {
                hyp3.invalidate_token_cache();
            }
        }
        Ok(DesktopCredentialEditAcknowledgement { ok: true })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

pub(crate) fn earthdata_auth_proxy_policy(
    state: &ApplicationServiceState,
) -> insar_core::ProxyPolicy {
    state.channel_proxy_policy(insar_core::NetworkSourceChannel::Earthdata)
}

#[tauri::command]
pub async fn credential_earthdata_auth(
    window: tauri::WebviewWindow,
    force: Option<bool>,
) -> Result<DesktopEarthdataAuth, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let proxy_policy = earthdata_auth_proxy_policy(&app.state::<ApplicationServiceState>());
    tauri::async_runtime::spawn_blocking(move || {
        credential_earthdata_auth_blocking(proxy_policy, force)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

fn credential_earthdata_auth_blocking(
    proxy_policy: insar_core::ProxyPolicy,
    force: Option<bool>,
) -> Result<DesktopEarthdataAuth, ShellError> {
    let configured_status = desktop_earthdata_status();
    let configured = !matches!(configured_status.as_str(), "none" | "unavailable");
    if !configured {
        return Ok(DesktopEarthdataAuth {
            ok: true,
            configured: false,
            status: "missing",
            message: "未读取到 Earthdata/ASF 凭证，请在设置中保存 Token 或账号密码。",
        });
    }
    if force != Some(true) {
        return Ok(DesktopEarthdataAuth {
            ok: true,
            configured: true,
            status: "unknown",
            message: "已读取系统凭证存储；仅在手动点击检测登录时联网验证。",
        });
    }

    let auth = match resolve_earthdata_credential(EarthdataCredentialSource::Auto, None) {
        Ok(auth) => auth,
        Err(EarthdataCredentialError::Missing) => {
            return Ok(DesktopEarthdataAuth {
                ok: true,
                configured: false,
                status: "missing",
                message: "未读取到可用的 Earthdata/ASF 凭证。",
            });
        }
        Err(EarthdataCredentialError::Invalid | EarthdataCredentialError::NetrcParse) => {
            return Ok(DesktopEarthdataAuth {
                ok: true,
                configured: true,
                status: "invalid",
                message: "Earthdata/ASF 凭据格式无效，请检查后重新保存。",
            });
        }
        Err(_) => {
            return Ok(DesktopEarthdataAuth {
                ok: true,
                configured: true,
                status: "unavailable",
                message: "无法安全读取 Earthdata/ASF 凭据，尚未执行远端检测。",
            });
        }
    };
    let transfer = HttpTransfer::new_with_proxy_policy(
        TransferOptions {
            max_attempts: 1,
            backoff: Duration::ZERO,
            timeout: Duration::from_secs(8),
            ..TransferOptions::default()
        },
        proxy_policy,
    )
    .map_err(|_| {
        ShellError::new(
            "EARTHDATA_AUTH_PROBE_UNAVAILABLE",
            "无法创建 Earthdata 登录检测客户端",
        )
    })?;
    let (status, message) = match transfer.probe_earthdata_auth(&auth) {
        EarthdataAuthProbeOutcome::Valid => ("valid", "Earthdata Login 已确认当前凭据有效。"),
        EarthdataAuthProbeOutcome::Invalid => (
            "invalid",
            "Earthdata Login 拒绝了当前账号密码或 Token，请检查凭据。",
        ),
        EarthdataAuthProbeOutcome::ReachableUnverified => (
            "unknown",
            "Earthdata Login 服务可达；当前 Token 暂无法免变更直接核验，下载时仍按原认证链使用。",
        ),
        EarthdataAuthProbeOutcome::Unavailable => (
            "unavailable",
            "无法连接 Earthdata Login 或服务暂时不可用；已保存凭据未被修改。",
        ),
    };
    Ok(DesktopEarthdataAuth {
        ok: true,
        configured: true,
        status,
        message,
    })
}

#[tauri::command]
pub fn credential_save_cdse_login(
    window: tauri::WebviewWindow,
    username: String,
    password: String,
) -> Result<DesktopCredentialMutation, ShellError> {
    validate_application_window(&window)?;
    invalidate_credential_status_cache();
    let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
    store_desktop_cdse_login(&username, &password).map_err(credential_error)?;
    Ok(credential_mutation(false))
}

#[tauri::command]
pub fn credential_clear_cdse(
    window: tauri::WebviewWindow,
) -> Result<DesktopCredentialMutation, ShellError> {
    validate_application_window(&window)?;
    invalidate_credential_status_cache();
    let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
    let removed = clear_desktop_cdse().map_err(credential_error)?;
    Ok(credential_mutation(removed))
}

#[tauri::command]
pub fn credential_save_usgs_login(
    window: tauri::WebviewWindow,
    username: String,
    application_token: String,
) -> Result<DesktopCredentialMutation, ShellError> {
    validate_application_window(&window)?;
    invalidate_credential_status_cache();
    let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
    store_desktop_usgs_login(&username, &application_token).map_err(credential_error)?;
    Ok(credential_mutation(false))
}

#[tauri::command]
pub fn credential_clear_usgs(
    window: tauri::WebviewWindow,
) -> Result<DesktopCredentialMutation, ShellError> {
    validate_application_window(&window)?;
    invalidate_credential_status_cache();
    let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
    let removed = clear_desktop_usgs().map_err(credential_error)?;
    Ok(credential_mutation(removed))
}

#[tauri::command]
pub fn credential_save_earthdata_token(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    token: String,
) -> Result<DesktopCredentialMutation, ShellError> {
    validate_application_window(&window)?;
    invalidate_credential_status_cache();
    let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
    store_desktop_earthdata_token(&token).map_err(credential_error)?;
    state.earthdata_credentials_changed();
    if let Some(hyp3) = window
        .app_handle()
        .try_state::<crate::hyp3::Hyp3RuntimeState>()
    {
        hyp3.invalidate_token_cache();
    }
    Ok(credential_mutation(false))
}

#[tauri::command]
pub fn credential_save_earthdata_login(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    username: String,
    password: String,
) -> Result<DesktopCredentialMutation, ShellError> {
    validate_application_window(&window)?;
    invalidate_credential_status_cache();
    let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
    store_desktop_earthdata_login(&username, &password).map_err(credential_error)?;
    state.earthdata_credentials_changed();
    if let Some(hyp3) = window
        .app_handle()
        .try_state::<crate::hyp3::Hyp3RuntimeState>()
    {
        hyp3.invalidate_token_cache();
    }
    Ok(credential_mutation(false))
}

#[tauri::command]
pub fn credential_clear_earthdata(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
) -> Result<DesktopCredentialMutation, ShellError> {
    validate_application_window(&window)?;
    invalidate_credential_status_cache();
    let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
    let removed = clear_desktop_earthdata().map_err(credential_error)?;
    state.earthdata_credentials_changed();
    if let Some(hyp3) = window
        .app_handle()
        .try_state::<crate::hyp3::Hyp3RuntimeState>()
    {
        hyp3.invalidate_token_cache();
    }
    Ok(credential_mutation(removed))
}

#[tauri::command]
pub fn credential_save_bhoonidhi_login(
    window: tauri::WebviewWindow,
    username: String,
    password: String,
) -> Result<DesktopCredentialMutation, ShellError> {
    validate_application_window(&window)?;
    invalidate_credential_status_cache();
    let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
    store_desktop_bhoonidhi_login(&username, &password).map_err(credential_error)?;
    Ok(credential_mutation(false))
}

#[tauri::command]
pub fn credential_clear_bhoonidhi(
    window: tauri::WebviewWindow,
) -> Result<DesktopCredentialMutation, ShellError> {
    validate_application_window(&window)?;
    invalidate_credential_status_cache();
    let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
    let removed = clear_desktop_bhoonidhi().map_err(credential_error)?;
    Ok(credential_mutation(removed))
}

#[tauri::command]
pub fn credential_save_opentopography_key(
    window: tauri::WebviewWindow,
    api_key: String,
) -> Result<DesktopCredentialMutation, ShellError> {
    validate_application_window(&window)?;
    invalidate_credential_status_cache();
    let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
    store_desktop_opentopography_key(&api_key).map_err(credential_error)?;
    Ok(credential_mutation(false))
}

#[tauri::command]
pub fn credential_clear_opentopography_key(
    window: tauri::WebviewWindow,
) -> Result<DesktopCredentialMutation, ShellError> {
    validate_application_window(&window)?;
    invalidate_credential_status_cache();
    let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
    let removed = clear_desktop_opentopography_key().map_err(credential_error)?;
    Ok(credential_mutation(removed))
}

#[tauri::command]
pub fn credential_save_gacos_email(
    window: tauri::WebviewWindow,
    email: String,
) -> Result<DesktopCredentialMutation, ShellError> {
    validate_application_window(&window)?;
    invalidate_credential_status_cache();
    let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
    store_desktop_gacos_email(&email).map_err(credential_error)?;
    Ok(credential_mutation(false))
}

#[tauri::command]
pub fn credential_clear_gacos_email(
    window: tauri::WebviewWindow,
) -> Result<DesktopCredentialMutation, ShellError> {
    validate_application_window(&window)?;
    invalidate_credential_status_cache();
    let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
    let removed = clear_desktop_gacos_email().map_err(credential_error)?;
    Ok(credential_mutation(removed))
}

#[tauri::command]
pub async fn credential_save_cds_key(
    window: tauri::WebviewWindow,
    api_key: String,
) -> Result<DesktopCredentialMutation, ShellError> {
    let api_key = zeroize::Zeroizing::new(api_key);
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        invalidate_credential_status_cache();
        let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
        store_desktop_cds_key(api_key.as_str()).map_err(credential_error)?;
        Ok(credential_mutation(false))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn credential_clear_cds_key(
    window: tauri::WebviewWindow,
) -> Result<DesktopCredentialMutation, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        invalidate_credential_status_cache();
        let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
        let removed = clear_desktop_cds_key().map_err(credential_error)?;
        Ok(credential_mutation(removed))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_landsat_asset_task(
    window: tauri::WebviewWindow,
    request: LandsatCreateAssetTaskRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_landsat_asset_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_reviewed_mpc_asset_task(
    window: tauri::WebviewWindow,
    request: ReviewedMpcCreateAssetTaskRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_reviewed_mpc_asset_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_landsat_bundle_batch_task(
    window: tauri::WebviewWindow,
    request: insar_application_service::LandsatCreateBundleBatchTaskRequest,
) -> Result<insar_application_service::LandsatCreateBundleBatchTaskResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_landsat_bundle_batch_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_landsat_asset_batch_task(
    window: tauri::WebviewWindow,
    request: insar_application_service::LandsatCreateAssetBatchTaskRequest,
) -> Result<insar_application_service::LandsatCreateAssetBatchTaskResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_landsat_asset_batch_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_task_delivery_admission(
    window: tauri::WebviewWindow,
    task_id: String,
) -> Result<Option<insar_application_service::OpticalDeliveryAdmissionSummary>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .task_delivery_admission(&task_id)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_optical_preparation_progress(
    window: tauri::WebviewWindow,
    request_id: String,
) -> Result<Option<insar_application_service::OpticalPreparationProgress>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .optical_preparation_progress(&request_id)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_sentinel2_archive_batch_task(
    window: tauri::WebviewWindow,
    request: Sentinel2CreateArchiveBatchTaskRequest,
) -> Result<Sentinel2CreateArchiveBatchTaskResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_sentinel2_archive_batch_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_sentinel2_archive_task(
    window: tauri::WebviewWindow,
    request: Sentinel2CreateArchiveTaskRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_sentinel2_archive_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_sentinel2_band_task(
    window: tauri::WebviewWindow,
    request: Sentinel2CreateBandTaskRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_sentinel2_band_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_sentinel2_band_batch_task(
    window: tauri::WebviewWindow,
    request: insar_application_service::Sentinel2CreateBandBatchTaskRequest,
) -> Result<insar_application_service::Sentinel2CreateBandBatchTaskResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_sentinel2_band_batch_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_sentinel2_l1c_band_batch_task(
    window: tauri::WebviewWindow,
    request: insar_application_service::Sentinel2L1cCreateBandBatchTaskRequest,
) -> Result<insar_application_service::Sentinel2L1cCreateBandBatchTaskResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_sentinel2_l1c_band_batch_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

fn optical_derived_error_code(reason: &str) -> Option<&'static str> {
    [
        "OPTICAL_DERIVED_SOURCE_UNSUPPORTED",
        "OPTICAL_MOSAIC_TEMPORAL_SPAN_EXCEEDED",
        "OPTICAL_CLOUD_MASK_BAND_MISSING",
        "OPTICAL_CLOUD_MASK_UNSUPPORTED_L1C",
        "OPTICAL_AOI_MISSING",
        "OPTICAL_AOI_INVALID",
        "OPTICAL_DERIVED_SECRET_REJECTED",
        "OPTICAL_DERIVED_BAND_MISSING",
        "OPTICAL_DERIVED_BAND_UNSUPPORTED",
        "AOI_SCENE_DISJOINT",
        "OPTICAL_PRECHECK_BLOCKED",
        "OPTICAL_SOURCE_BATCH_NOT_FOUND",
        "OPTICAL_SOURCE_REVISION_CONFLICT",
        "OPTICAL_DERIVED_SCENE_COUNT_INVALID",
        "OPTICAL_READBACK_VERIFY_FAILED",
        "GIS_ENGINE_UNAVAILABLE",
    ]
    .into_iter()
    .find(|code| reason.contains(code))
}

#[tauri::command]
pub async fn application_precheck_optical_aoi_coverage(
    window: tauri::WebviewWindow,
    request: insar_application_service::OpticalDerivedPrecheckBatchRequest,
) -> Result<insar_gis::OpticalPrecheckReport, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .precheck_optical_aoi_coverage(request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_optical_derived_task(
    window: tauri::WebviewWindow,
    request: insar_application_service::OpticalDerivedCreateTaskRequest,
) -> Result<insar_application_service::OpticalDerivedTaskCreatedResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_optical_derived_task(request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_hls_band_batch_task(
    window: tauri::WebviewWindow,
    request: insar_application_service::HlsCreateBandBatchTaskRequest,
) -> Result<insar_application_service::HlsCreateBandBatchTaskResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_hls_band_batch_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub fn application_nisar_remote_subset_capability(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
) -> Result<NisarRemoteSubsetCapability, ShellError> {
    validate_application_window(&window)?;
    state
        .nisar_remote_subset_capability()
        .map_err(application_error)
}

#[tauri::command]
pub async fn application_create_nisar_remote_subset_task(
    window: tauri::WebviewWindow,
    request: NisarCreateRemoteSubsetTaskRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_nisar_remote_subset_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_prepare_nisar_subset_intent_v2(
    window: tauri::WebviewWindow,
    request: NisarPrepareSubsetIntentV2Request,
) -> Result<NisarPreparedSubsetIntentV2, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .prepare_nisar_subset_intent_v2(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_confirm_nisar_subset_task_v2(
    window: tauri::WebviewWindow,
    request: NisarConfirmSubsetTaskV2Request,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .confirm_nisar_subset_task_v2(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_preflight_nisar_subset_batch_v2(
    window: tauri::WebviewWindow,
    request: NisarPreflightSubsetBatchV2Request,
) -> Result<NisarPreflightSubsetBatchV2, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .preflight_nisar_subset_batch_v2(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_prepare_nisar_subset_batch_v2(
    window: tauri::WebviewWindow,
    request: NisarPrepareSubsetBatchV2Request,
) -> Result<NisarPreparedSubsetBatchV2, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .prepare_nisar_subset_batch_v2(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_confirm_nisar_subset_batch_task_v2(
    window: tauri::WebviewWindow,
    request: NisarConfirmSubsetBatchTaskV2Request,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let app_for_watcher = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let snapshot = state
            .confirm_nisar_subset_batch_task_v2(&request)
            .map_err(application_error)?;
        if request.concat_adjacent_rslc_frames {
            let aoi_bbox_wgs84 = request.items.first().and_then(|item| {
                crate::geodata_tools::extract_geojson_bbox_wgs84(
                    &item.prepared_intent.requested_geometry.canonical_geojson,
                )
            });
            let band_hint = request
                .items
                .first()
                .and_then(|item| item.source_item_id.contains("NISAR_S1_").then_some("S"))
                .unwrap_or("L")
                .to_owned();
            let service = state.agent_application().0;
            crate::geodata_tools::spawn_nisar_rslc_concat_after_v2_task(
                app_for_watcher,
                service,
                request.task_id,
                request.output_root,
                aoi_bbox_wgs84,
                band_hint,
            );
        }
        Ok(snapshot)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_nisar_subset_task_from_scenes_v2(
    window: tauri::WebviewWindow,
    request: NisarCreateSubsetTaskFromScenesV2Request,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let concat_after = request.concat_adjacent_rslc_frames;
    let task_id = request.task_id.clone();
    let output_root = request.output_root.clone();
    let aoi_bbox_wgs84 =
        crate::geodata_tools::extract_geojson_bbox_wgs84(&request.subset_draft_geometry);
    let band_hint = if request
        .items
        .first()
        .is_some_and(|item| item.file_name.starts_with("NISAR_S1_"))
    {
        "S"
    } else {
        "L"
    }
    .to_owned();
    let app_for_watcher = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let snapshot = state
            .create_nisar_subset_task_from_scenes_v2(&request)
            .map_err(application_error)?;
        if concat_after {
            let service = state.agent_application().0;
            crate::geodata_tools::spawn_nisar_rslc_concat_after_v2_task(
                app_for_watcher,
                service,
                task_id,
                output_root,
                aoi_bbox_wgs84,
                band_hint,
            );
        }
        Ok(snapshot)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_append_nisar_subset_batch_task_v2(
    window: tauri::WebviewWindow,
    request: NisarAppendSubsetBatchTaskV2Request,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .append_nisar_subset_batch_task_v2(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_read_nisar_subset_append_context_v2(
    window: tauri::WebviewWindow,
    request: NisarAppendSubsetContextV2Request,
) -> Result<NisarAppendSubsetContextV2, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .read_nisar_subset_append_context_v2(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_preflight_nisar_subset_append_v2(
    window: tauri::WebviewWindow,
    request: NisarPreflightSubsetAppendV2Request,
) -> Result<NisarPreflightSubsetAppendV2, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .preflight_nisar_subset_append_v2(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_nisar_subset_successor_task_v2(
    window: tauri::WebviewWindow,
    request: NisarCreateSubsetSuccessorTaskV2Request,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_nisar_subset_successor_task_v2(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_read_nisar_archived_recovery_context_v2(
    window: tauri::WebviewWindow,
    source_task_id: String,
    new_task_id: String,
) -> Result<insar_application_service::NisarArchivedRecoveryContextV2, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .read_nisar_archived_recovery_context_v2(&source_task_id, &new_task_id)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_nisar_archived_recovery_v2(
    window: tauri::WebviewWindow,
    request: insar_application_service::NisarCreateArchivedRecoveryV2Request,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_nisar_archived_recovery_v2(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_resume_nisar_subset_task(
    window: tauri::WebviewWindow,
    task_id: String,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .resume_nisar_subset_task(&task_id)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_start_newly_confirmed_task(
    window: tauri::WebviewWindow,
    task_id: String,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .start_newly_confirmed_task(&task_id)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_update_search_workbench(
    window: tauri::WebviewWindow,
    request: StoreUpdateWorkbenchRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .update_search_workbench(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_task(
    window: tauri::WebviewWindow,
    batch_id: String,
    revision: u64,
    item_ids: Vec<String>,
    options: insar_application_service::UnifiedCreateTaskOptions,
) -> Result<insar_core::TaskRef, insar_core::TypedError> {
    validate_application_window(&window).map_err(|error| insar_core::TypedError {
        code: error.code.to_owned(),
        message_zh: "窗口未授权".to_owned(),
        retryable: false,
        needs_account: None,
        needs_user_confirmation: false,
    })?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_task(batch_id, revision, item_ids, options)
    })
    .await
    .map_err(|_| insar_core::TypedError {
        code: "V3_APPLICATION_UNAVAILABLE".to_owned(),
        message_zh: "任务服务暂不可用".to_owned(),
        retryable: true,
        needs_account: None,
        needs_user_confirmation: false,
    })?
}

#[tauri::command]
pub async fn application_create_asf_full_scene_task(
    window: tauri::WebviewWindow,
    request: insar_application_service::CreateAsfFullSceneTaskRequest,
) -> Result<insar_core::TaskRef, insar_core::TypedError> {
    validate_application_window(&window).map_err(|error| insar_core::TypedError {
        code: error.code.to_owned(),
        message_zh: "窗口未授权".to_owned(),
        retryable: false,
        needs_account: None,
        needs_user_confirmation: false,
    })?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_asf_full_scene_task(request)
    })
    .await
    .map_err(|_| insar_core::TypedError {
        code: "V3_APPLICATION_UNAVAILABLE".to_owned(),
        message_zh: "任务服务暂不可用".to_owned(),
        retryable: true,
        needs_account: None,
        needs_user_confirmation: false,
    })?
}

#[tauri::command]
pub async fn application_preview_all_match_task(
    window: tauri::WebviewWindow,
    request: insar_application_service::BatchAllMatchPreviewRequest,
) -> Result<insar_application_service::BatchAllMatchPreview, insar_core::TypedError> {
    validate_application_window(&window).map_err(|error| insar_core::TypedError {
        code: error.code.to_owned(),
        message_zh: "窗口未授权".to_owned(),
        retryable: false,
        needs_account: None,
        needs_user_confirmation: false,
    })?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .preview_all_match_task(request)
    })
    .await
    .map_err(|_| insar_core::TypedError {
        code: "V3_APPLICATION_UNAVAILABLE".to_owned(),
        message_zh: "任务服务暂不可用".to_owned(),
        retryable: true,
        needs_account: None,
        needs_user_confirmation: false,
    })?
}

#[tauri::command]
pub async fn application_create_all_match_task(
    window: tauri::WebviewWindow,
    request: insar_application_service::BatchAllMatchCreateTaskRequest,
) -> Result<insar_application_service::BatchAllMatchTaskOutcome, insar_core::TypedError> {
    validate_application_window(&window).map_err(|error| insar_core::TypedError {
        code: error.code.to_owned(),
        message_zh: "窗口未授权".to_owned(),
        retryable: false,
        needs_account: None,
        needs_user_confirmation: false,
    })?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_all_match_task(request)
    })
    .await
    .map_err(|_| insar_core::TypedError {
        code: "V3_APPLICATION_UNAVAILABLE".to_owned(),
        message_zh: "任务服务暂不可用".to_owned(),
        retryable: true,
        needs_account: None,
        needs_user_confirmation: false,
    })?
}

#[tauri::command]
pub async fn application_create_download_task(
    window: tauri::WebviewWindow,
    request: StoreCreateTaskRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_download_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_append_download_task(
    window: tauri::WebviewWindow,
    request: StoreAppendTaskRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .append_download_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_task_from_workbench(
    window: tauri::WebviewWindow,
    request: CreateTaskFromWorkbenchRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_task_from_workbench(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_append_task_from_workbench(
    window: tauri::WebviewWindow,
    request: AppendTaskFromWorkbenchRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .append_task_from_workbench(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_query_source_append_status(
    window: tauri::WebviewWindow,
    request: insar_application_service::AppendTaskFromSourceBatchRequest,
) -> Result<insar_application_service::SourceMutationStatus, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .query_source_mutation_status(
                insar_application_service::SourceMutationStatusQuery::SourceAppend(&request),
            )
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_query_historical_successor_status(
    window: tauri::WebviewWindow,
    request: insar_application_service::CreateTaskFromHistoricalSourceBatchRequest,
) -> Result<insar_application_service::SourceMutationStatus, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .query_source_mutation_status(
                insar_application_service::SourceMutationStatusQuery::HistoricalSuccessor(&request),
            )
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_query_burst_append_status(
    window: tauri::WebviewWindow,
    request: insar_application_service::BurstAppendAssetTaskRequest,
) -> Result<insar_application_service::SourceMutationStatus, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .query_source_mutation_status(
                insar_application_service::SourceMutationStatusQuery::BurstAppend(&request),
            )
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_query_burst_successor_status(
    window: tauri::WebviewWindow,
    request: insar_application_service::BurstCreateHistoricalAssetTaskRequest,
) -> Result<insar_application_service::SourceMutationStatus, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .query_source_mutation_status(
                insar_application_service::SourceMutationStatusQuery::BurstSuccessor(&request),
            )
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_query_nisar_append_status(
    window: tauri::WebviewWindow,
    request: insar_application_service::NisarAppendSubsetBatchTaskV2Request,
) -> Result<insar_application_service::SourceMutationStatus, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .query_source_mutation_status(
                insar_application_service::SourceMutationStatusQuery::NisarAppend(&request),
            )
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_query_nisar_successor_status(
    window: tauri::WebviewWindow,
    request: insar_application_service::NisarCreateSubsetSuccessorTaskV2Request,
) -> Result<insar_application_service::SourceMutationStatus, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .query_source_mutation_status(
                insar_application_service::SourceMutationStatusQuery::NisarSuccessor(&request),
            )
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_query_nisar_archived_recovery_status(
    window: tauri::WebviewWindow,
    request: insar_application_service::NisarCreateArchivedRecoveryV2Request,
) -> Result<insar_application_service::SourceMutationStatus, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .query_source_mutation_status(
                insar_application_service::SourceMutationStatusQuery::NisarArchivedRecovery(
                    &request,
                ),
            )
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_query_reacquire_status(
    window: tauri::WebviewWindow,
    request: insar_core::StoreUpdateTaskRequest,
) -> Result<insar_application_service::SourceMutationStatus, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .query_source_mutation_status(
                insar_application_service::SourceMutationStatusQuery::Reacquire(&request),
            )
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_append_task_from_source_batch(
    window: tauri::WebviewWindow,
    request: AppendTaskFromSourceBatchRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .append_task_from_source_batch(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_task_from_historical_source_batch(
    window: tauri::WebviewWindow,
    request: CreateTaskFromHistoricalSourceBatchRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_task_from_historical_source_batch(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_burst_asset_task(
    window: tauri::WebviewWindow,
    request: BurstCreateAssetTaskRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_burst_asset_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_plan_s1_burst_safe(
    window: tauri::WebviewWindow,
    request: S1BurstSafePlanRequest,
) -> Result<S1BurstSafePlanReport, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        Ok(app
            .state::<ApplicationServiceState>()
            .plan_s1_burst_safe(&request))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_plan_local_s1_burst_safe(
    window: tauri::WebviewWindow,
    request: insar_s1_safe::LocalBurstSafePlanRequest,
) -> Result<insar_s1_safe::LocalBurstSafePlanReport, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        insar_s1_safe::plan_local_s1_burst_safe(&request).map_err(|err| {
            ShellError::application_service_with_context("V3_LOCAL_S1_BURST_SAFE_PLAN_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_reconstruct_local_s1_burst_safe(
    window: tauri::WebviewWindow,
    request: insar_s1_safe::LocalBurstSafeReconstructRequest,
) -> Result<insar_s1_safe::LocalBurstSafeReconstructReport, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let report = tauri::async_runtime::spawn_blocking(move || {
        insar_s1_safe::reconstruct_local_s1_burst_safe(&request).map_err(|err| {
            ShellError::application_service_with_context(
                "V3_LOCAL_S1_BURST_SAFE_RECONSTRUCT_FAILED",
                err,
            )
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;
    // Record the directories this host just verified so the renderer can reveal
    // them through the host-validated folder opener without a broader grant.
    if let Some(directories) =
        app.try_state::<crate::local_file_actions::VerifiedLocalOutputDirectories>()
    {
        directories.record(std::path::Path::new(&report.output_dir));
        for created in &report.created_safe_dirs {
            directories.record(std::path::Path::new(&created.safe_dir));
        }
    }
    Ok(report)
}

#[tauri::command]
pub async fn application_append_burst_asset_task(
    window: tauri::WebviewWindow,
    request: BurstAppendAssetTaskRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .append_burst_asset_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_create_historical_burst_asset_task(
    window: tauri::WebviewWindow,
    request: BurstCreateHistoricalAssetTaskRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .create_historical_burst_asset_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_task_action(
    window: tauri::WebviewWindow,
    task_id: String,
    revision: u64,
    action: insar_application_service::UnifiedTaskAction,
) -> Result<insar_core::TaskRef, insar_core::TypedError> {
    validate_application_window(&window).map_err(|error| insar_core::TypedError {
        code: error.code.to_owned(),
        message_zh: "窗口未授权".to_owned(),
        retryable: false,
        needs_account: None,
        needs_user_confirmation: false,
    })?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .task_action(task_id, revision, action)
    })
    .await
    .map_err(|_| insar_core::TypedError {
        code: "V3_APPLICATION_UNAVAILABLE".to_owned(),
        message_zh: "任务服务暂不可用".to_owned(),
        retryable: true,
        needs_account: None,
        needs_user_confirmation: false,
    })?
}

/// C1 retry fallback: re-runs the failed task's frozen search off the window
/// thread and rebuilds its items in place, or reports the changed product set.
#[tauri::command]
pub async fn application_task_retry_fallback(
    window: tauri::WebviewWindow,
    task_id: String,
    confirm_refreshed_batch_id: Option<String>,
) -> Result<insar_application_service::TaskRetryFallbackOutcome, insar_core::TypedError> {
    validate_application_window(&window).map_err(|error| insar_core::TypedError {
        code: error.code.to_owned(),
        message_zh: "窗口未授权".to_owned(),
        retryable: false,
        needs_account: None,
        needs_user_confirmation: false,
    })?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .task_retry_fallback(task_id, confirm_refreshed_batch_id)
    })
    .await
    .map_err(|_| insar_core::TypedError {
        code: "V3_APPLICATION_UNAVAILABLE".to_owned(),
        message_zh: "任务服务暂不可用".to_owned(),
        retryable: true,
        needs_account: None,
        needs_user_confirmation: false,
    })?
}

#[tauri::command]
pub async fn application_update_download_task(
    window: tauri::WebviewWindow,
    request: StoreUpdateTaskRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .update_download_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_update_download_task_view(
    window: tauri::WebviewWindow,
    request: StoreUpdateTaskViewRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .update_download_task_view(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_archive_download_task(
    window: tauri::WebviewWindow,
    request: StoreArchiveTaskRequest,
) -> Result<ArchiveDownloadTaskAck, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .archive_download_task(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_delete_download_history(
    window: tauri::WebviewWindow,
    request: StoreDeleteHistoryRequest,
) -> Result<CoreServiceSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .delete_download_history(&request)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_task_item_action(
    window: tauri::WebviewWindow,
    task_id: String,
    revision: Option<u64>,
    item_id: String,
    action: insar_application_service::UnifiedTaskItemAction,
) -> Result<insar_core::TaskRef, insar_core::TypedError> {
    validate_application_window(&window).map_err(|error| insar_core::TypedError {
        code: error.code.to_owned(),
        message_zh: "窗口未授权".to_owned(),
        retryable: false,
        needs_account: None,
        needs_user_confirmation: false,
    })?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .task_item_action(task_id, revision, item_id, action)
    })
    .await
    .map_err(|_| insar_core::TypedError {
        code: "V3_APPLICATION_UNAVAILABLE".to_owned(),
        message_zh: "任务服务暂不可用".to_owned(),
        retryable: true,
        needs_account: None,
        needs_user_confirmation: false,
    })?
}

#[tauri::command]
pub async fn application_task_delete_history(
    window: tauri::WebviewWindow,
    task_id: String,
) -> Result<(), insar_core::TypedError> {
    validate_application_window(&window).map_err(|error| insar_core::TypedError {
        code: error.code.to_owned(),
        message_zh: "窗口未授权".to_owned(),
        retryable: false,
        needs_account: None,
        needs_user_confirmation: false,
    })?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .task_delete_history(task_id)
    })
    .await
    .map_err(|_| insar_core::TypedError {
        code: "V3_APPLICATION_UNAVAILABLE".to_owned(),
        message_zh: "任务服务暂不可用".to_owned(),
        retryable: true,
        needs_account: None,
        needs_user_confirmation: false,
    })?
}

#[tauri::command]
pub async fn application_task_set_pinned(
    window: tauri::WebviewWindow,
    task_id: String,
    pinned: bool,
) -> Result<Vec<String>, insar_core::TypedError> {
    validate_application_window(&window).map_err(|error| insar_core::TypedError {
        code: error.code.to_owned(),
        message_zh: "窗口未授权".to_owned(),
        retryable: false,
        needs_account: None,
        needs_user_confirmation: false,
    })?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .set_task_pinned(task_id, pinned)
    })
    .await
    .map_err(|_| insar_core::TypedError {
        code: "V3_APPLICATION_UNAVAILABLE".to_owned(),
        message_zh: "任务服务暂不可用".to_owned(),
        retryable: true,
        needs_account: None,
        needs_user_confirmation: false,
    })?
}

#[tauri::command]
pub async fn application_list_pinned_tasks(
    window: tauri::WebviewWindow,
) -> Result<Vec<String>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .list_pinned_tasks()
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_task_retry_fallback_eligibility(
    window: tauri::WebviewWindow,
    task_ids: Vec<String>,
) -> Result<std::collections::BTreeMap<String, bool>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .task_retry_fallback_eligibility(&task_ids)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn check_existing_downloaded_scenes(
    window: tauri::WebviewWindow,
    items: Vec<insar_application_service::ExistingDownloadCheckItem>,
    target_dir: Option<String>,
    search_batch_id: Option<String>,
    selected_ids: Option<Vec<String>>,
    all_matching: Option<bool>,
    group_by_track_subdir: Option<bool>,
    predicate: Option<insar_application_service::BatchSelectionPredicate>,
) -> Result<insar_application_service::ExistingDownloadPrecheckResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .check_existing_downloaded_scenes_precheck(
                insar_application_service::ExistingDownloadPrecheckRequest {
                    scenes: items,
                    target_dir,
                    search_batch_id,
                    selected_ids: selected_ids.unwrap_or_default(),
                    all_matching: all_matching.unwrap_or(false),
                    group_by_track_subdir: group_by_track_subdir.unwrap_or(false),
                    predicate,
                },
            )
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

pub(crate) fn validate_application_window(window: &tauri::WebviewWindow) -> Result<(), ShellError> {
    if !is_allowed_desktop_window_label(window.label()) {
        return Err(ShellError::window_not_allowed());
    }
    #[cfg(target_os = "macos")]
    if crate::macos_cdp_bridge::is_active() {
        return Ok(());
    }
    let url = window
        .url()
        .map_err(|_| ShellError::window_url_unavailable())?;
    if !is_allowed_desktop_origin(&url, cfg!(debug_assertions)) {
        return Err(ShellError::invalid_origin());
    }
    Ok(())
}

/// Provider outage diagnostic attached additively to a production error
/// response. `DiagnosticContractError` keeps the legacy `ContractError`
/// serialization byte-identical when no confirmed outage is cached.
fn provider_error_diagnostic_context(
    error: &insar_application_service::ApplicationServiceError,
) -> Option<insar_core::ErrorDiagnosticContext> {
    match error {
        insar_application_service::ApplicationServiceError::Provider(source) => {
            insar_provider::diagnostics::diagnostic_contract_error(source.clone()).diagnostic
        }
        insar_application_service::ApplicationServiceError::UsgsM2m(_)
        | insar_application_service::ApplicationServiceError::Cdse(_)
        | insar_application_service::ApplicationServiceError::CdseQuicklook(_)
        | insar_application_service::ApplicationServiceError::PlanetaryComputer(_) => {
            insar_provider::diagnostics::provider_id_for_error_code(error.code())
                .and_then(insar_provider::diagnostics::upstream_outage_report_for)
                .map(|report| insar_core::ErrorDiagnosticContext {
                    upstream_outage: Some(report),
                    credential_presence: None,
                })
        }
        _ => None,
    }
}

fn application_error(error: insar_application_service::ApplicationServiceError) -> ShellError {
    let diagnostic_context = provider_error_diagnostic_context(&error);
    let shell = application_error_base(error);
    match diagnostic_context {
        Some(context) => shell.with_diagnostic_context(context),
        None => shell,
    }
}

fn application_error_base(error: insar_application_service::ApplicationServiceError) -> ShellError {
    let code = error.code();
    if let insar_application_service::ApplicationServiceError::DemRangeLimitExceeded {
        width,
        height,
        pixels,
        coarser_dataset_available,
    } = &error
    {
        // Numbers only; the UI words the message.
        return ShellError::application_service_with_context(
            code,
            format!(
                "width={width};height={height};pixels={pixels};coarser={}",
                u8::from(*coarser_dataset_available)
            ),
        );
    }
    if let insar_application_service::ApplicationServiceError::InvalidRequest { reason } = &error {
        if let Some(optical_code) = optical_derived_error_code(reason) {
            return ShellError::application_service(optical_code);
        }
        let context = if reason.starts_with("AOI ") || reason.starts_with("AOI_") {
            sanitize_aoi_invalid_request_reason(reason)
        } else {
            sanitize_invalid_request_reason(reason)
        };
        if context != "invalid request reason redacted" {
            return ShellError::application_service_with_context(code, context);
        }
        return ShellError::new(code, "application_service.invalid_request");
    }
    if let insar_application_service::ApplicationServiceError::Provider(source) = &error {
        // The provider owns this numeric status. Never forward its raw response,
        // request URL, query, authorization headers or arbitrary debug context.
        if source.code == "BHOONIDHI_HTTP_ERROR" {
            if let Some(status) = source
                .debug_context
                .get("status")
                .and_then(serde_json::Value::as_u64)
                .filter(|status| (300..=599).contains(status))
            {
                return ShellError::application_service_with_unavailable_context(
                    code,
                    format!("http_status:{status}"),
                );
            }
        }
        // Boundary refusals name the selector the UI switches to. Only the
        // fixed token crosses, next to the bounded message.
        let fallback = source
            .debug_context
            .get("fallback")
            .and_then(serde_json::Value::as_str)
            .filter(|fallback| *fallback == "china_selector");
        let message = sanitize_provider_user_message(&source.user_message);
        if let Some(fallback) = fallback {
            let context = match message {
                Some(message) => format!("fallback:{fallback};{message}"),
                None => format!("fallback:{fallback}"),
            };
            return ShellError::application_service_with_unavailable_context(code, context);
        }
        if let Some(context) = message {
            return ShellError::application_service_with_unavailable_context(code, context);
        }
    }
    if code == "V3_STORE_SCHEMA_NEWER" {
        return ShellError::application_service_with_unavailable_context(code, error.to_string());
    }
    if let insar_application_service::ApplicationServiceError::CapabilityUnavailable {
        capability,
    } = &error
    {
        if *capability == "formal_dem_download" {
            return ShellError {
                code: code.to_owned(),
                message_key: "application_service.dem_native_gis_unavailable".to_owned(),
                context: Some((*capability).to_owned()),
                diagnostic: None,
                update_error: None,
                diagnostic_context: None,
            };
        }
        if *capability == "formal_dem_credential" {
            return ShellError {
                code: code.to_owned(),
                message_key: "application_service.dem_credential_unavailable".to_owned(),
                context: Some((*capability).to_owned()),
                diagnostic: None,
                update_error: None,
                diagnostic_context: None,
            };
        }
        return ShellError::application_service_with_unavailable_context(
            code,
            (*capability).to_owned(),
        );
    }
    ShellError::application_service(code)
}

fn application_sar_error(
    request: &ApplicationSarSearchAndFreezeRequest,
    error: insar_application_service::ApplicationServiceError,
) -> ShellError {
    use insar_application_service::ApplicationServiceError;

    let code = error.code();
    let context = match &error {
        ApplicationServiceError::InvalidRequest { reason } => {
            Some(sanitize_invalid_request_reason(reason))
        }
        _ => None,
    };
    let sanitized_reason = context.clone().unwrap_or_else(|| code.to_owned());
    let query = &request.search.query;
    let aoi_state = if query.aoi_geojson.is_some() || request.aoi_geojson.is_some() {
        "geojson"
    } else if query.bbox.is_some() {
        "bbox"
    } else if query.aoi_wkt.is_some() {
        "wkt"
    } else {
        "none"
    };
    let diagnostic = SarSearchFailureDiagnostic {
        operation: "sar_search_and_freeze".to_owned(),
        route: "legacy_asf_search".to_owned(),
        sanitized_reason,
        dataset: sanitize_diagnostic_scalar(&query.dataset, 80),
        query_shape: SarSearchQueryShapeDiagnostic {
            platform_count: query.platforms.len().min(16),
            processing_level_count: query.processing_levels.len().min(16),
            product_family_count: query.product_families.len().min(16),
            beam_mode_count: query.beam_modes.len().min(16),
            polarization_count: query.polarizations.len().min(16),
            has_instrument: query.instrument.is_some(),
            has_relative_orbit: query.relative_orbit.is_some(),
            has_frame: query.frame.is_some(),
            has_asf_frame: query.asf_frame.is_some(),
            has_path: query.path.is_some(),
            has_track_range: query.track_range.is_some(),
            has_frame_range: query.frame_range.is_some(),
            has_aoi_geojson: query.aoi_geojson.is_some(),
            has_aoi_wkt: query.aoi_wkt.is_some(),
            has_bbox: query.bbox.is_some(),
            has_burst: query.burst.is_some(),
        },
        aoi_state: aoi_state.to_owned(),
        date_range: SarSearchDateRangeDiagnostic {
            start: query
                .start
                .as_deref()
                .map(|value| sanitize_diagnostic_scalar(value, 48)),
            end: query
                .end
                .as_deref()
                .map(|value| sanitize_diagnostic_scalar(value, 48)),
        },
        filter_state: SarSearchFilterDiagnostic {
            platforms: sanitize_diagnostic_values(&query.platforms),
            instrument: sanitize_optional_diagnostic_scalar(query.instrument.as_deref()),
            processing_levels: sanitize_diagnostic_values(&query.processing_levels),
            product_families: sanitize_diagnostic_values(&query.product_families),
            beam_modes: sanitize_diagnostic_values(&query.beam_modes),
            polarizations: sanitize_diagnostic_values(&query.polarizations),
            flight_direction: sanitize_optional_diagnostic_scalar(
                query.flight_direction.as_deref(),
            ),
            look_direction: sanitize_optional_diagnostic_scalar(query.look_direction.as_deref()),
            relative_orbit: query.relative_orbit,
            frame: query.frame,
            asf_frame: sanitize_optional_diagnostic_scalar(query.asf_frame.as_deref()),
            path: query.path,
            track_range: query
                .track_range
                .as_ref()
                .map(|range| SarSearchRangeDiagnostic {
                    start: range
                        .start
                        .as_deref()
                        .map(|value| sanitize_diagnostic_scalar(value, 48)),
                    end: range
                        .end
                        .as_deref()
                        .map(|value| sanitize_diagnostic_scalar(value, 48)),
                }),
            frame_range: query
                .frame_range
                .as_ref()
                .map(|range| SarSearchRangeDiagnostic {
                    start: range
                        .start
                        .as_deref()
                        .map(|value| sanitize_diagnostic_scalar(value, 48)),
                    end: range
                        .end
                        .as_deref()
                        .map(|value| sanitize_diagnostic_scalar(value, 48)),
                }),
        },
        max_results: query.max_results,
    };
    let shell = ShellError::application_sar_search(code, context, diagnostic);
    match provider_error_diagnostic_context(&error) {
        Some(diagnostic_context) => shell.with_diagnostic_context(diagnostic_context),
        None => shell,
    }
}

fn sanitize_optional_diagnostic_scalar(value: Option<&str>) -> Option<String> {
    value.map(|value| sanitize_diagnostic_scalar(value, 80))
}

fn sanitize_diagnostic_values(values: &[String]) -> Vec<String> {
    values
        .iter()
        .take(16)
        .map(|value| sanitize_diagnostic_scalar(value, 80))
        .collect()
}

fn contains_unix_absolute_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    for (idx, &ch) in bytes.iter().enumerate() {
        if ch != b'/' {
            continue;
        }
        let at_token_start = idx == 0
            || matches!(
                bytes[idx - 1],
                b' ' | b'(' | b'[' | b'{' | b':' | b',' | b';' | b'"' | b'\'' | b'='
            )
            || text[..idx]
                .chars()
                .next_back()
                .is_some_and(|prev| matches!(prev, '，' | '：' | '（' | '【' | '；'));
        if at_token_start
            && text[idx + 1..]
                .chars()
                .next()
                .is_some_and(|next| !next.is_whitespace())
        {
            return true;
        }
    }
    false
}

fn contains_host_port(text: &str) -> bool {
    let bytes = text.as_bytes();
    for (idx, &ch) in bytes.iter().enumerate() {
        if ch != b':' {
            continue;
        }
        let digit_len = bytes[idx + 1..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if digit_len == 0 {
            continue;
        }
        if idx > 0 && bytes[idx - 1] == b']' {
            return true;
        }
        let id_len = bytes[..idx]
            .iter()
            .rev()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(**b, b'.' | b'-' | b'_'))
            .count();
        if id_len == 0 {
            continue;
        }
        let ident_lower = text[idx - id_len..idx].to_ascii_lowercase();
        if matches!(ident_lower.as_str(), "epsg" | "crs" | "ogc" | "urn") {
            continue;
        }
        return true;
    }
    false
}

fn sanitize_aoi_invalid_request_reason(reason: &str) -> String {
    let trimmed = reason.trim();
    let bounded = !trimmed.is_empty() && trimmed.chars().count() <= 240;
    let safe = trimmed.chars().all(|character| {
        !character.is_control()
            && (character.is_alphanumeric()
                || character == ' '
                || matches!(
                    character,
                    '.' | ','
                        | ':'
                        | ';'
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '{'
                        | '}'
                        | '-'
                        | '_'
                        | '+'
                        | '/'
                        | '%'
                        | '~'
                        | '，'
                        | '。'
                        | '：'
                        | '；'
                        | '（'
                        | '）'
                        | '【'
                        | '】'
                        | '、'
                        | '·'
                        | '！'
                        | '？'
                ))
    });
    let lower = trimmed
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let blocked_pattern = contains_unix_absolute_path(trimmed)
        || contains_host_port(trimmed)
        || [
            "password",
            "token",
            "secret",
            "authorization",
            "bearer",
            "://",
            ":\\",
            "\\\\",
            "/users/",
            "/volumes/",
            "/home/",
            "/var/",
            "/tmp/",
            "/opt/",
            "/etc/",
            "/private/",
            "/library/",
            "select ",
            "insert ",
            "insert into",
            "update ",
            "delete ",
            "delete from",
            "drop ",
            "union ",
            "alter table",
            "create table",
            "create index",
            "drop index",
            "create view",
            "drop view",
            "create trigger",
            "drop trigger",
            "pragma ",
            "attach ",
            "truncate ",
            "exec ",
            "execute ",
            "into outfile",
            "sqlite",
            "stack backtrace",
        ]
        .iter()
        .any(|needle| lower.contains(needle));
    if bounded && safe && !blocked_pattern {
        trimmed.to_owned()
    } else {
        "invalid request reason redacted".to_owned()
    }
}

fn sanitize_invalid_request_reason(reason: &str) -> String {
    let trimmed = reason.trim();
    if is_safe_diagnostic_scalar(trimmed, 240) {
        trimmed.to_owned()
    } else {
        "invalid request reason redacted".to_owned()
    }
}

fn sanitize_provider_user_message(message: &str) -> Option<String> {
    let trimmed = message.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 240 {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if [
        "password",
        "token",
        "secret",
        "authorization",
        "bearer",
        "http://",
        "https://",
        "applicationservice",
        "desktop api",
        "worker",
        "tauri",
        "rust",
        "sidecar",
        "v3_",
        "gui",
        "does not expose",
        "not implemented",
        "task summary",
        "task-view",
        "snapshot",
        "internal",
        "ownership",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return None;
    }
    if trimmed
        .chars()
        .any(|character| character == '/' || character == '\\')
    {
        return None;
    }
    if !trimmed.chars().all(|character| {
        character.is_alphanumeric()
            || character.is_whitespace()
            || matches!(
                character,
                '_' | '-'
                    | '.'
                    | ','
                    | ':'
                    | ';'
                    | '('
                    | ')'
                    | '+'
                    | '='
                    | '>'
                    | '<'
                    | '，'
                    | '。'
                    | '；'
                    | '：'
                    | '！'
                    | '？'
                    | '、'
                    | '（'
                    | '）'
            )
    }) {
        return None;
    }
    Some(trimmed.to_owned())
}

fn sanitize_diagnostic_scalar(value: &str, max_chars: usize) -> String {
    let trimmed = value.trim();
    if is_safe_diagnostic_scalar(trimmed, max_chars) {
        trimmed.to_owned()
    } else {
        "<redacted>".to_owned()
    }
}

fn is_safe_diagnostic_scalar(value: &str, max_chars: usize) -> bool {
    if value.is_empty() || value.chars().count() > max_chars {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    if [
        "password",
        "token",
        "secret",
        "authorization",
        "bearer",
        "http://",
        "https://",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return false;
    }
    value.chars().all(|character| {
        character.is_ascii_alphanumeric()
            || character.is_ascii_whitespace()
            || matches!(
                character,
                '_' | '-' | '.' | ',' | ':' | ';' | '(' | ')' | '+' | '=' | '>' | '<'
            )
    })
}

#[cfg(test)]
mod tests {
    use super::{application_error, application_sar_error};
    use insar_application_service::{
        ApplicationSarSearchAndFreezeRequest, ApplicationServiceError,
    };
    use insar_core::{ContractError, ServiceHealth, UpstreamOutageReport};
    use serde_json::{json, Map, Value};

    static UPSTREAM_CACHE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn provider_outage_diagnostic_context_is_attached_additively() {
        let _guard = UPSTREAM_CACHE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let provider_failure = || {
            ApplicationServiceError::Provider(
                ContractError::new("ASF_SERVER_ERROR", "upstream unavailable", Map::new())
                    .expect("bounded fixture error"),
            )
        };
        insar_provider::diagnostics::global_upstream_status_cache().clear();
        let plain = application_error(provider_failure());
        assert!(plain.diagnostic_context.is_none());
        let legacy_json = serde_json::to_value(&plain).expect("error serializes");
        assert!(legacy_json.get("diagnostic_context").is_none());

        insar_provider::diagnostics::global_upstream_status_cache().insert(UpstreamOutageReport {
            provider_id: "asf_earthdata".to_owned(),
            status: ServiceHealth::Outage,
            banner_summary: Some("Scheduled maintenance".to_owned()),
            status_page_url: "https://search.asf.alaska.edu/".to_owned(),
            checked_at_utc: "2026-12-23T00:00:00Z".to_owned(),
            probe_error: Some("HTTP 503".to_owned()),
        });
        let with_diagnostic = application_error(provider_failure());
        let context = with_diagnostic
            .diagnostic_context
            .as_ref()
            .expect("confirmed outage attaches diagnostic context");
        assert_eq!(
            context
                .upstream_outage
                .as_ref()
                .and_then(|report| report.banner_summary.as_deref()),
            Some("Scheduled maintenance")
        );
        let serialized = serde_json::to_value(&with_diagnostic).expect("error serializes");
        assert_eq!(serialized["code"], legacy_json["code"]);
        assert_eq!(
            serialized["diagnostic_context"]["upstream_outage"]["provider_id"],
            "asf_earthdata"
        );
        assert_eq!(
            serialized["diagnostic_context"]["upstream_outage"]["status"],
            "outage"
        );

        // A confirmed outage for another provider never attaches to this error,
        // and clearing the cache restores the byte-identical legacy shape.
        insar_provider::diagnostics::global_upstream_status_cache().clear();
        let cleared = application_error(provider_failure());
        assert!(cleared.diagnostic_context.is_none());
        assert_eq!(
            serde_json::to_value(&cleared).expect("error serializes"),
            legacy_json
        );
    }

    #[test]
    fn usgs_m2m_error_diagnostic_context_is_attached_additively() {
        use insar_provider::usgs_m2m::{UsgsM2mEndpointClass, UsgsM2mError, UsgsM2mErrorCode};

        let _guard = UPSTREAM_CACHE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let usgs_failure = || {
            ApplicationServiceError::UsgsM2m(UsgsM2mError::new(
                UsgsM2mErrorCode::Timeout,
                UsgsM2mEndpointClass::LoginToken,
            ))
        };

        insar_provider::diagnostics::global_upstream_status_cache().clear();
        let plain = application_error(usgs_failure());
        assert!(plain.diagnostic_context.is_none());
        let legacy_json = serde_json::to_value(&plain).expect("error serializes");
        assert!(legacy_json.get("diagnostic_context").is_none());

        insar_provider::diagnostics::global_upstream_status_cache().insert(UpstreamOutageReport {
            provider_id: "usgs_m2m".to_owned(),
            status: ServiceHealth::Outage,
            banner_summary: Some("USGS M2M maintenance".to_owned()),
            status_page_url: "https://earthexplorer.usgs.gov/".to_owned(),
            checked_at_utc: "2026-12-23T00:00:00Z".to_owned(),
            probe_error: Some("HTTP 503".to_owned()),
        });
        let with_diagnostic = application_error(usgs_failure());
        let context = with_diagnostic
            .diagnostic_context
            .as_ref()
            .expect("confirmed usgs_m2m outage attaches diagnostic context");
        assert_eq!(
            context
                .upstream_outage
                .as_ref()
                .and_then(|report| report.banner_summary.as_deref()),
            Some("USGS M2M maintenance")
        );
        let serialized = serde_json::to_value(&with_diagnostic).expect("error serializes");
        assert_eq!(serialized["code"], legacy_json["code"]);
        assert_eq!(
            serialized["diagnostic_context"]["upstream_outage"]["provider_id"],
            "usgs_m2m"
        );
        assert_eq!(
            serialized["diagnostic_context"]["upstream_outage"]["status"],
            "outage"
        );

        insar_provider::diagnostics::global_upstream_status_cache().clear();
        let cleared = application_error(usgs_failure());
        assert!(cleared.diagnostic_context.is_none());
        assert_eq!(
            serde_json::to_value(&cleared).expect("error serializes"),
            legacy_json
        );
    }

    #[test]
    fn application_error_preserves_localized_aoi_parser_diagnostics() {
        let error = application_error(ApplicationServiceError::InvalidRequest {
            reason: "AOI 伴随文件 aoi.dbf 超过 67108864 字节上限".to_owned(),
        });
        assert_eq!(
            error.context.as_deref(),
            Some("AOI 伴随文件 aoi.dbf 超过 67108864 字节上限")
        );
        assert_eq!(error.message_key, "application_service.invalid_request");

        let topology = application_error(ApplicationServiceError::InvalidRequest {
            reason: "AOI 几何拓扑无效，无法完成布尔合并".to_owned(),
        });
        assert_eq!(
            topology.context.as_deref(),
            Some("AOI 几何拓扑无效，无法完成布尔合并")
        );
        assert_eq!(topology.message_key, "application_service.invalid_request");

        let unsupported = application_error(ApplicationServiceError::InvalidRequest {
            reason: "AOI_FORMAT_UNSUPPORTED: AOI 只支持 GeoJSON、JSON、Shapefile (.shp 或 .zip)、KML 或 KMZ".to_owned(),
        });
        assert_eq!(
            unsupported.context.as_deref(),
            Some(
                "AOI_FORMAT_UNSUPPORTED: AOI 只支持 GeoJSON、JSON、Shapefile (.shp 或 .zip)、KML 或 KMZ"
            )
        );
        assert_eq!(
            unsupported.message_key,
            "application_service.invalid_request"
        );

        let redacted = application_error(ApplicationServiceError::InvalidRequest {
            reason: "AOI token=secret-value".to_owned(),
        });
        assert_eq!(redacted.context, None);
        assert_eq!(redacted.message_key, "application_service.invalid_request");

        let win_path = [
            "AOI C:", "\\", "Use", "rs", "\\", "example", "\\", "bad.kml",
        ]
        .concat();
        let mac_home_path = ["AOI /", "Use", "rs", "/example/bad.kml"].concat();
        let mac_vol_path = ["AOI /", "Vol", "umes", "/SampleDrive/bad.kml"].concat();
        let valid_formats = application_error(ApplicationServiceError::InvalidRequest {
            reason: "AOI 格式不支持，请使用 KML/KMZ 或 GeoJSON/Shapefile (EPSG:4326)".to_owned(),
        });
        assert_eq!(
            valid_formats.context.as_deref(),
            Some("AOI 格式不支持，请使用 KML/KMZ 或 GeoJSON/Shapefile (EPSG:4326)")
        );
        assert_eq!(
            valid_formats.message_key,
            "application_service.invalid_request"
        );

        let blocked_reasons = [
            "AOI <script>alert(1)</script>",
            "AOI line1\nline2",
            "AOI line1\r\nline2",
            "AOI line1\tline2",
            "AOI SELECT * FROM tasks",
            "AOI INSERT INTO tasks VALUES (1)",
            "AOI DROP TABLE tasks",
            "AOI UNION SELECT secret FROM users",
            "AOI ALTER TABLE tasks",
            "AOI ALTER  TABLE tasks",
            "AOI CREATE TABLE x (id INT)",
            "AOI CREATE INDEX idx ON tasks(id)",
            "AOI DROP INDEX idx",
            "AOI CREATE VIEW v AS SELECT 1",
            "AOI DROP VIEW v",
            "AOI CREATE TRIGGER t",
            "AOI DROP TRIGGER t",
            "AOI INSERT  INTO tasks",
            "AOI DELETE  FROM tasks",
            "AOI PRAGMA table_info(tasks)",
            "AOI ATTACH foo AS bar",
            "AOI TRUNCATE tasks",
            "AOI EXEC sp_help",
            "AOI EXECUTE sp_help",
            "AOI INTO OUTFILE x",
            "AOI sqlite error: locked",
            "AOI https://example.com/bad.kml",
            "AOI ftp://host.internal/aoi.kml",
            "AOI /srv/data/a.kml",
            "AOI /数据/a.kml",
            "AOI db.internal:5432",
            "AOI [::1]:5432",
            "AOI localhost:8080",
            "AOI 127.0.0.1:5432",
            win_path.as_str(),
            mac_home_path.as_str(),
            mac_vol_path.as_str(),
            "AOI /home/example/bad.kml",
            "AOI /tmp/bad.kml",
            "AOI stack backtrace: frame 0",
        ];
        for reason in blocked_reasons {
            let err = application_error(ApplicationServiceError::InvalidRequest {
                reason: reason.to_owned(),
            });
            assert_eq!(
                err.context, None,
                "expected redaction for unsafe AOI reason: {reason}"
            );
            assert_eq!(err.message_key, "application_service.invalid_request");
        }
    }

    #[test]
    fn application_error_projection_discards_write_only_cdse_input() {
        let error = application_error(ApplicationServiceError::InvalidRequest {
            reason: "fixture-write-only-password".to_owned(),
        });
        let serialized = serde_json::to_string(&error).expect("ShellError serializes");

        assert_eq!(error.code, "V3_APPLICATION_INVALID_REQUEST");
        assert!(!serialized.contains("fixture-write-only-password"));
        assert!(!serialized.contains("reason"));
    }

    #[test]
    fn provider_error_projection_keeps_bounded_user_message_for_unknown_failures() {
        let error = application_error(ApplicationServiceError::Provider(
            ContractError::new(
                "PROVIDER_FIXTURE_UNKNOWN",
                "Bhoonidhi 网络请求失败",
                Map::new(),
            )
            .expect("safe provider error"),
        ));

        assert_eq!(error.code, "V3_PROVIDER_OPERATION_FAILED");
        assert_eq!(error.message_key, "application_service.unavailable");
        assert_eq!(error.context.as_deref(), Some("Bhoonidhi 网络请求失败"));
    }

    #[test]
    fn boundary_refusals_keep_their_code_and_china_selector_fallback() {
        for (code, message) in [
            (
                "BOUNDARY_ROUTE_REFUSED_CHINA_SCOPE",
                "中国（含台湾、香港、澳门）行政区请使用中国行政区选择器，不使用 geoBoundaries",
            ),
            (
                "BOUNDARY_ROUTE_REFUSED_DISPUTED",
                "该行政单元不提供 geoBoundaries 边界；该区域请使用中国行政区选择器",
            ),
            (
                "BOUNDARY_PROVIDER_IDENTITY_INVALID",
                "DataV 行政区请在中国行政区选择器中选择后加载，不经此处解析",
            ),
        ] {
            let error = application_error(ApplicationServiceError::Provider(
                ContractError::new(
                    code,
                    message,
                    Map::from_iter([
                        ("reason".to_owned(), Value::String("fixture".to_owned())),
                        (
                            "fallback".to_owned(),
                            Value::String("china_selector".to_owned()),
                        ),
                    ]),
                )
                .expect("safe provider error"),
            ));
            assert_eq!(error.code, code);
            assert_eq!(
                error.context.as_deref(),
                Some(format!("fallback:china_selector;{message}").as_str()),
                "{code}"
            );
        }
        // An unknown fallback value is never forwarded.
        let error = application_error(ApplicationServiceError::Provider(
            ContractError::new(
                "BOUNDARY_ROUTE_REFUSED_DISPUTED",
                "该区域请使用中国行政区选择器",
                Map::from_iter([(
                    "fallback".to_owned(),
                    Value::String("somewhere_else".to_owned()),
                )]),
            )
            .expect("safe provider error"),
        ));
        assert_eq!(
            error.context.as_deref(),
            Some("该区域请使用中国行政区选择器")
        );
    }

    #[test]
    fn provider_error_projection_redacts_internal_or_sensitive_user_message() {
        let error = application_error(ApplicationServiceError::Provider(
            ContractError::new(
                "PROVIDER_FIXTURE_UNKNOWN",
                "workspace snapshot route requires internal owner token=fixture-secret",
                Map::new(),
            )
            .expect("safe provider error"),
        ));

        let serialized = serde_json::to_string(&error).expect("ShellError serializes");
        assert!(error.context.is_none());
        assert!(!serialized.contains("fixture-secret"));
        assert!(!serialized.contains("internal owner"));
    }

    #[test]
    fn bhoonidhi_catalogue_http_error_preserves_only_numeric_status() {
        for status in [400, 413, 422] {
            let error = application_error(ApplicationServiceError::Provider(
                ContractError::new(
                    "BHOONIDHI_HTTP_ERROR",
                    "Bhoonidhi 请求失败",
                    Map::from_iter([
                        ("reason".to_owned(), json!("http_status")),
                        ("status".to_owned(), json!(status)),
                        (
                            "request_url".to_owned(),
                            json!("https://private/?token=fixture-secret"),
                        ),
                    ]),
                )
                .expect("safe provider error"),
            ));
            assert_eq!(error.code, "BHOONIDHI_HTTP_ERROR");
            assert_eq!(error.context, Some(format!("http_status:{status}")));
            let serialized = serde_json::to_string(&error).unwrap();
            assert!(!serialized.contains("private"));
            assert!(!serialized.contains("fixture-secret"));
        }
        for status in [0, 200, 999] {
            let error = application_error(ApplicationServiceError::Provider(
                ContractError::new(
                    "BHOONIDHI_HTTP_ERROR",
                    "Bhoonidhi 请求失败",
                    Map::from_iter([("status".to_owned(), json!(status))]),
                )
                .expect("safe provider error"),
            ));
            assert_ne!(error.context, Some(format!("http_status:{status}")));
        }
    }

    #[test]
    fn sar_invalid_request_projection_preserves_bounded_search_diagnostics() {
        let aoi = json!({
            "type": "Polygon",
            "coordinates": [[[100.0, 30.0], [101.0, 30.0], [101.0, 31.0], [100.0, 30.0]]]
        });
        let request: ApplicationSarSearchAndFreezeRequest = serde_json::from_value(json!({
            "request_id": "m1-search-diagnostic",
            "search": {"query": {
                "provider": "ASF",
                "dataset": "SENTINEL-1",
                "processing_levels": ["SLC"],
                "beam_modes": ["IW"],
                "polarizations": ["VV+VH"],
                "flight_direction": "ASCENDING",
                "look_direction": "RIGHT",
                "track_range": {"start": "118", "end": "118"},
                "frame_range": {"start": "42", "end": "42"},
                "start": "2026-08-01T00:00:00Z",
                "end": "2026-08-02T23:59:59Z",
                "aoi_geojson": aoi,
                "max_results": 20
            }},
            "batch_id": "search-diagnostic",
            "created_at": "2026-08-16T00:00:00Z",
            "aoi_name": "diagnostic fixture",
            "aoi_geojson": aoi,
            "page_size": 24
        }))
        .expect("valid diagnostic request");
        let error = application_sar_error(
            &request,
            ApplicationServiceError::InvalidRequest {
                reason: "M1 accepts only mapped ASF catalogue products".to_owned(),
            },
        );
        let serialized: Value = serde_json::to_value(&error).expect("ShellError serializes");

        assert_eq!(error.code, "V3_APPLICATION_INVALID_REQUEST");
        assert_eq!(
            error.context.as_deref(),
            Some("M1 accepts only mapped ASF catalogue products")
        );
        assert_eq!(
            serialized["diagnostic"]["operation"],
            "sar_search_and_freeze"
        );
        assert_eq!(serialized["diagnostic"]["route"], "legacy_asf_search");
        assert_eq!(serialized["diagnostic"]["dataset"], "SENTINEL-1");
        assert_eq!(serialized["diagnostic"]["aoi_state"], "geojson");
        assert_eq!(
            serialized["diagnostic"]["date_range"]["start"],
            "2026-08-01T00:00:00Z"
        );
        assert_eq!(
            serialized["diagnostic"]["filter_state"]["track_range"]["start"],
            "118"
        );
        assert_eq!(
            serialized["diagnostic"]["filter_state"]["frame_range"]["end"],
            "42"
        );
        assert_eq!(serialized["diagnostic"]["max_results"], 20);
        assert_eq!(
            serialized["diagnostic"]["query_shape"]["has_aoi_geojson"],
            true
        );
        assert_eq!(
            serialized["diagnostic"]["query_shape"]["has_track_range"],
            true
        );
        assert_eq!(
            serialized["diagnostic"]["query_shape"]["processing_level_count"],
            1
        );
        assert!(serialized["diagnostic"].get("aoi_geojson").is_none());
    }

    #[test]
    fn sar_invalid_request_projection_redacts_secrets_urls_paths_and_unbounded_inputs() {
        let request: ApplicationSarSearchAndFreezeRequest = serde_json::from_value(json!({
            "request_id": "m1-search-redaction",
            "search": {"query": {
                "provider": "ASF",
                "dataset": "token=fixture-secret",
                "platforms": ["https://example.invalid/?token=fixture-secret"],
                "start": "C:\\Users\\fixture-secret\\input",
                "max_results": 20
            }},
            "batch_id": "search-redaction",
            "created_at": "2026-08-16T00:00:00Z",
            "aoi_name": "redaction fixture",
            "aoi_geojson": null,
            "page_size": 24
        }))
        .expect("bounded request object");
        let error = application_sar_error(
            &request,
            ApplicationServiceError::InvalidRequest {
                reason: "password=fixture-secret https://example.invalid/?token=fixture-secret C:\\Users\\fixture-secret".to_owned(),
            },
        );
        let serialized = serde_json::to_string(&error).expect("ShellError serializes");

        assert_eq!(
            error.context.as_deref(),
            Some("invalid request reason redacted")
        );
        assert!(!serialized.contains("fixture-secret"));
        assert!(!serialized.contains("example.invalid"));
        assert!(!serialized.contains("C:\\\\Users"));
    }
}

/// Not archived sessions, pinned first; `include_archived` adds the rest and
/// `include_ephemeral` exists for internal diagnostics only.
#[tauri::command]
pub async fn agent_sessions_list(
    window: tauri::WebviewWindow,
    include_archived: Option<bool>,
    include_ephemeral: Option<bool>,
) -> Result<Vec<insar_agent::session::SessionSummary>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .sessions_list_with_ephemeral(
                include_archived.unwrap_or(false),
                include_ephemeral.unwrap_or(false),
            )
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_sessions_create(
    window: tauri::WebviewWindow,
    title: Option<String>,
    workspace_id: Option<String>,
    ephemeral: Option<bool>,
) -> Result<insar_agent::session::SessionSummary, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .session_create_with(title, workspace_id, ephemeral.unwrap_or(false))
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Promotes an ephemeral session in place: it becomes persistent without
/// losing its id, events or run ids; a side action can end as real history.
#[tauri::command]
pub async fn agent_sessions_promote(
    window: tauri::WebviewWindow,
    session_id: String,
) -> Result<insar_agent::session::SessionSummary, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .session_promote(&session_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_sessions_delete(
    window: tauri::WebviewWindow,
    session_id: String,
) -> Result<(), ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .session_delete(&session_id)
            .map_err(agent_error)?;
        crate::gee_cloud_suite::clear_session_artifact_cache(&session_id);
        Ok(())
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_sessions_rename(
    window: tauri::WebviewWindow,
    session_id: String,
    title: String,
) -> Result<insar_agent::session::SessionSummary, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .session_rename(&session_id, &title)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_sessions_set_pinned(
    window: tauri::WebviewWindow,
    session_id: String,
    pinned: bool,
) -> Result<insar_agent::session::SessionSummary, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .session_set_pinned(&session_id, pinned)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_sessions_set_archived(
    window: tauri::WebviewWindow,
    session_id: String,
    archived: bool,
) -> Result<insar_agent::session::SessionSummary, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .session_set_archived(&session_id, archived)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Files the session under a workspace; null moves it back to "unfiled".
#[tauri::command]
pub async fn agent_sessions_move(
    window: tauri::WebviewWindow,
    session_id: String,
    workspace_id: Option<String>,
) -> Result<insar_agent::session::SessionSummary, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .session_move(&session_id, workspace_id.as_deref())
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Returns the file content; the desktop asks the user where to save it.
#[tauri::command]
pub async fn agent_sessions_export(
    window: tauri::WebviewWindow,
    session_id: String,
    format: insar_agent::session::SessionExportFormat,
) -> Result<insar_agent::session::SessionExport, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .session_export(&session_id, format)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Writes the export into a folder the user chose on a dialog just before;
/// returns the new file's path.
#[tauri::command]
pub async fn agent_sessions_export_to(
    window: tauri::WebviewWindow,
    session_id: String,
    format: insar_agent::session::SessionExportFormat,
    directory: String,
) -> Result<String, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .session_export_to(&session_id, format, &directory)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_workspaces_list(
    window: tauri::WebviewWindow,
) -> Result<Vec<insar_agent::session::Workspace>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .workspaces_list()
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_workspaces_create(
    window: tauri::WebviewWindow,
    name: String,
    folder: Option<String>,
) -> Result<insar_agent::session::Workspace, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .workspace_create(&name, folder)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Renames a workspace and/or rebinds its folder. `clear_folder` unbinds it.
#[tauri::command]
pub async fn agent_workspaces_update(
    window: tauri::WebviewWindow,
    workspace_id: String,
    name: Option<String>,
    folder: Option<String>,
    clear_folder: Option<bool>,
) -> Result<insar_agent::session::Workspace, ShellError> {
    validate_application_window(&window)?;
    let folder = if clear_folder.unwrap_or(false) {
        Some(None)
    } else {
        folder.map(Some)
    };
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .workspace_update(&workspace_id, name.as_deref(), folder)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Deletes the workspace; its sessions return to "unfiled", files stay.
#[tauri::command]
pub async fn agent_workspaces_delete(
    window: tauri::WebviewWindow,
    workspace_id: String,
) -> Result<(), ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .workspace_delete(&workspace_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Starts one run and returns its id at once; model and tool work continue on
/// a worker thread and surface through `agent_stream_poll`.
#[tauri::command]
pub async fn agent_send(
    window: tauri::WebviewWindow,
    session_id: String,
    text: String,
    context: Option<insar_agent::session::SendContext>,
) -> Result<String, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .send(&session_id, &text, context.unwrap_or_default())
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_stream_poll(
    window: tauri::WebviewWindow,
    session_id: String,
    cursor: u64,
) -> Result<insar_agent::session::StreamPage, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .stream_poll(&session_id, cursor)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_read_session_attachment(
    window: tauri::WebviewWindow,
    session_id: String,
    attachment_id: String,
) -> Result<insar_agent::session::SessionAttachmentData, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .read_session_attachment(&session_id, &attachment_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_read_session_artifact(
    window: tauri::WebviewWindow,
    session_id: String,
    artifact_id: String,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let host_state = app.state::<AgentHostState>();
        let Some(app_data_dir) = host_state.application().data_root() else {
            return Err(ShellError::application_service(
                "V3_APPLICATION_UNAVAILABLE",
            ));
        };
        let record = crate::gee_cloud_suite::load_session_gee_artifact(
            &app_data_dir,
            &session_id,
            &artifact_id,
        )
        .map_err(|err| {
            if err.contains("INVALID") || err.contains("UNSAFE_PATH") {
                insar_agent::session::HostError::Invalid
            } else {
                insar_agent::session::HostError::NotFound
            }
        })
        .map_err(agent_error)?;
        serde_json::to_value(record)
            .map_err(|_| ShellError::application_service("GEE_ARTIFACT_SERDE"))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Desktop confirm card only: `snapshot` must equal the card the host showed.
/// `output_dir` is a directory the user chose on a create_task card; the
/// plan is rewritten to write there before it is approved.
#[tauri::command]
pub async fn agent_plan_approve(
    window: tauri::WebviewWindow,
    plan_id: String,
    snapshot: serde_json::Value,
    output_dir: Option<String>,
) -> Result<(), ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .plan_approve(&plan_id, snapshot, output_dir)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_plan_reject(
    window: tauri::WebviewWindow,
    plan_id: String,
) -> Result<(), ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .plan_reject(&plan_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Submits user answers (or dismissal) to a parked `ask_user_question` prompt and resumes the same run.
#[tauri::command]
pub async fn agent_question_answer(
    window: tauri::WebviewWindow,
    question_id: String,
    answers: serde_json::Value,
    dismissed: Option<bool>,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .question_answer(&question_id, answers, dismissed.unwrap_or(false))
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_run_cancel(
    window: tauri::WebviewWindow,
    run_id: String,
) -> Result<bool, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .run_cancel(&run_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_runs_list(
    window: tauri::WebviewWindow,
    session_id: String,
) -> Result<Vec<insar_agent::session::RunSummary>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .runs_list(&session_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// The session's runs with their request, plans and created download tasks.
#[tauri::command]
pub async fn agent_session_work(
    window: tauri::WebviewWindow,
    session_id: String,
) -> Result<Vec<insar_agent::session::WorkItem>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .session_work(&session_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Truncates a session stream before `before_seq` (for turn edit/revert) and optionally restores pre-turn workspace state and cancels dropped runs' active downloads.
#[tauri::command]
pub async fn agent_session_truncate(
    window: tauri::WebviewWindow,
    session_id: String,
    before_seq: u64,
    restore_aoi: Option<bool>,
    restore_workspace: Option<bool>,
) -> Result<crate::agent::SessionTruncateResult, ShellError> {
    validate_application_window(&window)?;
    let restore = restore_workspace.or(restore_aoi).unwrap_or(true);
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let out = app
            .state::<AgentHostState>()
            .host()?
            .session_truncate(&session_id, before_seq, restore)
            .map_err(agent_error)?;
        crate::gee_cloud_suite::clear_session_artifact_cache(&session_id);
        if out.aoi_restored || out.workspace_restored {
            crate::emit_host_event(
                &app,
                "workbench:aoi-changed",
                serde_json::json!({
                    "session_id": session_id,
                    "updated_by": "agent_revert",
                    "workspace_restored": out.workspace_restored,
                    "cancelled_task_ids": out.cancelled_task_ids,
                }),
            );
        }
        Ok(out)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Explicitly clones the complete Manual Workbench batch into one Agent
/// session without activating or mutating the global workbench.
#[tauri::command]
pub async fn agent_import_workbench_batch(
    window: tauri::WebviewWindow,
    session_id: String,
    request: crate::agent::AgentImportWorkbenchBatchRequest,
) -> Result<crate::agent::AgentImportWorkbenchBatchResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .session_import_workbench_batch(&session_id, request)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Reads per-session isolated workspace state (`<session_dir>/workspace_state.json`).
#[tauri::command]
pub async fn agent_session_workspace_state(
    window: tauri::WebviewWindow,
    session_id: String,
) -> Result<crate::agent::SessionWorkspaceState, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .session_workspace_state(&session_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Updates per-session working AOI / active search batch without mutating global Map Workbench AOI.
#[tauri::command]
pub async fn agent_session_set_working_aoi(
    window: tauri::WebviewWindow,
    session_id: String,
    request: Option<ApplicationSetWorkingAoiRequest>,
    clear: Option<bool>,
    active_batch_id: Option<String>,
    active_resource_id: Option<String>,
    active_batch_revision: Option<u64>,
) -> Result<crate::agent::SessionWorkspaceState, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let req_value = request.map(serde_json::to_value).transpose().map_err(|e| {
        ShellError::with_code(format!("INVALID_REQUEST: {e}"), "agent.invalid_request")
    })?;
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .session_set_working_aoi(
                &session_id,
                req_value,
                clear,
                active_batch_id,
                active_resource_id,
                active_batch_revision,
            )
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_runs_open(
    window: tauri::WebviewWindow,
    run_id: String,
) -> Result<insar_agent::session::RunDetail, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .run_open(&run_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Channel metadata and `key_ready` only; a saved key is never returned.
#[tauri::command]
pub async fn agent_channels_get(
    window: tauri::WebviewWindow,
) -> Result<Vec<crate::agent::AgentChannelView>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .channels_get()
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_disabled_items_get(
    window: tauri::WebviewWindow,
) -> Result<crate::agent::AgentDisabledItems, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .disabled_items_get()
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_disabled_items_set(
    window: tauri::WebviewWindow,
    items: crate::agent::AgentDisabledItems,
) -> Result<crate::agent::AgentDisabledItems, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .disabled_items_set(items)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_web_search_settings_get(
    window: tauri::WebviewWindow,
) -> Result<crate::web_tools::WebSearchSettingsView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .web_search_settings_get()
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_web_search_settings_save(
    window: tauri::WebviewWindow,
    settings: crate::web_tools::WebSearchSettingsSave,
) -> Result<crate::web_tools::WebSearchSettingsView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .web_search_settings_save(settings)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_web_search_test(
    window: tauri::WebviewWindow,
) -> Result<crate::web_tools::WebSearchTestResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .web_search_test()
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_channels_save(
    window: tauri::WebviewWindow,
    channel: crate::agent::AgentChannelSave,
) -> Result<Vec<crate::agent::AgentChannelView>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .channels_save(channel)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_channels_test(
    window: tauri::WebviewWindow,
    channel_id: String,
) -> Result<crate::agent::AgentChannelTest, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .channels_test(&channel_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_channels_models(
    window: tauri::WebviewWindow,
    channel_id: String,
) -> Result<Vec<String>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .channels_models(&channel_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_channels_probe_draft(
    window: tauri::WebviewWindow,
    draft: crate::agent::AgentChannelDraft,
) -> Result<crate::agent::AgentChannelProbe, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .channels_probe_draft(draft)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_channels_test_draft(
    window: tauri::WebviewWindow,
    draft: crate::agent::AgentChannelDraft,
) -> Result<crate::agent::AgentChannelTest, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .channels_test_draft(draft)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Sets the current channel used by new runs; returns the refreshed list.
#[tauri::command]
pub async fn agent_channels_set_default(
    window: tauri::WebviewWindow,
    channel_id: String,
) -> Result<Vec<crate::agent::AgentChannelView>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .channels_set_default(&channel_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Deletes a channel: its saved key (matched in the system credential store
/// by target and user name; the value is not decoded or returned), its
/// metadata entry, and a default pointer to it; returns the refreshed list.
#[tauri::command]
pub async fn agent_channels_delete(
    window: tauri::WebviewWindow,
    channel_id: String,
) -> Result<Vec<crate::agent::AgentChannelView>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .channels_delete(&channel_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Atomically renames a channel in-process, migrating any saved credential to
/// `new_id` before updating `agent-channels.json` and deleting `old_id`'s key.
#[tauri::command]
pub async fn agent_channel_rename(
    window: tauri::WebviewWindow,
    old_id: String,
    new_id: String,
    api_key: Option<String>,
) -> Result<Vec<crate::agent::AgentChannelView>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .channels_rename(&old_id, &new_id, api_key)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_sync_public_model_registry(
    window: tauri::WebviewWindow,
) -> Result<crate::oauth_login::PublicModelRegistrySyncResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let application = app.state::<AgentHostState>().application().clone();
        crate::oauth_login::sync_public_model_registry(&application).map_err(|msg| {
            ShellError::application_service_with_unavailable_context(
                "AGENT_MODEL_REGISTRY_SYNC_FAILED",
                msg,
            )
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_oauth_open_browser(
    window: tauri::WebviewWindow,
    url: String,
) -> Result<OpenExternalUrlAck, ShellError> {
    application_open_external_url(window, url)
}

#[tauri::command]
pub async fn agent_oauth_device_start(
    window: tauri::WebviewWindow,
    provider_id: String,
) -> Result<crate::oauth_login::OAuthDeviceStartResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let application = app.state::<AgentHostState>().application().clone();
        crate::oauth_login::oauth_device_start(&application, &provider_id).map_err(|msg| {
            ShellError::application_service_with_context("AGENT_OAUTH_DEVICE_START_FAILED", msg)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_oauth_device_poll(
    window: tauri::WebviewWindow,
    session_id: String,
) -> Result<crate::oauth_login::OAuthDevicePollResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let application = app.state::<AgentHostState>().application().clone();
        crate::oauth_login::oauth_device_poll(&application, &session_id).map_err(|msg| {
            ShellError::application_service_with_context("AGENT_OAUTH_DEVICE_POLL_FAILED", msg)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_oauth_pkce_start(
    window: tauri::WebviewWindow,
    provider_id: String,
) -> Result<crate::oauth_login::OAuthPkceStartResult, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::oauth_login::oauth_pkce_start(&provider_id).map_err(|msg| {
            ShellError::application_service_with_context("AGENT_OAUTH_PKCE_START_FAILED", msg)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_oauth_pkce_complete(
    window: tauri::WebviewWindow,
    session_id: String,
    callback_input: Option<String>,
) -> Result<crate::oauth_login::OAuthPkceCompleteResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let application = app.state::<AgentHostState>().application().clone();
        crate::oauth_login::oauth_pkce_poll_or_exchange(
            &application,
            &session_id,
            callback_input.as_deref(),
        )
        .map_err(|msg| {
            ShellError::application_service_with_context("AGENT_OAUTH_PKCE_COMPLETE_FAILED", msg)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_oauth_channels_meta(
    window: tauri::WebviewWindow,
) -> Result<Vec<crate::oauth_login::ChannelAuthMeta>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let application = app.state::<AgentHostState>().application().clone();
        crate::oauth_login::inspect_channels_auth_meta(&application).map_err(|msg| {
            ShellError::application_service_with_context("AGENT_OAUTH_CHANNELS_META_FAILED", msg)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_oauth_channel_quota(
    window: tauri::WebviewWindow,
    channel_id: String,
) -> Result<crate::oauth_login::SubscriptionChannelQuota, ShellError> {
    validate_application_window(&window)?;
    let trimmed_id = channel_id.trim().to_owned();
    let has_channel = window
        .state::<AgentHostState>()
        .has_saved_channel(&trimmed_id)
        .map_err(agent_error)?;
    if !has_channel {
        return Err(ShellError::application_service_with_context(
            "AGENT_OAUTH_QUOTA_INVALID_CHANNEL",
            "目标模型渠道不存在".to_owned(),
        ));
    }
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let application = app.state::<AgentHostState>().application().clone();
        crate::oauth_login::fetch_subscription_channel_quota(&application, &trimmed_id).map_err(
            |msg| ShellError::application_service_with_context("AGENT_OAUTH_QUOTA_FAILED", msg),
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Permission mode the next decision in `session_id` (or, without one, a new
/// session) uses, the session's own setting and the global default.
#[tauri::command]
pub async fn agent_permission_mode_get(
    window: tauri::WebviewWindow,
    session_id: Option<String>,
) -> Result<insar_agent::permission::PermissionModeView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .permission_mode_get(session_id.as_deref())
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Sets the global default mode; only the desktop window can call this.
#[tauri::command]
pub async fn agent_permission_mode_set_global(
    window: tauri::WebviewWindow,
    mode: insar_agent::permission::PermissionMode,
) -> Result<insar_agent::permission::PermissionModeView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .permission_mode_set_global(mode)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Sets (or, with `mode: null`, clears) one session's own mode.
#[tauri::command]
pub async fn agent_permission_mode_set_session(
    window: tauri::WebviewWindow,
    session_id: String,
    mode: Option<insar_agent::permission::PermissionMode>,
) -> Result<insar_agent::permission::PermissionModeView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .permission_mode_set_session(&session_id, mode)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Cancels every in-progress Agent run and every active task an Agent run
/// created, through the existing run and task cancel paths.
#[tauri::command]
pub async fn agent_stop_all(
    window: tauri::WebviewWindow,
) -> Result<insar_agent::permission::StopAllResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .stop_all()
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Live Agent runs and active Agent-created tasks across sessions (the state
/// of the stop-everything button); changes are also announced with the
/// `activity_changed` stream event.
#[tauri::command]
pub async fn agent_activity_status(
    window: tauri::WebviewWindow,
) -> Result<insar_agent::session::ActivityStatus, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .activity_status()
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn eostage_account_status(
    window: tauri::WebviewWindow,
    refresh: Option<bool>,
) -> Result<crate::eostage_account::EOStageAccountStatus, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let application = app.state::<AgentHostState>().application().clone();
        crate::eostage_account::account_status(&application, refresh.unwrap_or(false)).map_err(
            |msg| ShellError::application_service_with_context("EOSTAGE_ACCOUNT_FAILED", msg),
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn eostage_account_login_start(
    window: tauri::WebviewWindow,
) -> Result<crate::eostage_account::EOStageLoginStartResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let application = app.state::<AgentHostState>().application().clone();
        crate::eostage_account::login_start(&application).map_err(|msg| {
            ShellError::application_service_with_context("EOSTAGE_LOGIN_START_FAILED", msg)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn eostage_account_login_poll(
    window: tauri::WebviewWindow,
    session_id: String,
) -> Result<crate::eostage_account::EOStageLoginPollResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let application = app.state::<AgentHostState>().application().clone();
        crate::eostage_account::login_poll(&application, &session_id).map_err(|msg| {
            ShellError::application_service_with_context("EOSTAGE_LOGIN_POLL_FAILED", msg)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn eostage_account_login_complete_code(
    window: tauri::WebviewWindow,
    code: String,
) -> Result<crate::eostage_account::EOStageAccountStatus, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let application = app.state::<AgentHostState>().application().clone();
        crate::eostage_account::login_complete_code(&application, &code).map_err(|msg| {
            ShellError::application_service_with_context("EOSTAGE_LOGIN_COMPLETE_FAILED", msg)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn eostage_account_logout(
    window: tauri::WebviewWindow,
) -> Result<crate::eostage_account::EOStageAccountStatus, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        invalidate_credential_status_cache();
        let _invalidate_on_drop = InvalidateCredentialCacheOnDrop;
        let host_state = app.state::<AgentHostState>();
        let application = host_state.application().clone();
        let status =
            crate::eostage_account::account_logout(&application, &host_state).map_err(|msg| {
                ShellError::application_service_with_context("EOSTAGE_LOGOUT_FAILED", msg)
            })?;
        Ok(status)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn eostage_account_sync_models(
    window: tauri::WebviewWindow,
) -> Result<Vec<crate::agent::AgentChannelView>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let host_state = app.state::<AgentHostState>();
        let application = host_state.application().clone();
        crate::eostage_account::sync_official_models(&application, &host_state).map_err(|msg| {
            ShellError::application_service_with_context("EOSTAGE_MODELS_SYNC_FAILED", msg)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn eostage_billing_config(
    window: tauri::WebviewWindow,
) -> Result<crate::eostage_account::EOStageBillingConfig, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let application = app.state::<AgentHostState>().application().clone();
        crate::eostage_account::billing_config(&application).map_err(|msg| {
            ShellError::application_service_with_context("EOSTAGE_BILLING_CONFIG_FAILED", msg)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn eostage_billing_redeem(
    window: tauri::WebviewWindow,
    code: String,
) -> Result<crate::eostage_account::EOStageRedeemResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let application = app.state::<AgentHostState>().application().clone();
        crate::eostage_account::billing_redeem(&application, &code).map_err(|msg| {
            ShellError::application_service_with_context("EOSTAGE_REDEEM_FAILED", msg)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn eostage_billing_orders_list(
    window: tauri::WebviewWindow,
) -> Result<Vec<crate::eostage_account::EOStageOrder>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let application = app.state::<AgentHostState>().application().clone();
        crate::eostage_account::billing_orders_list(&application).map_err(|msg| {
            ShellError::application_service_with_context("EOSTAGE_ORDERS_LIST_FAILED", msg)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn eostage_billing_order_create(
    window: tauri::WebviewWindow,
    plan_id: String,
) -> Result<crate::eostage_account::EOStageOrder, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let application = app.state::<AgentHostState>().application().clone();
        crate::eostage_account::billing_order_create(&application, &plan_id).map_err(|msg| {
            ShellError::application_service_with_context("EOSTAGE_ORDER_CREATE_FAILED", msg)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn eostage_billing_order_check(
    window: tauri::WebviewWindow,
    order_no: String,
) -> Result<crate::eostage_account::EOStageOrder, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let application = app.state::<AgentHostState>().application().clone();
        crate::eostage_account::billing_order_action(&application, &order_no, false).map_err(
            |msg| ShellError::application_service_with_context("EOSTAGE_ORDER_CHECK_FAILED", msg),
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn eostage_billing_order_cancel(
    window: tauri::WebviewWindow,
    order_no: String,
) -> Result<crate::eostage_account::EOStageOrder, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let application = app.state::<AgentHostState>().application().clone();
        crate::eostage_account::billing_order_action(&application, &order_no, true).map_err(|msg| {
            ShellError::application_service_with_context("EOSTAGE_ORDER_CANCEL_FAILED", msg)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn eostage_usage_list(
    window: tauri::WebviewWindow,
    limit: Option<u32>,
) -> Result<crate::eostage_account::EOStageUsageListResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let application = app.state::<AgentHostState>().application().clone();
        crate::eostage_account::usage_list(&application, limit).map_err(|msg| {
            ShellError::application_service_with_context("EOSTAGE_USAGE_LIST_FAILED", msg)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn desktop_onboarding_state_get(
    window: tauri::WebviewWindow,
) -> Result<crate::desktop_ui_prefs::DesktopOnboardingState, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let has_existing_tasks = state
            .task_overview()
            .map(|ov| !ov.queue.is_empty() || !ov.history_page.items.is_empty())
            .unwrap_or(false);
        Ok(crate::desktop_ui_prefs::get_desktop_onboarding_state(
            &app_data,
            has_existing_tasks,
        ))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn desktop_onboarding_state_set(
    window: tauri::WebviewWindow,
    completed: bool,
) -> Result<crate::desktop_ui_prefs::DesktopOnboardingState, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        crate::desktop_ui_prefs::set_desktop_onboarding_completed(&app_data, completed).map_err(
            |msg| ShellError::application_service_with_context("DESKTOP_UI_PREFS_SAVE_FAILED", msg),
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn desktop_active_resource_get(
    window: tauri::WebviewWindow,
) -> Result<Option<String>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        Ok(crate::desktop_ui_prefs::get_active_resource_id(&app_data))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn desktop_active_resource_set(
    window: tauri::WebviewWindow,
    resource_id: String,
) -> Result<Option<String>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let has_existing_tasks = state
            .task_overview()
            .map(|ov| !ov.queue.is_empty() || !ov.history_page.items.is_empty())
            .unwrap_or(false);
        crate::desktop_ui_prefs::set_active_resource_id(&app_data, &resource_id, has_existing_tasks)
            .map_err(|msg| {
                ShellError::application_service_with_context("DESKTOP_UI_PREFS_SAVE_FAILED", msg)
            })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn desktop_last_download_dir_get(
    window: tauri::WebviewWindow,
) -> Result<Option<String>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        Ok(crate::desktop_ui_prefs::get_last_download_dir(&app_data))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn desktop_last_download_dir_set(
    window: tauri::WebviewWindow,
    path: String,
) -> Result<Option<String>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let has_existing_tasks = state
            .task_overview()
            .map(|ov| !ov.queue.is_empty() || !ov.history_page.items.is_empty())
            .unwrap_or(false);
        crate::desktop_ui_prefs::set_last_download_dir(&app_data, &path, has_existing_tasks)
            .map_err(|msg| {
                ShellError::application_service_with_context("DESKTOP_UI_PREFS_SAVE_FAILED", msg)
            })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn shell_diagnostics_get_state(
    window: tauri::WebviewWindow,
) -> Result<crate::diagnostics::DiagnosticsStateView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        Ok(crate::diagnostics::diagnostics_state(&app_data))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn shell_diagnostics_set_enabled(
    window: tauri::WebviewWindow,
    enabled: bool,
) -> Result<crate::diagnostics::DiagnosticsStateView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        crate::diagnostics::set_diagnostics_enabled_state(&app_data, enabled).map_err(|msg| {
            ShellError::application_service_with_context("DIAGNOSTICS_PREFS_SAVE_FAILED", msg)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn shell_diagnostics_record(
    window: tauri::WebviewWindow,
    input: crate::diagnostics::DiagnosticsRecordInput,
) -> Result<crate::diagnostics::SanitizedErrorReport, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let app_version = app.package_info().version.to_string();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let application = app.state::<AgentHostState>().application().clone();
        crate::diagnostics::record_diagnostic_and_maybe_upload(
            &app_data,
            &app_version,
            input,
            Some(application),
        )
        .map_err(|msg| {
            ShellError::application_service_with_context("DIAGNOSTICS_RECORD_FAILED", msg)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn shell_diagnostics_list(
    window: tauri::WebviewWindow,
) -> Result<Vec<crate::diagnostics::SanitizedErrorReport>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        Ok(crate::diagnostics::list_diagnostics(&app_data))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn shell_diagnostics_clear(
    window: tauri::WebviewWindow,
) -> Result<crate::diagnostics::DiagnosticsStateView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        crate::diagnostics::clear_diagnostics(&app_data).map_err(|msg| {
            ShellError::application_service_with_context("DIAGNOSTICS_CLEAR_FAILED", msg)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn shell_diagnostics_upload(
    window: tauri::WebviewWindow,
) -> Result<crate::diagnostics::DiagnosticsUploadOutcome, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let application = app.state::<AgentHostState>().application().clone();
        crate::diagnostics::upload_pending_diagnostics(&app_data, &application).map_err(|msg| {
            ShellError::application_service_with_context("DIAGNOSTICS_UPLOAD_FAILED", msg)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn shell_get_control_plane_status(
    window: tauri::WebviewWindow,
) -> Result<crate::control_plane::ControlPlaneStatus, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || Ok(crate::control_plane::current_status()))
        .await
        .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn shell_refresh_control_plane(
    window: tauri::WebviewWindow,
) -> Result<crate::control_plane::ControlPlaneRefreshResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data_dir = crate::application::resolve_app_data_dir(&state);
        let result = crate::control_plane::refresh_now(&app_data_dir);
        if result.outcome == "updated"
            || (result.outcome == "fallback_embedded" && result.previous_revision > 0)
        {
            crate::control_plane::emit_updated_event(
                &app,
                &result.status,
                result.previous_revision,
                result.upgraded,
            );
        }
        Ok(result)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn shell_check_app_update(
    window: tauri::WebviewWindow,
) -> Result<crate::app_update::AppUpdateCheckResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let current_version = app.package_info().version.to_string();
    tauri::async_runtime::spawn_blocking(move || {
        let application = app.state::<AgentHostState>().application().clone();
        Ok(crate::app_update::check_latest_release(
            &application,
            &current_version,
        ))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn shell_cancel_app_update_download(
    window: tauri::WebviewWindow,
    request: Option<crate::app_update::AppUpdateCancelRequest>,
) -> Result<crate::app_update::AppUpdateCancelResult, ShellError> {
    validate_application_window(&window)?;
    let (version, attempt_id) = match request {
        Some(r) => (r.version, r.attempt_id),
        None => (None, None),
    };
    tauri::async_runtime::spawn_blocking(move || {
        Ok(crate::app_update::cancel_app_update_download(
            version.as_deref(),
            attempt_id.as_deref(),
        ))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn shell_download_and_apply_app_update(
    window: tauri::WebviewWindow,
    request: crate::app_update::AppUpdateInstallRequest,
) -> Result<crate::app_update::AppUpdateInstallResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let emit_app = app.clone();
    let exit_app = app.clone();
    let current_version = app.package_info().version.to_string();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let application = app.state::<AgentHostState>().application().clone();
        let on_progress: crate::app_update::AppUpdateProgressCallback = std::sync::Arc::new(
            move |progress: crate::app_update::AppUpdateDownloadProgress| {
                // Route through the shared host event emitter so native debug bridges observe
                // update progress exactly like the other host events.
                match serde_json::to_value(&progress) {
                    Ok(payload) => {
                        crate::emit_host_event(&emit_app, "app-update:download-progress", payload)
                    }
                    Err(error) => eprintln!(
                        "[EOStage][event] app-update:download-progress serialize failed: {error}"
                    ),
                }
            },
        );
        crate::app_update::download_and_apply_app_update_with_progress(
            &application,
            &app_data,
            &current_version,
            &request,
            Some(on_progress),
        )
        .map_err(|msg| {
            let structured = crate::app_update::build_structured_update_error(&application, &msg);
            ShellError::app_update_error(structured)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;

    if result.should_exit {
        // Delay exit briefly on Tauri's managed async runtime so the IPC reply
        // flushes cleanly before closing the app for the Windows NSIS handoff.
        tauri::async_runtime::spawn(async move {
            let _ = tauri::async_runtime::spawn_blocking(|| {
                std::thread::sleep(std::time::Duration::from_millis(400));
            })
            .await;
            exit_app.exit(0);
        });
    }

    Ok(result)
}

#[tauri::command]
pub async fn application_runtime_components_inspect(
    window: tauri::WebviewWindow,
) -> Result<crate::application::RuntimeComponentsReport, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>().wait_startup_warmup();
        crate::application::inspect_runtime_components()
            .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_extension_registry_fetch(
    window: tauri::WebviewWindow,
    registry_url: Option<String>,
) -> Result<crate::application::ExtensionRegistryReport, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::application::fetch_extension_registry(registry_url).map_err(|err| {
            ShellError::application_service_with_context("V3_EXTENSION_REGISTRY_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_runtime_component_install(
    window: tauri::WebviewWindow,
    request: crate::application::RuntimeComponentInstallRequest,
) -> Result<crate::application::RuntimeComponentInstallResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    // Register the cancel token synchronously BEFORE entering spawn_blocking /
    // wait_startup_warmup so a rapid cancel immediately after invoke never
    // races ahead of registration.
    let cancel_guard = crate::application::RuntimeComponentInstallCancelGuard::register(
        request.component_id.trim(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        cancel_guard.check().map_err(|err| {
            ShellError::application_service_with_context(
                crate::application::E_COMPONENT_INSTALL_CANCELLED,
                err,
            )
        })?;
        app.state::<ApplicationServiceState>().wait_startup_warmup();
        cancel_guard.check().map_err(|err| {
            ShellError::application_service_with_context(
                crate::application::E_COMPONENT_INSTALL_CANCELLED,
                err,
            )
        })?;
        let result =
            crate::application::install_runtime_component_with_cancel_guard(&request, cancel_guard)
                .map_err(|err| {
                    let code = if err.starts_with(crate::application::E_COMPONENT_INSTALL_CANCELLED)
                    {
                        crate::application::E_COMPONENT_INSTALL_CANCELLED
                    } else {
                        "V3_RUNTIME_COMPONENT_INSTALL_FAILED"
                    };
                    ShellError::application_service_with_context(code, err)
                })?;
        if matches!(
            request.component_id.trim(),
            "native-gis-runtime" | "vertical-grid-egm96" | "vertical-grid-egm2008"
        ) {
            let state = app.state::<ApplicationServiceState>();
            state.refresh_native_gis_runtime();
        }
        Ok(result)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_cancel_runtime_component_install(
    window: tauri::WebviewWindow,
    component_id: Option<String>,
) -> Result<crate::application::RuntimeComponentCancelResult, ShellError> {
    validate_application_window(&window)?;
    Ok(crate::application::cancel_runtime_component_install(
        component_id.as_deref(),
    ))
}

#[tauri::command]
pub async fn application_runtime_component_uninstall(
    window: tauri::WebviewWindow,
    component_id: String,
) -> Result<crate::application::RuntimeComponentUninstallResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let trimmed_id = component_id.trim().to_string();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>().wait_startup_warmup();
        let result =
            crate::application::uninstall_runtime_component(&trimmed_id).map_err(|err| {
                ShellError::application_service_with_context(
                    "V3_RUNTIME_COMPONENT_UNINSTALL_FAILED",
                    err,
                )
            })?;
        if matches!(
            trimmed_id.as_str(),
            "native-gis-runtime" | "vertical-grid-egm96" | "vertical-grid-egm2008"
        ) {
            let state = app.state::<ApplicationServiceState>();
            state.refresh_native_gis_runtime();
        }
        Ok(result)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_plugins_status(
    window: tauri::WebviewWindow,
) -> Result<crate::application::ApplicationPluginsStatusResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let rt_plugins = crate::application::discover_runtime_plugins_dir().map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_ROOT_UNAVAILABLE", err)
        })?;
        crate::application::inspect_plugins_status_at(&app_data, &rt_plugins).map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_STATUS_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn plugin_list(
    window: tauri::WebviewWindow,
) -> Result<crate::application::ApplicationPluginsStatusResponse, ShellError> {
    application_plugins_status(window).await
}

#[tauri::command]
pub async fn application_plugin_install(
    window: tauri::WebviewWindow,
    request: crate::application::PluginInstallRequest,
) -> Result<crate::application::PluginMutationResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let rt_plugins = crate::application::discover_runtime_plugins_dir().map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_ROOT_UNAVAILABLE", err)
        })?;
        crate::application::install_plugin_package_at(&app_data, &rt_plugins, &request).map_err(
            |err| ShellError::application_service_with_context("V3_PLUGIN_INSTALL_FAILED", err),
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_plugin_set_enabled(
    window: tauri::WebviewWindow,
    plugin_id: String,
    enabled: bool,
) -> Result<crate::application::PluginMutationResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let rt_plugins = crate::application::discover_runtime_plugins_dir().map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_ROOT_UNAVAILABLE", err)
        })?;
        let resp =
            crate::application::set_plugin_enabled_at(&app_data, &rt_plugins, &plugin_id, enabled)
                .map_err(|err| {
                    ShellError::application_service_with_context("V3_PLUGIN_TOGGLE_FAILED", err)
                })?;
        crate::mcp_client::invalidate_connector_cache(None);
        app.state::<crate::mcp_apps::McpAppHostState>()
            .invalidate_cache(None);
        Ok(resp)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_skill_pack_set_capability(
    window: tauri::WebviewWindow,
    plugin_id: String,
    capability: String,
    allowed: bool,
) -> Result<crate::application::SkillPackCapabilityMutationResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let resp = crate::application::set_skill_pack_capability_for_plugin_at(
            &app_data,
            &plugin_id,
            &capability,
            allowed,
            env!("CARGO_PKG_VERSION"),
        )
        .map_err(|err| {
            ShellError::application_service_with_context("V3_SKILL_PACK_GRANT_FAILED", err)
        })?;
        if capability.trim() == "mcp.tools" {
            crate::mcp_client::invalidate_connector_cache(None);
            app.state::<crate::mcp_apps::McpAppHostState>()
                .invalidate_cache(None);
        }
        Ok(resp)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_plugin_uninstall(
    window: tauri::WebviewWindow,
    plugin_id: String,
) -> Result<crate::application::PluginMutationResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let rt_plugins = crate::application::discover_runtime_plugins_dir().map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_ROOT_UNAVAILABLE", err)
        })?;
        let resp =
            crate::application::uninstall_plugin_package_at(&app_data, &rt_plugins, &plugin_id)
                .map_err(|err| {
                    ShellError::application_service_with_context("V3_PLUGIN_UNINSTALL_FAILED", err)
                })?;
        crate::mcp_client::invalidate_connector_cache(None);
        app.state::<crate::mcp_apps::McpAppHostState>()
            .invalidate_cache(None);
        Ok(resp)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_custom_connector_save(
    window: tauri::WebviewWindow,
    connector: crate::application::CustomConnectorRecord,
) -> Result<crate::application::ApplicationPluginsStatusResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let rt_plugins = crate::application::discover_runtime_plugins_dir().map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_ROOT_UNAVAILABLE", err)
        })?;
        let mut items = crate::application::load_custom_connectors_at(&app_data);
        if let Some(existing) = items.iter_mut().find(|c| c.id == connector.id) {
            *existing = connector;
        } else {
            items.insert(0, connector);
        }
        crate::application::save_custom_connectors_at(&app_data, &items).map_err(|err| {
            ShellError::application_service_with_context("V3_CONNECTOR_SAVE_FAILED", err)
        })?;
        crate::mcp_client::invalidate_connector_cache(None);
        app.state::<crate::mcp_apps::McpAppHostState>()
            .invalidate_cache(None);
        crate::application::inspect_plugins_status_at(&app_data, &rt_plugins).map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_STATUS_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_custom_connector_delete(
    window: tauri::WebviewWindow,
    connector_id: String,
) -> Result<crate::application::ApplicationPluginsStatusResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let rt_plugins = crate::application::discover_runtime_plugins_dir().map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_ROOT_UNAVAILABLE", err)
        })?;
        let items: Vec<_> = crate::application::load_custom_connectors_at(&app_data)
            .into_iter()
            .filter(|c| c.id != connector_id)
            .collect();
        crate::application::save_custom_connectors_at(&app_data, &items).map_err(|err| {
            ShellError::application_service_with_context("V3_CONNECTOR_DELETE_FAILED", err)
        })?;
        crate::mcp_client::invalidate_connector_cache(Some(&connector_id));
        app.state::<crate::mcp_apps::McpAppHostState>()
            .invalidate_cache(Some(&connector_id));
        crate::application::inspect_plugins_status_at(&app_data, &rt_plugins).map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_STATUS_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_custom_connector_probe_tools(
    window: tauri::WebviewWindow,
    connector_id: String,
) -> Result<crate::mcp_client::McpProbeResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let rt_plugins = crate::application::discover_runtime_plugins_dir().map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_ROOT_UNAVAILABLE", err)
        })?;
        let connector = crate::application::resolve_connector_for_probe_at(
            &app_data,
            &rt_plugins,
            &connector_id,
        )
        .map_err(|err| {
            let code = if err.starts_with("PLUGIN_DISABLED:") {
                "PLUGIN_DISABLED"
            } else {
                "V3_CONNECTOR_NOT_FOUND"
            };
            ShellError::application_service_with_context(code, err)
        })?;
        crate::mcp_client::invalidate_connector_cache(Some(&connector.id));
        app.state::<crate::mcp_apps::McpAppHostState>()
            .invalidate_cache(Some(&connector.id));
        Ok(crate::mcp_client::probe_connector_tools(&connector))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_mcp_list_resources(
    window: tauri::WebviewWindow,
    connector_id: String,
) -> Result<Vec<crate::mcp_client::McpResourceInfo>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let rt_plugins = crate::application::discover_runtime_plugins_dir().map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_ROOT_UNAVAILABLE", err)
        })?;
        let connector = crate::application::resolve_connector_for_probe_at(
            &app_data,
            &rt_plugins,
            &connector_id,
        )
        .map_err(|err| {
            let code = if err.starts_with("PLUGIN_DISABLED:") {
                "PLUGIN_DISABLED"
            } else {
                "V3_CONNECTOR_NOT_FOUND"
            };
            ShellError::application_service_with_context(code, err)
        })?;
        crate::mcp_client::list_connector_resources(&connector).map_err(|err| {
            ShellError::application_service_with_context("MCP_RESOURCES_LIST_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_mcp_read_ui_resource(
    window: tauri::WebviewWindow,
    connector_id: String,
    resource_uri: String,
    session_id: Option<String>,
) -> Result<crate::mcp_apps::McpUiResourceMountResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let rt_plugins = crate::application::discover_runtime_plugins_dir().map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_ROOT_UNAVAILABLE", err)
        })?;
        let connector = crate::application::resolve_connector_for_probe_at(
            &app_data,
            &rt_plugins,
            &connector_id,
        )
        .map_err(|err| {
            let code = if err.starts_with("PLUGIN_DISABLED:") {
                "PLUGIN_DISABLED"
            } else {
                "V3_CONNECTOR_NOT_FOUND"
            };
            ShellError::application_service_with_context(code, err)
        })?;
        let host_state = app.state::<crate::mcp_apps::McpAppHostState>();
        host_state
            .mount_ui_resource(&connector, &resource_uri, session_id)
            .map_err(|err| {
                ShellError::application_service_with_context("MCP_UI_RESOURCE_READ_FAILED", err)
            })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_mcp_app_call_tool(
    window: tauri::WebviewWindow,
    mount_token: String,
    connector_id: String,
    tool_name: String,
    arguments: serde_json::Value,
    session_id: Option<String>,
) -> Result<crate::mcp_apps::McpAppCallToolResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let rt_plugins = crate::application::discover_runtime_plugins_dir().map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_ROOT_UNAVAILABLE", err)
        })?;
        let connector = crate::application::resolve_connector_for_probe_at(
            &app_data,
            &rt_plugins,
            &connector_id,
        )
        .map_err(|err| {
            let code = if err.starts_with("PLUGIN_DISABLED:") {
                "PLUGIN_DISABLED"
            } else {
                "V3_CONNECTOR_NOT_FOUND"
            };
            ShellError::application_service_with_context(code, err)
        })?;
        let permission_mode = app
            .state::<AgentHostState>()
            .host()
            .ok()
            .and_then(|h| h.permission_mode_get(session_id.as_deref()).ok())
            .map(|view| view.effective)
            .unwrap_or(insar_agent::permission::PermissionMode::ConfirmChanges);
        let host_state = app.state::<crate::mcp_apps::McpAppHostState>();
        host_state
            .request_ui_tool_call(
                &mount_token,
                &connector_id,
                &tool_name,
                arguments,
                permission_mode,
                &connector,
            )
            .map_err(|err| {
                ShellError::application_service_with_context("MCP_APP_CALL_TOOL_FAILED", err)
            })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_mcp_app_approve_tool(
    window: tauri::WebviewWindow,
    approval_id: String,
    approved: bool,
) -> Result<crate::mcp_apps::McpAppCallToolResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let rt_plugins = crate::application::discover_runtime_plugins_dir().map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_ROOT_UNAVAILABLE", err)
        })?;
        let host_state = app.state::<crate::mcp_apps::McpAppHostState>();
        host_state
            .resolve_ui_tool_approval(&approval_id, approved, Some(app_data.as_path()), |cid| {
                crate::application::resolve_connector_for_probe_at(&app_data, &rt_plugins, cid)
            })
            .map_err(|err| {
                ShellError::application_service_with_context("MCP_APP_APPROVE_TOOL_FAILED", err)
            })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_mcp_app_unmount(
    window: tauri::WebviewWindow,
    mount_token: String,
) -> Result<bool, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let host_state = app.state::<crate::mcp_apps::McpAppHostState>();
        Ok(host_state.unmount_ui_resource(&mount_token))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_custom_skill_save(
    window: tauri::WebviewWindow,
    skill: crate::application::CustomSkillRecord,
) -> Result<crate::application::ApplicationPluginsStatusResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let rt_plugins = crate::application::discover_runtime_plugins_dir().map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_ROOT_UNAVAILABLE", err)
        })?;
        crate::application::save_custom_skill_at(&app_data, &skill).map_err(|err| {
            ShellError::application_service_with_context("V3_SKILL_SAVE_FAILED", err)
        })?;
        crate::application::inspect_plugins_status_at(&app_data, &rt_plugins).map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_STATUS_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_custom_skill_delete(
    window: tauri::WebviewWindow,
    skill_id: String,
) -> Result<crate::application::ApplicationPluginsStatusResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let rt_plugins = crate::application::discover_runtime_plugins_dir().map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_ROOT_UNAVAILABLE", err)
        })?;
        crate::application::delete_custom_skill_at(&app_data, &skill_id).map_err(|err| {
            ShellError::application_service_with_context("V3_SKILL_DELETE_FAILED", err)
        })?;
        crate::application::inspect_plugins_status_at(&app_data, &rt_plugins).map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_STATUS_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_install_custom_skill_from_url(
    window: tauri::WebviewWindow,
    url: String,
    fallback_name: Option<String>,
) -> Result<crate::application::ApplicationPluginsStatusResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let rt_plugins = crate::application::discover_runtime_plugins_dir().map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_ROOT_UNAVAILABLE", err)
        })?;
        let proxy_policy = state.ordinary_proxy_policy();
        crate::application::install_custom_skill_from_url_at(
            &app_data,
            proxy_policy,
            &url,
            fallback_name.as_deref(),
        )
        .map_err(|err| {
            ShellError::application_service_with_context("V3_SKILL_URL_INSTALL_FAILED", err)
        })?;
        crate::application::inspect_plugins_status_at(&app_data, &rt_plugins).map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_STATUS_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_install_custom_skill_from_folder(
    window: tauri::WebviewWindow,
    folder_path: String,
) -> Result<crate::application::ApplicationPluginsStatusResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let rt_plugins = crate::application::discover_runtime_plugins_dir().map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_ROOT_UNAVAILABLE", err)
        })?;
        crate::application::import_custom_skill_folder_at(&app_data, &folder_path).map_err(
            |err| {
                ShellError::application_service_with_context("V3_SKILL_FOLDER_IMPORT_FAILED", err)
            },
        )?;
        crate::application::inspect_plugins_status_at(&app_data, &rt_plugins).map_err(|err| {
            ShellError::application_service_with_context("V3_PLUGINS_STATUS_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_usage_statistics(
    window: tauri::WebviewWindow,
    time_window: Option<String>,
) -> Result<crate::application::ApplicationUsageStatisticsResponse, ShellError> {
    validate_application_window(&window)?;
    let parsed_window = crate::application::UsageTimeWindow::parse_optional(time_window.as_deref())
        .map_err(|err| ShellError::application_service_with_context("V3_INVALID_ARGS", err))?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let result = if time_window.is_none() {
            crate::application::compute_application_usage_statistics(&state)
        } else {
            crate::application::compute_application_usage_statistics_for_window(
                &state,
                parsed_window,
            )
        };
        result.map_err(|err| {
            ShellError::application_service_with_context("V3_USAGE_STATISTICS_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn get_cache_summary(
    window: tauri::WebviewWindow,
) -> Result<crate::application::CacheSummaryResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        crate::application::compute_cache_summary(&state).map_err(|err| {
            ShellError::application_service_with_context("V3_CACHE_SUMMARY_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn clear_disposable_caches(
    window: tauri::WebviewWindow,
    categories: Option<Vec<String>>,
) -> Result<crate::application::ClearCachesResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        crate::application::clear_disposable_caches(&state, categories).map_err(|err| {
            ShellError::application_service_with_context("V3_CACHE_CLEAR_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_gis_raster_inspect(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request: crate::geodata_tools::GisRasterInspectRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app_data = crate::application::resolve_app_data_dir(&state);
    tauri::async_runtime::spawn_blocking(move || {
        crate::geodata_tools::execute_gis_raster_inspect(&app_data, &request).map_err(|err| {
            ShellError::application_service_with_context("V3_GIS_RASTER_INSPECT_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_gis_raster_probe_source(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request: crate::geodata_tools::GisRasterProbeSourceRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app_data = crate::application::resolve_app_data_dir(&state);
    tauri::async_runtime::spawn_blocking(move || {
        crate::geodata_tools::execute_gis_raster_probe_source(&app_data, &request).map_err(|err| {
            ShellError::application_service_with_context("V3_GIS_RASTER_PROBE_SOURCE_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_gis_raster_pixel_probe(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request: insar_gis::RasterPixelProbeRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app_data = crate::application::resolve_app_data_dir(&state);
    tauri::async_runtime::spawn_blocking(move || {
        crate::geodata_tools::execute_gis_raster_pixel_probe(&app_data, &request).map_err(|err| {
            ShellError::application_service_with_context("V3_GIS_RASTER_PIXEL_PROBE_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_gis_raster_process(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ApplicationServiceState>,
    request: insar_gis::RasterProcessRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app_data = crate::application::resolve_app_data_dir(&state);
    tauri::async_runtime::spawn_blocking(move || {
        crate::geodata_tools::execute_gis_raster_process(&app_data, &request).map_err(|err| {
            ShellError::application_service_with_context("V3_GIS_RASTER_PROCESS_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_gis_vector_process(
    window: tauri::WebviewWindow,
    request: insar_gis::VectorProcessRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::geodata_tools::execute_gis_vector_process(&request).map_err(|err| {
            ShellError::application_service_with_context("V3_GIS_VECTOR_PROCESS_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_external_gis_inspect(
    window: tauri::WebviewWindow,
    request: Option<crate::external_gis_bridge::ExternalGisInspectRequest>,
) -> Result<crate::external_gis_bridge::ExternalGisInspectReport, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let probe_versions = request.map(|r| r.probe_versions).unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let rt_root = crate::application::discover_runtime_root().map_err(|err| {
            ShellError::application_service_with_context("V3_EXTERNAL_GIS_INSPECT_FAILED", err)
        })?;
        crate::external_gis_bridge::inspect_external_gis_toolchains(
            &rt_root,
            &app_data,
            probe_versions,
        )
        .map_err(|err| {
            ShellError::application_service_with_context("V3_EXTERNAL_GIS_INSPECT_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_external_gis_save_prefs(
    window: tauri::WebviewWindow,
    prefs: crate::external_gis_bridge::ExternalGisPrefs,
) -> Result<crate::external_gis_bridge::ExternalGisInspectReport, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let rt_root = crate::application::discover_runtime_root().map_err(|err| {
            ShellError::application_service_with_context("V3_EXTERNAL_GIS_SAVE_PREFS_FAILED", err)
        })?;
        crate::external_gis_bridge::save_external_gis_prefs(&app_data, &prefs).map_err(|err| {
            ShellError::application_service_with_context("V3_EXTERNAL_GIS_SAVE_PREFS_FAILED", err)
        })?;
        crate::external_gis_bridge::inspect_external_gis_toolchains(&rt_root, &app_data, true)
            .map_err(|err| {
                ShellError::application_service_with_context("V3_EXTERNAL_GIS_INSPECT_FAILED", err)
            })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_external_gis_execute(
    window: tauri::WebviewWindow,
    request: crate::external_gis_bridge::ExternalGisExecuteRequest,
) -> Result<crate::external_gis_bridge::ExternalGisExecuteResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let rt_root = crate::application::discover_runtime_root().map_err(|err| {
            ShellError::application_service_with_context("V3_EXTERNAL_GIS_EXECUTE_FAILED", err)
        })?;
        crate::external_gis_bridge::execute_external_gis_action(&rt_root, &app_data, &request)
            .map_err(|err| {
                ShellError::application_service_with_context("V3_EXTERNAL_GIS_EXECUTE_FAILED", err)
            })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_conda_install_geo_package(
    window: tauri::WebviewWindow,
    request: crate::external_gis_bridge::CondaGeoInstallRequest,
) -> Result<crate::external_gis_bridge::CondaGeoInstallResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let rt_root = crate::application::discover_runtime_root().map_err(|err| {
            ShellError::application_service_with_context("V3_CONDA_INSTALL_FAILED", err)
        })?;
        crate::external_gis_bridge::install_conda_geo_package(&rt_root, &app_data, &request)
            .map_err(|err| {
                ShellError::application_service_with_context("V3_CONDA_INSTALL_FAILED", err)
            })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_lbs_coord_transform(
    window: tauri::WebviewWindow,
    request: crate::geodata_tools::LbsCoordTransformRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::geodata_tools::execute_lbs_coord_transform(&request).map_err(|err| {
            ShellError::application_service_with_context("V3_LBS_COORD_TRANSFORM_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_coordinate_convert(
    window: tauri::WebviewWindow,
    request: serde_json::Value,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::geodata_tools::execute_coordinate_convert(&request).map_err(|err| {
            ShellError::application_service_with_context("V3_COORDINATE_CONVERT_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_mapgis_inspect(
    window: tauri::WebviewWindow,
    request: crate::geodata_tools::MapGisInspectRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::geodata_tools::execute_mapgis_inspect(&request).map_err(|err| {
            ShellError::application_service_with_context("V3_MAPGIS_INSPECT_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_mapgis_convert(
    window: tauri::WebviewWindow,
    request: crate::geodata_tools::MapGisConvertRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::geodata_tools::execute_mapgis_convert(&request).map_err(|err| {
            ShellError::application_service_with_context("V3_MAPGIS_CONVERT_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[derive(Clone, Debug, Deserialize)]
pub struct NisarSubsetBackgroundBatchRequest {
    pub requests: Vec<insar_download::nisar_multilevel_subset::NisarMultilevelSubsetRequest>,
    #[serde(default)]
    pub mosaic_adjacent_frames: bool,
    #[serde(default)]
    pub concat_adjacent_rslc_frames: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct NisarWriteMultiframeManifestRequest {
    pub output_dir: std::path::PathBuf,
    pub product_level: String,
    pub band: String,
    pub bbox_wgs84: [f64; 4],
    pub granule_ids: Vec<String>,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub completed_outputs: Option<std::collections::BTreeMap<String, std::path::PathBuf>>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct NisarConcatRslcSubsetsRequest {
    pub input_paths: Vec<std::path::PathBuf>,
    pub band: String,
    #[serde(default)]
    pub frame_numbers: Vec<u32>,
    #[serde(default)]
    pub source_granule_ids: Vec<String>,
    #[serde(default)]
    pub aoi_bbox_wgs84: Option<[f64; 4]>,
    pub output_dir: std::path::PathBuf,
    #[serde(default)]
    pub output_filename: Option<String>,
}

#[tauri::command]
pub async fn application_nisar_write_multiframe_manifest(
    window: tauri::WebviewWindow,
    request: NisarWriteMultiframeManifestRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let service = window
        .app_handle()
        .state::<ApplicationServiceState>()
        .agent_application()
        .0;
    tauri::async_runtime::spawn_blocking(move || {
        let completed_from_store = match (&request.completed_outputs, request.task_id.as_deref()) {
            (Some(_), _) => None,
            (None, Some(task_id)) => Some(
                service
                    .completed_download_destinations_for_task(task_id)
                    .map_err(|err| {
                        ShellError::application_service_with_context(
                            "V3_NISAR_MULTIFRAME_MANIFEST_FAILED",
                            err.to_string(),
                        )
                    })?,
            ),
            (None, None) => None,
        };
        let completed_ref = request
            .completed_outputs
            .as_ref()
            .or(completed_from_store.as_ref());
        crate::geodata_tools::write_nisar_multiframe_manifest_for_granules(
            &request.output_dir,
            &request.product_level,
            &request.band,
            request.bbox_wgs84,
            &request.granule_ids,
            completed_ref,
        )
        .map_err(|err| {
            ShellError::application_service_with_context("V3_NISAR_MULTIFRAME_MANIFEST_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_nisar_concat_rslc_subsets(
    window: tauri::WebviewWindow,
    request: NisarConcatRslcSubsetsRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::geodata_tools::concat_nisar_rslc_subsets(
            request.input_paths,
            request.band,
            request.frame_numbers,
            request.source_granule_ids,
            request.aoi_bbox_wgs84,
            request.output_dir,
            request.output_filename,
        )
        .map_err(|err| {
            ShellError::application_service_with_context("V3_NISAR_RSLC_CONCAT_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_nisar_subset_submit_background_batch(
    window: tauri::WebviewWindow,
    request: NisarSubsetBackgroundBatchRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let service = window
        .app_handle()
        .state::<ApplicationServiceState>()
        .agent_application()
        .0;
    tauri::async_runtime::spawn_blocking(move || {
        crate::geodata_tools::submit_nisar_subset_download_batch_background(
            &app,
            &service,
            &request.requests,
            request.mosaic_adjacent_frames,
            request.concat_adjacent_rslc_frames,
        )
        .map_err(|err| {
            ShellError::application_service_with_context("V3_NISAR_SUBSET_BATCH_SUBMIT_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Non-blocking NISAR AOI subset download submission: validates the request,
/// detaches the remote HDF5 HTTP Range subset work onto its own background
/// task, and returns `{queued: true}` in milliseconds so the calling modal can
/// close immediately. All waiting/progress lives in the Download Center.
#[tauri::command]
pub async fn application_nisar_subset_submit_background(
    window: tauri::WebviewWindow,
    request: insar_download::nisar_multilevel_subset::NisarMultilevelSubsetRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let service = window
        .app_handle()
        .state::<ApplicationServiceState>()
        .agent_application()
        .0;
    tauri::async_runtime::spawn_blocking(move || {
        crate::geodata_tools::submit_nisar_subset_download_background(&app, &service, &request)
            .map_err(|err| {
                ShellError::application_service_with_context("V3_NISAR_SUBSET_SUBMIT_FAILED", err)
            })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

pub(crate) fn execute_open_geodata_query_for_desktop(
    app_data_dir: &std::path::Path,
    request: &crate::geodata_tools::OpenGeodataQueryRequest,
    restyle_guard: &dyn Fn() -> bool,
    on_progress: &(dyn Fn(serde_json::Value) + Send + Sync),
) -> Result<serde_json::Value, String> {
    let dataset = request.dataset.trim();
    if dataset.eq_ignore_ascii_case("gee_restyle_layer") {
        return crate::geodata_tools::execute_gee_restyle_query_with_guard(
            app_data_dir,
            request,
            restyle_guard,
        );
    }
    if dataset.eq_ignore_ascii_case("gee_diagnose_connection") {
        let session_scope = match request.session_id.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(sid) => {
                if !crate::gee_cloud_suite::is_safe_artifact_segment(sid) {
                    return Err("GEE_ARTIFACT_INVALID_SESSION_ID".to_owned());
                }
                Some(sid)
            }
        };
        if let Some(tool) = request
            .tool_name
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            let tool_lower = tool.to_ascii_lowercase();
            if !matches!(
                tool_lower.as_str(),
                "search" | "status" | "diagnose" | "verify"
            ) {
                return Err(format!(
                    "UNSUPPORTED_OPEN_GEODATA_TOOL: gee_diagnose_connection 不支持 tool_name={tool}"
                ));
            }
        }
        return crate::gee_cloud_suite::dispatch_gee_geodata_query_scoped(
            app_data_dir,
            "gee_diagnose_connection",
            request.keyword.as_deref(),
            request.bbox,
            request.start_date.as_deref(),
            request.end_date.as_deref(),
            request.output_path.as_deref(),
            request.gee_params.as_ref(),
            session_scope,
        );
    }
    crate::geodata_tools::execute_open_geodata_query_with_progress(
        app_data_dir,
        request,
        on_progress,
    )
}

#[tauri::command]
pub async fn application_open_geodata_query(
    window: tauri::WebviewWindow,
    request: crate::geodata_tools::OpenGeodataQueryRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let started = std::time::Instant::now();
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let app_for_emit = app.clone();
        let session_scope = request
            .session_id
            .as_deref()
            .map(str::trim)
            .filter(|sid| !sid.is_empty())
            .map(str::to_owned);
        let origin_event_seq = request.origin_event_seq;
        let origin_run_id = request.origin_run_id.clone();
        let card_host = session_scope.as_deref().and_then(|sid| {
            app.try_state::<AgentHostState>()
                .and_then(|state| state.host().ok())
                .map(|host| (host, sid.to_owned()))
        });
        let origin_truncate_epoch = card_host
            .as_ref()
            .and_then(|(host, sid)| host.session_truncate_epoch(sid).ok());
        let restyle_guard = || {
            if session_scope.is_none() {
                return true;
            }
            match (card_host.as_ref(), origin_truncate_epoch) {
                (Some((host, host_sid)), Some(before)) => {
                    host.session_truncate_epoch(host_sid).ok() == Some(before)
                }
                _ => false,
            }
        };
        let query_res = execute_open_geodata_query_for_desktop(
            &app_data,
            &request,
            &restyle_guard,
            &move |progress_ev| {
                let _ = app_for_emit.emit("geodata:xyz-tiles-progress", progress_ev);
            },
        );
        let mut result = query_res.map_err(|err| {
            ShellError::application_service_with_context("V3_OPEN_GEODATA_QUERY_FAILED", err)
        })?;
        crate::geodata_tools::maybe_record_geodata_download_task(
            &state,
            &request,
            &mut result,
            started.elapsed(),
        );
        let creates_session_artifact = matches!(
            request.dataset.as_str(),
            "gee_cloud_analyze"
                | "gee_map_tiles"
                | "gee_chunked_download"
                | "gee_download"
                | "gee_script_execute"
        );
        if creates_session_artifact {
            if let Some(sid) = session_scope.as_deref() {
                if let Some(art_id) = result
                    .get("artifact_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|id| crate::gee_cloud_suite::is_safe_artifact_segment(id))
                {
                    let artifact_kind = result
                        .get("operation")
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|k| !k.is_empty())
                        .unwrap_or(request.dataset.as_str());
                    let mut registered = false;
                    if let Some((host, host_sid)) = card_host.as_ref() {
                        let epoch_current =
                            match (origin_truncate_epoch, host.session_truncate_epoch(host_sid)) {
                                (Some(before), Ok(after)) => before == after,
                                _ => false,
                            };
                        if epoch_current
                            && host
                                .register_session_artifact_event(
                                    host_sid,
                                    art_id,
                                    artifact_kind,
                                    origin_event_seq,
                                    origin_run_id.as_deref(),
                                )
                                .is_ok()
                        {
                            registered = true;
                        }
                    }
                    if !registered {
                        // The originating turn was reverted/deleted while the card
                        // execution ran: never emit workspace_sync for it and remove
                        // the artifact already written under sessions/{sid}/artifacts.
                        crate::gee_cloud_suite::remove_session_gee_artifact(&app_data, sid, art_id);
                    }
                }
            }
        }
        Ok(result)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_open_geodata_submit_download_batch(
    window: tauri::WebviewWindow,
    request: crate::geodata_tools::SubmitExternalDownloadBatchRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let service = app.state::<ApplicationServiceState>().agent_application().0;
    tauri::async_runtime::spawn_blocking(move || {
        crate::geodata_tools::submit_external_download_batch_background(&app, &service, &request)
            .map_err(|err| {
                ShellError::application_service_with_context("V3_OPEN_GEODATA_QUERY_FAILED", err)
            })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_xyz_tiles_submit_task(
    window: tauri::WebviewWindow,
    spec: crate::xyz_tile_task::spec::XyzTileTaskSpec,
) -> Result<crate::xyz_tile_task::SubmitXyzTileTaskResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let state = app.state::<ApplicationServiceState>();
    let service = state.agent_application().0;
    let app_data_dir = crate::application::resolve_app_data_dir(&state);
    tauri::async_runtime::spawn_blocking(move || {
        crate::xyz_tile_task::submit_xyz_tile_download_task_tauri(&app, service, app_data_dir, spec)
            .map_err(|err| {
                ShellError::application_service_with_context("V3_XYZ_TILES_SUBMIT_FAILED", err)
            })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_xyz_tiles_repair_missing(
    window: tauri::WebviewWindow,
    task_id: String,
    allow_missing_fallback: Option<bool>,
) -> Result<crate::xyz_tile_task::SubmitXyzTileTaskResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let state = app.state::<ApplicationServiceState>();
    let service = state.agent_application().0;
    let app_data_dir = crate::application::resolve_app_data_dir(&state);
    tauri::async_runtime::spawn_blocking(move || {
        crate::xyz_tile_task::repair_missing_xyz_tiles_task_tauri(
            &app,
            service,
            app_data_dir,
            task_id,
            allow_missing_fallback,
        )
        .map_err(|err| {
            ShellError::application_service_with_context("V3_XYZ_TILES_REPAIR_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_wayback_inspect_point_dates(
    window: tauri::WebviewWindow,
    lon: f64,
    lat: f64,
    zoom: u8,
    release_ids: Vec<u32>,
    request_id: Option<String>,
) -> Result<crate::geodata_tools::wayback::WaybackPointInspectResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let state = app.state::<ApplicationServiceState>();
    let app_data_dir = crate::application::resolve_app_data_dir(&state);
    // Register the cancellation token before spawning blocking work so an immediate
    // cancel command arriving before worker scheduling still hits this request.
    let trimmed_id = request_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (cancel_flag, token_guard) = match trimmed_id {
        Some(id) => {
            let (flag, guard) = crate::geodata_tools::wayback::register_point_inspect_token(id);
            (Some(flag), Some(guard))
        }
        None => (None, None),
    };
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = token_guard;
        crate::geodata_tools::wayback::inspect_point_dates_bounded_with_token(
            &app_data_dir,
            lon,
            lat,
            zoom,
            &release_ids,
            cancel_flag,
        )
        .map_err(|err| {
            ShellError::application_service_with_context("V3_WAYBACK_INSPECT_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_wayback_cancel_point_dates(
    window: tauri::WebviewWindow,
    request_id: String,
) -> Result<bool, ShellError> {
    validate_application_window(&window)?;
    Ok(crate::geodata_tools::wayback::cancel_point_dates_inspect(
        &request_id,
    ))
}

#[tauri::command]
pub async fn geodata_fetch_preview_data_url(
    window: tauri::WebviewWindow,
    url: String,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        match crate::geodata_tools::fetch_allowlisted_preview_data_url(&app_data, &url) {
            Ok(data_url) => Ok(serde_json::json!({ "ok": true, "data_url": data_url })),
            Err(err) => Ok(serde_json::json!({ "ok": false, "error": err })),
        }
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn inspect_local_pmtiles(
    window: tauri::WebviewWindow,
    path: String,
) -> Result<crate::pmtiles_writer::LocalPmTilesInfo, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::pmtiles_writer::inspect_and_register_local_pmtiles(std::path::Path::new(&path))
            .map_err(|err| {
                ShellError::application_service_with_context("V3_LOCAL_PMTILES_FAILED", err)
            })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn read_local_pmtiles_tile(
    window: tauri::WebviewWindow,
    archive_id: String,
    z: u8,
    x: u32,
    y: u32,
) -> Result<Option<crate::pmtiles_writer::LocalPmTilesTileResponse>, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::pmtiles_writer::read_registered_local_pmtiles_tile(&archive_id, z, x, y).map_err(
            |err| ShellError::application_service_with_context("V3_LOCAL_PMTILES_TILE_FAILED", err),
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_experiment_project_get(
    window: tauri::WebviewWindow,
) -> Result<insar_application_service::ExperimentProjectSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .experiment_project_get()
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_experiment_project_add_task(
    window: tauri::WebviewWindow,
    task_id: String,
) -> Result<insar_application_service::ExperimentProjectSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .experiment_project_add_task(&task_id)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_experiment_project_remove_item(
    window: tauri::WebviewWindow,
    item_id: String,
) -> Result<insar_application_service::ExperimentProjectSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ApplicationServiceState>()
            .experiment_project_remove_item(&item_id)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn hyp3_get_state(
    window: tauri::WebviewWindow,
) -> Result<crate::hyp3::Hyp3StateSnapshot, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        app.state::<crate::hyp3::Hyp3RuntimeState>()
            .get_state(&data_dir)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn hyp3_save_prefs(
    window: tauri::WebviewWindow,
    prefs: crate::hyp3::Hyp3Prefs,
) -> Result<crate::hyp3::Hyp3Prefs, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        app.state::<crate::hyp3::Hyp3RuntimeState>()
            .save_prefs(&data_dir, prefs)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn hyp3_refresh_account_and_costs(
    window: tauri::WebviewWindow,
    deployment: insar_provider::hyp3::Hyp3Deployment,
) -> Result<crate::hyp3::Hyp3AccountAndCosts, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let proxy_policy = app
            .state::<ApplicationServiceState>()
            .ordinary_proxy_policy();
        app.state::<crate::hyp3::Hyp3RuntimeState>()
            .refresh_account_and_costs(deployment, proxy_policy)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn hyp3_validate_jobs(
    window: tauri::WebviewWindow,
    deployment: insar_provider::hyp3::Hyp3Deployment,
    jobs: Vec<insar_provider::hyp3::Hyp3NewJobRequest>,
) -> Result<crate::hyp3::Hyp3ValidateResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let svc = app.state::<ApplicationServiceState>();
        let data_dir = crate::application::resolve_app_data_dir(&svc);
        let proxy_policy = svc.ordinary_proxy_policy();
        app.state::<crate::hyp3::Hyp3RuntimeState>().validate_jobs(
            &data_dir,
            deployment,
            &jobs,
            proxy_policy,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn hyp3_submit_jobs(
    window: tauri::WebviewWindow,
    deployment: insar_provider::hyp3::Hyp3Deployment,
    jobs: Vec<insar_provider::hyp3::Hyp3NewJobRequest>,
) -> Result<crate::hyp3::Hyp3SubmitResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let svc = app.state::<ApplicationServiceState>();
        let data_dir = crate::application::resolve_app_data_dir(&svc);
        let proxy_policy = svc.ordinary_proxy_policy();
        app.state::<crate::hyp3::Hyp3RuntimeState>().submit_jobs(
            &data_dir,
            deployment,
            &jobs,
            proxy_policy,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn hyp3_sync_jobs(
    window: tauri::WebviewWindow,
    deployment: insar_provider::hyp3::Hyp3Deployment,
    name_filter: Option<String>,
) -> Result<crate::hyp3::Hyp3SyncResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let svc = app.state::<ApplicationServiceState>();
        let data_dir = crate::application::resolve_app_data_dir(&svc);
        let proxy_policy = svc.ordinary_proxy_policy();
        let rec_app = app.clone();
        let recorder: crate::hyp3::ExternalTaskRecorder = std::sync::Arc::new(move |req| {
            let app_svc = rec_app.try_state::<ApplicationServiceState>().ok_or(
                ApplicationServiceError::CapabilityUnavailable {
                    capability: "hyp3_external_download_recorder",
                },
            )?;
            app_svc.record_external_download_task(&req)
        });
        app.state::<crate::hyp3::Hyp3RuntimeState>().sync_jobs(
            &data_dir,
            deployment,
            name_filter,
            proxy_policy,
            Some(recorder),
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn hyp3_download_file(
    window: tauri::WebviewWindow,
    deployment: insar_provider::hyp3::Hyp3Deployment,
    job_id: String,
    filename: String,
    output_dir_override: Option<String>,
) -> Result<crate::hyp3::Hyp3DownloadStartResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let svc = app.state::<ApplicationServiceState>();
        let data_dir = crate::application::resolve_app_data_dir(&svc);
        let proxy_policy = svc.ordinary_proxy_policy();
        let rec_app = app.clone();
        let recorder: crate::hyp3::ExternalTaskRecorder = std::sync::Arc::new(move |req| {
            let app_svc = rec_app.try_state::<ApplicationServiceState>().ok_or(
                ApplicationServiceError::CapabilityUnavailable {
                    capability: "hyp3_external_download_recorder",
                },
            )?;
            app_svc.record_external_download_task(&req)
        });
        app.state::<crate::hyp3::Hyp3RuntimeState>()
            .start_file_download(
                &data_dir,
                deployment,
                &job_id,
                &filename,
                output_dir_override,
                proxy_policy,
                Some(recorder),
            )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn hyp3_cancel_download(
    window: tauri::WebviewWindow,
    deployment: insar_provider::hyp3::Hyp3Deployment,
    job_id: String,
    filename: String,
) -> Result<bool, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<crate::hyp3::Hyp3RuntimeState>()
            .cancel_file_download(deployment, &job_id, &filename)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn hyp3_open_output_dir(
    window: tauri::WebviewWindow,
    request: crate::hyp3::Hyp3OpenDirRequest,
) -> Result<crate::hyp3::Hyp3OpenDirResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        app.state::<crate::hyp3::Hyp3RuntimeState>()
            .open_output_dir(&data_dir, &request)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn hyp3_resolve_baselines(
    window: tauri::WebviewWindow,
    granule_ids: Vec<String>,
    reference_granule_id: Option<String>,
) -> Result<insar_provider::hyp3::Hyp3BaselineStackResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let proxy_policy = app
            .state::<ApplicationServiceState>()
            .ordinary_proxy_policy();
        app.state::<crate::hyp3::Hyp3RuntimeState>()
            .resolve_baselines(&granule_ids, reference_granule_id.as_deref(), proxy_policy)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn hyp3_inspect_local_product(
    window: tauri::WebviewWindow,
    deployment: insar_provider::hyp3::Hyp3Deployment,
    job_id: String,
    filename: String,
) -> Result<crate::hyp3::Hyp3LocalProductDetails, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        app.state::<crate::hyp3::Hyp3RuntimeState>()
            .inspect_local_product(&data_dir, deployment, &job_id, &filename)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn hyp3_prepare_mintpy_workspace(
    window: tauri::WebviewWindow,
    request: crate::hyp3::Hyp3PrepareMintpyWorkspaceRequest,
) -> Result<crate::hyp3::Hyp3MintpyWorkspaceResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        app.state::<crate::hyp3::Hyp3RuntimeState>()
            .prepare_mintpy_workspace(&data_dir, &request)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_mintpy_list_operators(
    window: tauri::WebviewWindow,
) -> Result<Vec<crate::insar_mintpy::InsarOperatorDescriptor>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        Ok(crate::insar_mintpy::list_operators(&data_dir))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_mintpy_probe(
    window: tauri::WebviewWindow,
    request: crate::insar_mintpy::InsarProbeRequest,
) -> Result<crate::insar_mintpy::InsarProbeResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        crate::insar_mintpy::probe_workspace(&data_dir, &request)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_mintpy_clip_align(
    window: tauri::WebviewWindow,
    request: crate::insar_mintpy::InsarClipAlignRequest,
) -> Result<crate::insar_mintpy::InsarClipAlignResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        crate::insar_mintpy::clip_align_workspace(
            &app.state::<crate::insar_mintpy::InsarMintpyRuntimeState>(),
            &data_dir,
            &request,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_mintpy_run_pipeline(
    window: tauri::WebviewWindow,
    request: crate::insar_mintpy::InsarPipelineRunRequest,
) -> Result<crate::insar_mintpy::InsarPipelineRunStatus, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        let app_for_events = app.clone();
        let event_sink: crate::insar_mintpy::InsarPipelineEventSink =
            std::sync::Arc::new(move |evt| {
                if let Ok(payload) = serde_json::to_value(&evt) {
                    crate::emit_host_event(&app_for_events, "insar:pipeline-event", payload);
                }
            });
        crate::insar_mintpy::run_pipeline_with_events(
            &app.state::<crate::insar_mintpy::InsarMintpyRuntimeState>(),
            &data_dir,
            &request,
            Some(event_sink),
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_mintpy_get_run_status(
    window: tauri::WebviewWindow,
    workspace_dir: String,
) -> Result<crate::insar_mintpy::InsarPipelineRunStatus, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::insar_mintpy::get_run_status(
            &app.state::<crate::insar_mintpy::InsarMintpyRuntimeState>(),
            &workspace_dir,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_mintpy_cancel_run(
    window: tauri::WebviewWindow,
    workspace_dir: String,
) -> Result<bool, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<crate::insar_mintpy::InsarMintpyRuntimeState>()
            .cancel_run(&workspace_dir)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_mintpy_apply_corrections(
    window: tauri::WebviewWindow,
    request: crate::insar_mintpy::InsarApplyCorrectionsRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        crate::insar_mintpy::apply_corrections(
            &app.state::<crate::insar_mintpy::InsarMintpyRuntimeState>(),
            &data_dir,
            &request,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_mintpy_query_result(
    window: tauri::WebviewWindow,
    request: crate::insar_mintpy::InsarQueryResultRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        crate::insar_mintpy::query_result(
            &app.state::<crate::insar_mintpy::InsarMintpyRuntimeState>(),
            &data_dir,
            &request,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_mintpy_query_pixel(
    window: tauri::WebviewWindow,
    request: crate::insar_mintpy::InsarQueryPixelRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let ws_root =
            crate::insar_ts_commands::authorize_workspace_root(&app, &request.workspace_dir)
                .map_err(|err| {
                    let mut shell_err =
                        ShellError::with_code("INSAR_WORKSPACE_DENIED", "insar_mintpy.error");
                    shell_err.context = Some(crate::external_gis_bridge::redact_sensitive_text(
                        &err.to_string(),
                    ));
                    shell_err
                })?;
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        let mut confined_req = request;
        confined_req.workspace_dir = ws_root.to_string_lossy().to_string();
        crate::insar_mintpy::query_pixel(&data_dir, &confined_req)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_mintpy_export(
    window: tauri::WebviewWindow,
    request: crate::insar_mintpy::InsarExportRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        crate::insar_mintpy::export_result(
            &app.state::<crate::insar_mintpy::InsarMintpyRuntimeState>(),
            &data_dir,
            &request,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_burst_safe_probe(
    window: tauri::WebviewWindow,
    request: crate::insar_burst_safe::BurstSafeProbeRequest,
) -> Result<crate::insar_burst_safe::BurstSafeProbeResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        crate::insar_burst_safe::probe_burst2safe_runtime(&data_dir, &request)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_burst_safe_export(
    window: tauri::WebviewWindow,
    request: crate::insar_burst_safe::BurstSafeExportRequest,
) -> Result<crate::insar_burst_safe::BurstSafeExportResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        crate::insar_burst_safe::export_local_bursts_to_safe(
            &app.state::<crate::insar_burst_safe::InsarBurstSafeRuntimeState>(),
            &data_dir,
            &request,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_burst_safe_validate(
    window: tauri::WebviewWindow,
    request: crate::insar_burst_safe::SafePreflightRequest,
) -> Result<insar_gis::safe_preflight::SafePreflightReport, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::insar_burst_safe::validate_safe_directory(&request)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_burst_safe_cancel(
    window: tauri::WebviewWindow,
    run_key: String,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let cancelled = crate::insar_burst_safe::cancel_burst_safe_export(
            &app.state::<crate::insar_burst_safe::InsarBurstSafeRuntimeState>(),
            &run_key,
        );
        Ok::<_, ShellError>(serde_json::json!({ "cancelled": cancelled }))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_check_transit_weather(
    window: tauri::WebviewWindow,
    request: crate::insar_mintpy::InsarTransitWeatherRequest,
) -> Result<crate::insar_mintpy::InsarTransitWeatherReport, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let proxy_policy = app
            .state::<ApplicationServiceState>()
            .ordinary_proxy_policy();
        crate::insar_mintpy::check_transit_weather(&request, &proxy_policy)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn ifg_manifest_list(
    window: tauri::WebviewWindow,
) -> Result<crate::ifg_manifest::IfgManifestListResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        app.state::<crate::ifg_manifest::IfgManifestRuntimeState>()
            .list_manifests(&data_dir)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn ifg_manifest_import_local_dir(
    window: tauri::WebviewWindow,
    request: crate::ifg_manifest::IfgImportLocalDirRequest,
) -> Result<crate::ifg_manifest::IfgStackSummary, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        app.state::<crate::ifg_manifest::IfgManifestRuntimeState>()
            .import_local_dir(&data_dir, &request)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn ifg_manifest_verify_stack(
    window: tauri::WebviewWindow,
    request: crate::ifg_manifest::IfgVerifyStackRequest,
) -> Result<crate::ifg_manifest::IfgStackSummary, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        app.state::<crate::ifg_manifest::IfgManifestRuntimeState>()
            .verify_stack(&data_dir, &request)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn ifg_manifest_remove_stack(
    window: tauri::WebviewWindow,
    stack_id: String,
) -> Result<bool, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        app.state::<crate::ifg_manifest::IfgManifestRuntimeState>()
            .remove_stack(&data_dir, &stack_id)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn ifg_manifest_prepare_workspace(
    window: tauri::WebviewWindow,
    request: crate::ifg_manifest::IfgPrepareWorkspaceRequest,
) -> Result<crate::ifg_manifest::IfgPrepareWorkspaceResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        app.state::<crate::ifg_manifest::IfgManifestRuntimeState>()
            .prepare_workspace(&data_dir, &request)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn ifg_manifest_open_dir(
    window: tauri::WebviewWindow,
    request: crate::ifg_manifest::IfgOpenDirRequest,
) -> Result<crate::hyp3::Hyp3OpenDirResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        app.state::<crate::ifg_manifest::IfgManifestRuntimeState>()
            .open_dir(&data_dir, &request)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_project_list(
    window: tauri::WebviewWindow,
) -> Result<Vec<crate::insar_project::InsarProjectIndexEntry>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        crate::insar_project::list_projects(
            &app.state::<crate::insar_project::InsarProjectRuntimeState>(),
            &data_dir,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_project_create(
    window: tauri::WebviewWindow,
    request: crate::insar_project::InsarProjectCreateRequest,
) -> Result<crate::insar_project::InsarProjectManifest, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        crate::insar_project::create_project(
            &app.state::<crate::insar_project::InsarProjectRuntimeState>(),
            &data_dir,
            &request,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_project_open(
    window: tauri::WebviewWindow,
    request: crate::insar_project::InsarProjectOpenRequest,
) -> Result<crate::insar_project::InsarProjectManifest, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        crate::insar_project::open_project(
            &app.state::<crate::insar_project::InsarProjectRuntimeState>(),
            &data_dir,
            &request,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_project_inspect(
    window: tauri::WebviewWindow,
    request: crate::insar_project::InsarProjectInspectRequest,
) -> Result<crate::insar_project::InsarProjectInspection, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        crate::insar_project::inspect_project(
            &app.state::<crate::insar_project::InsarProjectRuntimeState>(),
            &app.state::<crate::ifg_manifest::IfgManifestRuntimeState>(),
            &data_dir,
            &request,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_project_update_recipe(
    window: tauri::WebviewWindow,
    request: crate::insar_project::InsarProjectUpdateRecipeRequest,
) -> Result<crate::insar_project::InsarProjectInspection, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        crate::insar_project::update_project_recipe(
            &app.state::<crate::insar_project::InsarProjectRuntimeState>(),
            &app.state::<crate::ifg_manifest::IfgManifestRuntimeState>(),
            &data_dir,
            &request,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_project_record_run(
    window: tauri::WebviewWindow,
    request: crate::insar_project::InsarProjectRecordRunRequest,
) -> Result<crate::insar_project::InsarProjectManifest, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        crate::insar_project::record_project_run(
            &app.state::<crate::insar_project::InsarProjectRuntimeState>(),
            &data_dir,
            &request,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_project_open_dir(
    window: tauri::WebviewWindow,
    request: crate::insar_project::InsarProjectOpenDirRequest,
) -> Result<crate::hyp3::Hyp3OpenDirResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        crate::insar_project::open_project_dir(
            &app.state::<crate::insar_project::InsarProjectRuntimeState>(),
            &data_dir,
            &request,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_preflight_local_burst_ifg(
    window: tauri::WebviewWindow,
    request: crate::insar_burst_l2_cmd::LocalBurstIfgRequest,
) -> Result<crate::insar_burst_l2_cmd::LocalBurstPreflightResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        crate::insar_burst_l2_cmd::preflight_local_burst_ifg(
            &app.state::<crate::insar_project::InsarProjectRuntimeState>(),
            &data_dir,
            &request,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_run_local_burst_ifg(
    window: tauri::WebviewWindow,
    request: crate::insar_burst_l2_cmd::LocalBurstIfgRequest,
) -> Result<crate::insar_burst_l2_cmd::LocalBurstIfgRunResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        crate::insar_burst_l2_cmd::run_local_burst_ifg(
            &app,
            &app.state::<crate::insar_project::InsarProjectRuntimeState>(),
            &data_dir,
            &request,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_preflight_local_sbas_stack(
    window: tauri::WebviewWindow,
    request: crate::insar_burst_l2_cmd::LocalSbasStackIpcRequest,
) -> Result<crate::insar_burst_l2_cmd::LocalSbasPreflightResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        crate::insar_burst_l2_cmd::preflight_local_sbas_stack(
            &app.state::<crate::insar_project::InsarProjectRuntimeState>(),
            &data_dir,
            &request,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_run_local_sbas_stack(
    window: tauri::WebviewWindow,
    request: crate::insar_burst_l2_cmd::LocalSbasStackIpcRequest,
) -> Result<crate::insar_burst_l2_cmd::LocalSbasStackRunResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        crate::insar_burst_l2_cmd::run_local_sbas_stack(
            &app,
            &app.state::<crate::insar_project::InsarProjectRuntimeState>(),
            &data_dir,
            &request,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_cancel_local_sbas_stack(
    window: tauri::WebviewWindow,
    request: crate::insar_burst_l2_cmd::LocalSbasCancelRequest,
) -> Result<crate::insar_burst_l2_cmd::LocalSbasCancelResponse, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        crate::insar_burst_l2_cmd::cancel_local_sbas_stack(
            &app.state::<crate::insar_project::InsarProjectRuntimeState>(),
            &data_dir,
            &request,
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_experiment_project_export(
    window: tauri::WebviewWindow,
    export_dir: Option<String>,
) -> Result<insar_application_service::ExperimentProjectExportResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let dir_opt = export_dir
            .map(|d| d.trim().to_owned())
            .filter(|d| !d.is_empty())
            .map(std::path::PathBuf::from);
        app.state::<ApplicationServiceState>()
            .experiment_project_export(dir_opt)
            .map_err(application_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

// --- BEGIN AUTO-GENERATED MACOS CDP DISPATCH ---
#[cfg(target_os = "macos")]
fn extract_cdp_arg<T: serde::de::DeserializeOwned>(
    args: &serde_json::Value,
    snake: &str,
    camel: &str,
) -> Result<T, serde_json::Value> {
    let raw = args
        .get(camel)
        .or_else(|| args.get(snake))
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    serde_json::from_value(raw).map_err(|e| {
        serde_json::json!({
            "code": "V3_INVALID_ARGS",
            "message": format!("invalid arg {camel}/{snake}: {e}"),
        })
    })
}

#[cfg(target_os = "macos")]
pub fn dispatch_macos_cdp_command(
    app: &tauri::AppHandle,
    cmd: &str,
    args: &serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    let Some(window) = app.get_webview_window("main") else {
        return Err(
            serde_json::json!({"code": "WINDOW_MISSING", "message": "main window not found"}),
        );
    };
    match cmd {
        "ui_smoke_status" => match ui_smoke_status(window.clone(), app.state::<UiSmokeState>()) {
            Ok(val) => serde_json::to_value(val)
                .map_err(|e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()})),
            Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
            )),
        },
        "shell_app_info" => match shell_app_info(window.clone()) {
            Ok(val) => serde_json::to_value(val)
                .map_err(|e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()})),
            Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
            )),
        },
        "shell_window_toggle_maximize" => {
            match shell_window_toggle_maximize(window.clone(), app.state::<SavedWindowBounds>()) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_service_readiness" => {
            match tauri::async_runtime::block_on(application_service_readiness(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_core_restore" => {
            let arg_include_terminal: Option<bool> =
                extract_cdp_arg(args, "include_terminal", "includeTerminal")?;
            match tauri::async_runtime::block_on(application_core_restore(
                window.clone(),
                arg_include_terminal,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_workbench_page" => {
            let arg_request: ApplicationWorkbenchPageRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_workbench_page(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_batch_page" => {
            let arg_batch_id: String = extract_cdp_arg(args, "batch_id", "batchId")?;
            let arg_revision: u64 = extract_cdp_arg(args, "revision", "revision")?;
            let arg_page: u64 = extract_cdp_arg(args, "page", "page")?;
            let arg_page_size: u64 = extract_cdp_arg(args, "page_size", "pageSize")?;
            match tauri::async_runtime::block_on(application_batch_page(
                window.clone(),
                arg_batch_id,
                arg_revision,
                arg_page,
                arg_page_size,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_download_task_page" => {
            let arg_request: StoreTaskPageRequest = extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_download_task_page(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_load_task_source_batch_page" => {
            let arg_request: StoreTaskSourceBatchPageRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_load_task_source_batch_page(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_task_overview" => {
            match tauri::async_runtime::block_on(application_task_overview(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_download_history_page" => {
            let arg_request: StoreTaskHistoryPageRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_download_history_page(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_download_task_event_page" => {
            let arg_request: StoreTaskEventPageRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_download_task_event_page(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_list_task_conflict_files" => {
            let arg_request: StoreTaskConflictFilesRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_list_task_conflict_files(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_delete_task_conflict_files" => {
            let arg_request: DeleteTaskConflictFilesRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_delete_task_conflict_files(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_open_external_url" => {
            let arg_url: String = extract_cdp_arg(args, "url", "url")?;
            match application_open_external_url(window.clone(), arg_url) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_open_download_task_output" => {
            let arg_request: StoreTaskOutputDirectoryRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_open_download_task_output(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_export_download_task_manifest_csv" => {
            let arg_request: ExportDownloadTaskManifestCsvRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_export_download_task_manifest_csv(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_aoi_import" => {
            let arg_request: ApplicationAoiImportRequest =
                extract_cdp_arg(args, "request", "request")?;
            match application_aoi_import(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_aoi_normalize" => {
            let arg_request: ApplicationAoiNormalizeRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_aoi_normalize(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_admin_boundary_search" => {
            let arg_request: AdminBoundarySearchRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_admin_boundary_search(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_admin_boundary_resolve" => {
            let arg_request: AdminBoundaryResolveRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_admin_boundary_resolve(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_admin_options" => {
            let arg_request: AdminBoundaryOptionsRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_admin_options(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_geo_boundary_countries" => {
            match tauri::async_runtime::block_on(application_geo_boundary_countries(window.clone()))
            {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_geo_boundary_levels" => {
            let arg_request: GeoBoundaryLevelsRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_geo_boundary_levels(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_geo_boundary_units" => {
            let arg_request: GeoBoundaryUnitsRequest = extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_geo_boundary_units(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_geo_boundary_resolve" => {
            let arg_request: GeoBoundaryResolveRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_geo_boundary_resolve(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_gacos_plan" => {
            let arg_payload: Value = extract_cdp_arg(args, "payload", "payload")?;
            match application_gacos_plan(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_payload,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_gacos_dry_run" => {
            let arg_payload: Value = extract_cdp_arg(args, "payload", "payload")?;
            match application_gacos_dry_run(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_payload,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_gacos_submit_request" => {
            let arg_request: GacosConfirmRequest = extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_gacos_submit_request(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_gacos_request_status" => {
            let arg_task_id: String = extract_cdp_arg(args, "task_id", "taskId")?;
            match tauri::async_runtime::block_on(application_gacos_request_status(
                window.clone(),
                arg_task_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_gacos_ledger" => {
            match application_gacos_ledger(window.clone(), app.state::<ApplicationServiceState>()) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_gacos_import_result" => {
            let arg_request: GacosResultImportRequest =
                extract_cdp_arg(args, "request", "request")?;
            match application_gacos_import_result(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_gacos_create_import_task" => {
            let arg_request: GacosCreateImportTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_gacos_create_import_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_gacos_create_result_task" => {
            let arg_request: GacosCreateResultTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_gacos_create_result_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_gacos_supply_result_link" => {
            let arg_request: GacosSupplyResultLinkRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_gacos_supply_result_link(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_report_generate" => {
            let arg_payload: Value = extract_cdp_arg(args, "payload", "payload")?;
            match application_report_generate(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_payload,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_update_workbench_selection" => {
            let arg_command: WorkbenchSelectionCommand =
                extract_cdp_arg(args, "command", "command")?;
            match tauri::async_runtime::block_on(application_update_workbench_selection(
                window.clone(),
                arg_command,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_workspace_open" => {
            let arg_request: WorkspaceOpenRequest = extract_cdp_arg(args, "request", "request")?;
            match application_workspace_open(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_workspace_create" => {
            let arg_request: WorkspaceCreateRequest = extract_cdp_arg(args, "request", "request")?;
            match application_workspace_create(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_workspace_prepare_location" => {
            let arg_request: WorkspacePrepareLocationRequest =
                extract_cdp_arg(args, "request", "request")?;
            match application_workspace_prepare_location(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_project_create" => {
            let arg_request: WorkspaceNamedNodeRequest =
                extract_cdp_arg(args, "request", "request")?;
            match application_project_create(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_project_select" => {
            let arg_request: WorkspaceSelectNodeRequest =
                extract_cdp_arg(args, "request", "request")?;
            match application_project_select(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_region_create" => {
            let arg_request: WorkspaceNamedNodeRequest =
                extract_cdp_arg(args, "request", "request")?;
            match application_region_create(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_region_select" => {
            let arg_request: WorkspaceSelectNodeRequest =
                extract_cdp_arg(args, "request", "request")?;
            match application_region_select(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_bind_region_aoi" => {
            let arg_request: ApplicationBindRegionAoiRequest =
                extract_cdp_arg(args, "request", "request")?;
            match application_bind_region_aoi(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_clear_region_aoi" => {
            let arg_request: ApplicationClearRegionAoiRequest =
                extract_cdp_arg(args, "request", "request")?;
            match application_clear_region_aoi(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_set_working_aoi" => {
            let arg_request: ApplicationSetWorkingAoiRequest =
                extract_cdp_arg(args, "request", "request")?;
            match application_set_working_aoi(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_clear_working_aoi" => {
            match application_clear_working_aoi(
                window.clone(),
                app.state::<ApplicationServiceState>(),
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_working_aoi" => {
            match application_working_aoi(window.clone(), app.state::<ApplicationServiceState>()) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_plan_dem_task" => {
            let arg_request: DemTaskPlanRequest = extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_plan_dem_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_dem_task" => {
            let arg_request: DemTaskRequest = extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_dem_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_handoff_dem_conversion" => {
            let arg_request: DemConversionRequest = extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_handoff_dem_conversion(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_resolve_dem_conversion_source" => {
            let arg_request: StoreDemConversionSourceRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_resolve_dem_conversion_source(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_set_dem_source_identity" => {
            let arg_identity: StoreDemSourceIdentity =
                extract_cdp_arg(args, "identity", "identity")?;
            match tauri::async_runtime::block_on(application_set_dem_source_identity(
                window.clone(),
                arg_identity,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_get_dem_task_settings" => {
            match tauri::async_runtime::block_on(application_get_dem_task_settings(window.clone()))
            {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_save_dem_task_settings" => {
            let arg_settings: DemTaskSettings = extract_cdp_arg(args, "settings", "settings")?;
            match tauri::async_runtime::block_on(application_save_dem_task_settings(
                window.clone(),
                arg_settings,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_get_sar_download_policy_settings" => {
            match application_get_sar_download_policy_settings(
                window.clone(),
                app.state::<ApplicationServiceState>(),
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_save_sar_download_policy_settings" => {
            let arg_settings: SarDownloadPolicySettings =
                extract_cdp_arg(args, "settings", "settings")?;
            match application_save_sar_download_policy_settings(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_settings,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_get_network_settings" => {
            match application_get_network_settings(
                window.clone(),
                app.state::<ApplicationServiceState>(),
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_save_network_settings" => {
            let arg_settings: ApplicationNetworkSettings =
                extract_cdp_arg(args, "settings", "settings")?;
            match application_save_network_settings(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_settings,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_test_network_connection" => {
            match tauri::async_runtime::block_on(application_test_network_connection(
                window.clone(),
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_probe_provider_connectivity" => {
            match tauri::async_runtime::block_on(application_probe_provider_connectivity(
                window.clone(),
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_standalone_dem" => {
            let arg_request: StandaloneDemRequest = extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_standalone_dem(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_standalone_dem_task" => {
            let arg_request: StandaloneDemAoiTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_standalone_dem_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_import_scenes" => {
            let arg_request: SceneImportRequest = extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_import_scenes(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_match_orbits_directory" => {
            let arg_request: OrbitDirectoryMatchRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_match_orbits_directory(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_companion_orbit_task" => {
            let arg_source_task_id: String =
                extract_cdp_arg(args, "source_task_id", "sourceTaskId")?;
            match tauri::async_runtime::block_on(application_create_companion_orbit_task(
                window.clone(),
                arg_source_task_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_orbit_task" => {
            let arg_request: OrbitTaskRequest = extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_orbit_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_standalone_orbit_task" => {
            let arg_request: StandaloneOrbitTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_standalone_orbit_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_list_sources" => {
            match tauri::async_runtime::block_on(application_list_sources(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_source_views" => {
            match tauri::async_runtime::block_on(application_source_views(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_retire_source_view" => {
            let arg_resource_id: String = extract_cdp_arg(args, "resource_id", "resourceId")?;
            let arg_expected_batch_id: Option<String> =
                extract_cdp_arg(args, "expected_batch_id", "expectedBatchId")?;
            let arg_cutoff_at: Option<String> = extract_cdp_arg(args, "cutoff_at", "cutoffAt")?;
            match tauri::async_runtime::block_on(application_retire_source_view(
                window.clone(),
                arg_resource_id,
                arg_expected_batch_id,
                arg_cutoff_at,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_record_source_view_batch" => {
            let req_val = args.get("request").cloned().ok_or_else(
                || serde_json::json!({"code": "BAD_ARG", "message": "missing request"}),
            )?;
            let req: insar_application_service::RecordSourceViewBatchRequest =
                serde_json::from_value(req_val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )?;
            match tauri::async_runtime::block_on(application_record_source_view_batch(
                window.clone(),
                req,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_provider_capabilities" => {
            match tauri::async_runtime::block_on(application_provider_capabilities(window.clone()))
            {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_effective_capability" => {
            let arg_capability_id: String = extract_cdp_arg(args, "capability_id", "capabilityId")?;
            match tauri::async_runtime::block_on(application_effective_capability(
                window.clone(),
                arg_capability_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_search_start" => {
            let arg_request: insar_application_service::UnifiedSearchRequest =
                extract_cdp_arg(args, "request", "request")?;
            let arg_bypass_cache: Option<bool> =
                extract_cdp_arg(args, "bypass_cache", "bypassCache")?;
            match tauri::async_runtime::block_on(application_search_start(
                window.clone(),
                arg_request,
                arg_bypass_cache,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_search_progress" => {
            let arg_request_id: String = extract_cdp_arg(args, "request_id", "requestId")?;
            match tauri::async_runtime::block_on(application_search_progress(
                window.clone(),
                arg_request_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_search_cancel" => {
            let arg_request_id: String = extract_cdp_arg(args, "request_id", "requestId")?;
            match tauri::async_runtime::block_on(application_search_cancel(
                window.clone(),
                arg_request_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_sar_search_and_freeze" => {
            let arg_request: ApplicationSarSearchAndFreezeRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_sar_search_and_freeze(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_sar_search_progress" => {
            let arg_request_id: String = extract_cdp_arg(args, "request_id", "requestId")?;
            match application_sar_search_progress(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request_id,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_sar_background_count" => {
            let arg_request: ApplicationSarBackgroundCountRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_sar_background_count(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_catalog_search_and_freeze" => {
            let arg_request: ApplicationCatalogSearchAndFreezeRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_catalog_search_and_freeze(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_catalog_intent_search_and_freeze" => {
            let arg_request: ApplicationCatalogIntentSearchAndFreezeRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_catalog_intent_search_and_freeze(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_cancel_catalog_search" => {
            let arg_request_id: String = extract_cdp_arg(args, "request_id", "requestId")?;
            match tauri::async_runtime::block_on(application_cancel_catalog_search(
                window.clone(),
                arg_request_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_cancel_request" => {
            let arg_request_id: String = extract_cdp_arg(args, "request_id", "requestId")?;
            match application_cancel_request(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request_id,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_account_session_statuses" => {
            match tauri::async_runtime::block_on(application_account_session_statuses(
                window.clone(),
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_cdse_session_status" => {
            match tauri::async_runtime::block_on(application_cdse_session_status(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_cdse_login" => {
            let arg_request: CdseLoginRequest = extract_cdp_arg(args, "request", "request")?;
            match application_cdse_login(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_cdse_logout" => {
            match application_cdse_logout(window.clone(), app.state::<ApplicationServiceState>()) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_cdse_network_policy" => {
            match application_cdse_network_policy(
                window.clone(),
                app.state::<ApplicationServiceState>(),
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_set_cdse_network_policy" => {
            let arg_mode: CdseNetworkMode = extract_cdp_arg(args, "mode", "mode")?;
            match application_set_cdse_network_policy(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_mode,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_cdse_network_diagnostic" => {
            let arg_mode: CdseNetworkMode = extract_cdp_arg(args, "mode", "mode")?;
            match application_cdse_network_diagnostic(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_mode,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_preview_asset" => {
            let arg_request: PreviewAssetRequest = extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_preview_asset(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_save_preview_asset" => {
            let arg_request: PreviewSaveRequest = extract_cdp_arg(args, "request", "request")?;
            match application_save_preview_asset(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_cdse_quicklook" => {
            let arg_request: CdseQuicklookRequest = extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_cdse_quicklook(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_sentinel2_map_preview" => {
            let arg_request: Sentinel2MapPreviewRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_sentinel2_map_preview(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_usgs_session_status" => {
            match tauri::async_runtime::block_on(application_usgs_session_status(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_usgs_login" => {
            let arg_request: UsgsM2mLoginRequest = extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_usgs_login(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_usgs_logout" => {
            match tauri::async_runtime::block_on(application_usgs_logout(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_landsat_browse" => {
            let arg_request: LandsatBrowseRequest = extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_landsat_browse(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_landsat_asset_details" => {
            let arg_request: LandsatAssetDetailsRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_landsat_asset_details(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_bhoonidhi_asset_size" => {
            let arg_request: BhoonidhiAssetSizeRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_bhoonidhi_asset_size(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_landsat_bundle_task" => {
            let arg_request: LandsatCreateBundleTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_landsat_bundle_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "credential_status" => {
            match tauri::async_runtime::block_on(credential_status(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "credential_bhoonidhi_auth" => {
            match tauri::async_runtime::block_on(credential_bhoonidhi_auth(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "credential_bhoonidhi_session_status" => {
            match tauri::async_runtime::block_on(credential_bhoonidhi_session_status(
                window.clone(),
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "credential_reveal" => {
            let arg_field: insar_download::DesktopCredentialField =
                extract_cdp_arg(args, "field", "field")?;
            match credential_reveal(window.clone(), arg_field) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "credential_read_for_edit" => {
            let arg_field: insar_download::DesktopCredentialField =
                extract_cdp_arg(args, "field", "field")?;
            match tauri::async_runtime::block_on(credential_read_for_edit(
                window.clone(),
                arg_field,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "credential_agent_channel_key_read" => {
            let arg_channel_id: String = extract_cdp_arg(args, "channelId", "channel_id")?;
            match tauri::async_runtime::block_on(credential_agent_channel_key_read(
                window.clone(),
                arg_channel_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "credential_update_field" => {
            let arg_field: insar_download::DesktopCredentialField =
                extract_cdp_arg(args, "field", "field")?;
            let arg_value: String = extract_cdp_arg(args, "value", "value")?;
            match tauri::async_runtime::block_on(credential_update_field(
                window.clone(),
                arg_field,
                arg_value,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "credential_earthdata_auth" => {
            let arg_force: Option<bool> = extract_cdp_arg(args, "force", "force")?;
            match tauri::async_runtime::block_on(credential_earthdata_auth(
                window.clone(),
                arg_force,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "credential_save_cdse_login" => {
            let arg_username: String = extract_cdp_arg(args, "username", "username")?;
            let arg_password: String = extract_cdp_arg(args, "password", "password")?;
            match credential_save_cdse_login(window.clone(), arg_username, arg_password) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "credential_clear_cdse" => match credential_clear_cdse(window.clone()) {
            Ok(val) => serde_json::to_value(val)
                .map_err(|e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()})),
            Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
            )),
        },
        "credential_save_usgs_login" => {
            let arg_username: String = extract_cdp_arg(args, "username", "username")?;
            let arg_application_token: String =
                extract_cdp_arg(args, "application_token", "applicationToken")?;
            match credential_save_usgs_login(window.clone(), arg_username, arg_application_token) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "credential_clear_usgs" => match credential_clear_usgs(window.clone()) {
            Ok(val) => serde_json::to_value(val)
                .map_err(|e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()})),
            Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
            )),
        },
        "credential_save_earthdata_token" => {
            let arg_token: String = extract_cdp_arg(args, "token", "token")?;
            match credential_save_earthdata_token(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_token,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "credential_save_earthdata_login" => {
            let arg_username: String = extract_cdp_arg(args, "username", "username")?;
            let arg_password: String = extract_cdp_arg(args, "password", "password")?;
            match credential_save_earthdata_login(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_username,
                arg_password,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "credential_clear_earthdata" => {
            match credential_clear_earthdata(window.clone(), app.state::<ApplicationServiceState>())
            {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "credential_save_bhoonidhi_login" => {
            let arg_username: String = extract_cdp_arg(args, "username", "username")?;
            let arg_password: String = extract_cdp_arg(args, "password", "password")?;
            match credential_save_bhoonidhi_login(window.clone(), arg_username, arg_password) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "credential_clear_bhoonidhi" => match credential_clear_bhoonidhi(window.clone()) {
            Ok(val) => serde_json::to_value(val)
                .map_err(|e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()})),
            Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
            )),
        },
        "credential_save_opentopography_key" => {
            let arg_api_key: String = extract_cdp_arg(args, "api_key", "apiKey")?;
            match credential_save_opentopography_key(window.clone(), arg_api_key) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "credential_clear_opentopography_key" => {
            match credential_clear_opentopography_key(window.clone()) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "credential_save_gacos_email" => {
            let arg_email: String = extract_cdp_arg(args, "email", "email")?;
            match credential_save_gacos_email(window.clone(), arg_email) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "credential_clear_gacos_email" => match credential_clear_gacos_email(window.clone()) {
            Ok(val) => serde_json::to_value(val)
                .map_err(|e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()})),
            Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
            )),
        },
        "application_create_landsat_asset_task" => {
            let arg_request: LandsatCreateAssetTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_landsat_asset_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_reviewed_mpc_asset_task" => {
            let arg_request: ReviewedMpcCreateAssetTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_reviewed_mpc_asset_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_landsat_bundle_batch_task" => {
            let arg_request: insar_application_service::LandsatCreateBundleBatchTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_landsat_bundle_batch_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_landsat_asset_batch_task" => {
            let arg_request: insar_application_service::LandsatCreateAssetBatchTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_landsat_asset_batch_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_task_delivery_admission" => {
            let arg_task_id: String = extract_cdp_arg(args, "task_id", "taskId")?;
            match tauri::async_runtime::block_on(application_task_delivery_admission(
                window.clone(),
                arg_task_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_optical_preparation_progress" => {
            let arg_request_id: String = extract_cdp_arg(args, "request_id", "requestId")?;
            match tauri::async_runtime::block_on(application_optical_preparation_progress(
                window.clone(),
                arg_request_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_sentinel2_archive_batch_task" => {
            let arg_request: Sentinel2CreateArchiveBatchTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_sentinel2_archive_batch_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_sentinel2_archive_task" => {
            let arg_request: Sentinel2CreateArchiveTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_sentinel2_archive_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_sentinel2_band_task" => {
            let arg_request: Sentinel2CreateBandTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_sentinel2_band_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_sentinel2_band_batch_task" => {
            let arg_request: insar_application_service::Sentinel2CreateBandBatchTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_sentinel2_band_batch_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_sentinel2_l1c_band_batch_task" => {
            let arg_request: insar_application_service::Sentinel2L1cCreateBandBatchTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_sentinel2_l1c_band_batch_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_hls_band_batch_task" => {
            let arg_request: insar_application_service::HlsCreateBandBatchTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_hls_band_batch_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_precheck_optical_aoi_coverage" => {
            let arg_request: insar_application_service::OpticalDerivedPrecheckBatchRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_precheck_optical_aoi_coverage(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_optical_derived_task" => {
            let arg_request: insar_application_service::OpticalDerivedCreateTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_optical_derived_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_nisar_remote_subset_capability" => {
            match application_nisar_remote_subset_capability(
                window.clone(),
                app.state::<ApplicationServiceState>(),
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_nisar_remote_subset_task" => {
            let arg_request: NisarCreateRemoteSubsetTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_nisar_remote_subset_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_prepare_nisar_subset_intent_v2" => {
            let arg_request: NisarPrepareSubsetIntentV2Request =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_prepare_nisar_subset_intent_v2(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_confirm_nisar_subset_task_v2" => {
            let arg_request: NisarConfirmSubsetTaskV2Request =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_confirm_nisar_subset_task_v2(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_preflight_nisar_subset_batch_v2" => {
            let arg_request: NisarPreflightSubsetBatchV2Request =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_preflight_nisar_subset_batch_v2(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_prepare_nisar_subset_batch_v2" => {
            let arg_request: NisarPrepareSubsetBatchV2Request =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_prepare_nisar_subset_batch_v2(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_confirm_nisar_subset_batch_task_v2" => {
            let arg_request: NisarConfirmSubsetBatchTaskV2Request =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_confirm_nisar_subset_batch_task_v2(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_append_nisar_subset_batch_task_v2" => {
            let arg_request: NisarAppendSubsetBatchTaskV2Request =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_append_nisar_subset_batch_task_v2(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_read_nisar_subset_append_context_v2" => {
            let arg_request: NisarAppendSubsetContextV2Request =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_read_nisar_subset_append_context_v2(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_preflight_nisar_subset_append_v2" => {
            let arg_request: NisarPreflightSubsetAppendV2Request =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_preflight_nisar_subset_append_v2(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_nisar_subset_successor_task_v2" => {
            let arg_request: NisarCreateSubsetSuccessorTaskV2Request =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_nisar_subset_successor_task_v2(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_read_nisar_archived_recovery_context_v2" => {
            let arg_source_task_id: String =
                extract_cdp_arg(args, "source_task_id", "sourceTaskId")?;
            let arg_new_task_id: String = extract_cdp_arg(args, "new_task_id", "newTaskId")?;
            match tauri::async_runtime::block_on(
                application_read_nisar_archived_recovery_context_v2(
                    window.clone(),
                    arg_source_task_id,
                    arg_new_task_id,
                ),
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_nisar_archived_recovery_v2" => {
            let arg_request: insar_application_service::NisarCreateArchivedRecoveryV2Request =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_nisar_archived_recovery_v2(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_resume_nisar_subset_task" => {
            let arg_task_id: String = extract_cdp_arg(args, "task_id", "taskId")?;
            match tauri::async_runtime::block_on(application_resume_nisar_subset_task(
                window.clone(),
                arg_task_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_start_newly_confirmed_task" => {
            let arg_task_id: String = extract_cdp_arg(args, "task_id", "taskId")?;
            match tauri::async_runtime::block_on(application_start_newly_confirmed_task(
                window.clone(),
                arg_task_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_update_search_workbench" => {
            let arg_request: StoreUpdateWorkbenchRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_update_search_workbench(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_task" => {
            let arg_batch_id: String = extract_cdp_arg(args, "batch_id", "batchId")?;
            let arg_revision: u64 = extract_cdp_arg(args, "revision", "revision")?;
            let arg_item_ids: Vec<String> = extract_cdp_arg(args, "item_ids", "itemIds")?;
            let arg_options: insar_application_service::UnifiedCreateTaskOptions =
                extract_cdp_arg(args, "options", "options")?;
            match tauri::async_runtime::block_on(application_create_task(
                window.clone(),
                arg_batch_id,
                arg_revision,
                arg_item_ids,
                arg_options,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_asf_full_scene_task" => {
            let arg_request: insar_application_service::CreateAsfFullSceneTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_asf_full_scene_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_preview_all_match_task" => {
            let arg_request: insar_application_service::BatchAllMatchPreviewRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_preview_all_match_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_all_match_task" => {
            let arg_request: insar_application_service::BatchAllMatchCreateTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_all_match_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_download_task" => {
            let arg_request: StoreCreateTaskRequest = extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_download_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_append_download_task" => {
            let arg_request: StoreAppendTaskRequest = extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_append_download_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_task_from_workbench" => {
            let arg_request: CreateTaskFromWorkbenchRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_task_from_workbench(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_append_task_from_workbench" => {
            let arg_request: AppendTaskFromWorkbenchRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_append_task_from_workbench(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_query_source_append_status" => {
            let arg_request: insar_application_service::AppendTaskFromSourceBatchRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_query_source_append_status(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_query_historical_successor_status" => {
            let arg_request: insar_application_service::CreateTaskFromHistoricalSourceBatchRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_query_historical_successor_status(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_query_burst_append_status" => {
            let arg_request: insar_application_service::BurstAppendAssetTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_query_burst_append_status(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_query_burst_successor_status" => {
            let arg_request: insar_application_service::BurstCreateHistoricalAssetTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_query_burst_successor_status(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_query_nisar_append_status" => {
            let arg_request: insar_application_service::NisarAppendSubsetBatchTaskV2Request =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_query_nisar_append_status(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_query_nisar_successor_status" => {
            let arg_request: insar_application_service::NisarCreateSubsetSuccessorTaskV2Request =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_query_nisar_successor_status(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_query_nisar_archived_recovery_status" => {
            let arg_request: insar_application_service::NisarCreateArchivedRecoveryV2Request =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_query_nisar_archived_recovery_status(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_query_reacquire_status" => {
            let arg_request: insar_core::StoreUpdateTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_query_reacquire_status(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_append_task_from_source_batch" => {
            let arg_request: AppendTaskFromSourceBatchRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_append_task_from_source_batch(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_task_from_historical_source_batch" => {
            let arg_request: CreateTaskFromHistoricalSourceBatchRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(
                application_create_task_from_historical_source_batch(window.clone(), arg_request),
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_burst_asset_task" => {
            let arg_request: BurstCreateAssetTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_burst_asset_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_plan_s1_burst_safe" => {
            let arg_request: S1BurstSafePlanRequest = extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_plan_s1_burst_safe(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "lookup_s1_burst_esd_neighbors" => {
            let arg_request: crate::s1_burst_esd::S1BurstEsdNeighborLookupRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(
                crate::s1_burst_esd::lookup_s1_burst_esd_neighbors(window.clone(), arg_request),
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_plan_local_s1_burst_safe" => {
            let arg_request: insar_s1_safe::LocalBurstSafePlanRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_plan_local_s1_burst_safe(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_reconstruct_local_s1_burst_safe" => {
            let arg_request: insar_s1_safe::LocalBurstSafeReconstructRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_reconstruct_local_s1_burst_safe(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_append_burst_asset_task" => {
            let arg_request: BurstAppendAssetTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_append_burst_asset_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_create_historical_burst_asset_task" => {
            let arg_request: BurstCreateHistoricalAssetTaskRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_create_historical_burst_asset_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_task_action" => {
            let arg_task_id: String = extract_cdp_arg(args, "task_id", "taskId")?;
            let arg_revision: u64 = extract_cdp_arg(args, "revision", "revision")?;
            let arg_action: insar_application_service::UnifiedTaskAction =
                extract_cdp_arg(args, "action", "action")?;
            match tauri::async_runtime::block_on(application_task_action(
                window.clone(),
                arg_task_id,
                arg_revision,
                arg_action,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_task_retry_fallback" => {
            let arg_task_id: String = extract_cdp_arg(args, "task_id", "taskId")?;
            let arg_confirm_refreshed_batch_id: Option<String> = extract_cdp_arg(
                args,
                "confirm_refreshed_batch_id",
                "confirmRefreshedBatchId",
            )?;
            match tauri::async_runtime::block_on(application_task_retry_fallback(
                window.clone(),
                arg_task_id,
                arg_confirm_refreshed_batch_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_update_download_task" => {
            let arg_request: StoreUpdateTaskRequest = extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_update_download_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_update_download_task_view" => {
            let arg_request: StoreUpdateTaskViewRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_update_download_task_view(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_archive_download_task" => {
            let arg_request: StoreArchiveTaskRequest = extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_archive_download_task(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_delete_download_history" => {
            let arg_request: StoreDeleteHistoryRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_delete_download_history(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_task_item_action" => {
            let arg_task_id: String = extract_cdp_arg(args, "task_id", "taskId")?;
            let arg_revision: Option<u64> = extract_cdp_arg(args, "revision", "revision")?;
            let arg_item_id: String = extract_cdp_arg(args, "item_id", "itemId")?;
            let arg_action: insar_application_service::UnifiedTaskItemAction =
                extract_cdp_arg(args, "action", "action")?;
            match tauri::async_runtime::block_on(application_task_item_action(
                window.clone(),
                arg_task_id,
                arg_revision,
                arg_item_id,
                arg_action,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_task_delete_history" => {
            let arg_task_id: String = extract_cdp_arg(args, "task_id", "taskId")?;
            match tauri::async_runtime::block_on(application_task_delete_history(
                window.clone(),
                arg_task_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_task_set_pinned" => {
            let arg_task_id: String = extract_cdp_arg(args, "task_id", "taskId")?;
            let arg_pinned: bool = extract_cdp_arg(args, "pinned", "pinned")?;
            match tauri::async_runtime::block_on(application_task_set_pinned(
                window.clone(),
                arg_task_id,
                arg_pinned,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_list_pinned_tasks" => {
            match tauri::async_runtime::block_on(application_list_pinned_tasks(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_task_retry_fallback_eligibility" => {
            let arg_task_ids: Vec<String> = extract_cdp_arg(args, "task_ids", "taskIds")?;
            match tauri::async_runtime::block_on(application_task_retry_fallback_eligibility(
                window.clone(),
                arg_task_ids,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "check_existing_downloaded_scenes" => {
            let arg_items: Vec<insar_application_service::ExistingDownloadCheckItem> =
                extract_cdp_arg(args, "items", "items")?;
            let arg_target_dir: Option<String> = extract_cdp_arg(args, "target_dir", "targetDir")?;
            let arg_search_batch_id: Option<String> =
                extract_cdp_arg(args, "search_batch_id", "searchBatchId")?;
            let arg_selected_ids: Vec<String> =
                extract_cdp_arg::<Option<Vec<String>>>(args, "selected_ids", "selectedIds")?
                    .unwrap_or_default();
            let arg_all_matching: bool =
                extract_cdp_arg::<Option<bool>>(args, "all_matching", "allMatching")?
                    .unwrap_or(false);
            let arg_group_by_track_subdir: Option<bool> = extract_cdp_arg::<Option<bool>>(
                args,
                "group_by_track_subdir",
                "groupByTrackSubdir",
            )?;
            let arg_predicate: Option<insar_application_service::BatchSelectionPredicate> =
                extract_cdp_arg(args, "predicate", "predicate")?;
            match tauri::async_runtime::block_on(check_existing_downloaded_scenes(
                window.clone(),
                arg_items,
                arg_target_dir,
                arg_search_batch_id,
                Some(arg_selected_ids),
                Some(arg_all_matching),
                arg_group_by_track_subdir,
                arg_predicate,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_sessions_list" => {
            let arg_include_archived: Option<bool> =
                extract_cdp_arg(args, "include_archived", "includeArchived")?;
            let arg_include_ephemeral: Option<bool> =
                extract_cdp_arg(args, "include_ephemeral", "includeEphemeral")?;
            match tauri::async_runtime::block_on(agent_sessions_list(
                window.clone(),
                arg_include_archived,
                arg_include_ephemeral,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_sessions_create" => {
            let arg_title: Option<String> = extract_cdp_arg(args, "title", "title")?;
            let arg_workspace_id: Option<String> =
                extract_cdp_arg(args, "workspace_id", "workspaceId")?;
            let arg_ephemeral: Option<bool> = extract_cdp_arg(args, "ephemeral", "ephemeral")?;
            match tauri::async_runtime::block_on(agent_sessions_create(
                window.clone(),
                arg_title,
                arg_workspace_id,
                arg_ephemeral,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_sessions_promote" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            match tauri::async_runtime::block_on(agent_sessions_promote(
                window.clone(),
                arg_session_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_sessions_delete" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            match tauri::async_runtime::block_on(agent_sessions_delete(
                window.clone(),
                arg_session_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_sessions_rename" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            let arg_title: String = extract_cdp_arg(args, "title", "title")?;
            match tauri::async_runtime::block_on(agent_sessions_rename(
                window.clone(),
                arg_session_id,
                arg_title,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_sessions_set_pinned" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            let arg_pinned: bool = extract_cdp_arg(args, "pinned", "pinned")?;
            match tauri::async_runtime::block_on(agent_sessions_set_pinned(
                window.clone(),
                arg_session_id,
                arg_pinned,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_sessions_set_archived" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            let arg_archived: bool = extract_cdp_arg(args, "archived", "archived")?;
            match tauri::async_runtime::block_on(agent_sessions_set_archived(
                window.clone(),
                arg_session_id,
                arg_archived,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_sessions_move" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            let arg_workspace_id: Option<String> =
                extract_cdp_arg(args, "workspace_id", "workspaceId")?;
            match tauri::async_runtime::block_on(agent_sessions_move(
                window.clone(),
                arg_session_id,
                arg_workspace_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_sessions_export" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            let arg_format: insar_agent::session::SessionExportFormat =
                extract_cdp_arg(args, "format", "format")?;
            match tauri::async_runtime::block_on(agent_sessions_export(
                window.clone(),
                arg_session_id,
                arg_format,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_sessions_export_to" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            let arg_format: insar_agent::session::SessionExportFormat =
                extract_cdp_arg(args, "format", "format")?;
            let arg_directory: String = extract_cdp_arg(args, "directory", "directory")?;
            match tauri::async_runtime::block_on(agent_sessions_export_to(
                window.clone(),
                arg_session_id,
                arg_format,
                arg_directory,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_workspaces_list" => {
            match tauri::async_runtime::block_on(agent_workspaces_list(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_workspaces_create" => {
            let arg_name: String = extract_cdp_arg(args, "name", "name")?;
            let arg_folder: Option<String> = extract_cdp_arg(args, "folder", "folder")?;
            match tauri::async_runtime::block_on(agent_workspaces_create(
                window.clone(),
                arg_name,
                arg_folder,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_workspaces_update" => {
            let arg_workspace_id: String = extract_cdp_arg(args, "workspace_id", "workspaceId")?;
            let arg_name: Option<String> = extract_cdp_arg(args, "name", "name")?;
            let arg_folder: Option<String> = extract_cdp_arg(args, "folder", "folder")?;
            let arg_clear_folder: Option<bool> =
                extract_cdp_arg(args, "clear_folder", "clearFolder")?;
            match tauri::async_runtime::block_on(agent_workspaces_update(
                window.clone(),
                arg_workspace_id,
                arg_name,
                arg_folder,
                arg_clear_folder,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_workspaces_delete" => {
            let arg_workspace_id: String = extract_cdp_arg(args, "workspace_id", "workspaceId")?;
            match tauri::async_runtime::block_on(agent_workspaces_delete(
                window.clone(),
                arg_workspace_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_send" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            let arg_text: String = extract_cdp_arg(args, "text", "text")?;
            let arg_context: Option<insar_agent::session::SendContext> =
                extract_cdp_arg(args, "context", "context")?;
            match tauri::async_runtime::block_on(agent_send(
                window.clone(),
                arg_session_id,
                arg_text,
                arg_context,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_stream_poll" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            let arg_cursor: u64 = extract_cdp_arg(args, "cursor", "cursor")?;
            match tauri::async_runtime::block_on(agent_stream_poll(
                window.clone(),
                arg_session_id,
                arg_cursor,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_read_session_attachment" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            let arg_attachment_id: String = extract_cdp_arg(args, "attachment_id", "attachmentId")?;
            match tauri::async_runtime::block_on(agent_read_session_attachment(
                window.clone(),
                arg_session_id,
                arg_attachment_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_read_session_artifact" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            let arg_artifact_id: String = extract_cdp_arg(args, "artifact_id", "artifactId")?;
            match tauri::async_runtime::block_on(agent_read_session_artifact(
                window.clone(),
                arg_session_id,
                arg_artifact_id,
            )) {
                Ok(val) => Ok(val),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_plan_approve" => {
            let arg_plan_id: String = extract_cdp_arg(args, "plan_id", "planId")?;
            let arg_snapshot: serde_json::Value = extract_cdp_arg(args, "snapshot", "snapshot")?;
            let arg_output_dir: Option<String> = extract_cdp_arg(args, "output_dir", "outputDir")?;
            match tauri::async_runtime::block_on(agent_plan_approve(
                window.clone(),
                arg_plan_id,
                arg_snapshot,
                arg_output_dir,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_plan_reject" => {
            let arg_plan_id: String = extract_cdp_arg(args, "plan_id", "planId")?;
            match tauri::async_runtime::block_on(agent_plan_reject(window.clone(), arg_plan_id)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_question_answer" => {
            let arg_question_id: String = extract_cdp_arg(args, "question_id", "questionId")?;
            let arg_answers: serde_json::Value = extract_cdp_arg(args, "answers", "answers")?;
            let arg_dismissed: Option<bool> = extract_cdp_arg(args, "dismissed", "dismissed")?;
            match tauri::async_runtime::block_on(agent_question_answer(
                window.clone(),
                arg_question_id,
                arg_answers,
                arg_dismissed,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_run_cancel" => {
            let arg_run_id: String = extract_cdp_arg(args, "run_id", "runId")?;
            match tauri::async_runtime::block_on(agent_run_cancel(window.clone(), arg_run_id)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_runs_list" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            match tauri::async_runtime::block_on(agent_runs_list(window.clone(), arg_session_id)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_session_work" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            match tauri::async_runtime::block_on(agent_session_work(window.clone(), arg_session_id))
            {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_session_truncate" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            let arg_before_seq: u64 = extract_cdp_arg(args, "before_seq", "beforeSeq")?;
            let arg_restore_aoi: Option<bool> = extract_cdp_arg(args, "restore_aoi", "restoreAoi")?;
            let arg_restore_workspace: Option<bool> =
                extract_cdp_arg(args, "restore_workspace", "restoreWorkspace")?;
            match tauri::async_runtime::block_on(agent_session_truncate(
                window.clone(),
                arg_session_id,
                arg_before_seq,
                arg_restore_aoi,
                arg_restore_workspace,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_import_workbench_batch" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            let request: crate::agent::AgentImportWorkbenchBatchRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(agent_import_workbench_batch(
                window.clone(),
                arg_session_id,
                request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_session_workspace_state" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            match tauri::async_runtime::block_on(agent_session_workspace_state(
                window.clone(),
                arg_session_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_session_set_working_aoi" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            let arg_request: Option<ApplicationSetWorkingAoiRequest> =
                extract_cdp_arg(args, "request", "request")?;
            let arg_clear: Option<bool> = extract_cdp_arg(args, "clear", "clear")?;
            let arg_active_batch_id: Option<String> =
                extract_cdp_arg(args, "active_batch_id", "activeBatchId")?;
            let arg_active_resource_id: Option<String> =
                extract_cdp_arg(args, "active_resource_id", "activeResourceId")?;
            let arg_active_batch_revision: Option<u64> =
                extract_cdp_arg(args, "active_batch_revision", "activeBatchRevision")?;
            match tauri::async_runtime::block_on(agent_session_set_working_aoi(
                window.clone(),
                arg_session_id,
                arg_request,
                arg_clear,
                arg_active_batch_id,
                arg_active_resource_id,
                arg_active_batch_revision,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_runs_open" => {
            let arg_run_id: String = extract_cdp_arg(args, "run_id", "runId")?;
            match tauri::async_runtime::block_on(agent_runs_open(window.clone(), arg_run_id)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_channels_get" => {
            match tauri::async_runtime::block_on(agent_channels_get(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_disabled_items_get" => {
            match tauri::async_runtime::block_on(agent_disabled_items_get(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_disabled_items_set" => {
            let arg_items: crate::agent::AgentDisabledItems =
                extract_cdp_arg(args, "items", "items")?;
            match tauri::async_runtime::block_on(agent_disabled_items_set(
                window.clone(),
                arg_items,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_web_search_settings_get" => {
            match tauri::async_runtime::block_on(agent_web_search_settings_get(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_web_search_settings_save" => {
            let arg_settings: crate::web_tools::WebSearchSettingsSave =
                extract_cdp_arg(args, "settings", "settings")?;
            match tauri::async_runtime::block_on(agent_web_search_settings_save(
                window.clone(),
                arg_settings,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_web_search_test" => {
            match tauri::async_runtime::block_on(agent_web_search_test(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_channels_save" => {
            let arg_channel: crate::agent::AgentChannelSave =
                extract_cdp_arg(args, "channel", "channel")?;
            match tauri::async_runtime::block_on(agent_channels_save(window.clone(), arg_channel)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_channels_test" => {
            let arg_channel_id: String = extract_cdp_arg(args, "channel_id", "channelId")?;
            match tauri::async_runtime::block_on(agent_channels_test(
                window.clone(),
                arg_channel_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_channels_models" => {
            let arg_channel_id: String = extract_cdp_arg(args, "channel_id", "channelId")?;
            match tauri::async_runtime::block_on(agent_channels_models(
                window.clone(),
                arg_channel_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_channels_probe_draft" => {
            let arg_draft: crate::agent::AgentChannelDraft =
                extract_cdp_arg(args, "draft", "draft")?;
            match tauri::async_runtime::block_on(agent_channels_probe_draft(
                window.clone(),
                arg_draft,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_channels_test_draft" => {
            let arg_draft: crate::agent::AgentChannelDraft =
                extract_cdp_arg(args, "draft", "draft")?;
            match tauri::async_runtime::block_on(agent_channels_test_draft(
                window.clone(),
                arg_draft,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_channels_set_default" => {
            let arg_channel_id: String = extract_cdp_arg(args, "channel_id", "channelId")?;
            match tauri::async_runtime::block_on(agent_channels_set_default(
                window.clone(),
                arg_channel_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_channels_delete" => {
            let arg_channel_id: String = extract_cdp_arg(args, "channel_id", "channelId")?;
            match tauri::async_runtime::block_on(agent_channels_delete(
                window.clone(),
                arg_channel_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_channel_rename" => {
            let arg_old_id: String = extract_cdp_arg(args, "old_id", "oldId")?;
            let arg_new_id: String = extract_cdp_arg(args, "new_id", "newId")?;
            let arg_api_key: Option<String> = extract_cdp_arg(args, "api_key", "apiKey")?;
            match tauri::async_runtime::block_on(agent_channel_rename(
                window.clone(),
                arg_old_id,
                arg_new_id,
                arg_api_key,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_sync_public_model_registry" => {
            match tauri::async_runtime::block_on(agent_sync_public_model_registry(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_oauth_open_browser" => {
            let arg_url: String = extract_cdp_arg(args, "url", "url")?;
            match tauri::async_runtime::block_on(agent_oauth_open_browser(window.clone(), arg_url))
            {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_oauth_device_start" => {
            let arg_provider_id: String = extract_cdp_arg(args, "provider_id", "providerId")?;
            match tauri::async_runtime::block_on(agent_oauth_device_start(
                window.clone(),
                arg_provider_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_oauth_device_poll" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            match tauri::async_runtime::block_on(agent_oauth_device_poll(
                window.clone(),
                arg_session_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_oauth_pkce_start" => {
            let arg_provider_id: String = extract_cdp_arg(args, "provider_id", "providerId")?;
            match tauri::async_runtime::block_on(agent_oauth_pkce_start(
                window.clone(),
                arg_provider_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_oauth_pkce_complete" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            let arg_callback: Option<String> =
                extract_cdp_arg(args, "callback_input", "callbackInput")?;
            match tauri::async_runtime::block_on(agent_oauth_pkce_complete(
                window.clone(),
                arg_session_id,
                arg_callback,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_oauth_channels_meta" => {
            match tauri::async_runtime::block_on(agent_oauth_channels_meta(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_oauth_channel_quota" => {
            let arg_channel_id: String = extract_cdp_arg(args, "channel_id", "channelId")?;
            match tauri::async_runtime::block_on(agent_oauth_channel_quota(
                window.clone(),
                arg_channel_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_permission_mode_get" => {
            let arg_session_id: Option<String> = extract_cdp_arg(args, "session_id", "sessionId")?;
            match tauri::async_runtime::block_on(agent_permission_mode_get(
                window.clone(),
                arg_session_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_permission_mode_set_global" => {
            let arg_mode: insar_agent::permission::PermissionMode =
                extract_cdp_arg(args, "mode", "mode")?;
            match tauri::async_runtime::block_on(agent_permission_mode_set_global(
                window.clone(),
                arg_mode,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_permission_mode_set_session" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            let arg_mode: Option<insar_agent::permission::PermissionMode> =
                extract_cdp_arg(args, "mode", "mode")?;
            match tauri::async_runtime::block_on(agent_permission_mode_set_session(
                window.clone(),
                arg_session_id,
                arg_mode,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "agent_stop_all" => match tauri::async_runtime::block_on(agent_stop_all(window.clone())) {
            Ok(val) => serde_json::to_value(val)
                .map_err(|e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()})),
            Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
            )),
        },
        "agent_activity_status" => {
            match tauri::async_runtime::block_on(agent_activity_status(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "eostage_account_status" => {
            let arg_refresh: Option<bool> =
                extract_cdp_arg(args, "refresh", "refresh").unwrap_or(None);
            match tauri::async_runtime::block_on(eostage_account_status(
                window.clone(),
                arg_refresh,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "eostage_account_login_start" => {
            match tauri::async_runtime::block_on(eostage_account_login_start(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "eostage_account_login_poll" => {
            let arg_session_id: String = extract_cdp_arg(args, "session_id", "sessionId")?;
            match tauri::async_runtime::block_on(eostage_account_login_poll(
                window.clone(),
                arg_session_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "eostage_account_login_complete_code" => {
            let arg_code: String = extract_cdp_arg(args, "code", "code")?;
            match tauri::async_runtime::block_on(eostage_account_login_complete_code(
                window.clone(),
                arg_code,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "eostage_account_logout" => {
            match tauri::async_runtime::block_on(eostage_account_logout(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "eostage_account_sync_models" => {
            match tauri::async_runtime::block_on(eostage_account_sync_models(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "eostage_billing_config" => {
            match tauri::async_runtime::block_on(eostage_billing_config(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "eostage_billing_redeem" => {
            let arg_code: String = extract_cdp_arg(args, "code", "code")?;
            match tauri::async_runtime::block_on(eostage_billing_redeem(window.clone(), arg_code)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "eostage_billing_orders_list" => {
            match tauri::async_runtime::block_on(eostage_billing_orders_list(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "eostage_billing_order_create" => {
            let arg_plan_id: String = extract_cdp_arg(args, "plan_id", "planId")?;
            match tauri::async_runtime::block_on(eostage_billing_order_create(
                window.clone(),
                arg_plan_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "eostage_billing_order_check" => {
            let arg_order_no: String = extract_cdp_arg(args, "order_no", "orderNo")?;
            match tauri::async_runtime::block_on(eostage_billing_order_check(
                window.clone(),
                arg_order_no,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "eostage_billing_order_cancel" => {
            let arg_order_no: String = extract_cdp_arg(args, "order_no", "orderNo")?;
            match tauri::async_runtime::block_on(eostage_billing_order_cancel(
                window.clone(),
                arg_order_no,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "eostage_usage_list" => {
            let arg_limit: Option<u32> = extract_cdp_arg(args, "limit", "limit").unwrap_or(None);
            match tauri::async_runtime::block_on(eostage_usage_list(window.clone(), arg_limit)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "desktop_onboarding_state_get" => {
            match tauri::async_runtime::block_on(desktop_onboarding_state_get(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "desktop_onboarding_state_set" => {
            let arg_completed: bool = extract_cdp_arg(args, "completed", "completed")?;
            match tauri::async_runtime::block_on(desktop_onboarding_state_set(
                window.clone(),
                arg_completed,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "desktop_active_resource_get" => {
            match tauri::async_runtime::block_on(desktop_active_resource_get(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "desktop_active_resource_set" => {
            let arg_resource_id: String = extract_cdp_arg(args, "resource_id", "resourceId")?;
            match tauri::async_runtime::block_on(desktop_active_resource_set(
                window.clone(),
                arg_resource_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "desktop_last_download_dir_get" => {
            match tauri::async_runtime::block_on(desktop_last_download_dir_get(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "desktop_last_download_dir_set" => {
            let arg_path: String = extract_cdp_arg(args, "path", "path")?;
            match tauri::async_runtime::block_on(desktop_last_download_dir_set(
                window.clone(),
                arg_path,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "transfer_engine_get_prefs" => {
            match crate::transfer_engine_commands::transfer_engine_get_prefs(app.clone()) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::json!({"code": "TRANSFER_ENGINE_ERR", "message": err})),
            }
        }
        "transfer_engine_save_prefs" => {
            let arg_prefs: insar_download::TransferEnginePrefs =
                extract_cdp_arg(args, "prefs", "prefs")?;
            match crate::transfer_engine_commands::transfer_engine_save_prefs(
                app.clone(),
                arg_prefs,
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::json!({"code": "TRANSFER_ENGINE_ERR", "message": err})),
            }
        }
        "application_runtime_components_inspect" => {
            match tauri::async_runtime::block_on(application_runtime_components_inspect(
                window.clone(),
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_extension_registry_fetch" => {
            let arg_registry_url: Option<String> =
                extract_cdp_arg(args, "registry_url", "registryUrl")?;
            match tauri::async_runtime::block_on(application_extension_registry_fetch(
                window.clone(),
                arg_registry_url,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_runtime_component_install" => {
            let arg_request: crate::application::RuntimeComponentInstallRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_runtime_component_install(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_cancel_runtime_component_install" => {
            let arg_component_id: Option<String> =
                extract_cdp_arg(args, "component_id", "componentId")?;
            match tauri::async_runtime::block_on(application_cancel_runtime_component_install(
                window.clone(),
                arg_component_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_runtime_component_uninstall" => {
            let arg_component_id: String = extract_cdp_arg(args, "component_id", "componentId")?;
            match tauri::async_runtime::block_on(application_runtime_component_uninstall(
                window.clone(),
                arg_component_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_plugins_status" => {
            match tauri::async_runtime::block_on(application_plugins_status(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "plugin_list" => match tauri::async_runtime::block_on(plugin_list(window.clone())) {
            Ok(val) => serde_json::to_value(val)
                .map_err(|e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()})),
            Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
            )),
        },
        "application_plugin_install" => {
            let arg_request: crate::application::PluginInstallRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_plugin_install(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_plugin_set_enabled" => {
            let arg_plugin_id: String = extract_cdp_arg(args, "plugin_id", "pluginId")?;
            let arg_enabled: bool = extract_cdp_arg(args, "enabled", "enabled")?;
            match tauri::async_runtime::block_on(application_plugin_set_enabled(
                window.clone(),
                arg_plugin_id,
                arg_enabled,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_plugin_uninstall" => {
            let arg_plugin_id: String = extract_cdp_arg(args, "plugin_id", "pluginId")?;
            match tauri::async_runtime::block_on(application_plugin_uninstall(
                window.clone(),
                arg_plugin_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_custom_connector_save" => {
            let arg_connector: crate::application::CustomConnectorRecord =
                extract_cdp_arg(args, "connector", "connector")?;
            match tauri::async_runtime::block_on(application_custom_connector_save(
                window.clone(),
                arg_connector,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_custom_connector_delete" => {
            let arg_connector_id: String = extract_cdp_arg(args, "connector_id", "connectorId")?;
            match tauri::async_runtime::block_on(application_custom_connector_delete(
                window.clone(),
                arg_connector_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_custom_connector_probe_tools" => {
            let arg_connector_id: String = extract_cdp_arg(args, "connector_id", "connectorId")?;
            match tauri::async_runtime::block_on(application_custom_connector_probe_tools(
                window.clone(),
                arg_connector_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_mcp_list_resources" => {
            let arg_connector_id: String = extract_cdp_arg(args, "connector_id", "connectorId")?;
            match tauri::async_runtime::block_on(application_mcp_list_resources(
                window.clone(),
                arg_connector_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_mcp_read_ui_resource" => {
            let arg_connector_id: String = extract_cdp_arg(args, "connector_id", "connectorId")?;
            let arg_resource_uri: String = extract_cdp_arg(args, "resource_uri", "resourceUri")?;
            let arg_session_id: Option<String> = args
                .get("session_id")
                .or_else(|| args.get("sessionId"))
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            match tauri::async_runtime::block_on(application_mcp_read_ui_resource(
                window.clone(),
                arg_connector_id,
                arg_resource_uri,
                arg_session_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_mcp_app_call_tool" => {
            let arg_mount_token: String = extract_cdp_arg(args, "mount_token", "mountToken")?;
            let arg_connector_id: String = extract_cdp_arg(args, "connector_id", "connectorId")?;
            let arg_tool_name: String = extract_cdp_arg(args, "tool_name", "toolName")?;
            let arg_arguments: serde_json::Value = args
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}));
            let arg_session_id: Option<String> = args
                .get("session_id")
                .or_else(|| args.get("sessionId"))
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            match tauri::async_runtime::block_on(application_mcp_app_call_tool(
                window.clone(),
                arg_mount_token,
                arg_connector_id,
                arg_tool_name,
                arg_arguments,
                arg_session_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_mcp_app_approve_tool" => {
            let arg_approval_id: String = extract_cdp_arg(args, "approval_id", "approvalId")?;
            let arg_approved: bool = extract_cdp_arg(args, "approved", "approved")?;
            match tauri::async_runtime::block_on(application_mcp_app_approve_tool(
                window.clone(),
                arg_approval_id,
                arg_approved,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_custom_skill_save" => {
            let arg_skill: crate::application::CustomSkillRecord =
                extract_cdp_arg(args, "skill", "skill")?;
            match tauri::async_runtime::block_on(application_custom_skill_save(
                window.clone(),
                arg_skill,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_custom_skill_delete" => {
            let arg_skill_id: String = extract_cdp_arg(args, "skill_id", "skillId")?;
            match tauri::async_runtime::block_on(application_custom_skill_delete(
                window.clone(),
                arg_skill_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_install_custom_skill_from_url" => {
            let arg_url: String = extract_cdp_arg(args, "url", "url")?;
            let arg_fallback_name: Option<String> = args
                .get("fallback_name")
                .or_else(|| args.get("fallbackName"))
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            match tauri::async_runtime::block_on(application_install_custom_skill_from_url(
                window.clone(),
                arg_url,
                arg_fallback_name,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_install_custom_skill_from_folder" => {
            let arg_folder_path: String = extract_cdp_arg(args, "folder_path", "folderPath")?;
            match tauri::async_runtime::block_on(application_install_custom_skill_from_folder(
                window.clone(),
                arg_folder_path,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_usage_statistics" => {
            let arg_time_window: Option<String> =
                extract_cdp_arg(args, "time_window", "timeWindow")?;
            match tauri::async_runtime::block_on(application_usage_statistics(
                window.clone(),
                arg_time_window,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "get_cache_summary" => {
            match tauri::async_runtime::block_on(get_cache_summary(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "clear_disposable_caches" => {
            let arg_categories: Option<Vec<String>> =
                extract_cdp_arg(args, "categories", "categories").unwrap_or(None);
            match tauri::async_runtime::block_on(clear_disposable_caches(
                window.clone(),
                arg_categories,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_gis_raster_inspect" => {
            let arg_request: crate::geodata_tools::GisRasterInspectRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_gis_raster_inspect(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_inspect_local_gis_file" => {
            let arg_request: crate::local_gis_drop::InspectLocalGisFileRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_inspect_local_gis_file(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_gis_raster_probe_source" => {
            let arg_request: crate::geodata_tools::GisRasterProbeSourceRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_gis_raster_probe_source(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_gis_raster_pixel_probe" => {
            let arg_request: insar_gis::RasterPixelProbeRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_gis_raster_pixel_probe(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_gis_raster_process" => {
            let arg_request: insar_gis::RasterProcessRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_gis_raster_process(
                window.clone(),
                app.state::<ApplicationServiceState>(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_gis_vector_process" => {
            let arg_request: insar_gis::VectorProcessRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_gis_vector_process(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_external_gis_inspect" => {
            let arg_request: Option<crate::external_gis_bridge::ExternalGisInspectRequest> =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_external_gis_inspect(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_external_gis_save_prefs" => {
            let arg_prefs: crate::external_gis_bridge::ExternalGisPrefs =
                extract_cdp_arg(args, "prefs", "prefs")?;
            match tauri::async_runtime::block_on(application_external_gis_save_prefs(
                window.clone(),
                arg_prefs,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_external_gis_execute" => {
            let arg_request: crate::external_gis_bridge::ExternalGisExecuteRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_external_gis_execute(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_conda_install_geo_package" => {
            let arg_request: crate::external_gis_bridge::CondaGeoInstallRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_conda_install_geo_package(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_lbs_coord_transform" => {
            let arg_request: crate::geodata_tools::LbsCoordTransformRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_lbs_coord_transform(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_coordinate_convert" => {
            let arg_request: serde_json::Value = extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_coordinate_convert(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_mapgis_inspect" => {
            let arg_request: crate::geodata_tools::MapGisInspectRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_mapgis_inspect(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_mapgis_convert" => {
            let arg_request: crate::geodata_tools::MapGisConvertRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_mapgis_convert(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_open_geodata_query" => {
            let arg_request: crate::geodata_tools::OpenGeodataQueryRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_open_geodata_query(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_open_geodata_submit_download_batch" => {
            let arg_request: crate::geodata_tools::SubmitExternalDownloadBatchRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(application_open_geodata_submit_download_batch(
                window.clone(),
                arg_request,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "geodata_fetch_preview_data_url" => {
            let arg_url: String = extract_cdp_arg(args, "url", "url")?;
            match tauri::async_runtime::block_on(geodata_fetch_preview_data_url(
                window.clone(),
                arg_url,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "inspect_local_pmtiles" => {
            let arg_path: String = extract_cdp_arg(args, "path", "path")?;
            match tauri::async_runtime::block_on(inspect_local_pmtiles(window.clone(), arg_path)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "read_local_pmtiles_tile" => {
            let arg_archive_id: String = extract_cdp_arg(args, "archive_id", "archiveId")?;
            let arg_z: u8 = extract_cdp_arg(args, "z", "z")?;
            let arg_x: u32 = extract_cdp_arg(args, "x", "x")?;
            let arg_y: u32 = extract_cdp_arg(args, "y", "y")?;
            match tauri::async_runtime::block_on(read_local_pmtiles_tile(
                window.clone(),
                arg_archive_id,
                arg_z,
                arg_x,
                arg_y,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_experiment_project_get" => {
            match tauri::async_runtime::block_on(application_experiment_project_get(window.clone()))
            {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_experiment_project_add_task" => {
            let arg_task_id: String = extract_cdp_arg(args, "task_id", "taskId")?;
            match tauri::async_runtime::block_on(application_experiment_project_add_task(
                window.clone(),
                arg_task_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_experiment_project_remove_item" => {
            let arg_item_id: String = extract_cdp_arg(args, "item_id", "itemId")?;
            match tauri::async_runtime::block_on(application_experiment_project_remove_item(
                window.clone(),
                arg_item_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "application_experiment_project_export" => {
            let arg_export_dir: Option<String> = extract_cdp_arg(args, "export_dir", "exportDir")?;
            match tauri::async_runtime::block_on(application_experiment_project_export(
                window.clone(),
                arg_export_dir,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "hyp3_get_state" => match tauri::async_runtime::block_on(hyp3_get_state(window.clone())) {
            Ok(val) => serde_json::to_value(val)
                .map_err(|e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()})),
            Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
            )),
        },
        "hyp3_save_prefs" => {
            let arg_prefs: crate::hyp3::Hyp3Prefs = extract_cdp_arg(args, "prefs", "prefs")?;
            match tauri::async_runtime::block_on(hyp3_save_prefs(window.clone(), arg_prefs)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "hyp3_refresh_account_and_costs" => {
            let arg_dep: insar_provider::hyp3::Hyp3Deployment =
                extract_cdp_arg(args, "deployment", "deployment")?;
            match tauri::async_runtime::block_on(hyp3_refresh_account_and_costs(
                window.clone(),
                arg_dep,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "hyp3_validate_jobs" => {
            let arg_dep: insar_provider::hyp3::Hyp3Deployment =
                extract_cdp_arg(args, "deployment", "deployment")?;
            let arg_jobs: Vec<insar_provider::hyp3::Hyp3NewJobRequest> =
                extract_cdp_arg(args, "jobs", "jobs")?;
            match tauri::async_runtime::block_on(hyp3_validate_jobs(
                window.clone(),
                arg_dep,
                arg_jobs,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "hyp3_submit_jobs" => {
            let arg_dep: insar_provider::hyp3::Hyp3Deployment =
                extract_cdp_arg(args, "deployment", "deployment")?;
            let arg_jobs: Vec<insar_provider::hyp3::Hyp3NewJobRequest> =
                extract_cdp_arg(args, "jobs", "jobs")?;
            match tauri::async_runtime::block_on(hyp3_submit_jobs(
                window.clone(),
                arg_dep,
                arg_jobs,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "hyp3_sync_jobs" => {
            let arg_dep: insar_provider::hyp3::Hyp3Deployment =
                extract_cdp_arg(args, "deployment", "deployment")?;
            let arg_name: Option<String> = extract_cdp_arg(args, "name_filter", "nameFilter")?;
            match tauri::async_runtime::block_on(hyp3_sync_jobs(window.clone(), arg_dep, arg_name))
            {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "hyp3_download_file" => {
            let arg_dep: insar_provider::hyp3::Hyp3Deployment =
                extract_cdp_arg(args, "deployment", "deployment")?;
            let arg_job_id: String = extract_cdp_arg(args, "job_id", "jobId")?;
            let arg_filename: String = extract_cdp_arg(args, "filename", "filename")?;
            let arg_dir: Option<String> =
                extract_cdp_arg(args, "output_dir_override", "outputDirOverride")?;
            match tauri::async_runtime::block_on(hyp3_download_file(
                window.clone(),
                arg_dep,
                arg_job_id,
                arg_filename,
                arg_dir,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "hyp3_cancel_download" => {
            let arg_dep: insar_provider::hyp3::Hyp3Deployment =
                extract_cdp_arg(args, "deployment", "deployment")?;
            let arg_job_id: String = extract_cdp_arg(args, "job_id", "jobId")?;
            let arg_filename: String = extract_cdp_arg(args, "filename", "filename")?;
            match tauri::async_runtime::block_on(hyp3_cancel_download(
                window.clone(),
                arg_dep,
                arg_job_id,
                arg_filename,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "hyp3_open_output_dir" => {
            let arg_req: crate::hyp3::Hyp3OpenDirRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(hyp3_open_output_dir(window.clone(), arg_req)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "hyp3_resolve_baselines" => {
            let arg_ids: Vec<String> = extract_cdp_arg(args, "granule_ids", "granuleIds")?;
            let arg_ref: Option<String> =
                extract_cdp_arg(args, "reference_granule_id", "referenceGranuleId")?;
            match tauri::async_runtime::block_on(hyp3_resolve_baselines(
                window.clone(),
                arg_ids,
                arg_ref,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "hyp3_inspect_local_product" => {
            let arg_dep: insar_provider::hyp3::Hyp3Deployment =
                extract_cdp_arg(args, "deployment", "deployment")?;
            let arg_job_id: String = extract_cdp_arg(args, "job_id", "jobId")?;
            let arg_filename: String = extract_cdp_arg(args, "filename", "filename")?;
            match tauri::async_runtime::block_on(hyp3_inspect_local_product(
                window.clone(),
                arg_dep,
                arg_job_id,
                arg_filename,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "hyp3_prepare_mintpy_workspace" => {
            let arg_req: crate::hyp3::Hyp3PrepareMintpyWorkspaceRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(hyp3_prepare_mintpy_workspace(
                window.clone(),
                arg_req,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "shell_diagnostics_get_state" => {
            match tauri::async_runtime::block_on(shell_diagnostics_get_state(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "shell_diagnostics_set_enabled" => {
            let arg_enabled: bool = extract_cdp_arg(args, "enabled", "enabled")?;
            match tauri::async_runtime::block_on(shell_diagnostics_set_enabled(
                window.clone(),
                arg_enabled,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "shell_diagnostics_record" => {
            let arg_input: crate::diagnostics::DiagnosticsRecordInput =
                extract_cdp_arg(args, "input", "input")?;
            match tauri::async_runtime::block_on(shell_diagnostics_record(
                window.clone(),
                arg_input,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "shell_diagnostics_list" => {
            match tauri::async_runtime::block_on(shell_diagnostics_list(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "shell_diagnostics_clear" => {
            match tauri::async_runtime::block_on(shell_diagnostics_clear(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "shell_diagnostics_upload" => {
            match tauri::async_runtime::block_on(shell_diagnostics_upload(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "shell_get_control_plane_status" => {
            match tauri::async_runtime::block_on(shell_get_control_plane_status(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "shell_refresh_control_plane" => {
            match tauri::async_runtime::block_on(shell_refresh_control_plane(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "shell_check_app_update" => {
            match tauri::async_runtime::block_on(shell_check_app_update(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "shell_cancel_app_update_download" => {
            let parsed_req: Option<crate::app_update::AppUpdateCancelRequest> = args
                .get("request")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|e| serde_json::json!({"code": "BAD_ARGS", "message": e.to_string()}))?;
            match tauri::async_runtime::block_on(shell_cancel_app_update_download(
                window.clone(),
                parsed_req,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "shell_download_and_apply_app_update" => {
            let parsed_req: crate::app_update::AppUpdateInstallRequest = serde_json::from_value(
                args.get("request").cloned().unwrap_or_else(|| args.clone()),
            )
            .map_err(|e| serde_json::json!({"code": "BAD_ARGS", "message": e.to_string()}))?;
            match tauri::async_runtime::block_on(shell_download_and_apply_app_update(
                window.clone(),
                parsed_req,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_mintpy_list_operators" => {
            match tauri::async_runtime::block_on(insar_mintpy_list_operators(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_mintpy_probe" => {
            let arg_req: crate::insar_mintpy::InsarProbeRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_mintpy_probe(window.clone(), arg_req)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_mintpy_clip_align" => {
            let arg_req: crate::insar_mintpy::InsarClipAlignRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_mintpy_clip_align(window.clone(), arg_req)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_mintpy_run_pipeline" => {
            let arg_req: crate::insar_mintpy::InsarPipelineRunRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_mintpy_run_pipeline(window.clone(), arg_req))
            {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_mintpy_get_run_status" => {
            let arg_ws: String = extract_cdp_arg(args, "workspace_dir", "workspaceDir")?;
            match tauri::async_runtime::block_on(insar_mintpy_get_run_status(
                window.clone(),
                arg_ws,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_mintpy_cancel_run" => {
            let arg_ws: String = extract_cdp_arg(args, "workspace_dir", "workspaceDir")?;
            match tauri::async_runtime::block_on(insar_mintpy_cancel_run(window.clone(), arg_ws)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_mintpy_apply_corrections" => {
            let arg_req: crate::insar_mintpy::InsarApplyCorrectionsRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_mintpy_apply_corrections(
                window.clone(),
                arg_req,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_mintpy_query_result" => {
            let arg_req: crate::insar_mintpy::InsarQueryResultRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_mintpy_query_result(window.clone(), arg_req))
            {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_mintpy_query_pixel" => {
            let arg_req: crate::insar_mintpy::InsarQueryPixelRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_mintpy_query_pixel(window.clone(), arg_req))
            {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_mintpy_export" => {
            let arg_req: crate::insar_mintpy::InsarExportRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_mintpy_export(window.clone(), arg_req)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_burst_safe_probe" => {
            let arg_req: crate::insar_burst_safe::BurstSafeProbeRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_burst_safe_probe(window.clone(), arg_req)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_burst_safe_export" => {
            let arg_req: crate::insar_burst_safe::BurstSafeExportRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_burst_safe_export(window.clone(), arg_req)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_burst_safe_validate" => {
            let arg_req: crate::insar_burst_safe::SafePreflightRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_burst_safe_validate(window.clone(), arg_req))
            {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_burst_safe_cancel" => {
            let arg_run_key: String = extract_cdp_arg(args, "run_key", "runKey")?;
            match tauri::async_runtime::block_on(insar_burst_safe_cancel(
                window.clone(),
                arg_run_key,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_check_transit_weather" => {
            let arg_req: crate::insar_mintpy::InsarTransitWeatherRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_check_transit_weather(
                window.clone(),
                arg_req,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "ifg_manifest_list" => {
            match tauri::async_runtime::block_on(ifg_manifest_list(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "ifg_manifest_import_local_dir" => {
            let arg_req: crate::ifg_manifest::IfgImportLocalDirRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(ifg_manifest_import_local_dir(
                window.clone(),
                arg_req,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "ifg_manifest_verify_stack" => {
            let arg_req: crate::ifg_manifest::IfgVerifyStackRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(ifg_manifest_verify_stack(window.clone(), arg_req))
            {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "ifg_manifest_remove_stack" => {
            let arg_stack_id: String = extract_cdp_arg(args, "stack_id", "stackId")?;
            match tauri::async_runtime::block_on(ifg_manifest_remove_stack(
                window.clone(),
                arg_stack_id,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "ifg_manifest_prepare_workspace" => {
            let arg_req: crate::ifg_manifest::IfgPrepareWorkspaceRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(ifg_manifest_prepare_workspace(
                window.clone(),
                arg_req,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "ifg_manifest_open_dir" => {
            let arg_req: crate::ifg_manifest::IfgOpenDirRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(ifg_manifest_open_dir(window.clone(), arg_req)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_project_list" => {
            match tauri::async_runtime::block_on(insar_project_list(window.clone())) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_project_create" => {
            let arg_req: crate::insar_project::InsarProjectCreateRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_project_create(window.clone(), arg_req)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_project_open" => {
            let arg_req: crate::insar_project::InsarProjectOpenRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_project_open(window.clone(), arg_req)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_project_inspect" => {
            let arg_req: crate::insar_project::InsarProjectInspectRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_project_inspect(window.clone(), arg_req)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_project_update_recipe" => {
            let arg_req: crate::insar_project::InsarProjectUpdateRecipeRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_project_update_recipe(
                window.clone(),
                arg_req,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_project_record_run" => {
            let arg_req: crate::insar_project::InsarProjectRecordRunRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_project_record_run(window.clone(), arg_req))
            {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_project_open_dir" => {
            let arg_req: crate::insar_project::InsarProjectOpenDirRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_project_open_dir(window.clone(), arg_req)) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_preflight_local_burst_ifg" => {
            let arg_req: crate::insar_burst_l2_cmd::LocalBurstIfgRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_preflight_local_burst_ifg(
                window.clone(),
                arg_req,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_run_local_burst_ifg" => {
            let arg_req: crate::insar_burst_l2_cmd::LocalBurstIfgRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_run_local_burst_ifg(window.clone(), arg_req))
            {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_preflight_local_sbas_stack" => {
            let arg_req: crate::insar_burst_l2_cmd::LocalSbasStackIpcRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_preflight_local_sbas_stack(
                window.clone(),
                arg_req,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_run_local_sbas_stack" => {
            let arg_req: crate::insar_burst_l2_cmd::LocalSbasStackIpcRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_run_local_sbas_stack(
                window.clone(),
                arg_req,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_cancel_local_sbas_stack" => {
            let arg_req: crate::insar_burst_l2_cmd::LocalSbasCancelRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(insar_cancel_local_sbas_stack(
                window.clone(),
                arg_req,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_ts_query_point" => {
            let arg_req: crate::insar_ts_commands::InsarTsQueryPointIpcRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(crate::insar_ts_commands::insar_ts_query_point(
                window.clone(),
                arg_req,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_ts_query_profile" => {
            let arg_req: crate::insar_ts_commands::InsarTsQueryProfileIpcRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(crate::insar_ts_commands::insar_ts_query_profile(
                window.clone(),
                arg_req,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_ts_workspace_summary" => {
            let arg_req: crate::insar_ts_commands::InsarTsWorkspaceSummaryIpcRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(
                crate::insar_ts_commands::insar_ts_workspace_summary(window.clone(), arg_req),
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_ts_audit_invariants" => {
            let arg_req: crate::insar_ts_commands::InsarTsAuditInvariantsIpcRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(
                crate::insar_ts_commands::insar_ts_audit_invariants(window.clone(), arg_req),
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_ts_list_cf_grids" => {
            let arg_req: crate::insar_ts_commands::InsarTsListCfGridsIpcRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(crate::insar_ts_commands::insar_ts_list_cf_grids(
                window.clone(),
                arg_req,
            )) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        "insar_ts_render_cf_grid_overlay" => {
            let arg_req: crate::insar_ts_commands::InsarTsRenderCfGridOverlayIpcRequest =
                extract_cdp_arg(args, "request", "request")?;
            match tauri::async_runtime::block_on(
                crate::insar_ts_commands::insar_ts_render_cf_grid_overlay(window.clone(), arg_req),
            ) {
                Ok(val) => serde_json::to_value(val).map_err(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                ),
                Err(err) => Err(serde_json::to_value(err).unwrap_or_else(
                    |e| serde_json::json!({"code": "SERDE_ERR", "message": e.to_string()}),
                )),
            }
        }
        other => Err(
            serde_json::json!({"code": "UNKNOWN_CMD", "message": format!("unknown command: {other}")}),
        ),
    }
}
// --- END AUTO-GENERATED MACOS CDP DISPATCH ---

#[cfg(test)]
mod commands_error_mapping_tests {
    use super::application_error;
    use insar_application_service::ApplicationServiceError;

    #[test]
    fn application_error_maps_dem_native_gis_capability_unavailable_truthfully() {
        let shell = application_error(ApplicationServiceError::CapabilityUnavailable {
            capability: "formal_dem_download",
        });
        assert_eq!(shell.code, "V3_STORE_READINESS_UNSUPPORTED");
        assert_eq!(
            shell.message_key,
            "application_service.dem_native_gis_unavailable"
        );
        assert_eq!(shell.context.as_deref(), Some("formal_dem_download"));
    }

    #[test]
    fn application_error_maps_dem_credential_unavailable_without_blaming_gdal() {
        let shell = application_error(ApplicationServiceError::CapabilityUnavailable {
            capability: "formal_dem_credential",
        });
        assert_eq!(shell.code, "V3_STORE_READINESS_UNSUPPORTED");
        assert_eq!(
            shell.message_key,
            "application_service.dem_credential_unavailable"
        );
        assert_eq!(shell.context.as_deref(), Some("formal_dem_credential"));
    }
}

#[tauri::command]
pub async fn application_scan_local_directory(
    window: tauri::WebviewWindow,
    request: serde_json::Value,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let request: insar_agent::local_files::ScanDirectoryInput = serde_json::from_value(request)
            .map_err(|_| ShellError::application_service("V3_SCAN_DIRECTORY_INVALID_REQUEST"))?;
        insar_agent::local_files::scan_local_directory(&request)
            .map(|summary| serde_json::to_value(&summary).unwrap_or(serde_json::Value::Null))
            .map_err(|error| {
                ShellError::application_service_with_context(
                    "V3_SCAN_DIRECTORY_FAILED",
                    error.to_string(),
                )
            })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Legacy command implementation retained for catalog target introspection.
/// It is deliberately NOT registered in `lib.rs`: filesystem exports may only
/// execute through the Agent's approved-plan/session boundary.
#[allow(dead_code)]
#[tauri::command]
pub async fn application_export_local_table(
    window: tauri::WebviewWindow,
    request: serde_json::Value,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let request: insar_agent::local_files::ExportTableInput =
            serde_json::from_value(request)
                .map_err(|_| ShellError::application_service("V3_EXPORT_TABLE_INVALID_REQUEST"))?;
        let app = window.app_handle().clone();
        let default_root = crate::agent::default_agent_export_root(
            &app.state::<crate::application::ApplicationServiceState>(),
        );
        insar_agent::local_files::export_local_table(&request, default_root.as_deref())
            .map(|(_, exported)| serde_json::to_value(&exported).unwrap_or(serde_json::Value::Null))
            .map_err(|error| {
                ShellError::application_service_with_context(
                    "V3_EXPORT_TABLE_FAILED",
                    error.to_string(),
                )
            })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Not registered directly; see `application_export_local_table`.
#[allow(dead_code)]
#[tauri::command]
pub async fn application_write_local_document(
    window: tauri::WebviewWindow,
    request: serde_json::Value,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let request: insar_agent::local_files::WriteDocumentInput = serde_json::from_value(request)
            .map_err(|_| ShellError::application_service("V3_WRITE_DOCUMENT_INVALID_REQUEST"))?;
        let app = window.app_handle().clone();
        let default_root = crate::agent::default_agent_export_root(
            &app.state::<crate::application::ApplicationServiceState>(),
        );
        insar_agent::local_files::write_local_document(&request, default_root.as_deref())
            .map(|(_, exported)| serde_json::to_value(&exported).unwrap_or(serde_json::Value::Null))
            .map_err(|error| {
                ShellError::application_service_with_context(
                    "V3_WRITE_DOCUMENT_FAILED",
                    error.to_string(),
                )
            })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Not registered directly; see `application_export_local_table`.
#[allow(dead_code)]
#[tauri::command]
pub async fn application_export_spatial_vector(
    window: tauri::WebviewWindow,
    request: serde_json::Value,
) -> Result<serde_json::Value, ShellError> {
    use insar_agent::host::UnifiedApplication as _;

    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let request: insar_agent::local_files::ExportVectorInput = serde_json::from_value(request)
            .map_err(|_| ShellError::application_service("V3_EXPORT_VECTOR_INVALID_REQUEST"))?;
        insar_agent::local_files::validate_vector_export_source_exclusivity(&request).map_err(
            |error| {
                ShellError::application_service_with_context(
                    "V3_EXPORT_VECTOR_FAILED",
                    error.to_string(),
                )
            },
        )?;
        let app = window.app_handle().clone();
        let default_root = crate::agent::default_agent_export_root(
            &app.state::<crate::application::ApplicationServiceState>(),
        );
        let result = if request.use_working_aoi == Some(true) {
            let working_aoi = app
                .state::<crate::agent::AgentHostState>()
                .application()
                .application_working_aoi()
                .map_err(|_| ShellError::application_service("V3_EXPORT_VECTOR_FAILED"))?;
            insar_agent::local_files::export_spatial_vector_with_working_aoi(
                &request,
                &working_aoi,
                default_root.as_deref(),
            )
        } else {
            insar_agent::local_files::export_spatial_vector(&request, default_root.as_deref())
        };
        result
            .map(|(primary_path, exported)| {
                app.state::<crate::agent::AgentHostState>()
                    .record_exported_file(primary_path);
                serde_json::to_value(&exported).unwrap_or(serde_json::Value::Null)
            })
            .map_err(|error| {
                ShellError::application_service_with_context(
                    "V3_EXPORT_VECTOR_FAILED",
                    error.to_string(),
                )
            })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// User-initiated one-click vector export from the Layer Stack UI (AOI or
/// loaded local vector overlays) into the authorized export directory.
#[tauri::command]
pub async fn application_export_workbench_vector(
    window: tauri::WebviewWindow,
    request: serde_json::Value,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let request: insar_agent::local_files::ExportVectorInput = serde_json::from_value(request)
            .map_err(|_| ShellError::application_service("V3_EXPORT_VECTOR_INVALID_REQUEST"))?;
        if request.use_working_aoi == Some(true) {
            return Err(ShellError::application_service_with_context(
                "V3_EXPORT_VECTOR_FAILED",
                "use_working_aoi: workbench export requires explicit features for the active workspace"
                    .to_string(),
            ));
        }
        if request
            .batch_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
        {
            return Err(ShellError::application_service_with_context(
                "V3_EXPORT_VECTOR_FAILED",
                "batch_id: workbench export requires explicit features for the active workspace"
                    .to_string(),
            ));
        }
        insar_agent::local_files::validate_vector_export_source_exclusivity(&request).map_err(
            |error| {
                ShellError::application_service_with_context(
                    "V3_EXPORT_VECTOR_FAILED",
                    error.to_string(),
                )
            },
        )?;
        let app = window.app_handle().clone();
        let default_root = crate::agent::default_agent_export_root(
            &app.state::<crate::application::ApplicationServiceState>(),
        );
        let resolved_dir = crate::local_file_actions::resolve_workbench_export_directory(
            request.output_dir.as_deref(),
            default_root.as_deref(),
        )
        .map_err(|code| ShellError::application_service_with_context("V3_EXPORT_VECTOR_FAILED", code))?;
        let confined_request = insar_agent::local_files::ExportVectorInput {
            filename: request.filename,
            format: request.format,
            features: request.features,
            output_dir: Some(resolved_dir.to_string_lossy().to_string()),
            batch_id: None,
            selected_only: request.selected_only,
            use_working_aoi: None,
        };
        let (primary_path, exported) = insar_agent::local_files::export_spatial_vector(
            &confined_request,
            default_root.as_deref(),
        )
        .map_err(|error| {
            ShellError::application_service_with_context(
                "V3_EXPORT_VECTOR_FAILED",
                error.to_string(),
            )
        })?;
        app.state::<crate::agent::AgentHostState>()
            .record_exported_file(primary_path);
        Ok(serde_json::json!({
            "ok": true,
            "path": exported.path,
            "filename": exported.filename,
            "format": exported.format,
            "feature_count": exported.feature_count,
            "size_bytes": exported.size_bytes,
            "renamed_from_existing": exported.renamed_from_existing,
            "companion_files": exported.companion_files,
        }))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn application_read_local_file_preview(
    window: tauri::WebviewWindow,
    path: String,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let default_root = crate::agent::default_agent_export_root(
        &app.state::<crate::application::ApplicationServiceState>(),
    );
    let approved_exports = app.state::<crate::agent::AgentHostState>().exported_files();
    let resolved = crate::local_file_actions::validate_local_file_action_target(
        &path,
        true,
        default_root.as_deref(),
        &approved_exports,
    )
    .map_err(|e| ShellError::application_service_with_context("V3_LOCAL_FILE_ERROR", e))?;
    let path_for_ack = resolved.clone();
    let preview = tauri::async_runtime::spawn_blocking(move || {
        crate::local_file_actions::read_local_file_preview(&resolved).map_err(|error| {
            ShellError::application_service_with_context("V3_LOCAL_FILE_PREVIEW_FAILED", error)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;
    Ok(serde_json::json!({
        "ok": true,
        "path": path_for_ack.to_string_lossy().to_string(),
        "content": preview.content,
        "truncated": preview.truncated,
        "size_bytes": preview.size_bytes,
    }))
}

#[tauri::command]
pub async fn application_open_local_file(
    window: tauri::WebviewWindow,
    path: String,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let default_root = crate::agent::default_agent_export_root(
        &app.state::<crate::application::ApplicationServiceState>(),
    );
    let approved_exports = app.state::<crate::agent::AgentHostState>().exported_files();
    let resolved = crate::local_file_actions::validate_local_file_action_target(
        &path,
        true,
        default_root.as_deref(),
        &approved_exports,
    )
    .map_err(|e| ShellError::application_service_with_context("V3_LOCAL_FILE_ERROR", e))?;
    let path_for_ack = resolved.clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::local_file_actions::open_local_file(&resolved).map_err(|error| {
            ShellError::application_service_with_context("V3_OPEN_LOCAL_FILE_FAILED", error)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;
    Ok(serde_json::json!({"ok": true, "path": path_for_ack.to_string_lossy().to_string()}))
}

#[tauri::command]
pub async fn application_reveal_local_file(
    window: tauri::WebviewWindow,
    path: String,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let default_root = crate::agent::default_agent_export_root(
        &app.state::<crate::application::ApplicationServiceState>(),
    );
    let approved_exports = app.state::<crate::agent::AgentHostState>().exported_files();
    let resolved = crate::local_file_actions::validate_local_file_action_target(
        &path,
        false,
        default_root.as_deref(),
        &approved_exports,
    )
    .map_err(|e| ShellError::application_service_with_context("V3_LOCAL_FILE_ERROR", e))?;
    let path_for_ack = resolved.clone();
    let directory = resolved
        .parent()
        .map(|dir| dir.to_string_lossy().to_string());
    tauri::async_runtime::spawn_blocking(move || {
        crate::local_file_actions::reveal_local_file(&resolved).map_err(|error| {
            ShellError::application_service_with_context("V3_REVEAL_LOCAL_FILE_FAILED", error)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;
    Ok(serde_json::json!({
        "ok": true,
        "path": path_for_ack.to_string_lossy().to_string(),
        "directory": directory.unwrap_or_default(),
    }))
}

/// Reveal a host-verified output directory in the operating system file manager.
///
/// Unlike `application_reveal_local_file` this opens a directory, so the target is
/// validated against the output directories this host recorded after a verified
/// local write plus the configured export roots; the renderer cannot name an
/// arbitrary folder.
#[tauri::command]
pub async fn application_reveal_local_directory(
    window: tauri::WebviewWindow,
    path: String,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let default_root = crate::agent::default_agent_export_root(
        &app.state::<crate::application::ApplicationServiceState>(),
    );
    let approved_directories = app
        .try_state::<crate::local_file_actions::VerifiedLocalOutputDirectories>()
        .map(|state| state.snapshot())
        .unwrap_or_default();
    let resolved = crate::local_file_actions::validate_local_directory_action_target(
        &path,
        default_root.as_deref(),
        &approved_directories,
    )
    .map_err(|e| ShellError::application_service_with_context("V3_LOCAL_FILE_ERROR", e))?;
    let path_for_ack = resolved.clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::local_file_actions::reveal_local_directory(&resolved).map_err(|error| {
            ShellError::application_service_with_context("V3_REVEAL_LOCAL_FILE_FAILED", error)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;
    Ok(serde_json::json!({
        "ok": true,
        "path": path_for_ack.to_string_lossy().to_string(),
    }))
}

#[tauri::command]
pub async fn application_stat_local_files(
    window: tauri::WebviewWindow,
    paths: Vec<String>,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    if paths.len() > crate::local_file_actions::MAX_LOCAL_FILE_BATCH {
        return Err(ShellError::application_service_with_context(
            "V3_LOCAL_FILE_ERROR",
            "V3_LOCAL_FILE_BATCH_TOO_LARGE".to_string(),
        ));
    }
    let app = window.app_handle().clone();
    let default_root = crate::agent::default_agent_export_root(
        &app.state::<crate::application::ApplicationServiceState>(),
    );
    let approved_exports = app.state::<crate::agent::AgentHostState>().exported_files();
    let items = tauri::async_runtime::spawn_blocking(move || {
        let mut out = Vec::with_capacity(paths.len());
        for raw in paths {
            match crate::local_file_actions::validate_local_file_action_target(
                &raw,
                false,
                default_root.as_deref(),
                &approved_exports,
            ) {
                Ok(resolved) => out.push(crate::file_actions::stat_single_file(&raw, &resolved)),
                Err(_) => out.push(crate::file_actions::stat_missing_file_hint(&raw)),
            }
        }
        out
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?;
    Ok(serde_json::json!({
        "ok": true,
        "items": items,
    }))
}

#[tauri::command]
pub async fn application_generate_file_thumbnail(
    window: tauri::WebviewWindow,
    path: String,
    max_edge_px: Option<u32>,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let default_root = crate::agent::default_agent_export_root(
        &app.state::<crate::application::ApplicationServiceState>(),
    );
    let approved_exports = app.state::<crate::agent::AgentHostState>().exported_files();
    let resolved = crate::local_file_actions::validate_local_file_action_target(
        &path,
        false,
        default_root.as_deref(),
        &approved_exports,
    )
    .map_err(|e| ShellError::application_service_with_context("V3_LOCAL_FILE_ERROR", e))?;
    let resp = tauri::async_runtime::spawn_blocking(move || {
        let cache = app.try_state::<crate::file_actions::FileThumbnailCache>();
        crate::file_actions::generate_file_thumbnail(&resolved, max_edge_px, cache.as_deref())
            .map_err(|e| {
                ShellError::application_service_with_context("V3_LOCAL_FILE_THUMBNAIL_FAILED", e)
            })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;
    serde_json::to_value(resp).map_err(|e| {
        ShellError::application_service_with_context("V3_SERIALIZATION_ERROR", e.to_string())
    })
}

#[tauri::command]
pub async fn application_preview_file_artifact(
    window: tauri::WebviewWindow,
    path: String,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let default_root = crate::agent::default_agent_export_root(
        &app.state::<crate::application::ApplicationServiceState>(),
    );
    let approved_exports = app.state::<crate::agent::AgentHostState>().exported_files();
    let resolved = crate::local_file_actions::validate_local_file_action_target(
        &path,
        false,
        default_root.as_deref(),
        &approved_exports,
    )
    .map_err(|e| ShellError::application_service_with_context("V3_LOCAL_FILE_ERROR", e))?;
    let payload = tauri::async_runtime::spawn_blocking(move || {
        crate::file_actions::preview_file_artifact(&resolved).map_err(|e| {
            ShellError::application_service_with_context("V3_LOCAL_FILE_PREVIEW_FAILED", e)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;
    let mut value = serde_json::to_value(payload).map_err(|e| {
        ShellError::application_service_with_context("V3_SERIALIZATION_ERROR", e.to_string())
    })?;
    if let Some(obj) = value.as_object_mut() {
        obj.insert("ok".to_string(), serde_json::Value::Bool(true));
    }
    Ok(value)
}

#[tauri::command]
pub async fn application_open_local_file_with(
    window: tauri::WebviewWindow,
    path: String,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let default_root = crate::agent::default_agent_export_root(
        &app.state::<crate::application::ApplicationServiceState>(),
    );
    let approved_exports = app.state::<crate::agent::AgentHostState>().exported_files();
    let resolved = crate::local_file_actions::validate_local_file_action_target(
        &path,
        true,
        default_root.as_deref(),
        &approved_exports,
    )
    .map_err(|e| ShellError::application_service_with_context("V3_LOCAL_FILE_ERROR", e))?;
    let path_for_ack = resolved.clone();
    #[cfg(target_os = "windows")]
    let parent_hwnd = window.hwnd().ok().map(|h| h.0 as isize);
    #[cfg(not(target_os = "windows"))]
    let parent_hwnd: Option<isize> = None;
    tauri::async_runtime::spawn_blocking(move || {
        crate::file_actions::open_local_file_with(&app, &resolved, parent_hwnd).map_err(|error| {
            ShellError::application_service_with_context("V3_OPEN_LOCAL_FILE_WITH_FAILED", error)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;
    Ok(serde_json::json!({
        "ok": true,
        "path": path_for_ack.to_string_lossy().to_string(),
    }))
}

#[tauri::command]
pub async fn application_save_local_file_as(
    window: tauri::WebviewWindow,
    path: String,
) -> Result<serde_json::Value, ShellError> {
    use tauri_plugin_dialog::DialogExt as _;

    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let default_root = crate::agent::default_agent_export_root(
        &app.state::<crate::application::ApplicationServiceState>(),
    );
    let approved_exports = app.state::<crate::agent::AgentHostState>().exported_files();
    let resolved = crate::local_file_actions::validate_local_file_action_target(
        &path,
        false,
        default_root.as_deref(),
        &approved_exports,
    )
    .map_err(|e| ShellError::application_service_with_context("V3_LOCAL_FILE_ERROR", e))?;
    let file_name = resolved
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "artifact".to_string());
    let app_for_dialog = app.clone();
    let window_for_dialog = window.clone();
    let chosen = tauri::async_runtime::spawn_blocking(move || {
        app_for_dialog
            .dialog()
            .file()
            .set_parent(&window_for_dialog)
            .set_file_name(&file_name)
            .blocking_save_file()
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?;
    let Some(destination_fp) = chosen else {
        return Ok(serde_json::json!({
            "ok": true,
            "cancelled": true,
        }));
    };
    let destination = destination_fp.into_path().map_err(|e| {
        ShellError::application_service_with_context(
            "V3_SAVE_AS_INVALID_DESTINATION",
            e.to_string(),
        )
    })?;
    let source_for_ack = resolved.clone();
    let dest_for_ack = destination.clone();
    let bytes_written = tauri::async_runtime::spawn_blocking(move || {
        crate::file_actions::atomic_copy_file(&resolved, &destination).map_err(|error| {
            ShellError::application_service_with_context("V3_SAVE_AS_FAILED", error)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;
    Ok(serde_json::json!({
        "ok": true,
        "cancelled": false,
        "source_path": source_for_ack.to_string_lossy().to_string(),
        "destination_path": dest_for_ack.to_string_lossy().to_string(),
        "bytes_written": bytes_written,
    }))
}

#[tauri::command]
pub async fn application_copy_local_file_path(
    window: tauri::WebviewWindow,
    path: String,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let default_root = crate::agent::default_agent_export_root(
        &app.state::<crate::application::ApplicationServiceState>(),
    );
    let approved_exports = app.state::<crate::agent::AgentHostState>().exported_files();
    let resolved = crate::local_file_actions::validate_local_file_action_target(
        &path,
        false,
        default_root.as_deref(),
        &approved_exports,
    )
    .map_err(|e| ShellError::application_service_with_context("V3_LOCAL_FILE_ERROR", e))?;
    let path_for_ack = resolved.clone();
    #[cfg(target_os = "windows")]
    let parent_hwnd = window.hwnd().ok().map(|h| h.0 as isize);
    #[cfg(not(target_os = "windows"))]
    let parent_hwnd: Option<isize> = None;
    tauri::async_runtime::spawn_blocking(move || {
        crate::file_actions::copy_local_file_path(&app, &resolved, parent_hwnd).map_err(|error| {
            ShellError::application_service_with_context("V3_CLIPBOARD_FAILED", error)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;
    Ok(serde_json::json!({
        "ok": true,
        "path": path_for_ack.to_string_lossy().to_string(),
    }))
}

#[tauri::command]
pub async fn application_copy_local_files_to_clipboard(
    window: tauri::WebviewWindow,
    paths: Vec<String>,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let default_root = crate::agent::default_agent_export_root(
        &app.state::<crate::application::ApplicationServiceState>(),
    );
    let approved_exports = app.state::<crate::agent::AgentHostState>().exported_files();
    let resolved_batch = crate::local_file_actions::validate_local_file_batch(
        &paths,
        false,
        default_root.as_deref(),
        &approved_exports,
    )
    .map_err(|e| ShellError::application_service_with_context("V3_LOCAL_FILE_ERROR", e))?;
    let count = resolved_batch.len();
    let ack_paths: Vec<String> = resolved_batch
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();
    #[cfg(target_os = "windows")]
    let parent_hwnd = window.hwnd().ok().map(|h| h.0 as isize);
    #[cfg(not(target_os = "windows"))]
    let parent_hwnd: Option<isize> = None;
    tauri::async_runtime::spawn_blocking(move || {
        crate::file_actions::copy_local_files_to_clipboard(&app, &resolved_batch, parent_hwnd)
            .map_err(|error| {
                ShellError::application_service_with_context("V3_CLIPBOARD_FAILED", error)
            })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;
    Ok(serde_json::json!({
        "ok": true,
        "count": count,
        "paths": ack_paths,
    }))
}

#[tauri::command]
pub async fn application_open_local_dir_in_terminal(
    window: tauri::WebviewWindow,
    path: String,
) -> Result<serde_json::Value, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let default_root = crate::agent::default_agent_export_root(
        &app.state::<crate::application::ApplicationServiceState>(),
    );
    let approved_exports = app.state::<crate::agent::AgentHostState>().exported_files();
    let approved_directories = app
        .try_state::<crate::local_file_actions::VerifiedLocalOutputDirectories>()
        .map(|state| state.snapshot())
        .unwrap_or_default();
    let dir = crate::local_file_actions::resolve_parent_directory(
        &path,
        default_root.as_deref(),
        &approved_exports,
        &approved_directories,
    )
    .map_err(|e| ShellError::application_service_with_context("V3_LOCAL_FILE_ERROR", e))?;
    let dir_for_ack = dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::file_actions::open_local_dir_in_terminal(&dir).map_err(|error| {
            ShellError::application_service_with_context("V3_OPEN_TERMINAL_FAILED", error)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;
    Ok(serde_json::json!({
        "ok": true,
        "directory": dir_for_ack.to_string_lossy().to_string(),
    }))
}

#[cfg(test)]
mod perf_w1a_credential_cache_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn credential_status_parallel_runs_6_lookups_concurrently() {
        let start = Instant::now();
        let status = load_credential_status_parallel(
            || {
                std::thread::sleep(Duration::from_millis(40));
                "token".to_owned()
            },
            || {
                std::thread::sleep(Duration::from_millis(40));
                "login:cdse".to_owned()
            },
            || {
                std::thread::sleep(Duration::from_millis(40));
                "login:usgs".to_owned()
            },
            || {
                std::thread::sleep(Duration::from_millis(40));
                "none".to_owned()
            },
            || {
                std::thread::sleep(Duration::from_millis(40));
                "key".to_owned()
            },
            || {
                std::thread::sleep(Duration::from_millis(40));
                "email".to_owned()
            },
            || {
                std::thread::sleep(Duration::from_millis(40));
                "keychain".to_owned()
            },
        );
        let elapsed = start.elapsed();
        assert_eq!(status.earthdata, "token");
        assert_eq!(status.earthdata_input.mode, "token");
        assert_eq!(status.cdse, "login:cdse");
        assert_eq!(status.usgs, "login:usgs");
        assert_eq!(status.bhoonidhi, "none");
        assert_eq!(status.opentopography, "key");
        assert_eq!(status.gacos, "email");
        assert_eq!(status.cds, "keychain");
        assert!(
            elapsed < Duration::from_millis(160),
            "7x40ms parallel keyring lookups took {elapsed:?} (expected <160ms vs 280ms serial)"
        );
    }

    #[test]
    fn credential_status_cache_hit_is_sub_200us_and_invalidation_is_strict() {
        let cache = CredentialStatusCache::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let test_key = || CredentialEnvKey {
            vault_path: Some("/vault-a".to_owned()),
            local_app_data: None,
            home: Some("test-home-a".to_owned()),
            isolate_empty_keychain: None,
            earthdata_env_digest: [0_u8; 32],
            netrc_fingerprint: Vec::new(),
            cds_env_digest: [0_u8; 32],
        };
        let make_status = |tag: String| DesktopCredentialStatus {
            ok: true,
            cdse: tag,
            usgs: "none".to_owned(),
            earthdata: "none".to_owned(),
            earthdata_input: DesktopEarthdataInput {
                mode: "none",
                token: "",
                username: "",
                password: "",
            },
            bhoonidhi: "none".to_owned(),
            opentopography: "none".to_owned(),
            gacos: "none".to_owned(),
            cds: "none".to_owned(),
        };

        let first = cache.get_or_load(test_key, || {
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            make_status(format!("v{n}"))
        });
        assert_eq!(first.cdse, "v1");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let hit_start = Instant::now();
        for _ in 0..20 {
            let cached = cache.get_or_load(test_key, || {
                calls.fetch_add(1, Ordering::SeqCst);
                make_status("stale".to_owned())
            });
            assert_eq!(cached.cdse, "v1");
        }
        let avg_hit_ms = (hit_start.elapsed().as_secs_f64() * 1000.0) / 20.0;
        println!("PERF_W1A_CREDENTIAL_CACHE_HIT_AVG_MS={avg_hit_ms:.4}");
        assert!(
            avg_hit_ms < 0.2,
            "average cache hit latency {avg_hit_ms:.4}ms exceeded 0.2ms"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Live env key check latency remains well under 0.2ms as well.
        let _ = cache.get_or_load(current_credential_env_key, || make_status("env".to_owned()));
        let live_hit_start = Instant::now();
        for _ in 0..20 {
            let _ = cache.get_or_load(current_credential_env_key, || {
                make_status("stale".to_owned())
            });
        }
        let live_avg_ms = (live_hit_start.elapsed().as_secs_f64() * 1000.0) / 20.0;
        println!("PERF_W1A_CREDENTIAL_CACHE_LIVE_KEY_HIT_AVG_MS={live_avg_ms:.4}");
        assert!(
            live_avg_ms < 0.2,
            "average live-env-key cache hit latency {live_avg_ms:.4}ms exceeded 0.2ms"
        );

        cache.invalidate();
        let refreshed = cache.get_or_load(test_key, || {
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            make_status(format!("v{n}"))
        });
        assert_eq!(refreshed.cdse, "v2");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn credential_status_cache_refuses_stale_inflight_population_after_invalidate() {
        let cache = Arc::new(CredentialStatusCache::new());
        let entered = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let release = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let test_key = || CredentialEnvKey {
            vault_path: Some("/vault-race".to_owned()),
            local_app_data: None,
            home: None,
            isolate_empty_keychain: None,
            earthdata_env_digest: [0_u8; 32],
            netrc_fingerprint: Vec::new(),
            cds_env_digest: [0_u8; 32],
        };

        let cache_bg = Arc::clone(&cache);
        let entered_bg = Arc::clone(&entered);
        let release_bg = Arc::clone(&release);
        let reader = std::thread::spawn(move || {
            cache_bg.get_or_load(test_key, || {
                {
                    let (lock, cvar) = &*entered_bg;
                    *lock.lock().unwrap() = true;
                    cvar.notify_all();
                }
                {
                    let (lock, cvar) = &*release_bg;
                    let guard = lock.lock().unwrap();
                    drop(cvar.wait_while(guard, |go| !*go).unwrap());
                }
                DesktopCredentialStatus {
                    ok: true,
                    cdse: "old-before-save".to_owned(),
                    usgs: "none".to_owned(),
                    earthdata: "none".to_owned(),
                    earthdata_input: DesktopEarthdataInput {
                        mode: "none",
                        token: "",
                        username: "",
                        password: "",
                    },
                    bhoonidhi: "none".to_owned(),
                    opentopography: "none".to_owned(),
                    gacos: "none".to_owned(),
                    cds: "none".to_owned(),
                }
            })
        });

        {
            let (lock, cvar) = &*entered;
            let guard = lock.lock().unwrap();
            drop(cvar.wait_while(guard, |flag| !*flag).unwrap());
        }
        cache.invalidate();
        {
            let (lock, cvar) = &*release;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        let _ = reader.join().unwrap();

        let next = cache.get_or_load(test_key, || DesktopCredentialStatus {
            ok: true,
            cdse: "new-after-save".to_owned(),
            usgs: "none".to_owned(),
            earthdata: "none".to_owned(),
            earthdata_input: DesktopEarthdataInput {
                mode: "none",
                token: "",
                username: "",
                password: "",
            },
            bhoonidhi: "none".to_owned(),
            opentopography: "none".to_owned(),
            gacos: "none".to_owned(),
            cds: "none".to_owned(),
        });
        assert_eq!(next.cdse, "new-after-save");
    }

    #[test]
    fn credential_status_cache_isolates_vault_env_and_netrc_edits_and_invalidates_on_err() {
        let cache = CredentialStatusCache::new();
        let make_status = |tag: &str| DesktopCredentialStatus {
            ok: true,
            cdse: tag.to_owned(),
            usgs: "none".to_owned(),
            earthdata: "none".to_owned(),
            earthdata_input: DesktopEarthdataInput {
                mode: "none",
                token: "",
                username: "",
                password: "",
            },
            bhoonidhi: "none".to_owned(),
            opentopography: "none".to_owned(),
            gacos: "none".to_owned(),
            cds: "none".to_owned(),
        };

        let vault_a = || CredentialEnvKey {
            vault_path: Some("/vault-a".to_owned()),
            local_app_data: None,
            home: None,
            isolate_empty_keychain: None,
            earthdata_env_digest: [0_u8; 32],
            netrc_fingerprint: Vec::new(),
            cds_env_digest: [0_u8; 32],
        };
        let vault_b = || CredentialEnvKey {
            vault_path: Some("/vault-b".to_owned()),
            local_app_data: None,
            home: None,
            isolate_empty_keychain: None,
            earthdata_env_digest: [0_u8; 32],
            netrc_fingerprint: Vec::new(),
            cds_env_digest: [0_u8; 32],
        };

        assert_eq!(cache.get_or_load(vault_a, || make_status("a")).cdse, "a");
        assert_eq!(
            cache.get_or_load(vault_b, || make_status("b")).cdse,
            "b",
            "vault switch must never leak cached status across vaults"
        );

        let dir = crate::application::create_temp_netrc_test_dir("eostage-netrc-fp");
        let netrc_path = dir.join(".netrc");
        let netrc_key = || CredentialEnvKey {
            vault_path: None,
            local_app_data: None,
            home: Some(dir.to_string_lossy().into_owned()),
            isolate_empty_keychain: None,
            earthdata_env_digest: [0_u8; 32],
            netrc_fingerprint: crate::application::netrc_metadata_fingerprint_from_env(
                false,
                |k| (k == "HOME").then(|| dir.as_os_str().to_os_string()),
            ),
            cds_env_digest: [0_u8; 32],
        };
        assert_eq!(
            cache
                .get_or_load(netrc_key, || make_status("before-netrc"))
                .cdse,
            "before-netrc"
        );
        crate::application::write_temp_netrc_test_file(
            &netrc_path,
            "machine urs.earthdata.nasa.gov login u password p\n",
        );
        assert_eq!(
            cache
                .get_or_load(netrc_key, || make_status("after-netrc"))
                .cdse,
            "after-netrc",
            "creating/editing ~/.netrc must invalidate cached status immediately"
        );

        // Windows-style _netrc, HOMEDRIVE+HOMEPATH, and trimmed NETRC candidates.
        let win_underscore_path = dir.join("_netrc");
        let win_underscore_key = || CredentialEnvKey {
            vault_path: None,
            local_app_data: None,
            home: Some(dir.to_string_lossy().into_owned()),
            isolate_empty_keychain: None,
            earthdata_env_digest: [0_u8; 32],
            netrc_fingerprint: crate::application::netrc_metadata_fingerprint_from_env(true, |k| {
                (k == "HOME").then(|| dir.as_os_str().to_os_string())
            }),
            cds_env_digest: [0_u8; 32],
        };
        assert_eq!(
            cache
                .get_or_load(win_underscore_key, || make_status("before-underscore"))
                .cdse,
            "before-underscore"
        );
        crate::application::write_temp_netrc_test_file(
            &win_underscore_path,
            "machine urs.earthdata.nasa.gov login u password p\n",
        );
        assert_eq!(
            cache
                .get_or_load(win_underscore_key, || make_status("after-underscore"))
                .cdse,
            "after-underscore",
            "creating/editing _netrc must invalidate cached status immediately"
        );

        let drive_dir = crate::application::create_temp_netrc_test_dir("eostage-netrc-hd");
        let hd_str = drive_dir.to_string_lossy().into_owned();
        let split_at = hd_str
            .char_indices()
            .nth(hd_str.chars().count() / 2)
            .map(|(i, _)| i)
            .unwrap_or(0);
        let hd_part = hd_str[..split_at].to_owned();
        let hp_part = hd_str[split_at..].to_owned();
        let homedrive_key = || CredentialEnvKey {
            vault_path: None,
            local_app_data: None,
            home: None,
            isolate_empty_keychain: None,
            earthdata_env_digest: [0_u8; 32],
            netrc_fingerprint: crate::application::netrc_metadata_fingerprint_from_env(true, |k| {
                match k {
                    "HOMEDRIVE" => Some(std::ffi::OsString::from(&hd_part)),
                    "HOMEPATH" => Some(std::ffi::OsString::from(&hp_part)),
                    _ => None,
                }
            }),
            cds_env_digest: [0_u8; 32],
        };
        assert_eq!(
            cache
                .get_or_load(homedrive_key, || make_status("before-hd"))
                .cdse,
            "before-hd"
        );
        crate::application::write_temp_netrc_test_file(
            &drive_dir.join("_netrc"),
            "machine urs.earthdata.nasa.gov login u password p\n",
        );
        assert_eq!(
            cache
                .get_or_load(homedrive_key, || make_status("after-hd"))
                .cdse,
            "after-hd",
            "creating/editing HOMEDRIVE+HOMEPATH/_netrc must invalidate cached status"
        );

        let trimmed_netrc_path = dir.join("custom.netrc");
        let padded_netrc = format!("  {}  ", trimmed_netrc_path.to_string_lossy());
        let trimmed_netrc_key = || CredentialEnvKey {
            vault_path: None,
            local_app_data: None,
            home: None,
            isolate_empty_keychain: None,
            earthdata_env_digest: [0_u8; 32],
            netrc_fingerprint: crate::application::netrc_metadata_fingerprint_from_env(
                false,
                |k| (k == "NETRC").then(|| std::ffi::OsString::from(&padded_netrc)),
            ),
            cds_env_digest: [0_u8; 32],
        };
        assert_eq!(
            cache
                .get_or_load(trimmed_netrc_key, || make_status("before-trimmed"))
                .cdse,
            "before-trimmed"
        );
        crate::application::write_temp_netrc_test_file(
            &trimmed_netrc_path,
            "machine urs.earthdata.nasa.gov login u password p\n",
        );
        assert_eq!(
            cache
                .get_or_load(trimmed_netrc_key, || make_status("after-trimmed"))
                .cdse,
            "after-trimmed",
            "trimmed NETRC env path must invalidate cached status when modified"
        );

        crate::application::remove_temp_netrc_test_dir(&drive_dir);
        crate::application::remove_temp_netrc_test_dir(&dir);

        // RAII guard invalidates even when a multi-key mutation returns Err partway through.
        let calls = Arc::new(AtomicUsize::new(0));
        let failing_mutation = || -> Result<(), &'static str> {
            invalidate_credential_status_cache();
            let _guard = InvalidateCredentialCacheOnDrop;
            Err("partial_keyring_failure")
        };
        let _ = CREDENTIAL_STATUS_CACHE.get_or_load(vault_a, || make_status("pre-err"));
        let _ = failing_mutation();
        let after_err = CREDENTIAL_STATUS_CACHE.get_or_load(vault_a, || {
            calls.fetch_add(1, Ordering::SeqCst);
            make_status("post-err")
        });
        assert_eq!(after_err.cdse, "post-err");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn credential_status_cache_singleflights_concurrent_cold_misses() {
        let cache = Arc::new(CredentialStatusCache::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let key = || CredentialEnvKey {
            vault_path: Some("/vault-sf".to_owned()),
            local_app_data: None,
            home: None,
            isolate_empty_keychain: None,
            earthdata_env_digest: [0_u8; 32],
            netrc_fingerprint: Vec::new(),
            cds_env_digest: [0_u8; 32],
        };
        let mut handles = Vec::new();
        for _ in 0..8 {
            let c = Arc::clone(&cache);
            let n = Arc::clone(&calls);
            handles.push(std::thread::spawn(move || {
                c.get_or_load(key, || {
                    n.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(30));
                    DesktopCredentialStatus {
                        ok: true,
                        cdse: "shared".to_owned(),
                        usgs: "none".to_owned(),
                        earthdata: "none".to_owned(),
                        earthdata_input: DesktopEarthdataInput {
                            mode: "none",
                            token: "",
                            username: "",
                            password: "",
                        },
                        bhoonidhi: "none".to_owned(),
                        opentopography: "none".to_owned(),
                        gacos: "none".to_owned(),
                        cds: "none".to_owned(),
                    }
                })
            }));
        }
        for h in handles {
            assert_eq!(h.join().unwrap().cdse, "shared");
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "8 concurrent cold misses must trigger exactly 1 keyring load"
        );
    }

    #[test]
    fn credential_status_cache_does_not_cache_unavailable_entries() {
        let cache = CredentialStatusCache::new();
        let key = || CredentialEnvKey {
            vault_path: Some("vault-unavail".to_owned()),
            local_app_data: None,
            home: None,
            isolate_empty_keychain: None,
            earthdata_env_digest: [0_u8; 32],
            netrc_fingerprint: Vec::new(),
            cds_env_digest: [0_u8; 32],
        };
        let make = |field_idx: usize, val: &str| {
            let mut fields = ["none", "none", "none", "none", "none", "none", "none"];
            fields[field_idx] = val;
            DesktopCredentialStatus {
                ok: true,
                earthdata: fields[0].to_owned(),
                cdse: fields[1].to_owned(),
                usgs: fields[2].to_owned(),
                bhoonidhi: fields[3].to_owned(),
                opentopography: fields[4].to_owned(),
                gacos: fields[5].to_owned(),
                cds: fields[6].to_owned(),
                earthdata_input: DesktopEarthdataInput {
                    mode: "none",
                    token: "",
                    username: "",
                    password: "",
                },
            }
        };

        for field_idx in 0..7 {
            let unavailable_res = cache.get_or_load(key, || make(field_idx, "unavailable"));
            let vals = [
                unavailable_res.earthdata.as_str(),
                unavailable_res.cdse.as_str(),
                unavailable_res.usgs.as_str(),
                unavailable_res.bhoonidhi.as_str(),
                unavailable_res.opentopography.as_str(),
                unavailable_res.gacos.as_str(),
                unavailable_res.cds.as_str(),
            ];
            assert_eq!(
                vals[field_idx], "unavailable",
                "caller must still receive the fresh unavailable status"
            );

            let calls = AtomicUsize::new(0);
            let recovered = cache.get_or_load(key, || {
                calls.fetch_add(1, Ordering::SeqCst);
                make(field_idx, "ready")
            });
            assert_eq!(
                calls.load(Ordering::SeqCst),
                1,
                "field {field_idx} unavailable status must not populate the cache"
            );
            let rec_vals = [
                recovered.earthdata.as_str(),
                recovered.cdse.as_str(),
                recovered.usgs.as_str(),
                recovered.bhoonidhi.as_str(),
                recovered.opentopography.as_str(),
                recovered.gacos.as_str(),
                recovered.cds.as_str(),
            ];
            assert_eq!(rec_vals[field_idx], "ready");

            // Healthy entry must now be cached cleanly.
            let hit_calls = AtomicUsize::new(0);
            let cached = cache.get_or_load(key, || {
                hit_calls.fetch_add(1, Ordering::SeqCst);
                make(field_idx, "should-not-load")
            });
            assert_eq!(hit_calls.load(Ordering::SeqCst), 0);
            let cached_vals = [
                cached.earthdata.as_str(),
                cached.cdse.as_str(),
                cached.usgs.as_str(),
                cached.bhoonidhi.as_str(),
                cached.opentopography.as_str(),
                cached.gacos.as_str(),
                cached.cds.as_str(),
            ];
            assert_eq!(cached_vals[field_idx], "ready");
            cache.invalidate();
        }
    }

    #[test]
    fn startup_runtime_warmup_waits_cleanly_without_silent_timeout() {
        let warmup = crate::StartupRuntimeWarmup::pending();
        let w = warmup.clone();
        let waiter = std::thread::spawn(move || {
            let started = Instant::now();
            w.wait_ready();
            started.elapsed()
        });
        std::thread::sleep(Duration::from_millis(40));
        assert!(!warmup.is_ready());
        warmup.mark_ready();
        let waited = waiter.join().unwrap();
        assert!(warmup.is_ready());
        assert!(
            waited >= Duration::from_millis(30),
            "waiter returned prematurely after {waited:?}"
        );
    }
}
