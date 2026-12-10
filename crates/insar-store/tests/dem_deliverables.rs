//! DEM deliverable truth: a completed DEM item records every file it actually
//! wrote, and the task page projects that truth to the frontend.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use insar_core::{
    DownloadLayout, FrozenSearchBatch, SearchWorkbenchState, SnapshotItem, StoreCreateTaskRequest,
    StoreSearchBatchRequest, StoreTaskPageRequest,
};
use insar_store::{StoreTaskDemDeliverable, StoreTaskDemDeliverablesRequest, TaskStore};
use serde_json::{json, Map};

static NEXT_TEMP_DB_ID: AtomicU64 = AtomicU64::new(0);

struct TempDatabase(PathBuf);

impl TempDatabase {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let seq = NEXT_TEMP_DB_ID.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!(
            "insar-dem-deliverables-{}-{nonce}-{seq}.sqlite3",
            std::process::id()
        )))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDatabase {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{}", self.0.display(), suffix));
        }
    }
}

fn dem_item(item_id: &str) -> SnapshotItem {
    SnapshotItem {
        item_id: item_id.to_owned(),
        provider_id: "compat.dem".to_owned(),
        display_name: format!("{item_id}.tif"),
        acquisition_datetime: None,
        footprint_geojson: None,
        metadata: Map::new(),
        payload: Map::new(),
        asset_access: None,
        execution_policy: None,
    }
}

fn seed_dem_task(store: &mut TaskStore, output_root: &Path) -> String {
    let batch_id = "dem-deliverables-batch";
    let task_id = "dem-deliverables-task";
    store
        .save_search_batch(&StoreSearchBatchRequest {
            activate_workbench: true,
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: batch_id.to_owned(),
                provider_id: "compat.dem".to_owned(),
                created_at: "2026-12-31T00:00:00Z".to_owned(),
                aoi_name: "DEM AOI".to_owned(),
                aoi_geojson: Some(
                    json!({
                        "type": "Polygon",
                        "coordinates": [[[100, 30], [101, 30], [101, 31], [100, 31], [100, 30]]]
                    })
                    .as_object()
                    .expect("polygon")
                    .clone(),
                ),
                query: Map::new(),
                search_stats: None,
                candidates: vec![dem_item("dem-deliverable-item")],
            },
            workbench: SearchWorkbenchState {
                batch_id: batch_id.to_owned(),
                checked_item_ids: vec![],
                page_index: 0,
                page_size: 100,
                revision: 0,
            },
        })
        .expect("save batch");
    store
        .create_task(&StoreCreateTaskRequest {
            task_id: task_id.to_owned(),
            batch_id: batch_id.to_owned(),
            selected_item_ids: vec!["dem-deliverable-item".to_owned()],
            checked_item_ids: vec![],
            page_index: 0,
            page_size: 100,
            output_root: output_root.join("dem-output"),
            layout: DownloadLayout::Direct,
            concurrency: 1,
            created_at: "2026-12-31T00:00:01Z".to_owned(),
        })
        .expect("create DEM task");
    task_id.to_owned()
}

fn deliverables() -> Vec<StoreTaskDemDeliverable> {
    let raw = "/tmp/insar-dem-deliverable/raw_dem.tif";
    let ellipsoid = "/tmp/insar-dem-deliverable/ellipsoid_dem.tif";
    let sarscape = "/tmp/insar-dem-deliverable/sarscape_dem";
    vec![
        StoreTaskDemDeliverable {
            role: "raw_dem".to_owned(),
            path: raw.to_owned(),
            size_bytes: 10,
        },
        StoreTaskDemDeliverable {
            role: "ellipsoid_dem".to_owned(),
            path: ellipsoid.to_owned(),
            size_bytes: 15,
        },
        StoreTaskDemDeliverable {
            role: "sarscape_dem".to_owned(),
            path: sarscape.to_owned(),
            size_bytes: 20,
        },
        StoreTaskDemDeliverable {
            role: "sarscape_hdr".to_owned(),
            path: format!("{sarscape}.hdr"),
            size_bytes: 2,
        },
        StoreTaskDemDeliverable {
            role: "sarscape_sml".to_owned(),
            path: format!("{sarscape}.sml"),
            size_bytes: 3,
        },
    ]
}

