//! Agent tool adapter over the one desktop ApplicationService. It shares the
//! service's Store lease and scheduler; it never opens a Store of its own.
use std::collections::HashSet;
use std::sync::Arc;

use insar_agent::{
    executor::ErrorClass,
    host::UnifiedApplication,
    session::{HostError, StoreAccess},
};
use insar_core::{
    AgentWorkingAoiSetInput, SnapshotItem, StoreTaskCommand, StoreTaskPageRequest,
    StoreUpdateTaskRequest, TaskStateCommandKind, TypedError, UnifiedSearchRequest,
};
use insar_store::{StoreTaskEventPageRequest, StoreWorkbenchPageRequest, TaskStore};
use serde_json::{json, Map, Value};

use crate::{
    AdminBoundaryResolveRequest, AdminBoundaryResult, AdminBoundarySearchRequest,
    ApplicationService, ApplicationServiceError, ApplicationSetWorkingAoiRequest,
    GeoBoundaryResolveRequest, StoreBatchPageRequest, UnifiedCreateTaskOptions, UnifiedTaskAction,
};

fn code_class(code: &str) -> ErrorClass {
    if code.contains("CREDENTIAL")
        || code.contains("UNAUTHORIZED")
        || code.contains("FORBIDDEN")
        || code.contains("AUTH")
        || code.contains("SESSION")
    {
        ErrorClass::Authentication
    } else if code.contains("NETWORK")
        || code.contains("TRANSPORT")
        || code.contains("TIMEOUT")
        || code.contains("RATE_LIMITED")
        || code.contains("HTTP_SERVER")
        || code.contains("SERVER_ERROR")
        || code == "CDSE_ODATA_HTTP_FAILURE"
    {
        ErrorClass::Transient
    } else if code.contains("INVALID") || code.contains("NOT_FOUND") {
        ErrorClass::InvalidParameters
    } else if code.contains("UNSUPPORTED") || code.contains("UNAVAILABLE") {
        ErrorClass::Unsupported
    } else {
        ErrorClass::Business
    }
}
fn service_error(error: ApplicationServiceError) -> ErrorClass {
    match &error {
        ApplicationServiceError::UsgsM2m(err) if err.code_str() == "USGS_M2M_REMOTE_ERROR" => {
            if err.is_transient_upstream() {
                ErrorClass::Transient
            } else if err.is_non_retryable_client_error() {
                ErrorClass::InvalidParameters
            } else {
                code_class(err.code_str())
            }
        }
        ApplicationServiceError::Provider(err) if err.code == "USGS_M2M_REMOTE_ERROR" => {
            match err
                .debug_context
                .get("http_status")
                .and_then(parse_u64_value)
            {
                Some(500..=599) => ErrorClass::Transient,
                Some(400 | 404) => ErrorClass::InvalidParameters,
                _ => code_class(error.code()),
            }
        }
        _ => code_class(error.code()),
    }
}
fn typed_error(error: TypedError) -> ErrorClass {
    code_class(&error.code)
}
fn to_value<T: serde::Serialize>(value: &T) -> Result<Value, ErrorClass> {
    serde_json::to_value(value).map_err(|_| ErrorClass::Internal)
}
fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn normalize_flight_direction_str(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "A" | "ASC" | "ASCENDING" => Some("ASCENDING"),
        "D" | "DESC" | "DESCENDING" => Some("DESCENDING"),
        _ => None,
    }
}

fn item_meta_str<'a>(item: &'a SnapshotItem, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        item.metadata
            .get(*key)
            .or_else(|| item.payload.get(*key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    })
}

fn parse_i64_value(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|v| i64::try_from(v).ok()))
        .or_else(|| value.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn parse_u64_value(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_i64().and_then(|v| u64::try_from(v).ok()))
        .or_else(|| value.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
}

fn item_meta_i64(item: &SnapshotItem, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|key| {
        item.metadata
            .get(*key)
            .or_else(|| item.payload.get(*key))
            .and_then(parse_i64_value)
    })
}

fn item_size_bytes(item: &SnapshotItem) -> Option<u64> {
    if let Some(expected) = item
        .asset_access
        .as_ref()
        .and_then(|access| access.expected_size_bytes)
    {
        return Some(expected);
    }
    for key in ["size_bytes", "file_size_remote"] {
        if let Some(bytes) = item
            .metadata
            .get(key)
            .or_else(|| item.payload.get(key))
            .and_then(parse_u64_value)
        {
            return Some(bytes);
        }
    }
    let asset_entry_bytes = |entry: &Value| -> Option<u64> {
        let obj = entry.as_object()?;
        ["size_bytes", "bytes", "file_size", "file:size"]
            .iter()
            .find_map(|key| obj.get(*key).and_then(parse_u64_value))
    };
    for assets in [item.metadata.get("assets"), item.payload.get("assets")]
        .into_iter()
        .flatten()
    {
        let mut total: u64 = 0;
        let mut any = false;
        match assets {
            Value::Array(entries) => {
                for entry in entries {
                    if let Some(bytes) = asset_entry_bytes(entry) {
                        total = total.saturating_add(bytes);
                        any = true;
                    }
                }
            }
            Value::Object(map) => {
                for entry in map.values() {
                    if let Some(bytes) = asset_entry_bytes(entry) {
                        total = total.saturating_add(bytes);
                        any = true;
                    }
                }
            }
            _ => {}
        }
        if any {
            return Some(total);
        }
    }
    None
}

fn collect_bounds_from_json(val: &Value, bounds: &mut Option<[f64; 4]>) {
    match val {
        Value::Array(arr) => {
            if let (Some(lon), Some(lat)) = (
                arr.first().and_then(Value::as_f64),
                arr.get(1).and_then(Value::as_f64),
            ) {
                if lon.is_finite() && lat.is_finite() {
                    *bounds = Some(match *bounds {
                        Some([w, s, e, n]) => [w.min(lon), s.min(lat), e.max(lon), n.max(lat)],
                        None => [lon, lat, lon, lat],
                    });
                }
                return;
            }
            for item in arr {
                collect_bounds_from_json(item, bounds);
            }
        }
        Value::Object(obj) => {
            for key in ["coordinates", "geometry", "geojson"] {
                if let Some(sub) = obj.get(key) {
                    collect_bounds_from_json(sub, bounds);
                }
            }
        }
        _ => {}
    }
}

fn map_geojson_bbox(map: &Map<String, Value>) -> Option<[f64; 4]> {
    let mut bounds = None;
    collect_bounds_from_json(&Value::Object(map.clone()), &mut bounds);
    bounds.filter(|b| b[2] > b[0] && b[3] > b[1])
}

fn item_bbox(item: &SnapshotItem) -> Option<[f64; 4]> {
    if let Some(fp) = item.footprint_geojson.as_ref() {
        if let Some(b) = map_geojson_bbox(fp) {
            return Some(b);
        }
    }
    item.metadata
        .get("bbox")
        .or_else(|| item.payload.get("bbox"))
        .and_then(|v| serde_json::from_value::<[f64; 4]>(v.clone()).ok())
        .filter(|b| b.iter().all(|x| x.is_finite()) && b[2] > b[0] && b[3] > b[1])
}

fn compute_aoi_overlap_pct(item: &SnapshotItem, aoi_bbox: Option<[f64; 4]>) -> Option<f64> {
    let aoi = aoi_bbox?;
    let aoi_area = (aoi[2] - aoi[0]) * (aoi[3] - aoi[1]);
    if !aoi_area.is_finite() || aoi_area <= 0.0 {
        return None;
    }
    let scene = item_bbox(item)?;
    let w = aoi[0].max(scene[0]);
    let s = aoi[1].max(scene[1]);
    let e = aoi[2].min(scene[2]);
    let n = aoi[3].min(scene[3]);
    if e <= w || n <= s {
        return Some(0.0);
    }
    let inter_area = (e - w) * (n - s);
    let pct = ((inter_area / aoi_area) * 100.0).clamp(0.0, 100.0);
    Some((pct * 10.0).round() / 10.0)
}

struct SarOrbitalFields {
    orbit_direction: Option<&'static str>,
    track: Option<i64>,
    frame: Option<i64>,
}

fn extract_sar_orbital_fields(item: &SnapshotItem) -> SarOrbitalFields {
    let mut orbit_direction = item_meta_str(item, &["flight_direction", "orbit_direction"])
        .and_then(normalize_flight_direction_str);
    let mut track = item_meta_i64(
        item,
        &[
            "relative_orbit",
            "path",
            "path_number",
            "track_number",
            "track",
        ],
    );
    let mut frame = item_meta_i64(item, &["frame", "frame_number"]);

    if orbit_direction.is_none() || track.is_none() || frame.is_none() {
        let parsed = insar_core::parse_nisar_granule_tokens(&item.display_name)
            .or_else(|| insar_core::parse_nisar_granule_tokens(&item.item_id));
        if let Some(tokens) = parsed {
            if orbit_direction.is_none() {
                orbit_direction = match tokens.direction {
                    'A' => Some("ASCENDING"),
                    'D' => Some("DESCENDING"),
                    _ => None,
                };
            }
            if track.is_none() {
                track = Some(i64::from(tokens.track));
            }
            if frame.is_none() {
                frame = Some(i64::from(tokens.frame));
            }
        }
    }

    SarOrbitalFields {
        orbit_direction,
        track,
        frame,
    }
}

