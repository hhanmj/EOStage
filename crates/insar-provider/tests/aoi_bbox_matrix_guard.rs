//! Cross-provider CI matrix guard enforcing the universal AOI search invariant:
//!
//! 1. Remote catalog search query builders MUST project ANY valid polygonal AOI
//!    (including 20,000+ vertex concave administrative boundaries and
//!    antimeridian-crossing shapes) to its conservative bounding box / bounded
//!    envelope and MUST NEVER reject on vertex count.
//! 2. Local post-filters MUST intersect against the REAL polygon so scenes
//!    touching only the bbox corner / concavity are rejected, while scenes
//!    intersecting the true polygon are retained with accurate overlap ratios.
//! 3. Genuine malformed / non-finite / out-of-range AOIs MUST remain
//!    fail-closed.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use insar_core::{
    asf_catalog_capabilities, AsfSearchQuery, CatalogSearchQuery, ProviderResult,
    SarRemoteSearchRequest, SarSearchQuery,
};
use insar_provider::asf::burst::build_burst_cmr_query;
use insar_provider::asf::nisar::build_nisar_rslc_query;
use insar_provider::asf::query::{
    build_alos2_cmr_query, plan_asf_query, plan_sar_query, AoiPlanMode,
};
use insar_provider::asf::search::{AsfProvider, MetadataTransport};
use insar_provider::bhoonidhi::build_search_request as build_bhoonidhi_search_request;
use insar_provider::catalog::{
    authoritative_catalogue_geometry, compact_complex_request_aoi,
    normalize_earth_search_sentinel2_query, normalize_mpc_hls_query, validate_catalog_search_query,
    CollectionProfileRegistry, DatasetRoutePolicy, DatasetRoutePolicyRegistry,
    PreparedCatalogueAoi, RouteUse, ALOS2_LOGICAL_DATASET, ALOS2_PROFILE_ID, ALOS2_PROVIDER_ID,
    BHOONIDHI_LOGICAL_DATASET, BHOONIDHI_PROVIDER_ID, EARTH_SEARCH_LANDSAT_PROVIDER_ID,
    EARTH_SEARCH_SENTINEL2_L2A_PROVIDER_ID, MPC_COPDEM_GLO30_LOGICAL_DATASET,
    MPC_HLS_L30_LOGICAL_DATASET, MPC_HLS_PROVIDER_ID, MPC_HLS_S30_LOGICAL_DATASET,
    MPC_LANDSAT_PROVIDER_ID, MPC_SENTINEL1_GRD_LOGICAL_DATASET, MPC_SENTINEL2_L2A_PROVIDER_ID,
    NISAR_LOGICAL_DATASET, NISAR_PROFILE_ID, NISAR_PROVIDER_ID,
    PLANETARY_COMPUTER_REVIEWED_PROVIDER_ID,
};
use insar_provider::cdse::query::{build_odata_request_for_use, requires_compact_aoi_transport};
use insar_provider::usgs_m2m::validate_landsat_scene_query;
use serde_json::{json, Map, Value};

/// Builds a closed L-shaped concave polygon with >20,000 vertices over `[110, 18]..[115, 22]`:
/// - Horizontal arm: `[110, 18]..[115, 20]`
/// - Vertical arm: `[110, 18]..[112, 22]`
/// - Empty northeast concavity (inside bbox, outside polygon): `[112, 20]..[115, 22]`
fn dense_20000_vertex_concave_polygon_map() -> Map<String, Value> {
    let mut ring = Vec::with_capacity(20_005);
    for i in 0..4_000 {
        let t = i as f64 / 4_000.0;
        ring.push(json!([110.0 + 5.0 * t, 18.0]));
    }
    for i in 0..4_000 {
        let t = i as f64 / 4_000.0;
        ring.push(json!([115.0, 18.0 + 2.0 * t]));
    }
    for i in 0..4_000 {
        let t = i as f64 / 4_000.0;
        ring.push(json!([115.0 - 3.0 * t, 20.0]));
    }
    for i in 0..4_000 {
        let t = i as f64 / 4_000.0;
        ring.push(json!([112.0, 20.0 + 2.0 * t]));
    }
    for i in 0..4_000 {
        let t = i as f64 / 4_000.0;
        ring.push(json!([112.0 - 2.0 * t, 22.0]));
    }
    ring.push(json!([110.0, 22.0]));
    ring.push(json!([110.0, 18.0]));
    assert!(ring.len() > 20_000);
    json!({
        "type": "Polygon",
        "coordinates": [ring]
    })
    .as_object()
    .expect("GeoJSON polygon must be an object")
    .clone()
}

