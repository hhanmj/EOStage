use super::runtime::NativeGisRuntime;
use super::{NativeGisError, NativeGisErrorCode};
use flate2::read::DeflateDecoder;
use quick_xml::events::Event;
use quick_xml::Reader;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::ffi::CString;
use std::io::Read;
use std::os::raw::{c_char, c_int, c_void};
use std::path::Path;

const MAX_AOI_BYTES: usize = 64 * 1024 * 1024;
const MAX_AOI_FEATURES: usize = 500;

pub fn import_vector(
    file_name: &str,
    bytes: &[u8],
    bundle: &[(String, Vec<u8>)],
) -> Result<Value, NativeGisError> {
    import_vector_with_runtime(None, file_name, bytes, bundle)
}

pub(crate) fn import_vector_with_runtime(
    runtime: Option<&NativeGisRuntime>,
    file_name: &str,
    bytes: &[u8],
    bundle: &[(String, Vec<u8>)],
) -> Result<Value, NativeGisError> {
    if bytes.len() > MAX_AOI_BYTES {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "AOI 文件超过应用边界",
        ));
    }
    let extension = Path::new(file_name)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let value = match extension.as_str() {
        "geojson" | "json" | "geojsonl" => parse_geojson(bytes)?,
        "kml" => parse_kml(bytes)?,
        "kmz" => parse_kmz(bytes)?,
        "shp" => {
            let shp = if bytes.is_empty() {
                bundle_bytes(bundle, ".shp").ok_or_else(|| {
                    error(
                        NativeGisErrorCode::AoiGeometryInvalid,
                        "Shapefile 主文件内容缺失",
                    )
                })?
            } else {
                bytes.to_vec()
            };
            let stem = Path::new(file_name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            let dbf = bundle_bytes_for_stem(bundle, stem, ".dbf")
                .or_else(|| bundle_bytes(bundle, ".dbf"));
            let prj = bundle_bytes_for_stem(bundle, stem, ".prj")
                .or_else(|| bundle_bytes(bundle, ".prj"));
            let mut value = parse_shapefile(&shp, dbf.as_deref())?;
            validate_shapefile_crs(runtime, &mut value, prj.as_deref())?;
            value
        }
        "zip" => parse_zip_vector(runtime, bytes)?,
        _ => {
            return Err(error(
                NativeGisErrorCode::AoiFormatUnsupported,
                "AOI 只支持 GeoJSON、JSON、Shapefile (.shp 或 .zip)、KML 或 KMZ",
            ))
        }
    };
    build_preview(value, file_name)
}

fn error(code: NativeGisErrorCode, reason: impl Into<String>) -> NativeGisError {
    NativeGisError::contract(code, reason)
}

fn bundle_bytes(bundle: &[(String, Vec<u8>)], suffix: &str) -> Option<Vec<u8>> {
    bundle.iter().find_map(|(name, bytes)| {
        (Path::new(name)
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|extension| {
                extension.eq_ignore_ascii_case(suffix.trim_start_matches('.'))
            }))
        .then(|| bytes.clone())
    })
}

fn bundle_bytes_for_stem(
    bundle: &[(String, Vec<u8>)],
    stem: &str,
    suffix: &str,
) -> Option<Vec<u8>> {
    if stem.is_empty() {
        return None;
    }
    let ext = suffix.trim_start_matches('.');
    bundle.iter().find_map(|(name, bytes)| {
        let p = Path::new(name);
        let same_stem = p
            .file_stem()
            .and_then(|v| v.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case(stem));
        let same_ext = p
            .extension()
            .and_then(|v| v.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case(ext));
        (same_stem && same_ext).then(|| bytes.clone())
    })
}

fn parse_geojson(bytes: &[u8]) -> Result<Value, NativeGisError> {
    let text = std::str::from_utf8(bytes).map_err(|_| {
        error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "AOI JSON 不是有效 UTF-8",
        )
    })?;
    let value: Value = serde_json::from_str(text)
        .map_err(|_| error(NativeGisErrorCode::AoiGeometryInvalid, "AOI JSON 无法解析"))?;
    let (_, mut features) = feature_collection(&value)?;
    for feature in &mut features {
        normalize_geojson_polygon_rings(feature)?;
    }
    Ok(json!({ "type": "FeatureCollection", "features": features }))
}

fn normalize_zero(value: f64) -> f64 {
    if value == 0.0 {
        0.0
    } else {
        value
    }
}

fn push_deduped_point(coords: &mut Vec<[f64; 2]>, x: f64, y: f64) {
    let point = [normalize_zero(x), normalize_zero(y)];
    if coords.last() != Some(&point) {
        coords.push(point);
    }
}

fn finalize_closed_ring(
    mut coords: Vec<[f64; 2]>,
    min_error: &str,
) -> Result<Vec<Value>, NativeGisError> {
    if let (Some(first), Some(last)) = (coords.first().copied(), coords.last().copied()) {
        if first != last {
            coords.push(first);
        }
    }
    if coords.len() < 4 {
        return Err(error(NativeGisErrorCode::AoiGeometryInvalid, min_error));
    }
    Ok(coords.into_iter().map(|[x, y]| json!([x, y])).collect())
}

fn normalize_geojson_ring(ring: &mut Value) -> Result<(), NativeGisError> {
    let Some(points) = ring.as_array() else {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "GeoJSON Polygon ring 无效",
        ));
    };
    let mut normalized: Vec<Value> = Vec::with_capacity(points.len());
    let mut last_xy: Option<[f64; 2]> = None;
    for point in points {
        let Some(coords) = point.as_array() else {
            return Err(error(
                NativeGisErrorCode::AoiGeometryInvalid,
                "GeoJSON Polygon 坐标无效",
            ));
        };
        if coords.len() < 2 {
            return Err(error(
                NativeGisErrorCode::AoiGeometryInvalid,
                "GeoJSON Polygon 坐标无效",
            ));
        }
        let mut parsed_ordinates: Vec<f64> = Vec::with_capacity(coords.len());
        for ordinate in coords {
            let Some(val) = ordinate.as_f64() else {
                return Err(error(
                    NativeGisErrorCode::AoiGeometryInvalid,
                    "GeoJSON Polygon 坐标无效",
                ));
            };
            if !val.is_finite() {
                return Err(error(
                    NativeGisErrorCode::AoiGeometryInvalid,
                    "GeoJSON Polygon 坐标不是有限数值",
                ));
            }
            parsed_ordinates.push(normalize_zero(val));
        }
        let xy = [parsed_ordinates[0], parsed_ordinates[1]];
        if last_xy == Some(xy) {
            continue;
        }
        last_xy = Some(xy);
        let entry = parsed_ordinates.into_iter().map(|v| json!(v)).collect();
        normalized.push(Value::Array(entry));
    }
    if normalized.len() < 4 {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "GeoJSON Polygon ring 点数不足",
        ));
    }
    *ring = Value::Array(normalized);
    Ok(())
}

fn normalize_geojson_polygon_coords(coords: &mut Value) -> Result<(), NativeGisError> {
    let Some(rings) = coords.as_array_mut() else {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "GeoJSON Polygon 坐标无效",
        ));
    };
    if rings.is_empty() {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "GeoJSON Polygon 缺少外环",
        ));
    }
    for ring in rings {
        normalize_geojson_ring(ring)?;
    }
    Ok(())
}

/// Normalize `-0.0` to `0.0` and collapse consecutive duplicate vertices in
/// GeoJSON Polygon/MultiPolygon rings (including inside Feature,
/// FeatureCollection, and GeometryCollection wrappers). Preserves GeoJSON
/// closed-ring validation and fails closed with `AOI_GEOMETRY_INVALID` for
/// non-finite coordinates or rings that collapse below four vertices.
pub fn normalize_geojson_polygon_rings(value: &mut Value) -> Result<(), NativeGisError> {
    let Some(kind) = value.get("type").and_then(Value::as_str).map(str::to_owned) else {
        return Ok(());
    };
    match kind.as_str() {
        "FeatureCollection" => {
            if let Some(features) = value.get_mut("features").and_then(Value::as_array_mut) {
                for feature in features {
                    normalize_geojson_polygon_rings(feature)?;
                }
            }
        }
        "Feature" => {
            if let Some(geometry) = value.get_mut("geometry") {
                normalize_geojson_polygon_rings(geometry)?;
            }
        }
        "GeometryCollection" => {
            if let Some(geometries) = value.get_mut("geometries").and_then(Value::as_array_mut) {
                for geometry in geometries {
                    normalize_geojson_polygon_rings(geometry)?;
                }
            }
        }
        "Polygon" => {
            if let Some(coords) = value.get_mut("coordinates") {
                normalize_geojson_polygon_coords(coords)?;
            }
        }
        "MultiPolygon" => {
            if let Some(polygons) = value.get_mut("coordinates").and_then(Value::as_array_mut) {
                for polygon in polygons {
                    normalize_geojson_polygon_coords(polygon)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn json_features(value: &Value) -> Vec<Value> {
    match value.get("type").and_then(Value::as_str) {
        Some("FeatureCollection") => value
            .get("features")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        Some("Feature") => vec![value.clone()],
        Some("Polygon") | Some("MultiPolygon") | Some("GeometryCollection") => vec![json!({
            "type": "Feature",
            "properties": {},
            "geometry": value,
        })],
        _ => Vec::new(),
    }
}

fn geometry_of(feature: &Value) -> Option<&Value> {
    if feature.get("type").and_then(Value::as_str) == Some("Feature") {
        feature.get("geometry")
    } else {
        Some(feature)
    }
}

fn polygonal_geometry(value: &Value) -> bool {
    match value.get("type").and_then(Value::as_str) {
        Some("Polygon") => polygon_coordinates_valid(value.get("coordinates")),
        Some("MultiPolygon") => value
            .get("coordinates")
            .and_then(Value::as_array)
            .is_some_and(|items| {
                !items.is_empty()
                    && items
                        .iter()
                        .all(|coordinates| polygon_coordinates_valid(Some(coordinates)))
            }),
        Some("GeometryCollection") => value
            .get("geometries")
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().any(polygonal_geometry)),
        _ => false,
    }
}

fn polygon_coordinates_valid(value: Option<&Value>) -> bool {
    let Some(Value::Array(rings)) = value else {
        return false;
    };
    !rings.is_empty()
        && rings.iter().all(|ring| {
            let Some(points) = ring.as_array() else {
                return false;
            };
            points.len() >= 4
                && points.iter().all(|point| {
                    point.as_array().is_some_and(|point| {
                        point.len() >= 2
                            && finite_number(point[0].as_f64())
                            && finite_number(point[1].as_f64())
                    })
                })
        })
}

fn finite_number(value: Option<f64>) -> bool {
    value.is_some_and(f64::is_finite)
}

fn feature_collection(value: &Value) -> Result<(Value, Vec<Value>), NativeGisError> {
    let features = json_features(value);
    if features.is_empty() || features.len() > MAX_AOI_FEATURES {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "AOI 只接受有限数量的 Polygon、MultiPolygon 或 FeatureCollection",
        ));
    }
    if features
        .iter()
        .any(|feature| geometry_of(feature).is_none_or(|geometry| !polygonal_geometry(geometry)))
    {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "AOI 中存在无效或非面几何",
        ));
    }
    Ok((value.clone(), features))
}