fn build_track_frame_groups(items: &[Value]) -> Option<Value> {
    use std::collections::BTreeMap;
    #[derive(Default)]
    struct GroupAgg {
        count: u64,
        max_overlap_pct: Option<f64>,
    }
    let mut groups: BTreeMap<(String, Option<i64>, Option<i64>), GroupAgg> = BTreeMap::new();
    for item in items {
        let dir = item
            .get("orbit_direction")
            .or_else(|| item.get("flight_direction"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let track = item
            .get("track")
            .or_else(|| item.get("relative_orbit"))
            .or_else(|| item.get("orbit"))
            .and_then(Value::as_i64);
        let frame = item.get("frame").and_then(Value::as_i64);
        if dir.is_none() && track.is_none() && frame.is_none() {
            continue;
        }
        let agg = groups
            .entry((dir.unwrap_or_default(), track, frame))
            .or_default();
        agg.count += 1;
        if let Some(pct) = item.get("aoi_overlap_pct").and_then(Value::as_f64) {
            agg.max_overlap_pct = Some(match agg.max_overlap_pct {
                Some(prev) => prev.max(pct),
                None => pct,
            });
        }
    }
    if groups.is_empty() {
        return None;
    }
    let out: Vec<Value> = groups
        .into_iter()
        .map(|((dir, track, frame), agg)| {
            let mut m = Map::new();
            if !dir.is_empty() {
                m.insert("orbit_direction".to_owned(), Value::String(dir));
            }
            if let Some(t) = track {
                m.insert("track".to_owned(), Value::from(t));
            }
            if let Some(f) = frame {
                m.insert("frame".to_owned(), Value::from(f));
            }
            m.insert("count".to_owned(), Value::from(agg.count));
            if let Some(pct) = agg.max_overlap_pct {
                m.insert("aoi_overlap_pct_max".to_owned(), json!(pct));
            }
            Value::Object(m)
        })
        .collect();
    Some(Value::Array(out))
}

/// One scene as the Agent sees it when no `fields` are requested: scalar
/// identity and orbital metadata only. Provider payloads, download URLs,
/// asset manifests, raw metadata bags and dense geometry stay in the Store so
/// a full page of 100 scenes fits comfortably inside the batch_page result
/// budget. `selected` reflects the real stored workbench checked set for this
/// batch, not provider metadata.
fn batch_page_item_summary(
    item: &SnapshotItem,
    checked: &HashSet<String>,
    batch_aoi_bbox: Option<[f64; 4]>,
) -> Value {
    let mut map = Map::new();
    map.insert("item_id".to_owned(), Value::String(item.item_id.clone()));
    map.insert(
        "display_name".to_owned(),
        Value::String(item.display_name.clone()),
    );
    map.insert(
        "acquisition_datetime".to_owned(),
        item.acquisition_datetime
            .clone()
            .map(Value::String)
            .unwrap_or(Value::Null),
    );
    if let Some(acq) = item.acquisition_datetime.as_deref() {
        map.insert("acquisition_time".to_owned(), Value::String(acq.to_owned()));
    }
    let orbital = extract_sar_orbital_fields(item);
    if let Some(dir) = orbital.orbit_direction {
        map.insert("flight_direction".to_owned(), Value::String(dir.to_owned()));
        map.insert("orbit_direction".to_owned(), Value::String(dir.to_owned()));
    }
    if let Some(orbit) = orbital.track {
        map.insert("relative_orbit".to_owned(), Value::from(orbit));
        map.insert("track".to_owned(), Value::from(orbit));
    }
    if let Some(frame) = orbital.frame {
        map.insert("frame".to_owned(), Value::from(frame));
    }
    if let Some(pct) = compute_aoi_overlap_pct(item, batch_aoi_bbox) {
        map.insert("aoi_overlap_pct".to_owned(), json!(pct));
    }
    for key in ["polarization", "beam_mode", "processing_level", "platform"] {
        if let Some(val) = item_meta_str(item, &[key]) {
            map.insert(key.to_owned(), Value::String(val.to_owned()));
        }
    }
    if let Some(sensor) = item_meta_str(item, &["sensor", "instrument"]) {
        map.insert("sensor".to_owned(), Value::String(sensor.to_owned()));
    }
    if let Some(size_bytes) = item_size_bytes(item) {
        map.insert("size_bytes".to_owned(), Value::from(size_bytes));
    }
    map.insert(
        "selected".to_owned(),
        batch_page_field_value(item, "selected", checked, batch_aoi_bbox),
    );
    Value::Object(map)
}

/// Soft byte budget for one serialized `batch_page` tool result produced by
/// this application adapter. It bounds what the in-process Agent tool result
/// carries so a full compact page survives intact instead of being blindly
/// sliced by the generic history-truncation pass. When a caller explicitly asks
/// for heavy verbose fields the projection is capped cleanly here with
/// structured recovery metadata (never a broken mid-JSON cut). Note this is the
/// adapter's own budget: a separate MCP transport (insar-agent-mcp) applies its
/// own smaller result cap to external MCP server replies, so this guard does
/// not claim to bypass that transport limit.
const BATCH_PAGE_RESULT_BUDGET_BYTES: usize = 48 * 1024;

/// Map a caller-supplied field name (canonical or a common alias) to the
/// canonical key emitted in the compact projection. Unknown names return
/// `None` and are reported to the caller as a warning rather than panicking.
fn resolve_batch_page_field(name: &str) -> Option<&'static str> {
    match name.trim() {
        "item_id" | "id" | "scene_id" => Some("item_id"),
        "filename" | "name" | "display_name" => Some("filename"),
        "acquisition_date"
        | "date"
        | "acquisition_datetime"
        | "datetime"
        | "acquired"
        | "acquisition_time" => Some("acquisition_date"),
        "flight_direction" | "direction" => Some("flight_direction"),
        "orbit_direction" => Some("orbit_direction"),
        "orbit" | "relative_orbit" | "path" | "path_number" | "track_number" => Some("orbit"),
        "track" => Some("track"),
        "frame" | "frame_number" => Some("frame"),
        "aoi_overlap_pct" => Some("aoi_overlap_pct"),
        "polarization" | "pol" => Some("polarization"),
        "beam_mode" | "beam" => Some("beam_mode"),
        "processing_level" | "level" => Some("processing_level"),
        "platform" | "satellite" => Some("platform"),
        "sensor" => Some("sensor"),
        "size_bytes" | "size" => Some("size_bytes"),
        "provider" | "provider_id" => Some("provider"),
        "selected" => Some("selected"),
        "bbox" | "bounds" => Some("bbox"),
        "footprint" | "footprint_geojson" | "geometry" => Some("footprint"),
        "metadata" => Some("metadata"),
        "payload" => Some("payload"),
        "assets" => Some("assets"),
        "download_url" | "url" => Some("download_url"),
        "properties" => Some("properties"),
        _ => None,
    }
}

/// Resolve the requested `fields` list. `Ok((None, []))` means the caller
/// omitted `fields` (or passed an empty array) and gets the compact default.
/// Unknown names are collected into the ignored list; when *every* requested
/// name is unknown the call is refused as a clear invalid-parameter error.
fn resolve_batch_page_fields(
    fields: Option<&[String]>,
) -> Result<(Option<Vec<&'static str>>, Vec<String>), ErrorClass> {
    let Some(names) = fields else {
        return Ok((None, Vec::new()));
    };
    if names.is_empty() {
        return Ok((None, Vec::new()));
    }
    let mut resolved: Vec<&'static str> = Vec::new();
    let mut ignored: Vec<String> = Vec::new();
    for name in names {
        match resolve_batch_page_field(name) {
            Some(key) => {
                if !resolved.contains(&key) {
                    resolved.push(key);
                }
            }
            None => {
                let trimmed = name.trim();
                if !trimmed.is_empty() {
                    ignored.push(trimmed.to_owned());
                }
            }
        }
    }
    if resolved.is_empty() {
        return Err(ErrorClass::InvalidParameters);
    }
    Ok((Some(resolved), ignored))
}

fn batch_page_field_value(
    item: &SnapshotItem,
    key: &str,
    checked: &HashSet<String>,
    batch_aoi_bbox: Option<[f64; 4]>,
) -> Value {
    match key {
        "item_id" => Value::String(item.item_id.clone()),
        "filename" => Value::String(item.display_name.clone()),
        "acquisition_date" => item
            .acquisition_datetime
            .clone()
            .map(Value::String)
            .unwrap_or(Value::Null),
        "flight_direction" | "orbit_direction" => extract_sar_orbital_fields(item)
            .orbit_direction
            .map(|dir| Value::String(dir.to_owned()))
            .unwrap_or(Value::Null),
        "orbit" | "track" => extract_sar_orbital_fields(item)
            .track
            .map(Value::from)
            .unwrap_or(Value::Null),
        "frame" => extract_sar_orbital_fields(item)
            .frame
            .map(Value::from)
            .unwrap_or(Value::Null),
        "aoi_overlap_pct" => compute_aoi_overlap_pct(item, batch_aoi_bbox)
            .map(|pct| json!(pct))
            .unwrap_or(Value::Null),
        "polarization" => item_meta_str(item, &["polarization"])
            .map(|v| Value::String(v.to_owned()))
            .unwrap_or(Value::Null),
        "beam_mode" => item_meta_str(item, &["beam_mode"])
            .map(|v| Value::String(v.to_owned()))
            .unwrap_or(Value::Null),
        "processing_level" => item_meta_str(item, &["processing_level"])
            .map(|v| Value::String(v.to_owned()))
            .unwrap_or(Value::Null),
        "platform" => item_meta_str(item, &["platform"])
            .map(|v| Value::String(v.to_owned()))
            .unwrap_or(Value::Null),
        "sensor" => item_meta_str(item, &["sensor", "instrument"])
            .map(|v| Value::String(v.to_owned()))
            .unwrap_or(Value::Null),
        "size_bytes" => item_size_bytes(item)
            .map(Value::from)
            .unwrap_or(Value::Null),
        "provider" => Value::String(item.provider_id.clone()),
        "selected" => Value::Bool(checked.contains(&item.item_id)),
        "bbox" => item
            .metadata
            .get("bbox")
            .or_else(|| item.payload.get("bbox"))
            .cloned()
            .unwrap_or(Value::Null),
        "footprint" => item
            .footprint_geojson
            .clone()
            .map(Value::Object)
            .unwrap_or(Value::Null),
        "metadata" => Value::Object(item.metadata.clone()),
        "payload" => Value::Object(item.payload.clone()),
        "assets" => item
            .metadata
            .get("assets")
            .or_else(|| item.payload.get("assets"))
            .cloned()
            .unwrap_or(Value::Null),
        "download_url" => item_meta_str(item, &["download_url", "url", "href"])
            .map(|v| Value::String(v.to_owned()))
            .unwrap_or(Value::Null),
        "properties" => item
            .metadata
            .get("properties")
            .cloned()
            .unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

fn project_batch_page_item(
    item: &SnapshotItem,
    fields: &[&'static str],
    checked: &HashSet<String>,
    batch_aoi_bbox: Option<[f64; 4]>,
) -> Value {
    let mut map = Map::new();
    for key in fields {
        map.insert(
            (*key).to_owned(),
            batch_page_field_value(item, key, checked, batch_aoi_bbox),
        );
    }
    Value::Object(map)
}

fn batch_page_overflow_hint(requested_page_size: u64, returned: usize, omitted: usize) -> String {
    format!(
        "结果超过工具结果预算，已按有效 JSON 边界截断：本次返回 {returned} 条，省略 {omitted} 条（请求 page_size={requested_page_size}）。\
         如需一次列全更多文件名，请改传 fields:[\"filename\",\"acquisition_date\"] 以压小每条体积，\
         或减小 page_size 分页读取；需要导出大批量清单时请直接使用 batch_id 触发导出。"
    )
}

/// Assemble the final `batch_page` envelope and, if it would exceed the
/// tool-result budget, shrink the item list to the largest prefix that keeps
/// the serialized JSON valid. The cut is never silent: `truncated`, the exact
/// `returned_count`/`omitted_count`, `requested_page_size`, `page_item_count`
/// and an actionable `hint` are always present.
/// Compact `track_frame_groups` summary paired with coverage metadata so
/// callers can tell whether every scene in the frozen batch was scanned.
struct TrackFrameGroupsSummary {
    groups: Value,
    scanned_count: u64,
    truncated: bool,
}

const TRACK_FRAME_GROUP_SCAN_MAX_PAGES: u64 = 25;
const TRACK_FRAME_GROUP_SCAN_PAGE_SIZE: u64 = 100;

fn scan_batch_track_frame_groups(
    store: &mut insar_store::TaskStore,
    batch_id: &str,
    aoi_bbox: Option<[f64; 4]>,
    max_pages: u64,
    page_size: u64,
) -> Result<Option<TrackFrameGroupsSummary>, insar_store::StoreError> {
    let mut all_summaries: Vec<Value> = Vec::new();
    let mut scanned_count = 0_u64;
    let mut total_count = 0_u64;
    let mut p = 0_u64;
    while p < max_pages {
        let cand_page = store.load_batch_candidate_page(batch_id, p, page_size)?;
        total_count = cand_page.total_count;
        if cand_page.items.is_empty() {
            break;
        }
        scanned_count = scanned_count.saturating_add(cand_page.items.len() as u64);
        for cand in &cand_page.items {
            let orbital = extract_sar_orbital_fields(cand);
            if orbital.orbit_direction.is_none()
                && orbital.track.is_none()
                && orbital.frame.is_none()
            {
                continue;
            }
            let mut entry = Map::new();
            if let Some(dir) = orbital.orbit_direction {
                entry.insert("orbit_direction".to_owned(), Value::String(dir.to_owned()));
            }
            if let Some(t) = orbital.track {
                entry.insert("track".to_owned(), Value::from(t));
            }
            if let Some(f) = orbital.frame {
                entry.insert("frame".to_owned(), Value::from(f));
            }
            if let Some(pct) = compute_aoi_overlap_pct(cand, aoi_bbox) {
                entry.insert("aoi_overlap_pct".to_owned(), json!(pct));
            }
            all_summaries.push(Value::Object(entry));
        }
        if scanned_count >= total_count {
            break;
        }
        p += 1;
    }
    Ok(
        build_track_frame_groups(&all_summaries).map(|groups| TrackFrameGroupsSummary {
            groups,
            scanned_count,
            truncated: scanned_count < total_count,
        }),
    )
}

fn finalize_batch_page_result(
    base: Map<String, Value>,
    items: Vec<Value>,
    rows: Option<Value>,
    track_frame_groups: Option<TrackFrameGroupsSummary>,
    requested_page_size: u64,
) -> Value {
    let page_item_count = items.len();
    // Rows and track_frame_groups are never carried inside the packed base
    // envelope: they would inflate the advertised cap without being sized
    // against it. They are attached only as separate, budget-checked components.
    let build = |kept: &[Value],
                 include_rows: bool,
                 include_groups: bool,
                 truncated: bool,
                 omitted: usize|
     -> Value {
        let mut obj = base.clone();
        obj.insert("returned_count".to_owned(), Value::from(kept.len()));
        obj.insert(
            "requested_page_size".to_owned(),
            Value::from(requested_page_size),
        );
        obj.insert("page_item_count".to_owned(), Value::from(page_item_count));
        obj.insert("truncated".to_owned(), Value::Bool(truncated));
        obj.insert("omitted_count".to_owned(), Value::from(omitted));
        obj.insert("items".to_owned(), Value::Array(kept.to_vec()));
        if include_groups {
            if let Some(summary) = &track_frame_groups {
                obj.insert("track_frame_groups".to_owned(), summary.groups.clone());
                let scope = if summary.truncated {
                    "partial_batch"
                } else {
                    "batch"
                };
                obj.insert("track_frame_groups_scope".to_owned(), json!(scope));
                if summary.truncated {
                    obj.insert("track_frame_groups_truncated".to_owned(), json!(true));
                    obj.insert(
                        "track_frame_groups_scanned_count".to_owned(),
                        json!(summary.scanned_count),
                    );
                }
            }
        }
        if include_rows {
            if let Some(rows) = &rows {
                obj.insert("rows".to_owned(), rows.clone());
            }
        } else if rows.is_some() {
            // The default projection's task rows were dropped to keep the
            // envelope inside the budget; say so instead of losing them silently.
            obj.insert("rows_omitted_for_budget".to_owned(), Value::Bool(true));
        }
        if truncated {
            obj.insert(
                "hint".to_owned(),
                Value::String(batch_page_overflow_hint(
                    requested_page_size,
                    kept.len(),
                    omitted,
                )),
            );
        }
        Value::Object(obj)
    };
    let fits = |value: &Value| {
        serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() <= BATCH_PAGE_RESULT_BUDGET_BYTES)
    };
    // Largest fitting prefix, given whether rows/groups are attached.
    let pack = |include_rows: bool, include_groups: bool| -> Option<Value> {
        let zero = build(&[], include_rows, include_groups, true, page_item_count);
        if !fits(&zero) {
            return None;
        }
        let mut best = zero;
        let mut low = 0usize;
        let mut high = items.len();
        while low <= high {
            let mid = low + (high - low) / 2;
            let candidate = build(
                &items[..mid],
                include_rows,
                include_groups,
                true,
                page_item_count - mid,
            );
            if fits(&candidate) {
                best = candidate;
                low = mid + 1;
            } else if mid == 0 {
                break;
            } else {
                high = mid - 1;
            }
        }
        Some(best)
    };

    let include_rows = rows.is_some();
    let include_groups = track_frame_groups.is_some();
    let full_all = build(&items, include_rows, include_groups, false, 0);
    if fits(&full_all) {
        return full_all;
    }
    if include_groups {
        let full_no_groups = build(&items, include_rows, false, false, 0);
        if fits(&full_no_groups) {
            return full_no_groups;
        }
    }
    if include_rows {
        let full_groups_no_rows = build(&items, false, include_groups, false, 0);
        if fits(&full_groups_no_rows) {
            return full_groups_no_rows;
        }
        let full_none = build(&items, false, false, false, 0);
        if fits(&full_none) {
            return full_none;
        }
    }
    if let Some(best) = pack(include_rows, false) {
        return best;
    }
    if include_rows {
        if let Some(best) = pack(false, false) {
            return best;
        }
    }
    // Final safety net: rebuild a minimal envelope from the essential identity
    // and count keys only, guaranteeing the returned JSON never exceeds the
    // advertised budget even when the caller-supplied base is unexpectedly huge.
    minimal_batch_page_envelope(&base, page_item_count, requested_page_size)
}

/// A guaranteed-small `batch_page` envelope used only when the normal base
/// itself would overflow the budget. Keeps the identifiers and counts the model
/// needs to recover, and states that extra context was compacted away.
fn minimal_batch_page_envelope(
    base: &Map<String, Value>,
    page_item_count: usize,
    requested_page_size: u64,
) -> Value {
    let mut obj = Map::new();
    for key in [
        "search_batch_id",
        "batch_id",
        "revision",
        "page",
        "page_size",
        "total_count",
    ] {
        if let Some(value) = base.get(key) {
            obj.insert(key.to_owned(), value.clone());
        }
    }
    obj.insert("returned_count".to_owned(), Value::from(0));
    obj.insert(
        "requested_page_size".to_owned(),
        Value::from(requested_page_size),
    );
    obj.insert("page_item_count".to_owned(), Value::from(page_item_count));
    obj.insert("truncated".to_owned(), Value::Bool(true));
    obj.insert("omitted_count".to_owned(), Value::from(page_item_count));
    obj.insert("items".to_owned(), Value::Array(Vec::new()));
    obj.insert("base_compacted_for_budget".to_owned(), Value::Bool(true));
    obj.insert(
        "hint".to_owned(),
        Value::String(batch_page_overflow_hint(
            requested_page_size,
            0,
            page_item_count,
        )),
    );
    Value::Object(obj)
}

/// Desktop composition of the Agent `HostPort`. Cloning shares the same service.
#[derive(Clone)]
pub struct AgentApplication(pub Arc<ApplicationService>);

impl AgentApplication {
    /// Application data directory (the Store's parent); Agent sessions and run
    /// records live under `agent/` beside the Store.
    pub fn data_root(&self) -> Option<std::path::PathBuf> {
        self.0
            .config
            .store_path()
            .and_then(std::path::Path::parent)
            .map(std::path::Path::to_path_buf)
    }

    /// Short Store critical section for Agent plan/run rows. Never call back into
    /// the service from `operation`: the service takes the same lock.
    pub fn with_task_store<T>(
        &self,
        operation: impl FnOnce(&mut TaskStore) -> T,
    ) -> Result<T, ApplicationServiceError> {
        let store = self.0.store_handle()?;
        let mut guard = store
            .lock()
            .map_err(|_| ApplicationServiceError::StatePoisoned)?;
        Ok(operation(&mut guard))
    }

    /// Load the frozen items of one search batch as plain JSON values for the
    /// Agent batch export tools (zero LLM copying). The caller must have
    /// verified session ownership first; this only reads the frozen batch.
    pub fn load_agent_batch_items(
        &self,
        batch_id: &str,
        checked_item_ids: &[String],
    ) -> Result<Option<Vec<Value>>, ApplicationServiceError> {
        let trimmed = batch_id.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let store = self.0.store_handle()?;
        let guard = store
            .lock()
            .map_err(|_| ApplicationServiceError::StatePoisoned)?;
        let loaded = guard
            .load_search_batch(trimmed)
            .map_err(ApplicationServiceError::from)?;
        let workbench = guard
            .load_workbench()
            .map_err(ApplicationServiceError::from)?;
        let workbench = workbench.filter(|workbench| workbench.state.batch_id == trimmed);
        let checked: std::collections::HashSet<String> = checked_item_ids
            .iter()
            .cloned()
            .chain(
                workbench
                    .iter()
                    .flat_map(|workbench| workbench.state.checked_item_ids.iter().cloned()),
            )
            .collect();
        Ok(loaded.map(|frozen| {
            frozen
                .candidates
                .into_iter()
                .map(|item| {
                    let mut map = Map::new();
                    if let Some(size_bytes) = item_size_bytes(&item) {
                        map.insert("size_bytes".to_owned(), json!(size_bytes));
                    }
                    if let Some(relative_orbit) = item_meta_i64(
                        &item,
                        &["relative_orbit", "path", "path_number", "track_number"],
                    ) {
                        map.insert("relative_orbit".to_owned(), json!(relative_orbit));
                    }
                    map.insert("item_id".to_owned(), json!(item.item_id));
                    map.insert("scene_id".to_owned(), json!(item.item_id));
                    map.insert("name".to_owned(), json!(item.display_name));
                    if let Some(acquired) = item.acquisition_datetime {
                        map.insert("acquisition_datetime".to_owned(), json!(acquired));
                    }
                    for (key, value) in &item.metadata {
                        if !map.contains_key(key) {
                            map.insert(key.clone(), value.clone());
                        }
                    }
                    if let Some(footprint) = &item.footprint_geojson {
                        map.insert("footprint".to_owned(), Value::Object(footprint.clone()));
                    }
                    // Wire actual checked scene IDs so selected_only filters
                    // by the real workbench selection, not a missing flag.
                    if checked.contains(&item.item_id) {
                        map.insert("selected".to_owned(), json!(true));
                    }
                    Value::Object(map)
                })
                .collect()
        }))
    }

    fn task_revision(&self, task_id: &str) -> Result<u64, ErrorClass> {
        self.with_task_store(|store| store.load_task_record(task_id))
            .map_err(service_error)?
            .map_err(|_| ErrorClass::InvalidParameters)?
            .map(|task| task.runtime.revision)
            .ok_or(ErrorClass::InvalidParameters)
    }

    fn taiwan_city_for_adcode(code: &str) -> Option<&'static str> {
        match code {
            "710100" => Some("台北市"),
            "710200" => Some("新北市"),
            "710300" => Some("桃园市"),
            "710400" => Some("台中市"),
            "710500" => Some("台南市"),
            "710600" => Some("高雄市"),
            "710700" => Some("基隆市"),
            "710800" => Some("南投县"),
            "710900" => Some("新竹市"),
            "711000" => Some("嘉义市"),
            "711100" => Some("新竹县"),
            "711200" => Some("苗栗县"),
            "711300" => Some("彰化县"),
            "711400" => Some("云林县"),
            "711500" => Some("嘉义县"),
            "711600" => Some("屏东县"),
            "711700" => Some("宜兰县"),
            "711800" => Some("花莲县"),
            "711900" => Some("台东县"),
            "712000" => Some("澎湖县"),
            "712100" => Some("金门县"),
            "712200" => Some("连江县"),
            _ => None,
        }
    }

    fn taiwan_adcode_from_tianditu(raw: &str) -> Option<String> {
        let bare = raw.strip_prefix("156").unwrap_or(raw);
        (bare.len() == 6
            && bare.starts_with("71")
            && bare.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| bare.to_owned())
    }

    fn normalize_provider_object_identity(raw: &str) -> Option<String> {
        Self::taiwan_adcode_from_tianditu(raw).or_else(|| Some(raw.to_owned()))
    }

    fn resolve_admin_boundary_code(
        &self,
        raw_code: &str,
    ) -> Result<AdminBoundaryResult, ErrorClass> {
        let raw = raw_code.trim();
        if raw.is_empty() {
            return Err(ErrorClass::InvalidParameters);
        }
        if raw.contains('|') {
            return self
                .0
                .geo_boundary_resolve(&GeoBoundaryResolveRequest {
                    provider_object_id: raw.to_owned(),
                })
                .map_err(service_error);
        }
        if let Some(nominatim_id) = raw.strip_prefix("nominatim:") {
            return self
                .0
                .admin_boundary_resolve(&AdminBoundaryResolveRequest {
                    provider: "nominatim".to_owned(),
                    provider_object_id: nominatim_id.trim().to_owned(),
                })
                .map_err(service_error);
        }
        if let Some(tianditu_id) = raw.strip_prefix("tianditu:") {
            let adcode = Self::taiwan_adcode_from_tianditu(tianditu_id)
                .ok_or(ErrorClass::InvalidParameters)?;
            let city = Self::taiwan_city_for_adcode(&adcode)
                .ok_or(ErrorClass::InvalidParameters)?
                .to_owned();
            let search = self
                .0
                .admin_boundary_search(&AdminBoundarySearchRequest {
                    province: "台湾省".to_owned(),
                    city,
                    provider_object_id: Some(adcode.clone()),
                    limit: Some(1),
                    ..Default::default()
                })
                .map_err(service_error)?;
            let mut matches = search.results.into_iter();
            let candidate = matches.next().ok_or(ErrorClass::InvalidParameters)?;
            if matches.next().is_some()
                || candidate.provider != "tianditu"
                || !matches!(
                    candidate.provider_object_id.as_str(),
                    id if id == adcode || id == format!("156{adcode}")
                )
            {
                return Err(ErrorClass::InvalidParameters);
            }
            if candidate.geometry.is_none() {
                return Err(ErrorClass::InvalidParameters);
            }
            return Ok(candidate);
        }
        let code = if let Some(datav_id) = raw.strip_prefix("datav:") {
            if datav_id.len() != 6 || !datav_id.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(ErrorClass::InvalidParameters);
            }
            datav_id
        } else {
            raw
        };
        if code.starts_with("relation:")
            || code.starts_with("way:")
            || code.starts_with("node:")
            || code.starts_with("osm:")
        {
            let clean_id = code.strip_prefix("osm:").unwrap_or(code);
            return self
                .0
                .admin_boundary_resolve(&AdminBoundaryResolveRequest {
                    provider: "nominatim".to_owned(),
                    provider_object_id: clean_id.to_owned(),
                })
                .map_err(service_error);
        }
        let search_req = if code == "710000" {
            AdminBoundarySearchRequest {
                province: "台湾省".to_owned(),
                provider_object_id: Some("710000".to_owned()),
                limit: Some(1),
                ..Default::default()
            }
        } else if let Some(tw_city) = Self::taiwan_city_for_adcode(code) {
            AdminBoundarySearchRequest {
                province: "台湾省".to_owned(),
                city: tw_city.to_owned(),
                provider_object_id: Some(code.to_owned()),
                limit: Some(1),
                ..Default::default()
            }
        } else if code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()) {
            return self
                .0
                .admin_boundary_resolve(&AdminBoundaryResolveRequest {
                    provider: "datav".to_owned(),
                    provider_object_id: code.to_owned(),
                })
                .map_err(service_error);
        } else {
            AdminBoundarySearchRequest {
                query: code.to_owned(),
                limit: Some(8),
                ..Default::default()
            }
        };
        let search = self
            .0
            .admin_boundary_search(&search_req)
            .map_err(service_error)?;
        let mut matches = search.results.into_iter();
        let candidate = matches.next().ok_or(ErrorClass::InvalidParameters)?;
        if matches.next().is_some() {
            // A free-text name is not an administrative identity. The model
            // must return the candidates to the user and bind only the exact
            // provider-scoped admin_code selected from that result.
            return Err(ErrorClass::InvalidParameters);
        }
        if candidate.geometry.is_some() {
            return Ok(candidate);
        }
        if candidate.provider == "nominatim" {
            return self
                .0
                .admin_boundary_resolve(&AdminBoundaryResolveRequest {
                    provider: "nominatim".to_owned(),
                    provider_object_id: candidate.provider_object_id,
                })
                .map_err(service_error);
        }
        Err(ErrorClass::InvalidParameters)
    }

    fn prepare_working_aoi_set(
        &self,
        input: &Value,
    ) -> Result<Option<ApplicationSetWorkingAoiRequest>, ErrorClass> {
        let parsed: AgentWorkingAoiSetInput =
            serde_json::from_value(input.clone()).map_err(|_| ErrorClass::InvalidParameters)?;
        parsed
            .validate()
            .map_err(|_| ErrorClass::InvalidParameters)?;
        if parsed.clear {
            if parsed.admin_code.is_some() || parsed.bbox.is_some() {
                return Err(ErrorClass::InvalidParameters);
            }
            return Ok(None);
        }
        if let Some(admin_code) = parsed
            .admin_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if parsed.bbox.is_some() {
                return Err(ErrorClass::InvalidParameters);
            }
            let resolved = self.resolve_admin_boundary_code(admin_code)?;
            let geometry = resolved
                .geometry
                .and_then(|g| g.as_object().cloned())
                .ok_or(ErrorClass::InvalidParameters)?;
            let resolved_leaf = {
                let mut s = resolved.name.trim();
                for suffix in [
                    "特别行政区",
                    "维吾尔自治区",
                    "壮族自治区",
                    "回族自治区",
                    "自治区",
                    "自治州",
                    "自治县",
                    "地区",
                    "省",
                    "市",
                    "区",
                    "县",
                    "盟",
                    "旗",
                ] {
                    if let Some(stripped) = s.strip_suffix(suffix) {
                        if stripped.chars().count() >= 2 {
                            s = stripped;
                        }
                        break;
                    }
                }
                s
            };
            let display_name = parsed
                .display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| {
                    !s.is_empty()
                        && (resolved_leaf.chars().count() < 2
                            || s.contains(resolved_leaf)
                            || resolved.display_name.contains(*s))
                })
                .map(str::to_owned)
                .unwrap_or(resolved.display_name);
            return Ok(Some(ApplicationSetWorkingAoiRequest {
                source_kind: "administrative_boundary".to_owned(),
                geometry,
                bbox: vec![
                    resolved.bbox.west,
                    resolved.bbox.south,
                    resolved.bbox.east,
                    resolved.bbox.north,
                ],
                crs: "EPSG:4326".to_owned(),
                display_name,
            }));
        }
        if let Some(bbox) = &parsed.bbox {
            let (geometry, norm_bbox) =
                bbox_polygon_geometry(bbox).ok_or(ErrorClass::InvalidParameters)?;
            let display_name = parsed
                .display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    format!(
                        "{:.4}, {:.4}, {:.4}, {:.4}",
                        norm_bbox[0], norm_bbox[1], norm_bbox[2], norm_bbox[3]
                    )
                });
            return Ok(Some(ApplicationSetWorkingAoiRequest {
                source_kind: "manual_bbox".to_owned(),
                geometry,
                bbox: norm_bbox,
                crs: "EPSG:4326".to_owned(),
                display_name,
            }));
        }
        Err(ErrorClass::InvalidParameters)
    }
}