/// Builds a MultiPolygon with >20,000 vertices straddling the antimeridian
/// over `[178.0, -19.0]..[-178.0, -15.0]`:
/// - Eastern L-shaped component `[178.0, -19.0]..[179.75, -17.0]` + `[178.0, -17.0]..[179.0, -15.0]`
/// - Western arm component `[-179.75, -19.0]..[-178.0, -17.0]`
///
/// Leaves `[-179.75..-178, -17..-15]` & `[179.0..179.75, -17..-15]` as the empty notch.
fn dense_20000_vertex_antimeridian_concave_polygon_map() -> Map<String, Value> {
    let mut east_ring = Vec::with_capacity(12_005);
    for i in 0..2_000 {
        let t = i as f64 / 2_000.0;
        east_ring.push(json!([178.0 + 1.75 * t, -19.0]));
    }
    for i in 0..2_000 {
        let t = i as f64 / 2_000.0;
        east_ring.push(json!([179.75, -19.0 + 2.0 * t]));
    }
    for i in 0..2_000 {
        let t = i as f64 / 2_000.0;
        east_ring.push(json!([179.75 - 0.75 * t, -17.0]));
    }
    for i in 0..2_000 {
        let t = i as f64 / 2_000.0;
        east_ring.push(json!([179.0, -17.0 + 2.0 * t]));
    }
    for i in 0..2_000 {
        let t = i as f64 / 2_000.0;
        east_ring.push(json!([179.0 - 1.0 * t, -15.0]));
    }
    east_ring.push(json!([178.0, -15.0]));
    east_ring.push(json!([178.0, -19.0]));

    let mut west_ring = Vec::with_capacity(10_005);
    for i in 0..2_500 {
        let t = i as f64 / 2_500.0;
        west_ring.push(json!([-179.75 + 1.75 * t, -19.0]));
    }
    for i in 0..2_500 {
        let t = i as f64 / 2_500.0;
        west_ring.push(json!([-178.0, -19.0 + 2.0 * t]));
    }
    for i in 0..2_500 {
        let t = i as f64 / 2_500.0;
        west_ring.push(json!([-178.0 - 1.75 * t, -17.0]));
    }
    for i in 0..2_500 {
        let t = i as f64 / 2_500.0;
        west_ring.push(json!([-179.75, -17.0 - 2.0 * t]));
    }
    west_ring.push(json!([-179.75, -19.0]));
    assert!(east_ring.len() + west_ring.len() > 20_000);
    json!({
        "type": "MultiPolygon",
        "coordinates": [[east_ring], [west_ring]]
    })
    .as_object()
    .expect("GeoJSON MultiPolygon must be an object")
    .clone()
}

