use insar_core::{
    DownloadItemStatus, DownloadLayout, FrozenSearchBatch, SearchWorkbenchState, SnapshotItem,
    StoreCreateTaskRequest, StoreSearchBatchRequest, TypedError,
};
use insar_store::{StoreBatchPageRequest, TaskStore, STORE_SCHEMA_VERSION};
use rusqlite::Connection;
use serde_json::{json, Map};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(0);
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "sp-source-index-{}-{}.sqlite3",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{}", self.0.display(), suffix));
        }
    }
}

/// Every schema-33 object, dropped to fake a schema-32 Store.
const DROP_V33: &str = "DROP TABLE IF EXISTS task_snapshot_heads; \
     DROP TABLE IF EXISTS task_item_rebinds; DROP TABLE IF EXISTS batch_task_items; \
     DROP TABLE IF EXISTS source_views; DROP TABLE IF EXISTS search_batch_headers;";

fn item(id: &str, source: Option<&str>) -> SnapshotItem {
    let mut metadata = Map::new();
    if let Some(source) = source {
        metadata.insert("source_item_id".to_owned(), json!(source));
    }
    SnapshotItem {
        item_id: id.to_owned(),
        provider_id: "microsoft.planetary-computer".to_owned(),
        display_name: id.to_owned(),
        acquisition_datetime: None,
        footprint_geojson: None,
        metadata,
        payload: Map::new(),
        asset_access: None,
        execution_policy: None,
    }
}

fn batch(id: &str, created_at: &str, collection: &str) -> FrozenSearchBatch {
    FrozenSearchBatch {
        schema_version: 1,
        batch_id: id.to_owned(),
        provider_id: "microsoft.planetary-computer".to_owned(),
        created_at: created_at.to_owned(),
        aoi_name: "fixture".to_owned(),
        aoi_geojson: None,
        query:
            json!({"logical_dataset": "optical.landsat.c2.l2", "native_collection_id": collection})
                .as_object()
                .unwrap()
                .clone(),
        search_stats: None,
        candidates: (0..3).map(|i| item(&format!("item-{i}"), None)).collect(),
    }
}

fn save(store: &mut TaskStore, batch: FrozenSearchBatch) {
    save_with(store, batch, false)
}

fn save_with(store: &mut TaskStore, batch: FrozenSearchBatch, activate_workbench: bool) {
    let batch_id = batch.batch_id.clone();
    store
        .save_search_batch(&StoreSearchBatchRequest {
            batch,
            workbench: SearchWorkbenchState {
                batch_id,
                checked_item_ids: vec![],
                page_index: 0,
                page_size: 3,
                revision: 0,
            },
            activate_workbench,
        })
        .unwrap();
}

fn task_request(task_id: &str, batch_id: &str, selected: &[&str]) -> StoreCreateTaskRequest {
    StoreCreateTaskRequest {
        task_id: task_id.to_owned(),
        batch_id: batch_id.to_owned(),
        selected_item_ids: selected.iter().map(|id| (*id).to_owned()).collect(),
        checked_item_ids: vec![],
        page_index: 0,
        page_size: 3,
        output_root: PathBuf::from("fixture-output"),
        layout: DownloadLayout::Direct,
        concurrency: 1,
        created_at: "2026-01-01T01:00:00Z".to_owned(),
    }
}

fn page(batch_id: &str) -> StoreBatchPageRequest {
    StoreBatchPageRequest {
        batch_id: batch_id.to_owned(),
        revision: 0,
        page: 0,
        page_size: 3,
    }
}

fn fake_v32(path: &PathBuf) {
    let connection = Connection::open(path).unwrap();
    connection
        .execute_batch(&format!("{DROP_V33} PRAGMA user_version = 32;"))
        .unwrap();
}

