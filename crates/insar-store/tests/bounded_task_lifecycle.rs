use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use insar_core::{
    DownloadFailure, DownloadItemProgress, DownloadItemResult, DownloadItemStatus, DownloadLayout,
    DownloadOutcome, FrozenSearchBatch, SearchWorkbenchState, SnapshotItem, StoreCreateTaskRequest,
    StoreSearchBatchRequest, StoreTaskCommand, StoreTaskPageRequest,
    StoreTaskSourceBatchPageRequest, StoreUpdateTaskRequest, TaskLifecycleStatus,
    TaskStateCommandKind,
};
use insar_store::{StoreTaskTransferTelemetryUpdate, TaskStore};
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
            "insar-bounded-task-lifecycle-{}-{nonce}-{seq}.sqlite3",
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

fn item(item_id: &str) -> SnapshotItem {
    SnapshotItem {
        item_id: item_id.to_owned(),
        provider_id: "asf.sentinel1".to_owned(),
        display_name: format!("{item_id}.zip"),
        acquisition_datetime: Some("2026-08-15T00:00:00Z".to_owned()),
        footprint_geojson: None,
        metadata: Map::new(),
        payload: Map::new(),
        asset_access: None,
        execution_policy: None,
    }
}

fn seed_task(store: &mut TaskStore, output_root: &Path) {
    seed_task_with_selected(
        store,
        output_root,
        vec![
            "ITEM-A".to_owned(),
            "ITEM-B".to_owned(),
            "ITEM-C".to_owned(),
        ],
    );
}

fn seed_task_with_selected(
    store: &mut TaskStore,
    output_root: &Path,
    selected_item_ids: Vec<String>,
) {
    let batch_id = "bounded-task-batch";
    let task_id = "bounded-task";
    store
        .save_search_batch(&StoreSearchBatchRequest {
            activate_workbench: true,
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: batch_id.to_owned(),
                provider_id: "asf.sentinel1".to_owned(),
                created_at: "2026-08-15T00:00:00Z".to_owned(),
                aoi_name: "Bounded AOI".to_owned(),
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
                candidates: vec![item("ITEM-A"), item("ITEM-B"), item("ITEM-C")],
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
            selected_item_ids,
            checked_item_ids: vec!["ITEM-B".to_owned()],
            page_index: 0,
            page_size: 100,
            output_root: output_root.join("bounded-output"),
            layout: DownloadLayout::Direct,
            concurrency: 2,
            created_at: "2026-08-15T00:00:01Z".to_owned(),
        })
        .expect("create task");
}

#[test]
fn bounded_task_page_returns_only_one_page_with_item_progress() {
    let database = TempDatabase::new();
    let mut store = TaskStore::open(database.path()).expect("open store");
    seed_task(&mut store, database.path().parent().expect("parent"));

    store
        .save_download_progress(
            &DownloadItemProgress {
                task_id: "bounded-task".to_owned(),
                item_id: "ITEM-B".to_owned(),
                status: DownloadItemStatus::Active,
                bytes_completed: 42,
                total_bytes: Some(100),
                bytes_per_second: 7.5,
                attempt: 2,
                updated_at: "2026-08-15T00:00:02Z".to_owned(),
            },
            0,
        )
        .expect("save progress");
    let activated = store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: 0,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::ActivateItems,
                item_ids: vec!["ITEM-B".to_owned()],
            },
            event_id: "bounded-activate".to_owned(),
            occurred_at: "2026-08-15T00:00:03Z".to_owned(),
        })
        .expect("activate persisted progress");

    let page = store
        .load_task_page(&StoreTaskPageRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: activated.runtime.revision,
            page_index: 0,
            page_size: 2,
        })
        .expect("load bounded task page");

    assert_eq!(page.total_count, 3);
    assert_eq!(page.items.len(), 2);
    assert_eq!(page.items[0].item.item_id, "ITEM-A");
    assert_eq!(page.items[1].item.item_id, "ITEM-B");
    assert_eq!(page.items[1].status, DownloadItemStatus::Active);
    assert_eq!(page.items[1].bytes_completed, 42);
    assert_eq!(page.items[1].total_bytes, Some(100));
}

#[test]
fn task_level_cancel_and_retry_expand_inside_store_without_item_ids() {
    let database = TempDatabase::new();
    let mut store = TaskStore::open(database.path()).expect("open store");
    seed_task(&mut store, database.path().parent().expect("parent"));

    let cancelled = store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: 0,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::CancelTask,
                item_ids: vec![],
            },
            event_id: "bounded-cancel".to_owned(),
            occurred_at: "2026-08-15T00:00:02Z".to_owned(),
        })
        .expect("cancel task");
    assert_eq!(cancelled.runtime.status, TaskLifecycleStatus::Cancelled);
    assert_eq!(cancelled.runtime.cancelled_item_ids.len(), 3);

    let retried = store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: 1,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::RetryTask,
                item_ids: vec![],
            },
            event_id: "bounded-retry".to_owned(),
            occurred_at: "2026-08-15T00:00:03Z".to_owned(),
        })
        .expect("retry task");
    assert_eq!(retried.runtime.status, TaskLifecycleStatus::Queued);
    assert_eq!(retried.runtime.queued_item_ids.len(), 3);
    assert!(retried.runtime.cancelled_item_ids.is_empty());
}

