use insar_application_service::{
    ApplicationAoiNormalizeRequest, ApplicationService, ApplicationServiceConfig,
    ApplicationSetWorkingAoiRequest,
};
use insar_core::validated_authoritative_polygonal_geojson;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_STORE: AtomicU64 = AtomicU64::new(1);

struct TempStore(PathBuf);

impl TempStore {
    fn new() -> Self {
        let sequence = NEXT_STORE.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "insar-aoi-normalize-wire-{}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();
        Self(root)
    }
}

impl Drop for TempStore {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn polygon(west: f64, south: f64) -> Value {
    json!({
        "type": "Polygon",
        "coordinates": [[
            [west, south], [west + 0.5, south], [west + 0.5, south + 0.5],
            [west, south + 0.5], [west, south]
        ]]
    })
}

fn rectangle(west: f64, south: f64, east: f64, north: f64) -> Value {
    json!({
        "type": "Polygon",
        "coordinates": [[
            [west, south], [east, south], [east, north],
            [west, north], [west, south]
        ]]
    })
}

fn expected_area_km2(west: f64, south: f64, east: f64, north: f64) -> f64 {
    6_371.008_8_f64.powi(2)
        * (east - west).to_radians()
        * (north.to_radians().sin() - south.to_radians().sin())
}

fn expected_polygon_area_km2(coordinates: &Value) -> f64 {
    let ring = coordinates.as_array().unwrap();
    let mut sum = 0.0;
    for pair in ring.windows(2) {
        let longitude_a = pair[0][0].as_f64().unwrap().to_radians();
        let latitude_a = pair[0][1].as_f64().unwrap().to_radians();
        let longitude_b = pair[1][0].as_f64().unwrap().to_radians();
        let latitude_b = pair[1][1].as_f64().unwrap().to_radians();
        sum += (longitude_b - longitude_a) * (2.0 + latitude_a.sin() + latitude_b.sin());
    }
    sum.abs() * 6_371.008_8_f64.powi(2) / 2.0
}

fn assert_positive_shoelace_ring_areas(geometry: &Value) {
    fn assert_ring(ring: &Value) {
        let coordinates = ring.as_array().unwrap();
        let mut twice_area = 0.0;
        for pair in coordinates.windows(2) {
            twice_area += pair[0][0].as_f64().unwrap() * pair[1][1].as_f64().unwrap()
                - pair[1][0].as_f64().unwrap() * pair[0][1].as_f64().unwrap();
        }
        assert!(twice_area.abs() > 0.0, "degenerate ring: {ring}");
    }
    match geometry["type"].as_str().unwrap() {
        "Polygon" => {
            for ring in geometry["coordinates"].as_array().unwrap() {
                assert_ring(ring);
            }
        }
        "MultiPolygon" => {
            for polygon in geometry["coordinates"].as_array().unwrap() {
                for ring in polygon.as_array().unwrap() {
                    assert_ring(ring);
                }
            }
        }
        other => panic!("unexpected geometry type: {other}"),
    }
}

fn normalize_and_persist(
    service: &ApplicationService,
    features: Value,
) -> (Value, insar_core::ValidatedAuthoritativePolygonalGeometry) {
    let request: ApplicationAoiNormalizeRequest = serde_json::from_value(json!({
        "geojson": {"type": "FeatureCollection", "features": features},
        "feature_ids": [],
        "name_field": "name",
        "download_mode": "merge"
    }))
    .unwrap();
    let normalized = service
        .aoi_normalize(&request)
        .expect("merge normalization");
    assert_eq!(normalized["ok"], true);
    let geometry = &normalized["geometry"];
    let authoritative = validated_authoritative_polygonal_geojson(
        geometry.as_object().expect("normalized geometry object"),
    )
    .expect("normalized geometry is authoritative");
    let bbox = &normalized["bbox"];
    let set_request: ApplicationSetWorkingAoiRequest = serde_json::from_value(json!({
        "source_kind": "uploaded_geometry",
        "geometry": geometry,
        "bbox": [bbox["west"].as_f64().unwrap(), bbox["south"].as_f64().unwrap(), bbox["east"].as_f64().unwrap(), bbox["north"].as_f64().unwrap()],
        "crs": "EPSG:4326",
        "display_name": "合并行政区"
    }))
    .unwrap();
    let saved = service
        .set_working_aoi(&set_request)
        .expect("exact normalized geometry persists");
    assert_eq!(saved.geometry, *geometry.as_object().unwrap());
    assert_eq!(
        service.working_aoi().unwrap().unwrap().geometry,
        *geometry.as_object().unwrap()
    );
    (normalized, authoritative)
}

#[test]
fn two_selected_polygons_cross_the_real_wire_format_as_a_valid_multipolygon_aoi() {
    let temp = TempStore::new();
    let service = ApplicationService::new(ApplicationServiceConfig::business_store(
        temp.0.join("tasks.sqlite3"),
    ));

    // Exact ApplicationAoiNormalizeRequest JSON sent by the desktop bridge.
    let wire = json!({
        "geojson": {
            "type": "FeatureCollection",
            "features": [
                {"type":"Feature","id":"north","properties":{"name":"北城区试验田"},"geometry":polygon(110.0, 30.0)},
                {"type":"Feature","id":"south","properties":{"name":"南湖监测区"},"geometry":polygon(111.0, 30.0)}
            ]
        },
        "feature_ids": ["north", "south"],
        "name_field": "name",
        "download_mode": "merge"
    });
    let request: ApplicationAoiNormalizeRequest = serde_json::from_value(wire).unwrap();
    let normalized = service
        .aoi_normalize(&request)
        .expect("two-feature normalization");
    assert_eq!(normalized["feature_count"], 2);
    assert_eq!(normalized["geometry"]["type"], "MultiPolygon");
    let polygons = normalized["geometry"]["coordinates"].as_array().unwrap();
    assert_eq!(polygons.len(), 2);
    assert_eq!(polygons[0].as_array().unwrap().len(), 1);
    assert_eq!(polygons[1].as_array().unwrap().len(), 1);
    assert_eq!(polygons[0][0][0], json!([110.0, 30.0]));
    assert_eq!(polygons[1][0][0], json!([111.0, 30.0]));

    let bbox = &normalized["bbox"];
    let set_request: ApplicationSetWorkingAoiRequest = serde_json::from_value(json!({
        "source_kind": "uploaded_geometry",
        "geometry": normalized["geometry"],
        "bbox": [bbox["west"].as_f64().unwrap(), bbox["south"].as_f64().unwrap(), bbox["east"].as_f64().unwrap(), bbox["north"].as_f64().unwrap()],
        "crs": "EPSG:4326",
        "display_name": "北城区试验田+南湖监测区"
    })).unwrap();
    let saved = service
        .set_working_aoi(&set_request)
        .expect("valid MultiPolygon persists");
    assert_eq!(saved.geometry["type"], "MultiPolygon");
    assert_eq!(saved.geometry["coordinates"].as_array().unwrap().len(), 2);
    assert_eq!(
        service.working_aoi().unwrap().unwrap().geometry,
        saved.geometry
    );
    service.shutdown().unwrap();
}

#[test]
fn overlapping_adjacent_polygons_union_and_persist_without_double_counting_area() {
    let temp = TempStore::new();
    let service = ApplicationService::new(ApplicationServiceConfig::business_store(
        temp.0.join("tasks.sqlite3"),
    ));
    let (normalized, authoritative) = normalize_and_persist(
        &service,
        json!([
            {"type":"Feature","id":"west-city","properties":{"name":"西城"},"geometry":rectangle(116.0, 30.0, 117.000000002, 31.0)},
            {"type":"Feature","id":"east-city","properties":{"name":"东城"},"geometry":{
                "type":"Polygon",
                "coordinates":[[
                    [117.0,30.0],[118.0,30.2],[118.0,30.8],[117.0,31.0],[117.0,30.0]
                ]]
            }}
        ]),
    );
    assert_eq!(normalized["feature_count"], 2);
    assert_eq!(
        normalized["geometry"]["type"], "Polygon",
        "geometry: {}",
        normalized["geometry"]
    );
    assert_eq!(authoritative.geometry.0.len(), 1);
    assert_eq!(authoritative.bbox, [116.0, 30.0, 118.0, 31.0]);
    let expected = expected_polygon_area_km2(&json!([
        [116.0, 30.0],
        [117.0, 30.0],
        [118.0, 30.2],
        [118.0, 30.8],
        [117.0, 31.0],
        [116.0, 31.0],
        [116.0, 30.0]
    ]));
    assert!(
        (normalized["area_km2"].as_f64().unwrap() - expected).abs() < 1e-3,
        "area: {}, expected: {}",
        normalized["area_km2"],
        expected
    );
    service.shutdown().unwrap();
}

#[test]
fn multipolygon_plus_polygon_union_persists_with_only_disjoint_components() {
    let temp = TempStore::new();
    let service = ApplicationService::new(ApplicationServiceConfig::business_store(
        temp.0.join("tasks.sqlite3"),
    ));
    let (normalized, authoritative) = normalize_and_persist(
        &service,
        json!([
            {"type":"Feature","id":"multi","properties":{"name":"多区"},"geometry":{
                "type":"MultiPolygon",
                "coordinates":[
                    rectangle(116.0, 30.0, 117.0, 31.0)["coordinates"].clone(),
                    rectangle(120.0, 30.0, 121.0, 31.0)["coordinates"].clone()
                ]
            }},
            {"type":"Feature","id":"adjacent","properties":{"name":"邻区"},"geometry":rectangle(117.0, 30.0, 118.0, 31.0)}
        ]),
    );
    assert_eq!(normalized["geometry"]["type"], "MultiPolygon");
    assert_eq!(authoritative.geometry.0.len(), 2);
    assert_eq!(authoritative.bbox, [116.0, 30.0, 121.0, 31.0]);
    let expected =
        expected_area_km2(116.0, 30.0, 118.0, 31.0) + expected_area_km2(120.0, 30.0, 121.0, 31.0);
    assert!(
        (normalized["area_km2"].as_f64().unwrap() - expected).abs() < 1e-3,
        "area: {}, expected: {}, geometry: {}",
        normalized["area_km2"],
        expected,
        normalized["geometry"]
    );
    service.shutdown().unwrap();
}

#[test]
fn jagged_shared_border_slivers_are_removed_but_genuine_holes_persist() {
    let temp = TempStore::new();
    let service = ApplicationService::new(ApplicationServiceConfig::business_store(
        temp.0.join("tasks.sqlite3"),
    ));
    let (normalized, authoritative) = normalize_and_persist(
        &service,
        json!([
            {"type":"Feature","id":"west","properties":{"name":"西区"},"geometry":{
                "type":"Polygon",
                "coordinates":[[
                    [0.0,0.0],[2.0,0.0],[2.0,0.9],[0.9,0.9],[0.9,1.1],[2.0,1.1],
                    [2.0,1.5],[0.9,1.5],[0.9,1.500000001],[2.0,1.500000001],[2.0,2.0],[0.0,2.0],[0.0,0.0]
                ]]
            }},
            {"type":"Feature","id":"east","properties":{"name":"东区"},"geometry":{
                "type":"Polygon",
                "coordinates":[[
                    [0.0,0.0],[2.0,0.0],[2.0,2.0],[0.0,2.0],[0.0,1.500000001],
                    [1.1,1.500000001],[1.1,1.5],[0.0,1.5],[0.0,1.1],[1.1,1.1],[1.1,0.9],[0.0,0.9],[0.0,0.0]
                ]]
            }}
        ]),
    );
    assert_eq!(normalized["geometry"]["type"], "Polygon");
    assert_eq!(authoritative.geometry.0.len(), 1);
    assert_eq!(authoritative.geometry.0[0].interiors().len(), 1);
    assert_positive_shoelace_ring_areas(&normalized["geometry"]);
    let expected = expected_area_km2(0.0, 0.0, 2.0, 2.0) - expected_area_km2(0.9, 0.9, 1.1, 1.1);
    assert!(
        (normalized["area_km2"].as_f64().unwrap() - expected).abs() < 1e-3,
        "area: {}, expected: {}",
        normalized["area_km2"],
        expected
    );
    service.shutdown().unwrap();
}

#[test]
fn one_selected_polygon_crosses_the_wire_format_as_a_polygon_aoi() {
    let temp = TempStore::new();
    let service = ApplicationService::new(ApplicationServiceConfig::business_store(
        temp.0.join("tasks.sqlite3"),
    ));
    let request: ApplicationAoiNormalizeRequest = serde_json::from_value(json!({
        "geojson": {"type":"FeatureCollection","features":[
            {"type":"Feature","id":"north","properties":{"name":"北城区试验田"},"geometry":polygon(110.0,30.0)}
        ]},
        "feature_ids": ["north"],
        "name_field": "name",
        "download_mode": "merge"
    })).unwrap();
    let normalized = service.aoi_normalize(&request).unwrap();
    assert_eq!(normalized["geometry"]["type"], "Polygon");
    let bbox = &normalized["bbox"];
    let set_request: ApplicationSetWorkingAoiRequest = serde_json::from_value(json!({
        "source_kind": "uploaded_geometry",
        "geometry": normalized["geometry"],
        "bbox": [bbox["west"].as_f64().unwrap(), bbox["south"].as_f64().unwrap(), bbox["east"].as_f64().unwrap(), bbox["north"].as_f64().unwrap()],
        "crs": "EPSG:4326",
        "display_name": "北城区试验田"
    })).unwrap();
    assert_eq!(
        service.set_working_aoi(&set_request).unwrap().geometry["type"],
        "Polygon"
    );
    service.shutdown().unwrap();
}