fn bbox_polygon_geometry(bbox: &[f64]) -> Option<(Map<String, Value>, Vec<f64>)> {
    if bbox.len() != 4 || bbox.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let (w, s, e, n) = (bbox[0], bbox[1], bbox[2], bbox[3]);
    if !((-180.0..=180.0).contains(&w)
        && (-180.0..=180.0).contains(&e)
        && w < e
        && (-90.0..=90.0).contains(&s)
        && (-90.0..=90.0).contains(&n)
        && s < n)
    {
        return None;
    }
    let geom = json!({
        "type": "Polygon",
        "coordinates": [[[w, s], [e, s], [e, n], [w, n], [w, s]]],
    });
    Some((geom.as_object()?.clone(), vec![w, s, e, n]))
}

fn reorder_s1_polarizations_array(arr: &[Value]) -> Vec<Value> {
    let preferred = ["VV", "VV+VH", "HH", "HH+HV"];
    let existing: Vec<String> = arr
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    if existing.is_empty() {
        return preferred.iter().map(|s| json!(s)).collect();
    }
    let mut out: Vec<Value> = Vec::with_capacity(existing.len());
    for target in preferred {
        if existing
            .iter()
            .any(|item| item.eq_ignore_ascii_case(target))
        {
            out.push(json!(target));
        }
    }
    for item in &existing {
        if !preferred
            .iter()
            .any(|target| item.eq_ignore_ascii_case(target))
        {
            out.push(json!(item));
        }
    }
    out
}

