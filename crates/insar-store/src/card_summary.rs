//! Materialized, language-neutral task card summary extraction (`TaskCardSummaryV1`).
//!
//! Computes a bounded (`<= 4096` byte JSON), deterministic, language-neutral summary
//! across ALL selected items of a task once at creation (and updates terminal outcomes
//! once at completion/archive/deliverables settlement). The Download Center renders
//! collapsed task cards synchronously on frame 1 from this summary without issuing
//! `task_item_page` or `task_events` IPC calls.

use std::collections::{HashMap, HashSet};

use insar_core::{
    SnapshotItem, TaskCardSummaryDemDeliverables, TaskCardSummaryNisarSubset,
    TaskCardSummaryStitchMode, TaskCardSummaryStitchOutcome, TaskCardSummaryStitchStatus,
    TaskCardSummaryV1, TaskCardSummaryValueList, TaskLifecycleStatus, TaskOperationDescriptor,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{Map, Value};

use crate::dem_deliverables::{load_task_dem_deliverables, StoreTaskDemDeliverable};
use crate::repository::{
    hydrate_task_snapshot_for_runtime, load_task_membership_additions_batched,
};
use crate::snapshot_codec::decode_any_snapshot;
use crate::StoreError;

/// Maximum UTF-8 byte budget for a persisted serialized `TaskCardSummaryV1`.
pub const CARD_SUMMARY_MAX_JSON_BYTES: usize = 4096;

/// Maximum deduplicated values kept inline per `TaskCardSummaryValueList`.
const MAX_INLINE_VALUES: usize = 12;

/// Maximum UTF-8 char length per string item inside a `TaskCardSummaryValueList`.
const MAX_VALUE_CHARS: usize = 64;

/// Persisted multiframe synthesis event summary used to derive `stitch_outcome`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardSummarySynthesisEvent {
    pub sequence: i64,
    pub event_type: String,
    pub item_id: Option<String>,
    pub payload_json: Option<String>,
    pub error_json: Option<String>,
}

/// Full in-memory context required to compute a task's `TaskCardSummaryV1`.
pub struct TaskCardSummaryContext<'a> {
    pub task_id: &'a str,
    pub batch_id: &'a str,
    pub provider_id: &'a str,
    pub dataset_id: Option<&'a str>,
    pub task_type: Option<&'a str>,
    pub status: Option<&'a TaskLifecycleStatus>,
    pub selected_item_ids: &'a [String],
    pub completed_item_ids: Option<&'a [String]>,
    pub skipped_item_ids: &'a [String],
    pub selected_products: &'a [SnapshotItem],
    pub query: &'a Map<String, Value>,
    pub operation: Option<&'a TaskOperationDescriptor>,
    pub destinations_by_item: &'a HashMap<String, String>,
    pub dem_deliverables_by_item: &'a HashMap<String, Vec<StoreTaskDemDeliverable>>,
    pub synthesis_events: &'a [CardSummarySynthesisEvent],
}

#[derive(Default)]
struct ValueListBuilder {
    seen: HashSet<String>,
    values: Vec<String>,
    total_unique_count: u64,
}

impl ValueListBuilder {
    fn push(&mut self, raw: &str) {
        let _ = self.push_and_note(raw);
    }

    fn push_and_note(&mut self, raw: &str) -> bool {
        let trimmed = raw.trim();
        if trimmed.is_empty() || contains_cloud_cover_token(trimmed) {
            return false;
        }
        let bounded = truncate_unicode_and_utf16(trimmed, MAX_VALUE_CHARS);
        if bounded.is_empty() {
            return false;
        }
        if self.seen.insert(bounded.clone()) {
            self.total_unique_count = self.total_unique_count.saturating_add(1);
            if self.values.len() < MAX_INLINE_VALUES {
                self.values.push(bounded);
            }
        }
        true
    }

    fn extend<I, S>(&mut self, items: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for item in items {
            self.push(item.as_ref());
        }
    }

    fn build(self) -> Option<TaskCardSummaryValueList> {
        (self.total_unique_count > 0).then_some(TaskCardSummaryValueList {
            values: self.values,
            total_unique_count: self.total_unique_count,
        })
    }
}

/// Truncates `raw` cleanly at char boundaries so BOTH Unicode scalar count
/// (`chars().count()`) and UTF-16 code unit count (`encode_utf16().count()`)
/// stay `<= max_units`.
fn truncate_unicode_and_utf16(raw: &str, max_units: usize) -> String {
    let mut utf16_count = 0usize;
    let mut end_byte = 0usize;
    for (scalar_count, ch) in raw.chars().enumerate() {
        let next_utf16 = utf16_count + ch.len_utf16();
        if scalar_count >= max_units || next_utf16 > max_units {
            break;
        }
        utf16_count = next_utf16;
        end_byte += ch.len_utf8();
    }
    raw[..end_byte].to_owned()
}

fn strip_prefix_ascii_case<'a>(raw: &'a str, prefix: &str) -> Option<&'a str> {
    let head = raw.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        raw.get(prefix.len()..)
    } else {
        None
    }
}

/// Strictly excludes any cloud-cover metadata/tokens from materialized card summaries.
pub fn contains_cloud_cover_token(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.contains("cloudcover")
        || lower.contains("cloud_cover")
        || lower.contains("cloud-cover")
        || lower.contains("cloud cover")
        || lower.contains("cloudfraction")
        || lower.contains("cloud_fraction")
        || lower.contains("cloud-fraction")
        || lower.contains("cloud fraction")
        || lower.contains("cloudiness")
        || lower.contains("total_cloud")
        || raw.contains("云量")
        || raw.contains("雲量")
}

fn json_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

fn json_bool(map: Option<&Map<String, Value>>, key: &str) -> Option<bool> {
    map.and_then(|m| m.get(key)).and_then(Value::as_bool)
}

fn json_pos_int_str(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if let Some(num) = value.as_u64() {
        return (num > 0).then(|| num.to_string());
    }
    if let Some(num) = value.as_i64() {
        return (num > 0).then(|| num.to_string());
    }
    if let Some(s) = value.as_str() {
        let trimmed = s.trim();
        if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(parsed) = trimmed.parse::<u64>() {
                if parsed > 0 {
                    return Some(parsed.to_string());
                }
            }
        }
    }
    None
}

fn item_metadata(item: &SnapshotItem) -> Option<&Map<String, Value>> {
    (!item.metadata.is_empty()).then_some(&item.metadata)
}

fn item_properties(meta: Option<&Map<String, Value>>) -> Option<&Map<String, Value>> {
    meta.and_then(|m| m.get("properties"))
        .and_then(Value::as_object)
}

fn item_payload(item: &SnapshotItem) -> Option<&Map<String, Value>> {
    if !item.payload.is_empty() {
        return Some(&item.payload);
    }
    item_metadata(item).and_then(|meta| meta.get("payload").and_then(Value::as_object))
}

fn item_effective_destination<'a>(
    item: &'a SnapshotItem,
    destinations_by_item: &'a HashMap<String, String>,
) -> Option<&'a str> {
    if let Some(dest) = destinations_by_item
        .get(&item.item_id)
        .map(String::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        return Some(dest);
    }
    item_metadata(item).and_then(|m| json_str(m.get("destination")))
}

fn item_text_candidates<'a>(item: &'a SnapshotItem, destination: Option<&'a str>) -> Vec<&'a str> {
    let meta = item_metadata(item);
    let props = item_properties(meta);
    let raw = [
        meta.and_then(|m| json_str(m.get("provider_product_id"))),
        meta.and_then(|m| json_str(m.get("primary_file_name"))),
        meta.and_then(|m| json_str(m.get("landsat_product_id"))),
        meta.and_then(|m| json_str(m.get("scene_id"))),
        props.and_then(|p| json_str(p.get("ID"))),
        props.and_then(|p| json_str(p.get("landsat_product_id"))),
        Some(item.display_name.trim()).filter(|v| !v.is_empty()),
        Some(item.item_id.trim()).filter(|v| !v.is_empty()),
        destination.map(str::trim).filter(|v| !v.is_empty()),
    ];
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(raw.len());
    for entry in raw.into_iter().flatten() {
        if seen.insert(entry) {
            out.push(entry);
        }
    }
    out
}

fn resolve_source_provider_id<'a>(
    provider_id: &'a str,
    query: &'a Map<String, Value>,
    operation: Option<&'a TaskOperationDescriptor>,
) -> &'a str {
    query
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .or_else(|| {
            operation
                .and_then(|op| op.payload.get("provider"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
        })
        .unwrap_or(provider_id)
}

pub(crate) fn is_orbit_task(
    auxiliary_kind: Option<&str>,
    dataset_id: Option<&str>,
    source_provider_id: &str,
) -> bool {
    let aux = auxiliary_kind.unwrap_or("").trim().to_ascii_lowercase();
    let ds = dataset_id.unwrap_or("").trim().to_ascii_lowercase();
    let sp = source_provider_id.trim().to_ascii_lowercase();
    aux == "aux_poeorb"
        || aux == "aux_resorb"
        || sp == "orbit.sentinel-1.poeorb.v1"
        || sp == "sentinel1.orbit"
        || ds == "poeorb"
        || ds == "resorb"
}

fn is_dem_task(
    dataset_id: Option<&str>,
    source_provider_id: &str,
    operation: Option<&TaskOperationDescriptor>,
) -> bool {
    if operation.is_some_and(|op| op.kind.eq_ignore_ascii_case("dem")) {
        return true;
    }
    let ds = dataset_id.unwrap_or("").trim().to_ascii_uppercase();
    let sp = source_provider_id.trim().to_ascii_uppercase();
    ds.starts_with("DEM.")
        || sp.starts_with("DEM.")
        || matches!(
            ds.as_str(),
            "COP30"
                | "COP90"
                | "FABDEM"
                | "NASADEM"
                | "SRTMGL1"
                | "SRTM_GL1"
                | "SRTM_GL1_ELLIPSOIDAL"
                | "SRTMGL3"
                | "SRTM_GL3"
                | "AW3D30"
                | "AW3D30_ELLIPSOIDAL"
                | "ASTER_GDEM"
                | "ASTER_GDEM_V3"
                | "ASTGTM"
                | "GEM15"
                | "GEM15_DTM"
                | "GEM15_DSM"
                | "NISAR_DEM"
        )
}

fn has_explicit_nisar_token(raw: &str) -> bool {
    let upper = raw.trim().to_ascii_uppercase();
    upper.contains("NISAR") || upper.contains("LSAR") || upper.contains("SSAR")
}

fn is_nisar_radar_task(
    dataset_id: Option<&str>,
    provider_id: &str,
    source_provider_id: &str,
    task_type: Option<&str>,
    operation: Option<&TaskOperationDescriptor>,
    items: &[&SnapshotItem],
) -> bool {
    if is_dem_task(dataset_id, source_provider_id, operation) {
        return false;
    }
    let ds = dataset_id.unwrap_or("").trim().to_ascii_lowercase();
    let prov = provider_id.trim().to_ascii_lowercase();
    let sp = source_provider_id.trim().to_ascii_lowercase();
    let tt = task_type.unwrap_or("").trim().to_ascii_lowercase();

    if tt.starts_with("nisar")
        || ds == "bhoonidhi_sband_products"
        || sp == "open_geodata.bhoonidhi_sband_products"
        || has_explicit_nisar_token(&ds)
        || has_explicit_nisar_token(&sp)
    {
        return true;
    }

    let has_non_nisar = tt.starts_with("sentinel")
        || tt.starts_with("landsat")
        || tt.starts_with("alos")
        || tt.starts_with("gacos")
        || is_non_nisar_platform(&ds)
        || is_non_nisar_platform(&sp)
        || is_non_nisar_platform(&prov)
        || is_non_nisar_platform(&tt);
    if has_non_nisar {
        return false;
    }

    has_explicit_nisar_token(&prov)
        || items.iter().any(|item| {
            has_explicit_nisar_token(&item.display_name)
                || has_explicit_nisar_token(&item.item_id)
                || item_metadata(item)
                    .and_then(|m| json_str(m.get("dataset")))
                    .is_some_and(has_explicit_nisar_token)
        })
}

fn is_non_nisar_platform(lower: &str) -> bool {
    [
        "sentinel",
        "landsat",
        "alos",
        "palsar",
        "gacos",
        "era5",
        "noaa",
        "modis",
        "enmap",
        "emit",
        "ecostress",
        "worldcover",
        "jrc",
        "liss",
        "irs",
        "opera",
        "eos-04",
        "hls",
    ]
    .iter()
    .any(|tok| lower.contains(tok))
        || lower.starts_with("s1a")
        || lower.starts_with("s1b")
        || lower.starts_with("s1c")
}

fn is_atmosphere_task(
    dataset_id: Option<&str>,
    provider_id: &str,
    source_provider_id: &str,
    operation: Option<&TaskOperationDescriptor>,
) -> (bool, bool) {
    if operation.is_some_and(|op| op.kind.eq_ignore_ascii_case("gacos")) {
        return (true, true);
    }
    let joined = format!(
        "{} {} {}",
        dataset_id.unwrap_or(""),
        provider_id,
        source_provider_id
    )
    .to_ascii_lowercase();
    let is_gacos = joined.contains("gacos");
    let is_atmo = is_gacos
        || joined.contains("era5")
        || joined.contains("noaa")
        || joined.contains("sentinel-5p")
        || joined.contains("sentinel5p")
        || joined.contains("s5p");
    (is_atmo, is_gacos)
}

fn is_optical_task(
    dataset_id: Option<&str>,
    provider_id: &str,
    source_provider_id: &str,
    task_type: Option<&str>,
    query: &Map<String, Value>,
) -> bool {
    if query
        .get("delivery_kind")
        .and_then(Value::as_str)
        .is_some_and(|kind| {
            matches!(
                kind,
                "sentinel2_cdse_safe_archive_batch"
                    | "landsat_c2_l2_asset_batch"
                    | "landsat_c2_l2_bundle_batch"
                    | "sentinel2_l2a_analysis_band_batch"
                    | "sentinel2_l1c_band_batch"
                    | "hls_multiband_batch"
            )
        })
    {
        return true;
    }
    let tt = task_type.unwrap_or("").trim().to_ascii_lowercase();
    if tt == "sentinel2_band_subset" || tt.starts_with("landsat") || tt.starts_with("sentinel2") {
        return true;
    }
    let joined = format!(
        "{} {} {} {}",
        dataset_id.unwrap_or(""),
        provider_id,
        source_provider_id,
        tt
    )
    .to_ascii_lowercase();
    [
        "landsat",
        "hls",
        "sentinel-2",
        "sentinel2",
        "sentinel-3",
        "sentinel3",
        "liss",
        "irs-1a",
        "irs1a",
        "enmap",
        "emit",
        "ecostress",
        "modis",
        "black_marble",
        "nighttime",
        "viirs",
        "worldcover",
        "jrc",
        "global_surface_water",
        "optical",
    ]
    .iter()
    .any(|tok| joined.contains(tok))
}

fn is_other_sar_task(
    dataset_id: Option<&str>,
    provider_id: &str,
    source_provider_id: &str,
    task_type: Option<&str>,
    items: &[&SnapshotItem],
) -> bool {
    let tt = task_type.unwrap_or("").trim().to_ascii_lowercase();
    let joined = format!(
        "{} {} {} {}",
        dataset_id.unwrap_or(""),
        provider_id,
        source_provider_id,
        tt
    )
    .to_ascii_lowercase();
    if [
        "sentinel-1",
        "sentinel1",
        "slc-burst",
        "s1-burst",
        "opera",
        "alos",
        "palsar",
        "eos-04",
        "eos04",
        "sar",
    ]
    .iter()
    .any(|tok| joined.contains(tok))
    {
        return true;
    }
    items.iter().any(|item| {
        let up = item.display_name.to_ascii_uppercase();
        up.starts_with("S1A_")
            || up.starts_with("S1B_")
            || up.starts_with("S1C_")
            || up.starts_with("S1_")
            || up.starts_with("OPERA_")
            || up.starts_with("ALOS")
    })
}

fn is_bare_burst_asset_filename(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Some((stem, ext)) = trimmed.rsplit_once('.') else {
        return false;
    };
    let ext_ok = ext.eq_ignore_ascii_case("tiff")
        || ext.eq_ignore_ascii_case("tif")
        || ext.eq_ignore_ascii_case("xml");
    ext_ok
        && (1..=16).contains(&stem.len())
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_numeric_only(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    let mut parts = trimmed.split('_');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(a), Some(b), Some(c), None) => {
            !a.is_empty()
                && !b.is_empty()
                && !c.is_empty()
                && a.bytes().all(|ch| ch.is_ascii_digit())
                && b.bytes().all(|ch| ch.is_ascii_digit())
                && c.bytes().all(|ch| ch.is_ascii_digit())
        }
        _ => false,
    }
}

fn burst_folder_from_destination(dest: Option<&str>) -> Option<String> {
    let dest = dest?.trim();
    if dest.is_empty() {
        return None;
    }
    let parts: Vec<&str> = dest
        .split(['/', '\\'])
        .map(str::trim)
        .filter(|seg| !seg.is_empty())
        .collect();
    if parts.len() < 2 {
        return None;
    }
    for seg in parts[..parts.len() - 1].iter().rev() {
        if seg.to_ascii_uppercase().ends_with("-BURST") && !is_bare_burst_asset_filename(seg) {
            return Some((*seg).to_owned());
        }
    }
    None
}

fn is_burst_entry(
    display_name: &str,
    meta: Option<&Map<String, Value>>,
    dest: Option<&str>,
) -> bool {
    if let Some(m) = meta {
        if json_str(m.get("dataset")).is_some_and(|v| v.eq_ignore_ascii_case("SLC-BURST"))
            || json_str(m.get("product_family")).is_some_and(|v| v.eq_ignore_ascii_case("BURST"))
            || json_str(m.get("source_item_id"))
                .is_some_and(|v| v.to_ascii_uppercase().starts_with("ASF::SLC-BURST::"))
            || m.contains_key("burst_asset_policy")
            || m.get("burst").is_some_and(Value::is_object)
        {
            return true;
        }
    }
    if dest.is_some_and(|d| {
        d.split(['/', '\\'])
            .any(|seg| seg.to_ascii_uppercase().ends_with("-BURST"))
    }) {
        return true;
    }
    is_bare_burst_asset_filename(display_name)
        || display_name.trim().to_ascii_uppercase().ends_with("-BURST")
}

