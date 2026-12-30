use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};
use std::thread;
use std::time::Duration;

use insar_core::storage_guard::{disk_low_resume_error, DiskLowPolicy};
use insar_core::TaskPauseReason;
use insar_core::{
    AccountId, DownloadLayout, FrozenSearchBatch, SearchBatchProgressState, SnapshotItem,
    StoreArchiveTaskRequest, StoreCreateTaskRequest, StoreDeleteHistoryRequest, StoreTaskCommand,
    StoreUpdateTaskRequest, TaskFailureSummary, TaskLifecycleStatus, TaskRef, TaskStateCommandKind,
    TypedError,
};
use insar_download::disk_guard::{
    default_free_space_probe, disk_low_resume_reason, disk_low_resume_reason_bounded,
    FreeSpaceProbe, DEFAULT_FREE_SPACE_PROBE_TIMEOUT,
};
use insar_store::{
    CompletedDownloadDestination, StoreBatchSelection, StoreLocalReuseDisposition,
    StoreTaskHistoryPage, StoreTaskHistoryPageRequest, StoreTaskItemLocalReuse, StoreTaskSummary,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{hls_catalogue, ApplicationService, ApplicationServiceError};

pub const ALL_MATCH_PREDICATE_VERSION_V1: u32 = 1;
pub const MAX_EXPLICIT_TASK_ITEMS: usize = insar_store::MAX_EXPLICIT_TASK_ITEMS;
pub const MAX_ALL_MATCH_CANDIDATES: usize = MAX_EXPLICIT_TASK_ITEMS;
/// Exclusions may legitimately hold every precheck-skipped intact scene
/// (the download-skip policy), so the cap matches the candidate ceiling.
pub const MAX_ALL_MATCH_EXCLUSIONS: usize = MAX_ALL_MATCH_CANDIDATES;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchSelectionPredicate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orbit_direction: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beam_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polarization: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_orbit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_query: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchAllMatchPreviewRequest {
    pub batch_id: String,
    pub revision: u64,
    pub predicate_version: u32,
    #[serde(default)]
    pub predicate: BatchSelectionPredicate,
    #[serde(default)]
    pub exclusions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchAllMatchTrackSummary {
    pub relative_orbit: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass_direction: Option<String>,
    pub count: usize,
    pub admissible_count: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchAllMatchBurstSummary {
    pub item_id: String,
    pub scene_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acquisition_datetime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_orbit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass_direction: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polarization: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subswath: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bbox: Option<[f64; 4]>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchAllMatchPreview {
    pub batch_id: String,
    pub revision: u64,
    pub predicate_version: u32,
    pub matched_count: usize,
    pub admissible_count: usize,
    pub skipped_active_count: usize,
    pub rejected_count: usize,
    pub known_bytes: u64,
    pub unknown_size_count: usize,
    pub membership_digest: String,
    pub orbit_directions: Vec<String>,
    #[serde(default)]
    pub track_summaries: Vec<BatchAllMatchTrackSummary>,
    /// Authoritative `[west, south, east, north]` union bbox across ALL matching
    /// admissible items (all pages of the frozen batch, not just Page 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_union_bbox: Option<[f64; 4]>,
    /// Sorted unique UTC acquisition dates (`YYYY-MM-DD`) across ALL matching
    /// admissible items.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub companion_dates: Vec<String>,
    /// Lightweight per-burst summaries across ALL matching admissible items when
    /// the batch contains Sentinel-1 `SLC-BURST` products, enabling full-batch
    /// `.SAFE` ESD planning even for tracks living on Page 2+.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub s1_burst_items: Vec<BatchAllMatchBurstSummary>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchAllMatchCreateTaskRequest {
    pub batch_id: String,
    pub revision: u64,
    pub predicate_version: u32,
    #[serde(default)]
    pub predicate: BatchSelectionPredicate,
    #[serde(default)]
    pub exclusions: Vec<String>,
    pub expected_membership_digest: String,
    pub options: UnifiedCreateTaskOptions,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchAllMatchTaskOutcome {
    pub task: TaskRef,
    pub batch_id: String,
    pub revision: u64,
    pub membership_digest: String,
    pub matched_count: usize,
    pub created_count: usize,
    pub pending_count: usize,
    pub skipped_count: usize,
    pub rejected_count: usize,
}

/// One ASF-fetched adjacent Sentinel-1 Burst admitted into the same multi-scene
/// download task when the user opts in to ESD neighbor completion.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtraS1EsdBurstInput {
    pub product_id: String,
    pub anchor_source_item_id: String,
    #[serde(default)]
    pub parent_scene_id: Option<String>,
    #[serde(default)]
    pub platform: Option<String>,
    #[serde(default)]
    pub acquisition_datetime: Option<String>,
    #[serde(default)]
    pub relative_orbit: Option<u32>,
    #[serde(default)]
    pub pass_direction: Option<String>,
    #[serde(default)]
    pub subswath: Option<String>,
    #[serde(default)]
    pub polarization: Option<String>,
    #[serde(default)]
    pub relative_burst_id: Option<u32>,
    #[serde(default)]
    pub absolute_burst_id: Option<u64>,
    #[serde(default)]
    pub full_burst_id: Option<String>,
    #[serde(default)]
    pub burst_index: Option<u64>,
    pub tiff_url: String,
    pub tiff_file_name: String,
    pub tiff_size_bytes: u64,
    pub xml_url: String,
    pub xml_file_name: String,
    #[serde(default)]
    pub xml_size_bytes: Option<u64>,
    #[serde(default)]
    pub footprint_geojson: Option<serde_json::Map<String, serde_json::Value>>,
    #[serde(default)]
    pub bbox: Option<[f64; 4]>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnifiedCreateTaskOptions {
    pub output_root: PathBuf,
    pub layout: DownloadLayout,
    pub concurrency: u64,
    /// Orbit scheduled-fetch S4: create the companion precise-orbit task for
    /// the created image task. `None` follows the per-source policy: SLC and
    /// Burst default to on, GRD defaults to off.
    #[serde(default)]
    pub include_precise_orbit: Option<bool>,
    /// Force-redownload policy: when the user chose "re-download all"
    /// over intact files, every selected item is marked
    /// `ReacquireRequested` so the local-reuse gate re-downloads instead
    /// of silently skipping the verified files.
    #[serde(default)]
    pub reacquire_requested: bool,
    /// Sentinel-1 `SLC-BURST` opt-in ESA `.SAFE` post-download synthesis.
    #[serde(default)]
    pub reconstruct_safe: bool,
    /// Optional strict ESD `>= 2` burst-per-subswath enforcement.
    #[serde(default)]
    pub enforce_esd_min_bursts: bool,
    /// Isolate Sentinel-1 Burst downloads and reconstructed `.SAFE` products
    /// into deterministic per-track subdirectories (`T084_ASC/`, `T011_DESC/`).
    #[serde(default)]
    pub group_by_track_subdir: bool,
    /// Optional ASF-fetched adjacent Sentinel-1 Burst products admitted into
    /// the same batch task for ESD fine coregistration.
    #[serde(default)]
    pub extra_s1_esd_bursts: Vec<ExtraS1EsdBurstInput>,
}

fn stamp_s1_reconstruct_safe_metadata(items: &mut [SnapshotItem], enforce_esd_min_bursts: bool) {
    for item in items {
        item.metadata.insert(
            "s1_reconstruct_safe".to_owned(),
            serde_json::Value::Bool(true),
        );
        if enforce_esd_min_bursts {
            item.metadata.insert(
                "s1_enforce_esd_min_bursts".to_owned(),
                serde_json::Value::Bool(true),
            );
        }
    }
}

fn stamp_s1_track_subdir_metadata(items: &mut [SnapshotItem]) {
    for item in items {
        let subdir = insar_core::extract_s1_track_subdir_from_metadata(&item.metadata);
        item.metadata.insert(
            insar_core::S1_TRACK_SUBDIR_KEY.to_owned(),
            serde_json::Value::String(subdir),
        );
    }
}

fn parse_validated_parent_slc_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let stem = trimmed.strip_suffix("-SLC").unwrap_or(trimmed);
    insar_core::parse_sentinel1_identifier(stem)
        .ok()
        .filter(|scene| scene.product_type == "SLC")
        .map(|scene| scene.scene_id)
}

fn resolve_extra_burst_parent_slc_id(
    explicit_parent: Option<&str>,
    tiff_url: &str,
) -> Option<String> {
    let from_explicit = explicit_parent.and_then(parse_validated_parent_slc_id);
    let from_url = url::Url::parse(tiff_url.trim())
        .ok()
        .filter(|parsed| {
            parsed.scheme() == "https"
                && parsed.host_str() == Some("sentinel1-burst.asf.alaska.edu")
                && parsed.port_or_known_default() == Some(443)
                && parsed.query().is_none()
                && parsed.fragment().is_none()
        })
        .and_then(|parsed| {
            parsed
                .path_segments()
                .and_then(|mut segments| segments.next())
                .and_then(parse_validated_parent_slc_id)
        });
    match (from_explicit, from_url) {
        (Some(a), Some(b)) if a == b => Some(a),
        (Some(_), Some(_)) => None,
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn combine_burst_sources_with_esd_neighbors(
    base_items: &[SnapshotItem],
    extra_bursts: &[ExtraS1EsdBurstInput],
    valid_anchor_ids: &HashSet<&str>,
    active_anchor_ids: &HashSet<&str>,
) -> Result<Vec<SnapshotItem>, TypedError> {
    let mut combined: Vec<SnapshotItem> = base_items.to_vec();
    if extra_bursts.is_empty() {
        return Ok(combined);
    }
    let mut seen_ids: HashSet<String> = combined.iter().map(|item| item.item_id.clone()).collect();
    for extra in extra_bursts {
        let anchor_id = extra.anchor_source_item_id.trim();
        if !valid_anchor_ids.contains(anchor_id) {
            return Err(invalid("ASF ESD 补齐 Burst 的锚点不在本次已选清单中"));
        }
        if !active_anchor_ids.contains(anchor_id) {
            continue;
        }
        let candidate = build_extra_s1_esd_burst_snapshot_item(extra)?;
        if seen_ids.insert(candidate.item_id.clone()) {
            combined.push(candidate);
        }
    }
    Ok(combined)
}

fn build_extra_s1_esd_burst_snapshot_item(
    input: &ExtraS1EsdBurstInput,
) -> Result<SnapshotItem, TypedError> {
    let product_id = input.product_id.trim();
    if product_id.is_empty()
        || product_id.len() > 128
        || !product_id.ends_with("-BURST")
        || !product_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(invalid("ASF ESD 补齐 Burst 产品标识无效"));
    }
    let anchor_id = input.anchor_source_item_id.trim();
    if anchor_id.is_empty() {
        return Err(invalid("ASF ESD 补齐 Burst 缺少锚点产品标识"));
    }
    let item_id = format!("ASF::SLC-BURST::{product_id}");
    let primary_key = "burst_geotiff".to_owned();
    let metadata_key = "burst_metadata_xml".to_owned();
    let primary_stable = insar_core::stable_asset_key(&item_id, &primary_key)
        .map_err(|_| invalid("无法生成 ESD 补齐 Burst 主资产标识"))?;
    let metadata_stable = insar_core::stable_asset_key(&item_id, &metadata_key)
        .map_err(|_| invalid("无法生成 ESD 补齐 Burst 元数据资产标识"))?;
    let assets = vec![
        insar_core::ProviderAsset {
            role: insar_core::AssetRole::Primary,
            asset_key: Some(primary_key),
            stable_asset_key: Some(primary_stable),
            url: Some(input.tiff_url.trim().to_owned()),
            file_name: Some(input.tiff_file_name.trim().to_owned()),
            media_type: Some("image/tiff".to_owned()),
            size_bytes: i64::try_from(input.tiff_size_bytes).ok(),
            native_roles: vec!["USE SERVICE API".to_owned()],
            access_descriptor: None,
        },
        insar_core::ProviderAsset {
            role: insar_core::AssetRole::Metadata,
            asset_key: Some(metadata_key),
            stable_asset_key: Some(metadata_stable),
            url: Some(input.xml_url.trim().to_owned()),
            file_name: Some(input.xml_file_name.trim().to_owned()),
            media_type: Some("application/xml".to_owned()),
            size_bytes: input.xml_size_bytes.and_then(|s| i64::try_from(s).ok()),
            native_roles: vec!["USE SERVICE API".to_owned()],
            access_descriptor: None,
        },
    ];
    let mut metadata = serde_json::Map::new();
    metadata.insert(
        "product_key".to_owned(),
        serde_json::Value::String(item_id.clone()),
    );
    metadata.insert(
        "provider".to_owned(),
        serde_json::Value::String("asf.catalog".to_owned()),
    );
    metadata.insert(
        "dataset".to_owned(),
        serde_json::Value::String("SLC-BURST".to_owned()),
    );
    metadata.insert(
        "product_id".to_owned(),
        serde_json::Value::String(product_id.to_owned()),
    );
    metadata.insert(
        "product_family".to_owned(),
        serde_json::Value::String("BURST".to_owned()),
    );
    metadata.insert(
        insar_core::S1_ESD_ASF_NEIGHBOR_KEY.to_owned(),
        serde_json::Value::Bool(true),
    );
    metadata.insert(
        insar_core::S1_ESD_ANCHOR_SOURCE_ITEM_ID_KEY.to_owned(),
        serde_json::Value::String(anchor_id.to_owned()),
    );
    if let Some(parent_slc_id) =
        resolve_extra_burst_parent_slc_id(input.parent_scene_id.as_deref(), &input.tiff_url)
    {
        metadata.insert(
            "native_metadata".to_owned(),
            serde_json::json!({
                "raw_authority": {
                    "umm": {
                        "InputGranules": [parent_slc_id]
                    }
                }
            }),
        );
    }
    if let Some(platform) = input
        .platform
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        metadata.insert(
            "platform".to_owned(),
            serde_json::Value::String(platform.to_owned()),
        );
    }
    if let Some(orbit) = input.relative_orbit.filter(|&o| o > 0) {
        metadata.insert("relative_orbit".to_owned(), serde_json::Value::from(orbit));
    }
    if let Some(pass) = input
        .pass_direction
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        metadata.insert(
            "flight_direction".to_owned(),
            serde_json::Value::String(pass.to_owned()),
        );
        metadata.insert(
            "pass_direction".to_owned(),
            serde_json::Value::String(pass.to_owned()),
        );
    }
    if let Some(sw) = input
        .subswath
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        metadata.insert(
            "subswath".to_owned(),
            serde_json::Value::String(sw.to_owned()),
        );
    }
    if let Some(pol) = input
        .polarization
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        metadata.insert(
            "polarization".to_owned(),
            serde_json::Value::String(pol.to_owned()),
        );
    }
    if let Some(rel) = input.relative_burst_id {
        metadata.insert("relative_burst_id".to_owned(), serde_json::Value::from(rel));
    }
    if let Some(abs) = input.absolute_burst_id {
        metadata.insert("absolute_burst_id".to_owned(), serde_json::Value::from(abs));
    }
    if let Some(full) = input
        .full_burst_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        metadata.insert(
            "full_burst_id".to_owned(),
            serde_json::Value::String(full.to_owned()),
        );
    }
    if let Some(idx) = input.burst_index {
        metadata.insert("burst_index".to_owned(), serde_json::Value::from(idx));
    }
    let resolved_bbox = input
        .bbox
        .filter(|b| b.iter().all(|v| v.is_finite()) && b[0] < b[2] && b[1] < b[3])
        .or_else(|| {
            input
                .footprint_geojson
                .as_ref()
                .and_then(extract_geojson_bbox)
        });
    if let Some([w, s, e, n]) = resolved_bbox {
        metadata.insert("bbox".to_owned(), serde_json::json!([w, s, e, n]));
    }
    metadata.insert(
        "assets".to_owned(),
        serde_json::to_value(assets).map_err(|_| invalid("无法序列化 ESD 补齐 Burst 资产"))?,
    );
    Ok(SnapshotItem {
        item_id,
        provider_id: "asf.catalog".to_owned(),
        display_name: product_id.to_owned(),
        acquisition_datetime: input.acquisition_datetime.clone(),
        footprint_geojson: input.footprint_geojson.clone(),
        metadata,
        payload: serde_json::Map::new(),
        asset_access: None,
        execution_policy: None,
    })
}

fn extract_geojson_bbox(geometry: &serde_json::Map<String, serde_json::Value>) -> Option<[f64; 4]> {
    fn visit_coords(value: &serde_json::Value, bounds: &mut (f64, f64, f64, f64, usize)) {
        let Some(arr) = value.as_array() else {
            return;
        };
        if arr.len() >= 2 {
            if let (Some(lon), Some(lat)) = (arr[0].as_f64(), arr[1].as_f64()) {
                if lon.is_finite() && lat.is_finite() {
                    bounds.0 = bounds.0.min(lon);
                    bounds.1 = bounds.1.min(lat);
                    bounds.2 = bounds.2.max(lon);
                    bounds.3 = bounds.3.max(lat);
                    bounds.4 += 1;
                    return;
                }
            }
        }
        for item in arr {
            visit_coords(item, bounds);
        }
    }
    let mut bounds = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
        0usize,
    );
    if let Some(coords) = geometry.get("coordinates") {
        visit_coords(coords, &mut bounds);
    }
    if let Some(geometries) = geometry
        .get("geometries")
        .and_then(serde_json::Value::as_array)
    {
        for sub in geometries {
            if let Some(sub_obj) = sub.as_object() {
                if let Some([w, s, e, n]) = extract_geojson_bbox(sub_obj) {
                    bounds.0 = bounds.0.min(w);
                    bounds.1 = bounds.1.min(s);
                    bounds.2 = bounds.2.max(e);
                    bounds.3 = bounds.3.max(n);
                    bounds.4 += 1;
                }
            }
        }
    }
    if bounds.4 > 0 && bounds.0 < bounds.2 && bounds.1 < bounds.3 {
        Some([bounds.0, bounds.1, bounds.2, bounds.3])
    } else {
        None
    }
}

fn snapshot_item_bbox(item: &SnapshotItem) -> Option<[f64; 4]> {
    if let Some(arr) = item
        .metadata
        .get("bbox")
        .and_then(serde_json::Value::as_array)
    {
        if arr.len() >= 4 {
            if let (Some(w), Some(s), Some(e), Some(n)) = (
                arr[0].as_f64(),
                arr[1].as_f64(),
                arr[2].as_f64(),
                arr[3].as_f64(),
            ) {
                if w.is_finite()
                    && s.is_finite()
                    && e.is_finite()
                    && n.is_finite()
                    && w < e
                    && s < n
                {
                    return Some([w, s, e, n]);
                }
            }
        }
    }
    item.footprint_geojson
        .as_ref()
        .and_then(extract_geojson_bbox)
}

/// Computes the spatial union bounding box `[west, south, east, north]` that strictly
/// envelopes all participating Sentinel-1 `.SAFE` burst items (anchors + local/ASF
/// ESD neighbors) together with an optional study-area bbox.
pub fn compute_s1_burst_safe_companion_bbox(
    items: &[SnapshotItem],
    study_area_bbox: Option<[f64; 4]>,
) -> Option<[f64; 4]> {
    let mut west = f64::INFINITY;
    let mut south = f64::INFINITY;
    let mut east = f64::NEG_INFINITY;
    let mut north = f64::NEG_INFINITY;
    let mut any = false;
    let mut include = |[w, s, e, n]: [f64; 4]| {
        if w.is_finite() && s.is_finite() && e.is_finite() && n.is_finite() && w < e && s < n {
            west = west.min(w);
            south = south.min(s);
            east = east.max(e);
            north = north.max(n);
            any = true;
        }
    };
    if let Some(aoi) = study_area_bbox {
        include(aoi);
    }
    for item in items {
        if let Some(b) = snapshot_item_bbox(item) {
            include(b);
        }
    }
    any.then_some([west, south, east, north])
}

fn normalize_wrapped_lon_west(lon: f64) -> f64 {
    let norm = if (-180.0..=180.0).contains(&lon) {
        lon
    } else {
        (lon + 180.0).rem_euclid(360.0) - 180.0
    };
    if (norm - 180.0).abs() <= 1e-12 {
        -180.0
    } else {
        norm
    }
}

fn normalize_wrapped_lon_east(lon: f64) -> f64 {
    let norm = if (-180.0..=180.0).contains(&lon) {
        lon
    } else {
        (lon + 180.0).rem_euclid(360.0) - 180.0
    };
    if (norm + 180.0).abs() <= 1e-12 {
        180.0
    } else {
        norm
    }
}

/// Computes the minimal-width bounding box `[west, south, east, north]` in wrapped
/// longitude space across `bboxes`. Antimeridian-spanning inputs such as
/// `[179, 0, 180, 1]` and `[-180, 0, -179, 1]` yield `[179, 0, -179, 1]`
/// (`west > east`) rather than a 360-degree `[-180, 0, 180, 1]` box.
pub(crate) fn union_wrapped_bboxes(bboxes: impl IntoIterator<Item = [f64; 4]>) -> Option<[f64; 4]> {
    let mut south = f64::INFINITY;
    let mut north = f64::NEG_INFINITY;
    let mut lon_arcs: Vec<(f64, f64)> = Vec::new();
    let mut any = false;
    let mut full_world = false;

    for [w, s, e, n] in bboxes {
        if ![w, s, e, n].into_iter().all(f64::is_finite) || s >= n || (w - e).abs() <= 1e-12 {
            continue;
        }
        any = true;
        south = south.min(s);
        north = north.max(n);
        let span = if w < e { e - w } else { (e + 360.0) - w };
        if span >= 360.0 - 1e-12 {
            full_world = true;
            continue;
        }
        let start = w.rem_euclid(360.0);
        let end = start + span;
        if end <= 360.0 {
            lon_arcs.push((start, end));
        } else {
            lon_arcs.push((start, 360.0));
            lon_arcs.push((0.0, end - 360.0));
        }
    }

    if !any {
        return None;
    }
    if full_world || lon_arcs.is_empty() {
        return Some([-180.0, south, 180.0, north]);
    }

    lon_arcs.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(lon_arcs.len());
    for (start, end) in lon_arcs {
        if let Some(last) = merged.last_mut() {
            if start <= last.1 + 1e-12 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }

    let (u_start, u_end) = if merged.len() == 1 {
        merged[0]
    } else {
        // Pick the complement of the largest uncovered gap on the 360-degree circle.
        let mut best_gap = -1.0_f64;
        let mut best_arc = (merged[0].0, merged[merged.len() - 1].1);
        for i in 0..merged.len() {
            let next_i = (i + 1) % merged.len();
            let gap = if next_i == 0 {
                (merged[0].0 + 360.0) - merged[i].1
            } else {
                merged[next_i].0 - merged[i].1
            };
            if gap > best_gap {
                best_gap = gap;
                let arc_start = merged[next_i].0;
                let arc_end = if next_i == 0 {
                    merged[i].1
                } else {
                    merged[i].1 + 360.0
                };
                best_arc = (arc_start, arc_end);
            }
        }
        best_arc
    };

    if u_end - u_start >= 360.0 - 1e-12 {
        return Some([-180.0, south, 180.0, north]);
    }

    Some([
        normalize_wrapped_lon_west(u_start),
        south,
        normalize_wrapped_lon_east(u_end),
        north,
    ])
}

/// The seam W1 fills: `create_task` installs
/// `account_sessions::AccountSessionPreflight`, which establishes or refreshes
/// every required account session before a task row exists.
pub trait TaskAdmissionPreflight: Send + Sync {
    /// `batch` is the frozen batch header (#22 B slice 2: its candidate array
    /// is empty); `selected_items` are the frozen products the request names,
    /// in the batch's frozen order. Admission reads what it needs from the
    /// selection, never from the whole candidate array.
    fn check(
        &self,
        batch: &FrozenSearchBatch,
        selected_items: &[SnapshotItem],
        item_ids: &[String],
    ) -> Result<(), TypedError>;

    /// A caveat from the last successful `check`, returned as
    /// `TaskRef.warning` (e.g. a session the worker establishes itself).
    fn admission_warning(&self) -> Option<String> {
        None
    }
}

pub(crate) fn task_error(error: ApplicationServiceError) -> TypedError {
    if let ApplicationServiceError::DiskLow { reason } = &error {
        return disk_low_resume_error(reason);
    }
    let code = error.code();
    if matches!(
        &error,
        ApplicationServiceError::AccountLoginRequired {
            provider: "Earthdata"
        }
    ) {
        return TypedError {
            code: "EARTHDATA_ACCOUNT_LOGIN_REQUIRED".to_owned(),
            message_zh:
                "未配置 NASA Earthdata 账号凭据，请先在设置中登录或配置 Earthdata 账号后再重试"
                    .to_owned(),
            retryable: false,
            needs_account: Some(AccountId::Earthdata),
            needs_user_confirmation: false,
        };
    }
    let (message_zh, retryable) = if code.contains("CREDENTIAL")
        || code.contains("UNAUTHORIZED")
        || code.contains("AUTH")
        || code.contains("SESSION")
    {
        ("建任务失败，请检查账号登录状态", false)
    } else if code.contains("NETWORK") || code.contains("TRANSPORT") || code.contains("TIMEOUT") {
        ("网络暂不可用，请稍后重试建任务", true)
    } else if code.contains("REVISION_CONFLICT") {
        ("任务修订冲突，请刷新任务状态后重试", false)
    } else if code.contains("ROWS_NOT_YET_LOADED") {
        ("所选的行尚未载入，请稍后再试", true)
    } else if code == "V3_STORE_BATCH_STILL_LOADING" {
        (
            "检索批次仍在载入中，请等待载入完成后再执行全选全部匹配",
            true,
        )
    } else if code == "V3_STORE_PARTIAL_ACTIVE_TASK_OVERLAP" {
        (
            "部分所选场景或资产已有进行中的任务，请刷新后重新选择",
            false,
        )
    } else if code.contains("NOT_FOUND") {
        ("所选任务或冻结批次不存在，请刷新后重试", false)
    } else if code.contains("ALREADY_EXISTS") {
        ("任务已存在，请刷新任务列表", false)
    } else {
        ("建任务失败，请检查所选数据及输出路径", false)
    };
    TypedError {
        code: code.to_owned(),
        message_zh: message_zh.to_owned(),
        retryable,
        needs_account: None,
        needs_user_confirmation: false,
    }
}

fn invalid(message: &str) -> TypedError {
    TypedError {
        code: "V3_APPLICATION_INVALID_REQUEST".to_owned(),
        message_zh: message.to_owned(),
        retryable: false,
        needs_account: None,
        needs_user_confirmation: false,
    }
}

/// Orbit scheduled-fetch S4: whether one frozen product can take a
/// companion precise orbit — the same SLC evidence
/// `create_companion_orbit_task` freezes (ASF Sentinel-1, SLC product
/// identifiers), plus the unified-search burst selection it expands from.
fn companion_orbit_supported_item(item: &SnapshotItem) -> bool {
    let asf_sentinel1 = matches!(item.provider_id.as_str(), "asf.sentinel1" | "asf.catalog");
    let burst = item
        .metadata
        .get("dataset")
        .and_then(|value| value.as_str())
        .is_some_and(|dataset| dataset.eq_ignore_ascii_case("SLC-BURST"));
    let slc = [
        item.payload
            .get("scene_id")
            .and_then(|value| value.as_str()),
        item.metadata
            .get("scene_id")
            .and_then(|value| value.as_str()),
        Some(item.display_name.as_str()),
        Some(item.item_id.as_str()),
    ]
    .into_iter()
    .flatten()
    .find_map(|name| insar_core::parse_sentinel1_identifier(name).ok())
    .is_some_and(|scene| scene.product_type == "SLC");
    asf_sentinel1 && (burst || slc)
}

/// Orbit scheduled-fetch S4: how many selected products can take a companion
/// precise orbit. A partial count means the companion covers the supported
/// scenes and the rest ride a typed warning (Owner 11-02 rule).
fn companion_orbit_supported_count(selected_products: &[SnapshotItem]) -> usize {
    selected_products
        .iter()
        .filter(|item| companion_orbit_supported_item(item))
        .count()
}

/// Orbit scheduled-fetch S4: the per-source default when the caller leaves
/// `include_precise_orbit` unset. SLC and Burst selections default to on;
/// anything else (GRD, non-Sentinel-1 sources) defaults to off. This is the
/// same SLC-evidence test the companion path itself freezes, so the default
/// never names a selection the companion would then reject.
fn companion_orbit_default_for_selection(
    selected_products: &[SnapshotItem],
    contains_burst: bool,
) -> bool {
    contains_burst || companion_orbit_supported_count(selected_products) > 0
}

fn is_orbit_capability_unavailable(code: &str) -> bool {
    matches!(
        code,
        "V3_STORE_READINESS_UNSUPPORTED" | "RESOURCE_REGISTRY_UNAVAILABLE"
    )
}

fn companion_orbit_attach_warning(error: &ApplicationServiceError, explicit: bool) -> String {
    let code = error.code();
    if is_orbit_capability_unavailable(code) {
        if explicit {
            "精密轨道下载能力当前不可用，请稍后重试，或在选项中关闭精密轨道".to_owned()
        } else {
            "精密轨道暂不可用，本次未附带".to_owned()
        }
    } else if explicit {
        format!("精密轨道未能自动附带（{code}），请检查场景元数据或稍后重试")
    } else {
        format!("精密轨道暂未附带（{code}）")
    }
}

/// Orbit scheduled-fetch S4: combine the account preflight warning and the
/// orbit warning on one TaskRef (preflight first, joined with 「；」), so
/// neither silently drops the other.
fn join_warnings(preflight: Option<String>, orbit: Option<String>) -> Option<String> {
    match (preflight, orbit) {
        (Some(preflight), Some(orbit)) => Some(format!("{preflight}；{orbit}")),
        (warning, None) | (None, warning) => warning,
    }
}

const STORAGE_ROOT_NOT_WRITABLE: &str = "STORAGE_ROOT_NOT_WRITABLE";

fn storage_root_not_writable(root: &Path) -> TypedError {
    TypedError {
        code: STORAGE_ROOT_NOT_WRITABLE.to_owned(),
        message_zh: format!(
            "存储根路径不可写：{}（请检查目录权限或更换路径）",
            root.display()
        ),
        retryable: false,
        needs_account: None,
        needs_user_confirmation: false,
    }
}

/// How a probe is removed; a test substitutes a failing removal.
#[derive(Clone, Copy)]
pub(crate) struct ProbeCleanup {
    pub(crate) remove_file: fn(&Path) -> io::Result<()>,
    pub(crate) remove_dir: fn(&Path) -> io::Result<()>,
}

fn remove_file_probe(path: &Path) -> io::Result<()> {
    fs::remove_file(path)
}

fn remove_dir_probe(path: &Path) -> io::Result<()> {
    fs::remove_dir(path)
}

const PROBE_CLEANUP: ProbeCleanup = ProbeCleanup {
    remove_file: remove_file_probe,
    remove_dir: remove_dir_probe,
};
const PROBE_CLEANUP_ATTEMPTS: u32 = 3;
const PROBE_CLEANUP_RETRY_DELAY: Duration = Duration::from_millis(50);

/// A probe that is already gone (Windows delete-on-close) counts as removed.
fn remove_probe(probe: &Path, remove: fn(&Path) -> io::Result<()>) -> bool {
    for attempt in 1..=PROBE_CLEANUP_ATTEMPTS {
        match remove(probe) {
            Ok(()) => return true,
            Err(error) if error.kind() == ErrorKind::NotFound => return true,
            Err(_) if attempt < PROBE_CLEANUP_ATTEMPTS => thread::sleep(PROBE_CLEANUP_RETRY_DELAY),
            Err(_) => {}
        }
    }
    false
}

/// Admission pre-flight for the task's storage root, so a root the user
/// cannot write is refused before a task row exists instead of failing every
/// item later (DL005). An existing directory must accept a new file; a root
/// that does not exist yet must be creatable, so its nearest existing
/// ancestor must accept a new directory (the engine creates the root). Each
/// probe has a unique name and must be removed again: a root where we cannot
/// delete our own probe would also fail the engine's `.part` rename, so a
/// removal that still fails after bounded retries refuses the root too.
pub(crate) fn probe_storage_root(root: &Path) -> Result<(), TypedError> {
    probe_storage_root_with(root, PROBE_CLEANUP)
}

pub(crate) fn probe_storage_root_with(
    root: &Path,
    cleanup: ProbeCleanup,
) -> Result<(), TypedError> {
    let probe_name = format!(".eostage-write-probe-{}", Uuid::new_v4());
    let refused = || storage_root_not_writable(root);
    match fs::metadata(root) {
        Ok(metadata) if metadata.is_dir() => {
            let probe = root.join(&probe_name);
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(windows)]
            {
                // Delete on close as well, so a crash mid-probe leaves nothing.
                use std::os::windows::fs::OpenOptionsExt;
                const DELETE: u32 = 0x0001_0000;
                const GENERIC_WRITE: u32 = 0x4000_0000;
                const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
                options
                    .access_mode(GENERIC_WRITE | DELETE)
                    .custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
            }
            let file = options.open(&probe).map_err(|_| refused())?;
            drop(file);
            if remove_probe(&probe, cleanup.remove_file) {
                Ok(())
            } else {
                Err(refused())
            }
        }
        Ok(_) => Err(refused()),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let mut ancestor = root.parent();
            while let Some(parent) = ancestor {
                let parent = if parent.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    parent
                };
                match fs::metadata(parent) {
                    Ok(metadata) if metadata.is_dir() => {
                        let probe = parent.join(&probe_name);
                        fs::create_dir(&probe).map_err(|_| refused())?;
                        return if remove_probe(&probe, cleanup.remove_dir) {
                            Ok(())
                        } else {
                            Err(refused())
                        };
                    }
                    Err(error)
                        if error.kind() == ErrorKind::NotFound && parent != Path::new(".") =>
                    {
                        ancestor = parent.parent();
                    }
                    _ => return Err(refused()),
                }
            }
            Err(refused())
        }
        Err(_) => Err(refused()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetryFallbackComparison {
    pub task_id: String,
    pub source_batch_id: String,
    pub refreshed_batch_id: String,
    pub missing_product_ids: Vec<String>,
    pub added_product_ids: Vec<String>,
    pub needs_user_confirmation: bool,
}

/// Products of the refreshed batch that the original batch did not return
/// (refreshed batch minus original batch). Reported only, never added.
pub(crate) fn added_products(original: &BTreeSet<&str>, refreshed: &BTreeSet<&str>) -> Vec<String> {
    refreshed
        .difference(original)
        .map(|id| (*id).to_owned())
        .collect()
}

/// A comparison is read-only; changed membership is never widened silently.
/// Only products missing from the refreshed batch require confirmation; an
/// unchanged set is rebuilt through schema-33 snapshot revisions.
pub fn compare_retry_fallback(
    task: &insar_core::FrozenTaskSnapshot,
    refreshed: &FrozenSearchBatch,
) -> Result<RetryFallbackComparison, TypedError> {
    if task.provider_id != refreshed.provider_id
        || task.aoi_geojson != refreshed.aoi_geojson
        || task.query != refreshed.query
    {
        return Err(invalid("重检来源、真实范围或冻结条件与原任务不一致"));
    }
    let selected = task
        .initial_selected_item_ids
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    if selected.is_empty() || selected.len() != task.initial_selected_item_ids.len() {
        return Err(invalid("原任务的产品集合无效"));
    }
    let new_ids = refreshed
        .candidates
        .iter()
        .map(|item| item.item_id.as_str())
        .collect::<BTreeSet<_>>();
    if new_ids.len() != refreshed.candidates.len() {
        return Err(invalid("重检产品编号重复"));
    }
    let missing_product_ids = selected
        .difference(&new_ids)
        .map(|id| (*id).to_owned())
        .collect::<Vec<_>>();
    let original = task
        .candidates
        .iter()
        .map(|item| item.item_id.as_str())
        .collect::<BTreeSet<_>>();
    let added_product_ids = added_products(&original, &new_ids);
    Ok(RetryFallbackComparison {
        task_id: task.task_id.clone(),
        source_batch_id: task.batch_id.clone(),
        refreshed_batch_id: refreshed.batch_id.clone(),
        needs_user_confirmation: !missing_product_ids.is_empty(),
        missing_product_ids,
        added_product_ids,
    })
}

/// C1 task overview (contracts/v3 `TaskOverview`), generated for Rust,
/// TypeScript and Python. The Store's summaries are projected into it by
/// their identical serde form, so a Store field the contract lacks fails the
/// read instead of silently disappearing.
pub use insar_core::TaskOverview;

#[derive(Serialize)]
struct StoreTaskOverview<'a> {
    queue: &'a [StoreTaskSummary],
    history_page: &'a StoreTaskHistoryPage,
}