fn collect_points(value: &Value, points: &mut Vec<(f64, f64)>) {
    match value {
        Value::Array(items) if items.len() >= 2 && items[0].is_number() && items[1].is_number() => {
            if let (Some(x), Some(y)) = (items[0].as_f64(), items[1].as_f64()) {
                if x.is_finite() && y.is_finite() {
                    points.push((x, y));
                } else {
                    items.iter().for_each(|item| collect_points(item, points));
                }
            } else {
                items.iter().for_each(|item| collect_points(item, points));
            }
        }
        Value::Array(items) => items.iter().for_each(|item| collect_points(item, points)),
        Value::Object(items) => items.values().for_each(|item| collect_points(item, points)),
        _ => {}
    }
}

fn bbox_for_geometry(value: &Value) -> Option<[f64; 4]> {
    let mut points = Vec::new();
    collect_points(value, &mut points);
    let (first_x, first_y) = points.first().copied()?;
    let mut bbox = [first_x, first_y, first_x, first_y];
    for (x, y) in points.into_iter().skip(1) {
        bbox[0] = bbox[0].min(x);
        bbox[1] = bbox[1].min(y);
        bbox[2] = bbox[2].max(x);
        bbox[3] = bbox[3].max(y);
    }
    (bbox[0] < bbox[2] && bbox[1] < bbox[3]).then_some(bbox)
}

fn bbox_value(bbox: [f64; 4]) -> Value {
    json!({
        "west": bbox[0],
        "south": bbox[1],
        "east": bbox[2],
        "north": bbox[3],
        "crs": "EPSG:4326"
    })
}

fn feature_name(feature: &Value, display_field: Option<&str>, index: usize) -> String {
    feature
        .get("properties")
        .and_then(Value::as_object)
        .and_then(|properties| {
            display_field
                .and_then(|field| properties.get(field))
                .and_then(Value::as_str)
        })
        .filter(|value| !value.trim().is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("AOI 要素 {}", index + 1))
}

fn build_preview(value: Value, file_name: &str) -> Result<Value, NativeGisError> {
    let (geojson, features) = feature_collection(&value)?;
    let mut fields = BTreeSet::new();
    for feature in &features {
        if let Some(properties) = feature.get("properties").and_then(Value::as_object) {
            fields.extend(properties.keys().cloned());
        }
    }
    let display_field = ["name", "名称"]
        .into_iter()
        .find(|field| fields.contains(*field))
        .map(ToOwned::to_owned)
        .or_else(|| fields.iter().next().cloned());
    let preview_features = features
        .iter()
        .enumerate()
        .map(|(index, feature)| {
            let geometry = geometry_of(feature).unwrap_or(&Value::Null);
            let feature_id = feature
                .get("id")
                .map(|id| id.as_str().map(ToOwned::to_owned).unwrap_or_else(|| id.to_string()))
                .unwrap_or_else(|| index.to_string());
            json!({
                "id": feature_id,
                "index": index + 1,
                "source_index": index,
                "name": feature_name(feature, display_field.as_deref(), index),
                "area_km2": Value::Null,
                "bbox": bbox_for_geometry(geometry).map(bbox_value),
                "properties": feature.get("properties").cloned().filter(Value::is_object).unwrap_or_else(|| json!({})),
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "ok": true,
        "path": file_name,
        "file_name": file_name,
        "source_kind": "content",
        "geojson": geojson,
        "total_features": features.len(),
        "feature_preview_limit": MAX_AOI_FEATURES,
        "features_truncated": false,
        "fields": fields.into_iter().collect::<Vec<_>>(),
        "display_field": display_field,
        "features": preview_features,
    }))
}

fn validate_shapefile_crs(
    runtime: Option<&NativeGisRuntime>,
    value: &mut Value,
    prj: Option<&[u8]>,
) -> Result<(), NativeGisError> {
    let initial_coordinates_are_lonlat = coordinates_are_lonlat(value);
    let Some(prj) = prj else {
        if initial_coordinates_are_lonlat {
            return Ok(());
        }
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "Shapefile 坐标超出经纬度范围且缺少同名 .prj，无法安全转换",
        ));
    };
    let prj_text = String::from_utf8_lossy(prj);
    // A projected WKT can contain `WGS_1984` in its name/geographic datum
    // while its coordinates are still metres. Never use that substring as a
    // reason to skip reprojection. Standard projections use the built-in
    // dependency-free inverse formulas; uncommon CRSs fall back to native PROJ.
    if !super::vector_projection::try_transform_geojson_with_wkt(value, &prj_text)
        .map_err(|reason| error(NativeGisErrorCode::AoiGeometryInvalid, reason))?
    {
        let Some(runtime) = runtime else {
            return Err(error(
                NativeGisErrorCode::GisEngineUnavailable,
                "Shapefile .prj 需要产品自带 PROJ 坐标转换 runtime",
            ));
        };
        transform_shapefile_geometry(runtime, value, prj)?;
    }
    if coordinates_are_lonlat(value) {
        Ok(())
    } else {
        Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "Shapefile .prj 转换后的坐标超出经纬度范围",
        ))
    }
}

fn coordinates_are_lonlat(value: &Value) -> bool {
    value
        .get("features")
        .and_then(Value::as_array)
        .is_some_and(|features| {
            features.iter().all(|feature| {
                let mut points = Vec::new();
                geometry_of(feature)
                    .map(|geometry| collect_points(geometry, &mut points))
                    .is_some()
                    && !points.is_empty()
                    && points
                        .iter()
                        .all(|(x, y)| (-180.0..=180.0).contains(x) && (-90.0..=90.0).contains(y))
            })
        })
}

type ProjContext = *mut c_void;
type ProjObject = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct ProjCoord {
    x: f64,
    y: f64,
    z: f64,
    t: f64,
}

type ProjCreateCrsToCrs =
    unsafe extern "C" fn(ProjContext, *const c_char, *const c_char, *const c_void) -> ProjObject;
type ProjNormalizeForVisualization = unsafe extern "C" fn(ProjContext, ProjObject) -> ProjObject;
type ProjDestroy = unsafe extern "C" fn(ProjObject) -> ProjObject;
type ProjTrans = unsafe extern "C" fn(ProjObject, c_int, ProjCoord) -> ProjCoord;

const PJ_FWD: c_int = 1;

fn transform_shapefile_geometry(
    runtime: &NativeGisRuntime,
    value: &mut Value,
    prj: &[u8],
) -> Result<(), NativeGisError> {
    let source = CString::new(prj).map_err(|_| {
        error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "Shapefile .prj 包含无效字符串",
        )
    })?;
    let target = CString::new("EPSG:4326").expect("static EPSG target");
    transform_geojson_cstr_with_proj(runtime, value, &source, &target, "Shapefile .prj")
}

pub(crate) fn transform_geojson_value_with_proj(
    runtime: &NativeGisRuntime,
    value: &mut Value,
    src_crs: &str,
    dst_crs: &str,
) -> Result<(), NativeGisError> {
    let source = CString::new(src_crs.trim()).map_err(|_| {
        error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "源坐标系定义包含无效空字符",
        )
    })?;
    let target = CString::new(dst_crs.trim()).map_err(|_| {
        error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "目标坐标系定义包含无效空字符",
        )
    })?;
    transform_geojson_cstr_with_proj(runtime, value, &source, &target, "矢量几何")
}

fn transform_geojson_cstr_with_proj(
    runtime: &NativeGisRuntime,
    value: &mut Value,
    source: &std::ffi::CStr,
    target: &std::ffi::CStr,
    label: &str,
) -> Result<(), NativeGisError> {
    let proj_context = runtime.create_proj_context()?;
    unsafe {
        let create = runtime.proj_symbol::<ProjCreateCrsToCrs>(b"proj_create_crs_to_crs\0")?;
        let destroy = runtime.proj_symbol::<ProjDestroy>(b"proj_destroy\0")?;
        let operation = create(
            proj_context.raw(),
            source.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
        );
        if operation.is_null() {
            return Err(error(
                NativeGisErrorCode::AoiGeometryInvalid,
                format!("{label}无法建立 PROJ 坐标转换"),
            ));
        }
        let normalize = runtime
            .proj_symbol::<ProjNormalizeForVisualization>(b"proj_normalize_for_visualization\0")?;
        let normalized = normalize(proj_context.raw(), operation);
        let transform = if normalized.is_null() {
            operation
        } else {
            destroy(operation);
            normalized
        };
        let trans = runtime.proj_symbol::<ProjTrans>(b"proj_trans\0")?;
        let res = transform_coordinate_arrays(value, transform, *trans);
        destroy(transform);
        res
    }
}

