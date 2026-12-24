//! End-to-end SSOT loopback verification for overlay-registered NISAR L-band
//! RSLC collections through `ProductionCatalogRouter`, `AsfCatalogClient`,
//! `validate_catalog_search_query`, `ApplicationService::catalog_search_and_freeze`,
//! `evaluate_resolver_cutover_eligibility`, and `prepare_nisar_subset_intent_v2`.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use insar_application_service::{
    ApplicationBindRegionAoiRequest, ApplicationCatalogSearchAndFreezeRequest, ApplicationService,
    ApplicationServiceConfig,
};
use insar_core::control_plane_overlay::{
    AllowlistedProviderEndpointId, NisarOverlayAvailability, NisarOverlayBand,
    NisarOverlayProductType, NisarOverlayTier, NisarProductOverlayEntry, OverlayOperation,
    ResourceRegistryPatch,
};
use insar_core::{
    AsfRemoteSearchRequest, AsfRemoteSearchResponse, AssetExecutionAuthority, AssetExecutionPolicy,
    CatalogSearchQuery, ContractError, DownloadItemProgress, DownloadItemResult,
    NisarSubsetFrequency, ProviderResult, ResourceRegistry,
};
use insar_download::{
    apply_nisar_overlay_policies, evaluate_resolver_cutover_eligibility,
    reset_nisar_overlay_policies, resolve_nisar_overlay_policy, AsfCollectionProfileRegistry,
    AssetExecutionPolicyRegistry, DownloadWork, DownloadWorker, ResolverCutoverEligibility,
    WorkerControl,
};
use insar_provider::asf::catalog_client::{AsfCatalogClient, CatalogSearchLimits};
use insar_provider::asf::client::{AsfHttpClient, HttpLimits, RemoteEndpoints};
use insar_provider::asf::nisar_catalog::{
    apply_nisar_catalog_overlay, reset_nisar_catalog_to_embedded,
};
use insar_provider::asf::nisar_subset::{
    prepare_nisar_subset_intent_v2, AsfNisarSubsetPreparedIntentDraftV2,
};
use insar_provider::catalog::{
    validate_catalog_search_query, RouteUse, NISAR_PROVIDER_ID,
    NISAR_VALIDATED_REMOTE_SUBSET_POLICY_ID,
};
use insar_service::{LiveAsfSearch, LiveCatalogSearch, ProductionCatalogRouter};
use serde_json::{json, Map, Value};

mod common;

static GLOBAL_OVERLAY_LOCK: Mutex<()> = Mutex::new(());
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

const CUSTOM_RESOURCE_ID: &str = "science.nisar.l.rslc.future.v1";
const CUSTOM_LOGICAL_DATASET: &str = "sar.nisar.l.rslc.future.v1";
const CUSTOM_COLLECTION_ID: &str = "C3999999999-ASF";
const CUSTOM_SHORT_NAME: &str = "NISAR_L1_RSLC_FUTURE_V1";
const CUSTOM_PROFILE_ID: &str = "asf.nisar.l.rslc.future.v1";

struct TempStore(PathBuf);

