//! Each Agent catalog tool reaches the one desktop ApplicationService through
//! `HostPort<AgentApplication>` against a temporary Store and offline fixtures.
use insar_agent::{executor::ToolPort, host::HostPort};
use insar_application_service::{AgentApplication, ApplicationService, ApplicationServiceConfig};
use insar_core::{
    AsfRemoteSearchRequest, AsfRemoteSearchResponse, CatalogSearchQuery, CatalogSearchResponse,
    DownloadItemProgress, DownloadItemResult, DownloadOutcome, FrozenSearchBatch, ProviderResult,
    SearchWorkbenchState, SnapshotItem, StoreSearchBatchRequest,
};
use insar_download::{DownloadWork, DownloadWorker, WorkerControl};
use insar_service::{LiveAsfSearch, LiveCatalogSearch};
use insar_store::TaskStore;
use serde_json::{json, Map, Value};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    sync::Arc,
    time::Duration,
};

static NEXT: AtomicU64 = AtomicU64::new(0);
struct TempStore(PathBuf);
impl TempStore {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "agent-tools-{}-{}.sqlite3",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )))
    }
}
impl Drop for TempStore {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{}", self.0.display(), suffix));
        }
    }
}
struct NoAsf;
impl LiveAsfSearch for NoAsf {
    fn search(
        &self,
        _: &AsfRemoteSearchRequest,
        _: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<AsfRemoteSearchResponse> {
        panic!("optical route must not call ASF")
    }
}
/// Holds each item until the task is paused or cancelled; never touches disk.
struct HeldWorker;
impl DownloadWorker for HeldWorker {
    fn execute(
        &self,
        work: DownloadWork,
        control: WorkerControl,
        _: &mut dyn FnMut(DownloadItemProgress),
    ) -> DownloadItemResult {
        while !control.is_cancelled() && !control.is_paused() {
            std::thread::sleep(Duration::from_millis(5));
        }
        DownloadItemResult {
            task_id: work.task.task_id,
            item_id: work.item.item_id,
            outcome: if control.is_cancelled() {
                DownloadOutcome::Cancelled
            } else {
                DownloadOutcome::Interrupted
            },
            destination: work.task.output_root.join(work.item.display_name),
            bytes_written: 0,
            attempt_count: 1,
            failure: None,
            finished_at: "2026-10-24T00:00:00Z".to_owned(),
        }
    }
}
struct Catalog(CatalogSearchResponse);
impl LiveCatalogSearch for Catalog {
    fn search_catalog(
        &self,
        _: &CatalogSearchQuery,
        _: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<CatalogSearchResponse> {
        Ok(self.0.clone())
    }
}
fn aoi() -> Map<String, Value> {
    json!({"type":"Polygon","coordinates":[[[110,30],[111,30],[111,31],[110,30]]]})
        .as_object()
        .unwrap()
        .clone()
}
fn fixture() -> CatalogSearchResponse {
    serde_json::from_value(json!({
        "collection":{"logical_dataset":"optical.hls.l30.v2","provider_id":"microsoft.planetary-computer","native_collection_id":"hls2-l30","collection_profile_id":"planetary-computer.hls2-l30.scene.v1","identity_rule_id":"planetary-computer.hls2.identity.v1","filename_rule_id":"planetary-computer.hls2.search-only.v1","delivery_model":"archive_first","production_enabled":true},
        "products":[{"provider_id":"microsoft.planetary-computer","product_id":"HLS.L30.T49RDP.2024177T030756.v2.0","display_name":"HLS.L30.T49RDP.2024177T030756.v2.0","source_kind":"landsat","product_kind":"optical_scene","acquisition_datetime":"2024-06-25T03:07:56.017810Z","footprint_geojson":{"type":"Polygon","coordinates":[[[110,30],[111,30],[111,31],[110,30]]]},"assets":[],"properties":{"platform":"landsat_8","cloud_cover":79.0},"payload":{}}],
        // Owner decision 2026-11-21: streaming optical sources (including HLS L30) continue up to 2,000 after first 250.
        "stats":{"requested_limit":2000,"matched_count":1,"request_count":1,"transport_part_count":1,"fetched_record_count":1,"mapped_record_count":1,"profile_filtered_record_count":0,"exact_duplicate_record_count":0,"unique_provider_product_count":1,"exact_matched_count":1,"returned_count":1,"remote_exhausted":true,"working_set_satisfied":true,"elapsed_ms":1,"truncated":false},"item_errors":[]
    })).unwrap()
}
fn seeded_service(db: &TempStore) -> Arc<ApplicationService> {
    let mut store = TaskStore::open(&db.0).unwrap();
    store.save_search_batch(&StoreSearchBatchRequest {
        batch: FrozenSearchBatch { schema_version:1,batch_id:"public-batch".to_owned(),
            provider_id:"microsoft.planetary-computer".to_owned(),created_at:"2026-01-01T00:00:00Z".to_owned(),
            aoi_name:"fixture".to_owned(),aoi_geojson:Some(aoi()),
            query:json!({"logical_dataset":"optical.landsat.c2.l2","native_collection_id":"landsat-c2-l2"}).as_object().unwrap().clone(),
            search_stats:None,candidates:vec![SnapshotItem {item_id:"public-scene".to_owned(),provider_id:"microsoft.planetary-computer".to_owned(),display_name:"scene".to_owned(),acquisition_datetime:None,footprint_geojson:None,metadata:Map::new(),payload:Map::new(),asset_access:None,execution_policy:None}]},
        workbench:SearchWorkbenchState{batch_id:"public-batch".to_owned(),checked_item_ids:vec![],page_index:0,page_size:24,revision:0},
        activate_workbench:true,
    }).unwrap();
    drop(store);
    Arc::new(ApplicationService::with_catalogue_fixture_business_runtime(
        ApplicationServiceConfig::business_store(&db.0),
        Arc::new(NoAsf),
        Arc::new(Catalog(fixture())),
        Arc::new(HeldWorker),
    ))
}
fn read(port: &mut HostPort<AgentApplication>, command: &str, input: Value) -> Value {
    port.read(command, &input)
        .unwrap_or_else(|error| panic!("{command}: {error:?}"))
        .summary
}

#[test]
fn agent_read_tools_reach_the_desktop_service_offline() {
    let db = TempStore::new();
    let service = seeded_service(&db);
    let mut port = HostPort::new(AgentApplication(Arc::clone(&service)));
    assert_eq!(
        read(&mut port, "application_service_readiness", json!({})),
        json!({"category":"ready"})
    );
    assert!(read(&mut port, "application_provider_capabilities", json!({})).is_object());
    assert_eq!(
        read(&mut port, "application_working_aoi", json!({}))["state"],
        "none"
    );
    let sources = read(&mut port, "application_list_sources", json!({}));
    assert!(sources
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["resource_id"] == "science.hls.l30.v2"));
    assert_eq!(
        read(&mut port, "application_task_overview", json!({})),
        json!({"queue":[],"history":[]})
    );
    let batch = read(
        &mut port,
        "application_batch_page",
        json!({"batch_id":"public-batch","revision":0,"page":0,"page_size":10}),
    );
    assert_eq!(batch["total_count"], 1);
    assert_eq!(batch["items"][0]["item_id"], "public-scene");
    assert!(batch["items"][0].get("payload").is_none());
    let workbench = read(
        &mut port,
        "application_workbench_page",
        json!({"page_index":0,"page_size":10}),
    );
    assert_eq!(workbench["batch_id"], "public-batch");
    assert_eq!(
        read(
            &mut port,
            "application_search_progress",
            json!({"request_id":"never-started"})
        ),
        Value::Null
    );
    service.shutdown().unwrap();
}

#[test]
fn disclosed_search_start_freezes_through_the_unified_search() {
    let db = TempStore::new();
    let service = seeded_service(&db);
    let mut port = HostPort::new(AgentApplication(Arc::clone(&service)));
    let request = json!({
        "request_id":"agent-search-1","resource_id":"science.hls.l30.v2","aoi":aoi(),
        "aoi_name":"测试区","time_range":null,
        "filters":{"spacecraft":["landsat_8"],"cloud_cover_lte":80.0}
    });
    assert!(
        port.read("application_search_start", &request).is_err(),
        "a provider request is never a silent read"
    );
    let started = port
        .submit("application_search_start", &request)
        .unwrap()
        .summary;
    assert_eq!(started["request_id"], "agent-search-1");
    let terminal = (0..150)
        .find_map(|_| {
            let progress = read(
                &mut port,
                "application_search_progress",
                json!({"request_id":"agent-search-1"}),
            );
            if progress["terminal"] == true {
                Some(progress)
            } else {
                std::thread::sleep(Duration::from_millis(20));
                None
            }
        })
        .expect("terminal progress");
    assert_eq!(terminal["stage"], "done");
    assert_eq!(terminal["items_kept"], 1);
    service.shutdown().unwrap();
}

#[test]
fn agent_task_tools_create_control_and_read_back_by_frozen_event_id() {
    let db = TempStore::new();
    let output = std::env::temp_dir().join(format!(
        "agent-tools-out-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let service = seeded_service(&db);
    let mut port = HostPort::new(AgentApplication(Arc::clone(&service)));
    let created = port
        .submit(
            "application_create_task",
            &json!({"batch_id":"public-batch","revision":0,"item_ids":["public-scene"],
                "options":{"output_root":output,"layout":"direct","concurrency":1},"event_id":"agent-create-1"}),
        )
        .unwrap()
        .summary;
    let task_id = created["task_id"].as_str().unwrap().to_owned();
    assert_eq!(created["created"], true);
    let page = read(
        &mut port,
        "application_download_task_page",
        json!({"task_id":task_id,"page_index":0,"page_size":10}),
    );
    assert_eq!(page["task_id"], task_id.as_str());
    let events = read(
        &mut port,
        "application_download_task_event_page",
        json!({"task_id":task_id,"page_size":10}),
    );
    assert_eq!(events["task_id"], task_id.as_str());
    let overview = read(&mut port, "application_task_overview", json!({}));
    assert!(overview.to_string().contains(&task_id));

    // The scheduler may advance the task between reads; retry on the next revision.
    let mut controlled = None;
    for attempt in 0..40 {
        let current = read(
            &mut port,
            "application_download_task_page",
            json!({"task_id":task_id,"page_index":0,"page_size":1}),
        );
        let revision = current["revision"].as_u64().unwrap();
        let event_id = format!("agent-pause-{attempt}");
        if let Ok(result) = port.submit(
            "application_task_action",
            &json!({"task_id":task_id,"revision":revision,"action":"pause","event_id":event_id}),
        ) {
            controlled = Some((result.summary, event_id));
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let (paused, event_id) = controlled.expect("pause reached the Store");
    assert_eq!(paused["task_id"], task_id.as_str());
    let readback = port.task_state(&task_id, &event_id).unwrap().unwrap();
    assert_eq!(readback["last_event_id"], event_id.as_str());
    assert!(port.task_state(&task_id, "never-sent").unwrap().is_none());

    let mut cancelled = false;
    for attempt in 0..40 {
        let current = read(
            &mut port,
            "application_download_task_page",
            json!({"task_id":task_id,"page_index":0,"page_size":1}),
        );
        let request = json!({"task_id":task_id,"expected_revision":current["revision"],
            "command":{"kind":"cancel_task","item_ids":[]},
            "event_id":format!("agent-cancel-{attempt}"),"occurred_at":"2026-10-24T00:00:00Z"});
        if port
            .submit("application_update_download_task", &request)
            .is_ok()
        {
            cancelled = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(cancelled, "approved task control reached the Store");
    service.shutdown().unwrap();
    let _ = fs::remove_dir_all(output);
}

#[test]
fn application_batch_page_projects_sentinel1_orbital_metadata_without_exposing_payload() {
    let db = TempStore::new();
    let mut store = TaskStore::open(&db.0).unwrap();
    let mut s1_meta = Map::new();
    s1_meta.insert("flight_direction".to_owned(), json!("ascending"));
    s1_meta.insert("path".to_owned(), json!(128));
    s1_meta.insert("frame".to_owned(), json!(74));
    s1_meta.insert("polarization".to_owned(), json!("VV+VH"));
    s1_meta.insert("beam_mode".to_owned(), json!("IW"));
    s1_meta.insert("processing_level".to_owned(), json!("SLC"));
    s1_meta.insert("platform".to_owned(), json!("Sentinel-1A"));
    let mut s1_payload = Map::new();
    s1_payload.insert("file_size_remote".to_owned(), json!(4793296860_u64));
    s1_payload.insert(
        "download_url".to_owned(),
        json!("https://datapool.asf.alaska.edu/SLC/SA/S1A.zip"),
    );

    store
        .save_search_batch(&StoreSearchBatchRequest {
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: "s1-batch".to_owned(),
                provider_id: "asf.catalog".to_owned(),
                created_at: "2026-10-20T00:00:00Z".to_owned(),
                aoi_name: "安徽省阜阳市".to_owned(),
                aoi_geojson: Some(aoi()),
                query: json!({"logical_dataset": "sar.sentinel1"})
                    .as_object()
                    .unwrap()
                    .clone(),
                search_stats: None,
                candidates: vec![
                    SnapshotItem {
                        item_id: "s1-asc-1".to_owned(),
                        provider_id: "asf.catalog".to_owned(),
                        display_name: "S1A_IW_SLC__1SDV_1.zip".to_owned(),
                        acquisition_datetime: Some("2026-10-18T11:06:26Z".to_owned()),
                        footprint_geojson: None,
                        metadata: s1_meta,
                        payload: s1_payload,
                        asset_access: None,
                        execution_policy: None,
                    },
                    SnapshotItem {
                        item_id: "s1-nodir-2".to_owned(),
                        provider_id: "asf.catalog".to_owned(),
                        display_name: "S1A_IW_SLC__1SDV_2.zip".to_owned(),
                        acquisition_datetime: Some("2026-10-19T11:06:26Z".to_owned()),
                        footprint_geojson: None,
                        metadata: Map::new(),
                        payload: Map::new(),
                        asset_access: None,
                        execution_policy: None,
                    },
                ],
            },
            workbench: SearchWorkbenchState {
                batch_id: "s1-batch".to_owned(),
                checked_item_ids: vec![],
                page_index: 0,
                page_size: 24,
                revision: 0,
            },
            activate_workbench: true,
        })
        .unwrap();
    drop(store);

    let service = Arc::new(ApplicationService::with_catalogue_fixture_business_runtime(
        ApplicationServiceConfig::business_store(&db.0),
        Arc::new(NoAsf),
        Arc::new(Catalog(fixture())),
        Arc::new(HeldWorker),
    ));
    let mut port = HostPort::new(AgentApplication(Arc::clone(&service)));
    let batch = read(
        &mut port,
        "application_batch_page",
        json!({"batch_id": "s1-batch", "revision": 0, "page": 0, "page_size": 10}),
    );

    let first = &batch["items"][0];
    assert_eq!(first["flight_direction"], "ASCENDING");
    assert_eq!(first["relative_orbit"], 128);
    assert_eq!(first["frame"], 74);
    assert_eq!(first["polarization"], "VV+VH");
    assert_eq!(first["beam_mode"], "IW");
    assert_eq!(first["processing_level"], "SLC");
    assert_eq!(first["platform"], "Sentinel-1A");
    assert_eq!(first["size_bytes"], 4793296860_u64);
    assert!(first.get("payload").is_none());
    assert!(first.get("download_url").is_none());

    let second = &batch["items"][1];
    assert!(
        second.get("flight_direction").is_none(),
        "missing metadata must not be fabricated"
    );
    service.shutdown().unwrap();
}

// --- batch_page projection / tool-result budget (compact listing guard) ---

fn large_item(index: usize) -> SnapshotItem {
    let mut metadata = Map::new();
    metadata.insert(
        "flight_direction".to_owned(),
        json!(if (index & 1) == 0 {
            "ascending"
        } else {
            "descending"
        }),
    );
    metadata.insert("path".to_owned(), json!(100 + (index % 20)));
    metadata.insert("frame".to_owned(), json!(1000 + index));
    metadata.insert("polarization".to_owned(), json!("VV+VH"));
    metadata.insert("beam_mode".to_owned(), json!("IW"));
    metadata.insert("processing_level".to_owned(), json!("SLC"));
    metadata.insert("platform".to_owned(), json!("Sentinel-1A"));
    metadata.insert("sensor".to_owned(), json!("C-SAR"));
    let mut payload = Map::new();
    payload.insert(
        "download_url".to_owned(),
        json!(format!(
            "https://datapool.example.com/SLC/SA/S1A_{index:03}.zip?token=sig"
        )),
    );
    // A heavy raw blob that a real frozen batch's payload/metadata can carry.
    payload.insert("raw_blob".to_owned(), json!("x".repeat(2000)));
    let footprint = json!({
        "type": "Polygon",
        "coordinates": [[[110.0, 30.0], [111.0, 30.0], [111.0, 31.0], [110.0, 31.0], [110.0, 30.0]]]
    });
    SnapshotItem {
        item_id: format!("scene-{index:03}"),
        provider_id: "asf.catalog".to_owned(),
        display_name: format!("S1A_IW_SLC__1SDV_20260101T110626_20260101T110653_{index:03}.zip"),
        acquisition_datetime: Some(format!("2026-01-{:02}T11:06:26Z", (index % 28) + 1)),
        footprint_geojson: Some(footprint.as_object().unwrap().clone()),
        metadata,
        payload,
        asset_access: None,
        execution_policy: None,
    }
}

fn seeded_large_service(db: &TempStore, batch_id: &str, count: usize) -> Arc<ApplicationService> {
    let mut store = TaskStore::open(&db.0).unwrap();
    store
        .save_search_batch(&StoreSearchBatchRequest {
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: batch_id.to_owned(),
                provider_id: "asf.catalog".to_owned(),
                created_at: "2026-01-01T00:00:00Z".to_owned(),
                aoi_name: "fixture".to_owned(),
                aoi_geojson: Some(aoi()),
                query: json!({"logical_dataset": "sar.sentinel1"})
                    .as_object()
                    .unwrap()
                    .clone(),
                search_stats: None,
                candidates: (0..count).map(large_item).collect(),
            },
            workbench: SearchWorkbenchState {
                batch_id: batch_id.to_owned(),
                checked_item_ids: vec![],
                page_index: 0,
                page_size: 250,
                revision: 0,
            },
            activate_workbench: true,
        })
        .unwrap();
    drop(store);
    Arc::new(ApplicationService::with_catalogue_fixture_business_runtime(
        ApplicationServiceConfig::business_store(&db.0),
        Arc::new(NoAsf),
        Arc::new(Catalog(fixture())),
        Arc::new(HeldWorker),
    ))
}

/// (a) A 250-scene batch queried with `fields: [filename, acquisition_date]`
/// and `page_size: 100` returns all 100 items completely, valid JSON, exact
/// filenames, and zero truncation.
#[test]
fn batch_page_fields_filename_and_date_lists_100_scenes_without_truncation() {
    let db = TempStore::new();
    let service = seeded_large_service(&db, "big-batch", 250);
    let mut port = HostPort::new(AgentApplication(Arc::clone(&service)));
    let batch = read(
        &mut port,
        "application_batch_page",
        json!({
            "batch_id": "big-batch", "revision": 0, "page": 0, "page_size": 100,
            "fields": ["filename", "acquisition_date"]
        }),
    );
    assert_eq!(batch["total_count"], 250);
    assert_eq!(batch["returned_count"], 100);
    assert_eq!(batch["truncated"], false);
    assert_eq!(batch["omitted_count"], 0);
    let items = batch["items"].as_array().unwrap();
    assert_eq!(items.len(), 100);
    for (index, item) in items.iter().enumerate() {
        assert_eq!(
            item["filename"],
            json!(format!(
                "S1A_IW_SLC__1SDV_20260101T110626_20260101T110653_{index:03}.zip"
            )),
            "exact filename at {index}"
        );
        assert!(item.get("acquisition_date").is_some(), "date at {index}");
        assert!(item.get("payload").is_none(), "no payload at {index}");
        assert!(item.get("metadata").is_none(), "no metadata at {index}");
        assert_eq!(item.as_object().unwrap().len(), 2, "only requested fields");
    }
    // The result is valid JSON and stays within the tool-result budget.
    let text = serde_json::to_string(&batch).unwrap();
    let reparsed: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(reparsed["returned_count"], 100);
    assert!(
        text.len() <= 48 * 1024,
        "compact listing fits budget: {}",
        text.len()
    );
    service.shutdown().unwrap();
}

/// (b) Default projection strips bulky metadata/URLs and fits a full page of
/// scenes without silently truncating to 2~3 rows.
#[test]
fn batch_page_default_projection_strips_heavy_fields_and_lists_a_full_page() {
    let db = TempStore::new();
    let service = seeded_large_service(&db, "big-batch-default", 250);
    let mut port = HostPort::new(AgentApplication(Arc::clone(&service)));
    let batch = read(
        &mut port,
        "application_batch_page",
        json!({"batch_id": "big-batch-default", "revision": 0, "page": 0, "page_size": 100}),
    );
    assert_eq!(batch["truncated"], false);
    assert_eq!(batch["returned_count"], 100);
    let items = batch["items"].as_array().unwrap();
    assert_eq!(items.len(), 100);
    for item in items {
        assert!(item.get("payload").is_none(), "{item}");
        assert!(item.get("metadata").is_none(), "{item}");
        assert!(item.get("footprint_geojson").is_none(), "{item}");
        assert!(item.get("download_url").is_none(), "{item}");
        assert!(item.get("item_id").is_some(), "{item}");
        assert!(item.get("display_name").is_some(), "{item}");
    }
    let bytes = serde_json::to_vec(&batch).unwrap().len();
    assert!(
        bytes <= 48 * 1024,
        "default page must fit the tool-result budget: {bytes} bytes"
    );
    service.shutdown().unwrap();
}

/// (c) A page that still exceeds the budget (verbose fields) is capped at a
/// valid-JSON boundary with explicit, accurate recovery metadata.
#[test]
fn batch_page_overflow_is_capped_with_structured_metadata_not_mid_json() {
    let db = TempStore::new();
    let service = seeded_large_service(&db, "big-batch-overflow", 250);
    let mut port = HostPort::new(AgentApplication(Arc::clone(&service)));
    let batch = read(
        &mut port,
        "application_batch_page",
        json!({
            "batch_id": "big-batch-overflow", "revision": 0, "page": 0, "page_size": 100,
            "fields": ["filename", "metadata", "payload", "footprint"]
        }),
    );
    assert_eq!(batch["truncated"], true);
    let returned = batch["returned_count"].as_u64().unwrap();
    let omitted = batch["omitted_count"].as_u64().unwrap();
    let page_items = batch["page_item_count"].as_u64().unwrap();
    assert_eq!(page_items, 100);
    assert!(
        returned > 0 && returned < page_items,
        "must cap below the page: {returned}/{page_items}"
    );
    assert_eq!(returned + omitted, page_items, "counts reconcile");
    let items = batch["items"].as_array().unwrap();
    assert_eq!(items.len() as u64, returned);
    let hint = batch["hint"].as_str().expect("actionable hint");
    assert!(hint.contains("filename"), "{hint}");
    assert!(hint.contains("page_size"), "{hint}");
    let bytes = serde_json::to_vec(&batch).unwrap();
    assert!(
        bytes.len() <= 48 * 1024,
        "capped result stays within budget: {} bytes",
        bytes.len()
    );
    // No broken mid-JSON cut: it round-trips.
    let reparsed: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(reparsed["truncated"], true);
    assert_eq!(reparsed["returned_count"], json!(returned));
    assert_eq!(reparsed["omitted_count"], json!(omitted));
    service.shutdown().unwrap();
}

/// (d) Unknown field names are ignored with a clear warning (recognized fields
/// still apply); an all-unknown request is refused cleanly, never panicking.
#[test]
fn batch_page_unknown_fields_are_ignored_with_a_warning_and_never_panic() {
    let db = TempStore::new();
    let service = seeded_large_service(&db, "big-batch-unknown", 250);
    let mut port = HostPort::new(AgentApplication(Arc::clone(&service)));
    let batch = read(
        &mut port,
        "application_batch_page",
        json!({
            "batch_id": "big-batch-unknown", "revision": 0, "page": 0, "page_size": 5,
            "fields": ["filename", "not_a_real_field"]
        }),
    );
    let items = batch["items"].as_array().unwrap();
    assert_eq!(items.len(), 5);
    assert!(items[0].get("filename").is_some(), "{:?}", items[0]);
    assert_eq!(batch["fields_ignored"], json!(["not_a_real_field"]));
    // An all-unknown list is a clear invalid-parameter refusal, not a panic.
    let error = port.read(
        "application_batch_page",
        &json!({
            "batch_id": "big-batch-unknown", "revision": 0, "page": 0, "page_size": 5,
            "fields": ["totally_bogus"]
        }),
    );
    assert!(error.is_err(), "all-unknown fields must be refused");
    service.shutdown().unwrap();
}

/// P2 (selection accuracy): `selected` must reflect the real stored workbench
/// checked set for the batch, not provider metadata.
#[test]
fn batch_page_selected_reflects_stored_workbench_checked_scenes() {
    let db = TempStore::new();
    let mut store = TaskStore::open(&db.0).unwrap();
    store
        .save_search_batch(&StoreSearchBatchRequest {
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: "checked-batch".to_owned(),
                provider_id: "asf.catalog".to_owned(),
                created_at: "2026-01-01T00:00:00Z".to_owned(),
                aoi_name: "fixture".to_owned(),
                aoi_geojson: Some(aoi()),
                query: json!({"logical_dataset": "sar.sentinel1"})
                    .as_object()
                    .unwrap()
                    .clone(),
                search_stats: None,
                candidates: (0..3).map(large_item).collect(),
            },
            workbench: SearchWorkbenchState {
                batch_id: "checked-batch".to_owned(),
                checked_item_ids: vec!["scene-000".to_owned(), "scene-002".to_owned()],
                page_index: 0,
                page_size: 24,
                revision: 0,
            },
            activate_workbench: true,
        })
        .unwrap();
    drop(store);
    let service = Arc::new(ApplicationService::with_catalogue_fixture_business_runtime(
        ApplicationServiceConfig::business_store(&db.0),
        Arc::new(NoAsf),
        Arc::new(Catalog(fixture())),
        Arc::new(HeldWorker),
    ));
    let mut port = HostPort::new(AgentApplication(Arc::clone(&service)));
    let batch = read(
        &mut port,
        "application_batch_page",
        json!({
            "batch_id": "checked-batch", "revision": 0, "page": 0, "page_size": 10,
            "fields": ["filename", "selected"]
        }),
    );
    let items = batch["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(
        items[0]["selected"], true,
        "checked scene 0: {:?}",
        items[0]
    );
    assert_eq!(
        items[1]["selected"], false,
        "unchecked scene 1: {:?}",
        items[1]
    );
    assert_eq!(
        items[2]["selected"], true,
        "checked scene 2: {:?}",
        items[2]
    );
    // The default (no fields) projection also reflects the stored selection.
    let default = read(
        &mut port,
        "application_batch_page",
        json!({"batch_id": "checked-batch", "revision": 0, "page": 0, "page_size": 10}),
    );
    let default_items = default["items"].as_array().unwrap();
    assert_eq!(default_items[0]["selected"], true);
    assert_eq!(default_items[1]["selected"], false);
    service.shutdown().unwrap();
}

#[test]
fn application_batch_page_exposes_nisar_track_frame_direction_overlap_and_groups() {
    let db = TempStore::new();
    let mut store = TaskStore::open(&db.0).unwrap();
    let batch_aoi = json!({
        "type": "Polygon",
        "coordinates": [[[105.0, 38.0], [106.0, 38.0], [106.0, 39.0], [105.0, 39.0], [105.0, 38.0]]]
    })
    .as_object()
    .unwrap()
    .clone();
    let full_cover = json!({
        "type": "Polygon",
        "coordinates": [[[104.5, 37.5], [106.5, 37.5], [106.5, 39.5], [104.5, 39.5], [104.5, 37.5]]]
    })
    .as_object()
    .unwrap()
    .clone();
    let half_cover = json!({
        "type": "Polygon",
        "coordinates": [[[105.5, 38.0], [107.0, 38.0], [107.0, 39.0], [105.5, 39.0], [105.5, 38.0]]]
    })
    .as_object()
    .unwrap()
    .clone();

    let mk_nisar = |id: &str, name: &str, acq: &str, fp: Map<String, Value>| SnapshotItem {
        item_id: id.to_owned(),
        provider_id: "asf.nasa.earthdata".to_owned(),
        display_name: name.to_owned(),
        acquisition_datetime: Some(acq.to_owned()),
        footprint_geojson: Some(fp),
        // Intentionally omit scalar track/frame/orbit_direction metadata to verify filename fallback.
        metadata: Map::new(),
        payload: Map::new(),
        asset_access: None,
        execution_policy: None,
    };

    store
        .save_search_batch(&StoreSearchBatchRequest {
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: "nisar-groups-batch".to_owned(),
                provider_id: "asf.nasa.earthdata".to_owned(),
                created_at: "2026-10-20T00:00:00Z".to_owned(),
                aoi_name: "宁夏研究区".to_owned(),
                aoi_geojson: Some(batch_aoi),
                query: json!({"logical_dataset": "sar.nisar.l.rslc.provisional.v1"})
                    .as_object()
                    .unwrap()
                    .clone(),
                search_stats: None,
                candidates: vec![
                    mk_nisar(
                        "n-1",
                        "NISAR_L1_PR_RSLC_004_092_A_016_2005_DHDH_A_20260726T155803_20260726T155838_P05023_N_F_J_001.h5",
                        "2026-07-26T15:58:03Z",
                        full_cover.clone(),
                    ),
                    mk_nisar(
                        "n-2",
                        "NISAR_L1_PR_RSLC_005_092_A_016_2005_DHDH_A_20260807T155803_20260807T155838_P05023_N_F_J_002.h5",
                        "2026-08-07T15:58:03Z",
                        full_cover,
                    ),
                    mk_nisar(
                        "n-3",
                        "NISAR_L1_PR_RSLC_004_128_D_017_2005_DHDH_A_20260728T031200_20260728T031235_P05023_N_F_J_001.h5",
                        "2026-07-28T03:12:00Z",
                        half_cover,
                    ),
                ],
            },
            workbench: SearchWorkbenchState {
                batch_id: "nisar-groups-batch".to_owned(),
                checked_item_ids: vec![],
                page_index: 0,
                page_size: 24,
                revision: 0,
            },
            activate_workbench: true,
        })
        .unwrap();
    drop(store);

    let service = Arc::new(ApplicationService::with_catalogue_fixture_business_runtime(
        ApplicationServiceConfig::business_store(&db.0),
        Arc::new(NoAsf),
        Arc::new(Catalog(fixture())),
        Arc::new(HeldWorker),
    ));
    let mut port = HostPort::new(AgentApplication(Arc::clone(&service)));
    let res = read(
        &mut port,
        "application_batch_page",
        json!({"batch_id": "nisar-groups-batch", "revision": 0, "page": 0, "page_size": 10}),
    );

    let items = res["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["orbit_direction"], "ASCENDING");
    assert_eq!(items[0]["track"], 92);
    assert_eq!(items[0]["frame"], 16);
    assert_eq!(items[0]["acquisition_time"], "2026-07-26T15:58:03Z");
    assert_eq!(items[0]["aoi_overlap_pct"], 100.0);

    assert_eq!(items[2]["orbit_direction"], "DESCENDING");
    assert_eq!(items[2]["track"], 128);
    assert_eq!(items[2]["frame"], 17);
    assert_eq!(items[2]["aoi_overlap_pct"], 50.0);

    let groups = res["track_frame_groups"]
        .as_array()
        .expect("track_frame_groups summary must be present");
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0]["orbit_direction"], "ASCENDING");
    assert_eq!(groups[0]["track"], 92);
    assert_eq!(groups[0]["frame"], 16);
    assert_eq!(groups[0]["count"], 2);
    assert_eq!(groups[0]["aoi_overlap_pct_max"], 100.0);
    assert_eq!(groups[1]["orbit_direction"], "DESCENDING");
    assert_eq!(groups[1]["track"], 128);
    assert_eq!(groups[1]["frame"], 17);
    assert_eq!(groups[1]["count"], 1);
    assert_eq!(groups[1]["aoi_overlap_pct_max"], 50.0);
    assert_eq!(res["track_frame_groups_scope"], "batch");

    // Multi-page: requesting page 0 with page_size=1 AND compact fields must
    // still expose track_frame_groups aggregated across ALL 3 batch scenes.
    let paged = read(
        &mut port,
        "application_batch_page",
        json!({
            "batch_id": "nisar-groups-batch",
            "revision": 0,
            "page": 0,
            "page_size": 1,
            "fields": ["filename"]
        }),
    );
    assert_eq!(paged["items"].as_array().unwrap().len(), 1);
    let paged_groups = paged["track_frame_groups"]
        .as_array()
        .expect("full-batch track_frame_groups must survive paging and fields projection");
    assert_eq!(paged_groups.len(), 2);
    assert_eq!(paged["track_frame_groups_scope"], "batch");
    service.shutdown().unwrap();
}