fn minimal_filters_for_route(route: &DatasetRoutePolicy) -> Map<String, Value> {
    let mut filters = Map::new();
    match (
        route.provider_id,
        route.logical_dataset,
        route.native_collection_id,
    ) {
        ("copernicus.dataspace.odata", "optical.sentinel-2.l2a", _)
        | (MPC_SENTINEL2_L2A_PROVIDER_ID, "optical.sentinel-2.l2a", _)
        | (EARTH_SEARCH_SENTINEL2_L2A_PROVIDER_ID, "optical.sentinel-2.l2a", _) => {
            filters.insert("product_type".into(), json!("S2MSI2A"));
        }
        ("copernicus.dataspace.odata", "optical.sentinel-2.l1c", _) => {
            filters.insert("product_type".into(), json!("S2MSI1C"));
        }
        ("copernicus.dataspace.odata", "optical.sentinel-3.standard", _) => {
            filters.insert("product_type".into(), json!("OL_2_LFR___"));
        }
        (BHOONIDHI_PROVIDER_ID, BHOONIDHI_LOGICAL_DATASET, _) => {
            filters.insert(
                "datetime".into(),
                json!({"start": "2026-01-01T00:00:00Z", "end": "2026-01-10T00:00:00Z"}),
            );
        }
        (_, "optical.landsat.c2.l2", collection_id) => {
            let spacecraft = match collection_id {
                "landsat_tm_c2_l2" => json!(["landsat_5"]),
                "landsat_etm_c2_l2" => json!(["landsat_7"]),
                _ => json!(["landsat_8"]),
            };
            filters.insert("cloud_cover_lte".into(), json!(80.0));
            filters.insert("spacecraft".into(), spacecraft);
            filters.insert("processing_levels".into(), json!(["l2sp"]));
        }
        _ => {}
    }
    if route.supported_filter_keys.contains(&"datetime") && !filters.contains_key("datetime") {
        filters.insert(
            "datetime".into(),
            json!({
                "start": "2025-01-01T00:00:00Z",
                "end": "2025-02-01T00:00:00Z"
            }),
        );
    }
    filters
}

fn route_query(route: &DatasetRoutePolicy, aoi: Map<String, Value>) -> CatalogSearchQuery {
    serde_json::from_value(json!({
        "logical_dataset": route.logical_dataset,
        "provider_id": route.provider_id,
        "native_collection_id": route.native_collection_id,
        "aoi_geojson": aoi,
        "cursor": null,
        "result_limit": 25,
        "filters": minimal_filters_for_route(route)
    }))
    .expect("minimal route CatalogSearchQuery must deserialize")
}

fn count_wkt_pairs(wkt: &str) -> usize {
    let trimmed = wkt
        .trim()
        .strip_prefix("POLYGON((")
        .and_then(|s| s.strip_suffix("))"))
        .expect("expected single-ring POLYGON((...)) bbox WKT");
    trimmed.split(',').count()
}

struct MockAsfTransport {
    responses: Mutex<VecDeque<Value>>,
    calls: Arc<Mutex<Vec<BTreeMap<String, String>>>>,
}