fn transform_coordinate_arrays(
    value: &mut Value,
    transform: ProjObject,
    trans: ProjTrans,
) -> Result<(), NativeGisError> {
    match value {
        Value::Array(items) if items.len() >= 2 && items[0].is_number() && items[1].is_number() => {
            let x = items[0].as_f64().ok_or_else(|| {
                error(
                    NativeGisErrorCode::AoiGeometryInvalid,
                    "Shapefile X 坐标不是有限数值",
                )
            })?;
            let y = items[1].as_f64().ok_or_else(|| {
                error(
                    NativeGisErrorCode::AoiGeometryInvalid,
                    "Shapefile Y 坐标不是有限数值",
                )
            })?;
            let z = items.get(2).and_then(Value::as_f64).unwrap_or(0.0);
            let output = unsafe { trans(transform, PJ_FWD, ProjCoord { x, y, z, t: 0.0 }) };
            if !output.x.is_finite() || !output.y.is_finite() {
                return Err(error(
                    NativeGisErrorCode::AoiGeometryInvalid,
                    "PROJ 转换返回了无效坐标",
                ));
            }
            items[0] = json!(output.x);
            items[1] = json!(output.y);
        }
        Value::Array(items) => {
            for item in items {
                transform_coordinate_arrays(item, transform, trans)?;
            }
        }
        Value::Object(object) => {
            if let Some(features) = object.get_mut("features").and_then(Value::as_array_mut) {
                for feature in features {
                    transform_coordinate_arrays(feature, transform, trans)?;
                }
            } else if let Some(geometries) =
                object.get_mut("geometries").and_then(Value::as_array_mut)
            {
                for geometry in geometries {
                    transform_coordinate_arrays(geometry, transform, trans)?;
                }
            } else if let Some(geometry) = object.get_mut("geometry") {
                transform_coordinate_arrays(geometry, transform, trans)?;
            } else if let Some(coordinates) = object.get_mut("coordinates") {
                transform_coordinate_arrays(coordinates, transform, trans)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn parse_kml(bytes: &[u8]) -> Result<Value, NativeGisError> {
    let mut reader = Reader::from_reader(bytes);
    let mut buffer = Vec::new();
    let mut polygon_depth = 0usize;
    let mut outer_depth = 0usize;
    let mut inner_depth = 0usize;
    let mut outer_has_coords = false;
    let mut inner_has_coords = false;
    let mut placemark_depth = 0usize;
    let mut capture_name = false;
    let mut name_text = String::new();
    let mut placemark_name = None;
    let mut polygon_rings: Vec<Vec<Value>> = Vec::new();
    let mut polygon_properties = json!({});
    let mut coordinates = false;
    let mut text = String::new();
    let mut features = Vec::new();
    loop {
        match reader.read_event_into(&mut buffer) {
            Ok(Event::Start(event)) => match local_name(event.name().as_ref()) {
                b"Placemark" => {
                    placemark_depth += 1;
                    placemark_name = None;
                }
                b"name" if placemark_depth > 0 => {
                    capture_name = true;
                    name_text.clear();
                }
                b"Polygon" => polygon_depth += 1,
                b"outerBoundaryIs" if polygon_depth > 0 => {
                    outer_depth += 1;
                    outer_has_coords = false;
                }
                b"innerBoundaryIs" if polygon_depth > 0 => {
                    inner_depth += 1;
                    inner_has_coords = false;
                }
                b"coordinates" if polygon_depth > 0 && (outer_depth > 0 || inner_depth > 0) => {
                    coordinates = true;
                    text.clear();
                }
                _ => {}
            },
            Ok(Event::Empty(event)) => match local_name(event.name().as_ref()) {
                b"coordinates" if polygon_depth > 0 && (outer_depth > 0 || inner_depth > 0) => {
                    return Err(error(
                        NativeGisErrorCode::AoiGeometryInvalid,
                        "KML Polygon coordinates 为空",
                    ));
                }
                b"outerBoundaryIs" | b"innerBoundaryIs" if polygon_depth > 0 => {
                    return Err(error(
                        NativeGisErrorCode::AoiGeometryInvalid,
                        "KML Polygon boundary 为空",
                    ));
                }
                _ => {}
            },
            Ok(Event::Text(event)) if coordinates || capture_name => {
                if coordinates {
                    text.push_str(&String::from_utf8_lossy(event.as_ref()));
                } else {
                    name_text.push_str(&String::from_utf8_lossy(event.as_ref()));
                }
            }
            Ok(Event::CData(event)) if coordinates || capture_name => {
                if coordinates {
                    text.push_str(&String::from_utf8_lossy(event.as_ref()));
                } else {
                    name_text.push_str(&String::from_utf8_lossy(event.as_ref()));
                }
            }
            Ok(Event::End(event)) => match local_name(event.name().as_ref()) {
                b"name" if capture_name => {
                    let value = name_text.trim();
                    if !value.is_empty() {
                        placemark_name = Some(value.to_owned());
                    }
                    capture_name = false;
                    name_text.clear();
                }
                b"coordinates" if coordinates => {
                    let ring = parse_kml_coordinates(&text)?;
                    polygon_properties = placemark_name
                        .as_ref()
                        .map(|name| json!({"name": name}))
                        .unwrap_or_else(|| json!({}));
                    polygon_rings.push(ring);
                    if outer_depth > 0 {
                        outer_has_coords = true;
                    }
                    if inner_depth > 0 {
                        inner_has_coords = true;
                    }
                    coordinates = false;
                    text.clear();
                }
                b"outerBoundaryIs" if outer_depth > 0 => {
                    outer_depth -= 1;
                    if outer_depth == 0 && !outer_has_coords {
                        return Err(error(
                            NativeGisErrorCode::AoiGeometryInvalid,
                            "KML Polygon 外环缺少 coordinates",
                        ));
                    }
                }
                b"innerBoundaryIs" if inner_depth > 0 => {
                    inner_depth -= 1;
                    if inner_depth == 0 && !inner_has_coords {
                        return Err(error(
                            NativeGisErrorCode::AoiGeometryInvalid,
                            "KML Polygon 内环缺少 coordinates",
                        ));
                    }
                }
                b"Polygon" if polygon_depth > 0 => {
                    polygon_depth -= 1;
                    if !polygon_rings.is_empty() {
                        features.push(json!({
                            "type": "Feature",
                            "properties": polygon_properties,
                            "geometry": {"type": "Polygon", "coordinates": std::mem::take(&mut polygon_rings).into_iter().map(Value::Array).collect::<Vec<_>>()}
                        }));
                    }
                    polygon_properties = json!({});
                }
                b"Placemark" if placemark_depth > 0 => placemark_depth -= 1,
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(_) => {
                return Err(error(
                    NativeGisErrorCode::AoiGeometryInvalid,
                    "KML XML 无法解析",
                ))
            }
            _ => {}
        }
        buffer.clear();
    }
    if features.is_empty() {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "KML 不包含 Polygon 几何",
        ));
    }
    Ok(json!({ "type": "FeatureCollection", "features": features }))
}

fn local_name(value: &[u8]) -> &[u8] {
    value.rsplit(|byte| *byte == b':').next().unwrap_or(value)
}

fn parse_kml_coordinates(value: &str) -> Result<Vec<Value>, NativeGisError> {
    let mut coords: Vec<[f64; 2]> = Vec::new();
    for item in value.split_whitespace() {
        let fields: Vec<&str> = item.split(',').collect();
        if fields.len() < 2 {
            return Err(error(
                NativeGisErrorCode::AoiGeometryInvalid,
                "KML coordinates 无效",
            ));
        }
        let mut parsed = Vec::with_capacity(fields.len());
        for field in fields {
            let Ok(number) = field.parse::<f64>() else {
                return Err(error(
                    NativeGisErrorCode::AoiGeometryInvalid,
                    "KML coordinates 无效",
                ));
            };
            if !number.is_finite() {
                return Err(error(
                    NativeGisErrorCode::AoiGeometryInvalid,
                    "KML coordinates 不是有限数值",
                ));
            }
            parsed.push(number);
        }
        push_deduped_point(&mut coords, parsed[0], parsed[1]);
    }
    finalize_closed_ring(coords, "KML Polygon ring 点数不足")
}

fn parse_kmz(bytes: &[u8]) -> Result<Value, NativeGisError> {
    let entries = read_zip_entries(bytes, "KMZ")?;
    let kml = entries
        .iter()
        .find(|(name, _)| {
            Path::new(name)
                .file_name()
                .and_then(|v| v.to_str())
                .is_some_and(|v| v.eq_ignore_ascii_case("doc.kml"))
        })
        .or_else(|| {
            entries
                .iter()
                .find(|(name, _)| name.to_ascii_lowercase().ends_with(".kml"))
        })
        .map(|(_, data)| data.clone())
        .ok_or_else(|| error(NativeGisErrorCode::AoiGeometryInvalid, "KMZ 不包含 KML"))?;
    parse_kml(&kml)
}

fn parse_zip_vector(
    runtime: Option<&NativeGisRuntime>,
    bytes: &[u8],
) -> Result<Value, NativeGisError> {
    let entries = read_zip_entries(bytes, "ZIP")?;
    if let Some((shp_name, shp_bytes)) = entries
        .iter()
        .find(|(name, _)| name.to_ascii_lowercase().ends_with(".shp"))
    {
        let stem = Path::new(shp_name)
            .file_stem()
            .and_then(|v| v.to_str())
            .unwrap_or_default();
        let dbf = bundle_bytes_for_stem(&entries, stem, ".dbf")
            .or_else(|| bundle_bytes(&entries, ".dbf"));
        let prj = bundle_bytes_for_stem(&entries, stem, ".prj")
            .or_else(|| bundle_bytes(&entries, ".prj"));
        let mut value = parse_shapefile(shp_bytes, dbf.as_deref())?;
        validate_shapefile_crs(runtime, &mut value, prj.as_deref())?;
        return Ok(value);
    }
    if let Some((_, kml_bytes)) = entries
        .iter()
        .find(|(name, _)| {
            Path::new(name)
                .file_name()
                .and_then(|v| v.to_str())
                .is_some_and(|v| v.eq_ignore_ascii_case("doc.kml"))
        })
        .or_else(|| {
            entries
                .iter()
                .find(|(name, _)| name.to_ascii_lowercase().ends_with(".kml"))
        })
    {
        return parse_kml(kml_bytes);
    }
    if let Some((_, gj_bytes)) = entries.iter().find(|(name, _)| {
        let lower = name.to_ascii_lowercase();
        lower.ends_with(".geojson") || lower.ends_with(".json") || lower.ends_with(".geojsonl")
    }) {
        return parse_geojson(gj_bytes);
    }
    Err(error(
        NativeGisErrorCode::AoiFormatUnsupported,
        "ZIP 压缩包内未包含有效的 Shapefile (.shp)、KML 或 GeoJSON 文件",
    ))
}

fn read_zip_entries(bytes: &[u8], label: &str) -> Result<Vec<(String, Vec<u8>)>, NativeGisError> {
    const EOCD: u32 = 0x0605_4b50;
    const CENTRAL: u32 = 0x0201_4b50;
    const LOCAL: u32 = 0x0403_4b50;
    const MAX_ZIP_ENTRIES: usize = 512;
    const MAX_TOTAL_UNCOMPRESSED: usize = MAX_AOI_BYTES * 2;

    let start = bytes.len().saturating_sub(65_557);
    let eocd = (start..bytes.len().saturating_sub(3))
        .rev()
        .find(|offset| read_u32(bytes, *offset) == Some(EOCD))
        .ok_or_else(|| {
            error(
                NativeGisErrorCode::AoiGeometryInvalid,
                format!("{label} 不是有效 ZIP"),
            )
        })?;
    let comment_len = read_u16(bytes, eocd + 20).unwrap_or(0) as usize;
    if eocd + 22 + comment_len != bytes.len() {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            format!("{label} ZIP 结束记录不完整"),
        ));
    }
    let count = (read_u16(bytes, eocd + 10).unwrap_or(0) as usize).min(MAX_ZIP_ENTRIES);
    let central_size = read_u32(bytes, eocd + 12).unwrap_or(0) as usize;
    let central_offset = read_u32(bytes, eocd + 16).unwrap_or(0) as usize;
    let central_end = central_offset.saturating_add(central_size);
    if central_end > bytes.len() {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            format!("{label} ZIP 目录损坏"),
        ));
    }
    let mut entries = Vec::new();
    let mut total_uncompressed = 0usize;
    let mut cursor = central_offset;
    for _ in 0..count {
        if read_u32(bytes, cursor) != Some(CENTRAL) || cursor + 46 > central_end {
            break;
        }
        let method = read_u16(bytes, cursor + 10).unwrap_or(u16::MAX);
        let compressed_size = read_u32(bytes, cursor + 20).unwrap_or(0) as usize;
        let uncompressed_size = read_u32(bytes, cursor + 24).unwrap_or(0) as usize;
        let name_len = read_u16(bytes, cursor + 28).unwrap_or(0) as usize;
        let extra_len = read_u16(bytes, cursor + 30).unwrap_or(0) as usize;
        let comment_len = read_u16(bytes, cursor + 32).unwrap_or(0) as usize;
        let local_offset = read_u32(bytes, cursor + 42).unwrap_or(0) as usize;
        let name_start = cursor + 46;
        let name_end = name_start.saturating_add(name_len);
        let next = name_end
            .saturating_add(extra_len)
            .saturating_add(comment_len);
        if next > central_end {
            break;
        }
        let name = String::from_utf8_lossy(&bytes[name_start..name_end]).to_string();
        cursor = next;

        let base_name = Path::new(&name)
            .file_name()
            .and_then(|v| v.to_str())
            .unwrap_or("");
        if name.ends_with('/') || name.starts_with("__MACOSX/") || base_name.starts_with("._") {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        let wanted = lower.ends_with(".shp")
            || lower.ends_with(".dbf")
            || lower.ends_with(".prj")
            || lower.ends_with(".cpg")
            || lower.ends_with(".kml")
            || lower.ends_with(".geojson")
            || lower.ends_with(".json");
        if !wanted {
            continue;
        }
        if uncompressed_size > MAX_AOI_BYTES
            || total_uncompressed.saturating_add(uncompressed_size) > MAX_TOTAL_UNCOMPRESSED
            || read_u32(bytes, local_offset) != Some(LOCAL)
        {
            return Err(error(
                NativeGisErrorCode::AoiGeometryInvalid,
                format!("{label} 矢量条目大小超限或文件损坏"),
            ));
        }
        let local_name_len = read_u16(bytes, local_offset + 26).unwrap_or(0) as usize;
        let local_extra_len = read_u16(bytes, local_offset + 28).unwrap_or(0) as usize;
        let data_start = local_offset
            .saturating_add(30)
            .saturating_add(local_name_len)
            .saturating_add(local_extra_len);
        let data_end = data_start.saturating_add(compressed_size);
        if data_end > bytes.len() {
            return Err(error(
                NativeGisErrorCode::AoiGeometryInvalid,
                format!("{label} 条目数据损坏"),
            ));
        }
        let compressed = &bytes[data_start..data_end];
        let mut output = Vec::with_capacity(uncompressed_size);
        match method {
            0 => {
                if compressed.len() != uncompressed_size || compressed.len() > MAX_AOI_BYTES {
                    return Err(error(
                        NativeGisErrorCode::AoiGeometryInvalid,
                        format!("{label} 条目实际大小与声明不符或超过上限"),
                    ));
                }
                output.extend_from_slice(compressed);
            }
            8 => {
                // The central directory is untrusted input. Bound the actual
                // decompressor output, not merely its declared size.
                DeflateDecoder::new(compressed)
                    .take(MAX_AOI_BYTES as u64 + 1)
                    .read_to_end(&mut output)
                    .map_err(|_| {
                        error(
                            NativeGisErrorCode::AoiGeometryInvalid,
                            format!("{label} 解压失败"),
                        )
                    })?;
                if output.len() > MAX_AOI_BYTES || output.len() != uncompressed_size {
                    return Err(error(
                        NativeGisErrorCode::AoiGeometryInvalid,
                        format!("{label} 条目实际解压大小与声明不符或超过上限"),
                    ));
                }
            }
            _ => {
                return Err(error(
                    NativeGisErrorCode::AoiFormatUnsupported,
                    format!("{label} 使用了不支持的压缩方法"),
                ))
            }
        }
        total_uncompressed = total_uncompressed.saturating_add(output.len());
        entries.push((name, output));
    }
    Ok(entries)
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    bytes
        .get(offset..offset + 2)
        .map(|value| u16::from_le_bytes([value[0], value[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    bytes
        .get(offset..offset + 4)
        .map(|value| u32::from_le_bytes([value[0], value[1], value[2], value[3]]))
}

fn read_i32_le(bytes: &[u8], offset: usize) -> Option<i32> {
    read_u32(bytes, offset).map(|value| value as i32)
}

fn read_f64_le(bytes: &[u8], offset: usize) -> Option<f64> {
    bytes
        .get(offset..offset + 8)
        .and_then(|value| value.try_into().ok())
        .map(f64::from_le_bytes)
}

fn parse_shapefile(shp: &[u8], dbf: Option<&[u8]>) -> Result<Value, NativeGisError> {
    let magic = shp
        .get(0..4)
        .and_then(|value| value.try_into().ok())
        .map(i32::from_be_bytes);
    if shp.len() < 100 || magic != Some(9994) {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "Shapefile 主文件头无效",
        ));
    }
    let shape_type = read_i32_le(shp, 32).unwrap_or(-1);
    if !matches!(shape_type, 0 | 5 | 15 | 25) {
        return Err(error(
            NativeGisErrorCode::AoiFormatUnsupported,
            "Shapefile 不是 Polygon 类型",
        ));
    }
    let properties = dbf.map(parse_dbf).transpose()?.unwrap_or_default();
    let mut features = Vec::new();
    let mut cursor = 100usize;
    while cursor + 8 <= shp.len() {
        let content_words = shp
            .get(cursor + 4..cursor + 8)
            .and_then(|value| value.try_into().ok())
            .map(u32::from_be_bytes)
            .unwrap_or(0) as usize;
        let start = cursor + 8;
        let end = start.saturating_add(content_words.saturating_mul(2));
        if end > shp.len() {
            return Err(error(
                NativeGisErrorCode::AoiGeometryInvalid,
                "Shapefile 记录被截断",
            ));
        }
        let content = &shp[start..end];
        let record_type = read_i32_le(content, 0).unwrap_or(-1);
        if record_type != 0 {
            if !matches!(record_type, 5 | 15 | 25) {
                return Err(error(
                    NativeGisErrorCode::AoiFormatUnsupported,
                    "Shapefile 记录不是 Polygon 类型",
                ));
            }
            let geometry = parse_polygon_record(content)?;
            let property = properties.get(features.len()).cloned().unwrap_or_default();
            features.push(json!({
                "type": "Feature",
                "id": features.len().to_string(),
                "properties": property,
                "geometry": geometry,
            }));
        }
        cursor = end;
    }
    if features.is_empty() {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "Shapefile 不包含可用 Polygon",
        ));
    }
    Ok(json!({ "type": "FeatureCollection", "features": features }))
}