pub(crate) fn normalize_agent_s1_capabilities(capabilities: &mut Value) {
    let is_s1 = |text: &str| {
        let lower = text.to_ascii_lowercase();
        lower.contains("sentinel-1") || lower.contains("sentinel1") || lower.starts_with("s1_")
    };
    if let Some(datasets) = capabilities
        .get_mut("datasets")
        .and_then(Value::as_array_mut)
    {
        for dataset in datasets {
            let matches_s1 = dataset
                .get("dataset")
                .and_then(Value::as_str)
                .is_some_and(is_s1)
                || dataset
                    .get("display_name")
                    .and_then(Value::as_str)
                    .is_some_and(is_s1);
            if !matches_s1 {
                continue;
            }
            if let Some(obj) = dataset.as_object_mut() {
                let reordered = obj
                    .get("polarizations")
                    .and_then(Value::as_array)
                    .map(|arr| reorder_s1_polarizations_array(arr))
                    .unwrap_or_else(|| {
                        vec![json!("VV"), json!("VV+VH"), json!("HH"), json!("HH+HV")]
                    });
                obj.insert("polarizations".to_owned(), Value::Array(reordered));
                obj.insert(
                    "land_default_polarizations".to_owned(),
                    json!(["VV", "VV+VH"]),
                );
                obj.insert(
                    "polar_maritime_only_polarizations".to_owned(),
                    json!(["HH", "HH+HV"]),
                );
            }
        }
    }
    if let Some(sources) = capabilities
        .get_mut("sources")
        .and_then(Value::as_array_mut)
    {
        for source in sources {
            let matches_s1 = source
                .get("selector")
                .and_then(Value::as_str)
                .is_some_and(is_s1)
                || source
                    .get("logical_dataset")
                    .and_then(Value::as_str)
                    .is_some_and(is_s1)
                || source
                    .get("display_name")
                    .and_then(Value::as_str)
                    .is_some_and(is_s1);
            if !matches_s1 {
                continue;
            }
            if let Some(obj) = source.as_object_mut() {
                if let Some(filters) = obj.get_mut("filters").and_then(Value::as_object_mut) {
                    if let Some(pol_val) = filters.get_mut("polarizations") {
                        if let Some(arr) = pol_val.as_array() {
                            *pol_val = Value::Array(reorder_s1_polarizations_array(arr));
                        } else if let Some(pol_obj) = pol_val.as_object_mut() {
                            for key in ["options", "values", "allowed"] {
                                if let Some(arr) = pol_obj.get(key).and_then(Value::as_array) {
                                    let next = reorder_s1_polarizations_array(arr);
                                    pol_obj.insert(key.to_owned(), Value::Array(next));
                                }
                            }
                        }
                    }
                }
                obj.insert(
                    "land_default_polarizations".to_owned(),
                    json!(["VV", "VV+VH"]),
                );
                obj.insert(
                    "polar_maritime_only_polarizations".to_owned(),
                    json!(["HH", "HH+HV"]),
                );
            }
        }
    }
}

/// Obvious "unknown / not provided" placeholder values (trimmed,
/// case-insensitive) that strict tool-schema filling can push into optional
/// identity and region fields. They are treated as not provided instead of
/// being forwarded to provider code validation (`validated_datav_adcode`),
/// which would reject them as invalid codes. `country_code` is the one
/// exception: a two-letter code such as Namibia's "NA" is a real ISO
/// alpha-2 value and is preserved (see `is_plausible_country_code`).
fn is_unknown_placeholder(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "?" | "？" | "unknown" | "none" | "null" | "all" | "n/a" | "na" | "全部" | "不限" | "无"
    )
}

fn placeholder_to_empty(value: String) -> String {
    if is_unknown_placeholder(&value) {
        String::new()
    } else {
        value
    }
}

