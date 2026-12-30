//! Standalone 7-Primitive Open Science Agent extension tools.
//!
//! 2 read-only tools (`catalog_discover`):
//! - `open_science_discover`
//! - `open_science_query_vector`
//!
//! 1 confirmation-gated side-effect tool (`transfer_job`):
//! - `open_science_materialize`
//!
//! Strictly decoupled from `geodata_tools.rs` (0 diff in frozen legacy module).
//! Every tool output passes through `crate::gee_cloud_suite::sanitize_for_agent_trace`.

use std::path::Path;

use insar_agent_model::ToolDescription;
use insar_core::ProxyPolicy;
use insar_provider::open_science::models::validate_bbox;
use insar_provider::open_science::{
    parse_aoi_geojson, query_arcgis_layer, search_open_science, validate_owid_slug,
    validate_public_https_url, ArcgisLayerQueryRequest, OpenScienceClientConfig,
    OpenScienceSearchRequest, OpenScienceSource,
};
use serde_json::{json, Value};

use crate::gee_cloud_suite::sanitize_for_agent_trace;
use crate::open_science_commands::{
    download_open_science_file_to_subdir_core, materialize_owid_to_workspace_core,
    query_and_persist_arcgis_layer_core, sanitize_open_science_filename, DownloadLimits,
    OpenScienceDownloadFileRequest,
};

pub const READ_ONLY_TOOLS: &[&str] = &["open_science_discover", "open_science_query_vector"];
pub const SIDE_EFFECT_TOOLS: &[&str] = &["open_science_materialize"];

const MAX_AGENT_SAMPLE_FEATURES: usize = 25;
const DEFAULT_AGENT_SAMPLE_FEATURES: usize = 10;
const MAX_AGENT_PAGE_SIZE: u32 = 100;
const MAX_AGENT_ARCGIS_FEATURES: usize = 5_000;
const MAX_AGENT_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
const MAX_AGENT_WHERE_LEN: usize = 512;

pub fn is_open_science_tool(tool_id: &str) -> bool {
    READ_ONLY_TOOLS.contains(&tool_id) || SIDE_EFFECT_TOOLS.contains(&tool_id)
}

pub fn is_read_only(tool_id: &str) -> bool {
    READ_ONLY_TOOLS.contains(&tool_id)
}

pub fn is_side_effect(tool_id: &str) -> bool {
    SIDE_EFFECT_TOOLS.contains(&tool_id)
}

fn s_prop(desc: &str) -> Value {
    json!({"type": "string", "description": desc})
}

fn i_prop(desc: &str) -> Value {
    json!({"type": "integer", "description": desc})
}

fn mk_tool(name: &str, desc: &str, props: Value, required: &[&str]) -> ToolDescription {
    ToolDescription {
        name: name.into(),
        description: desc.into(),
        parameters: json!({
            "type": "object",
            "properties": props,
            "required": required,
            "additionalProperties": false,
        }),
    }
}

