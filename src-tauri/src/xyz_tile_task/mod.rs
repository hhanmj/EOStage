//! Unified all-format async XYZ / Wayback / NASA GIBS tile download engine.
//!
//! Public entrypoints:
//! - `submit_xyz_tile_download_task`: validates spec across all 10 export
//!   formats (`gtiff`, `cog`, `png`, `jpg`, `envi`, `vrt`, `zip`, `raw_folder`,
//!   `pmtiles`, `mbtiles`), enforces preflight disk-space & selective Native GIS
//!   guards, persists a Download Center task via the existing
//!   `external_download_task` SQLite pipeline, spawns the background worker, and
//!   returns immediately (`<50 ms`).
//! - `repair_missing_xyz_tiles_task`: re-queues only failed/missing tiles from
//!   preserved `tiles.sqlite` / sidecars in `phase = repairing_missing`,
//!   skipping all already-cached `status = 1` tiles.
//! - `install_xyz_tile_hooks`: wires `ApplicationService`'s immediate control
//!   hook (`Pause | Resume | Cancel | Delete`) and provider-routed resume/retry
//!   re-arm hook.

pub mod cursor;
pub mod overlay;
pub mod pmtiles_v2;
pub mod registry;
pub mod sources;
pub mod spec;
pub mod telemetry;
pub mod tile_cache;
pub mod worker;
pub mod writers;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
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
    human_xyz_provider_label, ResolvedXyzTileSpec, XyzExportFormat, XyzTileTaskSpec,
    XYZ_GRID_SPLIT_MAX_TILES, XYZ_SINGLE_IMAGE_MAX_TILES, XYZ_TILE_TASK_DATASET,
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
    pub estimated_bytes: u64,
    pub requires_native_gis: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<TileDownloadProgress>,
}

/// Submit an async XYZ / Wayback / NASA GIBS tile download task and return
/// immediately (`<50 ms`) with a persisted Download Center `task_id`.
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

/// Re-queue only missing/failed tiles for a paused or failed XYZ tile task,
/// skipping all already-cached `status = 1` tiles in `tiles.sqlite` / sidecars.
pub fn repair_missing_xyz_tiles_task_tauri(
    app: &tauri::AppHandle,
    service: Arc<ApplicationService>,
    app_data_dir: PathBuf,
    task_id: String,
    allow_missing_fallback: Option<bool>,
) -> Result<SubmitXyzTileTaskResponse, String> {
    let app_for_sink = app.clone();
    let sink: ProgressSink = Arc::new(move |progress: &TileDownloadProgress| {
        let _ = app_for_sink.emit(XYZ_TILE_PROGRESS_EVENT, progress);
    });
    repair_missing_xyz_tiles_task_with_registry(
        service,
        app_data_dir,
        task_id,
        allow_missing_fallback,
        Some(sink),
        XyzTileTaskRegistry::global(),
        DEFAULT_MIN_FREE_DISK_BYTES,
    )
}