fn task_failure(summary: insar_store::StoreTaskFailureSummary) -> TaskFailureSummary {
    TaskFailureSummary {
        codes: summary.codes,
        message_zh: summary.message_zh,
        failed_items: summary.failed_items,
        total_items: summary.total_items,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnifiedTaskAction {
    Pause,
    Resume,
    Retry,
    Cancel,
    Archive,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnifiedTaskItemAction {
    Pause,
    Resume,
    Retry,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExistingDownloadCheckItem {
    pub scene_id: String,
    pub file_name: String,
    #[serde(default)]
    pub target_relpath: Option<String>,
    /// The authoritative size the provider froze for this file, when known.
    /// Optional: a precheck without it still verifies real structure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_bytes: Option<u64>,
}

/// Why an existing file failed the precheck (never silently skipped).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExistingDownloadProblemCode {
    /// A ZIP without a consistent end record / central directory.
    TruncatedZip,
    /// A TIFF/BigTIFF with broken headers, IFDs or data ranges.
    InvalidGeotiff,
    /// An HDF5/NetCDF4 without a consistent superblock.
    InvalidHdf5,
    /// A precise-orbit file without a complete XML structure.
    InvalidEof,
    /// The size the provider froze does not match the bytes on disk.
    SizeMismatch,
    /// A zero-byte file.
    ZeroByte,
    /// A `.part` sibling proves the target was never finalized.
    IncompletePart,
    /// No structural check exists for this format; never auto-skipped.
    UnsupportedFormat,
}

/// One verified intact file that can safely be skipped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExistingDownloadFileState {
    pub scene_id: String,
    pub file_name: String,
    pub path: String,
    pub actual_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_bytes: Option<u64>,
}

/// One existing file that failed the precheck and must be re-downloaded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExistingDownloadFileProblem {
    pub scene_id: String,
    pub file_name: String,
    pub path: String,
    pub actual_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_bytes: Option<u64>,
    pub reason_code: ExistingDownloadProblemCode,
}

/// The structured precheck response. `existing_count` / `existing_scenes`
/// reflect ONLY verified intact files, so a corrupted file is never
/// silently skipped; `corrupted_or_incomplete` names what failed and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExistingDownloadPrecheckResult {
    pub existing_count: usize,
    pub existing_scenes: Vec<ExistingDownloadMatch>,
    pub complete_existing: Vec<ExistingDownloadFileState>,
    pub corrupted_or_incomplete: Vec<ExistingDownloadFileProblem>,
}

/// The precheck request. The legacy `scenes` payload stays intact; the
/// optional frozen search batch resolves the authoritative file name and
/// expected size for ALL selected scenes across ALL pages, never relying
/// on unloaded frontend pages.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExistingDownloadPrecheckRequest {
    #[serde(default)]
    pub scenes: Vec<ExistingDownloadCheckItem>,
    #[serde(default)]
    pub target_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_batch_id: Option<String>,
    #[serde(default)]
    pub selected_ids: Vec<String>,
    #[serde(default)]
    pub all_matching: bool,
    #[serde(default)]
    pub group_by_track_subdir: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predicate: Option<BatchSelectionPredicate>,
}

/// One resolved precheck entry: the canonical identity of one scene.
#[derive(Clone, Debug)]
struct PrecheckEntry {
    scene_id: String,
    file_name: String,
    expected_bytes: Option<u64>,
    target_relpath: Option<PathBuf>,
    /// Structured-layout hints frozen with the item (SarDatasetProcessing
    /// dataset / processing level, Landsat product folder).
    dataset: Option<String>,
    processing_level: Option<String>,
    subdir: Option<PathBuf>,
    /// When true (e.g. Sentinel-1 `SLC-BURST` assets whose filenames are bare
    /// indices like `0.tiff` / `0.xml`), only the authoritative product subdir
    /// (`[Txxx_DIR/]<product_id>-BURST/<n>.tiff`) may match — never a flat root
    /// `<root>/0.tiff`.
    strict_subdir: bool,
}

/// The per-scene accumulation of a (possibly multi-asset) precheck scan.
#[derive(Default)]
struct SceneAccumulator {
    /// How many assets the scene resolved to.
    total: usize,
    /// The assets that passed verification.
    complete: Vec<ExistingDownloadFileState>,
    /// The assets that failed verification (or have `.part` residuals).
    problems: Vec<ExistingDownloadFileProblem>,
    /// The scene-level match, taken from the first complete asset.
    match_: Option<ExistingDownloadMatch>,
}

/// How a named search batch resolved: its frozen candidates, or "unknown"
/// (a synthetic id like `geodata-direct-*` that was never persisted).
enum BatchPrecheckResolution {
    Resolved(Vec<PrecheckEntry>),
    UnknownBatch,
}

impl BatchPrecheckResolution {
    fn into_resolved(self) -> Vec<PrecheckEntry> {
        match self {
            Self::Resolved(entries) => entries,
            Self::UnknownBatch => Vec::new(),
        }
    }
}

/// The binary extensions the structural probe understands.
fn has_probe_extension(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    lower.ends_with(".zip")
        || lower.ends_with(".tif")
        || lower.ends_with(".tiff")
        || lower.ends_with(".h5")
        || lower.ends_with(".hdf5")
        || lower.ends_with(".he5")
        || lower.ends_with(".nc")
        || lower.ends_with(".eof")
        || lower.ends_with(".tar")
}

/// One downloadable asset of a frozen batch candidate: its file name and
/// the frozen expected size when the batch carries one.
type SnapshotAsset = (String, Option<u64>);

/// ALL downloadable assets of one batch candidate, mirroring the production
/// download preparation mappers:
/// 1. a frozen `asset_access` name (HLS per-band items, ALOS-2, NISAR, CDSE
///    SAFE, MPC GRD COG) is a single downloadable asset;
/// 2. a payload / metadata `file_name` (ASF Sentinel-1 SLC/GRD `.zip`,
///    SEASAT `.h5`, single-archive deliveries) is authoritative — those items
///    freeze only Preview/Browse/Thumbnail browse images in
///    `metadata["assets"]`, which are never downloaded;
/// 3. otherwise the frozen assets manifest with non-downloadable roles
///    (preview / browse / thumbnail) excluded — Burst GeoTIFF + XML, Landsat
///    bundles, HLS scenes (filtered to the supported bands).
fn snapshot_assets(item: &SnapshotItem) -> Vec<SnapshotAsset> {
    if let Some(access) = item.asset_access.as_ref() {
        if let Some(name) = access
            .file_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return vec![(name.to_owned(), access.expected_size_bytes)];
        }
    }
    // Single-archive delivery: the frozen archive name wins over the
    // browse/preview assets manifest.
    for map in [&item.payload, &item.metadata] {
        if let Some(name) = map
            .get("file_name")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return vec![(name.to_owned(), snapshot_expected_bytes(item))];
        }
    }
    let logical_dataset = item
        .metadata
        .get("logical_dataset")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let is_hls = matches!(logical_dataset, "optical.hls.l30.v2" | "optical.hls.s30.v2");
    let is_burst = item
        .metadata
        .get("dataset")
        .or_else(|| item.metadata.get("product_type"))
        .and_then(serde_json::Value::as_str)
        .is_some_and(|dataset| dataset.eq_ignore_ascii_case("SLC-BURST"));
    let supported_bands: &[&str] = match logical_dataset {
        "optical.hls.l30.v2" => crate::hls_catalogue::HLS_L30_SUPPORTED_BANDS,
        "optical.hls.s30.v2" => crate::hls_catalogue::HLS_S30_SUPPORTED_BANDS,
        _ => &[],
    };
    for assets in [item.metadata.get("assets"), item.payload.get("assets")] {
        if let Some(serde_json::Value::Array(entries)) = assets {
            let mut names = Vec::new();
            for entry in entries {
                let role = entry
                    .get("role")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_ascii_lowercase)
                    .unwrap_or_default();
                // Preview / browse / thumbnail assets are never downloaded.
                if role == "preview" || role == "browse" || role == "thumbnail" {
                    continue;
                }
                let name = match entry
                    .get("file_name")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(name) => name,
                    None => continue,
                };
                if is_hls {
                    // Unsupported bands (SAA/SZA/VAA/VZA) and the thumbnail
                    // are never downloaded for HLS scenes.
                    let key = entry
                        .get("asset_key")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default();
                    let band = key.split(':').next().unwrap_or(key);
                    if !supported_bands.contains(&band) {
                        continue;
                    }
                }
                // Burst advisory sizes are raw radar byte slices, never the
                // delivered GeoTIFF size: never size-check them.
                let size = if is_burst {
                    None
                } else {
                    entry
                        .get("size_bytes")
                        .or_else(|| entry.get("bytes"))
                        .or_else(|| entry.get("file_size"))
                        .and_then(serde_json::Value::as_u64)
                };
                if !names.iter().any(|(known, _)| known == name) {
                    names.push((name.to_owned(), size));
                }
            }
            // A frozen assets manifest (one or several downloadable assets)
            // is authoritative.
            if !names.is_empty() {
                return names;
            }
        }
    }
    // HLS scenes whose frozen manifest resolves no supported band deliver no
    // precheck entry: the scene stays downloadable (the per-file reuse gate
    // at download time still finds every intact band).
    has_probe_extension(&item.display_name)
        .then(|| item.display_name.clone())
        .into_iter()
        .map(|name| (name, snapshot_expected_bytes(item)))
        .collect()
}

/// The frozen expected size of one batch candidate. The asset access size
/// is authoritative; the payload `file_size_remote` is advisory for
/// Sentinel-1 Burst (raw burst bytes, not the delivered GeoTIFF size), so
/// it is never size-checked for burst items.
fn snapshot_expected_bytes(item: &SnapshotItem) -> Option<u64> {
    if let Some(size) = item
        .asset_access
        .as_ref()
        .and_then(|access| access.expected_size_bytes)
    {
        return Some(size);
    }
    let is_burst = item
        .metadata
        .get("dataset")
        .or_else(|| item.metadata.get("product_type"))
        .and_then(serde_json::Value::as_str)
        .is_some_and(|dataset| dataset.eq_ignore_ascii_case("SLC-BURST"));
    if !is_burst {
        for map in [&item.payload, &item.metadata] {
            for key in [
                "file_size_remote",
                "size_bytes",
                "file_size",
                "expected_size_bytes",
            ] {
                if let Some(size) = map.get(key).and_then(serde_json::Value::as_u64) {
                    return Some(size);
                }
            }
        }
    }
    None
}

/// The structured-layout hints frozen with one batch candidate.
fn snapshot_layout_hints(
    item: &SnapshotItem,
    group_by_track_subdir: bool,
) -> (Option<String>, Option<String>, Option<PathBuf>) {
    let dataset = item
        .metadata
        .get("dataset")
        .or_else(|| item.metadata.get("product_type"))
        .and_then(serde_json::Value::as_str)
        .map(|name| name.to_owned());
    let processing_level = item
        .metadata
        .get("processing_level")
        .or_else(|| item.payload.get("processing_level"))
        .and_then(serde_json::Value::as_str)
        .map(|name| name.to_owned());
    let burst_product_id = item
        .metadata
        .get("product_id")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            let trimmed = item.item_id.trim();
            let prefix = "ASF::SLC-BURST::";
            if trimmed.len() >= prefix.len() && trimmed[..prefix.len()].eq_ignore_ascii_case(prefix)
            {
                Some(&trimmed[prefix.len()..])
            } else {
                Some(trimmed)
            }
        });
    let burst_dir = burst_product_id
        .filter(|value| {
            value.len() <= 128
                && value.ends_with("-BURST")
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        })
        .map(|dir| {
            if group_by_track_subdir {
                let track_sub = insar_core::extract_s1_track_subdir_from_metadata(&item.metadata);
                format!("{track_sub}/{dir}")
            } else {
                dir.to_owned()
            }
        });
    let hls_folder = {
        let logical_dataset = item
            .metadata
            .get("logical_dataset")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        matches!(logical_dataset, "optical.hls.l30.v2" | "optical.hls.s30.v2")
            .then(|| item.display_name.trim())
            .filter(|name| !name.is_empty())
    };
    let subdir = item
        .metadata
        .get("product_folder_name")
        .or(item.payload.get("product_folder_name"))
        .and_then(serde_json::Value::as_str)
        .or(item
            .metadata
            .get("delivery_product_directory")
            .and_then(serde_json::Value::as_str))
        .or(burst_dir.as_deref())
        .or(hls_folder)
        .filter(|folder| !folder.trim().is_empty())
        .map(validated_relpath)
        .transpose()
        .ok()
        .flatten();
    (dataset, processing_level, subdir)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExistingDownloadMatch {
    pub scene_id: String,
    pub path: String,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_title: Option<String>,
}

/// The frozen legacy terminal archiver's set: completed/finished, failed,
/// cancelled, interrupted and timeout (finished and timeout have no Store
/// lifecycle state; a timed-out item fails its task). A failed or interrupted
/// NISAR subset keeps its resumable checkpoint in the queue; a cancelled one is
/// archived, exactly as in `isNisarSubsetAwaitingRetry`.
fn auto_archive_candidate(status: &TaskLifecycleStatus, task_type: Option<&str>) -> bool {
    match status {
        TaskLifecycleStatus::Completed | TaskLifecycleStatus::Cancelled => true,
        TaskLifecycleStatus::Failed | TaskLifecycleStatus::Interrupted => {
            task_type != Some("nisar_subset")
        }
        TaskLifecycleStatus::Queued
        | TaskLifecycleStatus::Running
        | TaskLifecycleStatus::Paused => false,
    }
}