#[test]
fn core_restore_task_summary_exposes_bounded_aggregate_live_telemetry() {
    let database = TempDatabase::new();
    let mut store = TaskStore::open(database.path()).expect("open store");
    seed_task(&mut store, database.path().parent().expect("parent"));

    store
        .save_download_result(
            &DownloadItemResult {
                task_id: "bounded-task".to_owned(),
                item_id: "ITEM-A".to_owned(),
                outcome: DownloadOutcome::Completed,
                destination: database.path().parent().unwrap().join("ITEM-A.zip"),
                bytes_written: 100,
                attempt_count: 1,
                failure: None,
                finished_at: "2026-08-15T00:00:02Z".to_owned(),
            },
            0,
        )
        .expect("save completed result");
    store
        .save_download_progress(
            &DownloadItemProgress {
                task_id: "bounded-task".to_owned(),
                item_id: "ITEM-B".to_owned(),
                status: DownloadItemStatus::Active,
                bytes_completed: 25,
                total_bytes: Some(200),
                bytes_per_second: 10.0,
                attempt: 1,
                updated_at: "2026-08-15T00:00:03Z".to_owned(),
            },
            1,
        )
        .expect("save active progress");
    store
        .save_download_progress(
            &DownloadItemProgress {
                task_id: "bounded-task".to_owned(),
                item_id: "ITEM-C".to_owned(),
                status: DownloadItemStatus::Active,
                bytes_completed: 30,
                total_bytes: Some(300),
                bytes_per_second: 12.0,
                attempt: 1,
                updated_at: "2026-08-15T00:00:04Z".to_owned(),
            },
            2,
        )
        .expect("save second active progress");
    let completed = store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: 0,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::MarkCompleted,
                item_ids: vec!["ITEM-A".to_owned()],
            },
            event_id: "mark-item-a-complete".to_owned(),
            occurred_at: "2026-08-15T00:00:05Z".to_owned(),
        })
        .expect("mark completed");
    store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: completed.runtime.revision,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::ActivateItems,
                item_ids: vec!["ITEM-B".to_owned(), "ITEM-C".to_owned()],
            },
            event_id: "activate-live-items".to_owned(),
            occurred_at: "2026-08-15T00:00:06Z".to_owned(),
        })
        .expect("activate live items");

    let core = store.core_restore(true).expect("restore");
    let task = core
        .tasks
        .iter()
        .find(|task| task.task_id == "bounded-task")
        .expect("task summary");
    assert_eq!(task.terminal_bytes, 100);
    assert_eq!(task.active_bytes, 55);
    assert_eq!(task.other_bytes, 0);
    assert_eq!(task.transferred_bytes, 155);
    assert_eq!(task.total_bytes, Some(600));
    assert_eq!(task.bytes_per_second, 22.0);
    assert_eq!(
        task.active_item.as_ref().map(|item| item.item_id.as_str()),
        Some("ITEM-B")
    );
    assert_eq!(
        task.active_item.as_ref().map(|item| item.bytes_completed),
        Some(25),
    );
    assert_eq!(
        task.active_item.as_ref().and_then(|item| item.total_bytes),
        Some(200)
    );

    let serialized = serde_json::to_value(task).expect("serialize summary");
    assert!(serialized.get("candidates").is_none());
    assert!(serialized.get("progress").is_none());
    assert!(serialized.get("results").is_none());
}

#[test]
fn global_task_pause_reclassifies_active_members_without_losing_transfer_totals() {
    let database = TempDatabase::new();
    let mut store = TaskStore::open(database.path()).expect("open store");
    seed_task_with_selected(
        &mut store,
        database.path().parent().expect("parent"),
        vec!["ITEM-B".to_owned()],
    );
    let active = store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: 0,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::ActivateItems,
                item_ids: vec!["ITEM-B".to_owned()],
            },
            event_id: "activate-before-global-pause".to_owned(),
            occurred_at: "2026-08-20T00:00:01Z".to_owned(),
        })
        .expect("activate item");
    store
        .save_download_progress(
            &DownloadItemProgress {
                task_id: "bounded-task".to_owned(),
                item_id: "ITEM-B".to_owned(),
                status: DownloadItemStatus::Active,
                bytes_completed: 25,
                total_bytes: Some(200),
                bytes_per_second: 10.0,
                attempt: 1,
                updated_at: "2026-08-20T00:00:02Z".to_owned(),
            },
            0,
        )
        .expect("save active progress");
    store
        .save_task_transfer_telemetry(&StoreTaskTransferTelemetryUpdate {
            task_id: "bounded-task".to_owned(),
            expected_revision: active.runtime.revision,
            transfer_active_millis: 3_210,
            updated_at: "2026-08-20T00:00:03Z".to_owned(),
        })
        .expect("save active transfer clock");
    let paused = store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: active.runtime.revision,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::PauseTask,
                item_ids: vec![],
            },
            event_id: "global-pause-with-active-member".to_owned(),
            occurred_at: "2026-08-20T00:00:04Z".to_owned(),
        })
        .expect("pause whole task");
    assert!(paused.runtime.task_paused);
    assert_eq!(paused.runtime.active_item_ids, vec!["ITEM-B"]);

    let task = store
        .core_restore(false)
        .expect("restore globally paused task")
        .tasks
        .into_iter()
        .find(|task| task.task_id == "bounded-task")
        .expect("bounded task summary");
    assert_eq!(task.status, TaskLifecycleStatus::Paused);
    assert_eq!(task.active_count, 0);
    assert_eq!(task.paused_count, 1);
    assert_eq!(task.active_bytes, 0);
    assert_eq!(task.other_bytes, 25);
    assert_eq!(task.transferred_bytes, 25);
    assert_eq!(task.total_bytes, Some(200));
    assert_eq!(task.bytes_per_second, 0.0);
    assert_eq!(task.transfer_active_millis, 3_210);
    assert!(task.active_item.is_none());
}

#[test]
fn core_restore_keeps_newly_active_item_visible_before_first_progress_sample() {
    let database = TempDatabase::new();
    let mut store = TaskStore::open(database.path()).expect("open store");
    seed_task_with_selected(
        &mut store,
        database.path().parent().expect("parent"),
        vec!["ITEM-B".to_owned()],
    );

    store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: 0,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::ActivateItems,
                item_ids: vec!["ITEM-B".to_owned()],
            },
            event_id: "activate-before-first-progress".to_owned(),
            occurred_at: "2026-08-17T00:00:01Z".to_owned(),
        })
        .expect("activate without progress");

    let core = store
        .core_restore(false)
        .expect("newly active task remains a valid live projection");
    let task = core
        .tasks
        .iter()
        .find(|task| task.task_id == "bounded-task")
        .expect("newly active task is visible");
    assert_eq!(task.status, TaskLifecycleStatus::Running);
    assert_eq!(task.active_count, 1);
    assert_eq!(task.active_bytes, 0);
    assert_eq!(task.transferred_bytes, 0);
    assert_eq!(task.total_bytes, None);
    assert_eq!(task.bytes_per_second, 0.0);
    let active = task
        .active_item
        .as_ref()
        .expect("representative active item");
    assert_eq!(active.item_id, "ITEM-B");
    assert_eq!(active.bytes_completed, 0);
    assert_eq!(active.total_bytes, None);
}