pub(crate) fn repair_missing_xyz_tiles_task_with_registry(
    service: Arc<ApplicationService>,
    app_data_dir: PathBuf,
    task_id: String,
    allow_missing_fallback: Option<bool>,
    progress_sink: Option<ProgressSink>,
    registry: &'static XyzTileTaskRegistry,
    min_free_disk_bytes: u64,
) -> Result<SubmitXyzTileTaskResponse, String> {
    let clean_task_id = task_id.trim();
    if clean_task_id.is_empty() {
        return Err("XYZ_REPAIR_INVALID_TASK_ID: task_id must not be empty".to_owned());
    }

    let Some((status, revision)) = service
        .task_lifecycle_status_and_revision(clean_task_id)
        .map_err(|e| format!("XYZ_REPAIR_LOOKUP_FAILED: {e}"))?
    else {
        return Err(format!(
            "XYZ_TASK_NOT_FOUND: task '{clean_task_id}' does not exist"
        ));
    };

    if !matches!(
        status,
        TaskLifecycleStatus::Paused | TaskLifecycleStatus::Failed | TaskLifecycleStatus::Cancelled
    ) {
        return Err(format!(
            "XYZ_REPAIR_INVALID_STATUS: task '{clean_task_id}' has non-repairable status '{status:?}' (expected paused, failed, or cancelled)"
        ));
    }

    if registry.is_active(clean_task_id) {
        return Err(format!(
            "XYZ_TASK_ALREADY_RUNNING: task '{clean_task_id}' is currently active"
        ));
    }

    let Some(plan) = service
        .load_external_background_task_output_spec(clean_task_id)
        .map_err(|e| format!("XYZ_REPAIR_LOAD_PLAN_FAILED: {e}"))?
    else {
        return Err(format!(
            "XYZ_REPAIR_PLAN_NOT_FOUND: no XYZ tile task specification persisted for '{clean_task_id}'"
        ));
    };

    if plan.dataset != XYZ_TILE_TASK_DATASET {
        return Err(format!(
            "XYZ_REPAIR_WRONG_DATASET: task '{clean_task_id}' belongs to '{}', not '{XYZ_TILE_TASK_DATASET}'",
            plan.dataset
        ));
    }

    let Some(item) = plan.items.first() else {
        return Err(format!(
            "XYZ_REPAIR_EMPTY_PLAN: task '{clean_task_id}' has no items"
        ));
    };
    let Some(spec_val) = item.payload.get("xyz_tile_spec") else {
        return Err(format!(
            "XYZ_REPAIR_MISSING_SPEC: task '{clean_task_id}' is missing persisted xyz_tile_spec"
        ));
    };

    let mut spec: XyzTileTaskSpec = serde_json::from_value(spec_val.clone())
        .map_err(|e| format!("XYZ_REPAIR_INVALID_SPEC: {e}"))?;
    preserve_persisted_tile_cache_dir(&mut spec, &item.payload);
    spec.resume = true;
    spec.repair_missing_only = true;
    if let Some(allow_missing) = allow_missing_fallback {
        spec.allow_missing_tiles = allow_missing;
    }
    #[cfg(test)]
    {
        if spec
            .custom_url_template
            .as_deref()
            .is_some_and(|u| u.starts_with("http://127.0.0.1") || u.starts_with("http://localhost"))
        {
            spec.allow_loopback_for_test = true;
        }
    }

    let resolved = spec.validate_and_resolve()?;
    preflight_runtime_and_tokens(&resolved, &app_data_dir)?;

    let total_tiles = item
        .payload
        .get("total_tiles")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| count_planned_source_tiles(&resolved).unwrap_or(0));
    let estimated_bytes = compute_estimated_bytes(&resolved, total_tiles);

    let pending_req = PendingExternalDownloadTaskRequest {
        dataset: XYZ_TILE_TASK_DATASET.to_owned(),
        provider_label: human_xyz_provider_label(&resolved.effective_source_key),
        item_id: item.item_id.clone(),
        display_name: item.display_name.clone(),
        acquisition_datetime: None,
        bbox: Some(resolved.bbox),
        output_root: plan.output_root.clone(),
        estimated_bytes,
        frequencies: Vec::new(),
        datasets: vec![resolved.export_format.as_str().to_owned()],
        band: None,
        product_level: None,
        cache_key: Some(resolved.resume_fingerprint.clone()),
        mosaic_adjacent_frames: false,
    };

    // Reserve the active registry slot BEFORE transitioning SQLite state so the
    // synchronous provider re-arm hook inside `service.task_action` observes
    // the reserved slot and never spawns a duplicate worker or overwrites
    // `allow_missing_tiles`.
    let Some((generation, control)) = registry.try_register(clean_task_id) else {
        return Err(format!(
            "XYZ_TASK_ALREADY_RUNNING: task '{clean_task_id}' is currently active"
        ));
    };

    let action = match status {
        TaskLifecycleStatus::Paused => UnifiedTaskAction::Resume,
        TaskLifecycleStatus::Failed | TaskLifecycleStatus::Cancelled => UnifiedTaskAction::Retry,
        _ => unreachable!("status validated above"),
    };
    if let Err(err) = service.task_action(clean_task_id.to_owned(), revision, action) {
        let _ = registry.mark_finished(clean_task_id, generation);
        return Err(format!("XYZ_REPAIR_STATE_TRANSITION_FAILED: {err:?}"));
    }
    let next_revision = service
        .task_lifecycle_status_and_revision(clean_task_id)
        .ok()
        .flatten()
        .map(|(_, r)| r)
        .unwrap_or(revision);

    // Clear the transient resumed flag set by the synchronous re-arm hook so a
    // subsequent low-disk pause is not mistaken for a concurrent user Resume.
    control.clear_resumed_since_pause();

    // Spawn the coordinator OS thread ONLY AFTER `service.task_action` has
    // committed the Queued/Running transition in SQLite so fast 0-HTTP repairs
    // always finalize cleanly to `Completed`.
    spawn_coordinator_with_reserved_slot(
        clean_task_id.to_owned(),
        generation,
        control,
        item.item_id.clone(),
        pending_req,
        resolved.clone(),
        total_tiles,
        estimated_bytes,
        app_data_dir,
        Arc::clone(&service),
        progress_sink,
        registry,
        min_free_disk_bytes,
    )?;

    let initial_progress = TileDownloadProgress {
        task_id: clean_task_id.to_owned(),
        completed_tiles: 0,
        total_tiles,
        failed_tiles: 0,
        skipped_tiles: 0,
        bytes_downloaded: 0,
        speed_bps: 0.0,
        eta_seconds: None,
        phase: TileDownloadPhase::RepairingMissing,
        message: None,
        stage_done: None,
        stage_total: None,
        cached_tiles: None,
        repaired_tiles: None,
    };

    Ok(SubmitXyzTileTaskResponse {
        task_id: clean_task_id.to_owned(),
        revision: next_revision,
        status: "running".to_owned(),
        total_tiles,
        output_path: resolved.output_path.to_string_lossy().into_owned(),
        export_format: resolved.export_format,
        resume_fingerprint: resolved.resume_fingerprint,
        estimated_bytes,
        requires_native_gis: resolved.requires_native_gis,
        progress: Some(initial_progress),
    })
}