fn parse_polygon_record(content: &[u8]) -> Result<Value, NativeGisError> {
    let parts = read_i32_le(content, 36).unwrap_or(-1);
    let points = read_i32_le(content, 40).unwrap_or(-1);
    if parts <= 0 || points < 4 {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "Shapefile Polygon 结构无效",
        ));
    }
    let parts = parts as usize;
    let points = points as usize;
    let parts_start = 44usize;
    let points_start = parts_start.saturating_add(parts.saturating_mul(4));
    if points_start.saturating_add(points.saturating_mul(16)) > content.len() {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "Shapefile Polygon 坐标被截断",
        ));
    }
    let mut rings: Vec<Vec<[f64; 2]>> = Vec::with_capacity(parts);
    let mut ring_stats: Vec<([f64; 4], f64)> = Vec::with_capacity(parts);
    let mut starts = Vec::with_capacity(parts);
    for index in 0..parts {
        starts.push(read_i32_le(content, parts_start + index * 4).unwrap_or(-1));
    }
    for index in 0..parts {
        let start = starts[index];
        let end = starts.get(index + 1).copied().unwrap_or(points as i32);
        if start < 0 || end <= start || end as usize > points {
            return Err(error(
                NativeGisErrorCode::AoiGeometryInvalid,
                "Shapefile Polygon ring 范围无效",
            ));
        }
        let mut coords: Vec<[f64; 2]> = Vec::with_capacity((end - start) as usize);
        for point_index in start as usize..end as usize {
            let offset = points_start + point_index * 16;
            let x = read_f64_le(content, offset).ok_or_else(|| {
                error(
                    NativeGisErrorCode::AoiGeometryInvalid,
                    "Shapefile X 坐标无效",
                )
            })?;
            let y = read_f64_le(content, offset + 8).ok_or_else(|| {
                error(
                    NativeGisErrorCode::AoiGeometryInvalid,
                    "Shapefile Y 坐标无效",
                )
            })?;
            if !x.is_finite() || !y.is_finite() {
                return Err(error(
                    NativeGisErrorCode::AoiGeometryInvalid,
                    "Shapefile 坐标不是有限数值",
                ));
            }
            push_deduped_point(&mut coords, x, y);
        }
        if let (Some(first), Some(last)) = (coords.first().copied(), coords.last().copied()) {
            if first != last {
                coords.push(first);
            }
        }
        if coords.len() < 4 {
            return Err(error(
                NativeGisErrorCode::AoiGeometryInvalid,
                "Shapefile Polygon ring 点数不足",
            ));
        }
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        let mut area2 = 0.0;
        for edge in coords.windows(2) {
            let [x1, y1] = edge[0];
            let [x2, y2] = edge[1];
            min_x = min_x.min(x1);
            min_y = min_y.min(y1);
            max_x = max_x.max(x1);
            max_y = max_y.max(y1);
            area2 += x1 * y2 - x2 * y1;
        }
        let last = coords[coords.len() - 1];
        min_x = min_x.min(last[0]);
        min_y = min_y.min(last[1]);
        max_x = max_x.max(last[0]);
        max_y = max_y.max(last[1]);
        ring_stats.push(([min_x, min_y, max_x, max_y], area2.abs() / 2.0));
        rings.push(coords);
    }
    let ring_count = rings.len();
    // Shapefile stores all parts flat. Nesting depth across every containing
    // ring distinguishes exteriors (even) from holes (odd), including islands
    // inside holes. A hole belongs only to its immediate enclosing exterior.
    // Pre-filter strictly by bounding-box point containment (never net signed
    // area, because self-intersecting outer rings can cancel signed area below
    // a genuine interior hole's area) to skip disjoint ray-casts safely.
    let mut depths = vec![0usize; ring_count];
    if ring_count > 1 {
        for index in 0..ring_count {
            let [px, py] = rings[index][0];
            let mut depth = 0usize;
            for other_index in 0..ring_count {
                if other_index == index {
                    continue;
                }
                let [min_x, min_y, max_x, max_y] = ring_stats[other_index].0;
                if px < min_x || px > max_x || py < min_y || py > max_y {
                    continue;
                }
                if point_in_ring_f64(px, py, &rings[other_index]) {
                    depth += 1;
                }
            }
            depths[index] = depth;
        }
    }
    let mut polygon_ring_indices: Vec<(usize, Vec<usize>)> = depths
        .iter()
        .enumerate()
        .filter(|(_, depth)| *depth % 2 == 0)
        .map(|(index, _)| (index, vec![index]))
        .collect();
    let mut orphan_exteriors: Vec<(usize, Vec<usize>)> = Vec::new();
    for (index, &depth) in depths.iter().enumerate() {
        if depth % 2 == 0 {
            continue;
        }
        let [px, py] = rings[index][0];
        let parent = polygon_ring_indices
            .iter()
            .enumerate()
            .filter(|(_, (outer, _))| {
                let [min_x, min_y, max_x, max_y] = ring_stats[*outer].0;
                depths[*outer] < depth
                    && px >= min_x
                    && px <= max_x
                    && py >= min_y
                    && py <= max_y
                    && point_in_ring_f64(px, py, &rings[*outer])
            })
            .max_by(|(_, (left_outer, _)), (_, (right_outer, _))| {
                depths[*left_outer]
                    .cmp(&depths[*right_outer])
                    .then_with(|| {
                        ring_stats[*left_outer]
                            .1
                            .total_cmp(&ring_stats[*right_outer].1)
                    })
            })
            .map(|(position, _)| position);
        if let Some(parent_pos) = parent {
            polygon_ring_indices[parent_pos].1.push(index);
        } else {
            // Dirty topologies (e.g. equal-area mutually enclosing rings or
            // partially overlapping multi-ring parts) can leave an odd-depth
            // ring with no even-depth enclosing exterior. Promote it to a
            // standalone exterior instead of panicking.
            orphan_exteriors.push((index, vec![index]));
        }
    }
    polygon_ring_indices.extend(orphan_exteriors);
    let mut ring_values: Vec<Option<Value>> = rings
        .into_iter()
        .map(|ring| {
            Some(Value::Array(
                ring.into_iter().map(|[x, y]| json!([x, y])).collect(),
            ))
        })
        .collect();
    let polygons: Vec<Vec<Value>> = polygon_ring_indices
        .into_iter()
        .filter_map(|(_, indices)| {
            let rings: Vec<Value> = indices
                .into_iter()
                .filter_map(|idx| ring_values[idx].take())
                .collect();
            (!rings.is_empty()).then_some(rings)
        })
        .collect();
    if polygons.is_empty() {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "Shapefile Polygon 未包含有效环",
        ));
    }
    if polygons.len() == 1 {
        Ok(json!({ "type": "Polygon", "coordinates": polygons.into_iter().next().unwrap() }))
    } else {
        Ok(json!({ "type": "MultiPolygon", "coordinates": polygons }))
    }
}

