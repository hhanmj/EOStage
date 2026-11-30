use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use insar_core::{
    catalog_search_cache_key, sar_search_cache_key, CatalogSearchQuery, FrozenSearchBatch,
    FrozenSearchStats, SarSearchQuery, SearchWorkbenchState, SnapshotItem, StoreSearchBatchRequest,
};
use insar_store::{StoreCatalogCacheHit, StoreSarCacheDecision, TaskStore};
use rusqlite::{params, Connection};
use serde_json::{json, Map};

struct TempDatabase(PathBuf);

impl TempDatabase {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        Self(std::env::temp_dir().join(format!(
            "insar-store-sar-cache-{label}-{}-{nonce}.sqlite3",
            std::process::id()
        )))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

#[test]
fn background_count_updates_only_the_active_exact_query_revision() {
    let database = TempDatabase::new("background-count");
    let query = query(30);
    let fingerprint = sar_search_cache_key(&query).unwrap();
    let mut request = request("count-batch", &query);
    request.batch.search_stats = Some(FrozenSearchStats {
        matched_count: None,
        fetched_record_count: Some(2),
        mapped_record_count: Some(2),
        provider_returned_count: 2,
        frozen_candidate_count: 2,
        truncated: false,
        source_attempts: vec![],
        source: "ASF".to_owned(),
    });
    let mut store = TaskStore::open(database.path()).unwrap();
    store.save_search_batch(&request).unwrap();

    assert!(store
        .update_active_sar_matched_count("count-batch", 0, &fingerprint, 11_976)
        .unwrap());
    let active = store.load_workbench().unwrap().unwrap();
    let stats = active.batch.search_stats.unwrap();
    assert_eq!(stats.matched_count, Some(11_976));
    assert_eq!(stats.frozen_candidate_count, 2);
    assert!(stats.truncated);

    assert!(!store
        .update_active_sar_matched_count("count-batch", 1, &fingerprint, 99)
        .unwrap());
    assert!(!store
        .update_active_sar_matched_count("count-batch", 0, &"0".repeat(64), 99)
        .unwrap());
    assert_eq!(
        store
            .load_workbench()
            .unwrap()
            .unwrap()
            .batch
            .search_stats
            .unwrap()
            .matched_count,
        Some(11_976),
    );
}

impl Drop for TempDatabase {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{}", self.0.display(), suffix));
        }
    }
}

fn query(target: u64) -> SarSearchQuery {
    serde_json::from_value(json!({
        "provider": "ASF",
        "dataset": "SENTINEL-1",
        "platforms": ["Sentinel-1A"],
        "processing_levels": ["SLC"],
        "beam_modes": ["IW"],
        "flight_direction": "ASCENDING",
        "max_results": target
    }))
    .unwrap()
}

fn item(id: &str, acquired: &str) -> SnapshotItem {
    SnapshotItem {
        item_id: id.to_owned(),
        provider_id: "asf.catalog".to_owned(),
        display_name: id.to_owned(),
        acquisition_datetime: Some(acquired.to_owned()),
        footprint_geojson: None,
        metadata: Map::new(),
        payload: Map::new(),
        asset_access: None,
        execution_policy: None,
    }
}

fn request(batch_id: &str, query: &SarSearchQuery) -> StoreSearchBatchRequest {
    let candidates = vec![
        item("ITEM-Z", "2024-02-03T00:00:00Z"),
        item("ITEM-A", "2024-02-02T00:00:00Z"),
    ];
    StoreSearchBatchRequest {
        activate_workbench: true,
        batch: FrozenSearchBatch {
            schema_version: 1,
            batch_id: batch_id.to_owned(),
            provider_id: "asf.catalog".to_owned(),
            created_at: "2026-08-18T00:00:00Z".to_owned(),
            aoi_name: "无 AOI".to_owned(),
            aoi_geojson: None,
            query: serde_json::to_value(query)
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
            search_stats: None,
            candidates,
        },
        workbench: SearchWorkbenchState {
            batch_id: batch_id.to_owned(),
            checked_item_ids: Vec::new(),
            page_index: 0,
            page_size: 24,
            revision: 0,
        },
    }
}

fn catalog_query() -> CatalogSearchQuery {
    serde_json::from_value(json!({
        "logical_dataset": "sar.nisar.l.rslc.provisional.v1",
        "provider_id": "asf.nasa.earthdata",
        "native_collection_id": "C2853145197-ASF",
        "aoi_geojson": {
            "type": "Polygon",
            "coordinates": [[[37.720070447767895, 10.85690570018474], [37.721296026021705, 10.85690570018474], [37.721296026021705, 10.857787104635449], [37.720070447767895, 10.85690570018474]]]
        },
        "cursor": null,
        "result_limit": 250,
        "filters": {
            "datetime": {"start":"2026-07-01T00:00:00Z", "end":"2026-08-01T00:00:00Z"},
            "production_configuration": "PR",
            "band": "L",
            "frequency_a_polarization": "HH"
        }
    }))
    .unwrap()
}

fn catalog_request(batch_id: &str, query: &CatalogSearchQuery) -> StoreSearchBatchRequest {
    let mut candidate = item("NISAR-ITEM", "2026-07-02T00:00:00Z");
    candidate.provider_id = query.provider_id.clone();
    StoreSearchBatchRequest {
        activate_workbench: true,
        batch: FrozenSearchBatch {
            schema_version: 1,
            batch_id: batch_id.to_owned(),
            provider_id: query.provider_id.clone(),
            created_at: "2026-09-04T00:00:00Z".to_owned(),
            aoi_name: "NISAR cache AOI".to_owned(),
            aoi_geojson: query.aoi_geojson.clone(),
            query: serde_json::to_value(query)
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
            search_stats: None,
            candidates: vec![candidate],
        },
        workbench: SearchWorkbenchState {
            batch_id: batch_id.to_owned(),
            checked_item_ids: Vec::new(),
            page_index: 0,
            page_size: 250,
            revision: 0,
        },
    }
}

