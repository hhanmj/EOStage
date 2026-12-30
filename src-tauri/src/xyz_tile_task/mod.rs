//! Async XYZ / Wayback tile download engine.
//!
//! Public entrypoints:
//! - `submit_xyz_tile_download_task`: validates spec, persists a Download Center
//!   task via the existing `external_download_task` SQLite pipeline (zero schema
//!   migrations), spawns the bounded-memory background worker, and returns in
//!   `<100 ms`.
//! - `install_xyz_tile_hooks`: wires `ApplicationService`'s immediate control
//!   hook (`Pause | Resume | Cancel | Delete` -> `<500 ms` Condvar reaction) and
//!   chained resume/retry re-arm hook for process-restart recovery.

pub mod cursor;
pub mod pmtiles_v2;
pub mod registry;
pub mod spec;
pub mod telemetry;
pub mod worker;
pub mod writers;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Instant;

use insar_application_service::{
    ApplicationService, ExternalDownloadControlSignal, PendingExternalDownloadTaskRequest,
    UnifiedTaskAction,
};
use insar_core::TaskLifecycleStatus;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tauri::{Emitter, Manager};

use crate::xyz_tile_task::cursor::XyzTileCursor;
use crate::xyz_tile_task::registry::{ResumeOrRearmAction, XyzTileTaskRegistry};
use crate::xyz_tile_task::spec::{
    human_xyz_provider_label, is_tianditu_source_spec, ResolvedXyzTileSpec, XyzExportFormat,
    XyzTileTaskSpec, XYZ_TILE_TASK_DATASET,
};
use crate::xyz_tile_task::telemetry::{
    ProgressSink, TileDownloadPhase, TileDownloadProgress, TileProgressTracker,
    XYZ_TILE_PROGRESS_EVENT,
};
use crate::xyz_tile_task::worker::{
    run_tile_download_pipeline, WorkerRunOutcome, DEFAULT_MIN_FREE_DISK_BYTES,
};
use crate::xyz_tile_task::writers::cleanup_offline_xyz_sidecars;

/// Estimated average compressed tile payload size (bytes) used to project
/// initial Download Center byte estimates before transfers start.
const ESTIMATED_BYTES_PER_TILE: u64 = 24 * 1024;

static DEFAULT_PROGRESS_SINK: OnceLock<ProgressSink> = OnceLock::new();

