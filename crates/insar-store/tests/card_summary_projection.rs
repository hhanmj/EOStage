use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use insar_core::{
    DownloadItemResult, DownloadLayout, DownloadOutcome, FrozenSearchBatch, SearchWorkbenchState,
    SnapshotItem, StoreArchiveTaskRequest, StoreCreateTaskRequest, StoreSearchBatchRequest,
    StoreTaskCommand, StoreUpdateTaskRequest, TaskCardSummaryStitchStatus, TaskStateCommandKind,
};
use insar_store::{
    compute_task_card_summary, parse_card_summary_json, serialize_card_summary_json,
    StoreTaskDemDeliverable, StoreTaskDemDeliverablesRequest, StoreTaskHistoryPageRequest,
    TaskCardSummaryContext, TaskStore, CARD_SUMMARY_MAX_JSON_BYTES, STORE_SCHEMA_VERSION,
};
use rusqlite::Connection;
use serde_json::{json, Map, Value};

struct TempDatabase(PathBuf);

impl TempDatabase {
    fn new(label: &str) -> Self {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        Self(std::env::temp_dir().join(format!(
            "insar-card-summary-{label}-{}-{nonce}-{seq}.sqlite3",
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

fn map(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn make_item(
    id: &str,
    provider_id: &str,
    display_name: &str,
    metadata: Map<String, Value>,
    payload: Map<String, Value>,
) -> SnapshotItem {
    SnapshotItem {
        item_id: id.to_owned(),
        provider_id: provider_id.to_owned(),
        display_name: display_name.to_owned(),
        acquisition_datetime: Some("2026-10-01T00:00:00Z".to_owned()),
        footprint_geojson: None,
        metadata,
        payload,
        asset_access: None,
        execution_policy: None,
    }
}

struct SeedTaskSpec<'a> {
    task_id: &'a str,
    batch_id: &'a str,
    provider_id: &'a str,
    query: Map<String, Value>,
    candidates: Vec<SnapshotItem>,
    layout: DownloadLayout,
    created_at: &'a str,
}

fn seed_batch_and_create_task(store: &mut TaskStore, spec: SeedTaskSpec<'_>) {
    let SeedTaskSpec {
        task_id,
        batch_id,
        provider_id,
        query,
        candidates,
        layout,
        created_at,
    } = spec;
    let ids: Vec<String> = candidates.iter().map(|c| c.item_id.clone()).collect();
    store
        .save_search_batch(&StoreSearchBatchRequest {
            activate_workbench: true,
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: batch_id.to_owned(),
                provider_id: provider_id.to_owned(),
                created_at: created_at.to_owned(),
                aoi_name: "Test AOI".to_owned(),
                aoi_geojson: None,
                query,
                search_stats: None,
                candidates,
            },
            workbench: SearchWorkbenchState {
                batch_id: batch_id.to_owned(),
                checked_item_ids: ids.clone(),
                page_index: 0,
                page_size: 25,
                revision: 0,
            },
        })
        .expect("save batch");
    store
        .create_task(&StoreCreateTaskRequest {
            task_id: task_id.to_owned(),
            batch_id: batch_id.to_owned(),
            selected_item_ids: ids.clone(),
            checked_item_ids: ids,
            page_index: 0,
            page_size: 25,
            output_root: std::env::temp_dir()
                .join("eostage-card-summary-out")
                .join(task_id),
            layout,
            concurrency: 2,
            created_at: created_at.to_owned(),
        })
        .expect("create task");
}

#[test]
fn migration_v45_from_legacy_db_is_instant_and_skips_startup_history_scan() {
    let db = TempDatabase::new("migration-no-scan");
    {
        let mut store = TaskStore::open(db.path()).unwrap();
        let item = make_item(
            "s1-1",
            "asf.sentinel1",
            "S1A_IW_SLC__1SDV_20261001T000000_050000_060000_ABCD",
            map(json!({
                "dataset": "SENTINEL-1",
                "product_family": "SLC",
                "product_type": "SLC",
                "provider": "ASF",
                "beam_mode": "IW",
                "polarization": "VV+VH",
                "flight_direction": "ASCENDING",
                "relative_orbit": 42
            })),
            Map::new(),
        );
        seed_batch_and_create_task(
            &mut store,
            SeedTaskSpec {
                task_id: "hist-legacy-task",
                batch_id: "batch-legacy-hist",
                provider_id: "asf.sentinel1",
                query: map(json!({ "dataset": "SENTINEL-1" })),
                candidates: vec![item],
                layout: DownloadLayout::Sentinel1Slc,
                created_at: "2026-10-01T00:00:00Z",
            },
        );
        store
            .update_scheduler_runtime(&StoreUpdateTaskRequest {
                task_id: "hist-legacy-task".to_owned(),
                expected_revision: 0,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::MarkCompleted,
                    item_ids: vec!["s1-1".to_owned()],
                },
                event_id: "done-hist".to_owned(),
                occurred_at: "2026-10-01T00:01:00Z".to_owned(),
            })
            .unwrap();
        store
            .archive_task(&StoreArchiveTaskRequest {
                task_id: "hist-legacy-task".to_owned(),
                expected_revision: 1,
                archived_at: "2026-10-01T00:02:00Z".to_owned(),
            })
            .unwrap();
    }

    // Rewind schema to pre-45 (clear card_summary_json + reset user_version to 44)
    {
        let conn = Connection::open(db.path()).unwrap();
        conn.execute(
            "UPDATE task_snapshots SET card_summary_json = NULL WHERE task_id = 'hist-legacy-task'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE task_history_summary SET card_summary_json = NULL WHERE task_id = 'hist-legacy-task'",
            [],
        )
        .unwrap();
        // Corrupt the archived snapshot JSON on an unrequested history row; startup MUST NOT touch it.
        conn.execute("DROP TRIGGER IF EXISTS task_snapshots_are_frozen", [])
            .unwrap();
        conn.execute(
            "UPDATE task_snapshots SET snapshot_json = '{not-json' WHERE task_id = 'hist-legacy-task'",
            [],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 44).unwrap();
    }

    let reopened =
        TaskStore::open_existing(db.path()).expect("open & migrate v44 -> v45 succeeds cleanly");
    assert_eq!(
        reopened.health().unwrap().schema_version,
        STORE_SCHEMA_VERSION
    );
    assert_eq!(
        reopened.snapshot_parse_count(),
        0,
        "startup must not scan history"
    );
}

#[test]
fn core_restore_caches_snapshot_headers_and_lazy_backfills_legacy_once() {
    let db = TempDatabase::new("core-restore-cache");
    {
        let mut store = TaskStore::open(db.path()).unwrap();
        let item = make_item(
            "nisar-1",
            "asf.nisar",
            "NISAR_L1_PR_RSLC_001_042_A_001_2005_DHDH_A_20261001T000000_20261001T000010_P00001_F_F_J_001",
            map(json!({
                "dataset": "NISAR",
                "product_family": "NISAR",
                "processing_level": "RSLC",
                "provider": "ASF"
            })),
            map(json!({ "file_size_remote": 1_000_000 })),
        );
        seed_batch_and_create_task(
            &mut store,
            SeedTaskSpec {
                task_id: "active-legacy",
                batch_id: "batch-active-legacy",
                provider_id: "asf.nisar",
                query: map(json!({ "dataset": "NISAR" })),
                candidates: vec![item],
                layout: DownloadLayout::Direct,
                created_at: "2026-10-01T00:00:00Z",
            },
        );
        let stored_raw: Option<String> = Connection::open(db.path())
            .unwrap()
            .query_row(
                "SELECT card_summary_json FROM task_snapshots WHERE task_id = 'active-legacy'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(stored_raw.is_some(), "creation persists card_summary_json");
    }

    // Clear card_summary_json to simulate a pre-v45 active task.
    {
        let conn = Connection::open(db.path()).unwrap();
        conn.execute(
            "UPDATE task_snapshots SET card_summary_json = NULL WHERE task_id = 'active-legacy'",
            [],
        )
        .unwrap();
    }

    let store = TaskStore::open_existing(db.path()).unwrap();
    assert_eq!(store.snapshot_parse_count(), 0);
    let r1 = store.core_restore(false).unwrap();
    assert_eq!(store.snapshot_parse_count(), 1);
    assert_eq!(r1.tasks.len(), 1);
    let cs1 = r1.tasks[0]
        .card_summary
        .as_ref()
        .expect("backfilled on 1st restore");
    assert_eq!(cs1.nisar_bands.as_ref().unwrap().values, vec!["L-Band"]);
    assert_eq!(
        cs1.nisar_product_types.as_ref().unwrap().values,
        vec!["RSLC"]
    );
    assert_eq!(cs1.nisar_frequencies.as_ref().unwrap().values, vec!["A+B"]);
    assert_eq!(
        cs1.nisar_polarizations.as_ref().unwrap().values,
        vec!["HH+HV"]
    );
    assert_eq!(
        cs1.orbit_directions.as_ref().unwrap().values,
        vec!["ascending"]
    );
    assert_eq!(cs1.relative_orbits.as_ref().unwrap().values, vec!["42"]);

    // Verify it persisted back into SQLite.
    let persisted: Option<String> = Connection::open(db.path())
        .unwrap()
        .query_row(
            "SELECT card_summary_json FROM task_snapshots WHERE task_id = 'active-legacy'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(persisted.is_some());

    // Subsequent 1s polls MUST NOT re-parse snapshot_json!
    let r2 = store.core_restore(false).unwrap();
    let r3 = store.core_restore(false).unwrap();
    assert_eq!(
        store.snapshot_parse_count(),
        1,
        "2nd and 3rd core_restore must do 0 parses"
    );
    assert_eq!(r2.tasks[0].card_summary, r1.tasks[0].card_summary);
    assert_eq!(r3.tasks[0].card_summary, r1.tasks[0].card_summary);
}

#[test]
fn history_page_lazy_backfills_once_isolates_corrupt_rows_and_propagates_db_errors() {
    let db = TempDatabase::new("history-lazy-backfill");
    {
        let mut store = TaskStore::open(db.path()).unwrap();
        for (idx, task_id) in [(1, "h-1"), (2, "h-2"), (3, "h-3")] {
            let item = make_item(
                &format!("it-{idx}"),
                "asf.sentinel1",
                &format!("S1A_IW_GRDH_1SDV_2026100{idx}T000000_050000_060000_ABCD"),
                map(json!({
                    "dataset": "SENTINEL-1",
                    "product_family": "GRD",
                    "product_type": "GRD",
                    "provider": "ASF",
                    "beam_mode": "IW",
                    "polarization": "VV+VH",
                    "relative_orbit": 100 + idx
                })),
                Map::new(),
            );
            let bid = format!("b-{task_id}");
            let cat = format!("2026-10-0{idx}T00:00:00Z");
            seed_batch_and_create_task(
                &mut store,
                SeedTaskSpec {
                    task_id,
                    batch_id: &bid,
                    provider_id: "asf.sentinel1",
                    query: map(json!({ "dataset": "SENTINEL-1" })),
                    candidates: vec![item],
                    layout: DownloadLayout::Sentinel1Slc,
                    created_at: &cat,
                },
            );
            store
                .update_scheduler_runtime(&StoreUpdateTaskRequest {
                    task_id: task_id.to_owned(),
                    expected_revision: 0,
                    command: StoreTaskCommand {
                        kind: TaskStateCommandKind::MarkCompleted,
                        item_ids: vec![format!("it-{idx}")],
                    },
                    event_id: format!("done-{task_id}"),
                    occurred_at: format!("2026-10-0{idx}T00:01:00Z"),
                })
                .unwrap();
            store
                .archive_task(&StoreArchiveTaskRequest {
                    task_id: task_id.to_owned(),
                    expected_revision: 1,
                    archived_at: format!("2026-10-0{idx}T00:02:00Z"),
                })
                .unwrap();
        }
    }

    // Clear card_summary_json across all history rows and corrupt ONLY h-2's snapshot JSON.
    {
        let conn = Connection::open(db.path()).unwrap();
        conn.execute(
            "UPDATE task_history_summary SET card_summary_json = NULL",
            [],
        )
        .unwrap();
        conn.execute("UPDATE task_snapshots SET card_summary_json = NULL", [])
            .unwrap();
        conn.execute("DROP TRIGGER IF EXISTS task_snapshots_are_frozen", [])
            .unwrap();
        conn.execute(
            "UPDATE task_snapshots SET snapshot_json = '{corrupt-legacy-blob' WHERE task_id = 'h-2'",
            [],
        )
        .unwrap();
    }

    let store = TaskStore::open_existing(db.path()).unwrap();
    let page1 = store
        .load_task_history_page(&StoreTaskHistoryPageRequest {
            page_size: 2,
            after_archived_at_epoch_ms: None,
            after_task_id: None,
        })
        .unwrap();
    // Returned in DESC archived_at order: h-3 (valid), h-2 (corrupt isolated per-row).
    assert_eq!(page1.items.len(), 2);
    assert_eq!(page1.items[0].task.task_id, "h-3");
    assert!(page1.items[0].task.card_summary.is_some());
    assert_eq!(
        page1.items[0]
            .task
            .card_summary
            .as_ref()
            .unwrap()
            .relative_orbits
            .as_ref()
            .unwrap()
            .values,
        vec!["103"]
    );
    assert_eq!(page1.items[1].task.task_id, "h-2");
    assert_eq!(
        page1.items[1].task.card_summary, None,
        "corrupt row isolated without failing sibling"
    );
    assert_eq!(
        store.snapshot_parse_count(),
        2,
        "only the 2 rows on page 1 were touched; h-1 untouched"
    );

    // Page 2 (h-1) parses ONLY h-1 once; re-reading page 1 parses only unpersisted h-2 or if persisted h-3 skips h-3.
    let page2 = store
        .load_task_history_page(&StoreTaskHistoryPageRequest {
            page_size: 2,
            after_archived_at_epoch_ms: page1.next_cursor.as_ref().map(|c| c.archived_at_epoch_ms),
            after_task_id: page1.next_cursor.as_ref().map(|c| c.task_id.clone()),
        })
        .unwrap();
    assert_eq!(page2.items.len(), 1);
    assert_eq!(page2.items[0].task.task_id, "h-1");
    assert!(page2.items[0].task.card_summary.is_some());
    assert_eq!(store.snapshot_parse_count(), 3);

    // 2nd read of valid page 2 MUST perform 0 parses!
    let page2_again = store
        .load_task_history_page(&StoreTaskHistoryPageRequest {
            page_size: 2,
            after_archived_at_epoch_ms: page1.next_cursor.as_ref().map(|c| c.archived_at_epoch_ms),
            after_task_id: page1.next_cursor.as_ref().map(|c| c.task_id.clone()),
        })
        .unwrap();
    assert!(page2_again.items[0].task.card_summary.is_some());
    assert_eq!(
        store.snapshot_parse_count(),
        3,
        "2nd read of materialized history page does 0 parses"
    );

    // Genuine SQLite DB error MUST propagate as Err (never swallowed as None).
    {
        let conn = Connection::open(db.path()).unwrap();
        conn.execute("DROP TABLE task_history_summary", []).unwrap();
    }
    let err = store.load_task_history_page(&StoreTaskHistoryPageRequest {
        page_size: 2,
        after_archived_at_epoch_ms: None,
        after_task_id: None,
    });
    assert!(err.is_err(), "genuine DB error must propagate");
}

#[test]
fn ten_thousand_scene_task_creates_exact_bounded_card_summary_json() {
    let db = TempDatabase::new("ten-k");
    let mut store = TaskStore::open(db.path()).unwrap();
    let mut items = Vec::with_capacity(10_000);
    for i in 0..10_000 {
        items.push(make_item(
            &format!("scene-{i:05}"),
            "asf.sentinel1",
            &format!("S1A_IW_SLC__1SDV_20261001T000000_{i:06}_000001_ABCD"),
            map(json!({
                "dataset": "SENTINEL-1",
                "product_family": "SLC",
                "product_type": "SLC",
                "provider": "ASF",
                "beam_mode": "IW",
                "polarization": "VV+VH",
                "flight_direction": "DESCENDING",
                "relative_orbit": (i % 175) + 1
            })),
            Map::new(),
        ));
    }
    seed_batch_and_create_task(
        &mut store,
        SeedTaskSpec {
            task_id: "task-10k",
            batch_id: "batch-10k",
            provider_id: "asf.sentinel1",
            query: map(json!({ "dataset": "SENTINEL-1" })),
            candidates: items,
            layout: DownloadLayout::Sentinel1Slc,
            created_at: "2026-10-01T00:00:00Z",
        },
    );

    let json: String = Connection::open(db.path())
        .unwrap()
        .query_row(
            "SELECT card_summary_json FROM task_snapshots WHERE task_id = 'task-10k'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        json.len() <= CARD_SUMMARY_MAX_JSON_BYTES,
        "10k item summary exceeded 4KB limit: {}",
        json.len()
    );
    let parsed = parse_card_summary_json(&json).unwrap();
    let rel_orbits = parsed.relative_orbits.as_ref().unwrap();
    assert_eq!(rel_orbits.total_unique_count, 175);
    assert!(rel_orbits.values.len() <= 16);
    assert_eq!(parsed.sar_modes.as_ref().unwrap().values, vec!["IW"]);
    assert_eq!(
        parsed.orbit_directions.as_ref().unwrap().values,
        vec!["descending"]
    );
}

#[test]
fn stitch_outcome_and_dem_deliverables_update_on_settlement_and_archive() {
    let db = TempDatabase::new("terminal-outcomes");
    let mut store = TaskStore::open(db.path()).unwrap();

    // 1. Stitch task
    let n1 = make_item(
        "f1",
        "asf.nisar",
        "NISAR_L2_PR_GCOV_001_042_A_001_2005_DHDH_A_20261001T000000_20261001T000010_P00001_F_F_J_001",
        map(json!({
            "dataset": "NISAR",
            "product_family": "NISAR",
            "processing_level": "GCOV",
            "provider": "ASF",
            "mosaic_adjacent_frames": true
        })),
        Map::new(),
    );
    let n2 = make_item(
        "f2",
        "asf.nisar",
        "NISAR_L2_PR_GCOV_001_042_A_002_2005_DHDH_A_20261001T000010_20261001T000020_P00001_F_F_J_001",
        map(json!({
            "dataset": "NISAR",
            "product_family": "NISAR",
            "processing_level": "GCOV",
            "provider": "ASF",
            "mosaic_adjacent_frames": true
        })),
        Map::new(),
    );
    seed_batch_and_create_task(
        &mut store,
        SeedTaskSpec {
            task_id: "stitch-1",
            batch_id: "b-stitch-1",
            provider_id: "asf.nisar",
            query: map(json!({ "dataset": "NISAR", "mosaic_adjacent_frames": true })),
            candidates: vec![n1, n2],
            layout: DownloadLayout::Direct,
            created_at: "2026-10-01T00:00:00Z",
        },
    );
    let before = store.core_restore(false).unwrap();
    let cs_before = before.tasks[0].card_summary.as_ref().unwrap();
    assert_eq!(
        cs_before.stitch_outcome.as_ref().unwrap().status,
        TaskCardSummaryStitchStatus::Planned
    );

    store
        .record_multiframe_synthesis_event(
            "stitch-1",
            "l2_mosaic",
            "l2_mosaic_completed",
            Some("g1"),
            None,
            "2026-10-01T00:01:00Z",
        )
        .unwrap();
    store
        .update_scheduler_runtime(&StoreUpdateTaskRequest {
            task_id: "stitch-1".to_owned(),
            expected_revision: 1,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::MarkCompleted,
                item_ids: vec!["f1".to_owned()],
            },
            event_id: "complete-stitch-1".to_owned(),
            occurred_at: "2026-10-01T00:01:20Z".to_owned(),
        })
        .unwrap();
    store
        .update_scheduler_runtime(&StoreUpdateTaskRequest {
            task_id: "stitch-1".to_owned(),
            expected_revision: 2,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::MarkCompleted,
                item_ids: vec!["f2".to_owned()],
            },
            event_id: "complete-stitch-2".to_owned(),
            occurred_at: "2026-10-01T00:01:30Z".to_owned(),
        })
        .unwrap();
    let _ = store
        .update_completed_item_destinations_atomic("stitch-1", &[])
        .unwrap();
    let stitched_active = store.core_restore(true).unwrap();
    assert_eq!(
        stitched_active.tasks[0]
            .card_summary
            .as_ref()
            .unwrap()
            .stitch_outcome
            .as_ref()
            .unwrap()
            .status,
        TaskCardSummaryStitchStatus::Stitched
    );
    store
        .archive_task(&StoreArchiveTaskRequest {
            task_id: "stitch-1".to_owned(),
            expected_revision: 3,
            archived_at: "2026-10-01T00:02:00Z".to_owned(),
        })
        .unwrap();
    let hist = store
        .load_task_history_page(&StoreTaskHistoryPageRequest {
            page_size: 10,
            after_archived_at_epoch_ms: None,
            after_task_id: None,
        })
        .unwrap();
    assert_eq!(
        hist.items[0]
            .task
            .card_summary
            .as_ref()
            .unwrap()
            .stitch_outcome
            .as_ref()
            .unwrap()
            .status,
        TaskCardSummaryStitchStatus::Stitched
    );

    // 2. DEM task deliverables settlement
    let dem_item = make_item(
        "dem-1",
        "dem.cop30.v1",
        "Copernicus DEM 30m",
        map(json!({
            "dataset": "COP30",
            "provider": "compat.dem"
        })),
        Map::new(),
    );
    seed_batch_and_create_task(
        &mut store,
        SeedTaskSpec {
            task_id: "dem-task-1",
            batch_id: "b-dem-1",
            provider_id: "dem.cop30.v1",
            query: map(json!({ "dataset": "COP30" })),
            candidates: vec![dem_item],
            layout: DownloadLayout::Direct,
            created_at: "2026-10-02T00:00:00Z",
        },
    );
    let dem_root = std::env::temp_dir()
        .join("eostage-card-summary-out")
        .join("dem-task-1");
    store
        .record_task_dem_deliverables(&StoreTaskDemDeliverablesRequest {
            task_id: "dem-task-1".to_owned(),
            item_id: "dem-1".to_owned(),
            deliverables: vec![
                StoreTaskDemDeliverable {
                    role: "raw_dem".to_owned(),
                    path: dem_root
                        .join("dem_raw_test.tif")
                        .to_string_lossy()
                        .into_owned(),
                    size_bytes: 1024,
                },
                StoreTaskDemDeliverable {
                    role: "ellipsoid_dem".to_owned(),
                    path: dem_root
                        .join("dem_ellipsoid.tif")
                        .to_string_lossy()
                        .into_owned(),
                    size_bytes: 1024,
                },
                StoreTaskDemDeliverable {
                    role: "sarscape_dem".to_owned(),
                    path: dem_root
                        .join("dem_sarscape_dem")
                        .to_string_lossy()
                        .into_owned(),
                    size_bytes: 1024,
                },
            ],
            occurred_at: "2026-10-02T00:00:30Z".to_owned(),
        })
        .unwrap();
    let dem_restored = store.core_restore(false).unwrap();
    let dem_cs = dem_restored
        .tasks
        .iter()
        .find(|t| t.task_id == "dem-task-1")
        .unwrap()
        .card_summary
        .as_ref()
        .unwrap();
    assert_eq!(
        dem_cs.dem_vertical_datum.as_deref(),
        Some("wgs84_ellipsoid")
    );
    assert_eq!(
        dem_cs.dem_formats.as_ref().unwrap().values,
        vec!["GeoTIFF", "SARscape"]
    );
    let dems = dem_cs.dem_deliverables.as_ref().unwrap();
    assert!(
        dems.has_raw_dem && dems.has_ellipsoid_dem && dems.has_sarscape_dem && dems.has_geotiff
    );
    let serialized = serialize_card_summary_json(dem_cs).unwrap();
    assert!(serialized.len() <= CARD_SUMMARY_MAX_JSON_BYTES);

    // 3. Atmosphere & single-scene readable name check
    let atmo_item = make_item(
        "gacos-1",
        "gacos.Newcastle",
        "2026-10-03",
        map(json!({ "dataset": "GACOS", "utc_hour": 6, "output_format": "binary" })),
        map(json!({ "dates": ["2026-10-03"], "utc_hour": 6, "output_format": "binary" })),
    );
    let cs_atmo = compute_task_card_summary(&TaskCardSummaryContext {
        task_id: "atmo-1",
        batch_id: "b-atmo",
        provider_id: "gacos.Newcastle",
        dataset_id: Some("GACOS"),
        task_type: None,
        status: None,
        selected_item_ids: &["gacos-1".to_owned()],
        completed_item_ids: Some(&[]),
        skipped_item_ids: &[],
        selected_products: &[atmo_item],
        query: &map(json!({ "utc_hour": 6, "dates": ["2026-10-03"] })),
        operation: None,
        destinations_by_item: &HashMap::new(),
        dem_deliverables_by_item: &HashMap::new(),
        synthesis_events: &[],
    });
    assert_eq!(
        cs_atmo.atmo_utc_times.as_ref().unwrap().values,
        vec!["06:00 UTC"]
    );
    assert_eq!(
        cs_atmo.atmo_formats.as_ref().unwrap().values,
        vec!["Binary (.ztd)"]
    );
    assert_eq!(cs_atmo.atmo_date_count, 1);
    assert_eq!(cs_atmo.single_scene_name.as_deref(), Some("2026-10-03"));
}

#[test]
fn download_result_destination_update_refreshes_canonical_stitch_output() {
    let db = TempDatabase::new("stitch-dest-refresh");
    let mut store = TaskStore::open(db.path()).unwrap();
    let item1 = make_item(
        "c1",
        "asf.nisar",
        "NISAR_L1_PR_RSLC_001_042_A_001_2005_DHDH_A_20261001T000000_20261001T000010_P00001_F_F_J_001",
        map(json!({
            "dataset": "NISAR",
            "processing_level": "RSLC",
            "concat_adjacent_rslc_frames": true
        })),
        Map::new(),
    );
    let item2 = make_item(
        "c2",
        "asf.nisar",
        "NISAR_L1_PR_RSLC_001_042_A_002_2005_DHDH_A_20261001T000010_20261001T000020_P00001_F_F_J_001",
        map(json!({
            "dataset": "NISAR",
            "processing_level": "RSLC",
            "concat_adjacent_rslc_frames": true
        })),
        Map::new(),
    );
    seed_batch_and_create_task(
        &mut store,
        SeedTaskSpec {
            task_id: "stitch-dest",
            batch_id: "b-sd",
            provider_id: "asf.nisar",
            query: map(json!({ "dataset": "NISAR", "concat_adjacent_rslc_frames": true })),
            candidates: vec![item1, item2],
            layout: DownloadLayout::Direct,
            created_at: "2026-10-01T00:00:00Z",
        },
    );
    let test_dest_root = std::env::temp_dir().join("eostage-card-summary-stitch");
    store
        .save_download_result(
            &DownloadItemResult {
                task_id: "stitch-dest".to_owned(),
                item_id: "c1".to_owned(),
                outcome: DownloadOutcome::Completed,
                destination: test_dest_root.join("raw.h5"),
                bytes_written: 100,
                finished_at: "2026-10-01T00:00:20Z".to_owned(),
                attempt_count: 1,
                failure: None,
            },
            0,
        )
        .unwrap();
    store
        .save_download_result(
            &DownloadItemResult {
                task_id: "stitch-dest".to_owned(),
                item_id: "c2".to_owned(),
                outcome: DownloadOutcome::Completed,
                destination: test_dest_root.join("raw2.h5"),
                bytes_written: 100,
                finished_at: "2026-10-01T00:00:25Z".to_owned(),
                attempt_count: 1,
                failure: None,
            },
            1,
        )
        .unwrap();
    store
        .update_scheduler_runtime(&StoreUpdateTaskRequest {
            task_id: "stitch-dest".to_owned(),
            expected_revision: 0,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::MarkCompleted,
                item_ids: vec!["c1".to_owned()],
            },
            event_id: "done-c1".to_owned(),
            occurred_at: "2026-10-01T00:00:30Z".to_owned(),
        })
        .unwrap();
    store
        .update_scheduler_runtime(&StoreUpdateTaskRequest {
            task_id: "stitch-dest".to_owned(),
            expected_revision: 1,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::MarkCompleted,
                item_ids: vec!["c2".to_owned()],
            },
            event_id: "done-c2".to_owned(),
            occurred_at: "2026-10-01T00:00:35Z".to_owned(),
        })
        .unwrap();
    store
        .update_completed_item_destinations_atomic(
            "stitch-dest",
            &[(
                "c1".to_owned(),
                test_dest_root.join("NISAR_L1_PR_RSLC_001_042_A_F001-002_2005_DHDH_A_CONCAT.h5"),
            )],
        )
        .unwrap();
    let restored = store.core_restore(true).unwrap();
    let so = restored.tasks[0]
        .card_summary
        .as_ref()
        .unwrap()
        .stitch_outcome
        .as_ref()
        .unwrap();
    assert!(so.has_canonical_output);
    assert_eq!(so.frame_span.as_deref(), Some("F001-002"));
    assert_eq!(so.frame_count, Some(2));
}

#[test]
fn history_backfill_dual_table_write_is_atomic_on_snapshot_trigger_failure() {
    let db = TempDatabase::new("atomic-backfill");
    {
        let mut store = TaskStore::open(db.path()).unwrap();
        let item = make_item(
            "s1-atom",
            "asf.sentinel1",
            "S1A_IW_SLC__1SDV_20261001T000000",
            map(json!({ "beam_mode": "IW", "polarization": "VV+VH" })),
            Map::new(),
        );
        seed_batch_and_create_task(
            &mut store,
            SeedTaskSpec {
                task_id: "hist-atomic-1",
                batch_id: "b-atom",
                provider_id: "asf.sentinel1",
                query: map(json!({ "dataset": "SENTINEL-1" })),
                candidates: vec![item],
                layout: DownloadLayout::Sentinel1Slc,
                created_at: "2026-10-01T00:00:00Z",
            },
        );
        store
            .update_scheduler_runtime(&StoreUpdateTaskRequest {
                task_id: "hist-atomic-1".to_owned(),
                expected_revision: 0,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::MarkCompleted,
                    item_ids: vec!["s1-atom".to_owned()],
                },
                event_id: "ev-atom".to_owned(),
                occurred_at: "2026-10-01T00:01:00Z".to_owned(),
            })
            .unwrap();
        store
            .archive_task(&StoreArchiveTaskRequest {
                task_id: "hist-atomic-1".to_owned(),
                expected_revision: 1,
                archived_at: "2026-10-01T00:02:00Z".to_owned(),
            })
            .unwrap();
    }