#[test]
fn immutable_batch_pointer_reuses_and_increments_without_candidate_duplication() {
    let database = TempDatabase::new("reuse");
    let cached_query = query(2);
    let cache_key = sar_search_cache_key(&cached_query).unwrap();
    {
        let mut store = TaskStore::open(database.path()).unwrap();
        store
            .save_search_batch_with_sar_cache(
                &request("batch-Z-A", &cached_query),
                &cache_key,
                1_000,
                false,
            )
            .unwrap();
        match store
            .load_sar_cache_decision(&cached_query, 1_001, 60)
            .unwrap()
        {
            StoreSarCacheDecision::Reuse { batch } => {
                assert_eq!(
                    batch
                        .candidates
                        .iter()
                        .map(|item| item.item_id.as_str())
                        .collect::<Vec<_>>(),
                    vec!["ITEM-Z", "ITEM-A"]
                );
            }
            other => panic!("expected reuse, got {other:?}"),
        }
        match store.load_sar_cache_decision(&query(3), 1_001, 60).unwrap() {
            StoreSarCacheDecision::Incremental {
                source_batch,
                older_than,
                missing_results,
            } => {
                assert_eq!(source_batch.batch_id, "batch-Z-A");
                assert_eq!(older_than, "2024-02-02T00:00:00Z");
                assert_eq!(missing_results, 1);
            }
            other => panic!("expected incremental, got {other:?}"),
        }
    }

    let store = TaskStore::open(database.path()).unwrap();
    assert!(matches!(
        store
            .load_sar_cache_decision(&cached_query, 1_001, 60)
            .unwrap(),
        StoreSarCacheDecision::Reuse { .. }
    ));
    drop(store);

    let connection = Connection::open(database.path()).unwrap();
    let cache_sql: String = connection
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE type='table' AND name='sar_search_batch_cache'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!cache_sql.contains("snapshot_json"));
    assert!(!cache_sql.contains("candidate"));
    let pointer: String = connection
        .query_row(
            "SELECT source_batch_id FROM sar_search_batch_cache WHERE cache_key=?1",
            [&cache_key],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pointer, "batch-Z-A");
}

#[test]
fn expiry_foreign_rows_and_failed_publication_never_activate_cache() {
    let database = TempDatabase::new("fail-closed");
    let cached_query = query(2);
    let cache_key = sar_search_cache_key(&cached_query).unwrap();
    {
        let mut store = TaskStore::open(database.path()).unwrap();
        store
            .save_search_batch_with_sar_cache(
                &request("fresh-batch", &cached_query),
                &cache_key,
                1_000,
                false,
            )
            .unwrap();
        assert!(matches!(
            store
                .load_sar_cache_decision(&cached_query, 1_061, 60)
                .unwrap(),
            StoreSarCacheDecision::Miss
        ));
        assert!(store
            .save_search_batch_with_sar_cache(
                &request("must-rollback", &cached_query),
                "not-a-sha256",
                1_100,
                false,
            )
            .is_err());
    }
    let connection = Connection::open(database.path()).unwrap();
    let rolled_back: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM search_batches WHERE batch_id='must-rollback'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rolled_back, 0);
    connection.execute("PRAGMA foreign_keys=OFF", []).unwrap();
    connection
        .execute(
            "INSERT OR REPLACE INTO sar_search_batch_cache(cache_key,source_batch_id,updated_at_epoch,complete) VALUES(?1,'missing-batch',2000,0)",
            [&cache_key],
        )
        .unwrap();
    drop(connection);
    let store = TaskStore::open(database.path()).unwrap();
    assert!(matches!(
        store
            .load_sar_cache_decision(&cached_query, 2_001, 60)
            .unwrap(),
        StoreSarCacheDecision::Miss
    ));
}

#[test]
fn malformed_referenced_batch_fails_closed() {
    let database = TempDatabase::new("malformed");
    let cached_query = query(2);
    let cache_key = sar_search_cache_key(&cached_query).unwrap();
    let store = TaskStore::open(database.path()).unwrap();
    drop(store);
    let connection = Connection::open(database.path()).unwrap();
    connection.execute("PRAGMA foreign_keys=ON", []).unwrap();
    connection
        .execute(
            "INSERT INTO search_batches(batch_id,provider_id,created_at,snapshot_json) VALUES('bad-batch','asf.catalog','2026-08-18T00:00:00Z','{}')",
            [],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO sar_search_batch_cache(cache_key,source_batch_id,updated_at_epoch,complete) VALUES(?1,'bad-batch',1000,0)",
            params![cache_key],
        )
        .unwrap();
    drop(connection);
    let store = TaskStore::open(database.path()).unwrap();
    assert!(store
        .load_sar_cache_decision(&cached_query, 1_001, 60)
        .is_err());
}

#[test]
fn typed_catalogue_cache_expires_at_the_existing_sar_ttl_boundary() {
    let database = TempDatabase::new("typed-catalogue-expiry");
    let query = catalog_query();
    let cache_key = catalog_search_cache_key(&query).unwrap();
    {
        let mut store = TaskStore::open(database.path()).unwrap();
        store
            .save_search_batch(&catalog_request("typed-catalogue-batch", &query))
            .unwrap();
    }
    let connection = Connection::open(database.path()).unwrap();
    connection.execute("PRAGMA foreign_keys=ON", []).unwrap();
    connection
        .execute(
            "INSERT INTO sar_search_batch_cache(cache_key,source_batch_id,updated_at_epoch,complete) VALUES(?1,'typed-catalogue-batch',1000,1)",
            [&cache_key],
        )
        .unwrap();
    drop(connection);

    let store = TaskStore::open(database.path()).unwrap();
    let fresh = store
        .load_catalog_cache_batch(&query, 1_060, 60)
        .unwrap()
        .expect("cache remains valid through the configured TTL boundary");
    assert_eq!(fresh.batch_id, "typed-catalogue-batch");
    assert!(store
        .load_catalog_cache_batch(&query, 1_061, 60)
        .unwrap()
        .is_none());
}

