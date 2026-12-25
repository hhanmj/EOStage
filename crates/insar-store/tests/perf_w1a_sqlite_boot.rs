use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use insar_core::{
    DownloadItemProgress, DownloadItemStatus, DownloadLayout, FrozenSearchBatch,
    SearchWorkbenchState, SnapshotItem, StoreCreateTaskRequest, StoreSearchBatchRequest,
};
use insar_store::TaskStore;
use rusqlite::{params, Connection};
use serde_json::{json, Map};
use sha2::{Digest, Sha256};

struct TempDatabase(PathBuf);

impl TempDatabase {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        Self(std::env::temp_dir().join(format!(
            "insar-perf-w1a-{label}-{}-{nonce}.sqlite3",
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

fn sha256_json<T: serde::Serialize>(value: &T) -> String {
    let bytes = serde_json::to_vec(value).expect("serialize digest input");
    format!("{:x}", Sha256::digest(bytes))
}

fn build_large_nisar_anchor(payload_bytes: usize) -> (String, String, String) {
    #[derive(serde::Serialize)]
    struct Pending {
        predecessor_checkpoint_sha256: Option<String>,
        predecessor_generation: Option<u64>,
        checkpoint_generation: u64,
        checkpoint_sha256: String,
        checkpoint_canonical_json: String,
        transition_sha256: String,
    }
    #[derive(serde::Serialize)]
    struct Telemetry {
        contract: String,
        checkpoint_sha256: String,
        reusable_verified_bytes: u64,
        reused_verified_bytes: u64,
    }
    #[derive(serde::Serialize)]
    struct Record {
        lineage_key_sha256: String,
        execution_binding_sha256: String,
        generation: u64,
        committed_checkpoint_sha256: Option<String>,
        committed_recovery_telemetry: Option<Telemetry>,
        pending_transition: Option<Pending>,
        record_sha256: String,
    }

    let lineage_key_sha256 = "a".repeat(64);
    let execution_binding_sha256 = "b".repeat(64);
    let committed_checkpoint_sha256 = Some("c".repeat(64));
    let checkpoint_sha256 = "d".repeat(64);
    let checkpoint_canonical_json = format!("{{\"p\":\"{}\"}}", "x".repeat(payload_bytes));
    let transition_sha256 = sha256_json(&(
        &committed_checkpoint_sha256,
        Some(7_u64),
        8_u64,
        &checkpoint_sha256,
        &checkpoint_canonical_json,
    ));
    let pending_transition = Pending {
        predecessor_checkpoint_sha256: committed_checkpoint_sha256.clone(),
        predecessor_generation: Some(7_u64),
        checkpoint_generation: 8_u64,
        checkpoint_sha256,
        checkpoint_canonical_json,
        transition_sha256,
    };
    let telemetry = Telemetry {
        contract: "nisar_subset_committed_recovery_telemetry_v1".to_owned(),
        checkpoint_sha256: "c".repeat(64),
        reusable_verified_bytes: 4_096_u64,
        reused_verified_bytes: 1_024_u64,
    };
    let record_sha256 = sha256_json(&(
        "nisar_subset_science_checkpoint_anchor_record_v2_recovery_telemetry_v1",
        &lineage_key_sha256,
        &execution_binding_sha256,
        7_u64,
        &committed_checkpoint_sha256,
        &telemetry,
        &pending_transition,
    ));
    let record = Record {
        lineage_key_sha256: lineage_key_sha256.clone(),
        execution_binding_sha256,
        generation: 7_u64,
        committed_checkpoint_sha256,
        committed_recovery_telemetry: Some(telemetry),
        pending_transition: Some(pending_transition),
        record_sha256: record_sha256.clone(),
    };
    let canonical = serde_json::to_string(&record).expect("serialize anchor");
    (lineage_key_sha256, record_sha256, canonical)
}

fn seed_100_tasks_with_nisar_and_events(path: &Path, anchor_bytes: usize) {
    let mut store = TaskStore::open(path).expect("open store");
    let output_root = path.parent().expect("parent").join("perf-w1a-out");
    let mut candidates = Vec::new();
    for i in 0..100 {
        let mut metadata = Map::new();
        if i < 10 {
            metadata.insert(
                "dataset".to_owned(),
                json!("sar.nisar.l.rslc.provisional.v1"),
            );
            metadata.insert(
                "delivery_kind".to_owned(),
                json!("remote_derived_subset_v2"),
            );
        }
        candidates.push(SnapshotItem {
            item_id: format!("ITEM-{i:03}"),
            provider_id: "asf.nasa.earthdata".to_owned(),
            display_name: format!("scene-{i:03}.h5"),
            acquisition_datetime: Some("2026-08-19T00:00:00Z".to_owned()),
            footprint_geojson: None,
            metadata,
            payload: Map::from_iter([("file_size_remote".to_owned(), json!(10_000_000_u64))]),
            asset_access: None,
            execution_policy: None,
        });
    }
    store
        .save_search_batch(&StoreSearchBatchRequest {
            activate_workbench: true,
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: "perf-batch".to_owned(),
                provider_id: "asf.nasa.earthdata".to_owned(),
                created_at: "2026-08-19T00:00:00Z".to_owned(),
                aoi_name: "Perf AOI".to_owned(),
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
                candidates,
            },
            workbench: SearchWorkbenchState {
                batch_id: "perf-batch".to_owned(),
                checked_item_ids: vec![],
                page_index: 0,
                page_size: 100,
                revision: 0,
            },
        })
        .expect("save batch");
    for i in 0..100 {
        store
            .create_task(&StoreCreateTaskRequest {
                task_id: format!("task-{i:03}"),
                batch_id: "perf-batch".to_owned(),
                selected_item_ids: vec![format!("ITEM-{i:03}")],
                checked_item_ids: vec![],
                page_index: 0,
                page_size: 100,
                output_root: output_root.join(format!("t-{i:03}")),
                layout: DownloadLayout::Direct,
                concurrency: 4,
                created_at: format!("2026-08-19T00:{:02}:{:02}Z", i / 60, i % 60),
            })
            .expect("create task");
    }
    drop(store);

    let (lineage, record_sha256, canonical) = build_large_nisar_anchor(anchor_bytes);
    let conn = Connection::open(path).expect("reopen raw");
    conn.execute_batch("BEGIN IMMEDIATE").expect("begin");
    for i in 0..10 {
        conn.execute(
            "INSERT INTO nisar_subset_execution_anchors_v2(
                task_id, item_id, anchor_kind, lineage_key_sha256, record_sha256, canonical_json
             ) VALUES (?1, ?2, 'science_checkpoint_v2', ?3, ?4, ?5)",
            params![
                format!("task-{i:03}"),
                format!("ITEM-{i:03}"),
                lineage,
                record_sha256,
                canonical
            ],
        )
        .expect("insert anchor");
    }
    let mut evt_stmt = conn
        .prepare(
            "INSERT INTO task_events(event_id, task_id, sequence, occurred_at, event_type, item_id, payload_json, error_json)
             VALUES (?1, ?2, ?3, '2026-08-19T01:00:00Z', 'progress_note', ?4, '{}', NULL)",
        )
        .expect("prepare evt");
    for task_idx in 0..100 {
        for seq in 1..=50_i64 {
            evt_stmt
                .execute(params![
                    format!("evt-{task_idx:03}-{seq:03}"),
                    format!("task-{task_idx:03}"),
                    seq,
                    format!("ITEM-{task_idx:03}"),
                ])
                .expect("insert evt");
        }
    }
    drop(evt_stmt);
    conn.execute_batch("COMMIT").expect("commit");
}

#[test]
fn perf_w1a_1000_sequential_progress_writes() {
    let database = TempDatabase::new("progress-1000");
    let mut store = TaskStore::open(database.path()).expect("open");
    let output_root = database.path().parent().expect("parent").join("prog-out");
    store
        .save_search_batch(&StoreSearchBatchRequest {
            activate_workbench: true,
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: "prog-batch".to_owned(),
                provider_id: "asf.sentinel1".to_owned(),
                created_at: "2026-08-19T00:00:00Z".to_owned(),
                aoi_name: "Perf AOI".to_owned(),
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
                candidates: vec![SnapshotItem {
                    item_id: "ITEM-0".to_owned(),
                    provider_id: "asf.sentinel1".to_owned(),
                    display_name: "ITEM-0.zip".to_owned(),
                    acquisition_datetime: Some("2026-08-19T00:00:00Z".to_owned()),
                    footprint_geojson: None,
                    metadata: Map::new(),
                    payload: Map::from_iter([(
                        "file_size_remote".to_owned(),
                        json!(1_000_000_u64),
                    )]),
                    asset_access: None,
                    execution_policy: None,
                }],
            },
            workbench: SearchWorkbenchState {
                batch_id: "prog-batch".to_owned(),
                checked_item_ids: vec![],
                page_index: 0,
                page_size: 100,
                revision: 0,
            },
        })
        .expect("save batch");
    store
        .create_task(&StoreCreateTaskRequest {
            task_id: "prog-task".to_owned(),
            batch_id: "prog-batch".to_owned(),
            selected_item_ids: vec!["ITEM-0".to_owned()],
            checked_item_ids: vec![],
            page_index: 0,
            page_size: 100,
            output_root,
            layout: DownloadLayout::Direct,
            concurrency: 1,
            created_at: "2026-08-19T00:00:00Z".to_owned(),
        })
        .expect("create task");

    let start = Instant::now();
    for i in 1..=1_000_u64 {
        let rev = store
            .save_scheduler_download_progress(&DownloadItemProgress {
                task_id: "prog-task".to_owned(),
                item_id: "ITEM-0".to_owned(),
                status: DownloadItemStatus::Active,
                bytes_completed: i * 1_000,
                total_bytes: Some(1_000_000),
                bytes_per_second: 1_000_000.0,
                attempt: 1,
                updated_at: "2026-08-19T00:00:01Z".to_owned(),
            })
            .expect("save progress");
        assert_eq!(rev, i);
    }
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let verify_conn = Connection::open(database.path()).expect("open verify");
    let journal_mode: String = verify_conn
        .query_row("PRAGMA journal_mode;", [], |r| r.get(0))
        .expect("journal_mode");
    assert_eq!(journal_mode, "wal");
    // PRAGMA synchronous is per-connection and asserted directly in
    // perf_w1a_pragmas_and_summary_invalidation_triggers; keep the ceiling
    // tight in release while allowing loaded Windows debug CI runners headroom
    // above synchronous=FULL (10s+ for 1,000 commits).
    let limit_ms = if cfg!(debug_assertions) {
        3_000.0
    } else {
        300.0
    };
    println!("PERF_W1A_PROGRESS_1000_MS={elapsed_ms:.2} limit_ms={limit_ms:.0}");
    assert!(
        elapsed_ms < limit_ms,
        "1,000 sequential progress writes took {elapsed_ms:.2}ms (target <{limit_ms:.0}ms)"
    );
}

#[test]
fn perf_w1a_100_task_core_restore_cold_and_warm() {
    let database = TempDatabase::new("restore-100");
    seed_100_tasks_with_nisar_and_events(database.path(), 10 * 1024 * 1024);

    let store = TaskStore::open(database.path()).expect("reopen cold");
    let start_cold = Instant::now();
    let restored_cold = store.core_restore(false).expect("core_restore cold");
    let cold_ms = start_cold.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(restored_cold.tasks.len(), 100);
    // Large 10 MiB unverified NISAR anchors must be deferred during cold core_restore.
    let task_0 = restored_cold
        .tasks
        .iter()
        .find(|t| t.task_id == "task-000")
        .expect("task-000");
    assert_eq!(task_0.reusable_verified_bytes, None);

    drop(store);
    let store_reopened = TaskStore::open(database.path()).expect("reopen warm-on-disk");
    let start_reopen = Instant::now();
    let restored_reopen = store_reopened
        .core_restore(false)
        .expect("core_restore reopened");
    let reopen_ms = start_reopen.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(restored_reopen.tasks.len(), 100);

    let start_warm = Instant::now();
    let restored_warm = store_reopened
        .core_restore(false)
        .expect("core_restore warm");
    let warm_ms = start_warm.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(restored_warm.tasks.len(), 100);

    println!(
        "PERF_W1A_CORE_RESTORE_100_FIRST_MS={cold_ms:.2} REOPEN_MS={reopen_ms:.2} WARM_MS={warm_ms:.2}"
    );
    let reopen_budget_ms = if cfg!(debug_assertions) { 60.0 } else { 15.0 };
    assert!(
        reopen_ms < reopen_budget_ms,
        "100-task reopened core_restore(false) took {reopen_ms:.2}ms (budget <{reopen_budget_ms:.0}ms)"
    );
    assert!(
        warm_ms < 15.0,
        "100-task warm core_restore(false) took {warm_ms:.2}ms (target <15ms)"
    );

    // Explicit on-demand verification validates full 10 MiB canonical JSON + SHA-256 and caches it.
    let verified = store_reopened
        .verify_nisar_subset_recovery_telemetry("task-000")
        .expect("verify large anchor");
    assert_eq!(verified, Some((4_096, 1_024)));

    // Subsequent core_restore now projects the cached verified telemetry without re-hashing!
    let after_verify_start = Instant::now();
    let after_verify = store_reopened
        .core_restore(false)
        .expect("core_restore after verify");
    let after_verify_ms = after_verify_start.elapsed().as_secs_f64() * 1000.0;
    println!("PERF_W1A_CORE_RESTORE_AFTER_NISAR_VERIFY_MS={after_verify_ms:.2}");
    let task_0_after = after_verify
        .tasks
        .iter()
        .find(|t| t.task_id == "task-000")
        .expect("task-000 after verify");
    assert_eq!(task_0_after.reusable_verified_bytes, Some(4_096));
    assert_eq!(task_0_after.reused_verified_bytes, Some(1_024));
    assert!(after_verify_ms < 15.0);

    // Tampering canonical_json must fire the invalidation trigger and fail closed on verify.
    drop(store_reopened);
    let conn = Connection::open(database.path()).expect("raw tamper");
    conn.execute(
        "UPDATE nisar_subset_execution_anchors_v2 SET canonical_json = '{}' WHERE task_id = 'task-000'",
        [],
    )
    .expect("tamper anchor");
    let (verified_sha, cached_json): (Option<String>, Option<String>) = conn
        .query_row(
            "SELECT verified_record_sha256, recovery_telemetry_json
             FROM nisar_subset_execution_anchors_v2 WHERE task_id = 'task-000'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("query trigger effect");
    assert_eq!(verified_sha, None, "trigger must clear verified digest");
    assert_eq!(cached_json, None, "trigger must clear cached telemetry");
    drop(conn);

    let store_tampered = TaskStore::open(database.path()).expect("reopen tampered");
    assert!(
        store_tampered
            .verify_nisar_subset_recovery_telemetry("task-000")
            .is_err(),
        "tampered anchor must still fail full integrity verification"
    );
}

#[test]
fn perf_w1a_pragmas_and_summary_invalidation_triggers() {
    let database = TempDatabase::new("pragmas-triggers");
    let mut store = TaskStore::open(database.path()).expect("open");
    let health = store.health().expect("health");
    assert_eq!(health.synchronous, 1, "WAL synchronous must be NORMAL (1)");
    assert_eq!(health.journal_mode.to_ascii_lowercase(), "wal");

    let output_root = database.path().parent().expect("parent").join("trig-out");
    store
        .save_search_batch(&StoreSearchBatchRequest {
            activate_workbench: true,
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: "trig-batch".to_owned(),
                provider_id: "asf.sentinel1".to_owned(),
                created_at: "2026-08-19T00:00:00Z".to_owned(),
                aoi_name: "Trig AOI".to_owned(),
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
                candidates: vec![SnapshotItem {
                    item_id: "ITEM-T".to_owned(),
                    provider_id: "asf.sentinel1".to_owned(),
                    display_name: "ITEM-T.zip".to_owned(),
                    acquisition_datetime: Some("2026-08-19T00:00:00Z".to_owned()),
                    footprint_geojson: None,
                    metadata: Map::new(),
                    payload: Map::from_iter([(
                        "file_size_remote".to_owned(),
                        json!(1_000_000_u64),
                    )]),
                    asset_access: None,
                    execution_policy: None,
                }],
            },
            workbench: SearchWorkbenchState {
                batch_id: "trig-batch".to_owned(),
                checked_item_ids: vec![],
                page_index: 0,
                page_size: 100,
                revision: 0,
            },
        })
        .expect("save batch");
    store
        .create_task(&StoreCreateTaskRequest {
            task_id: "trig-task".to_owned(),
            batch_id: "trig-batch".to_owned(),
            selected_item_ids: vec!["ITEM-T".to_owned()],
            checked_item_ids: vec![],
            page_index: 0,
            page_size: 100,
            output_root,
            layout: DownloadLayout::Direct,
            concurrency: 1,
            created_at: "2026-08-19T00:00:00Z".to_owned(),
        })
        .expect("create task");

    let initial = store.core_restore(false).expect("initial restore");
    assert_eq!(initial.tasks[0].transferred_bytes, 0);

    store
        .save_scheduler_download_progress(&DownloadItemProgress {
            task_id: "trig-task".to_owned(),
            item_id: "ITEM-T".to_owned(),
            status: DownloadItemStatus::Active,
            bytes_completed: 250_000,
            total_bytes: Some(1_000_000),
            bytes_per_second: 50_000.0,
            attempt: 1,
            updated_at: "2026-08-19T00:00:01Z".to_owned(),
        })
        .expect("save progress");
    let after_progress = store.core_restore(false).expect("after progress restore");
    assert_eq!(
        after_progress.tasks[0].other_bytes + after_progress.tasks[0].active_bytes,
        250_000,
        "telemetry_summary_json must invalidate and recompute after progress write"
    );

    // P2-2: core_restore inside BEGIN DEFERRED read transaction must never fail with SQLITE_BUSY_SNAPSHOT.
    let in_read_tx = store
        .with_read_transaction(|s| s.core_restore(false))
        .expect("core_restore inside with_read_transaction");
    assert_eq!(in_read_tx.tasks.len(), 1);
    assert_eq!(
        in_read_tx.tasks[0].other_bytes + in_read_tx.tasks[0].active_bytes,
        250_000
    );

    // P2-1: task_snapshots_invalidate_telemetry trigger exists and fires on snapshot_json updates.
    drop(store);
    let conn = Connection::open(database.path()).expect("raw conn");
    let trigger_exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger' AND name='task_snapshots_invalidate_telemetry')",
            [],
            |r| r.get(0),
        )
        .expect("check trigger");
    assert!(
        trigger_exists,
        "task_snapshots_invalidate_telemetry trigger must exist in schema v46+"
    );
    drop(conn);
}