fn archive_failed_candidates(
    failures: impl IntoIterator<Item = (String, u64)>,
    mut archive: impl FnMut(&StoreArchiveTaskRequest) -> Result<(), insar_store::StoreError>,
) -> Result<(), insar_store::StoreError> {
    for (task_id, revision) in failures {
        let request = StoreArchiveTaskRequest {
            task_id,
            expected_revision: revision,
            archived_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        };
        match archive(&request) {
            Ok(_)
            | Err(insar_store::StoreError::RevisionConflict)
            | Err(insar_store::StoreError::GacosSubmissionInFlight)
            | Err(insar_store::StoreError::AlreadyExists) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn is_single_normal_filename(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

fn validated_relpath(raw: &str) -> Result<PathBuf, ApplicationServiceError> {
    let mut rel = PathBuf::new();
    for component in Path::new(raw).components() {
        match component {
            Component::Normal(part) => rel.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ApplicationServiceError::InvalidRequest {
                    reason: format!("invalid check target_relpath: {raw}"),
                });
            }
        }
    }
    Ok(rel)
}

/// The format-specific reason code for a file whose structural probe failed
/// (or could not verify within budget — never silently skipped).
fn structural_problem_code(file_name: &str) -> ExistingDownloadProblemCode {
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".zip") {
        ExistingDownloadProblemCode::TruncatedZip
    } else if lower.ends_with(".tif") || lower.ends_with(".tiff") {
        ExistingDownloadProblemCode::InvalidGeotiff
    } else if lower.ends_with(".h5")
        || lower.ends_with(".hdf5")
        || lower.ends_with(".he5")
        || lower.ends_with(".nc")
    {
        ExistingDownloadProblemCode::InvalidHdf5
    } else if lower.ends_with(".eof") {
        ExistingDownloadProblemCode::InvalidEof
    } else {
        ExistingDownloadProblemCode::UnsupportedFormat
    }
}

/// Major-1: mark every selected item of a freshly created task as
/// `ReacquireRequested`, so the local-reuse gate re-downloads intact
/// files instead of silently skipping them ("全部重新下载").
fn seed_reacquire_requested(
    store: &mut insar_store::TaskStore,
    task_id: &str,
    item_ids: &[String],
) -> Result<(), ApplicationServiceError> {
    if item_ids.is_empty() {
        return Ok(());
    }
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    for item_id in item_ids {
        store
            .record_task_item_local_reuse(&StoreTaskItemLocalReuse {
                task_id: task_id.to_owned(),
                item_id: item_id.clone(),
                disposition: StoreLocalReuseDisposition::ReacquireRequested,
                size_bytes: None,
                decided_at: now.clone(),
            })
            .map_err(ApplicationServiceError::from)?;
    }
    Ok(())
}

/// The real structural verdict of one existing file: `None` when it is
/// intact and can safely be skipped, `Some(reason)` when it must be
/// re-downloaded. The file name that drives the format check is the
/// matched file's own name (a bare scene id may have matched a
/// canonical `<scene_id>.zip`). Reads only the structures that prove
/// completeness (local-reuse probe, the single source of truth) plus the
/// frozen expected size when the caller knows one.
fn classify_existing_file(
    candidate: &Path,
    expected_bytes: Option<u64>,
) -> std::io::Result<Option<ExistingDownloadProblemCode>> {
    let metadata = fs::symlink_metadata(candidate)?;
    if !metadata.is_file() {
        return Ok(Some(ExistingDownloadProblemCode::UnsupportedFormat));
    }
    let actual_bytes = metadata.len();
    if actual_bytes == 0 {
        return Ok(Some(ExistingDownloadProblemCode::ZeroByte));
    }
    let file_name = candidate
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let file = fs::File::open(candidate)?;
    match insar_download::probe_existing_file(&file, actual_bytes, file_name)? {
        insar_download::StructuralIntegrity::Intact => {
            if let Some(expected) = expected_bytes {
                if actual_bytes != expected {
                    return Ok(Some(ExistingDownloadProblemCode::SizeMismatch));
                }
            }
            Ok(None)
        }
        // Corrupt, truncated, or unverifiable within budget: the exact
        // format code names what failed; a file we could not verify is
        // never complete.
        insar_download::StructuralIntegrity::CorruptOrTruncated
        | insar_download::StructuralIntegrity::OverBudget => {
            Ok(Some(structural_problem_code(file_name)))
        }
        insar_download::StructuralIntegrity::UnsupportedFormat => {
            Ok(Some(ExistingDownloadProblemCode::UnsupportedFormat))
        }
    }
}

#[derive(Clone)]
pub(crate) enum ResumeProbeMode<'a> {
    Direct(&'a dyn FreeSpaceProbe),
    Bounded {
        probe: std::sync::Arc<dyn FreeSpaceProbe>,
        timeout: std::time::Duration,
    },
}

struct ReadTaskOverviewSnapshot {
    queue: Vec<StoreTaskSummary>,
    history_page: StoreTaskHistoryPage,
    failures: HashMap<String, insar_store::StoreTaskFailureSummary>,
    pause_reasons: HashMap<String, TaskPauseReason>,
}

fn complete_task_overview_in_current_tx(
    tx_reader: &insar_store::TaskStore,
    queue: Vec<StoreTaskSummary>,
) -> Result<ReadTaskOverviewSnapshot, insar_store::StoreError> {
    let history_page = tx_reader.load_task_history_page(&StoreTaskHistoryPageRequest {
        page_size: insar_store::DEFAULT_TASK_HISTORY_PAGE_SIZE,
        after_archived_at_epoch_ms: None,
        after_task_id: None,
    })?;
    let (task_ids, nisar_subset_ids) = queue
        .iter()
        .chain(history_page.items.iter().map(|item| &item.task))
        .fold((Vec::new(), Vec::new()), |(mut all, mut nisar), task| {
            all.push(task.task_id.clone());
            if task.task_type.as_deref() == Some("nisar_subset") {
                nisar.push(task.task_id.clone());
            }
            (all, nisar)
        });
    let failures = tx_reader.load_task_failure_summaries(&task_ids, &nisar_subset_ids)?;
    let queue_ids = queue
        .iter()
        .map(|task| task.task_id.clone())
        .collect::<Vec<_>>();
    let pause_reasons = tx_reader.load_task_pause_reasons(&queue_ids)?;
    Ok(ReadTaskOverviewSnapshot {
        queue,
        history_page,
        failures,
        pause_reasons,
    })
}

impl ApplicationService {
    /// Only the new task overview performs automatic archival, over the legacy
    /// terminal archiver's set. The legacy core_restore(false) and history-page
    /// reads retain their original semantics.
    pub fn task_overview(&self) -> Result<TaskOverview, ApplicationServiceError> {
        // Status polling is the automatic safe-boundary retry for a saved
        // network-policy change. The apply path is a no-op unless a change is
        // pending and never switches an active transfer's route.
        self.apply_pending_network_policy();
        let read_store = self.read_store_handle()?;
        let ReadTaskOverviewSnapshot {
            mut queue,
            history_page,
            mut failures,
            mut pause_reasons,
        } = {
            let reader = read_store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            let initial_attempt = reader.with_read_transaction(|tx_reader| {
                let initial_tasks = tx_reader.core_restore(false)?.tasks;
                let archive_candidates = initial_tasks
                    .iter()
                    .filter(|task| auto_archive_candidate(&task.status, task.task_type.as_deref()))
                    .map(|task| (task.task_id.clone(), task.revision))
                    .collect::<Vec<_>>();
                if archive_candidates.is_empty() {
                    complete_task_overview_in_current_tx(tx_reader, initial_tasks).map(Ok)
                } else {
                    Ok(Err(archive_candidates))
                }
            })?;
            match initial_attempt {
                Ok(snapshot) => snapshot,
                Err(archive_candidates) => {
                    drop(reader);
                    let writer_handle = self.store_handle()?;
                    {
                        let mut writer = writer_handle
                            .lock()
                            .map_err(|_| ApplicationServiceError::StatePoisoned)?;
                        archive_failed_candidates(archive_candidates, |request| {
                            writer.archive_task(request).map(|_| ())
                        })?;
                    }
                    let reader = read_store
                        .lock()
                        .map_err(|_| ApplicationServiceError::StatePoisoned)?;
                    reader.with_read_transaction(|tx_reader| {
                        let queue = tx_reader.core_restore(false)?.tasks;
                        complete_task_overview_in_current_tx(tx_reader, queue)
                    })?
                }
            }
        };
        self.overlay_live_dem_post_processing_tasks(&mut queue);
        let mut projected = serde_json::to_value(StoreTaskOverview {
            queue: &queue,
            history_page: &history_page,
        })
        .and_then(serde_json::from_value::<TaskOverview>)
        .map_err(|error| ApplicationServiceError::InvalidRequest {
            reason: format!("task overview does not match the contract: {error}"),
        })?;
        for task in &mut projected.queue {
            task.failure = failures.remove(&task.task_id).map(task_failure);
            task.pause_reason = pause_reasons.remove(&task.task_id);
        }
        for item in &mut projected.history_page.items {
            item.failure = failures.remove(&item.task_id).map(task_failure);
        }
        projected
            .validate()
            .map_err(|reason| ApplicationServiceError::InvalidRequest { reason })?;
        Ok(projected)
    }

    pub fn task_action(
        &self,
        task_id: String,
        revision: u64,
        action: UnifiedTaskAction,
    ) -> Result<TaskRef, TypedError> {
        let probe = default_free_space_probe();
        self.task_action_with_bounded_free_space_probe(
            task_id,
            revision,
            action,
            probe,
            DEFAULT_FREE_SPACE_PROBE_TIMEOUT,
        )
    }

    /// Production `task_action` path: runs the resume free-space check via a
    /// single-flight bounded probe so a wedged SMB/network drive fails open
    /// instead of hanging the `Resume` IPC call indefinitely.
    pub fn task_action_with_bounded_free_space_probe(
        &self,
        task_id: String,
        revision: u64,
        action: UnifiedTaskAction,
        probe: std::sync::Arc<dyn FreeSpaceProbe>,
        timeout: std::time::Duration,
    ) -> Result<TaskRef, TypedError> {
        self.task_action_inner(
            task_id,
            revision,
            action,
            ResumeProbeMode::Bounded { probe, timeout },
        )
    }

    /// `task_action` with a substituted free-space probe (tests). A resume
    /// measures once, with this probe, inside `update_download_task`.
    pub fn task_action_with_free_space_probe(
        &self,
        task_id: String,
        revision: u64,
        action: UnifiedTaskAction,
        probe: &dyn FreeSpaceProbe,
    ) -> Result<TaskRef, TypedError> {
        self.task_action_inner(task_id, revision, action, ResumeProbeMode::Direct(probe))
    }

    fn task_action_inner(
        &self,
        task_id: String,
        revision: u64,
        action: UnifiedTaskAction,
        probe: ResumeProbeMode<'_>,
    ) -> Result<TaskRef, TypedError> {
        let task = match action {
            UnifiedTaskAction::Archive => {
                let current = self.read_store_handle().map_err(task_error)?;
                let status = current
                    .lock()
                    .map_err(|_| invalid("暂时无法读取任务记录，请稍后重试"))?
                    .load_task_record(&task_id)
                    .map_err(|error| task_error(error.into()))?
                    .ok_or_else(|| invalid("任务不存在"))?
                    .runtime
                    .status;
                let task = self
                    .archive_download_task(&StoreArchiveTaskRequest {
                        task_id: task_id.clone(),
                        expected_revision: revision,
                        archived_at: chrono::Utc::now()
                            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                    })
                    .map_err(task_error)?;
                TaskRef {
                    task_id: task.task_id,
                    revision: task.revision,
                    status,
                    created: false,
                    warning: None,
                }
            }
            other => {
                if other == UnifiedTaskAction::Retry {
                    self.refuse_retry_without_files(&task_id, revision)?;
                }
                let kind = match other {
                    UnifiedTaskAction::Pause => TaskStateCommandKind::PauseTask,
                    UnifiedTaskAction::Resume => TaskStateCommandKind::ResumeTask,
                    UnifiedTaskAction::Retry => TaskStateCommandKind::RetryTask,
                    UnifiedTaskAction::Cancel => TaskStateCommandKind::CancelTask,
                    UnifiedTaskAction::Archive => unreachable!(),
                };
                let mut current_rev = revision;
                let mut last_err = None;
                let mut completed_state = None;
                for attempt in 0..6 {
                    let request = StoreUpdateTaskRequest {
                        task_id: task_id.clone(),
                        expected_revision: current_rev,
                        command: StoreTaskCommand {
                            kind: kind.clone(),
                            item_ids: vec![],
                        },
                        event_id: format!("unified-action-{}", Uuid::new_v4()),
                        occurred_at: chrono::Utc::now()
                            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                    };
                    match self.apply_download_task_update_with_resume_probe(&request, probe.clone())
                    {
                        Ok(state) => {
                            completed_state = Some(state);
                            break;
                        }
                        Err(err)
                            if attempt < 5
                                && other != UnifiedTaskAction::Retry
                                && err.code() == "V3_STORE_REVISION_CONFLICT" =>
                        {
                            let read_store = self.read_store_handle().map_err(task_error)?;
                            let record = read_store
                                .lock()
                                .map_err(|_| invalid("暂时无法读取任务记录，请稍后重试"))?
                                .load_compact_task(&task_id)
                                .map_err(|error| task_error(error.into()))?;
                            let Some(record) = record else {
                                last_err = Some(err);
                                break;
                            };
                            let status = record.runtime.status;
                            if other == UnifiedTaskAction::Pause
                                && status == TaskLifecycleStatus::Paused
                            {
                                let network_paused = read_store
                                    .lock()
                                    .map_err(|_| invalid("暂时无法读取任务记录，请稍后重试"))?
                                    .load_network_paused_tasks()
                                    .map_err(|error| task_error(error.into()))?
                                    .remove(&task_id)
                                    .is_some();
                                if network_paused {
                                    let store_handle = self.store_handle().map_err(task_error)?;
                                    let mut store = store_handle
                                        .lock()
                                        .map_err(|_| invalid("暂时无法读取任务记录，请稍后重试"))?;
                                    store
                                        .update_task(&StoreUpdateTaskRequest {
                                            task_id: task_id.clone(),
                                            expected_revision: record.runtime.revision,
                                            command: StoreTaskCommand {
                                                kind: TaskStateCommandKind::PauseTask,
                                                item_ids: vec![],
                                            },
                                            event_id: format!("manual-pause-{}", Uuid::new_v4()),
                                            occurred_at: chrono::Utc::now().to_rfc3339_opts(
                                                chrono::SecondsFormat::Millis,
                                                true,
                                            ),
                                        })
                                        .map_err(|error| task_error(error.into()))?;
                                    self.notify_external_download_control(
                                        &task_id,
                                        crate::ExternalDownloadControlSignal::Pause,
                                    );
                                    return Ok(TaskRef {
                                        task_id,
                                        revision: record.runtime.revision + 1,
                                        status,
                                        created: false,
                                        warning: None,
                                    });
                                }
                            }
                            let already_target = matches!(
                                (&other, &status),
                                (UnifiedTaskAction::Pause, TaskLifecycleStatus::Paused)
                                    | (UnifiedTaskAction::Resume, TaskLifecycleStatus::Running)
                                    | (UnifiedTaskAction::Cancel, TaskLifecycleStatus::Cancelled)
                            );
                            if already_target {
                                return Ok(TaskRef {
                                    task_id,
                                    revision: record.runtime.revision,
                                    status,
                                    created: false,
                                    warning: None,
                                });
                            }
                            let eligible = matches!(
                                (&other, &status),
                                (
                                    UnifiedTaskAction::Pause,
                                    TaskLifecycleStatus::Running | TaskLifecycleStatus::Queued
                                ) | (UnifiedTaskAction::Resume, TaskLifecycleStatus::Paused)
                                    | (
                                        UnifiedTaskAction::Cancel,
                                        TaskLifecycleStatus::Running
                                            | TaskLifecycleStatus::Queued
                                            | TaskLifecycleStatus::Paused
                                    )
                            );
                            if !eligible {
                                last_err = Some(err);
                                break;
                            }
                            current_rev = record.runtime.revision;
                        }
                        Err(err) => {
                            last_err = Some(err);
                            break;
                        }
                    }
                }
                let (revision, status) = match completed_state {
                    Some(Some(state)) => state,
                    Some(None) => return Err(invalid("任务状态暂不可用")),
                    None => return Err(task_error(last_err.expect("attempt failed"))),
                };
                TaskRef {
                    task_id,
                    revision,
                    status,
                    created: false,
                    warning: None,
                }
            }
        };
        Ok(task)
    }

    pub fn task_item_action(
        &self,
        task_id: String,
        revision: Option<u64>,
        item_id: String,
        action: UnifiedTaskItemAction,
    ) -> Result<TaskRef, TypedError> {
        let probe = default_free_space_probe();
        self.task_item_action_with_bounded_free_space_probe(
            task_id,
            revision,
            item_id,
            action,
            probe,
            DEFAULT_FREE_SPACE_PROBE_TIMEOUT,
        )
    }

    pub fn task_item_action_with_bounded_free_space_probe(
        &self,
        task_id: String,
        revision: Option<u64>,
        item_id: String,
        action: UnifiedTaskItemAction,
        probe: std::sync::Arc<dyn FreeSpaceProbe>,
        timeout: std::time::Duration,
    ) -> Result<TaskRef, TypedError> {
        self.task_item_action_inner(
            task_id,
            revision,
            item_id,
            action,
            ResumeProbeMode::Bounded { probe, timeout },
        )
    }

    pub fn task_item_action_with_free_space_probe(
        &self,
        task_id: String,
        revision: Option<u64>,
        item_id: String,
        action: UnifiedTaskItemAction,
        probe: &dyn FreeSpaceProbe,
    ) -> Result<TaskRef, TypedError> {
        self.task_item_action_inner(
            task_id,
            revision,
            item_id,
            action,
            ResumeProbeMode::Direct(probe),
        )
    }

    fn task_item_action_inner(
        &self,
        task_id: String,
        revision: Option<u64>,
        item_id: String,
        action: UnifiedTaskItemAction,
        probe: ResumeProbeMode<'_>,
    ) -> Result<TaskRef, TypedError> {
        if task_id.trim().is_empty() || item_id.trim().is_empty() {
            return Err(invalid("任务或场景标识无效"));
        }
        let mut current_rev_override = revision;

        for attempt in 0..6 {
            let store = self.read_store_handle().map_err(task_error)?;
            let (record, is_archived) = {
                let store = store
                    .lock()
                    .map_err(|_| invalid("暂时无法读取任务记录，请稍后重试"))?;
                let record = store
                    .load_compact_task(&task_id)
                    .map_err(|error| task_error(error.into()))?
                    .ok_or_else(|| TypedError {
                        code: "V3_STORE_NOT_FOUND".to_owned(),
                        message_zh: "任务不存在或已被删除".to_owned(),
                        retryable: false,
                        needs_account: None,
                        needs_user_confirmation: false,
                    })?;
                let is_archived = store
                    .is_task_archived(&task_id)
                    .map_err(|error| task_error(error.into()))?;
                (record, is_archived)
            };

            let runtime = &record.runtime;
            if !runtime.selected_item_ids.iter().any(|id| id == &item_id) {
                return Err(invalid("该文件不属于当前下载任务"));
            }

            let in_active = runtime.active_item_ids.iter().any(|id| id == &item_id);
            let in_queued = runtime.queued_item_ids.iter().any(|id| id == &item_id);
            let in_paused = runtime.paused_item_ids.iter().any(|id| id == &item_id);
            let in_failed = runtime.failed_item_ids.iter().any(|id| id == &item_id);
            let in_cancelled = runtime.cancelled_item_ids.iter().any(|id| id == &item_id);
            let in_completed = runtime.completed_item_ids.iter().any(|id| id == &item_id);
            let in_skipped = runtime.skipped_item_ids.iter().any(|id| id == &item_id);

            let current_ref = TaskRef {
                task_id: task_id.clone(),
                revision: runtime.revision,
                status: runtime.status.clone(),
                created: false,
                warning: None,
            };

            match action {
                UnifiedTaskItemAction::Pause => {
                    if in_paused || (runtime.task_paused && (in_active || in_queued)) {
                        return Ok(current_ref);
                    }
                    if is_archived || (!in_active && !in_queued) {
                        return Err(invalid("只有等待中或下载中的文件可以暂停"));
                    }
                }
                UnifiedTaskItemAction::Resume => {
                    if !runtime.task_paused && (in_active || in_queued) {
                        return Ok(current_ref);
                    }
                    if is_archived
                        || !(in_paused || (runtime.task_paused && (in_active || in_queued)))
                    {
                        return Err(TypedError {
                            code: "TASK_RESUME_UNAVAILABLE".to_owned(),
                            message_zh: "只有已暂停的文件可以单独继续".to_owned(),
                            retryable: false,
                            needs_account: None,
                            needs_user_confirmation: false,
                        });
                    }
                    if runtime.task_paused {
                        self.refuse_resume_on_low_disk_mode(&task_id, probe.clone())
                            .map_err(task_error)?;
                    }
                    self.ensure_task_session_for_admission(&task_id)
                        .map_err(task_error)?;
                }
                UnifiedTaskItemAction::Retry => {
                    if in_active || in_queued {
                        return Ok(current_ref);
                    }
                    if in_completed || in_skipped || in_paused || !(in_failed || in_cancelled) {
                        return Err(TypedError {
                            code: "TASK_RETRY_UNAVAILABLE".to_owned(),
                            message_zh: "仅失败或已取消的文件可以单独重试".to_owned(),
                            retryable: false,
                            needs_account: None,
                            needs_user_confirmation: false,
                        });
                    }
                    self.refuse_resume_on_low_disk_mode(&task_id, probe.clone())
                        .map_err(task_error)?;
                    self.ensure_task_session_for_admission(&task_id)
                        .map_err(task_error)?;
                }
                UnifiedTaskItemAction::Cancel => {
                    if in_cancelled {
                        return Ok(current_ref);
                    }
                    if is_archived || !(in_active || in_queued || in_paused) {
                        return Err(invalid("只有未完成的文件可以取消"));
                    }
                }
            }

            let expected_revision = current_rev_override.unwrap_or(runtime.revision);
            let kind = match action {
                UnifiedTaskItemAction::Pause => TaskStateCommandKind::PauseItems,
                UnifiedTaskItemAction::Resume => TaskStateCommandKind::ResumeItems,
                UnifiedTaskItemAction::Retry => TaskStateCommandKind::RetryItems,
                UnifiedTaskItemAction::Cancel => TaskStateCommandKind::CancelItems,
            };
            let request = StoreUpdateTaskRequest {
                task_id: task_id.clone(),
                expected_revision,
                command: StoreTaskCommand {
                    kind: kind.clone(),
                    item_ids: vec![item_id.clone()],
                },
                event_id: format!("unified-item-{}", Uuid::new_v4()),
                occurred_at: chrono::Utc::now()
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            };

            let outcome = if action == UnifiedTaskItemAction::Resume && runtime.task_paused {
                let res = self.mutate_business_store_with_wake(|store| {
                    let updated = store.resume_paused_task_items(&request)?;
                    Ok(Some((updated.runtime.revision, updated.runtime.status)))
                });
                if res.is_ok() {
                    self.notify_external_download_control(
                        &task_id,
                        crate::ExternalDownloadControlSignal::Resume,
                    );
                    self.maybe_rearm_external_download(&task_id);
                }
                res
            } else if action == UnifiedTaskItemAction::Retry && is_archived {
                let res = self.mutate_business_store_with_wake(|store| {
                    let updated = store.retry_archived_task_items(&request)?;
                    Ok(Some((updated.runtime.revision, updated.runtime.status)))
                });
                if res.is_ok() {
                    self.maybe_rearm_nisar_rslc_concat(&task_id);
                    self.maybe_rearm_external_download(&task_id);
                }
                res
            } else {
                self.apply_download_task_update_with_resume_probe(&request, probe.clone())
            };

            match outcome {
                Ok(Some((updated_revision, updated_status))) => {
                    return Ok(TaskRef {
                        task_id,
                        revision: updated_revision,
                        status: updated_status,
                        created: false,
                        warning: None,
                    });
                }
                Ok(None) => {
                    let store = self.read_store_handle().map_err(task_error)?;
                    let updated = store
                        .lock()
                        .map_err(|_| invalid("暂时无法读取任务记录，请稍后重试"))?
                        .load_compact_task(&task_id)
                        .map_err(|error| task_error(error.into()))?
                        .ok_or_else(|| invalid("任务状态暂不可用"))?;
                    return Ok(TaskRef {
                        task_id,
                        revision: updated.runtime.revision,
                        status: updated.runtime.status,
                        created: false,
                        warning: None,
                    });
                }
                Err(err) if attempt < 5 && err.code() == "V3_STORE_REVISION_CONFLICT" => {
                    current_rev_override = None;
                    continue;
                }
                Err(err) => return Err(task_error(err)),
            }
        }

        Err(task_error(insar_store::StoreError::RevisionConflict.into()))
    }

    pub fn task_delete_history(&self, task_id: String) -> Result<(), TypedError> {
        if task_id.trim().is_empty() {
            return Err(invalid("任务编号无效"));
        }
        self.startup().map_err(task_error)?;
        let store = self.store_handle().map_err(task_error)?;
        let (record, is_archived, is_tombstoned) = {
            let store = store
                .lock()
                .map_err(|_| invalid("暂时无法读取任务记录，请稍后重试"))?;
            let is_tombstoned = store
                .is_task_tombstoned(&task_id)
                .map_err(|error| task_error(error.into()))?;
            let record = store
                .load_task_record(&task_id)
                .map_err(|error| task_error(error.into()))?;
            let is_archived = store
                .is_task_archived(&task_id)
                .map_err(|error| task_error(error.into()))?;
            (record, is_archived, is_tombstoned)
        };
        if is_tombstoned {
            return Ok(());
        }
        let record = record.ok_or_else(|| TypedError {
            code: "V3_STORE_NOT_FOUND".to_owned(),
            message_zh: "任务记录不存在或已删除".to_owned(),
            retryable: false,
            needs_account: None,
            needs_user_confirmation: false,
        })?;
        if matches!(
            record.runtime.status,
            TaskLifecycleStatus::Queued
                | TaskLifecycleStatus::Running
                | TaskLifecycleStatus::Paused
        ) {
            if record.snapshot.provider_id == "gacos.webform"
                && record.runtime.status == TaskLifecycleStatus::Paused
            {
                {
                    let store = store
                        .lock()
                        .map_err(|_| invalid("暂时无法读取任务记录，请稍后重试"))?;
                    store
                        .ensure_no_active_gacos_submission(&task_id)
                        .map_err(|error| task_error(error.into()))?;
                }
                let cancel_now =
                    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                let _ = self
                    .update_download_task(&StoreUpdateTaskRequest {
                        task_id: task_id.clone(),
                        expected_revision: record.runtime.revision,
                        command: StoreTaskCommand {
                            kind: TaskStateCommandKind::CancelTask,
                            item_ids: Vec::new(),
                        },
                        event_id: format!(
                            "delete-gacos-history-cancel-{}-{}",
                            task_id, record.runtime.revision
                        ),
                        occurred_at: cancel_now,
                    })
                    .map_err(task_error)?;
            } else {
                return Err(TypedError {
                    code: "TASK_DELETE_HISTORY_ACTIVE".to_owned(),
                    message_zh: "进行中或暂停的任务不能删除历史记录，请先取消任务".to_owned(),
                    retryable: false,
                    needs_account: None,
                    needs_user_confirmation: false,
                });
            }
        }
        let latest_record = {
            let store = store
                .lock()
                .map_err(|_| invalid("暂时无法读取任务记录，请稍后重试"))?;
            store
                .load_task_record(&task_id)
                .map_err(|error| task_error(error.into()))?
                .ok_or_else(|| TypedError {
                    code: "V3_STORE_NOT_FOUND".to_owned(),
                    message_zh: "任务记录不存在或已删除".to_owned(),
                    retryable: false,
                    needs_account: None,
                    needs_user_confirmation: false,
                })?
        };
        if !is_archived {
            self.archive_download_task(&StoreArchiveTaskRequest {
                task_id: task_id.clone(),
                expected_revision: latest_record.runtime.revision,
                archived_at: chrono::Utc::now()
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            })
            .map_err(task_error)?;
        }
        match self.delete_download_history(&StoreDeleteHistoryRequest {
            task_id,
            deleted_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        }) {
            Ok(_) => Ok(()),
            Err(ApplicationServiceError::Store(insar_store::StoreError::AlreadyExists)) => Ok(()),
            Err(error) => Err(task_error(error)),
        }
    }

    pub fn set_task_pinned(
        &self,
        task_id: String,
        pinned: bool,
    ) -> Result<Vec<String>, TypedError> {
        if task_id.trim().is_empty() {
            return Err(invalid("任务编号无效"));
        }
        self.startup().map_err(task_error)?;
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let store = self.store_handle().map_err(task_error)?;
        let mut store = store
            .lock()
            .map_err(|_| invalid("暂时无法读取任务记录，请稍后重试"))?;
        store
            .set_task_pinned(&task_id, pinned, &now)
            .map_err(|error| task_error(error.into()))
    }

    pub fn list_pinned_tasks(&self) -> Result<Vec<String>, ApplicationServiceError> {
        let store = self.read_store_handle()?;
        let store = store
            .lock()
            .map_err(|_| ApplicationServiceError::StatePoisoned)?;
        store
            .list_pinned_task_ids()
            .map_err(ApplicationServiceError::from)
    }

    /// Legacy seam (kept for in-process callers): the verified intact files
    /// only, in request order. Corrupted files are never returned here; they
    /// are reported by `check_existing_downloaded_scenes_precheck`.
    pub fn check_existing_downloaded_scenes(
        &self,
        items: Vec<ExistingDownloadCheckItem>,
        target_dir: Option<String>,
    ) -> Result<Vec<ExistingDownloadMatch>, ApplicationServiceError> {
        let result =
            self.check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
                scenes: items,
                target_dir,
                search_batch_id: None,
                selected_ids: Vec::new(),
                all_matching: false,
                group_by_track_subdir: false,
                predicate: None,
            })?;
        Ok(result.existing_scenes)
    }

    /// The download precheck (Owner real-world bug, Item 51): existence is
    /// never decided from `meta.len() > 0` — every existing file passes the
    /// real structural probe (ZIP end record + central directory, TIFF/BigTIFF
    /// IFDs and data ranges, HDF5 superblock, precise-orbit XML), and a file
    /// whose frozen search batch carries an expected size is also size-checked.
    /// When `search_batch_id` is named, the authoritative file name and
    /// expected size of every selected scene are resolved from the frozen
    /// batch snapshot itself, across ALL pages, so unloaded frontend pages
    /// can never miss a landed `.zip`.
    ///
    /// The check is 100% read-only: it never creates directories, temp
    /// files, or DB writes, and never mutates a file (redline: zero side
    /// effects before/while classifying).
    pub fn check_existing_downloaded_scenes_precheck(
        &self,
        request: ExistingDownloadPrecheckRequest,
    ) -> Result<ExistingDownloadPrecheckResult, ApplicationServiceError> {
        let entries = self.resolve_precheck_entries(&request)?;
        if entries.is_empty() {
            return Ok(ExistingDownloadPrecheckResult {
                existing_count: 0,
                existing_scenes: Vec::new(),
                complete_existing: Vec::new(),
                corrupted_or_incomplete: Vec::new(),
            });
        }
        self.startup()?;

        // An explicit target_dir is the only scan root: never fall back to
        // the configured default output root or to historical completed
        // destinations from other folders (Blocker-2).
        let explicit_target = request
            .target_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some();
        let completed_records: Vec<CompletedDownloadDestination> = if explicit_target {
            Vec::new()
        } else {
            let store = self.store_handle()?;
            let store = store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            store.load_completed_download_destinations()?
        };

        let mut search_roots: Vec<PathBuf> = Vec::new();
        if let Some(dir) = request
            .target_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            search_roots.push(PathBuf::from(dir));
        }
        if !explicit_target {
            if let Ok(settings) = self.get_sar_download_policy_settings() {
                let configured = settings.default_output_root.trim();
                if !configured.is_empty() {
                    let path = PathBuf::from(configured);
                    if !search_roots.iter().any(|existing| existing == &path) {
                        search_roots.push(path);
                    }
                }
            }
        }

        let canonical_roots: Vec<(PathBuf, PathBuf)> = search_roots
            .into_iter()
            .filter_map(|root| {
                fs::canonicalize(&root)
                    .ok()
                    .filter(|canon| canon.is_dir())
                    .map(|canon| (root, canon))
            })
            .collect();

        // Map canonical Store paths to their task title for attribution when
        // an existing file inside target_dir was created by an earlier task.
        let mut store_title_by_canon_path: BTreeMap<PathBuf, String> = BTreeMap::new();
        for rec in &completed_records {
            if let Some(title) = rec.task_title.as_ref() {
                if let Ok(canon) = fs::canonicalize(&rec.destination) {
                    store_title_by_canon_path
                        .entry(canon)
                        .or_insert_with(|| title.clone());
                }
            }
        }

        // A multi-asset scene (HLS bands, Burst files) is complete only
        // when EVERY asset passed; accumulate per scene first, then emit.
        let mut scenes: Vec<ExistingDownloadMatch> = Vec::new();
        let mut complete: Vec<ExistingDownloadFileState> = Vec::new();
        let mut problems: Vec<ExistingDownloadFileProblem> = Vec::new();
        let mut scene_order: Vec<String> = Vec::new();
        let mut by_scene: HashMap<String, SceneAccumulator> = HashMap::new();
        for entry in entries {
            let scene_id = entry.scene_id.clone();
            let file_name = entry.file_name.clone();
            let accumulator = by_scene.entry(scene_id.clone()).or_insert_with(|| {
                scene_order.push(scene_id.clone());
                SceneAccumulator::default()
            });
            accumulator.total += 1;
            if let Some((candidate, task_title)) = self.find_existing_precheck_candidate(
                &entry,
                &canonical_roots,
                &completed_records,
                &store_title_by_canon_path,
            ) {
                let actual_bytes = fs::metadata(&candidate).map(|meta| meta.len()).unwrap_or(0);
                let path = candidate.to_string_lossy().into_owned();
                match classify_existing_file(&candidate, entry.expected_bytes) {
                    Ok(None) => {
                        accumulator.complete.push(ExistingDownloadFileState {
                            scene_id: scene_id.clone(),
                            file_name: file_name.clone(),
                            path: path.clone(),
                            actual_bytes,
                            expected_bytes: entry.expected_bytes,
                        });
                        accumulator.match_.get_or_insert(ExistingDownloadMatch {
                            scene_id: scene_id.clone(),
                            path,
                            size_bytes: actual_bytes,
                            task_title,
                        });
                    }
                    Ok(Some(reason)) => {
                        accumulator.problems.push(ExistingDownloadFileProblem {
                            scene_id: scene_id.clone(),
                            file_name: file_name.clone(),
                            path,
                            actual_bytes,
                            expected_bytes: entry.expected_bytes,
                            reason_code: reason,
                        });
                    }
                    // A file that cannot even be opened read-only is never
                    // complete; it is re-downloaded instead of skipped.
                    Err(_) => {
                        accumulator.problems.push(ExistingDownloadFileProblem {
                            scene_id: scene_id.clone(),
                            file_name: file_name.clone(),
                            path,
                            actual_bytes,
                            expected_bytes: entry.expected_bytes,
                            reason_code: ExistingDownloadProblemCode::UnsupportedFormat,
                        });
                    }
                }
            } else if let Some((part, destination)) =
                self.precheck_part_sibling(&entry, &canonical_roots)
            {
                // A `.part` sibling proves the target was never finalized:
                // surface it as incomplete/resumable, never as complete.
                let actual_bytes = insar_download::part_completed_bytes(&destination);
                accumulator.problems.push(ExistingDownloadFileProblem {
                    scene_id: scene_id.clone(),
                    file_name: file_name.clone(),
                    path: part.to_string_lossy().into_owned(),
                    actual_bytes,
                    expected_bytes: entry.expected_bytes,
                    reason_code: ExistingDownloadProblemCode::IncompletePart,
                });
            }
            // An asset with no candidate and no `.part` is simply missing:
            // the scene stays downloadable so the per-file reuse gate
            // re-downloads exactly the missing assets.
        }
        for scene_id in scene_order {
            let accumulator = by_scene.remove(&scene_id).expect("scene order is exact");
            if !accumulator.problems.is_empty() {
                // Any failed asset keeps the whole scene out of
                // complete_existing.
                problems.extend(accumulator.problems);
            } else if accumulator.total > 0 && accumulator.complete.len() == accumulator.total {
                // One entry per verified complete scene: the UI counts
                // scenes ("{count} 景"), never per-band files.
                if let Some(state) = accumulator.complete.first() {
                    complete.push(state.clone());
                }
                if let Some(scene) = accumulator.match_ {
                    scenes.push(scene);
                }
            }
        }

        Ok(ExistingDownloadPrecheckResult {
            existing_count: scenes.len(),
            existing_scenes: scenes,
            complete_existing: complete,
            corrupted_or_incomplete: problems,
        })
    }

    /// Resolve every precheck entry: the explicit legacy scenes merged with
    /// the authoritative frozen-batch snapshot (which overrides the file
    /// name and expected size of any scene it knows).
    fn resolve_precheck_entries(
        &self,
        request: &ExistingDownloadPrecheckRequest,
    ) -> Result<Vec<PrecheckEntry>, ApplicationServiceError> {
        let mut entries: Vec<PrecheckEntry> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for item in &request.scenes {
            let scene_id = item.scene_id.trim().to_owned();
            let file_name = item.file_name.trim().to_owned();
            if scene_id.is_empty() || file_name.is_empty() {
                continue;
            }
            if !is_single_normal_filename(&file_name) || !is_single_normal_filename(&scene_id) {
                return Err(ApplicationServiceError::InvalidRequest {
                    reason: format!("invalid check scene_id/file_name: {scene_id}/{file_name}"),
                });
            }
            if !seen.insert(scene_id.clone()) {
                continue;
            }
            let target_relpath = match item.target_relpath.as_deref().map(str::trim) {
                Some(raw) if !raw.is_empty() => Some(validated_relpath(raw)?),
                _ => None,
            };
            entries.push(PrecheckEntry {
                scene_id,
                file_name,
                expected_bytes: item.expected_bytes,
                target_relpath,
                dataset: None,
                processing_level: None,
                subdir: None,
                strict_subdir: false,
            });
        }
        let explicit_scenes = entries.len();
        if explicit_scenes > MAX_EXPLICIT_TASK_ITEMS {
            return Err(ApplicationServiceError::InvalidRequest {
                reason: "too many scenes to check in one request".to_owned(),
            });
        }
        let mut batch_by_scene: HashMap<String, Vec<PrecheckEntry>> = HashMap::new();
        let mut batch_resolution = BatchPrecheckResolution::Resolved(Vec::new());
        if let Some(batch_id) = request.search_batch_id.as_deref().map(str::trim) {
            if batch_id.is_empty() {
                return Err(ApplicationServiceError::InvalidRequest {
                    reason: "invalid search_batch_id".to_owned(),
                });
            }
            batch_resolution = self.resolve_batch_precheck_entries(
                batch_id,
                &request.selected_ids,
                request.all_matching,
                request.group_by_track_subdir,
                request.predicate.as_ref(),
            )?;
        }
        if let BatchPrecheckResolution::UnknownBatch = batch_resolution {
            if entries.is_empty() {
                // No scenes to fall back to: the named batch is genuinely
                // unknown and nothing else was supplied.
                return Err(ApplicationServiceError::InvalidRequest {
                    reason: "冻结检索批次不存在，请刷新后重试".to_owned(),
                });
            }
            // A synthetic / non-persisted batch id (e.g. `geodata-direct-*`):
            // fall back to the caller's scenes instead of aborting the
            // whole precheck.
        } else {
            for entry in batch_resolution.into_resolved() {
                batch_by_scene
                    .entry(entry.scene_id.clone())
                    .or_default()
                    .push(entry);
            }
        }
        // A batch scene's authoritative assets replace its single explicit
        // scene entry; scenes only the batch knows keep all their assets.
        let mut merged: Vec<PrecheckEntry> = Vec::new();
        for entry in entries {
            if let Some(assets) = batch_by_scene.remove(&entry.scene_id) {
                merged.extend(assets);
            } else {
                merged.push(entry);
            }
        }
        merged.extend(batch_by_scene.into_values().flatten());
        // The ceiling counts unique scenes, not expanded per-asset
        // entries: a multi-asset scene expands to several entries.
        let unique_scenes = merged
            .iter()
            .map(|entry| entry.scene_id.as_str())
            .collect::<HashSet<_>>()
            .len();
        if unique_scenes > MAX_ALL_MATCH_CANDIDATES {
            return Err(ApplicationServiceError::InvalidRequest {
                reason: "too many scenes to check in one request".to_owned(),
            });
        }
        Ok(merged)
    }

    /// The authoritative file names and expected sizes of a frozen batch's
    /// selected (or, with `all_matching`, every) candidate, read directly
    /// from the Store snapshot — never from unloaded frontend pages.
    /// `UnknownBatch` covers a batch id that is not persisted (synthetic
    /// `geodata-direct-*` ids): the caller falls back to its scenes.
    fn resolve_batch_precheck_entries(
        &self,
        batch_id: &str,
        selected_ids: &[String],
        all_matching: bool,
        group_by_track_subdir: bool,
        predicate: Option<&BatchSelectionPredicate>,
    ) -> Result<BatchPrecheckResolution, ApplicationServiceError> {
        let items = {
            let store_handle = self
                .store_handle()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            let store = store_handle
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            if all_matching {
                // Page through the whole frozen candidate array so a
                // multi-page selection is checked completely.
                let mut items = Vec::new();
                let mut page = 0_u64;
                loop {
                    let batch_page = match store.load_batch_candidate_page(
                        batch_id,
                        page,
                        insar_store::MAX_WORKBENCH_PAGE_SIZE,
                    ) {
                        Ok(page) => page,
                        // An unknown batch (or a page beyond it) is the
                        // synthetic-id case, not a failure.
                        Err(insar_store::StoreError::NotFound) => {
                            return Ok(BatchPrecheckResolution::UnknownBatch)
                        }
                        Err(other) => return Err(ApplicationServiceError::from(other)),
                    };
                    let last_page = batch_page.items.is_empty()
                        || items.len() as u64 + batch_page.items.len() as u64
                            >= batch_page.total_count;
                    items.extend(batch_page.items);
                    if last_page {
                        break;
                    }
                    page += 1;
                    if items.len() > MAX_ALL_MATCH_CANDIDATES {
                        return Err(ApplicationServiceError::InvalidRequest {
                            reason: "too many matching scenes to check in one request".to_owned(),
                        });
                    }
                }
                items
            } else {
                if selected_ids.len() > MAX_EXPLICIT_TASK_ITEMS {
                    return Err(ApplicationServiceError::InvalidRequest {
                        reason: "too many selected_ids to check in one request".to_owned(),
                    });
                }
                let mut seen = HashSet::with_capacity(selected_ids.len());
                let mut ids = Vec::with_capacity(selected_ids.len());
                for raw in selected_ids {
                    let trimmed = raw.trim();
                    if !trimmed.is_empty() && seen.insert(trimmed) {
                        ids.push(trimmed.to_owned());
                    }
                }
                if ids.is_empty() {
                    return Err(ApplicationServiceError::InvalidRequest {
                        reason: "batch precheck needs selected_ids or all_matching".to_owned(),
                    });
                }
                match store
                    .load_batch_candidate_items(batch_id, &ids)
                    .map_err(ApplicationServiceError::from)?
                {
                    Some(items) => items,
                    None => return Ok(BatchPrecheckResolution::UnknownBatch),
                }
            }
        };
        let canonical_predicate = if all_matching {
            predicate
                .map(normalize_selection_predicate)
                .transpose()
                .map_err(|err| ApplicationServiceError::InvalidRequest {
                    reason: err.message_zh,
                })?
        } else {
            None
        };
        let mut entries = Vec::new();
        for item in items {
            if let Some(ref pred) = canonical_predicate {
                if !matches_selection_predicate(&item, pred) {
                    continue;
                }
            }
            let scene_id = item.item_id.trim().to_owned();
            if scene_id.is_empty() {
                continue;
            }
            // Every downloadable asset of the item (HLS bands, Burst
            // files, Landsat bundles) is checked on its own; the scene
            // is complete only when ALL of them are intact.
            for (file_name, expected_bytes) in snapshot_assets(&item) {
                if !is_single_normal_filename(&file_name) {
                    return Err(ApplicationServiceError::InvalidRequest {
                        reason: format!("invalid check file_name: {file_name}"),
                    });
                }
                let (dataset, processing_level, subdir) =
                    snapshot_layout_hints(&item, group_by_track_subdir);
                let strict_subdir = dataset
                    .as_deref()
                    .is_some_and(|d| d.eq_ignore_ascii_case("SLC-BURST"))
                    && subdir.is_some();
                entries.push(PrecheckEntry {
                    scene_id: scene_id.clone(),
                    file_name,
                    expected_bytes,
                    target_relpath: None,
                    dataset,
                    processing_level,
                    subdir,
                    strict_subdir,
                });
            }
        }
        Ok(BatchPrecheckResolution::Resolved(entries))
    }

    /// The first existing candidate file of one entry: physically under a
    /// search root (relpath / Direct / Sentinel1Slc layout, plus the
    /// canonical `<scene_id>.zip` style names for bare ids), else a Store
    /// completed destination on disk.
    fn find_existing_precheck_candidate(
        &self,
        entry: &PrecheckEntry,
        canonical_roots: &[(PathBuf, PathBuf)],
        completed_records: &[CompletedDownloadDestination],
        store_title_by_canon_path: &BTreeMap<PathBuf, String>,
    ) -> Option<(PathBuf, Option<String>)> {
        let scene_id = entry.scene_id.as_str();
        let file_name = entry.file_name.as_str();
        for (root, canon_root) in canonical_roots {
            let mut candidates = Vec::new();
            if let Some(rel) = entry.target_relpath.as_ref() {
                if rel.file_name() == Some(OsStr::new(file_name)) {
                    candidates.push(root.join(rel));
                } else {
                    candidates.push(root.join(rel).join(file_name));
                }
            }
            if let Some(subdir) = entry.subdir.as_ref() {
                candidates.push(root.join(subdir).join(file_name));
            }
            if !entry.strict_subdir {
                if let Ok(direct) =
                    insar_download::plan_download_target(root, &DownloadLayout::Direct, file_name)
                {
                    candidates.push(direct);
                } else {
                    candidates.push(root.join(file_name));
                }
                if let Ok(subdir) = insar_download::plan_download_target(
                    root,
                    &DownloadLayout::Sentinel1Slc,
                    file_name,
                ) {
                    candidates.push(subdir);
                }
                if let Ok(orbit) = insar_download::plan_download_target(
                    root,
                    &DownloadLayout::SentinelOrbitAuxPoeorb,
                    file_name,
                ) {
                    candidates.push(orbit);
                }
                // Structured "organize by product type" layout: the frozen
                // dataset / processing level decide the subdirectory.
                if let (Some(dataset), Some(level)) =
                    (entry.dataset.as_deref(), entry.processing_level.as_deref())
                {
                    if let Ok(sar) =
                        insar_download::plan_sar_catalog_target(root, dataset, level, file_name)
                    {
                        candidates.push(sar);
                    }
                }
                // Robust fallback for callers that pass a bare scene_id
                // without extension: match the canonical archive name — exact
                // names only, so no cross-asset collisions.
                if !has_probe_extension(file_name) {
                    for extension in [".zip", ".tif", ".h5", ".nc", ".eof", ".tar"] {
                        let canonical = format!("{scene_id}{extension}");
                        if canonical != file_name {
                            candidates.push(root.join(canonical));
                        }
                    }
                }
            }
            for candidate in candidates {
                if let Ok(canon) = fs::canonicalize(&candidate) {
                    if canon.starts_with(canon_root) {
                        if let Ok(meta) = fs::metadata(&canon) {
                            if meta.is_file() {
                                let task_title = store_title_by_canon_path.get(&canon).cloned();
                                return Some((candidate, task_title));
                            }
                        }
                    }
                }
            }
        }

        // Fall back to Store history completed destinations on disk
        // (e.g. saved in another folder) — only when no explicit
        // target_dir narrowed the scan. A probe-extension name must match
        // the exact file name: a scene id must never satisfy a different
        // asset of the same scene. For strict_subdir entries (e.g. Burst
        // `0.tiff`), also require the parent folder suffix to match.
        for rec in completed_records {
            let rec_name = rec.destination.file_name().and_then(|s| s.to_str());
            if entry.strict_subdir {
                if rec_name != Some(file_name) {
                    continue;
                }
                let Some(expected_subdir) = entry.subdir.as_ref() else {
                    continue;
                };
                let parent_matches = rec
                    .destination
                    .parent()
                    .is_some_and(|parent| parent.ends_with(expected_subdir));
                if !parent_matches {
                    continue;
                }
            } else {
                let id_match = if has_probe_extension(file_name) {
                    rec_name == Some(file_name)
                } else {
                    rec.item_id == entry.scene_id || rec_name == Some(file_name)
                };
                if !id_match {
                    continue;
                }
            }
            if let Ok(meta) = fs::metadata(&rec.destination) {
                if meta.is_file() {
                    return Some((rec.destination.clone(), rec.task_title.clone()));
                }
            }
        }
        None
    }

    /// The `.part` sibling of a missing target, when one proves the
    /// download was never finalized. Returns the part path and its
    /// final target (for the verified completed byte count).
    fn precheck_part_sibling(
        &self,
        entry: &PrecheckEntry,
        canonical_roots: &[(PathBuf, PathBuf)],
    ) -> Option<(PathBuf, PathBuf)> {
        for (root, _) in canonical_roots {
            let mut destinations = Vec::new();
            if let Some(rel) = entry.target_relpath.as_ref() {
                destinations.push(root.join(rel));
            }
            if let Some(subdir) = entry.subdir.as_ref() {
                destinations.push(root.join(subdir).join(&entry.file_name));
            }
            if !entry.strict_subdir {
                destinations.push(
                    insar_download::plan_download_target(
                        root,
                        &DownloadLayout::Direct,
                        &entry.file_name,
                    )
                    .unwrap_or_else(|_| root.join(&entry.file_name)),
                );
                if let Ok(slc) = insar_download::plan_download_target(
                    root,
                    &DownloadLayout::Sentinel1Slc,
                    &entry.file_name,
                ) {
                    destinations.push(slc);
                }
                if let Ok(orbit) = insar_download::plan_download_target(
                    root,
                    &DownloadLayout::SentinelOrbitAuxPoeorb,
                    &entry.file_name,
                ) {
                    destinations.push(orbit);
                }
                if let (Some(dataset), Some(level)) =
                    (entry.dataset.as_deref(), entry.processing_level.as_deref())
                {
                    if let Ok(sar) = insar_download::plan_sar_catalog_target(
                        root,
                        dataset,
                        level,
                        &entry.file_name,
                    ) {
                        destinations.push(sar);
                    }
                }
            }
            for destination in destinations {
                let part = insar_download::part_path(&destination);
                if fs::symlink_metadata(&part).is_ok() {
                    return Some((part, destination));
                }
            }
        }
        None
    }

    /// A retry queues the task's failed and cancelled files again; with none
    /// (a paused, queued or completed task) it is refused with
    /// `TASK_RETRY_UNAVAILABLE` and a Chinese reason (L4 r10 P1-1) instead
    /// of the store's internal invalid-snapshot code. An unknown task is left
    /// to the retry itself.
    fn refuse_retry_without_files(&self, task_id: &str, revision: u64) -> Result<(), TypedError> {
        let store = self.read_store_handle().map_err(task_error)?;
        let task = store
            .lock()
            .map_err(|_| invalid("暂时无法读取任务记录，请稍后重试"))?
            .load_compact_task(task_id)
            .map_err(|error| task_error(error.into()))?;
        let Some(task) = task else {
            return Ok(());
        };
        if task.runtime.revision != revision {
            return Err(task_error(insar_store::StoreError::RevisionConflict.into()));
        }
        if !task.runtime.failed_item_ids.is_empty() || !task.runtime.cancelled_item_ids.is_empty() {
            return Ok(());
        }
        let message_zh = if task.runtime.status == TaskLifecycleStatus::Completed {
            "任务已全部完成，没有失败或已取消的文件需要重试"
        } else {
            "这个任务没有失败或已取消的文件，无需重试；已暂停的任务请用「继续」"
        };
        Err(TypedError {
            code: "TASK_RETRY_UNAVAILABLE".to_owned(),
            message_zh: message_zh.to_owned(),
            retryable: false,
            needs_account: None,
            needs_user_confirmation: false,
        })
    }

    /// A resume re-checks free space first (PM decision 2026-10-26): while the
    /// drive of the task's output root is below the engine's floor, or below
    /// the threshold recorded when the engine paused this task (which may
    /// include the file rule) and that pause names the same drive, the resume
    /// is refused with `DISK_LOW` instead of starting a download the engine
    /// would pause again at once. The task and its recorded reason are read
    /// under the Store lock; the volume is measured once, after releasing it.
    /// An unknown task or an unmeasurable drive is left to the resume itself.
    /// Used by every resume entry: `update_download_task` (legacy command,
    /// unified action, Agent) and the NISAR subset resume and start commands.
    #[cfg(test)]
    pub(crate) fn refuse_resume_on_low_disk(
        &self,
        task_id: &str,
        probe: &dyn FreeSpaceProbe,
    ) -> Result<(), ApplicationServiceError> {
        self.refuse_resume_on_low_disk_mode(task_id, ResumeProbeMode::Direct(probe))
    }

    pub(crate) fn refuse_resume_on_low_disk_mode(
        &self,
        task_id: &str,
        probe: ResumeProbeMode<'_>,
    ) -> Result<(), ApplicationServiceError> {
        match self.disk_low_resume_reason_mode(task_id, probe)? {
            Some(reason) => Err(ApplicationServiceError::DiskLow { reason }),
            None => Ok(()),
        }
    }

    fn disk_low_resume_reason_mode(
        &self,
        task_id: &str,
        probe: ResumeProbeMode<'_>,
    ) -> Result<Option<TaskPauseReason>, ApplicationServiceError> {
        let (output_root, recorded) = {
            let store = self.read_store_handle()?;
            let store = store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            let Some(task) = store.load_compact_task(task_id)? else {
                return Ok(None);
            };
            let output_root = task.snapshot.output_root;
            let recorded = store
                .load_task_pause_reasons(&[task_id.to_owned()])?
                .remove(task_id);
            (output_root, recorded)
        };
        Ok(match probe {
            ResumeProbeMode::Direct(probe) => disk_low_resume_reason(
                probe,
                &DiskLowPolicy::default(),
                &output_root,
                recorded.as_ref(),
            ),
            ResumeProbeMode::Bounded { probe, timeout } => disk_low_resume_reason_bounded(
                probe,
                &DiskLowPolicy::default(),
                &output_root,
                recorded.as_ref(),
                timeout,
            ),
        })
    }

    /// Admit an exact frozen selection without reading the mutable Workbench
    /// slot. Assets and workers remain owned by the existing scheduler.
    pub fn create_task(
        &self,
        batch_id: String,
        revision: u64,
        item_ids: Vec<String>,
        options: UnifiedCreateTaskOptions,
    ) -> Result<TaskRef, TypedError> {
        self.create_task_with_preflight(
            batch_id,
            revision,
            item_ids,
            options,
            &crate::account_sessions::AccountSessionPreflight::new(self),
        )
    }

    pub fn create_task_with_preflight(
        &self,
        batch_id: String,
        revision: u64,
        item_ids: Vec<String>,
        options: UnifiedCreateTaskOptions,
        preflight: &dyn TaskAdmissionPreflight,
    ) -> Result<TaskRef, TypedError> {
        if batch_id.trim().is_empty() {
            return Err(invalid("冻结批次编号不能为空"));
        }
        if revision != 0 {
            return Err(invalid("冻结批次版本已过期，请刷新检索结果后重试"));
        }
        if item_ids.is_empty() {
            return Err(invalid("请至少选择 1 景影像后再创建下载任务"));
        }
        if item_ids.len() > MAX_EXPLICIT_TASK_ITEMS {
            return Err(invalid(&format!(
                "单次显式勾选数量（{} 景）超出上限（{} 景），请分批提交或使用「全选全部匹配结果」",
                item_ids.len(),
                MAX_EXPLICIT_TASK_ITEMS
            )));
        }
        let mut seen_item_ids = HashSet::with_capacity(item_ids.len());
        for id in &item_ids {
            if id.trim().is_empty() {
                return Err(invalid("所选影像中包含无效的产品编号，请重新选择"));
            }
            if !seen_item_ids.insert(id.as_str()) {
                return Err(invalid("所选影像中存在重复项，请重新选择"));
            }
        }
        if options.output_root.as_os_str().is_empty() {
            return Err(invalid("请先选择有效的下载输出目录"));
        }
        if options.concurrency == 0 {
            return Err(invalid("下载并发数必须大于 0"));
        }
        let store_handle = self.store_handle().map_err(task_error)?;
        // #22 B slice 2: the frozen batch header plus exactly the selected
        // products, from the bounded candidate rows (blob fallback for old
        // batches) — the whole candidate array is never materialized on the
        // admission path.
        // #22 B slice 5 (Owner 2026-11-03, option A): a batch that is still
        // loading admits exactly its arrived rows, frozen into a derived
        // admission batch the task references; the loading batch itself is
        // sealed once, later, and select-all over it keeps waiting.
        let (selection, admission) = {
            let store = store_handle
                .lock()
                .map_err(|_| invalid("暂时无法读取任务记录，请稍后重试"))?;
            hls_catalogue::reject_search_only_batch(&store, &batch_id).map_err(task_error)?;
            match store.load_batch_selection(&batch_id, &item_ids) {
                Ok(selection) => (selection.ok_or_else(|| invalid("冻结批次不存在"))?, None),
                Err(insar_store::StoreError::BatchStillLoading { .. }) => {
                    let admission = store
                        .loading_admission_batch(
                            &batch_id,
                            &item_ids,
                            &format!("progressive-admission-{}", Uuid::new_v4()),
                            &chrono::Utc::now()
                                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                        )
                        .map_err(|error| task_error(error.into()))?
                        .ok_or_else(|| invalid("冻结批次不存在"))?;
                    hls_catalogue::reject_search_only_query(&admission.query)
                        .map_err(task_error)?;
                    let mut header = admission.clone();
                    let items = std::mem::take(&mut header.candidates);
                    (
                        StoreBatchSelection {
                            batch: header,
                            items,
                        },
                        Some(admission),
                    )
                }
                Err(error) => return Err(task_error(error.into())),
            }
        };
        let StoreBatchSelection {
            batch,
            items: selected_products,
        } = selection;
        let selected: HashSet<&str> = selected_products
            .iter()
            .map(|item| item.item_id.as_str())
            .collect();
        if selected.len() != item_ids.len() {
            return Err(invalid("所选产品不在冻结批次中"));
        }
        // Unified-search burst and MPC Landsat C2 L2 freezes keep the parent
        // scene/burst product; the verified workers download per-asset items,
        // so expand the selection through their reviewed asset authorities
        // before creating the task.
        let combined_burst_sources = combine_burst_sources_with_esd_neighbors(
            &selected_products,
            &options.extra_s1_esd_bursts,
            &selected,
            &selected,
        )?;
        let mut burst_items = crate::expand_unified_burst_selection(
            &combined_burst_sources.iter().collect::<Vec<_>>(),
        )
        .map_err(task_error)?;
        let contains_burst = burst_items.is_some();
        if !options.extra_s1_esd_bursts.is_empty() && !contains_burst {
            return Err(invalid("ASF ESD 补齐仅适用于 Sentinel-1 SLC-BURST 产品"));
        }
        if options.reconstruct_safe {
            if !contains_burst {
                return Err(invalid("ESA .SAFE 重构仅适用于 Sentinel-1 SLC-BURST 产品"));
            }
            if let Some(items) = burst_items.as_mut() {
                stamp_s1_reconstruct_safe_metadata(items, options.enforce_esd_min_bursts);
            }
        }
        if options.group_by_track_subdir {
            if let Some(items) = burst_items.as_mut() {
                stamp_s1_track_subdir_metadata(items);
            }
        }
        // Apply a pending route change first: applied later, it would retire
        // the session the preflight or manifest fetch is about to establish.
        self.apply_pending_network_policy();
        let explicit_items = match burst_items {
            Some(items) => Some(items),
            None => self
                .expand_unified_landsat_selection(&batch, &selected_products)
                .map_err(task_error)?,
        };
        // Never hold Store or runtime locks while W1 checks session readiness.
        preflight.check(&batch, &selected_products, &item_ids)?;
        let warning = preflight.admission_warning();
        probe_storage_root(&options.output_root)?;
        // Orbit scheduled-fetch S4 (Owner 11-02 rule, review findings 2-4):
        // `None` follows the per-source policy (SLC and Burst default to on,
        // GRD defaults to off). The reuse check runs first — re-issuing
        // against a live task never errors, whatever the orbit options —
        // then the coarse pre-write refusal applies only to an explicitly
        // requested companion (`Some(true)`) with nothing supported; the
        // companion builder itself is the single source of truth for which
        // scenes it covered and how many it skipped, and the TaskRef warning
        // is built from that count. Never a silent skip.
        let include_precise_orbit = options.include_precise_orbit.unwrap_or_else(|| {
            companion_orbit_default_for_selection(&selected_products, contains_burst)
        });
        let supported_count = companion_orbit_supported_count(&selected_products);
        // Review finding 4: the capability refusal for an explicit request
        // names the orbit capability in Chinese instead of the generic
        // 「建任务失败」 catch-all.
        fn orbit_capability_refusal(error: ApplicationServiceError) -> TypedError {
            let code = error.code();
            if code == "V3_STORE_READINESS_UNSUPPORTED" || code == "RESOURCE_REGISTRY_UNAVAILABLE" {
                TypedError {
                    code: code.to_owned(),
                    message_zh: "精密轨道下载能力当前不可用，请稍后重试，或在选项中关闭精密轨道"
                        .to_owned(),
                    retryable: true,
                    needs_account: None,
                    needs_user_confirmation: false,
                }
            } else {
                task_error(error)
            }
        }
        // Review finding 2: the reuse check runs BEFORE the pre-write
        // refusals — re-issuing against a live task never errors, whatever
        // the orbit options or the capability state say.
        let reused_task_id = self
            .with_business_runtime(|runtime| {
                let store = runtime
                    .store
                    .lock()
                    .map_err(|_| ApplicationServiceError::StatePoisoned)?;
                let existing = match explicit_items.as_deref() {
                    Some(items) => {
                        store.active_task_for_products_with_assets(&batch_id, &item_ids, items)?
                    }
                    None => store.active_task_for_products(&batch_id, &item_ids)?,
                };
                Ok(existing.map(|task| task.snapshot.task_id))
            })
            .map_err(task_error)?;
        if include_precise_orbit && options.include_precise_orbit == Some(true) {
            // Coarse pre-write refusals: only an explicit request with the
            // capability unavailable or nothing supported refuses — and
            // only for a task that is not being reused.
            if reused_task_id.is_none() && supported_count == 0 {
                return Err(invalid(
                    "精密轨道仅支持 Sentinel-1 SLC / Burst 场景，请在选项中关闭精轨后重试",
                ));
            }
            if reused_task_id.is_none() {
                if let Err(error) = self.ensure_formal_orbit_capability() {
                    return Err(orbit_capability_refusal(error));
                }
            }
        }
        let (task, reused_companion_exists) = self
            .with_business_runtime(|runtime| {
                let mut store = runtime
                    .store
                    .lock()
                    .map_err(|_| ApplicationServiceError::StatePoisoned)?;
                hls_catalogue::reject_search_only_batch(&store, &batch_id)?;
                let existing = match explicit_items.as_deref() {
                    Some(items) => {
                        store.active_task_for_products_with_assets(&batch_id, &item_ids, items)?
                    }
                    None => store.active_task_for_products(&batch_id, &item_ids)?,
                };
                if let Some(task) = existing {
                    let companion_exists = store
                        .load_task(&format!("{}-orbit", task.snapshot.task_id))?
                        .is_some();
                    return Ok((
                        TaskRef {
                            task_id: task.snapshot.task_id,
                            revision: task.runtime.revision,
                            status: task.runtime.status,
                            created: false,
                            warning,
                        },
                        companion_exists,
                    ));
                }
                let mut request = StoreCreateTaskRequest {
                    task_id: format!("task-unified-{}", Uuid::new_v4()),
                    batch_id: admission
                        .as_ref()
                        .map_or_else(|| batch_id.clone(), |admission| admission.batch_id.clone()),
                    selected_item_ids: item_ids.clone(),
                    checked_item_ids: item_ids.clone(),
                    page_index: 0,
                    page_size: 100,
                    output_root: options.output_root,
                    layout: options.layout,
                    concurrency: options.concurrency,
                    created_at: chrono::Utc::now()
                        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                };
                let mut task = None;
                if let Some(task_items) = explicit_items {
                    // Explicit-asset tasks (ASF Burst per-burst folders and MPC
                    // Landsat C2 L2 per-scene file sets) use Direct layout, and
                    // every frozen asset item is initially selected.
                    request.layout = DownloadLayout::Direct;
                    let source_item_ids = item_ids.clone();
                    let asset_item_ids = task_items
                        .iter()
                        .map(|item| item.item_id.clone())
                        .collect::<Vec<_>>();
                    request.selected_item_ids = asset_item_ids.clone();
                    request.checked_item_ids = asset_item_ids;
                    task = Some(match &admission {
                        Some(admission) => store.create_task_from_loading_admission(
                            &batch_id,
                            admission,
                            &request,
                            Some((&source_item_ids, &task_items)),
                        )?,
                        None => store.create_task_with_explicit_items_from_frozen_batch(
                            &request,
                            &source_item_ids,
                            &task_items,
                        )?,
                    });
                } else {
                    request.checked_item_ids = item_ids;
                }
                let task = match (task, &admission) {
                    (Some(task), _) => task,
                    (None, Some(admission)) => store
                        .create_task_from_loading_admission(&batch_id, admission, &request, None)?,
                    (None, None) => store.create_task(&request)?,
                };
                if options.reacquire_requested {
                    seed_reacquire_requested(
                        &mut store,
                        &task.snapshot.task_id,
                        &request.selected_item_ids,
                    )?;
                }
                drop(store);
                runtime
                    .scheduler
                    .as_ref()
                    .ok_or(ApplicationServiceError::BusinessRuntimeUnavailable)?
                    .wake();
                Ok((
                    TaskRef {
                        task_id: task.snapshot.task_id.clone(),
                        status: task.runtime.status,
                        revision: task.runtime.revision,
                        created: true,
                        warning,
                    },
                    false,
                ))
            })
            .map_err(task_error)?;
        if !task.created {
            let reuse_orbit_warning = if include_precise_orbit && !reused_companion_exists {
                if options.include_precise_orbit == Some(true) && supported_count > 0 {
                    match self.create_companion_orbit_task_with_policy(&task.task_id, true) {
                        Ok(outcome) => (outcome.skipped_unsupported > 0).then(|| {
                            format!("{} 景暂无法附带精密轨道", outcome.skipped_unsupported)
                        }),
                        Err(error) => {
                            eprintln!(
                                "[unified_tasks] companion orbit attach on reuse skipped: code={}",
                                error.code()
                            );
                            Some(companion_orbit_attach_warning(&error, true))
                        }
                    }
                } else {
                    Some("已复用现有任务，精密轨道未附带".to_owned())
                }
            } else {
                None
            };
            return Ok(TaskRef {
                warning: join_warnings(task.warning, reuse_orbit_warning),
                ..task
            });
        }
        // Orbit scheduled-fetch S4 (review finding 3): the companion builder
        // is the single source of truth. On the unified path it always skips
        // unsupported scenes and reports how many it skipped; the TaskRef
        // warning is built from that count — the coarse parent-level check
        // never decides what the warning says. `Some(true)` with nothing
        // supported already refused above; a failure after the image row
        // exists (capability turned unavailable, or a defaulted-on request
        // with the capability unavailable) is a warning, never an error, so
        // the image task the caller already has is never poisoned.
        if include_precise_orbit {
            let orbit_warning =
                match self.create_companion_orbit_task_with_policy(&task.task_id, true) {
                    Ok(outcome) => {
                        if outcome.skipped_unsupported > 0 {
                            Some(format!(
                                "{} 景暂无法附带精密轨道",
                                outcome.skipped_unsupported
                            ))
                        } else {
                            None
                        }
                    }
                    Err(error) => {
                        eprintln!(
                            "[unified_tasks] companion orbit creation skipped: code={}",
                            error.code()
                        );
                        Some(companion_orbit_attach_warning(
                            &error,
                            options.include_precise_orbit == Some(true),
                        ))
                    }
                };
            return Ok(TaskRef {
                warning: join_warnings(task.warning, orbit_warning),
                ..task
            });
        }
        Ok(task)
    }

    /// #22 B slice 4: preview a batch-bound all-match selection (`全选全部匹配`)
    /// without transporting all item IDs across IPC.
    pub fn preview_all_match_task(
        &self,
        request: BatchAllMatchPreviewRequest,
    ) -> Result<BatchAllMatchPreview, TypedError> {
        Ok(self
            .evaluate_batch_all_match(
                &request.batch_id,
                request.revision,
                request.predicate_version,
                &request.predicate,
                &request.exclusions,
            )?
            .preview)
    }

    /// #22 B slice 4: admit a batch-bound all-match selection (`全选全部匹配`)
    /// verified against `expected_membership_digest`, returning per-item
    /// accounting (`created_count` / `pending_count` / `skipped_count` /
    /// `rejected_count`) that sums to `matched_count`.
    pub fn create_all_match_task(
        &self,
        request: BatchAllMatchCreateTaskRequest,
    ) -> Result<BatchAllMatchTaskOutcome, TypedError> {
        self.create_all_match_task_with_preflight(
            request,
            &crate::account_sessions::AccountSessionPreflight::new(self),
        )
    }

    pub fn create_all_match_task_with_preflight(
        &self,
        request: BatchAllMatchCreateTaskRequest,
        preflight: &dyn TaskAdmissionPreflight,
    ) -> Result<BatchAllMatchTaskOutcome, TypedError> {
        if request.options.output_root.as_os_str().is_empty()
            || request.options.concurrency == 0
            || request.expected_membership_digest.trim().is_empty()
        {
            return Err(invalid("冻结批次、输出路径、并发度或确认摘要无效"));
        }
        let evaluation = self.evaluate_batch_all_match(
            &request.batch_id,
            request.revision,
            request.predicate_version,
            &request.predicate,
            &request.exclusions,
        )?;
        if evaluation.preview.membership_digest != request.expected_membership_digest.trim() {
            return Err(TypedError {
                code: "V3_TASK_SELECTION_CHANGED".to_owned(),
                message_zh: "检索批次或活动任务状态已变化，请重新确认下载范围".to_owned(),
                retryable: true,
                needs_account: None,
                needs_user_confirmation: false,
            });
        }

        let options = request.options;
        let batch_id = evaluation.preview.batch_id.clone();

        // Every matched item was excluded by the skip policy (e.g. all
        // files already intact in the target dir): nothing to download.
        // Return a clean no-op outcome instead of an error so the UI
        // never shows a red "selection invalid" failure for the
        // all-intact next-day scenario (Blocker-1).
        if evaluation.admissible_items.is_empty() && evaluation.skipped_active_items.is_empty() {
            return Ok(BatchAllMatchTaskOutcome {
                task: TaskRef {
                    task_id: format!("noop-all-match:{batch_id}"),
                    revision: evaluation.preview.revision,
                    status: TaskLifecycleStatus::Completed,
                    created: false,
                    warning: Some(
                        "所选影像已全部存在于目标目录，已按「跳过已有文件」策略略过，未创建下载任务"
                            .to_owned(),
                    ),
                },
                batch_id,
                revision: evaluation.preview.revision,
                membership_digest: evaluation.preview.membership_digest,
                matched_count: evaluation.preview.matched_count,
                created_count: 0,
                pending_count: 0,
                skipped_count: evaluation.preview.matched_count,
                rejected_count: evaluation.preview.rejected_count,
            });
        }

        // Case 1: Every downloadable matched item is already covered by at least
        // one active task (`admissible_count == 0` and `skipped_active_count > 0`).
        let all_matched_anchor_ids: HashSet<&str> = evaluation
            .admissible_items
            .iter()
            .chain(evaluation.skipped_active_items.iter())
            .map(|item| item.item_id.as_str())
            .collect();

        if evaluation.admissible_items.is_empty() {
            let skipped_ids: Vec<String> = evaluation
                .skipped_active_items
                .iter()
                .map(|item| item.item_id.clone())
                .collect();
            let skipped_id_set: HashSet<&str> = skipped_ids.iter().map(String::as_str).collect();
            let combined_burst_sources = combine_burst_sources_with_esd_neighbors(
                &evaluation.skipped_active_items,
                &options.extra_s1_esd_bursts,
                &all_matched_anchor_ids,
                &skipped_id_set,
            )?;
            let mut burst_items = crate::expand_unified_burst_selection(
                &combined_burst_sources.iter().collect::<Vec<_>>(),
            )
            .map_err(task_error)?;
            let contains_burst = burst_items.is_some();
            if !options.extra_s1_esd_bursts.is_empty() && !contains_burst {
                return Err(invalid("ASF ESD 补齐仅适用于 Sentinel-1 SLC-BURST 产品"));
            }
            if options.reconstruct_safe {
                if !contains_burst {
                    return Err(invalid("ESA .SAFE 重构仅适用于 Sentinel-1 SLC-BURST 产品"));
                }
                if let Some(items) = burst_items.as_mut() {
                    stamp_s1_reconstruct_safe_metadata(items, options.enforce_esd_min_bursts);
                }
            }
            if options.group_by_track_subdir {
                if let Some(items) = burst_items.as_mut() {
                    stamp_s1_track_subdir_metadata(items);
                }
            }
            self.apply_pending_network_policy();
            let explicit_items = match burst_items {
                Some(items) => Some(items),
                None => self
                    .expand_unified_landsat_selection(
                        &evaluation.batch,
                        &evaluation.skipped_active_items,
                    )
                    .map_err(task_error)?,
            };
            let include_precise_orbit = options.include_precise_orbit.unwrap_or_else(|| {
                companion_orbit_default_for_selection(
                    &evaluation.skipped_active_items,
                    contains_burst,
                )
            });
            let supported_count = companion_orbit_supported_count(&evaluation.skipped_active_items);
            let (task, companion_exists) = self
                .with_business_runtime(|runtime| {
                    let store = runtime
                        .store
                        .lock()
                        .map_err(|_| ApplicationServiceError::StatePoisoned)?;
                    let existing = match explicit_items.as_deref() {
                        Some(items) => store.active_task_for_products_with_assets(
                            &batch_id,
                            &skipped_ids,
                            items,
                        )?,
                        None => store.active_task_for_products(&batch_id, &skipped_ids)?,
                    };
                    let Some(task) = existing else {
                        return Err(insar_store::StoreError::PartialActiveTaskOverlap.into());
                    };
                    let companion_exists = store
                        .load_task(&format!("{}-orbit", task.snapshot.task_id))?
                        .is_some();
                    Ok((
                        TaskRef {
                            task_id: task.snapshot.task_id,
                            revision: task.runtime.revision,
                            status: task.runtime.status,
                            created: false,
                            warning: None,
                        },
                        companion_exists,
                    ))
                })
                .map_err(task_error)?;
            let reuse_orbit_warning = if include_precise_orbit && !companion_exists {
                if options.include_precise_orbit == Some(true) && supported_count > 0 {
                    match self.create_companion_orbit_task_with_policy(&task.task_id, true) {
                        Ok(outcome) => (outcome.skipped_unsupported > 0).then(|| {
                            format!("{} 景暂无法附带精密轨道", outcome.skipped_unsupported)
                        }),
                        Err(error) => {
                            eprintln!(
                                "[unified_tasks] companion orbit attach on all-match reuse skipped: code={}",
                                error.code()
                            );
                            Some(companion_orbit_attach_warning(&error, true))
                        }
                    }
                } else {
                    Some("已复用现有任务，精密轨道未附带".to_owned())
                }
            } else {
                None
            };
            let task = TaskRef {
                warning: reuse_orbit_warning,
                ..task
            };
            return Ok(BatchAllMatchTaskOutcome {
                task,
                batch_id,
                revision: evaluation.preview.revision,
                membership_digest: evaluation.preview.membership_digest,
                matched_count: evaluation.preview.matched_count,
                created_count: 0,
                pending_count: 0,
                skipped_count: evaluation.preview.skipped_active_count,
                rejected_count: evaluation.preview.rejected_count,
            });
        }

        // Case 2: Admit the uncovered downloadable matched items (`admissible_items`).
        let admissible_ids: Vec<String> = evaluation
            .admissible_items
            .iter()
            .map(|item| item.item_id.clone())
            .collect();
        let admissible_id_set: HashSet<&str> = admissible_ids.iter().map(String::as_str).collect();
        let combined_burst_sources = combine_burst_sources_with_esd_neighbors(
            &evaluation.admissible_items,
            &options.extra_s1_esd_bursts,
            &all_matched_anchor_ids,
            &admissible_id_set,
        )?;
        let mut burst_items = crate::expand_unified_burst_selection(
            &combined_burst_sources.iter().collect::<Vec<_>>(),
        )
        .map_err(task_error)?;
        let contains_burst = burst_items.is_some();
        if !options.extra_s1_esd_bursts.is_empty() && !contains_burst {
            return Err(invalid("ASF ESD 补齐仅适用于 Sentinel-1 SLC-BURST 产品"));
        }
        if options.reconstruct_safe {
            if !contains_burst {
                return Err(invalid("ESA .SAFE 重构仅适用于 Sentinel-1 SLC-BURST 产品"));
            }
            if let Some(items) = burst_items.as_mut() {
                stamp_s1_reconstruct_safe_metadata(items, options.enforce_esd_min_bursts);
            }
        }
        if options.group_by_track_subdir {
            if let Some(items) = burst_items.as_mut() {
                stamp_s1_track_subdir_metadata(items);
            }
        }
        self.apply_pending_network_policy();
        let explicit_items = match burst_items {
            Some(items) => Some(items),
            None => self
                .expand_unified_landsat_selection(&evaluation.batch, &evaluation.admissible_items)
                .map_err(task_error)?,
        };
        preflight.check(
            &evaluation.batch,
            &evaluation.admissible_items,
            &admissible_ids,
        )?;
        let warning = preflight.admission_warning();
        probe_storage_root(&options.output_root)?;

        let include_precise_orbit = options.include_precise_orbit.unwrap_or_else(|| {
            companion_orbit_default_for_selection(&evaluation.admissible_items, contains_burst)
        });
        let supported_count = companion_orbit_supported_count(&evaluation.admissible_items);
        fn orbit_capability_refusal(error: ApplicationServiceError) -> TypedError {
            let code = error.code();
            if code == "V3_STORE_READINESS_UNSUPPORTED" || code == "RESOURCE_REGISTRY_UNAVAILABLE" {
                TypedError {
                    code: code.to_owned(),
                    message_zh: "精密轨道下载能力当前不可用，请稍后重试，或在选项中关闭精密轨道"
                        .to_owned(),
                    retryable: true,
                    needs_account: None,
                    needs_user_confirmation: false,
                }
            } else {
                task_error(error)
            }
        }
        if include_precise_orbit && options.include_precise_orbit == Some(true) {
            if supported_count == 0 {
                return Err(invalid(
                    "精密轨道仅支持 Sentinel-1 SLC / Burst 场景，请在选项中关闭精轨后重试",
                ));
            }
            if let Err(error) = self.ensure_formal_orbit_capability() {
                return Err(orbit_capability_refusal(error));
            }
        }

        let expected_active_covered = evaluation.active_covered;
        let task = self
            .with_business_runtime(|runtime| {
                let mut store = runtime
                    .store
                    .lock()
                    .map_err(|_| ApplicationServiceError::StatePoisoned)?;
                hls_catalogue::reject_search_only_batch(&store, &batch_id)?;
                let current_active = store.active_covered_items_for_batch(&batch_id)?;
                if current_active != expected_active_covered {
                    return Err(ApplicationServiceError::InvalidRequest {
                        reason: "active task coverage changed before admission".to_owned(),
                    });
                }
                let mut create_request = StoreCreateTaskRequest {
                    task_id: format!("task-unified-{}", Uuid::new_v4()),
                    batch_id: batch_id.clone(),
                    selected_item_ids: admissible_ids.clone(),
                    checked_item_ids: admissible_ids.clone(),
                    page_index: 0,
                    page_size: 100,
                    output_root: options.output_root,
                    layout: options.layout,
                    concurrency: options.concurrency,
                    created_at: chrono::Utc::now()
                        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                };
                let task = if let Some(task_items) = explicit_items {
                    create_request.layout = DownloadLayout::Direct;
                    let asset_item_ids = task_items
                        .iter()
                        .map(|item| item.item_id.clone())
                        .collect::<Vec<_>>();
                    create_request.selected_item_ids = asset_item_ids.clone();
                    create_request.checked_item_ids = asset_item_ids;
                    store.create_task_with_explicit_items_from_frozen_batch(
                        &create_request,
                        &admissible_ids,
                        &task_items,
                    )?
                } else {
                    store.create_task(&create_request)?
                };
                if options.reacquire_requested {
                    seed_reacquire_requested(
                        &mut store,
                        &task.snapshot.task_id,
                        &create_request.selected_item_ids,
                    )?;
                }
                drop(store);
                runtime
                    .scheduler
                    .as_ref()
                    .ok_or(ApplicationServiceError::BusinessRuntimeUnavailable)?
                    .wake();
                Ok(TaskRef {
                    task_id: task.snapshot.task_id,
                    status: task.runtime.status,
                    revision: task.runtime.revision,
                    created: true,
                    warning,
                })
            })
            .map_err(|error| {
                if matches!(
                    &error,
                    ApplicationServiceError::InvalidRequest { reason }
                        if reason == "active task coverage changed before admission"
                ) {
                    TypedError {
                        code: "V3_TASK_SELECTION_CHANGED".to_owned(),
                        message_zh: "检索批次或活动任务状态已变化，请重新确认下载范围".to_owned(),
                        retryable: true,
                        needs_account: None,
                        needs_user_confirmation: false,
                    }
                } else {
                    task_error(error)
                }
            })?;

        let final_task = if include_precise_orbit && task.created {
            let orbit_warning =
                match self.create_companion_orbit_task_with_policy(&task.task_id, true) {
                    Ok(outcome) => {
                        if outcome.skipped_unsupported > 0 {
                            Some(format!(
                                "{} 景暂无法附带精密轨道",
                                outcome.skipped_unsupported
                            ))
                        } else {
                            None
                        }
                    }
                    Err(error) => {
                        eprintln!(
                            "[unified_tasks] companion orbit creation skipped: code={}",
                            error.code()
                        );
                        Some(companion_orbit_attach_warning(
                            &error,
                            options.include_precise_orbit == Some(true),
                        ))
                    }
                };
            TaskRef {
                warning: join_warnings(task.warning, orbit_warning),
                ..task
            }
        } else {
            task
        };

        let created_count = evaluation.preview.admissible_count;
        Ok(BatchAllMatchTaskOutcome {
            task: final_task,
            batch_id,
            revision: evaluation.preview.revision,
            membership_digest: evaluation.preview.membership_digest,
            matched_count: evaluation.preview.matched_count,
            created_count,
            pending_count: created_count,
            skipped_count: evaluation.preview.skipped_active_count,
            rejected_count: evaluation.preview.rejected_count,
        })
    }

    fn evaluate_batch_all_match(
        &self,
        batch_id: &str,
        revision: u64,
        predicate_version: u32,
        predicate: &BatchSelectionPredicate,
        exclusions: &[String],
    ) -> Result<AllMatchEvaluation, TypedError> {
        let batch_id = batch_id.trim();
        if batch_id.is_empty() || revision != 0 {
            return Err(invalid("冻结批次或版本号无效"));
        }
        if predicate_version != ALL_MATCH_PREDICATE_VERSION_V1 {
            return Err(invalid("全选过滤条件协议版本不受支持"));
        }
        let canonical_predicate = normalize_selection_predicate(predicate)?;
        if exclusions.len() > MAX_ALL_MATCH_EXCLUSIONS {
            return Err(invalid("全选排除项超出 10000 景上限"));
        }
        let mut exclusion_set = BTreeSet::new();
        for id in exclusions {
            let trimmed = id.trim();
            if trimmed.is_empty()
                || trimmed.chars().count() > 256
                || trimmed.chars().any(char::is_control)
                || !exclusion_set.insert(trimmed.to_owned())
            {
                return Err(invalid("全选排除项 ID 无效或存在重复"));
            }
        }

        let store_handle = self.store_handle().map_err(task_error)?;
        let (selection, active_covered) = {
            let store = store_handle
                .lock()
                .map_err(|_| invalid("暂时无法读取任务记录，请稍后重试"))?;
            if let Some(progress) = store
                .search_batch_progress(batch_id)
                .map_err(|error| task_error(error.into()))?
            {
                match progress.state {
                    SearchBatchProgressState::Loading => {
                        return Err(task_error(
                            insar_store::StoreError::BatchStillLoading {
                                batch_id: batch_id.to_owned(),
                            }
                            .into(),
                        ));
                    }
                    SearchBatchProgressState::Cancelled
                    | SearchBatchProgressState::Failed
                    | SearchBatchProgressState::Interrupted => {
                        return Err(TypedError {
                            code: "V3_TASK_BATCH_INCOMPLETE".to_owned(),
                            message_zh: "当前检索已提前结束，结果未完整加载，无法执行全选全部匹配"
                                .to_owned(),
                            retryable: false,
                            needs_account: None,
                            needs_user_confirmation: false,
                        });
                    }
                    SearchBatchProgressState::Complete => {
                        if progress
                            .remote_total
                            .is_some_and(|total| total > MAX_ALL_MATCH_CANDIDATES as u64)
                        {
                            return Err(over_ceiling_error());
                        }
                    }
                }
            }
            hls_catalogue::reject_search_only_batch(&store, batch_id).map_err(task_error)?;
            let selection = store
                .load_all_batch_candidates(batch_id)
                .map_err(|error| task_error(error.into()))?
                .ok_or_else(|| invalid("冻结批次不存在"))?;
            let active_covered = store
                .active_covered_items_for_batch(batch_id)
                .map_err(|error| task_error(error.into()))?;
            (selection, active_covered)
        };

        let StoreBatchSelection { batch, items } = selection;
        if items.len() > MAX_ALL_MATCH_CANDIDATES
            || batch
                .search_stats
                .as_ref()
                .and_then(|stats| stats.matched_count)
                .is_some_and(|matched| matched > MAX_ALL_MATCH_CANDIDATES as u64)
        {
            return Err(over_ceiling_error());
        }

        let candidate_id_set: HashSet<&str> =
            items.iter().map(|item| item.item_id.as_str()).collect();
        for excluded_id in &exclusion_set {
            if !candidate_id_set.contains(excluded_id.as_str()) {
                return Err(TypedError {
                    code: "V3_TASK_SELECTION_INVALID".to_owned(),
                    message_zh: "全选排除项不在当前检索批次中".to_owned(),
                    retryable: false,
                    needs_account: None,
                    needs_user_confirmation: false,
                });
            }
        }

        // Classify every predicate-matched item BEFORE exclusions: the
        // membership digest freezes the batch + predicate selection, while
        // exclusions are a per-request skip policy (intact files the
        // precheck verified, or items the user removed). Growing the
        // exclusion set after the preview must therefore never read as
        // "the selection changed" (Blocker-1).
        let mut batch_matched_ids = Vec::new();
        let mut batch_admissible_items = Vec::new();
        let mut batch_skipped_active_items = Vec::new();
        let mut batch_rejected_ids = Vec::new();
        let mut orbit_directions = BTreeSet::new();

        for item in items {
            if !matches_selection_predicate(&item, &canonical_predicate) {
                continue;
            }
            batch_matched_ids.push(item.item_id.clone());
            if let Some(dir) = extract_item_orbit_direction(&item) {
                orbit_directions.insert(dir);
            }
            if !is_candidate_downloadable(&item) {
                batch_rejected_ids.push(item.item_id.clone());
            } else if active_covered.contains(item.item_id.as_str()) {
                batch_skipped_active_items.push(item);
            } else {
                batch_admissible_items.push(item);
            }
        }

        // The request's exclusions only narrow the final selection.
        let matched_ids: Vec<String> = batch_matched_ids
            .iter()
            .filter(|id| !exclusion_set.contains(id.as_str()))
            .cloned()
            .collect();
        let admissible_items: Vec<SnapshotItem> = batch_admissible_items
            .iter()
            .filter(|item| !exclusion_set.contains(item.item_id.as_str()))
            .cloned()
            .collect();
        let skipped_active_items: Vec<SnapshotItem> = batch_skipped_active_items
            .iter()
            .filter(|item| !exclusion_set.contains(item.item_id.as_str()))
            .cloned()
            .collect();

        let matched_count = matched_ids.len();
        let admissible_count = admissible_items.len();
        let skipped_active_count = skipped_active_items.len();
        let rejected_count = batch_rejected_ids.len();

        // Nothing to download only when the batch matched nothing at all,
        // or matched nothing downloadable AND the user excluded nothing:
        // exclusions legitimately removing the whole selection is the
        // "all intact files skipped" outcome, not an error.
        if batch_matched_ids.is_empty()
            || (batch_admissible_items.is_empty()
                && batch_skipped_active_items.is_empty()
                && exclusions.is_empty())
        {
            return Err(TypedError {
                code: "V3_TASK_SELECTION_INVALID".to_owned(),
                message_zh: "没有符合条件的可下载产品".to_owned(),
                retryable: false,
                needs_account: None,
                needs_user_confirmation: false,
            });
        }

        let size_reference_items = if !batch_admissible_items.is_empty() {
            &batch_admissible_items
        } else {
            &batch_skipped_active_items
        };
        let mut known_bytes = 0_u64;
        let mut unknown_size_count = 0_usize;
        for item in size_reference_items {
            match extract_item_size_bytes(item) {
                Some(bytes) => {
                    known_bytes = known_bytes.saturating_add(bytes);
                }
                None => {
                    unknown_size_count += 1;
                }
            }
        }

        let digest_payload = serde_json::json!({
            "batch_id": batch_id,
            "revision": revision,
            "predicate_version": predicate_version,
            "predicate": &canonical_predicate,
            "matched_ids": &batch_matched_ids,
            "admissible_ids": &batch_admissible_items
                .iter()
                .map(|item| item.item_id.as_str())
                .collect::<Vec<_>>(),
            "skipped_active_ids": &batch_skipped_active_items
                .iter()
                .map(|item| item.item_id.as_str())
                .collect::<Vec<_>>(),
            "rejected_ids": &batch_rejected_ids,
        });
        let digest_bytes =
            Sha256::digest(serde_json::to_vec(&digest_payload).expect("canonical JSON serializes"));
        let membership_digest = format!("{digest_bytes:x}");

        let mut track_counts: BTreeMap<(u32, Option<String>), (usize, usize)> = BTreeMap::new();
        for item in &admissible_items {
            if let Some(relative_orbit) =
                extract_u32_field(item, &["relative_orbit", "track"]).filter(|&orbit| orbit > 0)
            {
                let pass_direction =
                    extract_item_orbit_direction(item).map(|dir| dir.to_ascii_uppercase());
                let entry = track_counts
                    .entry((relative_orbit, pass_direction))
                    .or_insert((0, 0));
                entry.0 += 1;
                entry.1 += 1;
            }
        }
        for item in &skipped_active_items {
            if let Some(relative_orbit) =
                extract_u32_field(item, &["relative_orbit", "track"]).filter(|&orbit| orbit > 0)
            {
                let pass_direction =
                    extract_item_orbit_direction(item).map(|dir| dir.to_ascii_uppercase());
                let entry = track_counts
                    .entry((relative_orbit, pass_direction))
                    .or_insert((0, 0));
                entry.0 += 1;
            }
        }
        let mut track_summaries: Vec<BatchAllMatchTrackSummary> = track_counts
            .into_iter()
            .map(
                |((relative_orbit, pass_direction), (count, admissible_count))| {
                    BatchAllMatchTrackSummary {
                        relative_orbit,
                        pass_direction,
                        count,
                        admissible_count,
                    }
                },
            )
            .collect();
        track_summaries.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then_with(|| a.relative_orbit.cmp(&b.relative_orbit))
                .then_with(|| a.pass_direction.cmp(&b.pass_direction))
        });

        let mut companion_bboxes = Vec::new();
        let mut companion_dates_set = BTreeSet::new();
        let mut s1_burst_items = Vec::new();
        for item in &admissible_items {
            let item_bbox = extract_snapshot_item_bbox(item);
            if let Some(bbox) = item_bbox {
                companion_bboxes.push(bbox);
            }
            let acq_dt = item
                .acquisition_datetime
                .as_deref()
                .or_else(|| {
                    item.metadata
                        .get("acquisition_datetime")
                        .and_then(serde_json::Value::as_str)
                })
                .or_else(|| {
                    item.payload
                        .get("acquisition_datetime")
                        .and_then(serde_json::Value::as_str)
                })
                .map(str::trim)
                .filter(|v| !v.is_empty());
            if let Some(dt) = acq_dt {
                if dt.len() >= 10 {
                    companion_dates_set.insert(dt[..10].to_owned());
                }
            }
            let is_s1_burst = item.provider_id == "asf.catalog"
                && item
                    .metadata
                    .get("dataset")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|d| d.eq_ignore_ascii_case("SLC-BURST"));
            if is_s1_burst {
                let scene_id = item
                    .metadata
                    .get("product_id")
                    .and_then(serde_json::Value::as_str)
                    .or_else(|| {
                        item.metadata
                            .get("scene_id")
                            .and_then(serde_json::Value::as_str)
                    })
                    .or_else(|| {
                        item.payload
                            .get("scene_id")
                            .and_then(serde_json::Value::as_str)
                    })
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .unwrap_or(item.display_name.as_str())
                    .to_owned();
                let burst_obj = item
                    .metadata
                    .get("burst")
                    .and_then(serde_json::Value::as_object);
                let relative_orbit =
                    extract_u32_field(item, &["relative_orbit", "track"]).filter(|&o| o > 0);
                let pass_direction =
                    extract_item_orbit_direction(item).map(|dir| dir.to_ascii_uppercase());
                let polarization = item
                    .metadata
                    .get("polarization")
                    .and_then(serde_json::Value::as_str)
                    .or_else(|| {
                        burst_obj
                            .and_then(|b| b.get("polarization"))
                            .and_then(serde_json::Value::as_str)
                    })
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty());
                let subswath = item
                    .metadata
                    .get("subswath")
                    .and_then(serde_json::Value::as_str)
                    .or_else(|| {
                        burst_obj
                            .and_then(|b| b.get("subswath"))
                            .and_then(serde_json::Value::as_str)
                    })
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty());
                let platform = item
                    .metadata
                    .get("platform")
                    .and_then(serde_json::Value::as_str)
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty());
                s1_burst_items.push(BatchAllMatchBurstSummary {
                    item_id: item.item_id.clone(),
                    scene_id,
                    acquisition_datetime: acq_dt.map(ToOwned::to_owned),
                    relative_orbit,
                    pass_direction,
                    polarization,
                    subswath,
                    platform,
                    bbox: item_bbox,
                });
            }
        }

        let companion_union_bbox = union_wrapped_bboxes(companion_bboxes);
        let preview = BatchAllMatchPreview {
            batch_id: batch_id.to_owned(),
            revision,
            predicate_version,
            matched_count,
            admissible_count,
            skipped_active_count,
            rejected_count,
            known_bytes,
            unknown_size_count,
            membership_digest,
            orbit_directions: orbit_directions.into_iter().collect(),
            track_summaries,
            companion_union_bbox,
            companion_dates: companion_dates_set.into_iter().collect(),
            s1_burst_items,
        };

        Ok(AllMatchEvaluation {
            batch,
            preview,
            admissible_items,
            skipped_active_items,
            active_covered,
        })
    }

    fn expand_unified_landsat_selection(
        &self,
        batch: &FrozenSearchBatch,
        selected_products: &[SnapshotItem],
    ) -> Result<Option<Vec<SnapshotItem>>, ApplicationServiceError> {
        let contains_mpc_landsat = selected_products.iter().any(|item| {
            item.provider_id == insar_provider::catalog::MPC_LANDSAT_PROVIDER_ID
                && item
                    .metadata
                    .get("logical_dataset")
                    .and_then(serde_json::Value::as_str)
                    == Some(crate::LANDSAT_C2_L2_LOGICAL_DATASET)
                && item.execution_policy.is_none()
        });
        if !contains_mpc_landsat {
            return Ok(None);
        }
        if self
            .dispatcher_handle()?
            .catalogue_route_use()
            .map_err(ApplicationServiceError::Provider)?
            != crate::RouteUse::Production
        {
            return Err(ApplicationServiceError::LandsatAssetEvidenceInvalid);
        }
        let mut evidence_batch = batch.clone();
        evidence_batch.candidates = selected_products.to_vec();
        let cancelled = std::sync::atomic::AtomicBool::new(false);
        let mut expanded = Vec::new();
        for chunk in selected_products.chunks(2) {
            let outcomes = std::thread::scope(|scope| {
                let handles = chunk
                    .iter()
                    .map(|item| {
                        let evidence_batch = &evidence_batch;
                        let cancelled = &cancelled;
                        scope.spawn(move || {
                            let evidence =
                                crate::frozen_landsat_scene_evidence(evidence_batch, 1, item)?;
                            Ok::<Vec<SnapshotItem>, ApplicationServiceError>(
                                self.prepare_landsat_asset_items(&evidence, item, &[], cancelled)?
                                    .items,
                            )
                        })
                    })
                    .collect::<Vec<_>>();
                handles
                    .into_iter()
                    .map(|handle| {
                        handle
                            .join()
                            .map_err(|_| ApplicationServiceError::RuntimeInitialization)?
                    })
                    .collect::<Result<Vec<_>, _>>()
            })?;
            for scene_items in outcomes {
                expanded.extend(scene_items);
            }
        }
        if expanded.is_empty() {
            return Err(ApplicationServiceError::LandsatAssetEvidenceInvalid);
        }
        let unique_ids = expanded
            .iter()
            .map(|item| item.item_id.as_str())
            .collect::<BTreeSet<_>>();
        let unique_names = expanded
            .iter()
            .map(|item| item.display_name.to_ascii_lowercase())
            .collect::<BTreeSet<_>>();
        if unique_ids.len() != expanded.len() || unique_names.len() != expanded.len() {
            return Err(ApplicationServiceError::LandsatAssetEvidenceInvalid);
        }
        // Prioritize lightweight scene metadata files (MTL.txt, MTL.xml, ANG.txt)
        // ahead of multi-megabyte GeoTIFF bands while preserving relative order.
        expanded.sort_by_key(|item| {
            !matches!(
                item.asset_access.as_ref().map(|access| &access.role),
                Some(insar_core::AssetRole::Metadata)
            )
        });
        Ok(Some(expanded))
    }
}