fn format_readable_scene_id(item: &SnapshotItem, destination: Option<&str>) -> Option<String> {
    let meta = item_metadata(item);
    let raw_id = item.display_name.trim();
    let item_id = item.item_id.trim();

    if is_burst_entry(raw_id, meta, destination) {
        if let Some(product_id) = meta.and_then(|m| json_str(m.get("product_id"))) {
            if !is_bare_burst_asset_filename(product_id) {
                return Some(truncate_unicode_and_utf16(product_id, 256));
            }
        }
        if let Some(scene_id) = meta.and_then(|m| json_str(m.get("scene_id"))) {
            if !is_bare_burst_asset_filename(scene_id) {
                return Some(truncate_unicode_and_utf16(scene_id, 256));
            }
        }
        if let Some(src) = meta.and_then(|m| json_str(m.get("source_item_id"))) {
            if let Some(tail) = strip_prefix_ascii_case(src, "ASF::SLC-BURST::").map(str::trim) {
                if !tail.is_empty() && !is_bare_burst_asset_filename(tail) {
                    return Some(truncate_unicode_and_utf16(tail, 256));
                }
            }
        }
        if let Some(folder) = burst_folder_from_destination(destination) {
            return Some(truncate_unicode_and_utf16(&folder, 256));
        }
        if let Some(ppid) = meta.and_then(|m| json_str(m.get("provider_product_id"))) {
            if !is_bare_burst_asset_filename(ppid) {
                return Some(truncate_unicode_and_utf16(ppid, 256));
            }
        }
        if !raw_id.is_empty() && !is_bare_burst_asset_filename(raw_id) && !is_numeric_only(raw_id) {
            return Some(truncate_unicode_and_utf16(raw_id, 256));
        }
        let fallback = if !item_id.is_empty() { item_id } else { raw_id };
        return (!fallback.is_empty()).then(|| truncate_unicode_and_utf16(fallback, 256));
    }

    let product_from_meta = meta.and_then(|m| json_str(m.get("provider_product_id")));
    let item_tail = {
        let candidate = if !item_id.is_empty() { item_id } else { raw_id };
        candidate
            .rfind("::ITEM::")
            .and_then(|idx| candidate.get(idx + "::ITEM::".len()..))
            .map(str::trim)
            .filter(|v| !v.is_empty())
    };
    if !raw_id.is_empty() && !is_numeric_only(raw_id) && !raw_id.contains("::ITEM::") {
        return Some(truncate_unicode_and_utf16(raw_id, 256));
    }
    if let Some(p) = product_from_meta {
        return Some(truncate_unicode_and_utf16(p, 256));
    }
    if let Some(t) = item_tail {
        return Some(truncate_unicode_and_utf16(t, 256));
    }
    let fallback = if !raw_id.is_empty() { raw_id } else { item_id };
    (!fallback.is_empty()).then(|| truncate_unicode_and_utf16(fallback, 256))
}

fn normalize_frequency_token(raw: &Value) -> Option<String> {
    let s = raw.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    let upper = s.to_ascii_uppercase();
    if upper == "A" || upper == "FREQA" || upper == "FREQ_A" {
        return Some("A".to_owned());
    }
    if upper == "B" || upper == "FREQB" || upper == "FREQ_B" {
        return Some("B".to_owned());
    }
    if upper == "A+B" || upper == "AB" || upper == "A_B" {
        return Some("A+B".to_owned());
    }
    Some(upper)
}

fn normalize_subset_layer_token(raw: &Value) -> Option<String> {
    let trimmed = raw.as_str()?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains('/') {
        if let Some(last) = trimmed.rsplit('/').next().filter(|s| !s.is_empty()) {
            return Some(last.to_owned());
        }
    }
    Some(trimmed.to_owned())
}

fn is_pol_token_2letter(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_uppercase().as_str(),
        "HH" | "HV" | "VH" | "VV" | "RH" | "RV" | "LH" | "LV"
    )
}

fn decode_nisar_2char_pol(code: &str) -> Option<&'static [&'static str]> {
    match code {
        "DH" => Some(&["HH", "HV"]),
        "DV" => Some(&["VV", "VH"]),
        "SH" => Some(&["HH"]),
        "SV" => Some(&["VV"]),
        "QP" => Some(&["HH", "HV", "VH", "VV"]),
        "CR" => Some(&["RH", "RV"]),
        "CL" => Some(&["LH", "LV"]),
        "NA" => Some(&[]),
        _ => None,
    }
}

fn decode_nisar_pol_code(raw: &str) -> (Option<String>, Option<String>) {
    let code = raw.trim().to_ascii_uppercase();
    if code.is_ascii() && code.len() == 4 {
        if let (Some(p1), Some(p2)) = (code.get(..2), code.get(2..)) {
            if let (Some(list1), Some(list2)) =
                (decode_nisar_2char_pol(p1), decode_nisar_2char_pol(p2))
            {
                if p1 != "NA" || p2 != "NA" {
                    let freq = if p1 != "NA" && p2 != "NA" {
                        "A+B"
                    } else if p1 != "NA" {
                        "A"
                    } else {
                        "B"
                    };
                    let mut seen = HashSet::new();
                    let mut ordered = Vec::new();
                    for pol in list1.iter().chain(list2.iter()) {
                        if seen.insert(*pol) {
                            ordered.push(*pol);
                        }
                    }
                    let pol = (!ordered.is_empty()).then(|| ordered.join("+"));
                    return (Some(freq.to_owned()), pol);
                }
            }
        }
    }
    if code.len() == 2 && code != "NA" {
        if let Some(list) = decode_nisar_2char_pol(&code) {
            return (None, Some(list.join("+")));
        }
    }
    (None, None)
}

fn normalize_orbit_dir_token(value: Option<&Value>) -> Option<&'static str> {
    let upper = value?.as_str()?.trim().to_ascii_uppercase();
    match upper.as_str() {
        "A" | "ASC" | "ASCENDING" => Some("ascending"),
        "D" | "DESC" | "DESCENDING" => Some("descending"),
        _ => None,
    }
}

fn normalize_pol_list_string(raw: Option<&Value>) -> Option<String> {
    let value = raw?;
    if let Some(arr) = value.as_array() {
        let mut seen = HashSet::new();
        let mut tokens = Vec::new();
        for entry in arr {
            if let Some(s) = entry.as_str() {
                for tok in s.split(|c: char| c.is_whitespace() || matches!(c, ',' | '+' | '/')) {
                    let up = tok.trim().to_ascii_uppercase();
                    if !up.is_empty() && seen.insert(up.clone()) {
                        tokens.push(up);
                    }
                }
            }
        }
        return (!tokens.is_empty()).then(|| tokens.join("+"));
    }
    if let Some(s) = value.as_str() {
        let up = s.trim().to_ascii_uppercase();
        if up.is_empty() {
            return None;
        }
        let (_f, decoded_pol) = decode_nisar_pol_code(&up);
        if decoded_pol.is_some() {
            return decoded_pol;
        }
        let mut seen = HashSet::new();
        let mut tokens = Vec::new();
        for tok in up.split(|c: char| c.is_whitespace() || matches!(c, ',' | '+' | '/')) {
            let trimmed = tok.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
                tokens.push(trimmed.to_owned());
            }
        }
        return (!tokens.is_empty()).then(|| tokens.join("+"));
    }
    None
}

fn is_nisar_product_level(upper: &str) -> bool {
    matches!(
        upper,
        "RSLC" | "GSLC" | "GCOV" | "GUNW" | "GOFF" | "RIFG" | "RUNW" | "ROFF" | "SME2"
    )
}

fn detect_nisar_band_in_text(raw: &str, allow_provider_hint: bool) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let upper = trimmed.to_ascii_uppercase();
    if let Some(idx) = upper.find("NISAR_") {
        let prefix_ok = idx == 0 || !upper.as_bytes()[idx - 1].is_ascii_alphanumeric();
        let rest = upper.get(idx + "NISAR_".len()..).unwrap_or("");
        let bytes = rest.as_bytes();
        if prefix_ok
            && bytes.len() >= 6
            && (bytes[0] == b'L' || bytes[0] == b'S')
            && bytes[1].is_ascii_digit()
            && bytes[2] == b'_'
            && bytes[3].is_ascii_alphanumeric()
            && bytes[4].is_ascii_alphanumeric()
            && bytes[5] == b'_'
        {
            return Some(if bytes[0] == b'S' { "S-Band" } else { "L-Band" });
        }
    }
    if upper.contains("/SCIENCE/SSAR") {
        return Some("S-Band");
    }
    if upper.contains("/SCIENCE/LSAR") {
        return Some("L-Band");
    }
    let lower = trimmed.to_ascii_lowercase();
    let explicit_s = lower.contains("nisar.s.")
        || contains_word(&lower, "ssar")
        || contains_word(&lower, "s-band")
        || contains_word(&lower, "sband")
        || lower.contains("nisar_sband")
        || lower.contains("nisar-sband")
        || lower.contains("nisar.sband")
        || lower.contains("bhoonidhi_sband")
        || trimmed.contains("s波段")
        || trimmed.contains("S波段");
    let explicit_l = lower.contains("nisar.l.")
        || contains_word(&lower, "lsar")
        || contains_word(&lower, "l-band")
        || contains_word(&lower, "lband")
        || lower.contains("nisar_lband")
        || lower.contains("nisar-lband")
        || lower.contains("nisar.lband")
        || trimmed.contains("l波段")
        || trimmed.contains("L波段");
    if explicit_s && !explicit_l {
        return Some("S-Band");
    }
    if explicit_l && !explicit_s {
        return Some("L-Band");
    }
    if allow_provider_hint {
        let is_bhoonidhi = lower.contains("bhoonidhi") || lower.contains("isro");
        let is_asf = lower.contains("asf") || lower.contains("earthdata");
        if is_bhoonidhi && !is_asf {
            return Some("S-Band");
        }
        if is_asf && !is_bhoonidhi {
            return Some("L-Band");
        }
    }
    None
}

fn detect_nisar_product_type_in_text(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let upper = trimmed.to_ascii_uppercase();
    for lvl in [
        "RSLC", "GSLC", "GCOV", "GUNW", "GOFF", "RIFG", "RUNW", "ROFF", "SME2",
    ] {
        for (idx, _) in upper.match_indices(lvl) {
            let left_ok = idx == 0 || !upper.as_bytes()[idx - 1].is_ascii_alphanumeric();
            let right = idx + lvl.len();
            let right_ok = right == upper.len() || !upper.as_bytes()[right].is_ascii_alphanumeric();
            if left_ok && right_ok {
                return Some(lvl);
            }
        }
    }
    None
}

fn contains_word(haystack_lower: &str, word: &str) -> bool {
    let bytes = haystack_lower.as_bytes();
    for (idx, _) in haystack_lower.match_indices(word) {
        let left_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
        let right = idx + word.len();
        let right_ok = right == bytes.len() || !bytes[right].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
    }
    false
}

#[derive(Default)]
struct ParsedNisarFilename {
    freq: Option<String>,
    pol: Option<String>,
    orbit: Option<&'static str>,
    track: Option<String>,
}

fn parse_nisar_granule_filename(raw: &str) -> ParsedNisarFilename {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ParsedNisarFilename::default();
    }
    let upper = trimmed.to_ascii_uppercase();
    if let Some(idx) = upper.find("NISAR_") {
        let prefix_ok = idx == 0 || !upper.as_bytes()[idx - 1].is_ascii_alphanumeric();
        if prefix_ok {
            let parts: Vec<&str> = upper.get(idx..).unwrap_or("").split('_').collect();
            if parts.len() >= 10
                && parts[0] == "NISAR"
                && parts[1].len() == 2
                && matches!(parts[1].as_bytes()[0], b'L' | b'S')
                && matches!(parts[1].as_bytes()[1], b'1' | b'2')
                && parts[2].len() == 2
                && is_nisar_product_level(parts[3])
                && parts[4].len() == 3
                && parts[4].bytes().all(|b| b.is_ascii_digit())
                && parts[5].len() == 3
                && parts[5].bytes().all(|b| b.is_ascii_digit())
                && (parts[6] == "A" || parts[6] == "D")
                && parts[7].len() == 3
                && parts[7].bytes().all(|b| b.is_ascii_digit())
                && parts[8].len() == 4
                && parts[8].bytes().all(|b| b.is_ascii_digit())
            {
                let pol_raw = parts[9].split('.').next().unwrap_or(parts[9]);
                if pol_raw.len() == 4 && pol_raw.bytes().all(|b| b.is_ascii_alphabetic()) {
                    let (freq, pol) = decode_nisar_pol_code(pol_raw);
                    return ParsedNisarFilename {
                        freq,
                        pol,
                        orbit: Some(if parts[6] == "A" {
                            "ascending"
                        } else {
                            "descending"
                        }),
                        track: json_pos_int_str(Some(&Value::String(parts[5].to_owned()))),
                    };
                }
            }
            if parts.len() >= 9
                && parts[0] == "NISAR"
                && parts[1].len() == 2
                && matches!(parts[1].as_bytes()[0], b'L' | b'S')
                && matches!(parts[1].as_bytes()[1], b'1' | b'2')
                && parts[2].len() == 2
                && matches!(parts[3], "GUNW" | "GOFF" | "RIFG" | "RUNW" | "ROFF")
                && parts[4].len() == 3
                && parts[4].bytes().all(|b| b.is_ascii_digit())
                && parts[5].len() == 3
                && parts[5].bytes().all(|b| b.is_ascii_digit())
                && (parts[6] == "A" || parts[6] == "D")
                && parts[7].len() == 3
                && parts[7].bytes().all(|b| b.is_ascii_digit())
                && parts[8].split('.').next().unwrap_or(parts[8]).len() == 3
            {
                let (freq, pol) = if parts.len() >= 11
                    && parts[9].len() == 4
                    && parts[9].bytes().all(|b| b.is_ascii_digit())
                {
                    let pol_raw = parts[10].split('.').next().unwrap_or(parts[10]);
                    if (pol_raw.len() == 2 || pol_raw.len() == 4)
                        && pol_raw.bytes().all(|b| b.is_ascii_alphabetic())
                    {
                        decode_nisar_pol_code(pol_raw)
                    } else {
                        (None, None)
                    }
                } else {
                    (None, None)
                };
                return ParsedNisarFilename {
                    freq,
                    pol,
                    orbit: Some(if parts[6] == "A" {
                        "ascending"
                    } else {
                        "descending"
                    }),
                    track: json_pos_int_str(Some(&Value::String(parts[5].to_owned()))),
                };
            }
        }
    }

    for seg in upper.split(['_', '.']) {
        if seg.len() == 4 {
            let (freq, pol) = decode_nisar_pol_code(seg);
            if freq.is_some() || pol.is_some() {
                return ParsedNisarFilename {
                    freq,
                    pol,
                    orbit: None,
                    track: None,
                };
            }
        }
    }
    ParsedNisarFilename::default()
}

#[derive(Default)]
struct ParsedOtherSarFilename {
    mode: Option<String>,
    subswath: Option<String>,
    pol: Option<String>,
    track: Option<String>,
}

fn s1_filename_pol(code: &str) -> Option<&'static str> {
    match code {
        "DV" => Some("VV+VH"),
        "DH" => Some("HH+HV"),
        "SV" => Some("VV"),
        "SH" => Some("HH"),
        _ => None,
    }
}

fn is_swath_token(seg: &str) -> bool {
    let bytes = seg.as_bytes();
    bytes.len() == 3
        && (&bytes[..2] == b"IW" || &bytes[..2] == b"EW")
        && (b'1'..=b'5').contains(&bytes[2])
}