pub fn extension_tools() -> Vec<ToolDescription> {
    vec![
        mk_tool(
            "open_science_discover",
            "Read-only: federated discovery across DataCite, Zenodo, Figshare, STAC Index, CKAN spatial portals (e.g. Data.gov), Our World in Data (OWID), ArcGIS FeatureServer NTAD layers, and Curated Geoscience Picks (PANGAEA/BODC/FAO).",
            json!({
                "query": s_prop("Topic, DOI, sensor, or keyword query."),
                "sources": {
                    "type": "array",
                    "description": "Optional list of sources to query.",
                    "items": {
                        "type": "string",
                        "enum": [
                            "datacite",
                            "zenodo",
                            "figshare",
                            "stac_index",
                            "ckan",
                            "owid",
                            "arcgis_feature",
                            "curated_picks"
                        ]
                    }
                },
                "bbox": {
                    "type": "array",
                    "description": "Optional WGS84 [min_lon, min_lat, max_lon, max_lat].",
                    "items": {"type": "number"},
                    "minItems": 4,
                    "maxItems": 4
                },
                "aoi_geojson": {
                    "type": "object",
                    "description": "Optional GeoJSON Polygon/MultiPolygon/Feature/FeatureCollection for exact local spatial filtering."
                },
                "portal_ids": {
                    "type": "array",
                    "description": "Optional CKAN portal IDs, ArcGIS layer IDs, or curated pick provider IDs.",
                    "items": {"type": "string"}
                },
                "resource_formats": {
                    "type": "array",
                    "description": "Optional canonical format filter tokens (GEOJSON, CSV, GEOTIFF, SHAPEFILE, PARQUET, NETCDF).",
                    "items": {"type": "string"}
                },
                "year_from": i_prop("Optional minimum publication year."),
                "year_to": i_prop("Optional maximum publication year."),
                "license": s_prop("Optional license substring filter (e.g. CC-BY-4.0)."),
                "page": i_prop("Page number (>= 1)."),
                "page_size": i_prop("Page size (1..=100, default 20).")
            }),
            &[],
        ),
        mk_tool(
            "open_science_query_vector",
            "Read-only: bounded ArcGIS FeatureServer /query?f=geojson spatial preview returning counts, bbox, truncation status, and sample feature properties without writing to disk.",
            json!({
                "layer_id": s_prop("Declarative ArcGIS layer ID (e.g. ntad_bridges, ntad_railways, ntad_pipelines_ng, ntad_roads_nhs)."),
                "bbox": {
                    "type": "array",
                    "description": "WGS84 [min_lon, min_lat, max_lon, max_lat]. Required unless aoi_geojson is provided.",
                    "items": {"type": "number"},
                    "minItems": 4,
                    "maxItems": 4
                },
                "aoi_geojson": {
                    "type": "object",
                    "description": "Optional GeoJSON Polygon/MultiPolygon/Feature/FeatureCollection for exact local polygon intersection."
                },
                "where_clause": s_prop("Optional ArcGIS SQL WHERE filter (default 1=1)."),
                "max_features": i_prop("Optional feature cap (1..=5000)."),
                "out_fields": {
                    "type": "array",
                    "description": "Optional subset of attribute field names.",
                    "items": {"type": "string"}
                },
                "sample_limit": i_prop("Max sample features returned in summary (1..=25, default 10).")
            }),
            &["layer_id"],
        ),
        mk_tool(
            "open_science_materialize",
            "Confirm-gated (propose_plan required): download a public Open Science asset, materialize an OWID CSV + citation sidecar pair, or save a bounded ArcGIS FeatureServer GeoJSON into <workspace_root>/downloads/open_science/.",
            json!({
                "kind": {
                    "type": "string",
                    "enum": ["file", "owid", "arcgis_layer"],
                    "description": "Materialization mode: file (CKAN/DataCite/Zenodo/Figshare asset), owid (CSV + .meta.json pair), or arcgis_layer (bounded GeoJSON vector)."
                },
                "download_url": s_prop("Required for kind=file: public HTTPS asset URL."),
                "filename": s_prop("Required for kind=file: safe target filename."),
                "checksum": s_prop("Optional sha256:<hex> or md5:<hex> checksum for kind=file."),
                "expected_size_bytes": i_prop("Optional expected byte size (<= 512 MiB) for kind=file."),
                "dataset_id": s_prop("Optional dataset DOI or ID provenance tag."),
                "subdir": s_prop("Optional confined subfolder under downloads/open_science/ (e.g. ckan)."),
                "slug": s_prop("Required for kind=owid: validated OWID Grapher chart slug."),
                "layer_id": s_prop("Required for kind=arcgis_layer: declarative ArcGIS layer ID."),
                "bbox": {
                    "type": "array",
                    "description": "WGS84 [min_lon, min_lat, max_lon, max_lat] for kind=arcgis_layer.",
                    "items": {"type": "number"},
                    "minItems": 4,
                    "maxItems": 4
                },
                "aoi_geojson": {
                    "type": "object",
                    "description": "Optional GeoJSON AOI polygon for kind=arcgis_layer."
                },
                "where_clause": s_prop("Optional SQL WHERE filter for kind=arcgis_layer."),
                "max_features": i_prop("Optional feature cap (1..=5000) for kind=arcgis_layer."),
                "out_fields": {
                    "type": "array",
                    "description": "Optional attribute field list for kind=arcgis_layer.",
                    "items": {"type": "string"}
                },
                "workspace_id": s_prop("Optional target workspace ID.")
            }),
            &["kind"],
        ),
    ]
}

fn err_val(tool_id: &str, code: &str, msg: impl Into<String>) -> Value {
    sanitize_for_agent_trace(&json!({
        "ok": false,
        "tool_id": tool_id,
        "code": code,
        "error": msg.into(),
    }))
}

fn strip_internal_keys(input: &Value) -> Value {
    let mut out = input.clone();
    if let Some(obj) = out.as_object_mut() {
        obj.retain(|k, _| !k.starts_with("_eostage_"));
    }
    out
}

