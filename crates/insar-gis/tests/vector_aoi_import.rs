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

fn shapefile_with_rings(records: &[Vec<Vec<[f64; 2]>>]) -> Vec<u8> {
    let mut body = Vec::new();
    let mut extent = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    for (record_index, rings) in records.iter().enumerate() {
        let point_count = rings.iter().map(Vec::len).sum::<usize>();
        let content_len = 44 + rings.len() * 4 + point_count * 16;
        body.extend_from_slice(&((record_index + 1) as i32).to_be_bytes());
        body.extend_from_slice(&((content_len / 2) as u32).to_be_bytes());
        body.extend_from_slice(&5i32.to_le_bytes());
        for ring in rings {
            for point in ring {
                extent[0] = extent[0].min(point[0]);
                extent[1] = extent[1].min(point[1]);
                extent[2] = extent[2].max(point[0]);
                extent[3] = extent[3].max(point[1]);
            }
        }
        for value in extent {
            body.extend_from_slice(&value.to_le_bytes());
        }
        body.extend_from_slice(&(rings.len() as i32).to_le_bytes());
        body.extend_from_slice(&(point_count as i32).to_le_bytes());
        let mut start = 0i32;
        for ring in rings {
            body.extend_from_slice(&start.to_le_bytes());
            start += ring.len() as i32;
        }
        for point in rings.iter().flatten() {
            body.extend_from_slice(&point[0].to_le_bytes());
            body.extend_from_slice(&point[1].to_le_bytes());
        }
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&9994i32.to_be_bytes());
    bytes.extend_from_slice(&[0; 20]);
    bytes.extend_from_slice(&(((100 + body.len()) / 2) as u32).to_be_bytes());
    bytes.extend_from_slice(&1000i32.to_le_bytes());
    bytes.extend_from_slice(&5i32.to_le_bytes());
    for value in extent {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes.extend_from_slice(&[0; 32]);
    bytes.extend_from_slice(&body);
    bytes
}

fn square(min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> Vec<[f64; 2]> {
    vec![
        [min_x, min_y],
        [max_x, min_y],
        [max_x, max_y],
        [min_x, max_y],
        [min_x, min_y],
    ]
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
fn shapefile_island_inside_hole_keeps_exact_nesting() {
    let shp = shapefile_with_rings(&[vec![
        square(0.0, 0.0, 10.0, 10.0),
        square(1.0, 1.0, 9.0, 9.0),
        square(2.0, 2.0, 8.0, 8.0),
        square(3.0, 3.0, 7.0, 7.0),
    ]]);
    let preview = import_vector("nested.shp", &shp, &[]).unwrap();
    let polygons = preview["geojson"]["features"][0]["geometry"]["coordinates"]
        .as_array()
        .unwrap();
    assert_eq!(
        preview["geojson"]["features"][0]["geometry"]["type"],
        "MultiPolygon"
    );
    assert_eq!(polygons.len(), 2);
    assert_eq!(polygons[0].as_array().unwrap().len(), 2, "outer plus hole");
    assert_eq!(
        polygons[1].as_array().unwrap().len(),
        2,
        "island plus nested hole"
    );
    assert_eq!(polygons[0][0][0], json!([0.0, 0.0]));
    assert_eq!(polygons[0][1][0], json!([1.0, 1.0]));
    assert_eq!(polygons[1][0][0], json!([2.0, 2.0]));
    assert_eq!(polygons[1][1][0], json!([3.0, 3.0]));
    let assigned = polygons
        .iter()
        .flat_map(|polygon| polygon.as_array().unwrap())
        .count();
    assert_eq!(assigned, 4, "every ring assigned exactly once");
}

#[test]
fn zip_declared_size_cannot_bypass_actual_decompression_cap() {
    let payload = vec![0u8; 64 * 1024 * 1024];
    let mut archive = zip(&[("doc.kml", &payload)]);
    let central = archive
        .windows(4)
        .position(|value| value == [0x50, 0x4b, 0x01, 0x02])
        .unwrap();
    let local = archive
        .windows(4)
        .position(|value| value == [0x50, 0x4b, 0x03, 0x04])
        .unwrap();
    archive[central + 24..central + 28].copy_from_slice(&1u32.to_le_bytes());
    archive[local + 22..local + 26].copy_from_slice(&1u32.to_le_bytes());
    let err = import_vector("bomb.kmz", &archive, &[]).unwrap_err();
    assert!(err.to_string().contains("实际解压"), "{err}");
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
fn nanjing_utm50n_esri_wkt_reprojects_in_plain_binary_without_runtime() {
    let points = vec![
        [660_584.494_923_552_6, 3_541_698.358_126_461],
        [660_304.887_208_645_3, 3_559_436.804_046_209],
        [671_547.082_563_182_3, 3_564_056.706_933_618_5],
        [679_323.590_949_269_6, 3_550_882.628_664_517_3],
        [660_584.494_923_552_6, 3_541_698.358_126_461],
    ];
    let shp = shapefile_with_rings(&[vec![points]]);
    let prj = r#"PROJCS["WGS_1984_UTM_Zone_50N",GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",500000.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",117.0],PARAMETER["Scale_Factor",0.9996],PARAMETER["Latitude_Of_Origin",0.0],UNIT["Meter",1.0]]"#;
    let archive = zip(&[
        ("nanjing_utm50n.shp", &shp),
        ("nanjing_utm50n.prj", prj.as_bytes()),
    ]);
    let preview = import_vector("nanjing_utm50n.zip", &archive, &[])
        .expect("built-in WGS84 UTM reprojection");
    let actual = preview["geojson"]["features"][0]["geometry"]["coordinates"][0]
        .as_array()
        .unwrap();
    let expected = [
        [118.7, 32.0],
        [118.7, 32.16],
        [118.82, 32.2],
        [118.9, 32.08],
        [118.7, 32.0],
    ];
    for (point, expected) in actual.iter().zip(expected) {
        assert!((point[0].as_f64().unwrap() - expected[0]).abs() < 0.0001);
        assert!((point[1].as_f64().unwrap() - expected[1]).abs() < 0.0001);
    }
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