/// Return the global Tauri event progress sink installed at startup, if any.
/// Used by Agent non-blocking tile submissions so Download Center receives live
/// 2 Hz `eostage://xyz-tile-progress` updates without threading `AppHandle`.
pub fn default_progress_sink() -> Option<ProgressSink> {
    DEFAULT_PROGRESS_SINK.get().cloned()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubmitXyzTileTaskResponse {
    pub task_id: String,
    pub revision: u64,
    pub status: String,
    pub total_tiles: u64,
    pub output_path: String,
    pub export_format: XyzExportFormat,
    pub resume_fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<TileDownloadProgress>,
}

/// Submit an async XYZ / Wayback tile download task and return immediately
/// (`<100 ms`) with a persisted Download Center `task_id`.
pub fn submit_xyz_tile_download_task(
    service: Arc<ApplicationService>,
    app_data_dir: PathBuf,
    spec: XyzTileTaskSpec,
    progress_sink: Option<ProgressSink>,
) -> Result<SubmitXyzTileTaskResponse, String> {
    submit_xyz_tile_download_task_with_registry(
        service,
        app_data_dir,
        spec,
        progress_sink,
        XyzTileTaskRegistry::global(),
        DEFAULT_MIN_FREE_DISK_BYTES,
    )
}

/// Tauri command entrypoint wrapper that bridges `TileDownloadProgress` events
/// onto `app.emit("eostage://xyz-tile-progress", progress)`.
pub fn submit_xyz_tile_download_task_tauri(
    app: &tauri::AppHandle,
    service: Arc<ApplicationService>,
    app_data_dir: PathBuf,
    spec: XyzTileTaskSpec,
) -> Result<SubmitXyzTileTaskResponse, String> {
    let app_for_sink = app.clone();
    let sink: ProgressSink = Arc::new(move |progress: &TileDownloadProgress| {
        let _ = app_for_sink.emit(XYZ_TILE_PROGRESS_EVENT, progress);
    });
    submit_xyz_tile_download_task(service, app_data_dir, spec, Some(sink))
}

pub(crate) fn submit_xyz_tile_download_task_with_registry(
    service: Arc<ApplicationService>,
    app_data_dir: PathBuf,
    spec: XyzTileTaskSpec,
    progress_sink: Option<ProgressSink>,
    registry: &'static XyzTileTaskRegistry,
    min_free_disk_bytes: u64,
) -> Result<SubmitXyzTileTaskResponse, String> {
    let resolved = spec.validate_and_resolve()?;
    if !resolved.export_format.is_slice1_native() {
        return Err(format!(
            "XYZ_FORMAT_NOT_YET_IMPLEMENTED: export_format '{}' is reserved for Slice 3 stitching/packaging (Slice 1 supports pmtiles, mbtiles, raw_folder)",
            resolved.export_format.as_str()
        ));
    }

    if is_tianditu_source_spec(
        &resolved.effective_source_key,
        &resolved.custom_url_template,
    ) && crate::geodata_tools::resolve_tianditu_tokens(&app_data_dir).is_empty()
    {
        return Err(
            "XYZ_MISSING_TIANDITU_TOKEN: Tianditu tile sources require at least one configured Tianditu API token in Network Settings"
                .to_owned(),
        );
    }

    let cursor = XyzTileCursor::new(
        resolved.bbox,
        resolved.polygon_rings.clone(),
        resolved.zoom_levels.clone(),
    );
    let total_tiles = cursor.count_total_tiles();
    if total_tiles == 0 {
        return Err(
            "XYZ_EMPTY_AOI: no tiles intersect the requested AOI and zoom levels".to_owned(),
        );
    }

    let estimated_bytes = total_tiles
        .saturating_mul(ESTIMATED_BYTES_PER_TILE)
        .max(1024);
    let item_id = format!("xyz-{}", &resolved.resume_fingerprint[..16]);

    let pending_req = PendingExternalDownloadTaskRequest {
        dataset: XYZ_TILE_TASK_DATASET.to_owned(),
        provider_label: human_xyz_provider_label(&resolved.effective_source_key),
        item_id: item_id.clone(),
        display_name: resolved.display_name.clone(),
        acquisition_datetime: None,
        bbox: Some(resolved.bbox),
        output_root: resolved.output_dir.clone(),
        estimated_bytes,
        frequencies: Vec::new(),
        datasets: vec![resolved.export_format.as_str().to_owned()],
        band: None,
        product_level: None,
        cache_key: Some(resolved.resume_fingerprint.clone()),
        mosaic_adjacent_frames: false,
    };

    let mut payload = Map::new();
    payload.insert(
        "engine".to_owned(),
        Value::String("xyz_tile_task_v1".to_owned()),
    );
    payload.insert(
        "xyz_tile_spec".to_owned(),
        serde_json::to_value(&resolved.raw_spec)
            .map_err(|e| format!("XYZ_SPEC_SERIALIZE_FAILED: {e}"))?,
    );
    payload.insert("total_tiles".to_owned(), Value::from(total_tiles));
    payload.insert(
        "output_path".to_owned(),
        Value::String(resolved.output_path.to_string_lossy().into_owned()),
    );

    let recorded = service
        .record_pending_external_download_batch_with_payloads(
            std::slice::from_ref(&pending_req),
            Some(&[payload]),
        )
        .map_err(|e| format!("XYZ_RECORD_TASK_FAILED: {e}"))?;

    let task_id = recorded.task_id.clone();
    let initial_progress = TileDownloadProgress {
        task_id: task_id.clone(),
        completed_tiles: 0,
        total_tiles,
        failed_tiles: 0,
        skipped_tiles: 0,
        bytes_downloaded: 0,
        speed_bps: 0.0,
        eta_seconds: None,
        phase: TileDownloadPhase::Planning,
        message: None,
    };

    spawn_coordinator_for_task(
        task_id.clone(),
        item_id,
        pending_req,
        resolved.clone(),
        total_tiles,
        estimated_bytes,
        app_data_dir,
        service,
        progress_sink,
        registry,
        min_free_disk_bytes,
    )?;

    Ok(SubmitXyzTileTaskResponse {
        task_id,
        revision: recorded.revision,
        status: "queued".to_owned(),
        total_tiles,
        output_path: resolved.output_path.to_string_lossy().into_owned(),
        export_format: resolved.export_format,
        resume_fingerprint: resolved.resume_fingerprint,
        progress: Some(initial_progress),
    })
}

#[allow(clippy::too_many_arguments)]
fn spawn_coordinator_for_task(
    task_id: String,
    item_id: String,
    pending_req: PendingExternalDownloadTaskRequest,
    resolved: ResolvedXyzTileSpec,
    total_tiles: u64,
    estimated_bytes: u64,
    app_data_dir: PathBuf,
    service: Arc<ApplicationService>,
    progress_sink: Option<ProgressSink>,
    registry: &'static XyzTileTaskRegistry,
    min_free_disk_bytes: u64,
) -> Result<(), String> {
    let Some((generation, control)) = registry.try_register(&task_id) else {
        // Already active in memory — wake if paused, or schedule re-arm after
        // exit if the existing coordinator is cancelled and still draining.
        let _ = registry.request_resume_or_schedule_rearm(&task_id);
        return Ok(());
    };

    let tracker = Arc::new(TileProgressTracker::new(
        task_id.clone(),
        item_id.clone(),
        total_tiles,
        estimated_bytes,
        Some(Arc::clone(&service)),
        progress_sink.clone(),
    ));

    let tid_for_thread = task_id.clone();
    let handle = thread::Builder::new()
        .name(format!(
            "xyz-tile-coord-{}",
            &task_id[..task_id.len().min(12)]
        ))
        .spawn(move || {
            let started = Instant::now();
            let outcome = run_tile_download_pipeline(
                &resolved,
                &app_data_dir,
                Arc::clone(&control),
                tracker,
                min_free_disk_bytes,
            );
            // Mark exiting atomically under the registry lock before touching
            // SQLite, and if a concurrent Resume arrived during `pause_and_flush`
            // before `mark_exiting` was observed, schedule re-arm so we never
            // overwrite the resumed task back to `Paused`.
            let exited_paused = matches!(outcome, WorkerRunOutcome::Paused(_));
            let rearm_already_pending =
                registry.mark_exiting_for_outcome(&tid_for_thread, generation, exited_paused);
            let elapsed_millis = started.elapsed().as_millis() as u64;
            match outcome {
                WorkerRunOutcome::Completed(summary) => {
                    let _ = service.finalize_pending_external_download_task(
                        &pending_req,
                        &tid_for_thread,
                        &summary.output_path,
                        summary.bytes_written,
                        elapsed_millis,
                    );
                }
                WorkerRunOutcome::Paused(_reason) => {
                    if !rearm_already_pending && !control.is_rearm_pending() {
                        if let Ok(Some((status, revision))) =
                            service.task_lifecycle_status_and_revision(&tid_for_thread)
                        {
                            if matches!(
                                status,
                                TaskLifecycleStatus::Queued | TaskLifecycleStatus::Running
                            ) {
                                let _ = service.task_action(
                                    tid_for_thread.clone(),
                                    revision,
                                    UnifiedTaskAction::Pause,
                                );
                            }
                        }
                    }
                }
                WorkerRunOutcome::Cancelled => {}
                WorkerRunOutcome::Failed(reason) => {
                    let _ = service.mark_pending_external_download_task_failed(
                        &tid_for_thread,
                        &item_id,
                        "XYZ_TILE_DOWNLOAD_FAILED",
                        &reason,
                    );
                }
            }
            let should_rearm = registry.mark_finished(&tid_for_thread, generation);
            if should_rearm {
                let still_runnable = service
                    .task_lifecycle_status_and_revision(&tid_for_thread)
                    .ok()
                    .flatten()
                    .is_some_and(|(status, _)| {
                        matches!(
                            status,
                            TaskLifecycleStatus::Queued | TaskLifecycleStatus::Running
                        )
                    });
                if still_runnable {
                    let mut retry_resolved = resolved;
                    retry_resolved.resume = true;
                    let _ = spawn_coordinator_for_task(
                        tid_for_thread,
                        item_id,
                        pending_req,
                        retry_resolved,
                        total_tiles,
                        estimated_bytes,
                        app_data_dir,
                        service,
                        progress_sink,
                        registry,
                        min_free_disk_bytes,
                    );
                }
            }
        })
        .map_err(|e| {
            let _ = registry.mark_finished(&task_id, generation);
            format!("XYZ_SPAWN_COORDINATOR_FAILED: {e}")
        })?;

    registry.attach_handle(&task_id, generation, handle);
    Ok(())
}

/// Wire Download Center control signals (`Pause | Resume | Cancel | Delete`)
/// and provider-routed process-restart Resume/Retry re-arming into `ApplicationService`.
pub fn install_xyz_tile_hooks(app: tauri::AppHandle, service: Arc<ApplicationService>) {
    let app_for_dir = app.clone();
    let app_for_sink = app;
    let shared_sink: ProgressSink = {
        let app_handle = app_for_sink.clone();
        Arc::new(move |progress: &TileDownloadProgress| {
            let _ = app_handle.emit(XYZ_TILE_PROGRESS_EVENT, progress);
        })
    };
    let _ = DEFAULT_PROGRESS_SINK.set(Arc::clone(&shared_sink));
    install_xyz_tile_hooks_for_service_and_registry(
        service,
        Arc::new(move || {
            crate::application::resolve_app_data_dir(
                &app_for_dir.state::<crate::application::ApplicationServiceState>(),
            )
        }),
        Arc::new(move || Some(Arc::clone(&shared_sink))),
        XyzTileTaskRegistry::global(),
    );
}

pub(crate) fn install_xyz_tile_hooks_for_service_and_registry(
    service: Arc<ApplicationService>,
    app_data_dir_resolver: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    progress_sink_factory: Arc<dyn Fn() -> Option<ProgressSink> + Send + Sync>,
    registry: &'static XyzTileTaskRegistry,
) {
    // 1. Immediate control hook (<500 ms Condvar reaction) + offline sidecar cleanup
    //    when Cancel/Delete targets a paused/failed task with no active worker thread.
    let service_weak_ctrl = Arc::downgrade(&service);
    service.set_external_download_control_hook(Arc::new(
        move |task_id: &str, signal: ExternalDownloadControlSignal| {
            let handled_live = registry.handle_signal(task_id, signal);
            if !handled_live
                && matches!(
                    signal,
                    ExternalDownloadControlSignal::Cancel | ExternalDownloadControlSignal::Delete
                )
            {
                if let Some(svc) = service_weak_ctrl.upgrade() {
                    if let Ok(Some(plan)) = svc.load_external_background_task_output_spec(task_id) {
                        if plan.dataset == XYZ_TILE_TASK_DATASET {
                            if let Some(item) = plan.items.first() {
                                if let Some((export_format, output_path)) =
                                    extract_offline_cleanup_target(item)
                                {
                                    cleanup_offline_xyz_sidecars(export_format, &output_path);
                                }
                            }
                        }
                    }
                }
            }
        },
    ));

    // 2. Provider-routed re-arm hook for tasks resumed/retried after process restart.
    //    Registered exclusively for `open_geodata.xyz_tiles` so legacy fallback hooks
    //    never execute against XYZ tile tasks.
    let service_weak_rearm = Arc::downgrade(&service);
    let provider_id = format!("open_geodata.{XYZ_TILE_TASK_DATASET}");
    service.register_external_download_rearm_hook_for_provider(
        provider_id,
        Arc::new(move |task_id: &str| {
            match registry.request_resume_or_schedule_rearm(task_id) {
                ResumeOrRearmAction::Resumed | ResumeOrRearmAction::ScheduledAfterExit => return,
                ResumeOrRearmAction::SpawnNow => {}
            }
            let Some(svc) = service_weak_rearm.upgrade() else {
                return;
            };
            let Ok(Some(plan)) = svc.load_external_background_resume_plan(task_id) else {
                return;
            };
            if plan.dataset != XYZ_TILE_TASK_DATASET {
                return;
            }
            let Some(item) = plan.items.first() else {
                return;
            };
            let Some(spec_val) = item.payload.get("xyz_tile_spec") else {
                return;
            };
            let Ok(mut spec) = serde_json::from_value::<XyzTileTaskSpec>(spec_val.clone()) else {
                return;
            };
            spec.resume = true;
            let Ok(resolved) = spec.validate_and_resolve() else {
                return;
            };
            let total_tiles = item
                .payload
                .get("total_tiles")
                .and_then(Value::as_u64)
                .unwrap_or_else(|| {
                    XyzTileCursor::new(
                        resolved.bbox,
                        resolved.polygon_rings.clone(),
                        resolved.zoom_levels.clone(),
                    )
                    .count_total_tiles()
                });
            let pending_req = PendingExternalDownloadTaskRequest {
                dataset: XYZ_TILE_TASK_DATASET.to_owned(),
                provider_label: human_xyz_provider_label(&resolved.effective_source_key),
                item_id: item.item_id.clone(),
                display_name: item.display_name.clone(),
                acquisition_datetime: None,
                bbox: Some(resolved.bbox),
                output_root: plan.output_root.clone(),
                estimated_bytes: item.estimated_bytes.max(1024),
                frequencies: Vec::new(),
                datasets: vec![resolved.export_format.as_str().to_owned()],
                band: None,
                product_level: None,
                cache_key: Some(resolved.resume_fingerprint.clone()),
                mosaic_adjacent_frames: false,
            };
            let app_data_dir = app_data_dir_resolver();
            let sink = progress_sink_factory();
            let _ = spawn_coordinator_for_task(
                task_id.to_owned(),
                item.item_id.clone(),
                pending_req,
                resolved,
                total_tiles,
                item.estimated_bytes.max(1024),
                app_data_dir,
                svc,
                sink,
                registry,
                DEFAULT_MIN_FREE_DISK_BYTES,
            );
        }),
    );
}

fn extract_offline_cleanup_target(
    item: &insar_application_service::ExternalBackgroundResumeItem,
) -> Option<(XyzExportFormat, PathBuf)> {
    let output_path = item
        .payload
        .get("output_path")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)?;
    let format = item
        .payload
        .get("xyz_tile_spec")
        .and_then(|spec| spec.get("export_format"))
        .and_then(|v| serde_json::from_value::<XyzExportFormat>(v.clone()).ok())
        .or_else(|| {
            item.payload
                .get("datasets")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|v| serde_json::from_value::<XyzExportFormat>(v.clone()).ok())
        })
        .or_else(|| {
            match output_path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .as_deref()
            {
                Some("pmtiles") => Some(XyzExportFormat::Pmtiles),
                Some("mbtiles") => Some(XyzExportFormat::Mbtiles),
                _ => None,
            }
        })?;
    Some((format, output_path))
}