#[test]
fn v32_store_gains_indexes_and_backfill_is_reentrant() {
    let db = Temp::new();
    {
        let mut store = TaskStore::open(&db.0).unwrap();
        save(
            &mut store,
            batch("old", "2026-01-01T00:00:00Z", "landsat-c2-l2"),
        );
        save(
            &mut store,
            batch("new", "2026-01-02T00:00:00Z", "landsat-c2-l2"),
        );
        // Explicit file tasks are admitted from the active legacy selection.
        save_with(
            &mut store,
            batch("files", "2026-01-01T00:00:00Z", "other"),
            true,
        );
        store
            .create_task(&task_request("direct-task", "old", &["item-1"]))
            .unwrap();
        store
            .create_task_with_explicit_items(
                &task_request("file-task", "files", &["asset-2"]),
                0,
                &["item-2".to_owned()],
                &[item("asset-2", Some("item-2"))],
            )
            .unwrap();
    }
    fake_v32(&db.0);
    {
        let store = TaskStore::open(&db.0).unwrap();
        assert_eq!(store.health().unwrap().schema_version, 47);
        assert_eq!(STORE_SCHEMA_VERSION, 47);
        let tables = store.table_names().unwrap();
        for table in [
            "batch_task_items",
            "search_batch_headers",
            "source_views",
            "task_item_rebinds",
            "task_snapshot_heads",
        ] {
            assert!(tables.iter().any(|name| name == table), "{table}");
        }
        let old = store.load_batch_page(&page("old")).unwrap();
        assert_eq!(old.rows[1].task_id.as_deref(), Some("direct-task"));
        assert_eq!(old.rows[0].task_id, None);
        let files = store.load_batch_page(&page("files")).unwrap();
        assert_eq!(files.rows[2].task_id.as_deref(), Some("file-task"));
        assert_eq!(files.rows[2].item_status, Some(DownloadItemStatus::Queued));
        let headers = store.latest_frozen_batch_headers_per_route().unwrap();
        let landsat = headers
            .iter()
            .filter(|header| header.native_collection_id.as_deref() == Some("landsat-c2-l2"))
            .collect::<Vec<_>>();
        assert_eq!(landsat.len(), 1, "one latest header per route key");
        assert_eq!(landsat[0].batch_id, "new");
        assert_eq!(landsat[0].item_count, 3);
    }
    // Re-entrant: an interrupted or repeated upgrade over existing rows succeeds.
    {
        let connection = Connection::open(&db.0).unwrap();
        connection
            .execute_batch("PRAGMA user_version = 32;")
            .unwrap();
    }
    let store = TaskStore::open(&db.0).unwrap();
    assert_eq!(store.health().unwrap().schema_version, 47);
    let index_rows: i64 = store
        .load_batch_page(&page("old"))
        .unwrap()
        .rows
        .iter()
        .filter(|row| row.task_id.is_some())
        .count() as i64;
    assert_eq!(index_rows, 1);
}

#[test]
fn active_task_lookup_uses_the_reverse_index_for_whole_batch() {
    let db = Temp::new();
    let mut store = TaskStore::open(&db.0).unwrap();
    save(
        &mut store,
        batch("b", "2026-01-01T00:00:00Z", "landsat-c2-l2"),
    );
    store
        .create_task(&task_request("t", "b", &["item-2"]))
        .unwrap();
    let found = store
        .active_task_for_products("b", &["item-2".to_owned()])
        .unwrap()
        .expect("whole-batch reuse");
    assert_eq!(found.snapshot.task_id, "t");
    assert!(store
        .active_task_for_products("b", &["item-0".to_owned()])
        .unwrap()
        .is_none());
}

#[test]
fn source_view_pending_success_and_error_survive_reopen_without_moving_backward() {
    let db = Temp::new();
    let error = TypedError {
        code: "CATALOGUE_TRANSPORT_FAILURE".to_owned(),
        message_zh: "网络或服务暂不可用，请稍后重试检索".to_owned(),
        retryable: true,
        needs_account: None,
        needs_user_confirmation: false,
    };
    {
        let mut store = TaskStore::open(&db.0).unwrap();
        save_with(
            &mut store,
            batch("old", "2026-01-01T00:00:00Z", "landsat-c2-l2"),
            true,
        );
        save_with(
            &mut store,
            batch("new", "2026-01-02T00:00:00Z", "landsat-c2-l2"),
            true,
        );
        let at = "2026-01-03T00:00:00Z";
        store
            .mark_source_view_pending("science.landsat", "req-1", at)
            .unwrap();
        store
            .record_source_view_success("science.landsat", "new", Some("req-1"), at)
            .unwrap();
        // A later success for an older batch never moves the pointer backward.
        store
            .record_source_view_success("science.landsat", "old", None, at)
            .unwrap();
        store
            .mark_source_view_pending("science.landsat", "req-2", at)
            .unwrap();
        store
            .record_source_view_failure("science.landsat", "req-2", &error, at)
            .unwrap();
        store
            .mark_source_view_pending("science.landsat", "req-3", at)
            .unwrap();
        assert!(store
            .record_source_view_success("science.landsat", "missing", None, at)
            .is_err());
    }
    let store = TaskStore::open(&db.0).unwrap();
    let views = store.load_source_views().unwrap();
    assert_eq!(views.len(), 1);
    let view = &views[0];
    assert_eq!(view.resource_id, "science.landsat");
    assert_eq!(view.batch_id.as_deref(), Some("new"));
    assert_eq!(view.item_count, 3);
    assert_eq!(view.searched_at.as_deref(), Some("2026-01-02T00:00:00Z"));
    assert_eq!(view.last_error.as_ref(), Some(&error));
    assert_eq!(view.pending_request_id.as_deref(), Some("req-3"));
    drop(store);
    let mut store = TaskStore::open(&db.0).unwrap();
    store
        .clear_source_view_pending("science.landsat", "req-3", "2026-01-04T00:00:00Z")
        .unwrap();
    let view = store.load_source_views().unwrap().remove(0);
    assert_eq!(view.pending_request_id, None);
    assert_eq!(view.last_error.as_ref(), Some(&error), "cancel keeps error");
}