fn preflight_runtime_and_tokens(
    resolved: &ResolvedXyzTileSpec,
    app_data_dir: &Path,
) -> Result<(), String> {
    if resolved.requires_tianditu_token()
        && crate::geodata_tools::resolve_tianditu_tokens(app_data_dir).is_empty()
    {
        return Err(
            "XYZ_MISSING_TIANDITU_TOKEN: Tianditu tile sources require at least one configured Tianditu API token in Network Settings"
                .to_owned(),
        );
    }

    if resolved.requires_native_gis
        && !crate::geodata_tools::discover_native_gis_engine().is_discovered()
    {
        let code = if resolved.is_gcj02 && resolved.rectify_gcj02 {
            "GCJ02_RECTIFICATION_UNAVAILABLE"
        } else {
            "XYZ_STITCH_UNAVAILABLE"
        };
        return Err(format!(
            "{code}: Native GIS runtime is required for format '{}' with CRS '{}' (install Native GIS runtime in Settings)",
            resolved.export_format.as_str(),
            resolved.output_crs
        ));
    }

    Ok(())
}

fn compute_estimated_bytes(resolved: &ResolvedXyzTileSpec, total_tiles: u64) -> u64 {
    if resolved.export_format.is_raster_mosaic() {
        let cache_bytes = total_tiles.saturating_mul(ESTIMATED_BYTES_PER_TILE);
        insar_gis::estimate_bigtiff_bytes(
            total_tiles,
            resolved.compression,
            resolved.build_pyramids,
            cache_bytes,
        )
        .map(|est| est.estimated_output_bytes.max(1024))
        .unwrap_or_else(|_| {
            total_tiles
                .saturating_mul(ESTIMATED_BYTES_PER_TILE)
                .max(1024)
        })
    } else {
        total_tiles
            .saturating_mul(ESTIMATED_BYTES_PER_TILE)
            .max(1024)
    }
}