fn parse_bbox_opt(input: &Value, tool_id: &str) -> Result<Option<[f64; 4]>, Value> {
    let Some(raw) = input.get("bbox") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let Some(arr) = raw.as_array() else {
        return Err(err_val(
            tool_id,
            "TOOL_ARGS_INVALID",
            "bbox must be a 4-element [min_lon, min_lat, max_lon, max_lat] array",
        ));
    };
    if arr.len() != 4 {
        return Err(err_val(
            tool_id,
            "TOOL_ARGS_INVALID",
            "bbox must contain exactly 4 finite numbers",
        ));
    }
    let (Some(w), Some(s), Some(e), Some(n)) = (
        arr[0].as_f64(),
        arr[1].as_f64(),
        arr[2].as_f64(),
        arr[3].as_f64(),
    ) else {
        return Err(err_val(
            tool_id,
            "TOOL_ARGS_INVALID",
            "bbox coordinates must be finite numbers",
        ));
    };
    let bbox = validate_bbox([w, s, e, n])
        .map_err(|err| err_val(tool_id, "TOOL_ARGS_INVALID", err.to_string()))?;
    Ok(Some(bbox))
}

fn parse_string_array_opt(
    input: &Value,
    key: &str,
    tool_id: &str,
) -> Result<Option<Vec<String>>, Value> {
    let Some(raw) = input.get(key) else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let Some(arr) = raw.as_array() else {
        return Err(err_val(
            tool_id,
            "TOOL_ARGS_INVALID",
            format!("{key} must be an array of strings"),
        ));
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(s) = item.as_str() else {
            return Err(err_val(
                tool_id,
                "TOOL_ARGS_INVALID",
                format!("{key} elements must be strings"),
            ));
        };
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_owned());
        }
    }
    Ok(Some(out))
}

fn validate_arcgis_where_opt(input: &Value, tool_id: &str) -> Result<Option<String>, Value> {
    let Some(raw) = input.get("where_clause") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let Some(s) = raw.as_str() else {
        return Err(err_val(
            tool_id,
            "TOOL_ARGS_INVALID",
            "where_clause must be a string",
        ));
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > MAX_AGENT_WHERE_LEN
        || trimmed.bytes().any(|b| b.is_ascii_control())
        || trimmed.contains(';')
        || trimmed.contains("--")
        || trimmed.contains("/*")
        || trimmed.contains("*/")
    {
        return Err(err_val(
            tool_id,
            "TOOL_ARGS_INVALID",
            "where_clause exceeds limit or contains disallowed SQL characters",
        ));
    }
    Ok(Some(trimmed.to_owned()))
}

fn validate_arcgis_layer_id(raw: &str, tool_id: &str) -> Result<String, Value> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(err_val(
            tool_id,
            "TOOL_ARGS_INVALID",
            format!("invalid ArcGIS layer_id '{raw}'"),
        ));
    }
    Ok(trimmed.to_owned())
}

fn parse_discover_request(input: &Value, tool_id: &str) -> Result<OpenScienceSearchRequest, Value> {
    let clean = strip_internal_keys(input);
    let Some(obj) = clean.as_object() else {
        return Err(err_val(
            tool_id,
            "TOOL_ARGS_INVALID",
            "input must be a JSON object",
        ));
    };

    let query = match obj.get("query") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(_) => {
            return Err(err_val(
                tool_id,
                "TOOL_ARGS_INVALID",
                "query must be a string",
            ));
        }
    };

    let sources: Option<Vec<OpenScienceSource>> = match obj.get("sources") {
        None | Some(Value::Null) => None,
        Some(val) => Some(serde_json::from_value(val.clone()).map_err(|err| {
            err_val(
                tool_id,
                "TOOL_ARGS_INVALID",
                format!("invalid sources array: {err}"),
            )
        })?),
    };

    let bbox = parse_bbox_opt(&clean, tool_id)?;
    let aoi_geojson = match obj.get("aoi_geojson") {
        None | Some(Value::Null) => None,
        Some(val) => {
            parse_aoi_geojson(val)
                .map_err(|err| err_val(tool_id, "TOOL_ARGS_INVALID", err.to_string()))?;
            Some(val.clone())
        }
    };
    let portal_ids = parse_string_array_opt(&clean, "portal_ids", tool_id)?;
    let resource_formats = parse_string_array_opt(&clean, "resource_formats", tool_id)?;

    let year_from = match obj.get("year_from") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let n = v.as_u64().ok_or_else(|| {
                err_val(tool_id, "TOOL_ARGS_INVALID", "year_from must be an integer")
            })?;
            let yr = u16::try_from(n)
                .map_err(|_| err_val(tool_id, "TOOL_ARGS_INVALID", "year_from out of u16 range"))?;
            Some(yr)
        }
    };
    let year_to = match obj.get("year_to") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let n = v.as_u64().ok_or_else(|| {
                err_val(tool_id, "TOOL_ARGS_INVALID", "year_to must be an integer")
            })?;
            let yr = u16::try_from(n)
                .map_err(|_| err_val(tool_id, "TOOL_ARGS_INVALID", "year_to out of u16 range"))?;
            Some(yr)
        }
    };

    let license = match obj.get("license") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            return Err(err_val(
                tool_id,
                "TOOL_ARGS_INVALID",
                "license must be a string",
            ));
        }
    };

    let page = match obj.get("page") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let n = v
                .as_u64()
                .filter(|&n| n >= 1)
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| {
                    err_val(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        "page must be a positive integer",
                    )
                })?;
            Some(n)
        }
    };

    let page_size = match obj.get("page_size") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let n = v
                .as_u64()
                .filter(|&n| (1..=u64::from(MAX_AGENT_PAGE_SIZE)).contains(&n))
                .map(|n| n as u32)
                .ok_or_else(|| {
                    err_val(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        format!("page_size must be an integer in 1..={MAX_AGENT_PAGE_SIZE}"),
                    )
                })?;
            Some(n)
        }
    };

    let req = OpenScienceSearchRequest {
        query,
        sources,
        bbox,
        aoi_geojson,
        portal_ids,
        resource_formats,
        year_from,
        year_to,
        license,
        page,
        page_size,
    };
    req.normalized()
        .map_err(|err| err_val(tool_id, "TOOL_ARGS_INVALID", err.to_string()))?;
    Ok(req)
}