    {
        let conn = Connection::open(db.path()).unwrap();
        conn.execute_batch(
            "UPDATE task_snapshots SET card_summary_json = NULL WHERE task_id = 'hist-atomic-1';
             UPDATE task_history_summary SET card_summary_json = NULL WHERE task_id = 'hist-atomic-1';
             CREATE TRIGGER fail_snapshot_backfill
             BEFORE UPDATE OF card_summary_json ON task_snapshots
             FOR EACH ROW
             BEGIN
                 SELECT RAISE(ABORT, 'inject_snapshot_write_failure');
             END;",
        )
        .unwrap();
    }

    {
        let store = TaskStore::open(db.path()).unwrap();
        let err = store
            .load_task_history_page(&StoreTaskHistoryPageRequest {
                page_size: 20,
                after_archived_at_epoch_ms: None,
                after_task_id: None,
            })
            .unwrap_err();
        assert!(!err.to_string().is_empty());
    }

    // Verify no half-written row was committed to task_history_summary.
    {
        let conn = Connection::open(db.path()).unwrap();
        let hist_json: Option<String> = conn
            .query_row(
                "SELECT card_summary_json FROM task_history_summary WHERE task_id = 'hist-atomic-1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let snap_json: Option<String> = conn
            .query_row(
                "SELECT card_summary_json FROM task_snapshots WHERE task_id = 'hist-atomic-1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            hist_json.is_none(),
            "task_history_summary must roll back cleanly"
        );
        assert!(snap_json.is_none());
        conn.execute_batch("DROP TRIGGER fail_snapshot_backfill;")
            .unwrap();
    }

    // Once trigger clears, retry backfills BOTH tables atomically.
    let store = TaskStore::open(db.path()).unwrap();
    let page = store
        .load_task_history_page(&StoreTaskHistoryPageRequest {
            page_size: 20,
            after_archived_at_epoch_ms: None,
            after_task_id: None,
        })
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert!(page.items[0].task.card_summary.is_some());

    let conn = Connection::open(db.path()).unwrap();
    let hist_json: Option<String> = conn
        .query_row(
            "SELECT card_summary_json FROM task_history_summary WHERE task_id = 'hist-atomic-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let snap_json: Option<String> = conn
        .query_row(
            "SELECT card_summary_json FROM task_snapshots WHERE task_id = 'hist-atomic-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(hist_json.is_some());
    assert_eq!(hist_json, snap_json);
}

#[test]
fn history_page_isolates_corrupt_runtime_json_without_breaking_siblings() {
    let db = TempDatabase::new("corrupt-runtime-isolation");
    {
        let mut store = TaskStore::open(db.path()).unwrap();
        for (idx, (task_id, batch_id, created_at, archived_at)) in [
            (
                "hist-bad-rt",
                "b-bad-rt",
                "2026-10-01T00:00:00Z",
                "2026-10-01T00:01:00Z",
            ),
            (
                "hist-good-rt",
                "b-good-rt",
                "2026-10-01T00:02:00Z",
                "2026-10-01T00:03:00Z",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let item = make_item(
                &format!("item-{idx}"),
                "asf.sentinel1",
                &format!("S1A_IW_SLC__1SDV_20261001T00000{idx}"),
                map(json!({ "beam_mode": "IW", "polarization": "VV+VH" })),
                Map::new(),
            );
            seed_batch_and_create_task(
                &mut store,
                SeedTaskSpec {
                    task_id,
                    batch_id,
                    provider_id: "asf.sentinel1",
                    query: map(json!({ "dataset": "SENTINEL-1" })),
                    candidates: vec![item],
                    layout: DownloadLayout::Sentinel1Slc,
                    created_at,
                },
            );
            store
                .update_scheduler_runtime(&StoreUpdateTaskRequest {
                    task_id: task_id.to_owned(),
                    expected_revision: 0,
                    command: StoreTaskCommand {
                        kind: TaskStateCommandKind::MarkCompleted,
                        item_ids: vec![format!("item-{idx}")],
                    },
                    event_id: format!("ev-{idx}"),
                    occurred_at: archived_at.to_owned(),
                })
                .unwrap();
            store
                .archive_task(&StoreArchiveTaskRequest {
                    task_id: task_id.to_owned(),
                    expected_revision: 1,
                    archived_at: archived_at.to_owned(),
                })
                .unwrap();
        }
    }

    {
        let conn = Connection::open(db.path()).unwrap();
        conn.execute_batch(
            "UPDATE task_snapshots SET card_summary_json = NULL;
             UPDATE task_history_summary SET card_summary_json = NULL;
             UPDATE task_runtime SET state_json = '{corrupt-runtime' WHERE task_id = 'hist-bad-rt';",
        )
        .unwrap();
    }

    let store = TaskStore::open(db.path()).unwrap();
    let page = store
        .load_task_history_page(&StoreTaskHistoryPageRequest {
            page_size: 20,
            after_archived_at_epoch_ms: None,
            after_task_id: None,
        })
        .unwrap();
    assert_eq!(page.items.len(), 2);

    let good = page
        .items
        .iter()
        .find(|i| i.task.task_id == "hist-good-rt")
        .unwrap();
    let bad = page
        .items
        .iter()
        .find(|i| i.task.task_id == "hist-bad-rt")
        .unwrap();
    assert!(good.task.card_summary.is_some());
    assert!(bad.task.card_summary.is_none());
    assert!(bad.task.concurrency.is_none());
}

#[test]
fn supplementary_plane_unicode_130_chars_serializes_within_bounds() {
    let long_sup = "𐐷".repeat(130);
    let item = make_item(
        "sup-item",
        "asf.sentinel1",
        &long_sup,
        map(json!({ "beam_mode": "IW" })),
        Map::new(),
    );
    let selected_ids = vec!["sup-item".to_owned()];
    let summary = compute_task_card_summary(&TaskCardSummaryContext {
        task_id: "t-sup",
        batch_id: "b-sup",
        provider_id: "asf.sentinel1",
        dataset_id: Some("SENTINEL-1"),
        task_type: Some("sentinel1_slc"),
        status: None,
        selected_item_ids: &selected_ids,
        completed_item_ids: Some(&[]),
        skipped_item_ids: &[],
        selected_products: &[item],
        query: &Map::new(),
        operation: None,
        destinations_by_item: &HashMap::new(),
        dem_deliverables_by_item: &HashMap::new(),
        synthesis_events: &[],
    });
    let json = serialize_card_summary_json(&summary).unwrap();
    let decoded = parse_card_summary_json(&json).unwrap();
    let name = decoded.single_scene_name.as_deref().unwrap();
    assert!(name.chars().count() <= 256);
    assert!(name.encode_utf16().count() <= 256);
}

#[test]
fn nisar_hdf5_subset_external_task_round_trips_subset_params_across_restore_and_history() {
    let db = TempDatabase::new("nisar-hdf5-subset-e2e");
    let mut store = TaskStore::open(db.path()).unwrap();
    let item1 = make_item(
        "nh-1",
        "open_geodata.nisar_hdf5_subset",
        "NISAR_L1_PR_RSLC_001_042_A_001_2005_DHDH_A",
        map(json!({
            "dataset": "nisar_hdf5_subset",
            "logical_dataset": "nisar_hdf5_subset",
            "band": "L-Band",
            "processing_level": "RSLC",
            "subset_execution_mode": "http_range",
            "nisar_subset_transfer_mode": "remote_range",
            "subset_frequencies": ["A"],
            "subset_datasets": ["HHHH", "HVHV"],
            "nisar_rslc_concat_adjacent_frames": true
        })),
        Map::new(),
    );
    seed_batch_and_create_task(
        &mut store,
        SeedTaskSpec {
            task_id: "nisar-ext-1",
            batch_id: "b-nh",
            provider_id: "open_geodata.nisar_hdf5_subset",
            query: map(json!({ "dataset": "nisar_hdf5_subset" })),
            candidates: vec![item1],
            layout: DownloadLayout::Direct,
            created_at: "2026-10-01T00:00:00Z",
        },
    );

    let restored = store.core_restore(true).unwrap();
    assert_eq!(restored.tasks.len(), 1);
    let task = &restored.tasks[0];
    assert_eq!(task.task_type.as_deref(), Some("nisar_subset"));
    let cs = task.card_summary.as_ref().unwrap();
    assert!(cs.is_nisar_subset);
    assert_eq!(
        cs.nisar_subset
            .as_ref()
            .unwrap()
            .frequencies
            .as_ref()
            .unwrap()
            .values,
        vec!["A"]
    );
    assert_eq!(
        cs.stitch_outcome.as_ref().unwrap().mode,
        insar_core::TaskCardSummaryStitchMode::RslcConcat
    );

    store
        .update_scheduler_runtime(&StoreUpdateTaskRequest {
            task_id: "nisar-ext-1".to_owned(),
            expected_revision: 0,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::MarkCompleted,
                item_ids: vec!["nh-1".to_owned()],
            },
            event_id: "ev-nh".to_owned(),
            occurred_at: "2026-10-01T00:01:00Z".to_owned(),
        })
        .unwrap();
    store
        .archive_task(&StoreArchiveTaskRequest {
            task_id: "nisar-ext-1".to_owned(),
            expected_revision: 1,
            archived_at: "2026-10-01T00:02:00Z".to_owned(),
        })
        .unwrap();

    let hist = store
        .load_task_history_page(&StoreTaskHistoryPageRequest {
            page_size: 20,
            after_archived_at_epoch_ms: None,
            after_task_id: None,
        })
        .unwrap();
    assert_eq!(
        hist.items[0].task.task_type.as_deref(),
        Some("nisar_subset")
    );
    assert!(
        hist.items[0]
            .task
            .card_summary
            .as_ref()
            .unwrap()
            .is_nisar_subset
    );

    // Also prove SQL fallback when card_summary_json was cleared
    drop(store);
    {
        let conn = Connection::open(db.path()).unwrap();
        conn.execute_batch(
            "UPDATE task_history_summary SET card_summary_json = NULL WHERE task_id = 'nisar-ext-1';",
        )
        .unwrap();
    }
    let store2 = TaskStore::open(db.path()).unwrap();
    let hist2 = store2
        .load_task_history_page(&StoreTaskHistoryPageRequest {
            page_size: 20,
            after_archived_at_epoch_ms: None,
            after_task_id: None,
        })
        .unwrap();
    assert_eq!(
        hist2.items[0].task.task_type.as_deref(),
        Some("nisar_subset")
    );
}

#[test]
fn appended_task_hits_cache_and_local_reuse_refreshes_terminal_and_cold_backfill_batches() {
    let db = TempDatabase::new("append-reuse-batch");
    let mut store = TaskStore::open(db.path()).unwrap();

    let s1_a = make_item(
        "i-a",
        "asf.sentinel1",
        "S1A_IW_SLC__1SDV_20261001T000000",
        map(json!({ "beam_mode": "IW", "polarization": "VV+VH" })),
        Map::new(),
    );
    let s1_b = make_item(
        "i-b",
        "asf.sentinel1",
        "S1A_IW_SLC__1SDV_20261001T000100",
        map(json!({ "beam_mode": "EW", "polarization": "HH" })),
        Map::new(),
    );
    let batch = FrozenSearchBatch {
        schema_version: 1,
        batch_id: "b-app".to_owned(),
        provider_id: "asf.sentinel1".to_owned(),
        created_at: "2026-10-01T00:00:00Z".to_owned(),
        aoi_name: "Test AOI".to_owned(),
        aoi_geojson: None,
        query: map(json!({ "dataset": "SENTINEL-1" })),
        search_stats: None,
        candidates: vec![s1_a, s1_b],
    };
    store
        .save_search_batch(&StoreSearchBatchRequest {
            activate_workbench: true,
            batch,
            workbench: SearchWorkbenchState {
                batch_id: "b-app".to_owned(),
                checked_item_ids: vec!["i-a".to_owned()],
                page_index: 0,
                page_size: 25,
                revision: 0,
            },
        })
        .unwrap();
    let app_root = std::env::temp_dir().join("eostage-card-summary-app");
    store
        .create_task(&StoreCreateTaskRequest {
            task_id: "t-app".to_owned(),
            batch_id: "b-app".to_owned(),
            selected_item_ids: vec!["i-a".to_owned()],
            checked_item_ids: vec!["i-a".to_owned()],
            page_index: 0,
            page_size: 25,
            output_root: app_root.clone(),
            layout: DownloadLayout::Sentinel1Slc,
            concurrency: 2,
            created_at: "2026-10-01T00:00:00Z".to_owned(),
        })
        .unwrap();

    // Append second item so task has non-empty task_membership_additions
    store
        .append_task_items(&insar_core::StoreAppendTaskRequest {
            task_id: "t-app".to_owned(),
            expected_revision: 0,
            item_ids: vec!["i-b".to_owned()],
            event_id: "append-t-app".to_owned(),
            occurred_at: "2026-10-01T00:00:10Z".to_owned(),
        })
        .unwrap();

    let p0 = store.snapshot_parse_count();
    let r1 = store.core_restore(true).unwrap();
    assert_eq!(store.snapshot_parse_count(), p0 + 1);
    let r1_task = r1.tasks.iter().find(|t| t.task_id == "t-app").unwrap();
    assert_eq!(
        r1_task
            .card_summary
            .as_ref()
            .unwrap()
            .sar_modes
            .as_ref()
            .unwrap()
            .values,
        vec!["IW", "EW"]
    );
    let r2 = store.core_restore(true).unwrap();
    assert_eq!(
        store.snapshot_parse_count(),
        p0 + 1,
        "appended task must hit cache with 0 snapshot_json reparses"
    );
    assert_eq!(r2.tasks[0].task_id, "t-app");

    // 100% local reuse completes task and refreshes card_summary_json + invalidates cache
    let reused = store
        .apply_local_reuse_batch(&insar_store::StoreLocalReuseBatch {
            task_id: "t-app".to_owned(),
            event_id: "reuse-t-app".to_owned(),
            occurred_at: "2026-10-01T00:00:20Z".to_owned(),
            items: vec![
                insar_store::StoreLocalReuseBatchItem {
                    item_id: "i-a".to_owned(),
                    destination: app_root.join("a.zip"),
                    size_bytes: 100,
                    grade: "service_checksum".to_owned(),
                    landed: None,
                },
                insar_store::StoreLocalReuseBatchItem {
                    item_id: "i-b".to_owned(),
                    destination: app_root.join("b.zip"),
                    size_bytes: 200,
                    grade: "service_checksum".to_owned(),
                    landed: None,
                },
            ],
        })
        .unwrap();
    assert_eq!(reused.len(), 2);
    let after_reuse = store.core_restore(true).unwrap();
    assert_eq!(
        after_reuse.tasks[0].status,
        insar_core::TaskLifecycleStatus::Completed
    );
    assert!(after_reuse.tasks[0].card_summary.is_some());

    // Cold backfill cap (32 rows per core_restore) + atomic dual-table update
    for idx in 0..36 {
        let tid = format!("t-cold-{idx:02}");
        let bid = format!("b-cold-{idx:02}");
        let item = make_item(
            &format!("c-item-{idx:02}"),
            "asf.sentinel1",
            &format!("S1A_IW_SLC__1SDV_20261001T0000{idx:02}"),
            map(json!({ "beam_mode": "IW" })),
            Map::new(),
        );
        seed_batch_and_create_task(
            &mut store,
            SeedTaskSpec {
                task_id: &tid,
                batch_id: &bid,
                provider_id: "asf.sentinel1",
                query: map(json!({ "dataset": "SENTINEL-1" })),
                candidates: vec![item],
                layout: DownloadLayout::Sentinel1Slc,
                created_at: "2026-10-01T00:00:00Z",
            },
        );
    }
    drop(store);
    {
        let conn = Connection::open(db.path()).unwrap();
        conn.execute_batch(
            "UPDATE task_snapshots SET card_summary_json = NULL WHERE task_id LIKE 't-cold-%';",
        )
        .unwrap();
    }
    let store_cold = TaskStore::open(db.path()).unwrap();
    let res1 = store_cold.core_restore(true).unwrap();
    assert!(res1.tasks.iter().all(|t| t.card_summary.is_some()));
    let conn = Connection::open(db.path()).unwrap();
    let populated_1: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM task_snapshots WHERE task_id LIKE 't-cold-%' AND card_summary_json IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        populated_1, 32,
        "single cold core_restore persists at most 32 rows"
    );

    let parse_before_2nd = store_cold.snapshot_parse_count();
    let _res2 = store_cold.core_restore(true).unwrap();
    assert_eq!(
        store_cold.snapshot_parse_count(),
        parse_before_2nd,
        "2nd core_restore persists remaining rows from cached summaries with 0 snapshot parses"
    );
    let populated_2: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM task_snapshots WHERE task_id LIKE 't-cold-%' AND card_summary_json IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(populated_2, 36);
}

#[test]
fn cold_restore_backfills_legacy_burst_card_summary_with_logical_counts() {
    let db = TempDatabase::new("burst-legacy-backfill");
    let mut store = TaskStore::open(db.path()).unwrap();
    seed_burst_task(&mut store);
    drop(store);

    // Simulate a pre-fix persisted card_summary_json omitting burst_logical_count/burst_completed_count
    {
        let conn = Connection::open(db.path()).unwrap();
        conn.execute(
            "UPDATE task_snapshots SET card_summary_json = ?1 WHERE task_id = 'burst-legacy-backfill'",
            [r#"{"schema_version":1,"is_burst_task":true}"#],
        )
        .unwrap();
    }

    let cold = TaskStore::open(db.path()).unwrap();
    let restored = cold.core_restore(true).unwrap();
    let task = restored
        .tasks
        .iter()
        .find(|t| t.task_id == "burst-legacy-backfill")
        .expect("restored burst task");
    let cs = task.card_summary.as_ref().expect("backfilled card summary");
    assert!(cs.is_burst_task);
    assert_eq!(cs.burst_logical_count, Some(3));
    assert_eq!(cs.burst_completed_count, Some(0));

    // Confirm the backfilled summary was persisted to SQLite so next restart needs zero recompute
    let conn = Connection::open(db.path()).unwrap();
    let persisted: String = conn
        .query_row(
            "SELECT card_summary_json FROM task_snapshots WHERE task_id = 'burst-legacy-backfill'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let parsed = parse_card_summary_json(&persisted).unwrap();
    assert_eq!(parsed.burst_logical_count, Some(3));
    assert_eq!(parsed.burst_completed_count, Some(0));
}

fn seed_burst_task(store: &mut TaskStore) {
    let burst_ids = [
        "S1A_IW_SLC__1SDV_20261201T000000_IW1_VV_B001-BURST",
        "S1A_IW_SLC__1SDV_20261201T000000_IW1_VV_B002-BURST",
        "S1A_IW_SLC__1SDV_20261201T000000_IW1_VV_B003-BURST",
    ];
    let mut candidates = Vec::new();
    for (idx, bid) in burst_ids.iter().enumerate() {
        candidates.push(make_item(
            &format!("b-{idx}-tiff"),
            "asf.catalog",
            &format!("{}.tiff", idx + 1),
            map(json!({
                "dataset": "SLC-BURST",
                "product_family": "BURST",
                "source_item_id": format!("ASF::SLC-BURST::{bid}"),
                "asset_role": "primary",
                "asset_basename": format!("{}.tiff", idx + 1),
                "burst_asset_policy": "all",
            })),
            Map::new(),
        ));
        candidates.push(make_item(
            &format!("b-{idx}-xml"),
            "asf.catalog",
            &format!("{}.xml", idx + 1),
            map(json!({
                "dataset": "SLC-BURST",
                "product_family": "BURST",
                "source_item_id": format!("ASF::SLC-BURST::{bid}"),
                "asset_role": "metadata",
                "asset_basename": format!("{}.xml", idx + 1),
                "burst_asset_policy": "all",
            })),
            Map::new(),
        ));
    }
    seed_batch_and_create_task(
        store,
        SeedTaskSpec {
            task_id: "burst-legacy-backfill",
            batch_id: "b-burst-legacy",
            provider_id: "asf.catalog",
            query: map(json!({ "dataset": "SLC-BURST" })),
            candidates,
            layout: DownloadLayout::Direct,
            created_at: "2026-12-01T00:00:00Z",
        },
    );
}

#[test]
fn reused_burst_pairs_count_until_reacquired() {
    let db = TempDatabase::new("burst-reuse");
    let mut store = TaskStore::open(db.path()).unwrap();
    seed_burst_task(&mut store);
    for (revision, kind, id, expected) in [
        (0, TaskStateCommandKind::MarkSkipped, "b-0-tiff", 0),
        (1, TaskStateCommandKind::MarkSkipped, "b-0-xml", 1),
        (2, TaskStateCommandKind::MarkSkipped, "b-1-tiff", 1),
        (3, TaskStateCommandKind::MarkSkipped, "b-1-xml", 2),
        (4, TaskStateCommandKind::MarkFailed, "b-2-tiff", 2),
        (5, TaskStateCommandKind::ReacquireItems, "b-0-tiff", 1),
    ] {
        let request = StoreUpdateTaskRequest {
            task_id: "burst-legacy-backfill".into(),
            expected_revision: revision,
            command: StoreTaskCommand {
                kind,
                item_ids: vec![id.into()],
            },
            event_id: format!("burst-{revision}"),
            occurred_at: format!("2026-12-01T00:01:0{revision}Z"),
        };
        if revision == 5 {
            store.update_task(&request).unwrap();
        } else {
            store.update_scheduler_runtime(&request).unwrap();
        }
        let restored = store.core_restore(true).unwrap();
        assert_eq!(
            restored.tasks[0]
                .card_summary
                .as_ref()
                .unwrap()
                .burst_completed_count,
            Some(expected)
        );
    }
}

#[test]
fn orbit_overrides_parent_burst_on_create_and_cold_restore() {
    let db = TempDatabase::new("orbit-burst");
    let mut store = TaskStore::open(db.path()).unwrap();
    let raw = "IW1_111436-BURST::ASSET::IW1_111436-BURST:0.tiff";
    let file = "S1D_OPER_AUX_POEORB_OPOD_20261218T071415.EOF";
    seed_batch_and_create_task(
        &mut store,
        SeedTaskSpec {
            task_id: "orbit-burst",
            batch_id: "orbit-batch",
            provider_id: "sentinel1.orbit",
            query: map(json!({"dataset":"SLC-BURST","auxiliary_kind":"AUX_POEORB"})),
            candidates: vec![make_item(
                "orbit-item",
                "sentinel1.orbit",
                raw,
                map(
                    json!({"dataset":"SLC-BURST","scene_id":raw,"destination":format!("/orbit/{file}")}),
                ),
                Map::new(),
            )],
            layout: DownloadLayout::Direct,
            created_at: "2026-12-01T00:00:00Z",
        },
    );
    for legacy in [false, true] {
        if legacy {
            drop(store);
            let conn = Connection::open(db.path()).unwrap();
            conn.execute("UPDATE task_snapshots SET card_summary_json = ?1", [json!({"schema_version":1,"is_burst_task":true,"burst_logical_count":1,"burst_completed_count":1,"single_scene_name":raw}).to_string()]).unwrap();
            drop(conn);
            store = TaskStore::open(db.path()).unwrap();
        }
        let restored = store.core_restore(true).unwrap();
        let cs = restored.tasks[0].card_summary.as_ref().unwrap();
        assert!(!cs.is_burst_task);
        assert_eq!(cs.burst_logical_count, None);
        assert_eq!(cs.single_scene_name.as_deref(), Some(file));
    }
}