#[test]
fn paused_and_cancelled_before_result_keep_durable_progress_in_transferred_bytes() {
    let database = TempDatabase::new();
    let mut store = TaskStore::open(database.path()).expect("open store");
    seed_task_with_selected(
        &mut store,
        database.path().parent().expect("parent"),
        vec!["ITEM-B".to_owned()],
    );
    let active = store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: 0,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::ActivateItems,
                item_ids: vec!["ITEM-B".to_owned()],
            },
            event_id: "activate-for-transfer".to_owned(),
            occurred_at: "2026-08-17T00:00:01Z".to_owned(),
        })
        .expect("activate");
    store
        .save_download_progress(
            &DownloadItemProgress {
                task_id: "bounded-task".to_owned(),
                item_id: "ITEM-B".to_owned(),
                status: DownloadItemStatus::Active,
                bytes_completed: 25,
                total_bytes: Some(200),
                bytes_per_second: 10.0,
                attempt: 1,
                updated_at: "2026-08-17T00:00:02Z".to_owned(),
            },
            0,
        )
        .expect("progress");
    let paused = store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: active.runtime.revision,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::PauseItems,
                item_ids: vec!["ITEM-B".to_owned()],
            },
            event_id: "pause-for-transfer".to_owned(),
            occurred_at: "2026-08-17T00:00:03Z".to_owned(),
        })
        .expect("pause");
    let core = store.core_restore(true).expect("paused restore");
    let task = core
        .tasks
        .iter()
        .find(|task| task.task_id == "bounded-task")
        .unwrap();
    assert_eq!(task.terminal_bytes, 0);
    assert_eq!(task.active_bytes, 0);
    assert_eq!(task.other_bytes, 25);
    assert_eq!(task.transferred_bytes, 25);
    let page = store
        .load_task_page(&StoreTaskPageRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: paused.runtime.revision,
            page_index: 0,
            page_size: 3,
        })
        .unwrap();
    assert_eq!(page.items[0].bytes_completed, 25);
    assert_eq!(page.items[0].total_bytes, Some(200));
    assert_eq!(page.items[0].bytes_per_second, 0.0);

    let cancelled = store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: paused.runtime.revision,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::CancelItems,
                item_ids: vec!["ITEM-B".to_owned()],
            },
            event_id: "cancel-before-result".to_owned(),
            occurred_at: "2026-08-17T00:00:04Z".to_owned(),
        })
        .expect("cancel before result");
    let core = store.core_restore(true).expect("cancelled restore");
    let task = core
        .tasks
        .iter()
        .find(|task| task.task_id == "bounded-task")
        .unwrap();
    assert_eq!(task.terminal_bytes, 25);
    assert_eq!(task.active_bytes, 0);
    assert_eq!(task.other_bytes, 0);
    assert_eq!(task.transferred_bytes, 25);
    assert_eq!(task.total_bytes, Some(200));
    assert_eq!(task.bytes_per_second, 0.0);
    let page = store
        .load_task_page(&StoreTaskPageRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: cancelled.runtime.revision,
            page_index: 0,
            page_size: 3,
        })
        .expect("cancelled page");
    assert_eq!(page.items[0].bytes_completed, 25);
    assert_eq!(page.items[0].total_bytes, Some(200));
    assert_eq!(page.items[0].bytes_per_second, 0.0);
}

#[test]
fn task_page_uses_runtime_state_before_stale_progress_or_results_and_survives_reopen() {
    let database = TempDatabase::new();
    let mut store = TaskStore::open(database.path()).expect("open store");
    seed_task(&mut store, database.path().parent().expect("parent"));

    let activated = store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: 0,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::ActivateItems,
                item_ids: vec!["ITEM-B".to_owned()],
            },
            event_id: "activate-item-b".to_owned(),
            occurred_at: "2026-08-15T00:00:01Z".to_owned(),
        })
        .expect("activate item");
    store
        .save_download_progress(
            &DownloadItemProgress {
                task_id: "bounded-task".to_owned(),
                item_id: "ITEM-B".to_owned(),
                status: DownloadItemStatus::Active,
                bytes_completed: 25,
                total_bytes: Some(200),
                bytes_per_second: 10.0,
                attempt: 1,
                updated_at: "2026-08-15T00:00:02Z".to_owned(),
            },
            0,
        )
        .expect("save live progress");
    let paused = store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: activated.runtime.revision,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::PauseItems,
                item_ids: vec!["ITEM-B".to_owned()],
            },
            event_id: "pause-item-b".to_owned(),
            occurred_at: "2026-08-15T00:00:03Z".to_owned(),
        })
        .expect("pause item");
    let page = store
        .load_task_page(&StoreTaskPageRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: activated.runtime.revision,
            page_index: 0,
            page_size: 3,
        })
        .expect("paused page");
    assert_eq!(page.revision, paused.runtime.revision);
    assert_eq!(page.items[1].status, DownloadItemStatus::Paused);
    assert_eq!(page.items[1].bytes_completed, 25);
    assert_eq!(page.items[1].total_bytes, Some(200));
    assert_eq!(page.items[1].bytes_per_second, 0.0);

    let cancelled = store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: paused.runtime.revision,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::CancelItems,
                item_ids: vec!["ITEM-B".to_owned()],
            },
            event_id: "cancel-item-b".to_owned(),
            occurred_at: "2026-08-15T00:00:04Z".to_owned(),
        })
        .expect("cancel item before result");
    let page = store
        .load_task_page(&StoreTaskPageRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: cancelled.runtime.revision,
            page_index: 0,
            page_size: 3,
        })
        .expect("cancelled page");
    assert_eq!(page.items[1].status, DownloadItemStatus::Cancelled);
    assert_eq!(page.items[1].bytes_completed, 25);
    assert_eq!(page.items[1].total_bytes, Some(200));
    assert_eq!(page.items[1].bytes_per_second, 0.0);

    store
        .save_download_result(
            &DownloadItemResult {
                task_id: "bounded-task".to_owned(),
                item_id: "ITEM-B".to_owned(),
                outcome: DownloadOutcome::Cancelled,
                destination: database.path().parent().unwrap().join("ITEM-B.zip"),
                bytes_written: 25,
                attempt_count: 1,
                failure: Some(DownloadFailure {
                    code: "NISAR_SUBSET_V2_CANCELLED".to_owned(),
                    reason_zh: "legacy synthetic cancellation marker".to_owned(),
                    retryable: false,
                }),
                finished_at: "2026-08-15T00:00:05Z".to_owned(),
            },
            1,
        )
        .expect("save cancelled result");
    let page = store
        .load_task_page(&StoreTaskPageRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: cancelled.runtime.revision,
            page_index: 0,
            page_size: 3,
        })
        .expect("legacy cancelled result page");
    assert!(page.items[1].failure.is_none());
    let source_page = store
        .load_task_source_batch_page(&StoreTaskSourceBatchPageRequest {
            task_id: "bounded-task".to_owned(),
            page_index: 0,
            page_size: 3,
        })
        .expect("legacy cancelled source page");
    assert!(source_page.items[1].failure.is_none());
    let retried = store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: cancelled.runtime.revision,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::RetryItems,
                item_ids: vec!["ITEM-B".to_owned()],
            },
            event_id: "retry-item-b".to_owned(),
            occurred_at: "2026-08-15T00:00:06Z".to_owned(),
        })
        .expect("retry item");
    let page = store
        .load_task_page(&StoreTaskPageRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: retried.runtime.revision,
            page_index: 0,
            page_size: 3,
        })
        .expect("retry page ignores stale terminal result");
    assert_eq!(page.items[1].status, DownloadItemStatus::Queued);
    assert_eq!(page.items[1].bytes_per_second, 0.0);
}