fn latest_landsat(store: &TaskStore) -> Vec<String> {
    store
        .latest_frozen_batch_headers_per_route()
        .unwrap()
        .into_iter()
        .filter(|header| header.native_collection_id.as_deref() == Some("landsat-c2-l2"))
        .map(|header| header.batch_id)
        .collect()
}

#[test]
fn derived_and_fallback_batches_never_become_source_views() {
    let db = Temp::new();
    let mut store = TaskStore::open(&db.0).unwrap();
    save_with(
        &mut store,
        batch("search", "2026-01-01T00:00:00Z", "landsat-c2-l2"),
        true,
    );
    let mut derived = batch("derived", "2026-01-02T00:00:00Z", "landsat-c2-l2");
    derived
        .query
        .insert("derived_from_batch_id".to_owned(), json!("search"));
    save(&mut store, derived);
    save(
        &mut store,
        batch("batch-fallback-1", "2026-01-03T00:00:00Z", "landsat-c2-l2"),
    );
    assert_eq!(latest_landsat(&store), ["search"]);
    let at = "2026-01-04T00:00:00Z";
    store
        .record_source_view_success("science.landsat", "search", None, at)
        .unwrap();
    for batch_id in ["derived", "batch-fallback-1"] {
        assert!(store
            .record_source_view_success("science.landsat", batch_id, None, at)
            .is_err());
    }
    drop(store);
    let store = TaskStore::open(&db.0).unwrap();
    let view = store.load_source_views().unwrap().remove(0);
    assert_eq!(view.batch_id.as_deref(), Some("search"));
    assert_eq!(view.searched_at.as_deref(), Some("2026-01-01T00:00:00Z"));
}

#[test]
fn backfill_excludes_derived_batches_from_source_views() {
    let db = Temp::new();
    {
        let mut store = TaskStore::open(&db.0).unwrap();
        save(
            &mut store,
            batch("plain", "2026-01-01T00:00:00Z", "landsat-c2-l2"),
        );
        let mut derived = batch("derived", "2026-01-02T00:00:00Z", "landsat-c2-l2");
        derived
            .query
            .insert("derived_from_batch_id".to_owned(), json!("plain"));
        save(&mut store, derived);
    }
    fake_v32(&db.0);
    let store = TaskStore::open(&db.0).unwrap();
    assert_eq!(latest_landsat(&store), ["plain"]);
}