fn parse_arcgis_query_request(
    input: &Value,
    tool_id: &str,
    save_to_workspace: bool,
) -> Result<(ArcgisLayerQueryRequest, usize), Value> {
    let clean = strip_internal_keys(input);
    let layer_id_raw = clean
        .get("layer_id")
        .and_then(Value::as_str)
        .ok_or_else(|| err_val(tool_id, "TOOL_ARGS_INVALID", "missing required `layer_id`"))?;
    let layer_id = validate_arcgis_layer_id(layer_id_raw, tool_id)?;

    let bbox = parse_bbox_opt(&clean, tool_id)?;
    let aoi_geojson = match clean.get("aoi_geojson") {
        None | Some(Value::Null) => None,
        Some(val) => {
            parse_aoi_geojson(val)
                .map_err(|err| err_val(tool_id, "TOOL_ARGS_INVALID", err.to_string()))?;
            Some(val.clone())
        }
    };
    if bbox.is_none() && aoi_geojson.is_none() {
        return Err(err_val(
            tool_id,
            "TOOL_ARGS_INVALID",
            "ArcGIS vector query requires `bbox` or `aoi_geojson`",
        ));
    }

    let where_clause = validate_arcgis_where_opt(&clean, tool_id)?;
    let out_fields = parse_string_array_opt(&clean, "out_fields", tool_id)?;
    if let Some(ref fields) = out_fields {
        for f in fields {
            if f.len() > 128 || !f.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return Err(err_val(
                    tool_id,
                    "TOOL_ARGS_INVALID",
                    format!("invalid out_fields identifier '{f}'"),
                ));
            }
        }
    }

    let max_features = match clean.get("max_features") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let n = v
                .as_u64()
                .filter(|&n| (1..=MAX_AGENT_ARCGIS_FEATURES as u64).contains(&n))
                .map(|n| n as usize)
                .ok_or_else(|| {
                    err_val(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        format!(
                            "max_features must be an integer in 1..={MAX_AGENT_ARCGIS_FEATURES}"
                        ),
                    )
                })?;
            Some(n)
        }
    };

    let sample_limit = match clean.get("sample_limit") {
        None | Some(Value::Null) => DEFAULT_AGENT_SAMPLE_FEATURES,
        Some(v) => v
            .as_u64()
            .filter(|&n| (1..=MAX_AGENT_SAMPLE_FEATURES as u64).contains(&n))
            .map(|n| n as usize)
            .ok_or_else(|| {
                err_val(
                    tool_id,
                    "TOOL_ARGS_INVALID",
                    format!("sample_limit must be an integer in 1..={MAX_AGENT_SAMPLE_FEATURES}"),
                )
            })?,
    };

    let workspace_id = clean
        .get("workspace_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    Ok((
        ArcgisLayerQueryRequest {
            layer_id,
            bbox,
            aoi_geojson,
            where_clause,
            max_features,
            out_fields,
            save_to_workspace,
            workspace_id,
        },
        sample_limit,
    ))
}