fn parse_other_sar_filename(raw: &str) -> ParsedOtherSarFilename {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ParsedOtherSarFilename::default();
    }
    let upper = trimmed.to_ascii_uppercase();

    for prefix in ["S1A_", "S1B_", "S1C_", "S1D_"] {
        if let Some(idx) = upper.find(prefix) {
            let left_ok = idx == 0 || !upper.as_bytes()[idx - 1].is_ascii_alphanumeric();
            if left_ok {
                let parts: Vec<&str> = upper.get(idx..).unwrap_or("").split('_').collect();
                if parts.len() >= 4 {
                    let mode = parts[1];
                    let valid_mode = matches!(mode, "IW" | "EW" | "SM" | "WV")
                        || (mode.len() == 2
                            && mode.as_bytes()[0] == b'S'
                            && (b'1'..=b'6').contains(&mode.as_bytes()[1]));
                    if valid_mode {
                        let pt = parts[2];
                        let valid_pt =
                            matches!(pt, "SLC" | "GRDH" | "GRDM" | "GRD" | "RAW" | "OCN");
                        if valid_pt {
                            let idx_pol = if parts[3].is_empty() && parts.len() > 4 {
                                4
                            } else {
                                3
                            };
                            if let Some(tag) = parts.get(idx_pol) {
                                let base_tag = tag.split('.').next().unwrap_or(tag);
                                let b = base_tag.as_bytes();
                                if b.len() == 4
                                    && matches!(b[0], b'0' | b'1' | b'2')
                                    && matches!(b[1], b'S' | b'A')
                                {
                                    if let Some(pol) = base_tag.get(2..4).and_then(s1_filename_pol)
                                    {
                                        return ParsedOtherSarFilename {
                                            mode: Some(mode.to_owned()),
                                            subswath: None,
                                            pol: Some(pol.to_owned()),
                                            track: None,
                                        };
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(idx) = upper.find("S1_") {
        let left_ok = idx == 0 || !upper.as_bytes()[idx - 1].is_ascii_alphanumeric();
        if left_ok {
            let parts: Vec<&str> = upper.get(idx..).unwrap_or("").split('_').collect();
            if parts.len() >= 5
                && !parts[1].is_empty()
                && parts[1].bytes().all(|b| b.is_ascii_digit())
                && is_swath_token(parts[2])
                && parts[3].len() == 15
                && parts[3].as_bytes()[8] == b'T'
            {
                let pol_raw = parts[4].split(['.', '-']).next().unwrap_or(parts[4]);
                if matches!(pol_raw, "VV" | "VH" | "HH" | "HV") {
                    let swath = parts[2].to_owned();
                    return ParsedOtherSarFilename {
                        mode: swath.get(..2).map(str::to_owned),
                        subswath: Some(swath),
                        pol: Some(pol_raw.to_owned()),
                        track: None,
                    };
                }
            }
        }
    }

    let mut opera_track: Option<String> = None;
    if let Some(idx) = upper.find("OPERA_L") {
        let parts: Vec<&str> = upper.get(idx..).unwrap_or("").split('_').collect();
        if parts.len() >= 4 && parts[1].len() >= 2 && parts[1].as_bytes()[1].is_ascii_digit() {
            let tpart = parts[3].split('-').next().unwrap_or(parts[3]);
            if let Some(track_digits) = tpart.strip_prefix('T') {
                if track_digits.len() == 3 && track_digits.bytes().all(|b| b.is_ascii_digit()) {
                    opera_track = json_pos_int_str(Some(&Value::String(track_digits.to_owned())));
                }
            }
        }
    }

    let mut found_swath: Option<String> = None;
    for token in upper.split(['_', '-', '.']) {
        if is_swath_token(token) {
            found_swath = Some(token.to_owned());
            break;
        }
    }
    ParsedOtherSarFilename {
        mode: found_swath
            .as_deref()
            .and_then(|s| s.get(..2))
            .map(str::to_owned),
        subswath: found_swath,
        pol: None,
        track: opera_track,
    }
}

fn normalize_optical_platform_token(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let upper = trimmed.to_ascii_uppercase();
    for prefix in ["SENTINEL-2", "SENTINEL_2", "SENTINEL 2", "S2"] {
        if let Some(rest) = upper.strip_prefix(prefix) {
            let bytes = rest.as_bytes();
            if let Some(&sat) = bytes.first() {
                if matches!(sat, b'A' | b'B' | b'C')
                    && (bytes.len() == 1 || !bytes[1].is_ascii_alphanumeric())
                {
                    return Some(format!("S2{}", sat as char));
                }
            }
        }
    }
    if upper.len() >= 10
        && upper.starts_with('L')
        && matches!(upper.as_bytes()[1], b'C' | b'E' | b'T' | b'M')
    {
        if let Some(tail) = upper.get(2..) {
            let digits = tail.strip_prefix('0').unwrap_or(tail);
            let b = digits.as_bytes();
            if b.len() >= 6
                && matches!(b[0], b'4' | b'5' | b'7' | b'8' | b'9')
                && b[1] == b'_'
                && b[2] == b'L'
                && matches!(b[3], b'1' | b'2')
                && b[4].is_ascii_alphabetic()
                && b[5].is_ascii_alphabetic()
                && b.get(6) == Some(&b'_')
            {
                return Some(format!("L{}", b[0] as char));
            }
        }
    }
    for prefix in ["LANDSAT-", "LANDSAT_", "LANDSAT ", "LC0", "LC", "LANDSAT"] {
        if let Some(rest) = upper.strip_prefix(prefix) {
            if rest.len() == 1 && matches!(rest.as_bytes()[0], b'4' | b'5' | b'7' | b'8' | b'9') {
                return Some(format!("L{rest}"));
            }
        }
    }
    for prefix in ["SENTINEL-3", "SENTINEL_3", "SENTINEL 3", "S3"] {
        if let Some(rest) = upper.strip_prefix(prefix) {
            let bytes = rest.as_bytes();
            if let Some(&sat) = bytes.first() {
                if matches!(sat, b'A' | b'B')
                    && (bytes.len() == 1 || !bytes[1].is_ascii_alphanumeric())
                {
                    return Some(format!("S3{}", sat as char));
                }
            }
        }
    }
    if let Some(rest) = upper.strip_prefix("HLS.") {
        if rest.starts_with("L30.") {
            return Some("L30".to_owned());
        }
        if rest.starts_with("S30.") {
            return Some("S30".to_owned());
        }
    }
    if upper.starts_with("ENMAP") {
        return Some("EnMAP".to_owned());
    }
    if upper.starts_with("EMIT") {
        return Some("EMIT".to_owned());
    }
    if upper.starts_with("ECOSTRESS") {
        return Some("ECOSTRESS".to_owned());
    }
    None
}

fn is_single_band_optical_filename(raw: &str) -> bool {
    extract_optical_band_from_filename(raw).is_some()
}

fn extract_optical_band_from_filename(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let upper = text.to_ascii_uppercase();
    let (stem, ext) = upper.rsplit_once('.')?;
    if ext == "TIF" || ext == "TIFF" {
        for ls in [
            "SR_B1",
            "SR_B2",
            "SR_B3",
            "SR_B4",
            "SR_B5",
            "SR_B6",
            "SR_B7",
            "ST_B10",
            "QA_PIXEL",
            "QA_RADSAT",
            "SR_QA_AEROSOL",
        ] {
            if let Some(before) = stem.strip_suffix(ls) {
                if before.is_empty() || matches!(before.as_bytes().last(), Some(b'_' | b'.' | b'/'))
                {
                    return Some(ls.to_owned());
                }
            }
        }
    }
    if matches!(ext, "JP2" | "TIF" | "TIFF") {
        let no_res = if let Some((base, res)) = stem.rsplit_once('_') {
            if let Some(digits) = res.strip_suffix('M') {
                if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                    base
                } else {
                    stem
                }
            } else {
                stem
            }
        } else {
            stem
        };
        let tail = no_res.rsplit(['_', '.', '/']).next().unwrap_or(no_res);
        if is_s2_band_token(tail) {
            return Some(tail.to_owned());
        }
    }
    None
}

fn is_s2_band_token(tok: &str) -> bool {
    matches!(
        tok,
        "B1" | "B2"
            | "B3"
            | "B4"
            | "B5"
            | "B6"
            | "B7"
            | "B8"
            | "B9"
            | "B01"
            | "B02"
            | "B03"
            | "B04"
            | "B05"
            | "B06"
            | "B07"
            | "B08"
            | "B09"
            | "B8A"
            | "B10"
            | "B11"
            | "B12"
            | "SCL"
            | "AOT"
            | "WVP"
            | "TCI"
    )
}

fn has_full_optical_product_filename(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || is_single_band_optical_filename(trimmed) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let is_archive_or_bare = lower.ends_with(".safe")
        || lower.ends_with(".safe.zip")
        || lower.ends_with(".zip")
        || lower.ends_with(".tar")
        || lower.ends_with(".tar.gz")
        || lower.ends_with(".tgz")
        || trimmed.rsplit_once('.').is_none_or(|(_, ext)| {
            ext.len() < 2 || ext.len() > 5 || !ext.bytes().all(|b| b.is_ascii_alphanumeric())
        });
    if !is_archive_or_bare {
        return false;
    }
    let upper = trimmed.to_ascii_uppercase();
    (upper.starts_with("S2A_") || upper.starts_with("S2B_") || upper.starts_with("S2C_"))
        && (upper.contains("_MSIL1C_") || upper.contains("_MSIL2A_"))
        || normalize_optical_platform_token(&upper).is_some_and(|p| p.starts_with('L'))
            && upper.contains("_L")
        || upper.starts_with("S3A_OL_")
        || upper.starts_with("S3A_SL_")
        || upper.starts_with("S3A_SY_")
        || upper.starts_with("S3B_OL_")
        || upper.starts_with("S3B_SL_")
        || upper.starts_with("S3B_SY_")
        || upper.starts_with("HLS.L30.")
        || upper.starts_with("HLS.S30.")
        || upper.starts_with("ENMAP")
        || upper.starts_with("EMIT_L2A_")
}

fn extract_band_keys(raw: Option<&Value>, out: &mut ValueListBuilder) -> bool {
    let Some(value) = raw else {
        return false;
    };
    let mut noted = false;
    if let Some(arr) = value.as_array() {
        for entry in arr {
            if let Some(s) = entry.as_str() {
                noted |= out.push_and_note(s);
            }
        }
    } else if let Some(s) = value.as_str() {
        for part in s.split(|c: char| c.is_whitespace() || matches!(c, ',' | '/')) {
            noted |= out.push_and_note(part);
        }
    }
    noted
}

fn dem_resolution_for(key_upper: &str) -> Option<&'static str> {
    match key_upper {
        "COP30"
        | "DEM.COP30.V1"
        | "FABDEM"
        | "DEM.FABDEM.V1"
        | "NASADEM"
        | "DEM.NASADEM.V1"
        | "SRTMGL1"
        | "SRTM_GL1"
        | "SRTM_GL1_ELLIPSOIDAL"
        | "DEM.SRTM-GL1.V1"
        | "DEM.SRTM-GL1-ELLIPSOIDAL.V1"
        | "AW3D30"
        | "AW3D30_ELLIPSOIDAL"
        | "DEM.AW3D30.V1"
        | "DEM.AW3D30-ELLIPSOIDAL.V1"
        | "ASTER_GDEM"
        | "ASTER_GDEM_V3"
        | "ASTGTM"
        | "DEM.ASTER-GDEM.V3"
        | "NISAR_DEM"
        | "DEM.NISAR-DEM.V1" => Some("30m"),
        "COP90" | "DEM.COP90.V1" | "SRTMGL3" | "SRTM_GL3" | "DEM.SRTM-GL3.V1" => Some("90m"),
        "GEM15" | "GEM15_DTM" | "GEM15_DSM" => Some("15m"),
        _ => None,
    }
}

fn dem_native_orthometric_datum(key_upper: &str) -> Option<&'static str> {
    match key_upper {
        "COP30" | "DEM.COP30.V1" | "COP90" | "DEM.COP90.V1" | "FABDEM" | "DEM.FABDEM.V1"
        | "AW3D30" | "DEM.AW3D30.V1" => Some("egm2008"),
        "NASADEM" | "DEM.NASADEM.V1" | "SRTMGL1" | "SRTM_GL1" | "DEM.SRTM-GL1.V1" | "SRTMGL3"
        | "SRTM_GL3" | "DEM.SRTM-GL3.V1" | "ASTER_GDEM" | "ASTER_GDEM_V3" | "ASTGTM"
        | "DEM.ASTER-GDEM.V3" => Some("egm96"),
        _ => None,
    }
}

fn is_yyyy_mm_dd(raw: &str) -> bool {
    let b = raw.trim().as_bytes();
    b.len() == 10
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
}

fn format_utc_string(
    hour: Option<&Value>,
    minute: Option<&Value>,
    raw_utc: Option<&Value>,
) -> Option<String> {
    if let Some(h) = hour
        .and_then(Value::as_i64)
        .filter(|h| (0..=23).contains(h))
    {
        let m = minute
            .and_then(Value::as_i64)
            .filter(|m| (0..=59).contains(m))
            .unwrap_or(0);
        return Some(format!("{h:02}:{m:02} UTC"));
    }
    if let Some(s) = json_str(raw_utc) {
        return Some(if s.to_ascii_lowercase().contains("utc") {
            s.to_owned()
        } else {
            format!("{s} UTC")
        });
    }
    None
}

fn extract_subset_params(
    meta: Option<&Map<String, Value>>,
    raw_envelope: Option<&Value>,
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut frequencies = Vec::new();
    let mut polarizations = Vec::new();
    let mut layers = Vec::new();

    let mut owned_intent: Option<Value> = None;
    let envelope_obj = raw_envelope.and_then(Value::as_object);
    if let Some(env) = envelope_obj {
        if let Some(canonical_str) = env
            .get("canonical_intent_json")
            .and_then(Value::as_str)
            .filter(|s| s.len() <= 2_000_000)
        {
            owned_intent = serde_json::from_str::<Value>(canonical_str)
                .ok()
                .filter(Value::is_object);
        }
        let source = owned_intent
            .as_ref()
            .and_then(Value::as_object)
            .unwrap_or(env);
        let mut seen_f = HashSet::new();
        if let Some(arr) = source.get("selected_frequencies").and_then(Value::as_array) {
            for val in arr {
                if let Some(f) = normalize_frequency_token(val) {
                    if seen_f.insert(f.clone()) {
                        frequencies.push(f);
                    }
                }
            }
        } else if let Some(val) = source.get("selected_frequency") {
            if let Some(f) = normalize_frequency_token(val) {
                if seen_f.insert(f.clone()) {
                    frequencies.push(f);
                }
            }
        }
        let mut seen_p = HashSet::new();
        if let Some(arr) = source
            .get("selected_polarizations")
            .and_then(Value::as_array)
        {
            for val in arr {
                let s = val.as_str().map(str::trim).unwrap_or("");
                if !s.is_empty() && seen_p.insert(s.to_owned()) {
                    polarizations.push(s.to_owned());
                }
            }
        }
    }

    if frequencies.is_empty() {
        if let Some(arr) = meta
            .and_then(|m| m.get("subset_frequencies"))
            .and_then(Value::as_array)
        {
            let mut seen = HashSet::new();
            for val in arr {
                if let Some(f) = normalize_frequency_token(val) {
                    if seen.insert(f.clone()) {
                        frequencies.push(f);
                    }
                }
            }
        }
    }
    if polarizations.is_empty() {
        if let Some(arr) = meta
            .and_then(|m| m.get("subset_polarizations"))
            .and_then(Value::as_array)
        {
            let mut seen = HashSet::new();
            for val in arr {
                let s = val.as_str().map(str::trim).unwrap_or("");
                if !s.is_empty() && seen.insert(s.to_owned()) {
                    polarizations.push(s.to_owned());
                }
            }
        }
    }
    if polarizations.is_empty() {
        if let Some(arr) = meta
            .and_then(|m| m.get("subset_datasets"))
            .and_then(Value::as_array)
        {
            let mut seen = HashSet::new();
            for val in arr {
                if let Some(l) = normalize_subset_layer_token(val) {
                    if seen.insert(l.clone()) {
                        layers.push(l);
                    }
                }
            }
        }
    }
    (frequencies, polarizations, layers)
}

fn read_envelope_bool(meta: &Map<String, Value>, key: &str) -> bool {
    let Some(env) = meta
        .get("nisar_subset_prepared_intent_v2_envelope")
        .and_then(Value::as_object)
    else {
        return false;
    };
    if env.get(key).and_then(Value::as_bool) == Some(true) {
        return true;
    }
    if let Some(raw) = env
        .get("canonical_intent_json")
        .and_then(Value::as_str)
        .filter(|s| s.len() <= 2_000_000)
    {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw) {
            return map.get(key).and_then(Value::as_bool) == Some(true);
        }
    }
    false
}

fn is_canonical_nisar_stitched_base(base: &str, concat: bool) -> bool {
    let upper = base.trim().to_ascii_uppercase();
    if !upper.starts_with("NISAR_") {
        return false;
    }
    let Some(stem) = upper.strip_suffix(".H5") else {
        return false;
    };
    let marker = if concat { "_CONCAT" } else { "_MOSAIC" };
    let Some(idx) = stem.rfind(marker) else {
        return false;
    };
    let Some(rest) = stem.get(idx + marker.len()..) else {
        return false;
    };
    let after_subset = rest.strip_prefix("_SUBSET").unwrap_or(rest);
    if after_subset.is_empty() {
        return true;
    }
    after_subset
        .strip_prefix('-')
        .is_some_and(|hex| hex.len() == 8 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn extract_stitch_frame_span(base: &str) -> Option<(String, u64)> {
    let upper = base.to_ascii_uppercase();
    if !upper.starts_with("NISAR_") {
        return None;
    }
    for (idx, _) in upper.match_indices("_F") {
        let Some(rest) = upper.get(idx + 2..) else {
            continue;
        };
        let mut split = rest.split(['_', '.']);
        let seg = split.next().unwrap_or("");
        if let Some((a, b)) = seg.split_once('-') {
            if !a.is_empty()
                && !b.is_empty()
                && a.bytes().all(|c| c.is_ascii_digit())
                && b.bytes().all(|c| c.is_ascii_digit())
            {
                if let (Ok(start), Ok(end)) = (a.parse::<u64>(), b.parse::<u64>()) {
                    if end >= start {
                        return Some((format!("F{a}-{b}"), end - start + 1));
                    }
                }
            }
        }
    }
    None
}

fn extract_canonical_nisar_frame(base: &str) -> Option<String> {
    let upper = base.to_ascii_uppercase();
    if !upper.starts_with("NISAR_") {
        return None;
    }
    let parts: Vec<&str> = upper.split('_').collect();
    if parts.len() >= 8
        && parts[1].len() == 2
        && matches!(parts[1].as_bytes()[0], b'L' | b'S')
        && parts[1].as_bytes()[1].is_ascii_digit()
        && parts[2].len() == 2
        && parts[3].len() == 4
        && parts[4].len() == 3
        && parts[4].bytes().all(|b| b.is_ascii_digit())
        && parts[5].len() == 3
        && parts[5].bytes().all(|b| b.is_ascii_digit())
        && (parts[6] == "A" || parts[6] == "D")
        && parts[7].len() == 3
        && parts[7].bytes().all(|b| b.is_ascii_digit())
    {
        return Some(parts[7].to_owned());
    }
    None
}

fn collect_frame_tokens_from_val(
    val: Option<&Value>,
    seen: &mut HashSet<String>,
    out: &mut Vec<String>,
) {
    let Some(arr) = val.and_then(Value::as_array) else {
        return;
    };
    for entry in arr {
        let token = if let Some(s) = entry.as_str() {
            s.trim().to_owned()
        } else if let Some(n) = entry.as_u64() {
            n.to_string()
        } else {
            continue;
        };
        if !token.is_empty() && seen.insert(token.clone()) {
            out.push(token);
        }
    }
}

fn compute_stitch_outcome(
    ctx: &TaskCardSummaryContext<'_>,
    selected_items: &[&SnapshotItem],
) -> Option<TaskCardSummaryStitchOutcome> {
    let mut mode: Option<TaskCardSummaryStitchMode> = None;
    if ctx
        .query
        .get("concat_adjacent_rslc_frames")
        .and_then(Value::as_bool)
        == Some(true)
        || ctx
            .query
            .get("nisar_rslc_concat_adjacent_frames")
            .and_then(Value::as_bool)
            == Some(true)
    {
        mode = Some(TaskCardSummaryStitchMode::RslcConcat);
    } else if ctx
        .query
        .get("mosaic_adjacent_frames")
        .and_then(Value::as_bool)
        == Some(true)
    {
        mode = Some(TaskCardSummaryStitchMode::L2Mosaic);
    } else if ctx
        .query
        .get("s1_reconstruct_safe")
        .and_then(Value::as_bool)
        == Some(true)
    {
        mode = Some(TaskCardSummaryStitchMode::S1BurstSafe);
    }

    let mut has_any_completed = false;
    let mut has_any_fallback = false;
    let mut has_canonical_output = false;
    let mut explicit_frame_span: Option<String> = None;
    let mut span_frame_count: Option<u64> = None;
    let mut seen_explicit_frames = HashSet::new();
    let mut explicit_frames = Vec::new();
    let mut seen_parsed_frames = HashSet::new();
    let mut parsed_frames = Vec::new();

    for item in selected_items {
        let dest = item_effective_destination(item, ctx.destinations_by_item);
        if let Some(meta) = item_metadata(item) {
            if mode.is_none() {
                if meta
                    .get("concat_adjacent_rslc_frames")
                    .and_then(Value::as_bool)
                    == Some(true)
                    || meta
                        .get("nisar_rslc_concat_adjacent_frames")
                        .and_then(Value::as_bool)
                        == Some(true)
                    || read_envelope_bool(meta, "concat_adjacent_rslc_frames")
                    || read_envelope_bool(meta, "nisar_rslc_concat_adjacent_frames")
                {
                    mode = Some(TaskCardSummaryStitchMode::RslcConcat);
                } else if meta.get("mosaic_adjacent_frames").and_then(Value::as_bool) == Some(true)
                    || read_envelope_bool(meta, "mosaic_adjacent_frames")
                {
                    mode = Some(TaskCardSummaryStitchMode::L2Mosaic);
                } else if meta.get("s1_reconstruct_safe").and_then(Value::as_bool) == Some(true)
                    || read_envelope_bool(meta, "s1_reconstruct_safe")
                {
                    mode = Some(TaskCardSummaryStitchMode::S1BurstSafe);
                }
            }
            for key in [
                "multiframe_synthesis_status",
                "nisar_multiframe_status",
                "stitch_status",
                "nisar_stitch_status",
            ] {
                if let Some(s) = json_str(meta.get(key)) {
                    let lower = s.to_ascii_lowercase();
                    if lower.contains("fallback_separate") {
                        has_any_fallback = true;
                    } else if lower.contains("rslc_concat_completed")
                        || lower.contains("l2_mosaic_completed")
                        || lower == "completed"
                        || lower == "stitched"
                    {
                        has_any_completed = true;
                        if mode.is_none() {
                            mode = Some(if lower.contains("mosaic") {
                                TaskCardSummaryStitchMode::L2Mosaic
                            } else {
                                TaskCardSummaryStitchMode::RslcConcat
                            });
                        }
                    }
                }
            }
            for span_key in [
                "eostage_mosaic_frame_span",
                "mosaic_frame_span",
                "concat_frame_span",
            ] {
                if explicit_frame_span.is_none() {
                    if let Some(span) = json_str(meta.get(span_key)) {
                        explicit_frame_span = Some(truncate_unicode_and_utf16(span, 64));
                    }
                }
            }
            for frame_key in [
                "eostage_mosaic_frames",
                "mosaic_frames",
                "concat_frames",
                "constituent_frames",
                "source_frames",
                "merged_frame_ids",
                "mosaic_group_frame_numbers",
            ] {
                collect_frame_tokens_from_val(
                    meta.get(frame_key),
                    &mut seen_explicit_frames,
                    &mut explicit_frames,
                );
            }
            for fname_key in [
                "output_filename",
                "delivered_filename",
                "filename",
                "provider_product_id",
            ] {
                if let Some(raw) = json_str(meta.get(fname_key)) {
                    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
                    if is_canonical_nisar_stitched_base(base, true) {
                        mode.get_or_insert(TaskCardSummaryStitchMode::RslcConcat);
                        has_canonical_output = true;
                    } else if is_canonical_nisar_stitched_base(base, false) {
                        mode.get_or_insert(TaskCardSummaryStitchMode::L2Mosaic);
                        has_canonical_output = true;
                    }
                    if explicit_frame_span.is_none() {
                        if let Some((span, count)) = extract_stitch_frame_span(base) {
                            explicit_frame_span = Some(span);
                            span_frame_count.get_or_insert(count);
                        }
                    }
                    if let Some(frame) = extract_canonical_nisar_frame(base) {
                        if seen_parsed_frames.insert(frame.clone()) {
                            parsed_frames.push(frame);
                        }
                    }
                }
            }
        }

        for candidate in item_text_candidates(item, dest) {
            let base = candidate.rsplit(['/', '\\']).next().unwrap_or(candidate);
            if is_canonical_nisar_stitched_base(base, true) {
                mode.get_or_insert(TaskCardSummaryStitchMode::RslcConcat);
                has_canonical_output = true;
            } else if is_canonical_nisar_stitched_base(base, false) {
                mode.get_or_insert(TaskCardSummaryStitchMode::L2Mosaic);
                has_canonical_output = true;
            }
            if explicit_frame_span.is_none() {
                if let Some((span, count)) = extract_stitch_frame_span(base) {
                    explicit_frame_span = Some(span);
                    span_frame_count.get_or_insert(count);
                }
            } else if span_frame_count.is_none() {
                if let Some((_span, count)) = extract_stitch_frame_span(base) {
                    span_frame_count = Some(count);
                }
            }
            if let Some(frame) = extract_canonical_nisar_frame(base) {
                if seen_parsed_frames.insert(frame.clone()) {
                    parsed_frames.push(frame);
                }
            }
        }
    }

    let mut group_outcomes: HashMap<String, bool> = HashMap::new();
    let mut events_sorted: Vec<&CardSummarySynthesisEvent> = ctx.synthesis_events.iter().collect();
    events_sorted.sort_by_key(|e| e.sequence);
    for ev in events_sorted {
        let payload_map = ev
            .payload_json
            .as_deref()
            .and_then(|s| serde_json::from_str::<Map<String, Value>>(s).ok());
        let error_map = ev
            .error_json
            .as_deref()
            .and_then(|s| serde_json::from_str::<Map<String, Value>>(s).ok());
        let gkey = payload_map
            .as_ref()
            .and_then(|m| json_str(m.get("group_id")))
            .or(ev.item_id.as_deref())
            .unwrap_or("default")
            .to_owned();
        let ev_mode = payload_map
            .as_ref()
            .and_then(|m| json_str(m.get("mode")))
            .map(|m| {
                if m == "s1_burst_safe" {
                    TaskCardSummaryStitchMode::S1BurstSafe
                } else if m.contains("mosaic") {
                    TaskCardSummaryStitchMode::L2Mosaic
                } else {
                    TaskCardSummaryStitchMode::RslcConcat
                }
            });
        let code = error_map
            .as_ref()
            .and_then(|m| json_str(m.get("code")))
            .unwrap_or("");
        let ev_status = payload_map
            .as_ref()
            .and_then(|m| json_str(m.get("status")))
            .unwrap_or("");
        if ev.event_type == "nisar_multiframe_fallback"
            || ev.event_type == "s1_burst_safe_fallback"
            || ev_status == "fallback_separate"
            || code.to_ascii_lowercase().contains("fallback_separate")
        {
            if mode.is_none() {
                mode = ev_mode.or(if ev.event_type == "s1_burst_safe_fallback" {
                    Some(TaskCardSummaryStitchMode::S1BurstSafe)
                } else {
                    None
                });
            }
            group_outcomes.insert(gkey, false);
        } else if ev.event_type == "nisar_multiframe_completed"
            || ev.event_type == "s1_burst_safe_completed"
            || matches!(
                ev_status,
                "rslc_concat_completed" | "l2_mosaic_completed" | "s1_burst_safe_completed"
            )
            || code.to_ascii_uppercase().contains("MULTIFRAME")
        {
            if ev.event_type == "s1_burst_safe_completed" || ev_status == "s1_burst_safe_completed"
            {
                has_canonical_output = true;
            }
            if mode.is_none() {
                mode = ev_mode.or(
                    if ev.event_type == "s1_burst_safe_completed"
                        || ev_status == "s1_burst_safe_completed"
                    {
                        Some(TaskCardSummaryStitchMode::S1BurstSafe)
                    } else if ev_status.contains("mosaic") {
                        Some(TaskCardSummaryStitchMode::L2Mosaic)
                    } else {
                        Some(TaskCardSummaryStitchMode::RslcConcat)
                    },
                );
            }
            group_outcomes.insert(gkey, true);
        }
    }

    for &is_completed in group_outcomes.values() {
        if is_completed {
            has_any_completed = true;
        } else {
            has_any_fallback = true;
        }
    }

    let mode = mode?;
    let status = if has_any_completed && has_any_fallback {
        TaskCardSummaryStitchStatus::Mixed
    } else if has_any_fallback {
        TaskCardSummaryStitchStatus::FallbackSeparate
    } else if has_any_completed
        || (ctx.status == Some(&TaskLifecycleStatus::Completed) && has_canonical_output)
    {
        TaskCardSummaryStitchStatus::Stitched
    } else {
        TaskCardSummaryStitchStatus::Planned
    };

    let mut constituent_frames = if !explicit_frames.is_empty() {
        explicit_frames
    } else {
        parsed_frames
    };
    let frame_count = if !constituent_frames.is_empty() {
        Some(constituent_frames.len() as u64)
    } else {
        span_frame_count
    };
    constituent_frames.truncate(16);
    for frame in &mut constituent_frames {
        *frame = truncate_unicode_and_utf16(frame, 32);
    }
    let scene_count = if mode == TaskCardSummaryStitchMode::S1BurstSafe {
        let distinct_sources: HashSet<&str> = selected_items
            .iter()
            .filter_map(|item| {
                item_metadata(item).and_then(|meta| json_str(meta.get("source_item_id")))
            })
            .collect();
        let count = if !distinct_sources.is_empty() {
            distinct_sources.len()
        } else {
            selected_items.len()
        };
        (count > 0).then_some(count as u64)
    } else {
        (selected_items.len() > 1).then_some(selected_items.len() as u64)
    };

    Some(TaskCardSummaryStitchOutcome {
        mode,
        status,
        has_canonical_output,
        constituent_frames,
        frame_span: explicit_frame_span,
        frame_count,
        scene_count,
    })
}

/// Computes a bounded, language-neutral `TaskCardSummaryV1` across ALL selected items.
pub fn compute_task_card_summary(ctx: &TaskCardSummaryContext<'_>) -> TaskCardSummaryV1 {
    let by_id: HashMap<&str, &SnapshotItem> = ctx
        .selected_products
        .iter()
        .map(|item| (item.item_id.as_str(), item))
        .collect();
    let mut selected_items: Vec<&SnapshotItem> = Vec::new();
    if !ctx.selected_item_ids.is_empty() {
        selected_items.reserve(ctx.selected_item_ids.len());
        for id in ctx.selected_item_ids {
            if let Some(item) = by_id.get(id.as_str()) {
                selected_items.push(*item);
            }
        }
    }
    if selected_items.is_empty() && !ctx.selected_products.is_empty() {
        selected_items.extend(ctx.selected_products.iter());
    }

    let source_provider_id = resolve_source_provider_id(ctx.provider_id, ctx.query, ctx.operation);
    let auxiliary_kind = ctx
        .operation
        .and_then(|op| json_str(op.payload.get("auxiliary_kind")));
    let orbit = is_orbit_task(auxiliary_kind, ctx.dataset_id, source_provider_id)
        || is_orbit_task(None, None, ctx.provider_id)
        || ctx
            .task_type
            .is_some_and(|kind| kind.eq_ignore_ascii_case("orbit"));

    let selected_count = if !ctx.selected_item_ids.is_empty() {
        ctx.selected_item_ids.len()
    } else {
        selected_items.len()
    };
    let single_scene_name = if selected_count == 1 {
        selected_items.first().and_then(|item| {
            let dest = item_effective_destination(item, ctx.destinations_by_item);
            if orbit {
                let expected = item_metadata(item)
                    .and_then(|m| m.get("orbit_recheck"))
                    .and_then(|r| json_str(r.get("expected_file_name")));
                if let Some(file) = [dest, expected, Some(item.display_name.as_str())]
                    .into_iter()
                    .flatten()
                    .filter_map(|path| path.trim().rsplit(['/', '\\']).next())
                    .find(|name| {
                        name.to_ascii_uppercase().ends_with(".EOF") && !name.contains("::ASSET::")
                    })
                {
                    return Some(truncate_unicode_and_utf16(file, 256));
                }
                return format_readable_scene_id(item, dest)
                    .and_then(|name| name.split("::ASSET::").next().map(str::to_owned))
                    .filter(|name| !name.is_empty());
            }
            format_readable_scene_id(item, dest)
        })
    } else {
        None
    };

    let is_burst_task = !orbit
        && (ctx.dataset_id.is_some_and(|ds| {
            ds.to_ascii_uppercase().contains("SLC-BURST") || ds.eq_ignore_ascii_case("S1-BURST")
        }) || ctx
            .task_type
            .is_some_and(|tt| tt.to_ascii_lowercase().contains("burst"))
            || selected_items.iter().any(|item| {
                let dest = item_effective_destination(item, ctx.destinations_by_item);
                is_burst_entry(&item.display_name, item_metadata(item), dest)
            }));

    let is_nisar = is_nisar_radar_task(
        ctx.dataset_id,
        ctx.provider_id,
        source_provider_id,
        ctx.task_type,
        ctx.operation,
        &selected_items,
    );
    let ds_lower = ctx.dataset_id.unwrap_or("").trim().to_ascii_lowercase();
    let sp_lower = source_provider_id.trim().to_ascii_lowercase();
    let prov_lower = ctx.provider_id.trim().to_ascii_lowercase();
    let has_non_empty_array = |meta: &Map<String, Value>, key: &str| {
        meta.get(key)
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty())
    };
    let is_nisar_subset = ctx.task_type != Some("nisar_complete")
        && (matches!(
            ctx.task_type,
            Some("nisar_subset" | "remote_derived_subset_v2")
        ) || ds_lower.contains("nisar_hdf5_subset")
            || sp_lower.contains("nisar_hdf5_subset")
            || prov_lower.contains("nisar_hdf5_subset")
            || ds_lower.contains("nisar_subset")
            || sp_lower.contains("nisar_subset")
            || prov_lower.contains("nisar_subset")
            || selected_items.iter().any(|item| {
                let Some(meta) = item_metadata(item) else {
                    return false;
                };
                meta.get("delivery_kind").and_then(Value::as_str)
                    == Some("remote_derived_subset_v2")
                    || meta
                        .get("nisar_subset_prepared_intent_v2_envelope")
                        .is_some()
                    || meta.get("subset_execution_mode").and_then(Value::as_str)
                        == Some("http_range")
                    || meta
                        .get("nisar_subset_transfer_mode")
                        .and_then(Value::as_str)
                        == Some("remote_range")
                    || has_non_empty_array(meta, "subset_frequencies")
                    || has_non_empty_array(meta, "subset_polarizations")
                    || has_non_empty_array(meta, "subset_datasets")
            }));

    let mut nisar_bands_b = ValueListBuilder::default();
    let mut nisar_types_b = ValueListBuilder::default();
    let mut nisar_bands_decoded_count = 0usize;
    let mut nisar_types_decoded_count = 0usize;

    let mut nisar_freq_b = ValueListBuilder::default();
    let mut nisar_pol_b = ValueListBuilder::default();
    let mut orbit_dir_b = ValueListBuilder::default();
    let mut rel_orbit_b = ValueListBuilder::default();

    let mut subset_freq_b = ValueListBuilder::default();
    let mut subset_pol_b = ValueListBuilder::default();
    let mut subset_layer_b = ValueListBuilder::default();

    let mut sar_mode_b = ValueListBuilder::default();
    let mut sar_swath_b = ValueListBuilder::default();
    let mut sar_pol_b = ValueListBuilder::default();

    let mut opt_platform_b = ValueListBuilder::default();
    let mut opt_band_b = ValueListBuilder::default();
    let mut opt_has_full_product = false;
    let mut opt_is_band_delivery = ctx.task_type == Some("sentinel2_band_subset")
        || ctx.batch_id.to_ascii_lowercase().contains("-bands-")
        || ctx.batch_id.to_ascii_lowercase().contains("-assets-")
        || ctx
            .query
            .get("delivery_kind")
            .and_then(Value::as_str)
            .is_some_and(|kind| {
                matches!(
                    kind,
                    "landsat_c2_l2_asset_batch"
                        | "sentinel2_l2a_analysis_band_batch"
                        | "sentinel2_l1c_band_batch"
                        | "hls_multiband_batch"
                )
            });

    let mut dem_res_b = ValueListBuilder::default();
    let mut dem_fmt_b = ValueListBuilder::default();
    let mut dem_vertical_datum: Option<String> = None;
    let mut dem_explicit_orthometric: Option<String> = None;
    let mut dem_explicit_raw_only = false;
    let mut dem_has_raw = false;
    let mut dem_has_ellipsoid = false;
    let mut dem_has_sarscape = false;
    let mut dem_has_geotiff = false;

    let (is_atmo, is_gacos) = is_atmosphere_task(
        ctx.dataset_id,
        ctx.provider_id,
        source_provider_id,
        ctx.operation,
    );
    let mut atmo_var_b = ValueListBuilder::default();
    let mut atmo_utc_b = ValueListBuilder::default();
    let mut atmo_fmt_b = ValueListBuilder::default();
    let mut atmo_dates_seen: HashSet<String> = HashSet::new();

    if !orbit {
        if is_nisar {
            let auth_band = ctx
                .dataset_id
                .and_then(|s| detect_nisar_band_in_text(s, false))
                .or_else(|| detect_nisar_band_in_text(source_provider_id, false))
                .or_else(|| detect_nisar_band_in_text(ctx.provider_id, true))
                .or_else(|| detect_nisar_band_in_text(source_provider_id, true));
            let auth_level = ctx
                .dataset_id
                .and_then(detect_nisar_product_type_in_text)
                .or_else(|| detect_nisar_product_type_in_text(source_provider_id));

            for item in &selected_items {
                let meta = item_metadata(item);
                let props = item_properties(meta);
                let dest = item_effective_destination(item, ctx.destinations_by_item);
                let texts = item_text_candidates(item, dest);

                let raw_band = meta.and_then(|m| {
                    json_str(m.get("band")).or_else(|| json_str(m.get("radar_band")))
                });
                let mut item_band = raw_band.and_then(|b| match b.to_ascii_uppercase().as_str() {
                    "S" | "S-BAND" | "SSAR" => Some("S-Band"),
                    "L" | "L-BAND" | "LSAR" => Some("L-Band"),
                    _ => None,
                });
                if item_band.is_none() {
                    let mut decoded_set: HashSet<&str> = HashSet::new();
                    for cand in texts
                        .iter()
                        .copied()
                        .chain(meta.and_then(|m| json_str(m.get("logical_dataset"))))
                        .chain(meta.and_then(|m| json_str(m.get("dataset"))))
                    {
                        if let Some(b) = detect_nisar_band_in_text(cand, false) {
                            decoded_set.insert(b);
                        }
                    }
                    if decoded_set.len() == 1 {
                        item_band = decoded_set.into_iter().next();
                    }
                }
                if let Some(b) = item_band {
                    nisar_bands_b.push(b);
                    nisar_bands_decoded_count += 1;
                }

                let explicit_level = meta.and_then(|m| {
                    ["processing_level", "product_level", "product_type"]
                        .into_iter()
                        .filter_map(|k| json_str(m.get(k)))
                        .find_map(|v| {
                            let up = v.to_ascii_uppercase();
                            is_nisar_product_level(&up).then_some(match up.as_str() {
                                "RSLC" => "RSLC",
                                "GSLC" => "GSLC",
                                "GCOV" => "GCOV",
                                "GUNW" => "GUNW",
                                "GOFF" => "GOFF",
                                "RIFG" => "RIFG",
                                "RUNW" => "RUNW",
                                "ROFF" => "ROFF",
                                _ => "SME2",
                            })
                        })
                });
                let item_level = explicit_level.or_else(|| {
                    let mut decoded = HashSet::new();
                    for cand in &texts {
                        if let Some(l) = detect_nisar_product_type_in_text(cand) {
                            decoded.insert(l);
                        }
                    }
                    (decoded.len() == 1)
                        .then(|| decoded.into_iter().next())
                        .flatten()
                });
                if let Some(l) = item_level {
                    nisar_types_b.push(l);
                    nisar_types_decoded_count += 1;
                }

                if is_nisar_subset {
                    let envelope =
                        meta.and_then(|m| m.get("nisar_subset_prepared_intent_v2_envelope"));
                    let (freqs, pols, layers) = extract_subset_params(meta, envelope);
                    if !freqs.is_empty() {
                        subset_freq_b.push(&freqs.join("+"));
                    }
                    if !pols.is_empty() {
                        subset_pol_b.push(&pols.join("+"));
                    } else if !layers.is_empty() {
                        if layers.iter().all(|l| is_pol_token_2letter(l)) {
                            let mut seen_p = HashSet::new();
                            let mut up_pols = Vec::new();
                            for l in &layers {
                                let up = l.to_ascii_uppercase();
                                if seen_p.insert(up.clone()) {
                                    up_pols.push(up);
                                }
                            }
                            subset_pol_b.push(&up_pols.join("+"));
                        } else {
                            subset_layer_b.extend(layers.iter());
                        }
                    }
                } else {
                    let mut parsed_file = ParsedNisarFilename::default();
                    for cand in &texts {
                        let next = parse_nisar_granule_filename(cand);
                        parsed_file.freq = parsed_file.freq.or(next.freq);
                        parsed_file.pol = parsed_file.pol.or(next.pol);
                        parsed_file.orbit = parsed_file.orbit.or(next.orbit);
                        parsed_file.track = parsed_file.track.or(next.track);
                    }
                    let freq_a = meta
                        .and_then(|m| json_str(m.get("frequency_a_polarization")))
                        .or_else(|| {
                            props.and_then(|p| json_str(p.get("frequency_a_polarization")))
                        });
                    let freq_b = meta
                        .and_then(|m| json_str(m.get("frequency_b_polarization")))
                        .or_else(|| {
                            props.and_then(|p| json_str(p.get("frequency_b_polarization")))
                        });
                    let item_freq = if let Some(arr) = meta
                        .and_then(|m| m.get("frequencies").and_then(Value::as_array))
                        .or_else(|| {
                            props.and_then(|p| p.get("frequencies").and_then(Value::as_array))
                        }) {
                        let mut seen = HashSet::new();
                        let mut norm = Vec::new();
                        for v in arr {
                            if let Some(tok) = normalize_frequency_token(v) {
                                if seen.insert(tok.clone()) {
                                    norm.push(tok);
                                }
                            }
                        }
                        (!norm.is_empty()).then(|| norm.join("+"))
                    } else if let Some(val) = meta
                        .and_then(|m| m.get("frequency"))
                        .or_else(|| props.and_then(|p| p.get("frequency")))
                    {
                        normalize_frequency_token(val)
                    } else if freq_a.is_some() || freq_b.is_some() {
                        Some(match (freq_a, freq_b) {
                            (Some(_), Some(_)) => "A+B".to_owned(),
                            (Some(_), None) => "A".to_owned(),
                            (None, Some(_)) => "B".to_owned(),
                            (None, None) => unreachable!(),
                        })
                    } else {
                        parsed_file.freq
                    };
                    if let Some(f) = item_freq {
                        nisar_freq_b.push(&f);
                    }

                    let item_pol = if freq_a.is_some() || freq_b.is_some() {
                        let mut seen = HashSet::new();
                        let mut toks = Vec::new();
                        for raw_p in [freq_a, freq_b].into_iter().flatten() {
                            for part in raw_p
                                .split(|c: char| c.is_whitespace() || matches!(c, ',' | '+' | '/'))
                            {
                                let up = part.trim().to_ascii_uppercase();
                                if !up.is_empty() && seen.insert(up.clone()) {
                                    toks.push(up);
                                }
                            }
                        }
                        (!toks.is_empty()).then(|| toks.join("+"))
                    } else {
                        normalize_pol_list_string(meta.and_then(|m| m.get("polarizations")))
                            .or_else(|| {
                                normalize_pol_list_string(
                                    props.and_then(|p| p.get("polarizations")),
                                )
                            })
                            .or(parsed_file.pol)
                            .or_else(|| {
                                normalize_pol_list_string(meta.and_then(|m| m.get("polarization")))
                            })
                            .or_else(|| {
                                normalize_pol_list_string(props.and_then(|p| p.get("polarization")))
                            })
                            .or_else(|| {
                                normalize_pol_list_string(props.and_then(|p| p.get("Polarization")))
                            })
                    };
                    if let Some(p) = item_pol {
                        nisar_pol_b.push(&p);
                    }

                    let orbit_dir = meta
                        .and_then(|m| normalize_orbit_dir_token(m.get("flight_direction")))
                        .or_else(|| {
                            meta.and_then(|m| normalize_orbit_dir_token(m.get("orbit_direction")))
                        })
                        .or_else(|| {
                            props.and_then(|p| normalize_orbit_dir_token(p.get("flight_direction")))
                        })
                        .or_else(|| {
                            props.and_then(|p| normalize_orbit_dir_token(p.get("orbit_direction")))
                        })
                        .or_else(|| props.and_then(|p| normalize_orbit_dir_token(p.get("Node"))))
                        .or_else(|| props.and_then(|p| normalize_orbit_dir_token(p.get("node"))))
                        .or(parsed_file.orbit);
                    if let Some(o) = orbit_dir {
                        orbit_dir_b.push(o);
                    }

                    let track = meta
                        .and_then(|m| json_pos_int_str(m.get("relative_orbit")))
                        .or_else(|| meta.and_then(|m| json_pos_int_str(m.get("track"))))
                        .or_else(|| props.and_then(|p| json_pos_int_str(p.get("relative_orbit"))))
                        .or_else(|| props.and_then(|p| json_pos_int_str(p.get("track"))))
                        .or_else(|| props.and_then(|p| json_pos_int_str(p.get("Track"))))
                        .or(parsed_file.track);
                    if let Some(t) = track {
                        rel_orbit_b.push(&t);
                    }
                }
            }

            if let Some(b) = auth_band {
                if nisar_bands_b.total_unique_count == 0 {
                    nisar_bands_b.push(b);
                }
            }
            if let Some(l) = auth_level {
                if nisar_types_b.total_unique_count == 0 {
                    nisar_types_b.push(l);
                }
            }
        } else if is_dem_task(ctx.dataset_id, source_provider_id, ctx.operation) {
            let ds_upper = ctx.dataset_id.unwrap_or("").trim().to_ascii_uppercase();
            let sp_upper = source_provider_id.trim().to_ascii_uppercase();
            let task_res = dem_resolution_for(&ds_upper).or_else(|| dem_resolution_for(&sp_upper));

            if ds_upper.contains("ELLIPSOIDAL") || sp_upper.contains("ELLIPSOIDAL") {
                dem_vertical_datum = Some("wgs84_ellipsoid".to_owned());
            }

            for item in &selected_items {
                if let Some(deliverables) = ctx.dem_deliverables_by_item.get(&item.item_id) {
                    for d in deliverables {
                        match d.role.as_str() {
                            "ellipsoid_dem" => {
                                dem_has_ellipsoid = true;
                                dem_has_geotiff = true;
                            }
                            "sarscape_dem" | "sarscape_hdr" | "sarscape_sml" => {
                                dem_has_sarscape = true;
                            }
                            "raw_dem" => {
                                dem_has_raw = true;
                                dem_has_geotiff = true;
                            }
                            _ => {
                                let p = d.path.to_ascii_lowercase();
                                if p.ends_with(".tif") || p.ends_with(".tiff") {
                                    dem_has_geotiff = true;
                                }
                            }
                        }
                    }
                }
            }

            let mut inspect_dem_map = |rec: &Map<String, Value>| {
                if let Some(res_m) = rec.get("resolution_m").and_then(Value::as_f64) {
                    if res_m.is_finite() && res_m > 0.0 {
                        if (res_m - res_m.round()).abs() < f64::EPSILON {
                            dem_res_b.push(&format!("{}m", res_m.round() as u64));
                        } else {
                            dem_res_b.push(&format!("{res_m}m"));
                        }
                    }
                } else if let Some(ds) = json_str(rec.get("dataset")) {
                    if let Some(mapped) = dem_resolution_for(&ds.to_ascii_uppercase()) {
                        dem_res_b.push(mapped);
                    }
                }

                let target_datum =
                    json_str(rec.get("target_vertical_datum")).map(|s| s.to_ascii_uppercase());
                let source_datum =
                    json_str(rec.get("source_vertical_datum")).map(|s| s.to_ascii_uppercase());
                if matches!(target_datum.as_deref(), Some("WGS84_ELLIPSOID" | "WGS84")) {
                    dem_vertical_datum = Some("wgs84_ellipsoid".to_owned());
                } else if let Some(td @ ("EGM2008" | "EGM96")) = target_datum.as_deref() {
                    dem_explicit_orthometric = Some(td.to_ascii_lowercase());
                }

                let convert_flag = json_bool(Some(rec), "convert_to_wgs84_ellipsoid")
                    .or_else(|| json_bool(Some(rec), "dem_convert_to_wgs84_ellipsoid"))
                    .or_else(|| json_bool(Some(rec), "auto_convert_ellipsoid"))
                    .or_else(|| json_bool(Some(rec), "convertToWgs84Ellipsoid"));
                let sarscape_flag = json_bool(Some(rec), "export_sarscape")
                    .or_else(|| json_bool(Some(rec), "dem_export_sarscape"))
                    .or_else(|| json_bool(Some(rec), "exportSarscape"));

                if convert_flag == Some(true) || sarscape_flag == Some(true) {
                    dem_vertical_datum = Some("wgs84_ellipsoid".to_owned());
                } else if convert_flag == Some(false) && sarscape_flag == Some(false) {
                    dem_explicit_raw_only = true;
                    if dem_explicit_orthometric.is_none() {
                        if let Some(sd @ ("EGM2008" | "EGM96")) = source_datum.as_deref() {
                            dem_explicit_orthometric = Some(sd.to_ascii_lowercase());
                        }
                    }
                }

                let output_mode = json_str(rec.get("output_mode")).map(|s| s.to_ascii_lowercase());
                match output_mode.as_deref() {
                    Some("sarscape") => {
                        dem_has_geotiff = true;
                        dem_has_sarscape = true;
                        dem_vertical_datum = Some("wgs84_ellipsoid".to_owned());
                    }
                    Some("ellipsoid") => {
                        dem_has_geotiff = true;
                        dem_vertical_datum = Some("wgs84_ellipsoid".to_owned());
                    }
                    Some("raw") => {
                        dem_has_geotiff = true;
                    }
                    _ => {}
                }
                if sarscape_flag == Some(true) {
                    dem_has_geotiff = true;
                    dem_has_sarscape = true;
                } else if convert_flag == Some(true) {
                    dem_has_geotiff = true;
                }

                if let Some(arr) = rec.get("output_formats").and_then(Value::as_array) {
                    for fmt in arr {
                        if let Some(s) = fmt.as_str().map(str::trim).filter(|v| !v.is_empty()) {
                            dem_fmt_b.push(s);
                        }
                    }
                } else if let Some(s) = json_str(rec.get("output_format")) {
                    dem_fmt_b.push(s);
                }

                if let Some(arr) = rec.get("dem_deliverables").and_then(Value::as_array) {
                    for entry in arr {
                        let Some(obj) = entry.as_object() else {
                            continue;
                        };
                        let role = json_str(obj.get("role")).unwrap_or("").to_ascii_lowercase();
                        let path = json_str(obj.get("path")).unwrap_or("").to_ascii_lowercase();
                        match role.as_str() {
                            "ellipsoid_dem" => {
                                dem_has_ellipsoid = true;
                                dem_has_geotiff = true;
                            }
                            "sarscape_dem" | "sarscape_hdr" | "sarscape_sml" => {
                                dem_has_sarscape = true;
                            }
                            "raw_dem" => {
                                dem_has_raw = true;
                                dem_has_geotiff = true;
                            }
                            _ if path.ends_with(".tif") || path.ends_with(".tiff") => {
                                dem_has_geotiff = true;
                            }
                            _ => {}
                        }
                    }
                }
            };

            inspect_dem_map(ctx.query);
            if let Some(frozen_snap) = ctx
                .query
                .get("frozen_dem_snapshot")
                .and_then(Value::as_object)
            {
                inspect_dem_map(frozen_snap);
            }
            if let Some(op) = ctx.operation {
                inspect_dem_map(&op.payload);
            }
            for item in &selected_items {
                if let Some(meta) = item_metadata(item) {
                    inspect_dem_map(meta);
                }
                if let Some(payload) = item_payload(item) {
                    inspect_dem_map(payload);
                }
            }

            if dem_has_ellipsoid || dem_has_sarscape {
                dem_vertical_datum = Some("wgs84_ellipsoid".to_owned());
            } else if dem_vertical_datum.is_none() {
                dem_vertical_datum = dem_explicit_orthometric.or_else(|| {
                    (dem_explicit_raw_only || dem_has_geotiff)
                        .then(|| {
                            dem_native_orthometric_datum(&ds_upper)
                                .or_else(|| dem_native_orthometric_datum(&sp_upper))
                        })
                        .flatten()
                        .map(str::to_owned)
                });
            }

            if dem_res_b.total_unique_count == 0 {
                if let Some(tr) = task_res {
                    dem_res_b.push(tr);
                }
            }
            if dem_has_geotiff {
                dem_fmt_b.push("GeoTIFF");
            }
            if dem_has_sarscape {
                dem_fmt_b.push("SARscape");
            }
        } else if is_atmo {
            for item in &selected_items {
                let trimmed = item.display_name.trim();
                if is_yyyy_mm_dd(trimmed) {
                    atmo_dates_seen.insert(trimmed.to_owned());
                }
            }
            let mut inspect_atmo_map = |rec: &Map<String, Value>| {
                if let Some(u) = format_utc_string(
                    rec.get("utc_hour").or_else(|| rec.get("hour")),
                    rec.get("minute"),
                    rec.get("utc"),
                ) {
                    atmo_utc_b.push(&u);
                }
                if let Some(arr) = rec.get("dates").and_then(Value::as_array) {
                    for entry in arr {
                        if let Some(s) = entry.as_str().map(str::trim) {
                            if is_yyyy_mm_dd(s) {
                                atmo_dates_seen.insert(s.to_owned());
                            }
                        }
                    }
                }
                if let Some(raw_fmt) = json_str(rec.get("output_format"))
                    .or_else(|| json_str(rec.get("format")))
                    .or_else(|| json_str(rec.get("product_format")))
                {
                    let lower = raw_fmt.to_ascii_lowercase();
                    if lower == "binary" {
                        atmo_fmt_b.push("Binary (.ztd)");
                    } else if lower == "geotiff" {
                        atmo_fmt_b.push("GeoTIFF");
                    } else {
                        atmo_fmt_b.push(raw_fmt);
                    }
                }
                if !is_gacos {
                    if let Some(vars) = rec
                        .get("variables")
                        .or_else(|| rec.get("selected_variables"))
                        .and_then(Value::as_array)
                    {
                        for v in vars {
                            if let Some(s) = v.as_str() {
                                atmo_var_b.push(s);
                            }
                        }
                    } else if let Some(preset) = json_str(rec.get("era5_preset")) {
                        atmo_var_b.push(preset);
                    }
                }
            };

            inspect_atmo_map(ctx.query);
            for item in &selected_items {
                if let Some(payload) = item_payload(item) {
                    inspect_atmo_map(payload);
                }
                if let Some(meta) = item_metadata(item) {
                    inspect_atmo_map(meta);
                }
            }
        } else if is_optical_task(
            ctx.dataset_id,
            ctx.provider_id,
            source_provider_id,
            ctx.task_type,
            ctx.query,
        ) {
            extract_band_keys(ctx.query.get("selected_bands"), &mut opt_band_b);
            extract_band_keys(ctx.query.get("asset_keys"), &mut opt_band_b);
            extract_band_keys(ctx.query.get("delivery_band_keys"), &mut opt_band_b);

            for item in &selected_items {
                let meta = item_metadata(item);
                let props = item_properties(meta);
                let payload = item_payload(item);
                let s2_spec = payload
                    .and_then(|p| p.get("sentinel2_l1c_band_spec"))
                    .and_then(Value::as_object);
                let dest = item_effective_destination(item, ctx.destinations_by_item);

                if meta.is_some_and(|m| m.contains_key("delivery_asset_key")) {
                    opt_is_band_delivery = true;
                }

                let mut item_had_bands = false;
                item_had_bands |= extract_band_keys(
                    meta.and_then(|m| m.get("delivery_asset_key")),
                    &mut opt_band_b,
                );
                item_had_bands |=
                    extract_band_keys(s2_spec.and_then(|s| s.get("band_key")), &mut opt_band_b);
                item_had_bands |=
                    extract_band_keys(payload.and_then(|p| p.get("band_key")), &mut opt_band_b);
                item_had_bands |=
                    extract_band_keys(meta.and_then(|m| m.get("selected_bands")), &mut opt_band_b);
                item_had_bands |=
                    extract_band_keys(meta.and_then(|m| m.get("bands")), &mut opt_band_b);
                item_had_bands |=
                    extract_band_keys(meta.and_then(|m| m.get("band_keys")), &mut opt_band_b);
                item_had_bands |= extract_band_keys(
                    meta.and_then(|m| m.get("delivery_band_keys")),
                    &mut opt_band_b,
                );
                item_had_bands |=
                    extract_band_keys(meta.and_then(|m| m.get("asset_keys")), &mut opt_band_b);

                let meta_platform = meta
                    .and_then(|m| {
                        json_str(m.get("platform")).or_else(|| json_str(m.get("spacecraft")))
                    })
                    .or_else(|| {
                        props.and_then(|p| {
                            json_str(p.get("platform")).or_else(|| json_str(p.get("spacecraft")))
                        })
                    });
                if let Some(p) = meta_platform.and_then(normalize_optical_platform_token) {
                    opt_platform_b.push(&p);
                }

                if meta.is_some_and(|m| {
                    m.get("full_product").and_then(Value::as_bool) == Some(true)
                        || json_str(m.get("delivery_kind")) == Some("landsat_c2_l2_bundle_batch")
                }) {
                    opt_has_full_product = true;
                }

                for text in item_text_candidates(item, dest) {
                    if let Some(p) = normalize_optical_platform_token(text) {
                        opt_platform_b.push(&p);
                    }
                    if has_full_optical_product_filename(text) {
                        opt_has_full_product = true;
                    }
                    if !item_had_bands {
                        if let Some(b) = extract_optical_band_from_filename(text) {
                            opt_band_b.push(&b);
                        }
                    }
                }
            }
        } else if ds_lower.contains("swot")
            || sp_lower.contains("swot")
            || selected_items.iter().any(|it| {
                it.display_name
                    .to_ascii_uppercase()
                    .starts_with("SWOT_L2_HR_")
                    || item_metadata(it)
                        .and_then(|m| json_str(m.get("dataset")))
                        .is_some_and(|d| d.to_ascii_lowercase().contains("swot"))
            })
        {
            for item in &selected_items {
                let meta = item_metadata(item);
                let dest = item_effective_destination(item, ctx.destinations_by_item);
                let mut badge: Option<&'static str> = None;
                let explicit = meta.and_then(|m| {
                    json_str(m.get("product_type"))
                        .or_else(|| json_str(m.get("product_family")))
                        .or_else(|| json_str(m.get("swot_subproduct")))
                });
                let explicit_res = meta.and_then(|m| json_str(m.get("resolution")));
                for cand in explicit
                    .into_iter()
                    .chain(item_text_candidates(item, dest).into_iter())
                {
                    let up = cand.to_ascii_uppercase();
                    if up.contains("RASTER_100M")
                        || up == "RASTER 100M"
                        || (up.contains("RASTER") && explicit_res == Some("100m"))
                    {
                        badge = Some("Raster 100m");
                        break;
                    }
                    if up.contains("RASTER_250M")
                        || up == "RASTER 250M"
                        || (up.contains("RASTER") && explicit_res == Some("250m"))
                    {
                        badge = Some("Raster 250m");
                        break;
                    }
                    if up.contains("LAKESP") {
                        badge = Some("LakeSP");
                        break;
                    }
                    if up.contains("RIVERSP") {
                        badge = Some("RiverSP");
                        break;
                    }
                    if up.contains("RASTER") {
                        badge = Some("Raster");
                    }
                }
                if let Some(b) = badge {
                    sar_mode_b.push(b);
                }
                if let Some(pass) = meta
                    .and_then(|m| json_pos_int_str(m.get("pass")))
                    .or_else(|| meta.and_then(|m| json_pos_int_str(m.get("relative_orbit"))))
                {
                    rel_orbit_b.push(&pass);
                }
            }
        } else if is_other_sar_task(
            ctx.dataset_id,
            ctx.provider_id,
            source_provider_id,
            ctx.task_type,
            &selected_items,
        ) {
            for item in &selected_items {
                let meta = item_metadata(item);
                let props = item_properties(meta);
                let burst = meta
                    .and_then(|m| m.get("burst"))
                    .and_then(Value::as_object)
                    .or_else(|| {
                        props
                            .and_then(|p| p.get("burst"))
                            .and_then(Value::as_object)
                    });
                let dest = item_effective_destination(item, ctx.destinations_by_item);

                let mut parsed_file = ParsedOtherSarFilename::default();
                for cand in item_text_candidates(item, dest) {
                    let next = parse_other_sar_filename(cand);
                    parsed_file.mode = parsed_file.mode.or(next.mode);
                    parsed_file.subswath = parsed_file.subswath.or(next.subswath);
                    parsed_file.pol = parsed_file.pol.or(next.pol);
                    parsed_file.track = parsed_file.track.or(next.track);
                }

                let mode = meta
                    .and_then(|m| json_str(m.get("beam_mode")))
                    .or_else(|| props.and_then(|p| json_str(p.get("beam_mode"))))
                    .or_else(|| props.and_then(|p| json_str(p.get("beamMode"))))
                    .or_else(|| props.and_then(|p| json_str(p.get("beamModeType"))))
                    .or_else(|| props.and_then(|p| json_str(p.get("mode"))))
                    .or_else(|| props.and_then(|p| json_str(p.get("Mode"))))
                    .or_else(|| props.and_then(|p| json_str(p.get("operational_mode"))))
                    .map(str::to_owned)
                    .or(parsed_file.mode);
                if let Some(m) = mode {
                    sar_mode_b.push(&m.to_ascii_uppercase());
                }

                let subswath = meta
                    .and_then(|m| {
                        json_str(m.get("subswath")).or_else(|| json_str(m.get("beam_swath")))
                    })
                    .or_else(|| props.and_then(|p| json_str(p.get("subswath"))))
                    .or_else(|| props.and_then(|p| json_str(p.get("beam_swath"))))
                    .or_else(|| props.and_then(|p| json_str(p.get("beamSwath"))))
                    .or_else(|| burst.and_then(|b| json_str(b.get("subswath"))))
                    .map(str::to_owned)
                    .or(parsed_file.subswath);
                if let Some(s) = subswath {
                    sar_swath_b.push(&s.to_ascii_uppercase());
                }

                let pol = normalize_pol_list_string(meta.and_then(|m| m.get("polarizations")))
                    .or_else(|| {
                        normalize_pol_list_string(props.and_then(|p| p.get("polarizations")))
                    })
                    .or_else(|| {
                        normalize_pol_list_string(props.and_then(|p| p.get("sar:polarizations")))
                    })
                    .or_else(|| normalize_pol_list_string(meta.and_then(|m| m.get("polarization"))))
                    .or_else(|| {
                        normalize_pol_list_string(props.and_then(|p| p.get("polarization")))
                    })
                    .or_else(|| {
                        normalize_pol_list_string(props.and_then(|p| p.get("Polarization")))
                    })
                    .or(parsed_file.pol);
                if let Some(p) = pol {
                    sar_pol_b.push(&p);
                }

                let orbit_dir = meta
                    .and_then(|m| normalize_orbit_dir_token(m.get("flight_direction")))
                    .or_else(|| {
                        meta.and_then(|m| normalize_orbit_dir_token(m.get("orbit_direction")))
                    })
                    .or_else(|| {
                        props.and_then(|p| normalize_orbit_dir_token(p.get("flight_direction")))
                    })
                    .or_else(|| {
                        props.and_then(|p| normalize_orbit_dir_token(p.get("orbit_direction")))
                    })
                    .or_else(|| {
                        props.and_then(|p| normalize_orbit_dir_token(p.get("ascendingDescending")))
                    })
                    .or_else(|| props.and_then(|p| normalize_orbit_dir_token(p.get("Node"))))
                    .or_else(|| props.and_then(|p| normalize_orbit_dir_token(p.get("node"))));
                if let Some(o) = orbit_dir {
                    orbit_dir_b.push(o);
                }

                let track = meta
                    .and_then(|m| json_pos_int_str(m.get("relative_orbit")))
                    .or_else(|| meta.and_then(|m| json_pos_int_str(m.get("track"))))
                    .or_else(|| meta.and_then(|m| json_pos_int_str(m.get("path"))))
                    .or_else(|| props.and_then(|p| json_pos_int_str(p.get("relative_orbit"))))
                    .or_else(|| props.and_then(|p| json_pos_int_str(p.get("relativeOrbit"))))
                    .or_else(|| props.and_then(|p| json_pos_int_str(p.get("relativeOrbitNumber"))))
                    .or_else(|| props.and_then(|p| json_pos_int_str(p.get("track"))))
                    .or_else(|| props.and_then(|p| json_pos_int_str(p.get("Track"))))
                    .or_else(|| props.and_then(|p| json_pos_int_str(p.get("pathNumber"))))
                    .or_else(|| props.and_then(|p| json_pos_int_str(p.get("path"))))
                    .or(parsed_file.track);
                if let Some(t) = track {
                    rel_orbit_b.push(&t);
                }
            }
        }
    }

    let nisar_bands_complete = if is_nisar {
        let count = selected_items.len();
        (count > 0 && nisar_bands_decoded_count == count)
            || ctx
                .dataset_id
                .and_then(|s| detect_nisar_band_in_text(s, false))
                .is_some()
            || detect_nisar_band_in_text(source_provider_id, false).is_some()
            || detect_nisar_band_in_text(ctx.provider_id, true).is_some()
    } else {
        false
    };
    let nisar_product_types_complete = if is_nisar {
        let count = selected_items.len();
        (count > 0 && nisar_types_decoded_count == count)
            || ctx
                .dataset_id
                .and_then(detect_nisar_product_type_in_text)
                .is_some()
            || detect_nisar_product_type_in_text(source_provider_id).is_some()
    } else {
        false
    };

    let nisar_subset = is_nisar_subset.then(|| TaskCardSummaryNisarSubset {
        frequencies: subset_freq_b.build(),
        polarizations: subset_pol_b.build(),
        layers: subset_layer_b.build(),
    });

    let dem_deliverables =
        (dem_has_raw || dem_has_ellipsoid || dem_has_sarscape || dem_has_geotiff).then_some(
            TaskCardSummaryDemDeliverables {
                has_raw_dem: dem_has_raw,
                has_ellipsoid_dem: dem_has_ellipsoid,
                has_sarscape_dem: dem_has_sarscape,
                has_geotiff: dem_has_geotiff,
            },
        );

    let stitch_outcome = compute_stitch_outcome(ctx, &selected_items);
    let (burst_logical_count, burst_completed_count) = if is_burst_task {
        compute_burst_logical_counts(
            &selected_items,
            ctx.destinations_by_item,
            ctx.completed_item_ids,
            ctx.skipped_item_ids,
        )
    } else {
        (None, None)
    };

    let mut summary = TaskCardSummaryV1 {
        schema_version: 1,
        single_scene_name,
        is_nisar_subset: is_nisar && is_nisar_subset,
        nisar_bands: nisar_bands_b.build(),
        nisar_bands_complete,
        nisar_product_types: nisar_types_b.build(),
        nisar_product_types_complete,
        is_burst_task,
        burst_logical_count,
        burst_completed_count,
        nisar_frequencies: nisar_freq_b.build(),
        nisar_polarizations: nisar_pol_b.build(),
        orbit_directions: orbit_dir_b.build(),
        relative_orbits: rel_orbit_b.build(),
        nisar_subset,
        sar_modes: sar_mode_b.build(),
        sar_subswaths: sar_swath_b.build(),
        sar_polarizations: sar_pol_b.build(),
        optical_platforms: opt_platform_b.build(),
        optical_bands: opt_band_b.build(),
        optical_has_full_product: opt_has_full_product,
        optical_is_band_delivery: opt_is_band_delivery,
        dem_resolutions: dem_res_b.build(),
        dem_vertical_datum,
        dem_formats: dem_fmt_b.build(),
        dem_deliverables,
        atmo_variables: atmo_var_b.build(),
        atmo_utc_times: atmo_utc_b.build(),
        atmo_formats: atmo_fmt_b.build(),
        atmo_date_count: atmo_dates_seen.len() as u64,
        stitch_outcome,
    };

    enforce_card_summary_json_budget(&mut summary);
    summary
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BurstAssetRole {
    Tiff,
    Xml,
    Other,
}

fn burst_asset_role(item: &SnapshotItem, destination: Option<&str>) -> BurstAssetRole {
    let meta = item_metadata(item);
    let check = |name: &str| -> Option<BurstAssetRole> {
        let lower = name.trim().to_ascii_lowercase();
        if lower.ends_with(".tiff") || lower.ends_with(".tif") {
            Some(BurstAssetRole::Tiff)
        } else if lower.ends_with(".xml") {
            Some(BurstAssetRole::Xml)
        } else {
            None
        }
    };
    if let Some(asset_basename) = meta.and_then(|m| json_str(m.get("asset_basename"))) {
        if let Some(role) = check(asset_basename) {
            return role;
        }
    }
    if let Some(role) = check(&item.display_name) {
        return role;
    }
    if let Some(dest) = destination {
        let tail = dest.rsplit(['/', '\\']).next().unwrap_or(dest);
        if let Some(role) = check(tail) {
            return role;
        }
    }
    if let Some(asset_role) = meta.and_then(|m| json_str(m.get("asset_role"))) {
        if asset_role.eq_ignore_ascii_case("primary") {
            return BurstAssetRole::Tiff;
        }
        if asset_role.eq_ignore_ascii_case("metadata") {
            return BurstAssetRole::Xml;
        }
    }
    BurstAssetRole::Other
}

fn burst_parent_dir(dest: Option<&str>) -> Option<String> {
    let dest = dest?.trim();
    if dest.is_empty() {
        return None;
    }
    let normalized = dest.replace('\\', "/");
    let slash_idx = normalized.rfind('/')?;
    (slash_idx > 0).then(|| normalized[..slash_idx].to_owned())
}

struct BurstLogicalBucket {
    parent_dir: Option<String>,
    has_tiff: bool,
    has_xml: bool,
    member_count: usize,
    all_completed: bool,
    member_ids: HashSet<String>,
}

fn compute_burst_logical_counts(
    selected_items: &[&SnapshotItem],
    destinations_by_item: &HashMap<String, String>,
    completed_item_ids: Option<&[String]>,
    skipped_item_ids: &[String],
) -> (Option<u64>, Option<u64>) {
    if selected_items.is_empty() {
        return (None, None);
    }
    let completed_set: Option<HashSet<&str>> = completed_item_ids.map(|ids| {
        ids.iter()
            .chain(skipped_item_ids)
            .map(String::as_str)
            .collect()
    });

    let mut buckets: Vec<BurstLogicalBucket> = Vec::new();
    let mut bucket_indices_by_key: HashMap<String, Vec<usize>> = HashMap::new();

    for item in selected_items {
        let dest = item_effective_destination(item, destinations_by_item);
        let base_key =
            format_readable_scene_id(item, dest).unwrap_or_else(|| item.item_id.trim().to_owned());
        let item_dir = burst_parent_dir(dest);
        let role = burst_asset_role(item, dest);
        let item_id = item.item_id.trim();
        let is_completed = completed_set
            .as_ref()
            .is_some_and(|set| set.contains(item_id));

        let mut matched_idx = None;
        if let Some(candidates) = bucket_indices_by_key.get(&base_key) {
            for &idx in candidates {
                let bucket = &buckets[idx];
                if bucket.member_count >= 2 {
                    continue;
                }
                if item_dir.is_some()
                    && bucket.parent_dir.is_some()
                    && item_dir != bucket.parent_dir
                {
                    continue;
                }
                if !item_id.is_empty() && bucket.member_ids.contains(item_id) {
                    continue;
                }
                if role == BurstAssetRole::Tiff && bucket.has_tiff {
                    continue;
                }
                if role == BurstAssetRole::Xml && bucket.has_xml {
                    continue;
                }
                matched_idx = Some(idx);
                break;
            }
        }

        if let Some(idx) = matched_idx {
            let bucket = &mut buckets[idx];
            if bucket.parent_dir.is_none() {
                bucket.parent_dir = item_dir;
            }
            if role == BurstAssetRole::Tiff {
                bucket.has_tiff = true;
            }
            if role == BurstAssetRole::Xml {
                bucket.has_xml = true;
            }
            bucket.member_count += 1;
            if !item_id.is_empty() {
                bucket.member_ids.insert(item_id.to_owned());
            }
            bucket.all_completed = bucket.all_completed && is_completed;
        } else {
            let mut member_ids = HashSet::new();
            if !item_id.is_empty() {
                member_ids.insert(item_id.to_owned());
            }
            let idx = buckets.len();
            buckets.push(BurstLogicalBucket {
                parent_dir: item_dir,
                has_tiff: role == BurstAssetRole::Tiff,
                has_xml: role == BurstAssetRole::Xml,
                member_count: 1,
                all_completed: is_completed,
                member_ids,
            });
            bucket_indices_by_key.entry(base_key).or_default().push(idx);
        }
    }

    let logical_count = buckets.len() as u64;
    let completed_count =
        completed_set.map(|_| buckets.iter().filter(|b| b.all_completed).count() as u64);
    (Some(logical_count), completed_count)
}

/// Ensures serialized `TaskCardSummaryV1` JSON strictly fits inside
/// `CARD_SUMMARY_MAX_JSON_BYTES` while preserving `total_unique_count` and
/// the first entries required by `compactJoinValues`.
fn enforce_card_summary_json_budget(summary: &mut TaskCardSummaryV1) {
    let fits = |candidate: &TaskCardSummaryV1| {
        serde_json::to_string(candidate)
            .map(|json| json.len() <= CARD_SUMMARY_MAX_JSON_BYTES)
            .unwrap_or(false)
    };
    if fits(summary) {
        return;
    }

    for cap in [6usize, 4, 2] {
        let trim_list = |opt_list: &mut Option<TaskCardSummaryValueList>| {
            if let Some(list) = opt_list.as_mut() {
                if list.values.len() > cap {
                    list.values.truncate(cap);
                }
            }
        };
        trim_list(&mut summary.nisar_bands);
        trim_list(&mut summary.nisar_product_types);
        trim_list(&mut summary.nisar_frequencies);
        trim_list(&mut summary.nisar_polarizations);
        trim_list(&mut summary.orbit_directions);
        trim_list(&mut summary.relative_orbits);
        if let Some(sub) = &mut summary.nisar_subset {
            trim_list(&mut sub.frequencies);
            trim_list(&mut sub.polarizations);
            trim_list(&mut sub.layers);
        }
        trim_list(&mut summary.sar_modes);
        trim_list(&mut summary.sar_subswaths);
        trim_list(&mut summary.sar_polarizations);
        trim_list(&mut summary.optical_platforms);
        trim_list(&mut summary.optical_bands);
        trim_list(&mut summary.dem_resolutions);
        trim_list(&mut summary.dem_formats);
        trim_list(&mut summary.atmo_variables);
        trim_list(&mut summary.atmo_utc_times);
        trim_list(&mut summary.atmo_formats);
        if let Some(stitch) = &mut summary.stitch_outcome {
            stitch.constituent_frames.truncate(cap);
        }
        if fits(summary) {
            return;
        }
    }

    if let Some(name) = &mut summary.single_scene_name {
        *name = truncate_unicode_and_utf16(name, 128);
    }
    if fits(summary) {
        return;
    }
    if let Some(stitch) = &mut summary.stitch_outcome {
        stitch.constituent_frames.clear();
        stitch.frame_span = stitch
            .frame_span
            .as_deref()
            .map(|s| truncate_unicode_and_utf16(s, 24));
    }
}

pub fn serialize_card_summary_json(summary: &TaskCardSummaryV1) -> Result<String, StoreError> {
    summary.validate().map_err(StoreError::invalid)?;
    let json = serde_json::to_string(summary).map_err(StoreError::Corrupt)?;
    if json.len() > CARD_SUMMARY_MAX_JSON_BYTES {
        return Err(StoreError::invalid(
            "serialized task card summary exceeds 4096 byte limit",
        ));
    }
    Ok(json)
}

pub fn parse_card_summary_json(raw: &str) -> Result<TaskCardSummaryV1, StoreError> {
    if raw.len() > CARD_SUMMARY_MAX_JSON_BYTES {
        return Err(StoreError::invalid(
            "stored task card summary exceeds 4096 byte limit",
        ));
    }
    let summary: TaskCardSummaryV1 = serde_json::from_str(raw).map_err(StoreError::Corrupt)?;
    summary.validate().map_err(StoreError::invalid)?;
    Ok(summary)
}

pub(crate) fn load_task_destinations_map(
    connection: &Connection,
    task_id: &str,
) -> Result<HashMap<String, String>, StoreError> {
    let mut stmt = connection.prepare(
        "SELECT item_id, json_extract(result_json, '$.destination') \
         FROM download_results \
         WHERE task_id = ?1 AND json_valid(result_json)",
    )?;
    let rows = stmt.query_map([task_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
    })?;
    let mut out = HashMap::new();
    for row in rows {
        let (item_id, dest) = row?;
        if let Some(dest) = dest.map(|d| d.trim().to_owned()).filter(|d| !d.is_empty()) {
            out.insert(item_id, dest);
        }
    }
    Ok(out)
}

pub(crate) fn load_task_synthesis_events(
    connection: &Connection,
    task_id: &str,
) -> Result<Vec<CardSummarySynthesisEvent>, StoreError> {
    let mut stmt = connection.prepare(
        "SELECT sequence, event_type, item_id, payload_json, error_json \
         FROM task_events \
         WHERE task_id = ?1 \
           AND ( \
             event_type IN ('nisar_multiframe_completed', 'nisar_multiframe_fallback', 's1_burst_safe_completed', 's1_burst_safe_fallback') \
             OR (json_valid(error_json) AND ( \
               json_extract(error_json, '$.code') LIKE '%MULTIFRAME%' \
               OR json_extract(error_json, '$.code') LIKE '%FALLBACK_SEPARATE%' \
               OR json_extract(error_json, '$.code') LIKE 'S1_BURST_SAFE_%' \
             )) \
           ) \
         ORDER BY sequence ASC",
    )?;
    let rows = stmt.query_map([task_id], |row| {
        Ok(CardSummarySynthesisEvent {
            sequence: row.get(0)?,
            event_type: row.get(1)?,
            item_id: row.get(2)?,
            payload_json: row.get(3)?,
            error_json: row.get(4)?,
        })
    })?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::from)
}

/// Computes `TaskCardSummaryV1` for a task stored in `connection` (or `task_history` for legacy tasks).
/// Returns `Ok(None)` ONLY if the stored snapshot cannot be parsed into `FrozenTaskSnapshot` (or runtime is missing/invalid);
/// returns `Err` for any SQLite / database / I/O error so callers can propagate DB failures cleanly.
pub(crate) fn compute_card_summary_from_snapshot_and_db(
    connection: &Connection,
    task_id: &str,
    snapshot_json: &str,
    runtime: &insar_core::TaskRuntimeSnapshot,
    dataset_id: Option<&str>,
    task_type: Option<&str>,
) -> Result<Option<TaskCardSummaryV1>, StoreError> {
    let Ok(decoded) = decode_any_snapshot(snapshot_json) else {
        return Ok(None);
    };
    let mut additions = load_task_membership_additions_batched(connection, &[task_id.to_owned()])?;
    let additions = additions.remove(task_id).flatten().unwrap_or_default();
    let Ok(hydrated) = hydrate_task_snapshot_for_runtime(decoded, &additions, runtime) else {
        return Ok(None);
    };
    let destinations_by_item = load_task_destinations_map(connection, task_id)?;
    let dem_deliverables_by_item = load_task_dem_deliverables(connection, task_id)?;
    let synthesis_events = load_task_synthesis_events(connection, task_id)?;
    Ok(Some(compute_task_card_summary(&TaskCardSummaryContext {
        task_id,
        batch_id: &hydrated.batch_id,
        provider_id: &hydrated.provider_id,
        dataset_id,
        task_type,
        status: Some(&runtime.status),
        selected_item_ids: &runtime.selected_item_ids,
        completed_item_ids: Some(&runtime.completed_item_ids),
        skipped_item_ids: &runtime.skipped_item_ids,
        selected_products: &hydrated.candidates,
        query: &hydrated.query,
        operation: hydrated.operation.as_ref(),
        destinations_by_item: &destinations_by_item,
        dem_deliverables_by_item: &dem_deliverables_by_item,
        synthesis_events: &synthesis_events,
    })))
}

/// Recomputes and persists `card_summary_json` in `task_snapshots` (and `task_history_summary` if present)
/// for an active/terminal task inside an existing write transaction. Returns the newly serialized summary if computed.
pub(crate) fn refresh_task_card_summary_in_connection(
    connection: &Connection,
    task_id: &str,
    dataset_id: Option<&str>,
    task_type: Option<&str>,
) -> Result<Option<TaskCardSummaryV1>, StoreError> {
    let row: Option<(String, String)> = connection
        .query_row(
            "SELECT s.snapshot_json, r.state_json \
             FROM task_snapshots s \
             JOIN task_runtime r ON r.task_id = s.task_id \
             WHERE s.task_id = ?1",
            [task_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((snapshot_json, state_json)) = row else {
        return Ok(None);
    };
    let Ok(runtime) = serde_json::from_str::<insar_core::TaskRuntimeSnapshot>(&state_json) else {
        return Ok(None);
    };
    let Ok(decoded) = decode_any_snapshot(&snapshot_json) else {
        return Ok(None);
    };
    let mut additions = load_task_membership_additions_batched(connection, &[task_id.to_owned()])?;
    let additions = additions.remove(task_id).flatten().unwrap_or_default();
    let Ok(hydrated) = hydrate_task_snapshot_for_runtime(decoded, &additions, &runtime) else {
        return Ok(None);
    };
    let effective_dataset = dataset_id
        .map(str::to_owned)
        .or_else(|| crate::core_restore::resolve_snapshot_dataset_id(&hydrated));
    let effective_task_type = task_type.map(str::to_owned).or_else(|| {
        crate::core_restore::resolve_snapshot_task_type(
            effective_dataset.as_deref(),
            &hydrated.candidates,
        )
    });
    let destinations_by_item = load_task_destinations_map(connection, task_id)?;
    let dem_deliverables_by_item = load_task_dem_deliverables(connection, task_id)?;
    let synthesis_events = load_task_synthesis_events(connection, task_id)?;
    let summary = compute_task_card_summary(&TaskCardSummaryContext {
        task_id,
        batch_id: &hydrated.batch_id,
        provider_id: &hydrated.provider_id,
        dataset_id: effective_dataset.as_deref(),
        task_type: effective_task_type.as_deref(),
        status: Some(&runtime.status),
        selected_item_ids: &runtime.selected_item_ids,
        completed_item_ids: Some(&runtime.completed_item_ids),
        skipped_item_ids: &runtime.skipped_item_ids,
        selected_products: &hydrated.candidates,
        query: &hydrated.query,
        operation: hydrated.operation.as_ref(),
        destinations_by_item: &destinations_by_item,
        dem_deliverables_by_item: &dem_deliverables_by_item,
        synthesis_events: &synthesis_events,
    });
    let json = serialize_card_summary_json(&summary)?;
    connection.execute(
        "UPDATE task_snapshots SET card_summary_json = ?1 WHERE task_id = ?2",
        params![json, task_id],
    )?;
    connection.execute(
        "UPDATE task_history_summary SET card_summary_json = ?1 WHERE task_id = ?2",
        params![json, task_id],
    )?;
    Ok(Some(summary))
}

#[cfg(test)]
mod tests {
    use super::*;
    use insar_core::SnapshotItem;
    use serde_json::json;

    fn sample_item(id: &str, name: &str, metadata: Map<String, Value>) -> SnapshotItem {
        SnapshotItem {
            item_id: id.to_owned(),
            provider_id: "asf.sentinel1".to_owned(),
            display_name: name.to_owned(),
            acquisition_datetime: None,
            footprint_geojson: None,
            metadata,
            payload: Map::new(),
            asset_access: None,
            execution_policy: None,
        }
    }

    #[test]
    fn cloud_cover_tokens_are_always_filtered() {
        let mut meta = Map::new();
        meta.insert("platform".to_owned(), json!("SENTINEL-2A"));
        meta.insert(
            "selected_bands".to_owned(),
            json!(["B04", "cloud_cover", "CloudFraction", "云量", "B08"]),
        );
        let items = vec![sample_item(
            "s2-1",
            "S2A_MSIL2A_20250101T000000_N0500_R001_T50TMK_20250101T010000_B04.jp2",
            meta,
        )];
        let selected_ids = vec!["s2-1".to_owned()];
        let summary = compute_task_card_summary(&TaskCardSummaryContext {
            task_id: "t-opt",
            batch_id: "b-bands-1",
            provider_id: "cdse.sentinel2",
            dataset_id: Some("SENTINEL-2"),
            task_type: Some("sentinel2_band_subset"),
            status: Some(&TaskLifecycleStatus::Queued),
            selected_item_ids: &selected_ids,
            completed_item_ids: Some(&[]),
            skipped_item_ids: &[],
            selected_products: &items,
            query: &Map::new(),
            operation: None,
            destinations_by_item: &HashMap::new(),
            dem_deliverables_by_item: &HashMap::new(),
            synthesis_events: &[],
        });
        assert_eq!(
            summary
                .optical_platforms
                .as_ref()
                .map(|v| v.values.as_slice()),
            Some(["S2A".to_owned()].as_slice())
        );
        assert_eq!(
            summary.optical_bands.as_ref().map(|v| v.values.as_slice()),
            Some(["B04".to_owned(), "B08".to_owned()].as_slice())
        );
        assert!(summary.optical_is_band_delivery);
        let json = serialize_card_summary_json(&summary).unwrap();
        assert!(!contains_cloud_cover_token(&json));
    }

    #[test]
    fn ten_thousand_items_stay_strictly_within_4kb_budget() {
        let mut items = Vec::with_capacity(10_000);
        let mut selected_ids = Vec::with_capacity(10_000);
        for i in 0..10_000 {
            let mut meta = Map::new();
            meta.insert("beam_mode".to_owned(), json!("IW"));
            meta.insert("polarization".to_owned(), json!("VV+VH"));
            meta.insert("flight_direction".to_owned(), json!("ASCENDING"));
            meta.insert("relative_orbit".to_owned(), json!((i % 175) + 1));
            meta.insert(
                "product_id".to_owned(),
                json!(format!("S1A_IW_SLC__1SDV_20250101T000000_{i:06}")),
            );
            let id = format!("s1-item-{i:06}");
            selected_ids.push(id.clone());
            items.push(sample_item(
                &id,
                &format!("S1A_IW_SLC__1SDV_20250101T000000_{i:06}"),
                meta,
            ));
        }
        let summary = compute_task_card_summary(&TaskCardSummaryContext {
            task_id: "t-10k",
            batch_id: "b-10k",
            provider_id: "asf.sentinel1",
            dataset_id: Some("SENTINEL-1"),
            task_type: Some("sentinel1_slc"),
            status: Some(&TaskLifecycleStatus::Running),
            selected_item_ids: &selected_ids,
            completed_item_ids: Some(&[]),
            skipped_item_ids: &[],
            selected_products: &items,
            query: &Map::new(),
            operation: None,
            destinations_by_item: &HashMap::new(),
            dem_deliverables_by_item: &HashMap::new(),
            synthesis_events: &[],
        });
        assert_eq!(
            summary.sar_modes.as_ref().map(|v| v.values.as_slice()),
            Some(["IW".to_owned()].as_slice())
        );
        let rel_orbits = summary.relative_orbits.as_ref().unwrap();
        assert_eq!(rel_orbits.total_unique_count, 175);
        assert!(rel_orbits.values.len() <= 16);
        let serialized = serialize_card_summary_json(&summary).unwrap();
        assert!(serialized.len() <= CARD_SUMMARY_MAX_JSON_BYTES);
    }

    #[test]
    fn utf8_boundary_burst_source_item_id_and_unicode_fields_never_panic() {
        let mut meta = Map::new();
        meta.insert("dataset".to_owned(), json!("SLC-BURST"));
        meta.insert("source_item_id".to_owned(), json!("123456789012345中𐐷"));
        meta.insert("beam_mode".to_owned(), json!("𐐷中"));
        meta.insert("polarization".to_owned(), json!("𐐷𐐷"));
        meta.insert("subswath".to_owned(), json!("中IW1"));
        let items = vec![sample_item("123456789012345中", "123456789012345中𐐷", meta)];
        let selected_ids = vec!["123456789012345中".to_owned()];
        let mut dests = HashMap::new();
        dests.insert(
            "123456789012345中".to_owned(),
            "/tmp/中文𐐷-BURST/123456789012345中".to_owned(),
        );
        let summary = compute_task_card_summary(&TaskCardSummaryContext {
            task_id: "t-utf8-slice",
            batch_id: "b-utf8-slice",
            provider_id: "asf.sentinel1",
            dataset_id: Some("SLC-BURST"),
            task_type: Some("sentinel1_slc_burst"),
            status: Some(&TaskLifecycleStatus::Queued),
            selected_item_ids: &selected_ids,
            completed_item_ids: Some(&[]),
            skipped_item_ids: &[],
            selected_products: &items,
            query: &Map::new(),
            operation: None,
            destinations_by_item: &dests,
            dem_deliverables_by_item: &HashMap::new(),
            synthesis_events: &[],
        });
        assert!(summary.is_burst_task);
        let json = serialize_card_summary_json(&summary).unwrap();
        assert!(json.len() <= CARD_SUMMARY_MAX_JSON_BYTES);

        assert!(!is_canonical_nisar_stitched_base("NISAR_中.h5", true));
        assert_eq!(
            extract_stitch_frame_span("NISAR_中_F001-002_𐐷.H5")
                .unwrap()
                .0,
            "F001-002"
        );
        assert!(normalize_optical_platform_token("Lß12345678").is_none());
    }

    #[test]
    fn supplementary_unicode_truncation_respects_both_scalars_and_utf16_bounds() {
        let name_300 = "𐐷".repeat(300);
        let val_80 = "𐐷".repeat(80);
        let span_80 = "𐐷".repeat(80);
        let mut meta = Map::new();
        meta.insert("beam_mode".to_owned(), json!(val_80));
        meta.insert("mosaic_adjacent_frames".to_owned(), json!(true));
        meta.insert("eostage_mosaic_frame_span".to_owned(), json!(span_80));
        let items = vec![sample_item("sup-1", &name_300, meta)];
        let selected_ids = vec!["sup-1".to_owned()];
        let summary = compute_task_card_summary(&TaskCardSummaryContext {
            task_id: "t-sup-unicode",
            batch_id: "b-sup-unicode",
            provider_id: "asf.nisar",
            dataset_id: Some("NISAR"),
            task_type: Some("nisar_complete"),
            status: Some(&TaskLifecycleStatus::Queued),
            selected_item_ids: &selected_ids,
            completed_item_ids: Some(&[]),
            skipped_item_ids: &[],
            selected_products: &items,
            query: &Map::new(),
            operation: None,
            destinations_by_item: &HashMap::new(),
            dem_deliverables_by_item: &HashMap::new(),
            synthesis_events: &[],
        });

        let single_name = summary.single_scene_name.as_deref().unwrap();
        assert!(single_name.chars().count() <= 256);
        assert!(single_name.encode_utf16().count() <= 256);
        assert_eq!(single_name.encode_utf16().count(), 256);
        assert_eq!(single_name.chars().count(), 128);

        if let Some(modes) = &summary.sar_modes {
            for value in &modes.values {
                assert!(value.chars().count() <= MAX_VALUE_CHARS);
                assert!(value.encode_utf16().count() <= MAX_VALUE_CHARS);
            }
        }
        if let Some(stitch) = &summary.stitch_outcome {
            if let Some(span) = &stitch.frame_span {
                assert!(span.chars().count() <= 64);
                assert!(span.encode_utf16().count() <= 64);
            }
            for frame in &stitch.constituent_frames {
                assert!(frame.chars().count() <= 32);
                assert!(frame.encode_utf16().count() <= 32);
            }
        }
        assert!(serialize_card_summary_json(&summary).is_ok());
    }

    #[test]
    fn nisar_hdf5_subset_and_rslc_concat_adjacent_frames_without_v2_envelope() {
        let mut meta = Map::new();
        meta.insert("dataset".to_owned(), json!("nisar_hdf5_subset"));
        meta.insert("logical_dataset".to_owned(), json!("nisar_hdf5_subset"));
        meta.insert("band".to_owned(), json!("L-Band"));
        meta.insert("processing_level".to_owned(), json!("RSLC"));
        meta.insert("subset_execution_mode".to_owned(), json!("http_range"));
        meta.insert(
            "nisar_subset_transfer_mode".to_owned(),
            json!("remote_range"),
        );
        meta.insert("subset_frequencies".to_owned(), json!(["A"]));
        meta.insert(
            "subset_datasets".to_owned(),
            json!([
                "/science/LSAR/RSLC/swaths/frequencyA/HH",
                "/science/LSAR/RSLC/swaths/frequencyA/HV"
            ]),
        );
        meta.insert("nisar_rslc_concat_adjacent_frames".to_owned(), json!(true));
        let item1 = SnapshotItem {
            item_id: "nisar-ext-1".to_owned(),
            provider_id: "open_geodata.nisar_hdf5_subset".to_owned(),
            display_name: "NISAR_L1_PR_RSLC_001_042_A_001_2005_DHDH_A".to_owned(),
            acquisition_datetime: None,
            footprint_geojson: None,
            metadata: meta.clone(),
            payload: Map::new(),
            asset_access: None,
            execution_policy: None,
        };
        let item2 = SnapshotItem {
            item_id: "nisar-ext-2".to_owned(),
            provider_id: "open_geodata.nisar_hdf5_subset".to_owned(),
            display_name: "NISAR_L1_PR_RSLC_001_042_A_002_2005_DHDH_A".to_owned(),
            acquisition_datetime: None,
            footprint_geojson: None,
            metadata: meta,
            payload: Map::new(),
            asset_access: None,
            execution_policy: None,
        };
        let ids = vec!["nisar-ext-1".to_owned(), "nisar-ext-2".to_owned()];
        let summary = compute_task_card_summary(&TaskCardSummaryContext {
            task_id: "t-ext-sub",
            batch_id: "b-ext-sub",
            provider_id: "open_geodata.nisar_hdf5_subset",
            dataset_id: Some("nisar_hdf5_subset"),
            task_type: None,
            status: Some(&TaskLifecycleStatus::Queued),
            selected_item_ids: &ids,
            completed_item_ids: Some(&[]),
            skipped_item_ids: &[],
            selected_products: &[item1, item2],
            query: &Map::new(),
            operation: None,
            destinations_by_item: &HashMap::new(),
            dem_deliverables_by_item: &HashMap::new(),
            synthesis_events: &[],
        });
        assert!(summary.is_nisar_subset);
        let sub = summary.nisar_subset.as_ref().unwrap();
        assert_eq!(sub.frequencies.as_ref().unwrap().values, vec!["A"]);
        let pol_or_layers = sub
            .polarizations
            .as_ref()
            .map(|p| p.values.clone())
            .unwrap_or_default();
        assert_eq!(pol_or_layers, vec!["HH+HV"]);
        assert_eq!(
            summary.stitch_outcome.as_ref().unwrap().mode,
            TaskCardSummaryStitchMode::RslcConcat
        );
    }

    #[test]
    fn completed_stitch_task_with_canonical_output_and_no_events_normalizes_to_stitched() {
        let mut meta = Map::new();
        meta.insert("dataset".to_owned(), json!("NISAR"));
        meta.insert("mosaic_adjacent_frames".to_owned(), json!(true));
        let item1 = sample_item(
            "n1",
            "NISAR_L2_PR_GCOV_001_042_A_001_2005_DHDH_A",
            meta.clone(),
        );
        let item2 = sample_item("n2", "NISAR_L2_PR_GCOV_001_042_A_002_2005_DHDH_A", meta);
        let ids = vec!["n1".to_owned(), "n2".to_owned()];
        let mut dests = HashMap::new();
        dests.insert(
            "n1".to_owned(),
            "/tmp/NISAR_L2_PR_GCOV_001_042_A_F001-002_2005_DHDH_A_MOSAIC.h5".to_owned(),
        );
        let summary = compute_task_card_summary(&TaskCardSummaryContext {
            task_id: "t-canon-no-ev",
            batch_id: "b-canon",
            provider_id: "asf.nisar",
            dataset_id: Some("NISAR"),
            task_type: Some("nisar_complete"),
            status: Some(&TaskLifecycleStatus::Completed),
            selected_item_ids: &ids,
            completed_item_ids: Some(&[]),
            skipped_item_ids: &[],
            selected_products: &[item1, item2],
            query: &Map::new(),
            operation: None,
            destinations_by_item: &dests,
            dem_deliverables_by_item: &HashMap::new(),
            synthesis_events: &[],
        });
        let stitch = summary.stitch_outcome.as_ref().unwrap();
        assert!(stitch.has_canonical_output);
        assert_eq!(stitch.status, TaskCardSummaryStitchStatus::Stitched);
    }

    #[test]
    fn format_readable_scene_id_matches_scene_progress_rules() {
        let mut numeric_meta = Map::new();
        numeric_meta.insert(
            "provider_product_id".to_owned(),
            json!("S1A_IW_SLC__1SDV_20261001T000000"),
        );
        let numeric_item = sample_item("item-num", "149832_2_1", numeric_meta);
        assert_eq!(
            format_readable_scene_id(&numeric_item, None).as_deref(),
            Some("S1A_IW_SLC__1SDV_20261001T000000")
        );

        let mut bare_burst_meta = Map::new();
        bare_burst_meta.insert("dataset".to_owned(), json!("SLC-BURST"));
        let bare_item = sample_item("canonical-burst-item-id", "3.tiff", bare_burst_meta.clone());
        assert_eq!(
            format_readable_scene_id(&bare_item, Some("/tmp/scene-3.tiff")).as_deref(),
            Some("canonical-burst-item-id")
        );

        let full_burst_item = sample_item(
            "fallback-id",
            "S1_136231_IW2_20261001T000000_VV_ABCD-BURST.tiff",
            bare_burst_meta,
        );
        assert_eq!(
            format_readable_scene_id(&full_burst_item, None).as_deref(),
            Some("S1_136231_IW2_20261001T000000_VV_ABCD-BURST.tiff")
        );
    }

    #[test]
    fn optical_single_item_with_fourteen_bands_preserves_exact_total_unique_count() {
        let mut meta = Map::new();
        meta.insert("platform".to_owned(), json!("HLS.S30"));
        meta.insert(
            "selected_bands".to_owned(),
            json!([
                "B01", "B02", "B03", "B04", "B05", "B06", "B07", "B08", "B8A", "B09", "B10", "B11",
                "B12", "Fmask"
            ]),
        );
        let item = sample_item("hls-1", "HLS.S30.T50TMK.2026001T000000.v2.0", meta);
        let ids = vec!["hls-1".to_owned()];
        let summary = compute_task_card_summary(&TaskCardSummaryContext {
            task_id: "t-hls-14",
            batch_id: "b-bands-hls",
            provider_id: "lpdaac.hls",
            dataset_id: Some("HLS"),
            task_type: None,
            status: Some(&TaskLifecycleStatus::Queued),
            selected_item_ids: &ids,
            completed_item_ids: Some(&[]),
            skipped_item_ids: &[],
            selected_products: &[item],
            query: &Map::new(),
            operation: None,
            destinations_by_item: &HashMap::new(),
            dem_deliverables_by_item: &HashMap::new(),
            synthesis_events: &[],
        });
        let bands = summary.optical_bands.as_ref().unwrap();
        assert_eq!(bands.values.len(), 12);
        assert_eq!(bands.total_unique_count, 14);
    }

    #[test]
    fn sband_compact_pol_concat_and_gunw_pair_summarize_accurately() {
        // S-Band L1 RSLC compact-pol CRNA _CONCAT_SUBSET.h5 stitch badge parity.
        let mut rslc_meta = Map::new();
        rslc_meta.insert(
            "output_filename".to_owned(),
            json!("NISAR_S1_PR_RSLC_032_077_D_F074-075_3700_CRNA_A_20261005T131450_20261005T131559_P00500_M_F_I_001_CONCAT_SUBSET.h5"),
        );
        let rslc_item = sample_item(
            "ssar-concat-1",
            "NISAR_S1_PR_RSLC_032_077_D_074_3700_CRNA_A_20261005T131450_20261005T131527_P00500_M_F_I_001",
            rslc_meta,
        );
        let mut q = Map::new();
        q.insert("concat_adjacent_rslc_frames".to_owned(), json!(true));
        let ids = vec!["ssar-concat-1".to_owned()];
        let summary = compute_task_card_summary(&TaskCardSummaryContext {
            task_id: "t-ssar-concat",
            batch_id: "b-ssar-concat",
            provider_id: "isro.nrsc.bhoonidhi",
            dataset_id: Some("NISAR_SSAR_RSLC"),
            task_type: Some("nisar_rslc_subset"),
            status: Some(&TaskLifecycleStatus::Completed),
            selected_item_ids: &ids,
            selected_products: &[rslc_item],
            completed_item_ids: Some(&ids),
            skipped_item_ids: &[],
            query: &q,
            operation: None,
            destinations_by_item: &HashMap::new(),
            dem_deliverables_by_item: &HashMap::new(),
            synthesis_events: &[],
        });
        let stitch = summary.stitch_outcome.as_ref().expect("stitch outcome");
        assert_eq!(stitch.mode, TaskCardSummaryStitchMode::RslcConcat);
        assert!(stitch.has_canonical_output);
        assert_eq!(stitch.status, TaskCardSummaryStitchStatus::Stitched);
        assert_eq!(stitch.frame_span.as_deref(), Some("F074-075"));
        let nisar_bands = summary.nisar_bands.as_ref().expect("nisar bands summary");
        assert_eq!(nisar_bands.values, vec!["S-Band".to_owned()]);
        let nisar_pols = summary
            .nisar_polarizations
            .as_ref()
            .expect("nisar polarizations summary");
        assert!(nisar_pols.values.iter().any(|p| p.contains("RH")));

        // Live Bhoonidhi S2 GUNW CR pair filename decodes track 092 (not frame 070) and RH+RV.
        let parsed = parse_nisar_granule_filename(
            "NISAR_S2_PR_GUNW_037_092_D_070_038_2500_CR_20261205T141053_20261205T141130_20261217T141054_20261217T141131_P00500_M_F_I_001_MOSAIC_SUBSET.h5",
        );
        assert_eq!(parsed.track.as_deref(), Some("92"));
        assert_eq!(parsed.orbit, Some("descending"));
        assert_eq!(parsed.pol.as_deref(), Some("RH+RV"));
    }

    #[test]
    fn burst_logical_counts_handle_paired_partial_single_mixed_collision_and_legacy_json() {
        let make_burst_asset = |id: &str, name: &str, burst_id: &str, role: &str| {
            let mut meta = Map::new();
            meta.insert("dataset".to_owned(), json!("SLC-BURST"));
            meta.insert("product_family".to_owned(), json!("BURST"));
            meta.insert(
                "source_item_id".to_owned(),
                json!(format!("ASF::SLC-BURST::{burst_id}")),
            );
            meta.insert("asset_role".to_owned(), json!(role));
            meta.insert("asset_basename".to_owned(), json!(name));
            meta.insert("burst_asset_policy".to_owned(), json!("all"));
            sample_item(id, name, meta)
        };

        let b0 = "S1A_IW_SLC__1SDV_20261201T000000_IW1_VV_B001-BURST";
        let b1 = "S1A_IW_SLC__1SDV_20261201T000000_IW1_VV_B002-BURST";
        let b2 = "S1A_IW_SLC__1SDV_20261201T000000_IW1_VV_B003-BURST";
        let paired_items = vec![
            make_burst_asset("b0-t", "1.tiff", b0, "primary"),
            make_burst_asset("b0-x", "1.xml", b0, "metadata"),
            make_burst_asset("b1-t", "2.tiff", b1, "primary"),
            make_burst_asset("b1-x", "2.xml", b1, "metadata"),
            make_burst_asset("b2-t", "3.tiff", b2, "primary"),
            make_burst_asset("b2-x", "3.xml", b2, "metadata"),
        ];
        let all_ids: Vec<String> = paired_items.iter().map(|i| i.item_id.clone()).collect();
        let eval = |items: &[SnapshotItem], ids: &[String], completed: Option<&[String]>| {
            compute_task_card_summary(&TaskCardSummaryContext {
                task_id: "t-burst-logical",
                batch_id: "b-burst",
                provider_id: "asf.catalog",
                dataset_id: Some("SLC-BURST"),
                task_type: Some("sentinel1_slc_burst"),
                status: Some(&TaskLifecycleStatus::Running),
                selected_item_ids: ids,
                completed_item_ids: completed,
                skipped_item_ids: &[],
                selected_products: items,
                query: &Map::new(),
                operation: None,
                destinations_by_item: &HashMap::new(),
                dem_deliverables_by_item: &HashMap::new(),
                synthesis_events: &[],
            })
        };

        // 0 of 6 completed -> 0/3 logical bursts
        let s0 = eval(&paired_items, &all_ids, Some(&[]));
        assert_eq!(s0.burst_logical_count, Some(3));
        assert_eq!(s0.burst_completed_count, Some(0));

        // 2 tiffs from different bursts (2/6 raw files) -> STILL 0/3 logical bursts!
        let two_tiffs = vec!["b0-t".to_owned(), "b1-t".to_owned()];
        let s_split = eval(&paired_items, &all_ids, Some(&two_tiffs));
        assert_eq!(s_split.burst_logical_count, Some(3));
        assert_eq!(s_split.burst_completed_count, Some(0));

        // 1 complete pair + 1 half pair (3/6 raw files) -> 1/3 logical bursts
        let one_full_one_half = vec!["b0-t".to_owned(), "b0-x".to_owned(), "b1-t".to_owned()];
        let s_part = eval(&paired_items, &all_ids, Some(&one_full_one_half));
        assert_eq!(s_part.burst_logical_count, Some(3));
        assert_eq!(s_part.burst_completed_count, Some(1));

        // All 6 completed -> 3/3 logical bursts
        let s_done = eval(&paired_items, &all_ids, Some(&all_ids));
        assert_eq!(s_done.burst_logical_count, Some(3));
        assert_eq!(s_done.burst_completed_count, Some(3));

        // Unknown per-item completion (legacy V2 partial history) -> logical known, completed None
        let s_unknown = eval(&paired_items, &all_ids, None);
        assert_eq!(s_unknown.burst_logical_count, Some(3));
        assert_eq!(s_unknown.burst_completed_count, None);

        // Single-asset policy (3 tiffs only) -> 3 logical bursts, NOT floor(3/2)=1
        let single_items = vec![
            make_burst_asset("s0-t", "1.tiff", b0, "primary"),
            make_burst_asset("s1-t", "2.tiff", b1, "primary"),
            make_burst_asset("s2-t", "3.tiff", b2, "primary"),
        ];
        let single_ids: Vec<String> = single_items.iter().map(|i| i.item_id.clone()).collect();
        let single_done = vec!["s0-t".to_owned(), "s2-t".to_owned()];
        let s_single = eval(&single_items, &single_ids, Some(&single_done));
        assert_eq!(s_single.burst_logical_count, Some(3));
        assert_eq!(s_single.burst_completed_count, Some(2));

        // Mixed (2 paired + 1 single = 5 raw items) -> 3 logical bursts
        let mixed_items = paired_items[..5].to_vec();
        let mixed_ids: Vec<String> = mixed_items.iter().map(|i| i.item_id.clone()).collect();
        let s_mixed = eval(&mixed_items, &mixed_ids, Some(&mixed_ids));
        assert_eq!(s_mixed.burst_logical_count, Some(3));
        assert_eq!(s_mixed.burst_completed_count, Some(3));

        // Duplicate tiff collision with identical burst_id -> 2 logical buckets
        let collision_items = vec![
            make_burst_asset("c0-t", "1.tiff", b0, "primary"),
            make_burst_asset("c1-t", "1.tiff", b0, "primary"),
        ];
        let collision_ids: Vec<String> =
            collision_items.iter().map(|i| i.item_id.clone()).collect();
        let s_coll = eval(&collision_items, &collision_ids, Some(&["c0-t".to_owned()]));
        assert_eq!(s_coll.burst_logical_count, Some(2));
        assert_eq!(s_coll.burst_completed_count, Some(1));

        // Backward-compat parse of pre-fix TaskCardSummaryV1 JSON omitting burst_* fields
        let legacy_parsed = parse_card_summary_json(r#"{"schema_version":1,"is_burst_task":true}"#)
            .expect("legacy burst summary JSON must parse");
        assert!(legacy_parsed.is_burst_task);
        assert_eq!(legacy_parsed.burst_logical_count, None);
        assert_eq!(legacy_parsed.burst_completed_count, None);
    }
}
