use base64::Engine as _;
#[cfg(test)]
use insar_application_service::ApplicationAoiImportRequest;
use insar_application_service::{ApplicationAoiNormalizeRequest, ApplicationService};
use insar_gis::LazyNativeGisEngine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;

pub const MAX_RASTER_PREVIEW_BYTES: u64 = 256 * 1024 * 1024;
const DEFAULT_MAX_PREVIEW_DIM: u32 = 1024;
const MIN_PREVIEW_DIM: u32 = 64;
const MAX_PREVIEW_DIM: u32 = 1024;

const RASTER_EXTENSIONS: &[&str] = &["tif", "tiff", "vrt", "img", "jp2", "nc", "h5", "he5", "hdf"];
const VECTOR_EXTENSIONS: &[&str] = &["shp", "zip", "geojson", "json", "kml", "kmz", "gpkg"];
const RASTER_PREVIEW_EXTENSIONS: &[&str] = &["tif", "tiff", "img", "jp2", "nc"];

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct InspectLocalGisFileRequest {
    pub path: String,
    #[serde(default)]
    pub render_preview: bool,
    #[serde(default)]
    pub max_preview_dim: Option<u32>,
}

fn error_result(message: impl Into<String>) -> Value {
    json!({
        "ok": false,
        "error": message.into(),
    })
}