fn validate_materialize_input(input: &Value, allow_loopback: bool) -> Result<(), Value> {
    let tool_id = "open_science_materialize";
    let clean = strip_internal_keys(input);
    let kind = clean
        .get("kind")
        .and_then(Value::as_str)
        .map(str::trim)
        .ok_or_else(|| err_val(tool_id, "TOOL_ARGS_INVALID", "missing required `kind`"))?;

    match kind {
        "file" => {
            let download_url = clean
                .get("download_url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    err_val(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        "kind=file requires non-empty `download_url`",
                    )
                })?;
            if !allow_loopback {
                validate_public_https_url(download_url)
                    .map_err(|err| err_val(tool_id, "OPEN_SCIENCE_BLOCKED_URL", err.to_string()))?;
            }
            let filename = clean
                .get("filename")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    err_val(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        "kind=file requires `filename`",
                    )
                })?;
            sanitize_open_science_filename(filename).map_err(|err| {
                err_val(tool_id, &err.code, err.context.unwrap_or(err.message_key))
            })?;
            if let Some(sz_val) = clean.get("expected_size_bytes").filter(|v| !v.is_null()) {
                let sz = sz_val.as_u64().ok_or_else(|| {
                    err_val(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        "expected_size_bytes must be an unsigned integer",
                    )
                })?;
                if sz > MAX_AGENT_DOWNLOAD_BYTES {
                    return Err(err_val(
                        tool_id,
                        "OPEN_SCIENCE_FILE_TOO_LARGE",
                        format!("expected_size_bytes exceeds {MAX_AGENT_DOWNLOAD_BYTES} bytes"),
                    ));
                }
            }
            if let Some(subdir) = clean
                .get("subdir")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if subdir.len() > 32
                    || !subdir.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'
                    })
                {
                    return Err(err_val(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        "subdir must be a safe lowercase ASCII segment",
                    ));
                }
            }
            Ok(())
        }
        "owid" => {
            let slug = clean.get("slug").and_then(Value::as_str).ok_or_else(|| {
                err_val(tool_id, "TOOL_ARGS_INVALID", "kind=owid requires `slug`")
            })?;
            validate_owid_slug(slug)
                .map_err(|err| err_val(tool_id, "TOOL_ARGS_INVALID", err.to_string()))?;
            Ok(())
        }
        "arcgis_layer" => {
            let _ = parse_arcgis_query_request(&clean, tool_id, true)?;
            Ok(())
        }
        other => Err(err_val(
            tool_id,
            "TOOL_ARGS_INVALID",
            format!("unsupported kind '{other}'; expected file, owid, or arcgis_layer"),
        )),
    }
}

pub fn validate_input(tool_id: &str, input: &Value) -> Option<Value> {
    if !is_open_science_tool(tool_id) {
        return None;
    }
    match tool_id {
        "open_science_discover" => parse_discover_request(input, tool_id).err(),
        "open_science_query_vector" => parse_arcgis_query_request(input, tool_id, false).err(),
        "open_science_materialize" => validate_materialize_input(input, false).err(),
        _ => None,
    }
}

pub fn validate_execution_input(tool_id: &str, input: &Value) -> Option<Value> {
    validate_input(tool_id, input)
}

fn feature_collection_bbox(fc: &Value) -> Option<[f64; 4]> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    fn visit_coords(
        val: &Value,
        min_x: &mut f64,
        min_y: &mut f64,
        max_x: &mut f64,
        max_y: &mut f64,
    ) {
        let Some(arr) = val.as_array() else {
            return;
        };
        if arr.len() >= 2 && arr[0].is_f64() && arr[1].is_f64() {
            if let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64()) {
                if x.is_finite() && y.is_finite() {
                    *min_x = min_x.min(x);
                    *min_y = min_y.min(y);
                    *max_x = max_x.max(x);
                    *max_y = max_y.max(y);
                }
            }
            return;
        }
        for child in arr {
            visit_coords(child, min_x, min_y, max_x, max_y);
        }
    }

    let features = fc.get("features").and_then(Value::as_array)?;
    for feat in features {
        if let Some(coords) = feat.get("geometry").and_then(|g| g.get("coordinates")) {
            visit_coords(coords, &mut min_x, &mut min_y, &mut max_x, &mut max_y);
        }
    }
    if min_x.is_finite() && min_y.is_finite() && max_x.is_finite() && max_y.is_finite() {
        Some([min_x, min_y, max_x, max_y])
    } else {
        None
    }
}

