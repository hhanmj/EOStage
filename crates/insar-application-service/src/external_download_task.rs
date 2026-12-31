//! Persist completed open-geodata / auxiliary downloads into the unified TaskStore
//! so Download Center (`task_overview`), folder actions (`resolve_task_output_directory`),
//! duplicate-download prevention, and usage statistics all share one source of truth.

use std::path::{Path, PathBuf};

use chrono::{SecondsFormat, Utc};
use insar_core::{
    DownloadLayout, FrozenSearchBatch, SearchWorkbenchState, SnapshotItem, StoreCreateTaskRequest,
    StoreSearchBatchRequest, TaskLifecycleStatus,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::{ApplicationService, ApplicationServiceError};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecordExternalDownloadTaskRequest {
    pub dataset: String,
    pub provider_label: String,
    pub item_id: String,
    pub display_name: String,
    pub acquisition_datetime: Option<String>,
    pub bbox: Option<[f64; 4]>,
    pub output_root: PathBuf,
    pub saved_file_path: PathBuf,
    pub bytes_written: u64,
    pub elapsed_millis: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedExternalDownloadTask {
    pub task_id: String,
    pub revision: u64,
    pub output_root: PathBuf,
    pub already_recorded: bool,
}

/// Submit-time request for a VISIBLE queued background download task (NISAR
/// AOI subset background jobs): the file does not exist yet, so only the
/// estimated subset size and AOI are known.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PendingExternalDownloadTaskRequest {
    pub dataset: String,
    pub provider_label: String,
    pub item_id: String,
    pub display_name: String,
    pub acquisition_datetime: Option<String>,
    pub bbox: Option<[f64; 4]>,
    pub output_root: PathBuf,
    pub estimated_bytes: u64,
    /// Selected frequency groups; empty retains the legacy single-frequency
    /// background-subset identity.
    #[serde(default)]
    pub frequencies: Vec<String>,
    /// Selected science layers/polarizations.
    #[serde(default)]
    pub datasets: Vec<String>,
    /// Explicit NISAR radar band (`"L"` / `"S"` / `"L-Band"` / `"S-Band"`).
    #[serde(default)]
    pub band: Option<String>,
    /// Explicit NISAR product level (`"RSLC"`, `"GSLC"`, `"GCOV"`, `"GUNW"`, etc.).
    #[serde(default)]
    pub product_level: Option<String>,
    /// Deterministic cache key under `<output_root>/.eostage-nisar-cache/<cache_key>`
    /// for cleaning up sparse cache on task cancel/delete.
    #[serde(default)]
    pub cache_key: Option<String>,
    /// Whether same-pass adjacent L2 frames should be stitched into a single
    /// `*_MOSAIC_SUBSET.h5` (`true`) or kept as separate `*_SUBSET.h5` files (`false`).
    #[serde(default)]
    pub mosaic_adjacent_frames: bool,
}

fn build_pending_external_metadata(
    clean_dataset: &str,
    provider_label: &str,
    request: &PendingExternalDownloadTaskRequest,
) -> Map<String, Value> {
    let mut metadata = Map::new();
    metadata.insert(
        "dataset".to_owned(),
        Value::String(clean_dataset.to_owned()),
    );
    metadata.insert(
        "logical_dataset".to_owned(),
        Value::String(clean_dataset.to_owned()),
    );
    metadata.insert(
        "product_family".to_owned(),
        Value::String("OPEN_GEODATA".to_owned()),
    );
    metadata.insert(
        "provider".to_owned(),
        Value::String(provider_label.to_owned()),
    );
    metadata.insert("size_bytes".to_owned(), json!(request.estimated_bytes));
    metadata.insert("subset_frequencies".to_owned(), json!(request.frequencies));
    metadata.insert("subset_datasets".to_owned(), json!(request.datasets));
    metadata.insert(
        "subset_execution_mode".to_owned(),
        Value::String(
            if clean_dataset == "nisar_hdf5_subset" {
                "http_range"
            } else {
                "external_direct"
            }
            .to_owned(),
        ),
    );
    metadata.insert("external_background_download".to_owned(), Value::Bool(true));
    if clean_dataset == "nisar_hdf5_subset" {
        metadata.insert(
            "nisar_subset_transfer_mode".to_owned(),
            Value::String("remote_range".to_owned()),
        );
        metadata.insert(
            "estimated_subset_bytes".to_owned(),
            json!(request.estimated_bytes),
        );
    }
    metadata.insert(
        "mosaic_adjacent_frames".to_owned(),
        Value::Bool(request.mosaic_adjacent_frames),
    );
    if request
        .cache_key
        .as_deref()
        .is_some_and(|key| key.split('|').any(|part| part == "rslc_concat=1"))
    {
        metadata.insert(
            "nisar_rslc_concat_adjacent_frames".to_owned(),
            Value::Bool(true),
        );
    }
    if let Some(band) = request
        .band
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty() && !value.chars().any(char::is_control))
    {
        metadata.insert("band".to_owned(), Value::String(band.to_owned()));
    }
    if let Some(level) = request
        .product_level
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty() && !value.chars().any(char::is_control))
    {
        metadata.insert(
            "processing_level".to_owned(),
            Value::String(level.to_ascii_uppercase()),
        );
        metadata.insert(
            "product_level".to_owned(),
            Value::String(level.to_ascii_uppercase()),
        );
    }
    if let Some(bbox) = request.bbox {
        metadata.insert("bbox".to_owned(), json!(bbox));
    }
    if let Some(cache_key) = request.cache_key.as_deref().map(str::trim).filter(|value| {
        value.len() == 32
            && value
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }) {
        metadata.insert(
            "nisar_subset_cache_key".to_owned(),
            Value::String(cache_key.to_owned()),
        );
    }
    metadata
}

fn sanitize_scalar(raw: &str, fallback: &str, max_len: usize) -> String {
    let mut cleaned = String::with_capacity(raw.len().min(max_len));
    for ch in raw.trim().chars() {
        if cleaned.len() >= max_len {
            break;
        }
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            cleaned.push(ch);
        } else if ch.is_whitespace() || ch == '/' || ch == ':' {
            cleaned.push('_');
        }
    }
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn build_bbox_polygon_geojson(bbox: Option<[f64; 4]>) -> Map<String, Value> {
    let [b0, b1, b2, b3] = bbox.unwrap_or([117.0, 31.0, 117.5, 31.5]);
    let min_lon = b0.min(b2).clamp(-180.0, 179.999);
    let max_lon = b0.max(b2).max(min_lon + 1e-4).clamp(-179.999, 180.0);
    let min_lat = b1.min(b3).clamp(-90.0, 89.999);
    let max_lat = b1.max(b3).max(min_lat + 1e-4).clamp(-89.999, 90.0);
    json!({
        "type": "Polygon",
        "coordinates": [[
            [min_lon, min_lat],
            [max_lon, min_lat],
            [max_lon, max_lat],
            [min_lon, max_lat],
            [min_lon, min_lat]
        ]]
    })
    .as_object()
    .cloned()
    .unwrap_or_default()
}

fn resolve_stored_or_canonical_item_id(
    task: Option<&insar_store::StoredTask>,
    raw_item_id: &str,
    clean_dataset: &str,
) -> String {
    let trimmed = raw_item_id.trim();
    if !trimmed.is_empty() {
        if let Some(task) = task {
            if task
                .runtime
                .selected_item_ids
                .iter()
                .any(|id| id == trimmed)
                || task
                    .snapshot
                    .candidates
                    .iter()
                    .any(|c| c.item_id == trimmed)
            {
                return trimmed.to_owned();
            }
        }
    }
    canonical_external_item_id(raw_item_id, clean_dataset)
}

fn canonical_external_item_id(raw: &str, fallback: &str) -> String {
    use sha2::Digest as _;
    let trimmed = raw.trim();
    let base = sanitize_scalar(trimmed, fallback, 96);
    if trimmed.is_empty() || base == trimmed {
        base
    } else {
        let digest = sha2::Sha256::digest(trimmed.as_bytes());
        let suffix = format!(
            "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7]
        );
        format!("{base}_{suffix}")
    }
}

/// Persisted routing metadata needed to re-arm post-download same-pass L1 RSLC
/// along-track concatenation after a failed task or item is retried.
#[derive(Clone, Debug, PartialEq)]
pub struct NisarRslcConcatTaskTarget {
    pub task_id: String,
    pub output_dir: PathBuf,
    pub aoi_geojson: Option<Map<String, Value>>,
    pub band_hint: String,
}

/// Host-installed callback invoked after a retry command succeeds on a
/// concat-enabled V2 L1 RSLC task (`nisar_rslc_concat_adjacent_frames = true`).
pub type NisarRslcConcatRearmHook =
    std::sync::Arc<dyn Fn(&NisarRslcConcatTaskTarget) + Send + Sync>;

/// Control state polled by background external direct-download workers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalDownloadTaskControlState {
    Active,
    Paused,
    Cancelled,
}

/// Host-installed callback invoked after a Resume or Retry command succeeds on
/// an external background direct-download task (`external_background_download = true`).
pub type ExternalDownloadRearmHook = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

/// Immediate control signal dispatched to registered external download workers
/// (e.g., async XYZ tile engine) when Download Center issues Pause / Resume /
/// Cancel / Delete so workers react in <500 ms without polling SQLite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalDownloadControlSignal {
    Pause,
    Resume,
    Cancel,
    Delete,
}

pub type ExternalDownloadControlHook =
    std::sync::Arc<dyn Fn(&str, ExternalDownloadControlSignal) + Send + Sync>;

/// Frozen item payload restored from SQLite when resuming or retrying an
/// external background direct-download task.
#[derive(Clone, Debug)]
pub struct ExternalBackgroundResumeItem {
    pub item_id: String,
    pub display_name: String,
    pub estimated_bytes: u64,
    pub payload: Map<String, Value>,
}

/// Persisted external background task state loaded for Resume/Retry re-arming.
#[derive(Clone, Debug)]
pub struct ExternalBackgroundResumePlan {
    pub task_id: String,
    pub dataset: String,
    pub output_root: PathBuf,
    pub items: Vec<ExternalBackgroundResumeItem>,
}