fn point_in_ring_f64(x: f64, y: f64, ring: &[[f64; 2]]) -> bool {
    let mut inside = false;
    for edge in ring.windows(2) {
        let [x1, y1] = edge[0];
        let [x2, y2] = edge[1];
        if (y1 > y) != (y2 > y) && x < (x2 - x1) * (y - y1) / (y2 - y1) + x1 {
            inside = !inside;
        }
    }
    inside
}

fn parse_dbf(bytes: &[u8]) -> Result<Vec<Map<String, Value>>, NativeGisError> {
    if bytes.len() < 32 {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "DBF 文件头无效",
        ));
    }
    let header_len = read_u16(bytes, 8).unwrap_or(0) as usize;
    let record_len = read_u16(bytes, 10).unwrap_or(0) as usize;
    if header_len < 33 || record_len < 1 || header_len > bytes.len() {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "DBF 字段布局无效",
        ));
    }
    let mut fields = Vec::new();
    let mut cursor = 32usize;
    while cursor + 32 <= header_len && bytes[cursor] != 0x0d {
        let name_end = bytes[cursor..cursor + 11]
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(11);
        let name = String::from_utf8_lossy(&bytes[cursor..cursor + name_end])
            .trim()
            .to_owned();
        let kind = bytes[cursor + 11] as char;
        let length = bytes[cursor + 16] as usize;
        fields.push((name, kind, length));
        cursor += 32;
    }
    let mut records = Vec::new();
    let mut offset = header_len;
    while offset + record_len <= bytes.len() && bytes[offset] != 0x1a {
        if bytes[offset] != b'*' {
            let mut object = Map::new();
            let mut field_offset = offset + 1;
            for (name, kind, length) in &fields {
                let end = field_offset.saturating_add(*length);
                if end > offset + record_len {
                    break;
                }
                let raw = &bytes[field_offset..end];
                object.insert(name.clone(), dbf_value(*kind, raw));
                field_offset = end;
            }
            records.push(object);
        }
        offset += record_len;
    }
    Ok(records)
}

fn dbf_value(kind: char, raw: &[u8]) -> Value {
    let text = String::from_utf8_lossy(raw)
        .trim_matches(|character: char| character.is_whitespace() || character == '\0')
        .to_owned();
    if text.is_empty() {
        return Value::Null;
    }
    match kind {
        'N' | 'F' => text
            .parse::<f64>()
            .map(|value| json!(value))
            .unwrap_or_else(|_| Value::String(text)),
        'L' => Value::Bool(matches!(text.to_ascii_uppercase().as_str(), "Y" | "T")),
        _ => Value::String(text),
    }
}

const MAX_MAP_VECTOR_BYTES: usize = 128 * 1024 * 1024;
const MAX_MAP_VECTOR_UNCOMPRESSED: usize = 256 * 1024 * 1024;
pub const MAX_MAP_VECTOR_FEATURES: usize = 25_000;

/// Import a local vector dataset (`.zip` Shapefile archive, `.shp`, `.kml`, `.kmz`,
/// `.geojson`, `.json`) for Map Workbench layer visualization, supporting Point,
/// MultiPoint, LineString, MultiLineString, Polygon, and MultiPolygon geometries
/// (such as SWOT L2 HR `LakeSP` polygons, `RiverSP_Reach` polylines, and `RiverSP_Node` points).
/// Leaves `import_vector` strictly polygon-only for AOI imports.
pub fn import_map_vector_layer(
    file_name: &str,
    bytes: &[u8],
    bundle: &[(String, Vec<u8>)],
) -> Result<Value, NativeGisError> {
    import_map_vector_layer_with_runtime(None, file_name, bytes, bundle)
}

pub(crate) fn import_map_vector_layer_with_runtime(
    runtime: Option<&NativeGisRuntime>,
    file_name: &str,
    bytes: &[u8],
    bundle: &[(String, Vec<u8>)],
) -> Result<Value, NativeGisError> {
    if bytes.len() > MAX_MAP_VECTOR_BYTES {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "矢量文件超过 128 MB 地图叠加边界",
        ));
    }
    let extension = Path::new(file_name)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let (fc, total_features, truncated) = match extension.as_str() {
        "geojson" | "json" | "geojsonl" => parse_map_geojson(bytes)?,
        "kml" => parse_map_kml(bytes)?,
        "kmz" => parse_map_kmz(bytes)?,
        "shp" => {
            let shp = if bytes.is_empty() {
                bundle_bytes(bundle, ".shp").ok_or_else(|| {
                    error(
                        NativeGisErrorCode::AoiGeometryInvalid,
                        "Shapefile 主文件内容缺失",
                    )
                })?
            } else {
                bytes.to_vec()
            };
            let stem = Path::new(file_name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            let dbf = bundle_bytes_for_stem(bundle, stem, ".dbf")
                .or_else(|| bundle_bytes(bundle, ".dbf"));
            let prj = bundle_bytes_for_stem(bundle, stem, ".prj")
                .or_else(|| bundle_bytes(bundle, ".prj"));
            let (mut fc, total, trunc) = parse_map_shapefile(&shp, dbf.as_deref(), None)?;
            validate_shapefile_crs(runtime, &mut fc, prj.as_deref())?;
            (fc, total, trunc)
        }
        "zip" => parse_zip_map_vector(runtime, bytes)?,
        _ => {
            return Err(error(
                NativeGisErrorCode::AoiFormatUnsupported,
                "地图矢量图层仅支持 GeoJSON、JSON、Shapefile (.shp 或 .zip)、KML 或 KMZ",
            ))
        }
    };
    build_map_vector_preview(fc, file_name, total_features, truncated)
}