#[test]
fn retry_progress_without_a_new_total_preserves_the_last_known_total_through_interruption_and_reopen(
) {
    let database = TempDatabase::new();
    let mut store = TaskStore::open(database.path()).expect("open store");
    seed_task(&mut store, database.path().parent().expect("parent"));

    store
        .save_download_progress(
            &DownloadItemProgress {
                task_id: "bounded-task".to_owned(),
                item_id: "ITEM-B".to_owned(),
                status: DownloadItemStatus::Active,
                bytes_completed: 25,
                total_bytes: Some(200),
                bytes_per_second: 10.0,
                attempt: 1,
                updated_at: "2026-08-15T00:00:02Z".to_owned(),
            },
            0,
        )
        .expect("save known progress");
    store
        .save_download_result(
            &DownloadItemResult {
                task_id: "bounded-task".to_owned(),
                item_id: "ITEM-B".to_owned(),
                outcome: DownloadOutcome::Cancelled,
                destination: database.path().parent().unwrap().join("ITEM-B.zip"),
                bytes_written: 25,
                attempt_count: 1,
                failure: None,
                finished_at: "2026-08-15T00:00:03Z".to_owned(),
            },
            1,
        )
        .expect("save cancelled result");
    store
        .save_download_progress(
            &DownloadItemProgress {
                task_id: "bounded-task".to_owned(),
                item_id: "ITEM-B".to_owned(),
                status: DownloadItemStatus::Active,
                bytes_completed: 25,
                total_bytes: None,
                bytes_per_second: 0.0,
                attempt: 2,
                updated_at: "2026-08-15T00:00:04Z".to_owned(),
            },
            2,
        )
        .expect("retry progress retains previous total");
    store
        .save_download_progress(
            &DownloadItemProgress {
                task_id: "bounded-task".to_owned(),
                item_id: "ITEM-B".to_owned(),
                status: DownloadItemStatus::Active,
                bytes_completed: 25,
                total_bytes: None,
                bytes_per_second: 0.0,
                attempt: 2,
                updated_at: "2026-08-15T00:00:04Z".to_owned(),
            },
            3,
        )
        .expect("successive unknown progress retains previous total");
    store
        .save_download_result(
            &DownloadItemResult {
                task_id: "bounded-task".to_owned(),
                item_id: "ITEM-B".to_owned(),
                outcome: DownloadOutcome::Interrupted,
                destination: database.path().parent().unwrap().join("ITEM-B.zip"),
                bytes_written: 25,
                attempt_count: 2,
                failure: None,
                finished_at: "2026-08-15T00:00:05Z".to_owned(),
            },
            4,
        )
        .expect("save interrupted result");

    drop(store);
    let reopened = TaskStore::open(database.path()).expect("reopen");
    let page = reopened
        .load_task_page(&StoreTaskPageRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: 0,
            page_index: 0,
            page_size: 3,
        })
        .expect("reopened page");
    assert_eq!(page.items[1].total_bytes, Some(200));
}

