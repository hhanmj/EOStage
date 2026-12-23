//! Coverage for the one-click map layer import (`import_map_vector_layer`):
//! ZIP Shapefile (polygon / point / polyline records, multi-layer archives and
//! the `layer` property), plain `.shp` + sidecar bundle, KML and GeoJSON.

use insar_gis::import_map_vector_layer;
use serde_json::{json, Value};
use std::io::Write;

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

fn shp_header(shape_type: i32, body_len: usize, extent: [f64; 4]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&9994i32.to_be_bytes());
    bytes.extend_from_slice(&[0; 20]);
    bytes.extend_from_slice(&(((100 + body_len) / 2) as u32).to_be_bytes());
    bytes.extend_from_slice(&1000i32.to_le_bytes());
    bytes.extend_from_slice(&shape_type.to_le_bytes());
    for value in extent {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes.extend_from_slice(&[0; 32]);
    bytes
}

fn shp_record(index: usize, content: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&((index + 1) as i32).to_be_bytes());
    bytes.extend_from_slice(&((content.len() / 2) as u32).to_be_bytes());
    bytes.extend_from_slice(content);
    bytes
}

fn polygon_shapefile(rings_per_record: &[Vec<Vec<[f64; 2]>>]) -> Vec<u8> {
    let mut body = Vec::new();
    for (index, rings) in rings_per_record.iter().enumerate() {
        let point_count: usize = rings.iter().map(Vec::len).sum();
        let mut content = Vec::new();
        content.extend_from_slice(&5i32.to_le_bytes());
        for value in [0.0f64, 0.0, 0.0, 0.0] {
            content.extend_from_slice(&value.to_le_bytes());
        }
        content.extend_from_slice(&(rings.len() as i32).to_le_bytes());
        content.extend_from_slice(&(point_count as i32).to_le_bytes());
        let mut start = 0i32;
        for ring in rings {
            content.extend_from_slice(&start.to_le_bytes());
            start += ring.len() as i32;
        }
        for point in rings.iter().flatten() {
            content.extend_from_slice(&point[0].to_le_bytes());
            content.extend_from_slice(&point[1].to_le_bytes());
        }
        body.extend_from_slice(&shp_record(index, &content));
    }
    let mut bytes = shp_header(5, body.len(), [110.0, 30.0, 112.0, 32.0]);
    bytes.extend_from_slice(&body);
    bytes
}

fn point_shapefile(points: &[[f64; 2]]) -> Vec<u8> {
    let mut body = Vec::new();
    for (index, point) in points.iter().enumerate() {
        let mut content = Vec::new();
        content.extend_from_slice(&1i32.to_le_bytes());
        content.extend_from_slice(&point[0].to_le_bytes());
        content.extend_from_slice(&point[1].to_le_bytes());
        body.extend_from_slice(&shp_record(index, &content));
    }
    let mut bytes = shp_header(1, body.len(), [110.0, 30.0, 112.0, 32.0]);
    bytes.extend_from_slice(&body);
    bytes
}

fn polyline_shapefile(lines: &[Vec<[f64; 2]>]) -> Vec<u8> {
    let mut body = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let mut content = Vec::new();
        content.extend_from_slice(&3i32.to_le_bytes());
        for value in [110.0f64, 30.0, 112.0, 32.0] {
            content.extend_from_slice(&value.to_le_bytes());
        }
        content.extend_from_slice(&1i32.to_le_bytes());
        content.extend_from_slice(&(line.len() as i32).to_le_bytes());
        content.extend_from_slice(&0i32.to_le_bytes());
        for point in line {
            content.extend_from_slice(&point[0].to_le_bytes());
            content.extend_from_slice(&point[1].to_le_bytes());
        }
        body.extend_from_slice(&shp_record(index, &content));
    }
    let mut bytes = shp_header(3, body.len(), [110.0, 30.0, 112.0, 32.0]);
    bytes.extend_from_slice(&body);
    bytes
}