fn build_map_vector_preview(
    geojson: Value,
    file_name: &str,
    total_features: usize,
    features_truncated: bool,
) -> Result<Value, NativeGisError> {
    let empty = Vec::new();
    let features = geojson
        .get("features")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    if features.is_empty() {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "矢量文件不包含可用几何要素",
        ));
    }
    let mut fields = BTreeSet::new();
    for feature in features.iter().take(256) {
        if let Some(properties) = feature.get("properties").and_then(Value::as_object) {
            fields.extend(properties.keys().cloned());
        }
    }
    let display_field = [
        "lake_name",
        "river_name",
        "reach_id",
        "node_id",
        "lake_id",
        "name",
        "名称",
    ]
    .into_iter()
    .find(|field| fields.contains(*field))
    .map(ToOwned::to_owned)
    .or_else(|| fields.iter().next().cloned());

    let mut bounds = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let mut has_pts = false;
    for feature in features {
        if let Some(geom) = geometry_of(feature) {
            extend_bounds_from_geometry(geom, &mut bounds, &mut has_pts);
        }
    }
    let [mut global_min_x, mut global_min_y, mut global_max_x, mut global_max_y] = bounds;
    if !has_pts {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "矢量要素缺少有效坐标",
        ));
    }
    const POINT_PAD_DEG: f64 = 0.002;
    if global_min_x == global_max_x {
        global_min_x = (global_min_x - POINT_PAD_DEG).max(-180.0);
        global_max_x = (global_max_x + POINT_PAD_DEG).min(180.0);
    }
    if global_min_y == global_max_y {
        global_min_y = (global_min_y - POINT_PAD_DEG).max(-90.0);
        global_max_y = (global_max_y + POINT_PAD_DEG).min(90.0);
    }
    let overall_bbox = bbox_value([global_min_x, global_min_y, global_max_x, global_max_y]);

    Ok(json!({
        "ok": true,
        "path": file_name,
        "file_name": file_name,
        "source_kind": "content",
        "geojson": geojson,
        "total_features": total_features,
        "rendered_features": features.len(),
        "feature_preview_limit": MAX_MAP_VECTOR_FEATURES,
        "features_truncated": features_truncated,
        "fields": fields.into_iter().collect::<Vec<_>>(),
        "display_field": display_field,
        "bbox": overall_bbox,
        "features": [
            {
                "id": "0",
                "index": 1,
                "source_index": 0,
                "name": file_name,
                "area_km2": Value::Null,
                "bbox": overall_bbox,
                "properties": {},
            }
        ],
    }))
}

fn extend_bounds_from_geometry(geom: &Value, bounds: &mut [f64; 4], has_pts: &mut bool) {
    if geom.get("type").and_then(Value::as_str) == Some("GeometryCollection") {
        if let Some(geoms) = geom.get("geometries").and_then(Value::as_array) {
            for child in geoms {
                extend_bounds_from_geometry(child, bounds, has_pts);
            }
        }
        return;
    }
    if let Some(coords) = geom.get("coordinates") {
        extend_bounds_from_coords(coords, bounds, has_pts);
    }
}

fn extend_bounds_from_coords(val: &Value, bounds: &mut [f64; 4], has_pts: &mut bool) {
    let Some(arr) = val.as_array() else {
        return;
    };
    if arr.len() >= 2 && arr[0].is_number() && arr[1].is_number() {
        if let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64()) {
            if x.is_finite() && y.is_finite() {
                bounds[0] = bounds[0].min(x);
                bounds[1] = bounds[1].min(y);
                bounds[2] = bounds[2].max(x);
                bounds[3] = bounds[3].max(y);
                *has_pts = true;
            }
        }
        return;
    }
    for item in arr {
        extend_bounds_from_coords(item, bounds, has_pts);
    }
}

fn is_valid_any_map_geometry(geom: &Value) -> bool {
    let Some(gtype) = geom.get("type").and_then(Value::as_str) else {
        return false;
    };
    match gtype {
        "Point" => geom
            .get("coordinates")
            .and_then(Value::as_array)
            .is_some_and(|c| {
                c.len() >= 2 && finite_number(c[0].as_f64()) && finite_number(c[1].as_f64())
            }),
        "MultiPoint" | "LineString" => geom
            .get("coordinates")
            .and_then(Value::as_array)
            .is_some_and(|pts| {
                let min_len = if gtype == "LineString" { 2 } else { 1 };
                pts.len() >= min_len
                    && pts.iter().all(|c| {
                        c.as_array().is_some_and(|p| {
                            p.len() >= 2
                                && finite_number(p[0].as_f64())
                                && finite_number(p[1].as_f64())
                        })
                    })
            }),
        "MultiLineString" => geom
            .get("coordinates")
            .and_then(Value::as_array)
            .is_some_and(|lines| {
                !lines.is_empty()
                    && lines.iter().all(|line| {
                        line.as_array().is_some_and(|pts| {
                            pts.len() >= 2
                                && pts.iter().all(|c| {
                                    c.as_array().is_some_and(|p| {
                                        p.len() >= 2
                                            && finite_number(p[0].as_f64())
                                            && finite_number(p[1].as_f64())
                                    })
                                })
                        })
                    })
            }),
        "Polygon" | "MultiPolygon" | "GeometryCollection" => polygonal_geometry(geom),
        _ => false,
    }
}

fn parse_map_geojson(bytes: &[u8]) -> Result<(Value, usize, bool), NativeGisError> {
    let text = std::str::from_utf8(bytes).map_err(|_| {
        error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "GeoJSON 不是有效 UTF-8",
        )
    })?;
    let raw: Value = serde_json::from_str(text)
        .map_err(|_| error(NativeGisErrorCode::AoiGeometryInvalid, "GeoJSON 无法解析"))?;
    let raw_features: Vec<Value> = match raw.get("type").and_then(Value::as_str) {
        Some("FeatureCollection") => raw
            .get("features")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        Some("Feature") => vec![raw],
        Some(_) if is_valid_any_map_geometry(&raw) => vec![json!({
            "type": "Feature",
            "properties": {},
            "geometry": raw,
        })],
        _ => Vec::new(),
    };
    let mut valid = Vec::new();
    let mut total = 0usize;
    for mut feat in raw_features {
        let _ = normalize_geojson_polygon_rings(&mut feat);
        if feat.get("geometry").is_some_and(is_valid_any_map_geometry) {
            total += 1;
            if valid.len() < MAX_MAP_VECTOR_FEATURES {
                valid.push(feat);
            }
        }
    }
    if valid.is_empty() {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "GeoJSON 不包含可用几何要素",
        ));
    }
    let truncated = total > valid.len();
    Ok((
        json!({ "type": "FeatureCollection", "features": valid }),
        total,
        truncated,
    ))
}

fn parse_kml_xy_list(value: &str) -> Result<Vec<[f64; 2]>, NativeGisError> {
    let mut coords: Vec<[f64; 2]> = Vec::new();
    for item in value.split_whitespace() {
        let fields: Vec<&str> = item.split(',').collect();
        if fields.len() < 2 {
            return Err(error(
                NativeGisErrorCode::AoiGeometryInvalid,
                "KML coordinates 无效",
            ));
        }
        let x = fields[0]
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or_else(|| error(NativeGisErrorCode::AoiGeometryInvalid, "KML X 坐标无效"))?;
        let y = fields[1]
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or_else(|| error(NativeGisErrorCode::AoiGeometryInvalid, "KML Y 坐标无效"))?;
        push_deduped_point(&mut coords, x, y);
    }
    Ok(coords)
}

fn parse_map_kml(bytes: &[u8]) -> Result<(Value, usize, bool), NativeGisError> {
    if let Ok(poly_fc) = parse_kml(bytes) {
        let count = poly_fc
            .get("features")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        if count > 0 {
            return Ok((poly_fc, count, false));
        }
    }
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(true);
    let mut buffer = Vec::new();
    let mut features = Vec::new();
    let mut total = 0usize;
    let mut placemark_name: Option<String> = None;
    let mut capture_name = false;
    let mut name_text = String::new();
    let mut geom_tag: Option<&'static str> = None;
    let mut capture_coords = false;
    let mut coord_text = String::new();
    loop {
        match reader.read_event_into(&mut buffer) {
            Ok(Event::Start(ev)) => match local_name(ev.name().as_ref()) {
                b"Placemark" => placemark_name = None,
                b"name" if geom_tag.is_none() => {
                    capture_name = true;
                    name_text.clear();
                }
                b"Point" => geom_tag = Some("Point"),
                b"LineString" => geom_tag = Some("LineString"),
                b"coordinates" if geom_tag.is_some() => {
                    capture_coords = true;
                    coord_text.clear();
                }
                _ => {}
            },
            Ok(Event::Text(ev)) => {
                if capture_coords {
                    coord_text.push_str(&String::from_utf8_lossy(ev.as_ref()));
                } else if capture_name {
                    name_text.push_str(&String::from_utf8_lossy(ev.as_ref()));
                }
            }
            Ok(Event::CData(ev)) => {
                if capture_coords {
                    coord_text.push_str(&String::from_utf8_lossy(ev.as_ref()));
                } else if capture_name {
                    name_text.push_str(&String::from_utf8_lossy(ev.as_ref()));
                }
            }
            Ok(Event::End(ev)) => match local_name(ev.name().as_ref()) {
                b"name" if capture_name => {
                    let trimmed = name_text.trim();
                    if !trimmed.is_empty() {
                        placemark_name = Some(trimmed.to_owned());
                    }
                    capture_name = false;
                }
                b"coordinates" if capture_coords => {
                    let pts = parse_kml_xy_list(&coord_text)?;
                    let props = placemark_name
                        .as_ref()
                        .map(|n| json!({ "name": n }))
                        .unwrap_or_else(|| json!({}));
                    match geom_tag {
                        Some("Point") if !pts.is_empty() => {
                            total += 1;
                            if features.len() < MAX_MAP_VECTOR_FEATURES {
                                features.push(json!({
                                    "type": "Feature",
                                    "properties": props,
                                    "geometry": { "type": "Point", "coordinates": [pts[0][0], pts[0][1]] }
                                }));
                            }
                        }
                        Some("LineString") if pts.len() >= 2 => {
                            total += 1;
                            if features.len() < MAX_MAP_VECTOR_FEATURES {
                                let line: Vec<Value> =
                                    pts.into_iter().map(|[x, y]| json!([x, y])).collect();
                                features.push(json!({
                                    "type": "Feature",
                                    "properties": props,
                                    "geometry": { "type": "LineString", "coordinates": line }
                                }));
                            }
                        }
                        _ => {}
                    }
                    capture_coords = false;
                }
                b"Point" | b"LineString" => geom_tag = None,
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(_) => {
                return Err(error(
                    NativeGisErrorCode::AoiGeometryInvalid,
                    "KML XML 无法解析",
                ))
            }
            _ => {}
        }
        buffer.clear();
    }
    if features.is_empty() {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "KML 不包含可用几何要素",
        ));
    }
    let truncated = total > features.len();
    Ok((
        json!({ "type": "FeatureCollection", "features": features }),
        total,
        truncated,
    ))
}