struct AllMatchEvaluation {
    batch: FrozenSearchBatch,
    preview: BatchAllMatchPreview,
    admissible_items: Vec<SnapshotItem>,
    skipped_active_items: Vec<SnapshotItem>,
    active_covered: HashSet<String>,
}

fn over_ceiling_error() -> TypedError {
    TypedError {
        code: "V3_TASK_OVER_CEILING".to_owned(),
        message_zh: "匹配结果超过 10,000 景安全上限，请缩小范围或时间段后重试".to_owned(),
        retryable: false,
        needs_account: None,
        needs_user_confirmation: false,
    }
}

fn normalize_optional_scalar(
    value: &Option<String>,
    field: &str,
) -> Result<Option<String>, TypedError> {
    let Some(raw) = value.as_deref() else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > 128 || trimmed.chars().any(char::is_control) {
        return Err(invalid(&format!("全选过滤条件 {field} 格式无效")));
    }
    Ok(Some(trimmed.to_owned()))
}

fn normalize_selection_predicate(
    predicate: &BatchSelectionPredicate,
) -> Result<BatchSelectionPredicate, TypedError> {
    let orbit_direction =
        match normalize_optional_scalar(&predicate.orbit_direction, "orbit_direction")? {
            Some(raw) => {
                let lower = raw.to_ascii_lowercase();
                if lower == "all" {
                    None
                } else if lower == "ascending" || lower == "asc" {
                    Some("ascending".to_owned())
                } else if lower == "descending" || lower == "desc" {
                    Some("descending".to_owned())
                } else {
                    return Err(invalid("全选轨道方向过滤条件无效"));
                }
            }
            None => None,
        };
    Ok(BatchSelectionPredicate {
        orbit_direction,
        platform: normalize_optional_scalar(&predicate.platform, "platform")?,
        product_type: normalize_optional_scalar(&predicate.product_type, "product_type")?,
        beam_mode: normalize_optional_scalar(&predicate.beam_mode, "beam_mode")?,
        polarization: normalize_optional_scalar(&predicate.polarization, "polarization")?,
        relative_orbit: predicate.relative_orbit,
        frame: predicate.frame,
        text_query: normalize_optional_scalar(&predicate.text_query, "text_query")?,
    })
}