#[test]
fn typed_catalogue_cache_misses_for_each_bound_identity_dimension() {
    let database = TempDatabase::new("typed-catalogue-key-dimensions");
    let query = catalog_query();
    let cache_key = catalog_search_cache_key(&query).unwrap();
    {
        let mut store = TaskStore::open(database.path()).unwrap();
        store
            .save_search_batch(&catalog_request("typed-catalogue-key-batch", &query))
            .unwrap();
    }
    let connection = Connection::open(database.path()).unwrap();
    connection
        .execute(
            "INSERT INTO sar_search_batch_cache(cache_key,source_batch_id,updated_at_epoch,complete) VALUES(?1,'typed-catalogue-key-batch',1000,1)",
            [&cache_key],
        )
        .unwrap();
    drop(connection);

    let store = TaskStore::open(database.path()).unwrap();
    assert!(store
        .load_catalog_cache_batch(&query, 1_001, 60)
        .unwrap()
        .is_some());
    type QueryMutation = Box<dyn Fn(&mut CatalogSearchQuery)>;
    let mutations: Vec<QueryMutation> = vec![
        Box::new(|query| query.provider_id = "other.provider".to_owned()),
        Box::new(|query| query.native_collection_id = "OTHER-COLLECTION".to_owned()),
        Box::new(|query| query.logical_dataset = "sar.nisar.s.rslc.provisional.v1".to_owned()),
        Box::new(|query| query.cursor = Some("next-page".to_owned())),
        Box::new(|query| query.result_limit = Some(251)),
        Box::new(|query| {
            query.filters.insert("band".to_owned(), json!("S"));
        }),
        Box::new(|query| {
            query.filters.insert(
                "datetime".to_owned(),
                json!({"start":"2026-07-02T00:00:00Z", "end":"2026-08-01T00:00:00Z"}),
            );
        }),
        Box::new(|query| {
            query
                .filters
                .insert("frequency_a_polarization".to_owned(), json!("HH+HV"));
        }),
        Box::new(|query| {
            query.aoi_geojson = Some(
                json!({
                    "type": "Polygon",
                    "coordinates": [[[38.0, 11.0], [38.1, 11.0], [38.1, 11.1], [38.0, 11.0]]]
                })
                .as_object()
                .unwrap()
                .clone(),
            );
        }),
    ];
    for mutation in mutations {
        let mut changed = query.clone();
        mutation(&mut changed);
        assert!(store
            .load_catalog_cache_batch(&changed, 1_001, 60)
            .unwrap()
            .is_none());
    }
}

/// The restricted legacy missions (ERS/JERS-1/RADARSAT-1) moved to
/// authenticated CMR on 2026-10-31 and their cache keys changed with it (see
/// the route-generation tests in insar-core). Pre-fix rows — which could only
/// ever hold a zero-row "complete" answer from the anonymous /param route —
/// carry the old key and therefore miss on every new lookup. This test pins
/// the store side: a row the authenticated route writes under its current
/// key round trips through the decision lookup.
#[test]
fn restricted_mission_cache_rows_are_keyed_by_the_authenticated_route() {
    let jers_query: SarSearchQuery = serde_json::from_value(json!({
        "provider": "ASF",
        "dataset": "JERS-1",
        "start": "1993-01-01T00:00:00Z",
        "end": "1998-10-01T23:59:59Z",
        "max_results": 250,
        "aoi_geojson": {
            "type": "Polygon",
            "coordinates": [[
                [-147.82, 64.78], [-147.52, 64.78], [-147.52, 64.88],
                [-147.82, 64.88], [-147.82, 64.78]
            ]]
        }
    }))
    .unwrap();
    let authenticated_key = sar_search_cache_key(&jers_query).unwrap();

    // The route key change itself (generation 1 vs 2 for the identical
    // typed query) is asserted by the in-core route-generation tests; the
    // store contract this test pins is that the authenticated route's own
    // cache row — written under the current key — round trips through the
    // decision lookup, while any row the pre-fix route wrote under its
    // different key can never satisfy a current lookup.
    let database = TempDatabase::new("legacy-cmr-route");
    {
        let mut store = TaskStore::open(database.path()).unwrap();
        let mut batch_request = request("jers-authenticated-batch", &jers_query);
        batch_request.batch.candidates = vec![item("JERS1_ITEM", "1995-06-12T16:44:31Z")];
        store
            .save_search_batch_with_sar_cache(&batch_request, &authenticated_key, 1_000, true)
            .unwrap();
        drop(store);
    }

    let store = TaskStore::open(database.path()).unwrap();
    match store
        .load_sar_cache_decision(&jers_query, 1_001, 60)
        .unwrap()
    {
        StoreSarCacheDecision::Reuse { batch } => {
            assert_eq!(batch.candidates.len(), 1);
            assert_eq!(batch.candidates[0].item_id, "JERS1_ITEM");
        }
        other => panic!("the authenticated route's own cache row must be reused, got {other:?}"),
    }
}