fn user_version(path: &PathBuf) -> i64 {
    Connection::open(path)
        .unwrap()
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

#[test]
fn backfill_skips_undecodable_tasks_and_records_the_count() {
    let db = Temp::new();
    {
        let mut store = TaskStore::open(&db.0).unwrap();
        save(
            &mut store,
            batch("b", "2026-01-01T00:00:00Z", "landsat-c2-l2"),
        );
        store
            .create_task(&task_request("good", "b", &["item-0"]))
            .unwrap();
        store
            .create_task(&task_request("bad", "b", &["item-1"]))
            .unwrap();
    }
    fake_v32(&db.0);
    Connection::open(&db.0)
        .unwrap()
        .execute(
            "UPDATE task_runtime SET state_json = '{\"unexpected\":true}' WHERE task_id = 'bad'",
            [],
        )
        .unwrap();
    assert!(TaskStore::open(&db.0).is_ok());
    assert_eq!(user_version(&db.0), 47);
    let skipped: i64 = Connection::open(&db.0)
        .unwrap()
        .query_row(
            "SELECT skipped_task_count FROM source_index_backfill WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .expect("backfill outcome is recorded");
    assert_eq!(skipped, 1);
}

#[test]
fn backfill_sqlite_error_rolls_the_migration_back() {
    let db = Temp::new();
    {
        let mut store = TaskStore::open(&db.0).unwrap();
        save(
            &mut store,
            batch("b", "2026-01-01T00:00:00Z", "landsat-c2-l2"),
        );
        store
            .create_task(&task_request("task", "b", &["item-0"]))
            .unwrap();
    }
    fake_v32(&db.0);
    Connection::open(&db.0)
        .unwrap()
        .execute_batch(
            "ALTER TABLE task_membership_additions RENAME COLUMN position TO moved_position;",
        )
        .unwrap();
    assert!(
        TaskStore::open(&db.0).is_err(),
        "a database error is not a skipped task"
    );
    assert_eq!(user_version(&db.0), 32, "schema-33 migration rolled back");
}

#[test]
fn record_source_view_success_handles_millis_vs_seconds_z_and_retire_prevents_resurrection() {
    let db = Temp::new();
    {
        let mut store = TaskStore::open(&db.0).unwrap();
        // Seed an older 14-day-old batch and a same-second Z batch (where '.' < 'Z' in ASCII).
        save_with(
            &mut store,
            batch("nisar-14d", "2026-12-04T08:00:00Z", "landsat-c2-l2"),
            true,
        );
        save_with(
            &mut store,
            batch("nisar-sec", "2026-12-18T08:00:00Z", "landsat-c2-l2"),
            true,
        );
        save_with(
            &mut store,
            batch("nisar-ms", "2026-12-18T08:00:00.250Z", "landsat-c2-l2"),
            true,
        );
        store
            .record_source_view_success(
                "science.landsat",
                "nisar-sec",
                None,
                "2026-12-18T08:00:00Z",
            )
            .unwrap();
        store
            .record_source_view_success(
                "science.landsat",
                "nisar-ms",
                None,
                "2026-12-18T08:00:00.300Z",
            )
            .unwrap();
        let view = store.load_source_views().unwrap().remove(0);
        assert_eq!(view.batch_id.as_deref(), Some("nisar-ms"));
        assert_eq!(
            view.searched_at.as_deref(),
            Some("2026-12-18T08:00:00.250Z")
        );

        // Retiring the source view clears the pointer and marks all matching route headers ineligible.
        let route_keys = store.list_view_eligible_route_keys().unwrap();
        assert!(!route_keys.is_empty());
        assert!(store
            .retire_source_view(
                "science.landsat",
                Some("nisar-ms"),
                &route_keys,
                "2026-12-18T09:00:00Z",
                "2026-12-18T09:00:00Z",
            )
            .unwrap());
        let retired = store.load_source_views().unwrap().remove(0);
        assert_eq!(retired.batch_id, None);
        assert_eq!(retired.searched_at, None);
        assert_eq!(retired.item_count, 0);
        assert!(latest_landsat(&store).is_empty());
    }
    let reopened = TaskStore::open(&db.0).unwrap();
    let view = reopened.load_source_views().unwrap().remove(0);
    assert_eq!(view.batch_id, None);
    assert_eq!(view.searched_at, None);
    assert!(latest_landsat(&reopened).is_empty());
}

#[test]
fn record_source_view_success_handles_subsec_nanos_and_timezone_offsets() {
    let db = Temp::new();
    let mut store = TaskStore::open(&db.0).unwrap();
    // +08:00 at 12:00 equals 04:00Z, which is earlier than 08:00Z even though local hour 12 > 08.
    save_with(
        &mut store,
        batch(
            "landsat-plus08-old",
            "2026-12-18T12:00:00+08:00",
            "landsat-c2-l2",
        ),
        true,
    );
    save_with(
        &mut store,
        batch(
            "landsat-utc-ns0",
            "2026-12-18T08:00:00.000100000Z",
            "landsat-c2-l2",
        ),
        true,
    );
    save_with(
        &mut store,
        batch(
            "landsat-utc-ns1",
            "2026-12-18T08:00:00.000100001Z",
            "landsat-c2-l2",
        ),
        true,
    );
    save_with(
        &mut store,
        batch(
            "landsat-minus05-newest",
            "2026-12-18T03:00:01-05:00",
            "landsat-c2-l2",
        ),
        true,
    );

    store
        .record_source_view_success(
            "science.landsat",
            "landsat-plus08-old",
            None,
            "2026-12-18T08:00:00Z",
        )
        .unwrap();
    store
        .record_source_view_success(
            "science.landsat",
            "landsat-utc-ns0",
            None,
            "2026-12-18T08:00:00Z",
        )
        .unwrap();
    assert_eq!(
        store.load_source_views().unwrap()[0].batch_id.as_deref(),
        Some("landsat-utc-ns0")
    );

    // Sub-millisecond nanosecond advancement (100_000ns -> 100_001ns) must win,
    // and regressing back to the 100_000ns batch must be ignored.
    store
        .record_source_view_success(
            "science.landsat",
            "landsat-utc-ns1",
            None,
            "2026-12-18T08:00:00Z",
        )
        .unwrap();
    store
        .record_source_view_success(
            "science.landsat",
            "landsat-utc-ns0",
            None,
            "2026-12-18T08:00:00Z",
        )
        .unwrap();
    assert_eq!(
        store.load_source_views().unwrap()[0].batch_id.as_deref(),
        Some("landsat-utc-ns1")
    );

    // -05:00 at 03:00:01 equals 08:00:01Z, which supersedes 08:00:00.000100001Z.
    store
        .record_source_view_success(
            "science.landsat",
            "landsat-minus05-newest",
            None,
            "2026-12-18T08:00:02Z",
        )
        .unwrap();
    assert_eq!(
        store.load_source_views().unwrap()[0].batch_id.as_deref(),
        Some("landsat-minus05-newest")
    );
}

#[test]
fn retire_source_view_preserves_pending_expected_mismatch_and_newer_batches() {
    let db = Temp::new();
    let mut store = TaskStore::open(&db.0).unwrap();
    save_with(
        &mut store,
        batch("landsat-old-14d", "2026-12-04T08:00:00Z", "landsat-c2-l2"),
        true,
    );
    save_with(
        &mut store,
        batch(
            "landsat-new-today",
            "2026-12-18T17:00:00.000000001+08:00",
            "landsat-c2-l2",
        ),
        true,
    );
    store
        .record_source_view_success(
            "science.landsat",
            "landsat-new-today",
            None,
            "2026-12-18T09:00:01Z",
        )
        .unwrap();
    let route_keys = store.list_view_eligible_route_keys().unwrap();

    // 1. Retiring while expecting an older batch must NOT wipe the newer batch.
    assert!(!store
        .retire_source_view(
            "science.landsat",
            Some("landsat-old-14d"),
            &route_keys,
            "2026-12-18T09:00:05Z",
            "2026-12-18T09:00:05Z",
        )
        .unwrap());
    let view = store.load_source_views().unwrap().remove(0);
    assert_eq!(view.batch_id.as_deref(), Some("landsat-new-today"));
    assert!(latest_landsat(&store)
        .iter()
        .any(|h| h == "landsat-new-today"));

    // 2. Retiring with cutoff earlier than the newer batch (even across offsets & nanos)
    //    must NOT wipe the newer batch.
    assert!(!store
        .retire_source_view(
            "science.landsat",
            None,
            &route_keys,
            "2026-12-18T09:00:00.000000000Z",
            "2026-12-18T09:00:05Z",
        )
        .unwrap());
    assert_eq!(
        store.load_source_views().unwrap()[0].batch_id.as_deref(),
        Some("landsat-new-today")
    );

    // 3. Active pending request prevents retiring even a matching expected batch.
    store
        .mark_source_view_pending("science.landsat", "req-active", "2026-12-18T09:00:02Z")
        .unwrap();
    assert!(!store
        .retire_source_view(
            "science.landsat",
            Some("landsat-new-today"),
            &route_keys,
            "2026-12-18T09:00:10Z",
            "2026-12-18T09:00:10Z",
        )
        .unwrap());
    let pending_view = store.load_source_views().unwrap().remove(0);
    assert_eq!(pending_view.batch_id.as_deref(), Some("landsat-new-today"));
    assert_eq!(
        pending_view.pending_request_id.as_deref(),
        Some("req-active")
    );

    // 4. Invalid timestamp inputs fail closed.
    assert!(store
        .retire_source_view(
            "science.landsat",
            None,
            &route_keys,
            "not-a-timestamp",
            "2026-12-18T09:00:10Z",
        )
        .is_err());
}

#[test]
fn retire_source_view_rejects_cross_resource_batch_when_target_view_is_empty() {
    let db = Temp::new();
    let mut store = TaskStore::open(&db.0).unwrap();

    // Save a view-eligible Sentinel-1 batch on resource B.
    let s1_batch = FrozenSearchBatch {
        schema_version: 1,
        batch_id: "batch-for-sentinel1".to_owned(),
        provider_id: "asf".to_owned(),
        created_at: "2026-12-04T08:00:00Z".to_owned(),
        aoi_name: "fixture".to_owned(),
        aoi_geojson: None,
        query: json!({"logical_dataset": "sentinel-1.slc"})
            .as_object()
            .unwrap()
            .clone(),
        search_stats: None,
        candidates: vec![SnapshotItem {
            item_id: "s1-scene-1".to_owned(),
            provider_id: "asf".to_owned(),
            display_name: "s1-scene-1".to_owned(),
            acquisition_datetime: None,
            footprint_geojson: None,
            metadata: Map::new(),
            payload: Map::new(),
            asset_access: None,
            execution_policy: None,
        }],
    };
    save_with(&mut store, s1_batch, true);
    store
        .record_source_view_success(
            "science.sentinel-1",
            "batch-for-sentinel1",
            None,
            "2026-12-04T08:00:00Z",
        )
        .unwrap();

    // Target resource A has an absent/null source_views row.
    // Retiring resource A with resource B's batch_id (even with empty or A-only route keys)
    // must decline cleanly and leave resource B's batch eligible and intact.
    assert!(!store
        .retire_source_view(
            "science.landsat",
            Some("batch-for-sentinel1"),
            &[],
            "2026-12-18T09:00:00Z",
            "2026-12-18T09:00:00Z",
        )
        .unwrap());

    // Even when resource A already has an empty/null source_views row (pending cancelled, batch=NULL)
    // and valid Landsat route keys exist, passing resource B's batch_id must still decline cleanly.
    save_with(
        &mut store,
        batch("batch-landsat-old", "2026-12-01T08:00:00Z", "landsat-c2-l2"),
        true,
    );
    let landsat_keys: Vec<_> = store
        .list_view_eligible_route_keys()
        .unwrap()
        .into_iter()
        .filter(|key| key.provider_id == "microsoft.planetary-computer")
        .collect();
    store
        .mark_source_view_pending("science.landsat", "req-l8", "2026-12-18T08:50:00Z")
        .unwrap();
    store
        .clear_source_view_pending("science.landsat", "req-l8", "2026-12-18T08:55:00Z")
        .unwrap();
    assert!(!store
        .retire_source_view(
            "science.landsat",
            Some("batch-for-sentinel1"),
            &landsat_keys,
            "2026-12-18T09:00:00Z",
            "2026-12-18T09:00:00Z",
        )
        .unwrap());

    let views = store.load_source_views().unwrap();
    let s1_view = views
        .iter()
        .find(|v| v.resource_id == "science.sentinel-1")
        .unwrap();
    assert_eq!(s1_view.batch_id.as_deref(), Some("batch-for-sentinel1"));
    let eligible_headers = store.latest_frozen_batch_headers_per_route().unwrap();
    assert!(eligible_headers
        .iter()
        .any(|h| h.batch_id == "batch-for-sentinel1"));
    assert!(eligible_headers
        .iter()
        .any(|h| h.batch_id == "batch-landsat-old"));
}

#[test]
fn save_source_view_batch_persists_nisar_lband_across_reopen_without_touching_other_sources() {
    let db = Temp::new();
    let batch = FrozenSearchBatch {
        schema_version: 1,
        batch_id: "batch-view-nisar-l-1".to_owned(),
        provider_id: "asf.nasa.earthdata".to_owned(),
        created_at: "2026-12-19T08:00:00.000Z".to_owned(),
        aoi_name: "Test AOI".to_owned(),
        aoi_geojson: None,
        query: serde_json::json!({
            "resource_id": "science.nisar.l.rslc.provisional.v1",
            "logical_dataset": "sar.nisar.l.rslc.provisional.v1",
            "native_collection_id": "C2853145197-ASF",
            "source_kind": "nisar_products"
        })
        .as_object()
        .unwrap()
        .clone(),
        search_stats: None,
        candidates: vec![insar_core::SnapshotItem {
            item_id: "NISAR_L1_PR_RSLC_037_155_A_013_20261209".to_owned(),
            provider_id: "asf.nasa.earthdata".to_owned(),
            display_name: "NISAR_L1_PR_RSLC_037_155_A_013_20261209.h5".to_owned(),
            acquisition_datetime: Some("2026-12-09T22:31:04Z".to_owned()),
            footprint_geojson: None,
            metadata: serde_json::Map::new(),
            payload: serde_json::Map::new(),
            asset_access: None,
            execution_policy: None,
        }],
    };
    {
        let mut store = TaskStore::open(&db.0).unwrap();
        let saved = store
            .save_source_view_batch(
                "science.nisar.l.rslc.provisional.v1",
                &batch,
                "2026-12-19T08:00:00.000Z",
                None,
                None,
            )
            .unwrap();
        assert_eq!(saved.view.batch_id.as_deref(), Some("batch-view-nisar-l-1"));
        assert_eq!(saved.view.item_count, 1);
        assert!(saved.persisted);

        // Saving a Sentinel-1 view must leave the NISAR L-Band view untouched.
        let s1_batch = FrozenSearchBatch {
            batch_id: "batch-view-s1-1".to_owned(),
            query: serde_json::json!({
                "resource_id": "science.sentinel-1.standard.v1",
                "logical_dataset": "sar.sentinel1.slc.v1",
                "native_collection_id": "C1214470488-ASF"
            })
            .as_object()
            .unwrap()
            .clone(),
            created_at: "2026-12-19T08:01:00.000Z".to_owned(),
            ..batch.clone()
        };
        store
            .save_source_view_batch(
                "science.sentinel-1.standard.v1",
                &s1_batch,
                "2026-12-19T08:01:00.000Z",
                None,
                None,
            )
            .unwrap();
    }

    // Reopen SQLite and confirm NISAR L-Band source_view survived intact.
    let reopened = TaskStore::open(&db.0).unwrap();
    let views = reopened.load_source_views().unwrap();
    let nisar_view = views
        .iter()
        .find(|v| v.resource_id == "science.nisar.l.rslc.provisional.v1")
        .expect("NISAR L-Band source_views row must persist across reopen");
    assert_eq!(nisar_view.batch_id.as_deref(), Some("batch-view-nisar-l-1"));
    assert_eq!(nisar_view.item_count, 1);
    let s1_view = views
        .iter()
        .find(|v| v.resource_id == "science.sentinel-1.standard.v1")
        .expect("Sentinel-1 source_views row must persist");
    assert_eq!(s1_view.batch_id.as_deref(), Some("batch-view-s1-1"));
}

#[test]
fn save_source_view_batch_enforces_non_empty_pending_expected_and_cutoff_guards() {
    let db = Temp::new();
    let mut store = TaskStore::open(&db.0).unwrap();
    let make_batch =
        |batch_id: &str, created_at: &str, candidates: Vec<SnapshotItem>| FrozenSearchBatch {
            schema_version: 1,
            batch_id: batch_id.to_owned(),
            provider_id: "asf.nasa.earthdata".to_owned(),
            created_at: created_at.to_owned(),
            aoi_name: "Test AOI".to_owned(),
            aoi_geojson: None,
            query: json!({
                "resource_id": "science.nisar.l.rslc.provisional.v1",
                "logical_dataset": "sar.nisar.l.rslc.provisional.v1",
                "native_collection_id": "C2853145197-ASF"
            })
            .as_object()
            .unwrap()
            .clone(),
            search_stats: None,
            candidates,
        };
    let item = SnapshotItem {
        item_id: "NISAR_L1_PR_RSLC_GUARD_1".to_owned(),
        provider_id: "asf.nasa.earthdata".to_owned(),
        display_name: "NISAR_L1_PR_RSLC_GUARD_1.h5".to_owned(),
        acquisition_datetime: Some("2026-12-09T22:31:04Z".to_owned()),
        footprint_geojson: None,
        metadata: Map::new(),
        payload: Map::new(),
        asset_access: None,
        execution_policy: None,
    };

    // Empty batch must be rejected before inserting anything.
    assert!(store
        .save_source_view_batch(
            "science.nisar.l.rslc.provisional.v1",
            &make_batch("batch-empty", "2026-12-19T08:00:00Z", vec![]),
            "2026-12-19T08:00:00Z",
            None,
            None,
        )
        .is_err());

    // Valid initial batch advances view.
    let saved = store
        .save_source_view_batch(
            "science.nisar.l.rslc.provisional.v1",
            &make_batch("batch-v1", "2026-12-19T08:00:00Z", vec![item.clone()]),
            "2026-12-19T08:00:00Z",
            None,
            None,
        )
        .unwrap();
    assert_eq!(saved.view.batch_id.as_deref(), Some("batch-v1"));
    assert!(saved.persisted);

    // Mismatched expected_batch_id declines cleanly without overwriting.
    let declined_expected = store
        .save_source_view_batch(
            "science.nisar.l.rslc.provisional.v1",
            &make_batch("batch-v2", "2026-12-19T08:05:00Z", vec![item.clone()]),
            "2026-12-19T08:05:00Z",
            Some("batch-wrong"),
            None,
        )
        .unwrap();
    assert_eq!(declined_expected.view.batch_id.as_deref(), Some("batch-v1"));
    assert!(!declined_expected.persisted);

    // Older cutoff_at declines cleanly without overwriting.
    let declined_cutoff = store
        .save_source_view_batch(
            "science.nisar.l.rslc.provisional.v1",
            &make_batch("batch-v3", "2026-12-19T08:05:00Z", vec![item.clone()]),
            "2026-12-19T08:05:00Z",
            None,
            Some("2026-12-19T07:59:00Z"),
        )
        .unwrap();
    assert_eq!(declined_cutoff.view.batch_id.as_deref(), Some("batch-v1"));
    assert!(!declined_cutoff.persisted);

    // Active pending_request_id declines cleanly without overwriting.
    store
        .mark_source_view_pending(
            "science.nisar.l.rslc.provisional.v1",
            "req-live",
            "2026-12-19T08:06:00Z",
        )
        .unwrap();
    let declined_pending = store
        .save_source_view_batch(
            "science.nisar.l.rslc.provisional.v1",
            &make_batch("batch-v4", "2026-12-19T08:10:00Z", vec![item]),
            "2026-12-19T08:10:00Z",
            None,
            None,
        )
        .unwrap();
    assert_eq!(declined_pending.view.batch_id.as_deref(), Some("batch-v1"));
    assert!(!declined_pending.persisted);
    assert_eq!(
        declined_pending.view.pending_request_id.as_deref(),
        Some("req-live")
    );
}

#[test]
fn save_source_view_batch_rejects_late_saves_after_retirement() {
    let db = Temp::new();
    let mut store = TaskStore::open(&db.0).unwrap();
    let resource_id = "science.nisar.l.rslc.provisional.v1";
    let make_batch = |batch_id: &str, created_at: &str| FrozenSearchBatch {
        schema_version: 1,
        batch_id: batch_id.to_owned(),
        provider_id: "asf.nasa.earthdata".to_owned(),
        created_at: created_at.to_owned(),
        aoi_name: "Test AOI".to_owned(),
        aoi_geojson: None,
        query: json!({
            "resource_id": resource_id,
            "logical_dataset": "sar.nisar.l.rslc.provisional.v1",
            "native_collection_id": "C2853145197-ASF"
        })
        .as_object()
        .unwrap()
        .clone(),
        search_stats: None,
        candidates: vec![SnapshotItem {
            item_id: "NISAR_L1_PR_RSLC_RETIRE_1".to_owned(),
            provider_id: "asf.nasa.earthdata".to_owned(),
            display_name: "NISAR_L1_PR_RSLC_RETIRE_1.h5".to_owned(),
            acquisition_datetime: Some("2026-12-09T22:31:04Z".to_owned()),
            footprint_geojson: None,
            metadata: Map::new(),
            payload: Map::new(),
            asset_access: None,
            execution_policy: None,
        }],
    };

    // Initial save succeeds at 08:00.
    let saved = store
        .save_source_view_batch(
            resource_id,
            &make_batch("batch-old", "2026-12-19T08:00:00Z"),
            "2026-12-19T08:00:00Z",
            None,
            None,
        )
        .unwrap();
    assert_eq!(saved.view.batch_id.as_deref(), Some("batch-old"));
    assert!(saved.persisted);

    // Retire clears batch_id and searched_at and stamps updated_at = 08:05.
    assert!(store
        .retire_source_view(
            resource_id,
            Some("batch-old"),
            &[],
            "2026-12-19T08:05:00Z",
            "2026-12-19T08:05:00Z",
        )
        .unwrap());
    let retired = store
        .load_source_views()
        .unwrap()
        .into_iter()
        .find(|v| v.resource_id == resource_id)
        .unwrap();
    assert_eq!(retired.batch_id, None);
    assert_eq!(retired.searched_at, None);

    // 1) Late save referencing the removed expected_batch_id must be declined.
    let declined_removed_expected = store
        .save_source_view_batch(
            resource_id,
            &make_batch("batch-late-expected", "2026-12-19T08:10:00Z"),
            "2026-12-19T08:10:00Z",
            Some("batch-old"),
            None,
        )
        .unwrap();
    assert_eq!(declined_removed_expected.view.batch_id, None);
    assert!(!declined_removed_expected.persisted);

    // 2) Late save with cutoff_at predating retirement updated_at must be declined.
    let declined_old_cutoff = store
        .save_source_view_batch(
            resource_id,
            &make_batch("batch-late-cutoff", "2026-12-19T08:10:00Z"),
            "2026-12-19T08:10:00Z",
            None,
            Some("2026-12-19T08:04:00Z"),
        )
        .unwrap();
    assert_eq!(declined_old_cutoff.view.batch_id, None);
    assert!(!declined_old_cutoff.persisted);

    // 3) Late save whose created_at <= retirement updated_at must be declined even without cutoff/expected.
    let declined_old_created = store
        .save_source_view_batch(
            resource_id,
            &make_batch("batch-late-created", "2026-12-19T08:05:00Z"),
            "2026-12-19T08:05:00Z",
            None,
            None,
        )
        .unwrap();
    assert_eq!(declined_old_created.view.batch_id, None);
    assert!(!declined_old_created.persisted);

    // 4) Genuine fresh save created strictly after retirement succeeds.
    let accepted = store
        .save_source_view_batch(
            resource_id,
            &make_batch("batch-fresh", "2026-12-19T08:06:00Z"),
            "2026-12-19T08:06:00Z",
            None,
            Some("2026-12-19T08:05:00Z"),
        )
        .unwrap();
    assert_eq!(accepted.view.batch_id.as_deref(), Some("batch-fresh"));
    assert!(accepted.persisted);
}