fn item_properties(item: &SnapshotItem) -> Option<&serde_json::Map<String, serde_json::Value>> {
    item.metadata
        .get("properties")
        .and_then(serde_json::Value::as_object)
}

fn extract_string_field<'a>(item: &'a SnapshotItem, keys: &[&str]) -> Option<&'a str> {
    let props = item_properties(item);
    for key in keys {
        if let Some(val) = item
            .metadata
            .get(*key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(val);
        }
        if let Some(val) = item
            .payload
            .get(*key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(val);
        }
        if let Some(val) = props
            .and_then(|p| p.get(*key))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(val);
        }
    }
    None
}

fn parse_u32_value(value: &serde_json::Value) -> Option<u32> {
    if let Some(num) = value.as_u64() {
        return u32::try_from(num).ok();
    }
    if let Some(text) = value.as_str() {
        let trimmed = text.trim();
        if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
            return trimmed.parse::<u32>().ok();
        }
    }
    None
}

fn extract_u32_field(item: &SnapshotItem, keys: &[&str]) -> Option<u32> {
    let props = item_properties(item);
    for key in keys {
        if let Some(val) = item.metadata.get(*key).and_then(parse_u32_value) {
            return Some(val);
        }
        if let Some(val) = item.payload.get(*key).and_then(parse_u32_value) {
            return Some(val);
        }
        if let Some(val) = props.and_then(|p| p.get(*key)).and_then(parse_u32_value) {
            return Some(val);
        }
    }
    None
}

fn extract_item_orbit_direction(item: &SnapshotItem) -> Option<String> {
    let raw = extract_string_field(item, &["flight_direction", "orbit_direction"])?;
    let lower = raw.to_ascii_lowercase();
    if lower.contains("asc") {
        Some("ascending".to_owned())
    } else if lower.contains("desc") {
        Some("descending".to_owned())
    } else {
        None
    }
}

/// Derives the canonical Sentinel-1 Burst scene identifier from frozen metadata
/// without mutating `item.display_name` (which execution policy pins to the
/// on-disk asset basename such as `3.tiff` / `3.xml`).
pub(crate) fn canonical_burst_scene_name(item: &SnapshotItem) -> Option<&str> {
    let is_burst = item
        .metadata
        .get("dataset")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|dataset| dataset.eq_ignore_ascii_case("SLC-BURST"))
        || item
            .metadata
            .get("product_family")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|family| family.eq_ignore_ascii_case("BURST"));
    if !is_burst {
        return None;
    }
    let is_bare_asset = |value: &str| {
        let lower = value.to_ascii_lowercase();
        let Some((stem, _ext)) = lower.rsplit_once('.') else {
            return false;
        };
        (lower.ends_with(".tiff") || lower.ends_with(".tif") || lower.ends_with(".xml"))
            && !stem.is_empty()
            && stem.len() <= 16
            && stem
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    };
    for key in ["product_id", "scene_id"] {
        if let Some(value) = item
            .metadata
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty() && !is_bare_asset(value))
        {
            return Some(value);
        }
    }
    if let Some(source_id) = item
        .metadata
        .get("source_item_id")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .and_then(|value| value.strip_prefix("ASF::SLC-BURST::"))
        .map(str::trim)
        .filter(|value| !value.is_empty() && !is_bare_asset(value))
    {
        return Some(source_id);
    }
    item.metadata
        .get("provider_product_id")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty() && !is_bare_asset(value))
}

pub(crate) fn extract_geojson_value_bbox(value: &serde_json::Value) -> Option<[f64; 4]> {
    let mut west = f64::INFINITY;
    let mut south = f64::INFINITY;
    let mut east = f64::NEG_INFINITY;
    let mut north = f64::NEG_INFINITY;
    fn walk(
        coords: &serde_json::Value,
        west: &mut f64,
        south: &mut f64,
        east: &mut f64,
        north: &mut f64,
    ) {
        let Some(arr) = coords.as_array() else {
            return;
        };
        if arr.len() >= 2 && arr[0].is_number() && arr[1].is_number() {
            if let (Some(lon), Some(lat)) = (arr[0].as_f64(), arr[1].as_f64()) {
                if lon.is_finite() && lat.is_finite() {
                    *west = (*west).min(lon);
                    *east = (*east).max(lon);
                    *south = (*south).min(lat);
                    *north = (*north).max(lat);
                }
            }
            return;
        }
        for child in arr {
            walk(child, west, south, east, north);
        }
    }
    if let Some(coords) = value.get("coordinates") {
        walk(coords, &mut west, &mut south, &mut east, &mut north);
    } else if let Some(geom) = value.get("geometry") {
        return extract_geojson_value_bbox(geom);
    } else if let Some(geoms) = value
        .get("geometries")
        .and_then(serde_json::Value::as_array)
    {
        for g in geoms {
            if let Some([w, s, e, n]) = extract_geojson_value_bbox(g) {
                west = west.min(w);
                south = south.min(s);
                east = east.max(e);
                north = north.max(n);
            }
        }
    }
    if west.is_finite()
        && south.is_finite()
        && east.is_finite()
        && north.is_finite()
        && west < east
        && south < north
    {
        Some([west, south, east, north])
    } else {
        None
    }
}

pub(crate) fn extract_bbox_value(value: &serde_json::Value) -> Option<[f64; 4]> {
    if let Some(arr) = value.as_array() {
        if arr.len() == 4 {
            let w = arr[0].as_f64()?;
            let s = arr[1].as_f64()?;
            let e = arr[2].as_f64()?;
            let n = arr[3].as_f64()?;
            if [w, s, e, n].into_iter().all(f64::is_finite) && w < e && s < n {
                return Some([w, s, e, n]);
            }
        }
    } else if let Some(obj) = value.as_object() {
        let w = obj.get("west").and_then(serde_json::Value::as_f64)?;
        let s = obj.get("south").and_then(serde_json::Value::as_f64)?;
        let e = obj.get("east").and_then(serde_json::Value::as_f64)?;
        let n = obj.get("north").and_then(serde_json::Value::as_f64)?;
        if [w, s, e, n].into_iter().all(f64::is_finite) && w < e && s < n {
            return Some([w, s, e, n]);
        }
    }
    None
}

pub(crate) fn extract_snapshot_item_bbox(item: &SnapshotItem) -> Option<[f64; 4]> {
    if let Some(fp) = item.footprint_geojson.as_ref() {
        if let Some(bbox) = extract_geojson_bbox(fp) {
            return Some(bbox);
        }
    }
    if let Some(bbox) = item.metadata.get("bbox").and_then(extract_bbox_value) {
        return Some(bbox);
    }
    if let Some(bbox) = item.payload.get("bbox").and_then(extract_bbox_value) {
        return Some(bbox);
    }
    None
}

pub(crate) fn matches_selection_predicate(
    item: &SnapshotItem,
    predicate: &BatchSelectionPredicate,
) -> bool {
    if let Some(expected_dir) = predicate.orbit_direction.as_deref() {
        if extract_item_orbit_direction(item).as_deref() != Some(expected_dir) {
            return false;
        }
    }
    if let Some(expected_platform) = predicate.platform.as_deref() {
        let actual = extract_string_field(item, &["platform", "spacecraft"])
            .unwrap_or(item.provider_id.as_str());
        if !actual.eq_ignore_ascii_case(expected_platform)
            && !item
                .display_name
                .to_ascii_uppercase()
                .starts_with(&expected_platform.to_ascii_uppercase())
        {
            return false;
        }
    }
    if let Some(expected_product_type) = predicate.product_type.as_deref() {
        let Some(actual) = extract_string_field(item, &["product_type"]) else {
            return false;
        };
        if !actual.eq_ignore_ascii_case(expected_product_type) {
            return false;
        }
    }
    if let Some(expected_beam) = predicate.beam_mode.as_deref() {
        let Some(actual) = extract_string_field(item, &["beam_mode"]) else {
            return false;
        };
        if !actual.eq_ignore_ascii_case(expected_beam) {
            return false;
        }
    }
    if let Some(expected_pol) = predicate.polarization.as_deref() {
        let Some(actual) = extract_string_field(item, &["polarization"]) else {
            return false;
        };
        if !actual.eq_ignore_ascii_case(expected_pol) {
            return false;
        }
    }
    if let Some(expected_orbit) = predicate.relative_orbit {
        if extract_u32_field(item, &["relative_orbit", "track"]) != Some(expected_orbit) {
            return false;
        }
    }
    if let Some(expected_frame) = predicate.frame {
        if extract_u32_field(item, &["frame"]) != Some(expected_frame) {
            return false;
        }
    }
    if let Some(query) = predicate.text_query.as_deref() {
        let q = query.to_ascii_lowercase();
        let in_id = item.item_id.to_ascii_lowercase().contains(&q);
        let in_name = item.display_name.to_ascii_lowercase().contains(&q);
        let in_burst = canonical_burst_scene_name(item)
            .is_some_and(|name| name.to_ascii_lowercase().contains(&q));
        if !in_id && !in_name && !in_burst {
            return false;
        }
    }
    true
}

fn is_candidate_downloadable(item: &SnapshotItem) -> bool {
    if item
        .metadata
        .get("delivery_policy")
        .and_then(serde_json::Value::as_str)
        == Some("search_only")
        || item
            .metadata
            .get("search_only")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        || item
            .metadata
            .get("downloadable")
            .and_then(serde_json::Value::as_bool)
            == Some(false)
    {
        return false;
    }
    if item.provider_id == "asf.catalog"
        && item
            .metadata
            .get("dataset")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|dataset| dataset.eq_ignore_ascii_case("SLC-BURST"))
    {
        return crate::expand_unified_burst_selection(&[item])
            .ok()
            .flatten()
            .is_some_and(|expanded| !expanded.is_empty());
    }
    true
}