#[test]
fn perf_w1a_p1_1_tampered_large_nisar_anchor_rejected_and_cas_populates_cache() {
    let database = TempDatabase::new("nisar-p1-1");
    let mut store = TaskStore::open(database.path()).expect("open");
    let output_root = database.path().parent().expect("parent").join("p1-1-out");

    let item = SnapshotItem {
        item_id: "ITEM-NISAR-0".to_owned(),
        provider_id: "asf.nasa.earthdata".to_owned(),
        display_name: "nisar-scene.h5".to_owned(),
        acquisition_datetime: Some("2026-08-19T00:00:00Z".to_owned()),
        footprint_geojson: None,
        metadata: Map::from_iter([
            (
                "dataset".to_owned(),
                json!("sar.nisar.l.rslc.provisional.v1"),
            ),
            (
                "delivery_kind".to_owned(),
                json!("remote_derived_subset_v2"),
            ),
        ]),
        payload: Map::from_iter([("file_size_remote".to_owned(), json!(10_000_000_u64))]),
        asset_access: None,
        execution_policy: None,
    };
    store
        .save_search_batch(&StoreSearchBatchRequest {
            activate_workbench: true,
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: "p1-1-batch".to_owned(),
                provider_id: "asf.nasa.earthdata".to_owned(),
                created_at: "2026-08-19T00:00:00Z".to_owned(),
                aoi_name: "NISAR AOI".to_owned(),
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
                candidates: vec![item],
            },
            workbench: SearchWorkbenchState {
                batch_id: "p1-1-batch".to_owned(),
                checked_item_ids: vec![],
                page_index: 0,
                page_size: 100,
                revision: 0,
            },
        })
        .expect("save batch");
    store
        .create_task(&StoreCreateTaskRequest {
            task_id: "nisar-p1-1-task".to_owned(),
            batch_id: "p1-1-batch".to_owned(),
            selected_item_ids: vec!["ITEM-NISAR-0".to_owned()],
            checked_item_ids: vec![],
            page_index: 0,
            page_size: 100,
            output_root,
            layout: DownloadLayout::Direct,
            concurrency: 1,
            created_at: "2026-08-19T00:00:00Z".to_owned(),
        })
        .expect("create task");

    // 1. Valid >256 KiB anchor inserted directly with NULL cache columns (simulating v45 upgrade):
    //    core_restore defers it, a read-only WAL handle still verifies and returns totals,
    //    and a writer handle backfills the cache so subsequent core_restore calls project them.
    let (lineage, record_sha256, canonical) = build_large_nisar_anchor(300 * 1024);
    drop(store);
    let conn = Connection::open(database.path()).expect("raw insert");
    conn.execute(
        "INSERT INTO nisar_subset_execution_anchors_v2(
            task_id, item_id, anchor_kind, lineage_key_sha256, record_sha256, canonical_json
         ) VALUES ('nisar-p1-1-task', 'ITEM-NISAR-0', ?1, ?2, ?3, ?4)",
        params![
            insar_store::NISAR_SUBSET_SCIENCE_CHECKPOINT_ANCHOR_V2_KIND,
            lineage,
            record_sha256,
            canonical,
        ],
    )
    .expect("insert large anchor");
    drop(conn);

    let ro_store = TaskStore::open_wal_read_only(database.path()).expect("open read-only WAL");
    assert!(ro_store.is_read_only());
    assert!(ro_store
        .task_has_uncached_large_nisar_anchor("nisar-p1-1-task")
        .expect("check uncached large anchor"));
    let ro_cold = ro_store.core_restore(false).expect("ro cold core_restore");
    assert_eq!(ro_cold.tasks[0].reusable_verified_bytes, None);
    let ro_verified = ro_store
        .verify_nisar_subset_recovery_telemetry("nisar-p1-1-task")
        .expect("read-only handle must still verify >256 KiB anchor");
    assert_eq!(ro_verified, Some((4_096, 1_024)));
    let ro_page = ro_store
        .load_task_page(&insar_core::StoreTaskPageRequest {
            task_id: "nisar-p1-1-task".to_owned(),
            expected_revision: 0,
            page_index: 0,
            page_size: 10,
        })
        .expect("read-only load_task_page must verify without writing");
    assert_eq!(ro_page.task_id, "nisar-p1-1-task");
    // Read-only handle must not have mutated the cache columns.
    assert!(ro_store
        .task_has_uncached_large_nisar_anchor("nisar-p1-1-task")
        .expect("still uncached after read-only verify"));
    drop(ro_store);

    let store = TaskStore::open(database.path()).expect("reopen writer");
    let page = store
        .load_task_page(&insar_core::StoreTaskPageRequest {
            task_id: "nisar-p1-1-task".to_owned(),
            expected_revision: 0,
            page_index: 0,
            page_size: 10,
        })
        .expect("load_task_page must verify & cache >256 KiB anchor");
    assert_eq!(page.task_id, "nisar-p1-1-task");
    assert!(!store
        .task_has_uncached_large_nisar_anchor("nisar-p1-1-task")
        .expect("cache populated after writer backfill"));
    let after_page = store.core_restore(false).expect("core_restore after page");
    assert_eq!(after_page.tasks[0].reusable_verified_bytes, Some(4_096));
    assert_eq!(after_page.tasks[0].reused_verified_bytes, Some(1_024));

    // 2. Tamper >256 KiB anchor directly in SQL: trigger clears cache AND
    //    load_nisar_subset_execution_anchor_v2 fails closed cryptographically!
    let tampered = canonical.replacen("xxxx", "yyyy", 1);
    drop(store);
    let conn = Connection::open(database.path()).expect("raw tamper");
    conn.execute(
        "UPDATE nisar_subset_execution_anchors_v2 SET canonical_json = ?1 WHERE task_id = 'nisar-p1-1-task'",
        [&tampered],
    )
    .expect("tamper large anchor");
    drop(conn);

    let store = TaskStore::open(database.path()).expect("reopen tampered");
    assert!(
        matches!(
            store.load_nisar_subset_execution_anchor_v2(
                "nisar-p1-1-task",
                "ITEM-NISAR-0",
                insar_store::NISAR_SUBSET_SCIENCE_CHECKPOINT_ANCHOR_V2_KIND,
            ),
            Err(insar_store::StoreError::NisarSubsetExecutionAnchorInvalid)
        ),
        "tampered >256 KiB anchor must fail closed on load_nisar_subset_execution_anchor_v2"
    );
}