impl MetadataTransport for MockAsfTransport {
    fn asf_geojson(
        &self,
        params: &BTreeMap<String, String>,
        _cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<Value> {
        self.calls.lock().unwrap().push(params.clone());
        Ok(self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .expect("scripted ASF GeoJSON page"))
    }

    fn asf_count(
        &self,
        _params: &BTreeMap<String, String>,
        _cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<Option<u64>> {
        Ok(Some(2))
    }

    fn cmr_json(
        &self,
        _params: &[(String, String)],
        _cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<Value> {
        unreachable!("not called by SearchAPI test")
    }
}

#[test]
fn matrix_guard_every_route_accepts_20000_vertex_concave_polygon_without_rejection() {
    let dense_aoi = dense_20000_vertex_concave_polygon_map();
    let prepared = PreparedCatalogueAoi::from_geojson(&dense_aoi)
        .expect("20k-vertex concave AOI must prepare cleanly for local exact intersection");

    // Local exact geometric check: notch-only scene [112.5, 20.5]..[114.5, 21.8] is inside bbox
    // [110, 18]..[115, 22], MUST be rejected; arm scene [110.5, 18.5]..[111.5, 19.5] MUST pass.
    let notch_only = json!({
        "type": "Polygon",
        "coordinates": [[[112.5, 20.5], [114.5, 20.5], [114.5, 21.8], [112.5, 21.8], [112.5, 20.5]]]
    });
    let arm_hit = json!({
        "type": "Polygon",
        "coordinates": [[[110.5, 18.5], [111.5, 18.5], [111.5, 19.5], [110.5, 19.5], [110.5, 18.5]]]
    });
    assert!(!prepared.intersects_footprint(notch_only.as_object().unwrap()));
    assert!(prepared.intersects_footprint(arm_hit.as_object().unwrap()));

    // 1. Dynamic matrix across EVERY route in DatasetRoutePolicyRegistry.
    let routes = DatasetRoutePolicyRegistry.all_routes();
    assert!(
        routes.len() >= 20,
        "expected full route registry, saw {}",
        routes.len()
    );
    for route in routes {
        let query = route_query(route, dense_aoi.clone());
        let route_use = if route.production_enabled {
            RouteUse::Production
        } else {
            RouteUse::OfflineFixture
        };
        validate_catalog_search_query(&query, route_use, false).unwrap_or_else(|err| {
            panic!(
                "route {} ({} / {} / {}) rejected 20k-vertex concave AOI: {:?}",
                route.route_id,
                route.logical_dataset,
                route.provider_id,
                route.native_collection_id,
                err
            )
        });

        // Also assert dedicated route builders directly where applicable:
        if route.provider_id == "copernicus.dataspace.odata" {
            assert!(requires_compact_aoi_transport(&query, route_use));
            let req = build_odata_request_for_use(&query, route_use).unwrap_or_else(|err| {
                panic!(
                    "CDSE OData route {} rejected 20k AOI: {:?}",
                    route.route_id, err
                )
            });
            let pq = req.path_and_query();
            assert!(
                pq.contains("OData.CSC.Intersects"),
                "CDSE route {} missing spatial filter",
                route.route_id
            );
            // Conservative bbox WKT must be compact (<< 1KB URL query, never 20k coords in URL).
            assert!(
                pq.len() < 2048,
                "CDSE route {} did not compact 20k AOI to bbox (len={})",
                route.route_id,
                pq.len()
            );
        } else if route.provider_id == "usgs.eros.m2m" {
            validate_landsat_scene_query(&query, RouteUse::OfflineFixture, false).unwrap_or_else(
                |err| {
                    panic!(
                        "USGS M2M route {} rejected 20k AOI: {:?}",
                        route.route_id, err
                    )
                },
            );
        } else if route.provider_id == BHOONIDHI_PROVIDER_ID
            && route.logical_dataset == BHOONIDHI_LOGICAL_DATASET
        {
            let req = build_bhoonidhi_search_request(&query).expect("bhoonidhi 20k query");
            assert_eq!(req.body()["bbox"], json!([110.0, 18.0, 115.0, 22.0]));
        } else if matches!(
            (route.provider_id, route.logical_dataset),
            (
                PLANETARY_COMPUTER_REVIEWED_PROVIDER_ID,
                "optical.sentinel-2.l2a"
                    | MPC_HLS_L30_LOGICAL_DATASET
                    | MPC_HLS_S30_LOGICAL_DATASET
                    | "optical.landsat.c2.l2"
                    | MPC_SENTINEL1_GRD_LOGICAL_DATASET
                    | MPC_COPDEM_GLO30_LOGICAL_DATASET
            ) | (
                EARTH_SEARCH_SENTINEL2_L2A_PROVIDER_ID,
                "optical.sentinel-2.l2a" | "optical.landsat.c2.l2"
            )
        ) {
            if route.provider_id == MPC_HLS_PROVIDER_ID
                && matches!(
                    route.logical_dataset,
                    MPC_HLS_L30_LOGICAL_DATASET | MPC_HLS_S30_LOGICAL_DATASET
                )
            {
                normalize_mpc_hls_query(&query)
                    .expect("MPC HLS normalize_query must accept 20k AOI");
            } else if route.provider_id == EARTH_SEARCH_SENTINEL2_L2A_PROVIDER_ID
                && route.logical_dataset == "optical.sentinel-2.l2a"
            {
                normalize_earth_search_sentinel2_query(&query)
                    .expect("Earth Search S2 normalize_query must accept 20k AOI");
            }
            if route.logical_dataset != "optical.landsat.c2.l2"
                || route.provider_id == EARTH_SEARCH_LANDSAT_PROVIDER_ID
                || route.provider_id == MPC_LANDSAT_PROVIDER_ID
            {
                let (compact_q, exact) =
                    compact_complex_request_aoi(&query).expect("STAC compaction must succeed");
                assert!(
                    exact.is_some(),
                    "route {} must retain exact AOI",
                    route.route_id
                );
                let ring_len = compact_q.aoi_geojson.as_ref().unwrap()["coordinates"][0]
                    .as_array()
                    .unwrap()
                    .len();
                assert_eq!(
                    ring_len, 5,
                    "STAC route {} must compact 20k AOI to 5-vertex bbox",
                    route.route_id
                );
            }
        }
    }

    // 2. Dynamic matrix across EVERY ASF SearchAPI dataset in asf_catalog_capabilities().
    let capabilities = asf_catalog_capabilities();
    assert!(!capabilities.datasets.is_empty());
    for ds in &capabilities.datasets {
        let sar_query: SarSearchQuery = serde_json::from_value(json!({
            "provider": "ASF",
            "dataset": ds.dataset,
            "aoi_geojson": dense_aoi,
            "max_results": 50
        }))
        .expect("SarSearchQuery must deserialize");
        let plan = plan_sar_query(&sar_query)
            .unwrap_or_else(|err| panic!("ASF dataset {} rejected 20k AOI: {:?}", ds.dataset, err));
        assert_eq!(
            plan.aoi_mode,
            AoiPlanMode::Bbox,
            "ASF dataset {} should project complex AOI to conservative bbox",
            ds.dataset
        );
        let wkt = plan
            .params
            .get("intersectsWith")
            .expect("ASF plan must emit intersectsWith bbox WKT");
        assert_eq!(
            count_wkt_pairs(wkt),
            5,
            "ASF dataset {} intersectsWith must be a 5-vertex bbox rectangle",
            ds.dataset
        );
    }

    // Legacy AsfSearchQuery entrypoint (`plan_asf_query`).
    let asf_query: AsfSearchQuery = serde_json::from_value(json!({
        "version": 1,
        "dataset": "SENTINEL-1",
        "aoi_geojson": dense_aoi,
        "max_results": 50
    }))
    .unwrap();
    let asf_plan = plan_asf_query(&asf_query).expect("plan_asf_query must accept 20k AOI");
    assert_eq!(asf_plan.aoi_mode, AoiPlanMode::Bbox);
    assert_eq!(count_wkt_pairs(&asf_plan.params["intersectsWith"]), 5);

    // 3. Dedicated CMR query builders: ALOS-2, NISAR, SLC-BURST.
    let alos2_route = routes
        .iter()
        .find(|r| r.provider_id == ALOS2_PROVIDER_ID && r.logical_dataset == ALOS2_LOGICAL_DATASET)
        .expect("ALOS-2 route exists");
    let alos2_profile = CollectionProfileRegistry.get(ALOS2_PROFILE_ID).unwrap();
    let alos2_cmr =
        build_alos2_cmr_query(&route_query(alos2_route, dense_aoi.clone()), alos2_profile)
            .expect("ALOS-2 CMR must accept 20k AOI");
    assert_eq!(alos2_cmr.polygons.len(), 1);
    assert_eq!(alos2_cmr.polygons[0].split(',').count(), 10);

    let nisar_route = routes
        .iter()
        .find(|r| r.provider_id == NISAR_PROVIDER_ID && r.logical_dataset == NISAR_LOGICAL_DATASET)
        .expect("NISAR route exists");
    let nisar_profile = CollectionProfileRegistry.get(NISAR_PROFILE_ID).unwrap();
    let nisar_cmr =
        build_nisar_rslc_query(&route_query(nisar_route, dense_aoi.clone()), nisar_profile)
            .expect("NISAR CMR must accept 20k AOI");
    assert_eq!(nisar_cmr.polygons.len(), 1);
    assert_eq!(nisar_cmr.polygons[0].split(',').count(), 10);

    let burst_query: SarSearchQuery = serde_json::from_value(json!({
        "provider": "ASF",
        "dataset": "SLC-BURST",
        "aoi_geojson": dense_aoi,
        "max_results": 25
    }))
    .unwrap();
    let burst_cmr = build_burst_cmr_query(&burst_query).expect("SLC-BURST CMR must accept 20k AOI");
    assert_eq!(burst_cmr.polygons.len(), 1);
    assert_eq!(burst_cmr.polygons[0].split(',').count(), 10);
}

#[test]
fn matrix_guard_asf_end_to_end_20000_vertex_search_sends_bbox_and_filters_notch_locally() {
    let dense_aoi = dense_20000_vertex_concave_polygon_map();
    let request: SarRemoteSearchRequest = serde_json::from_value(json!({
        "query": {
            "provider": "ASF",
            "dataset": "SENTINEL-1",
            "aoi_geojson": dense_aoi,
            "max_results": 50
        }
    }))
    .unwrap();

    let recorded_calls = Arc::new(Mutex::new(Vec::new()));
    let transport = MockAsfTransport {
        responses: Mutex::new(VecDeque::from([json!({
            "type": "FeatureCollection",
            "features": [
                {
                    "type": "Feature",
                    "geometry": {
                        "type": "Polygon",
                        "coordinates": [[[110.2, 18.2], [111.2, 18.2], [111.2, 19.2], [110.2, 19.2], [110.2, 18.2]]]
                    },
                    "properties": {
                        "sceneName": "S1A_IW_SLC__1SDV_20250101T000000_20250101T000025_057000_070001_ARM1",
                        "fileID": "S1A_IW_SLC__1SDV_20250101T000000_20250101T000025_057000_070001_ARM1-SLC",
                        "platform": "Sentinel-1A",
                        "startTime": "2025-01-01T00:00:00Z",
                        "stopTime": "2025-01-01T00:00:25Z",
                        "url": "https://datapool.asf.alaska.edu/SLC/SA/ARM1.zip"
                    }
                },
                {
                    "type": "Feature",
                    "geometry": {
                        "type": "Polygon",
                        "coordinates": [[[112.5, 20.5], [114.5, 20.5], [114.5, 21.8], [112.5, 21.8], [112.5, 20.5]]]
                    },
                    "properties": {
                        "sceneName": "S1A_IW_SLC__1SDV_20250102T000000_20250102T000025_057015_070002_MISS",
                        "fileID": "S1A_IW_SLC__1SDV_20250102T000000_20250102T000025_057015_070002_MISS-SLC",
                        "platform": "Sentinel-1A",
                        "startTime": "2025-01-02T00:00:00Z",
                        "stopTime": "2025-01-02T00:00:25Z",
                        "url": "https://datapool.asf.alaska.edu/SLC/SA/MISS.zip"
                    }
                }
            ]
        })])),
        calls: Arc::clone(&recorded_calls),
    };
    let provider = AsfProvider::with_transport(transport, "2026-01-01T00:00:00Z");
    let resp = provider
        .search_sar(&request, &|| false)
        .expect("ASF end-to-end 20k AOI search must succeed");

    let calls = recorded_calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(count_wkt_pairs(&calls[0]["intersectsWith"]), 5);

    assert_eq!(resp.products.len(), 1);
    assert_eq!(
        resp.products[0].scene_id.as_deref(),
        Some("S1A_IW_SLC__1SDV_20250101T000000_20250101T000025_057000_070001_ARM1")
    );
    let prepared = PreparedCatalogueAoi::from_geojson(&dense_aoi).unwrap();
    let retained_fp = resp.products[0]
        .footprint_geojson
        .as_ref()
        .expect("retained product carries footprint");
    assert!(prepared.intersects_footprint(retained_fp));
}

#[test]
fn matrix_guard_antimeridian_20000_vertex_concave_and_fail_closed_invalid_aois() {
    let am_aoi = dense_20000_vertex_antimeridian_concave_polygon_map();
    let p0_only = json!({
        "type": "Polygon",
        "coordinates": [am_aoi["coordinates"][0][0].clone()]
    })
    .as_object()
    .unwrap()
    .clone();
    let unioned_p0 = insar_core::unioned_authoritative_polygonal_geojson(&p0_only);
    let canonical = authoritative_catalogue_geometry(&am_aoi).unwrap_or_else(|| {
        panic!(
            "authoritative_catalogue_geometry failed (p0_auth={}, p0_union={})",
            authoritative_catalogue_geometry(&p0_only).is_some(),
            unioned_p0.is_some()
        );
    });
    let envelope = insar_core::wrapped_aoi_envelope(&canonical);
    let prepared = PreparedCatalogueAoi::new(&canonical).unwrap_or_else(|| {
        panic!("PreparedCatalogueAoi::new failed (wrapped_aoi_envelope={envelope:?})");
    });
    // Scene on the western Pacific side (-179.0..-178.2, -18.5..-17.5) hits southern arm [178..182, -19..-17].
    let am_hit = json!({
        "type": "Polygon",
        "coordinates": [[[-179.0, -18.5], [-178.2, -18.5], [-178.2, -17.5], [-179.0, -17.5], [-179.0, -18.5]]]
    });
    // Scene inside antimeridian notch (-179.0..-178.2, -16.5..-15.5) misses the vertical arm [178..179.5, -17..-15].
    let am_miss = json!({
        "type": "Polygon",
        "coordinates": [[[-179.0, -16.5], [-178.2, -16.5], [-178.2, -15.5], [-179.0, -15.5], [-179.0, -16.5]]]
    });
    assert!(prepared.intersects_footprint(am_hit.as_object().unwrap()));
    assert!(!prepared.intersects_footprint(am_miss.as_object().unwrap()));

    let sar_q: SarSearchQuery = serde_json::from_value(json!({
        "provider": "ASF",
        "dataset": "SENTINEL-1",
        "aoi_geojson": am_aoi,
        "max_results": 25
    }))
    .unwrap();
    assert!(plan_sar_query(&sar_q).is_ok());

    for route in DatasetRoutePolicyRegistry.all_routes() {
        let q = route_query(route, am_aoi.clone());
        let route_use = if route.production_enabled {
            RouteUse::Production
        } else {
            RouteUse::OfflineFixture
        };
        validate_catalog_search_query(&q, route_use, false).unwrap_or_else(|err| {
            panic!(
                "antimeridian 20k AOI failed on route {}: {:?}",
                route.route_id, err
            )
        });
    }

    // Fail-closed guard: out-of-range coordinates MUST still fail closed across query builders.
    let bad_aoi = json!({
        "type": "Polygon",
        "coordinates": [[[250.0, 18.0], [251.0, 18.0], [251.0, 19.0], [250.0, 18.0]]]
    })
    .as_object()
    .unwrap()
    .clone();
    let bad_sar: SarSearchQuery = serde_json::from_value(json!({
        "provider": "ASF",
        "dataset": "SENTINEL-1",
        "aoi_geojson": bad_aoi,
        "max_results": 25
    }))
    .unwrap();
    assert!(plan_sar_query(&bad_sar).is_err());

    let cdse_route = DatasetRoutePolicyRegistry
        .all_routes()
        .iter()
        .find(|r| r.provider_id == "copernicus.dataspace.odata")
        .unwrap();
    assert!(build_odata_request_for_use(
        &route_query(cdse_route, bad_aoi.clone()),
        RouteUse::Production
    )
    .is_err());

    let bhoonidhi_route = DatasetRoutePolicyRegistry
        .all_routes()
        .iter()
        .find(|r| r.provider_id == BHOONIDHI_PROVIDER_ID)
        .unwrap();
    assert!(build_bhoonidhi_search_request(&route_query(bhoonidhi_route, bad_aoi)).is_err());
}