impl TempStore {
    fn new(label: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!(
            "insar-overlay-ssot-{label}-{}-{id}.sqlite3",
            std::process::id()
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

struct LoopbackCmrServer {
    url: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl LoopbackCmrServer {
    fn start(body: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback CMR");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{port}");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                let mut stream = match listener.accept() {
                    Ok((s, _)) => s,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(_) => break,
                };
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 8192];
                if stream.read(&mut buf).is_err() {
                    continue;
                }
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.nasa.cmr.umm_results+json\r\nCMR-Hits: 1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        Self {
            url,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for LoopbackCmrServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[derive(Default)]
struct FixtureAsf;

impl LiveAsfSearch for FixtureAsf {
    fn search(
        &self,
        _request: &AsfRemoteSearchRequest,
        _cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<AsfRemoteSearchResponse> {
        Err(ContractError::new("FIXTURE_ONLY", "fixture only", Map::new()).unwrap())
    }
}

struct FixtureWorker;

impl DownloadWorker for FixtureWorker {
    fn execute(
        &self,
        _work: DownloadWork,
        _control: WorkerControl,
        _progress: &mut dyn FnMut(DownloadItemProgress),
    ) -> DownloadItemResult {
        panic!("freeze test must not execute download work")
    }
}

struct DummyCdse;

impl LiveCatalogSearch for DummyCdse {
    fn search_catalog(
        &self,
        _query: &CatalogSearchQuery,
        _cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<insar_core::CatalogSearchResponse> {
        Err(ContractError::new("UNUSED", "unused", Map::new()).unwrap())
    }
}

fn captured_validated_future_cmr_body() -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("tests/fixtures/asf/nisar/provisional-rslc/granule-partial.json");
    let raw_text = fs::read_to_string(path).expect("captured NISAR fixture exists");
    let patched_text = raw_text
        .replace("C2853145197-ASF", CUSTOM_COLLECTION_ID)
        .replace("NISAR_L1_RSLC_PROVISIONAL_V1", CUSTOM_SHORT_NAME)
        .replace("P05023", "P05099")
        .replace("R05.02.3", "R05.09.9")
        .replace("\"1.0.11\"", "\"1.7.0\"");
    let mut value: Value = serde_json::from_str(&patched_text).expect("valid patched fixture");
    if let Some(attrs) =
        value["cmr_response"]["items"][0]["umm"]["AdditionalAttributes"].as_array_mut()
    {
        attrs.push(json!({
            "Name": "PRODUCT_SPECIFICATION_VERSION",
            "Values": ["1.7.0"]
        }));
    }
    serde_json::to_vec(&value["cmr_response"]).expect("serialize cmr_response")
}

fn aoi() -> Map<String, Value> {
    json!({
        "type": "Polygon",
        "coordinates": [[[-179.0, 63.0], [-172.0, 63.0], [-172.0, 66.0], [-179.0, 66.0], [-179.0, 63.0]]]
    })
    .as_object()
    .unwrap()
    .clone()
}

fn install_custom_overlay() {
    let patch = ResourceRegistryPatch {
        operation: OverlayOperation::Upsert,
        resource_id: CUSTOM_RESOURCE_ID.to_owned(),
        base_resource_id: "science.nisar.l.rslc.provisional.v1".to_owned(),
        display_name: "NISAR L-Band RSLC (Future)".to_owned(),
        provider_endpoint_id: AllowlistedProviderEndpointId::AsfCmrUmm,
        native_collection_id: CUSTOM_COLLECTION_ID.to_owned(),
        collection_short_name: CUSTOM_SHORT_NAME.to_owned(),
        quality_status: Some("Validated".to_owned()),
        crid: Some("P05099".to_owned()),
        product_specification_version: Some("1.7.0".to_owned()),
        temporal_start: Some("2026-07-01T00:00:00Z".to_owned()),
        temporal_end: None,
        deprecation_notice: None,
    };
    let entry = NisarProductOverlayEntry {
        operation: OverlayOperation::Upsert,
        band: NisarOverlayBand::L,
        product_type: NisarOverlayProductType::Rslc,
        science_level: "L1".to_owned(),
        tier: NisarOverlayTier::Validated,
        short_name: CUSTOM_SHORT_NAME.to_owned(),
        collection_concept_id: Some(CUSTOM_COLLECTION_ID.to_owned()),
        availability: NisarOverlayAvailability::Available,
        provider_endpoint_id: AllowlistedProviderEndpointId::AsfCmrUmm,
        supports_client_subset_v2: true,
        crid: Some("P05099".to_owned()),
        product_specification_version: Some("1.7.0".to_owned()),
        profile_id: Some(CUSTOM_PROFILE_ID.to_owned()),
        temporal_start: Some("2026-07-01T00:00:00Z".to_owned()),
        temporal_end: None,
        deprecation_notice: None,
        notes: None,
    };
    ResourceRegistry::apply_overlay_patches(std::slice::from_ref(&patch)).unwrap();
    apply_nisar_catalog_overlay(std::slice::from_ref(&entry)).unwrap();
    apply_nisar_overlay_policies(std::slice::from_ref(&entry));
}

fn clear_overlays() {
    let _ = ResourceRegistry::reset_active_to_embedded();
    reset_nisar_catalog_to_embedded();
    reset_nisar_overlay_policies();
}

#[test]
fn loopback_application_service_search_freeze_and_subset_v2_on_custom_overlay() {
    let _lock = GLOBAL_OVERLAY_LOCK
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    clear_overlays();
    install_custom_overlay();

    // [R2-P0-2] Confirm overlay logical_dataset derivation matches across all 3 registries.
    let overlay_policy =
        resolve_nisar_overlay_policy(CUSTOM_COLLECTION_ID).expect("overlay policy registered");
    assert_eq!(overlay_policy.dataset, CUSTOM_LOGICAL_DATASET);
    assert_eq!(overlay_policy.profile_id, CUSTOM_PROFILE_ID);

    let cmr = LoopbackCmrServer::start(captured_validated_future_cmr_body());
    let endpoints =
        RemoteEndpoints::loopback_for_tests(&cmr.url, &cmr.url).expect("loopback endpoints");
    let http = AsfHttpClient::with_test_endpoints(endpoints, HttpLimits::default()).unwrap();
    let asf_client =
        AsfCatalogClient::with_http_client_for_tests(http, CatalogSearchLimits::default()).unwrap();
    let router =
        ProductionCatalogRouter::without_landsat(Arc::new(DummyCdse), Arc::new(asf_client));

    let query: CatalogSearchQuery = serde_json::from_value(json!({
        "logical_dataset": CUSTOM_LOGICAL_DATASET,
        "provider_id": NISAR_PROVIDER_ID,
        "native_collection_id": CUSTOM_COLLECTION_ID,
        "aoi_geojson": aoi(),
        "cursor": null,
        "result_limit": 25,
        "filters": {
            "datetime": {"start": "2026-07-23T00:00:00Z", "end": "2026-07-24T00:00:00Z"},
            "production_configuration": "PR",
            "frame_coverage": "PARTIAL",
            "frequency_a_polarization": "HH",
            "range_bandwidth": "5",
            "joint_observation": false,
            "flight_direction": "DESCENDING",
            "track": 45,
            "frame": 56
        }
    }))
    .unwrap();

    // [R2-P0-1] Preflight validation must run for active overlay NISAR datasets.
    validate_catalog_search_query(&query, RouteUse::Production, false)
        .expect("preflight accepts valid overlay NISAR query");
    let mut bad_query = query.clone();
    bad_query
        .filters
        .insert("unknown_filter_key".to_owned(), json!("nope"));
    assert!(
        validate_catalog_search_query(&bad_query, RouteUse::Production, false).is_err(),
        "preflight must reject unsupported filter keys for overlay NISAR datasets"
    );

    // [R2-P0-1] ProductionCatalogRouter -> AsfCatalogClient -> ApplicationService freeze end-to-end.
    let db = TempStore::new("custom-overlay-ssot");
    let service = ApplicationService::with_catalogue_fixture_business_runtime(
        ApplicationServiceConfig::business_store(&db.0),
        Arc::new(FixtureAsf),
        Arc::new(router),
        Arc::new(FixtureWorker),
    );
    let region_id = common::ensure_fixture_region(&service, "overlay-ssot");
    service
        .bind_region_aoi(&ApplicationBindRegionAoiRequest {
            request_id: "overlay-bind-aoi".to_owned(),
            region_id,
            expected_revision: None,
            source_kind: "manual_bbox".to_owned(),
            geometry: aoi(),
            bbox: vec![-179.0, 63.0, -172.0, 66.0],
            crs: "EPSG:4326".to_owned(),
            display_name: "Overlay SSOT AOI".to_owned(),
            bound_at: "2026-07-29T00:00:00Z".to_owned(),
        })
        .unwrap();

    let _core_snapshot = service
        .catalog_search_and_freeze(&ApplicationCatalogSearchAndFreezeRequest {
            request_id: "overlay-search-1".to_owned(),
            search: query,
            batch_id: "overlay-batch-1".to_owned(),
            created_at: "2026-07-29T00:00:00Z".to_owned(),
            aoi_name: "Overlay SSOT AOI".to_owned(),
            aoi_geojson: Some(aoi()),
            workbench_page_size: 24,
        })
        .expect("ApplicationService::catalog_search_and_freeze succeeds for overlay collection");
    let full_snapshot = service.snapshot(true).expect("snapshot succeeds");
    let batch = full_snapshot
        .restore
        .workbench_batch
        .expect("one frozen batch");
    assert_eq!(batch.candidates.len(), 1);
    let frozen = &batch.candidates[0];
    assert_eq!(frozen.metadata["logical_dataset"], CUSTOM_LOGICAL_DATASET);
    assert_eq!(
        frozen.metadata["native_collection_id"],
        CUSTOM_COLLECTION_ID
    );
    assert_eq!(frozen.metadata["collection_profile_id"], CUSTOM_PROFILE_ID);
    assert_eq!(frozen.metadata["product_family"], CUSTOM_SHORT_NAME);
    assert_eq!(frozen.metadata["quality_status"], "Validated");
    assert_eq!(frozen.metadata["crid"], "P05099");
    assert_eq!(frozen.metadata["product_specification_version"], "1.7.0");

    // [R2-P0-2] Real archive eligibility passes on frozen overlay SnapshotItem.
    let profiles = AsfCollectionProfileRegistry;
    let policies = AssetExecutionPolicyRegistry;
    let archive_elig = evaluate_resolver_cutover_eligibility(frozen, &profiles, &policies);
    assert!(
        matches!(archive_elig, ResolverCutoverEligibility::Eligible(_)),
        "frozen overlay item must pass NisarArchiveFirst eligibility, got {archive_elig:?}"
    );

    // [R2-P0-2] Remote subset V2 eligibility + intent planning pass with custom overlay fields.
    let mut subset_item = frozen.clone();
    subset_item.metadata.insert(
        "delivery_kind".to_owned(),
        Value::String(insar_download::NISAR_SUBSET_V2_DELIVERY_KIND.to_owned()),
    );
    subset_item.execution_policy = Some(AssetExecutionPolicy {
        authority: AssetExecutionAuthority::ResolverAuthoritative,
        policy_id: NISAR_VALIDATED_REMOTE_SUBSET_POLICY_ID.to_owned(),
        collection_profile_id: Some(CUSTOM_PROFILE_ID.to_owned()),
    });
    let subset_elig = evaluate_resolver_cutover_eligibility(&subset_item, &profiles, &policies);
    assert!(
        matches!(subset_elig, ResolverCutoverEligibility::Eligible(_)),
        "custom overlay item must pass NisarRemoteSubset eligibility, got {subset_elig:?}"
    );
    let intent = prepare_nisar_subset_intent_v2(
        &subset_item,
        AsfNisarSubsetPreparedIntentDraftV2 {
            requested_geometry: aoi(),
            selected_frequency: NisarSubsetFrequency::A,
            selected_frequencies: vec![NisarSubsetFrequency::A],
            selected_polarizations: vec!["HH".to_owned()],
        },
    )
    .expect("prepare_nisar_subset_intent_v2 succeeds for custom overlay collection");
    assert_eq!(
        intent.source_product_identity.collection_id,
        CUSTOM_COLLECTION_ID
    );
    assert_eq!(
        intent.source_product_identity.collection_profile_id,
        CUSTOM_PROFILE_ID
    );

    service.shutdown().unwrap();
    clear_overlays();
}