fn file_name_from_path(path: &Path) -> String {
    path.file_name()
        .and_then(|v| v.to_str())
        .filter(|v| !v.trim().is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn extension_lower(path: &Path) -> String {
    path.extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn valid_wgs84_bbox(arr: [f64; 4]) -> bool {
    arr.iter().all(|v| v.is_finite())
        && arr[0] >= -180.0
        && arr[2] <= 180.0
        && arr[1] >= -90.0
        && arr[3] <= 90.0
        && arr[0] < arr[2]
        && arr[1] < arr[3]
}

fn is_wgs84_crs_label(crs: &str) -> bool {
    let trimmed = crs.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return false;
    }
    let lc = trimmed.to_ascii_lowercase();
    if let Some(delim_idx) = lc.find(['[', '(']) {
        let top_keyword = lc[..delim_idx].trim();
        // Projected, geocentric, compound, vertical, local, and engineering WKT
        // definitions can embed `GEOGCS["WGS 84", ...]` as a datum/base CRS.
        // Only a top-level geographic CRS (`GEOGCS` / `GEOGCRS`) is allowed.
        if !matches!(top_keyword, "geogcs" | "geogcrs") {
            return false;
        }
        return lc.contains("4326")
            || lc.contains("crs84")
            || lc.contains("wgs 84")
            || lc.contains("wgs_1984")
            || lc.contains("wgs84")
            || lc.contains("4490")
            || lc.contains("cgcs2000")
            || lc.contains("cgcs 2000");
    }
    // Non-WKT short labels: strict allowlist only (never substring-match arbitrary text).
    matches!(
        lc.as_str(),
        "epsg:4326"
            | "epsg::4326"
            | "urn:ogc:def:crs:epsg::4326"
            | "urn:ogc:def:crs:epsg:6.9:4326"
            | "ogc:crs84"
            | "crs:84"
            | "crs84"
            | "urn:ogc:def:crs:ogc:1.3:crs84"
            | "wgs84"
            | "wgs 84"
            | "wgs_1984"
            | "wgs_84"
            | "epsg:4490"
            | "epsg::4490"
            | "urn:ogc:def:crs:epsg::4490"
            | "cgcs2000"
            | "cgcs 2000"
    )
}

fn declared_vector_crs(geojson: &Value) -> Option<String> {
    geojson
        .get("crs")
        .and_then(Value::as_object)
        .and_then(|crs| crs.get("properties"))
        .and_then(Value::as_object)
        .and_then(|props| props.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn extend_bbox_from_coords(value: &Value, bounds: &mut [f64; 4], found: &mut bool) {
    let Some(arr) = value.as_array() else {
        return;
    };
    if arr.len() >= 2 && arr[0].is_number() && arr[1].is_number() {
        if let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64()) {
            if x.is_finite() && y.is_finite() {
                bounds[0] = bounds[0].min(x);
                bounds[1] = bounds[1].min(y);
                bounds[2] = bounds[2].max(x);
                bounds[3] = bounds[3].max(y);
                *found = true;
            }
        }
        return;
    }
    for item in arr {
        extend_bbox_from_coords(item, bounds, found);
    }
}

fn union_geojson_bbox(geojson: &Value) -> Option<[f64; 4]> {
    let mut bounds = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let mut found = false;
    match geojson.get("type").and_then(Value::as_str) {
        Some("FeatureCollection") => {
            if let Some(features) = geojson.get("features").and_then(Value::as_array) {
                for feature in features {
                    if let Some(geom) = feature.get("geometry") {
                        if let Some(coords) = geom.get("coordinates") {
                            extend_bbox_from_coords(coords, &mut bounds, &mut found);
                        }
                    }
                }
            }
        }
        Some("Feature") => {
            if let Some(coords) = geojson.get("geometry").and_then(|g| g.get("coordinates")) {
                extend_bbox_from_coords(coords, &mut bounds, &mut found);
            }
        }
        _ => {
            if let Some(coords) = geojson.get("coordinates") {
                extend_bbox_from_coords(coords, &mut bounds, &mut found);
            }
        }
    }
    if found && valid_wgs84_bbox(bounds) {
        Some(bounds)
    } else {
        None
    }
}

fn resolve_vector_bbox_and_crs(
    preview: &Value,
    geojson: &Value,
) -> (Option<[f64; 4]>, Option<String>, bool) {
    let declared_crs = declared_vector_crs(geojson);
    let explicit_non_wgs84 = declared_crs
        .as_deref()
        .is_some_and(|c| !is_wgs84_crs_label(c));
    if explicit_non_wgs84 {
        return (None, declared_crs, false);
    }

    let features_truncated = preview
        .get("features_truncated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let total_features = preview.get("total_features").and_then(Value::as_u64);
    let preview_features = preview.get("features").and_then(Value::as_array);
    let full_geojson_count = geojson
        .get("features")
        .and_then(Value::as_array)
        .map(Vec::len);
    let preview_count = preview_features.map(Vec::len);
    let has_full_geojson = match (full_geojson_count, total_features, preview_count) {
        (Some(full), Some(total), _) => full > 0 && (full as u64) >= total,
        (Some(full), None, Some(prev)) => full > prev,
        (Some(full), None, None) => full > 0,
        _ => false,
    };

    let (wgs84_bbox, bbox_truncated) = if features_truncated && has_full_geojson {
        (union_geojson_bbox(geojson), false)
    } else if features_truncated {
        // Avoid silently presenting a partial preview bbox as the full vector extent.
        (
            preview_features.and_then(|features| union_preview_bbox(features)),
            true,
        )
    } else {
        (
            preview_features
                .and_then(|features| union_preview_bbox(features))
                .or_else(|| union_geojson_bbox(geojson)),
            false,
        )
    };

    let resolved_crs = if wgs84_bbox.is_some() {
        declared_crs.or_else(|| Some("EPSG:4326".to_owned()))
    } else {
        declared_crs
    };
    (wgs84_bbox, resolved_crs, bbox_truncated)
}

fn union_preview_bbox(features: &[Value]) -> Option<[f64; 4]> {
    let mut west = f64::INFINITY;
    let mut south = f64::INFINITY;
    let mut east = f64::NEG_INFINITY;
    let mut north = f64::NEG_INFINITY;
    let mut found = false;
    for feature in features {
        let Some(bbox) = feature.get("bbox") else {
            continue;
        };
        let parsed = if let Some(obj) = bbox.as_object() {
            match (
                obj.get("west").and_then(Value::as_f64),
                obj.get("south").and_then(Value::as_f64),
                obj.get("east").and_then(Value::as_f64),
                obj.get("north").and_then(Value::as_f64),
            ) {
                (Some(w), Some(s), Some(e), Some(n)) => Some([w, s, e, n]),
                _ => None,
            }
        } else if let Some(arr) = bbox.as_array() {
            if arr.len() == 4 {
                match (
                    arr[0].as_f64(),
                    arr[1].as_f64(),
                    arr[2].as_f64(),
                    arr[3].as_f64(),
                ) {
                    (Some(w), Some(s), Some(e), Some(n)) => Some([w, s, e, n]),
                    _ => None,
                }
            } else {
                None
            }
        } else {
            None
        };
        if let Some(b) = parsed {
            if b.iter().all(|v| v.is_finite()) {
                west = west.min(b[0]);
                south = south.min(b[1]);
                east = east.max(b[2]);
                north = north.max(b[3]);
                found = true;
            }
        }
    }
    if found && valid_wgs84_bbox([west, south, east, north]) {
        Some([west, south, east, north])
    } else {
        None
    }
}

fn friendly_raster_preview_reason(raw: &str, size_bytes: u64, ext: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if size_bytes > MAX_RASTER_PREVIEW_BYTES
        || lower.contains("256 mib")
        || lower.contains("256 mb")
        || lower.contains("max_preview_mem")
        || raw.contains("体积")
    {
        return "栅格文件超过 256 MB 预览上限，无法直接叠加到地图（仍可拖入对话区交给 AI 分析）"
            .to_owned();
    }
    if lower.contains("gis_engine_unavailable") || raw.contains("runtime") || raw.contains("GDAL") {
        return "当前本机未就绪原生栅格预览组件，暂无法直接叠加到地图（仍可拖入对话区交给 AI 分析）"
            .to_owned();
    }
    if !RASTER_PREVIEW_EXTENSIONS.contains(&ext) {
        return format!("格式 .{ext} 暂不支持地图直接预览，仍可拖入对话区交给 AI 工具分析或转换");
    }
    if lower.contains("crs")
        || lower.contains("projection")
        || raw.contains("坐标系")
        || raw.contains("地理范围")
    {
        return "该栅格缺少地理坐标系或地理范围，无法叠加到地图（仍可拖入对话区交给 AI 处理）"
            .to_owned();
    }
    let detail = raw.trim();
    if detail.is_empty() {
        "该栅格暂无法渲染到地图（仍可拖入对话区交给 AI 分析）".to_owned()
    } else {
        format!("该栅格暂无法渲染到地图（{detail}），仍可拖入对话区交给 AI 分析")
    }
}

pub fn inspect_local_gis_file(
    service: &ApplicationService,
    engine: Option<&LazyNativeGisEngine>,
    request: &InspectLocalGisFileRequest,
) -> Value {
    let trimmed = request.path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return error_result("文件路径无效");
    }
    let path = Path::new(trimmed);
    let mut opened = match insar_gis::open_regular_file_readonly_nofollow(path) {
        Ok(file) => file,
        Err(err) => {
            #[cfg(unix)]
            if err.raw_os_error() == Some(libc::ELOOP) {
                return error_result("不支持直接读取符号链接文件，请拖入原始文件");
            }
            let msg = err.to_string().to_ascii_lowercase();
            if msg.contains("symbolic link") || msg.contains("symlink") || msg.contains("reparse") {
                return error_result("不支持直接读取符号链接文件，请拖入原始文件");
            }
            if err.kind() == std::io::ErrorKind::InvalidInput {
                return error_result("仅支持拖入本地普通文件（不支持目录或特殊设备文件）");
            }
            return error_result("文件不存在或无法读取");
        }
    };
    let meta = match opened.metadata() {
        Ok(meta) => meta,
        Err(_) => return error_result("文件不存在或无法读取"),
    };
    if !meta.is_file() {
        return error_result("仅支持拖入本地普通文件（不支持目录或特殊设备文件）");
    }

    let size_bytes = meta.len();
    let file_name = file_name_from_path(path);
    let ext = extension_lower(path);
    let ext_dot = if ext.is_empty() {
        String::new()
    } else {
        format!(".{ext}")
    };

    if RASTER_EXTENSIONS.contains(&ext.as_str()) {
        return inspect_raster_file(
            engine,
            &mut opened,
            trimmed,
            path,
            &file_name,
            &ext,
            &ext_dot,
            size_bytes,
            request,
        );
    }
    if VECTOR_EXTENSIONS.contains(&ext.as_str()) {
        return inspect_vector_file(
            service,
            engine,
            &mut opened,
            trimmed,
            path,
            &file_name,
            &ext,
            &ext_dot,
            size_bytes,
            request.render_preview,
        );
    }
    error_result(
        "暂不支持该文件格式，请拖入常见栅格（.tif/.img/.vrt/.jp2/.nc/.h5）或矢量（.shp/.zip/.geojson/.kml/.kmz/.gpkg）文件。",
    )
}

#[allow(clippy::too_many_arguments)]
fn inspect_raster_file(
    engine: Option<&LazyNativeGisEngine>,
    opened_file: &mut std::fs::File,
    trimmed_path: &str,
    path: &Path,
    file_name: &str,
    ext: &str,
    ext_dot: &str,
    size_bytes: u64,
    request: &InspectLocalGisFileRequest,
) -> Value {
    let owned_engine;
    let active_engine = match engine {
        Some(e) => e,
        None => {
            owned_engine = LazyNativeGisEngine::discover_product();
            &owned_engine
        }
    };

    let mut netcdf4_err: Option<String> = None;
    if ext == "nc" && size_bytes <= MAX_RASTER_PREVIEW_BYTES {
        let max_dim = request
            .max_preview_dim
            .unwrap_or(DEFAULT_MAX_PREVIEW_DIM)
            .clamp(MIN_PREVIEW_DIM, MAX_PREVIEW_DIM);
        match inspect_and_render_netcdf4_raster(
            path,
            trimmed_path,
            file_name,
            ext_dot,
            size_bytes,
            request.render_preview,
            max_dim as usize,
        ) {
            Ok(nc_val) => return nc_val,
            Err(err) => netcdf4_err = Some(err),
        }
    }

    let mut driver: Option<String> = None;
    let mut width: Option<u64> = None;
    let mut height: Option<u64> = None;
    let mut band_count: Option<u64> = None;
    let mut dtype: Option<Value> = None;
    let mut crs: Option<String> = None;
    let mut has_bounds = false;
    let mut wgs84_bbox: Option<[f64; 4]> = None;
    let mut inspect_err: Option<String> = None;

    match active_engine.inspect_raster_file_handle(opened_file, path, MAX_RASTER_PREVIEW_BYTES) {
        Ok(val) => {
            if let Some(meta) = val.get("metadata").and_then(Value::as_object) {
                driver = meta
                    .get("driver")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                width = meta.get("width").and_then(Value::as_u64);
                height = meta.get("height").and_then(Value::as_u64);
                band_count = meta.get("count").and_then(Value::as_u64);
                dtype = meta.get("dtype").cloned();
                crs = meta
                    .get("crs")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                if let Some(bounds) = meta.get("bounds").and_then(Value::as_array) {
                    if bounds.len() == 4 {
                        let parsed = [
                            bounds[0].as_f64().unwrap_or(f64::NAN),
                            bounds[1].as_f64().unwrap_or(f64::NAN),
                            bounds[2].as_f64().unwrap_or(f64::NAN),
                            bounds[3].as_f64().unwrap_or(f64::NAN),
                        ];
                        if parsed.iter().all(|v| v.is_finite())
                            && parsed[0] < parsed[2]
                            && parsed[1] < parsed[3]
                        {
                            has_bounds = true;
                            let looks_wgs84 =
                                crs.as_deref().map(is_wgs84_crs_label).unwrap_or(false);
                            if looks_wgs84 && valid_wgs84_bbox(parsed) {
                                wgs84_bbox = Some(parsed);
                            }
                        }
                    }
                }
            }
        }
        Err(err) => {
            inspect_err = Some(err.to_string());
        }
    }

    let mut can_map_preview = false;
    let mut map_preview_reason: Option<String> = None;
    let mut preview_data_url: Option<String> = None;
    let mut colormap_id: Option<String> = None;
    let mut stretch_vmin: Option<f64> = None;
    let mut stretch_vmax: Option<f64> = None;
    let mut zero_anchored: Option<bool> = None;

    if request.render_preview {
        if !RASTER_PREVIEW_EXTENSIONS.contains(&ext) {
            map_preview_reason = Some(friendly_raster_preview_reason("", size_bytes, ext));
        } else if let Some(err) = &inspect_err {
            map_preview_reason = Some(friendly_raster_preview_reason(err, 0, ext));
        } else if inspect_err.is_none() && (crs.is_none() || !has_bounds) {
            map_preview_reason = Some(
                "该栅格缺少地理坐标系或地理范围，无法叠加到地图（仍可拖入对话区交给 AI 处理）"
                    .to_owned(),
            );
        } else {
            let max_dim = request
                .max_preview_dim
                .unwrap_or(DEFAULT_MAX_PREVIEW_DIM)
                .clamp(MIN_PREVIEW_DIM, MAX_PREVIEW_DIM);
            match active_engine.render_raster_preview_png_with_meta(path, max_dim) {
                Ok(rendered) => {
                    if valid_wgs84_bbox(rendered.wgs84_bbox) && !rendered.png_bytes.is_empty() {
                        let encoded =
                            base64::engine::general_purpose::STANDARD.encode(&rendered.png_bytes);
                        preview_data_url = Some(format!("data:image/png;base64,{encoded}"));
                        wgs84_bbox = Some(rendered.wgs84_bbox);
                        colormap_id = rendered.colormap_id;
                        stretch_vmin = rendered.stretch_vmin.filter(|v| v.is_finite());
                        stretch_vmax = rendered.stretch_vmax.filter(|v| v.is_finite());
                        zero_anchored = Some(rendered.zero_anchored);
                        can_map_preview = true;
                    } else {
                        map_preview_reason = Some(
                            "该栅格生成的预览范围无效，无法叠加到地图（仍可拖入对话区交给 AI 处理）"
                                .to_owned(),
                        );
                    }
                }
                Err(err) => {
                    map_preview_reason =
                        Some(friendly_raster_preview_reason(&err.to_string(), 0, ext));
                }
            }
        }
    } else if !RASTER_PREVIEW_EXTENSIONS.contains(&ext) {
        map_preview_reason = Some(friendly_raster_preview_reason("", size_bytes, ext));
    } else if let Some(err) = &inspect_err {
        map_preview_reason = Some(friendly_raster_preview_reason(err, 0, ext));
    } else if crs.is_none() || !has_bounds {
        map_preview_reason = Some(
            "该栅格缺少地理坐标系或地理范围，无法叠加到地图（仍可拖入对话区交给 AI 处理）"
                .to_owned(),
        );
    } else {
        can_map_preview = true;
    }

    if let Some(nc_err) = netcdf4_err {
        if !can_map_preview && map_preview_reason.is_none() {
            map_preview_reason = Some(nc_err.clone());
        }
        if !can_map_preview {
            if let Some(reason) = map_preview_reason.as_mut() {
                if !reason.contains(&nc_err) {
                    *reason = format!("{reason}（NetCDF-4 解析失败：{nc_err}）");
                }
            }
        }
    }

    json!({
        "ok": true,
        "kind": "raster",
        "path": trimmed_path,
        "file_name": file_name,
        "extension": ext_dot,
        "size_bytes": size_bytes,
        "can_map_preview": can_map_preview,
        "map_preview_reason": map_preview_reason,
        "crs": crs,
        "wgs84_bbox": wgs84_bbox,
        "preview_data_url": preview_data_url,
        "colormap_id": colormap_id,
        "stretch_vmin": stretch_vmin,
        "stretch_vmax": stretch_vmax,
        "zero_anchored": zero_anchored,
        "vector_geojson": Value::Null,
        "aoi_geometry": Value::Null,
        "metadata": {
            "driver": driver,
            "width": width,
            "height": height,
            "band_count": band_count,
            "dtype": dtype,
            "feature_count": Value::Null,
            "fields": [],
            "display_field": Value::Null,
        }
    })
}

const MAX_GEOJSON_INSPECT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_EAGER_AOI_NORMALIZE_FEATURES: usize = 64;
const MAX_EAGER_AOI_NORMALIZE_RINGS: usize = 128;
const MAX_EAGER_AOI_NORMALIZE_VERTICES: usize = 4_000;

fn within_eager_aoi_normalize_budget(features: &[Value]) -> bool {
    if features.len() > MAX_EAGER_AOI_NORMALIZE_FEATURES {
        return false;
    }
    let mut rings = 0usize;
    let mut vertices = 0usize;
    for feature in features {
        let Some(geom) = feature.get("geometry") else {
            continue;
        };
        let Some(coords) = geom.get("coordinates").and_then(Value::as_array) else {
            continue;
        };
        match geom.get("type").and_then(Value::as_str) {
            Some("Polygon") => {
                rings = rings.saturating_add(coords.len());
                if rings > MAX_EAGER_AOI_NORMALIZE_RINGS {
                    return false;
                }
                for ring in coords {
                    vertices = vertices.saturating_add(ring.as_array().map_or(0, Vec::len));
                    if vertices > MAX_EAGER_AOI_NORMALIZE_VERTICES {
                        return false;
                    }
                }
            }
            Some("MultiPolygon") => {
                for poly in coords {
                    let Some(poly_rings) = poly.as_array() else {
                        continue;
                    };
                    rings = rings.saturating_add(poly_rings.len());
                    if rings > MAX_EAGER_AOI_NORMALIZE_RINGS {
                        return false;
                    }
                    for ring in poly_rings {
                        vertices = vertices.saturating_add(ring.as_array().map_or(0, Vec::len));
                        if vertices > MAX_EAGER_AOI_NORMALIZE_VERTICES {
                            return false;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    true
}

fn is_valid_geojson_position(val: &Value) -> bool {
    let Some(arr) = val.as_array() else {
        return false;
    };
    arr.len() >= 2
        && arr[0].as_f64().is_some_and(f64::is_finite)
        && arr[1].as_f64().is_some_and(f64::is_finite)
}

fn is_valid_geojson_geometry(geom: &Value) -> bool {
    let Some(obj) = geom.as_object() else {
        return false;
    };
    let Some(gtype) = obj.get("type").and_then(Value::as_str) else {
        return false;
    };
    match gtype {
        "Point" => obj
            .get("coordinates")
            .is_some_and(is_valid_geojson_position),
        "MultiPoint" | "LineString" => obj
            .get("coordinates")
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty() && arr.iter().all(is_valid_geojson_position)),
        "MultiLineString" | "Polygon" => obj
            .get("coordinates")
            .and_then(Value::as_array)
            .is_some_and(|rings| {
                !rings.is_empty()
                    && rings.iter().all(|r| {
                        r.as_array().is_some_and(|pts| {
                            !pts.is_empty() && pts.iter().all(is_valid_geojson_position)
                        })
                    })
            }),
        "MultiPolygon" => obj
            .get("coordinates")
            .and_then(Value::as_array)
            .is_some_and(|polys| {
                !polys.is_empty()
                    && polys.iter().all(|p| {
                        p.as_array().is_some_and(|rings| {
                            !rings.is_empty()
                                && rings.iter().all(|r| {
                                    r.as_array().is_some_and(|pts| {
                                        !pts.is_empty() && pts.iter().all(is_valid_geojson_position)
                                    })
                                })
                        })
                    })
            }),
        "GeometryCollection" => obj
            .get("geometries")
            .and_then(Value::as_array)
            .is_some_and(|geoms| !geoms.is_empty() && geoms.iter().all(is_valid_geojson_geometry)),
        _ => false,
    }
}

fn is_polygonal_geometry(geom: &Value) -> bool {
    matches!(
        geom.get("type").and_then(Value::as_str),
        Some("Polygon" | "MultiPolygon")
    )
}

fn union_geojson_bbox_including_degenerate(geojson: &Value) -> Option<[f64; 4]> {
    let mut bounds = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let mut found = false;
    match geojson.get("type").and_then(Value::as_str) {
        Some("FeatureCollection") => {
            if let Some(features) = geojson.get("features").and_then(Value::as_array) {
                for feature in features {
                    if let Some(geom) = feature.get("geometry") {
                        extend_bbox_from_geometry(geom, &mut bounds, &mut found);
                    }
                }
            }
        }
        Some("Feature") => {
            if let Some(geom) = geojson.get("geometry") {
                extend_bbox_from_geometry(geom, &mut bounds, &mut found);
            }
        }
        _ => extend_bbox_from_geometry(geojson, &mut bounds, &mut found),
    }
    if !found || !bounds.iter().all(|v| v.is_finite()) {
        return None;
    }
    if bounds[0] < -180.0 || bounds[2] > 180.0 || bounds[1] < -90.0 || bounds[3] > 90.0 {
        return None;
    }
    // Expand zero-width / zero-height bboxes (e.g., single Point or axis-aligned LineString)
    // slightly so Leaflet fitBounds receives a valid non-degenerate WGS84 envelope.
    const POINT_PAD_DEG: f64 = 0.002;
    if bounds[0] == bounds[2] {
        bounds[0] = (bounds[0] - POINT_PAD_DEG).max(-180.0);
        bounds[2] = (bounds[2] + POINT_PAD_DEG).min(180.0);
    }
    if bounds[1] == bounds[3] {
        bounds[1] = (bounds[1] - POINT_PAD_DEG).max(-90.0);
        bounds[3] = (bounds[3] + POINT_PAD_DEG).min(90.0);
    }
    valid_wgs84_bbox(bounds).then_some(bounds)
}

fn extend_bbox_from_geometry(geom: &Value, bounds: &mut [f64; 4], found: &mut bool) {
    if geom.get("type").and_then(Value::as_str) == Some("GeometryCollection") {
        if let Some(geoms) = geom.get("geometries").and_then(Value::as_array) {
            for child in geoms {
                extend_bbox_from_geometry(child, bounds, found);
            }
        }
        return;
    }
    if let Some(coords) = geom.get("coordinates") {
        extend_bbox_from_coords(coords, bounds, found);
    }
}

#[allow(clippy::too_many_arguments)]
fn inspect_geojson_file_handle(
    service: &ApplicationService,
    opened_file: &mut std::fs::File,
    trimmed_path: &str,
    file_name: &str,
    ext: &str,
    ext_dot: &str,
    size_bytes: u64,
    render_preview: bool,
) -> Value {
    use std::io::{Read, Seek, SeekFrom};
    if size_bytes > MAX_GEOJSON_INSPECT_BYTES {
        return error_result(format!("该 .{ext} 文件超过 64 MB 预览上限"));
    }
    if opened_file.seek(SeekFrom::Start(0)).is_err() {
        return error_result("文件不存在或无法读取");
    }
    let mut bytes = Vec::new();
    if opened_file
        .take(MAX_GEOJSON_INSPECT_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return error_result("文件不存在或无法读取");
    }
    if (bytes.len() as u64) > MAX_GEOJSON_INSPECT_BYTES {
        return error_result(format!("该 .{ext} 文件超过 64 MB 预览上限"));
    }
    let raw: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(err) => {
            return error_result(format!("该 .{ext} 文件不是有效的矢量数据（{err}）"));
        }
    };
    let declared_crs = declared_vector_crs(&raw);

    let features: Vec<Value> = match raw.get("type").and_then(Value::as_str) {
        Some("FeatureCollection") => {
            let Some(arr) = raw.get("features").and_then(Value::as_array) else {
                return error_result(format!(
                    "该 .{ext} 文件不是有效的矢量数据（缺少 features 数组）"
                ));
            };
            let mut valid = Vec::new();
            for item in arr {
                let Some(obj) = item.as_object() else {
                    return error_result(format!(
                        "该 .{ext} 文件不是有效的矢量数据（要素格式无效）"
                    ));
                };
                if obj.get("type").and_then(Value::as_str) != Some("Feature") {
                    return error_result(format!(
                        "该 .{ext} 文件不是有效的矢量数据（要素缺少 type: Feature）"
                    ));
                }
                match obj.get("geometry") {
                    Some(Value::Null) | None => {}
                    Some(geom) if is_valid_geojson_geometry(geom) => valid.push(item.clone()),
                    Some(_) => {
                        return error_result(format!(
                            "该 .{ext} 文件不是有效的矢量数据（包含无效几何对象）"
                        ));
                    }
                }
            }
            if valid.is_empty() {
                return error_result(format!(
                    "该 .{ext} 文件不是有效的矢量数据（不包含可用几何要素）"
                ));
            }
            valid
        }
        Some("Feature") => {
            let Some(geom) = raw.get("geometry") else {
                return error_result(format!(
                    "该 .{ext} 文件不是有效的矢量数据（Feature 缺少 geometry）"
                ));
            };
            if !is_valid_geojson_geometry(geom) {
                return error_result(format!(
                    "该 .{ext} 文件不是有效的矢量数据（Feature 几何无效）"
                ));
            }
            vec![raw.clone()]
        }
        Some(_) if is_valid_geojson_geometry(&raw) => {
            vec![json!({
                "type": "Feature",
                "properties": {},
                "geometry": raw,
            })]
        }
        _ => {
            return error_result(format!(
                "该 .{ext} 文件不是有效的矢量数据（仅支持 GeoJSON 要素或几何对象）"
            ));
        }
    };

    let mut fields_set = std::collections::BTreeSet::new();
    for feat in &features {
        if let Some(props) = feat.get("properties").and_then(Value::as_object) {
            fields_set.extend(props.keys().cloned());
        }
    }
    let fields: Vec<String> = fields_set.into_iter().collect();
    let display_field = ["name", "名称"]
        .into_iter()
        .find(|f| fields.iter().any(|k| k == f))
        .map(ToOwned::to_owned)
        .or_else(|| fields.first().cloned());

    let feature_count = features.len() as u64;
    let fc = json!({
        "type": "FeatureCollection",
        "features": features,
    });

    let explicit_non_wgs84 = declared_crs
        .as_deref()
        .is_some_and(|c| !is_wgs84_crs_label(c));
    if explicit_non_wgs84 {
        let crs_text = declared_crs.as_deref().unwrap_or_default();
        return json!({
            "ok": true,
            "kind": "vector",
            "path": trimmed_path,
            "file_name": file_name,
            "extension": ext_dot,
            "size_bytes": size_bytes,
            "can_map_preview": false,
            "map_preview_reason": format!("该矢量使用非 WGS84 坐标系（{crs_text}），暂不支持直接叠加到地图（仍可拖入对话区交给 AI 处理）"),
            "crs": declared_crs,
            "wgs84_bbox": Value::Null,
            "preview_data_url": Value::Null,
            "vector_geojson": Value::Null,
            "aoi_geometry": Value::Null,
            "metadata": {
                "driver": ext.to_ascii_uppercase(),
                "width": Value::Null,
                "height": Value::Null,
                "band_count": Value::Null,
                "dtype": Value::Null,
                "feature_count": feature_count,
                "fields": fields,
                "display_field": display_field,
                "bbox_truncated": false,
            }
        });
    }

    let wgs84_bbox = union_geojson_bbox_including_degenerate(&fc);
    let resolved_crs = if wgs84_bbox.is_some() {
        declared_crs.or_else(|| Some("EPSG:4326".to_owned()))
    } else {
        declared_crs
    };

    // Only normalize polygonal features for optional one-click "Set as AOI";
    // Point/LineString layers remain directly previewable on the map.
    let mut aoi_geometry = Value::Null;
    let mut aoi_geometry_deferred = false;
    if render_preview && wgs84_bbox.is_some() {
        let polygonal_features: Vec<Value> = fc
            .get("features")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|f| f.get("geometry").is_some_and(is_polygonal_geometry))
            .cloned()
            .collect();
        if !polygonal_features.is_empty() {
            if within_eager_aoi_normalize_budget(&polygonal_features) {
                let poly_fc = json!({
                    "type": "FeatureCollection",
                    "features": polygonal_features,
                });
                if let Ok(norm) = service.aoi_normalize(&ApplicationAoiNormalizeRequest {
                    geojson: poly_fc,
                    feature_ids: Vec::new(),
                    name_field: display_field.clone(),
                    download_mode: Some("merge".to_owned()),
                }) {
                    if let Some(geom) = norm.get("geometry") {
                        aoi_geometry = geom.clone();
                    }
                }
            } else {
                aoi_geometry_deferred = true;
            }
        }
    }

    let can_map_preview = wgs84_bbox.is_some();
    let map_preview_reason = if can_map_preview {
        None
    } else {
        Some("未能从该矢量文件中解析出有效的 WGS84 范围（仍可拖入对话区交给 AI 处理）".to_owned())
    };
    json!({
        "ok": true,
        "kind": "vector",
        "path": trimmed_path,
        "file_name": file_name,
        "extension": ext_dot,
        "size_bytes": size_bytes,
        "can_map_preview": can_map_preview,
        "map_preview_reason": map_preview_reason,
        "crs": resolved_crs,
        "wgs84_bbox": wgs84_bbox,
        "preview_data_url": Value::Null,
        "vector_geojson": if render_preview { fc } else { Value::Null },
        "aoi_geometry": aoi_geometry,
        "aoi_geometry_deferred": aoi_geometry_deferred,
        "metadata": {
            "driver": ext.to_ascii_uppercase(),
            "width": Value::Null,
            "height": Value::Null,
            "band_count": Value::Null,
            "dtype": Value::Null,
            "feature_count": feature_count,
            "fields": fields,
            "display_field": display_field,
            "bbox_truncated": false,
        }
    })
}

const MAX_MAP_VECTOR_FILE_BYTES: u64 = 128 * 1024 * 1024;

fn read_shapefile_sidecars(shp_path: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    use std::io::Read;
    let Some(parent) = shp_path.parent() else {
        return Ok(Vec::new());
    };
    let Some(stem) = shp_path.file_stem().and_then(|s| s.to_str()) else {
        return Ok(Vec::new());
    };
    let mut bundle = Vec::new();
    for side_ext in ["dbf", "prj", "cpg", "shx", "DBF", "PRJ", "CPG", "SHX"] {
        let file_label = format!("{stem}.{side_ext}");
        let candidate = parent.join(&file_label);
        match std::fs::symlink_metadata(&candidate) {
            Ok(md) => {
                if md.file_type().is_symlink() || !md.is_file() {
                    return Err(format!(
                        "Shapefile 附属文件 {file_label} 为不安全链接或非普通文件，已拒绝读取"
                    ));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                return Err(format!(
                    "Shapefile 附属文件 {file_label} 状态异常或存在不安全链接，已拒绝读取"
                ));
            }
        }
        match insar_gis::open_regular_file_readonly_nofollow(&candidate) {
            Ok(f) => {
                let mut data = Vec::new();
                if f.take(MAX_MAP_VECTOR_FILE_BYTES + 1)
                    .read_to_end(&mut data)
                    .is_ok()
                    && (data.len() as u64) <= MAX_MAP_VECTOR_FILE_BYTES
                {
                    bundle.push((file_label, data));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                return Err(format!(
                    "Shapefile 附属文件 {file_label} 为不安全链接，已拒绝读取"
                ));
            }
        }
    }
    Ok(bundle)
}

fn hydro_color_ramp(t: f32) -> [u8; 4] {
    let [r, g, b] = insar_colormap::sample_rgb("oslo", f64::from(t.clamp(0.0, 1.0)));
    [r, g, b, 226]
}

fn inspect_and_render_netcdf4_raster(
    path: &Path,
    trimmed_path: &str,
    file_name: &str,
    ext_dot: &str,
    size_bytes: u64,
    render_preview: bool,
    max_dim: usize,
) -> Result<Value, String> {
    let sample = insar_download::read_swot_netcdf4_raster_sample(path, max_dim)?;
    let sh = sample.sampled_height;
    let sw = sample.sampled_width;
    if sh == 0 || sw == 0 || sample.values.len() != sh * sw {
        return Err("NetCDF-4 采样栅格尺寸无效".to_owned());
    }

    let (lons, lats): (Vec<f64>, Vec<f64>) = match sample.coords {
        insar_download::NetcdfCoordGrid::Geographic2D { lons, lats } => (lons, lats),
        insar_download::NetcdfCoordGrid::Axes1D {
            xs,
            ys,
            is_geographic: true,
        } => {
            let mut out_lons = Vec::with_capacity(sh * sw);
            let mut out_lats = Vec::with_capacity(sh * sw);
            for &y in &ys {
                for &x in &xs {
                    out_lons.push(x);
                    out_lats.push(y);
                }
            }
            (out_lons, out_lats)
        }
        insar_download::NetcdfCoordGrid::Axes1D {
            xs,
            ys,
            is_geographic: false,
        } => {
            let wkt = sample
                .crs_wkt
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "投影 NetCDF-4 缺少 crs_wkt 定义".to_owned())?;
            let mut coords_json = Vec::with_capacity(sh * sw);
            for &y in &ys {
                for &x in &xs {
                    coords_json.push(json!([x, y]));
                }
            }
            let mut mp = json!({
                "type": "Feature",
                "properties": {},
                "geometry": {
                    "type": "MultiPoint",
                    "coordinates": coords_json,
                }
            });
            let transformed = insar_gis::transform_geojson_with_wkt_standalone(&mut mp, wkt)
                .map_err(|e| format!("NetCDF-4 WKT 坐标逆投影失败: {e}"))?;
            if !transformed {
                return Err("当前 NetCDF-4 投影坐标系暂未内置离线转换公式".to_owned());
            }
            let arr = mp
                .get("geometry")
                .and_then(|g| g.get("coordinates"))
                .and_then(Value::as_array)
                .ok_or_else(|| "逆投影结果坐标缺失".to_owned())?;
            let mut out_lons = Vec::with_capacity(arr.len());
            let mut out_lats = Vec::with_capacity(arr.len());
            for pt in arr {
                let lon = pt.get(0).and_then(Value::as_f64).unwrap_or(f64::NAN);
                let lat = pt.get(1).and_then(Value::as_f64).unwrap_or(f64::NAN);
                out_lons.push(lon);
                out_lats.push(lat);
            }
            (out_lons, out_lats)
        }
    };

    let mut west = f64::INFINITY;
    let mut south = f64::INFINITY;
    let mut east = f64::NEG_INFINITY;
    let mut north = f64::NEG_INFINITY;
    let mut finite_vals: Vec<f32> = Vec::new();
    for idx in 0..(sh * sw) {
        let lon = lons[idx];
        let lat = lats[idx];
        if !lon.is_finite()
            || !lat.is_finite()
            || !(-180.0..=180.0).contains(&lon)
            || !(-90.0..=90.0).contains(&lat)
        {
            continue;
        }
        west = west.min(lon);
        south = south.min(lat);
        east = east.max(lon);
        north = north.max(lat);
        let v = sample.values[idx];
        if v.is_finite() {
            finite_vals.push(v);
        }
    }
    if !west.is_finite() || !south.is_finite() {
        return Err("NetCDF-4 中未提取到有效经纬度范围".to_owned());
    }
    if east - west > 180.0 && lons.iter().filter(|v| v.is_finite()).count() > 2 {
        // Sampled cells straddle the antimeridian: a single WGS84 bbox would
        // stretch from -179.9 to 179.9 across the whole globe. Fail closed.
        return Err(format!(
            "该 NetCDF-4 栅格跨 180° 反子午线（经度跨度 {:.1}°），暂不支持一键上图以免跨全球拉伸渲染",
            east - west
        ));
    }
    if (east - west).abs() < 1e-5 {
        west = (west - 0.002).max(-180.0);
        east = (east + 0.002).min(180.0);
    }
    if (north - south).abs() < 1e-5 {
        south = (south - 0.002).max(-90.0);
        north = (north + 0.002).min(90.0);
    }
    let bbox = [west, south, east, north];
    if !valid_wgs84_bbox(bbox) {
        return Err("NetCDF-4 地理范围超出有效 WGS84 区间".to_owned());
    }

    let mut preview_data_url = Value::Null;
    if render_preview {
        finite_vals.sort_by(|a, b| a.total_cmp(b));
        let (vmin, vmax) = if finite_vals.is_empty() {
            (0.0_f32, 1.0_f32)
        } else {
            let lo = finite_vals[(finite_vals.len() * 2 / 100).min(finite_vals.len() - 1)];
            let hi = finite_vals[(finite_vals.len() * 98 / 100).min(finite_vals.len() - 1)];
            if (hi - lo).abs() < 1e-6 {
                (lo - 0.5, hi + 0.5)
            } else {
                (lo, hi)
            }
        };

        let lon_span = (east - west).max(1e-6);
        let lat_span = (north - south).max(1e-6);
        let max_canvas = max_dim.clamp(64, 1024);
        let (out_w, out_h) = if lon_span >= lat_span {
            let w = max_canvas.min((sw * 2).max(128));
            let h = (((w as f64) * (lat_span / lon_span)).round() as usize).clamp(64, max_canvas);
            (w, h)
        } else {
            let h = max_canvas.min((sh * 2).max(128));
            let w = (((h as f64) * (lon_span / lat_span)).round() as usize).clamp(64, max_canvas);
            (w, h)
        };
        let splat_x = ((out_w / sw.max(1)) / 2 + 1).min(4);
        let splat_y = ((out_h / sh.max(1)) / 2 + 1).min(4);
        let mut rgba = vec![0_u8; out_w * out_h * 4];
        for idx in 0..(sh * sw) {
            let val = sample.values[idx];
            if !val.is_finite() {
                continue;
            }
            let lon = lons[idx];
            let lat = lats[idx];
            if !lon.is_finite() || !lat.is_finite() {
                continue;
            }
            let cx = (((lon - west) / lon_span) * ((out_w - 1) as f64)).round() as isize;
            let cy = (((north - lat) / lat_span) * ((out_h - 1) as f64)).round() as isize;
            let norm = (val - vmin) / (vmax - vmin);
            let color = hydro_color_ramp(norm);
            for dy in -(splat_y as isize)..=(splat_y as isize) {
                let py = cy + dy;
                if py < 0 || py >= out_h as isize {
                    continue;
                }
                for dx in -(splat_x as isize)..=(splat_x as isize) {
                    let px = cx + dx;
                    if px < 0 || px >= out_w as isize {
                        continue;
                    }
                    let off = ((py as usize) * out_w + (px as usize)) * 4;
                    rgba[off..off + 4].copy_from_slice(&color);
                }
            }
        }
        let png_bytes = insar_gis::encode_rgba_png_bytes(out_w as u32, out_h as u32, &rgba, true)
            .map_err(|e| format!("NetCDF-4 PNG 编码失败: {e}"))?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
        preview_data_url = Value::String(format!("data:image/png;base64,{encoded}"));
    }

    Ok(json!({
        "ok": true,
        "kind": "raster",
        "path": trimmed_path,
        "file_name": file_name,
        "extension": ext_dot,
        "size_bytes": size_bytes,
        "can_map_preview": true,
        "map_preview_reason": Value::Null,
        "crs": sample.crs_wkt.unwrap_or_else(|| "EPSG:4326".to_owned()),
        "wgs84_bbox": bbox,
        "preview_data_url": preview_data_url,
        "vector_geojson": Value::Null,
        "aoi_geometry": Value::Null,
        "metadata": {
            "driver": "NetCDF-4/HDF5",
            "width": sample.full_width,
            "height": sample.full_height,
            "band_count": 1,
            "dtype": "float32",
            "variable": sample.variable_name,
            "units": sample.units,
            "feature_count": Value::Null,
            "fields": [],
            "display_field": Value::Null,
        }
    }))
}

#[allow(clippy::too_many_arguments)]
fn inspect_vector_file(
    service: &ApplicationService,
    engine: Option<&LazyNativeGisEngine>,
    opened_file: &mut std::fs::File,
    trimmed_path: &str,
    path: &Path,
    file_name: &str,
    ext: &str,
    ext_dot: &str,
    size_bytes: u64,
    render_preview: bool,
) -> Value {
    use std::io::{Read, Seek, SeekFrom};
    if ext == "geojson" || ext == "json" {
        return inspect_geojson_file_handle(
            service,
            opened_file,
            trimmed_path,
            file_name,
            ext,
            ext_dot,
            size_bytes,
            render_preview,
        );
    }
    if ext == "gpkg" {
        return json!({
            "ok": true,
            "kind": "vector",
            "path": trimmed_path,
            "file_name": file_name,
            "extension": ext_dot,
            "size_bytes": size_bytes,
            "can_map_preview": false,
            "map_preview_reason": "GeoPackage (.gpkg) 暂不支持地图直接叠加预览，可拖入对话区交给 AI 工具分析或转换",
            "crs": Value::Null,
            "wgs84_bbox": Value::Null,
            "preview_data_url": Value::Null,
            "vector_geojson": Value::Null,
            "aoi_geometry": Value::Null,
            "metadata": {
                "driver": "GPKG",
                "width": Value::Null,
                "height": Value::Null,
                "band_count": Value::Null,
                "dtype": Value::Null,
                "feature_count": Value::Null,
                "fields": [],
                "display_field": Value::Null,
            }
        });
    }

    if size_bytes > MAX_MAP_VECTOR_FILE_BYTES {
        return error_result(format!("该 .{ext} 文件超过 128 MB 地图叠加边界"));
    }
    if opened_file.seek(SeekFrom::Start(0)).is_err() {
        return error_result("文件不存在或无法读取");
    }
    let mut bytes = Vec::new();
    if opened_file
        .take(MAX_MAP_VECTOR_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || (bytes.len() as u64) > MAX_MAP_VECTOR_FILE_BYTES
    {
        return error_result("文件读取失败或超过 128 MB 上限");
    }
    let bundle = if ext == "shp" {
        match read_shapefile_sidecars(path) {
            Ok(sidecars) => sidecars,
            Err(reason) => {
                return json!({
                    "ok": true,
                    "kind": "vector",
                    "path": trimmed_path,
                    "file_name": file_name,
                    "extension": ext_dot,
                    "size_bytes": size_bytes,
                    "can_map_preview": false,
                    "map_preview_reason": format!("矢量文件暂无法直接叠加到地图（{reason}），仍可拖入对话区交给 AI 分析"),
                    "crs": Value::Null,
                    "wgs84_bbox": Value::Null,
                    "preview_data_url": Value::Null,
                    "vector_geojson": Value::Null,
                    "aoi_geometry": Value::Null,
                    "metadata": {
                        "driver": ext.to_ascii_uppercase(),
                        "width": Value::Null,
                        "height": Value::Null,
                        "band_count": Value::Null,
                        "dtype": Value::Null,
                        "feature_count": Value::Null,
                        "fields": [],
                        "display_field": Value::Null,
                    }
                });
            }
        }
    } else {
        Vec::new()
    };
    let owned_engine;
    let active_engine = match engine {
        Some(e) => e,
        None => {
            owned_engine = LazyNativeGisEngine::discover_product();
            &owned_engine
        }
    };
    match active_engine.import_map_vector_layer(file_name, &bytes, &bundle) {
        Ok(preview) => {
            let feature_count = preview.get("total_features").and_then(Value::as_u64);
            let fields = preview
                .get("fields")
                .cloned()
                .filter(Value::is_array)
                .unwrap_or_else(|| json!([]));
            let display_field = preview.get("display_field").cloned().unwrap_or(Value::Null);
            let geojson = preview.get("geojson").cloned().unwrap_or(Value::Null);
            let bbox_truncated = preview
                .get("features_truncated")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let wgs84_bbox = union_geojson_bbox_including_degenerate(&geojson)
                .or_else(|| resolve_vector_bbox_and_crs(&preview, &geojson).0);
            let resolved_crs = wgs84_bbox.map(|_| "EPSG:4326".to_owned());
            let mut aoi_geometry = Value::Null;
            let mut aoi_geometry_deferred = false;
            if render_preview && geojson.is_object() && wgs84_bbox.is_some() {
                let polygonal_features: Vec<Value> = geojson
                    .get("features")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|f| f.get("geometry").is_some_and(is_polygonal_geometry))
                    .take(500)
                    .cloned()
                    .collect();
                if !polygonal_features.is_empty() {
                    if within_eager_aoi_normalize_budget(&polygonal_features) {
                        let poly_fc = json!({
                            "type": "FeatureCollection",
                            "features": polygonal_features,
                        });
                        if let Ok(norm) = service.aoi_normalize(&ApplicationAoiNormalizeRequest {
                            geojson: poly_fc,
                            feature_ids: Vec::new(),
                            name_field: display_field.as_str().map(ToOwned::to_owned),
                            download_mode: Some("merge".to_owned()),
                        }) {
                            if let Some(geom) = norm.get("geometry") {
                                aoi_geometry = geom.clone();
                            }
                        }
                    } else {
                        aoi_geometry_deferred = true;
                    }
                }
            }
            let can_map_preview = wgs84_bbox.is_some();
            let map_preview_reason = if can_map_preview {
                None
            } else {
                Some(
                    "未能从该矢量文件中解析出有效的 WGS84 范围（仍可拖入对话区交给 AI 处理）"
                        .to_owned(),
                )
            };
            json!({
                "ok": true,
                "kind": "vector",
                "path": trimmed_path,
                "file_name": file_name,
                "extension": ext_dot,
                "size_bytes": size_bytes,
                "can_map_preview": can_map_preview,
                "map_preview_reason": map_preview_reason,
                "crs": resolved_crs,
                "wgs84_bbox": wgs84_bbox,
                "preview_data_url": Value::Null,
                "vector_geojson": if render_preview { geojson } else { Value::Null },
                "aoi_geometry": aoi_geometry,
                "aoi_geometry_deferred": aoi_geometry_deferred,
                "metadata": {
                    "driver": ext.to_ascii_uppercase(),
                    "width": Value::Null,
                    "height": Value::Null,
                    "band_count": Value::Null,
                    "dtype": Value::Null,
                    "feature_count": feature_count,
                    "fields": fields,
                    "display_field": display_field,
                    "bbox_truncated": bbox_truncated,
                }
            })
        }
        Err(err) => {
            let reason = err.to_string();
            if ext == "json" || ext == "zip" {
                return error_result(format!("该 .{ext} 文件不是有效的矢量数据（{reason}）"));
            }
            json!({
                "ok": true,
                "kind": "vector",
                "path": trimmed_path,
                "file_name": file_name,
                "extension": ext_dot,
                "size_bytes": size_bytes,
                "can_map_preview": false,
                "map_preview_reason": format!("矢量文件暂无法直接叠加到地图（{reason}），仍可拖入对话区交给 AI 分析"),
                "crs": Value::Null,
                "wgs84_bbox": Value::Null,
                "preview_data_url": Value::Null,
                "vector_geojson": Value::Null,
                "aoi_geometry": Value::Null,
                "metadata": {
                    "driver": ext.to_ascii_uppercase(),
                    "width": Value::Null,
                    "height": Value::Null,
                    "band_count": Value::Null,
                    "dtype": Value::Null,
                    "feature_count": Value::Null,
                    "fields": [],
                    "display_field": Value::Null,
                }
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use insar_application_service::ApplicationServiceConfig;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "eostage-local-gis-drop-{name}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn liveness_service() -> ApplicationService {
        ApplicationService::new(ApplicationServiceConfig::liveness_only())
    }

    #[test]
    fn rejects_empty_missing_directory_and_unsupported_paths() {
        let dir = temp_dir("reject");
        let service = liveness_service();
        let engine = LazyNativeGisEngine::unavailable();

        let empty = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: "   ".to_owned(),
                render_preview: true,
                max_preview_dim: None,
            },
        );
        assert_eq!(empty["ok"], false);

        let missing = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: dir.join("nope.tif").to_string_lossy().into_owned(),
                render_preview: true,
                max_preview_dim: None,
            },
        );
        assert_eq!(missing["ok"], false);

        let directory = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: dir.to_string_lossy().into_owned(),
                render_preview: false,
                max_preview_dim: None,
            },
        );
        assert_eq!(directory["ok"], false);

        let txt = dir.join("notes.txt");
        fs::write(&txt, b"hello").unwrap();
        let unsupported = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: txt.to_string_lossy().into_owned(),
                render_preview: false,
                max_preview_dim: None,
            },
        );
        assert_eq!(unsupported["ok"], false);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inspects_valid_geojson_with_bbox_and_features() {
        let dir = temp_dir("geojson");
        let path = dir.join("study.geojson");
        let content = json!({
            "type": "FeatureCollection",
            "features": [{
                "type": "Feature",
                "properties": { "name": "Hefei" },
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[117.1, 31.7], [117.4, 31.7], [117.4, 32.0], [117.1, 32.0], [117.1, 31.7]]]
                }
            }]
        });
        fs::write(&path, serde_json::to_vec(&content).unwrap()).unwrap();

        let service = liveness_service();
        let engine = LazyNativeGisEngine::unavailable();
        let result = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: path.to_string_lossy().into_owned(),
                render_preview: true,
                max_preview_dim: None,
            },
        );
        assert_eq!(result["ok"], true);
        assert_eq!(result["kind"], "vector");
        assert_eq!(result["can_map_preview"], true);
        assert_eq!(result["metadata"]["feature_count"], 1);
        assert_eq!(result["wgs84_bbox"], json!([117.1, 31.7, 117.4, 32.0]));
        assert!(result["vector_geojson"].is_object());
        assert!(result["aoi_geometry"].is_object());

        let light = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: path.to_string_lossy().into_owned(),
                render_preview: false,
                max_preview_dim: None,
            },
        );
        assert_eq!(light["ok"], true);
        assert_eq!(light["can_map_preview"], true);
        assert!(light["vector_geojson"].is_null());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gpkg_and_invalid_tif_gracefully_degrade_for_agent_reference() {
        let dir = temp_dir("degrade");
        let gpkg = dir.join("sample.gpkg");
        fs::write(&gpkg, b"SQLite format 3\0").unwrap();

        let tif = dir.join("broken.tif");
        fs::write(&tif, b"not a real tiff").unwrap();

        let service = liveness_service();
        let engine = LazyNativeGisEngine::unavailable();

        let gpkg_res = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: gpkg.to_string_lossy().into_owned(),
                render_preview: true,
                max_preview_dim: None,
            },
        );
        assert_eq!(gpkg_res["ok"], true);
        assert_eq!(gpkg_res["kind"], "vector");
        assert_eq!(gpkg_res["can_map_preview"], false);
        assert!(gpkg_res["map_preview_reason"]
            .as_str()
            .unwrap()
            .contains(".gpkg"));

        let tif_res = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: tif.to_string_lossy().into_owned(),
                render_preview: true,
                max_preview_dim: None,
            },
        );
        assert_eq!(tif_res["ok"], true);
        assert_eq!(tif_res["kind"], "raster");
        assert_eq!(tif_res["can_map_preview"], false);
        assert!(tif_res["map_preview_reason"]
            .as_str()
            .is_some_and(|s| !s.is_empty()));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_nul_path_generic_non_gis_json_zip_and_symlinks() {
        let dir = temp_dir("security");
        let service = liveness_service();
        let engine = LazyNativeGisEngine::unavailable();

        let nul_res = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: format!("{}\0bad.tif", dir.to_string_lossy()),
                render_preview: false,
                max_preview_dim: None,
            },
        );
        assert_eq!(nul_res["ok"], false);

        let plain_json = dir.join("package.json");
        fs::write(&plain_json, br#"{"name":"demo","version":"1.0.0"}"#).unwrap();
        let json_res = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: plain_json.to_string_lossy().into_owned(),
                render_preview: false,
                max_preview_dim: None,
            },
        );
        assert_eq!(json_res["ok"], false);
        assert!(json_res["error"]
            .as_str()
            .is_some_and(|s| s.contains(".json")));

        let plain_zip = dir.join("backup.zip");
        fs::write(&plain_zip, b"not a shapefile zip").unwrap();
        let zip_res = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: plain_zip.to_string_lossy().into_owned(),
                render_preview: false,
                max_preview_dim: None,
            },
        );
        assert_eq!(zip_res["ok"], false);
        assert!(zip_res["error"]
            .as_str()
            .is_some_and(|s| s.contains(".zip")));

        let target = dir.join("real.geojson");
        fs::write(&target, br#"{"type":"FeatureCollection","features":[]}"#).unwrap();
        let link = dir.join("link.geojson");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&target, &link).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&target, &link).is_ok();
        if linked {
            let link_res = inspect_local_gis_file(
                &service,
                Some(&engine),
                &InspectLocalGisFileRequest {
                    path: link.to_string_lossy().into_owned(),
                    render_preview: false,
                    max_preview_dim: None,
                },
            );
            assert_eq!(link_res["ok"], false);
            assert!(link_res["error"]
                .as_str()
                .is_some_and(|s| s.contains("符号链接")));
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn friendly_reason_does_not_misclassify_arbitrary_256_substring() {
        let reason = friendly_raster_preview_reason("block size 256 invalid", 1024, "tif");
        assert!(!reason.contains("超过 256 MB"));
        assert!(reason.contains("block size 256 invalid"));

        let over_limit =
            friendly_raster_preview_reason("too big", MAX_RASTER_PREVIEW_BYTES + 1, "tif");
        assert!(over_limit.contains("256 MB"));
    }

    #[test]
    fn vector_crs_and_bbox_do_not_fabricate_epsg4326_or_hide_truncation() {
        // Non-WGS84 projected coordinates without CRS header -> crs must be null, bbox must be null.
        let unlabelled_utm = json!({
            "type": "FeatureCollection",
            "features": [{
                "type": "Feature",
                "properties": {},
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[500000.0, 3500000.0], [501000.0, 3500000.0], [501000.0, 3501000.0], [500000.0, 3501000.0], [500000.0, 3500000.0]]]
                }
            }]
        });
        let preview_utm = json!({
            "features": [{ "bbox": { "west": 500000.0, "south": 3500000.0, "east": 501000.0, "north": 3501000.0 } }],
            "features_truncated": false,
            "total_features": 1
        });
        let (bbox, crs, truncated) = resolve_vector_bbox_and_crs(&preview_utm, &unlabelled_utm);
        assert_eq!(bbox, None);
        assert_eq!(crs, None);
        assert!(!truncated);

        // Explicit non-WGS84 CRS header even with small coordinates -> must report actual CRS and reject WGS84 bbox.
        let declared_non_wgs84 = json!({
            "type": "FeatureCollection",
            "crs": { "type": "name", "properties": { "name": "EPSG:32650" } },
            "features": [{
                "type": "Feature",
                "properties": {},
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[10.0, 10.0], [11.0, 10.0], [11.0, 11.0], [10.0, 11.0], [10.0, 10.0]]]
                }
            }]
        });
        let (bbox, crs, truncated) = resolve_vector_bbox_and_crs(&preview_utm, &declared_non_wgs84);
        assert_eq!(bbox, None);
        assert_eq!(crs.as_deref(), Some("EPSG:32650"));
        assert!(!truncated);

        // Truncated preview features WITH full geojson -> computes full union bbox, bbox_truncated = false.
        let full_fc = json!({
            "type": "FeatureCollection",
            "features": [
                { "type": "Feature", "properties": {}, "geometry": { "type": "Polygon", "coordinates": [[[100.0, 20.0], [101.0, 20.0], [101.0, 21.0], [100.0, 21.0], [100.0, 20.0]]] } },
                { "type": "Feature", "properties": {}, "geometry": { "type": "Polygon", "coordinates": [[[105.0, 25.0], [106.0, 25.0], [106.0, 26.0], [105.0, 26.0], [105.0, 25.0]]] } }
            ]
        });
        let trunc_preview = json!({
            "features": [{ "bbox": { "west": 100.0, "south": 20.0, "east": 101.0, "north": 21.0 } }],
            "features_truncated": true,
            "total_features": 2
        });
        let (bbox, crs, truncated) = resolve_vector_bbox_and_crs(&trunc_preview, &full_fc);
        assert_eq!(bbox, Some([100.0, 20.0, 106.0, 26.0]));
        assert_eq!(crs.as_deref(), Some("EPSG:4326"));
        assert!(!truncated);

        // Truncated preview features WITHOUT full geojson -> marks bbox_truncated = true honestly.
        let partial_fc = json!({
            "type": "FeatureCollection",
            "features": [
                { "type": "Feature", "properties": {}, "geometry": { "type": "Polygon", "coordinates": [[[100.0, 20.0], [101.0, 20.0], [101.0, 21.0], [100.0, 21.0], [100.0, 20.0]]] } }
            ]
        });
        let (bbox, crs, truncated) = resolve_vector_bbox_and_crs(&trunc_preview, &partial_fc);
        assert_eq!(bbox, Some([100.0, 20.0, 101.0, 21.0]));
        assert_eq!(crs.as_deref(), Some("EPSG:4326"));
        assert!(truncated);
    }

    #[test]
    fn inspects_kml_with_consecutive_duplicate_vertices_for_map_and_aoi() {
        let dir = temp_dir("kml-dedup");
        let kml_path = dir.join("dup_ring.kml");
        let kml = r#"<?xml version="1.0" encoding="UTF-8"?>
<kml xmlns="http://www.opengis.net/kml/2.2">
  <Document>
    <Placemark>
      <name>Hefei Dup</name>
      <Polygon>
        <outerBoundaryIs>
          <LinearRing>
            <coordinates>
              117.1,31.7,0 117.1,31.7,0 117.4,31.7,0 117.4,32.0,0 117.4,32.0,0 117.1,32.0,0
            </coordinates>
          </LinearRing>
        </outerBoundaryIs>
      </Polygon>
    </Placemark>
  </Document>
</kml>"#;
        fs::write(&kml_path, kml.as_bytes()).unwrap();

        let service = liveness_service();
        let engine = LazyNativeGisEngine::unavailable();

        // Map-layer drop path (local_gis_drop)
        let inspected = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: kml_path.to_string_lossy().into_owned(),
                render_preview: true,
                max_preview_dim: None,
            },
        );
        assert_eq!(inspected["ok"], true);
        assert_eq!(inspected["kind"], "vector");
        assert_eq!(inspected["can_map_preview"], true);
        assert_eq!(inspected["crs"], "EPSG:4326");
        assert_eq!(inspected["wgs84_bbox"], json!([117.1, 31.7, 117.4, 32.0]));
        assert!(inspected["vector_geojson"].is_object());
        assert!(inspected["aoi_geometry"].is_object());
        let ring = inspected["aoi_geometry"]["coordinates"][0]
            .as_array()
            .expect("normalized ring");
        assert_eq!(
            ring.len(),
            5,
            "consecutive duplicates must collapse and auto-close"
        );

        // AOI-panel drop path (aoi_import -> aoi_normalize)
        let aoi_preview = service
            .aoi_import(&ApplicationAoiImportRequest {
                source: "path".to_owned(),
                path: Some(kml_path.to_string_lossy().into_owned()),
                ..Default::default()
            })
            .expect("aoi_import should accept KML with consecutive duplicate vertices");
        let aoi_norm = service
            .aoi_normalize(&ApplicationAoiNormalizeRequest {
                geojson: aoi_preview["geojson"].clone(),
                feature_ids: Vec::new(),
                name_field: aoi_preview["display_field"].as_str().map(ToOwned::to_owned),
                download_mode: Some("merge".to_owned()),
            })
            .expect("aoi_normalize should succeed for deduplicated KML ring");
        assert_eq!(aoi_norm["bbox"]["west"], 117.1);
        assert_eq!(aoi_norm["bbox"]["south"], 31.7);
        assert_eq!(aoi_norm["bbox"]["east"], 117.4);
        assert_eq!(aoi_norm["bbox"]["north"], 32.0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn top_level_wkt_crs_classification_rejects_projected_and_compound_wgs84() {
        let proj_wkt = r#"PROJCS["WGS 84 / UTM zone 50N",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],UNIT["metre",1]]"#;
        let proj_wkt2 = r#"PROJCRS["WGS 84 / UTM zone 50N",BASEGEOGCRS["WGS 84"],UNIT["metre",1]]"#;
        let compound_wkt = r#"COMPD_CS["WGS 84 + EGM96 height",GEOGCS["WGS 84"],VERT_CS["EGM96"]]"#;
        let compound_wkt2 = r#"COMPOUNDCRS["WGS 84 + EGM96",GEOGCRS["WGS 84"],VERTCRS["EGM96"]]"#;
        let local_wkt = r#"LOCAL_CS["WGS 84 local grid",UNIT["metre",1]]"#;
        let eng_wkt = r#"ENGCRS["WGS 84 site grid"]"#;
        let vert_wkt = r#"VERT_CS["WGS 84 ellipsoid height"]"#;
        let vert_wkt2 = r#"VERTCRS["WGS 84 ellipsoid height"]"#;
        let geocc_paren_wkt = r#"GEOCCS("WGS 84",DATUM("WGS_1984"))"#;
        let geocc_bracket_wkt = r#"GEOCCS["WGS 84",DATUM["WGS_1984"]]"#;

        for wkt in [
            proj_wkt,
            proj_wkt2,
            compound_wkt,
            compound_wkt2,
            local_wkt,
            eng_wkt,
            vert_wkt,
            vert_wkt2,
            geocc_paren_wkt,
            geocc_bracket_wkt,
            "WGS 84 / UTM zone 50N",
            "arbitrary text mentioning 4326",
            "EPSG:3857 (derived from WGS 84)",
        ] {
            assert!(
                !is_wgs84_crs_label(wkt),
                "non-geographic CRS must not be classified as WGS84: {wkt}"
            );
        }

        // Small metre bounds under PROJCS["WGS 84 / UTM zone 50N", GEOGCS["WGS 84", ...]]
        // must NOT be accepted as a WGS84 bbox or fabricated as EPSG:4326.
        let small_metre_fc = json!({
            "type": "FeatureCollection",
            "crs": { "type": "name", "properties": { "name": proj_wkt } },
            "features": [{
                "type": "Feature",
                "properties": {},
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[0.0, 0.0], [100.0, 0.0], [100.0, 50.0], [0.0, 50.0], [0.0, 0.0]]]
                }
            }]
        });
        let small_metre_preview = json!({
            "features": [{ "bbox": { "west": 0.0, "south": 0.0, "east": 100.0, "north": 50.0 } }],
            "features_truncated": false,
            "total_features": 1
        });
        let (bbox, crs, truncated) =
            resolve_vector_bbox_and_crs(&small_metre_preview, &small_metre_fc);
        assert_eq!(bbox, None);
        assert_eq!(crs.as_deref(), Some(proj_wkt));
        assert!(!truncated);

        // Positive checks: genuine top-level geographic WGS84 definitions remain accepted.
        assert!(is_wgs84_crs_label("EPSG:4326"));
        assert!(is_wgs84_crs_label("OGC:CRS84"));
        assert!(is_wgs84_crs_label("EPSG:4490"));
        assert!(is_wgs84_crs_label("CGCS2000"));
        assert!(is_wgs84_crs_label(r#"GEOGCS["WGS 84",DATUM["WGS_1984"]]"#));
        assert!(is_wgs84_crs_label(
            r#"GEOGCRS["WGS 84",DATUM["World Geodetic System 1984"]]"#
        ));
    }

    #[cfg(unix)]
    #[test]
    fn inspect_local_gis_file_rejects_symlinked_shapefile_sidecar() {
        let dir = temp_dir("sidecar-symlink");
        let shp = dir.join("study.shp");
        let target_dbf = dir.join("target.dbf");
        let link_dbf = dir.join("study.dbf");
        fs::write(&shp, vec![0u8; 100]).unwrap();
        fs::write(&target_dbf, vec![0u8; 32]).unwrap();
        std::os::unix::fs::symlink(&target_dbf, &link_dbf).unwrap();

        let service = liveness_service();
        let engine = LazyNativeGisEngine::unavailable();
        let res = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: shp.to_string_lossy().into_owned(),
                render_preview: true,
                max_preview_dim: None,
            },
        );
        assert_eq!(res["ok"], true);
        assert_eq!(res["can_map_preview"], false);
        assert!(
            res["map_preview_reason"]
                .as_str()
                .is_some_and(|s| s.contains("study.dbf") && s.contains("不安全链接")),
            "expected sidecar symlink rejection reason, got: {res}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn projected_epsg3857_geojson_with_small_coords_is_not_misclassified_as_wgs84() {
        let dir = temp_dir("geojson-3857");
        let path = dir.join("small_mercator.geojson");
        let content = json!({
            "type": "FeatureCollection",
            "crs": { "type": "name", "properties": { "name": "EPSG:3857" } },
            "features": [{
                "type": "Feature",
                "properties": { "name": "SmallMetres" },
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0], [0.0, 0.0]]]
                }
            }]
        });
        fs::write(&path, serde_json::to_vec(&content).unwrap()).unwrap();

        let service = liveness_service();
        let engine = LazyNativeGisEngine::unavailable();
        let res = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: path.to_string_lossy().into_owned(),
                render_preview: true,
                max_preview_dim: None,
            },
        );
        assert_eq!(res["ok"], true);
        assert_eq!(res["can_map_preview"], false);
        assert_eq!(res["crs"], "EPSG:3857");
        assert!(res["wgs84_bbox"].is_null());
        assert!(res["vector_geojson"].is_null());
        assert!(res["aoi_geometry"].is_null());
        assert!(res["map_preview_reason"]
            .as_str()
            .is_some_and(|s| s.contains("EPSG:3857")));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inspects_point_linestring_and_mixed_geojson_while_rejecting_plain_json() {
        let dir = temp_dir("geojson-general");
        let service = liveness_service();
        let engine = LazyNativeGisEngine::unavailable();

        // Point
        let point_path = dir.join("station.geojson");
        fs::write(
            &point_path,
            serde_json::to_vec(&json!({
                "type": "Feature",
                "properties": { "name": "Station A" },
                "geometry": { "type": "Point", "coordinates": [117.2, 31.8] }
            }))
            .unwrap(),
        )
        .unwrap();
        let pt_res = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: point_path.to_string_lossy().into_owned(),
                render_preview: true,
                max_preview_dim: None,
            },
        );
        assert_eq!(pt_res["ok"], true);
        assert_eq!(pt_res["can_map_preview"], true);
        assert_eq!(pt_res["crs"], "EPSG:4326");
        assert!(pt_res["wgs84_bbox"].is_array());
        assert!(pt_res["vector_geojson"].is_object());
        assert!(pt_res["aoi_geometry"].is_null());

        // LineString
        let line_path = dir.join("track.geojson");
        fs::write(
            &line_path,
            serde_json::to_vec(&json!({
                "type": "FeatureCollection",
                "features": [{
                    "type": "Feature",
                    "properties": { "name": "Fault Line" },
                    "geometry": { "type": "LineString", "coordinates": [[117.1, 31.7], [117.5, 31.9]] }
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        let ln_res = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: line_path.to_string_lossy().into_owned(),
                render_preview: true,
                max_preview_dim: None,
            },
        );
        assert_eq!(ln_res["ok"], true);
        assert_eq!(ln_res["can_map_preview"], true);
        assert!(ln_res["vector_geojson"].is_object());
        assert!(ln_res["aoi_geometry"].is_null());

        // Mixed Point + Polygon
        let mixed_path = dir.join("mixed.geojson");
        fs::write(
            &mixed_path,
            serde_json::to_vec(&json!({
                "type": "FeatureCollection",
                "features": [
                    {
                        "type": "Feature",
                        "properties": { "name": "Ref Point" },
                        "geometry": { "type": "Point", "coordinates": [117.2, 31.8] }
                    },
                    {
                        "type": "Feature",
                        "properties": { "name": "AOI Poly" },
                        "geometry": {
                            "type": "Polygon",
                            "coordinates": [[[117.1, 31.7], [117.4, 31.7], [117.4, 32.0], [117.1, 32.0], [117.1, 31.7]]]
                        }
                    }
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let mx_res = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: mixed_path.to_string_lossy().into_owned(),
                render_preview: true,
                max_preview_dim: None,
            },
        );
        assert_eq!(mx_res["ok"], true);
        assert_eq!(mx_res["can_map_preview"], true);
        assert_eq!(mx_res["metadata"]["feature_count"], 2);
        assert!(mx_res["vector_geojson"].is_object());
        assert!(mx_res["aoi_geometry"].is_object());

        // Plain non-GeoJSON JSON must still be rejected
        let hello_path = dir.join("plain_hello.json");
        fs::write(&hello_path, br#"{"hello":"world"}"#).unwrap();
        let hello_res = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: hello_path.to_string_lossy().into_owned(),
                render_preview: true,
                max_preview_dim: None,
            },
        );
        assert_eq!(hello_res["ok"], false);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn large_438_polygon_shapefile_zip_loads_under_500ms_debug() {
        use std::io::Write;
        let dir = temp_dir("swot_438_poly_perf");
        let zip_path = dir.join("synthetic_lakesp_438.zip");

        // Build a valid Shapefile (type 5 = Polygon) with 438 lake polygons,
        // including a complex multi-part polygon with holes & islands inside holes.
        let mut shp_records: Vec<u8> = Vec::new();
        for i in 0..438u32 {
            let ox = 32.0 + (i % 22) as f64 * 0.25;
            let oy = -2.0 + (i / 22) as f64 * 0.25;
            let (parts, pts): (Vec<i32>, Vec<[f64; 2]>) = if i == 0 {
                // 1 outer ring + 20 disjoint holes
                let mut parts = vec![0i32];
                let mut pts = vec![
                    [ox, oy],
                    [ox + 0.2, oy],
                    [ox + 0.2, oy + 0.2],
                    [ox, oy + 0.2],
                    [ox, oy],
                ];
                for h in 0..20u32 {
                    parts.push(pts.len() as i32);
                    let hx = ox + 0.01 + (h % 5) as f64 * 0.035;
                    let hy = oy + 0.01 + (h / 5) as f64 * 0.035;
                    pts.extend_from_slice(&[
                        [hx, hy],
                        [hx, hy + 0.02],
                        [hx + 0.02, hy + 0.02],
                        [hx + 0.02, hy],
                        [hx, hy],
                    ]);
                }
                (parts, pts)
            } else {
                (
                    vec![0i32],
                    vec![
                        [ox, oy],
                        [ox + 0.1, oy],
                        [ox + 0.1, oy + 0.1],
                        [ox, oy + 0.1],
                        [ox, oy],
                    ],
                )
            };
            let content_len = 44 + parts.len() * 4 + pts.len() * 16;
            shp_records.extend_from_slice(&(i + 1).to_be_bytes());
            shp_records.extend_from_slice(&((content_len / 2) as i32).to_be_bytes());
            shp_records.extend_from_slice(&5i32.to_le_bytes()); // Polygon
            let mut min_x = f64::INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for &[x, y] in &pts {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
            for v in [min_x, min_y, max_x, max_y] {
                shp_records.extend_from_slice(&v.to_le_bytes());
            }
            shp_records.extend_from_slice(&(parts.len() as i32).to_le_bytes());
            shp_records.extend_from_slice(&(pts.len() as i32).to_le_bytes());
            for p in &parts {
                shp_records.extend_from_slice(&p.to_le_bytes());
            }
            for &[x, y] in &pts {
                shp_records.extend_from_slice(&x.to_le_bytes());
                shp_records.extend_from_slice(&y.to_le_bytes());
            }
        }
        let mut shp = vec![0u8; 100];
        shp[0..4].copy_from_slice(&9994i32.to_be_bytes());
        let file_len_words = ((100 + shp_records.len()) / 2) as i32;
        shp[24..28].copy_from_slice(&file_len_words.to_be_bytes());
        shp[28..32].copy_from_slice(&1000i32.to_le_bytes());
        shp[32..36].copy_from_slice(&5i32.to_le_bytes());
        for (off, v) in [(36, 32.0f64), (44, -2.0f64), (52, 38.0f64), (60, 4.0f64)] {
            shp[off..off + 8].copy_from_slice(&v.to_le_bytes());
        }
        shp.extend_from_slice(&shp_records);

        let prj = br#"GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]]"#;
        let file = fs::File::create(&zip_path).expect("create zip");
        let mut writer = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        writer
            .start_file("synthetic_lakesp_438.shp", opts)
            .expect("start shp");
        writer.write_all(&shp).expect("write shp");
        writer
            .start_file("synthetic_lakesp_438.prj", opts)
            .expect("start prj");
        writer.write_all(prj).expect("write prj");
        writer.finish().expect("finish zip");

        let service = liveness_service();
        let engine = LazyNativeGisEngine::discover_product();
        let t0 = std::time::Instant::now();
        let res = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: zip_path.to_string_lossy().into_owned(),
                render_preview: true,
                max_preview_dim: None,
            },
        );
        let elapsed = t0.elapsed();
        assert_eq!(res["ok"], true, "res={res}");
        assert_eq!(res["can_map_preview"], true);
        assert_eq!(res["metadata"]["feature_count"], 438);
        assert!(res["vector_geojson"]["features"].as_array().unwrap().len() == 438);
        // Must skip the slow eager aoi_normalize merge on large multi-polygon layers
        assert!(res["aoi_geometry"].is_null());
        assert_eq!(res["aoi_geometry_deferred"], true);
        // Polygon 0 retains all 20 interior holes
        assert_eq!(
            res["vector_geojson"]["features"][0]["geometry"]["coordinates"]
                .as_array()
                .unwrap()
                .len(),
            21
        );
        assert!(
            elapsed < std::time::Duration::from_millis(500),
            "438-polygon LakeSP zip took {elapsed:?} (expected < 500ms in debug mode)"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn raster_inspection_payload_exposes_colormap_and_stretch_fields() {
        let dir = temp_dir("raster-meta-fields");
        let tif_path = dir.join("los_velocity_test.tif");
        fs::write(&tif_path, b"not-a-real-tif").unwrap();

        let service = liveness_service();
        let engine = LazyNativeGisEngine::unavailable();
        let res = inspect_local_gis_file(
            &service,
            Some(&engine),
            &InspectLocalGisFileRequest {
                path: tif_path.to_string_lossy().into_owned(),
                render_preview: false,
                max_preview_dim: None,
            },
        );
        assert_eq!(res["ok"], true);
        assert_eq!(res["kind"], "raster");
        let obj = res.as_object().expect("raster response object");
        assert!(obj.contains_key("colormap_id"));
        assert!(obj.contains_key("stretch_vmin"));
        assert!(obj.contains_key("stretch_vmax"));
        assert!(obj.contains_key("zero_anchored"));
        assert!(res["colormap_id"].is_null());
        assert!(res["stretch_vmin"].is_null());
        assert!(res["stretch_vmax"].is_null());
        assert!(res["zero_anchored"].is_null());

        let _ = fs::remove_dir_all(&dir);
    }
}