impl ApplicationService {
    pub fn record_external_download_task(
        &self,
        request: &RecordExternalDownloadTaskRequest,
    ) -> Result<RecordedExternalDownloadTask, ApplicationServiceError> {
        let has_parent_traversal = |p: &Path| {
            p.components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        };
        if !request.output_root.is_absolute()
            || !request.saved_file_path.is_absolute()
            || has_parent_traversal(&request.output_root)
            || has_parent_traversal(&request.saved_file_path)
            || !request.saved_file_path.starts_with(&request.output_root)
            || request.bytes_written == 0
        {
            return Err(ApplicationServiceError::InvalidRequest {
                reason:
                    "external download output_root/saved_file_path must be canonical absolute paths within output_root"
                        .to_owned(),
            });
        }
        self.startup()?;

        let clean_dataset = sanitize_scalar(&request.dataset, "open_geodata", 48);
        let provider_id = format!("open_geodata.{clean_dataset}");
        let item_id = canonical_external_item_id(&request.item_id, &clean_dataset);
        let display_name = {
            let trimmed = request.display_name.trim();
            if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                request
                    .saved_file_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&item_id)
                    .to_owned()
            } else {
                trimmed.chars().take(180).collect()
            }
        };
        let provider_label = {
            let trimmed = request.provider_label.trim();
            if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                "Open Geodata".to_owned()
            } else {
                trimmed.chars().take(96).collect()
            }
        };

        self.with_business_runtime(|runtime| {
            let mut store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;

            let now_sec = Utc::now()
                .to_rfc3339_opts(SecondsFormat::Secs, true)
                .replace("+00:00", "Z");
            let short_uuid = &Uuid::new_v4().simple().to_string()[..12];
            let task_id = format!("geodata-{clean_dataset}-{short_uuid}");
            let batch_id = format!("geodata-batch-{}", Uuid::new_v4().simple());
            let polygon = build_bbox_polygon_geojson(request.bbox);

            let mut metadata = Map::new();
            metadata.insert("dataset".to_owned(), Value::String(clean_dataset.clone()));
            metadata.insert(
                "logical_dataset".to_owned(),
                Value::String(clean_dataset.clone()),
            );
            metadata.insert(
                "product_family".to_owned(),
                Value::String("OPEN_GEODATA".to_owned()),
            );
            metadata.insert("provider".to_owned(), Value::String(provider_label));
            metadata.insert("size_bytes".to_owned(), json!(request.bytes_written));

            let mut payload = Map::new();
            payload.insert("item_id".to_owned(), Value::String(item_id.clone()));
            payload.insert(
                "downloaded_file".to_owned(),
                Value::String(request.saved_file_path.to_string_lossy().to_string()),
            );

            let snapshot_item = SnapshotItem {
                item_id: item_id.clone(),
                provider_id: provider_id.clone(),
                display_name,
                acquisition_datetime: request
                    .acquisition_datetime
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
                    .map(str::to_owned),
                footprint_geojson: Some(polygon.clone()),
                metadata,
                payload,
                asset_access: None,
                execution_policy: None,
            };

            let mut query_map = Map::new();
            query_map.insert("dataset".to_owned(), Value::String(clean_dataset.clone()));
            query_map.insert("logical_dataset".to_owned(), Value::String(clean_dataset));

            let batch = FrozenSearchBatch {
                schema_version: 1,
                batch_id: batch_id.clone(),
                provider_id: provider_id.clone(),
                created_at: now_sec.clone(),
                aoi_name: "研究区范围".to_owned(),
                aoi_geojson: Some(polygon),
                query: query_map,
                search_stats: None,
                candidates: vec![snapshot_item],
            };

            let batch_req = StoreSearchBatchRequest {
                batch,
                workbench: SearchWorkbenchState {
                    batch_id: batch_id.clone(),
                    checked_item_ids: vec![item_id.clone()],
                    page_index: 0,
                    page_size: 1,
                    revision: 0,
                },
                activate_workbench: false,
            };

            let create_req = StoreCreateTaskRequest {
                task_id: task_id.clone(),
                batch_id,
                selected_item_ids: vec![item_id.clone()],
                checked_item_ids: vec![item_id.clone()],
                page_index: 0,
                page_size: 1,
                output_root: request.output_root.clone(),
                layout: DownloadLayout::Direct,
                concurrency: 1,
                created_at: now_sec.clone(),
            };

            let recorded = store.record_completed_external_download_task_atomic(
                &provider_id,
                &request.output_root,
                &item_id,
                &request.saved_file_path,
                &batch_req,
                &create_req,
                &now_sec,
                request.bytes_written,
                request.elapsed_millis,
            )?;

            Ok(RecordedExternalDownloadTask {
                task_id: recorded.task_id,
                revision: recorded.revision,
                output_root: recorded.output_root,
                already_recorded: recorded.already_recorded,
            })
        })
    }

    /// Create a VISIBLE queued Download Center row immediately when a
    /// background subset download is submitted (before any byte lands), so
    /// users can track live progress and cancel/inspect the job. Returns the
    /// task id the background job must finalize with
    /// [`finalize_pending_external_download_task`].
    pub fn record_pending_external_download_task(
        &self,
        request: &PendingExternalDownloadTaskRequest,
    ) -> Result<RecordedExternalDownloadTask, ApplicationServiceError> {
        if !request.output_root.is_absolute()
            || request
                .output_root
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
            || request.estimated_bytes == 0
        {
            return Err(ApplicationServiceError::InvalidRequest {
                reason: "pending external download output_root must be an absolute path and estimated_bytes must be positive".to_owned(),
            });
        }
        self.startup()?;
        let clean_dataset = sanitize_scalar(&request.dataset, "open_geodata", 48);
        let provider_id = format!("open_geodata.{clean_dataset}");
        let item_id = canonical_external_item_id(&request.item_id, &clean_dataset);
        let display_name = {
            let trimmed = request.display_name.trim();
            if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                request
                    .output_root
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&item_id)
                    .to_owned()
            } else {
                trimmed.chars().take(180).collect()
            }
        };
        let provider_label = {
            let trimmed = request.provider_label.trim();
            if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                "Open Geodata".to_owned()
            } else {
                trimmed.chars().take(96).collect()
            }
        };
        let polygon = build_bbox_polygon_geojson(request.bbox);
        let metadata = build_pending_external_metadata(&clean_dataset, &provider_label, request);
        let payload = Map::new();
        let snapshot_item = SnapshotItem {
            item_id: item_id.clone(),
            provider_id: provider_id.clone(),
            display_name,
            acquisition_datetime: request
                .acquisition_datetime
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
                .map(str::to_owned),
            footprint_geojson: Some(polygon.clone()),
            metadata,
            payload,
            asset_access: None,
            execution_policy: None,
        };
        let mut query_map = Map::new();
        query_map.insert("dataset".to_owned(), Value::String(clean_dataset.clone()));
        query_map.insert(
            "logical_dataset".to_owned(),
            Value::String(clean_dataset.clone()),
        );
        let batch_id = format!("geodata-batch-{}", Uuid::new_v4().simple());
        let batch = FrozenSearchBatch {
            schema_version: 1,
            batch_id: batch_id.clone(),
            provider_id: provider_id.clone(),
            created_at: Utc::now()
                .to_rfc3339_opts(SecondsFormat::Secs, true)
                .replace("+00:00", "Z"),
            aoi_name: "研究区范围".to_owned(),
            aoi_geojson: Some(polygon),
            query: query_map,
            search_stats: None,
            candidates: vec![snapshot_item],
        };
        let batch_req = StoreSearchBatchRequest {
            batch,
            workbench: SearchWorkbenchState {
                batch_id: batch_id.clone(),
                checked_item_ids: vec![item_id.clone()],
                page_index: 0,
                page_size: 1,
                revision: 0,
            },
            activate_workbench: false,
        };
        let task_id = format!(
            "geodata-{}-{}",
            clean_dataset.clone(),
            &Uuid::new_v4().simple().to_string()[..12]
        );
        let create_req = StoreCreateTaskRequest {
            task_id: task_id.clone(),
            batch_id: batch_req.workbench.batch_id.clone(),
            selected_item_ids: vec![item_id.clone()],
            checked_item_ids: vec![item_id.clone()],
            page_index: 0,
            page_size: 1,
            output_root: request.output_root.clone(),
            layout: DownloadLayout::Direct,
            concurrency: 1,
            created_at: Utc::now()
                .to_rfc3339_opts(SecondsFormat::Secs, true)
                .replace("+00:00", "Z"),
        };
        self.with_business_runtime(|runtime| {
            let mut store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            let now_sec = Utc::now()
                .to_rfc3339_opts(SecondsFormat::Secs, true)
                .replace("+00:00", "Z");
            let recorded = store.record_pending_external_download_task_atomic(
                &provider_id,
                &request.output_root,
                &item_id,
                request.estimated_bytes,
                request.bbox,
                &batch_req,
                &create_req,
                &now_sec,
            )?;
            Ok(RecordedExternalDownloadTask {
                task_id: recorded.task_id,
                revision: recorded.revision,
                output_root: recorded.output_root,
                already_recorded: recorded.already_recorded,
            })
        })
    }

    /// Record one multi-item visible task for a non-RSLC subset batch.
    pub fn record_pending_external_download_batch(
        &self,
        requests: &[PendingExternalDownloadTaskRequest],
    ) -> Result<RecordedExternalDownloadTask, ApplicationServiceError> {
        self.record_pending_external_download_batch_with_payloads(requests, None)
    }

    /// Record one multi-item visible task for an external direct-download batch,
    /// optionally persisting per-item frozen request payloads in SQLite so Pause/Resume
    /// and Retry can replay remaining items without a second state machine.
    pub fn record_pending_external_download_batch_with_payloads(
        &self,
        requests: &[PendingExternalDownloadTaskRequest],
        payloads: Option<&[Map<String, Value>]>,
    ) -> Result<RecordedExternalDownloadTask, ApplicationServiceError> {
        if requests.is_empty() || requests.len() > 250 {
            return Err(ApplicationServiceError::InvalidRequest {
                reason: "pending external batch must contain 1..=250 items".to_owned(),
            });
        }
        if let Some(p) = payloads {
            if p.len() != requests.len() {
                return Err(ApplicationServiceError::InvalidRequest {
                    reason: "pending external batch payload count must match request count"
                        .to_owned(),
                });
            }
        }
        let output_root = &requests[0].output_root;
        if !output_root.is_absolute()
            || output_root
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
            || requests
                .iter()
                .any(|request| &request.output_root != output_root || request.estimated_bytes == 0)
        {
            return Err(ApplicationServiceError::InvalidRequest { reason: "pending external batch requires one absolute output root and positive estimates".to_owned() });
        }
        self.startup()?;
        let clean_dataset = sanitize_scalar(&requests[0].dataset, "open_geodata", 48);
        let provider_id = format!("open_geodata.{clean_dataset}");
        let now_sec = Utc::now()
            .to_rfc3339_opts(SecondsFormat::Secs, true)
            .replace("+00:00", "Z");
        let batch_id = format!("geodata-batch-{}", Uuid::new_v4().simple());
        let task_id = format!(
            "geodata-{}-{}",
            clean_dataset,
            &Uuid::new_v4().simple().to_string()[..12]
        );
        let mut candidates = Vec::with_capacity(requests.len());
        let mut item_ids = Vec::with_capacity(requests.len());
        let mut items = Vec::with_capacity(requests.len());
        for (idx, request) in requests.iter().enumerate() {
            if sanitize_scalar(&request.dataset, "open_geodata", 48) != clean_dataset {
                return Err(ApplicationServiceError::InvalidRequest {
                    reason: "pending external batch datasets must match".to_owned(),
                });
            }
            let item_id = canonical_external_item_id(&request.item_id, &clean_dataset);
            let polygon = build_bbox_polygon_geojson(request.bbox);
            let mut metadata =
                build_pending_external_metadata(&clean_dataset, &request.provider_label, request);
            let payload = payloads
                .and_then(|list| list.get(idx))
                .cloned()
                .unwrap_or_default();
            if let Some(mode) = payload
                .get("delivery_mode")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                metadata.insert(
                    "external_delivery_mode".to_owned(),
                    Value::String(mode.to_owned()),
                );
            }
            candidates.push(SnapshotItem {
                item_id: item_id.clone(),
                provider_id: provider_id.clone(),
                display_name: request.display_name.clone(),
                acquisition_datetime: request.acquisition_datetime.clone(),
                footprint_geojson: Some(polygon.clone()),
                metadata,
                payload,
                asset_access: None,
                execution_policy: None,
            });
            item_ids.push(item_id.clone());
            items.push((item_id, request.estimated_bytes, request.bbox));
        }
        let mut query = Map::new();
        query.insert("dataset".to_owned(), Value::String(clean_dataset.clone()));
        query.insert("logical_dataset".to_owned(), Value::String(clean_dataset));
        let batch = FrozenSearchBatch {
            schema_version: 1,
            batch_id: batch_id.clone(),
            provider_id: provider_id.clone(),
            created_at: now_sec.clone(),
            aoi_name: "研究区范围".to_owned(),
            aoi_geojson: Some(build_bbox_polygon_geojson(requests[0].bbox)),
            query,
            search_stats: None,
            candidates,
        };
        let batch_request = StoreSearchBatchRequest {
            batch,
            workbench: SearchWorkbenchState {
                batch_id: batch_id.clone(),
                checked_item_ids: item_ids.clone(),
                page_index: 0,
                page_size: requests.len() as u64,
                revision: 0,
            },
            activate_workbench: false,
        };
        let create_request = StoreCreateTaskRequest {
            task_id: task_id.clone(),
            batch_id,
            selected_item_ids: item_ids.clone(),
            checked_item_ids: item_ids,
            page_index: 0,
            page_size: requests.len() as u64,
            output_root: output_root.clone(),
            layout: DownloadLayout::Direct,
            concurrency: 1,
            created_at: now_sec.clone(),
        };
        self.with_business_runtime(|runtime| {
            let mut store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            let recorded = store.record_pending_external_download_batch_atomic(
                &provider_id,
                output_root,
                &items,
                &batch_request,
                &create_request,
                &now_sec,
            )?;
            Ok(RecordedExternalDownloadTask {
                task_id: recorded.task_id,
                revision: recorded.revision,
                output_root: recorded.output_root,
                already_recorded: recorded.already_recorded,
            })
        })
    }

    pub fn finalize_pending_external_download_batch_item(
        &self,
        dataset: &str,
        task_id: &str,
        result: &insar_core::DownloadItemResult,
    ) -> Result<bool, ApplicationServiceError> {
        self.startup()?;
        let clean_dataset = sanitize_scalar(dataset, "open_geodata", 48);
        let now_sec = Utc::now()
            .to_rfc3339_opts(SecondsFormat::Secs, true)
            .replace("+00:00", "Z");
        self.with_business_runtime(|runtime| {
            let mut store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            let task = store.load_task_record(task_id).ok().flatten();
            let mut normalized_result = result.clone();
            normalized_result.item_id =
                resolve_stored_or_canonical_item_id(task.as_ref(), &result.item_id, &clean_dataset);
            Ok(store.finalize_external_download_item_atomic(
                task_id,
                &normalized_result,
                &now_sec,
            )?)
        })
    }

    pub fn finalize_pending_external_download_batch(
        &self,
        task_id: &str,
        results: &[insar_core::DownloadItemResult],
        _elapsed_millis: u64,
    ) -> Result<bool, ApplicationServiceError> {
        self.startup()?;
        let now_sec = Utc::now()
            .to_rfc3339_opts(SecondsFormat::Secs, true)
            .replace("+00:00", "Z");
        self.with_business_runtime(|runtime| {
            let mut store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            let task = store.load_task_record(task_id).ok().flatten();
            let clean_dataset = task
                .as_ref()
                .and_then(|record| {
                    record
                        .snapshot
                        .provider_id
                        .strip_prefix("open_geodata.")
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| "open_geodata".to_owned());
            let normalized_results: Vec<insar_core::DownloadItemResult> = results
                .iter()
                .map(|result| {
                    let mut item = result.clone();
                    item.item_id = resolve_stored_or_canonical_item_id(
                        task.as_ref(),
                        &result.item_id,
                        &clean_dataset,
                    );
                    item
                })
                .collect();
            Ok(store
                .finalize_external_download_batch_atomic(task_id, &normalized_results, &now_sec)?
                .is_some())
        })
    }

    /// Loads completed/skipped output destination paths persisted for a specific task.
    pub fn completed_download_destinations_for_task(
        &self,
        task_id: &str,
    ) -> Result<std::collections::BTreeMap<String, PathBuf>, ApplicationServiceError> {
        let trimmed = task_id.trim();
        if trimmed.is_empty() {
            return Ok(std::collections::BTreeMap::new());
        }
        self.startup()?;
        let store = self.store_handle()?;
        let store = store
            .lock()
            .map_err(|_| ApplicationServiceError::StatePoisoned)?;
        let records = store.load_completed_download_destinations()?;
        let mut out = std::collections::BTreeMap::new();
        for record in records {
            if record.task_id == trimmed {
                out.insert(record.item_id, record.destination);
            }
        }
        Ok(out)
    }

    /// Finalize a pending background download task once its file landed:
    /// persist the completed result + telemetry and mark the task completed
    /// in place (never a duplicate Download Center row). Returns `Ok(None)`
    /// when the task row was already cancelled/stopped by the user — the
    /// caller must then remove the partial file (never resurrect the row).
    pub fn finalize_pending_external_download_task(
        &self,
        request: &PendingExternalDownloadTaskRequest,
        task_id: &str,
        saved_file_path: &Path,
        bytes_written: u64,
        elapsed_millis: u64,
    ) -> Result<Option<RecordedExternalDownloadTask>, ApplicationServiceError> {
        self.finalize_pending_external_download_task_with_network_bytes(
            request,
            task_id,
            saved_file_path,
            bytes_written,
            elapsed_millis,
            Some(bytes_written),
        )
    }

    pub fn finalize_pending_external_download_task_with_network_bytes(
        &self,
        request: &PendingExternalDownloadTaskRequest,
        task_id: &str,
        saved_file_path: &Path,
        bytes_written: u64,
        elapsed_millis: u64,
        network_bytes_received: Option<u64>,
    ) -> Result<Option<RecordedExternalDownloadTask>, ApplicationServiceError> {
        self.startup()?;
        let clean_dataset = sanitize_scalar(&request.dataset, "open_geodata", 48);
        let provider_id = format!("open_geodata.{clean_dataset}");
        let item_id = canonical_external_item_id(&request.item_id, &clean_dataset);
        let create_req = StoreCreateTaskRequest {
            task_id: task_id.to_owned(),
            batch_id: format!("geodata-batch-{}", Uuid::new_v4().simple()),
            selected_item_ids: vec![item_id.clone()],
            checked_item_ids: vec![item_id.clone()],
            page_index: 0,
            page_size: 1,
            output_root: request.output_root.clone(),
            layout: DownloadLayout::Direct,
            concurrency: 1,
            created_at: Utc::now()
                .to_rfc3339_opts(SecondsFormat::Secs, true)
                .replace("+00:00", "Z"),
        };
        self.with_business_runtime(|runtime| {
            let mut store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            let now_sec = Utc::now()
                .to_rfc3339_opts(SecondsFormat::Secs, true)
                .replace("+00:00", "Z");
            let recorded = store.finalize_external_download_task_atomic_with_network_bytes(
                &provider_id,
                &request.output_root,
                &item_id,
                saved_file_path,
                &create_req,
                &now_sec,
                bytes_written,
                elapsed_millis,
                network_bytes_received,
            )?;
            if recorded.is_some() {
                // After DB acceptance, remove any temporary EOStage raw-folder
                // ownership marker so the user's finished tile folder stays clean.
                cleanup_raw_folder_meta_marker_after_accept(saved_file_path);
            } else {
                // Cancellation won the atomic finalization race. Never leave
                // a completed-looking file behind, and NEVER blindly remove a
                // non-owned directory containing foreign user files.
                let is_dir_nosymlink = std::fs::symlink_metadata(saved_file_path)
                    .map(|m| m.is_dir() && !m.file_type().is_symlink())
                    .unwrap_or(false);
                let cleanup_res = if is_dir_nosymlink {
                    cleanup_cancelled_directory_safely(saved_file_path)
                } else {
                    std::fs::remove_file(saved_file_path)
                };
                if let Err(err) = cleanup_res {
                    if err.kind() != std::io::ErrorKind::NotFound {
                        return Err(ApplicationServiceError::InvalidRequest {
                            reason: format!("cancelled subset cleanup failed: {err}"),
                        });
                    }
                }
            }
            Ok(recorded.map(|recorded| RecordedExternalDownloadTask {
                task_id: recorded.task_id,
                revision: recorded.revision,
                output_root: recorded.output_root,
                already_recorded: recorded.already_recorded,
            }))
        })
    }

    /// Persist a background download failure onto its Store-tracked task row
    /// so Download Center shows the failure cleanly (never a stuck Queued
    /// row) with the structured error message.
    pub fn mark_pending_external_download_task_failed(
        &self,
        task_id: &str,
        item_id: &str,
        code: &str,
        reason_zh: &str,
    ) -> Result<(), ApplicationServiceError> {
        self.startup()?;
        self.with_business_runtime(|runtime| {
            let mut store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            let now_sec = Utc::now()
                .to_rfc3339_opts(SecondsFormat::Secs, true)
                .replace("+00:00", "Z");
            store
                .mark_external_download_task_failed(task_id, item_id, code, reason_zh, &now_sec)?;
            Ok(())
        })
    }

    /// Persist live active byte/speed progress onto an active pending external
    /// download task row so Download Center renders live speed during transfer
    /// and resets immediately to `0 B/s` when a stream stalls.
    pub fn report_pending_external_download_progress(
        &self,
        dataset: &str,
        task_id: &str,
        item_id: &str,
        bytes_completed: u64,
        total_bytes: Option<u64>,
        bytes_per_second: f64,
    ) {
        let clean_dataset = sanitize_scalar(dataset, "open_geodata", 48);
        let now_sec = Utc::now()
            .to_rfc3339_opts(SecondsFormat::Secs, true)
            .replace("+00:00", "Z");
        let _ = self.with_business_runtime(|runtime| {
            let mut store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            let task = store.load_task_record(task_id).ok().flatten();
            let resolved_item =
                resolve_stored_or_canonical_item_id(task.as_ref(), item_id, &clean_dataset);
            store.update_external_download_progress_atomic(
                task_id,
                &resolved_item,
                bytes_completed,
                total_bytes,
                bytes_per_second,
                &now_sec,
            )?;
            Ok(())
        });
    }

    /// True when the visible background task row was cancelled/paused by the
    /// user OR when the application is shutting down — background jobs check
    /// this before starting a transfer, during Bhoonidhi permit/cooldown waits,
    /// and before finalizing so cancel and shutdown are never bypassed.
    /// Distinguish Active / Paused / Cancelled for background external download
    /// workers so Paused preserves partial `.part` files for HTTP Range resume
    /// while Cancelled removes them immediately.
    pub fn pending_external_download_task_control_state(
        &self,
        task_id: &str,
    ) -> ExternalDownloadTaskControlState {
        if self.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
            return ExternalDownloadTaskControlState::Cancelled;
        }
        match self.with_business_runtime(|runtime| {
            let store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            Ok(store
                .load_task_record(task_id)
                .ok()
                .flatten()
                .map(|task| match task.runtime.status {
                    TaskLifecycleStatus::Cancelled => ExternalDownloadTaskControlState::Cancelled,
                    TaskLifecycleStatus::Paused => ExternalDownloadTaskControlState::Paused,
                    _ if task.runtime.task_paused => ExternalDownloadTaskControlState::Paused,
                    _ => ExternalDownloadTaskControlState::Active,
                })
                .unwrap_or(ExternalDownloadTaskControlState::Active))
        }) {
            Ok(state) => state,
            Err(ApplicationServiceError::ShuttingDown) => {
                ExternalDownloadTaskControlState::Cancelled
            }
            Err(_) => ExternalDownloadTaskControlState::Active,
        }
    }

    /// Item-scoped control state polled by background external direct-download
    /// workers so item-level `CancelItems` / `PauseItems` abort or skip only the
    /// affected item while letting active siblings continue cleanly.
    pub fn pending_external_download_item_control_state(
        &self,
        task_id: &str,
        item_id: &str,
    ) -> ExternalDownloadTaskControlState {
        if self.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
            return ExternalDownloadTaskControlState::Cancelled;
        }
        match self.with_business_runtime(|runtime| {
            let store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            if store.is_task_tombstoned(task_id).unwrap_or(false) {
                return Ok(ExternalDownloadTaskControlState::Cancelled);
            }
            let Some(task) = store.load_task_record(task_id).ok().flatten() else {
                return Ok(ExternalDownloadTaskControlState::Cancelled);
            };
            if task.runtime.status == TaskLifecycleStatus::Cancelled
                || task
                    .runtime
                    .cancelled_item_ids
                    .iter()
                    .any(|id| id == item_id)
                || task
                    .runtime
                    .completed_item_ids
                    .iter()
                    .any(|id| id == item_id)
                || task.runtime.failed_item_ids.iter().any(|id| id == item_id)
                || task.runtime.skipped_item_ids.iter().any(|id| id == item_id)
            {
                return Ok(ExternalDownloadTaskControlState::Cancelled);
            }
            if task.runtime.status == TaskLifecycleStatus::Paused
                || task.runtime.task_paused
                || task.runtime.paused_item_ids.iter().any(|id| id == item_id)
            {
                return Ok(ExternalDownloadTaskControlState::Paused);
            }
            Ok(ExternalDownloadTaskControlState::Active)
        }) {
            Ok(state) => state,
            Err(ApplicationServiceError::ShuttingDown) => {
                ExternalDownloadTaskControlState::Cancelled
            }
            Err(_) => ExternalDownloadTaskControlState::Active,
        }
    }

    pub fn pending_external_download_task_cancelled(&self, task_id: &str) -> bool {
        !matches!(
            self.pending_external_download_task_control_state(task_id),
            ExternalDownloadTaskControlState::Active
        )
    }

    /// Install (or replace) the default fallback host callback that re-arms an
    /// external background direct-download task when no provider-specific hook
    /// is registered for that task's provider_id.
    pub fn set_external_download_rearm_hook(&self, hook: ExternalDownloadRearmHook) {
        if let Ok(mut guard) = self.external_download_rearm_hook.lock() {
            *guard = Some(hook);
        }
    }

    /// Register an exclusive provider-routed re-arm hook for a specific
    /// `provider_id` (for example `"open_geodata.xyz_tiles"`). Tasks matching
    /// this provider dispatch exclusively to this hook and never invoke the
    /// default fallback hook.
    pub fn register_external_download_rearm_hook_for_provider(
        &self,
        provider_id: impl Into<String>,
        hook: ExternalDownloadRearmHook,
    ) {
        if let Ok(mut guard) = self.external_download_rearm_hooks_by_provider.lock() {
            guard.insert(provider_id.into(), hook);
        }
    }

    /// Chain an additional host callback onto the default fallback external
    /// download re-arm hook.
    pub fn add_external_download_rearm_hook(&self, hook: ExternalDownloadRearmHook) {
        if let Ok(mut guard) = self.external_download_rearm_hook.lock() {
            let prev = guard.take();
            *guard = Some(std::sync::Arc::new(move |task_id: &str| {
                if let Some(ref existing) = prev {
                    existing(task_id);
                }
                hook(task_id);
            }));
        }
    }

    /// Install (or chain) a host callback that receives immediate Pause /
    /// Resume / Cancel / Delete control signals for external background tasks.
    pub fn set_external_download_control_hook(&self, hook: ExternalDownloadControlHook) {
        if let Ok(mut guard) = self.external_download_control_hook.lock() {
            let prev = guard.take();
            *guard = Some(std::sync::Arc::new(
                move |task_id: &str, signal: ExternalDownloadControlSignal| {
                    if let Some(ref existing) = prev {
                        existing(task_id, signal);
                    }
                    hook(task_id, signal);
                },
            ));
        }
    }

    pub(crate) fn notify_external_download_control(
        &self,
        task_id: &str,
        signal: ExternalDownloadControlSignal,
    ) {
        let hook = self
            .external_download_control_hook
            .lock()
            .ok()
            .and_then(|guard| guard.clone());
        if let Some(hook) = hook {
            hook(task_id, signal);
        }
    }

    /// Load runnable (queued/active) items and frozen request payloads of a
    /// persisted external background direct-download task for Resume/Retry.
    pub fn load_external_background_resume_plan(
        &self,
        task_id: &str,
    ) -> Result<Option<ExternalBackgroundResumePlan>, ApplicationServiceError> {
        self.startup()?;
        self.with_business_runtime(|runtime| {
            let store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            let Some(task) = store.load_task_record(task_id)? else {
                return Ok(None);
            };
            if task.snapshot.provider_id == "open_geodata.nisar_hdf5_subset" {
                return Ok(None);
            }
            let is_external_bg = task.snapshot.candidates.iter().any(|candidate| {
                candidate
                    .metadata
                    .get("external_background_download")
                    .and_then(Value::as_bool)
                    == Some(true)
            });
            if !is_external_bg {
                return Ok(None);
            }
            if !matches!(
                task.runtime.status,
                TaskLifecycleStatus::Queued | TaskLifecycleStatus::Running
            ) {
                return Ok(None);
            }
            let dataset = task
                .snapshot
                .provider_id
                .strip_prefix("open_geodata.")
                .unwrap_or("open_geodata")
                .to_owned();
            let mut items = Vec::new();
            for item_id in &task.runtime.selected_item_ids {
                let settled = task
                    .runtime
                    .completed_item_ids
                    .iter()
                    .any(|id| id == item_id)
                    || task
                        .runtime
                        .cancelled_item_ids
                        .iter()
                        .any(|id| id == item_id)
                    || task.runtime.skipped_item_ids.iter().any(|id| id == item_id)
                    || task.runtime.paused_item_ids.iter().any(|id| id == item_id)
                    || task.runtime.failed_item_ids.iter().any(|id| id == item_id);
                if settled {
                    continue;
                }
                if let Some(candidate) = task
                    .snapshot
                    .candidates
                    .iter()
                    .find(|c| &c.item_id == item_id)
                {
                    let estimated_bytes = candidate
                        .metadata
                        .get("size_bytes")
                        .and_then(Value::as_u64)
                        .unwrap_or(1)
                        .max(1);
                    items.push(ExternalBackgroundResumeItem {
                        item_id: candidate.item_id.clone(),
                        display_name: candidate.display_name.clone(),
                        estimated_bytes,
                        payload: candidate.payload.clone(),
                    });
                }
            }
            if items.is_empty() {
                return Ok(None);
            }
            Ok(Some(ExternalBackgroundResumePlan {
                task_id: task.snapshot.task_id,
                dataset,
                output_root: task.snapshot.output_root,
                items,
            }))
        })
    }

    /// Load the frozen output root and item payloads of any persisted external
    /// background task regardless of lifecycle status (including Paused,
    /// Failed, or Cancelled) so offline Cancel/Delete handlers can clean up
    /// verified sidecar files cleanly.
    pub fn load_external_background_task_output_spec(
        &self,
        task_id: &str,
    ) -> Result<Option<ExternalBackgroundResumePlan>, ApplicationServiceError> {
        self.startup()?;
        self.with_business_runtime(|runtime| {
            let store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            let Some(task) = store.load_task_record(task_id)? else {
                return Ok(None);
            };
            if task.snapshot.provider_id == "open_geodata.nisar_hdf5_subset" {
                return Ok(None);
            }
            let is_external_bg = task.snapshot.candidates.iter().any(|candidate| {
                candidate
                    .metadata
                    .get("external_background_download")
                    .and_then(Value::as_bool)
                    == Some(true)
            });
            if !is_external_bg {
                return Ok(None);
            }
            let dataset = task
                .snapshot
                .provider_id
                .strip_prefix("open_geodata.")
                .unwrap_or("open_geodata")
                .to_owned();
            let items = task
                .snapshot
                .candidates
                .iter()
                .map(|candidate| {
                    let estimated_bytes = candidate
                        .metadata
                        .get("size_bytes")
                        .and_then(Value::as_u64)
                        .unwrap_or(1)
                        .max(1);
                    ExternalBackgroundResumeItem {
                        item_id: candidate.item_id.clone(),
                        display_name: candidate.display_name.clone(),
                        estimated_bytes,
                        payload: candidate.payload.clone(),
                    }
                })
                .collect();
            Ok(Some(ExternalBackgroundResumePlan {
                task_id: task.snapshot.task_id,
                dataset,
                output_root: task.snapshot.output_root,
                items,
            }))
        })
    }

    pub(crate) fn maybe_rearm_external_download(&self, task_id: &str) {
        let Ok(Some(plan)) = self.load_external_background_resume_plan(task_id) else {
            return;
        };
        let provider_id = format!("open_geodata.{}", plan.dataset);
        let provider_hook = self
            .external_download_rearm_hooks_by_provider
            .lock()
            .ok()
            .and_then(|guard| guard.get(&provider_id).cloned());
        if let Some(hook) = provider_hook {
            hook(task_id);
            return;
        }
        let fallback_hook = self
            .external_download_rearm_hook
            .lock()
            .ok()
            .and_then(|guard| guard.clone());
        if let Some(hook) = fallback_hook {
            hook(task_id);
        }
    }

    /// Install (or replace) the host callback that re-arms the RSLC concat watcher
    /// whenever a concat-enabled V2 RSLC task or item is retried.
    pub fn set_nisar_rslc_concat_rearm_hook(&self, hook: NisarRslcConcatRearmHook) {
        if let Ok(mut guard) = self.nisar_rslc_concat_rearm_hook.lock() {
            *guard = Some(hook);
        }
    }

    /// Inspect a persisted task and return its RSLC concat target metadata if any
    /// candidate carries `nisar_rslc_concat_adjacent_frames: true`.
    pub fn nisar_rslc_concat_task_target(
        &self,
        task_id: &str,
    ) -> Result<Option<NisarRslcConcatTaskTarget>, ApplicationServiceError> {
        self.startup()?;
        self.with_business_runtime(|runtime| {
            let store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            let Some(task) = store.load_task_record(task_id)? else {
                return Ok(None);
            };
            let concat_enabled = task.snapshot.candidates.iter().any(|candidate| {
                candidate
                    .metadata
                    .get("nisar_rslc_concat_adjacent_frames")
                    .and_then(Value::as_bool)
                    == Some(true)
            });
            if !concat_enabled {
                return Ok(None);
            }
            let band_hint = if task.snapshot.candidates.iter().any(|candidate| {
                candidate.item_id.contains("NISAR_S1_")
                    || candidate.display_name.contains("NISAR_S1_")
                    || candidate
                        .metadata
                        .get("granule_id")
                        .and_then(Value::as_str)
                        .is_some_and(|g| g.contains("NISAR_S1_"))
            }) {
                "S"
            } else {
                "L"
            }
            .to_owned();
            let aoi_geojson = task
                .snapshot
                .candidates
                .iter()
                .find_map(|candidate| {
                    let envelope = insar_store::parse_nisar_subset_prepared_intent_v2_envelope(
                        &candidate.metadata,
                    )
                    .ok()??;
                    let canonical: Value =
                        serde_json::from_str(&envelope.canonical_intent_json).ok()?;
                    canonical
                        .get("requested_geometry")
                        .and_then(|g| g.get("canonical_geojson"))
                        .and_then(Value::as_object)
                        .cloned()
                })
                .or_else(|| task.snapshot.aoi_geojson.clone());
            Ok(Some(NisarRslcConcatTaskTarget {
                task_id: task.snapshot.task_id,
                output_dir: task.snapshot.output_root,
                aoi_geojson,
                band_hint,
            }))
        })
    }

    pub(crate) fn maybe_rearm_nisar_rslc_concat(&self, task_id: &str) {
        let hook = self
            .nisar_rslc_concat_rearm_hook
            .lock()
            .ok()
            .and_then(|guard| guard.clone());
        let Some(hook) = hook else {
            return;
        };
        if let Ok(Some(target)) = self.nisar_rslc_concat_task_target(task_id) {
            hook(&target);
        }
    }

    /// Return the persisted lifecycle status and runtime revision of one task if it still exists in Store.
    pub fn task_lifecycle_status_and_revision(
        &self,
        task_id: &str,
    ) -> Result<Option<(TaskLifecycleStatus, u64)>, ApplicationServiceError> {
        self.startup()?;
        self.with_business_runtime(|runtime| {
            let store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            Ok(store
                .load_task_record(task_id)?
                .map(|task| (task.runtime.status, task.runtime.revision)))
        })
    }

    /// Durably rewrite `destination` paths for already-completed task items (used after
    /// post-download same-pass RSLC along-track concatenation succeeds, before cleaning
    /// up temporary constituent `_SUBSET.h5` files).
    pub fn update_completed_task_item_destinations(
        &self,
        task_id: &str,
        updates: &[(String, std::path::PathBuf)],
    ) -> Result<usize, ApplicationServiceError> {
        self.startup()?;
        self.with_business_runtime(|runtime| {
            let mut store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            Ok(store.update_completed_item_destinations_atomic(task_id, updates)?)
        })
    }

    /// Persist a strictly sanitized multiframe synthesis outcome event (`fallback_separate`
    /// or completed) so Download Center Task Detail reflects the exact synthesis result
    /// both live and after application restart.
    pub fn record_multiframe_synthesis_event(
        &self,
        task_id: &str,
        mode: &str,
        status: &str,
        group_id: Option<&str>,
        static_code: Option<&str>,
    ) -> Result<bool, ApplicationServiceError> {
        self.startup()?;
        self.with_business_runtime(|runtime| {
            let mut store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            let now_sec = Utc::now()
                .to_rfc3339_opts(SecondsFormat::Secs, true)
                .replace("+00:00", "Z");
            Ok(store.record_multiframe_synthesis_event(
                task_id,
                mode,
                status,
                group_id,
                static_code,
                &now_sec,
            )?)
        })
    }

    /// Startup recovery: mark orphaned Queued/Running background NISAR subset
    /// rows (left by a crashed/restarted job) Failed so Download Center never
    /// shows a permanently stuck pending row.
    pub fn reconcile_stale_pending_external_download_tasks(
        &self,
    ) -> Result<u64, ApplicationServiceError> {
        self.startup()?;
        self.with_business_runtime(|runtime| {
            let mut store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            let now_sec = Utc::now()
                .to_rfc3339_opts(SecondsFormat::Secs, true)
                .replace("+00:00", "Z");
            Ok(store.reconcile_stale_external_download_tasks(&now_sec)?)
        })
    }

    pub fn find_completed_external_download_task_id(
        &self,
        dataset: &str,
        saved_file_path: &Path,
    ) -> Result<Option<String>, ApplicationServiceError> {
        if !saved_file_path.is_absolute()
            || saved_file_path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Ok(None);
        }
        self.startup()?;
        let clean_dataset = sanitize_scalar(dataset, "open_geodata", 48);
        let provider_id = format!("open_geodata.{clean_dataset}");
        self.with_business_runtime(|runtime| {
            let store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            store
                .find_completed_external_download_task_id(&provider_id, saved_file_path)
                .map_err(ApplicationServiceError::from)
        })
    }
}