/// A trimmed two-letter ASCII value is a plausible ISO 3166-1 alpha-2 country
/// code (e.g. "NA" for Namibia) and must never be stripped as an unknown
/// placeholder, unlike longer or non-ASCII placeholder words.
fn is_plausible_country_code(value: &str) -> bool {
    value.len() == 2 && value.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub(crate) fn append_agent_optical_capabilities(capabilities: &mut Value) {
    let Ok(catalog) = insar_core::SearchFilterSchemaCatalog::embedded_ref() else {
        return;
    };
    let Some(root) = capabilities.as_object_mut() else {
        return;
    };
    let optical: Vec<Value> = catalog
        .schemas
        .iter()
        .map(|schema| {
            let mut filter_specs = Vec::new();
            for filter in &schema.filters {
                match filter {
                    insar_core::SearchFilter::MultiEnum {
                        query_key,
                        label,
                        options,
                        default,
                        empty_selection,
                        ..
                    } => {
                        filter_specs.push(json!({
                            "query_key": query_key,
                            "label": label,
                            "type": "array<string>",
                            "options": options.iter().map(|o| &o.value).collect::<Vec<_>>(),
                            "default_when_omitted": match empty_selection {
                                insar_core::EmptySelection::RestoreAll => {
                                    Value::Array(default.iter().map(|d| json!(d)).collect())
                                }
                                insar_core::EmptySelection::Omit => Value::Null,
                            },
                        }));
                    }
                    insar_core::SearchFilter::Number {
                        query_key,
                        label,
                        minimum,
                        maximum,
                        unit,
                        ..
                    } => {
                        filter_specs.push(json!({
                            "query_key": query_key,
                            "label": label,
                            "type": "number",
                            "minimum": minimum,
                            "maximum": maximum,
                            "unit": unit,
                        }));
                    }
                    insar_core::SearchFilter::Fixed {
                        query_key: Some(query_key),
                        label,
                        options,
                        ..
                    } => {
                        filter_specs.push(json!({
                            "query_key": query_key,
                            "label": label,
                            "type": "fixed_string",
                            "default_when_omitted": options
                                .first()
                                .map(|o| json!(o.value))
                                .unwrap_or(Value::Null),
                        }));
                    }
                    insar_core::SearchFilter::Fixed {
                        query_key: None, ..
                    }
                    | insar_core::SearchFilter::DateRange { .. } => {}
                }
            }
            json!({
                "resource_id": schema.resource_id,
                "dataset_label": schema.dataset_label,
                "schema_id": schema.schema_id,
                "filters": filter_specs,
            })
        })
        .collect();
    root.insert("optical_datasets".to_owned(), Value::Array(optical));
}

fn enrich_agent_provider_capabilities(value: &mut Value) {
    normalize_agent_s1_capabilities(value);
    append_agent_optical_capabilities(value);
    let axes = insar_core::decision_axes::for_catalog(value);
    if let Some(root) = value.as_object_mut() {
        root.insert("decision_axes".to_owned(), axes);
    }
}

impl UnifiedApplication for AgentApplication {
    fn application_service_readiness(&self) -> Result<Value, ErrorClass> {
        to_value(&self.0.startup().map_err(service_error)?)
    }
    fn application_provider_capabilities(&self) -> Result<Value, ErrorClass> {
        let mut value = to_value(&self.0.provider_capabilities().map_err(service_error)?)?;
        enrich_agent_provider_capabilities(&mut value);
        Ok(value)
    }
    fn application_working_aoi(&self) -> Result<Value, ErrorClass> {
        Ok(match self.0.working_aoi().map_err(service_error)? {
            Some(aoi) => json!({
                "state": aoi.state,
                "source_kind": aoi.source_kind,
                "display_name": aoi.display_name,
                "bbox": aoi.bbox,
                "crs": aoi.crs,
                "geometry": aoi.geometry,
            }),
            None => json!({"state": "none"}),
        })
    }
    fn application_workbench_page(
        &self,
        page_index: u64,
        page_size: u64,
    ) -> Result<Value, ErrorClass> {
        let workbench = self
            .with_task_store(|store| store.core_restore(false))
            .map_err(service_error)?
            .map_err(|_| ErrorClass::Internal)?
            .workbench;
        let Some(workbench) = workbench else {
            return Ok(json!({"workbench": null}));
        };
        let page = self
            .0
            .workbench_page(&StoreWorkbenchPageRequest {
                batch_id: workbench.batch_id,
                expected_revision: workbench.revision,
                page_index,
                page_size,
            })
            .map_err(service_error)?;
        let mut value = to_value(&page.page)?;
        if let Some(map) = value.as_object_mut() {
            map.insert("search_batch_id".into(), json!(page.page.batch_id));
        }
        Ok(value)
    }
    fn application_download_task_page(
        &self,
        task_id: &str,
        page_index: u64,
        page_size: u64,
    ) -> Result<Value, ErrorClass> {
        let expected_revision = self.task_revision(task_id)?;
        to_value(
            &self
                .0
                .task_page(&StoreTaskPageRequest {
                    task_id: task_id.to_owned(),
                    expected_revision,
                    page_index,
                    page_size,
                })
                .map_err(service_error)?,
        )
    }
    fn application_download_task_event_page(
        &self,
        task_id: &str,
        page_size: u64,
    ) -> Result<Value, ErrorClass> {
        let expected_revision = self.task_revision(task_id)?;
        to_value(
            &self
                .0
                .task_event_page(&StoreTaskEventPageRequest {
                    task_id: task_id.to_owned(),
                    expected_revision,
                    before_sequence: None,
                    page_size: u32::try_from(page_size)
                        .map_err(|_| ErrorClass::InvalidParameters)?,
                })
                .map_err(service_error)?,
        )
    }
    fn application_credential_categories(&self) -> Result<Value, ErrorClass> {
        // Reuse account states; the executor projects them to ready/failed.
        let mut categories = serde_json::Map::new();
        for status in self.0.account_session_statuses().map_err(service_error)? {
            let category = match status.state {
                crate::AccountState::LoggedIn
                | crate::AccountState::LoginRequired
                | crate::AccountState::NotRequired => "configured",
                crate::AccountState::CredentialsMissing => "none",
                crate::AccountState::ServiceUnavailable => "unavailable",
            };
            categories.insert(status.provider, json!(category));
        }
        Ok(Value::Object(categories))
    }
    fn application_list_sources(&self) -> Result<Value, ErrorClass> {
        to_value(&self.0.list_sources().map_err(service_error)?)
    }
    fn application_search_start(
        &self,
        resource_id: &str,
        aoi: &Value,
        aoi_name: &str,
        time_range: &Value,
        filters: &Value,
        request_id: &str,
    ) -> Result<Value, ErrorClass> {
        let request: UnifiedSearchRequest = serde_json::from_value(json!({
            "resource_id": resource_id,
            "aoi": aoi,
            "aoi_name": aoi_name,
            "time_range": time_range,
            "filters": filters,
            "request_id": request_id,
        }))
        .map_err(|_| ErrorClass::InvalidParameters)?;
        // Agent search-state isolation: the frozen batch and its batch_id
        // belong to the Agent session workspace (and downloads), while Manual
        // Map Workbench's shared `source_views` rows stay untouched.
        let started = self
            .0
            .search_start_isolated(request)
            .map_err(service_error)?;
        if !started.terminal {
            return self.application_search_progress(&started.request_id);
        }
        to_value(&started)
    }
    fn application_search_progress(&self, request_id: &str) -> Result<Value, ErrorClass> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
        let progress = loop {
            let current = self.0.search_progress(request_id);
            match &current {
                None => break current,
                Some(p) if p.terminal => break current,
                Some(_) if std::time::Instant::now() >= deadline => break current,
                Some(_) => std::thread::sleep(std::time::Duration::from_millis(120)),
            }
        };
        to_value(&progress)
    }
    fn application_batch_page(
        &self,
        batch_id: &str,
        revision: u64,
        page: u32,
        page_size: u32,
        fields: Option<&[String]>,
    ) -> Result<Value, ErrorClass> {
        let page = self
            .0
            .batch_page(&StoreBatchPageRequest {
                batch_id: batch_id.to_owned(),
                revision,
                page: u64::from(page),
                page_size: u64::from(page_size),
            })
            .map_err(service_error)?;
        // Provider payloads stay in the Store; the model sees normalized scalar
        // identity and orbital metadata. An optional `fields` list narrows or
        // widens that projection for compact listings (e.g. 100+ filenames).
        let (requested, fields_ignored) = resolve_batch_page_fields(fields)?;
        // `selected` must report the real stored workbench checked set for this
        // batch, not provider metadata. The workbench holds selection only for
        // its active batch; any other batch has no checked scenes.
        let (checked, batch_aoi_bbox, full_batch_groups) = self
            .with_task_store(|store| -> Result<_, insar_store::StoreError> {
                let checked = store
                    .load_workbench()?
                    .filter(|workbench| workbench.state.batch_id == batch_id)
                    .map(|workbench| {
                        workbench
                            .state
                            .checked_item_ids
                            .into_iter()
                            .collect::<HashSet<String>>()
                    })
                    .unwrap_or_default();
                let header = store.load_batch_header(batch_id)?;
                let aoi_bbox = header
                    .as_ref()
                    .and_then(|h| h.aoi_geojson.as_ref())
                    .and_then(map_geojson_bbox);
                let batch_groups = if header.is_some() {
                    scan_batch_track_frame_groups(
                        store,
                        batch_id,
                        aoi_bbox,
                        TRACK_FRAME_GROUP_SCAN_MAX_PAGES,
                        TRACK_FRAME_GROUP_SCAN_PAGE_SIZE,
                    )?
                } else {
                    None
                };
                Ok((checked, aoi_bbox, batch_groups))
            })
            .map_err(service_error)?
            .map_err(|_| ErrorClass::Internal)?;
        let items: Vec<Value> = match &requested {
            Some(fields) => page
                .items
                .iter()
                .map(|item| project_batch_page_item(item, fields, &checked, batch_aoi_bbox))
                .collect(),
            None => page
                .items
                .iter()
                .map(|item| batch_page_item_summary(item, &checked, batch_aoi_bbox))
                .collect(),
        };
        let track_frame_groups = full_batch_groups;
        let mut base = Map::new();
        // Citation evidence key for a frozen batch the run actually read.
        base.insert("search_batch_id".to_owned(), json!(page.batch_id));
        base.insert("batch_id".to_owned(), json!(page.batch_id));
        base.insert("revision".to_owned(), json!(page.revision));
        base.insert("page".to_owned(), json!(page.page));
        base.insert("page_size".to_owned(), json!(page.page_size));
        base.insert("total_count".to_owned(), json!(page.total_count));
        if !fields_ignored.is_empty() {
            base.insert("fields_ignored".to_owned(), json!(fields_ignored));
        }
        // A `fields` listing is a compact index, so task row states are omitted;
        // the default projection keeps them (budget-checked, attached separately
        // so they can never push the envelope past the advertised cap).
        let rows = if requested.is_none() {
            Some(serde_json::to_value(&page.rows).unwrap_or_else(|_| json!([])))
        } else {
            None
        };
        Ok(finalize_batch_page_result(
            base,
            items,
            rows,
            track_frame_groups,
            u64::from(page_size),
        ))
    }
    fn application_create_task(
        &self,
        batch_id: &str,
        revision: u64,
        item_ids: &[String],
        options: &Value,
    ) -> Result<Value, ErrorClass> {
        let options: UnifiedCreateTaskOptions =
            serde_json::from_value(options.clone()).map_err(|_| ErrorClass::InvalidParameters)?;
        to_value(
            &self
                .0
                .create_task(batch_id.to_owned(), revision, item_ids.to_vec(), options)
                .map_err(typed_error)?,
        )
    }
    fn application_task_action(
        &self,
        task_id: &str,
        revision: u64,
        action: &str,
        event_id: &str,
    ) -> Result<Value, ErrorClass> {
        let kind = match action {
            "pause" => TaskStateCommandKind::PauseTask,
            // update_download_task re-checks free space before a resume
            // (DISK_LOW); the Agent's permission mode plays no part in it.
            "resume" => TaskStateCommandKind::ResumeTask,
            "retry" => TaskStateCommandKind::RetryTask,
            "cancel" => TaskStateCommandKind::CancelTask,
            "archive" => {
                return to_value(
                    &self
                        .0
                        .task_action(task_id.to_owned(), revision, UnifiedTaskAction::Archive)
                        .map_err(typed_error)?,
                );
            }
            _ => return Err(ErrorClass::InvalidParameters),
        };
        // Same Store command as the unified action, but with the plan's frozen
        // event id so an unknown outcome can be read back by that id.
        let snapshot = self
            .0
            .update_download_task(&StoreUpdateTaskRequest {
                task_id: task_id.to_owned(),
                expected_revision: revision,
                command: StoreTaskCommand {
                    kind,
                    item_ids: vec![],
                },
                event_id: event_id.to_owned(),
                occurred_at: now(),
            })
            .map_err(service_error)?;
        let task = snapshot
            .core
            .tasks
            .into_iter()
            .find(|task| task.task_id == task_id)
            .ok_or(ErrorClass::ResultUnknown)?;
        Ok(
            json!({"task_id": task.task_id, "revision": task.revision, "status": task.status, "created": false}),
        )
    }
    fn application_update_download_task(&self, request: &Value) -> Result<Value, ErrorClass> {
        let request: StoreUpdateTaskRequest =
            serde_json::from_value(request.clone()).map_err(|_| ErrorClass::InvalidParameters)?;
        let snapshot = self
            .0
            .update_download_task(&request)
            .map_err(service_error)?;
        let task = snapshot
            .core
            .tasks
            .into_iter()
            .find(|task| task.task_id == request.task_id)
            .ok_or(ErrorClass::ResultUnknown)?;
        Ok(json!({"task_id": task.task_id, "revision": task.revision, "status": task.status}))
    }
    fn application_task_overview(&self) -> Result<Value, ErrorClass> {
        let overview = self.0.task_overview().map_err(service_error)?;
        // The overview rows are generated contract types since W2 batch 4 (flat
        // fields on both the queue task and the history item).
        let queue: Vec<Value> = overview
            .queue
            .iter()
            .map(|task| {
                json!({
                    "task_id": task.task_id,
                    "batch_id": task.batch_id,
                    "provider_id": task.provider_id,
                    "status": task.status,
                    "revision": task.revision,
                    "selected_count": task.selected_count,
                    "updated_at": task.updated_at,
                })
            })
            .collect();
        let history: Vec<Value> = overview
            .history_page
            .items
            .iter()
            .map(|item| {
                json!({
                    "task_id": item.task_id,
                    "batch_id": item.batch_id,
                    "provider_id": item.provider_id,
                    "status": item.status,
                    "revision": item.revision,
                    "selected_count": item.selected_count,
                    "updated_at": item.updated_at,
                })
            })
            .collect();
        Ok(json!({ "queue": queue, "history": history }))
    }
    fn application_account_session_statuses(&self) -> Result<Value, ErrorClass> {
        to_value(&self.0.account_session_statuses().map_err(service_error)?)
    }
    fn application_task_event_state(
        &self,
        task_id: &str,
        event_id: &str,
    ) -> Result<Option<Value>, ErrorClass> {
        self.with_task_store(|store| {
            let Some(task) = store.load_task_record(task_id)? else {
                return Ok(None);
            };
            let landed = store
                .list_task_events(task_id)?
                .iter()
                .any(|event| event.event_id == event_id);
            Ok(landed.then(|| {
                json!({
                    "task_id": task_id,
                    "last_event_id": event_id,
                    "status": task.runtime.status,
                    "revision": task.runtime.revision,
                })
            }))
        })
        .map_err(service_error)?
        .map_err(|_: insar_store::StoreError| ErrorClass::Internal)
    }
    /// The storage root setting (SAR download policy `default_output_root`).
    fn application_default_output_root(&self) -> Result<Option<String>, ErrorClass> {
        let settings = self
            .0
            .get_sar_download_policy_settings()
            .map_err(service_error)?;
        let root = settings.default_output_root.trim();
        Ok((!root.is_empty()).then(|| root.to_owned()))
    }
    fn application_search_batch(&self, request_id: &str) -> Result<Option<String>, ErrorClass> {
        Ok(self.0.search_batch_id(request_id))
    }
    fn application_agent_checked_item_ids(
        &self,
        batch_id: &str,
    ) -> Result<Vec<String>, ErrorClass> {
        let workbench = self
            .with_task_store(|store| store.load_workbench())
            .map_err(service_error)?
            .map_err(|_| ErrorClass::Unsupported)?;
        Ok(workbench
            .filter(|workbench| workbench.state.batch_id == batch_id)
            .map(|workbench| workbench.state.checked_item_ids)
            .unwrap_or_default())
    }
    fn application_load_agent_batch(
        &self,
        batch_id: &str,
        checked_item_ids: &[String],
    ) -> Result<Option<Vec<Value>>, ErrorClass> {
        self.load_agent_batch_items(batch_id, checked_item_ids)
            .map_err(|_| ErrorClass::Unsupported)
    }
    fn application_selection_accounts_ready(
        &self,
        batch_id: &str,
        item_ids: &[String],
    ) -> Result<bool, ErrorClass> {
        self.0
            .selection_accounts_ready(batch_id, item_ids)
            .map_err(service_error)
    }
    fn application_admin_boundary_search(&self, input: &Value) -> Result<Value, ErrorClass> {
        let str_field = |key: &str| {
            input
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_owned()
        };
        let limit = input
            .get("limit")
            .and_then(Value::as_u64)
            .map(|n| (n as usize).clamp(1, 20))
            .unwrap_or(8);
        // "NA" is Namibia's ISO alpha-2 code, not an unknown placeholder:
        // only strip values that are placeholders and not a plausible
        // two-letter country code.
        let country_filter = input
            .get("country_code")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| {
                !value.is_empty()
                    && (!is_unknown_placeholder(value) || is_plausible_country_code(value))
            })
            .map(|value| value.to_ascii_uppercase());
        let level_filter = input
            .get("level")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty() && !is_unknown_placeholder(value))
            .map(str::to_owned);
        let provider_object_filter = input
            .get("provider_object_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty() && !is_unknown_placeholder(value))
            .map(str::to_owned);
        let provider_search_filter = provider_object_filter
            .as_deref()
            .and_then(Self::normalize_provider_object_identity);
        let request = AdminBoundarySearchRequest {
            query: placeholder_to_empty(str_field("query")),
            province: placeholder_to_empty(str_field("province")),
            city: placeholder_to_empty(str_field("city")),
            district: placeholder_to_empty(str_field("district")),
            provider_object_id: provider_search_filter,
            // Always ask for the bounded maximum so `selection_required`
            // reflects real ambiguity even when the caller asks for one row.
            limit: Some(20),
        };
        // Placeholder-only input must not silently resolve to a whole-China
        // default search; it is a concrete invalid-parameters request that
        // the host maps to a targeted service_invalid_input hint.
        if request.query.is_empty()
            && request.province.is_empty()
            && request.city.is_empty()
            && request.district.is_empty()
            && provider_object_filter.is_none()
        {
            return Err(ErrorClass::InvalidParameters);
        }
        let response = self
            .0
            .admin_boundary_search(&request)
            .map_err(service_error)?;
        let matched: Vec<AdminBoundaryResult> = response
            .results
            .into_iter()
            .filter(|item| {
                country_filter.as_ref().is_none_or(|code| {
                    item.country_code
                        .as_deref()
                        .is_some_and(|value| value.eq_ignore_ascii_case(code))
                })
            })
            .filter(|item| {
                level_filter.as_ref().is_none_or(|level| {
                    item.admin_level
                        .as_deref()
                        .unwrap_or(item.level.as_str())
                        .eq_ignore_ascii_case(level)
                })
            })
            .filter(|item| {
                provider_object_filter.as_ref().is_none_or(|identity| {
                    item.provider_object_id == *identity
                        || item.boundary_id == *identity
                        || item.id == *identity
                        || Self::taiwan_adcode_from_tianditu(identity).as_deref()
                            == Some(item.provider_object_id.as_str())
                        || *identity == format!("156{}", item.provider_object_id)
                })
            })
            .collect();
        let matched_count = matched.len();
        let selection_required = matched_count > 1;
        let candidates: Vec<Value> = matched
            .into_iter()
            .take(limit)
            .map(|item| {
                let parent_status = if item.parent.is_some() {
                    "provided"
                } else {
                    "not_provided"
                };
                json!({
                    "admin_code": item.boundary_id.clone(),
                    "code": item.id,
                    "boundary_id": item.boundary_id,
                    "name": item.name,
                    "full_name": item.display_name.clone(),
                    "display_name": item.display_name,
                    "level": item.level,
                    "admin_level": item.admin_level,
                    "parent": item.parent,
                    "parent_status": parent_status,
                    "country_code": item.country_code,
                    "provider": item.provider,
                    "provider_object_id": item.provider_object_id,
                    "source": item.source,
                    "attribution": item.attribution,
                    "cache_status": item.cache_status,
                    "bbox": [item.bbox.west, item.bbox.south, item.bbox.east, item.bbox.north],
                })
            })
            .collect();
        Ok(json!({
            "ok": response.ok,
            "provider": response.provider,
            "warning": response.warning,
            "count": candidates.len(),
            "matched_count": matched_count,
            "selection_required": selection_required,
            "candidates": candidates,
        }))
    }
    fn application_preview_working_aoi_set(&self, input: &Value) -> Result<Value, ErrorClass> {
        Ok(match self.prepare_working_aoi_set(input)? {
            Some(req) => json!({
                "state": "working",
                "source_kind": req.source_kind,
                "display_name": req.display_name,
                "bbox": req.bbox,
                "crs": req.crs,
                "geometry": req.geometry,
            }),
            None => json!({"state": "none"}),
        })
    }
    fn application_set_working_aoi(&self, input: &Value) -> Result<Value, ErrorClass> {
        match self.prepare_working_aoi_set(input)? {
            Some(req) => {
                let saved = self.0.set_working_aoi(&req).map_err(service_error)?;
                Ok(json!({
                    "state": saved.state,
                    "source_kind": saved.source_kind,
                    "display_name": saved.display_name,
                    "bbox": saved.bbox,
                    "crs": saved.crs,
                    "geometry": saved.geometry,
                }))
            }
            None => {
                self.0.clear_working_aoi().map_err(service_error)?;
                Ok(json!({"state": "none"}))
            }
        }
    }
    fn application_restore_working_aoi(&self, snapshot: &Value) -> Result<Value, ErrorClass> {
        if snapshot.get("state").and_then(Value::as_str) == Some("none")
            || snapshot.get("geometry").is_none()
        {
            self.0.clear_working_aoi().map_err(service_error)?;
            return Ok(json!({"state": "none"}));
        }
        let raw_source_kind = snapshot
            .get("source_kind")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let source_kind = match raw_source_kind {
            "manual_bbox" | "manual_polygon" | "uploaded_geometry" | "administrative_boundary" => {
                raw_source_kind.to_owned()
            }
            "bbox" => "manual_bbox".to_owned(),
            _ => "administrative_boundary".to_owned(),
        };
        let display_name = snapshot
            .get("display_name")
            .and_then(Value::as_str)
            .unwrap_or("工作区")
            .to_owned();
        let crs = snapshot
            .get("crs")
            .and_then(Value::as_str)
            .unwrap_or("EPSG:4326")
            .to_owned();
        let bbox = snapshot
            .get("bbox")
            .and_then(Value::as_array)
            .and_then(|arr| arr.iter().map(Value::as_f64).collect::<Option<Vec<f64>>>())
            .ok_or(ErrorClass::InvalidParameters)?;
        let geometry = snapshot
            .get("geometry")
            .and_then(Value::as_object)
            .cloned()
            .ok_or(ErrorClass::InvalidParameters)?;
        let saved = self
            .0
            .set_working_aoi(&ApplicationSetWorkingAoiRequest {
                source_kind,
                geometry,
                bbox,
                crs,
                display_name,
            })
            .map_err(service_error)?;
        Ok(json!({
            "state": saved.state,
            "source_kind": saved.source_kind,
            "display_name": saved.display_name,
            "bbox": saved.bbox,
            "crs": saved.crs,
            "geometry": saved.geometry,
        }))
    }
}

