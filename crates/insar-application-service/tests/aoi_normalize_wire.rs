use insar_application_service::{
    ApplicationAoiNormalizeRequest, ApplicationService, ApplicationServiceConfig,
    ApplicationSetWorkingAoiRequest,
};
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