fn is_v2_nisar_subset_item(item: &insar_core::SnapshotItem) -> bool {
    item.metadata.get("delivery_kind").and_then(Value::as_str)
        == Some(insar_download::NISAR_SUBSET_V2_DELIVERY_KIND)
        || item
            .metadata
            .contains_key("nisar_subset_prepared_intent_v2_envelope")
}

fn may_have_nisar_range_workspace(record: &insar_store::StoredTask) -> bool {
    if record
        .snapshot
        .provider_id
        .to_ascii_lowercase()
        .contains("nisar")
    {
        return true;
    }
    if record.snapshot.operation.as_ref().is_some_and(|op| {
        op.kind.to_ascii_lowercase().contains("nisar")
            || op
                .approved_worker_operation
                .to_ascii_lowercase()
                .contains("nisar")
    }) {
        return true;
    }
    record.snapshot.candidates.iter().any(|item| {
        is_v2_nisar_subset_item(item)
            || item.provider_id.to_ascii_lowercase().contains("nisar")
            || item
                .metadata
                .get("delivery_kind")
                .and_then(Value::as_str)
                .is_some_and(|kind| kind.to_ascii_lowercase().contains("nisar"))
    })
}

pub const EXTERNAL_PARTS_META_DIR: &str = ".eostage-external-parts";