#[test]
fn completed_dem_item_records_and_projects_every_deliverable() {
    let database = TempDatabase::new();
    let output_root = database.path().parent().expect("parent");
    let mut store = TaskStore::open(database.path()).expect("open store");
    let task_id = seed_dem_task(&mut store, output_root);
    store
        .record_task_dem_deliverables(&StoreTaskDemDeliverablesRequest {
            task_id: task_id.clone(),
            item_id: "dem-deliverable-item".to_owned(),
            deliverables: deliverables(),
            occurred_at: "2026-12-31T00:00:02Z".to_owned(),
        })
        .expect("record DEM deliverables");

    let page = store
        .load_task_page(&StoreTaskPageRequest {
            task_id: task_id.clone(),
            expected_revision: 2,
            page_index: 0,
            page_size: 50,
        })
        .expect("DEM task page");
    let item = &page.items[0];
    let projected = item
        .item
        .metadata
        .get("dem_deliverables")
        .expect("DEM deliverables are projected into the task page");
    let projected: Vec<StoreTaskDemDeliverable> =
        serde_json::from_value(projected.clone()).expect("projected DEM deliverables deserialize");
    assert_eq!(projected.len(), 5);
    assert_eq!(projected[0].role, "raw_dem");
    assert_eq!(projected[0].size_bytes, 10);
    assert_eq!(projected[4].role, "sarscape_sml");
    assert_eq!(
        projected[4].path,
        "/tmp/insar-dem-deliverable/sarscape_dem.sml"
    );
    assert_eq!(projected[4].size_bytes, 3);
    assert_eq!(item.status, insar_core::DownloadItemStatus::Queued);
}

#[test]
fn repeat_recording_replaces_rather_than_duplicates() {
    let database = TempDatabase::new();
    let output_root = database.path().parent().expect("parent");
    let mut store = TaskStore::open(database.path()).expect("open store");
    let task_id = seed_dem_task(&mut store, output_root);
    let request = StoreTaskDemDeliverablesRequest {
        task_id: task_id.clone(),
        item_id: "dem-deliverable-item".to_owned(),
        occurred_at: "2026-12-31T00:00:02Z".to_owned(),
        deliverables: vec![StoreTaskDemDeliverable {
            role: "raw_dem".to_owned(),
            path: "/tmp/insar-dem-deliverable/raw_dem.tif".to_owned(),
            size_bytes: 42,
        }],
    };
    store
        .record_task_dem_deliverables(&request)
        .expect("first recording");
    store
        .record_task_dem_deliverables(&request)
        .expect("repeat recording");
    let page = store
        .load_task_page(&StoreTaskPageRequest {
            task_id: task_id.clone(),
            expected_revision: 3,
            page_index: 0,
            page_size: 50,
        })
        .expect("DEM task page");
    let projected: Vec<StoreTaskDemDeliverable> = serde_json::from_value(
        page.items[0]
            .item
            .metadata
            .get("dem_deliverables")
            .expect("DEM deliverables are projected")
            .clone(),
    )
    .expect("projected DEM deliverables deserialize");
    assert_eq!(projected.len(), 1);
    assert_eq!(projected[0].size_bytes, 42);
}

#[test]
fn rejects_unknown_items_and_invalid_roles() {
    let database = TempDatabase::new();
    let output_root = database.path().parent().expect("parent");
    let mut store = TaskStore::open(database.path()).expect("open store");
    let task_id = seed_dem_task(&mut store, output_root);

    let error = store
        .record_task_dem_deliverables(&StoreTaskDemDeliverablesRequest {
            task_id: task_id.clone(),
            item_id: "unknown-item".to_owned(),
            occurred_at: "2026-12-31T00:00:02Z".to_owned(),
            deliverables: deliverables(),
        })
        .unwrap_err();
    assert!(format!("{error:?}").contains("not part of the task"));

    let invalid_role = StoreTaskDemDeliverablesRequest {
        task_id,
        item_id: "dem-deliverable-item".to_owned(),
        occurred_at: "2026-12-31T00:00:02Z".to_owned(),
        deliverables: vec![StoreTaskDemDeliverable {
            role: "thumbnail".to_owned(),
            path: "/tmp/dem.tif".to_owned(),
            size_bytes: 1,
        }],
    }
    .validate()
    .unwrap_err();
    assert!(format!("{invalid_role:?}").contains("role or path"));

    let error = store
        .record_task_dem_deliverables(&StoreTaskDemDeliverablesRequest {
            task_id: "missing-task".to_owned(),
            item_id: "dem-deliverable-item".to_owned(),
            occurred_at: "2026-12-31T00:00:02Z".to_owned(),
            deliverables: deliverables(),
        })
        .unwrap_err();
    assert_eq!(error.code(), "V3_STORE_NOT_FOUND");
}