fn parse_map_kmz(bytes: &[u8]) -> Result<(Value, usize, bool), NativeGisError> {
    let entries = read_zip_entries_with_limit(
        bytes,
        "KMZ",
        MAX_MAP_VECTOR_BYTES,
        MAX_MAP_VECTOR_UNCOMPRESSED,
    )?;
    let kml = entries
        .iter()
        .find(|(name, _)| {
            Path::new(name)
                .file_name()
                .and_then(|v| v.to_str())
                .is_some_and(|v| v.eq_ignore_ascii_case("doc.kml"))
        })
        .or_else(|| {
            entries
                .iter()
                .find(|(name, _)| name.to_ascii_lowercase().ends_with(".kml"))
        })
        .map(|(_, data)| data.clone())
        .ok_or_else(|| error(NativeGisErrorCode::AoiGeometryInvalid, "KMZ 不包含 KML"))?;
    parse_map_kml(&kml)
}

fn parse_zip_map_vector(
    runtime: Option<&NativeGisRuntime>,
    bytes: &[u8],
) -> Result<(Value, usize, bool), NativeGisError> {
    let entries = read_zip_entries_with_limit(
        bytes,
        "ZIP",
        MAX_MAP_VECTOR_BYTES,
        MAX_MAP_VECTOR_UNCOMPRESSED,
    )?;
    let shp_entries: Vec<&(String, Vec<u8>)> = entries
        .iter()
        .filter(|(name, _)| name.to_ascii_lowercase().ends_with(".shp"))
        .collect();
    if !shp_entries.is_empty() {
        let multi_layer = shp_entries.len() > 1;
        let mut combined_features: Vec<Value> = Vec::new();
        let mut total_count = 0usize;
        let mut truncated = false;
        for (shp_name, shp_bytes) in shp_entries {
            let stem = Path::new(shp_name)
                .file_stem()
                .and_then(|v| v.to_str())
                .unwrap_or_default();
            let dbf = bundle_bytes_for_stem(&entries, stem, ".dbf").or_else(|| {
                (!multi_layer)
                    .then(|| bundle_bytes(&entries, ".dbf"))
                    .flatten()
            });
            let prj = bundle_bytes_for_stem(&entries, stem, ".prj")
                .or_else(|| bundle_bytes(&entries, ".prj"));
            let layer_tag = multi_layer.then_some(stem);
            let Ok((mut layer_fc, layer_total, layer_trunc)) =
                parse_map_shapefile(shp_bytes, dbf.as_deref(), layer_tag)
            else {
                continue;
            };
            validate_shapefile_crs(runtime, &mut layer_fc, prj.as_deref())?;
            total_count += layer_total;
            truncated |= layer_trunc;
            if let Some(arr) = layer_fc.get_mut("features").and_then(Value::as_array_mut) {
                for feat in arr.drain(..) {
                    if combined_features.len() < MAX_MAP_VECTOR_FEATURES {
                        combined_features.push(feat);
                    } else {
                        truncated = true;
                    }
                }
            }
        }
        if combined_features.is_empty() {
            return Err(error(
                NativeGisErrorCode::AoiGeometryInvalid,
                "ZIP Shapefile 不包含可用点、线或面要素",
            ));
        }
        return Ok((
            json!({ "type": "FeatureCollection", "features": combined_features }),
            total_count,
            truncated,
        ));
    }
    if let Some((_, kml_bytes)) = entries
        .iter()
        .find(|(name, _)| {
            Path::new(name)
                .file_name()
                .and_then(|v| v.to_str())
                .is_some_and(|v| v.eq_ignore_ascii_case("doc.kml"))
        })
        .or_else(|| {
            entries
                .iter()
                .find(|(name, _)| name.to_ascii_lowercase().ends_with(".kml"))
        })
    {
        return parse_map_kml(kml_bytes);
    }
    if let Some((_, gj_bytes)) = entries.iter().find(|(name, _)| {
        let lower = name.to_ascii_lowercase();
        lower.ends_with(".geojson") || lower.ends_with(".json") || lower.ends_with(".geojsonl")
    }) {
        return parse_map_geojson(gj_bytes);
    }
    Err(error(
        NativeGisErrorCode::AoiFormatUnsupported,
        "ZIP 中不包含可用 Shapefile (.shp)、GeoJSON 或 KML 矢量文件",
    ))
}

fn read_zip_entries_with_limit(
    bytes: &[u8],
    label: &str,
    max_entry_bytes: usize,
    max_total_uncompressed: usize,
) -> Result<Vec<(String, Vec<u8>)>, NativeGisError> {
    const EOCD: u32 = 0x0605_4b50;
    const CENTRAL: u32 = 0x0201_4b50;
    const LOCAL: u32 = 0x0403_4b50;
    const MAX_ZIP_ENTRIES: usize = 512;

    let start = bytes.len().saturating_sub(65_557);
    let eocd = (start..bytes.len().saturating_sub(3))
        .rev()
        .find(|offset| read_u32(bytes, *offset) == Some(EOCD))
        .ok_or_else(|| {
            error(
                NativeGisErrorCode::AoiGeometryInvalid,
                format!("{label} 不是有效 ZIP"),
            )
        })?;
    let comment_len = read_u16(bytes, eocd + 20).unwrap_or(0) as usize;
    if eocd + 22 + comment_len != bytes.len() {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            format!("{label} ZIP 结束记录不完整"),
        ));
    }
    let count = (read_u16(bytes, eocd + 10).unwrap_or(0) as usize).min(MAX_ZIP_ENTRIES);
    let central_size = read_u32(bytes, eocd + 12).unwrap_or(0) as usize;
    let central_offset = read_u32(bytes, eocd + 16).unwrap_or(0) as usize;
    let central_end = central_offset.saturating_add(central_size);
    if central_end > bytes.len() {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            format!("{label} ZIP 目录损坏"),
        ));
    }
    let mut entries = Vec::new();
    let mut total_uncompressed = 0usize;
    let mut cursor = central_offset;
    for _ in 0..count {
        if read_u32(bytes, cursor) != Some(CENTRAL) || cursor + 46 > central_end {
            break;
        }
        let method = read_u16(bytes, cursor + 10).unwrap_or(u16::MAX);
        let compressed_size = read_u32(bytes, cursor + 20).unwrap_or(0) as usize;
        let uncompressed_size = read_u32(bytes, cursor + 24).unwrap_or(0) as usize;
        let name_len = read_u16(bytes, cursor + 28).unwrap_or(0) as usize;
        let extra_len = read_u16(bytes, cursor + 30).unwrap_or(0) as usize;
        let comment_len = read_u16(bytes, cursor + 32).unwrap_or(0) as usize;
        let local_offset = read_u32(bytes, cursor + 42).unwrap_or(0) as usize;
        let name_start = cursor + 46;
        let name_end = name_start.saturating_add(name_len);
        let next = name_end
            .saturating_add(extra_len)
            .saturating_add(comment_len);
        if next > central_end {
            break;
        }
        let name = String::from_utf8_lossy(&bytes[name_start..name_end]).to_string();
        cursor = next;

        let base_name = Path::new(&name)
            .file_name()
            .and_then(|v| v.to_str())
            .unwrap_or("");
        if name.ends_with('/') || name.starts_with("__MACOSX/") || base_name.starts_with("._") {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        let wanted = lower.ends_with(".shp")
            || lower.ends_with(".dbf")
            || lower.ends_with(".prj")
            || lower.ends_with(".cpg")
            || lower.ends_with(".kml")
            || lower.ends_with(".geojson")
            || lower.ends_with(".json");
        if !wanted {
            continue;
        }
        if uncompressed_size > max_entry_bytes
            || total_uncompressed.saturating_add(uncompressed_size) > max_total_uncompressed
            || read_u32(bytes, local_offset) != Some(LOCAL)
        {
            return Err(error(
                NativeGisErrorCode::AoiGeometryInvalid,
                format!("{label} 矢量条目大小超限或文件损坏"),
            ));
        }
        let local_name_len = read_u16(bytes, local_offset + 26).unwrap_or(0) as usize;
        let local_extra_len = read_u16(bytes, local_offset + 28).unwrap_or(0) as usize;
        let data_start = local_offset
            .saturating_add(30)
            .saturating_add(local_name_len)
            .saturating_add(local_extra_len);
        let data_end = data_start.saturating_add(compressed_size);
        if data_end > bytes.len() {
            return Err(error(
                NativeGisErrorCode::AoiGeometryInvalid,
                format!("{label} 条目数据损坏"),
            ));
        }
        let compressed = &bytes[data_start..data_end];
        let mut output = Vec::with_capacity(uncompressed_size);
        match method {
            0 => {
                if compressed.len() != uncompressed_size || compressed.len() > max_entry_bytes {
                    return Err(error(
                        NativeGisErrorCode::AoiGeometryInvalid,
                        format!("{label} 条目实际大小与声明不符或超过上限"),
                    ));
                }
                output.extend_from_slice(compressed);
            }
            8 => {
                DeflateDecoder::new(compressed)
                    .take(max_entry_bytes as u64 + 1)
                    .read_to_end(&mut output)
                    .map_err(|_| {
                        error(
                            NativeGisErrorCode::AoiGeometryInvalid,
                            format!("{label} 解压失败"),
                        )
                    })?;
                if output.len() > max_entry_bytes || output.len() != uncompressed_size {
                    return Err(error(
                        NativeGisErrorCode::AoiGeometryInvalid,
                        format!("{label} 条目实际解压大小与声明不符或超过上限"),
                    ));
                }
            }
            _ => {
                return Err(error(
                    NativeGisErrorCode::AoiFormatUnsupported,
                    format!("{label} 使用了不支持的压缩方法"),
                ))
            }
        }
        total_uncompressed = total_uncompressed.saturating_add(output.len());
        entries.push((name, output));
    }
    Ok(entries)
}