/// Persisted metadata for an in-flight/paused resumable external direct download
/// `.eostage.part` file, enabling restart-safe `If-Range` validation and
/// deterministic cleanup on Cancel / History Delete.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalPartMetadata {
    pub part_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
}

fn safe_external_task_segment(task_id: &str) -> Option<&str> {
    let trimmed = task_id.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.chars().any(|c| c.is_control())
    {
        return None;
    }
    Some(trimmed)
}

/// Deterministic sidecar metadata path under
/// `<output_root>/.eostage-external-parts/<task_id>/<sha256_16(item_id)>.json`.
pub fn external_part_meta_path(
    output_root: &Path,
    task_id: &str,
    item_id: &str,
) -> Option<PathBuf> {
    use sha2::Digest as _;
    if !output_root.is_absolute()
        || output_root
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    let safe_task = safe_external_task_segment(task_id)?;
    let digest = sha2::Sha256::digest(item_id.as_bytes());
    let mut hex = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Some(
        output_root
            .join(EXTERNAL_PARTS_META_DIR)
            .join(safe_task)
            .join(format!("{hex}.json")),
    )
}

/// Remove empty `<task_id>` and `.eostage-external-parts` metadata directories
/// after deleting a sidecar file.
pub fn cleanup_external_part_meta_dirs(meta_path: &Path) {
    if let Some(task_dir) = meta_path.parent() {
        let _ = std::fs::remove_dir(task_dir);
        if let Some(meta_root) = task_dir.parent() {
            if meta_root
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == EXTERNAL_PARTS_META_DIR)
            {
                let _ = std::fs::remove_dir(meta_root);
            }
        }
    }
}

fn is_external_background_task(record: &insar_store::StoredTask) -> bool {
    record.snapshot.provider_id != "open_geodata.nisar_hdf5_subset"
        && record.snapshot.candidates.iter().any(|item| {
            item.metadata
                .get("external_background_download")
                .and_then(Value::as_bool)
                == Some(true)
        })
}

fn is_safe_external_part_path_under_root(output_root: &Path, part_path: &Path) -> bool {
    if !part_path.is_absolute()
        || part_path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    let Some(name) = part_path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let valid_suffix = name.ends_with(".eostage.part")
        || name.ends_with(".eostage-stage")
        || name.ends_with(".eostage-stage.part");
    if !name.starts_with('.') || !valid_suffix {
        return false;
    }
    let Some(part_parent) = part_path.parent() else {
        return false;
    };
    if part_parent.starts_with(output_root) {
        return true;
    }
    match (
        std::fs::canonicalize(output_root),
        std::fs::canonicalize(part_parent),
    ) {
        (Ok(canon_root), Ok(canon_parent)) => canon_parent.starts_with(canon_root),
        _ => false,
    }
}

fn cleanup_external_part_for_item(output_root: &Path, task_id: &str, item_id: &str) {
    let Some(meta_path) = external_part_meta_path(output_root, task_id, item_id) else {
        return;
    };
    let meta_bytes = match std::fs::symlink_metadata(&meta_path) {
        Ok(m) if m.is_file() && !m.file_type().is_symlink() => std::fs::read(&meta_path).ok(),
        _ => None,
    };
    if let Some(bytes) = meta_bytes {
        if let Ok(meta) = serde_json::from_slice::<ExternalPartMetadata>(&bytes) {
            let part_path = PathBuf::from(meta.part_path.trim());
            if is_safe_external_part_path_under_root(output_root, &part_path) {
                let is_symlink = std::fs::symlink_metadata(&part_path)
                    .ok()
                    .is_some_and(|pm| pm.file_type().is_symlink());
                if !is_symlink {
                    let name = part_path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                    if name.ends_with(".eostage-stage") {
                        insar_download::cleanup_staging_artifacts(&part_path);
                    } else if let Some(stage_name) = name.strip_suffix(".part") {
                        let stage_base = part_path.with_file_name(stage_name);
                        let base_is_symlink = std::fs::symlink_metadata(&stage_base)
                            .ok()
                            .is_some_and(|pm| pm.file_type().is_symlink());
                        if !base_is_symlink
                            && is_safe_external_part_path_under_root(output_root, &stage_base)
                        {
                            insar_download::cleanup_staging_artifacts(&stage_base);
                        }
                        if let Ok(pm) = std::fs::symlink_metadata(&part_path) {
                            if pm.is_file() && !pm.file_type().is_symlink() {
                                let _ = std::fs::remove_file(&part_path);
                            }
                        }
                    } else if let Ok(pm) = std::fs::symlink_metadata(&part_path) {
                        if pm.is_file() && !pm.file_type().is_symlink() {
                            let _ = std::fs::remove_file(&part_path);
                        }
                    }
                }
            }
        }
        let _ = std::fs::remove_file(&meta_path);
    }
    cleanup_external_part_meta_dirs(&meta_path);
}

fn cleanup_cancelled_external_part_files(
    record: &insar_store::StoredTask,
    command: &insar_core::StoreTaskCommand,
) {
    if !is_external_background_task(record) {
        return;
    }
    let cancel_all = matches!(command.kind, insar_core::TaskStateCommandKind::CancelTask);
    for item in &record.snapshot.candidates {
        let targeted = cancel_all || command.item_ids.iter().any(|id| id == &item.item_id);
        let item_cancelled = record.runtime.cancelled_item_ids.contains(&item.item_id)
            || record.runtime.status == insar_core::TaskLifecycleStatus::Cancelled;
        if !targeted || !item_cancelled || record.runtime.completed_item_ids.contains(&item.item_id)
        {
            continue;
        }
        cleanup_external_part_for_item(
            &record.snapshot.output_root,
            &record.snapshot.task_id,
            &item.item_id,
        );
    }
}

fn cleanup_deleted_external_part_files(record: &insar_store::StoredTask) {
    if !is_external_background_task(record) {
        return;
    }
    for item in &record.snapshot.candidates {
        cleanup_external_part_for_item(
            &record.snapshot.output_root,
            &record.snapshot.task_id,
            &item.item_id,
        );
    }
    if let Some(safe_task) = safe_external_task_segment(&record.snapshot.task_id) {
        let task_dir = record
            .snapshot
            .output_root
            .join(EXTERNAL_PARTS_META_DIR)
            .join(safe_task);
        let _ = std::fs::remove_dir(&task_dir);
        let _ = std::fs::remove_dir(record.snapshot.output_root.join(EXTERNAL_PARTS_META_DIR));
    }
}

pub(crate) fn cleanup_cancelled_task_temporary_workspaces(
    record: &insar_store::StoredTask,
    command: &insar_core::StoreTaskCommand,
    has_active_recovery_dep: bool,
) {
    cleanup_cancelled_external_part_files(record, command);
    if !may_have_nisar_range_workspace(record) {
        return;
    }
    let cancel_all = matches!(command.kind, insar_core::TaskStateCommandKind::CancelTask);
    if record.snapshot.provider_id == "open_geodata.nisar_hdf5_subset" {
        for item in &record.snapshot.candidates {
            if !cancel_all && !command.item_ids.iter().any(|id| id == &item.item_id) {
                continue;
            }
            if !record.runtime.cancelled_item_ids.contains(&item.item_id)
                && record.runtime.status != insar_core::TaskLifecycleStatus::Cancelled
            {
                continue;
            }
            if let Some(cache_key) = item
                .metadata
                .get("nisar_subset_cache_key")
                .and_then(Value::as_str)
            {
                let _ =
                    insar_download::nisar_multilevel_subset::cleanup_nisar_multilevel_cache_if_unlocked(
                        &record.snapshot.output_root,
                        cache_key,
                    );
            }
        }
        return;
    }
    if has_active_recovery_dep {
        return;
    }
    let mut has_v2 = false;
    for item in &record.snapshot.candidates {
        let is_v2 = is_v2_nisar_subset_item(item);
        has_v2 |= is_v2;
        if !is_v2 {
            continue;
        }
        let targeted = cancel_all || command.item_ids.iter().any(|id| id == &item.item_id);
        let item_cancelled = record.runtime.cancelled_item_ids.contains(&item.item_id);
        if !targeted || !item_cancelled || record.runtime.completed_item_ids.contains(&item.item_id)
        {
            continue;
        }
        let ws_root = insar_download::nisar_subset_v2_recovery_workspace_root_for(
            &record.snapshot.output_root,
            &record.snapshot.task_id,
            &item.item_id,
        );
        // Fails closed with WorkspaceBusy if an active worker or recovery
        // reader still holds the workspace lock.
        let _ = insar_download::Hdf5RangeWorkspaceV1::cleanup_if_unlocked(&ws_root);
    }
    if !has_v2
        && record.runtime.status == insar_core::TaskLifecycleStatus::Cancelled
        && record.runtime.completed_item_ids.is_empty()
        && record.runtime.paused_item_ids.is_empty()
        && record.runtime.queued_item_ids.is_empty()
        && record.runtime.active_item_ids.is_empty()
    {
        let v1_ws_root = record
            .snapshot
            .output_root
            .join(".insar-nisar-range")
            .join(&record.snapshot.task_id);
        let _ = insar_download::Hdf5RangeWorkspaceV1::cleanup_if_unlocked(&v1_ws_root);
    }
}

pub(crate) fn cleanup_deleted_task_temporary_workspaces(record: &insar_store::StoredTask) {
    cleanup_deleted_external_part_files(record);
    if !may_have_nisar_range_workspace(record) {
        return;
    }
    if record.snapshot.provider_id == "open_geodata.nisar_hdf5_subset" {
        for item in &record.snapshot.candidates {
            if let Some(cache_key) = item
                .metadata
                .get("nisar_subset_cache_key")
                .and_then(Value::as_str)
            {
                let _ = insar_download::nisar_multilevel_subset::cleanup_nisar_multilevel_cache_if_unlocked(
                    &record.snapshot.output_root,
                    cache_key,
                );
            }
        }
        return;
    }
    for item in &record.snapshot.candidates {
        if is_v2_nisar_subset_item(item) {
            let ws_root = insar_download::nisar_subset_v2_recovery_workspace_root_for(
                &record.snapshot.output_root,
                &record.snapshot.task_id,
                &item.item_id,
            );
            let _ = insar_download::Hdf5RangeWorkspaceV1::cleanup_if_unlocked(&ws_root);
        }
    }
    let v1_ws_root = record
        .snapshot
        .output_root
        .join(".insar-nisar-range")
        .join(&record.snapshot.task_id);
    let _ = insar_download::Hdf5RangeWorkspaceV1::cleanup_if_unlocked(&v1_ws_root);
}

const RAW_FOLDER_META_FILENAME: &str = ".eostage_raw_tile_meta.json";

fn is_eostage_owned_raw_folder(dir: &Path) -> bool {
    let meta_path = dir.join(RAW_FOLDER_META_FILENAME);
    let is_regular_file = std::fs::symlink_metadata(&meta_path)
        .map(|m| m.is_file() && !m.file_type().is_symlink())
        .unwrap_or(false);
    if !is_regular_file {
        return false;
    }
    std::fs::read(&meta_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|val| val.get("owned_by_eostage").and_then(Value::as_bool))
        .unwrap_or(false)
}

fn cleanup_raw_folder_meta_marker_after_accept(path: &Path) {
    let is_dir_nosymlink = std::fs::symlink_metadata(path)
        .map(|m| m.is_dir() && !m.file_type().is_symlink())
        .unwrap_or(false);
    if is_dir_nosymlink && is_eostage_owned_raw_folder(path) {
        let _ = std::fs::remove_file(path.join(RAW_FOLDER_META_FILENAME));
    }
}