pub(crate) fn count_planned_source_tiles(resolved: &ResolvedXyzTileSpec) -> Result<u64, String> {
    if resolved.is_gcj02 && resolved.rectify_gcj02 {
        let mut zoom_grids = Vec::with_capacity(resolved.zoom_levels.len());
        for &z in &resolved.zoom_levels {
            let (x_min, x_max, y_min, y_max) =
                crate::xyz_tile_task::cursor::zoom_tile_range(resolved.wgs84_bbox, z);
            zoom_grids.push((z, x_min, x_max, y_min, y_max));
        }
        let planned = crate::geodata_tools::plan_gcj02_source_tiles(
            &zoom_grids,
            XYZ_GRID_SPLIT_MAX_TILES as usize,
        )?;
        Ok(planned.len() as u64)
    } else {
        Ok(XyzTileCursor::new_with_polygons(
            resolved.bbox,
            resolved.aoi_polygons.clone(),
            resolved.zoom_levels.clone(),
        )
        .count_total_tiles())
    }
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
    preflight_runtime_and_tokens(&resolved, &app_data_dir)?;

    let total_tiles = count_planned_source_tiles(&resolved)?;
    if total_tiles == 0 {
        return Err(
            "XYZ_EMPTY_AOI: no tiles intersect the requested AOI and zoom levels".to_owned(),
        );
    }

    // Enforce format-specific tile ceilings before recording any task (Redline #1).
    match resolved.export_format {
        XyzExportFormat::Png | XyzExportFormat::Jpg if total_tiles > XYZ_SINGLE_IMAGE_MAX_TILES => {
            return Err(format!(
                "XYZ_PNG_JPG_TILE_LIMIT_EXCEEDED: requested {total_tiles} tiles exceeds PNG/JPG limit {XYZ_SINGLE_IMAGE_MAX_TILES}; use GeoTIFF (BigTIFF) for larger areas"
            ));
        }
        _ if total_tiles > XYZ_GRID_SPLIT_MAX_TILES => {
            return Err(format!(
                "XYZ_TILES_LIMIT_EXCEEDED: requested {total_tiles} tiles exceeds maximum ceiling {XYZ_GRID_SPLIT_MAX_TILES}"
            ));
        }
        _ => {}
    }

    // Preflight disk-space guard before recording any task or creating directories.
    if min_free_disk_bytes > 0 && resolved.export_format.is_raster_mosaic() {
        let cache_bytes = total_tiles.saturating_mul(ESTIMATED_BYTES_PER_TILE);
        insar_gis::preflight_bigtiff_disk_space(
            &resolved.output_dir,
            Some(&resolved.tile_cache_dir),
            total_tiles,
            resolved.compression,
            resolved.build_pyramids,
            cache_bytes,
        )
        .map_err(|e| e.to_string())?;
    }

    let estimated_bytes = compute_estimated_bytes(&resolved, total_tiles);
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
    payload.insert(
        "tile_cache_dir".to_owned(),
        Value::String(resolved.tile_cache_dir.to_string_lossy().into_owned()),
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
        stage_done: None,
        stage_total: None,
        cached_tiles: None,
        repaired_tiles: None,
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
        estimated_bytes,
        requires_native_gis: resolved.requires_native_gis,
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
        let _ = registry.request_resume_or_schedule_rearm(&task_id);
        return Ok(());
    };

    spawn_coordinator_with_reserved_slot(
        task_id,
        generation,
        control,
        item_id,
        pending_req,
        resolved,
        total_tiles,
        estimated_bytes,
        app_data_dir,
        service,
        progress_sink,
        registry,
        min_free_disk_bytes,
    )
}