#[test]
fn complete_superset_cache_serves_multiple_narrow_queries_and_skips_corrupt_siblings() {
    let database = TempDatabase::new("superset-store");
    let wide_sar: SarSearchQuery = serde_json::from_value(json!({
        "provider": "ASF",
        "dataset": "SENTINEL-1",
        "start": "2026-01-01",
        "end": "2026-01-31",
        "max_results": 250,
    }))
    .unwrap();
    let sar_key = sar_search_cache_key(&wide_sar).unwrap();

    let mut sar_a = item("S1A-1", "2026-01-10T00:00:00Z");
    sar_a
        .metadata
        .insert("platform".to_owned(), json!("Sentinel-1A"));
    sar_a
        .metadata
        .insert("flight_direction".to_owned(), json!("ASCENDING"));
    let mut sar_b = item("S1B-2", "2026-01-20T00:00:00Z");
    sar_b
        .metadata
        .insert("platform".to_owned(), json!("Sentinel-1B"));
    sar_b
        .metadata
        .insert("flight_direction".to_owned(), json!("DESCENDING"));

    let mut sar_req = request("sar-superset-batch", &wide_sar);
    sar_req.batch.candidates = vec![sar_b, sar_a];
    sar_req.batch.search_stats = Some(FrozenSearchStats {
        matched_count: Some(2),
        fetched_record_count: Some(2),
        mapped_record_count: Some(2),
        provider_returned_count: 2,
        frozen_candidate_count: 2,
        truncated: false,
        source_attempts: vec![],
        source: "ASF".to_owned(),
    });

    // Catalogue superset (Sentinel-2 MPC vs CDSE separation + capped complete=1 rejection).
    let s2_wide_cdse: CatalogSearchQuery = serde_json::from_value(json!({
        "logical_dataset": "optical.sentinel-2.l2a",
        "provider_id": "copernicus.dataspace.odata",
        "native_collection_id": "SENTINEL-2",
        "aoi_geojson": {
            "type": "Polygon",
            "coordinates": [[[110.0, 30.0], [111.0, 30.0], [111.0, 31.0], [110.0, 31.0], [110.0, 30.0]]]
        },
        "cursor": null,
        "result_limit": 100,
        "filters": {
            "datetime": {"start": "2026-05-01T00:00:00Z", "end": "2026-06-01T00:00:00Z"},
            "cloud_cover_lte": 80.0
        }
    }))
    .unwrap();
    let s2_cdse_key = catalog_search_cache_key(&s2_wide_cdse).unwrap();
    let mut s2_a = item("S2A-OK", "2026-05-10T00:00:00Z");
    s2_a.provider_id = "copernicus.dataspace.odata".to_owned();
    s2_a.display_name = "S2A_MSIL2A_20260510".to_owned();
    s2_a.metadata.insert(
        "properties".to_owned(),
        json!({"product_type": "S2MSI2A", "cloud_cover": 15.0}),
    );
    let mut s2_b = item("S2B-CLOUDY", "2026-05-12T00:00:00Z");
    s2_b.provider_id = "copernicus.dataspace.odata".to_owned();
    s2_b.display_name = "S2B_MSIL2A_20260512".to_owned();
    s2_b.metadata.insert(
        "properties".to_owned(),
        json!({"product_type": "S2MSI2A", "cloud_cover": 55.0}),
    );
    let mut cat_req = catalog_request("s2-superset-batch", &s2_wide_cdse);
    cat_req.batch.candidates = vec![s2_a, s2_b];
    cat_req.batch.search_stats = Some(FrozenSearchStats {
        matched_count: Some(2),
        fetched_record_count: Some(2),
        mapped_record_count: Some(2),
        provider_returned_count: 2,
        frozen_candidate_count: 2,
        truncated: false,
        source_attempts: vec![],
        source: "TYPED_CATALOG".to_owned(),
    });

    // Also store a capped complete=1 MPC query that MUST NOT satisfy a narrower MPC subset.
    let s2_capped_mpc: CatalogSearchQuery = serde_json::from_value(json!({
        "logical_dataset": "optical.sentinel-2.l2a",
        "provider_id": "microsoft.planetary-computer",
        "native_collection_id": "sentinel-2-l2a",
        "aoi_geojson": s2_wide_cdse.aoi_geojson,
        "cursor": null,
        "result_limit": 2,
        "filters": {
            "datetime": {"start": "2026-05-01T00:00:00Z", "end": "2026-06-01T00:00:00Z"},
            "cloud_cover_lte": 80.0
        }
    }))
    .unwrap();
    let s2_mpc_key = catalog_search_cache_key(&s2_capped_mpc).unwrap();
    let mut mpc_req = catalog_request("s2-capped-mpc", &s2_capped_mpc);
    let mut mpc_1 = item("MPC-1", "2026-05-10T00:00:00Z");
    mpc_1.provider_id = "microsoft.planetary-computer".to_owned();
    let mut mpc_2 = item("MPC-2", "2026-05-11T00:00:00Z");
    mpc_2.provider_id = "microsoft.planetary-computer".to_owned();
    mpc_req.batch.candidates = vec![mpc_1, mpc_2];
    mpc_req.batch.search_stats = Some(FrozenSearchStats {
        matched_count: None,
        fetched_record_count: Some(2),
        mapped_record_count: Some(2),
        provider_returned_count: 2,
        frozen_candidate_count: 2,
        truncated: false,
        source_attempts: vec![],
        source: "TYPED_CATALOG".to_owned(),
    });

    {
        let mut store = TaskStore::open(database.path()).unwrap();
        store
            .save_search_batch_with_sar_cache(&sar_req, &sar_key, 1_000, true)
            .unwrap();
        store.save_search_batch(&cat_req).unwrap();
        store.save_search_batch(&mpc_req).unwrap();
    }

    let connection = Connection::open(database.path()).unwrap();
    connection
        .execute(
            "INSERT INTO sar_search_batch_cache(cache_key,source_batch_id,updated_at_epoch,complete) VALUES(?1,'s2-superset-batch',1000,1)",
            [&s2_cdse_key],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO sar_search_batch_cache(cache_key,source_batch_id,updated_at_epoch,complete) VALUES(?1,'s2-capped-mpc',1000,1)",
            [&s2_mpc_key],
        )
        .unwrap();
    // Insert an unrelated newest row with malformed JSON snapshot to prove Phase 1 skips it cleanly.
    connection
        .execute(
            "INSERT INTO search_batches(batch_id,provider_id,created_at,snapshot_json) VALUES('corrupt-sibling','asf.catalog','2026-08-18T00:00:00Z','{not-json')",
            [],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO sar_search_batch_cache(cache_key,source_batch_id,updated_at_epoch,complete) VALUES(?1,'corrupt-sibling',1005,1)",
            [&"f".repeat(64)],
        )
        .unwrap();
    drop(connection);

    let store = TaskStore::open(database.path()).unwrap();

    // Narrow SAR query 1 -> SubsetReuse (ASCENDING), corrupt sibling skipped cleanly.
    let narrow_sar_1: SarSearchQuery = serde_json::from_value(json!({
        "provider": "ASF",
        "dataset": "SENTINEL-1",
        "flight_direction": "ASCENDING",
        "start": "2026-01-05",
        "end": "2026-01-15",
        "max_results": 50,
    }))
    .unwrap();
    match store
        .load_sar_cache_decision(&narrow_sar_1, 1_010, 60)
        .unwrap()
    {
        StoreSarCacheDecision::SubsetReuse {
            batch,
            matched_count,
        } => {
            assert_eq!(matched_count, 1);
            assert_eq!(batch.candidates.len(), 1);
            assert_eq!(batch.candidates[0].item_id, "S1A-1");
        }
        other => panic!("expected SAR subset reuse, got {other:?}"),
    }

    // Sibling narrow SAR query 2 -> still hits the original superset pointer!
    let narrow_sar_2: SarSearchQuery = serde_json::from_value(json!({
        "provider": "ASF",
        "dataset": "SENTINEL-1",
        "flight_direction": "DESCENDING",
        "start": "2026-01-15",
        "end": "2026-01-25",
        "max_results": 50,
    }))
    .unwrap();
    match store
        .load_sar_cache_decision(&narrow_sar_2, 1_010, 60)
        .unwrap()
    {
        StoreSarCacheDecision::SubsetReuse {
            batch,
            matched_count,
        } => {
            assert_eq!(matched_count, 1);
            assert_eq!(batch.candidates[0].item_id, "S1B-2");
        }
        other => panic!("expected second SAR subset reuse, got {other:?}"),
    }

    // Narrow CDSE query -> superset hit; MPC query -> must NOT reuse CDSE or capped MPC!
    let mut s2_narrow_cdse = s2_wide_cdse.clone();
    s2_narrow_cdse
        .filters
        .insert("cloud_cover_lte".to_owned(), json!(25.0));
    let hit: StoreCatalogCacheHit = store
        .load_catalog_cache_hit(&s2_narrow_cdse, 1_010, 60)
        .unwrap()
        .expect("narrow CDSE query hits complete superset");
    assert!(hit.reused_from_superset);
    assert_eq!(hit.matched_count, Some(1));
    assert_eq!(hit.batch.candidates.len(), 1);
    assert_eq!(hit.batch.candidates[0].item_id, "S2A-OK");

    let mut s2_narrow_mpc = s2_capped_mpc.clone();
    s2_narrow_mpc
        .filters
        .insert("cloud_cover_lte".to_owned(), json!(25.0));
    assert!(store
        .load_catalog_cache_hit(&s2_narrow_mpc, 1_010, 60)
        .unwrap()
        .is_none());

    // Expired superset misses cleanly.
    assert!(store
        .load_catalog_cache_hit(&s2_narrow_cdse, 1_061, 60)
        .unwrap()
        .is_none());

    // Pre-CMR route-1 JERS-1 complete=1 row must NEVER satisfy a current route-2 superset lookup.
    drop(store);
    let legacy_jers_wide: SarSearchQuery = serde_json::from_value(json!({
        "provider": "ASF",
        "dataset": "JERS-1",
        "start": "1993-01-01",
        "end": "1998-12-31",
        "max_results": 250,
    }))
    .unwrap();
    let mut legacy_jers_req = request("legacy-jers-route1-batch", &legacy_jers_wide);
    legacy_jers_req.batch.candidates = vec![item("LEGACY-JERS", "1995-05-01T00:00:00Z")];
    legacy_jers_req.batch.search_stats = Some(FrozenSearchStats {
        matched_count: Some(1),
        fetched_record_count: Some(1),
        mapped_record_count: Some(1),
        provider_returned_count: 1,
        frozen_candidate_count: 1,
        truncated: false,
        source_attempts: vec![],
        source: "ASF".to_owned(),
    });
    {
        let mut store = TaskStore::open(database.path()).unwrap();
        store.save_search_batch(&legacy_jers_req).unwrap();
    }
    let connection = Connection::open(database.path()).unwrap();
    connection
        .execute(
            "INSERT INTO sar_search_batch_cache(cache_key,source_batch_id,updated_at_epoch,complete) VALUES(?1,'legacy-jers-route1-batch',1006,1)",
            [&"e".repeat(64)],
        )
        .unwrap();
    drop(connection);
    let store = TaskStore::open(database.path()).unwrap();
    let jers_narrow: SarSearchQuery = serde_json::from_value(json!({
        "provider": "ASF",
        "dataset": "JERS-1",
        "start": "1995-01-01",
        "end": "1996-01-01",
        "max_results": 50,
    }))
    .unwrap();
    assert!(matches!(
        store
            .load_sar_cache_decision(&jers_narrow, 1_010, 60)
            .unwrap(),
        StoreSarCacheDecision::Miss
    ));
}