fn cleanup_cancelled_directory_safely(dir: &Path) -> std::io::Result<()> {
    let meta = match std::fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Ok(());
    }
    if is_eostage_owned_raw_folder(dir) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if name_str.chars().all(|c| c.is_ascii_digit())
                    && name_str.parse::<u32>().is_ok_and(|z| z <= 26)
                {
                    let child = entry.path();
                    if std::fs::symlink_metadata(&child)
                        .map(|m| m.is_dir() && !m.file_type().is_symlink())
                        .unwrap_or(false)
                    {
                        let _ = std::fs::remove_dir_all(&child);
                    }
                }
            }
        }
        let _ = std::fs::remove_file(dir.join(RAW_FOLDER_META_FILENAME));
    }
    let is_empty = std::fs::read_dir(dir)
        .map(|mut it| it.next().is_none())
        .unwrap_or(false);
    if is_empty {
        match std::fs::remove_dir(dir) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        }
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ApplicationServiceConfig;
    use insar_store::StoreTaskOutputDirectoryRequest;

    use insar_core::TaskLifecycleStatus;

    #[test]
    fn record_external_download_task_persists_completed_task_and_deduplicates_same_root() {
        let dir = std::env::temp_dir().join(format!(
            "test_ext_dl_{}_{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("tempdir");
        let store_path = dir.join("tasks.sqlite3");
        let output_root = dir.join("downloads");
        std::fs::create_dir_all(&output_root).expect("create downloads dir");
        let saved_file = output_root.join("LiCSAR_061A_05958_131313_20220214_20220226.geo.cc.tif");
        std::fs::write(&saved_file, b"II*\0dummy_geotiff_payload_bytes").expect("write tif");

        let service = ApplicationService::new(ApplicationServiceConfig::business_store(store_path));
        service.startup().expect("service startup");

        let req = RecordExternalDownloadTaskRequest {
            dataset: "comet_licsar".to_owned(),
            provider_label: "COMET LiCSAR (JASMIN)".to_owned(),
            item_id: "LiCSAR_061A_05958_131313_20220214_20220226".to_owned(),
            display_name: "LiCSAR_061A_05958_131313_20220214_20220226.geo.cc.tif".to_owned(),
            acquisition_datetime: Some("2022-02-26T00:00:00Z".to_owned()),
            bbox: Some([117.1, 31.7, 117.4, 32.0]),
            output_root: output_root.clone(),
            saved_file_path: saved_file.clone(),
            bytes_written: 31,
            elapsed_millis: 320,
        };

        let first = service
            .record_external_download_task(&req)
            .expect("first record");
        assert!(!first.already_recorded);
        assert!(first.task_id.starts_with("geodata-comet_licsar-"));

        let overview = service.task_overview().expect("task overview");
        let matched = overview
            .history_page
            .items
            .iter()
            .find(|t| t.task_id == first.task_id)
            .expect("completed task in Download Center overview");
        assert_eq!(matched.status, TaskLifecycleStatus::Completed);
        assert_eq!(matched.completed_count, 1);
        assert_eq!(matched.transferred_bytes, 31);
        assert_eq!(matched.output_root, output_root);

        let resolved_dir = service
            .resolve_task_output_directory(&StoreTaskOutputDirectoryRequest {
                task_id: first.task_id.clone(),
                expected_revision: matched.revision,
            })
            .expect("resolve output directory");
        assert_eq!(resolved_dir.output_root, output_root);

        let found_first = service
            .find_completed_external_download_task_id("comet_licsar", &req.saved_file_path)
            .expect("lookup recorded external task");
        assert_eq!(found_first.as_deref(), Some(first.task_id.as_str()));
        let unrecorded_probe = output_root.join("never_recorded_file.tif");
        std::fs::write(&unrecorded_probe, b"II*\0orphan_file").expect("write orphan");
        let found_orphan = service
            .find_completed_external_download_task_id("comet_licsar", &unrecorded_probe)
            .expect("lookup unrecorded file");
        assert_eq!(found_orphan, None);

        let second = service
            .record_external_download_task(&req)
            .expect("second duplicate record");
        assert!(second.already_recorded);
        assert_eq!(second.task_id, first.task_id);
        let overview2 = service.task_overview().expect("overview 2");
        assert_eq!(
            overview2.queue.len() + overview2.history_page.items.len(),
            1
        );

        // Different saved_file_path under the same output_root + item_id MUST NOT reuse the prior task!
        let second_path = output_root.join("LiCSAR_061A_05958_131313_20220214_20220226_alt.tif");
        std::fs::write(&second_path, b"II*\0alt_payload_bytes_diff").expect("write alt tif");
        let diff_file_req = RecordExternalDownloadTaskRequest {
            saved_file_path: second_path,
            ..req
        };
        let third = service
            .record_external_download_task(&diff_file_req)
            .expect("distinct destination creates new task");
        assert!(!third.already_recorded);
        assert_ne!(third.task_id, first.task_id);
        let overview3 = service.task_overview().expect("overview 3");
        assert_eq!(
            overview3.queue.len() + overview3.history_page.items.len(),
            2
        );

        // Simulated mid-transaction failure (non-canonical timestamp rejected inside telemetry step)
        // must atomically roll back batch + task + runtime without leaving any partial task row.
        service
            .with_business_runtime(|runtime| {
                let mut store = runtime
                    .store
                    .lock()
                    .map_err(|_| ApplicationServiceError::StatePoisoned)?;
                let fail_batch = FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "rollback-batch".to_owned(),
                    provider_id: "open_geodata.comet_licsar".to_owned(),
                    created_at: "not-canonical-iso-timestamp".to_owned(),
                    aoi_name: "Rollback".to_owned(),
                    aoi_geojson: None,
                    query: Map::new(),
                    search_stats: None,
                    candidates: vec![SnapshotItem {
                        item_id: "rollback-item".to_owned(),
                        provider_id: "open_geodata.comet_licsar".to_owned(),
                        display_name: "rollback.tif".to_owned(),
                        acquisition_datetime: None,
                        footprint_geojson: None,
                        metadata: Map::new(),
                        payload: Map::new(),
                        asset_access: None,
                        execution_policy: None,
                    }],
                };
                let fail_res = store.record_completed_external_download_task_atomic(
                    "open_geodata.comet_licsar",
                    &output_root,
                    "rollback-item",
                    &output_root.join("rollback.tif"),
                    &StoreSearchBatchRequest {
                        batch: fail_batch,
                        workbench: SearchWorkbenchState {
                            batch_id: "rollback-batch".to_owned(),
                            checked_item_ids: vec!["rollback-item".to_owned()],
                            page_index: 0,
                            page_size: 1,
                            revision: 0,
                        },
                        activate_workbench: false,
                    },
                    &StoreCreateTaskRequest {
                        task_id: "geodata-rollback-task".to_owned(),
                        batch_id: "rollback-batch".to_owned(),
                        selected_item_ids: vec!["rollback-item".to_owned()],
                        checked_item_ids: vec!["rollback-item".to_owned()],
                        page_index: 0,
                        page_size: 1,
                        output_root: output_root.clone(),
                        layout: DownloadLayout::Direct,
                        concurrency: 1,
                        created_at: "not-canonical-iso-timestamp".to_owned(),
                    },
                    "not-canonical-iso-timestamp",
                    128,
                    50,
                );
                assert!(
                    fail_res.is_err(),
                    "mid-transaction telemetry timestamp check must fail"
                );
                Ok(())
            })
            .expect("atomic rollback check");
        let overview4 = service.task_overview().expect("overview 4");
        assert_eq!(
            overview4.queue.len() + overview4.history_page.items.len(),
            2
        );

        // Deleting (tombstoning) the third task MUST prevent dedup from reusing the deleted task.
        service
            .task_delete_history(third.task_id.clone())
            .expect("delete third task");
        let after_delete = service
            .record_external_download_task(&diff_file_req)
            .expect("re-record after delete");
        assert!(
            !after_delete.already_recorded,
            "tombstoned task must never be returned as already_recorded"
        );
        assert_ne!(after_delete.task_id, third.task_id);

        // Noncanonical `./` path for the SAME destination MUST deduplicate to after_delete.task_id
        // while `..` parent traversal MUST be rejected up front.
        let noncanonical_root = output_root.join(".");
        let noncanonical_file = output_root
            .join(".")
            .join("LiCSAR_061A_05958_131313_20220214_20220226_alt.tif");
        let noncanonical_req = RecordExternalDownloadTaskRequest {
            output_root: noncanonical_root,
            saved_file_path: noncanonical_file,
            ..diff_file_req.clone()
        };
        let canon_dedup = service
            .record_external_download_task(&noncanonical_req)
            .expect("noncanonical dedup");
        assert!(
            canon_dedup.already_recorded,
            "noncanonical path pointing to same file must deduplicate"
        );
        assert_eq!(canon_dedup.task_id, after_delete.task_id);

        // Distinct raw item_ids that collapse under ASCII sanitization (`scene/A` vs `scene:A`) MUST NOT collide!
        let slash_res = service
            .record_external_download_task(&RecordExternalDownloadTaskRequest {
                item_id: "scene/A".to_owned(),
                ..diff_file_req.clone()
            })
            .expect("record scene/A");
        let colon_res = service
            .record_external_download_task(&RecordExternalDownloadTaskRequest {
                item_id: "scene:A".to_owned(),
                ..diff_file_req.clone()
            })
            .expect("record scene:A");
        assert!(!slash_res.already_recorded);
        assert!(!colon_res.already_recorded);
        assert_ne!(
            slash_res.task_id, colon_res.task_id,
            "distinct raw item_ids (scene/A vs scene:A) must never share dedup identity"
        );

        let _ = service.shutdown();
        let _ = std::fs::remove_dir_all(&dir);

        // Pre-startup validation: relative paths / zero bytes MUST reject before initializing store/DB.
        let clean_dir = std::env::temp_dir().join(format!(
            "ext_dl_prestartup_zero_{}_{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let _ = std::fs::remove_dir_all(&clean_dir);
        std::fs::create_dir_all(&clean_dir).unwrap();
        let db_path = clean_dir.join("never_created.sqlite");
        let fresh_service =
            ApplicationService::new(ApplicationServiceConfig::business_store(db_path.clone()));
        let pre_err = fresh_service
            .record_external_download_task(&RecordExternalDownloadTaskRequest {
                dataset: "comet_licsar".to_owned(),
                provider_label: "COMET".to_owned(),
                item_id: "x".to_owned(),
                display_name: "x.tif".to_owned(),
                acquisition_datetime: None,
                bbox: None,
                output_root: PathBuf::from("relative/dir"),
                saved_file_path: PathBuf::from("relative/dir/x.tif"),
                bytes_written: 0,
                elapsed_millis: 10,
            })
            .expect_err("relative path must reject before startup");
        assert!(format!("{pre_err:?}").contains("InvalidRequest"));
        assert!(
            !db_path.exists(),
            "rejected relative/zero-byte request must NOT create SQLite database"
        );
        let _ = std::fs::remove_dir_all(&clean_dir);
    }

    #[test]
    fn record_external_download_task_does_not_dedup_distinct_saved_file_paths() {
        let dir = std::env::temp_dir().join(format!(
            "eostage_ext_task_distinct_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let output_root = dir.join("downloads");
        std::fs::create_dir_all(&output_root).unwrap();
        let saved_vv = output_root.join("S1A_SCENE_VV.tif");
        let saved_vh = output_root.join("S1A_SCENE_VH.tif");
        std::fs::write(&saved_vv, b"vv-payload-bytes").unwrap();
        std::fs::write(&saved_vh, b"vh-payload-bytes").unwrap();

        let service = ApplicationService::new(ApplicationServiceConfig::business_store(
            dir.join("tasks.sqlite3"),
        ));
        service.startup().expect("service startup");

        let req_vv = RecordExternalDownloadTaskRequest {
            dataset: "aws_sentinel1_grd".to_owned(),
            provider_label: "AWS_SENTINEL1_GRD".to_owned(),
            item_id: "S1A_SCENE_123".to_owned(),
            display_name: "S1A_SCENE_VV.tif".to_owned(),
            acquisition_datetime: Some("2026-01-01T00:00:00Z".to_owned()),
            bbox: Some([117.1, 31.7, 117.4, 32.0]),
            output_root: output_root.clone(),
            saved_file_path: saved_vv,
            bytes_written: 16,
            elapsed_millis: 100,
        };
        let req_vh = RecordExternalDownloadTaskRequest {
            display_name: "S1A_SCENE_VH.tif".to_owned(),
            saved_file_path: saved_vh,
            ..req_vv.clone()
        };

        let first = service
            .record_external_download_task(&req_vv)
            .expect("first VV record");
        let found_first = service
            .find_completed_external_download_task_id("aws_sentinel1_grd", &req_vv.saved_file_path)
            .expect("lookup recorded external task");
        assert_eq!(found_first.as_deref(), Some(first.task_id.as_str()));
        assert_eq!(
            service
                .find_completed_external_download_task_id(
                    "aws_sentinel1_grd",
                    &req_vh.saved_file_path
                )
                .expect("lookup unrecorded VH path"),
            None
        );

        let second = service
            .record_external_download_task(&req_vh)
            .expect("second VH distinct path record");
        assert!(!first.already_recorded);
        assert!(!second.already_recorded);
        assert_ne!(
            first.task_id, second.task_id,
            "distinct saved_file_path in same output_root must not reuse prior task"
        );

        let _ = service.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_external_download_task_rejects_relative_paths_before_startup_and_hashes_long_item_ids(
    ) {
        let dir = std::env::temp_dir().join(format!(
            "eostage_ext_task_redline_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let db_path = dir.join("should_not_exist.sqlite3");
        let service =
            ApplicationService::new(ApplicationServiceConfig::business_store(db_path.clone()));

        let bad_req = RecordExternalDownloadTaskRequest {
            dataset: "whu_clcd".to_owned(),
            provider_label: "ZENODO_WHU_CLCD".to_owned(),
            item_id: "CLCD_v01_2025".to_owned(),
            display_name: "CLCD_v01_2025.tif".to_owned(),
            acquisition_datetime: Some("2025-07-01T00:00:00Z".to_owned()),
            bbox: Some([116.8, 31.4, 117.7, 32.2]),
            output_root: PathBuf::from("relative/output_root"),
            saved_file_path: PathBuf::from("relative/output_root/file.tif"),
            bytes_written: 128,
            elapsed_millis: 10,
        };
        assert!(service.record_external_download_task(&bad_req).is_err());
        assert!(
            !db_path.exists(),
            "Redline #1: invalid relative paths must reject before SQLite startup"
        );

        let bad_outside_req = RecordExternalDownloadTaskRequest {
            output_root: dir.join("dl_root"),
            saved_file_path: dir.join("other_root/file.tif"),
            ..bad_req.clone()
        };
        assert!(service
            .record_external_download_task(&bad_outside_req)
            .is_err());
        let bad_traversal_req = RecordExternalDownloadTaskRequest {
            output_root: dir.join("dl_root"),
            saved_file_path: dir.join("dl_root/../escape/file.tif"),
            ..bad_req.clone()
        };
        assert!(service
            .record_external_download_task(&bad_traversal_req)
            .is_err());
        assert!(
            !db_path.exists(),
            "Redline #1: outside-root or parent-traversal paths must reject before SQLite startup"
        );

        let output_root = dir.join("dl");
        std::fs::create_dir_all(&output_root).unwrap();
        let long_prefix = "S1A_IW_GRDH_1SDV_20260101T102030_20260101T102055_061000_079ABC_DEF0_LONG_SCENE_PREFIX_0123456789";
        let id_a =
            format!("{long_prefix}_VV_aoi_117_1000_31_7000_117_4000_32_0000_0000000000000001");
        let id_b =
            format!("{long_prefix}_VV_aoi_117_1000_31_7000_117_4000_32_0000_0000000000000002");
        assert!(id_a.len() > 112 && id_b.len() > 112);

        let f_a = output_root.join("a.tif");
        let f_b = output_root.join("b.tif");
        std::fs::write(&f_a, b"payload-a").unwrap();
        std::fs::write(&f_b, b"payload-b").unwrap();

        let r_a = service
            .record_external_download_task(&RecordExternalDownloadTaskRequest {
                dataset: "aws_sentinel1_grd".to_owned(),
                provider_label: "AWS_SENTINEL1_GRD".to_owned(),
                item_id: id_a,
                display_name: "a.tif".to_owned(),
                acquisition_datetime: None,
                bbox: Some([117.1, 31.7, 117.4, 32.0]),
                output_root: output_root.clone(),
                saved_file_path: f_a,
                bytes_written: 9,
                elapsed_millis: 10,
            })
            .expect("record long id_a");
        let r_b = service
            .record_external_download_task(&RecordExternalDownloadTaskRequest {
                dataset: "aws_sentinel1_grd".to_owned(),
                provider_label: "AWS_SENTINEL1_GRD".to_owned(),
                item_id: id_b,
                display_name: "b.tif".to_owned(),
                acquisition_datetime: None,
                bbox: Some([117.1, 31.7, 117.4, 32.0]),
                output_root,
                saved_file_path: f_b,
                bytes_written: 9,
                elapsed_millis: 10,
            })
            .expect("record long id_b");
        assert!(!r_b.already_recorded);
        assert_ne!(r_a.task_id, r_b.task_id);

        let _ = service.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_external_download_progress_drops_displayed_speed_to_zero_on_stall() {
        let dir = std::env::temp_dir().join(format!(
            "test_ext_progress_stall_{}_{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let store_path = dir.join("store.sqlite3");
        let output_root = dir.join("out");
        std::fs::create_dir_all(&output_root).unwrap();
        let service =
            ApplicationService::new(ApplicationServiceConfig::business_store(&store_path));
        let recorded = service
            .record_pending_external_download_task(&PendingExternalDownloadTaskRequest {
                dataset: "nisar_hdf5_subset".to_owned(),
                provider_label: "NISAR_SUBSET".to_owned(),
                item_id: "NISAR_L2_GCOV_001".to_owned(),
                display_name: "NISAR_L2_GCOV_001".to_owned(),
                acquisition_datetime: None,
                bbox: Some([117.1, 31.7, 117.4, 32.0]),
                output_root,
                estimated_bytes: 1_000_000,
                frequencies: vec!["A".to_owned()],
                datasets: vec!["HHHH".to_owned()],
                band: Some("S".to_owned()),
                product_level: Some("GCOV".to_owned()),
                cache_key: None,
                mosaic_adjacent_frames: false,
            })
            .expect("record pending subset task");

        // 1. Active stream emits non-zero speed -> Download Center task overview shows active speed > 0.
        service.report_pending_external_download_progress(
            "nisar_hdf5_subset",
            &recorded.task_id,
            "NISAR_L2_GCOV_001",
            250_000,
            Some(1_000_000),
            2_400_000.0,
        );
        let active_overview = service.task_overview().unwrap();
        let active_row = active_overview
            .queue
            .iter()
            .find(|t| t.task_id == recorded.task_id)
            .expect("task visible in overview");
        assert_eq!(active_row.status, TaskLifecycleStatus::Running);
        assert_eq!(active_row.active_bytes, 250_000);
        assert_eq!(active_row.bytes_per_second, 2_400_000.0);

        // 2. Half-open stall emits bytes_per_second = 0.0 -> displayed speed drops to 0.0 B/s.
        service.report_pending_external_download_progress(
            "nisar_hdf5_subset",
            &recorded.task_id,
            "NISAR_L2_GCOV_001",
            250_000,
            Some(1_000_000),
            0.0,
        );
        let stalled_overview = service.task_overview().unwrap();
        let stalled_row = stalled_overview
            .queue
            .iter()
            .find(|t| t.task_id == recorded.task_id)
            .expect("stalled task visible in overview");
        assert_eq!(stalled_row.status, TaskLifecycleStatus::Running);
        assert_eq!(stalled_row.active_bytes, 250_000);
        assert_eq!(stalled_row.bytes_per_second, 0.0);

        let _ = service.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_nisar_cancelled_or_deleted_tasks_never_touch_insar_nisar_range_dir() {
        let dir =
            std::env::temp_dir().join(format!("insar-skip-nisar-cleanup-{}", uuid::Uuid::new_v4()));
        let output_root = dir.join("output");
        let nisar_range_parent = output_root.join(".insar-nisar-range");

        let make_stored_task =
            |task_id: &str, provider_id: &str, op_kind: &str, worker_op: &str| {
                let item_id = format!("{task_id}:item-1");
                let runtime = insar_core::TaskRuntimeSnapshot {
                    task_id: task_id.to_owned(),
                    status: insar_core::TaskLifecycleStatus::Cancelled,
                    revision: 1,
                    updated_at: "2026-12-19T00:00:00Z".to_owned(),
                    selected_item_ids: vec![item_id.clone()],
                    checked_item_ids: vec![item_id.clone()],
                    active_item_ids: vec![],
                    paused_item_ids: vec![],
                    queued_item_ids: vec![],
                    completed_item_ids: vec![],
                    failed_item_ids: vec![],
                    skipped_item_ids: vec![],
                    cancelled_item_ids: vec![item_id.clone()],
                    task_paused: false,
                    page_index: 0,
                    page_size: 1,
                    concurrency: 1,
                };
                runtime.validate().expect("runtime valid");
                let snapshot = insar_core::FrozenTaskSnapshot {
                    schema_version: 1,
                    task_id: task_id.to_owned(),
                    batch_id: format!("batch-{task_id}"),
                    provider_id: provider_id.to_owned(),
                    created_at: "2026-12-19T00:00:00Z".to_owned(),
                    aoi_name: "Test".to_owned(),
                    aoi_geojson: None,
                    query: serde_json::Map::new(),
                    candidates: vec![insar_core::SnapshotItem {
                        item_id,
                        provider_id: provider_id.to_owned(),
                        display_name: "item".to_owned(),
                        acquisition_datetime: None,
                        footprint_geojson: None,
                        metadata: serde_json::Map::new(),
                        payload: serde_json::Map::new(),
                        asset_access: None,
                        execution_policy: None,
                    }],
                    initial_selected_item_ids: vec![format!("{task_id}:item-1")],
                    output_root: output_root.clone(),
                    layout: insar_core::DownloadLayout::Direct,
                    operation: (!op_kind.is_empty()).then(|| insar_core::TaskOperationDescriptor {
                        operation_id: format!("{task_id}:{worker_op}"),
                        kind: op_kind.to_owned(),
                        phase: "download".to_owned(),
                        region_id: "standalone".to_owned(),
                        approved_worker_operation: worker_op.to_owned(),
                        payload: serde_json::Map::new(),
                    }),
                    orbit_association: None,
                };
                insar_store::StoredTask { snapshot, runtime }
            };

        let cancel_cmd = insar_core::StoreTaskCommand {
            kind: insar_core::TaskStateCommandKind::CancelTask,
            item_ids: vec![],
        };

        for (task_id, provider_id, op_kind, worker_op) in [
            ("dem-task-standalone-1", "compat.dem", "dem", "dem_download"),
            ("task-orbit-1", "sentinel1.orbit", "orbit", "orbit_download"),
            (
                "task-gacos-1",
                "gacos.webform",
                "gacos",
                "gacos_manual_request",
            ),
            ("task-s1-1", "asf.sentinel1", "", ""),
        ] {
            let ws_dir = nisar_range_parent.join(task_id);
            std::fs::create_dir_all(&ws_dir).unwrap();
            let stored = make_stored_task(task_id, provider_id, op_kind, worker_op);
            assert!(!may_have_nisar_range_workspace(&stored));
            cleanup_cancelled_task_temporary_workspaces(&stored, &cancel_cmd, false);
            assert!(
                ws_dir.exists(),
                "non-NISAR cancel must not touch .insar-nisar-range for {task_id}"
            );
            cleanup_deleted_task_temporary_workspaces(&stored);
            assert!(
                ws_dir.exists(),
                "non-NISAR delete must not touch .insar-nisar-range for {task_id}"
            );
        }

        // NISAR task still cleans up its unlocked .insar-nisar-range workspace.
        let nisar_ws = nisar_range_parent.join("task-nisar-v1");
        std::fs::create_dir_all(&nisar_ws).unwrap();
        let nisar_stored = make_stored_task("task-nisar-v1", "asf.nisar", "", "");
        assert!(may_have_nisar_range_workspace(&nisar_stored));
        cleanup_cancelled_task_temporary_workspaces(&nisar_stored, &cancel_cmd, false);
        assert!(
            !nisar_ws.exists(),
            "NISAR cancel must still clean up its unlocked .insar-nisar-range workspace"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_external_download_task_cancelled_returns_true_on_shutdown() {
        let service =
            crate::ApplicationService::new(crate::ApplicationServiceConfig::liveness_only());
        assert!(!service.pending_external_download_task_cancelled("nonexistent-task"));
        service.shutdown().expect("shutdown succeeds");
        assert!(
            service.pending_external_download_task_cancelled("nonexistent-task"),
            "shutdown must immediately signal cancellation so Bhoonidhi cooldown waits exit"
        );
    }

    #[test]
    fn external_direct_batch_payloads_pause_resume_rearm_and_cancel_lifecycle() {
        let dir = std::env::temp_dir().join(format!(
            "eostage-ext-direct-batch-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let db_path = dir.join("tasks.sqlite3");

        let service = crate::ApplicationService::new(
            crate::ApplicationServiceConfig::business_store(&db_path),
        );

        let reqs = vec![
            PendingExternalDownloadTaskRequest {
                dataset: "aws_sentinel1_grd".to_owned(),
                provider_label: "AWS_OPEN_DATA".to_owned(),
                item_id: "S1A_GRD_001".to_owned(),
                display_name: "S1A_GRD_001.tiff".to_owned(),
                acquisition_datetime: Some("2025-01-01T10:00:00Z".to_owned()),
                bbox: Some([116.0, 39.5, 117.0, 40.5]),
                output_root: dir.clone(),
                estimated_bytes: 746_271_539,
                frequencies: Vec::new(),
                datasets: Vec::new(),
                band: None,
                product_level: None,
                cache_key: None,
                mosaic_adjacent_frames: false,
            },
            PendingExternalDownloadTaskRequest {
                dataset: "aws_sentinel1_grd".to_owned(),
                provider_label: "AWS_OPEN_DATA".to_owned(),
                item_id: "S1A_GRD_002".to_owned(),
                display_name: "S1A_GRD_002.tiff".to_owned(),
                acquisition_datetime: Some("2025-01-13T10:00:00Z".to_owned()),
                bbox: Some([116.0, 39.5, 117.0, 40.5]),
                output_root: dir.clone(),
                estimated_bytes: 680_000_000,
                frequencies: Vec::new(),
                datasets: Vec::new(),
                band: None,
                product_level: None,
                cache_key: None,
                mosaic_adjacent_frames: false,
            },
        ];
        let payloads = vec![
            serde_json::json!({
                "dataset": "aws_sentinel1_grd",
                "osm_tag": "S1A_GRD_001",
                "delivery_mode": "download"
            })
            .as_object()
            .cloned()
            .expect("payload object"),
            serde_json::json!({
                "dataset": "aws_sentinel1_grd",
                "osm_tag": "S1A_GRD_002",
                "delivery_mode": "download"
            })
            .as_object()
            .cloned()
            .expect("payload object"),
        ];

        let recorded = service
            .record_pending_external_download_batch_with_payloads(&reqs, Some(&payloads))
            .expect("create multi-scene external direct task");
        let task_id = recorded.task_id;
        assert_eq!(
            service.pending_external_download_task_control_state(&task_id),
            ExternalDownloadTaskControlState::Active
        );

        // Live progress + speed update persists into SQLite without dropping active status.
        service.report_pending_external_download_progress(
            "aws_sentinel1_grd",
            &task_id,
            "S1A_GRD_001",
            128 * 1024 * 1024,
            Some(746_271_539),
            (24 * 1024 * 1024) as f64,
        );

        let overview = service.task_overview().expect("task overview");
        let active_row = overview
            .queue
            .iter()
            .find(|t| t.task_id == task_id)
            .expect("task visible in overview");
        assert_eq!(active_row.status, TaskLifecycleStatus::Running);
        assert_eq!(active_row.active_bytes, 128 * 1024 * 1024);
        assert_eq!(active_row.bytes_per_second, (24 * 1024 * 1024) as f64);

        let read_store = service.read_store_handle().expect("read store");
        let rev_before_pause = {
            let store = read_store.lock().expect("lock store");
            let rec = store
                .load_task_record(&task_id)
                .expect("load")
                .expect("exists");
            assert_eq!(
                rec.snapshot.candidates.len(),
                2,
                "multi-scene submission must create 1 task with 2 items"
            );
            assert_eq!(
                rec.snapshot.candidates[0]
                    .metadata
                    .get("external_background_download")
                    .and_then(Value::as_bool),
                Some(true)
            );
            assert_eq!(
                rec.snapshot.candidates[0]
                    .metadata
                    .get("subset_execution_mode")
                    .and_then(Value::as_str),
                Some("external_direct")
            );
            let dl = store
                .load_download_snapshot(&task_id)
                .expect("download snapshot");
            let p0 = dl
                .progress
                .iter()
                .find(|p| p.item_id == rec.snapshot.candidates[0].item_id)
                .expect("item 0 progress row");
            assert_eq!(p0.bytes_completed, 128 * 1024 * 1024);
            assert_eq!(p0.bytes_per_second, (24 * 1024 * 1024) as f64);
            rec.runtime.revision
        };

        // Pause transitions control state to Paused (distinct from Cancelled).
        service
            .update_download_task(&insar_core::StoreUpdateTaskRequest {
                task_id: task_id.clone(),
                expected_revision: rev_before_pause,
                command: insar_core::StoreTaskCommand {
                    kind: insar_core::TaskStateCommandKind::PauseTask,
                    item_ids: vec![],
                },
                event_id: "evt-pause-ext-direct-1".to_owned(),
                occurred_at: "2026-12-22T23:00:00Z".to_owned(),
            })
            .expect("pause task");
        assert_eq!(
            service.pending_external_download_task_control_state(&task_id),
            ExternalDownloadTaskControlState::Paused
        );

        // Register rearm hook and Resume: hook must fire and resume plan must return frozen payloads.
        let rearmed_ids = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let rearmed_capture = std::sync::Arc::clone(&rearmed_ids);
        service.set_external_download_rearm_hook(std::sync::Arc::new(move |tid| {
            rearmed_capture.lock().unwrap().push(tid.to_owned());
        }));

        let rev_before_resume = {
            let store = read_store.lock().expect("lock store");
            store
                .load_task_record(&task_id)
                .unwrap()
                .unwrap()
                .runtime
                .revision
        };
        service
            .update_download_task(&insar_core::StoreUpdateTaskRequest {
                task_id: task_id.clone(),
                expected_revision: rev_before_resume,
                command: insar_core::StoreTaskCommand {
                    kind: insar_core::TaskStateCommandKind::ResumeTask,
                    item_ids: vec![],
                },
                event_id: "evt-resume-ext-direct-1".to_owned(),
                occurred_at: "2026-12-22T23:01:00Z".to_owned(),
            })
            .expect("resume task");

        assert_eq!(
            service.pending_external_download_task_control_state(&task_id),
            ExternalDownloadTaskControlState::Active
        );
        assert_eq!(
            rearmed_ids.lock().unwrap().as_slice(),
            std::slice::from_ref(&task_id),
            "ResumeTask must invoke external_download_rearm_hook"
        );

        let plan = service
            .load_external_background_resume_plan(&task_id)
            .expect("load resume plan")
            .expect("plan present");
        assert_eq!(plan.dataset, "aws_sentinel1_grd");
        assert_eq!(plan.items.len(), 2);
        assert_eq!(
            plan.items[0].payload.get("osm_tag").and_then(Value::as_str),
            Some("S1A_GRD_001")
        );
        assert_eq!(
            plan.items[1].payload.get("osm_tag").and_then(Value::as_str),
            Some("S1A_GRD_002")
        );

        // Cancel transitions control state to Cancelled.
        let rev_before_cancel = {
            let store = read_store.lock().expect("lock store");
            store
                .load_task_record(&task_id)
                .unwrap()
                .unwrap()
                .runtime
                .revision
        };
        service
            .update_download_task(&insar_core::StoreUpdateTaskRequest {
                task_id: task_id.clone(),
                expected_revision: rev_before_cancel,
                command: insar_core::StoreTaskCommand {
                    kind: insar_core::TaskStateCommandKind::CancelTask,
                    item_ids: vec![],
                },
                event_id: "evt-cancel-ext-direct-1".to_owned(),
                occurred_at: "2026-12-22T23:02:00Z".to_owned(),
            })
            .expect("cancel task");
        assert_eq!(
            service.pending_external_download_task_control_state(&task_id),
            ExternalDownloadTaskControlState::Cancelled
        );

        let _ = service.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconcile_stale_external_direct_tasks_marks_retryable() {
        let dir = std::env::temp_dir().join(format!(
            "eostage-ext-direct-reconcile-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let db_path = dir.join("tasks.sqlite3");

        let service = crate::ApplicationService::new(
            crate::ApplicationServiceConfig::business_store(&db_path),
        );
        let reqs = vec![PendingExternalDownloadTaskRequest {
            dataset: "mpc_s1_rtc".to_owned(),
            provider_label: "MPC_SCIENCE".to_owned(),
            item_id: "S1A_RTC_001".to_owned(),
            display_name: "S1A_RTC_001.tif".to_owned(),
            acquisition_datetime: None,
            bbox: Some([120.0, 30.0, 121.0, 31.0]),
            output_root: dir.clone(),
            estimated_bytes: 250_000_000,
            frequencies: Vec::new(),
            datasets: Vec::new(),
            band: None,
            product_level: None,
            cache_key: None,
            mosaic_adjacent_frames: false,
        }];
        let payloads = vec![serde_json::json!({
            "dataset": "mpc_s1_rtc",
            "delivery_mode": "download"
        })
        .as_object()
        .cloned()
        .expect("payload object")];

        let recorded = service
            .record_pending_external_download_batch_with_payloads(&reqs, Some(&payloads))
            .expect("record pending mpc rtc task");
        let task_id = recorded.task_id;

        // Simulate app restart reconciliation through the public service entrypoint.
        let reconciled = service
            .reconcile_stale_pending_external_download_tasks()
            .expect("reconcile stale external download tasks");
        assert_eq!(reconciled, 1);

        let read_store = service.read_store_handle().expect("read store");
        {
            let store = read_store.lock().expect("lock store");
            let rec = store.load_task_record(&task_id).unwrap().unwrap();
            assert_eq!(rec.runtime.status, insar_core::TaskLifecycleStatus::Failed);
            let dl = store
                .load_download_snapshot(&task_id)
                .expect("download snapshot");
            let failed = dl
                .results
                .iter()
                .find(|r| r.outcome == insar_core::DownloadOutcome::Failed)
                .expect("failed download result recorded");
            let err = failed.failure.as_ref().expect("task error recorded");
            assert_eq!(err.code, "EXTERNAL_DOWNLOAD_BACKGROUND_INTERRUPTED");
            assert!(
                err.retryable,
                "interrupted external direct download must be retryable"
            );
        }

        let _ = service.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconcile_stale_external_direct_multi_scene_with_progress_preserves_completed_sibling() {
        let dir = std::env::temp_dir().join(format!(
            "eostage-ext-direct-reconcile-partial-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let db_path = dir.join("tasks.sqlite3");

        let service = crate::ApplicationService::new(
            crate::ApplicationServiceConfig::business_store(&db_path),
        );
        let reqs = vec![
            PendingExternalDownloadTaskRequest {
                dataset: "aws_sentinel1_grd".to_owned(),
                provider_label: "AWS_SENTINEL1_GRD".to_owned(),
                item_id: "S1A_GRD_PARTIAL_1".to_owned(),
                display_name: "S1A_GRD_PARTIAL_1.tiff".to_owned(),
                acquisition_datetime: Some("2025-01-01T10:00:00Z".to_owned()),
                bbox: Some([116.0, 39.5, 117.0, 40.5]),
                output_root: dir.clone(),
                estimated_bytes: 4096,
                frequencies: Vec::new(),
                datasets: Vec::new(),
                band: None,
                product_level: None,
                cache_key: None,
                mosaic_adjacent_frames: false,
            },
            PendingExternalDownloadTaskRequest {
                dataset: "aws_sentinel1_grd".to_owned(),
                provider_label: "AWS_SENTINEL1_GRD".to_owned(),
                item_id: "S1A_GRD_PARTIAL_2".to_owned(),
                display_name: "S1A_GRD_PARTIAL_2.tiff".to_owned(),
                acquisition_datetime: Some("2025-01-13T10:00:00Z".to_owned()),
                bbox: Some([116.0, 39.5, 117.0, 40.5]),
                output_root: dir.clone(),
                estimated_bytes: 8192,
                frequencies: Vec::new(),
                datasets: Vec::new(),
                band: None,
                product_level: None,
                cache_key: None,
                mosaic_adjacent_frames: false,
            },
        ];
        let payloads = vec![
            serde_json::json!({
                "delivery_mode": "download",
                "open_geodata_request": { "dataset": "aws_sentinel1_grd", "keyword": "pol:VV" }
            })
            .as_object()
            .cloned()
            .expect("payload object"),
            serde_json::json!({
                "delivery_mode": "download",
                "open_geodata_request": { "dataset": "aws_sentinel1_grd", "keyword": "pol:VV" }
            })
            .as_object()
            .cloned()
            .expect("payload object"),
        ];
        let recorded = service
            .record_pending_external_download_batch_with_payloads(&reqs, Some(&payloads))
            .expect("record multi-scene task");
        let task_id = recorded.task_id;

        // Scene 1 completes cleanly (advances download_engine_state.revision >= 1).
        let scene1_path = dir.join("S1A_GRD_PARTIAL_1.tiff");
        std::fs::write(&scene1_path, vec![0x42u8; 4096]).expect("write scene 1");
        service
            .finalize_pending_external_download_batch_item(
                "aws_sentinel1_grd",
                &task_id,
                &insar_core::DownloadItemResult {
                    task_id: task_id.clone(),
                    item_id: "S1A_GRD_PARTIAL_1".to_owned(),
                    outcome: insar_core::DownloadOutcome::Completed,
                    destination: scene1_path,
                    bytes_written: 4096,
                    attempt_count: 1,
                    failure: None,
                    finished_at: "2026-12-22T23:00:00Z".to_owned(),
                },
            )
            .expect("complete scene 1");

        // Scene 2 writes live progress (advances download_engine_state.revision again) before crash.
        service.report_pending_external_download_progress(
            "aws_sentinel1_grd",
            &task_id,
            "S1A_GRD_PARTIAL_2",
            2048,
            Some(8192),
            1024.0,
        );
        let _ = service.shutdown();

        // Simulate app restart: startup() MUST succeed without RevisionConflict or invalid_transition.
        let restarted = crate::ApplicationService::new(
            crate::ApplicationServiceConfig::business_store(&db_path),
        );
        restarted
            .startup()
            .expect("startup reconciliation must succeed after progress writes");

        let read_store = restarted.read_store_handle().expect("read store");
        {
            let store = read_store.lock().expect("lock store");
            let rec = store
                .load_task_record(&task_id)
                .expect("load")
                .expect("exists");
            assert!(
                rec.runtime
                    .completed_item_ids
                    .iter()
                    .any(|id| id == "S1A_GRD_PARTIAL_1"),
                "completed sibling must stay completed"
            );
            assert!(
                rec.runtime
                    .failed_item_ids
                    .iter()
                    .any(|id| id == "S1A_GRD_PARTIAL_2"),
                "in-flight sibling must move to failed"
            );
            let dl = store
                .load_download_snapshot(&task_id)
                .expect("download snapshot");
            let res1 = dl
                .results
                .iter()
                .find(|r| r.item_id == "S1A_GRD_PARTIAL_1")
                .expect("scene 1 result");
            assert_eq!(res1.outcome, insar_core::DownloadOutcome::Completed);
            assert_eq!(res1.bytes_written, 4096);
            let res2 = dl
                .results
                .iter()
                .find(|r| r.item_id == "S1A_GRD_PARTIAL_2")
                .expect("scene 2 result");
            assert_eq!(res2.outcome, insar_core::DownloadOutcome::Failed);
            let err = res2.failure.as_ref().expect("scene 2 error");
            assert_eq!(err.code, "EXTERNAL_DOWNLOAD_BACKGROUND_INTERRUPTED");
            assert!(err.retryable);
        }

        let _ = restarted.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn external_direct_part_file_preserved_on_pause_and_cleaned_on_cancel_and_delete() {
        let dir = std::env::temp_dir().join(format!(
            "eostage-ext-direct-part-cleanup-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let db_path = dir.join("tasks.sqlite3");

        let service = crate::ApplicationService::new(
            crate::ApplicationServiceConfig::business_store(&db_path),
        );
        let reqs = vec![
            PendingExternalDownloadTaskRequest {
                dataset: "aws_sentinel1_grd".to_owned(),
                provider_label: "AWS_SENTINEL1_GRD".to_owned(),
                item_id: "S1A_PART_1".to_owned(),
                display_name: "S1A_PART_1.tiff".to_owned(),
                acquisition_datetime: None,
                bbox: Some([116.0, 39.5, 117.0, 40.5]),
                output_root: dir.clone(),
                estimated_bytes: 4096,
                frequencies: Vec::new(),
                datasets: Vec::new(),
                band: None,
                product_level: None,
                cache_key: None,
                mosaic_adjacent_frames: false,
            },
            PendingExternalDownloadTaskRequest {
                dataset: "aws_sentinel1_grd".to_owned(),
                provider_label: "AWS_SENTINEL1_GRD".to_owned(),
                item_id: "S1A_PART_2".to_owned(),
                display_name: "S1A_PART_2.tiff".to_owned(),
                acquisition_datetime: None,
                bbox: Some([116.0, 39.5, 117.0, 40.5]),
                output_root: dir.clone(),
                estimated_bytes: 4096,
                frequencies: Vec::new(),
                datasets: Vec::new(),
                band: None,
                product_level: None,
                cache_key: None,
                mosaic_adjacent_frames: false,
            },
        ];
        let payloads = vec![
            serde_json::json!({
                "delivery_mode": "download",
                "open_geodata_request": { "dataset": "aws_sentinel1_grd", "keyword": "pol:VV" }
            })
            .as_object()
            .cloned()
            .expect("payload"),
            serde_json::json!({
                "delivery_mode": "download",
                "open_geodata_request": { "dataset": "aws_sentinel1_grd", "keyword": "pol:VV" }
            })
            .as_object()
            .cloned()
            .expect("payload"),
        ];
        let task_id = service
            .record_pending_external_download_batch_with_payloads(&reqs, Some(&payloads))
            .expect("record task")
            .task_id;

        let part1 = dir.join(".S1A_PART_1.tiff.eostage.part");
        let part2 = dir.join(".S1A_PART_2.tiff.eostage.part");
        std::fs::write(&part1, b"partial-1").expect("write part1");
        std::fs::write(&part2, b"partial-2").expect("write part2");
        let meta1 = external_part_meta_path(&dir, &task_id, "S1A_PART_1").expect("meta1");
        let meta2 = external_part_meta_path(&dir, &task_id, "S1A_PART_2").expect("meta2");
        std::fs::create_dir_all(meta1.parent().unwrap()).expect("mkdir meta");
        std::fs::write(
            &meta1,
            serde_json::to_vec(&ExternalPartMetadata {
                part_path: part1.to_string_lossy().into_owned(),
                etag: Some("\"etag-1\"".to_owned()),
                last_modified: None,
            })
            .unwrap(),
        )
        .expect("write meta1");
        std::fs::write(
            &meta2,
            serde_json::to_vec(&ExternalPartMetadata {
                part_path: part2.to_string_lossy().into_owned(),
                etag: Some("\"etag-2\"".to_owned()),
                last_modified: None,
            })
            .unwrap(),
        )
        .expect("write meta2");

        // Pause preserves both .part files and validator sidecars.
        let read_store = service.read_store_handle().expect("read store");
        let rev0 = read_store
            .lock()
            .unwrap()
            .load_task_record(&task_id)
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        service
            .update_download_task(&insar_core::StoreUpdateTaskRequest {
                task_id: task_id.clone(),
                expected_revision: rev0,
                command: insar_core::StoreTaskCommand {
                    kind: insar_core::TaskStateCommandKind::PauseTask,
                    item_ids: vec![],
                },
                event_id: "evt-part-pause".to_owned(),
                occurred_at: "2026-12-23T01:00:00Z".to_owned(),
            })
            .expect("pause task");
        assert!(part1.exists() && meta1.exists());
        assert!(part2.exists() && meta2.exists());

        // Item-level cancel deletes ONLY item 1's .part + meta.
        let rev1 = read_store
            .lock()
            .unwrap()
            .load_task_record(&task_id)
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        service
            .update_download_task(&insar_core::StoreUpdateTaskRequest {
                task_id: task_id.clone(),
                expected_revision: rev1,
                command: insar_core::StoreTaskCommand {
                    kind: insar_core::TaskStateCommandKind::CancelItems,
                    item_ids: vec!["S1A_PART_1".to_owned()],
                },
                event_id: "evt-part-cancel-item-1".to_owned(),
                occurred_at: "2026-12-23T01:01:00Z".to_owned(),
            })
            .expect("cancel item 1");
        assert!(!part1.exists(), "cancelled item .part must be deleted");
        assert!(!meta1.exists(), "cancelled item meta must be deleted");
        assert!(part2.exists(), "sibling .part must stay untouched");

        // Task-level cancel deletes remaining item 2's .part + meta and prunes metadata dir.
        let rev2 = read_store
            .lock()
            .unwrap()
            .load_task_record(&task_id)
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        service
            .update_download_task(&insar_core::StoreUpdateTaskRequest {
                task_id: task_id.clone(),
                expected_revision: rev2,
                command: insar_core::StoreTaskCommand {
                    kind: insar_core::TaskStateCommandKind::CancelTask,
                    item_ids: vec![],
                },
                event_id: "evt-part-cancel-all".to_owned(),
                occurred_at: "2026-12-23T01:02:00Z".to_owned(),
            })
            .expect("cancel paused task");
        assert!(!part2.exists(), "task cancel must remove paused .part");
        assert!(!meta2.exists(), "task cancel must remove paused meta");
        assert!(!dir.join(EXTERNAL_PARTS_META_DIR).exists());

        // History deletion also cleans up any leftover .part + meta on a deleted task.
        std::fs::write(&part2, b"leftover").expect("write leftover part2");
        std::fs::create_dir_all(meta2.parent().unwrap()).expect("mkdir meta2");
        std::fs::write(
            &meta2,
            serde_json::to_vec(&ExternalPartMetadata {
                part_path: part2.to_string_lossy().into_owned(),
                etag: None,
                last_modified: None,
            })
            .unwrap(),
        )
        .expect("write meta2");
        service
            .task_delete_history(task_id.clone())
            .expect("delete cancelled task history");
        assert!(!part2.exists(), "history delete must remove leftover .part");
        assert!(!meta2.exists(), "history delete must remove leftover meta");
        assert!(!dir.join(EXTERNAL_PARTS_META_DIR).exists());

        let _ = service.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn item_level_resume_while_task_paused_and_archived_item_retry_rearm_external_worker() {
        let dir = std::env::temp_dir().join(format!(
            "eostage-ext-direct-item-rearm-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let db_path = dir.join("tasks.sqlite3");

        let service = crate::ApplicationService::new(
            crate::ApplicationServiceConfig::business_store(&db_path),
        );
        let rearmed = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let rearmed_cap = std::sync::Arc::clone(&rearmed);
        service.set_external_download_rearm_hook(std::sync::Arc::new(move |tid| {
            rearmed_cap.lock().unwrap().push(tid.to_owned());
        }));

        let reqs = vec![
            PendingExternalDownloadTaskRequest {
                dataset: "aws_sentinel1_grd".to_owned(),
                provider_label: "AWS_SENTINEL1_GRD".to_owned(),
                item_id: "S1A_REARM_1".to_owned(),
                display_name: "S1A_REARM_1.tiff".to_owned(),
                acquisition_datetime: None,
                bbox: Some([116.0, 39.5, 117.0, 40.5]),
                output_root: dir.clone(),
                estimated_bytes: 4096,
                frequencies: Vec::new(),
                datasets: Vec::new(),
                band: None,
                product_level: None,
                cache_key: None,
                mosaic_adjacent_frames: false,
            },
            PendingExternalDownloadTaskRequest {
                dataset: "aws_sentinel1_grd".to_owned(),
                provider_label: "AWS_SENTINEL1_GRD".to_owned(),
                item_id: "S1A_REARM_2".to_owned(),
                display_name: "S1A_REARM_2.tiff".to_owned(),
                acquisition_datetime: None,
                bbox: Some([116.0, 39.5, 117.0, 40.5]),
                output_root: dir.clone(),
                estimated_bytes: 4096,
                frequencies: Vec::new(),
                datasets: Vec::new(),
                band: None,
                product_level: None,
                cache_key: None,
                mosaic_adjacent_frames: false,
            },
        ];
        let payloads = vec![
            serde_json::json!({
                "delivery_mode": "download",
                "open_geodata_request": { "dataset": "aws_sentinel1_grd", "keyword": "pol:VV" }
            })
            .as_object()
            .cloned()
            .expect("payload"),
            serde_json::json!({
                "delivery_mode": "download",
                "open_geodata_request": { "dataset": "aws_sentinel1_grd", "keyword": "pol:VV" }
            })
            .as_object()
            .cloned()
            .expect("payload"),
        ];
        let task_id = service
            .record_pending_external_download_batch_with_payloads(&reqs, Some(&payloads))
            .expect("record task")
            .task_id;
        let read_store = service.read_store_handle().expect("read store");

        // (a) Item-level Resume while task_paused == true must re-arm worker.
        let rev0 = read_store
            .lock()
            .unwrap()
            .load_task_record(&task_id)
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        service
            .update_download_task(&insar_core::StoreUpdateTaskRequest {
                task_id: task_id.clone(),
                expected_revision: rev0,
                command: insar_core::StoreTaskCommand {
                    kind: insar_core::TaskStateCommandKind::PauseTask,
                    item_ids: vec![],
                },
                event_id: "evt-rearm-pause".to_owned(),
                occurred_at: "2026-12-23T01:05:00Z".to_owned(),
            })
            .expect("pause task");
        let rev_paused = read_store
            .lock()
            .unwrap()
            .load_task_record(&task_id)
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        service
            .task_item_action(
                task_id.clone(),
                Some(rev_paused),
                "S1A_REARM_1".to_owned(),
                crate::UnifiedTaskItemAction::Resume,
            )
            .expect("item resume while task_paused");
        assert_eq!(
            rearmed.lock().unwrap().as_slice(),
            std::slice::from_ref(&task_id),
            "item-level Resume while task_paused must invoke external_download_rearm_hook"
        );

        // (b) Item-level Retry on an auto-archived Failed task must re-arm worker.
        rearmed.lock().unwrap().clear();
        service
            .reconcile_stale_pending_external_download_tasks()
            .expect("mark stale task failed");
        let _ = service.task_overview().expect("auto-archive failed task");
        let rev_failed = read_store
            .lock()
            .unwrap()
            .load_task_record(&task_id)
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        service
            .task_item_action(
                task_id.clone(),
                Some(rev_failed),
                "S1A_REARM_1".to_owned(),
                crate::UnifiedTaskItemAction::Retry,
            )
            .expect("item retry on archived failed task");
        assert_eq!(
            rearmed.lock().unwrap().as_slice(),
            std::slice::from_ref(&task_id),
            "item-level Retry on archived failed task must invoke external_download_rearm_hook"
        );

        let _ = service.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn external_direct_distinct_polarization_payloads_are_not_deduplicated() {
        let dir = std::env::temp_dir().join(format!(
            "eostage-ext-direct-pol-dedup-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let db_path = dir.join("tasks.sqlite3");

        let service = crate::ApplicationService::new(
            crate::ApplicationServiceConfig::business_store(&db_path),
        );
        let base_req = vec![PendingExternalDownloadTaskRequest {
            dataset: "aws_sentinel1_grd".to_owned(),
            provider_label: "AWS_SENTINEL1_GRD".to_owned(),
            item_id: "S1A_POL_SCENE".to_owned(),
            display_name: "S1A_POL_SCENE.tiff".to_owned(),
            acquisition_datetime: Some("2025-01-01T10:00:00Z".to_owned()),
            bbox: Some([116.0, 39.5, 117.0, 40.5]),
            output_root: dir.clone(),
            estimated_bytes: 4096,
            frequencies: Vec::new(),
            datasets: Vec::new(),
            band: None,
            product_level: None,
            cache_key: None,
            mosaic_adjacent_frames: false,
        }];
        let vv_payload = vec![serde_json::json!({
            "delivery_mode": "download",
            "open_geodata_request": {
                "dataset": "aws_sentinel1_grd",
                "keyword": "2025-01-01..2025-01-02|pol:VV|download",
                "output_path": dir.to_string_lossy()
            }
        })
        .as_object()
        .cloned()
        .expect("vv payload")];
        let vh_payload = vec![serde_json::json!({
            "delivery_mode": "download",
            "open_geodata_request": {
                "dataset": "aws_sentinel1_grd",
                "keyword": "2025-01-01..2025-01-02|pol:VH|download",
                "output_path": dir.to_string_lossy()
            }
        })
        .as_object()
        .cloned()
        .expect("vh payload")];

        let rec_vv = service
            .record_pending_external_download_batch_with_payloads(&base_req, Some(&vv_payload))
            .expect("record VV");
        assert!(!rec_vv.already_recorded);

        let rec_vh = service
            .record_pending_external_download_batch_with_payloads(&base_req, Some(&vh_payload))
            .expect("record VH");
        assert!(
            !rec_vh.already_recorded,
            "VH download of the same scene must not deduplicate against VV"
        );
        assert_ne!(rec_vv.task_id, rec_vh.task_id);

        let rec_vv_dup = service
            .record_pending_external_download_batch_with_payloads(&base_req, Some(&vv_payload))
            .expect("re-record VV");
        assert!(
            rec_vv_dup.already_recorded,
            "identical VV download must still deduplicate"
        );
        assert_eq!(rec_vv_dup.task_id, rec_vv.task_id);

        let _ = service.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn long_external_item_id_is_not_double_canonicalized_on_progress_or_finalization() {
        let dir = std::env::temp_dir().join(format!(
            "eostage-ext-long-item-id-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let db_path = dir.join("tasks.sqlite3");

        let service = crate::ApplicationService::new(
            crate::ApplicationServiceConfig::business_store(&db_path),
        );
        let raw_item_1 = format!("S1A_IW_GRDH_1SDV_20250101T000000_{}", "A".repeat(80));
        let raw_item_2 = format!("S1A_IW_GRDH_1SDV_20250102T000000_{}", "B".repeat(80));
        assert!(raw_item_1.len() > 96 && raw_item_2.len() > 96);

        let reqs = vec![
            PendingExternalDownloadTaskRequest {
                dataset: "aws_sentinel1_grd".to_owned(),
                provider_label: "AWS_SENTINEL1_GRD".to_owned(),
                item_id: raw_item_1.clone(),
                display_name: "long_1.tiff".to_owned(),
                acquisition_datetime: Some("2025-01-01T00:00:00Z".to_owned()),
                bbox: Some([116.0, 39.5, 117.0, 40.5]),
                output_root: dir.clone(),
                estimated_bytes: 8192,
                frequencies: Vec::new(),
                datasets: Vec::new(),
                band: None,
                product_level: None,
                cache_key: None,
                mosaic_adjacent_frames: false,
            },
            PendingExternalDownloadTaskRequest {
                dataset: "aws_sentinel1_grd".to_owned(),
                provider_label: "AWS_SENTINEL1_GRD".to_owned(),
                item_id: raw_item_2.clone(),
                display_name: "long_2.tiff".to_owned(),
                acquisition_datetime: Some("2025-01-02T00:00:00Z".to_owned()),
                bbox: Some([116.0, 39.5, 117.0, 40.5]),
                output_root: dir.clone(),
                estimated_bytes: 8192,
                frequencies: Vec::new(),
                datasets: Vec::new(),
                band: None,
                product_level: None,
                cache_key: None,
                mosaic_adjacent_frames: false,
            },
        ];
        let recorded = service
            .record_pending_external_download_batch_with_payloads(&reqs, None)
            .expect("record long item id batch");
        let task_id = recorded.task_id;
        let plan = service
            .load_external_background_resume_plan(&task_id)
            .expect("load resume plan")
            .expect("plan present");
        assert_eq!(plan.items.len(), 2);
        let stored_id_1 = plan.items[0].item_id.clone();
        let stored_id_2 = plan.items[1].item_id.clone();
        assert_eq!(stored_id_1.len(), 113, "expected 96 + '_' + 16-hex digest");
        assert_eq!(stored_id_2.len(), 113, "expected 96 + '_' + 16-hex digest");
        assert_ne!(
            canonical_external_item_id(&stored_id_1, "aws_sentinel1_grd"),
            stored_id_1,
            "sanity check: raw second canonicalization would mutate the stored ID"
        );

        // Progress reporting with the stored canonical ID must update the real item.
        service.report_pending_external_download_progress(
            "aws_sentinel1_grd",
            &task_id,
            &stored_id_1,
            4096,
            Some(8192),
            2048.0,
        );
        {
            let read_store = service.read_store_handle().expect("read store");
            let store = read_store.lock().expect("lock store");
            let dl = store
                .load_download_snapshot(&task_id)
                .expect("download snapshot");
            assert_eq!(
                dl.progress
                    .iter()
                    .find(|p| p.item_id == stored_id_1)
                    .map(|p| p.bytes_completed),
                Some(4096),
                "progress must bind to the stored canonical item_id without re-hashing"
            );
        }

        // Single-item finalization with stored canonical ID must succeed.
        let file1 = dir.join("long_1.tiff");
        std::fs::write(&file1, vec![0x11u8; 8192]).expect("write file1");
        let res1 = insar_core::DownloadItemResult {
            task_id: task_id.clone(),
            item_id: stored_id_1.clone(),
            outcome: insar_core::DownloadOutcome::Completed,
            destination: file1,
            bytes_written: 8192,
            attempt_count: 1,
            failure: None,
            finished_at: "2026-12-23T04:00:00Z".to_owned(),
        };
        assert!(service
            .finalize_pending_external_download_batch_item("aws_sentinel1_grd", &task_id, &res1)
            .expect("finalize item 1"));

        // Batch finalization with stored canonical ID must also succeed for item 2.
        let file2 = dir.join("long_2.tiff");
        std::fs::write(&file2, vec![0x22u8; 8192]).expect("write file2");
        let res2 = insar_core::DownloadItemResult {
            task_id: task_id.clone(),
            item_id: stored_id_2.clone(),
            outcome: insar_core::DownloadOutcome::Completed,
            destination: file2,
            bytes_written: 8192,
            attempt_count: 1,
            failure: None,
            finished_at: "2026-12-23T04:01:00Z".to_owned(),
        };
        assert!(service
            .finalize_pending_external_download_batch(&task_id, &[res1, res2], 100)
            .expect("finalize batch"));

        let read_store = service.read_store_handle().expect("read store");
        let store = read_store.lock().expect("lock store");
        let task = store
            .load_task_record(&task_id)
            .expect("load task")
            .expect("task exists");
        assert_eq!(task.runtime.status, TaskLifecycleStatus::Completed);
        assert!(task.runtime.completed_item_ids.contains(&stored_id_1));
        assert!(task.runtime.completed_item_ids.contains(&stored_id_2));
        drop(store);

        let _ = service.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn provider_routed_rearm_hook_isolated_from_fallback_and_delete_emits_before_row_removal() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;

        let dir = std::env::temp_dir().join(format!(
            "test_ext_provider_rearm_{}_{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("tempdir");
        let store_path = dir.join("tasks.sqlite3");

        let service = Arc::new(ApplicationService::new(
            ApplicationServiceConfig::business_store(store_path),
        ));
        service.startup().expect("service startup");

        let fallback_calls = Arc::new(AtomicUsize::new(0));
        let xyz_calls = Arc::new(AtomicUsize::new(0));
        let resume_control_signals = Arc::new(AtomicUsize::new(0));
        let delete_saw_output_spec = Arc::new(AtomicBool::new(false));

        // Register fallback hook first (simulating legacy geodata hook).
        let fallback_counter = Arc::clone(&fallback_calls);
        service.set_external_download_rearm_hook(Arc::new(move |_task_id| {
            fallback_counter.fetch_add(1, Ordering::SeqCst);
        }));

        // Register provider-routed hook exclusively for `open_geodata.xyz_tiles`.
        let xyz_counter = Arc::clone(&xyz_calls);
        service.register_external_download_rearm_hook_for_provider(
            "open_geodata.xyz_tiles",
            Arc::new(move |_task_id| {
                xyz_counter.fetch_add(1, Ordering::SeqCst);
            }),
        );

        let resume_counter = Arc::clone(&resume_control_signals);
        let delete_seen = Arc::clone(&delete_saw_output_spec);
        let svc_weak = Arc::downgrade(&service);
        service.set_external_download_control_hook(Arc::new(move |task_id, sig| match sig {
            ExternalDownloadControlSignal::Resume => {
                resume_counter.fetch_add(1, Ordering::SeqCst);
            }
            ExternalDownloadControlSignal::Delete => {
                if let Some(svc) = svc_weak.upgrade() {
                    if let Ok(Some(plan)) = svc.load_external_background_task_output_spec(task_id) {
                        if plan.dataset == "xyz_tiles" {
                            delete_seen.store(true, Ordering::SeqCst);
                        }
                    }
                }
            }
            _ => {}
        }));

        let req = PendingExternalDownloadTaskRequest {
            dataset: "xyz_tiles".to_owned(),
            provider_label: "XYZ Tiles (osm)".to_owned(),
            item_id: "xyz-provider-test-item".to_owned(),
            display_name: "XYZ Provider Routing Test".to_owned(),
            acquisition_datetime: None,
            bbox: Some([114.0, 30.0, 114.2, 30.2]),
            output_root: dir.clone(),
            estimated_bytes: 16384,
            frequencies: Vec::new(),
            datasets: vec!["pmtiles".to_owned()],
            band: None,
            product_level: None,
            cache_key: Some("fp-provider-test".to_owned()),
            mosaic_adjacent_frames: false,
        };
        let recorded = service
            .record_pending_external_download_batch_with_payloads(std::slice::from_ref(&req), None)
            .expect("record pending xyz task");
        let task_id = recorded.task_id;

        // Task-level Pause -> Resume must dispatch ONLY to xyz provider hook, never fallback.
        let paused = service
            .task_action(
                task_id.clone(),
                recorded.revision,
                crate::UnifiedTaskAction::Pause,
            )
            .expect("pause task");
        let resumed = service
            .task_action(
                task_id.clone(),
                paused.revision,
                crate::UnifiedTaskAction::Resume,
            )
            .expect("resume task");
        assert_eq!(xyz_calls.load(Ordering::SeqCst), 1);
        assert_eq!(fallback_calls.load(Ordering::SeqCst), 0);
        assert!(resume_control_signals.load(Ordering::SeqCst) >= 1);

        // Item-level Resume from Paused must also emit ControlSignal::Resume and route exclusively.
        let paused2 = service
            .task_action(
                task_id.clone(),
                resumed.revision,
                crate::UnifiedTaskAction::Pause,
            )
            .expect("pause task 2");
        let before_item_resume_ctrl = resume_control_signals.load(Ordering::SeqCst);
        let plan = service
            .load_external_background_task_output_spec(&task_id)
            .expect("load output spec")
            .expect("plan present");
        let stored_item_id = plan.items[0].item_id.clone();
        let resumed2 = service
            .task_item_action(
                task_id.clone(),
                Some(paused2.revision),
                stored_item_id,
                crate::UnifiedTaskItemAction::Resume,
            )
            .expect("item resume");
        assert_eq!(xyz_calls.load(Ordering::SeqCst), 2);
        assert_eq!(fallback_calls.load(Ordering::SeqCst), 0);
        assert!(
            resume_control_signals.load(Ordering::SeqCst) > before_item_resume_ctrl,
            "item-level Resume must emit ExternalDownloadControlSignal::Resume"
        );

        // Cancel task, then verify late finalize safely handles directory outputs:
        // 1) Owned raw folder (with verified EOStage ownership marker) cleans up zoom subdirs,
        //    marker, and empty root cleanly.
        let _cancelled = service
            .task_action(
                task_id.clone(),
                resumed2.revision,
                crate::UnifiedTaskAction::Cancel,
            )
            .expect("cancel task");
        let raw_dir = dir.join("late_cancelled_raw_tiles");
        std::fs::create_dir_all(raw_dir.join("10/1")).expect("create raw dir");
        std::fs::write(raw_dir.join("10/1/2.png"), b"png").expect("write dummy tile");
        std::fs::write(
            raw_dir.join(RAW_FOLDER_META_FILENAME),
            r#"{"resume_fingerprint":"fp-provider-test","owned_by_eostage":true}"#,
        )
        .expect("write ownership marker");
        let finalized = service
            .finalize_pending_external_download_task(&req, &task_id, &raw_dir, 3, 50)
            .expect("late finalize on cancelled owned raw dir");
        assert!(finalized.is_none());
        assert!(
            !raw_dir.exists(),
            "late finalize on cancelled owned raw dir must remove staged tiles and empty dir"
        );

        // 2) Existing non-empty directory WITHOUT EOStage ownership marker must preserve
        //    ALL pre-existing foreign user files.
        let foreign_dir = dir.join("existing_user_folder");
        std::fs::create_dir_all(foreign_dir.join("10/1")).expect("create foreign dir");
        std::fs::write(foreign_dir.join("user_notes.txt"), b"important user data")
            .expect("write foreign file");
        std::fs::write(foreign_dir.join("10/1/2.png"), b"png").expect("write tile");
        let finalized_foreign = service
            .finalize_pending_external_download_task(&req, &task_id, &foreign_dir, 3, 50)
            .expect("late finalize on non-owned dir must succeed without deleting foreign files");
        assert!(finalized_foreign.is_none());
        assert!(
            foreign_dir.join("user_notes.txt").is_file(),
            "foreign user file must be 100% preserved on late cancel"
        );
        assert_eq!(
            std::fs::read(foreign_dir.join("user_notes.txt")).expect("read foreign file"),
            b"important user data"
        );

        // 3) Owned raw folder that also contains a foreign file must delete only numeric
        //    zoom subdirs (0..=26) + marker and preserve the foreign file.
        let mixed_dir = dir.join("owned_with_foreign");
        std::fs::create_dir_all(mixed_dir.join("10/1")).expect("create mixed zoom dir");
        std::fs::write(mixed_dir.join("10/1/2.png"), b"png").expect("write staged tile");
        std::fs::write(mixed_dir.join("keep_me.txt"), b"keep").expect("write foreign file");
        std::fs::write(
            mixed_dir.join(RAW_FOLDER_META_FILENAME),
            r#"{"resume_fingerprint":"fp-provider-test","owned_by_eostage":true}"#,
        )
        .expect("write ownership marker");
        let finalized_mixed = service
            .finalize_pending_external_download_task(&req, &task_id, &mixed_dir, 3, 50)
            .expect("late finalize on mixed owned dir");
        assert!(finalized_mixed.is_none());
        assert!(!mixed_dir.join("10").exists());
        assert!(!mixed_dir.join(RAW_FOLDER_META_FILENAME).exists());
        assert!(
            mixed_dir.join("keep_me.txt").is_file(),
            "foreign file inside owned dir must still be preserved"
        );

        // 4) Explicitly empty directory without marker is removed cleanly.
        let empty_dir = dir.join("empty_cancelled_dir");
        std::fs::create_dir_all(&empty_dir).expect("create empty dir");
        let finalized_empty = service
            .finalize_pending_external_download_task(&req, &task_id, &empty_dir, 0, 10)
            .expect("late finalize on empty dir");
        assert!(finalized_empty.is_none());
        assert!(!empty_dir.exists());

        // 5) Accepted finalization on an owned raw folder removes the marker file afterward
        //    while keeping the tile outputs intact.
        let ok_rec = service
            .record_pending_external_download_batch_with_payloads(std::slice::from_ref(&req), None)
            .expect("record second task");
        let accepted_dir = dir.join("accepted_owned_raw_tiles");
        std::fs::create_dir_all(accepted_dir.join("8/1")).expect("create accepted raw dir");
        std::fs::write(accepted_dir.join("8/1/2.png"), b"png").expect("write tile");
        std::fs::write(
            accepted_dir.join(RAW_FOLDER_META_FILENAME),
            r#"{"resume_fingerprint":"fp-provider-test","owned_by_eostage":true}"#,
        )
        .expect("write marker");
        let accepted = service
            .finalize_pending_external_download_task(&req, &ok_rec.task_id, &accepted_dir, 3, 25)
            .expect("finalize accepted raw dir");
        assert!(accepted.is_some());
        assert!(accepted_dir.join("8/1/2.png").is_file());
        assert!(
            !accepted_dir.join(RAW_FOLDER_META_FILENAME).exists(),
            "ownership marker must be removed cleanly after DB acceptance"
        );

        // Delete history must fire ControlSignal::Delete BEFORE row removal.
        service
            .task_delete_history(task_id.clone())
            .expect("delete download history");
        assert!(
            delete_saw_output_spec.load(Ordering::SeqCst),
            "Delete control hook must see task output spec before SQLite row deletion"
        );

        let _ = service.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cleanup_external_part_removes_eostage_stage_and_part_artifacts() {
        let dir =
            std::env::temp_dir().join(format!("eostage_ext_stage_cleanup_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let staging = dir.join(".scene.abc123.eostage-stage");
        let part_file = insar_download::part_path(&staging);
        let seg_file = dir.join(format!(
            "{}.seg-0",
            part_file.file_name().unwrap().to_string_lossy()
        ));
        assert!(is_safe_external_part_path_under_root(&dir, &staging));
        assert!(is_safe_external_part_path_under_root(&dir, &part_file));
        assert!(!is_safe_external_part_path_under_root(
            &dir,
            &dir.join("scene.tif")
        ));

        std::fs::write(&staging, b"stage").unwrap();
        std::fs::write(&part_file, b"part").unwrap();
        std::fs::write(&seg_file, b"seg0").unwrap();

        let meta_path = external_part_meta_path(&dir, "task-stage", "item-1").unwrap();
        std::fs::create_dir_all(meta_path.parent().unwrap()).unwrap();
        let meta = ExternalPartMetadata {
            part_path: staging.to_string_lossy().into_owned(),
            etag: None,
            last_modified: None,
        };
        std::fs::write(&meta_path, serde_json::to_vec(&meta).unwrap()).unwrap();

        cleanup_external_part_for_item(&dir, "task-stage", "item-1");
        assert!(!staging.exists(), ".eostage-stage must be cleaned up");
        assert!(
            !part_file.exists(),
            ".eostage-stage.part must be cleaned up"
        );
        assert!(!seg_file.exists(), ".seg-0 fragment must be cleaned up");
        assert!(!meta_path.exists(), "metadata file must be cleaned up");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
