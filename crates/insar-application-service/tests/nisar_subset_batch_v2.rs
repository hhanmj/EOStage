use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use insar_application_service::{
    ApplicationService, ApplicationServiceConfig, BhoonidhiAssetSizeRequest,
    NisarAppendSubsetBatchTaskV2Request, NisarAppendSubsetContextV2Request,
    NisarConfirmSubsetBatchItemV2, NisarConfirmSubsetBatchTaskV2Request,
    NisarCreateSubsetSuccessorTaskV2Request, NisarCreateSubsetTaskFromScenesV2Request,
    NisarPreflightSubsetAppendV2Request, NisarPreflightSubsetBatchV2Request,
    NisarPrepareSubsetBatchV2Request, NisarSubsetBatchExclusionReason,
    NisarSubsetDependencyEvidenceV2Fixture, NisarSubsetSceneSourceV2,
    PendingExternalDownloadTaskRequest,
};
use insar_core::{
    canonicalize_nisar_subset_geojson_v2, AsfRemoteSearchRequest, AsfRemoteSearchResponse,
    AssetAccessDescriptor, AssetAccessScheme, AssetExecutionAuthority, AssetExecutionPolicy,
    AssetResolverParameters, AssetRole, CatalogSearchQuery, CatalogSearchResponse, ContractError,
    DownloadItemProgress, DownloadItemResult, DownloadLayout, DownloadOutcome, FrozenAssetAccess,
    FrozenSearchBatch, NisarSubsetDependencyEvidenceAuthorityV2, NisarSubsetDependencyRelationV2,
    NisarSubsetFrequency, NisarSubsetGeometryRoleV2, NisarSubsetPlanMetadataEvidenceV2,
    NisarSubsetPlanV2, NisarSubsetQualityStatusV2, NisarSubsetSourceDependencyEdgeV2,
    NisarSubsetSourceDependencyGraphV2, NisarSubsetSourceDependencyNodeKindV2,
    NisarSubsetSourceDependencyNodeV2, NisarSubsetTransferModeV2, ProviderResult,
    SearchWorkbenchState, SnapshotItem, StableAssetReference, StoreArchiveTaskRequest,
    StoreSearchBatchRequest, StoreTaskCommand, StoreUpdateTaskRequest, TaskLifecycleStatus,
    TaskStateCommandKind, NISAR_SUBSET_SOURCE_DEPENDENCY_GRAPH_V2_CONTRACT,
    NISAR_SUBSET_SOURCE_DEPENDENCY_GRAPH_V2_SCHEMA_VERSION,
};
use insar_download::{DownloadWork, DownloadWorker, WorkerControl};
use insar_provider::catalog::{
    BHOONIDHI_LOGICAL_DATASET, BHOONIDHI_NATIVE_COLLECTION_ID, BHOONIDHI_PROFILE_ID,
    BHOONIDHI_PROVIDER_ID, BHOONIDHI_RESOLVER_POLICY_ID,
};
use insar_service::{LiveAsfSearch, LiveCatalogSearch};
use insar_store::{
    parse_nisar_subset_plan_v2_envelope, parse_nisar_subset_prepared_intent_v2_envelope,
    StoreAttachNisarSubsetExecutionPlanV2Request, TaskStore,
};
use serde_json::{json, Map, Value};

const BATCH_ID: &str = "nisar-source-batch";
const ITEM_1: &str =
    "PROVIDER::asf.nasa.earthdata::COLLECTION::C2853145197-ASF::ITEM::G9900000001-ASF";
const ITEM_2: &str =
    "PROVIDER::asf.nasa.earthdata::COLLECTION::C2853145197-ASF::ITEM::G9900000002-ASF";
const ITEM_3: &str =
    "PROVIDER::asf.nasa.earthdata::COLLECTION::C2853145197-ASF::ITEM::G9900000003-ASF";

const SBAND_BATCH_ID: &str = "nisar-sband-source-batch";
const SBAND_PRODUCT_1: &str =
    "NISAR_S1_PR_RSLC_029_063_D_079_2500_CRNA_A_20260829T135915_20260829T135945_P00500_M_P_I_001";
const SBAND_PRODUCT_2: &str =
    "NISAR_S1_PR_RSLC_029_053_A_140_2500_CRNA_A_20260831T053450_20260831T053520_P00500_N_P_I_001";

struct TempStore(PathBuf);