#[allow(clippy::too_many_arguments)]
fn spawn_coordinator_with_reserved_slot(
    task_id: String,
    generation: u64,
    control: Arc<crate::xyz_tile_task::registry::XyzTileControl>,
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
                Arc::clone(&tracker),
                min_free_disk_bytes,
            );
            let exited_paused = matches!(outcome, WorkerRunOutcome::Paused(_));
            let rearm_already_pending =
                registry.mark_exiting_for_outcome(&tid_for_thread, generation, exited_paused);
            let elapsed_millis = started.elapsed().as_millis() as u64;
            match outcome {
                WorkerRunOutcome::Completed(summary) => {
                    let network_bytes = tracker.snapshot().bytes_downloaded;
                    let _ = service.finalize_pending_external_download_task_with_network_bytes(
                        &pending_req,
                        &tid_for_thread,
                        &summary.output_path,
                        summary.bytes_written,
                        elapsed_millis,
                        Some(network_bytes),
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
                                if let Some((export_format, output_path, cache_dir)) =
                                    extract_offline_cleanup_target(item)
                                {
                                    // Only delete `tiles.sqlite` on explicit Delete; preserve on Cancel.
                                    let cache_to_remove =
                                        if signal == ExternalDownloadControlSignal::Delete {
                                            cache_dir.as_deref()
                                        } else {
                                            None
                                        };
                                    cleanup_offline_xyz_sidecars(
                                        export_format,
                                        &output_path,
                                        cache_to_remove,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        },
    ));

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
            preserve_persisted_tile_cache_dir(&mut spec, &item.payload);
            spec.resume = true;
            #[cfg(test)]
            {
                if spec.custom_url_template.as_deref().is_some_and(|u| {
                    u.starts_with("http://127.0.0.1") || u.starts_with("http://localhost")
                }) {
                    spec.allow_loopback_for_test = true;
                }
            }
            let Ok(resolved) = spec.validate_and_resolve() else {
                return;
            };
            let total_tiles = item
                .payload
                .get("total_tiles")
                .and_then(Value::as_u64)
                .unwrap_or_else(|| count_planned_source_tiles(&resolved).unwrap_or(0));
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

/// Preserve a task's previously persisted `payload["tile_cache_dir"]` when
/// resuming or repairing a legacy task whose `xyz_tile_spec.tile_cache_dir` is
/// absent or blank. The path is still validated by `validate_and_resolve()`.
fn preserve_persisted_tile_cache_dir(spec: &mut XyzTileTaskSpec, payload: &Map<String, Value>) {
    let has_explicit = spec
        .tile_cache_dir
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    if !has_explicit {
        if let Some(persisted) = payload
            .get("tile_cache_dir")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            spec.tile_cache_dir = Some(persisted.to_owned());
        }
    }
}

fn extract_offline_cleanup_target(
    item: &insar_application_service::ExternalBackgroundResumeItem,
) -> Option<(XyzExportFormat, PathBuf, Option<PathBuf>)> {
    let output_path = item
        .payload
        .get("output_path")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)?;
    let tile_cache_dir = item
        .payload
        .get("tile_cache_dir")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from);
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
                Some("tif") | Some("tiff") => Some(XyzExportFormat::Gtiff),
                Some("zip") => Some(XyzExportFormat::Zip),
                Some("vrt") => Some(XyzExportFormat::Vrt),
                Some("png") => Some(XyzExportFormat::Png),
                Some("jpg") | Some("jpeg") => Some(XyzExportFormat::Jpg),
                Some("bin") => Some(XyzExportFormat::Envi),
                _ => None,
            }
        })?;
    Some((format, output_path, tile_cache_dir))
}
