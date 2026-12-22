use std::path::PathBuf;

use insar_core::{
    DownloadLayout, FrozenSearchBatch, SearchWorkbenchState, SnapshotItem, StoreCreateTaskRequest,
    StoreSearchBatchRequest,
};
use insar_store::TaskStore;
use serde_json::{json, Map};

#[test]
fn nisar_full_scene_batch_creation_accepts_large_scenes_and_windows_output_root() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let database = std::env::temp_dir().join(format!(
        "insar-nisar-full-scene-task-{}-{nonce}.sqlite3",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&database);
    let mut store = TaskStore::open(&database).expect("open store");

    let candidates = ["RSLC", "GSLC", "GCOV", "GUNW"]
        .into_iter()
        .enumerate()
        .map(|(index, level)| {
            let item_id = format!("NISAR_{level}_FULL_SCENE_{index}");
            let size = 26_000_000_000_u64 + index as u64 * 800_000_000;
            SnapshotItem {
                item_id: item_id.clone(),
                provider_id: "asf.catalog".to_owned(),
                display_name: format!("{item_id}.h5"),
                acquisition_datetime: Some("2026-12-06T22:57:43Z".to_owned()),
                footprint_geojson: None,
                metadata: Map::from_iter([
                    ("dataset".to_owned(), json!("NISAR")),
                    ("product_type".to_owned(), json!(level)),
                    ("release_tier".to_owned(), json!("validated")),
                ]),
                payload: Map::from_iter([
                    (
                        "download_url".to_owned(),
                        json!(format!("https://example.invalid/{item_id}.h5")),
                    ),
                    ("file_size_remote".to_owned(), json!(size)),
                ]),
                asset_access: None,
                execution_policy: None,
            }
        })
        .collect::<Vec<_>>();
    let selected_item_ids = candidates
        .iter()
        .take(2)
        .map(|item| item.item_id.clone())
        .collect::<Vec<_>>();
    let output_root = PathBuf::from(r"E:\GAMMA_test\L_Band");

    store
        .save_search_batch(&StoreSearchBatchRequest {
            activate_workbench: true,
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: "nisar-full-scene-batch".to_owned(),
                provider_id: "asf.catalog".to_owned(),
                created_at: "2026-12-06T22:58:00Z".to_owned(),
                aoi_name: "NISAR full-scene AOI".to_owned(),
                aoi_geojson: None,
                query: Map::from_iter([("dataset".to_owned(), json!("NISAR"))]),
                search_stats: None,
                candidates,
            },
            workbench: SearchWorkbenchState {
                batch_id: "nisar-full-scene-batch".to_owned(),
                checked_item_ids: selected_item_ids.clone(),
                page_index: 0,
                page_size: 24,
                revision: 0,
            },
        })
        .expect("save NISAR batch");

    let task = store
        .create_task(&StoreCreateTaskRequest {
            task_id: "nisar-full-scene-task".to_owned(),
            batch_id: "nisar-full-scene-batch".to_owned(),
            selected_item_ids: selected_item_ids.clone(),
            checked_item_ids: selected_item_ids.clone(),
            page_index: 0,
            page_size: 24,
            output_root: output_root.clone(),
            layout: DownloadLayout::Direct,
            concurrency: 2,
            created_at: "2026-12-06T22:58:01Z".to_owned(),
        })
        .expect("create NISAR full-scene task");

    assert_eq!(task.snapshot.output_root, output_root);
    assert_eq!(task.runtime.selected_item_ids, selected_item_ids);
    assert_eq!(task.runtime.status, insar_core::TaskLifecycleStatus::Queued);

    let projection = store.core_restore(true).expect("core restore projection");
    let summary = projection
        .tasks
        .iter()
        .find(|entry| entry.task_id == "nisar-full-scene-task")
        .expect("projected full-scene NISAR summary");
    assert_eq!(summary.provider_id, "asf.catalog");
    assert_eq!(summary.dataset_id.as_deref(), Some("NISAR"));
    assert_eq!(summary.task_type.as_deref(), Some("nisar_complete"));

    drop(store);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{}", database.display(), suffix));
    }
}