#[test]
fn superset_scan_skips_corrupt_scalar_or_malformed_aoi_rows_and_honors_candidate_limit_override() {
    let database = TempDatabase::new("superset-scan-resilience");
    let sample_polygon: serde_json::Map<String, serde_json::Value> = json!({
        "type": "Polygon",
        "coordinates": [[[110.0, 30.0], [111.0, 30.0], [111.0, 31.0], [110.0, 31.0], [110.0, 30.0]]]
    })
    .as_object()
    .unwrap()
    .clone();

    let s2_wide: CatalogSearchQuery = serde_json::from_value(json!({
        "logical_dataset": "optical.sentinel-2.l2a",
        "provider_id": "copernicus.dataspace.odata",
        "native_collection_id": "SENTINEL-2",
        "aoi_geojson": sample_polygon,
        "cursor": null,
        "result_limit": 50,
        "filters": {
            "datetime": {"start": "2026-01-01T00:00:00Z", "end": "2026-02-01T00:00:00Z"},
            "cloud_cover_lte": 80.0
        }
    }))
    .unwrap();
    let s2_key = catalog_search_cache_key(&s2_wide).unwrap();
    let mut s2_item = item("S2A-OK", "2026-01-12T00:00:00Z");
    s2_item.provider_id = "copernicus.dataspace.odata".to_owned();
    s2_item.display_name = "S2A_MSIL2A_20260112T000000".to_owned();
    s2_item
        .metadata
        .insert("properties".to_owned(), json!({"cloud_cover": 12.0}));

    let now_epoch = 1_000_u64;
    {
        let mut store = TaskStore::open(database.path()).unwrap();
        store
            .save_search_batch(&StoreSearchBatchRequest {
                batch: FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "good-s2-wide".to_owned(),
                    provider_id: "copernicus.dataspace.odata".to_owned(),
                    created_at: "2026-02-01T00:00:00Z".to_owned(),
                    aoi_name: "AOI".to_owned(),
                    aoi_geojson: Some(sample_polygon.clone()),
                    query: serde_json::to_value(&s2_wide)
                        .unwrap()
                        .as_object()
                        .unwrap()
                        .clone(),
                    search_stats: Some(FrozenSearchStats {
                        matched_count: Some(1),
                        fetched_record_count: Some(1),
                        mapped_record_count: Some(1),
                        provider_returned_count: 1,
                        frozen_candidate_count: 1,
                        truncated: false,
                        source_attempts: vec![],
                        source: "TYPED_CATALOG".to_owned(),
                    }),
                    candidates: vec![s2_item],
                },
                workbench: SearchWorkbenchState {
                    batch_id: "good-s2-wide".to_owned(),
                    checked_item_ids: Vec::new(),
                    page_index: 0,
                    page_size: 25,
                    revision: 0,
                },
                activate_workbench: false,
            })
            .unwrap();
    }

    // Seed two adversarial complete=1 sibling rows:
    // 1. Valid JSON whose $.query / $.search_stats / $.candidates are scalars (must not crash scan).
    // 2. Valid SAR snapshot whose $.query.aoi_geojson is malformed Polygon coordinates=[] (must not panic).
    let scalar_json = json!({
        "query": 1,
        "search_stats": false,
        "candidates": "not-an-array"
    })
    .to_string();
    let bad_sar_snapshot = json!({
        "schema_version": 1,
        "batch_id": "bad-aoi-sar-batch",
        "provider_id": "asf.catalog",
        "created_at": "2026-02-01T00:00:00Z",
        "aoi_name": "Bad",
        "aoi_geojson": {"type": "Polygon", "coordinates": []},
        "query": {
            "provider": "ASF",
            "dataset": "SENTINEL-1",
            "start": "2026-01-01",
            "end": "2026-02-01",
            "max_results": 50,
            "aoi_geojson": {"type": "Polygon", "coordinates": []}
        },
        "search_stats": {
            "matched_count": 0,
            "fetched_record_count": 0,
            "mapped_record_count": 0,
            "provider_returned_count": 0,
            "frozen_candidate_count": 0,
            "truncated": false,
            "source": "ASF",
            "source_attempts": []
        },
        "candidates": []
    })
    .to_string();

    let connection = Connection::open(database.path()).unwrap();
    connection
        .execute(
            "INSERT INTO sar_search_batch_cache(cache_key,source_batch_id,updated_at_epoch,complete) VALUES(?1,'good-s2-wide',1000,1)",
            [&s2_key],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO search_batches(batch_id,provider_id,created_at,snapshot_json) VALUES('scalar-bad-batch','asf.catalog','2026-02-01T00:00:00Z',?1)",
            [&scalar_json],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO sar_search_batch_cache(cache_key,source_batch_id,updated_at_epoch,complete) VALUES(?1,'scalar-bad-batch',1005,1)",
            [&"a".repeat(64)],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO search_batches(batch_id,provider_id,created_at,snapshot_json) VALUES('bad-aoi-sar-batch','asf.catalog','2026-02-01T00:00:00Z',?1)",
            [&bad_sar_snapshot],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO sar_search_batch_cache(cache_key,source_batch_id,updated_at_epoch,complete) VALUES(?1,'bad-aoi-sar-batch',1006,1)",
            [&"b".repeat(64)],
        )
        .unwrap();

    // Seed an incomplete exact-key SAR batch with 250 items (both AOI and no-AOI variants).
    let sar_aoi_q: SarSearchQuery = serde_json::from_value(json!({
        "provider": "ASF",
        "dataset": "SENTINEL-1",
        "start": "2026-01-01",
        "end": "2026-02-01",
        "max_results": 250,
        "aoi_geojson": sample_polygon
    }))
    .unwrap();
    let sar_aoi_key = sar_search_cache_key(&sar_aoi_q).unwrap();
    let sar_no_aoi_q: SarSearchQuery = serde_json::from_value(json!({
        "provider": "ASF",
        "dataset": "SENTINEL-1",
        "start": "2026-01-01",
        "end": "2026-02-01",
        "max_results": 250
    }))
    .unwrap();
    let sar_no_aoi_key = sar_search_cache_key(&sar_no_aoi_q).unwrap();

    // Complete exact-key 42-item AOI row AND incomplete 2000-item AOI row must still Reuse under cap=2000.
    let mut sar_complete_small_q = sar_aoi_q.clone();
    sar_complete_small_q.start = Some("2025-01-01".to_owned());
    sar_complete_small_q.end = Some("2025-02-01".to_owned());
    let sar_complete_small_key = sar_search_cache_key(&sar_complete_small_q).unwrap();

    let mut sar_incomplete_2000_q = sar_aoi_q.clone();
    sar_incomplete_2000_q.start = Some("2025-03-01".to_owned());
    sar_incomplete_2000_q.end = Some("2025-04-01".to_owned());
    sar_incomplete_2000_q.max_results = Some(250);
    let sar_incomplete_2000_key = sar_search_cache_key(&sar_incomplete_2000_q).unwrap();
    drop(connection);

    let make_sar_items = |count: usize, prefix: &str| -> Vec<SnapshotItem> {
        (0..count)
            .map(|idx| {
                let remaining = (count - 1) - idx;
                let month = 1 + (remaining / (28 * 24));
                let rem = remaining % (28 * 24);
                let day = 1 + (rem / 24);
                let hour = rem % 24;
                item(
                    &format!("{prefix}-{idx:04}"),
                    &format!("2026-{month:02}-{day:02}T{hour:02}:00:00Z"),
                )
            })
            .collect()
    };

    {
        let mut store = TaskStore::open(database.path()).unwrap();
        let mut req_aoi = request("sar-incomplete-aoi", &sar_aoi_q);
        req_aoi.batch.candidates = make_sar_items(250, "AOI");
        req_aoi.batch.search_stats = Some(FrozenSearchStats {
            matched_count: Some(1_000),
            fetched_record_count: Some(250),
            mapped_record_count: Some(250),
            provider_returned_count: 250,
            frozen_candidate_count: 250,
            truncated: true,
            source_attempts: vec![],
            source: "ASF".to_owned(),
        });
        store
            .save_search_batch_with_sar_cache(&req_aoi, &sar_aoi_key, now_epoch, false)
            .unwrap();

        let mut req_no_aoi = request("sar-incomplete-noaoi", &sar_no_aoi_q);
        req_no_aoi.batch.candidates = make_sar_items(250, "NOAOI");
        req_no_aoi.batch.search_stats = req_aoi.batch.search_stats.clone();
        store
            .save_search_batch_with_sar_cache(&req_no_aoi, &sar_no_aoi_key, now_epoch, false)
            .unwrap();

        let mut req_small_complete = request("sar-small-complete-aoi", &sar_complete_small_q);
        req_small_complete.batch.candidates = make_sar_items(42, "SMALL");
        req_small_complete.batch.search_stats = Some(FrozenSearchStats {
            matched_count: Some(42),
            fetched_record_count: Some(42),
            mapped_record_count: Some(42),
            provider_returned_count: 42,
            frozen_candidate_count: 42,
            truncated: false,
            source_attempts: vec![],
            source: "ASF".to_owned(),
        });
        store
            .save_search_batch_with_sar_cache(
                &req_small_complete,
                &sar_complete_small_key,
                now_epoch,
                true,
            )
            .unwrap();

        let mut req_2000 = request("sar-incomplete-2000-aoi", &sar_incomplete_2000_q);
        req_2000.batch.candidates = make_sar_items(2_000, "FULL2K");
        req_2000.batch.search_stats = Some(FrozenSearchStats {
            matched_count: None,
            fetched_record_count: Some(2_000),
            mapped_record_count: Some(2_000),
            provider_returned_count: 2_000,
            frozen_candidate_count: 2_000,
            truncated: true,
            source_attempts: vec![],
            source: "ASF".to_owned(),
        });
        store
            .save_search_batch_with_sar_cache(&req_2000, &sar_incomplete_2000_key, now_epoch, false)
            .unwrap();
    }

    let store = TaskStore::open(database.path()).unwrap();

    // Even with scalar/malformed-AOI complete=1 siblings present, Phase 1+2 scan still finds good-s2-wide.
    let mut s2_narrow = s2_wide.clone();
    s2_narrow
        .filters
        .insert("cloud_cover_lte".to_owned(), json!(20.0));
    let s2_hit = store
        .load_catalog_cache_hit(&s2_narrow, 1_010, 60)
        .unwrap()
        .expect("good S2 superset survives malformed sibling rows");
    assert!(s2_hit.reused_from_superset);
    assert_eq!(s2_hit.batch.candidates[0].item_id, "S2A-OK");

    // Incomplete 250-item exact-key AOI batch must Miss under continuation cap 2000 (not prematurely Reuse at 250).
    let aoi_decision = store
        .load_sar_cache_decision_with_candidate_limit(&sar_aoi_q, 1_010, 60, Some(2_000))
        .unwrap();
    assert!(
        matches!(aoi_decision, StoreSarCacheDecision::Miss),
        "incomplete exact-key AOI batch must not Reuse at 250 under cap 2000: {aoi_decision:?}"
    );

    // Incomplete 250-item exact-key no-AOI batch asks Incremental for missing 1750 items under cap 2000.
    let no_aoi_decision = store
        .load_sar_cache_decision_with_candidate_limit(&sar_no_aoi_q, 1_010, 60, Some(2_000))
        .unwrap();
    assert!(
        matches!(
            no_aoi_decision,
            StoreSarCacheDecision::Incremental {
                missing_results: 1_750,
                ..
            }
        ),
        "incomplete exact-key no-AOI batch must request 1750 more under cap 2000: {no_aoi_decision:?}"
    );

    // Complete 42-item AOI row still Reuse under cap=2000 without breaking key identity.
    let complete_small_decision = store
        .load_sar_cache_decision_with_candidate_limit(&sar_complete_small_q, 1_010, 60, Some(2_000))
        .unwrap();
    assert!(matches!(
        complete_small_decision,
        StoreSarCacheDecision::Reuse { .. }
    ));

    // Incomplete 2000-item AOI row (>= cap) still Reuse under cap=2000 without breaking key identity.
    let incomplete_2000_decision = store
        .load_sar_cache_decision_with_candidate_limit(
            &sar_incomplete_2000_q,
            1_010,
            60,
            Some(2_000),
        )
        .unwrap();
    assert!(matches!(
        incomplete_2000_decision,
        StoreSarCacheDecision::Reuse { .. }
    ));

    // Legacy pre-upgrade misclassified `complete = 1` 250-item AOI row with `matched_count: None`
    // must still Reuse under exact max_results=250 (no override) AND Miss under continuation cap 2000.
    let mut sar_legacy_250_q = sar_aoi_q.clone();
    sar_legacy_250_q.start = Some("2025-05-01".to_owned());
    sar_legacy_250_q.end = Some("2025-06-01".to_owned());
    sar_legacy_250_q.max_results = Some(250);
    let sar_legacy_250_key = sar_search_cache_key(&sar_legacy_250_q).unwrap();
    drop(store);

    {
        let mut store = TaskStore::open(database.path()).unwrap();
        let mut req_legacy_250 = request("sar-legacy-complete1-250", &sar_legacy_250_q);
        req_legacy_250.batch.candidates = make_sar_items(250, "LEG250");
        req_legacy_250.batch.search_stats = Some(FrozenSearchStats {
            matched_count: None,
            fetched_record_count: Some(250),
            mapped_record_count: Some(250),
            provider_returned_count: 250,
            frozen_candidate_count: 250,
            truncated: false,
            source_attempts: vec![],
            source: "ASF".to_owned(),
        });
        store
            .save_search_batch_with_sar_cache(&req_legacy_250, &sar_legacy_250_key, now_epoch, true)
            .unwrap();
    }

    // Also test legacy no-AOI complete=1 (max_results=250, matched_count=None) & mismatched matched_count,
    // inserting all valid rows before injecting the raw corrupt UTF-8 sibling row.
    let mut legacy_no_aoi_250 = sar_no_aoi_q.clone();
    legacy_no_aoi_250.start = Some("2025-07-01".to_owned());
    legacy_no_aoi_250.end = Some("2025-08-01".to_owned());
    legacy_no_aoi_250.max_results = Some(250);
    let legacy_no_aoi_key = sar_search_cache_key(&legacy_no_aoi_250).unwrap();

    let mut legacy_mismatch_aoi = sar_aoi_q.clone();
    legacy_mismatch_aoi.start = Some("2025-09-01".to_owned());
    legacy_mismatch_aoi.end = Some("2025-10-01".to_owned());
    legacy_mismatch_aoi.max_results = Some(250);
    let legacy_mismatch_key = sar_search_cache_key(&legacy_mismatch_aoi).unwrap();

    let sar_wide_ok_q: SarSearchQuery = serde_json::from_value(json!({
        "provider": "ASF",
        "dataset": "SENTINEL-1",
        "start": "2024-01-01",
        "end": "2024-02-01",
        "max_results": 250
    }))
    .unwrap();
    let sar_wide_ok_key = sar_search_cache_key(&sar_wide_ok_q).unwrap();

    {
        let mut store = TaskStore::open(database.path()).unwrap();
        let mut req_sar_ok = request("sar-wide-ok", &sar_wide_ok_q);
        req_sar_ok.batch.candidates = make_sar_items(1, "SAROK");
        req_sar_ok.batch.search_stats = Some(FrozenSearchStats {
            matched_count: Some(1),
            fetched_record_count: Some(1),
            mapped_record_count: Some(1),
            provider_returned_count: 1,
            frozen_candidate_count: 1,
            truncated: false,
            source_attempts: vec![],
            source: "ASF".to_owned(),
        });
        store
            .save_search_batch_with_sar_cache(&req_sar_ok, &sar_wide_ok_key, now_epoch, true)
            .unwrap();

        let mut req_noaoi_legacy = request("sar-legacy-noaoi-complete1-250", &legacy_no_aoi_250);
        req_noaoi_legacy.batch.candidates = make_sar_items(250, "LEGNOAOI");
        req_noaoi_legacy.batch.search_stats = Some(FrozenSearchStats {
            matched_count: None,
            fetched_record_count: Some(250),
            mapped_record_count: Some(250),
            provider_returned_count: 250,
            frozen_candidate_count: 250,
            truncated: false,
            source_attempts: vec![],
            source: "ASF".to_owned(),
        });
        store
            .save_search_batch_with_sar_cache(
                &req_noaoi_legacy,
                &legacy_no_aoi_key,
                now_epoch,
                true,
            )
            .unwrap();

        let mut req_mismatch = request("sar-legacy-mismatch-complete1-250", &legacy_mismatch_aoi);
        req_mismatch.batch.candidates = make_sar_items(250, "LEGMIS");
        req_mismatch.batch.search_stats = Some(FrozenSearchStats {
            matched_count: Some(1_000),
            fetched_record_count: Some(250),
            mapped_record_count: Some(250),
            provider_returned_count: 250,
            frozen_candidate_count: 250,
            truncated: false,
            source_attempts: vec![],
            source: "ASF".to_owned(),
        });
        store
            .save_search_batch_with_sar_cache(&req_mismatch, &legacy_mismatch_key, now_epoch, true)
            .unwrap();
    }

    // Inject non-UTF8 `CAST(x'ff61...' AS TEXT)` complete=1 sibling row to prove Phase 1 SQLite
    // scans skip non-UTF8 sibling keys/batch IDs without aborting.
    let connection = Connection::open(database.path()).unwrap();
    let bad_utf8_64 = format!("CAST(x'ff{}' AS TEXT)", "61".repeat(63));
    connection
        .execute(
            &format!("INSERT INTO search_batches(batch_id,provider_id,created_at,snapshot_json) VALUES({bad_utf8_64},'asf.catalog','2026-02-01T00:00:00Z','{{}}')"),
            [],
        )
        .unwrap();
    connection
        .execute(
            &format!("INSERT INTO sar_search_batch_cache(cache_key,source_batch_id,updated_at_epoch,complete) VALUES({bad_utf8_64},{bad_utf8_64},1009,1)"),
            [],
        )
        .unwrap();
    drop(connection);

    let store = TaskStore::open(database.path()).unwrap();
    assert!(matches!(
        store
            .load_sar_cache_decision(&sar_legacy_250_q, 1_010, 60)
            .unwrap(),
        StoreSarCacheDecision::Reuse { .. }
    ));
    let legacy_250_cap_decision = store
        .load_sar_cache_decision_with_candidate_limit(&sar_legacy_250_q, 1_010, 60, Some(2_000))
        .unwrap();
    assert!(
        matches!(legacy_250_cap_decision, StoreSarCacheDecision::Miss),
        "legacy complete=1 250-item row with matched_count=None must Miss under cap 2000: {legacy_250_cap_decision:?}"
    );

    let mut sar_narrow_ok = sar_wide_ok_q.clone();
    sar_narrow_ok.start = Some("2024-01-10".to_owned());
    let sar_subset_hit = store
        .load_sar_cache_decision(&sar_narrow_ok, 1_010, 60)
        .unwrap();
    assert!(
        matches!(sar_subset_hit, StoreSarCacheDecision::SubsetReuse { .. }),
        "SAR Phase 1 scan must survive non-UTF8 sibling row: {sar_subset_hit:?}"
    );
    let cat_after_bad_utf8 = store
        .load_catalog_cache_hit(&s2_narrow, 1_010, 60)
        .unwrap()
        .expect("catalogue Phase 1 scan must survive non-UTF8 sibling row");
    assert!(cat_after_bad_utf8.reused_from_superset);

    let mut ask_500 = legacy_no_aoi_250.clone();
    ask_500.max_results = Some(500);
    assert!(matches!(
        store.load_sar_cache_decision(&ask_500, 1_010, 60).unwrap(),
        StoreSarCacheDecision::Incremental {
            missing_results: 250,
            ..
        }
    ));
    let mut ask_all = legacy_no_aoi_250.clone();
    ask_all.max_results = None;
    assert!(matches!(
        store.load_sar_cache_decision(&ask_all, 1_010, 60).unwrap(),
        StoreSarCacheDecision::Miss
    ));
    assert!(matches!(
        store
            .load_sar_cache_decision_with_candidate_limit(
                &legacy_mismatch_aoi,
                1_010,
                60,
                Some(2_000)
            )
            .unwrap(),
        StoreSarCacheDecision::Miss
    ));
}