pub fn execute(
    tool_id: &str,
    input: &Value,
    workspace_id: Option<&str>,
    workspace_root: Option<&Path>,
    proxy_policy: ProxyPolicy,
) -> Value {
    let config = OpenScienceClientConfig::default().with_proxy_policy(proxy_policy);
    execute_with_config(
        tool_id,
        input,
        workspace_id,
        workspace_root,
        &config,
        &DownloadLimits::default(),
    )
}

pub(crate) fn execute_with_config(
    tool_id: &str,
    input: &Value,
    workspace_id: Option<&str>,
    workspace_root: Option<&Path>,
    config: &OpenScienceClientConfig,
    limits: &DownloadLimits,
) -> Value {
    let clean = strip_internal_keys(input);
    match tool_id {
        "open_science_discover" => {
            let req = match parse_discover_request(&clean, tool_id) {
                Ok(r) => r,
                Err(err) => return err,
            };
            match search_open_science(&req, config) {
                Ok(resp) => {
                    let compact_hits: Vec<Value> = resp
                        .hits
                        .into_iter()
                        .map(|h| {
                            let files: Vec<Value> = h
                                .files
                                .into_iter()
                                .take(10)
                                .map(|f| {
                                    json!({
                                        "name": f.name,
                                        "download_url": f.download_url,
                                        "size_bytes": f.size_bytes,
                                        "checksum": f.checksum,
                                        "media_type": f.media_type,
                                    })
                                })
                                .collect();
                            json!({
                                "id": h.id,
                                "doi": h.doi,
                                "title": h.title,
                                "description": h.description,
                                "publisher": h.publisher,
                                "publication_year": h.publication_year,
                                "license": h.license,
                                "source": h.source,
                                "landing_url": h.landing_url,
                                "bbox": h.bbox,
                                "portal_id": h.portal_id,
                                "citation_text": h.citation_text,
                                "units": h.units,
                                "overlap_ratio": h.overlap_ratio,
                                "file_count": h.file_count,
                                "files_loaded": h.files_loaded,
                                "files": files,
                            })
                        })
                        .collect();
                    sanitize_for_agent_trace(&json!({
                        "ok": true,
                        "tool_id": tool_id,
                        "total": resp.total,
                        "returned": compact_hits.len(),
                        "hits": compact_hits,
                        "per_source_status": resp.per_source_status,
                        "warnings": resp.warnings,
                    }))
                }
                Err(err) => err_val(tool_id, "OPEN_SCIENCE_DISCOVER_FAILED", err.to_string()),
            }
        }
        "open_science_query_vector" => {
            let (req, sample_limit) = match parse_arcgis_query_request(&clean, tool_id, false) {
                Ok(pair) => pair,
                Err(err) => return err,
            };
            match query_arcgis_layer(&req, config) {
                Ok(res) => {
                    let computed_bbox = feature_collection_bbox(&res.feature_collection);
                    let sample_features: Vec<Value> = res
                        .feature_collection
                        .get("features")
                        .and_then(Value::as_array)
                        .map(|feats| {
                            feats
                                .iter()
                                .take(sample_limit)
                                .map(|f| {
                                    json!({
                                        "id": f.get("id").cloned().unwrap_or(Value::Null),
                                        "geometry_type": f.get("geometry").and_then(|g| g.get("type")).cloned().unwrap_or(Value::Null),
                                        "properties": f.get("properties").cloned().unwrap_or_else(|| json!({})),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    sanitize_for_agent_trace(&json!({
                        "ok": true,
                        "tool_id": tool_id,
                        "layer_id": res.layer_id,
                        "portal_id": res.portal_id,
                        "display_name": res.display_name,
                        "publisher": res.publisher,
                        "geometry_type": res.geometry_type,
                        "feature_count": res.feature_count,
                        "vertex_count": res.vertex_count,
                        "pages_fetched": res.pages_fetched,
                        "bytes_fetched": res.bytes_fetched,
                        "truncated": res.truncated,
                        "truncation_reason": res.truncation_reason,
                        "bbox": computed_bbox,
                        "default_style": res.default_style,
                        "sample_features": sample_features,
                    }))
                }
                Err(err) => err_val(tool_id, "OPEN_SCIENCE_VECTOR_QUERY_FAILED", err.to_string()),
            }
        }
        "open_science_materialize" => {
            if let Err(err) = validate_materialize_input(&clean, limits.allow_loopback) {
                return err;
            }
            let Some(ws_root) = workspace_root else {
                return err_val(
                    tool_id,
                    "OPEN_SCIENCE_WORKSPACE_UNAVAILABLE",
                    "no active project workspace available for materialization",
                );
            };
            let ws_id = workspace_id.unwrap_or("active");
            let kind = clean
                .get("kind")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            match kind {
                "file" => {
                    let dl_req = OpenScienceDownloadFileRequest {
                        download_url: clean["download_url"].as_str().unwrap_or("").to_owned(),
                        filename: clean["filename"].as_str().unwrap_or("").to_owned(),
                        checksum: clean
                            .get("checksum")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        expected_size_bytes: clean
                            .get("expected_size_bytes")
                            .and_then(Value::as_u64),
                        workspace_id: Some(ws_id.to_owned()),
                        dataset_id: clean
                            .get("dataset_id")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    };
                    let subdir = clean
                        .get("subdir")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let res = match subdir {
                        Some(sub) => download_open_science_file_to_subdir_core(
                            &dl_req,
                            ws_id,
                            ws_root,
                            &["downloads", "open_science", sub],
                            false,
                            config.proxy_policy,
                            limits,
                        ),
                        None => download_open_science_file_to_subdir_core(
                            &dl_req,
                            ws_id,
                            ws_root,
                            &["downloads", "open_science"],
                            false,
                            config.proxy_policy,
                            limits,
                        ),
                    };
                    match res {
                        Ok(saved) => sanitize_for_agent_trace(&json!({
                            "ok": true,
                            "tool_id": tool_id,
                            "kind": "file",
                            "workspace_id": saved.workspace_id,
                            "workspace_relative_path": saved.relative_path,
                            "filename": saved.filename,
                            "bytes_written": saved.bytes_written,
                            "checksum_status": saved.checksum_status,
                            "computed_sha256": saved.computed_sha256,
                        })),
                        Err(err) => {
                            err_val(tool_id, &err.code, err.context.unwrap_or(err.message_key))
                        }
                    }
                }
                "owid" => {
                    let slug = clean["slug"].as_str().unwrap_or("");
                    match materialize_owid_to_workspace_core(slug, ws_id, ws_root, config, limits) {
                        Ok(saved) => sanitize_for_agent_trace(&json!({
                            "ok": true,
                            "tool_id": tool_id,
                            "kind": "owid",
                            "workspace_id": saved.workspace_id,
                            "slug": saved.slug,
                            "title": saved.title,
                            "citation": saved.citation,
                            "units": saved.units,
                            "csv_relative_path": saved.csv_relative_path,
                            "meta_relative_path": saved.meta_relative_path,
                            "csv_bytes_written": saved.csv_bytes_written,
                            "csv_sha256": saved.csv_sha256,
                            "meta_bytes_written": saved.meta_bytes_written,
                            "retrieved_at_utc": saved.retrieved_at_utc,
                        })),
                        Err(err) => {
                            err_val(tool_id, &err.code, err.context.unwrap_or(err.message_key))
                        }
                    }
                }
                "arcgis_layer" => {
                    let (req, _) = match parse_arcgis_query_request(&clean, tool_id, true) {
                        Ok(pair) => pair,
                        Err(err) => return err,
                    };
                    match query_and_persist_arcgis_layer_core(&req, Some(ws_root), config) {
                        Ok((res, _path)) => sanitize_for_agent_trace(&json!({
                            "ok": true,
                            "tool_id": tool_id,
                            "kind": "arcgis_layer",
                            "workspace_id": ws_id,
                            "layer_id": res.layer_id,
                            "portal_id": res.portal_id,
                            "display_name": res.display_name,
                            "publisher": res.publisher,
                            "geometry_type": res.geometry_type,
                            "feature_count": res.feature_count,
                            "vertex_count": res.vertex_count,
                            "pages_fetched": res.pages_fetched,
                            "bytes_fetched": res.bytes_fetched,
                            "truncated": res.truncated,
                            "truncation_reason": res.truncation_reason,
                            "default_style": res.default_style,
                            "workspace_relative_path": res.workspace_relative_path,
                        })),
                        Err(err) => {
                            err_val(tool_id, &err.code, err.context.unwrap_or(err.message_key))
                        }
                    }
                }
                other => err_val(
                    tool_id,
                    "TOOL_ARGS_INVALID",
                    format!("unsupported materialization kind '{other}'"),
                ),
            }
        }
        _ => err_val(tool_id, "TOOL_UNKNOWN", format!("unknown tool '{tool_id}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;
    use std::time::Duration;

    use insar_provider::open_science::{ArcgisLayerSpec, ArcgisLayerStyle};

    #[test]
    fn tool_classification_and_input_validation_fail_closed() {
        assert!(is_open_science_tool("open_science_discover"));
        assert!(is_open_science_tool("open_science_query_vector"));
        assert!(is_open_science_tool("open_science_materialize"));
        assert!(!is_open_science_tool("open_geodata_query"));

        assert!(is_read_only("open_science_discover"));
        assert!(is_read_only("open_science_query_vector"));
        assert!(!is_read_only("open_science_materialize"));
        assert!(is_side_effect("open_science_materialize"));
        assert!(!is_side_effect("open_science_discover"));

        // Invalid slug fails validation before any network or disk work
        let bad_slug = validate_input(
            "open_science_materialize",
            &json!({"kind": "owid", "slug": "../etc/passwd"}),
        )
        .expect("traversal slug must be denied");
        assert_eq!(bad_slug["ok"], false);
        assert_eq!(bad_slug["code"], "TOOL_ARGS_INVALID");

        // Invalid bbox fails validation
        let bad_bbox = validate_input(
            "open_science_query_vector",
            &json!({"layer_id": "ntad_bridges", "bbox": [200.0, 10.0, 210.0, 20.0]}),
        )
        .expect("out-of-range bbox must be denied");
        assert_eq!(bad_bbox["ok"], false);

        // Non-HTTPS URL fails file materialization validation
        let bad_url = validate_input(
            "open_science_materialize",
            &json!({
                "kind": "file",
                "download_url": "http://127.0.0.1/secret.csv",
                "filename": "secret.csv"
            }),
        )
        .expect("non-https loopback URL must be denied");
        assert_eq!(bad_url["ok"], false);
        assert_eq!(bad_url["code"], "OPEN_SCIENCE_BLOCKED_URL");
    }

    #[test]
    fn open_science_agent_outputs_pass_trace_sanitization_and_safe_value() {
        let discover = execute_with_config(
            "open_science_discover",
            &json!({
                "query": "subsidence",
                "sources": ["curated_picks"]
            }),
            None,
            None,
            &OpenScienceClientConfig::default(),
            &DownloadLimits::default(),
        );
        assert_eq!(discover["ok"], true);
        assert!(discover["returned"].as_u64().unwrap_or(0) >= 1);
        assert_eq!(
            insar_agent::run::safe_value(&discover).expect("discover passes safe_value"),
            discover
        );

        // Mock ArcGIS server returning a feature with secret-like property name to verify trace scrubbing
        let geojson_body = r#"{
            "type": "FeatureCollection",
            "features": [
                {
                    "type": "Feature",
                    "id": 1,
                    "geometry": {"type": "Point", "coordinates": [-122.2, 37.8]},
                    "properties": {
                        "OBJECTID": 1,
                        "FACILITY_CARRIED_007": "I-80 BAY BRIDGE",
                        "api_key": "SHOULD_BE_STRIPPED",
                        "url": "https://internal.example/raw"
                    }
                }
            ]
        }"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/geo+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            geojson_body.len(),
            geojson_body
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });

        let config = OpenScienceClientConfig {
            allow_loopback_base_urls: true,
            proxy_policy: ProxyPolicy::Direct,
            arcgis_metadata_cache_ttl: Duration::ZERO,
            arcgis_layers_override: Some(vec![ArcgisLayerSpec {
                id: "ntad_bridges".into(),
                portal_id: "bts_ntad".into(),
                display_name: "NTAD Bridges".into(),
                publisher: "BTS".into(),
                category: "linear_infrastructure".into(),
                geometry_type: "Point".into(),
                service_url: format!("http://{addr}/FeatureServer/0"),
                out_fields: vec!["OBJECTID".into(), "FACILITY_CARRIED_007".into()],
                default_max_record_count: 1000,
                default_style: ArcgisLayerStyle {
                    color: "#f59e0b".into(),
                    radius: Some(4.0),
                    width: None,
                },
            }]),
            ..Default::default()
        };

        let vec_res = execute_with_config(
            "open_science_query_vector",
            &json!({
                "layer_id": "ntad_bridges",
                "bbox": [-122.5, 37.5, -122.0, 38.0]
            }),
            None,
            None,
            &config,
            &DownloadLimits::default(),
        );
        handle.join().unwrap();

        assert_eq!(vec_res["ok"], true);
        assert_eq!(vec_res["feature_count"], 1);
        let sample_props = &vec_res["sample_features"][0]["properties"];
        assert_eq!(sample_props["FACILITY_CARRIED_007"], "I-80 BAY BRIDGE");
        assert!(
            sample_props.get("api_key").is_none(),
            "sanitize_for_agent_trace must strip api_key"
        );
        assert!(
            sample_props.get("url").is_none(),
            "sanitize_for_agent_trace must strip raw url"
        );
        assert_eq!(
            insar_agent::run::safe_value(&vec_res).expect("query_vector passes safe_value"),
            vec_res
        );
    }
}