impl StoreAccess for AgentApplication {
    fn with_store<T>(&self, operation: impl FnOnce(&mut TaskStore) -> T) -> Result<T, HostError> {
        self.with_task_store(operation)
            .map_err(|_| HostError::StoreUnavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_agent_s1_capabilities_puts_vv_first_and_tags_land_vs_polar() {
        let mut raw = json!({
            "provider_id": "asf",
            "available": true,
            "source_version": "v1",
            "datasets": [
                {
                    "dataset": "SENTINEL-1",
                    "display_name": "Sentinel-1",
                    "polarizations": ["HH", "HH+HV", "VV", "VV+VH"]
                },
                {
                    "dataset": "ALOS",
                    "display_name": "ALOS PALSAR",
                    "polarizations": ["HH", "HV"]
                }
            ],
            "sources": [
                {
                    "selector": "sentinel1_slc",
                    "display_name": "Sentinel-1 SLC",
                    "logical_dataset": "SENTINEL-1",
                    "filters": {
                        "polarizations": ["HH", "HH+HV", "VV", "VV+VH"]
                    }
                }
            ]
        });
        normalize_agent_s1_capabilities(&mut raw);
        assert_eq!(
            raw["datasets"][0]["polarizations"],
            json!(["VV", "VV+VH", "HH", "HH+HV"])
        );
        assert_eq!(
            raw["datasets"][0]["land_default_polarizations"],
            json!(["VV", "VV+VH"])
        );
        assert_eq!(
            raw["datasets"][0]["polar_maritime_only_polarizations"],
            json!(["HH", "HH+HV"])
        );
        assert_eq!(raw["datasets"][1]["polarizations"], json!(["HH", "HV"]));
        assert_eq!(
            raw["sources"][0]["filters"]["polarizations"],
            json!(["VV", "VV+VH", "HH", "HH+HV"])
        );
        append_agent_optical_capabilities(&mut raw);
        let optical = raw["optical_datasets"]
            .as_array()
            .expect("optical_datasets array");
        let landsat = optical
            .iter()
            .find(|item| item["resource_id"] == "science.landsat.c2-l2.v1")
            .expect("Landsat C2 L2 in optical_datasets");
        let filter_keys: Vec<&str> = landsat["filters"]
            .as_array()
            .expect("filters")
            .iter()
            .filter_map(|f| f["query_key"].as_str())
            .collect();
        assert_eq!(
            filter_keys,
            vec!["spacecraft", "processing_levels", "cloud_cover_lte"]
        );
    }

    #[test]
    fn tianditu_taiwan_codes_normalize_to_the_verified_six_digit_identity() {
        assert_eq!(
            AgentApplication::taiwan_adcode_from_tianditu("710100").as_deref(),
            Some("710100")
        );
        assert_eq!(
            AgentApplication::taiwan_adcode_from_tianditu("156710100").as_deref(),
            Some("710100")
        );
        assert_eq!(
            AgentApplication::taiwan_adcode_from_tianditu("510000"),
            None
        );
        assert_eq!(
            AgentApplication::taiwan_adcode_from_tianditu("156510000"),
            None
        );
    }

    #[test]
    fn tianditu_search_identity_accepts_six_and_nine_digit_gb_codes() {
        assert_eq!(
            AgentApplication::normalize_provider_object_identity("156710100").as_deref(),
            Some("710100")
        );
        assert_eq!(
            AgentApplication::normalize_provider_object_identity("710100").as_deref(),
            Some("710100")
        );
        assert_eq!(
            AgentApplication::normalize_provider_object_identity("relation:2").as_deref(),
            Some("relation:2")
        );
    }

    #[test]
    fn bbox_polygon_geometry_builds_closed_wgs84_ring() {
        let (geom, bbox) = bbox_polygon_geometry(&[100.0, 28.0, 105.0, 32.0]).expect("valid bbox");
        assert_eq!(bbox, vec![100.0, 28.0, 105.0, 32.0]);
        assert_eq!(geom.get("type").and_then(Value::as_str), Some("Polygon"));
        let ring = geom["coordinates"][0].as_array().expect("outer ring");
        assert_eq!(ring.len(), 5);
        assert_eq!(ring[0], ring[4]);
        assert!(bbox_polygon_geometry(&[105.0, 28.0, 100.0, 32.0]).is_none());
    }

    #[test]
    fn working_aoi_set_and_restore_persist_valid_source_kinds_in_task_store() {
        use crate::ApplicationServiceConfig;
        use insar_provider::boundary::{
            ChinaAdminOptions, ChinaBoundaryProvider, GlobalBoundaryProvider,
            ProviderBoundaryCandidate, ProviderBoundaryFeature,
        };
        use std::time::{SystemTime, UNIX_EPOCH};

        struct StubGlobal;
        impl GlobalBoundaryProvider for StubGlobal {
            fn search(
                &self,
                _query: &str,
                _limit: usize,
            ) -> insar_core::ProviderResult<Vec<ProviderBoundaryFeature>> {
                Ok(vec![])
            }
            fn discover(
                &self,
                _query: &str,
                _limit: usize,
            ) -> insar_core::ProviderResult<Vec<ProviderBoundaryCandidate>> {
                Ok(vec![])
            }
            fn discover_china(
                &self,
                _query: &str,
                _limit: usize,
            ) -> insar_core::ProviderResult<Vec<ProviderBoundaryCandidate>> {
                Ok(vec![])
            }
            fn resolve(
                &self,
                _provider_object_id: &str,
            ) -> insar_core::ProviderResult<ProviderBoundaryFeature> {
                unreachable!("global resolve not called for China adcode")
            }
        }

        struct StubSichuanChina;
        impl ChinaBoundaryProvider for StubSichuanChina {
            fn options(
                &self,
                _province: &str,
                _city: &str,
            ) -> insar_core::ProviderResult<ChinaAdminOptions> {
                Ok(ChinaAdminOptions::default())
            }
            fn resolve_exact_adcode(
                &self,
                adcode: &str,
            ) -> insar_core::ProviderResult<ProviderBoundaryFeature> {
                assert_eq!(adcode, "510000");
                Ok(ProviderBoundaryFeature {
                    provider_object_id: "510000".to_owned(),
                    name: "四川省".to_owned(),
                    display_name: "四川省".to_owned(),
                    country_code: Some("CN".to_owned()),
                    admin_level: Some("province".to_owned()),
                    geometry: json!({
                        "type": "Polygon",
                        "coordinates": [[[97.35, 26.05], [108.54, 26.05], [108.54, 34.31], [97.35, 34.31], [97.35, 26.05]]]
                    }),
                    geometry_kind: "polygon".to_owned(),
                    bbox: [97.35, 26.05, 108.54, 34.31],
                    source: "DataV areas_v3".to_owned(),
                    attribution: None,
                })
            }
            fn search(
                &self,
                _province: &str,
                _city: &str,
                _district: &str,
                _query: &str,
                _limit: usize,
            ) -> insar_core::ProviderResult<Vec<ProviderBoundaryFeature>> {
                Ok(vec![self.resolve_exact_adcode("510000")?])
            }
        }

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let store_path = std::env::temp_dir().join(format!(
            "insar-agent-tools-working-aoi-{}-{nonce}.sqlite3",
            std::process::id()
        ));

        let service = Arc::new(ApplicationService::with_boundary_providers(
            ApplicationServiceConfig::business_store(&store_path),
            Arc::new(StubGlobal),
            Arc::new(StubSichuanChina),
        ));
        let app = AgentApplication(service);

        // 1. admin_code ("510000") persists as "administrative_boundary" in TaskStore
        let admin_saved = app
            .application_set_working_aoi(&json!({
                "admin_code": "510000",
                "country_code": "CN",
                "display_name": "四川省"
            }))
            .expect("admin_code working_aoi_set must succeed against TaskStore");
        assert_eq!(admin_saved["source_kind"], "administrative_boundary");
        assert_eq!(admin_saved["display_name"], "四川省");

        // 2. "datav:510000" prefix is stripped and persists cleanly
        let datav_saved = app
            .application_set_working_aoi(&json!({
                "admin_code": "datav:510000",
                "display_name": "四川省"
            }))
            .expect("datav:510000 working_aoi_set must strip prefix and succeed");
        assert_eq!(datav_saved["source_kind"], "administrative_boundary");

        // 3. bbox persists as "manual_bbox" in TaskStore
        let bbox_saved = app
            .application_set_working_aoi(&json!({
                "bbox": [103.5, 30.2, 104.6, 31.1],
                "display_name": "成都平原框选"
            }))
            .expect("bbox working_aoi_set must succeed against TaskStore");
        assert_eq!(bbox_saved["source_kind"], "manual_bbox");
        assert_eq!(bbox_saved["display_name"], "成都平原框选");

        // 4. restore normalizes legacy/non-canonical source_kind ("restored") to "administrative_boundary"
        let restored = app
            .application_restore_working_aoi(&json!({
                "state": "working",
                "source_kind": "restored",
                "display_name": "西藏自治区",
                "crs": "EPSG:4326",
                "bbox": [78.39, 26.85, 99.12, 36.48],
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[78.39, 26.85], [99.12, 26.85], [99.12, 36.48], [78.39, 36.48], [78.39, 26.85]]]
                }
            }))
            .expect("restore_working_aoi with legacy source_kind must succeed against TaskStore");
        assert_eq!(restored["source_kind"], "administrative_boundary");
        assert_eq!(restored["display_name"], "西藏自治区");