#[test]
fn terminal_task_page_keeps_last_known_total_and_old_rows_remain_honest() {
    let database = TempDatabase::new();
    let mut store = TaskStore::open(database.path()).expect("open store");
    seed_task(&mut store, database.path().parent().expect("parent"));

    store
        .save_download_progress(
            &DownloadItemProgress {
                task_id: "bounded-task".to_owned(),
                item_id: "ITEM-B".to_owned(),
                status: DownloadItemStatus::Active,
                bytes_completed: 25,
                total_bytes: Some(200),
                bytes_per_second: 10.0,
                attempt: 1,
                updated_at: "2026-08-15T00:00:02Z".to_owned(),
            },
            0,
        )
        .expect("save progress");
    store
        .save_download_result(
            &DownloadItemResult {
                task_id: "bounded-task".to_owned(),
                item_id: "ITEM-B".to_owned(),
                outcome: DownloadOutcome::Cancelled,
                destination: database.path().parent().unwrap().join("ITEM-B.zip"),
                bytes_written: 25,
                attempt_count: 1,
                failure: None,
                finished_at: "2026-08-15T00:00:03Z".to_owned(),
            },
            1,
        )
        .expect("save terminal result");
    store
        .save_download_result(
            &DownloadItemResult {
                task_id: "bounded-task".to_owned(),
                item_id: "ITEM-C".to_owned(),
                outcome: DownloadOutcome::Interrupted,
                destination: database.path().parent().unwrap().join("ITEM-C.zip"),
                bytes_written: 7,
                attempt_count: 1,
                failure: None,
                finished_at: "2026-08-15T00:00:04Z".to_owned(),
            },
            2,
        )
        .expect("save old-style terminal result");
    let cancelled = store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: 0,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::CancelItems,
                item_ids: vec!["ITEM-B".to_owned()],
            },
            event_id: "terminal-cancel-b".to_owned(),
            occurred_at: "2026-08-15T00:00:05Z".to_owned(),
        })
        .expect("runtime cancellation");

    let page = store
        .load_task_page(&StoreTaskPageRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: cancelled.runtime.revision,
            page_index: 0,
            page_size: 3,
        })
        .expect("load page");
    assert_eq!(page.items[1].status, DownloadItemStatus::Cancelled);
    assert_eq!(page.items[1].bytes_completed, 25);
    assert_eq!(page.items[1].total_bytes, Some(200));
    assert_eq!(page.items[1].bytes_per_second, 0.0);
    assert_eq!(page.items[2].status, DownloadItemStatus::Queued);
    assert_eq!(
        page.items[2].total_bytes, None,
        "old result rows do not invent totals"
    );
    assert_eq!(page.items[2].bytes_per_second, 0.0);

    drop(store);
    let reopened = TaskStore::open(database.path()).expect("reopen migrated store");
    let page = reopened
        .load_task_page(&StoreTaskPageRequest {
            task_id: "bounded-task".to_owned(),
            expected_revision: cancelled.runtime.revision,
            page_index: 0,
            page_size: 3,
        })
        .expect("reload page after reopen");
    assert_eq!(page.items[1].total_bytes, Some(200));
    assert_eq!(page.items[2].total_bytes, None);
}

#[test]
fn task_page_preserves_submission_order_across_pages_when_early_items_complete() {
    let database = TempDatabase::new();
    let mut store = TaskStore::open(database.path()).expect("open store");
    let output_root = database.path().parent().expect("parent").join("burst-out");
    let item_count = 168usize; // 84 Sentinel-1 Burst .tiff/.xml pairs
    let candidates: Vec<SnapshotItem> = (0..item_count)
        .map(|idx| {
            let burst_idx = idx / 2;
            let is_xml = idx % 2 == 1;
            let ext = if is_xml { "xml" } else { "tiff" };
            let mut candidate = item(&format!("BURST-{burst_idx:03}-{ext}"));
            candidate.provider_id = "asf.catalog".to_owned();
            candidate.display_name = format!("3.{ext}");
            candidate.metadata.insert(
                "dataset".to_owned(),
                serde_json::Value::String("SLC-BURST".to_owned()),
            );
            candidate.metadata.insert(
                "size_bytes".to_owned(),
                serde_json::Value::from(if is_xml { 1_024_u64 } else { 100_000_u64 }),
            );
            candidate
        })
        .collect();
    let selected_ids: Vec<String> = candidates.iter().map(|c| c.item_id.clone()).collect();
    let mut query = Map::new();
    query.insert(
        "dataset".to_owned(),
        serde_json::Value::String("SLC-BURST".to_owned()),
    );
    store
        .save_search_batch(&StoreSearchBatchRequest {
            activate_workbench: true,
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: "burst-168-batch".to_owned(),
                provider_id: "asf.catalog".to_owned(),
                created_at: "2026-12-01T00:00:00Z".to_owned(),
                aoi_name: "Burst AOI".to_owned(),
                aoi_geojson: Some(
                    json!({
                        "type": "Polygon",
                        "coordinates": [[[100, 30], [101, 30], [101, 31], [100, 31], [100, 30]]]
                    })
                    .as_object()
                    .expect("polygon")
                    .clone(),
                ),
                query,
                search_stats: None,
                candidates,
            },
            workbench: SearchWorkbenchState {
                batch_id: "burst-168-batch".to_owned(),
                checked_item_ids: selected_ids.clone(),
                page_index: 0,
                page_size: 250,
                revision: 0,
            },
        })
        .expect("save batch");
    let created = store
        .create_task(&StoreCreateTaskRequest {
            task_id: "burst-168-task".to_owned(),
            batch_id: "burst-168-batch".to_owned(),
            selected_item_ids: selected_ids.clone(),
            checked_item_ids: selected_ids.clone(),
            page_index: 0,
            page_size: 250,
            output_root: output_root.clone(),
            layout: DownloadLayout::Direct,
            concurrency: 4,
            created_at: "2026-12-01T00:00:01Z".to_owned(),
        })
        .expect("create task");
    let rev1 = store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "burst-168-task".to_owned(),
            expected_revision: created.runtime.revision,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::ActivateItems,
                item_ids: vec![
                    selected_ids[0].clone(),
                    selected_ids[1].clone(),
                    selected_ids[2].clone(),
                    selected_ids[3].clone(),
                ],
            },
            event_id: "activate-first-four".to_owned(),
            occurred_at: "2026-12-01T00:00:02Z".to_owned(),
        })
        .expect("activate");
    for (idx, item_id) in selected_ids.iter().enumerate().take(2) {
        store
            .save_scheduler_download_result(&DownloadItemResult {
                task_id: "burst-168-task".to_owned(),
                item_id: item_id.clone(),
                outcome: DownloadOutcome::Completed,
                destination: output_root.join(format!("{item_id}.dat")),
                bytes_written: if idx == 0 { 100_000 } else { 1_024 },
                attempt_count: 1,
                failure: None,
                finished_at: "2026-12-01T00:00:03Z".to_owned(),
            })
            .expect("save completed result");
    }
    let mut current_rev = rev1.runtime.revision;
    for (idx, item_id) in selected_ids.iter().enumerate().take(2) {
        let updated = store
            .update_task(&StoreUpdateTaskRequest {
                task_id: "burst-168-task".to_owned(),
                expected_revision: current_rev,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::MarkCompleted,
                    item_ids: vec![item_id.clone()],
                },
                event_id: format!("complete-pair-0-{idx}"),
                occurred_at: "2026-12-01T00:00:04Z".to_owned(),
            })
            .expect("mark pair 0 item completed");
        current_rev = updated.runtime.revision;
    }
    let rev3 = store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "burst-168-task".to_owned(),
            expected_revision: current_rev,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::ActivateItems,
                item_ids: vec![selected_ids[4].clone()],
            },
            event_id: "activate-fifth".to_owned(),
            occurred_at: "2026-12-01T00:00:05Z".to_owned(),
        })
        .expect("activate fifth");
    store
        .save_scheduler_download_result(&DownloadItemResult {
            task_id: "burst-168-task".to_owned(),
            item_id: selected_ids[4].clone(),
            outcome: DownloadOutcome::Failed,
            destination: output_root.join(format!("{}.dat", selected_ids[4])),
            bytes_written: 0,
            attempt_count: 1,
            failure: Some(DownloadFailure {
                code: "DL_TIMEOUT".to_owned(),
                reason_zh: "连接超时".to_owned(),
                retryable: true,
            }),
            finished_at: "2026-12-01T00:00:05Z".to_owned(),
        })
        .expect("save failed result");
    let rev4 = store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "burst-168-task".to_owned(),
            expected_revision: rev3.runtime.revision,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::MarkFailed,
                item_ids: vec![selected_ids[4].clone()],
            },
            event_id: "fail-pair-2-tiff".to_owned(),
            occurred_at: "2026-12-01T00:00:06Z".to_owned(),
        })
        .expect("mark item 4 failed");

    let page0 = store
        .load_task_page(&StoreTaskPageRequest {
            task_id: "burst-168-task".to_owned(),
            expected_revision: rev4.runtime.revision,
            page_index: 0,
            page_size: 100,
        })
        .expect("page 0");
    let page1 = store
        .load_task_page(&StoreTaskPageRequest {
            task_id: "burst-168-task".to_owned(),
            expected_revision: rev4.runtime.revision,
            page_index: 1,
            page_size: 100,
        })
        .expect("page 1");

    assert_eq!(page0.total_count, 168);
    assert_eq!(page0.items.len(), 100);
    assert_eq!(page1.items.len(), 68);
    let page0_ids: Vec<&str> = page0
        .items
        .iter()
        .map(|entry| entry.item.item_id.as_str())
        .collect();
    let page1_ids: Vec<&str> = page1
        .items
        .iter()
        .map(|entry| entry.item.item_id.as_str())
        .collect();
    let expected_p0: Vec<&str> = selected_ids[..100].iter().map(String::as_str).collect();
    let expected_p1: Vec<&str> = selected_ids[100..].iter().map(String::as_str).collect();
    assert_eq!(page0_ids, expected_p0);
    assert_eq!(page1_ids, expected_p1);
    assert_eq!(page0.items[0].ordinal, 0);
    assert_eq!(page0.items[0].status, DownloadItemStatus::Completed);
    assert_eq!(page0.items[1].ordinal, 1);
    assert_eq!(page0.items[1].status, DownloadItemStatus::Completed);
    assert_eq!(page0.items[2].ordinal, 2);
    assert_eq!(page0.items[2].status, DownloadItemStatus::Active);
    assert_eq!(page0.items[4].ordinal, 4);
    assert_eq!(page0.items[4].status, DownloadItemStatus::Failed);
    assert_eq!(page0.items[5].ordinal, 5);
    assert_eq!(page0.items[5].status, DownloadItemStatus::Queued);
    assert_eq!(page1.items[0].ordinal, 100);
    assert_eq!(page1.items[67].ordinal, 167);
}