impl TempStore {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        Self(std::env::temp_dir().join(format!(
            "insar-nisar-batch-v2-{label}-{}-{nonce}.sqlite3",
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

#[derive(Default)]
struct FixtureSearch;

impl LiveAsfSearch for FixtureSearch {
    fn search(
        &self,
        _request: &AsfRemoteSearchRequest,
        _cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<AsfRemoteSearchResponse> {
        Err(fixture_error())
    }
}

impl LiveCatalogSearch for FixtureSearch {
    fn search_catalog(
        &self,
        _query: &CatalogSearchQuery,
        _cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<CatalogSearchResponse> {
        Err(fixture_error())
    }
}

fn fixture_error() -> ContractError {
    ContractError::new("FIXTURE_ONLY", "fixture only", Map::new()).unwrap()
}

#[derive(Default)]
struct NoopWorker;

impl DownloadWorker for NoopWorker {
    fn execute(
        &self,
        work: DownloadWork,
        _control: WorkerControl,
        _progress: &mut dyn FnMut(DownloadItemProgress),
    ) -> DownloadItemResult {
        DownloadItemResult {
            task_id: work.task.task_id,
            item_id: work.item.item_id,
            outcome: DownloadOutcome::Completed,
            destination: work.task.output_root.join("unexpected-batch-execution.h5"),
            bytes_written: 0,
            attempt_count: 1,
            failure: None,
            finished_at: "2026-09-04T00:00:01Z".to_owned(),
        }
    }
}

struct ClaimingWorker {
    claims: mpsc::Sender<String>,
    release: Arc<(Mutex<bool>, Condvar)>,
}

impl DownloadWorker for ClaimingWorker {
    fn execute(
        &self,
        work: DownloadWork,
        _control: WorkerControl,
        _progress: &mut dyn FnMut(DownloadItemProgress),
    ) -> DownloadItemResult {
        self.claims.send(work.item.item_id.clone()).unwrap();
        let (released, changed) = &*self.release;
        let mut can_finish = released.lock().unwrap();
        while !*can_finish {
            can_finish = changed.wait(can_finish).unwrap();
        }
        DownloadItemResult {
            task_id: work.task.task_id,
            item_id: work.item.item_id.clone(),
            outcome: DownloadOutcome::Completed,
            destination: work
                .task
                .output_root
                .join(format!("{}.h5", work.item.item_id)),
            bytes_written: 1,
            attempt_count: 1,
            failure: None,
            finished_at: "2026-09-04T00:00:02Z".to_owned(),
        }
    }
}

fn map(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn rectangle(min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> Map<String, Value> {
    map(json!({
        "type": "Polygon",
        "coordinates": [[
            [min_x, min_y], [max_x, min_y], [max_x, max_y],
            [min_x, max_y], [min_x, min_y]
        ]]
    }))
}

fn source_item(item_id: &str, product_id: &str, footprint: Map<String, Value>) -> SnapshotItem {
    SnapshotItem {
        item_id: item_id.to_owned(),
        provider_id: "asf.nasa.earthdata".to_owned(),
        display_name: format!("NISAR_L1_PR_RSLC_{product_id}_P05023_N_F_J_001"),
        acquisition_datetime: Some("2026-07-26T15:58:03Z".to_owned()),
        footprint_geojson: Some(footprint),
        metadata: Map::from_iter([
            (
                "logical_dataset".to_owned(),
                json!("sar.nisar.l.rslc.provisional.v1"),
            ),
            ("band".to_owned(), json!("L")),
            ("processing_level".to_owned(), json!("RSLC")),
            ("science_level".to_owned(), json!("L1")),
            ("production_configuration".to_owned(), json!("PR")),
            ("crid".to_owned(), json!("P05023")),
            ("product_specification_version".to_owned(), json!("1.5.0")),
            (
                "collection_profile_id".to_owned(),
                json!("asf.nisar.l.rslc.provisional.v1"),
            ),
            ("quality_status".to_owned(), json!("Provisional")),
            ("frequency_a_polarization".to_owned(), json!("HH+HV")),
            ("frequency_b_polarization".to_owned(), json!("HH")),
        ]),
        payload: Map::new(),
        asset_access: Some(FrozenAssetAccess {
            reference: StableAssetReference {
                provider_id: "asf.nasa.earthdata".to_owned(),
                collection_id: "C2853145197-ASF".to_owned(),
                provider_product_id: product_id.to_owned(),
                provider_product_key: item_id.to_owned(),
                canonical_product_key: None,
                asset_key: "science-rslc-hdf5".to_owned(),
                stable_asset_key: format!("{item_id}::ASSET::science-rslc-hdf5"),
            },
            descriptor: AssetAccessDescriptor {
                resolver_id: "earthdata_https".to_owned(),
                scheme: AssetAccessScheme::EarthdataHttps,
                stable_href: None,
                requires_credentials: false,
                credential_profile: None,
                resolver_parameters: AssetResolverParameters {},
            },
            role: AssetRole::Primary,
            file_name: Some(format!("{product_id}.h5")),
            expected_size_bytes: Some(14_252_244_992),
            checksum_algorithm: Some("sha256".to_owned()),
            checksum_value: Some("e".repeat(64)),
        }),
        execution_policy: Some(AssetExecutionPolicy {
            authority: AssetExecutionAuthority::ResolverAuthoritative,
            policy_id: "asf.nisar.earthdata-complete-hdf5.v2".to_owned(),
            collection_profile_id: Some("asf.nisar.l.rslc.provisional.v1".to_owned()),
        }),
    }
}

fn source_items() -> Vec<SnapshotItem> {
    vec![
        source_item(ITEM_1, "G9900000001-ASF", rectangle(0.0, 0.0, 10.0, 10.0)),
        source_item(ITEM_2, "G9900000002-ASF", rectangle(20.0, 20.0, 30.0, 30.0)),
        source_item(ITEM_3, "G9900000003-ASF", rectangle(40.0, 40.0, 50.0, 50.0)),
    ]
}

fn sband_item_id(product_id: &str) -> String {
    format!(
        "PROVIDER::{BHOONIDHI_PROVIDER_ID}::COLLECTION::{BHOONIDHI_NATIVE_COLLECTION_ID}::ITEM::{product_id}"
    )
}

fn sband_source_item(product_id: &str, footprint: Map<String, Value>) -> SnapshotItem {
    let item_id = sband_item_id(product_id);
    let file_name = format!("{product_id}.h5");
    SnapshotItem {
        item_id: item_id.clone(),
        provider_id: BHOONIDHI_PROVIDER_ID.to_owned(),
        display_name: product_id.to_owned(),
        acquisition_datetime: Some("2026-08-29T13:59:15Z".to_owned()),
        footprint_geojson: Some(footprint),
        metadata: Map::from_iter([
            (
                "logical_dataset".to_owned(),
                Value::String(BHOONIDHI_LOGICAL_DATASET.to_owned()),
            ),
            (
                "native_collection_id".to_owned(),
                Value::String(BHOONIDHI_NATIVE_COLLECTION_ID.to_owned()),
            ),
            (
                "collection_profile_id".to_owned(),
                Value::String(BHOONIDHI_PROFILE_ID.to_owned()),
            ),
            (
                "processing_level".to_owned(),
                Value::String("RSLC".to_owned()),
            ),
            ("band".to_owned(), Value::String("S".to_owned())),
            (
                "primary_asset_key".to_owned(),
                Value::String("data".to_owned()),
            ),
            (
                "provider_product_id".to_owned(),
                Value::String(product_id.to_owned()),
            ),
            (
                "provider_product_key".to_owned(),
                Value::String(item_id.clone()),
            ),
            (
                "primary_file_name".to_owned(),
                Value::String(file_name.clone()),
            ),
            (
                "properties".to_owned(),
                json!({
                    "ID": product_id,
                    "Online": "Y",
                    "Coverage": "P",
                    "SoftwareVersion": "1.4.00",
                    "Mode": "W",
                    "Polarization": "CP"
                }),
            ),
        ]),
        payload: Map::new(),
        asset_access: Some(FrozenAssetAccess {
            reference: StableAssetReference {
                provider_id: BHOONIDHI_PROVIDER_ID.to_owned(),
                collection_id: BHOONIDHI_NATIVE_COLLECTION_ID.to_owned(),
                provider_product_id: product_id.to_owned(),
                provider_product_key: item_id.clone(),
                canonical_product_key: None,
                asset_key: "data".to_owned(),
                stable_asset_key: format!("{item_id}::ASSET::data"),
            },
            descriptor: AssetAccessDescriptor {
                resolver_id: BHOONIDHI_RESOLVER_POLICY_ID.to_owned(),
                scheme: AssetAccessScheme::OauthBearerHttps,
                stable_href: Some("https://bhoonidhi-api.nrsc.gov.in/download".to_owned()),
                requires_credentials: true,
                credential_profile: Some("bhoonidhi-default".to_owned()),
                resolver_parameters: AssetResolverParameters {},
            },
            role: AssetRole::Primary,
            file_name: Some(file_name),
            expected_size_bytes: None,
            checksum_algorithm: None,
            checksum_value: None,
        }),
        execution_policy: Some(AssetExecutionPolicy {
            authority: AssetExecutionAuthority::ResolverAuthoritative,
            policy_id: BHOONIDHI_RESOLVER_POLICY_ID.to_owned(),
            collection_profile_id: Some(BHOONIDHI_PROFILE_ID.to_owned()),
        }),
    }
}

fn freeze_sband_source(path: &Path) -> Vec<String> {
    let item_ids = vec![
        sband_item_id(SBAND_PRODUCT_1),
        sband_item_id(SBAND_PRODUCT_2),
    ];
    let batch = FrozenSearchBatch {
        schema_version: 1,
        batch_id: SBAND_BATCH_ID.to_owned(),
        provider_id: BHOONIDHI_PROVIDER_ID.to_owned(),
        created_at: "2026-09-21T10:00:00Z".to_owned(),
        aoi_name: "S-band AOI".to_owned(),
        aoi_geojson: Some(rectangle(74.0, 5.0, 79.0, 8.0)),
        query: Map::new(),
        search_stats: None,
        candidates: vec![
            sband_source_item(SBAND_PRODUCT_1, rectangle(74.0, 5.0, 78.0, 7.0)),
            sband_source_item(SBAND_PRODUCT_2, rectangle(75.0, 5.0, 79.0, 8.0)),
        ],
    };
    TaskStore::open(path)
        .unwrap()
        .save_search_batch(&StoreSearchBatchRequest {
            batch: batch.clone(),
            workbench: SearchWorkbenchState {
                batch_id: batch.batch_id,
                checked_item_ids: vec![item_ids[0].clone()],
                page_index: 0,
                page_size: 24,
                revision: 0,
            },
            activate_workbench: true,
        })
        .unwrap();
    item_ids
}

fn sband_fixture_service(path: &Path) -> ApplicationService {
    ApplicationService::with_catalogue_fixture_business_runtime(
        ApplicationServiceConfig::business_store(path),
        Arc::new(FixtureSearch),
        Arc::new(FixtureSearch),
        Arc::new(NoopWorker),
    )
}

fn freeze_source_items(path: &Path, candidates: Vec<SnapshotItem>) {
    let batch = FrozenSearchBatch {
        schema_version: 1,
        batch_id: BATCH_ID.to_owned(),
        provider_id: "asf.nasa.earthdata".to_owned(),
        created_at: "2026-09-04T00:00:00Z".to_owned(),
        aoi_name: "Workspace AOI copy".to_owned(),
        aoi_geojson: Some(rectangle(-5.0, -5.0, 35.0, 35.0)),
        query: Map::new(),
        search_stats: None,
        candidates,
    };
    TaskStore::open(path)
        .unwrap()
        .save_search_batch(&StoreSearchBatchRequest {
            batch: batch.clone(),
            workbench: SearchWorkbenchState {
                batch_id: batch.batch_id,
                checked_item_ids: vec![ITEM_1.to_owned()],
                page_index: 0,
                page_size: 24,
                revision: 0,
            },
            activate_workbench: true,
        })
        .unwrap();
}

fn freeze_source(path: &Path) {
    freeze_source_items(path, source_items());
}

fn node(
    kind: NisarSubsetSourceDependencyNodeKindV2,
    source_path: impl Into<String>,
) -> NisarSubsetSourceDependencyNodeV2 {
    NisarSubsetSourceDependencyNodeV2 {
        source_path: source_path.into(),
        kind,
        attribute_name: (kind == NisarSubsetSourceDependencyNodeKindV2::Attribute)
            .then(|| "Conventions".to_owned()),
    }
}

fn edge(
    dependent_path: impl Into<String>,
    dependency_path: impl Into<String>,
    relation: NisarSubsetDependencyRelationV2,
) -> NisarSubsetSourceDependencyEdgeV2 {
    NisarSubsetSourceDependencyEdgeV2 {
        dependent_path: dependent_path.into(),
        dependency_path: dependency_path.into(),
        relation,
    }
}

fn fixture_graph() -> NisarSubsetSourceDependencyGraphV2 {
    use NisarSubsetDependencyRelationV2 as Relation;
    use NisarSubsetSourceDependencyNodeKindV2 as Kind;

    let science = "/science/LSAR/RSLC/swaths/frequencyA/HH";
    let coordinate = "/science/LSAR/RSLC/metadata/geolocationGrid/frequencyA/coordinateX";
    let dimension = "/science/LSAR/RSLC/swaths/frequencyA/zeroDopplerTime";
    let mask = "/science/LSAR/RSLC/swaths/frequencyA/inputDataExceptionMask";
    let identification = "/science/LSAR/identification/granuleId";
    let provenance = "/science/LSAR/identification/productVersion";
    let attribute = "/";
    let other = "/science/LSAR/RSLC/metadata/orbit";
    NisarSubsetSourceDependencyGraphV2 {
        graph_contract: NISAR_SUBSET_SOURCE_DEPENDENCY_GRAPH_V2_CONTRACT.to_owned(),
        schema_version: NISAR_SUBSET_SOURCE_DEPENDENCY_GRAPH_V2_SCHEMA_VERSION,
        evidence_authority: NisarSubsetDependencyEvidenceAuthorityV2::ReviewedSourceEvidenceV1,
        evidence_sha256: "c".repeat(64),
        nodes: vec![
            node(Kind::ScienceDataset, science),
            node(Kind::CoordinateDataset, coordinate),
            node(Kind::DimensionScale, dimension),
            node(Kind::ValidityMask, mask),
            node(Kind::IdentificationMetadata, identification),
            node(Kind::ProvenanceMetadata, provenance),
            node(Kind::Attribute, attribute),
            node(Kind::OtherScientificDependency, other),
        ],
        edges: vec![
            edge(science, coordinate, Relation::Coordinate),
            edge(science, dimension, Relation::DimensionScale),
            edge(science, mask, Relation::ValidityMask),
            edge(science, identification, Relation::RequiredMetadata),
            edge(science, provenance, Relation::Provenance),
            edge(science, attribute, Relation::RequiredAttribute),
            edge(science, other, Relation::OtherScientificDependency),
        ],
    }
}

fn fixture_service(path: &Path) -> ApplicationService {
    fixture_service_with_worker(path, Arc::new(NoopWorker))
}

fn fixture_service_with_worker(path: &Path, worker: Arc<dyn DownloadWorker>) -> ApplicationService {
    ApplicationService::with_offline_nisar_subset_v2_fixture(
        ApplicationServiceConfig::business_store(path),
        Arc::new(FixtureSearch),
        Arc::new(FixtureSearch),
        worker,
        [ITEM_1, ITEM_2, ITEM_3]
            .into_iter()
            .map(|source_item_id| NisarSubsetDependencyEvidenceV2Fixture {
                source_item_id: source_item_id.to_owned(),
                graph: fixture_graph(),
            })
            .collect(),
    )
}

fn prepare_request(
    source_item_ids: Vec<String>,
    geometry: Map<String, Value>,
) -> NisarPrepareSubsetBatchV2Request {
    NisarPrepareSubsetBatchV2Request {
        source_batch_id: BATCH_ID.to_owned(),
        source_item_ids,
        expected_workbench_revision: 0,
        subset_draft_geometry: geometry,
        selected_frequency: "A".to_owned(),
        selected_frequencies: Vec::new(),
        selected_polarizations: vec!["HH".to_owned()],
        concat_adjacent_rslc_frames: false,
    }
}

fn preflight_request(
    source_item_ids: Vec<String>,
    geometry: Map<String, Value>,
) -> NisarPreflightSubsetBatchV2Request {
    NisarPreflightSubsetBatchV2Request {
        source_batch_id: BATCH_ID.to_owned(),
        source_item_ids,
        expected_workbench_revision: 0,
        subset_draft_geometry: geometry,
    }
}

fn create_paused_subset_task(service: &ApplicationService, task_id: &str) {
    let prepared = service
        .prepare_nisar_subset_batch_v2(&prepare_request(
            vec![ITEM_1.to_owned()],
            rectangle(-1.0, -1.0, 25.0, 25.0),
        ))
        .unwrap();
    service
        .confirm_nisar_subset_batch_task_v2(&NisarConfirmSubsetBatchTaskV2Request {
            source_batch_id: BATCH_ID.to_owned(),
            expected_workbench_revision: prepared.workbench_revision,
            items: prepared
                .intents
                .into_iter()
                .map(|value| NisarConfirmSubsetBatchItemV2 {
                    source_item_id: value.source_item_id,
                    prepared_intent: value.intent,
                })
                .collect(),
            task_id: task_id.to_owned(),
            output_root: std::env::temp_dir().join(format!("{task_id}-output")),
            layout: DownloadLayout::Direct,
            concurrency: 2,
            created_at: "2026-09-05T00:00:00Z".to_owned(),
            concat_adjacent_rslc_frames: false,
        })
        .unwrap();
}

#[test]
fn direct_validated_rslc_scenes_create_one_store_backed_dual_frequency_task() {
    let database = TempStore::new("direct-validated-rslc");
    let output_root =
        std::env::temp_dir().join(format!("direct-validated-rslc-out-{}", std::process::id()));
    fs::create_dir_all(&output_root).unwrap();
    let service = fixture_service(&database.0);
    let first = "NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743_P05036_N_P_J_001";
    let second = "NISAR_L1_PR_RSLC_036_112_A_016_4005_DHDH_A_20261206T225742_P05036_N_P_J_001";
    let source = |item_id: &str, frequency_b: Option<&str>| NisarSubsetSceneSourceV2 {
        item_id: item_id.to_owned(),
        download_url: format!("https://nisar.asf.earthdatacloud.nasa.gov/NISAR/{item_id}.h5"),
        file_name: format!("{item_id}.h5"),
        file_size_bytes: 26_000_000_000,
        acquisition_datetime: Some("2026-12-06T22:57:43Z".to_owned()),
        footprint_geojson: Some(rectangle(116.0, 31.0, 119.0, 34.0)),
        product_type: "RSLC".to_owned(),
        release_tier: "validated".to_owned(),
        short_name: "NISAR_L1_RSLC_V1".to_owned(),
        collection_concept_id: Some("C3622236985-ASF".to_owned()),
        crid: "P05036".to_owned(),
        product_specification_version: Some("1.6.0".to_owned()),
        frequency_a_polarization: "HH+HV".to_owned(),
        frequency_b_polarization: frequency_b.map(str::to_owned),
        checksum_algorithm: None,
        checksum_value: None,
    };
    let snapshot = service
        .create_nisar_subset_task_from_scenes_v2(&NisarCreateSubsetTaskFromScenesV2Request {
            task_id: "direct-validated-rslc-task".to_owned(),
            resource_id: "science.nisar.l.rslc.validated.v1".to_owned(),
            aoi_name: "Nyingchi".to_owned(),
            aoi_geojson: Some(rectangle(117.1, 31.7, 117.3, 31.9)),
            output_root: output_root.clone(),
            layout: DownloadLayout::Direct,
            concurrency: 2,
            created_at: "2026-12-06T22:58:00Z".to_owned(),
            subset_draft_geometry: rectangle(117.1, 31.7, 117.3, 31.9),
            selected_frequency: "A".to_owned(),
            selected_frequencies: vec!["A".to_owned(), "B".to_owned()],
            selected_polarizations: vec!["HH".to_owned()],
            items: vec![source(first, Some("HH")), source(second, None)],
            concat_adjacent_rslc_frames: false,
        })
        .expect("direct Validated scenes use the standard V2 lifecycle");
    assert_eq!(snapshot.core.tasks.len(), 1);
    let task = &snapshot.core.tasks[0];
    assert_eq!(task.task_id, "direct-validated-rslc-task");
    assert_eq!(task.selected_count, 2);
    assert!(matches!(
        task.status,
        TaskLifecycleStatus::Queued | TaskLifecycleStatus::Running | TaskLifecycleStatus::Completed
    ));
    let store = TaskStore::open(&database.0).unwrap();
    let batch = store
        .load_search_batch("nisar-direct-subset-direct-validated-rslc-task")
        .unwrap()
        .unwrap();
    assert_eq!(batch.candidates.len(), 2);
    assert!(batch.candidates.iter().all(|item| {
        item.item_id
            .starts_with("PROVIDER::asf.nasa.earthdata::COLLECTION::C3622236985-ASF::ITEM::")
            && item
                .metadata
                .get("native_collection_id")
                .and_then(Value::as_str)
                == Some("C3622236985-ASF")
            && item.metadata.get("crid").and_then(Value::as_str) == Some("P05036")
            && item
                .metadata
                .get("product_specification_version")
                .and_then(Value::as_str)
                == Some("1.6.0")
            && item.metadata.get("quality_status").and_then(Value::as_str) == Some("Validated")
            && item
                .asset_access
                .as_ref()
                .is_some_and(|asset| asset.reference.collection_id == "C3622236985-ASF")
    }));
    let task_record = store
        .load_task_record("direct-validated-rslc-task")
        .unwrap()
        .unwrap();
    assert_eq!(task_record.snapshot.candidates.len(), 2);
    assert!(task_record.snapshot.candidates.iter().all(|item| {
        item.metadata.get("delivery_kind").and_then(Value::as_str)
            == Some("remote_derived_subset_v2")
            && item
                .metadata
                .get("subset_execution_mode")
                .and_then(Value::as_str)
                == Some("http_range")
    }));
    for item in &task_record.snapshot.candidates {
        assert!(
            matches!(
                insar_download::evaluate_resolver_cutover_eligibility(
                    item,
                    &insar_download::AsfCollectionProfileRegistry,
                    &insar_download::AssetExecutionPolicyRegistry,
                ),
                insar_download::ResolverCutoverEligibility::Eligible(_)
            ),
            "persisted direct NISAR snapshot must pass the real resolver cutover"
        );
        let intent = parse_nisar_subset_prepared_intent_v2_envelope(&item.metadata)
            .unwrap()
            .unwrap()
            .intent()
            .unwrap();
        assert_eq!(
            intent.selected_frequencies,
            vec![NisarSubsetFrequency::A, NisarSubsetFrequency::B]
        );
        assert_eq!(intent.transfer_mode, NisarSubsetTransferModeV2::RemoteRange);
        assert_eq!(intent.selected_polarizations, ["HH"]);
        assert_eq!(
            intent.source_product_identity.collection_id,
            "C3622236985-ASF"
        );
        assert_eq!(intent.source_product_identity.crid, "P05036");
        assert_eq!(
            intent.source_product_identity.product_specification_version,
            "1.6.0"
        );
        assert_eq!(
            intent.source_product_identity.quality_status,
            NisarSubsetQualityStatusV2::Validated
        );
        assert_eq!(intent.quality_status, NisarSubsetQualityStatusV2::Validated);
    }
    service.shutdown().unwrap();
    let _ = fs::remove_dir_all(output_root);
}

#[test]
fn direct_sband_bhoonidhi_rslc_scenes_create_store_backed_task_without_lband_assumptions() {
    let database = TempStore::new("direct-sband-rslc");
    let output_root =
        std::env::temp_dir().join(format!("direct-sband-rslc-out-{}", std::process::id()));
    fs::create_dir_all(&output_root).unwrap();
    let service = sband_fixture_service(&database.0);
    let product_id =
        "NISAR_S1_PR_RSLC_029_053_A_140_2500_CRNA_A_20260831T053450_20260831T053520_P00612_N_P_I_001";
    let snapshot = service
        .create_nisar_subset_task_from_scenes_v2(&NisarCreateSubsetTaskFromScenesV2Request {
            task_id: "direct-sband-rslc-task".to_owned(),
            resource_id: "science.nisar.s.rslc.v1".to_owned(),
            aoi_name: "Delhi".to_owned(),
            aoi_geojson: Some(rectangle(77.1, 28.2, 77.3, 28.4)),
            output_root: output_root.clone(),
            layout: DownloadLayout::Direct,
            concurrency: 2,
            created_at: "2026-08-31T06:00:00Z".to_owned(),
            subset_draft_geometry: rectangle(77.1, 28.2, 77.3, 28.4),
            selected_frequency: "A".to_owned(),
            selected_frequencies: vec!["A".to_owned()],
            selected_polarizations: vec!["RH".to_owned()],
            items: vec![NisarSubsetSceneSourceV2 {
                item_id: product_id.to_owned(),
                download_url: "https://bhoonidhi-api.nrsc.gov.in/download".to_owned(),
                file_name: format!("{product_id}.h5"),
                file_size_bytes: 21_700_000_000,
                acquisition_datetime: Some("2026-08-31T05:34:50Z".to_owned()),
                footprint_geojson: Some(rectangle(77.0, 28.0, 78.0, 29.0)),
                product_type: "RSLC".to_owned(),
                release_tier: "agencystandard".to_owned(),
                short_name: "NISAR_SSAR_RSLC".to_owned(),
                collection_concept_id: None,
                crid: "P00612".to_owned(),
                product_specification_version: Some("1.3.0".to_owned()),
                frequency_a_polarization: "RH+RV".to_owned(),
                frequency_b_polarization: None,
                checksum_algorithm: None,
                checksum_value: None,
            }],
            concat_adjacent_rslc_frames: false,
        })
        .expect("direct ISRO Bhoonidhi S-Band RSLC scene must succeed");
    assert_eq!(snapshot.core.tasks.len(), 1);
    let store = TaskStore::open(&database.0).unwrap();
    let batch = store
        .load_search_batch("nisar-direct-subset-direct-sband-rslc-task")
        .unwrap()
        .unwrap();
    assert_eq!(batch.provider_id, BHOONIDHI_PROVIDER_ID);
    assert_eq!(batch.candidates.len(), 1);
    let task_record = store
        .load_task_record("direct-sband-rslc-task")
        .unwrap()
        .unwrap();
    let intent = parse_nisar_subset_prepared_intent_v2_envelope(
        &task_record.snapshot.candidates[0].metadata,
    )
    .unwrap()
    .unwrap()
    .intent()
    .unwrap();
    assert_eq!(
        intent.source_product_identity.provider_id,
        BHOONIDHI_PROVIDER_ID
    );
    assert_eq!(intent.source_product_identity.crid, "P00612");
    assert_eq!(
        intent.source_product_identity.product_specification_version,
        "1.3.0"
    );
    assert_eq!(
        batch.candidates[0]
            .metadata
            .get("product_specification_version")
            .and_then(Value::as_str),
        Some("1.3.0")
    );
    assert_eq!(
        task_record.snapshot.candidates[0]
            .metadata
            .get("product_specification_version")
            .and_then(Value::as_str),
        Some("1.3.0")
    );
    assert_eq!(intent.selected_frequency, NisarSubsetFrequency::A);
    assert_eq!(intent.selected_polarizations, vec!["RH".to_owned()]);
    service.shutdown().unwrap();
    let _ = fs::remove_dir_all(output_root);
}

#[test]
fn direct_future_crid_lband_rslc_scenes_succeed_without_whitelist() {
    let database = TempStore::new("direct-future-lband-rslc");
    let output_root =
        std::env::temp_dir().join(format!("direct-future-lband-out-{}", std::process::id()));
    fs::create_dir_all(&output_root).unwrap();
    let service = fixture_service(&database.0);
    let product_id = "NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743_P05099_N_P_J_001";
    let snapshot = service
        .create_nisar_subset_task_from_scenes_v2(&NisarCreateSubsetTaskFromScenesV2Request {
            task_id: "direct-future-lband-task".to_owned(),
            resource_id: "science.nisar.l.rslc.validated.v1".to_owned(),
            aoi_name: "Nyingchi".to_owned(),
            aoi_geojson: Some(rectangle(117.1, 31.7, 117.3, 31.9)),
            output_root: output_root.clone(),
            layout: DownloadLayout::Direct,
            concurrency: 2,
            created_at: "2026-12-06T22:58:00Z".to_owned(),
            subset_draft_geometry: rectangle(117.1, 31.7, 117.3, 31.9),
            selected_frequency: "A".to_owned(),
            selected_frequencies: vec!["A".to_owned()],
            selected_polarizations: vec!["HH".to_owned()],
            items: vec![NisarSubsetSceneSourceV2 {
                item_id: product_id.to_owned(),
                download_url: format!(
                    "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/{product_id}.h5"
                ),
                file_name: format!("{product_id}.h5"),
                file_size_bytes: 26_000_000_000,
                acquisition_datetime: Some("2026-12-06T22:57:43Z".to_owned()),
                footprint_geojson: Some(rectangle(116.0, 31.0, 119.0, 34.0)),
                product_type: "RSLC".to_owned(),
                release_tier: "validated".to_owned(),
                short_name: "NISAR_L1_RSLC_V1".to_owned(),
                collection_concept_id: Some("C3622236985-ASF".to_owned()),
                crid: "P05099".to_owned(),
                product_specification_version: Some("1.7.0".to_owned()),
                frequency_a_polarization: "HH+HV".to_owned(),
                frequency_b_polarization: None,
                checksum_algorithm: None,
                checksum_value: None,
            }],
            concat_adjacent_rslc_frames: false,
        })
        .expect("future Validated L-band CRID P05099 / 1.7.0 succeeds");
    assert_eq!(snapshot.core.tasks.len(), 1);
    let store = TaskStore::open(&database.0).unwrap();
    let task_record = store
        .load_task_record("direct-future-lband-task")
        .unwrap()
        .unwrap();
    let intent = parse_nisar_subset_prepared_intent_v2_envelope(
        &task_record.snapshot.candidates[0].metadata,
    )
    .unwrap()
    .unwrap()
    .intent()
    .unwrap();
    assert_eq!(intent.source_product_identity.crid, "P05099");
    assert_eq!(
        intent.source_product_identity.product_specification_version,
        "1.7.0"
    );
    service.shutdown().unwrap();
    let _ = fs::remove_dir_all(output_root);
}

#[test]
fn bhoonidhi_sband_asset_size_fails_closed_before_fixture_auth_or_network() {
    let database = TempStore::new("sband-asset-size-fail-closed");
    let item_ids = freeze_sband_source(&database.0);
    let service = sband_fixture_service(&database.0);

    let invalid = service
        .bhoonidhi_asset_size(BhoonidhiAssetSizeRequest {
            request_id: "".to_owned(),
            batch_id: SBAND_BATCH_ID.to_owned(),
            item_id: item_ids[0].clone(),
        })
        .unwrap_err();
    assert_eq!(invalid.code(), "V3_APPLICATION_INVALID_REQUEST");

    let nonproduction = service
        .bhoonidhi_asset_size(BhoonidhiAssetSizeRequest {
            request_id: "sband-size-fixture-route".to_owned(),
            batch_id: SBAND_BATCH_ID.to_owned(),
            item_id: item_ids[0].clone(),
        })
        .unwrap_err();
    assert_eq!(
        nonproduction.code(),
        "BHOONIDHI_ASSET_FROZEN_EVIDENCE_INVALID",
        "fixture catalogue routes must never reach credential or Range probing"
    );

    let snapshot = service
        .snapshot(true)
        .expect("size probe rejection leaves Store readable");
    assert_eq!(
        snapshot
            .restore
            .workbench_batch
            .as_ref()
            .map(|batch| batch.batch_id.as_str()),
        Some(SBAND_BATCH_ID)
    );
    assert!(snapshot.restore.tasks.is_empty());
    service.shutdown().unwrap();
}

#[test]
fn bhoonidhi_sband_batch_confirm_and_append_preserve_ssar_authority() {
    let database = TempStore::new("sband-confirm-append");
    let item_ids = freeze_sband_source(&database.0);
    assert!(
        item_ids[0].len() > 128,
        "real S-band frozen item ID exercises the NISAR-specific bound"
    );
    let service = sband_fixture_service(&database.0);
    let requested_geometry = rectangle(75.0, 5.5, 76.0, 6.5);

    let prepared = service
        .prepare_nisar_subset_batch_v2(&NisarPrepareSubsetBatchV2Request {
            source_batch_id: SBAND_BATCH_ID.to_owned(),
            source_item_ids: vec![item_ids[0].clone()],
            expected_workbench_revision: 0,
            subset_draft_geometry: requested_geometry,
            selected_frequency: "A".to_owned(),
            selected_frequencies: Vec::new(),
            selected_polarizations: vec!["RH".to_owned()],
            concat_adjacent_rslc_frames: false,
        })
        .expect("reviewed Bhoonidhi S-band batch prepares");
    assert_eq!(prepared.intents.len(), 1);
    let first_intent = prepared.intents[0].intent.clone();
    assert_eq!(
        first_intent.source_product_identity.provider_id,
        BHOONIDHI_PROVIDER_ID
    );
    assert_eq!(
        first_intent.source_product_identity.collection_id,
        BHOONIDHI_NATIVE_COLLECTION_ID
    );
    assert_eq!(
        first_intent.source_product_identity.collection_profile_id,
        BHOONIDHI_PROFILE_ID
    );
    assert_eq!(
        first_intent
            .source_product_identity
            .product_specification_version,
        "1.2.1"
    );
    assert_eq!(first_intent.selected_polarizations, ["RH"]);

    service
        .confirm_nisar_subset_batch_task_v2(&NisarConfirmSubsetBatchTaskV2Request {
            source_batch_id: SBAND_BATCH_ID.to_owned(),
            expected_workbench_revision: prepared.workbench_revision,
            items: vec![NisarConfirmSubsetBatchItemV2 {
                source_item_id: item_ids[0].clone(),
                prepared_intent: first_intent.clone(),
            }],
            task_id: "sband-subset-task".to_owned(),
            output_root: std::env::temp_dir().join("sband-subset-task-output"),
            layout: DownloadLayout::Direct,
            concurrency: 1,
            created_at: "2026-09-21T10:00:01Z".to_owned(),
            concat_adjacent_rslc_frames: false,
        })
        .expect("reviewed Bhoonidhi S-band subset confirms");

    let initial = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record("sband-subset-task")
        .unwrap()
        .unwrap();
    assert_eq!(initial.snapshot.provider_id, BHOONIDHI_PROVIDER_ID);
    assert_eq!(initial.runtime.status, TaskLifecycleStatus::Paused);
    assert!(initial.runtime.task_paused);
    assert_eq!(initial.runtime.paused_item_ids, [item_ids[0].clone()]);
    let frozen_first =
        parse_nisar_subset_prepared_intent_v2_envelope(&initial.snapshot.candidates[0].metadata)
            .unwrap()
            .unwrap()
            .intent()
            .unwrap();
    assert_eq!(frozen_first, first_intent);

    let context = service
        .read_nisar_subset_append_context_v2(&NisarAppendSubsetContextV2Request {
            task_id: "sband-subset-task".to_owned(),
        })
        .expect("S-band append context reopens");
    assert_eq!(context.selected_frequency, "A");
    assert_eq!(context.selected_polarizations, ["RH"]);

    let preflight = service
        .preflight_nisar_subset_append_v2(&NisarPreflightSubsetAppendV2Request {
            task_id: "sband-subset-task".to_owned(),
            expected_task_revision: context.task_revision,
            source_item_ids: vec![item_ids[1].clone()],
        })
        .expect("second S-band scene is eligible for append");
    assert_eq!(preflight.eligible_items.len(), 1);
    assert!(preflight.excluded_items.is_empty());

    service
        .append_nisar_subset_batch_task_v2(&NisarAppendSubsetBatchTaskV2Request {
            task_id: "sband-subset-task".to_owned(),
            expected_task_revision: context.task_revision,
            source_item_ids: vec![item_ids[1].clone()],
            event_id: "sband-subset-task:append-2".to_owned(),
            occurred_at: "2026-09-21T10:00:02Z".to_owned(),
        })
        .expect("second S-band scene appends with SSAR intent");

    let appended = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record("sband-subset-task")
        .unwrap()
        .unwrap();
    assert_eq!(appended.snapshot.provider_id, BHOONIDHI_PROVIDER_ID);
    assert_eq!(appended.snapshot.candidates.len(), 2);
    let appended_intent = appended
        .snapshot
        .candidates
        .iter()
        .find(|item| item.item_id == item_ids[1])
        .and_then(|item| {
            parse_nisar_subset_prepared_intent_v2_envelope(&item.metadata)
                .ok()
                .flatten()
        })
        .and_then(|envelope| envelope.intent().ok())
        .expect("appended S-band scene keeps prepared intent");
    assert_eq!(
        appended_intent.source_product_identity.provider_id,
        BHOONIDHI_PROVIDER_ID
    );
    assert_eq!(
        appended_intent
            .source_product_identity
            .collection_profile_id,
        BHOONIDHI_PROFILE_ID
    );
    assert_eq!(
        appended_intent.selected_frequency,
        first_intent.selected_frequency
    );
    assert_eq!(
        appended_intent.selected_polarizations,
        first_intent.selected_polarizations
    );
    assert_eq!(appended.runtime.status, TaskLifecycleStatus::Paused);
    assert!(appended.runtime.task_paused);
    // The real product branch also supports an archived two-scene S-band
    // source. Fresh recreation is not checkpoint inheritance.
    TaskStore::open(&database.0)
        .unwrap()
        .update_task(&StoreUpdateTaskRequest {
            task_id: "sband-subset-task".to_owned(),
            expected_revision: appended.runtime.revision,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::CancelTask,
                item_ids: Vec::new(),
            },
            event_id: "sband-subset-task:cancel-for-recreation".to_owned(),
            occurred_at: "2026-09-21T10:00:03Z".to_owned(),
        })
        .unwrap();
    let cancelled = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record("sband-subset-task")
        .unwrap()
        .unwrap();
    TaskStore::open(&database.0)
        .unwrap()
        .archive_task(&StoreArchiveTaskRequest {
            task_id: "sband-subset-task".to_owned(),
            expected_revision: cancelled.runtime.revision,
            archived_at: "2026-09-21T10:00:04Z".to_owned(),
        })
        .unwrap();
    let original = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record("sband-subset-task")
        .unwrap()
        .unwrap();
    let fresh_context = service
        .read_nisar_subset_append_context_v2(&NisarAppendSubsetContextV2Request {
            task_id: "sband-subset-task".to_owned(),
        })
        .unwrap();
    assert_eq!(fresh_context.task_status, TaskLifecycleStatus::Cancelled);
    assert_eq!(fresh_context.original_item_ids.len(), 2);
    let replacement_id = "sband-recreated-task";
    service
        .create_nisar_subset_successor_task_v2(&NisarCreateSubsetSuccessorTaskV2Request {
            source_task_id: "sband-subset-task".to_owned(),
            expected_task_revision: fresh_context.task_revision,
            source_item_ids: fresh_context.original_item_ids,
            new_task_id: replacement_id.to_owned(),
            output_root: appended.snapshot.output_root.join(replacement_id),
            layout: DownloadLayout::Direct,
            concurrency: 1,
            created_at: "2026-09-21T10:00:05Z".to_owned(),
            recreate_original_items: true,
        })
        .unwrap();
    let rebuilt = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record(replacement_id)
        .unwrap()
        .unwrap();
    assert_eq!(rebuilt.snapshot.provider_id, BHOONIDHI_PROVIDER_ID);
    assert_eq!(rebuilt.snapshot.candidates.len(), 2);
    assert!(rebuilt.runtime.task_paused);
    assert_eq!(rebuilt.runtime.paused_item_ids.len(), 2);
    assert_eq!(
        TaskStore::open(&database.0)
            .unwrap()
            .load_task_record("sband-subset-task")
            .unwrap()
            .unwrap(),
        original
    );
    service.shutdown().unwrap();
}

#[test]
fn batch_prepare_preserves_requested_order_allows_unchecked_items_and_rejects_cross_batch_items() {
    let database = TempStore::new("prepare-order");
    freeze_source(&database.0);
    let service = fixture_service(&database.0);
    let request = prepare_request(
        vec![ITEM_2.to_owned(), ITEM_1.to_owned()],
        rectangle(-1.0, -1.0, 25.0, 25.0),
    );

    let prepared = service.prepare_nisar_subset_batch_v2(&request).unwrap();
    assert_eq!(
        prepared
            .intents
            .iter()
            .map(|value| value.source_item_id.as_str())
            .collect::<Vec<_>>(),
        vec![ITEM_2, ITEM_1]
    );
    assert!(prepared.excluded_items.is_empty());

    let mut cross_batch = request;
    cross_batch.source_batch_id = "different-frozen-batch".to_owned();
    assert_eq!(
        service
            .prepare_nisar_subset_batch_v2(&cross_batch)
            .unwrap_err()
            .code(),
        "NISAR_SUBSET_SOURCE_INVALID"
    );
}

#[test]
fn batch_preflight_excludes_no_overlap_before_common_capability_intersection() {
    let database = TempStore::new("preflight-capability-after-overlap");
    let mut candidates = source_items();
    candidates[1].metadata.remove("frequency_a_polarization");
    candidates[1]
        .metadata
        .insert("frequency_b_polarization".to_owned(), json!("HH"));
    freeze_source_items(&database.0, candidates);
    let service = fixture_service(&database.0);
    let geometry = rectangle(-2.0, -2.0, 2.0, 2.0);

    let preflight = service
        .preflight_nisar_subset_batch_v2(&preflight_request(
            vec![ITEM_1.to_owned(), ITEM_2.to_owned()],
            geometry.clone(),
        ))
        .unwrap();

    assert_eq!(preflight.eligible_items.len(), 1);
    assert_eq!(preflight.eligible_items[0].source_item_id, ITEM_1);
    assert_eq!(preflight.excluded_items.len(), 1);
    assert_eq!(preflight.excluded_items[0].source_item_id, ITEM_2);
    assert_eq!(
        preflight.excluded_items[0].reason,
        NisarSubsetBatchExclusionReason::NoOverlap
    );
    assert_eq!(preflight.common_selections.len(), 2);
    assert_eq!(preflight.common_selections[0].frequency, "A");
    assert_eq!(preflight.common_selections[0].polarizations, ["HH", "HV"]);

    let prepared = service
        .prepare_nisar_subset_batch_v2(&prepare_request(
            vec![ITEM_1.to_owned(), ITEM_2.to_owned()],
            geometry,
        ))
        .unwrap();
    assert_eq!(prepared.intents.len(), 1);
    assert_eq!(prepared.intents[0].source_item_id, ITEM_1);
    assert_eq!(prepared.excluded_items[0].source_item_id, ITEM_2);
}

#[test]
fn batch_preflight_fails_closed_when_every_item_has_no_overlap() {
    let database = TempStore::new("preflight-all-excluded");
    freeze_source(&database.0);
    let service = fixture_service(&database.0);

    assert_eq!(
        service
            .preflight_nisar_subset_batch_v2(&preflight_request(
                vec![ITEM_1.to_owned(), ITEM_2.to_owned()],
                rectangle(40.0, 40.0, 41.0, 41.0),
            ))
            .unwrap_err()
            .code(),
        "NISAR_SUBSET_V2_EFFECTIVE_GEOMETRY_EMPTY"
    );
}

#[test]
fn batch_prepare_uses_exact_core_intersection_and_excludes_no_overlap_items() {
    let database = TempStore::new("prepare-overlap");
    freeze_source(&database.0);
    let service = fixture_service(&database.0);

    let prepared = service
        .prepare_nisar_subset_batch_v2(&prepare_request(
            vec![ITEM_1.to_owned(), ITEM_2.to_owned()],
            rectangle(-2.0, -2.0, 2.0, 2.0),
        ))
        .unwrap();

    assert_eq!(prepared.intents.len(), 1);
    assert_eq!(prepared.intents[0].source_item_id, ITEM_1);
    assert_eq!(prepared.excluded_items.len(), 1);
    assert_eq!(prepared.excluded_items[0].source_item_id, ITEM_2);
    assert_eq!(
        prepared.excluded_items[0].reason,
        NisarSubsetBatchExclusionReason::NoOverlap
    );
    assert_eq!(
        prepared.intents[0].intent.effective_geometry,
        canonicalize_nisar_subset_geojson_v2(
            &rectangle(0.0, 0.0, 2.0, 2.0),
            NisarSubsetGeometryRoleV2::Effective,
        )
        .unwrap()
    );
}

#[test]
fn dual_frequency_batch_prepare_freezes_both_groups_through_v2() {
    let database = TempStore::new("prepare-dual-frequency");
    freeze_source(&database.0);
    let service = fixture_service(&database.0);
    let mut request = prepare_request(vec![ITEM_1.to_owned()], rectangle(-1.0, -1.0, 2.0, 2.0));
    request.selected_frequencies = vec!["A".to_owned(), "B".to_owned()];
    let prepared = service.prepare_nisar_subset_batch_v2(&request).unwrap();
    assert_eq!(prepared.intents.len(), 1);
    assert_eq!(
        prepared.intents[0].intent.selected_frequencies,
        vec![
            insar_core::NisarSubsetFrequency::A,
            insar_core::NisarSubsetFrequency::B
        ]
    );
    assert_eq!(
        prepared.intents[0].intent.selected_frequency,
        insar_core::NisarSubsetFrequency::A
    );
    let roundtrip: insar_core::NisarSubsetPreparedIntentV2 =
        serde_json::from_str(&prepared.intents[0].intent.canonical_json().unwrap()).unwrap();
    assert_eq!(roundtrip, prepared.intents[0].intent);
    roundtrip.validate().unwrap();
}

#[test]
fn batch_prepare_rejects_duplicate_missing_excess_and_stale_selection() {
    let database = TempStore::new("prepare-invalid");
    freeze_source(&database.0);
    let service = fixture_service(&database.0);
    let geometry = rectangle(-1.0, -1.0, 25.0, 25.0);

    for ids in [
        vec![ITEM_1.to_owned(), ITEM_1.to_owned()],
        vec!["missing-item".to_owned()],
        (0..101).map(|index| format!("item-{index}")).collect(),
    ] {
        assert!(service
            .prepare_nisar_subset_batch_v2(&prepare_request(ids, geometry.clone()))
            .is_err());
    }

    let mut store = TaskStore::open(&database.0).unwrap();
    let mut workbench = store.load_workbench().unwrap().unwrap().state;
    workbench.revision = 1;
    store
        .update_workbench(&workbench, 0, "2026-09-04T00:00:01Z")
        .unwrap();
    drop(store);
    assert_eq!(
        service
            .prepare_nisar_subset_batch_v2(&prepare_request(vec![ITEM_1.to_owned()], geometry,))
            .unwrap_err()
            .code(),
        "NISAR_SUBSET_V2_SEARCH_BATCH_STALE"
    );
}

#[test]
fn batch_prepare_fails_closed_when_every_item_has_no_overlap() {
    let database = TempStore::new("prepare-all-excluded");
    freeze_source(&database.0);
    let service = fixture_service(&database.0);

    assert_eq!(
        service
            .prepare_nisar_subset_batch_v2(&prepare_request(
                vec![ITEM_1.to_owned(), ITEM_2.to_owned()],
                rectangle(40.0, 40.0, 41.0, 41.0),
            ))
            .unwrap_err()
            .code(),
        "NISAR_SUBSET_V2_EFFECTIVE_GEOMETRY_EMPTY"
    );
}

#[test]
fn batch_confirm_creates_one_paused_task_with_one_explicit_item_per_intent() {
    let database = TempStore::new("confirm");
    freeze_source(&database.0);
    let service = fixture_service(&database.0);
    let prepared = service
        .prepare_nisar_subset_batch_v2(&prepare_request(
            vec![ITEM_1.to_owned(), ITEM_2.to_owned()],
            rectangle(-1.0, -1.0, 25.0, 25.0),
        ))
        .unwrap();

    service
        .confirm_nisar_subset_batch_task_v2(&NisarConfirmSubsetBatchTaskV2Request {
            source_batch_id: BATCH_ID.to_owned(),
            expected_workbench_revision: prepared.workbench_revision,
            items: prepared
                .intents
                .into_iter()
                .map(|value| NisarConfirmSubsetBatchItemV2 {
                    source_item_id: value.source_item_id,
                    prepared_intent: value.intent,
                })
                .collect(),
            task_id: "subset-batch-1".to_owned(),
            output_root: std::env::temp_dir().join("subset-batch-1-output"),
            layout: DownloadLayout::Direct,
            concurrency: 2,
            created_at: "2026-09-04T00:00:00Z".to_owned(),
            concat_adjacent_rslc_frames: false,
        })
        .unwrap();

    let task = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record("subset-batch-1")
        .unwrap()
        .unwrap();
    assert_eq!(task.snapshot.candidates.len(), 2);
    assert_eq!(
        task.snapshot
            .candidates
            .iter()
            .map(|item| item.item_id.as_str())
            .collect::<Vec<_>>(),
        vec![ITEM_1, ITEM_2]
    );
    assert!(task.snapshot.candidates.iter().all(|item| {
        item.metadata.get("delivery_kind").and_then(Value::as_str)
            == Some("remote_derived_subset_v2")
    }));
    assert_eq!(task.runtime.status, TaskLifecycleStatus::Paused);
    assert!(task.runtime.task_paused);
    assert!(task.runtime.queued_item_ids.is_empty());
    assert_eq!(task.runtime.paused_item_ids, [ITEM_1, ITEM_2]);
}

#[test]
fn newly_confirmed_subset_start_resolves_the_latest_store_revision_and_returns_ready_state() {
    let database = TempStore::new("authoritative-start");
    freeze_source(&database.0);
    let (claims, claimed) = mpsc::channel();
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let service = fixture_service_with_worker(
        &database.0,
        Arc::new(ClaimingWorker {
            claims,
            release: Arc::clone(&release),
        }),
    );
    let prepared = service
        .prepare_nisar_subset_batch_v2(&prepare_request(
            vec![ITEM_1.to_owned(), ITEM_2.to_owned()],
            rectangle(-1.0, -1.0, 25.0, 25.0),
        ))
        .unwrap();
    let request = NisarConfirmSubsetBatchTaskV2Request {
        source_batch_id: BATCH_ID.to_owned(),
        expected_workbench_revision: prepared.workbench_revision,
        items: prepared
            .intents
            .into_iter()
            .map(|value| NisarConfirmSubsetBatchItemV2 {
                source_item_id: value.source_item_id,
                prepared_intent: value.intent,
            })
            .collect(),
        task_id: "subset-authoritative-start".to_owned(),
        output_root: std::env::temp_dir().join("subset-authoritative-start-output"),
        layout: DownloadLayout::Direct,
        concurrency: 2,
        created_at: "2026-09-04T00:00:00Z".to_owned(),
        concat_adjacent_rslc_frames: false,
    };
    service
        .confirm_nisar_subset_batch_task_v2(&request)
        .unwrap();

    let confirmed = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record(&request.task_id)
        .unwrap()
        .unwrap();
    service
        .update_download_task(&StoreUpdateTaskRequest {
            task_id: request.task_id.clone(),
            expected_revision: confirmed.runtime.revision,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::PauseTask,
                item_ids: Vec::new(),
            },
            event_id: "subset-authoritative-start:store-advanced".to_owned(),
            occurred_at: "2026-09-04T00:00:01Z".to_owned(),
        })
        .unwrap();

    let started = service
        .start_newly_confirmed_task(&request.task_id)
        .unwrap();
    let claimed_item_ids = (0..2)
        .map(|_| claimed.recv_timeout(Duration::from_secs(5)).unwrap())
        .collect::<BTreeSet<_>>();
    assert_eq!(
        claimed_item_ids,
        BTreeSet::from([ITEM_1.to_owned(), ITEM_2.to_owned()])
    );
    let summary = started
        .core
        .tasks
        .iter()
        .find(|task| task.task_id == request.task_id)
        .unwrap();
    assert!(matches!(
        summary.status,
        TaskLifecycleStatus::Queued | TaskLifecycleStatus::Running
    ));
    let stored = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record(&request.task_id)
        .unwrap()
        .unwrap();
    assert_eq!(stored.runtime.status, TaskLifecycleStatus::Running);
    assert!(!stored.runtime.task_paused);
    assert!(stored.runtime.paused_item_ids.is_empty());
    assert!(stored.runtime.queued_item_ids.is_empty());
    assert_eq!(
        stored
            .runtime
            .active_item_ids
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([ITEM_1.to_owned(), ITEM_2.to_owned()])
    );
    let non_paused_count = stored.runtime.queued_item_ids.len()
        + stored.runtime.active_item_ids.len()
        + stored.runtime.completed_item_ids.len()
        + stored.runtime.failed_item_ids.len()
        + stored.runtime.skipped_item_ids.len()
        + stored.runtime.cancelled_item_ids.len();
    assert_eq!(non_paused_count, stored.snapshot.candidates.len());

    let (released, changed) = &*release;
    *released.lock().unwrap() = true;
    changed.notify_all();
    service.shutdown().unwrap();
}

#[test]
fn append_context_and_preflight_use_frozen_task_authority_for_three_candidates() {
    let database = TempStore::new("append-context-preflight");
    freeze_source(&database.0);
    let service = fixture_service(&database.0);
    create_paused_subset_task(&service, "append-context");

    let context = service
        .read_nisar_subset_append_context_v2(&NisarAppendSubsetContextV2Request {
            task_id: "append-context".to_owned(),
        })
        .unwrap();
    assert_eq!(context.task_id, "append-context");
    assert_eq!(context.source_batch_id, BATCH_ID);
    assert_eq!(context.task_revision, 0);
    assert_eq!(context.task_status, TaskLifecycleStatus::Paused);
    assert_eq!(context.selected_frequency, "A");
    assert_eq!(context.selected_polarizations, ["HH"]);
    assert_eq!(
        context.output_root,
        std::env::temp_dir().join("append-context-output")
    );
    assert_eq!(context.concurrency, 2);
    assert_eq!(
        context.frozen_aoi_geojson,
        canonicalize_nisar_subset_geojson_v2(
            &rectangle(-1.0, -1.0, 25.0, 25.0),
            NisarSubsetGeometryRoleV2::Requested,
        )
        .unwrap()
        .canonical_geojson
    );

    let preflight = service
        .preflight_nisar_subset_append_v2(&NisarPreflightSubsetAppendV2Request {
            task_id: context.task_id.clone(),
            expected_task_revision: context.task_revision,
            source_item_ids: vec![ITEM_1.to_owned(), ITEM_2.to_owned(), ITEM_3.to_owned()],
        })
        .unwrap();
    assert_eq!(preflight.task_id, context.task_id);
    assert_eq!(preflight.source_batch_id, BATCH_ID);
    assert_eq!(preflight.task_revision, context.task_revision);
    assert_eq!(
        preflight
            .eligible_items
            .iter()
            .map(|item| item.source_item_id.as_str())
            .collect::<Vec<_>>(),
        vec![ITEM_1, ITEM_2]
    );
    assert_eq!(preflight.excluded_items.len(), 1);
    assert_eq!(preflight.excluded_items[0].source_item_id, ITEM_3);
    assert_eq!(
        preflight.excluded_items[0].reason,
        NisarSubsetBatchExclusionReason::NoOverlap
    );
    assert_eq!(preflight.common_selections.len(), 2);

    service
        .append_nisar_subset_batch_task_v2(&NisarAppendSubsetBatchTaskV2Request {
            task_id: context.task_id,
            expected_task_revision: 0,
            source_item_ids: vec![ITEM_2.to_owned()],
            event_id: "append-context:item-2".to_owned(),
            occurred_at: "2026-09-05T00:00:01Z".to_owned(),
        })
        .unwrap();
    let stored = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record("append-context")
        .unwrap()
        .unwrap();
    assert_eq!(stored.snapshot.candidates.len(), 2);
    assert!(stored
        .snapshot
        .candidates
        .iter()
        .any(|item| item.item_id == ITEM_2));
}

#[test]
fn append_preflight_reports_frequency_and_polarization_exclusions() {
    let database = TempStore::new("append-science-exclusions");
    let mut candidates = source_items();
    candidates[1].metadata.remove("frequency_a_polarization");
    candidates[2]
        .metadata
        .insert("frequency_a_polarization".to_owned(), json!("HH"));
    candidates[2].footprint_geojson = Some(rectangle(5.0, 5.0, 15.0, 15.0));
    freeze_source_items(&database.0, candidates);
    let service = fixture_service(&database.0);
    let prepared = service
        .prepare_nisar_subset_batch_v2(&NisarPrepareSubsetBatchV2Request {
            source_batch_id: BATCH_ID.to_owned(),
            source_item_ids: vec![ITEM_1.to_owned()],
            expected_workbench_revision: 0,
            subset_draft_geometry: rectangle(-1.0, -1.0, 25.0, 25.0),
            selected_frequency: "A".to_owned(),
            selected_frequencies: Vec::new(),
            selected_polarizations: vec!["HV".to_owned()],
            concat_adjacent_rslc_frames: false,
        })
        .unwrap();
    service
        .confirm_nisar_subset_batch_task_v2(&NisarConfirmSubsetBatchTaskV2Request {
            source_batch_id: BATCH_ID.to_owned(),
            expected_workbench_revision: prepared.workbench_revision,
            items: prepared
                .intents
                .into_iter()
                .map(|value| NisarConfirmSubsetBatchItemV2 {
                    source_item_id: value.source_item_id,
                    prepared_intent: value.intent,
                })
                .collect(),
            task_id: "append-science".to_owned(),
            output_root: std::env::temp_dir().join("append-science-output"),
            layout: DownloadLayout::Direct,
            concurrency: 2,
            created_at: "2026-09-05T00:00:00Z".to_owned(),
            concat_adjacent_rslc_frames: false,
        })
        .unwrap();

    let preflight = service
        .preflight_nisar_subset_append_v2(&NisarPreflightSubsetAppendV2Request {
            task_id: "append-science".to_owned(),
            expected_task_revision: 0,
            source_item_ids: vec![ITEM_2.to_owned(), ITEM_3.to_owned()],
        })
        .unwrap();
    assert!(preflight.eligible_items.is_empty());
    assert!(preflight.common_selections.is_empty());
    assert_eq!(preflight.excluded_items.len(), 2);
    assert_eq!(
        preflight
            .excluded_items
            .iter()
            .find(|item| item.source_item_id == ITEM_2)
            .unwrap()
            .reason,
        NisarSubsetBatchExclusionReason::FrequencyIncompatible
    );
    assert_eq!(
        preflight
            .excluded_items
            .iter()
            .find(|item| item.source_item_id == ITEM_3)
            .unwrap()
            .reason,
        NisarSubsetBatchExclusionReason::PolarizationIncompatible
    );
}

#[test]
fn append_preflight_rejects_a_mutated_task_revision_until_context_is_refreshed() {
    let database = TempStore::new("append-context-revision");
    freeze_source(&database.0);
    let service = fixture_service(&database.0);
    create_paused_subset_task(&service, "append-revision");
    let initial = service
        .read_nisar_subset_append_context_v2(&NisarAppendSubsetContextV2Request {
            task_id: "append-revision".to_owned(),
        })
        .unwrap();

    service
        .update_download_task(&StoreUpdateTaskRequest {
            task_id: initial.task_id.clone(),
            expected_revision: initial.task_revision,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::PauseTask,
                item_ids: Vec::new(),
            },
            event_id: "append-revision:advance".to_owned(),
            occurred_at: "2026-09-05T00:00:01Z".to_owned(),
        })
        .unwrap();

    let stale = service
        .preflight_nisar_subset_append_v2(&NisarPreflightSubsetAppendV2Request {
            task_id: initial.task_id.clone(),
            expected_task_revision: initial.task_revision,
            source_item_ids: vec![ITEM_2.to_owned()],
        })
        .unwrap_err();
    assert_eq!(stale.code(), "NISAR_SUBSET_V2_SEARCH_BATCH_STALE");

    let refreshed = service
        .read_nisar_subset_append_context_v2(&NisarAppendSubsetContextV2Request {
            task_id: initial.task_id.clone(),
        })
        .unwrap();
    assert_eq!(refreshed.task_revision, initial.task_revision + 1);
    let preflight = service
        .preflight_nisar_subset_append_v2(&NisarPreflightSubsetAppendV2Request {
            task_id: refreshed.task_id,
            expected_task_revision: refreshed.task_revision,
            source_item_ids: vec![ITEM_2.to_owned()],
        })
        .unwrap();
    assert_eq!(preflight.eligible_items.len(), 1);
    assert!(preflight.excluded_items.is_empty());
}

#[test]
fn terminal_subset_successor_is_new_paused_task_and_leaves_original_unchanged() {
    let database = TempStore::new("append-successor");
    freeze_source(&database.0);
    let service = fixture_service(&database.0);
    create_paused_subset_task(&service, "append-terminal");
    let before = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record("append-terminal")
        .unwrap()
        .unwrap();
    service
        .update_download_task(&StoreUpdateTaskRequest {
            task_id: "append-terminal".to_owned(),
            expected_revision: before.runtime.revision,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::MarkCompleted,
                item_ids: vec![ITEM_1.to_owned()],
            },
            event_id: "append-terminal:completed".to_owned(),
            occurred_at: "2026-09-05T00:00:01Z".to_owned(),
        })
        .unwrap();
    let terminal = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record("append-terminal")
        .unwrap()
        .unwrap();
    assert_eq!(terminal.runtime.status, TaskLifecycleStatus::Completed);

    let request = NisarCreateSubsetSuccessorTaskV2Request {
        source_task_id: "append-terminal".to_owned(),
        expected_task_revision: terminal.runtime.revision,
        source_item_ids: vec![ITEM_2.to_owned()],
        new_task_id: "append-successor".to_owned(),
        output_root: std::env::temp_dir().join("append-successor-output"),
        layout: DownloadLayout::Direct,
        concurrency: 2,
        created_at: "2026-09-05T00:00:02Z".to_owned(),
        recreate_original_items: false,
    };
    service
        .create_nisar_subset_successor_task_v2(&request)
        .unwrap();
    let successor = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record(&request.new_task_id)
        .unwrap()
        .unwrap();
    assert_eq!(successor.snapshot.task_id, request.new_task_id);
    assert_eq!(successor.snapshot.batch_id, BATCH_ID);
    assert_eq!(successor.snapshot.candidates.len(), 1);
    assert_eq!(successor.snapshot.candidates[0].item_id, ITEM_2);
    assert_eq!(successor.runtime.status, TaskLifecycleStatus::Paused);
    assert!(successor.runtime.task_paused);
    assert_eq!(successor.runtime.paused_item_ids, [ITEM_2]);
    assert_eq!(successor.snapshot.output_root, request.output_root);
    assert_eq!(successor.runtime.concurrency, request.concurrency);

    let original_after_create = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record("append-terminal")
        .unwrap()
        .unwrap();
    assert_eq!(original_after_create.runtime, terminal.runtime);
    assert_eq!(original_after_create.snapshot, terminal.snapshot);

    // The stable target ID makes a repeated create safe before the UI starts it.
    service
        .create_nisar_subset_successor_task_v2(&request)
        .unwrap();
    let successor_after_retry = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record(&request.new_task_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        successor_after_retry.runtime.revision,
        successor.runtime.revision
    );
    assert_eq!(successor_after_retry.snapshot, successor.snapshot);

    service
        .start_newly_confirmed_task(&request.new_task_id)
        .unwrap();
    let original_after_start = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record("append-terminal")
        .unwrap()
        .unwrap();
    assert_eq!(original_after_start.runtime, terminal.runtime);
    assert_eq!(original_after_start.snapshot, terminal.snapshot);
}

#[test]
fn terminal_two_scene_task_can_recreate_all_original_scenes_without_inheriting_old_checkpoint() {
    let database = TempStore::new("recreate-original-two-scene");
    freeze_source(&database.0);
    let service = fixture_service(&database.0);
    let prepared = service
        .prepare_nisar_subset_batch_v2(&prepare_request(
            vec![ITEM_1.to_owned(), ITEM_2.to_owned()],
            rectangle(-1.0, -1.0, 25.0, 25.0),
        ))
        .unwrap();
    let original_root = std::env::temp_dir().join("recreate-original-two-scene");
    service
        .confirm_nisar_subset_batch_task_v2(&NisarConfirmSubsetBatchTaskV2Request {
            source_batch_id: BATCH_ID.to_owned(),
            expected_workbench_revision: prepared.workbench_revision,
            items: prepared
                .intents
                .into_iter()
                .map(|intent| NisarConfirmSubsetBatchItemV2 {
                    source_item_id: intent.source_item_id,
                    prepared_intent: intent.intent,
                })
                .collect(),
            task_id: "recreate-source".to_owned(),
            output_root: original_root.clone(),
            layout: DownloadLayout::Direct,
            concurrency: 2,
            created_at: "2026-09-05T00:00:00Z".to_owned(),
            concat_adjacent_rslc_frames: false,
        })
        .unwrap();
    let active = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record("recreate-source")
        .unwrap()
        .unwrap();
    TaskStore::open(&database.0)
        .unwrap()
        .update_task(&StoreUpdateTaskRequest {
            task_id: "recreate-source".to_owned(),
            expected_revision: active.runtime.revision,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::CancelTask,
                item_ids: Vec::new(),
            },
            event_id: "recreate-original-cancel".to_owned(),
            occurred_at: "2026-09-05T00:00:01Z".to_owned(),
        })
        .unwrap();
    let cancelled = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record("recreate-source")
        .unwrap()
        .unwrap();
    TaskStore::open(&database.0)
        .unwrap()
        .archive_task(&StoreArchiveTaskRequest {
            task_id: "recreate-source".to_owned(),
            expected_revision: cancelled.runtime.revision,
            archived_at: "2026-09-05T00:00:01Z".to_owned(),
        })
        .unwrap();
    let original = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record("recreate-source")
        .unwrap()
        .unwrap();
    assert_eq!(original.runtime.status, TaskLifecycleStatus::Cancelled);
    let read = service
        .read_nisar_subset_append_context_v2(&NisarAppendSubsetContextV2Request {
            task_id: "recreate-source".to_owned(),
        })
        .unwrap();
    assert_eq!(read.original_item_ids.len(), 2);
    let mut request = NisarCreateSubsetSuccessorTaskV2Request {
        source_task_id: "recreate-source".to_owned(),
        expected_task_revision: original.runtime.revision,
        source_item_ids: read.original_item_ids,
        new_task_id: "recreated-two-scene".to_owned(),
        output_root: original_root.join("recreated-two-scene"),
        layout: DownloadLayout::Direct,
        concurrency: 2,
        created_at: "2026-09-05T00:00:02Z".to_owned(),
        recreate_original_items: true,
    };
    request.recreate_original_items = false;
    assert!(service
        .create_nisar_subset_successor_task_v2(&request)
        .is_err());
    request.recreate_original_items = true;
    request.source_item_ids.pop();
    assert!(service
        .create_nisar_subset_successor_task_v2(&request)
        .is_err());
    request.source_item_ids.push(ITEM_2.to_owned());
    request.output_root = original_root.clone();
    assert!(service
        .create_nisar_subset_successor_task_v2(&request)
        .is_err());
    request.output_root = original_root.join(&request.new_task_id);
    service
        .create_nisar_subset_successor_task_v2(&request)
        .unwrap();
    let successor = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record(&request.new_task_id)
        .unwrap()
        .unwrap();
    assert_eq!(successor.runtime.status, TaskLifecycleStatus::Paused);
    assert!(successor.runtime.task_paused);
    assert_eq!(successor.runtime.paused_item_ids.len(), 2);
    assert_eq!(successor.snapshot.candidates.len(), 2);
    assert_eq!(successor.snapshot.output_root, request.output_root);
    assert!(successor
        .snapshot
        .candidates
        .iter()
        .all(|item| { !item.metadata.contains_key("nisar_archived_recovery_v2") }));
    assert_eq!(
        TaskStore::open(&database.0)
            .unwrap()
            .load_task_record("recreate-source")
            .unwrap()
            .unwrap(),
        original
    );
    service
        .create_nisar_subset_successor_task_v2(&request)
        .unwrap();
    assert_eq!(
        TaskStore::open(&database.0)
            .unwrap()
            .load_task_record(&request.new_task_id)
            .unwrap()
            .unwrap(),
        successor
    );
}

#[test]
fn batch_confirm_rejects_a_mismatched_later_intent_without_creating_any_task() {
    let database = TempStore::new("confirm-atomic-failure");
    freeze_source(&database.0);
    let service = fixture_service(&database.0);
    let prepared = service
        .prepare_nisar_subset_batch_v2(&prepare_request(
            vec![ITEM_1.to_owned(), ITEM_2.to_owned()],
            rectangle(-1.0, -1.0, 25.0, 25.0),
        ))
        .unwrap();
    let mut items = prepared
        .intents
        .into_iter()
        .map(|value| NisarConfirmSubsetBatchItemV2 {
            source_item_id: value.source_item_id,
            prepared_intent: value.intent,
        })
        .collect::<Vec<_>>();
    items[1].prepared_intent = items[0].prepared_intent.clone();

    let error = service
        .confirm_nisar_subset_batch_task_v2(&NisarConfirmSubsetBatchTaskV2Request {
            source_batch_id: BATCH_ID.to_owned(),
            expected_workbench_revision: prepared.workbench_revision,
            items,
            task_id: "subset-batch-atomic-failure".to_owned(),
            output_root: std::env::temp_dir().join("subset-batch-atomic-failure-output"),
            layout: DownloadLayout::Direct,
            concurrency: 2,
            created_at: "2026-09-04T00:00:00Z".to_owned(),
            concat_adjacent_rslc_frames: false,
        })
        .unwrap_err();

    assert_eq!(
        error.code(),
        "NISAR_SUBSET_V2_PREPARED_INTENT_IDENTITY_MISMATCH"
    );
    assert!(TaskStore::open(&database.0)
        .unwrap()
        .load_task_record("subset-batch-atomic-failure")
        .unwrap()
        .is_none());
}

#[test]
fn subset_append_rebuilds_one_prepared_intent_per_new_source_scene() {
    let database = TempStore::new("append-subset");
    freeze_source(&database.0);
    let service = fixture_service(&database.0);
    let geometry = rectangle(-1.0, -1.0, 25.0, 25.0);
    let prepared = service
        .prepare_nisar_subset_batch_v2(&prepare_request(vec![ITEM_1.to_owned()], geometry))
        .unwrap();
    service
        .confirm_nisar_subset_batch_task_v2(&NisarConfirmSubsetBatchTaskV2Request {
            source_batch_id: BATCH_ID.to_owned(),
            expected_workbench_revision: prepared.workbench_revision,
            items: prepared
                .intents
                .into_iter()
                .map(|value| NisarConfirmSubsetBatchItemV2 {
                    source_item_id: value.source_item_id,
                    prepared_intent: value.intent,
                })
                .collect(),
            task_id: "subset-append".to_owned(),
            output_root: std::env::temp_dir().join("subset-append-output"),
            layout: DownloadLayout::Direct,
            concurrency: 2,
            created_at: "2026-09-05T00:00:00Z".to_owned(),
            concat_adjacent_rslc_frames: false,
        })
        .unwrap();
    let before = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record("subset-append")
        .unwrap()
        .unwrap();
    service
        .append_nisar_subset_batch_task_v2(&NisarAppendSubsetBatchTaskV2Request {
            task_id: "subset-append".to_owned(),
            expected_task_revision: before.runtime.revision,
            source_item_ids: vec![ITEM_2.to_owned()],
            event_id: "subset-append:item-2".to_owned(),
            occurred_at: "2026-09-05T00:00:01Z".to_owned(),
        })
        .unwrap();

    let stored = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record("subset-append")
        .unwrap()
        .unwrap();
    assert_eq!(stored.snapshot.candidates.len(), 2);
    let intents = stored
        .snapshot
        .candidates
        .iter()
        .map(|item| {
            parse_nisar_subset_prepared_intent_v2_envelope(&item.metadata)
                .unwrap()
                .unwrap()
                .intent()
                .unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(intents[0].requested_geometry, intents[1].requested_geometry);
    assert_eq!(intents[0].selected_frequency, intents[1].selected_frequency);
    assert_eq!(
        intents[0].selected_polarizations,
        intents[1].selected_polarizations
    );
    assert_ne!(
        intents[0].canonical_geometry_digest.effective_sha256,
        intents[1].canonical_geometry_digest.effective_sha256
    );
    assert!(stored
        .runtime
        .selected_item_ids
        .iter()
        .any(|item_id| item_id == ITEM_2));
    let item_2_accounted = stored
        .runtime
        .queued_item_ids
        .iter()
        .chain(stored.runtime.active_item_ids.iter())
        .chain(stored.runtime.completed_item_ids.iter())
        .chain(stored.runtime.failed_item_ids.iter())
        .chain(stored.runtime.skipped_item_ids.iter())
        .chain(stored.runtime.cancelled_item_ids.iter())
        .any(|item_id| item_id == ITEM_2);
    assert!(item_2_accounted);
}

#[test]
fn paused_subset_task_resume_clears_task_and_item_pause_before_scheduler_reclaims() {
    let database = TempStore::new("resume-subset");
    freeze_source(&database.0);
    let (claims, claimed) = mpsc::channel();
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let service = fixture_service_with_worker(
        &database.0,
        Arc::new(ClaimingWorker {
            claims,
            release: Arc::clone(&release),
        }),
    );
    let prepared = service
        .prepare_nisar_subset_batch_v2(&prepare_request(
            vec![ITEM_1.to_owned(), ITEM_2.to_owned()],
            rectangle(-1.0, -1.0, 25.0, 25.0),
        ))
        .unwrap();
    let request = NisarConfirmSubsetBatchTaskV2Request {
        source_batch_id: BATCH_ID.to_owned(),
        expected_workbench_revision: prepared.workbench_revision,
        items: prepared
            .intents
            .into_iter()
            .map(|value| NisarConfirmSubsetBatchItemV2 {
                source_item_id: value.source_item_id,
                prepared_intent: value.intent,
            })
            .collect(),
        task_id: "subset-resume".to_owned(),
        output_root: std::env::temp_dir().join("subset-resume-output"),
        layout: DownloadLayout::Direct,
        concurrency: 2,
        created_at: "2026-09-05T00:00:00Z".to_owned(),
        concat_adjacent_rslc_frames: false,
    };
    service
        .confirm_nisar_subset_batch_task_v2(&request)
        .unwrap();
    service
        .start_newly_confirmed_task(&request.task_id)
        .unwrap();
    for _ in 0..2 {
        claimed.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    let running = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record(&request.task_id)
        .unwrap()
        .unwrap();
    service
        .update_download_task(&StoreUpdateTaskRequest {
            task_id: request.task_id.clone(),
            expected_revision: running.runtime.revision,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::PauseTask,
                item_ids: Vec::new(),
            },
            event_id: "subset-resume:pause-task".to_owned(),
            occurred_at: "2026-09-05T00:00:01Z".to_owned(),
        })
        .unwrap();
    let task_paused = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record(&request.task_id)
        .unwrap()
        .unwrap();
    assert!(task_paused.runtime.task_paused);
    assert_eq!(task_paused.runtime.active_item_ids.len(), 2);
    assert!(task_paused.runtime.paused_item_ids.is_empty());

    // Match the real UI sequence: PauseTask can be followed immediately by
    // Continue before the active workers publish Interrupted results.
    service.resume_nisar_subset_task(&request.task_id).unwrap();
    let resumed = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record(&request.task_id)
        .unwrap()
        .unwrap();
    assert!(!resumed.runtime.task_paused);
    assert!(resumed.runtime.paused_item_ids.is_empty());
    assert_eq!(
        resumed.runtime.queued_item_ids.len() + resumed.runtime.active_item_ids.len(),
        2
    );

    let (released, changed) = &*release;
    *released.lock().unwrap() = true;
    changed.notify_all();
    service.shutdown().unwrap();
}

#[test]
fn v2_subset_task_marks_http_range_execution_mode_and_never_full_archive_strategy() {
    let database = TempStore::new("v2-http-range-markers");
    freeze_source(&database.0);
    let service = fixture_service(&database.0);
    create_paused_subset_task(&service, "nisar-http-range-markers");

    // The created V2 subset task item must carry the fail-closed execution
    // markers: delivery_kind routes execution to HTTP Range subsetting, and
    // subset_execution_mode makes the effective mode auditable. The source
    // item's complete-hdf5 execution_policy must never be able to silently
    // downgrade this task into a full-archive download.
    let item = {
        let store = TaskStore::open(&database.0).unwrap();
        let task = store
            .load_task_record("nisar-http-range-markers")
            .unwrap()
            .expect("task exists");
        assert_eq!(task.snapshot.candidates.len(), 1);
        task.snapshot.candidates[0].clone()
    };
    assert_eq!(
        item.metadata.get("delivery_kind").and_then(Value::as_str),
        Some("remote_derived_subset_v2"),
        "V2 subset tasks must carry the v2 delivery kind"
    );
    assert_eq!(
        item.metadata
            .get("subset_execution_mode")
            .and_then(Value::as_str),
        Some("http_range"),
        "V2 subset tasks must mark their effective execution as HTTP Range subsetting"
    );
    assert_eq!(
        item.metadata
            .get("nisar_subset_transfer_mode")
            .and_then(Value::as_str),
        Some("remote_range")
    );
    assert!(
        item.metadata
            .contains_key("nisar_subset_prepared_intent_v2_envelope"),
        "the remote_range prepared-intent envelope must be frozen into the task"
    );
    // The contradictory full-scene strategy can never be evaluated: the
    // worker's fail-closed gate refuses any entry that pairs the envelope
    // with a foreign/missing delivery_kind.
    assert_eq!(
        item.execution_policy.as_ref().map(|p| p.policy_id.as_str()),
        Some("asf.nisar.earthdata-complete-hdf5.v2"),
        "the source asset's access policy is retained for audit, but execution is gated by delivery_kind"
    );
}

#[test]
fn pending_external_download_task_is_visible_with_estimated_subset_bytes() {
    let database = TempStore::new("pending-external-task");
    let service = fixture_service(&database.0);
    let output_root = std::env::temp_dir().join("nisar-pending-task-output");
    let _ = std::fs::create_dir_all(&output_root);

    let recorded = service
        .record_pending_external_download_task(&PendingExternalDownloadTaskRequest {
            dataset: "nisar_hdf5_subset".to_owned(),
            provider_label: "NISAR_SUBSET".to_owned(),
            item_id: "NISAR_L1_PR_RSLC_AOI_SUBSET_001".to_owned(),
            display_name: "NISAR AOI 子集".to_owned(),
            acquisition_datetime: None,
            bbox: Some([116.9, 31.2, 117.2, 31.5]),
            output_root: output_root.clone(),
            estimated_bytes: 158_000_000,
            frequencies: Vec::new(),
            datasets: Vec::new(),
            band: None,
            product_level: None,
            cache_key: None,
            mosaic_adjacent_frames: false,
        })
        .expect("pending external task must be created");

    // The Download Center must show a live Queued row IMMEDIATELY (before any
    // byte lands) carrying the estimated SUBSET bytes — never the full-scene
    // 15 GB archive size.
    let task = {
        let store = TaskStore::open(&database.0).unwrap();
        store
            .load_task_record(&recorded.task_id)
            .unwrap()
            .expect("pending task exists")
    };
    assert!(
        matches!(
            task.runtime.status,
            TaskLifecycleStatus::Queued | TaskLifecycleStatus::Running
        ),
        "pending background subset task must be visible as queued/active, got {:?}",
        task.runtime.status
    );
    assert_eq!(task.snapshot.candidates.len(), 1);
    assert_eq!(
        task.snapshot.candidates[0]
            .metadata
            .get("size_bytes")
            .and_then(Value::as_u64),
        Some(158_000_000),
        "the visible task row must carry the estimated subset bytes, not the full-scene archive size"
    );
    assert_eq!(
        task.snapshot.candidates[0]
            .metadata
            .get("subset_execution_mode")
            .and_then(Value::as_str),
        Some("http_range")
    );
    assert_eq!(
        task.snapshot.candidates[0]
            .metadata
            .get("estimated_subset_bytes")
            .and_then(Value::as_u64),
        Some(158_000_000),
        "estimated_subset_bytes must use the same numeric type as size_bytes"
    );
    let duplicate = service
        .record_pending_external_download_task(&PendingExternalDownloadTaskRequest {
            dataset: "nisar_hdf5_subset".to_owned(),
            provider_label: "NISAR_SUBSET".to_owned(),
            item_id: "NISAR_L1_PR_RSLC_AOI_SUBSET_001".to_owned(),
            display_name: "NISAR AOI 子集".to_owned(),
            acquisition_datetime: None,
            bbox: Some([116.9, 31.2, 117.2, 31.5]),
            output_root: output_root.clone(),
            estimated_bytes: 158_000_000,
            frequencies: Vec::new(),
            datasets: Vec::new(),
            band: None,
            product_level: None,
            cache_key: None,
            mosaic_adjacent_frames: false,
        })
        .expect("duplicate submit must reuse the pending row");
    assert!(duplicate.already_recorded);
    assert_eq!(duplicate.task_id, recorded.task_id);
    assert_eq!(
        service.task_overview().unwrap().queue.len(),
        1,
        "double submit must not create a second task row"
    );
    assert!(
        TaskStore::open(&database.0)
            .unwrap()
            .load_scheduler_tasks()
            .unwrap()
            .is_empty(),
        "the detached external job must exclusively own this task row"
    );

    // Finalizing lands the real bytes in place (no duplicate row).
    let saved = output_root.join("NISAR_L1_PR_RSLC_AOI_SUBSET_001_SUBSET.h5");
    std::fs::write(&saved, b"fake-subset-bytes").unwrap();
    let finalized = service
        .finalize_pending_external_download_task(
            &PendingExternalDownloadTaskRequest {
                dataset: "nisar_hdf5_subset".to_owned(),
                provider_label: "NISAR_SUBSET".to_owned(),
                item_id: "NISAR_L1_PR_RSLC_AOI_SUBSET_001".to_owned(),
                display_name: "NISAR AOI 子集".to_owned(),
                acquisition_datetime: None,
                bbox: Some([116.9, 31.2, 117.2, 31.5]),
                output_root: output_root.clone(),
                estimated_bytes: 158_000_000,
                frequencies: Vec::new(),
                datasets: Vec::new(),
                band: None,
                product_level: None,
                cache_key: None,
                mosaic_adjacent_frames: false,
            },
            &recorded.task_id,
            std::path::Path::new(&saved),
            20_000_000,
            1_200,
        )
        .expect("pending task must finalize in place");
    let finalized = finalized.expect("task was not cancelled; must finalize");
    assert_eq!(finalized.task_id, recorded.task_id);
    let completed = {
        let store = TaskStore::open(&database.0).unwrap();
        store
            .load_task_record(&recorded.task_id)
            .unwrap()
            .expect("task still exists exactly once")
    };
    assert!(matches!(
        completed.runtime.status,
        TaskLifecycleStatus::Completed
    ));
}

#[test]
fn pending_subset_deduplication_includes_aoi_frequency_and_layers() {
    let database = TempStore::new("bg-dedup-subset-identity");
    let service = fixture_service(&database.0);
    let output_root = std::env::temp_dir().join("nisar-bg-dedup-output");
    let _ = std::fs::create_dir_all(&output_root);
    let submit = |bbox, frequencies: &[&str], datasets: &[&str]| {
        service
            .record_pending_external_download_task(&PendingExternalDownloadTaskRequest {
                dataset: "nisar_hdf5_subset".to_owned(),
                provider_label: "NISAR_SUBSET".to_owned(),
                item_id: "NISAR_DEDUP_IDENTITY".to_owned(),
                display_name: "NISAR dedup identity".to_owned(),
                acquisition_datetime: None,
                bbox: Some(bbox),
                output_root: output_root.clone(),
                estimated_bytes: 1_000,
                frequencies: frequencies
                    .iter()
                    .map(|value| (*value).to_owned())
                    .collect(),
                datasets: datasets.iter().map(|value| (*value).to_owned()).collect(),
                band: None,
                product_level: None,
                cache_key: None,
                mosaic_adjacent_frames: false,
            })
            .unwrap()
    };
    let first = submit([116.9, 31.2, 117.2, 31.5], &["A"], &["HH"]);
    assert!(!first.already_recorded);
    let duplicate = submit([116.9, 31.2, 117.2, 31.5], &["frequencyA"], &["HH"]);
    assert!(duplicate.already_recorded);
    assert_eq!(duplicate.task_id, first.task_id);
    let different_aoi = submit([117.3, 31.2, 117.6, 31.5], &["A"], &["HH"]);
    assert!(!different_aoi.already_recorded);
    assert_ne!(different_aoi.task_id, first.task_id);
    let different_frequency = submit([116.9, 31.2, 117.2, 31.5], &["B"], &["HH"]);
    assert!(!different_frequency.already_recorded);
    assert_ne!(different_frequency.task_id, first.task_id);
    let different_layers = submit([116.9, 31.2, 117.2, 31.5], &["A"], &["HH", "HV"]);
    assert!(!different_layers.already_recorded);
    assert_ne!(different_layers.task_id, first.task_id);
    assert_eq!(service.task_overview().unwrap().queue.len(), 4);
}

#[test]
fn two_scene_background_submission_creates_one_two_item_task() {
    let database = TempStore::new("bg-two-scene-one-task");
    let service = fixture_service(&database.0);
    let output_root = std::env::temp_dir().join("nisar-bg-two-scene-output");
    let requests = (0..2)
        .map(|index| PendingExternalDownloadTaskRequest {
            dataset: "nisar_hdf5_subset".to_owned(),
            provider_label: "NISAR_SUBSET".to_owned(),
            item_id: format!("NISAR_TWO_SCENE_{index}"),
            display_name: format!("NISAR scene {index}"),
            acquisition_datetime: None,
            bbox: Some([116.9, 31.2, 117.2, 31.5]),
            output_root: output_root.clone(),
            estimated_bytes: 1_000,
            frequencies: vec!["A".to_owned()],
            datasets: vec!["HH".to_owned()],
            band: Some("L".to_owned()),
            product_level: Some("GSLC".to_owned()),
            cache_key: None,
            mosaic_adjacent_frames: false,
        })
        .collect::<Vec<_>>();
    let recorded = service
        .record_pending_external_download_batch(&requests)
        .unwrap();
    assert!(!recorded.already_recorded);
    let store = TaskStore::open(&database.0).unwrap();
    let task = store.load_task_record(&recorded.task_id).unwrap().unwrap();
    assert_eq!(task.snapshot.candidates.len(), 2);
    assert_eq!(
        task.snapshot.candidates[0]
            .metadata
            .get("band")
            .and_then(Value::as_str),
        Some("L")
    );
    assert_eq!(
        task.snapshot.candidates[0]
            .metadata
            .get("processing_level")
            .and_then(Value::as_str),
        Some("GSLC")
    );
    assert_eq!(task.runtime.selected_item_ids.len(), 2);
    assert_eq!(service.task_overview().unwrap().queue.len(), 1);
    let duplicate = service
        .record_pending_external_download_batch(&requests)
        .unwrap();
    assert!(duplicate.already_recorded);
    assert_eq!(duplicate.task_id, recorded.task_id);
    let results = (0..2)
        .map(|index| insar_core::DownloadItemResult {
            task_id: recorded.task_id.clone(),
            item_id: format!("NISAR_TWO_SCENE_{index}"),
            outcome: insar_core::DownloadOutcome::Completed,
            destination: output_root.join(format!("scene-{index}.h5")),
            bytes_written: 100,
            attempt_count: 1,
            failure: None,
            finished_at: "2026-12-01T00:00:00Z".to_owned(),
        })
        .collect::<Vec<_>>();
    assert!(service
        .finalize_pending_external_download_batch(&recorded.task_id, &results, 100)
        .unwrap());
    let completed = store.load_task_record(&recorded.task_id).unwrap().unwrap();
    assert_eq!(completed.runtime.status, TaskLifecycleStatus::Completed);
}

#[test]
fn background_download_error_marks_store_row_failed_with_message() {
    let database = TempStore::new("bg-error-failed");
    let service = fixture_service(&database.0);
    let output_root = std::env::temp_dir().join("nisar-bg-error-output");
    let _ = std::fs::create_dir_all(&output_root);
    let recorded = service
        .record_pending_external_download_task(&PendingExternalDownloadTaskRequest {
            dataset: "nisar_hdf5_subset".to_owned(),
            provider_label: "NISAR_SUBSET".to_owned(),
            item_id: "NISAR_BG_ERROR".to_owned(),
            display_name: "NISAR BG Error".to_owned(),
            acquisition_datetime: None,
            bbox: Some([116.9, 31.2, 117.2, 31.5]),
            output_root: output_root.clone(),
            estimated_bytes: 158_000_000,
            frequencies: Vec::new(),
            datasets: Vec::new(),
            band: None,
            product_level: None,
            cache_key: None,
            mosaic_adjacent_frames: false,
        })
        .expect("pending task must be created");
    // A failed background download must mark the Store row Failed with the
    // persisted error message — never leave it stuck Queued.
    service
        .mark_pending_external_download_task_failed(
            &recorded.task_id,
            "NISAR_BG_ERROR",
            "NISAR_SUBSET_BACKGROUND_FAILED",
            "远端 HDF5 裁剪任务执行失败",
        )
        .expect("failure must be persisted");
    let failed = {
        let store = TaskStore::open(&database.0).unwrap();
        store
            .load_task_record(&recorded.task_id)
            .unwrap()
            .expect("task row must exist")
    };
    assert!(matches!(failed.runtime.status, TaskLifecycleStatus::Failed));
    let download = TaskStore::open(&database.0)
        .unwrap()
        .load_download_snapshot(&recorded.task_id)
        .unwrap();
    let result = download
        .results
        .iter()
        .find(|result| result.item_id == "NISAR_BG_ERROR")
        .expect("persisted failure result");
    assert_eq!(result.outcome, insar_core::DownloadOutcome::Failed);
    assert_eq!(
        result.failure.as_ref().map(|failure| failure.code.as_str()),
        Some("NISAR_SUBSET_BACKGROUND_FAILED")
    );
    assert_eq!(
        result
            .failure
            .as_ref()
            .map(|failure| failure.reason_zh.as_str()),
        Some("远端 HDF5 裁剪任务执行失败")
    );
}

#[test]
fn user_cancelled_pending_task_is_never_resurrected_to_completed() {
    let database = TempStore::new("bg-cancel");
    let service = fixture_service(&database.0);
    let output_root = std::env::temp_dir().join("nisar-bg-cancel-output");
    let _ = std::fs::create_dir_all(&output_root);
    let recorded = service
        .record_pending_external_download_task(&PendingExternalDownloadTaskRequest {
            dataset: "nisar_hdf5_subset".to_owned(),
            provider_label: "NISAR_SUBSET".to_owned(),
            item_id: "NISAR_BG_CANCEL".to_owned(),
            display_name: "NISAR BG Cancel".to_owned(),
            acquisition_datetime: None,
            bbox: Some([116.9, 31.2, 117.2, 31.5]),
            output_root: output_root.clone(),
            estimated_bytes: 158_000_000,
            frequencies: Vec::new(),
            datasets: Vec::new(),
            band: None,
            product_level: None,
            cache_key: None,
            mosaic_adjacent_frames: false,
        })
        .expect("pending task must be created");
    // Simulate the user cancelling the row in Download Center.
    {
        let current = TaskStore::open(&database.0)
            .unwrap()
            .load_task_record(&recorded.task_id)
            .unwrap()
            .unwrap();
        TaskStore::open(&database.0)
            .unwrap()
            .update_task(&StoreUpdateTaskRequest {
                task_id: recorded.task_id.clone(),
                expected_revision: current.runtime.revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::CancelTask,
                    item_ids: Vec::new(),
                },
                event_id: format!("{}:cancel", recorded.task_id),
                occurred_at: "2026-12-01T00:00:00Z".to_owned(),
            })
            .unwrap();
    }
    let saved = output_root.join("NISAR_BG_CANCEL_SUBSET.h5");
    std::fs::write(&saved, b"partial-bytes").unwrap();
    let finalized = service
        .finalize_pending_external_download_task(
            &PendingExternalDownloadTaskRequest {
                dataset: "nisar_hdf5_subset".to_owned(),
                provider_label: "NISAR_SUBSET".to_owned(),
                item_id: "NISAR_BG_CANCEL".to_owned(),
                display_name: "NISAR BG Cancel".to_owned(),
                acquisition_datetime: None,
                bbox: Some([116.9, 31.2, 117.2, 31.5]),
                output_root: output_root.clone(),
                estimated_bytes: 158_000_000,
                frequencies: Vec::new(),
                datasets: Vec::new(),
                band: None,
                product_level: None,
                cache_key: None,
                mosaic_adjacent_frames: false,
            },
            &recorded.task_id,
            std::path::Path::new(&saved),
            20_000_000,
            1_200,
        )
        .expect("finalize must succeed even for a cancelled task");
    assert!(
        finalized.is_none(),
        "a user-cancelled task must never be resurrected to Completed"
    );
    assert!(
        !saved.exists(),
        "the partial file must be removed for a cancelled task"
    );
    let store = TaskStore::open(&database.0).unwrap();
    let task = store
        .load_task_record(&recorded.task_id)
        .unwrap()
        .expect("task row must exist");
    assert!(matches!(
        task.runtime.status,
        TaskLifecycleStatus::Cancelled
    ));
}

#[test]
fn startup_recovery_marks_stale_pending_external_rows_failed() {
    let database = TempStore::new("bg-startup-recovery");
    let service = fixture_service(&database.0);
    let output_root = std::env::temp_dir().join("nisar-bg-recovery-output");
    let _ = std::fs::create_dir_all(&output_root);
    // Two orphaned Queued rows (their background jobs died with a crash).
    for index in 0..2 {
        service
            .record_pending_external_download_task(&PendingExternalDownloadTaskRequest {
                dataset: "nisar_hdf5_subset".to_owned(),
                provider_label: "NISAR_SUBSET".to_owned(),
                item_id: format!("NISAR_BG_STALE_{index}"),
                display_name: format!("NISAR BG Stale {index}"),
                acquisition_datetime: None,
                bbox: Some([116.9, 31.2, 117.2, 31.5]),
                output_root: output_root.clone(),
                estimated_bytes: 158_000_000,
                frequencies: Vec::new(),
                datasets: Vec::new(),
                band: None,
                product_level: None,
                cache_key: None,
                mosaic_adjacent_frames: false,
            })
            .expect("stale pending task must be created");
    }
    // A fresh service startup (as after a crash/restart) must reconcile the
    // orphaned rows to Failed instead of leaving them Queued forever.
    let recovered_service =
        ApplicationService::new(ApplicationServiceConfig::business_store(database.0.clone()));
    recovered_service
        .reconcile_stale_pending_external_download_tasks()
        .expect("startup recovery must reconcile stale rows");
    for task in recovered_service.task_overview().unwrap().queue {
        assert!(!matches!(
            task.status,
            TaskLifecycleStatus::Queued | TaskLifecycleStatus::Running
        ));
        if task
            .dataset_id
            .as_deref()
            .map(|d| d.contains("nisar_hdf5_subset"))
            .unwrap_or(false)
        {
            assert!(matches!(task.status, TaskLifecycleStatus::Failed));
            assert!(task
                .failure_codes
                .iter()
                .any(|code| { code.code.contains("NISAR_SUBSET_BACKGROUND_INTERRUPTED") }));
        }
    }
}

#[test]
fn bhoonidhi_sband_batch_accepts_explicit_frequency_a_and_rejects_frequency_b() {
    let database = TempStore::new("sband-freq-a-only");
    let item_ids = freeze_sband_source(&database.0);
    let service = sband_fixture_service(&database.0);
    let requested_geometry = rectangle(75.0, 5.5, 76.0, 6.5);

    let prepared = service
        .prepare_nisar_subset_batch_v2(&NisarPrepareSubsetBatchV2Request {
            source_batch_id: SBAND_BATCH_ID.to_owned(),
            source_item_ids: vec![item_ids[0].clone()],
            expected_workbench_revision: 0,
            subset_draft_geometry: requested_geometry.clone(),
            selected_frequency: "A".to_owned(),
            selected_frequencies: vec!["A".to_owned()],
            selected_polarizations: vec!["RH".to_owned()],
            concat_adjacent_rslc_frames: false,
        })
        .expect("ISRO Bhoonidhi S-band RSLC prepares cleanly when selected_frequencies is [\"A\"]");
    assert_eq!(prepared.intents.len(), 1);
    let intent = prepared.intents[0].intent.clone();

    service
        .confirm_nisar_subset_batch_task_v2(&NisarConfirmSubsetBatchTaskV2Request {
            source_batch_id: SBAND_BATCH_ID.to_owned(),
            expected_workbench_revision: prepared.workbench_revision,
            items: vec![NisarConfirmSubsetBatchItemV2 {
                source_item_id: item_ids[0].clone(),
                prepared_intent: intent,
            }],
            task_id: "sband-explicit-a-task".to_owned(),
            output_root: std::env::temp_dir().join("sband-explicit-a-output"),
            layout: DownloadLayout::Direct,
            concurrency: 1,
            created_at: "2026-09-21T10:00:01Z".to_owned(),
            concat_adjacent_rslc_frames: false,
        })
        .expect("ISRO Bhoonidhi S-band RSLC confirms after explicit frequencyA prepare");

    let rejected = service
        .prepare_nisar_subset_batch_v2(&NisarPrepareSubsetBatchV2Request {
            source_batch_id: SBAND_BATCH_ID.to_owned(),
            source_item_ids: vec![item_ids[0].clone()],
            expected_workbench_revision: 0,
            subset_draft_geometry: requested_geometry,
            selected_frequency: "A".to_owned(),
            selected_frequencies: vec!["A".to_owned(), "B".to_owned()],
            selected_polarizations: vec!["RH".to_owned()],
            concat_adjacent_rslc_frames: false,
        })
        .expect_err("ISRO Bhoonidhi S-band must reject frequencyB in selected_frequencies");
    assert!(
        matches!(
            rejected,
            insar_application_service::ApplicationServiceError::NisarSubsetV2UnsupportedFrequency
        ),
        "expected NisarSubsetV2UnsupportedFrequency, got {rejected:?}"
    );
}

#[test]
fn deleting_cancelled_or_failed_v2_task_reclaims_recovery_workspace_safely() {
    let database = TempStore::new("v2-delete-reclaim");
    freeze_source(&database.0);
    let service = fixture_service(&database.0);

    let output_root = std::env::temp_dir().join(format!(
        "insar-v2-delete-reclaim-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&output_root).unwrap();
    let completed_h5 = output_root.join("completed_scene_SUBSET.h5");
    fs::write(&completed_h5, b"FINALIZED_H5_PROTECTED").unwrap();

    let prepared = service
        .prepare_nisar_subset_batch_v2(&NisarPrepareSubsetBatchV2Request {
            source_batch_id: BATCH_ID.to_owned(),
            source_item_ids: vec![ITEM_1.to_owned(), ITEM_2.to_owned()],
            expected_workbench_revision: 0,
            subset_draft_geometry: rectangle(-1.0, -1.0, 25.0, 25.0),
            selected_frequency: "A".to_owned(),
            selected_frequencies: vec!["A".to_owned()],
            selected_polarizations: vec!["HH".to_owned()],
            concat_adjacent_rslc_frames: false,
        })
        .expect("prepare two-item V2 batch");
    let task_id = "v2-delete-reclaim-task";
    service
        .confirm_nisar_subset_batch_task_v2(&NisarConfirmSubsetBatchTaskV2Request {
            source_batch_id: BATCH_ID.to_owned(),
            expected_workbench_revision: prepared.workbench_revision,
            items: prepared
                .intents
                .iter()
                .map(|entry| NisarConfirmSubsetBatchItemV2 {
                    source_item_id: entry.source_item_id.clone(),
                    prepared_intent: entry.intent.clone(),
                })
                .collect(),
            task_id: task_id.to_owned(),
            output_root: output_root.clone(),
            layout: DownloadLayout::Direct,
            concurrency: 1,
            created_at: "2026-09-21T10:00:01Z".to_owned(),
            concat_adjacent_rslc_frames: false,
        })
        .expect("confirm V2 batch");

    let ws_item1 =
        insar_download::nisar_subset_v2_recovery_workspace_root_for(&output_root, task_id, ITEM_1);
    let ws_item2 =
        insar_download::nisar_subset_v2_recovery_workspace_root_for(&output_root, task_id, ITEM_2);
    for ws in [&ws_item1, &ws_item2] {
        fs::create_dir_all(ws).unwrap();
        fs::write(ws.join("ranges.part"), b"sparse-part-data").unwrap();
        fs::write(ws.join("science-checkpoint-v2.json"), b"{}").unwrap();
    }

    // Active/paused task deletion must be rejected and preserve workspaces.
    let task = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record(task_id)
        .unwrap()
        .unwrap();
    assert!(service.task_delete_history(task_id.to_owned()).is_err());
    assert!(ws_item1.join("ranges.part").is_file());

    // Fail item 1 and cancel item 2 -> task becomes terminal Failed, keeping workspaces until delete.
    {
        let mut store = TaskStore::open(&database.0).unwrap();
        let rev = store
            .load_task_record(task_id)
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        store
            .update_task(&StoreUpdateTaskRequest {
                task_id: task_id.to_owned(),
                expected_revision: rev,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::MarkFailed,
                    item_ids: vec![ITEM_1.to_owned()],
                },
                event_id: "fail-item-1".to_owned(),
                occurred_at: "2026-09-21T10:00:02Z".to_owned(),
            })
            .unwrap();
        let rev2 = store
            .load_task_record(task_id)
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        store
            .update_task(&StoreUpdateTaskRequest {
                task_id: task_id.to_owned(),
                expected_revision: rev2,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::CancelItems,
                    item_ids: vec![ITEM_2.to_owned()],
                },
                event_id: "cancel-item-2".to_owned(),
                occurred_at: "2026-09-21T10:00:03Z".to_owned(),
            })
            .unwrap();
    }
    let _ = task;
    assert!(ws_item1.join("ranges.part").is_file());
    assert!(ws_item2.join("ranges.part").is_file());

    // While a workspace lock is held, cleanup_if_unlocked must fail closed and preserve it.
    let held_lock_file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(ws_item1.join("range-workspace-v1.lock"))
        .unwrap();
    held_lock_file.try_lock().unwrap();
    assert!(matches!(
        insar_download::Hdf5RangeWorkspaceV1::cleanup_if_unlocked(&ws_item1),
        Err(insar_download::Hdf5RangeTransferError::WorkspaceBusy)
    ));
    assert!(ws_item1.join("ranges.part").is_file());
    drop(held_lock_file);

    // Explicit task deletion reclaims both temporary V2 workspaces without touching completed .h5.
    service
        .task_delete_history(task_id.to_owned())
        .expect("deleting terminal V2 task must succeed");
    assert!(!ws_item1.exists());
    assert!(!ws_item2.exists());
    assert!(!output_root.join(".nisar-subset-v2-recovery").exists());
    assert_eq!(fs::read(&completed_h5).unwrap(), b"FINALIZED_H5_PROTECTED");

    service.shutdown().unwrap();
    let _ = fs::remove_dir_all(&output_root);
}

#[test]
fn cancelling_idle_paused_v2_task_reclaims_recovery_workspace_preserving_sibling_and_completed() {
    let database = TempStore::new("v2-idle-cancel-reclaim");
    freeze_source(&database.0);
    let service = fixture_service(&database.0);

    let output_root = std::env::temp_dir().join(format!(
        "insar-v2-idle-cancel-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&output_root).unwrap();
    let completed_h5 = output_root.join("completed_scene_SUBSET.h5");
    fs::write(&completed_h5, b"FINALIZED_H5_PROTECTED").unwrap();

    let prepared = service
        .prepare_nisar_subset_batch_v2(&NisarPrepareSubsetBatchV2Request {
            source_batch_id: BATCH_ID.to_owned(),
            source_item_ids: vec![ITEM_1.to_owned(), ITEM_2.to_owned()],
            expected_workbench_revision: 0,
            subset_draft_geometry: rectangle(-1.0, -1.0, 25.0, 25.0),
            selected_frequency: "A".to_owned(),
            selected_frequencies: vec!["A".to_owned()],
            selected_polarizations: vec!["HH".to_owned()],
            concat_adjacent_rslc_frames: false,
        })
        .expect("prepare two-item V2 batch");
    let task_id = "v2-idle-cancel-task";
    let created = service
        .confirm_nisar_subset_batch_task_v2(&NisarConfirmSubsetBatchTaskV2Request {
            source_batch_id: BATCH_ID.to_owned(),
            expected_workbench_revision: prepared.workbench_revision,
            items: prepared
                .intents
                .iter()
                .map(|entry| NisarConfirmSubsetBatchItemV2 {
                    source_item_id: entry.source_item_id.clone(),
                    prepared_intent: entry.intent.clone(),
                })
                .collect(),
            task_id: task_id.to_owned(),
            output_root: output_root.clone(),
            layout: DownloadLayout::Direct,
            concurrency: 1,
            created_at: "2026-09-21T10:00:01Z".to_owned(),
            concat_adjacent_rslc_frames: false,
        })
        .expect("confirm V2 batch");

    let ws_item1 =
        insar_download::nisar_subset_v2_recovery_workspace_root_for(&output_root, task_id, ITEM_1);
    let ws_item2 =
        insar_download::nisar_subset_v2_recovery_workspace_root_for(&output_root, task_id, ITEM_2);
    for ws in [&ws_item1, &ws_item2] {
        fs::create_dir_all(ws).unwrap();
        fs::write(ws.join("ranges.part"), b"sparse-part-data").unwrap();
        fs::write(ws.join("science-checkpoint-v2.json"), b"{}").unwrap();
    }

    let _ = created;
    let initial_rev = TaskStore::open(&database.0)
        .unwrap()
        .load_task_record(task_id)
        .unwrap()
        .unwrap()
        .runtime
        .revision;

    // Cancel idle paused ITEM_1: must reclaim ws_item1 while keeping paused ws_item2 & completed .h5.
    let after_item_cancel = service
        .task_item_action(
            task_id.to_owned(),
            Some(initial_rev),
            ITEM_1.to_owned(),
            insar_application_service::UnifiedTaskItemAction::Cancel,
        )
        .expect("cancel idle paused item");
    assert!(
        !ws_item1.exists(),
        "cancelled idle item workspace must be reclaimed"
    );
    assert!(
        ws_item2.join("ranges.part").is_file(),
        "sibling paused item workspace must remain intact"
    );
    assert_eq!(fs::read(&completed_h5).unwrap(), b"FINALIZED_H5_PROTECTED");

    // Cancel whole idle paused task: must reclaim remaining ws_item2 & remove empty parent.
    service
        .task_action(
            task_id.to_owned(),
            after_item_cancel.revision,
            insar_application_service::UnifiedTaskAction::Cancel,
        )
        .expect("cancel remaining idle paused task");
    assert!(
        !ws_item2.exists(),
        "cancelled idle task workspace must be reclaimed"
    );
    assert!(!output_root.join(".nisar-subset-v2-recovery").exists());
    assert_eq!(fs::read(&completed_h5).unwrap(), b"FINALIZED_H5_PROTECTED");

    service.shutdown().unwrap();
    let _ = fs::remove_dir_all(&output_root);
}

#[test]
fn deleting_v2_task_skips_locked_workspace_and_cleans_idle_workspace() {
    let database = TempStore::new("v2-delete-skip-locked");
    freeze_source(&database.0);
    let service = fixture_service(&database.0);

    let output_root = std::env::temp_dir().join(format!(
        "insar-v2-delete-locked-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&output_root).unwrap();
    let completed_h5 = output_root.join("completed_scene_SUBSET.h5");
    fs::write(&completed_h5, b"FINALIZED_H5_PROTECTED").unwrap();

    let prepared = service
        .prepare_nisar_subset_batch_v2(&NisarPrepareSubsetBatchV2Request {
            source_batch_id: BATCH_ID.to_owned(),
            source_item_ids: vec![ITEM_1.to_owned(), ITEM_2.to_owned()],
            expected_workbench_revision: 0,
            subset_draft_geometry: rectangle(-1.0, -1.0, 25.0, 25.0),
            selected_frequency: "A".to_owned(),
            selected_frequencies: vec!["A".to_owned()],
            selected_polarizations: vec!["HH".to_owned()],
            concat_adjacent_rslc_frames: false,
        })
        .expect("prepare two-item V2 batch");
    let task_id = "v2-delete-locked-task";
    let created = service
        .confirm_nisar_subset_batch_task_v2(&NisarConfirmSubsetBatchTaskV2Request {
            source_batch_id: BATCH_ID.to_owned(),
            expected_workbench_revision: prepared.workbench_revision,
            items: prepared
                .intents
                .iter()
                .map(|entry| NisarConfirmSubsetBatchItemV2 {
                    source_item_id: entry.source_item_id.clone(),
                    prepared_intent: entry.intent.clone(),
                })
                .collect(),
            task_id: task_id.to_owned(),
            output_root: output_root.clone(),
            layout: DownloadLayout::Direct,
            concurrency: 1,
            created_at: "2026-09-21T10:00:01Z".to_owned(),
            concat_adjacent_rslc_frames: false,
        })
        .expect("confirm V2 batch");

    let _ = created;
    {
        let mut store = TaskStore::open(&database.0).unwrap();
        let rev = store
            .load_task_record(task_id)
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        store
            .update_task(&StoreUpdateTaskRequest {
                task_id: task_id.to_owned(),
                expected_revision: rev,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::CancelTask,
                    item_ids: Vec::new(),
                },
                event_id: "cancel-task-before-delete".to_owned(),
                occurred_at: "2026-09-21T10:00:02Z".to_owned(),
            })
            .unwrap();
    }

    let ws_item1 =
        insar_download::nisar_subset_v2_recovery_workspace_root_for(&output_root, task_id, ITEM_1);
    let ws_item2 =
        insar_download::nisar_subset_v2_recovery_workspace_root_for(&output_root, task_id, ITEM_2);
    for ws in [&ws_item1, &ws_item2] {
        fs::create_dir_all(ws).unwrap();
        fs::write(ws.join("ranges.part"), b"sparse-part-data").unwrap();
    }

    // Hold lock on ws_item1 (simulating active worker / archived recovery reader).
    let lock_file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(ws_item1.join("range-workspace-v1.lock"))
        .unwrap();
    lock_file.try_lock().unwrap();

    service
        .task_delete_history(task_id.to_owned())
        .expect("deleting terminal task skips active locked workspace");
    assert!(
        ws_item1.join("ranges.part").is_file(),
        "locked workspace must never be deleted during task history deletion"
    );
    assert!(
        !ws_item2.exists(),
        "unlocked idle workspace must be reclaimed during task history deletion"
    );
    assert_eq!(fs::read(&completed_h5).unwrap(), b"FINALIZED_H5_PROTECTED");

    drop(lock_file);
    service.shutdown().unwrap();
    let _ = fs::remove_dir_all(&output_root);
}

#[test]
fn cancelling_queued_and_deleting_failed_external_nisar_subset_cleans_cache() {
    let database = TempStore::new("ext-nisar-cache-cleanup");
    let service = fixture_service(&database.0);
    let output_root = std::env::temp_dir().join(format!(
        "insar-ext-cache-cleanup-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&output_root).unwrap();

    let cache_key_a = "0123456789abcdef0123456789abcdef";
    let cache_dir_a = output_root.join(".eostage-nisar-cache").join(cache_key_a);
    fs::create_dir_all(&cache_dir_a).unwrap();
    fs::write(cache_dir_a.join("ranges.sparse"), b"cached-a").unwrap();
    fs::write(cache_dir_a.join("meta.json"), b"{}").unwrap();

    let rec_a = service
        .record_pending_external_download_task(&PendingExternalDownloadTaskRequest {
            dataset: "nisar_hdf5_subset".to_owned(),
            provider_label: "NISAR_SUBSET".to_owned(),
            item_id: "NISAR_EXT_CANCEL_CACHE".to_owned(),
            display_name: "NISAR Ext Cancel".to_owned(),
            acquisition_datetime: None,
            bbox: Some([116.9, 31.2, 117.2, 31.5]),
            output_root: output_root.clone(),
            estimated_bytes: 1000,
            frequencies: vec!["A".to_owned()],
            datasets: vec!["HH".to_owned()],
            band: Some("L".to_owned()),
            product_level: Some("GSLC".to_owned()),
            cache_key: Some(cache_key_a.to_owned()),
            mosaic_adjacent_frames: false,
        })
        .unwrap();

    // Cancelling a queued nisar_hdf5_subset task must clean its cache directory.
    service
        .task_action(
            rec_a.task_id,
            rec_a.revision,
            insar_application_service::UnifiedTaskAction::Cancel,
        )
        .unwrap();
    assert!(!cache_dir_a.exists());

    // Deleting a failed nisar_hdf5_subset task must also clean its cache directory.
    let cache_key_b = "fedcba9876543210fedcba9876543210";
    let cache_dir_b = output_root.join(".eostage-nisar-cache").join(cache_key_b);
    fs::create_dir_all(&cache_dir_b).unwrap();
    fs::write(cache_dir_b.join("ranges.sparse"), b"cached-b").unwrap();
    fs::write(cache_dir_b.join("meta.json"), b"{}").unwrap();

    let rec_b = service
        .record_pending_external_download_task(&PendingExternalDownloadTaskRequest {
            dataset: "nisar_hdf5_subset".to_owned(),
            provider_label: "NISAR_SUBSET".to_owned(),
            item_id: "NISAR_EXT_DELETE_CACHE".to_owned(),
            display_name: "NISAR Ext Delete".to_owned(),
            acquisition_datetime: None,
            bbox: Some([117.3, 31.2, 117.6, 31.5]),
            output_root: output_root.clone(),
            estimated_bytes: 1000,
            frequencies: vec!["A".to_owned()],
            datasets: vec!["HH".to_owned()],
            band: Some("L".to_owned()),
            product_level: Some("GSLC".to_owned()),
            cache_key: Some(cache_key_b.to_owned()),
            mosaic_adjacent_frames: false,
        })
        .unwrap();
    service
        .mark_pending_external_download_task_failed(
            &rec_b.task_id,
            "NISAR_EXT_DELETE_CACHE",
            "NISAR_SUBSET_BACKGROUND_FAILED",
            "network drop",
        )
        .unwrap();
    // Failed task must preserve cache before deletion for retry.
    assert!(cache_dir_b.exists());
    service.task_delete_history(rec_b.task_id).unwrap();
    assert!(!cache_dir_b.exists());
    assert!(!output_root.join(".eostage-nisar-cache").exists());

    service.shutdown().unwrap();
    let _ = fs::remove_dir_all(&output_root);
}

#[test]
fn v2_batch_prepare_and_confirm_bind_rslc_concat_mode_into_intent_identity() {
    let dir = std::env::temp_dir().join(format!(
        "eostage_v2_batch_concat_identity_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let db = dir.join("store.sqlite");
    freeze_source(&db);
    let service = fixture_service(&db);
    let items = source_items();
    let source_ids = vec![items[0].item_id.clone(), items[1].item_id.clone()];
    let geometry = rectangle(2.0, 2.0, 28.0, 28.0);

    let mut req_off = prepare_request(source_ids.clone(), geometry.clone());
    req_off.concat_adjacent_rslc_frames = false;
    let prepared_off = service.prepare_nisar_subset_batch_v2(&req_off).unwrap();

    let mut req_on = prepare_request(source_ids, geometry);
    req_on.concat_adjacent_rslc_frames = true;
    let prepared_on = service.prepare_nisar_subset_batch_v2(&req_on).unwrap();

    assert_eq!(prepared_off.intents.len(), prepared_on.intents.len());
    for (off_it, on_it) in prepared_off.intents.iter().zip(prepared_on.intents.iter()) {
        assert!(!off_it.intent.concat_adjacent_rslc_frames);
        assert!(on_it.intent.concat_adjacent_rslc_frames);
        assert_ne!(
            off_it.intent.canonical_intent_sha256, on_it.intent.canonical_intent_sha256,
            "toggling concat_adjacent_rslc_frames MUST change V2 prepared intent digest"
        );
    }

    // Confirming a concat=false prepared intent with concat=true MUST fail closed.
    let err = service
        .confirm_nisar_subset_batch_task_v2(&NisarConfirmSubsetBatchTaskV2Request {
            source_batch_id: BATCH_ID.to_owned(),
            expected_workbench_revision: prepared_off.workbench_revision,
            items: prepared_off
                .intents
                .into_iter()
                .map(|entry| NisarConfirmSubsetBatchItemV2 {
                    source_item_id: entry.source_item_id,
                    prepared_intent: entry.intent,
                })
                .collect(),
            task_id: "task-concat-mismatch".to_owned(),
            output_root: dir.join("out"),
            layout: DownloadLayout::Direct,
            concurrency: 2,
            created_at: "2026-12-18T00:00:00Z".to_owned(),
            concat_adjacent_rslc_frames: true,
        })
        .expect_err("confirming with mismatched concat mode must fail closed");
    assert_eq!(
        err.code(),
        "NISAR_SUBSET_V2_PREPARED_INTENT_IDENTITY_MISMATCH"
    );

    let _ = service.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn start_newly_confirmed_task_is_idempotent_when_queued_or_running_and_fails_closed_otherwise() {
    let database = TempStore::new("start-idempotent-and-fail-closed");
    freeze_source(&database.0);
    let output_root = std::env::temp_dir().join(format!(
        "insar-nisar-start-idempotent-{}",
        std::process::id()
    ));

    // Case 1: task already moved to Queued before start_newly_confirmed_task runs.
    let service = fixture_service(&database.0);
    let prepared_queued = service
        .prepare_nisar_subset_batch_v2(&prepare_request(
            vec![ITEM_1.to_owned(), ITEM_2.to_owned()],
            rectangle(-1.0, -1.0, 25.0, 25.0),
        ))
        .unwrap();
    let queued_task_id = "nisar-v2-already-queued".to_owned();
    let queued_req = NisarConfirmSubsetBatchTaskV2Request {
        source_batch_id: BATCH_ID.to_owned(),
        expected_workbench_revision: prepared_queued.workbench_revision,
        items: prepared_queued
            .intents
            .into_iter()
            .map(|value| NisarConfirmSubsetBatchItemV2 {
                source_item_id: value.source_item_id,
                prepared_intent: value.intent,
            })
            .collect(),
        task_id: queued_task_id.clone(),
        output_root: output_root.clone(),
        layout: DownloadLayout::Direct,
        concurrency: 2,
        created_at: "2026-09-05T00:00:00Z".to_owned(),
        concat_adjacent_rslc_frames: false,
    };
    service
        .confirm_nisar_subset_batch_task_v2(&queued_req)
        .unwrap();
    {
        let mut store = TaskStore::open(&database.0).unwrap();
        let stored = store.load_task_record(&queued_task_id).unwrap().unwrap();
        let resumed = store
            .update_task(&StoreUpdateTaskRequest {
                task_id: queued_task_id.clone(),
                expected_revision: stored.runtime.revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::ResumeTask,
                    item_ids: Vec::new(),
                },
                event_id: "pre-queue-task".to_owned(),
                occurred_at: "2026-09-05T00:00:01Z".to_owned(),
            })
            .unwrap();
        store
            .update_task(&StoreUpdateTaskRequest {
                task_id: queued_task_id.clone(),
                expected_revision: resumed.runtime.revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::ResumeItems,
                    item_ids: resumed.runtime.paused_item_ids.clone(),
                },
                event_id: "pre-queue-items".to_owned(),
                occurred_at: "2026-09-05T00:00:02Z".to_owned(),
            })
            .unwrap();
    }
    let queued_snapshot = service
        .start_newly_confirmed_task(&queued_task_id)
        .expect("start_newly_confirmed_task must succeed idempotently when already Queued");
    let queued_summary = queued_snapshot
        .core
        .tasks
        .iter()
        .find(|task| task.task_id == queued_task_id)
        .unwrap();
    assert!(matches!(
        queued_summary.status,
        TaskLifecycleStatus::Queued | TaskLifecycleStatus::Running | TaskLifecycleStatus::Completed
    ));
    assert_eq!(queued_summary.selected_count, 2);

    // Negative cases: missing task, cancelled task, deleted/tombstoned task, and conflict replay.
    let missing_err = service
        .start_newly_confirmed_task("missing-nisar-task")
        .unwrap_err();
    assert_eq!(missing_err.code(), "V3_APPLICATION_INVALID_REQUEST");

    let prepared_cancel = service
        .prepare_nisar_subset_batch_v2(&prepare_request(
            vec![ITEM_1.to_owned()],
            rectangle(-1.0, -1.0, 12.0, 12.0),
        ))
        .unwrap();
    let cancelled_task_id = "nisar-v2-cancelled".to_owned();
    let cancel_req = NisarConfirmSubsetBatchTaskV2Request {
        source_batch_id: BATCH_ID.to_owned(),
        expected_workbench_revision: prepared_cancel.workbench_revision,
        items: prepared_cancel
            .intents
            .into_iter()
            .map(|value| NisarConfirmSubsetBatchItemV2 {
                source_item_id: value.source_item_id,
                prepared_intent: value.intent,
            })
            .collect(),
        task_id: cancelled_task_id.clone(),
        output_root: output_root.clone(),
        layout: DownloadLayout::Direct,
        concurrency: 1,
        created_at: "2026-09-05T00:00:30Z".to_owned(),
        concat_adjacent_rslc_frames: false,
    };
    service
        .confirm_nisar_subset_batch_task_v2(&cancel_req)
        .unwrap();
    service
        .update_download_task(&StoreUpdateTaskRequest {
            task_id: cancelled_task_id.clone(),
            expected_revision: 0,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::CancelTask,
                item_ids: Vec::new(),
            },
            event_id: "cancel-before-start".to_owned(),
            occurred_at: "2026-09-05T00:00:31Z".to_owned(),
        })
        .unwrap();
    let cancelled_err = service
        .start_newly_confirmed_task(&cancelled_task_id)
        .unwrap_err();
    assert_eq!(cancelled_err.code(), "V3_APPLICATION_INVALID_REQUEST");

    let conflict_cancelled_replay = service
        .confirm_nisar_subset_batch_task_v2(&cancel_req)
        .unwrap_err();
    assert_eq!(
        conflict_cancelled_replay.code(),
        "NISAR_SUBSET_V2_TASK_CONFLICT"
    );

    service
        .task_delete_history(cancelled_task_id.clone())
        .unwrap();
    let deleted_err = service
        .start_newly_confirmed_task(&cancelled_task_id)
        .unwrap_err();
    assert_eq!(deleted_err.code(), "V3_APPLICATION_INVALID_REQUEST");

    // Non-NISAR-subset paused task must fail closed.
    let non_subset_record = service
        .record_pending_external_download_task(&PendingExternalDownloadTaskRequest {
            dataset: "nisar_hdf5_subset".to_owned(),
            provider_label: "NISAR_SUBSET".to_owned(),
            item_id: "NON_V2_SUBSET_TASK".to_owned(),
            display_name: "Non V2 Subset Task".to_owned(),
            acquisition_datetime: None,
            bbox: Some([117.0, 31.0, 117.5, 31.5]),
            output_root: output_root.clone(),
            estimated_bytes: 1000,
            frequencies: vec!["A".to_owned()],
            datasets: vec!["HH".to_owned()],
            band: Some("L".to_owned()),
            product_level: Some("GSLC".to_owned()),
            cache_key: None,
            mosaic_adjacent_frames: false,
        })
        .unwrap();
    service
        .task_action(
            non_subset_record.task_id.clone(),
            non_subset_record.revision,
            insar_application_service::UnifiedTaskAction::Pause,
        )
        .unwrap();
    let non_subset_err = service
        .start_newly_confirmed_task(&non_subset_record.task_id)
        .unwrap_err();
    assert_eq!(non_subset_err.code(), "V3_APPLICATION_INVALID_REQUEST");

    service.shutdown().unwrap();

    // Case 2: active ClaimingWorker has already transitioned the task to Running.
    struct WorkerReleaseGuard(Arc<(Mutex<bool>, Condvar)>);
    impl Drop for WorkerReleaseGuard {
        fn drop(&mut self) {
            let (lock, cvar) = &*self.0;
            if let Ok(mut released) = lock.lock() {
                *released = true;
                cvar.notify_all();
            }
        }
    }
    let running_db = TempStore::new("start-idempotent-running");
    freeze_source(&running_db.0);
    let (tx, rx) = mpsc::channel();
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let _release_guard = WorkerReleaseGuard(Arc::clone(&release));
    let worker = Arc::new(ClaimingWorker {
        claims: tx,
        release: Arc::clone(&release),
    });
    let running_service = fixture_service_with_worker(&running_db.0, worker);
    let prepared_running = running_service
        .prepare_nisar_subset_batch_v2(&prepare_request(
            vec![ITEM_1.to_owned()],
            rectangle(-1.0, -1.0, 12.0, 12.0),
        ))
        .unwrap();
    let running_task_id = "nisar-v2-already-running".to_owned();
    let running_req = NisarConfirmSubsetBatchTaskV2Request {
        source_batch_id: BATCH_ID.to_owned(),
        expected_workbench_revision: prepared_running.workbench_revision,
        items: prepared_running
            .intents
            .into_iter()
            .map(|value| NisarConfirmSubsetBatchItemV2 {
                source_item_id: value.source_item_id,
                prepared_intent: value.intent,
            })
            .collect(),
        task_id: running_task_id.clone(),
        output_root: output_root.clone(),
        layout: DownloadLayout::Direct,
        concurrency: 1,
        created_at: "2026-09-05T00:01:00Z".to_owned(),
        concat_adjacent_rslc_frames: false,
    };
    running_service
        .confirm_nisar_subset_batch_task_v2(&running_req)
        .unwrap();
    running_service
        .start_newly_confirmed_task(&running_task_id)
        .unwrap();
    let claimed_item = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(claimed_item, ITEM_1);

    // Both confirm replay and start replay must succeed idempotently while Running.
    let replayed_confirm = running_service
        .confirm_nisar_subset_batch_task_v2(&running_req)
        .expect("identical confirm replay while Running must succeed");
    assert_eq!(
        replayed_confirm
            .core
            .tasks
            .iter()
            .find(|task| task.task_id == running_task_id)
            .unwrap()
            .status,
        TaskLifecycleStatus::Running
    );
    let replayed_start = running_service
        .start_newly_confirmed_task(&running_task_id)
        .expect("start_newly_confirmed_task while Running must succeed idempotently");
    let running_tasks_count = replayed_start
        .core
        .tasks
        .iter()
        .filter(|task| task.task_id == running_task_id)
        .count();
    assert_eq!(running_tasks_count, 1);

    // Differing replay with the same task_id must still fail closed with CONFLICT.
    let mut conflicting_req = running_req.clone();
    conflicting_req.created_at = "2026-09-05T00:02:00Z".to_owned();
    let conflict_err = running_service
        .confirm_nisar_subset_batch_task_v2(&conflicting_req)
        .unwrap_err();
    assert_eq!(conflict_err.code(), "NISAR_SUBSET_V2_TASK_CONFLICT");

    {
        let (lock, cvar) = &*release;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let status = running_service
            .core_restore(true)
            .unwrap()
            .core
            .tasks
            .into_iter()
            .find(|task| task.task_id == running_task_id)
            .unwrap()
            .status;
        if status == TaskLifecycleStatus::Completed {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for ClaimingWorker completion"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    let completed_err = running_service
        .start_newly_confirmed_task(&running_task_id)
        .unwrap_err();
    assert_eq!(completed_err.code(), "V3_APPLICATION_INVALID_REQUEST");

    running_service.shutdown().unwrap();
    let _ = fs::remove_dir_all(&output_root);
}

#[test]
fn confirm_batch_replay_succeeds_after_execution_plan_attached_and_rejects_identity_mismatch() {
    fn replay_fixture_graph() -> NisarSubsetSourceDependencyGraphV2 {
        use NisarSubsetDependencyRelationV2 as Relation;
        use NisarSubsetSourceDependencyNodeKindV2 as Kind;

        let make_node = |kind: Kind, path: &str| NisarSubsetSourceDependencyNodeV2 {
            source_path: path.to_owned(),
            kind,
            attribute_name: (kind == Kind::Attribute).then(|| "Conventions".to_owned()),
        };
        let make_edge =
            |dep: &str, target: &str, relation: Relation| NisarSubsetSourceDependencyEdgeV2 {
                dependent_path: dep.to_owned(),
                dependency_path: target.to_owned(),
                relation,
            };

        let identification = "/science/LSAR/identification/granuleId";
        let provenance = "/science/LSAR/identification/productVersion";
        let attribute = "/";
        let other = "/science/LSAR/RSLC/metadata/orbit";
        let mut nodes = vec![
            make_node(Kind::IdentificationMetadata, identification),
            make_node(Kind::ProvenanceMetadata, provenance),
            make_node(Kind::Attribute, attribute),
            make_node(Kind::OtherScientificDependency, other),
        ];
        let mut edges = Vec::new();
        for (frequency, polarizations) in [("A", &["HH", "HV"][..]), ("B", &["HH"][..])] {
            let coordinate = format!(
                "/science/LSAR/RSLC/metadata/geolocationGrid/frequency{frequency}/coordinateX"
            );
            let dimension =
                format!("/science/LSAR/RSLC/swaths/frequency{frequency}/zeroDopplerTime");
            let mask =
                format!("/science/LSAR/RSLC/swaths/frequency{frequency}/inputDataExceptionMask");
            nodes.extend([
                make_node(Kind::CoordinateDataset, &coordinate),
                make_node(Kind::DimensionScale, &dimension),
                make_node(Kind::ValidityMask, &mask),
            ]);
            for polarization in polarizations {
                let science =
                    format!("/science/LSAR/RSLC/swaths/frequency{frequency}/{polarization}");
                nodes.push(make_node(Kind::ScienceDataset, &science));
                edges.extend([
                    make_edge(&science, &coordinate, Relation::Coordinate),
                    make_edge(&science, &dimension, Relation::DimensionScale),
                    make_edge(&science, &mask, Relation::ValidityMask),
                    make_edge(&science, identification, Relation::RequiredMetadata),
                    make_edge(&science, provenance, Relation::Provenance),
                    make_edge(&science, attribute, Relation::RequiredAttribute),
                    make_edge(&science, other, Relation::OtherScientificDependency),
                ]);
            }
        }
        NisarSubsetSourceDependencyGraphV2 {
            graph_contract: NISAR_SUBSET_SOURCE_DEPENDENCY_GRAPH_V2_CONTRACT.to_owned(),
            schema_version: NISAR_SUBSET_SOURCE_DEPENDENCY_GRAPH_V2_SCHEMA_VERSION,
            evidence_authority: NisarSubsetDependencyEvidenceAuthorityV2::ReviewedSourceEvidenceV1,
            evidence_sha256: "c".repeat(64),
            nodes,
            edges,
        }
    }

    struct WorkerReleaseGuard(Arc<(Mutex<bool>, Condvar)>);
    impl Drop for WorkerReleaseGuard {
        fn drop(&mut self) {
            let (lock, cvar) = &*self.0;
            if let Ok(mut released) = lock.lock() {
                *released = true;
                cvar.notify_all();
            }
        }
    }

    let database = TempStore::new("replay-after-plan-attach");
    freeze_source(&database.0);
    let output_root = std::env::temp_dir().join(format!(
        "insar-nisar-replay-plan-attach-{}",
        std::process::id()
    ));
    let (tx, rx) = mpsc::channel();
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let worker = Arc::new(ClaimingWorker {
        claims: tx,
        release: Arc::clone(&release),
    });
    let service = fixture_service_with_worker(&database.0, worker);
    // Declare guard AFTER service so Rust drops it BEFORE service::Drop joins the worker thread.
    let _release_guard = WorkerReleaseGuard(Arc::clone(&release));

    let prepared = service
        .prepare_nisar_subset_batch_v2(&prepare_request(
            vec![ITEM_1.to_owned()],
            rectangle(1.0, 1.0, 5.0, 5.0),
        ))
        .unwrap();
    let intent = prepared.intents[0].intent.clone();
    let task_id = "nisar-v2-plan-attached-replay".to_owned();
    let req = NisarConfirmSubsetBatchTaskV2Request {
        source_batch_id: BATCH_ID.to_owned(),
        expected_workbench_revision: prepared.workbench_revision,
        items: prepared
            .intents
            .into_iter()
            .map(|value| NisarConfirmSubsetBatchItemV2 {
                source_item_id: value.source_item_id,
                prepared_intent: value.intent,
            })
            .collect(),
        task_id: task_id.clone(),
        output_root: output_root.clone(),
        layout: DownloadLayout::Direct,
        concurrency: 1,
        created_at: "2026-09-05T00:05:00Z".to_owned(),
        concat_adjacent_rslc_frames: false,
    };
    service.confirm_nisar_subset_batch_task_v2(&req).unwrap();
    service.start_newly_confirmed_task(&task_id).unwrap();

    // Hold ITEM_1 inside ClaimingWorker so it remains deterministically Running while we attach and replay.
    let claimed_item = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(claimed_item, ITEM_1);
    {
        let mut store = TaskStore::open(&database.0).unwrap();
        let stored = store.load_task_record(&task_id).unwrap().unwrap();
        assert_eq!(stored.runtime.status, TaskLifecycleStatus::Running);
        assert_eq!(stored.runtime.active_item_ids, vec![ITEM_1.to_owned()]);
        let plan = NisarSubsetPlanV2::build_from_prepared_intent(
            intent.clone(),
            replay_fixture_graph(),
            NisarSubsetPlanMetadataEvidenceV2 {
                source_estimate: None,
                transfer_estimate: None,
                derived_estimate: None,
                warnings: Vec::new(),
            },
        )
        .unwrap();
        store
            .attach_nisar_subset_execution_plan_v2(&StoreAttachNisarSubsetExecutionPlanV2Request {
                task_id: task_id.clone(),
                item_id: ITEM_1.to_owned(),
                prepared_intent_sha256: intent.canonical_intent_sha256.clone(),
                expected_revision: stored.runtime.revision,
                occurred_at: "2026-09-05T00:05:02Z".to_owned(),
                plan,
            })
            .unwrap();
    }

    // Identical replay after execution plan freeze must succeed idempotently.
    let replayed = service
        .confirm_nisar_subset_batch_task_v2(&req)
        .expect("identical confirm replay after plan attach must succeed");
    assert_eq!(
        replayed
            .core
            .tasks
            .iter()
            .find(|task| task.task_id == task_id)
            .unwrap()
            .status,
        TaskLifecycleStatus::Running
    );
    {
        let store = TaskStore::open(&database.0).unwrap();
        let stored = store.load_task_record(&task_id).unwrap().unwrap();
        assert!(
            parse_nisar_subset_plan_v2_envelope(&stored.snapshot.candidates[0].metadata)
                .unwrap()
                .is_some(),
            "attached execution plan envelope must remain persisted after replay"
        );
    }

    // Mismatched AOI, polarization, and frequency must still fail closed with TASK_CONFLICT.
    let mut mismatch_aoi = prepare_request(vec![ITEM_1.to_owned()], rectangle(2.0, 2.0, 6.0, 6.0));
    mismatch_aoi.expected_workbench_revision = req.expected_workbench_revision;
    let mismatch_pol = NisarPrepareSubsetBatchV2Request {
        selected_polarizations: vec!["HH".to_owned(), "HV".to_owned()],
        ..prepare_request(vec![ITEM_1.to_owned()], rectangle(1.0, 1.0, 5.0, 5.0))
    };
    let mismatch_freq = NisarPrepareSubsetBatchV2Request {
        selected_frequency: "B".to_owned(),
        selected_frequencies: vec!["B".to_owned()],
        selected_polarizations: vec!["HH".to_owned()],
        ..prepare_request(vec![ITEM_1.to_owned()], rectangle(1.0, 1.0, 5.0, 5.0))
    };
    for (label, bad_prepare) in [
        ("aoi", mismatch_aoi),
        ("polarization", mismatch_pol),
        ("frequency", mismatch_freq),
    ] {
        let bad_prepared = service.prepare_nisar_subset_batch_v2(&bad_prepare).unwrap();
        assert_ne!(
            bad_prepared.intents[0].intent.canonical_intent_sha256, intent.canonical_intent_sha256,
            "mismatched {label} test fixture must produce a distinct intent hash"
        );
        let mut bad_req = req.clone();
        bad_req.items = bad_prepared
            .intents
            .into_iter()
            .map(|value| NisarConfirmSubsetBatchItemV2 {
                source_item_id: value.source_item_id,
                prepared_intent: value.intent,
            })
            .collect();
        let err = service
            .confirm_nisar_subset_batch_task_v2(&bad_req)
            .unwrap_err();
        assert_eq!(
            err.code(),
            "NISAR_SUBSET_V2_TASK_CONFLICT",
            "mismatched {label} must return NISAR_SUBSET_V2_TASK_CONFLICT"
        );
    }

    {
        let (lock, cvar) = &*release;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
    service.shutdown().unwrap();
    let _ = fs::remove_dir_all(&output_root);
}