        // 5. clear removes working AOI cleanly
        let cleared = app
            .application_set_working_aoi(&json!({ "clear": true }))
            .expect("clear working_aoi_set must succeed");
        assert_eq!(cleared["state"], "none");

        drop(app);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", store_path.display(), suffix));
        }
    }
    // ---- Major 7: Production batch loader wires real checked scene IDs ----

    #[test]
    fn load_agent_batch_items_wires_checked_item_ids() {
        use insar_core::{
            FrozenSearchBatch, SearchWorkbenchState, SnapshotItem, StoreSearchBatchRequest,
        };
        use insar_store::TaskStore;
        use std::sync::atomic::{AtomicU64, Ordering};

        static SEQ: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "agent-batch-loader-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("store.sqlite3");

        let batch = FrozenSearchBatch {
            schema_version: 1,
            batch_id: "batch-1".to_owned(),
            provider_id: "asf".to_owned(),
            created_at: "2026-01-01T00:00:00Z".to_owned(),
            aoi_name: "test".to_owned(),
            aoi_geojson: None,
            query: serde_json::Map::new(),
            search_stats: None,
            candidates: vec![
                SnapshotItem {
                    item_id: "S1A".to_owned(),
                    provider_id: "asf".to_owned(),
                    display_name: "Scene A".to_owned(),
                    acquisition_datetime: Some("2026-01-01T00:00:00Z".to_owned()),
                    footprint_geojson: None,
                    metadata: serde_json::Map::new(),
                    payload: serde_json::from_value(json!({"file_size_remote": 123})).unwrap(),
                    asset_access: None,
                    execution_policy: None,
                },
                SnapshotItem {
                    item_id: "S1B".to_owned(),
                    provider_id: "asf".to_owned(),
                    display_name: "Scene B".to_owned(),
                    acquisition_datetime: None,
                    footprint_geojson: None,
                    metadata: serde_json::from_value(json!({
                        "assets": [{"bytes": 20}, {"file_size": 22}],
                        "path": 116
                    }))
                    .unwrap(),
                    payload: serde_json::Map::new(),
                    asset_access: None,
                    execution_policy: None,
                },
            ],
        };
        let mut store = TaskStore::open(&db_path).unwrap();
        store
            .save_search_batch(&StoreSearchBatchRequest {
                batch: batch.clone(),
                workbench: SearchWorkbenchState {
                    batch_id: batch.batch_id.clone(),
                    checked_item_ids: vec!["S1A".to_owned()],
                    page_index: 0,
                    page_size: 24,
                    revision: 0,
                },
                activate_workbench: true,
            })
            .unwrap();
        drop(store);

        // Exercise the production application loader and its Store workbench read.
        let app = AgentApplication(Arc::new(ApplicationService::new(
            crate::ApplicationServiceConfig::store(&db_path),
        )));
        let checked = app.application_agent_checked_item_ids("batch-1").unwrap();
        assert_eq!(checked, vec!["S1A"]);
        let loaded = app
            .load_agent_batch_items("batch-1", &checked)
            .unwrap()
            .unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0]["selected"], true);
        assert_eq!(loaded[0]["size_bytes"], 123);
        assert_eq!(loaded[1]["size_bytes"], 42);
        assert_eq!(loaded[1]["relative_orbit"], 116);
        assert!(loaded[1].get("selected").is_none());
        // The loader also resolves the persisted checked set when a caller
        // cannot supply it, so selected_only cannot silently become empty.
        let reloaded = app.load_agent_batch_items("batch-1", &[]).unwrap().unwrap();
        assert_eq!(reloaded[0]["selected"], true);
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// P2 (budget guarantee): the advertised batch_page cap must hold even when
    /// the base envelope is unexpectedly huge or default task rows are large.
    /// Never return serialized JSON over `BATCH_PAGE_RESULT_BUDGET_BYTES`.
    #[test]
    fn batch_page_result_never_exceeds_budget_even_with_oversized_base_or_rows() {
        // (1) Oversized base envelope: the minimal-envelope safety net applies.
        let mut base = Map::new();
        base.insert("batch_id".to_owned(), json!("batch-x"));
        base.insert("search_batch_id".to_owned(), json!("batch-x"));
        base.insert("total_count".to_owned(), json!(250));
        base.insert("debug_blob".to_owned(), json!("x".repeat(70_000)));
        let items: Vec<Value> = (0..100)
            .map(|i| {
                json!({"filename": format!("f{i}.zip"),
                    "acquisition_date": "2026-01-01T00:00:00Z"})
            })
            .collect();
        let capped = finalize_batch_page_result(base, items, None, None, 100);
        assert!(
            serde_json::to_vec(&capped).unwrap().len() <= BATCH_PAGE_RESULT_BUDGET_BYTES,
            "oversized base must be capped"
        );
        assert_eq!(capped["batch_id"], "batch-x");
        assert_eq!(capped["base_compacted_for_budget"], true, "{capped}");
        let _: Value = serde_json::from_slice(&serde_json::to_vec(&capped).unwrap()).unwrap();

        // (2) Zero-fit fallback: huge default rows are stripped rather than
        // pushing the whole envelope past the advertised budget.
        let mut base2 = Map::new();
        base2.insert("batch_id".to_owned(), json!("batch-y"));
        base2.insert("total_count".to_owned(), json!(250));
        let items2: Vec<Value> = (0..100)
            .map(|i| json!({"filename": format!("f{i}.zip")}))
            .collect();
        let rows = Value::Array(
            (0..20_000)
                .map(|i| json!({"item_id": format!("scene-{i}")}))
                .collect(),
        );
        let capped2 = finalize_batch_page_result(base2, items2, Some(rows), None, 100);
        assert!(
            serde_json::to_vec(&capped2).unwrap().len() <= BATCH_PAGE_RESULT_BUDGET_BYTES,
            "huge rows must not break the cap"
        );
        assert_eq!(capped2["batch_id"], "batch-y");
        assert!(
            capped2.get("rows").is_none(),
            "rows must be stripped: {capped2}"
        );
        assert_eq!(capped2["rows_omitted_for_budget"], true, "{capped2}");
    }

    #[test]
    fn code_class_routes_cdse_and_usgs_transient_and_forbidden_codes() {
        for transient_code in [
            "CDSE_ODATA_HTTP_FAILURE",
            "CDSE_ODATA_HTTP_RATE_LIMITED",
            "CDSE_ODATA_HTTP_SERVER",
            "USGS_M2M_RATE_LIMITED",
        ] {
            assert_eq!(
                code_class(transient_code),
                ErrorClass::Transient,
                "{transient_code} must classify as Transient"
            );
        }
        assert_ne!(
            code_class("USGS_M2M_REMOTE_ERROR"),
            ErrorClass::Transient,
            "context-free USGS_M2M_REMOTE_ERROR must not classify as Transient"
        );
        assert_eq!(
            code_class("USGS_M2M_REMOTE_ERROR"),
            ErrorClass::Business,
            "context-free USGS_M2M_REMOTE_ERROR falls back to Business"
        );
        assert_eq!(
            code_class("CDSE_ODATA_HTTP_FORBIDDEN"),
            ErrorClass::Authentication,
            "CDSE_ODATA_HTTP_FORBIDDEN must classify as Authentication"
        );
        assert_eq!(
            code_class("CDSE_ODATA_HTTP_PROXY_AUTH_REQUIRED"),
            ErrorClass::Authentication,
            "CDSE_ODATA_HTTP_PROXY_AUTH_REQUIRED must classify as Authentication"
        );
    }

    #[test]
    fn service_error_classifies_usgs_m2m_remote_error_by_http_status_and_provider_passthrough() {
        use insar_core::ContractError;
        use insar_provider::usgs_m2m::{UsgsM2mEndpointClass, UsgsM2mError, UsgsM2mErrorCode};

        for status in [500_u16, 502, 503, 504] {
            let usgs_err = UsgsM2mError::new(
                UsgsM2mErrorCode::RemoteError,
                UsgsM2mEndpointClass::SceneSearch,
            )
            .with_http_status(status);
            assert_eq!(
                service_error(ApplicationServiceError::UsgsM2m(usgs_err)),
                ErrorClass::Transient,
                "UsgsM2m HTTP {status} must classify as Transient"
            );

            let provider_err = ContractError::new(
                "USGS_M2M_REMOTE_ERROR",
                "fixture",
                Map::from_iter([("http_status".to_owned(), json!(status))]),
            )
            .expect("safe fixture error");
            assert_eq!(
                service_error(ApplicationServiceError::Provider(provider_err)),
                ErrorClass::Transient,
                "Provider USGS_M2M_REMOTE_ERROR HTTP {status} must classify as Transient"
            );
        }

        for status in [400_u16, 404] {
            let usgs_err = UsgsM2mError::new(
                UsgsM2mErrorCode::RemoteError,
                UsgsM2mEndpointClass::SceneSearch,
            )
            .with_http_status(status);
            let usgs_class = service_error(ApplicationServiceError::UsgsM2m(usgs_err));
            assert_ne!(
                usgs_class,
                ErrorClass::Transient,
                "UsgsM2m HTTP {status} must never classify as Transient"
            );
            assert_eq!(usgs_class, ErrorClass::InvalidParameters);

            let provider_err = ContractError::new(
                "USGS_M2M_REMOTE_ERROR",
                "fixture",
                Map::from_iter([("http_status".to_owned(), json!(status))]),
            )
            .expect("safe fixture error");
            let provider_class = service_error(ApplicationServiceError::Provider(provider_err));
            assert_ne!(
                provider_class,
                ErrorClass::Transient,
                "Provider USGS_M2M_REMOTE_ERROR HTTP {status} must never classify as Transient"
            );
            assert_eq!(provider_class, ErrorClass::InvalidParameters);
        }

        let provider_no_status = ContractError::new("USGS_M2M_REMOTE_ERROR", "fixture", Map::new())
            .expect("safe fixture error");
        assert_eq!(
            service_error(ApplicationServiceError::Provider(provider_no_status)),
            ErrorClass::Business
        );

        for (code, expected) in [
            ("CDSE_ODATA_HTTP_FAILURE", ErrorClass::Transient),
            ("USGS_M2M_RATE_LIMITED", ErrorClass::Transient),
            ("USGS_M2M_AUTH_EXPIRED", ErrorClass::Authentication),
            ("CDSE_STAC_QUERY_INVALID", ErrorClass::InvalidParameters),
            ("CDSE_STAC_COLLECTION_UNSUPPORTED", ErrorClass::Unsupported),
        ] {
            let err = ApplicationServiceError::Provider(
                ContractError::new(code, "fixture", Map::new()).expect("safe fixture error"),
            );
            assert_eq!(err.code(), code);
            assert_eq!(service_error(err), expected);
        }
    }

    #[test]
    fn track_frame_groups_distinguishes_complete_vs_capped_batch_scope() {
        let groups = json!([{
            "orbit_direction": "ASCENDING",
            "track": 92,
            "frame": 16,
            "count": 2,
        }]);
        let complete = finalize_batch_page_result(
            Map::new(),
            vec![],
            None,
            Some(TrackFrameGroupsSummary {
                groups: groups.clone(),
                scanned_count: 3,
                truncated: false,
            }),
            20,
        );
        assert_eq!(complete["track_frame_groups_scope"], "batch");
        assert!(complete.get("track_frame_groups_truncated").is_none());
        assert!(complete.get("track_frame_groups_scanned_count").is_none());

        let capped = finalize_batch_page_result(
            Map::new(),
            vec![],
            None,
            Some(TrackFrameGroupsSummary {
                groups,
                scanned_count: 2500,
                truncated: true,
            }),
            20,
        );
        assert_eq!(capped["track_frame_groups_scope"], "partial_batch");
        assert_eq!(capped["track_frame_groups_truncated"], json!(true));
        assert_eq!(capped["track_frame_groups_scanned_count"], json!(2500));

        // Verify scan_batch_track_frame_groups marks truncated=true when page cap stops early.
        let dir = std::env::temp_dir().join(format!(
            "eostage_tfg_cap_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = insar_store::TaskStore::open(dir.join("store.sqlite")).unwrap();
        let candidates: Vec<insar_core::SnapshotItem> = (0..3)
            .map(|idx| insar_core::SnapshotItem {
                item_id: format!("ITEM-{idx}"),
                provider_id: "asf.nasa.earthdata".to_owned(),
                display_name: format!(
                    "NISAR_L1_PR_RSLC_00{}_092_A_016_4005_DHDH_A_20260726T155803_20260726T155838_P05023_N_F_J_001",
                    idx + 1
                ),
                acquisition_datetime: Some("2026-07-26T15:58:03Z".to_owned()),
                footprint_geojson: None,
                metadata: Map::new(),
                payload: Map::new(),
                asset_access: None,
                execution_policy: None,
            })
            .collect();
        store
            .save_search_batch(&insar_core::StoreSearchBatchRequest {
                batch: insar_core::FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "cap-batch".to_owned(),
                    provider_id: "asf.nasa.earthdata".to_owned(),
                    created_at: "2026-10-01T00:00:00Z".to_owned(),
                    aoi_name: "test".to_owned(),
                    aoi_geojson: None,
                    query: Map::new(),
                    search_stats: None,
                    candidates,
                },
                workbench: insar_core::SearchWorkbenchState {
                    batch_id: "cap-batch".to_owned(),
                    checked_item_ids: vec![],
                    page_index: 0,
                    page_size: 10,
                    revision: 0,
                },
                activate_workbench: true,
            })
            .unwrap();
        let partial = scan_batch_track_frame_groups(&mut store, "cap-batch", None, 1, 2)
            .unwrap()
            .unwrap();
        assert!(partial.truncated);
        assert_eq!(partial.scanned_count, 2);
        let full = scan_batch_track_frame_groups(&mut store, "cap-batch", None, 5, 2)
            .unwrap()
            .unwrap();
        assert!(!full.truncated);
        assert_eq!(full.scanned_count, 3);
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn enrich_agent_provider_capabilities_attaches_decision_axes() {
        let mut value = json!({
            "datasets": [{
                "dataset": "SENTINEL-1",
                "display_name": "Sentinel-1",
                "polarizations": ["HH", "VV", "VV+VH"]
            }],
            "sources": []
        });
        enrich_agent_provider_capabilities(&mut value);
        assert_eq!(
            value["datasets"][0]["land_default_polarizations"],
            json!(["VV", "VV+VH"])
        );
        let axes = value["decision_axes"]["axes"]
            .as_array()
            .expect("decision_axes.axes array");
        let ids: Vec<&str> = axes.iter().filter_map(|a| a["axis_id"].as_str()).collect();
        assert!(ids.contains(&"purpose"));
        assert!(ids.contains(&"sar_product_level"));
        assert!(ids.contains(&"sar_sensor_family"));
        assert!(ids.contains(&"optical_sensor_route"));
        assert!(ids.contains(&"time_window"));
        assert_eq!(
            value["decision_axes"]["rules"]["grd_insar_phase_capable"],
            json!(false)
        );
        assert_eq!(
            value["decision_axes"]["rules"]["slc_insar_phase_capable"],
            json!(true)
        );
        assert!(value["optical_datasets"].as_array().is_some());
    }
}