#[test]
fn load_scheduler_tasks_isolates_corrupt_task_row_and_keeps_valid_siblings() {
    let database = TempDatabase::new();
    let mut store = TaskStore::open(database.path()).expect("open store");
    let root = database.path().parent().expect("parent");
    seed_task(&mut store, root);
    let batch_id = store
        .load_task("bounded-task")
        .expect("load seeded task")
        .expect("seeded task exists")
        .snapshot
        .batch_id;
    for task_id in ["good-sibling-1", "corrupt-task", "good-sibling-2"] {
        store
            .create_task(&StoreCreateTaskRequest {
                task_id: task_id.to_owned(),
                batch_id: batch_id.clone(),
                selected_item_ids: vec!["ITEM-A".to_owned()],
                checked_item_ids: vec!["ITEM-A".to_owned()],
                page_index: 0,
                page_size: 25,
                output_root: root.join(task_id),
                layout: DownloadLayout::Direct,
                concurrency: 1,
                created_at: "2026-08-17T00:01:00Z".to_owned(),
            })
            .expect("create task");
    }
    drop(store);

    // Corrupt one task row directly in SQLite (simulating post-crash malformed JSON).
    let conn = rusqlite::Connection::open(database.path()).expect("open raw sqlite");
    conn.execute(
        "UPDATE task_runtime SET state_json = '{not-valid-json' WHERE task_id = 'corrupt-task'",
        [],
    )
    .expect("corrupt runtime json");
    drop(conn);

    let store = TaskStore::open(database.path()).expect("reopen store");
    let loaded = store
        .load_scheduler_tasks()
        .expect("corrupt sibling must not abort loading valid tasks");
    let ids: Vec<&str> = loaded.iter().map(|t| t.runtime.task_id.as_str()).collect();
    assert!(ids.contains(&"good-sibling-1"), "got {ids:?}");
    assert!(ids.contains(&"good-sibling-2"), "got {ids:?}");
    assert!(!ids.contains(&"corrupt-task"), "got {ids:?}");
    assert_eq!(
        store
            .latest_user_retry_event_sequence("good-sibling-1")
            .unwrap(),
        None
    );
}