fn parse_u64_size(value: &serde_json::Value) -> Option<u64> {
    if let Some(num) = value.as_u64() {
        return Some(num);
    }
    if let Some(num) = value.as_i64() {
        return u64::try_from(num).ok();
    }
    if let Some(text) = value.as_str() {
        let trimmed = text.trim();
        if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
            return trimmed.parse::<u64>().ok();
        }
    }
    None
}

fn extract_item_size_bytes(item: &SnapshotItem) -> Option<u64> {
    if let Some(expected) = item
        .asset_access
        .as_ref()
        .and_then(|access| access.expected_size_bytes)
    {
        return Some(expected);
    }
    for key in ["size_bytes", "file_size_remote"] {
        if let Some(size) = item.metadata.get(key).and_then(parse_u64_size) {
            return Some(size);
        }
        if let Some(size) = item.payload.get(key).and_then(parse_u64_size) {
            return Some(size);
        }
    }
    for assets in [item.metadata.get("assets"), item.payload.get("assets")]
        .into_iter()
        .flatten()
    {
        if let Some(arr) = assets.as_array() {
            for entry in arr {
                if let Some(size) = entry
                    .as_object()
                    .and_then(|obj| obj.get("size_bytes"))
                    .and_then(parse_u64_size)
                {
                    return Some(size);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod archive_tests {
    use super::{archive_failed_candidates, auto_archive_candidate, task_error};
    use insar_core::TaskLifecycleStatus;

    #[test]
    fn auto_archive_matches_the_legacy_terminal_set_and_nisar_exclusion() {
        use TaskLifecycleStatus::*;
        for (status, plain, nisar) in [
            (Completed, true, true),
            (Cancelled, true, true),
            (Failed, true, false),
            (Interrupted, true, false),
            (Queued, false, false),
            (Running, false, false),
            (Paused, false, false),
        ] {
            assert_eq!(auto_archive_candidate(&status, None), plain, "{status:?}");
            assert_eq!(
                auto_archive_candidate(&status, Some("nisar_subset")),
                nisar,
                "nisar {status:?}"
            );
        }
    }
    use crate::ApplicationServiceError;
    use insar_core::ContractError;
    use insar_store::StoreError;

    #[test]
    fn concurrent_archive_conflicts_do_not_fail_the_whole_overview() {
        let mut visited = Vec::new();
        let failures = ["revision", "gacos", "already", "next"].map(|id| (id.to_owned(), 2));
        archive_failed_candidates(failures, |request| {
            visited.push(request.task_id.clone());
            match request.task_id.as_str() {
                "revision" => Err(StoreError::RevisionConflict),
                "gacos" => Err(StoreError::GacosSubmissionInFlight),
                "already" => Err(StoreError::AlreadyExists),
                _ => Ok(()),
            }
        })
        .expect("skippable races leave later tasks readable");
        assert_eq!(visited, ["revision", "gacos", "already", "next"]);
    }

    #[test]
    fn archive_conflicts_are_skipped_but_other_store_errors_propagate() {
        let errors = [
            (StoreError::GacosSubmissionInFlight, true),
            (StoreError::AlreadyExists, true),
            (StoreError::RevisionConflict, true),
            (StoreError::NotFound, false),
        ];
        for (error, should_succeed) in errors {
            let mut error = Some(error);
            let result =
                archive_failed_candidates([("task".to_owned(), 1)], |_| Err(error.take().unwrap()));
            assert_eq!(result.is_ok(), should_succeed);
        }
    }

    #[test]
    fn task_error_preserves_specific_earthdata_credential_reason() {
        let error = task_error(ApplicationServiceError::AccountLoginRequired {
            provider: "Earthdata",
        });
        assert_eq!(error.code, "EARTHDATA_ACCOUNT_LOGIN_REQUIRED");
        assert_eq!(
            error.message_zh,
            "未配置 NASA Earthdata 账号凭据，请先在设置中登录或配置 Earthdata 账号后再重试"
        );
        assert_eq!(error.needs_account, Some(insar_core::AccountId::Earthdata));
        assert!(!error.retryable);
    }

    #[test]
    fn task_error_preserves_code_and_distinguishes_common_categories() {
        for (error, fragment, retryable) in [
            (
                ApplicationServiceError::from(StoreError::RevisionConflict),
                "修订",
                false,
            ),
            (
                ApplicationServiceError::from(StoreError::NotFound),
                "不存在",
                false,
            ),
            (
                ApplicationServiceError::from(StoreError::AlreadyExists),
                "已存在",
                false,
            ),
            (
                ApplicationServiceError::Provider(
                    ContractError::new(
                        "CATALOGUE_TRANSPORT_FAILURE",
                        "fixture",
                        serde_json::Map::new(),
                    )
                    .unwrap(),
                ),
                "网络",
                true,
            ),
        ] {
            let typed = task_error(error);
            assert!(typed.message_zh.contains(fragment));
            assert_eq!(typed.retryable, retryable);
        }
    }
}

#[cfg(test)]
mod storage_probe_tests {
    use super::{probe_storage_root_with, ProbeCleanup, PROBE_CLEANUP};
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    fn temp_root(label: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("storage-probe-{label}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn probes(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".eostage-write-probe-")
            })
            .collect()
    }

    fn denied(_: &Path) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::PermissionDenied))
    }

    #[test]
    fn a_file_probe_that_cannot_be_removed_refuses_the_root() {
        let root = temp_root("file");
        let error = probe_storage_root_with(
            &root,
            ProbeCleanup {
                remove_file: denied,
                ..PROBE_CLEANUP
            },
        )
        .expect_err("an undeletable probe refuses the root");
        assert_eq!(error.code, "STORAGE_ROOT_NOT_WRITABLE");
        assert!(!error.retryable);
        // Windows opens the probe delete-on-close, so even this path leaves nothing.
        #[cfg(windows)]
        assert!(probes(&root).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_directory_probe_that_cannot_be_removed_refuses_the_root() {
        let root = temp_root("dir");
        let error = probe_storage_root_with(
            &root.join("missing").join("downloads"),
            ProbeCleanup {
                remove_dir: denied,
                ..PROBE_CLEANUP
            },
        )
        .expect_err("an undeletable probe refuses the root");
        assert_eq!(error.code, "STORAGE_ROOT_NOT_WRITABLE");
        assert_eq!(probes(&root).len(), 1, "the failing removal left the probe");
        let _ = fs::remove_dir_all(&root);
    }

    static TRANSIENT_CALLS: AtomicU32 = AtomicU32::new(0);

    fn removed_on_third_attempt(path: &Path) -> io::Result<()> {
        if TRANSIENT_CALLS.fetch_add(1, Ordering::SeqCst) < 2 {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        } else {
            fs::remove_dir(path)
        }
    }

    #[test]
    fn a_transient_removal_failure_is_retried_within_the_bound() {
        let root = temp_root("transient");
        probe_storage_root_with(
            &root.join("missing"),
            ProbeCleanup {
                remove_dir: removed_on_third_attempt,
                ..PROBE_CLEANUP
            },
        )
        .expect("the third attempt removes the probe");
        assert_eq!(TRANSIENT_CALLS.load(Ordering::SeqCst), 3);
        assert!(probes(&root).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_real_cleanup_leaves_no_file_or_directory_probe() {
        let root = temp_root("real");
        probe_storage_root_with(&root, PROBE_CLEANUP).expect("writable root");
        probe_storage_root_with(&root.join("missing"), PROBE_CLEANUP).expect("creatable root");
        assert!(probes(&root).is_empty());
        assert!(!root.join("missing").exists());
        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod all_match_tests {
    use super::*;
    use crate::{ApplicationService, ApplicationServiceConfig};
    use insar_core::{
        AsfRemoteSearchRequest, AsfRemoteSearchResponse, DownloadItemProgress, DownloadItemResult,
        DownloadOutcome, FrozenSearchStats, ProviderResult, SearchWorkbenchState,
        StoreSearchBatchRequest,
    };
    use insar_download::{DownloadWork, DownloadWorker, WorkerControl};
    use insar_service::LiveAsfSearch;
    use serde_json::{json, Map, Value};
    use std::sync::Arc;

    struct EmptySearch;
    impl LiveAsfSearch for EmptySearch {
        fn search(
            &self,
            _: &AsfRemoteSearchRequest,
            _: &(dyn Fn() -> bool + Sync),
        ) -> ProviderResult<AsfRemoteSearchResponse> {
            unreachable!()
        }
    }

    struct HoldingWorker;
    impl DownloadWorker for HoldingWorker {
        fn execute(
            &self,
            work: DownloadWork,
            control: WorkerControl,
            _: &mut dyn FnMut(DownloadItemProgress),
        ) -> DownloadItemResult {
            while !control.is_cancelled() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            DownloadItemResult {
                task_id: work.task.task_id,
                item_id: work.item.item_id,
                outcome: DownloadOutcome::Cancelled,
                destination: work.task.output_root,
                bytes_written: 0,
                attempt_count: 1,
                failure: None,
                finished_at: "2026-11-05T00:00:00Z".to_owned(),
            }
        }
    }

    struct AllowPreflight;
    impl TaskAdmissionPreflight for AllowPreflight {
        fn check(
            &self,
            _batch: &FrozenSearchBatch,
            _selected_items: &[SnapshotItem],
            _item_ids: &[String],
        ) -> Result<(), TypedError> {
            Ok(())
        }
    }

    fn test_service(path: &Path) -> ApplicationService {
        ApplicationService::with_fixture_business_runtime(
            ApplicationServiceConfig::business_store(path),
            Arc::new(EmptySearch),
            Arc::new(HoldingWorker),
        )
    }

    fn candidate_item(
        index: usize,
        orbit_dir: &str,
        size: Option<u64>,
        search_only: bool,
    ) -> SnapshotItem {
        let mut metadata = Map::from_iter([
            (
                "flight_direction".to_owned(),
                Value::String(orbit_dir.to_owned()),
            ),
            (
                "platform".to_owned(),
                Value::String("Sentinel-1A".to_owned()),
            ),
            (
                "product_type".to_owned(),
                Value::String("GRD_HD".to_owned()),
            ),
            ("beam_mode".to_owned(), Value::String("IW".to_owned())),
            ("polarization".to_owned(), Value::String("VV+VH".to_owned())),
            ("relative_orbit".to_owned(), json!(128)),
            ("frame".to_owned(), json!(498)),
        ]);
        if search_only {
            metadata.insert(
                "delivery_policy".to_owned(),
                Value::String("search_only".to_owned()),
            );
        }
        let mut payload = Map::from_iter([(
            "url".to_owned(),
            Value::String(format!("https://example.invalid/product-{index}.zip")),
        )]);
        if let Some(bytes) = size {
            payload.insert("file_size_remote".to_owned(), json!(bytes));
        }
        SnapshotItem {
            item_id: format!("product-{index}"),
            provider_id: "asf.sentinel1".to_owned(),
            display_name: format!("S1A_IW_GRDH_{index:04}.zip"),
            acquisition_datetime: Some("2026-09-01T00:00:00Z".to_owned()),
            footprint_geojson: None,
            metadata,
            payload,
            asset_access: None,
            execution_policy: None,
        }
    }

    #[test]
    fn all_match_preview_and_admission_accounts_for_320_candidates_exclusions_active_and_rejected()
    {
        let root = std::env::temp_dir().join(format!("all-match-320-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let app = test_service(&root.join("tasks.sqlite3"));

        app.mutate_business_store(|store| {
            // 320 candidates:
            // - 0..310: ascending (index 0, 1 will be in an active task; index 2, 3 are search_only; index 4 will be excluded by user)
            // - 310..320: descending (filtered out by ascending predicate)
            let candidates: Vec<SnapshotItem> = (0..320)
                .map(|idx| {
                    let dir = if idx < 310 { "ASCENDING" } else { "DESCENDING" };
                    let size = if idx % 10 == 0 { None } else { Some(1_000_000) };
                    let search_only = idx == 2 || idx == 3;
                    candidate_item(idx, dir, size, search_only)
                })
                .collect();
            store.save_search_batch(&StoreSearchBatchRequest {
                batch: FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "batch-320".to_owned(),
                    provider_id: "asf.sentinel1".to_owned(),
                    created_at: "2026-11-05T00:00:00Z".to_owned(),
                    aoi_name: "Test AOI".to_owned(),
                    aoi_geojson: None,
                    query: Map::new(),
                    search_stats: None,
                    candidates,
                },
                workbench: SearchWorkbenchState {
                    batch_id: "batch-320".to_owned(),
                    checked_item_ids: Vec::new(),
                    page_index: 0,
                    page_size: 50,
                    revision: 0,
                },
                activate_workbench: true,
            })?;
            // Active task covering product-0 and product-1
            store.create_task(&StoreCreateTaskRequest {
                task_id: "existing-active-task".to_owned(),
                batch_id: "batch-320".to_owned(),
                selected_item_ids: vec!["product-0".to_owned(), "product-1".to_owned()],
                checked_item_ids: vec!["product-0".to_owned(), "product-1".to_owned()],
                page_index: 0,
                page_size: 50,
                output_root: root.join("existing"),
                layout: DownloadLayout::Direct,
                concurrency: 1,
                created_at: "2026-11-05T00:00:01Z".to_owned(),
            })?;
            Ok(())
        })
        .unwrap();

        let predicate = BatchSelectionPredicate {
            orbit_direction: Some("ascending".to_owned()),
            ..BatchSelectionPredicate::default()
        };
        let exclusions = vec!["product-4".to_owned()];

        let preview = app
            .preview_all_match_task(BatchAllMatchPreviewRequest {
                batch_id: "batch-320".to_owned(),
                revision: 0,
                predicate_version: ALL_MATCH_PREDICATE_VERSION_V1,
                predicate: predicate.clone(),
                exclusions: exclusions.clone(),
            })
            .expect("preview succeeds across 320 candidates");

        // 310 ascending - 1 excluded (product-4) = 309 matched
        // Out of 309 matched:
        // - 2 rejected (product-2, product-3)
        // - 2 skipped active (product-0, product-1)
        // - 305 admissible (product-5 .. product-309)
        assert_eq!(preview.matched_count, 309);
        assert_eq!(preview.rejected_count, 2);
        assert_eq!(preview.skipped_active_count, 2);
        assert_eq!(preview.admissible_count, 305);
        assert_eq!(
            preview.admissible_count + preview.skipped_active_count + preview.rejected_count,
            preview.matched_count
        );
        assert_eq!(preview.orbit_directions, vec!["ascending".to_owned()]);
        // In 5..310 (305 items), multiples of 10 are 10, 20, ..., 300 -> 30 items have None size; 275 items have 1_000_000 bytes.
        // known_bytes now sums the FULL matched selection (before exclusions),
        // so the excluded product-4 (index 4, no size) does not shift it, while
        // the two skipped-active items do count.
        assert_eq!(preview.unknown_size_count, 30);
        assert_eq!(preview.known_bytes, 276 * 1_000_000);

        let outcome = app
            .create_all_match_task_with_preflight(
                BatchAllMatchCreateTaskRequest {
                    batch_id: "batch-320".to_owned(),
                    revision: 0,
                    predicate_version: ALL_MATCH_PREDICATE_VERSION_V1,
                    predicate,
                    exclusions,
                    expected_membership_digest: preview.membership_digest.clone(),
                    options: UnifiedCreateTaskOptions {
                        reacquire_requested: false,
                        reconstruct_safe: false,
                        enforce_esd_min_bursts: false,
                        output_root: root.join("downloads"),
                        layout: DownloadLayout::Direct,
                        concurrency: 2,
                        include_precise_orbit: Some(false),
                        group_by_track_subdir: false,
                        extra_s1_esd_bursts: Vec::new(),
                    },
                },
                &AllowPreflight,
            )
            .expect("all-match admission succeeds for >250 items");

        assert!(outcome.task.created);
        assert_eq!(outcome.matched_count, 309);
        assert_eq!(outcome.created_count, 305);
        assert_eq!(outcome.pending_count, 305);
        assert_eq!(outcome.skipped_count, 2);
        assert_eq!(outcome.rejected_count, 2);
        assert_eq!(
            outcome.created_count + outcome.skipped_count + outcome.rejected_count,
            outcome.matched_count
        );

        app.with_business_runtime(|runtime| {
            let store = runtime.store.lock().unwrap();
            let created_task = store.load_task(&outcome.task.task_id)?.unwrap();
            assert_eq!(created_task.runtime.selected_item_ids.len(), 305);
            assert!(!created_task
                .runtime
                .selected_item_ids
                .contains(&"product-0".to_owned()));
            assert!(!created_task
                .runtime
                .selected_item_ids
                .contains(&"product-2".to_owned()));
            assert!(!created_task
                .runtime
                .selected_item_ids
                .contains(&"product-4".to_owned()));
            assert!(created_task
                .runtime
                .selected_item_ids
                .contains(&"product-309".to_owned()));
            Ok(())
        })
        .unwrap();

        let _ = app.shutdown();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn all_match_refuses_over_ceiling_and_stale_digest() {
        let root = std::env::temp_dir().join(format!("all-match-guards-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let app = test_service(&root.join("tasks.sqlite3"));

        app.mutate_business_store(|store| {
            store.save_search_batch(&StoreSearchBatchRequest {
                batch: FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "batch-over-cap".to_owned(),
                    provider_id: "asf.sentinel1".to_owned(),
                    created_at: "2026-11-05T00:00:00Z".to_owned(),
                    aoi_name: "Test AOI".to_owned(),
                    aoi_geojson: None,
                    query: Map::new(),
                    search_stats: Some(FrozenSearchStats {
                        matched_count: Some(10_001),
                        fetched_record_count: Some(2),
                        mapped_record_count: Some(2),
                        provider_returned_count: 2,
                        frozen_candidate_count: 2,
                        truncated: true,
                        source: "ASF".to_owned(),
                        source_attempts: Vec::new(),
                    }),
                    candidates: vec![
                        candidate_item(0, "ASCENDING", Some(100), false),
                        candidate_item(1, "ASCENDING", Some(100), false),
                    ],
                },
                workbench: SearchWorkbenchState {
                    batch_id: "batch-over-cap".to_owned(),
                    checked_item_ids: Vec::new(),
                    page_index: 0,
                    page_size: 50,
                    revision: 0,
                },
                activate_workbench: true,
            })?;
            store.save_search_batch(&StoreSearchBatchRequest {
                batch: FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "batch-normal".to_owned(),
                    provider_id: "asf.sentinel1".to_owned(),
                    created_at: "2026-11-05T00:00:00Z".to_owned(),
                    aoi_name: "Test AOI".to_owned(),
                    aoi_geojson: None,
                    query: Map::new(),
                    search_stats: None,
                    candidates: vec![
                        candidate_item(0, "ASCENDING", Some(100), false),
                        candidate_item(1, "ASCENDING", Some(100), false),
                    ],
                },
                workbench: SearchWorkbenchState {
                    batch_id: "batch-normal".to_owned(),
                    checked_item_ids: Vec::new(),
                    page_index: 0,
                    page_size: 50,
                    revision: 0,
                },
                activate_workbench: true,
            })?;
            Ok(())
        })
        .unwrap();

        let over_err = app
            .preview_all_match_task(BatchAllMatchPreviewRequest {
                batch_id: "batch-over-cap".to_owned(),
                revision: 0,
                predicate_version: ALL_MATCH_PREDICATE_VERSION_V1,
                predicate: BatchSelectionPredicate::default(),
                exclusions: Vec::new(),
            })
            .expect_err("over 10,000 matched count must be refused");
        assert_eq!(over_err.code, "V3_TASK_OVER_CEILING");

        let stale_err = app
            .create_all_match_task_with_preflight(
                BatchAllMatchCreateTaskRequest {
                    batch_id: "batch-normal".to_owned(),
                    revision: 0,
                    predicate_version: ALL_MATCH_PREDICATE_VERSION_V1,
                    predicate: BatchSelectionPredicate::default(),
                    exclusions: Vec::new(),
                    expected_membership_digest: "stale-digest".to_owned(),
                    options: UnifiedCreateTaskOptions {
                        reacquire_requested: false,
                        reconstruct_safe: false,
                        enforce_esd_min_bursts: false,
                        output_root: root.join("downloads"),
                        layout: DownloadLayout::Direct,
                        concurrency: 2,
                        include_precise_orbit: Some(false),
                        group_by_track_subdir: false,
                        extra_s1_esd_bursts: Vec::new(),
                    },
                },
                &AllowPreflight,
            )
            .expect_err("mismatched digest must be refused");
        assert_eq!(stale_err.code, "V3_TASK_SELECTION_CHANGED");

        let _ = app.shutdown();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn refuse_resume_on_low_disk_allows_unknown_task_and_fails_closed_on_store_error() {
        let probe = default_free_space_probe();
        let no_store = ApplicationService::new(ApplicationServiceConfig::liveness_only());
        let store_err = no_store
            .refuse_resume_on_low_disk("task-missing", probe.as_ref())
            .expect_err("unavailable store must fail closed rather than bypass disk check");
        assert!(matches!(
            store_err,
            ApplicationServiceError::StorePathRequired | ApplicationServiceError::StoreNotReady
        ));

        let root = std::env::temp_dir().join(format!(
            "insar-disk-resume-unknown-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let db_path = root.join("tasks.sqlite3");
        let _store = insar_store::TaskStore::open(&db_path).unwrap();
        let app = ApplicationService::new(ApplicationServiceConfig::business_store(&db_path));
        app.refuse_resume_on_low_disk("task-does-not-exist", probe.as_ref())
            .expect("missing task must return Ok(()) so caller reaches canonical NotFound");
        let conn2 = rusqlite::Connection::open(&db_path).unwrap();
        conn2
            .execute_batch("PRAGMA foreign_keys = OFF; DROP TABLE task_tombstones;")
            .unwrap();
        drop(conn2);
        let db_err = app
            .refuse_resume_on_low_disk("task-does-not-exist", probe.as_ref())
            .expect_err(
                "SQLite error on task_tombstones table must propagate instead of bypassing disk check",
            );
        assert!(matches!(db_err, ApplicationServiceError::Store(_)));
        let _ = app.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn task_delete_history_still_rejects_normal_paused_download_task() {
        let root =
            std::env::temp_dir().join(format!("normal-paused-delete-guard-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let app = test_service(&root.join("tasks.sqlite3"));

        app.mutate_business_store(|store| {
            store.save_search_batch(&StoreSearchBatchRequest {
                batch: FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "batch-normal-paused".to_owned(),
                    provider_id: "asf.sentinel1".to_owned(),
                    created_at: "2026-11-22T00:00:00Z".to_owned(),
                    aoi_name: "Test AOI".to_owned(),
                    aoi_geojson: None,
                    query: Map::new(),
                    search_stats: None,
                    candidates: vec![candidate_item(0, "ASCENDING", Some(100), false)],
                },
                workbench: SearchWorkbenchState {
                    batch_id: "batch-normal-paused".to_owned(),
                    checked_item_ids: Vec::new(),
                    page_index: 0,
                    page_size: 50,
                    revision: 0,
                },
                activate_workbench: true,
            })?;
            Ok(())
        })
        .unwrap();

        let preview = app
            .preview_all_match_task(BatchAllMatchPreviewRequest {
                batch_id: "batch-normal-paused".to_owned(),
                revision: 0,
                predicate_version: ALL_MATCH_PREDICATE_VERSION_V1,
                predicate: BatchSelectionPredicate::default(),
                exclusions: Vec::new(),
            })
            .unwrap();
        let created = app
            .create_all_match_task_with_preflight(
                BatchAllMatchCreateTaskRequest {
                    batch_id: "batch-normal-paused".to_owned(),
                    revision: 0,
                    predicate_version: ALL_MATCH_PREDICATE_VERSION_V1,
                    predicate: BatchSelectionPredicate::default(),
                    exclusions: Vec::new(),
                    expected_membership_digest: preview.membership_digest,
                    options: UnifiedCreateTaskOptions {
                        reacquire_requested: false,
                        reconstruct_safe: false,
                        enforce_esd_min_bursts: false,
                        output_root: root.join("downloads"),
                        layout: DownloadLayout::Direct,
                        concurrency: 2,
                        include_precise_orbit: Some(false),
                        group_by_track_subdir: false,
                        extra_s1_esd_bursts: Vec::new(),
                    },
                },
                &AllowPreflight,
            )
            .unwrap();
        let _ = app
            .task_action(
                created.task.task_id.clone(),
                created.task.revision,
                UnifiedTaskAction::Pause,
            )
            .unwrap();

        let err = app
            .task_delete_history(created.task.task_id)
            .expect_err("normal paused download task must still reject task_delete_history");
        assert_eq!(err.code, "TASK_DELETE_HISTORY_ACTIVE");

        let _ = app.shutdown();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn canonical_burst_scene_name_derives_id_instead_of_bare_asset_basename() {
        let canonical = "S1A_IW_SLC__1SDV_20261201T120000_IW3_VV_ABCD-BURST";
        let mut metadata = serde_json::Map::new();
        metadata.insert(
            "dataset".to_owned(),
            serde_json::Value::String("SLC-BURST".to_owned()),
        );
        metadata.insert(
            "product_family".to_owned(),
            serde_json::Value::String("BURST".to_owned()),
        );
        metadata.insert(
            "product_id".to_owned(),
            serde_json::Value::String(canonical.to_owned()),
        );
        metadata.insert(
            "scene_id".to_owned(),
            serde_json::Value::String(canonical.to_owned()),
        );
        metadata.insert(
            "source_item_id".to_owned(),
            serde_json::Value::String(format!("ASF::SLC-BURST::{canonical}")),
        );
        metadata.insert(
            "provider_product_id".to_owned(),
            serde_json::Value::String("G1234567890-ASF".to_owned()),
        );
        let item = SnapshotItem {
            item_id: "stable-asset-key-tiff".to_owned(),
            provider_id: "asf.catalog".to_owned(),
            display_name: "3.tiff".to_owned(),
            acquisition_datetime: None,
            footprint_geojson: None,
            metadata,
            payload: serde_json::Map::new(),
            asset_access: None,
            execution_policy: None,
        };
        assert_eq!(canonical_burst_scene_name(&item), Some(canonical));

        let predicate = BatchSelectionPredicate {
            text_query: Some("IW3_VV_ABCD-BURST".to_owned()),
            ..BatchSelectionPredicate::default()
        };
        assert!(matches_selection_predicate(&item, &predicate));

        // Legacy fallback without product_id/scene_id derives from ASF::SLC-BURST:: prefix
        let mut legacy = item.clone();
        legacy.metadata.remove("product_id");
        legacy.metadata.remove("scene_id");
        assert_eq!(canonical_burst_scene_name(&legacy), Some(canonical));

        // Non-burst items return None
        let mut non_burst = item;
        non_burst.metadata.insert(
            "dataset".to_owned(),
            serde_json::Value::String("SLC".to_owned()),
        );
        non_burst.metadata.remove("product_family");
        assert_eq!(canonical_burst_scene_name(&non_burst), None);
    }

    fn burst_asset_fixture(
        parent_scene: &str,
        file: &str,
        media_type: &str,
        size_bytes: Option<i64>,
    ) -> insar_core::ProviderAsset {
        let parent_key = format!("ASF::SLC-BURST::{parent_scene}");
        let asset_key = format!("{parent_scene}:{file}");
        insar_core::ProviderAsset {
            stable_asset_key: Some(insar_core::stable_asset_key(&parent_key, &asset_key).unwrap()),
            asset_key: Some(asset_key),
            access_descriptor: None,
            role: if file.ends_with(".tiff") {
                insar_core::AssetRole::Primary
            } else {
                insar_core::AssetRole::Metadata
            },
            native_roles: vec!["USE SERVICE API".to_owned()],
            url: Some(format!(
                "https://sentinel1-burst.asf.alaska.edu/{parent_scene}/{file}"
            )),
            file_name: Some(file.to_owned()),
            media_type: Some(media_type.to_owned()),
            size_bytes,
        }
    }

    fn burst_parent_fixture(index: usize) -> SnapshotItem {
        let scene =
            format!("S1A_IW_SLC__1SDV_20240312T000000_20240312T000027_052931_066A01_{index:04X}");
        let assets = vec![
            burst_asset_fixture(&scene, "measurement.tiff", "image/tiff", Some(1_024)),
            burst_asset_fixture(&scene, "metadata.xml", "application/xml", None),
        ];
        SnapshotItem {
            item_id: format!("ASF::SLC-BURST::{scene}"),
            provider_id: "asf.catalog".to_owned(),
            display_name: scene.clone(),
            acquisition_datetime: Some("2024-03-12T00:00:00Z".to_owned()),
            footprint_geojson: None,
            metadata: Map::from_iter([
                (
                    "provider".to_owned(),
                    Value::String("asf.catalog".to_owned()),
                ),
                ("dataset".to_owned(), Value::String("SLC-BURST".to_owned())),
                (
                    "product_family".to_owned(),
                    Value::String("BURST".to_owned()),
                ),
                ("scene_id".to_owned(), Value::String(scene)),
                ("assets".to_owned(), serde_json::to_value(&assets).unwrap()),
            ]),
            payload: Map::new(),
            asset_access: None,
            execution_policy: None,
        }
    }

    #[test]
    fn explicit_selection_admits_552_slc_burst_products_and_expands_1104_assets() {
        let root = std::env::temp_dir().join(format!("explicit-burst-552-{}", Uuid::new_v4()));
        let output_root = root.join("浏览器下载");
        fs::create_dir_all(&output_root).unwrap();
        let app = test_service(&root.join("tasks.sqlite3"));

        let parents: Vec<SnapshotItem> = (0..552).map(burst_parent_fixture).collect();
        let item_ids: Vec<String> = parents.iter().map(|item| item.item_id.clone()).collect();
        app.mutate_business_store(|store| {
            store.save_search_batch(&StoreSearchBatchRequest {
                batch: FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "batch-burst-552".to_owned(),
                    provider_id: "asf.catalog".to_owned(),
                    created_at: "2026-12-19T00:00:00Z".to_owned(),
                    aoi_name: "Test AOI".to_owned(),
                    aoi_geojson: None,
                    query: Map::new(),
                    search_stats: None,
                    candidates: parents,
                },
                workbench: SearchWorkbenchState {
                    batch_id: "batch-burst-552".to_owned(),
                    checked_item_ids: Vec::new(),
                    page_index: 0,
                    page_size: 250,
                    revision: 0,
                },
                activate_workbench: true,
            })?;
            Ok(())
        })
        .unwrap();

        let task_ref = app
            .create_task_with_preflight(
                "batch-burst-552".to_owned(),
                0,
                item_ids.clone(),
                UnifiedCreateTaskOptions {
                    reacquire_requested: false,
                    reconstruct_safe: false,
                    enforce_esd_min_bursts: false,
                    output_root: output_root.clone(),
                    layout: DownloadLayout::Direct,
                    concurrency: 2,
                    include_precise_orbit: Some(false),
                    group_by_track_subdir: false,
                    extra_s1_esd_bursts: Vec::new(),
                },
                &AllowPreflight,
            )
            .expect("552 SLC-BURST explicit selection must succeed");

        assert!(task_ref.created);
        app.with_business_runtime(|runtime| {
            let store = runtime.store.lock().unwrap();
            let created = store.load_task(&task_ref.task_id)?.unwrap();
            assert_eq!(created.runtime.selected_item_ids.len(), 1_104);
            assert_eq!(created.snapshot.candidates.len(), 1_104);
            assert_eq!(created.snapshot.output_root, output_root);
            Ok(())
        })
        .unwrap();

        // Precheck must also accept >500 explicit scenes without failing.
        let check_items: Vec<ExistingDownloadCheckItem> = item_ids
            .iter()
            .enumerate()
            .map(|(idx, id)| ExistingDownloadCheckItem {
                scene_id: id.clone(),
                file_name: format!("burst_{idx:04}.tiff"),
                expected_bytes: Some(1_024),
                target_relpath: None,
            })
            .collect();
        let precheck = app
            .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
                scenes: check_items,
                target_dir: Some(output_root.to_string_lossy().into_owned()),
                search_batch_id: Some("batch-burst-552".to_owned()),
                selected_ids: item_ids,
                all_matching: false,
                group_by_track_subdir: false,
                predicate: None,
            })
            .expect("precheck must accept 552 explicit scenes");
        assert!(precheck.existing_scenes.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn create_task_validation_returns_specific_chinese_error_messages() {
        let root = std::env::temp_dir().join(format!("explicit-val-msgs-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let app = test_service(&root.join("tasks.sqlite3"));
        let opts = |output_root: PathBuf, concurrency: u64| UnifiedCreateTaskOptions {
            reacquire_requested: false,
            reconstruct_safe: false,
            enforce_esd_min_bursts: false,
            output_root,
            layout: DownloadLayout::Direct,
            concurrency,
            include_precise_orbit: Some(false),
            group_by_track_subdir: false,
            extra_s1_esd_bursts: Vec::new(),
        };

        let err_empty_batch = app
            .create_task_with_preflight(
                "   ".to_owned(),
                0,
                vec!["p-1".to_owned()],
                opts(root.clone(), 2),
                &AllowPreflight,
            )
            .unwrap_err();
        assert_eq!(err_empty_batch.code, "V3_APPLICATION_INVALID_REQUEST");
        assert_eq!(err_empty_batch.message_zh, "冻结批次编号不能为空");

        let err_rev = app
            .create_task_with_preflight(
                "batch-1".to_owned(),
                1,
                vec!["p-1".to_owned()],
                opts(root.clone(), 2),
                &AllowPreflight,
            )
            .unwrap_err();
        assert_eq!(err_rev.code, "V3_APPLICATION_INVALID_REQUEST");
        assert_eq!(
            err_rev.message_zh,
            "冻结批次版本已过期，请刷新检索结果后重试"
        );

        let err_empty_items = app
            .create_task_with_preflight(
                "batch-1".to_owned(),
                0,
                Vec::new(),
                opts(root.clone(), 2),
                &AllowPreflight,
            )
            .unwrap_err();
        assert_eq!(err_empty_items.code, "V3_APPLICATION_INVALID_REQUEST");
        assert_eq!(
            err_empty_items.message_zh,
            "请至少选择 1 景影像后再创建下载任务"
        );

        let over_cap: Vec<String> = (0..=MAX_EXPLICIT_TASK_ITEMS)
            .map(|i| format!("p-{i}"))
            .collect();
        let err_over_cap = app
            .create_task_with_preflight(
                "batch-1".to_owned(),
                0,
                over_cap,
                opts(root.clone(), 2),
                &AllowPreflight,
            )
            .unwrap_err();
        assert_eq!(err_over_cap.code, "V3_APPLICATION_INVALID_REQUEST");
        assert_eq!(
            err_over_cap.message_zh,
            format!(
                "单次显式勾选数量（{} 景）超出上限（{} 景），请分批提交或使用「全选全部匹配结果」",
                MAX_EXPLICIT_TASK_ITEMS + 1,
                MAX_EXPLICIT_TASK_ITEMS
            )
        );

        let err_blank_id = app
            .create_task_with_preflight(
                "batch-1".to_owned(),
                0,
                vec!["p-1".to_owned(), "  ".to_owned()],
                opts(root.clone(), 2),
                &AllowPreflight,
            )
            .unwrap_err();
        assert_eq!(err_blank_id.code, "V3_APPLICATION_INVALID_REQUEST");
        assert_eq!(
            err_blank_id.message_zh,
            "所选影像中包含无效的产品编号，请重新选择"
        );

        let err_dup = app
            .create_task_with_preflight(
                "batch-1".to_owned(),
                0,
                vec!["p-1".to_owned(), "p-1".to_owned()],
                opts(root.clone(), 2),
                &AllowPreflight,
            )
            .unwrap_err();
        assert_eq!(err_dup.code, "V3_APPLICATION_INVALID_REQUEST");
        assert_eq!(err_dup.message_zh, "所选影像中存在重复项，请重新选择");

        let err_output = app
            .create_task_with_preflight(
                "batch-1".to_owned(),
                0,
                vec!["p-1".to_owned()],
                opts(PathBuf::new(), 2),
                &AllowPreflight,
            )
            .unwrap_err();
        assert_eq!(err_output.code, "V3_APPLICATION_INVALID_REQUEST");
        assert_eq!(err_output.message_zh, "请先选择有效的下载输出目录");

        let err_concurrency = app
            .create_task_with_preflight(
                "batch-1".to_owned(),
                0,
                vec!["p-1".to_owned()],
                opts(root.clone(), 0),
                &AllowPreflight,
            )
            .unwrap_err();
        assert_eq!(err_concurrency.code, "V3_APPLICATION_INVALID_REQUEST");
        assert_eq!(err_concurrency.message_zh, "下载并发数必须大于 0");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn precheck_bounds_and_deduplicates_selected_ids_before_lookup() {
        let root = std::env::temp_dir().join(format!("precheck-dedupe-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let app = test_service(&root.join("tasks.sqlite3"));

        let parents: Vec<SnapshotItem> = (0..3).map(burst_parent_fixture).collect();
        let id0 = parents[0].item_id.clone();
        let id1 = parents[1].item_id.clone();
        app.mutate_business_store(|store| {
            store.save_search_batch(&StoreSearchBatchRequest {
                batch: FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "batch-precheck-dedupe".to_owned(),
                    provider_id: "asf.catalog".to_owned(),
                    created_at: "2026-12-19T00:00:00Z".to_owned(),
                    aoi_name: "Test AOI".to_owned(),
                    aoi_geojson: None,
                    query: Map::new(),
                    search_stats: None,
                    candidates: parents,
                },
                workbench: SearchWorkbenchState {
                    batch_id: "batch-precheck-dedupe".to_owned(),
                    checked_item_ids: Vec::new(),
                    page_index: 0,
                    page_size: 250,
                    revision: 0,
                },
                activate_workbench: true,
            })?;
            Ok(())
        })
        .unwrap();

        // Raw selected_ids above MAX_EXPLICIT_TASK_ITEMS must be rejected even when all entries duplicate one ID.
        let over_cap_dupes = vec![id0.clone(); MAX_EXPLICIT_TASK_ITEMS + 1];
        let err = app
            .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
                scenes: Vec::new(),
                target_dir: Some(root.to_string_lossy().into_owned()),
                search_batch_id: Some("batch-precheck-dedupe".to_owned()),
                selected_ids: over_cap_dupes,
                all_matching: false,
                group_by_track_subdir: false,
                predicate: None,
            })
            .unwrap_err();
        assert_eq!(err.code(), "V3_APPLICATION_INVALID_REQUEST");

        // create_task_with_preflight must also reject MAX_EXPLICIT_TASK_ITEMS + 1 repeated IDs before lookup.
        let err_create = app
            .create_task_with_preflight(
                "batch-precheck-dedupe".to_owned(),
                0,
                vec![id0.clone(); MAX_EXPLICIT_TASK_ITEMS + 1],
                UnifiedCreateTaskOptions {
                    reacquire_requested: false,
                    reconstruct_safe: false,
                    enforce_esd_min_bursts: false,
                    output_root: root.clone(),
                    layout: DownloadLayout::Direct,
                    concurrency: 2,
                    include_precise_orbit: Some(false),
                    group_by_track_subdir: false,
                    extra_s1_esd_bursts: Vec::new(),
                },
                &AllowPreflight,
            )
            .unwrap_err();
        assert_eq!(err_create.code, "V3_APPLICATION_INVALID_REQUEST");
        assert_eq!(
            err_create.message_zh,
            format!(
                "单次显式勾选数量（{} 景）超出上限（{} 景），请分批提交或使用「全选全部匹配结果」",
                MAX_EXPLICIT_TASK_ITEMS + 1,
                MAX_EXPLICIT_TASK_ITEMS
            )
        );

        // Exactly MAX_EXPLICIT_TASK_ITEMS duplicates of id0 + id1 must resolve cleanly once per scene.
        let mut exact_cap_dupes = vec![id0.clone(); MAX_EXPLICIT_TASK_ITEMS - 2];
        exact_cap_dupes.push(format!("  {id1}  "));
        exact_cap_dupes.push("   ".to_owned());
        assert_eq!(exact_cap_dupes.len(), MAX_EXPLICIT_TASK_ITEMS);

        let entries = app
            .resolve_batch_precheck_entries(
                "batch-precheck-dedupe",
                &exact_cap_dupes,
                false,
                false,
                None,
            )
            .unwrap()
            .into_resolved();
        let unique_scene_ids: BTreeSet<&str> = entries
            .iter()
            .map(|entry| entry.scene_id.as_str())
            .collect();
        assert_eq!(
            unique_scene_ids,
            BTreeSet::from([id0.as_str(), id1.as_str()])
        );
        // 2 burst parents x 2 assets (measurement.tiff + metadata.xml) = 4 entries total, never multiplied.
        assert_eq!(entries.len(), 4);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn explicit_selection_10000_burst_parents_expands_20000_assets_linearly() {
        let root = std::env::temp_dir().join(format!("explicit-burst-10k-{}", Uuid::new_v4()));
        let output_root = root.join("downloads");
        fs::create_dir_all(&output_root).unwrap();
        let app = test_service(&root.join("tasks.sqlite3"));

        let parents: Vec<SnapshotItem> = (0..MAX_EXPLICIT_TASK_ITEMS)
            .map(burst_parent_fixture)
            .collect();
        let item_ids: Vec<String> = parents.iter().map(|item| item.item_id.clone()).collect();
        app.mutate_business_store(|store| {
            store.save_search_batch(&StoreSearchBatchRequest {
                batch: FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "batch-burst-10k".to_owned(),
                    provider_id: "asf.catalog".to_owned(),
                    created_at: "2026-12-19T00:00:00Z".to_owned(),
                    aoi_name: "Scale AOI".to_owned(),
                    aoi_geojson: None,
                    query: Map::new(),
                    search_stats: None,
                    candidates: parents,
                },
                workbench: SearchWorkbenchState {
                    batch_id: "batch-burst-10k".to_owned(),
                    checked_item_ids: Vec::new(),
                    page_index: 0,
                    page_size: 250,
                    revision: 0,
                },
                activate_workbench: true,
            })?;
            Ok(())
        })
        .unwrap();

        let started = std::time::Instant::now();
        let task_ref = app
            .create_task_with_preflight(
                "batch-burst-10k".to_owned(),
                0,
                item_ids,
                UnifiedCreateTaskOptions {
                    reacquire_requested: false,
                    reconstruct_safe: false,
                    enforce_esd_min_bursts: false,
                    output_root,
                    layout: DownloadLayout::Direct,
                    concurrency: 2,
                    include_precise_orbit: Some(false),
                    group_by_track_subdir: false,
                    extra_s1_esd_bursts: Vec::new(),
                },
                &AllowPreflight,
            )
            .expect("10,000 SLC-BURST explicit selection must succeed");
        let elapsed = started.elapsed();
        eprintln!(
            "10,000 SLC-BURST -> 20,000 assets create_task_with_preflight elapsed: {:.3}s",
            elapsed.as_secs_f64()
        );
        assert!(task_ref.created);
        assert!(
            elapsed < Duration::from_secs(60),
            "10,000-item explicit task admission should stay linear (took {:.3}s)",
            elapsed.as_secs_f64()
        );

        app.with_business_runtime(|runtime| {
            let store = runtime.store.lock().unwrap();
            let created = store.load_task(&task_ref.task_id)?.unwrap();
            assert_eq!(created.runtime.selected_item_ids.len(), 20_000);
            assert_eq!(created.snapshot.candidates.len(), 20_000);
            Ok(())
        })
        .unwrap();

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn wal_reader_decouples_concurrent_reads_from_held_writer_and_shutdown_releases_handles() {
        let root = std::env::temp_dir().join(format!("wal-reader-concurrency-{}", Uuid::new_v4()));
        let output_root = root.join("downloads");
        fs::create_dir_all(&output_root).unwrap();
        let db_path = root.join("tasks.sqlite3");
        let app = Arc::new(test_service(&db_path));

        let parent = burst_parent_fixture(0);
        let parent_id = parent.item_id.clone();
        app.mutate_business_store(|store| {
            store.save_search_batch(&StoreSearchBatchRequest {
                batch: FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "batch-wal-concurrency".to_owned(),
                    provider_id: "asf.catalog".to_owned(),
                    created_at: "2026-12-21T00:00:00Z".to_owned(),
                    aoi_name: "WAL Concurrency AOI".to_owned(),
                    aoi_geojson: None,
                    query: Map::new(),
                    search_stats: None,
                    candidates: vec![parent],
                },
                workbench: SearchWorkbenchState {
                    batch_id: "batch-wal-concurrency".to_owned(),
                    checked_item_ids: Vec::new(),
                    page_index: 0,
                    page_size: 25,
                    revision: 0,
                },
                activate_workbench: true,
            })?;
            Ok(())
        })
        .unwrap();

        let task_ref = app
            .create_task_with_preflight(
                "batch-wal-concurrency".to_owned(),
                0,
                vec![parent_id],
                UnifiedCreateTaskOptions {
                    reacquire_requested: false,
                    reconstruct_safe: false,
                    enforce_esd_min_bursts: false,
                    output_root: output_root.clone(),
                    layout: DownloadLayout::Direct,
                    concurrency: 2,
                    include_precise_orbit: Some(false),
                    group_by_track_subdir: false,
                    extra_s1_esd_bursts: Vec::new(),
                },
                &AllowPreflight,
            )
            .expect("task creation succeeds");

        let reader_pool_count = app
            .with_business_runtime(|runtime| Ok(runtime.read_stores.len()))
            .unwrap();
        assert!(
            reader_pool_count >= 1,
            "on-disk WAL store must provision dedicated WAL read-only handles"
        );

        // Hold `runtime.store.lock()` on a background thread to simulate an active
        // download worker batch commit holding the writer mutex.
        let writer_store = app.store_handle().unwrap();
        let (locked_tx, locked_rx) = std::sync::mpsc::sync_channel(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
        let writer_thread = std::thread::spawn(move || {
            let _writer_guard = writer_store.lock().unwrap();
            locked_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        locked_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("writer thread acquired store mutex");

        // Run `resolve_task_output_directory` and `task_overview` concurrently while
        // the writer mutex remains locked; both must finish promptly via WAL readers.
        let (read_done_tx, read_done_rx) = std::sync::mpsc::sync_channel(1);
        let app_for_readers = Arc::clone(&app);
        let task_id_for_readers = task_ref.task_id.clone();
        let expected_rev = task_ref.revision;
        let reader_thread = std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let app_dir = Arc::clone(&app_for_readers);
            let tid_dir = task_id_for_readers.clone();
            let dir_handle = std::thread::spawn(move || {
                app_dir
                    .resolve_task_output_directory(&insar_store::StoreTaskOutputDirectoryRequest {
                        task_id: tid_dir,
                        expected_revision: expected_rev,
                    })
                    .expect("resolve_task_output_directory must not block on writer mutex")
            });
            let overview = app_for_readers
                .task_overview()
                .expect("task_overview must not block on writer mutex");
            let resolved_dir = dir_handle.join().unwrap();
            let page = app_for_readers
                .task_page(&insar_core::StoreTaskPageRequest {
                    task_id: task_id_for_readers.clone(),
                    expected_revision: expected_rev,
                    page_index: 0,
                    page_size: 10,
                })
                .expect("task_page must not block on writer mutex");
            read_done_tx
                .send((started.elapsed(), resolved_dir, overview, page))
                .unwrap();
        });

        let (elapsed, resolved_dir, overview, page) = read_done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("WAL read queries timed out while writer mutex was held");
        release_tx.send(()).unwrap();
        writer_thread.join().unwrap();
        reader_thread.join().unwrap();

        assert_eq!(resolved_dir.output_root, output_root);
        assert!(
            overview
                .queue
                .iter()
                .any(|item| item.task_id == task_ref.task_id),
            "WAL reader overview must observe committed active task"
        );
        assert_eq!(page.task_id, task_ref.task_id);
        assert!(
            elapsed < Duration::from_millis(1000),
            "concurrent WAL reads should return promptly under held writer mutex (took {:?})",
            elapsed
        );

        // Shutdown must release all WAL reader + writer file handles cleanly so
        // immediate directory removal succeeds (critical on Windows `-wal`/`-shm`).
        app.shutdown().expect("shutdown succeeds");
        drop(app);
        fs::remove_dir_all(&root)
            .expect("tempdir removal must succeed after shutdown releases all WAL handles");
        assert!(!root.exists());
    }

    #[test]
    fn task_overview_single_read_transaction_prevents_concurrent_archive_duplication_and_retry_omission(
    ) {
        use std::sync::atomic::{AtomicBool, Ordering};

        let root = std::env::temp_dir().join(format!("overview-single-read-tx-{}", Uuid::new_v4()));
        let output_root = root.join("downloads");
        fs::create_dir_all(&output_root).unwrap();
        let db_path = root.join("tasks.sqlite3");
        let app = Arc::new(test_service(&db_path));

        let mut rev_archive_race = 0_u64;
        let mut rev_retry_race = 0_u64;
        let out_for_setup = output_root.clone();
        app.mutate_business_store(|store| {
            store.save_search_batch(&StoreSearchBatchRequest {
                batch: FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "batch-overview-tx".to_owned(),
                    provider_id: "asf.sentinel1".to_owned(),
                    created_at: "2026-12-21T00:00:00Z".to_owned(),
                    aoi_name: "Overview Snapshot AOI".to_owned(),
                    aoi_geojson: None,
                    query: Map::new(),
                    search_stats: None,
                    candidates: vec![
                        candidate_item(0, "ASCENDING", Some(1024), false),
                        candidate_item(1, "ASCENDING", Some(1024), false),
                    ],
                },
                workbench: SearchWorkbenchState {
                    batch_id: "batch-overview-tx".to_owned(),
                    checked_item_ids: Vec::new(),
                    page_index: 0,
                    page_size: 25,
                    revision: 0,
                },
                activate_workbench: true,
            })?;

            let created_a = store.create_task(&StoreCreateTaskRequest {
                task_id: "task-archive-race".to_owned(),
                batch_id: "batch-overview-tx".to_owned(),
                selected_item_ids: vec!["product-0".to_owned()],
                checked_item_ids: vec!["product-0".to_owned()],
                page_index: 0,
                page_size: 25,
                output_root: out_for_setup.clone(),
                layout: DownloadLayout::Direct,
                concurrency: 1,
                created_at: "2026-12-21T00:00:01Z".to_owned(),
            })?;
            let cancelled_a = store.update_task(&StoreUpdateTaskRequest {
                task_id: "task-archive-race".to_owned(),
                expected_revision: created_a.runtime.revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::CancelTask,
                    item_ids: Vec::new(),
                },
                event_id: "cancel-archive-race-init".to_owned(),
                occurred_at: "2026-12-21T00:00:02Z".to_owned(),
            })?;
            rev_archive_race = cancelled_a.runtime.revision;

            let created_b = store.create_task(&StoreCreateTaskRequest {
                task_id: "task-retry-race".to_owned(),
                batch_id: "batch-overview-tx".to_owned(),
                selected_item_ids: vec!["product-1".to_owned()],
                checked_item_ids: vec!["product-1".to_owned()],
                page_index: 0,
                page_size: 25,
                output_root: out_for_setup,
                layout: DownloadLayout::Direct,
                concurrency: 1,
                created_at: "2026-12-21T00:00:01Z".to_owned(),
            })?;
            let cancelled_b = store.update_task(&StoreUpdateTaskRequest {
                task_id: "task-retry-race".to_owned(),
                expected_revision: created_b.runtime.revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::CancelTask,
                    item_ids: Vec::new(),
                },
                event_id: "cancel-retry-race-init".to_owned(),
                occurred_at: "2026-12-21T00:00:02Z".to_owned(),
            })?;
            store.archive_task(&StoreArchiveTaskRequest {
                task_id: "task-retry-race".to_owned(),
                expected_revision: cancelled_b.runtime.revision,
                archived_at: "2026-12-21T00:00:03Z".to_owned(),
            })?;
            rev_retry_race = cancelled_b.runtime.revision;
            Ok(())
        })
        .unwrap();

        // 1. Deterministic WAL interleaving proof: commit concurrent archive + retry
        // right between `core_restore(false)` and `load_task_history_page(...)`.
        let read_store = app.read_store_handle().unwrap();
        let writer_store = app.store_handle().unwrap();
        assert!(
            !Arc::ptr_eq(&read_store, &writer_store),
            "expected dedicated WAL read-only handle"
        );
        {
            let reader = read_store.lock().unwrap();
            assert!(reader.is_autocommit());
            let snapshot = reader
                .with_read_transaction(|tx_reader| {
                    assert!(!tx_reader.is_autocommit());
                    let queue = tx_reader.core_restore(false)?.tasks;
                    assert_eq!(
                        queue.iter().map(|t| t.task_id.as_str()).collect::<Vec<_>>(),
                        vec!["task-archive-race"]
                    );

                    // Writer commits archive on `task-archive-race` AND archived-item retry on
                    // `task-retry-race` while `tx_reader` holds its pinned WAL snapshot.
                    {
                        let mut writer = writer_store.lock().unwrap();
                        writer.archive_task(&StoreArchiveTaskRequest {
                            task_id: "task-archive-race".to_owned(),
                            expected_revision: rev_archive_race,
                            archived_at: "2026-12-21T00:00:04Z".to_owned(),
                        })?;
                        let retried =
                            writer.retry_archived_task_items(&StoreUpdateTaskRequest {
                                task_id: "task-retry-race".to_owned(),
                                expected_revision: rev_retry_race,
                                command: StoreTaskCommand {
                                    kind: TaskStateCommandKind::RetryItems,
                                    item_ids: vec!["product-1".to_owned()],
                                },
                                event_id: "retry-race-mid-tx".to_owned(),
                                occurred_at: "2026-12-21T00:00:05Z".to_owned(),
                            })?;
                        let recancelled = writer.update_task(&StoreUpdateTaskRequest {
                            task_id: "task-retry-race".to_owned(),
                            expected_revision: retried.runtime.revision,
                            command: StoreTaskCommand {
                                kind: TaskStateCommandKind::CancelTask,
                                item_ids: Vec::new(),
                            },
                            event_id: "recancel-race-mid-tx".to_owned(),
                            occurred_at: "2026-12-21T00:00:06Z".to_owned(),
                        })?;
                        rev_retry_race = recancelled.runtime.revision;
                    }

                    complete_task_overview_in_current_tx(tx_reader, queue)
                })
                .expect("single read transaction succeeds");
            assert!(
                reader.is_autocommit(),
                "with_read_transaction must close the SQLite read transaction before returning"
            );

            let queue_ids: Vec<&str> = snapshot.queue.iter().map(|t| t.task_id.as_str()).collect();
            let history_ids: Vec<&str> = snapshot
                .history_page
                .items
                .iter()
                .map(|item| item.task.task_id.as_str())
                .collect();
            assert_eq!(
                queue_ids,
                vec!["task-archive-race"],
                "concurrent archive must not remove or duplicate active queue snapshot"
            );
            assert_eq!(
                history_ids,
                vec!["task-retry-race"],
                "concurrent archive must not duplicate into history and concurrent retry must not omit from history"
            );

            // Verify error path rolls back cleanly and never leaks an open WAL read transaction.
            let rollback_err = reader
                .with_read_transaction::<()>(|tx_reader| {
                    let _ = tx_reader.core_restore(false)?;
                    assert!(!tx_reader.is_autocommit());
                    Err(insar_store::StoreError::NotFound)
                })
                .unwrap_err();
            assert!(matches!(rollback_err, insar_store::StoreError::NotFound));
            assert!(
                reader.is_autocommit(),
                "RAII rollback guard must end read transaction on error"
            );
        }

        // 2. End-to-end concurrent `app.task_overview()` verification while writer cycles
        // both tasks between archived history and active queue.
        let writer_done = Arc::new(AtomicBool::new(false));
        let writer_done_flag = Arc::clone(&writer_done);
        let writer_store_bg = Arc::clone(&writer_store);
        let mut rev_a = rev_archive_race;
        let mut rev_b = rev_retry_race;
        let churn_thread = std::thread::spawn(move || {
            for step in 0..30_u64 {
                {
                    let mut writer = writer_store_bg.lock().unwrap();
                    if let Ok(Some(record_a)) = writer.load_compact_task("task-archive-race") {
                        rev_a = record_a.runtime.revision;
                    }
                    if writer.is_task_archived("task-archive-race").unwrap() {
                        let retried = writer
                            .retry_archived_task_items(&StoreUpdateTaskRequest {
                                task_id: "task-archive-race".to_owned(),
                                expected_revision: rev_a,
                                command: StoreTaskCommand {
                                    kind: TaskStateCommandKind::RetryItems,
                                    item_ids: vec!["product-0".to_owned()],
                                },
                                event_id: format!("churn-retry-a-{step}"),
                                occurred_at: "2026-12-21T00:01:00Z".to_owned(),
                            })
                            .unwrap();
                        let cancelled = writer
                            .update_task(&StoreUpdateTaskRequest {
                                task_id: "task-archive-race".to_owned(),
                                expected_revision: retried.runtime.revision,
                                command: StoreTaskCommand {
                                    kind: TaskStateCommandKind::CancelTask,
                                    item_ids: Vec::new(),
                                },
                                event_id: format!("churn-cancel-a-{step}"),
                                occurred_at: "2026-12-21T00:01:01Z".to_owned(),
                            })
                            .unwrap();
                        rev_a = cancelled.runtime.revision;
                    } else {
                        let _ = writer.archive_task(&StoreArchiveTaskRequest {
                            task_id: "task-archive-race".to_owned(),
                            expected_revision: rev_a,
                            archived_at: "2026-12-21T00:01:02Z".to_owned(),
                        });
                    }

                    if let Ok(Some(record_b)) = writer.load_compact_task("task-retry-race") {
                        rev_b = record_b.runtime.revision;
                    }
                    if writer.is_task_archived("task-retry-race").unwrap() {
                        let retried = writer
                            .retry_archived_task_items(&StoreUpdateTaskRequest {
                                task_id: "task-retry-race".to_owned(),
                                expected_revision: rev_b,
                                command: StoreTaskCommand {
                                    kind: TaskStateCommandKind::RetryItems,
                                    item_ids: vec!["product-1".to_owned()],
                                },
                                event_id: format!("churn-retry-b-{step}"),
                                occurred_at: "2026-12-21T00:01:03Z".to_owned(),
                            })
                            .unwrap();
                        let cancelled = writer
                            .update_task(&StoreUpdateTaskRequest {
                                task_id: "task-retry-race".to_owned(),
                                expected_revision: retried.runtime.revision,
                                command: StoreTaskCommand {
                                    kind: TaskStateCommandKind::CancelTask,
                                    item_ids: Vec::new(),
                                },
                                event_id: format!("churn-cancel-b-{step}"),
                                occurred_at: "2026-12-21T00:01:04Z".to_owned(),
                            })
                            .unwrap();
                        rev_b = cancelled.runtime.revision;
                    } else {
                        let _ = writer.archive_task(&StoreArchiveTaskRequest {
                            task_id: "task-retry-race".to_owned(),
                            expected_revision: rev_b,
                            archived_at: "2026-12-21T00:01:05Z".to_owned(),
                        });
                    }
                }
                std::thread::yield_now();
            }
            writer_done_flag.store(true, Ordering::Release);
        });

        let expected_all = BTreeSet::from(["task-archive-race", "task-retry-race"]);
        let mut observed_snapshots = 0_usize;
        while !writer_done.load(Ordering::Acquire) || observed_snapshots < 10 {
            let overview = app
                .task_overview()
                .expect("task_overview succeeds under churn");
            let queue_set: BTreeSet<&str> =
                overview.queue.iter().map(|t| t.task_id.as_str()).collect();
            let history_set: BTreeSet<&str> = overview
                .history_page
                .items
                .iter()
                .map(|t| t.task_id.as_str())
                .collect();
            assert!(
                queue_set.is_disjoint(&history_set),
                "task appeared in both queue and history simultaneously: queue={queue_set:?} history={history_set:?}"
            );
            let combined: BTreeSet<&str> = queue_set.union(&history_set).copied().collect();
            assert_eq!(
                combined, expected_all,
                "task omitted during concurrent archive/retry: queue={queue_set:?} history={history_set:?}"
            );
            observed_snapshots += 1;
            if writer_done.load(Ordering::Acquire) && observed_snapshots >= 10 {
                break;
            }
        }
        churn_thread.join().unwrap();

        app.shutdown().expect("shutdown succeeds");
        drop((read_store, writer_store, app));
        fs::remove_dir_all(&root).expect("tempdir removal succeeds");
    }

    #[test]
    fn parked_business_mutation_waiting_on_writer_does_not_block_concurrent_wal_readers() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let root =
            std::env::temp_dir().join(format!("rwlock-runtime-writer-wait-{}", Uuid::new_v4()));
        let output_root = root.join("downloads");
        fs::create_dir_all(&output_root).unwrap();
        let db_path = root.join("tasks.sqlite3");
        let app = Arc::new(test_service(&db_path));

        app.mutate_business_store(|store| {
            store.save_search_batch(&StoreSearchBatchRequest {
                batch: FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "batch-rwlock-concurrency".to_owned(),
                    provider_id: "asf.sentinel1".to_owned(),
                    created_at: "2026-12-21T00:00:00Z".to_owned(),
                    aoi_name: "RwLock Concurrency AOI".to_owned(),
                    aoi_geojson: None,
                    query: Map::new(),
                    search_stats: None,
                    candidates: vec![candidate_item(0, "ASCENDING", Some(1024), false)],
                },
                workbench: SearchWorkbenchState {
                    batch_id: "batch-rwlock-concurrency".to_owned(),
                    checked_item_ids: Vec::new(),
                    page_index: 0,
                    page_size: 25,
                    revision: 0,
                },
                activate_workbench: true,
            })?;
            Ok(())
        })
        .unwrap();

        let task_ref = app
            .create_task_with_preflight(
                "batch-rwlock-concurrency".to_owned(),
                0,
                vec!["product-0".to_owned()],
                UnifiedCreateTaskOptions {
                    reacquire_requested: false,
                    reconstruct_safe: false,
                    enforce_esd_min_bursts: false,
                    output_root: output_root.clone(),
                    layout: DownloadLayout::Direct,
                    concurrency: 1,
                    include_precise_orbit: Some(false),
                    group_by_track_subdir: false,
                    extra_s1_esd_bursts: Vec::new(),
                },
                &AllowPreflight,
            )
            .expect("task creation succeeds");

        // Thread 1: acquire and hold `runtime.store.lock()` (simulating an active download DB write).
        let writer_store = app.store_handle().unwrap();
        let (writer_locked_tx, writer_locked_rx) = std::sync::mpsc::sync_channel(1);
        let (release_writer_tx, release_writer_rx) = std::sync::mpsc::sync_channel(1);
        let thread_1 = std::thread::spawn(move || {
            let _writer_guard = writer_store.lock().unwrap();
            writer_locked_tx.send(()).unwrap();
            release_writer_rx.recv().unwrap();
        });
        writer_locked_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("Thread 1 acquired writer store.lock()");

        // Thread 2: invoke a real business mutation (`task_action` -> `with_business_runtime`)
        // that acquires `self.runtime.read()` and parks waiting on `runtime.store.lock()`.
        let mutation_done = Arc::new(AtomicBool::new(false));
        let mutation_done_for_t2 = Arc::clone(&mutation_done);
        let (mutation_entering_tx, mutation_entering_rx) = std::sync::mpsc::sync_channel(1);
        let app_for_t2 = Arc::clone(&app);
        let task_id_for_t2 = task_ref.task_id.clone();
        let rev_for_t2 = task_ref.revision;
        let thread_2 = std::thread::spawn(move || {
            mutation_entering_tx.send(()).unwrap();
            let res = app_for_t2.task_action(task_id_for_t2, rev_for_t2, UnifiedTaskAction::Pause);
            mutation_done_for_t2.store(true, Ordering::Release);
            res
        });
        mutation_entering_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("Thread 2 entered business mutation");
        std::thread::sleep(Duration::from_millis(60));
        assert!(
            !mutation_done.load(Ordering::Acquire),
            "Thread 2 must remain parked waiting on writer store.lock()"
        );

        // Thread 3: call `task_overview()` and `resolve_task_output_directory()` via
        // `read_store_handle()` while Thread 1 holds `store.lock()` AND Thread 2 is parked
        // inside `with_business_runtime`.
        let (reads_done_tx, reads_done_rx) = std::sync::mpsc::sync_channel(1);
        let app_for_t3 = Arc::clone(&app);
        let task_id_for_t3 = task_ref.task_id.clone();
        let thread_3 = std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let overview = app_for_t3
                .task_overview()
                .expect("task_overview must not block on parked with_business_runtime caller");
            let observed_rev = overview
                .queue
                .iter()
                .find(|item| item.task_id == task_id_for_t3)
                .expect("active task present in overview queue")
                .revision;
            let resolved_dir = app_for_t3
                .resolve_task_output_directory(&insar_store::StoreTaskOutputDirectoryRequest {
                    task_id: task_id_for_t3,
                    expected_revision: observed_rev,
                })
                .expect(
                    "resolve_task_output_directory must not block on parked with_business_runtime caller",
                );
            reads_done_tx
                .send((started.elapsed(), overview, resolved_dir))
                .unwrap();
        });

        let (elapsed, overview, resolved_dir) = reads_done_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("WAL reader calls timed out while Thread 2 waited on writer store.lock()");
        assert!(
            !mutation_done.load(Ordering::Acquire),
            "Thread 3 finished while Thread 2 was still parked on store.lock()"
        );
        assert!(elapsed < Duration::from_secs(1));
        assert_eq!(resolved_dir.output_root, output_root);
        assert!(overview
            .queue
            .iter()
            .any(|item| item.task_id == task_ref.task_id));

        // Release Thread 1 -> Thread 2 completes cleanly -> shutdown releases all handles.
        release_writer_tx.send(()).unwrap();
        thread_1.join().unwrap();
        thread_3.join().unwrap();
        let paused_ref = thread_2
            .join()
            .unwrap()
            .expect("parked task_action(Pause) completes cleanly once writer releases");
        assert_eq!(paused_ref.status, TaskLifecycleStatus::Paused);

        app.shutdown().expect("shutdown succeeds");
        drop(app);
        fs::remove_dir_all(&root)
            .expect("tempdir removal must succeed after shutdown releases all WAL handles");
        assert!(!root.exists());
    }

    const TEST_ASF_BURST_HOST: &str = "sentinel1-burst.asf.alaska.edu";

    fn s1_burst_candidate_item(
        product_id: &str,
        relative_orbit: u32,
        orbit_dir: &str,
        acq_dt: &str,
        parent_slc: &str,
    ) -> SnapshotItem {
        let host = TEST_ASF_BURST_HOST;
        let tiff_name = format!("{product_id}.tiff");
        let xml_name = format!("{product_id}.xml");
        let assets = vec![
            insar_core::ProviderAsset {
                stable_asset_key: Some(
                    insar_core::stable_asset_key(product_id, "burst_geotiff").unwrap(),
                ),
                asset_key: Some("burst_geotiff".to_owned()),
                access_descriptor: None,
                role: insar_core::AssetRole::Primary,
                native_roles: vec!["USE SERVICE API".to_owned()],
                url: Some(format!("https://{host}/{parent_slc}/{tiff_name}")),
                file_name: Some(tiff_name.clone()),
                media_type: Some("image/tiff".to_owned()),
                size_bytes: Some(1_024),
            },
            insar_core::ProviderAsset {
                stable_asset_key: Some(
                    insar_core::stable_asset_key(product_id, "burst_metadata_xml").unwrap(),
                ),
                asset_key: Some("burst_metadata_xml".to_owned()),
                access_descriptor: None,
                role: insar_core::AssetRole::Metadata,
                native_roles: vec!["USE SERVICE API".to_owned()],
                url: Some(format!("https://{host}/{parent_slc}/{xml_name}")),
                file_name: Some(xml_name.clone()),
                media_type: Some("application/xml".to_owned()),
                size_bytes: Some(512),
            },
        ];
        let metadata = Map::from_iter([
            (
                "provider".to_owned(),
                Value::String("asf.catalog".to_owned()),
            ),
            ("dataset".to_owned(), Value::String("SLC-BURST".to_owned())),
            (
                "product_family".to_owned(),
                Value::String("BURST".to_owned()),
            ),
            (
                "product_id".to_owned(),
                Value::String(product_id.to_owned()),
            ),
            (
                "flight_direction".to_owned(),
                Value::String(orbit_dir.to_owned()),
            ),
            (
                "platform".to_owned(),
                Value::String("Sentinel-1A".to_owned()),
            ),
            (
                "product_type".to_owned(),
                Value::String("SLC-BURST".to_owned()),
            ),
            ("beam_mode".to_owned(), Value::String("IW".to_owned())),
            ("polarization".to_owned(), Value::String("VV".to_owned())),
            ("relative_orbit".to_owned(), json!(relative_orbit)),
            ("assets".to_owned(), serde_json::to_value(&assets).unwrap()),
            (
                "native_metadata".to_owned(),
                json!({
                    "raw_authority": {
                        "umm": {
                            "InputGranules": [parent_slc]
                        }
                    }
                }),
            ),
        ]);
        let payload = Map::from_iter([
            (
                "url".to_owned(),
                Value::String(format!("https://{host}/{parent_slc}/{tiff_name}")),
            ),
            ("file_name".to_owned(), Value::String(tiff_name)),
            ("file_size_remote".to_owned(), json!(1024)),
            (
                "additional_urls".to_owned(),
                json!([format!("https://{host}/{parent_slc}/{xml_name}")]),
            ),
        ]);
        SnapshotItem {
            item_id: product_id.to_owned(),
            provider_id: "asf.catalog".to_owned(),
            display_name: product_id.to_owned(),
            acquisition_datetime: Some(acq_dt.to_owned()),
            footprint_geojson: None,
            metadata,
            payload,
            asset_access: None,
            execution_policy: None,
        }
    }

    fn sample_extra_esd_burst(
        neighbor_product_id: &str,
        anchor_source_item_id: &str,
        relative_orbit: u32,
        pass_direction: &str,
        parent_scene_id: Option<&str>,
    ) -> ExtraS1EsdBurstInput {
        let host = TEST_ASF_BURST_HOST;
        let slc_segment = parent_scene_id
            .unwrap_or("S1A_IW_SLC__1SDV_20240115T012330_20240115T012358_052110_064C6D_1111");
        ExtraS1EsdBurstInput {
            product_id: neighbor_product_id.to_owned(),
            anchor_source_item_id: anchor_source_item_id.to_owned(),
            parent_scene_id: parent_scene_id.map(str::to_owned),
            platform: Some("S1A".to_owned()),
            acquisition_datetime: Some("2024-01-15T01:23:48Z".to_owned()),
            relative_orbit: Some(relative_orbit),
            pass_direction: Some(pass_direction.to_owned()),
            subswath: Some("IW2".to_owned()),
            polarization: Some("VV".to_owned()),
            relative_burst_id: Some(52652),
            absolute_burst_id: Some(999_002),
            full_burst_id: Some(format!("{relative_orbit:03}_052652_IW2")),
            burst_index: Some(1),
            tiff_url: format!("https://{host}/{slc_segment}/{neighbor_product_id}.tiff"),
            tiff_file_name: format!("{neighbor_product_id}.tiff"),
            tiff_size_bytes: 2048,
            xml_url: format!("https://{host}/{slc_segment}/{neighbor_product_id}.xml"),
            xml_file_name: format!("{neighbor_product_id}.xml"),
            xml_size_bytes: Some(512),
            footprint_geojson: None,
            bbox: None,
        }
    }

    #[test]
    fn create_task_with_extra_s1_esd_bursts_succeeds_and_preserves_distinct_source_item_ids() {
        let root = std::env::temp_dir().join(format!("p0-1-extra-esd-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let app = test_service(&root.join("tasks.sqlite3"));

        let anchor_id = "S1A_052651_IW2_20240115T012345_VV_ABCD-BURST";
        let neighbor_id = "S1A_052652_IW2_20240115T012348_VV_ABCD-BURST";
        let anchor_parent_slc =
            "S1A_IW_SLC__1SDV_20240115T012330_20240115T012358_052110_064C6D_1111";
        let neighbor_parent_slc =
            "S1A_IW_SLC__1SDV_20240115T012355_20240115T012422_052110_064C6D_2222";

        app.mutate_business_store(|store| {
            store.save_search_batch(&StoreSearchBatchRequest {
                batch: FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "batch-esd-p01".to_owned(),
                    provider_id: "asf.catalog".to_owned(),
                    created_at: "2026-11-05T00:00:00Z".to_owned(),
                    aoi_name: "ESD AOI".to_owned(),
                    aoi_geojson: None,
                    query: Map::new(),
                    search_stats: None,
                    candidates: vec![s1_burst_candidate_item(
                        anchor_id,
                        84,
                        "ASCENDING",
                        "2024-01-15T01:23:45Z",
                        anchor_parent_slc,
                    )],
                },
                workbench: SearchWorkbenchState {
                    batch_id: "batch-esd-p01".to_owned(),
                    checked_item_ids: vec![anchor_id.to_owned()],
                    page_index: 0,
                    page_size: 50,
                    revision: 0,
                },
                activate_workbench: true,
            })?;
            Ok(())
        })
        .unwrap();

        let output_root = root.join("downloads");
        fs::create_dir_all(&output_root).unwrap();
        let extra = sample_extra_esd_burst(
            neighbor_id,
            anchor_id,
            84,
            "ASCENDING",
            Some(neighbor_parent_slc),
        );
        let options = UnifiedCreateTaskOptions {
            output_root: output_root.clone(),
            layout: DownloadLayout::Direct,
            concurrency: 1,
            include_precise_orbit: Some(false),
            reacquire_requested: false,
            reconstruct_safe: true,
            enforce_esd_min_bursts: false,
            group_by_track_subdir: true,
            extra_s1_esd_bursts: vec![extra],
        };

        let task_ref = app
            .create_task_with_preflight(
                "batch-esd-p01".to_owned(),
                0,
                vec![anchor_id.to_owned()],
                options,
                &AllowPreflight,
            )
            .expect("create_task_with_preflight with non-empty extra_s1_esd_bursts must succeed");

        app.mutate_business_store(|store| {
            let task = store
                .load_task(&task_ref.task_id)?
                .expect("created task exists in store");
            assert_eq!(
                task.snapshot.candidates.len(),
                4,
                "anchor (2) + neighbor (2) = 4 assets"
            );

            let neighbor_items: Vec<_> = task
                .snapshot
                .candidates
                .iter()
                .filter(|item| {
                    item.metadata
                        .get("s1_esd_asf_neighbor")
                        .and_then(Value::as_bool)
                        == Some(true)
                })
                .collect();
            assert_eq!(neighbor_items.len(), 2, "neighbor must have tiff + xml");
            for n in &neighbor_items {
                assert_ne!(
                    n.metadata.get("source_item_id").and_then(Value::as_str),
                    Some(anchor_id),
                    "neighbor must preserve its own distinct source_item_id for .SAFE pairing"
                );
                assert_eq!(
                    n.metadata
                        .get("s1_esd_anchor_source_item_id")
                        .and_then(Value::as_str),
                    Some(anchor_id),
                    "neighbor must point s1_esd_anchor_source_item_id to anchor"
                );
                let meta_val = Value::Object(n.metadata.clone());
                let granules = meta_val
                    .pointer("/native_metadata/raw_authority/umm/InputGranules")
                    .and_then(Value::as_array)
                    .expect("neighbor carries InputGranules");
                assert_eq!(
                    granules.first().and_then(Value::as_str),
                    Some(neighbor_parent_slc)
                );
            }

            let covered = store.active_covered_items_for_batch("batch-esd-p01")?;
            assert!(
                covered.contains(anchor_id),
                "anchor must be reported in active_covered_items_for_batch"
            );

            let page = store.load_task_source_batch_page(
                &insar_core::StoreTaskSourceBatchPageRequest {
                    task_id: task_ref.task_id.clone(),
                    page_index: 0,
                    page_size: 50,
                },
            )?;
            assert_eq!(page.items.len(), 1);
            assert_eq!(page.items[0].item.item_id, anchor_id);
            Ok(())
        })
        .unwrap();

        app.shutdown().expect("shutdown succeeds");
        drop(app);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn create_all_match_task_with_preflight_admits_extra_s1_esd_bursts_with_track_subdir() {
        let root = std::env::temp_dir().join(format!("p0-2-all-match-esd-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let app = test_service(&root.join("tasks.sqlite3"));

        let anchor_id = "S1A_052651_IW2_20240115T012345_VV_ABCD-BURST";
        let neighbor_id = "S1A_052652_IW2_20240115T012348_VV_ABCD-BURST";
        let parent_slc = "S1A_IW_SLC__1SDV_20240115T012330_20240115T012358_052110_064C6D_1111";

        app.mutate_business_store(|store| {
            store.save_search_batch(&StoreSearchBatchRequest {
                batch: FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "batch-esd-p02".to_owned(),
                    provider_id: "asf.catalog".to_owned(),
                    created_at: "2026-11-05T00:00:00Z".to_owned(),
                    aoi_name: "ESD AllMatch AOI".to_owned(),
                    aoi_geojson: None,
                    query: Map::new(),
                    search_stats: None,
                    candidates: vec![s1_burst_candidate_item(
                        anchor_id,
                        84,
                        "ASCENDING",
                        "2024-01-15T01:23:45Z",
                        parent_slc,
                    )],
                },
                workbench: SearchWorkbenchState {
                    batch_id: "batch-esd-p02".to_owned(),
                    checked_item_ids: Vec::new(),
                    page_index: 0,
                    page_size: 50,
                    revision: 0,
                },
                activate_workbench: true,
            })?;
            Ok(())
        })
        .unwrap();

        let preview = app
            .preview_all_match_task(BatchAllMatchPreviewRequest {
                batch_id: "batch-esd-p02".to_owned(),
                revision: 0,
                predicate_version: ALL_MATCH_PREDICATE_VERSION_V1,
                predicate: BatchSelectionPredicate::default(),
                exclusions: Vec::new(),
            })
            .expect("preview succeeds");

        let output_root = root.join("downloads");
        fs::create_dir_all(&output_root).unwrap();
        let outcome = app
            .create_all_match_task_with_preflight(
                BatchAllMatchCreateTaskRequest {
                    batch_id: "batch-esd-p02".to_owned(),
                    revision: 0,
                    predicate_version: ALL_MATCH_PREDICATE_VERSION_V1,
                    predicate: BatchSelectionPredicate::default(),
                    exclusions: Vec::new(),
                    expected_membership_digest: preview.membership_digest,
                    options: UnifiedCreateTaskOptions {
                        output_root: output_root.clone(),
                        layout: DownloadLayout::Direct,
                        concurrency: 1,
                        include_precise_orbit: Some(false),
                        reacquire_requested: false,
                        reconstruct_safe: true,
                        enforce_esd_min_bursts: false,
                        group_by_track_subdir: true,
                        extra_s1_esd_bursts: vec![sample_extra_esd_burst(
                            neighbor_id,
                            anchor_id,
                            84,
                            "ASCENDING",
                            Some(parent_slc),
                        )],
                    },
                },
                &AllowPreflight,
            )
            .expect("create_all_match_task_with_preflight with extra_s1_esd_bursts must succeed");

        app.mutate_business_store(|store| {
            let task = store
                .load_task(&outcome.task.task_id)?
                .expect("all-match task exists");
            assert_eq!(
                task.snapshot.candidates.len(),
                4,
                "all-match task must include both anchor (2) and extra ESD neighbor (2) assets"
            );
            for item in &task.snapshot.candidates {
                let subdir = item
                    .metadata
                    .get("s1_track_subdir")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                assert_eq!(
                    subdir, "T084_ASC",
                    "all burst assets must carry T084_ASC track subdir, got: {subdir}"
                );
            }
            Ok(())
        })
        .unwrap();

        app.shutdown().expect("shutdown succeeds");
        drop(app);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn all_match_preview_returns_full_batch_track_summaries_across_multiple_pages() {
        let root = std::env::temp_dir().join(format!("p1-1-track-summaries-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let app = test_service(&root.join("tasks.sqlite3"));

        app.mutate_business_store(|store| {
            let mut candidates = Vec::new();
            for i in 0..40usize {
                candidates.push(s1_burst_candidate_item(
                    &format!("S1A_{:06}_IW2_20240115T012345_VV_A{i:03}-BURST", 52600 + i),
                    84,
                    "ASCENDING",
                    "2024-01-15T01:23:45Z",
                    "S1A_IW_SLC__1SDV_20240115T012330_20240115T012358_052110_064C6D_1111",
                ));
            }
            for i in 0..25usize {
                candidates.push(s1_burst_candidate_item(
                    &format!("S1A_{:06}_IW2_20240116T101112_VV_D{i:03}-BURST", 61200 + i),
                    157,
                    "DESCENDING",
                    "2024-01-16T10:11:12Z",
                    "S1A_IW_SLC__1SDV_20240116T101100_20240116T101128_052125_064D01_2222",
                ));
            }
            store.save_search_batch(&StoreSearchBatchRequest {
                batch: FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "batch-multipage-tracks".to_owned(),
                    provider_id: "asf.catalog".to_owned(),
                    created_at: "2026-11-05T00:00:00Z".to_owned(),
                    aoi_name: "MultiPage AOI".to_owned(),
                    aoi_geojson: None,
                    query: Map::new(),
                    search_stats: None,
                    candidates,
                },
                workbench: SearchWorkbenchState {
                    batch_id: "batch-multipage-tracks".to_owned(),
                    checked_item_ids: Vec::new(),
                    page_index: 0,
                    page_size: 20,
                    revision: 0,
                },
                activate_workbench: true,
            })?;
            Ok(())
        })
        .unwrap();

        let full_preview = app
            .preview_all_match_task(BatchAllMatchPreviewRequest {
                batch_id: "batch-multipage-tracks".to_owned(),
                revision: 0,
                predicate_version: ALL_MATCH_PREDICATE_VERSION_V1,
                predicate: BatchSelectionPredicate::default(),
                exclusions: Vec::new(),
            })
            .expect("full preview succeeds");
        assert_eq!(full_preview.matched_count, 65);
        assert_eq!(full_preview.track_summaries.len(), 2);
        assert_eq!(full_preview.track_summaries[0].relative_orbit, 84);
        assert_eq!(
            full_preview.track_summaries[0].pass_direction.as_deref(),
            Some("ASCENDING")
        );
        assert_eq!(full_preview.track_summaries[0].count, 40);
        assert_eq!(full_preview.track_summaries[1].relative_orbit, 157);
        assert_eq!(
            full_preview.track_summaries[1].pass_direction.as_deref(),
            Some("DESCENDING")
        );
        assert_eq!(full_preview.track_summaries[1].count, 25);

        let filtered_preview = app
            .preview_all_match_task(BatchAllMatchPreviewRequest {
                batch_id: "batch-multipage-tracks".to_owned(),
                revision: 0,
                predicate_version: ALL_MATCH_PREDICATE_VERSION_V1,
                predicate: BatchSelectionPredicate {
                    relative_orbit: Some(157),
                    orbit_direction: Some("descending".to_owned()),
                    ..BatchSelectionPredicate::default()
                },
                exclusions: Vec::new(),
            })
            .expect("filtered preview succeeds");
        assert_eq!(filtered_preview.matched_count, 25);
        assert_eq!(filtered_preview.admissible_count, 25);
        assert_eq!(filtered_preview.track_summaries.len(), 1);
        assert_eq!(filtered_preview.track_summaries[0].relative_orbit, 157);
        assert_eq!(filtered_preview.track_summaries[0].count, 25);

        app.shutdown().expect("shutdown succeeds");
        drop(app);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn burst_duplicate_precheck_ignores_flat_root_and_honors_all_matching_predicate() {
        let root = std::env::temp_dir().join(format!("p1-4-burst-precheck-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let app = test_service(&root.join("tasks.sqlite3"));

        let t84_id = "S1A_052651_IW2_20240115T012345_VV_ABCD-BURST";
        let t157_id = "S1A_061201_IW2_20240116T101112_VV_EFGH-BURST";

        app.mutate_business_store(|store| {
            store.save_search_batch(&StoreSearchBatchRequest {
                batch: FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "batch-precheck-p14".to_owned(),
                    provider_id: "asf.catalog".to_owned(),
                    created_at: "2026-11-05T00:00:00Z".to_owned(),
                    aoi_name: "Precheck AOI".to_owned(),
                    aoi_geojson: None,
                    query: Map::new(),
                    search_stats: None,
                    candidates: vec![
                        s1_burst_candidate_item(
                            t84_id,
                            84,
                            "ASCENDING",
                            "2024-01-15T01:23:45Z",
                            "S1A_IW_SLC__1SDV_20240115T012330_20240115T012358_052110_064C6D_1111",
                        ),
                        s1_burst_candidate_item(
                            t157_id,
                            157,
                            "DESCENDING",
                            "2024-01-16T10:11:12Z",
                            "S1A_IW_SLC__1SDV_20240116T101100_20240116T101128_052125_064D01_2222",
                        ),
                    ],
                },
                workbench: SearchWorkbenchState {
                    batch_id: "batch-precheck-p14".to_owned(),
                    checked_item_ids: Vec::new(),
                    page_index: 0,
                    page_size: 50,
                    revision: 0,
                },
                activate_workbench: true,
            })?;
            Ok(())
        })
        .unwrap();

        let mut valid_tiff = Vec::new();
        valid_tiff.extend_from_slice(b"II");
        valid_tiff.extend_from_slice(&42u16.to_le_bytes());
        valid_tiff.extend_from_slice(&8u32.to_le_bytes());
        valid_tiff.extend_from_slice(&4u16.to_le_bytes());
        for (tag, val) in [(256u16, 1u32), (257, 1), (273, 62), (279, 4)] {
            valid_tiff.extend_from_slice(&tag.to_le_bytes());
            valid_tiff.extend_from_slice(&4u16.to_le_bytes());
            valid_tiff.extend_from_slice(&1u32.to_le_bytes());
            valid_tiff.extend_from_slice(&val.to_le_bytes());
        }
        valid_tiff.extend_from_slice(&0u32.to_le_bytes());
        valid_tiff.extend_from_slice(&[0u8; 4]);

        let out_dir = root.join("downloads");
        fs::create_dir_all(&out_dir).unwrap();
        fs::write(out_dir.join(format!("{t84_id}.tiff")), &valid_tiff).unwrap();
        fs::write(out_dir.join(format!("{t84_id}.tiff.part")), vec![0u8; 512]).unwrap();

        let flat_check = app
            .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
                scenes: Vec::new(),
                target_dir: Some(out_dir.to_string_lossy().into_owned()),
                search_batch_id: Some("batch-precheck-p14".to_owned()),
                selected_ids: vec![t84_id.to_owned()],
                all_matching: false,
                group_by_track_subdir: false,
                predicate: None,
            })
            .expect("flat check succeeds");
        assert!(
            flat_check.existing_scenes.is_empty(),
            "flat root .tiff must not be misidentified as an existing Burst"
        );
        assert!(
            flat_check.corrupted_or_incomplete.is_empty(),
            "flat root .tiff.part must not be misidentified as a corrupted Burst"
        );

        let real_subdir = out_dir.join("T084_ASC").join(t84_id);
        fs::create_dir_all(&real_subdir).unwrap();
        fs::write(real_subdir.join(format!("{t84_id}.tiff")), &valid_tiff).unwrap();
        fs::write(
            real_subdir.join(format!("{t84_id}.xml")),
            b"<?xml version=\"1.0\"?><product/>",
        )
        .unwrap();

        let track84_check = app
            .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
                scenes: Vec::new(),
                target_dir: Some(out_dir.to_string_lossy().into_owned()),
                search_batch_id: Some("batch-precheck-p14".to_owned()),
                selected_ids: Vec::new(),
                all_matching: true,
                group_by_track_subdir: true,
                predicate: Some(BatchSelectionPredicate {
                    relative_orbit: Some(84),
                    orbit_direction: Some("ascending".to_owned()),
                    ..BatchSelectionPredicate::default()
                }),
            })
            .expect("track 84 precheck succeeds");
        assert_eq!(track84_check.existing_scenes.len(), 1);
        assert_eq!(track84_check.existing_scenes[0].scene_id, t84_id);

        let track157_check = app
            .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
                scenes: Vec::new(),
                target_dir: Some(out_dir.to_string_lossy().into_owned()),
                search_batch_id: Some("batch-precheck-p14".to_owned()),
                selected_ids: Vec::new(),
                all_matching: true,
                group_by_track_subdir: true,
                predicate: Some(BatchSelectionPredicate {
                    relative_orbit: Some(157),
                    orbit_direction: Some("descending".to_owned()),
                    ..BatchSelectionPredicate::default()
                }),
            })
            .expect("track 157 precheck succeeds");
        assert!(
            track157_check.existing_scenes.is_empty(),
            "all_matching precheck with track 157 predicate must not return track 84 matches"
        );

        app.shutdown().expect("shutdown succeeds");
        drop(app);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn s1_burst_safe_companion_envelope_covers_anchor_and_northward_esd_neighbor_bbox_dates_and_parent_slcs(
    ) {
        let anchor_id = "S1A_052651_IW2_20240115T235958_VV_ABCD-BURST";
        let neighbor_id = "S1A_052652_IW2_20240116T000001_VV_ABCD-BURST";
        let anchor_parent_slc =
            "S1A_IW_SLC__1SDV_20240115T235935_20240116T000002_052110_064C6D_1111";
        let neighbor_parent_slc =
            "S1A_IW_SLC__1SDV_20240115T235959_20240116T000026_052110_064C6D_2222";

        let mut anchor = s1_burst_candidate_item(
            anchor_id,
            84,
            "ASCENDING",
            "2024-01-15T23:59:58Z",
            anchor_parent_slc,
        );
        anchor.footprint_geojson = Some(
            json!({
                "type": "Polygon",
                "coordinates": [[[110.0, 29.0], [110.5, 29.0], [110.5, 29.3], [110.0, 29.3], [110.0, 29.0]]]
            })
            .as_object()
            .unwrap()
            .clone(),
        );

        let mut extra = sample_extra_esd_burst(
            neighbor_id,
            anchor_id,
            84,
            "ASCENDING",
            Some(neighbor_parent_slc),
        );
        extra.acquisition_datetime = Some("2024-01-16T00:00:01Z".to_owned());
        extra.footprint_geojson = Some(
            json!({
                "type": "Polygon",
                "coordinates": [[[110.0, 29.3], [110.5, 29.3], [110.5, 29.6], [110.0, 29.6], [110.0, 29.3]]]
            })
            .as_object()
            .unwrap()
            .clone(),
        );
        extra.bbox = Some([110.0, 29.3, 110.5, 29.6]);

        let valid_anchors = HashSet::from([anchor_id]);
        let active_anchors = HashSet::from([anchor_id]);
        let combined = combine_burst_sources_with_esd_neighbors(
            &[anchor],
            &[extra],
            &valid_anchors,
            &active_anchors,
        )
        .expect("combined burst sources succeed");
        assert_eq!(combined.len(), 2);

        assert!(combined[1].footprint_geojson.is_some());
        assert_eq!(
            combined[1].metadata.get("bbox"),
            Some(&json!([110.0, 29.3, 110.5, 29.6]))
        );

        let union =
            compute_s1_burst_safe_companion_bbox(&combined, Some([110.1, 29.1, 110.4, 29.2]));
        assert_eq!(union, Some([110.0, 29.0, 110.5, 29.6]));

        let dates: std::collections::BTreeSet<&str> = combined
            .iter()
            .filter_map(|item| item.acquisition_datetime.as_deref().map(|dt| &dt[..10]))
            .collect();
        assert_eq!(
            dates,
            std::collections::BTreeSet::from(["2024-01-15", "2024-01-16"])
        );

        let parent_slcs: std::collections::BTreeSet<String> = combined
            .iter()
            .filter_map(|item| {
                Value::Object(item.metadata.clone())
                    .pointer("/native_metadata/raw_authority/umm/InputGranules/0")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            })
            .collect();
        assert_eq!(
            parent_slcs,
            std::collections::BTreeSet::from([
                anchor_parent_slc.to_owned(),
                neighbor_parent_slc.to_owned()
            ])
        );
    }

    #[test]
    fn extra_s1_esd_burst_input_accepts_projected_shape_and_rejects_lookup_only_fields() {
        let projected = json!({
            "product_id": "S1A_052652_IW2_20240115T012348_VV_ABCD-BURST",
            "anchor_source_item_id": "S1A_052651_IW2_20240115T012345_VV_ABCD-BURST",
            "parent_scene_id": "S1A_IW_SLC__1SDV_20240115T012330_20240115T012358_052110_064C6D_2222",
            "platform": "S1A",
            "acquisition_datetime": "2024-01-15T01:23:48Z",
            "relative_orbit": 84,
            "pass_direction": "ASCENDING",
            "subswath": "IW2",
            "polarization": "VV",
            "relative_burst_id": 52652,
            "absolute_burst_id": 999002,
            "full_burst_id": "084_052652_IW2",
            "burst_index": 1,
            "tiff_url": format!("https://{TEST_ASF_BURST_HOST}/scene/burst.tiff"),
            "tiff_file_name": "burst.tiff",
            "tiff_size_bytes": 2048,
            "xml_url": format!("https://{TEST_ASF_BURST_HOST}/scene/burst.xml"),
            "xml_file_name": "burst.xml",
            "xml_size_bytes": 512,
            "footprint_geojson": {
                "type": "Polygon",
                "coordinates": [[[110.0, 29.0], [110.5, 29.0], [110.5, 29.5], [110.0, 29.5], [110.0, 29.0]]]
            },
            "bbox": [110.0, 29.0, 110.5, 29.5]
        });
        let parsed: ExtraS1EsdBurstInput = serde_json::from_value(projected.clone())
            .expect("projected ExtraS1EsdBurstInput payload must deserialize cleanly");
        assert_eq!(parsed.relative_orbit, Some(84));
        assert_eq!(parsed.bbox, Some([110.0, 29.0, 110.5, 29.5]));

        for forbidden_key in ["direction", "acquisition_date"] {
            let mut raw_lookup = projected.clone();
            raw_lookup
                .as_object_mut()
                .unwrap()
                .insert(forbidden_key.to_owned(), json!("unexpected"));
            let err = serde_json::from_value::<ExtraS1EsdBurstInput>(raw_lookup)
                .expect_err("lookup-only field must be rejected by deny_unknown_fields");
            assert!(
                err.to_string().contains(forbidden_key),
                "unexpected serde error for {forbidden_key}: {err}"
            );
        }
    }

    #[test]
    fn union_wrapped_bboxes_produces_tight_antimeridian_crossing_envelope() {
        let east_of_idl = [179.0, 0.0, 180.0, 1.0];
        let west_of_idl = [-180.0, 0.0, -179.0, 1.0];
        assert_eq!(
            union_wrapped_bboxes([east_of_idl, west_of_idl]),
            Some([179.0, 0.0, -179.0, 1.0])
        );
        // Order independent
        assert_eq!(
            union_wrapped_bboxes([west_of_idl, east_of_idl]),
            Some([179.0, 0.0, -179.0, 1.0])
        );
        // Disjoint scenes straddling the antimeridian still pick the minimal arc
        assert_eq!(
            union_wrapped_bboxes([[179.0, 0.0, 179.5, 1.0], [-179.5, 0.0, -179.0, 1.0]]),
            Some([179.0, 0.0, -179.0, 1.0])
        );
        // Already-crossing bbox merges cleanly with an adjacent normal bbox
        assert_eq!(
            union_wrapped_bboxes([[179.0, 0.0, -179.0, 1.0], [178.5, -0.5, 179.5, 0.5]]),
            Some([178.5, -0.5, -179.0, 1.0])
        );
        // Ordinary non-crossing union unchanged
        assert_eq!(
            union_wrapped_bboxes([[105.0, 25.0, 105.5, 25.6], [105.3, 25.2, 105.8, 25.9]]),
            Some([105.0, 25.0, 105.8, 25.9])
        );
        // Prime meridian crossing stays unwrapped
        assert_eq!(
            union_wrapped_bboxes([[-10.0, 1.0, 10.0, 2.0], [5.0, 0.0, 12.0, 3.0]]),
            Some([-10.0, 0.0, 12.0, 3.0])
        );
        // Exact ±180 edges keep their side sign
        assert_eq!(
            union_wrapped_bboxes([[170.0, 0.0, 180.0, 1.0]]),
            Some([170.0, 0.0, 180.0, 1.0])
        );
        assert_eq!(
            union_wrapped_bboxes([[-180.0, 0.0, -170.0, 1.0]]),
            Some([-180.0, 0.0, -170.0, 1.0])
        );
        // Full-circle union collapses to [-180, 180]
        assert_eq!(
            union_wrapped_bboxes([[0.0, -10.0, 180.0, 10.0], [-180.0, -10.0, 0.0, 10.0]]),
            Some([-180.0, -10.0, 180.0, 10.0])
        );
    }
}
