use insar_gis::import_vector;
use serde_json::{json, Value};
use std::io::Write;

fn polygon(x: f64, y: f64) -> Value {
    json!({"type":"Polygon","coordinates":[[[x,y],[x+1.0,y],[x+1.0,y+1.0],[x,y+1.0],[x,y]]]})
}

fn feature(id: &str, x: f64) -> Value {
    json!({"type":"Feature","id":id,"properties":{"name":id},"geometry":polygon(x, 30.0)})
}

fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(&mut cursor);
    for (name, bytes) in files {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .expect("start zip entry");
        writer.write_all(bytes).expect("write zip entry");
    }
    writer.finish().expect("finish zip");
    cursor.into_inner()
}

fn shapefile(records: usize) -> Vec<u8> {
    shapefile_xy(records, 0.0, 30.0)
}

fn shapefile_xy(records: usize, origin_x: f64, origin_y: f64) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&9994i32.to_be_bytes());
    bytes.extend_from_slice(&[0; 4 * 4]);
    bytes.extend_from_slice(&((100 + records * 136) / 2).to_be_bytes());
    bytes.extend_from_slice(&1000i32.to_le_bytes());
    bytes.extend_from_slice(&5i32.to_le_bytes());
    let extent = [
        origin_x,
        origin_y,
        origin_x + records as f64,
        origin_y + 1.0,
    ];
    for value in extent {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes.extend_from_slice(&[0; 4 * 8]);
    for index in 0..records {
        let x = origin_x + index as f64;
        let points = [
            [x, origin_y],
            [x + 0.5, origin_y],
            [x + 0.5, origin_y + 0.5],
            [x, origin_y + 0.5],
            [x, origin_y],
        ];
        let content_len = 4 + 32 + 4 + 4 + 4 + points.len() as u32 * 16;
        bytes.extend_from_slice(&((index + 1) as i32).to_be_bytes());
        bytes.extend_from_slice(&(content_len / 2).to_be_bytes());
        bytes.extend_from_slice(&5i32.to_le_bytes());
        for value in [x, origin_y, x + 0.5, origin_y + 0.5] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&1i32.to_le_bytes());
        bytes.extend_from_slice(&(points.len() as i32).to_le_bytes());
        bytes.extend_from_slice(&0i32.to_le_bytes());
        for point in points {
            bytes.extend_from_slice(&point[0].to_le_bytes());
            bytes.extend_from_slice(&point[1].to_le_bytes());
        }
    }
    bytes
}

fn kml() -> &'static [u8] {
    br#"<kml><Document><Placemark><name>A</name><MultiGeometry><Polygon><outerBoundaryIs><LinearRing><coordinates>110,30 111,30 111,31 110,31 110,30</coordinates></LinearRing></outerBoundaryIs><innerBoundaryIs><LinearRing><coordinates>110.2,30.2 110.4,30.2 110.4,30.4 110.2,30.4 110.2,30.2</coordinates></LinearRing></innerBoundaryIs></Polygon><Polygon><outerBoundaryIs><LinearRing><coordinates>112,30 113,30 113,31 112,31 112,30</coordinates></LinearRing></outerBoundaryIs></Polygon></MultiGeometry></Placemark></Document></kml>"#
}

#[test]
fn geojson_single_and_multi_feature_previews_keep_identity() {
    for count in [1, 3] {
        let features = (0..count)
            .map(|i| feature(&format!("f{i}"), 110.0 + i as f64))
            .collect::<Vec<_>>();
        let bytes =
            serde_json::to_vec(&json!({"type":"FeatureCollection","features":features})).unwrap();
        let preview = import_vector("aoi.geojson", &bytes, &[]).unwrap();
        assert_eq!(preview["total_features"], count);
        assert_eq!(preview["features"][0]["id"], "f0");
        assert_eq!(preview["features"][0]["name"], "f0");
    }
}

#[test]
fn kmz_preserves_multiple_polygons_and_kml_hole() {
    let kmz = zip(&[("doc.kml", kml())]);
    let preview = import_vector("aoi.kmz", &kmz, &[]).unwrap();
    assert_eq!(preview["total_features"], 2);
    assert_eq!(preview["features"][0]["properties"]["name"], "A");
    assert_eq!(
        preview["geojson"]["features"][0]["geometry"]["coordinates"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn plain_kml_preserves_hole_and_multi_geometry() {
    let preview = import_vector("aoi.kml", kml(), &[]).unwrap();
    assert_eq!(preview["total_features"], 2);
    assert_eq!(
        preview["geojson"]["features"][0]["geometry"]["coordinates"][1][0][0],
        json!(110.2)
    );
}

#[test]
fn shapefile_single_multi_and_zip_bundles_preserve_features() {
    for count in [1, 3] {
        let shp = shapefile(count);
        assert_eq!(
            i32::from_le_bytes(shp[32..36].try_into().unwrap()),
            5,
            "fixture shape type"
        );
        assert_eq!(shp.len(), 100 + count * 136, "fixture size");
        let preview = import_vector("aoi.shp", &shp, &[]).unwrap();
        assert_eq!(preview["total_features"], count);
        assert_eq!(preview["features"][0]["bbox"]["crs"], "EPSG:4326");
        let bundled = zip(&[("nested/aoi.shp", &shp)]);
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&bundled)).unwrap();
        let mut stored = Vec::new();
        std::io::Read::read_to_end(&mut archive.by_name("nested/aoi.shp").unwrap(), &mut stored)
            .unwrap();
        assert_eq!(stored, shp, "zip fixture roundtrip");
        let zipped = import_vector("aoi.zip", &bundled, &[])
            .unwrap_or_else(|e| panic!("zip shp bytes {} err {e}", shp.len()));
        assert_eq!(zipped["total_features"], count);
    }
}

#[test]
fn invalid_and_truncated_vector_files_return_actionable_errors() {
    let err = import_vector("bad.geojson", b"{not json", &[]).unwrap_err();
    assert!(err.to_string().contains("JSON"));
    let mut truncated = zip(&[("doc.kml", kml())]);
    truncated.truncate(truncated.len() - 12);
    let err = import_vector("bad.kmz", &truncated, &[]).unwrap_err();
    assert!(err.to_string().contains("ZIP"));
}

#[test]
#[ignore = "requires INSAR_GIS_RUNTIME_ROOT with the product PROJ runtime"]
fn projected_shapefile_sidecar_reprojects_to_wgs84() {
    let shp = shapefile_xy(1, 500_000.0, 3_000_000.0);
    let bundled = zip(&[("nested/aoi.shp", &shp), ("nested/aoi.prj", b"EPSG:32651")]);
    let engine = insar_gis::LazyNativeGisEngine::discover_product();
    let preview = engine
        .import_vector("aoi.zip", &bundled, &[])
        .expect("projected ZIP import");
    let bbox = &preview["features"][0]["bbox"];
    let west = bbox["west"].as_f64().unwrap();
    let north = bbox["north"].as_f64().unwrap();
    assert!((122.9..123.1).contains(&west), "unexpected west: {west}");
    assert!((27.0..27.2).contains(&north), "unexpected north: {north}");
}