#[test]
fn load_scheduler_tasks_isolates_row_conversion_errors_and_propagates_db_faults() {
    let database = TempDatabase::new();
    let mut store = TaskStore::open(database.path()).expect("open store");
    let root = database.path().parent().expect("parent");
    seed_task(&mut store, root);
    let batch_id = store
        .load_task("bounded-task")
        .expect("load seeded task")
        .expect("seeded task exists")
        .snapshot
        .batch_id;
    for task_id in ["conv-good-1", "conv-bad-row", "conv-good-2"] {
        store
            .create_task(&StoreCreateTaskRequest {
                task_id: task_id.to_owned(),
                batch_id: batch_id.clone(),
                selected_item_ids: vec!["ITEM-A".to_owned()],
                checked_item_ids: vec!["ITEM-A".to_owned()],
                page_index: 0,
                page_size: 25,
                output_root: root.join(task_id),
                layout: DownloadLayout::Direct,
                concurrency: 1,
                created_at: "2026-08-17T00:02:00Z".to_owned(),
            })
            .expect("create task");
    }
    drop(store);

    // Inject wrong-shape JSON into the mutable STRICT TEXT column
    // `task_runtime.state_json` so the query still returns siblings while
    // isolating only the malformed row.
    let conn = rusqlite::Connection::open(database.path()).expect("open raw sqlite");
    conn.execute(
        "UPDATE task_runtime SET state_json = '[]' WHERE task_id = 'conv-bad-row'",
        [],
    )
    .expect("inject wrong-shape runtime state_json");
    drop(conn);

    let store = TaskStore::open(database.path()).expect("reopen store");
    let loaded = store
        .load_scheduler_tasks()
        .expect("corrupt row must isolate only the bad row");
    let ids: Vec<&str> = loaded.iter().map(|t| t.runtime.task_id.as_str()).collect();
    assert!(ids.contains(&"conv-good-1"), "got {ids:?}");
    assert!(ids.contains(&"conv-good-2"), "got {ids:?}");
    assert!(!ids.contains(&"conv-bad-row"), "got {ids:?}");
    drop(store);

    // Genuine SQLite database fault on membership lookup MUST propagate.
    let conn = rusqlite::Connection::open(database.path()).expect("open raw sqlite");
    conn.execute("DROP TABLE task_membership_additions", [])
        .expect("drop membership table");
    drop(conn);

    let store = TaskStore::open(database.path()).expect("reopen store");
    let err = store
        .load_scheduler_tasks()
        .expect_err("genuine database fault must propagate");
    assert_eq!(err.code(), "V3_STORE_DATABASE_ERROR");
}

#[test]
fn load_compact_task_reads_archived_and_terminal_tasks_without_batch_snapshot() {
    let database = TempDatabase::new();
    let mut store = TaskStore::open(database.path()).expect("open store");
    let root = database.path().parent().expect("parent");
    seed_task(&mut store, root);
    let batch_id = store
        .load_task("bounded-task")
        .expect("load seeded task")
        .expect("seeded task exists")
        .snapshot
        .batch_id;
    store
        .create_task(&StoreCreateTaskRequest {
            task_id: "terminal-task".to_owned(),
            batch_id: batch_id.clone(),
            selected_item_ids: vec!["ITEM-A".to_owned()],
            checked_item_ids: vec!["ITEM-A".to_owned()],
            page_index: 0,
            page_size: 25,
            output_root: root.join("terminal-task"),
            layout: DownloadLayout::Direct,
            concurrency: 1,
            created_at: "2026-08-17T00:03:00Z".to_owned(),
        })
        .expect("create terminal task");
    let rev = store
        .load_task("terminal-task")
        .unwrap()
        .unwrap()
        .runtime
        .revision;
    store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "terminal-task".to_owned(),
            expected_revision: rev,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::CancelTask,
                item_ids: vec![],
            },
            event_id: "cancel-terminal".to_owned(),
            occurred_at: "2026-08-17T00:03:01Z".to_owned(),
        })
        .expect("cancel terminal task");
    drop(store);

    // Mark task archived AND corrupt search_batches.snapshot_json on this
    // throwaway test DB (dropping only the immutability trigger on the raw
    // test handle) to prove load_compact_task never touches the batch snapshot.
    let conn = rusqlite::Connection::open(database.path()).expect("open raw sqlite");
    conn.execute("DROP TRIGGER search_batches_are_frozen", [])
        .expect("drop freeze trigger in throwaway test db");
    conn.execute(
        "UPDATE search_batches SET snapshot_json = '{corrupt' WHERE batch_id = ?1",
        [&batch_id],
    )
    .expect("corrupt batch snapshot");
    conn.execute(
        "INSERT INTO task_history (task_id, archived_at, layout, record_json) \
         VALUES ('terminal-task', '2026-08-17T00:03:02Z', 'direct', '{}')",
        [],
    )
    .expect("archive terminal task");
    drop(conn);

    let store = TaskStore::open(database.path()).expect("reopen store");
    assert!(
        store
            .load_scheduler_task("terminal-task")
            .expect("scheduler lookup ok")
            .is_none(),
        "load_scheduler_task excludes terminal/archived rows"
    );
    assert!(
        store.load_task("terminal-task").is_err(),
        "full load_task reads search_batches.snapshot_json and fails when corrupted"
    );
    let compact = store
        .load_compact_task("terminal-task")
        .expect("load_compact_task must not read search_batches.snapshot_json")
        .expect("terminal/archived task still returned for account checks");
    assert_eq!(compact.snapshot.candidates.len(), 1);
    assert_eq!(compact.snapshot.candidates[0].item_id, "ITEM-A");
}