fn parse_map_shapefile(
    shp: &[u8],
    dbf: Option<&[u8]>,
    layer_tag: Option<&str>,
) -> Result<(Value, usize, bool), NativeGisError> {
    let magic = shp
        .get(0..4)
        .and_then(|value| value.try_into().ok())
        .map(i32::from_be_bytes);
    if shp.len() < 100 || magic != Some(9994) {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "Shapefile 主文件头无效",
        ));
    }
    let shape_type = read_i32_le(shp, 32).unwrap_or(-1);
    if !matches!(
        shape_type,
        0 | 1 | 3 | 5 | 8 | 11 | 13 | 15 | 18 | 21 | 23 | 25 | 28
    ) {
        return Err(error(
            NativeGisErrorCode::AoiFormatUnsupported,
            format!("暂不支持该 Shapefile 几何类型 ({shape_type})"),
        ));
    }
    let properties = dbf.map(parse_dbf).transpose()?.unwrap_or_default();
    let mut features = Vec::new();
    let mut total_valid = 0usize;
    let mut record_index = 0usize;
    let mut cursor = 100usize;
    while cursor + 8 <= shp.len() {
        let content_words = shp
            .get(cursor + 4..cursor + 8)
            .and_then(|value| value.try_into().ok())
            .map(u32::from_be_bytes)
            .unwrap_or(0) as usize;
        let start = cursor + 8;
        let end = start.saturating_add(content_words.saturating_mul(2));
        if end > shp.len() {
            return Err(error(
                NativeGisErrorCode::AoiGeometryInvalid,
                "Shapefile 记录被截断",
            ));
        }
        let content = &shp[start..end];
        let record_type = read_i32_le(content, 0).unwrap_or(-1);
        let current_idx = record_index;
        record_index += 1;
        cursor = end;
        if record_type == 0 {
            continue;
        }
        let geometry_opt = match record_type {
            1 | 11 | 21 => parse_point_record(content)?,
            8 | 18 | 28 => parse_multipoint_record(content)?,
            3 | 13 | 23 => parse_polyline_record(content)?,
            5 | 15 | 25 => parse_polygon_record(content).ok(),
            _ => {
                return Err(error(
                    NativeGisErrorCode::AoiFormatUnsupported,
                    format!("Shapefile 记录包含不支持的几何类型 ({record_type})"),
                ))
            }
        };
        let Some(geometry) = geometry_opt else {
            continue;
        };
        total_valid += 1;
        if features.len() < MAX_MAP_VECTOR_FEATURES {
            let mut prop = properties.get(current_idx).cloned().unwrap_or_default();
            if let Some(tag) = layer_tag {
                prop.entry("layer".to_owned())
                    .or_insert_with(|| Value::String(tag.to_owned()));
            }
            features.push(json!({
                "type": "Feature",
                "id": total_valid.to_string(),
                "properties": prop,
                "geometry": geometry,
            }));
        }
    }
    if features.is_empty() {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "Shapefile 不包含可用点、线或面要素",
        ));
    }
    let truncated = total_valid > features.len();
    Ok((
        json!({ "type": "FeatureCollection", "features": features }),
        total_valid,
        truncated,
    ))
}

fn is_shapefile_nodata_coord(v: f64) -> bool {
    !v.is_finite() || v <= -1.0e38
}

fn parse_point_record(content: &[u8]) -> Result<Option<Value>, NativeGisError> {
    if content.len() < 20 {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "Shapefile Point 记录被截断",
        ));
    }
    let x = read_f64_le(content, 4).unwrap_or(f64::NAN);
    let y = read_f64_le(content, 12).unwrap_or(f64::NAN);
    if is_shapefile_nodata_coord(x) || is_shapefile_nodata_coord(y) {
        return Ok(None);
    }
    Ok(Some(json!({
        "type": "Point",
        "coordinates": [normalize_zero(x), normalize_zero(y)],
    })))
}

fn parse_multipoint_record(content: &[u8]) -> Result<Option<Value>, NativeGisError> {
    let num_points = read_i32_le(content, 36).unwrap_or(-1);
    if num_points <= 0 {
        return Ok(None);
    }
    let count = num_points as usize;
    let pts_start = 40usize;
    if pts_start.saturating_add(count.saturating_mul(16)) > content.len() {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "Shapefile MultiPoint 坐标被截断",
        ));
    }
    let mut coords = Vec::with_capacity(count);
    for idx in 0..count {
        let off = pts_start + idx * 16;
        let x = read_f64_le(content, off).unwrap_or(f64::NAN);
        let y = read_f64_le(content, off + 8).unwrap_or(f64::NAN);
        if is_shapefile_nodata_coord(x) || is_shapefile_nodata_coord(y) {
            continue;
        }
        coords.push(json!([normalize_zero(x), normalize_zero(y)]));
    }
    if coords.is_empty() {
        return Ok(None);
    }
    if coords.len() == 1 {
        Ok(Some(json!({
            "type": "Point",
            "coordinates": coords.into_iter().next().unwrap(),
        })))
    } else {
        Ok(Some(json!({
            "type": "MultiPoint",
            "coordinates": coords,
        })))
    }
}

fn parse_polyline_record(content: &[u8]) -> Result<Option<Value>, NativeGisError> {
    let parts = read_i32_le(content, 36).unwrap_or(-1);
    let points = read_i32_le(content, 40).unwrap_or(-1);
    if parts <= 0 || points < 2 {
        return Ok(None);
    }
    let parts = parts as usize;
    let points = points as usize;
    let parts_start = 44usize;
    let points_start = parts_start.saturating_add(parts.saturating_mul(4));
    if points_start.saturating_add(points.saturating_mul(16)) > content.len() {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "Shapefile PolyLine 坐标被截断",
        ));
    }
    let mut starts = Vec::with_capacity(parts);
    for idx in 0..parts {
        starts.push(read_i32_le(content, parts_start + idx * 4).unwrap_or(-1));
    }
    let mut lines: Vec<Vec<Value>> = Vec::new();
    for idx in 0..parts {
        let start = starts[idx];
        let end = starts.get(idx + 1).copied().unwrap_or(points as i32);
        if start < 0 || end <= start || end as usize > points {
            return Err(error(
                NativeGisErrorCode::AoiGeometryInvalid,
                "Shapefile PolyLine 分段范围无效",
            ));
        }
        let mut coords: Vec<[f64; 2]> = Vec::new();
        for pt_idx in start as usize..end as usize {
            let off = points_start + pt_idx * 16;
            let x = read_f64_le(content, off).unwrap_or(f64::NAN);
            let y = read_f64_le(content, off + 8).unwrap_or(f64::NAN);
            if is_shapefile_nodata_coord(x) || is_shapefile_nodata_coord(y) {
                continue;
            }
            push_deduped_point(&mut coords, x, y);
        }
        if coords.len() >= 2 {
            lines.push(coords.into_iter().map(|[x, y]| json!([x, y])).collect());
        }
    }
    if lines.is_empty() {
        return Ok(None);
    }
    if lines.len() == 1 {
        Ok(Some(json!({
            "type": "LineString",
            "coordinates": lines.into_iter().next().unwrap(),
        })))
    } else {
        Ok(Some(json!({
            "type": "MultiLineString",
            "coordinates": lines,
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::parse_polygon_record;

    fn build_polygon_record(rings: &[Vec<[f64; 2]>]) -> Vec<u8> {
        let num_parts = rings.len() as i32;
        let num_points: usize = rings.iter().map(Vec::len).sum();
        let mut buf = Vec::with_capacity(44 + rings.len() * 4 + num_points * 16);
        buf.extend_from_slice(&5i32.to_le_bytes()); // Polygon shape type
                                                    // bbox [xmin, ymin, xmax, ymax]
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        );
        for ring in rings {
            for &[x, y] in ring {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
        for v in [min_x, min_y, max_x, max_y] {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        buf.extend_from_slice(&num_parts.to_le_bytes());
        buf.extend_from_slice(&(num_points as i32).to_le_bytes());
        let mut offset = 0i32;
        for ring in rings {
            buf.extend_from_slice(&offset.to_le_bytes());
            offset += ring.len() as i32;
        }
        for ring in rings {
            for &[x, y] in ring {
                buf.extend_from_slice(&x.to_le_bytes());
                buf.extend_from_slice(&y.to_le_bytes());
            }
        }
        buf
    }

    #[test]
    fn parse_polygon_record_handles_equal_area_mutually_enclosing_rings_without_panic() {
        // Two equal-area squares whose first vertices fall inside each other.
        let r0 = vec![[1.0, 1.0], [5.0, 1.0], [5.0, 5.0], [1.0, 5.0], [1.0, 1.0]];
        let r1 = vec![[4.0, 4.0], [0.0, 4.0], [0.0, 0.0], [4.0, 0.0], [4.0, 4.0]];
        let geom = parse_polygon_record(&build_polygon_record(&[r0, r1])).expect("must not panic");
        assert_eq!(geom["type"], "MultiPolygon");
        assert_eq!(geom["coordinates"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn parse_polygon_record_handles_partial_overlap_three_ring_nesting_without_panic() {
        // R1: [0,0]..[6,5] (area 30, depth 0)
        // R0: [1,1]..[6,6] (area 25, first vertex inside R1 -> depth 1, protrudes y > 5)
        // R2: [5.2,5.2]..[5.8,5.8] (area 0.36, inside R0 \ R1 -> depth 1, no even-depth container)
        let r1 = vec![[0.0, 0.0], [6.0, 0.0], [6.0, 5.0], [0.0, 5.0], [0.0, 0.0]];
        let r0 = vec![[1.0, 1.0], [6.0, 1.0], [6.0, 6.0], [1.0, 6.0], [1.0, 1.0]];
        let r2 = vec![[5.2, 5.2], [5.8, 5.2], [5.8, 5.8], [5.2, 5.8], [5.2, 5.2]];
        let geom =
            parse_polygon_record(&build_polygon_record(&[r0, r1, r2])).expect("must not panic");
        assert_eq!(geom["type"], "MultiPolygon");
        let polys = geom["coordinates"].as_array().unwrap();
        // R1 contains R0[0] so R0 attaches as a hole of R1; R2 has depth 1 with
        // no even-depth enclosing exterior and is safely promoted to standalone.
        assert_eq!(polys.len(), 2);
        assert_eq!(polys[0].as_array().unwrap().len(), 2);
        assert_eq!(polys[1].as_array().unwrap().len(), 1);
    }

    #[test]
    fn parse_polygon_record_preserves_hole_inside_self_intersecting_outer_ring() {
        // Bowtie / figure-8 outer ring whose positive and negative lobe areas
        // cancel to 0.0 net signed area, with a small hole strictly inside one lobe.
        // Left lobe triangle: (0,0)-(10,10)-(10,0) has area 50;
        // Right lobe triangle: (10,0)-(20,0)-(10,10)... make symmetric bowtie around (10,5):
        let outer = vec![
            [0.0, 0.0],
            [0.0, 10.0],
            [10.0, 5.0],
            [20.0, 10.0],
            [20.0, 0.0],
            [10.0, 5.0],
            [0.0, 0.0],
        ];
        // Hole strictly inside left lobe (area 4.0 > net outer area 0.0).
        let hole = vec![[1.0, 4.0], [3.0, 4.0], [3.0, 6.0], [1.0, 6.0], [1.0, 4.0]];
        let geom =
            parse_polygon_record(&build_polygon_record(&[outer, hole])).expect("must not panic");
        assert_eq!(geom["type"], "Polygon");
        assert_eq!(
            geom["coordinates"].as_array().unwrap().len(),
            2,
            "hole must remain attached to self-intersecting outer ring"
        );
    }
}
