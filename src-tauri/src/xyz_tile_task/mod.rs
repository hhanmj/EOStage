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
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use insar_application_service::{
    ApplicationService, ExternalDownloadControlSignal, PendingExternalDownloadTaskRequest,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tauri::{Emitter, Manager};

use crate::xyz_tile_task::cursor::XyzTileCursor;
use crate::xyz_tile_task::registry::XyzTileTaskRegistry;
use crate::xyz_tile_task::spec::{
    ResolvedXyzTileSpec, XyzExportFormat, XyzTileTaskSpec, XYZ_TILE_TASK_DATASET,
};
use crate::xyz_tile_task::telemetry::{
    ProgressSink, TileDownloadPhase, TileDownloadProgress, TileProgressTracker,
    XYZ_TILE_PROGRESS_EVENT,
};
use crate::xyz_tile_task::worker::{
    run_tile_download_pipeline, WorkerRunOutcome, DEFAULT_MIN_FREE_DISK_BYTES,
};

/// Estimated average compressed tile payload size (bytes) used to project
/// initial Download Center byte estimates before transfers start.
const ESTIMATED_BYTES_PER_TILE: u64 = 24 * 1024;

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
        provider_label: format!("XYZ Tiles ({})", resolved.effective_source_key),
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
    let Some(control) = registry.try_register(&task_id) else {
        // Already active in memory — simply wake it if paused.
        let _ = registry.handle_signal(&task_id, ExternalDownloadControlSignal::Resume);
        return Ok(());
    };

    let tracker = Arc::new(TileProgressTracker::new(
        task_id.clone(),
        item_id.clone(),
        total_tiles,
        estimated_bytes,
        Some(Arc::clone(&service)),
        progress_sink,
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
                control,
                tracker,
                min_free_disk_bytes,
            );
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
            registry.mark_finished(&tid_for_thread);
        })
        .map_err(|e| {
            registry.mark_finished(&task_id);
            format!("XYZ_SPAWN_COORDINATOR_FAILED: {e}")
        })?;

    registry.attach_handle(&task_id, handle);
    Ok(())
}

/// Wire Download Center control signals (`Pause | Resume | Cancel | Delete`)
/// and process-restart Resume/Retry re-arming into `ApplicationService`.
pub fn install_xyz_tile_hooks(app: tauri::AppHandle, service: Arc<ApplicationService>) {
    // 1. Immediate control hook (<500 ms Condvar reaction).
    service.set_external_download_control_hook(Arc::new(
        move |task_id: &str, signal: ExternalDownloadControlSignal| {
            let _ = XyzTileTaskRegistry::global().handle_signal(task_id, signal);
        },
    ));

    // 2. Chained re-arm hook for tasks resumed/retried after process restart.
    let service_weak = Arc::downgrade(&service);
    let app_for_rearm = app;
    service.add_external_download_rearm_hook(Arc::new(move |task_id: &str| {
        if XyzTileTaskRegistry::global().is_active(task_id) {
            let _ = XyzTileTaskRegistry::global()
                .handle_signal(task_id, ExternalDownloadControlSignal::Resume);
            return;
        }
        let Some(svc) = service_weak.upgrade() else {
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
            provider_label: format!("XYZ Tiles ({})", resolved.effective_source_key),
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
        let app_data_dir = crate::application::resolve_app_data_dir(
            &app_for_rearm.state::<crate::application::ApplicationServiceState>(),
        );
        let app_for_sink = app_for_rearm.clone();
        let sink: ProgressSink = Arc::new(move |progress: &TileDownloadProgress| {
            let _ = app_for_sink.emit(XYZ_TILE_PROGRESS_EVENT, progress);
        });
        let _ = spawn_coordinator_for_task(
            task_id.to_owned(),
            item.item_id.clone(),
            pending_req,
            resolved,
            total_tiles,
            item.estimated_bytes.max(1024),
            app_data_dir,
            svc,
            Some(sink),
            XyzTileTaskRegistry::global(),
            DEFAULT_MIN_FREE_DISK_BYTES,
        );
    }));
}