#[test]
fn load_scheduler_tasks_isolates_non_json_row_conversion_error_in_membership_additions() {
    let database = TempDatabase::new();
    let mut store = TaskStore::open(database.path()).expect("open store");
    let root = database.path().parent().expect("parent");
    seed_task(&mut store, root);
    let batch_id = store
        .load_task("bounded-task")
        .expect("load seeded task")
        .expect("seeded task exists")
        .snapshot
        .batch_id;
    for task_id in ["nonjson-good-1", "nonjson-bad-row", "nonjson-good-2"] {
        store
            .create_task(&StoreCreateTaskRequest {
                task_id: task_id.to_owned(),
                batch_id: batch_id.clone(),
                selected_item_ids: vec!["ITEM-A".to_owned()],
                checked_item_ids: vec!["ITEM-A".to_owned()],
                page_index: 0,
                page_size: 25,
                output_root: root.join(task_id),
                layout: DownloadLayout::Direct,
                concurrency: 1,
                created_at: "2026-08-17T00:04:00Z".to_owned(),
            })
            .expect("create task");
    }
    drop(store);

    // Replace `task_membership_additions` with a non-STRICT table on this
    // throwaway test DB so we can inject a real non-JSON SQLite column type
    // mismatch (BLOB in TEXT `item_id`), exercising `is_per_row_sqlite_error`
    // in `load_task_membership_additions` directly.
    let conn = rusqlite::Connection::open(database.path()).expect("open raw sqlite");
    conn.execute("DROP TABLE task_membership_additions", [])
        .expect("drop strict membership table in throwaway test db");
    conn.execute(
        "CREATE TABLE task_membership_additions (
            task_id TEXT,
            item_id,
            added_revision INTEGER,
            position INTEGER,
            added_at TEXT,
            item_json TEXT
        )",
        [],
    )
    .expect("create non-strict membership table in throwaway test db");
    conn.execute(
        "INSERT INTO task_membership_additions (task_id, item_id, added_revision, position, added_at, item_json) \
         VALUES ('nonjson-bad-row', X'FF', 1, 0, '2026-08-17T00:04:01Z', '{}')",
        [],
    )
    .expect("inject real non-json BLOB conversion error");
    drop(conn);

    let store = TaskStore::open(database.path()).expect("reopen store");
    let loaded = store
        .load_scheduler_tasks()
        .expect("non-json per-row InvalidColumnType must isolate only the bad task");
    let ids: Vec<&str> = loaded.iter().map(|t| t.runtime.task_id.as_str()).collect();
    assert!(ids.contains(&"nonjson-good-1"), "got {ids:?}");
    assert!(ids.contains(&"nonjson-good-2"), "got {ids:?}");
    assert!(!ids.contains(&"nonjson-bad-row"), "got {ids:?}");
}

#[test]
fn load_compact_task_returns_none_for_tombstoned_deleted_history_task() {
    let database = TempDatabase::new();
    let mut store = TaskStore::open(database.path()).expect("open store");
    let root = database.path().parent().expect("parent");
    seed_task(&mut store, root);
    let batch_id = store
        .load_task("bounded-task")
        .expect("load seeded task")
        .expect("seeded task exists")
        .snapshot
        .batch_id;
    store
        .create_task(&StoreCreateTaskRequest {
            task_id: "deleted-history-task".to_owned(),
            batch_id,
            selected_item_ids: vec!["ITEM-A".to_owned()],
            checked_item_ids: vec!["ITEM-A".to_owned()],
            page_index: 0,
            page_size: 25,
            output_root: root.join("deleted-history-task"),
            layout: DownloadLayout::Direct,
            concurrency: 1,
            created_at: "2026-08-17T00:05:00Z".to_owned(),
        })
        .expect("create task");
    let rev = store
        .load_task("deleted-history-task")
        .unwrap()
        .unwrap()
        .runtime
        .revision;
    store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "deleted-history-task".to_owned(),
            expected_revision: rev,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::CancelTask,
                item_ids: vec![],
            },
            event_id: "cancel-deleted".to_owned(),
            occurred_at: "2026-08-17T00:05:01Z".to_owned(),
        })
        .expect("cancel task");
    drop(store);

    let conn = rusqlite::Connection::open(database.path()).expect("open raw sqlite");
    conn.execute(
        "INSERT INTO task_tombstones (task_id, deleted_at, identity_json) \
         VALUES ('deleted-history-task', '2026-08-17T00:05:02Z', '{}')",
        [],
    )
    .expect("insert tombstone");
    drop(conn);

    let store = TaskStore::open(database.path()).expect("reopen store");
    assert!(
        store
            .load_compact_task("deleted-history-task")
            .expect("compact lookup on tombstoned task succeeds")
            .is_none(),
        "load_compact_task must never resurrect tombstoned deleted history tasks"
    );
}

#[test]
fn apply_task_item_rebinds_skips_invalid_orbit_json_and_propagates_db_fault() {
    let database = TempDatabase::new();
    let mut store = TaskStore::open(database.path()).expect("open store");
    let root = database.path().parent().expect("parent");
    seed_task(&mut store, root);
    let task_id = "bounded-task";
    drop(store);

    // 1. Malformed orbit event JSON is skipped cleanly without failing the task load.
    let conn = rusqlite::Connection::open(database.path()).expect("open raw sqlite");
    conn.execute(
        "INSERT INTO task_events (event_id, task_id, sequence, occurred_at, event_type, item_id, payload_json, error_json) \
         VALUES ('orbit-resorb-bad', ?1, 999, '2026-08-17T00:06:00Z', 'orbit_resorb', NULL, '{bad-orbit-json', NULL)",
        [task_id],
    )
    .expect("insert malformed orbit event");
    drop(conn);

    let store = TaskStore::open(database.path()).expect("reopen store");
    let loaded = store
        .load_compact_task(task_id)
        .expect("invalid orbit event JSON must be skipped, not fail load")
        .expect("task still loaded");
    assert_eq!(loaded.runtime.task_id, task_id);

    // 2. Genuine SQLite schema fault on task_events (not missing_table) MUST propagate.
    let conn = rusqlite::Connection::open(database.path()).expect("open raw sqlite");
    conn.execute("DROP TABLE task_events", [])
        .expect("drop task_events in throwaway test db");
    conn.execute("CREATE TABLE task_events (wrong_col TEXT)", [])
        .expect("create malformed task_events schema");
    drop(conn);

    let err = store
        .load_compact_task(task_id)
        .expect_err("genuine task_events DB error must propagate");
    assert_eq!(err.code(), "V3_STORE_DATABASE_ERROR");
}