/// Minimal dBase III file with one character field (C, 24) and the given rows.
fn dbf(field: &str, rows: &[&str]) -> Vec<u8> {
    let field_len = 24usize;
    let record_len = 1 + field_len;
    let header_len = 32 + 32 + 1;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&[0x03, 124, 1, 1]);
    bytes.extend_from_slice(&(rows.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(header_len as u16).to_le_bytes());
    bytes.extend_from_slice(&(record_len as u16).to_le_bytes());
    bytes.extend_from_slice(&[0; 20]);
    // Field descriptor: name[11], type, reserved[4], length, decimal count...
    let mut descriptor = vec![0u8; 32];
    descriptor[..field.len()].copy_from_slice(field.as_bytes());
    descriptor[11] = b'C';
    descriptor[16] = field_len as u8;
    bytes.extend_from_slice(&descriptor);
    bytes.push(0x0d);
    for value in rows {
        bytes.push(b' ');
        let mut cell = value.as_bytes().to_vec();
        cell.resize(field_len, b' ');
        bytes.extend_from_slice(&cell);
    }
    bytes.push(0x1a);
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

#[test]
fn zip_shapefile_polygon_layers_import_with_layer_tags_and_fields() {
    // Two shapefiles in one archive: the layers are combined and every feature
    // is tagged with its source layer stem.
    let lake = polygon_shapefile(&[vec![square(110.0, 30.0, 111.0, 31.0)]]);
    let river = polygon_shapefile(&[vec![square(111.0, 30.0, 112.0, 31.0)]]);
    let archive = zip(&[
        ("LakeSP/LakeSP.shp", &lake),
        ("LakeSP/LakeSP.dbf", &dbf("lake_name", &["Lake A"])),
        ("RiverSP/RiverSP.shp", &river),
    ]);

    let layer = import_map_vector_layer("SWOT_L2_HR_LakeSP_RiverSP_012_245_AS.zip", &archive, &[])
        .expect("multi-layer zip shapefile imports");
    assert_eq!(layer["ok"], json!(true));
    assert_eq!(layer["total_features"], json!(2));
    assert_eq!(layer["rendered_features"], json!(2));
    let geojson = &layer["geojson"];
    assert_eq!(geojson["type"], json!("FeatureCollection"));
    let features = geojson["features"].as_array().expect("features");
    assert_eq!(features.len(), 2);
    assert_eq!(features[0]["geometry"]["type"], json!("Polygon"));
    let layers: Vec<&str> = features
        .iter()
        .map(|feature| feature["properties"]["layer"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(layers, vec!["LakeSP", "RiverSP"]);
    assert_eq!(features[0]["properties"]["lake_name"], json!("Lake A"));
    // The `layer` property must not displace the real DBF attribute.
    assert!(layer["fields"]
        .as_array()
        .expect("fields")
        .iter()
        .any(|field| field == "lake_name"));

    let bbox = &layer["bbox"];
    assert_eq!(bbox["crs"], json!("EPSG:4326"));
    assert!((bbox["west"].as_f64().unwrap() - 110.0).abs() < 1e-9);
    assert!((bbox["east"].as_f64().unwrap() - 112.0).abs() < 1e-9);
    assert!((bbox["south"].as_f64().unwrap() - 30.0).abs() < 1e-9);
    assert!((bbox["north"].as_f64().unwrap() - 31.0).abs() < 1e-9);
}

#[test]
fn zip_shapefile_point_and_polyline_records_are_parsed() {
    let points = point_shapefile(&[[110.5, 30.5], [111.25, 31.25]]);
    let archive = zip(&[
        ("nodes.shp", &points),
        ("nodes.dbf", &dbf("name", &["n1", "n2"])),
    ]);
    let layer = import_map_vector_layer("RiverSP_Node.zip", &archive, &[])
        .expect("point shapefile imports");
    let features = layer["geojson"]["features"].as_array().expect("features");
    assert_eq!(features.len(), 2);
    assert_eq!(features[0]["geometry"]["type"], json!("Point"));
    assert_eq!(features[0]["geometry"]["coordinates"], json!([110.5, 30.5]));
    assert_eq!(features[1]["properties"]["name"], json!("n2"));

    let lines = polyline_shapefile(&[vec![[110.0, 30.0], [110.5, 30.5], [111.0, 31.0]]]);
    let archive = zip(&[("reaches.shp", &lines)]);
    let layer = import_map_vector_layer("RiverSP_Reach.zip", &archive, &[])
        .expect("polyline shapefile imports");
    let features = layer["geojson"]["features"].as_array().expect("features");
    assert_eq!(features.len(), 1);
    assert_eq!(features[0]["geometry"]["type"], json!("LineString"));
    assert_eq!(
        features[0]["geometry"]["coordinates"],
        json!([[110.0, 30.0], [110.5, 30.5], [111.0, 31.0]])
    );
    assert_eq!(layer["total_features"], json!(1));
}

#[test]
fn plain_shp_with_sidecar_bundle_imports_and_kml_and_geojson_work() {
    let shp = polygon_shapefile(&[vec![square(110.0, 30.0, 111.0, 31.0)]]);
    let layer = import_map_vector_layer(
        "lake.shp",
        &shp,
        &[("lake.dbf".to_owned(), dbf("lake_name", &["Lake A"]))],
    )
    .expect("shp with sidecar bundle imports");
    assert_eq!(layer["total_features"], json!(1));
    assert_eq!(
        layer["geojson"]["features"][0]["properties"]["lake_name"],
        json!("Lake A")
    );

    let kml = br#"<kml><Document><Placemark><name>R1</name><Polygon><outerBoundaryIs><LinearRing><coordinates>110,30 111,30 111,31 110,31 110,30</coordinates></LinearRing></outerBoundaryIs></Polygon></Placemark></Document></kml>"#;
    let layer = import_map_vector_layer("reach.kml", kml, &[]).expect("kml imports");
    assert_eq!(layer["total_features"], json!(1));
    assert_eq!(
        layer["geojson"]["features"][0]["geometry"]["type"],
        json!("Polygon")
    );

    let geojson: Value = json!({
        "type": "FeatureCollection",
        "features": [
            {
                "type": "Feature",
                "properties": { "lake_name": "Lake GJ" },
                "geometry": { "type": "Polygon", "coordinates": [[[110.0, 30.0], [111.0, 30.0], [111.0, 31.0], [110.0, 31.0], [110.0, 30.0]]] }
            }
        ]
    });
    let bytes = serde_json::to_vec(&geojson).expect("geojson bytes");
    let layer = import_map_vector_layer("lake.geojson", &bytes, &[]).expect("geojson imports");
    assert_eq!(layer["total_features"], json!(1));
    assert_eq!(layer["display_field"], json!("lake_name"));
}

#[test]
fn unsupported_archive_without_vector_members_fails_closed() {
    let archive = zip(&[("readme.txt", b"no vectors here")]);
    let error = import_map_vector_layer("empty.zip", &archive, &[]).expect_err("must fail");
    let rendered = format!("{error:?}");
    assert!(
        rendered.contains("ZIP") || rendered.contains("AoiFormatUnsupported"),
        "unexpected error: {rendered}"
    );
}
