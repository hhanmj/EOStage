//! On-demand ASF Sentinel-1 Burst adjacent-neighbor lookup for TOPS ESD
//! fine coregistration.
//!
//! Queries the official ASF Search API (`dataset=SENTINEL-1`,
//! `processingLevel=BURST`, `relativeBurstID`, `relativeOrbit`, `maxResults`,
//! `output=geojson`) beyond the current AOI search results, validates returned
//! `.tiff` + `.xml` assets against the authoritative ASF burst host, carries
//! validated parent SLC granule IDs for companion POEORB orbit resolution, and
//! enforces **stack-wide uniform direction selection** (`+1` or `-1` across an
//! entire `(track, pass_direction, subswath, polarization)` stack) with
//! timestamp-proximity matching across UTC midnight boundaries.

use std::collections::{BTreeMap, BTreeSet};

use insar_core::ProviderNetworkPolicy;
use insar_provider::asf::client::AsfHttpClient;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tauri::Manager;

use crate::application::ApplicationServiceState;
use crate::error::ShellError;

const ASF_BURST_ASSET_HOST: &str = "sentinel1-burst.asf.alaska.edu";
const MAX_ANCHORS_PER_LOOKUP: usize = 2_000;
const RELATIVE_BURST_ID_CHUNK_SIZE: usize = 80;
const ASF_ESD_MAX_RESULTS: usize = 2_000;
/// Adjacent bursts within a Sentinel-1 swath pass are ~2.75 s apart; a ±120 s
/// window cleanly covers swath/slice boundaries and UTC midnight rollovers
/// (`23:59:58Z -> 00:00:01Z`) without ever matching a 6- or 12-day repeat pass.
const MAX_ADJACENT_BURST_TIME_DELTA_SECS: i64 = 120;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct S1BurstEsdAnchorInput {
    pub source_item_id: String,
    pub product_id: String,
    pub track_number: u32,
    pub pass_direction: String,
    pub subswath: String,
    pub polarization: String,
    pub relative_burst_id: u32,
    pub acquisition_date: String,
    #[serde(default)]
    pub acquisition_datetime: Option<String>,
    #[serde(default)]
    pub platform: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct S1BurstEsdNeighborLookupRequest {
    pub anchors: Vec<S1BurstEsdAnchorInput>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct S1BurstEsdStackSummary {
    pub track_number: u32,
    pub pass_direction: String,
    pub subswath: String,
    pub polarization: String,
    /// Chosen stack-wide uniform direction: `"+1"`, `"-1"`, or `"none"`.
    pub chosen_direction: String,
    pub chosen_neighbor_burst_ids: Vec<u32>,
    pub total_dates: usize,
    pub covered_dates: usize,
    pub missing_boundary_dates: Vec<String>,
    pub estimated_added_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct S1BurstEsdNeighborItem {
    pub product_id: String,
    pub anchor_source_item_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_scene_id: Option<String>,
    pub direction: String,
    pub platform: Option<String>,
    pub acquisition_datetime: Option<String>,
    pub acquisition_date: String,
    pub relative_orbit: u32,
    pub pass_direction: String,
    pub subswath: String,
    pub polarization: String,
    pub relative_burst_id: u32,
    pub absolute_burst_id: Option<u64>,
    pub full_burst_id: Option<String>,
    pub burst_index: Option<u64>,
    pub tiff_url: String,
    pub tiff_file_name: String,
    pub tiff_size_bytes: u64,
    pub xml_url: String,
    pub xml_file_name: String,
    pub xml_size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footprint_geojson: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bbox: Option<[f64; 4]>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct S1BurstEsdNeighborLookupResponse {
    pub stacks: Vec<S1BurstEsdStackSummary>,
    pub neighbors: Vec<S1BurstEsdNeighborItem>,
    pub total_single_burst_dates: usize,
    pub covered_dates: usize,
    pub missing_boundary_dates: usize,
    pub estimated_added_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct StackKey {
    pub track_number: u32,
    pub pass_direction: String,
    pub subswath: String,
    pub polarization: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ParsedAsfBurstFeature {
    pub product_id: String,
    pub parent_scene_id: Option<String>,
    pub platform: Option<String>,
    pub acquisition_datetime: Option<String>,
    pub acquisition_date: String,
    pub relative_orbit: u32,
    pub pass_direction: String,
    pub subswath: String,
    pub polarization: String,
    pub relative_burst_id: u32,
    pub absolute_burst_id: Option<u64>,
    pub full_burst_id: Option<String>,
    pub burst_index: Option<u64>,
    pub tiff_url: String,
    pub tiff_file_name: String,
    pub tiff_size_bytes: u64,
    pub xml_url: String,
    pub xml_file_name: String,
    pub xml_size_bytes: Option<u64>,
    pub footprint_geojson: Option<Map<String, Value>>,
    pub bbox: Option<[f64; 4]>,
}

pub(crate) fn normalize_pass_direction(raw: &str) -> String {
    let trimmed = raw.trim();
    let upper = trimmed.to_ascii_uppercase();
    if upper.starts_with("ASC") || trimmed.contains('升') {
        "ASCENDING".to_owned()
    } else if upper.starts_with("DESC") || trimmed.contains('降') {
        "DESCENDING".to_owned()
    } else {
        "UNKNOWN".to_owned()
    }
}

/// Converts a proleptic Gregorian civil date to days since 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe as i64 - 719_468)
}

/// Converts days since 1970-01-01 back to `(year, month, day)`.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

/// Shifts a `YYYY-MM-DD` date string by `delta_days` (e.g. `-1` or `+1`).
pub(crate) fn shift_iso_date_days(iso_date: &str, delta_days: i64) -> Option<String> {
    let trimmed = iso_date.trim();
    if trimmed.len() < 10 {
        return None;
    }
    let b = trimmed.as_bytes();
    if b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let year = trimmed[0..4].parse::<i64>().ok()?;
    let month = trimmed[5..7].parse::<u32>().ok()?;
    let day = trimmed[8..10].parse::<u32>().ok()?;
    let days = days_from_civil(year, month, day)?;
    let (ny, nm, nd) = civil_from_days(days + delta_days);
    Some(format!("{ny:04}-{nm:02}-{nd:02}"))
}

/// Parses an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SS...`) or compact
/// Sentinel-1 timestamp (`YYYYMMDDTHHMMSS`) into Unix epoch seconds.
pub(crate) fn parse_utc_epoch_seconds(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.len() >= 19
        && trimmed.as_bytes()[4] == b'-'
        && trimmed.as_bytes()[7] == b'-'
        && matches!(trimmed.as_bytes()[10], b'T' | b't' | b' ')
        && trimmed.as_bytes()[13] == b':'
        && trimmed.as_bytes()[16] == b':'
    {
        let year = trimmed[0..4].parse::<i64>().ok()?;
        let month = trimmed[5..7].parse::<u32>().ok()?;
        let day = trimmed[8..10].parse::<u32>().ok()?;
        let hour = trimmed[11..13].parse::<i64>().ok()?;
        let minute = trimmed[14..16].parse::<i64>().ok()?;
        let second = trimmed[17..19].parse::<i64>().ok()?;
        if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=60).contains(&second) {
            return None;
        }
        let days = days_from_civil(year, month, day)?;
        return Some(days * 86_400 + hour * 3_600 + minute * 60 + second);
    }
    if trimmed.len() >= 15 && trimmed.as_bytes()[8] == b'T' {
        let year = trimmed[0..4].parse::<i64>().ok()?;
        let month = trimmed[4..6].parse::<u32>().ok()?;
        let day = trimmed[6..8].parse::<u32>().ok()?;
        let hour = trimmed[9..11].parse::<i64>().ok()?;
        let minute = trimmed[11..13].parse::<i64>().ok()?;
        let second = trimmed[13..15].parse::<i64>().ok()?;
        if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=60).contains(&second) {
            return None;
        }
        let days = days_from_civil(year, month, day)?;
        return Some(days * 86_400 + hour * 3_600 + minute * 60 + second);
    }
    None
}

fn extract_epoch_seconds_from_burst_product_id(product_id: &str) -> Option<i64> {
    for part in product_id.split('_') {
        if part.len() == 15
            && part.as_bytes()[8] == b'T'
            && part[0..8].bytes().all(|b| b.is_ascii_digit())
            && part[9..15].bytes().all(|b| b.is_ascii_digit())
        {
            if let Some(ts) = parse_utc_epoch_seconds(part) {
                return Some(ts);
            }
        }
    }
    None
}

fn anchor_epoch_seconds(anchor: &S1BurstEsdAnchorInput) -> Option<i64> {
    anchor
        .acquisition_datetime
        .as_deref()
        .and_then(parse_utc_epoch_seconds)
        .or_else(|| extract_epoch_seconds_from_burst_product_id(&anchor.product_id))
}

fn candidate_epoch_seconds(candidate: &ParsedAsfBurstFeature) -> Option<i64> {
    candidate
        .acquisition_datetime
        .as_deref()
        .and_then(parse_utc_epoch_seconds)
        .or_else(|| extract_epoch_seconds_from_burst_product_id(&candidate.product_id))
}

/// Builds one or more ASF Search API parameter maps for a single stack's
/// `relative_burst_id ± 1` lookup across the stack's date span (±1 day buffer
/// to cover UTC midnight crossings).
///
/// Uses ASF native `relativeBurstID` + `relativeOrbit` + `dataset=SENTINEL-1`
/// + `maxResults` rather than synthesizing `fullBurstID` from `relativeOrbit`,
///   because near Sentinel-1 orbit-cycle boundaries `fullBurstID`'s leading track
///   prefix can differ from `pathNumber`/`relativeOrbit` (e.g. `PATH_NUMBER=139`
///   with `BURST_ID_FULL=141_301495_IW3`).
pub(crate) fn build_asf_esd_query_params(
    stack: &StackKey,
    anchors: &[&S1BurstEsdAnchorInput],
) -> Vec<BTreeMap<String, String>> {
    if stack.track_number == 0 || anchors.is_empty() {
        return Vec::new();
    }
    let mut candidate_rel_ids = BTreeSet::new();
    let mut min_date: Option<&str> = None;
    let mut max_date: Option<&str> = None;
    for anchor in anchors {
        if anchor.relative_burst_id == 0 {
            continue;
        }
        let date = anchor.acquisition_date.trim();
        if date.len() >= 10 {
            let d = &date[..10];
            min_date = Some(match min_date {
                Some(cur) if cur <= d => cur,
                _ => d,
            });
            max_date = Some(match max_date {
                Some(cur) if cur >= d => cur,
                _ => d,
            });
        }
        if let Some(plus) = anchor.relative_burst_id.checked_add(1) {
            candidate_rel_ids.insert(plus);
        }
        if anchor.relative_burst_id > 1 {
            candidate_rel_ids.insert(anchor.relative_burst_id - 1);
        }
    }
    let (Some(start_date), Some(end_date)) = (min_date, max_date) else {
        return Vec::new();
    };
    if candidate_rel_ids.is_empty() {
        return Vec::new();
    }
    let buffered_start =
        shift_iso_date_days(start_date, -1).unwrap_or_else(|| start_date.to_owned());
    let buffered_end = shift_iso_date_days(end_date, 1).unwrap_or_else(|| end_date.to_owned());
    let beam_mode = if stack.subswath.to_ascii_uppercase().starts_with("EW") {
        "EW"
    } else {
        "IW"
    };
    let all_ids: Vec<String> = candidate_rel_ids
        .into_iter()
        .map(|id| id.to_string())
        .collect();
    let mut queries = Vec::new();
    for chunk in all_ids.chunks(RELATIVE_BURST_ID_CHUNK_SIZE) {
        let mut params = BTreeMap::new();
        params.insert("dataset".to_owned(), "SENTINEL-1".to_owned());
        params.insert("processingLevel".to_owned(), "BURST".to_owned());
        params.insert("beamMode".to_owned(), beam_mode.to_owned());
        params.insert("relativeOrbit".to_owned(), stack.track_number.to_string());
        params.insert(
            "polarization".to_owned(),
            stack.polarization.to_ascii_uppercase(),
        );
        params.insert("relativeBurstID".to_owned(), chunk.join(","));
        params.insert("maxResults".to_owned(), ASF_ESD_MAX_RESULTS.to_string());
        params.insert("start".to_owned(), format!("{buffered_start}T00:00:00Z"));
        params.insert("end".to_owned(), format!("{buffered_end}T23:59:59Z"));
        if stack.pass_direction == "ASCENDING" || stack.pass_direction == "DESCENDING" {
            params.insert("flightDirection".to_owned(), stack.pass_direction.clone());
        }
        params.insert("output".to_owned(), "geojson".to_owned());
        queries.push(params);
    }
    queries
}

fn validate_asf_burst_asset_url(raw: &str, expected_ext: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some(ASF_BURST_ASSET_HOST)
        || parsed.port_or_known_default() != Some(443)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || parsed.path().contains('%')
    {
        return None;
    }
    let file_name = parsed.path_segments()?.next_back()?.trim();
    if file_name.is_empty()
        || file_name.len() > 255
        || !file_name.ends_with(expected_ext)
        || file_name.contains(['/', '\\', '%'])
        || file_name
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    Some((trimmed.to_owned(), file_name.to_owned()))
}

fn parse_validated_parent_slc_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let stem = trimmed.strip_suffix("-SLC").unwrap_or(trimmed);
    insar_core::parse_sentinel1_identifier(stem)
        .ok()
        .filter(|scene| scene.product_type == "SLC")
        .map(|scene| scene.scene_id)
}

fn extract_parent_slc_scene_id(
    props: &Map<String, Value>,
    burst_obj: Option<&Map<String, Value>>,
    tiff_url: &str,
) -> Option<String> {
    let from_props = burst_obj
        .and_then(|b| b.get("parentID").or_else(|| b.get("parentId")))
        .or_else(|| props.get("parentID").or_else(|| props.get("parentId")))
        .and_then(Value::as_str)
        .and_then(parse_validated_parent_slc_id)
        .or_else(|| {
            props
                .get("inputGranules")
                .or_else(|| props.get("InputGranules"))
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .find_map(parse_validated_parent_slc_id)
                })
        });
    let from_url = Url::parse(tiff_url).ok().and_then(|parsed| {
        parsed
            .path_segments()
            .and_then(|mut segments| segments.next())
            .and_then(parse_validated_parent_slc_id)
    });
    match (from_props, from_url) {
        (Some(a), Some(b)) if a == b => Some(a),
        (Some(_), Some(_)) => None,
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn parse_burst_id_parts(
    product_id: &str,
) -> (Option<u32>, Option<u32>, Option<String>, Option<String>) {
    // Canonical ASF burst product_id:
    // S1A_084_179124_IW1_20260928T101234_VV_12AB-BURST
    // or S1A_179124_IW1_20260928T101234_VV_12AB-BURST
    let parts: Vec<&str> = product_id.split('_').collect();
    if parts.len() >= 6
        && parts[2].bytes().all(|b| b.is_ascii_digit())
        && parts[3].starts_with("IW")
    {
        let track = parts[1].parse::<u32>().ok();
        let rel = parts[2].parse::<u32>().ok();
        let sw = Some(parts[3].to_ascii_uppercase());
        let pol = Some(parts[5].to_ascii_uppercase());
        return (track, rel, sw, pol);
    }
    if parts.len() >= 5 && parts[1].bytes().all(|b| b.is_ascii_digit()) {
        let rel = parts[1].parse::<u32>().ok();
        let sw = Some(parts[2].to_ascii_uppercase());
        let pol = Some(parts[4].to_ascii_uppercase());
        return (None, rel, sw, pol);
    }
    (None, None, None, None)
}

fn parse_u32_field(val: &Value) -> Option<u32> {
    val.as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .or_else(|| val.as_str().and_then(|s| s.trim().parse::<u32>().ok()))
}

fn parse_u64_field(val: &Value) -> Option<u64> {
    val.as_u64()
        .or_else(|| val.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
}

/// Parses and strictly validates ASF Search API GeoJSON features for Sentinel-1
/// Burst products. Invalid or non-allowlisted features are silently dropped.
pub(crate) fn parse_asf_esd_geojson_features(geojson: &Value) -> Vec<ParsedAsfBurstFeature> {
    let Some(features) = geojson.get("features").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut parsed = Vec::new();
    for feature in features {
        let Some(props) = feature.get("properties").and_then(Value::as_object) else {
            continue;
        };
        let product_id = props
            .get("fileID")
            .or_else(|| props.get("sceneName"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if product_id.is_empty()
            || product_id.len() > 128
            || !product_id.ends_with("-BURST")
            || !product_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            continue;
        }
        let Some(raw_tiff_url) = props.get("url").and_then(Value::as_str) else {
            continue;
        };
        let Some((tiff_url, tiff_file_name)) = validate_asf_burst_asset_url(raw_tiff_url, ".tiff")
        else {
            continue;
        };
        let tiff_size_bytes = props
            .get("bytes")
            .or_else(|| props.get("fileSize"))
            .and_then(parse_u64_field)
            .unwrap_or(0);
        if tiff_size_bytes == 0 {
            continue;
        }

        let xml_from_additional = props
            .get("additionalUrls")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .find_map(|u| validate_asf_burst_asset_url(u, ".xml"))
            });
        let Some((xml_url, xml_file_name)) = xml_from_additional.or_else(|| {
            let derived = tiff_url
                .strip_suffix(".tiff")
                .map(|stem| format!("{stem}.xml"))?;
            validate_asf_burst_asset_url(&derived, ".xml")
        }) else {
            continue;
        };

        let burst_obj = props.get("burst").and_then(Value::as_object);
        let (id_track, id_rel, id_sw, id_pol) = parse_burst_id_parts(product_id);
        let parent_scene_id = extract_parent_slc_scene_id(props, burst_obj, &tiff_url);

        let relative_orbit = props
            .get("pathNumber")
            .or_else(|| props.get("relativeOrbit"))
            .and_then(parse_u32_field)
            .or(id_track)
            .unwrap_or(0);
        if relative_orbit == 0 {
            continue;
        }

        let full_burst_id = burst_obj
            .and_then(|b| b.get("fullBurstID"))
            .or_else(|| props.get("fullBurstID"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty());

        let relative_burst_id = burst_obj
            .and_then(|b| b.get("relativeBurstID"))
            .or_else(|| props.get("relativeBurstID"))
            .and_then(parse_u32_field)
            .or_else(|| {
                full_burst_id
                    .as_deref()
                    .and_then(|full| full.split('_').nth(1).and_then(|s| s.parse::<u32>().ok()))
            })
            .or(id_rel)
            .unwrap_or(0);
        if relative_burst_id == 0 {
            continue;
        }

        let subswath = burst_obj
            .and_then(|b| b.get("subswath"))
            .or_else(|| props.get("subswath"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                full_burst_id
                    .as_deref()
                    .and_then(|full| full.split('_').nth(2).map(str::to_ascii_uppercase))
            })
            .or(id_sw)
            .unwrap_or_default();
        if subswath.is_empty() {
            continue;
        }

        let polarization = props
            .get("polarization")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .or(id_pol)
            .unwrap_or_default();
        if polarization.is_empty() {
            continue;
        }

        let pass_direction = props
            .get("flightDirection")
            .or_else(|| props.get("orbitDirection"))
            .and_then(Value::as_str)
            .map(normalize_pass_direction)
            .unwrap_or_else(|| "UNKNOWN".to_owned());

        let acquisition_datetime = props
            .get("startTime")
            .or_else(|| props.get("stopTime"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| s.len() >= 10)
            .map(str::to_owned);
        let Some(acquisition_date) = acquisition_datetime
            .as_deref()
            .map(|dt| dt[..10].to_owned())
        else {
            continue;
        };

        let platform = props
            .get("platform")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let absolute_burst_id = burst_obj
            .and_then(|b| b.get("absoluteBurstID"))
            .or_else(|| props.get("absoluteBurstID"))
            .and_then(parse_u64_field);

        let burst_index = burst_obj
            .and_then(|b| b.get("burstIndex"))
            .or_else(|| props.get("burstIndex"))
            .and_then(parse_u64_field);

        let footprint_geojson = feature.get("geometry").and_then(Value::as_object).cloned();
        let bbox = parse_bbox_array(feature.get("bbox"))
            .or_else(|| footprint_geojson.as_ref().and_then(extract_geojson_bbox));

        parsed.push(ParsedAsfBurstFeature {
            product_id: product_id.to_owned(),
            parent_scene_id,
            platform,
            acquisition_datetime,
            acquisition_date,
            relative_orbit,
            pass_direction,
            subswath,
            polarization,
            relative_burst_id,
            absolute_burst_id,
            full_burst_id,
            burst_index,
            tiff_url,
            tiff_file_name,
            tiff_size_bytes,
            xml_url,
            xml_file_name,
            xml_size_bytes: None,
            footprint_geojson,
            bbox,
        });
    }
    parsed
}

fn parse_bbox_array(value: Option<&Value>) -> Option<[f64; 4]> {
    let arr = value?.as_array()?;
    if arr.len() < 4 {
        return None;
    }
    let w = arr[0].as_f64()?;
    let s = arr[1].as_f64()?;
    let e = arr[2].as_f64()?;
    let n = arr[3].as_f64()?;
    if w.is_finite() && s.is_finite() && e.is_finite() && n.is_finite() && w < e && s < n {
        Some([w, s, e, n])
    } else {
        None
    }
}

pub(crate) fn extract_geojson_bbox(geometry: &Map<String, Value>) -> Option<[f64; 4]> {
    fn visit_coords(value: &Value, bounds: &mut (f64, f64, f64, f64, usize)) {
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
    if let Some(geometries) = geometry.get("geometries").and_then(Value::as_array) {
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

fn find_matching_anchor<'a>(
    candidate: &ParsedAsfBurstFeature,
    candidate_ts: Option<i64>,
    stack_anchors: &'a [(String, &'a S1BurstEsdAnchorInput, Option<i64>)],
) -> Option<(&'a str, &'a S1BurstEsdAnchorInput)> {
    // Prefer exact timestamp proximity (<= 120s) so UTC midnight crossings
    // (`23:59:58Z -> 00:00:01Z`) pair cleanly on the same orbital pass.
    if let Some(cand_ts) = candidate_ts {
        let mut best: Option<(i64, &str, &S1BurstEsdAnchorInput)> = None;
        for (anchor_date, anchor, anchor_ts) in stack_anchors {
            if let Some(a_ts) = anchor_ts {
                let delta = (cand_ts - *a_ts).abs();
                if delta <= MAX_ADJACENT_BURST_TIME_DELTA_SECS
                    && best.is_none_or(|(best_delta, _, _)| delta < best_delta)
                {
                    best = Some((delta, anchor_date.as_str(), *anchor));
                }
            }
        }
        if let Some((_, anchor_date, anchor)) = best {
            return Some((anchor_date, anchor));
        }
    }
    // Fallback when either side lacks time-of-day precision: match by date string.
    for (anchor_date, anchor, anchor_ts) in stack_anchors {
        if (candidate_ts.is_none() || anchor_ts.is_none())
            && anchor_date == &candidate.acquisition_date
        {
            return Some((anchor_date.as_str(), *anchor));
        }
    }
    None
}

/// Core stack-wide uniform direction selection algorithm.
///
/// For each `(track_number, pass_direction, subswath, polarization)` stack:
/// - Evaluates full-date coverage of `+1` vs `-1` candidates independently.
/// - Matches candidates to anchors by close acquisition timestamp (`|Δt| <= 120s`)
///   so passes crossing UTC midnight (`23:59:58Z -> 00:00:01Z`) pair accurately.
/// - Forces the **entire stack** to pick a single direction (`+1` if
///   `plus_covered >= minus_covered` and `plus_covered > 0`, else `-1` if
///   `minus_covered > 0`, else `"none"`).
/// - Dates at swath boundaries without a neighbor in the chosen direction are
///   reported in `missing_boundary_dates` rather than failing or mixing sides.
pub(crate) fn select_uniform_direction_neighbors(
    anchors: &[S1BurstEsdAnchorInput],
    candidates: &[ParsedAsfBurstFeature],
) -> S1BurstEsdNeighborLookupResponse {
    let mut anchors_by_stack: BTreeMap<StackKey, BTreeMap<String, &S1BurstEsdAnchorInput>> =
        BTreeMap::new();
    for anchor in anchors {
        if anchor.track_number == 0 || anchor.relative_burst_id == 0 {
            continue;
        }
        let date = anchor.acquisition_date.trim();
        if date.len() < 10 {
            continue;
        }
        let key = StackKey {
            track_number: anchor.track_number,
            pass_direction: normalize_pass_direction(&anchor.pass_direction),
            subswath: anchor.subswath.trim().to_ascii_uppercase(),
            polarization: anchor.polarization.trim().to_ascii_uppercase(),
        };
        anchors_by_stack
            .entry(key)
            .or_default()
            .entry(date[..10].to_owned())
            .or_insert(anchor);
    }

    let mut stacks = Vec::new();
    let mut neighbors = Vec::new();
    let mut seen_neighbor_product_ids = BTreeSet::new();
    let mut total_single_burst_dates = 0usize;
    let mut total_covered_dates = 0usize;
    let mut total_missing_boundary_dates = 0usize;
    let mut total_estimated_added_bytes = 0u64;

    for (stack, dates_map) in anchors_by_stack {
        let total_dates = dates_map.len();
        total_single_burst_dates = total_single_burst_dates.saturating_add(total_dates);

        let stack_anchors: Vec<(String, &S1BurstEsdAnchorInput, Option<i64>)> = dates_map
            .iter()
            .map(|(date, anchor)| (date.clone(), *anchor, anchor_epoch_seconds(anchor)))
            .collect();

        let mut plus_by_date: BTreeMap<String, (&S1BurstEsdAnchorInput, &ParsedAsfBurstFeature)> =
            BTreeMap::new();
        let mut minus_by_date: BTreeMap<String, (&S1BurstEsdAnchorInput, &ParsedAsfBurstFeature)> =
            BTreeMap::new();

        for candidate in candidates {
            if candidate.relative_orbit != stack.track_number
                || candidate.subswath != stack.subswath
                || candidate.polarization != stack.polarization
            {
                continue;
            }
            if stack.pass_direction != "UNKNOWN"
                && candidate.pass_direction != "UNKNOWN"
                && candidate.pass_direction != stack.pass_direction
            {
                continue;
            }
            let cand_ts = candidate_epoch_seconds(candidate);
            let Some((anchor_date, anchor)) =
                find_matching_anchor(candidate, cand_ts, &stack_anchors)
            else {
                continue;
            };
            if candidate.product_id == anchor.product_id {
                continue;
            }
            if candidate.relative_burst_id == anchor.relative_burst_id.saturating_add(1) {
                plus_by_date
                    .entry(anchor_date.to_owned())
                    .or_insert((anchor, candidate));
            } else if anchor.relative_burst_id > 1
                && candidate.relative_burst_id == anchor.relative_burst_id - 1
            {
                minus_by_date
                    .entry(anchor_date.to_owned())
                    .or_insert((anchor, candidate));
            }
        }

        let plus_count = plus_by_date.len();
        let minus_count = minus_by_date.len();
        let (chosen_direction, chosen_map) = if plus_count == 0 && minus_count == 0 {
            ("none", BTreeMap::new())
        } else if plus_count >= minus_count {
            ("+1", plus_by_date)
        } else {
            ("-1", minus_by_date)
        };

        let mut missing_boundary_dates = Vec::new();
        let mut chosen_burst_ids = BTreeSet::new();
        let mut stack_added_bytes = 0u64;

        for date in dates_map.keys() {
            if let Some((anchor, feat)) = chosen_map.get(date) {
                chosen_burst_ids.insert(feat.relative_burst_id);
                if seen_neighbor_product_ids.insert(feat.product_id.clone()) {
                    stack_added_bytes = stack_added_bytes.saturating_add(feat.tiff_size_bytes);
                    neighbors.push(S1BurstEsdNeighborItem {
                        product_id: feat.product_id.clone(),
                        anchor_source_item_id: anchor.source_item_id.clone(),
                        parent_scene_id: feat.parent_scene_id.clone(),
                        direction: chosen_direction.to_owned(),
                        platform: feat.platform.clone(),
                        acquisition_datetime: feat.acquisition_datetime.clone(),
                        acquisition_date: feat.acquisition_date.clone(),
                        relative_orbit: feat.relative_orbit,
                        pass_direction: feat.pass_direction.clone(),
                        subswath: feat.subswath.clone(),
                        polarization: feat.polarization.clone(),
                        relative_burst_id: feat.relative_burst_id,
                        absolute_burst_id: feat.absolute_burst_id,
                        full_burst_id: feat.full_burst_id.clone(),
                        burst_index: feat.burst_index,
                        tiff_url: feat.tiff_url.clone(),
                        tiff_file_name: feat.tiff_file_name.clone(),
                        tiff_size_bytes: feat.tiff_size_bytes,
                        xml_url: feat.xml_url.clone(),
                        xml_file_name: feat.xml_file_name.clone(),
                        xml_size_bytes: feat.xml_size_bytes,
                        footprint_geojson: feat.footprint_geojson.clone(),
                        bbox: feat.bbox,
                    });
                }
            } else {
                missing_boundary_dates.push(date.clone());
            }
        }

        let covered_dates = total_dates.saturating_sub(missing_boundary_dates.len());
        total_covered_dates = total_covered_dates.saturating_add(covered_dates);
        total_missing_boundary_dates =
            total_missing_boundary_dates.saturating_add(missing_boundary_dates.len());
        total_estimated_added_bytes = total_estimated_added_bytes.saturating_add(stack_added_bytes);

        stacks.push(S1BurstEsdStackSummary {
            track_number: stack.track_number,
            pass_direction: stack.pass_direction,
            subswath: stack.subswath,
            polarization: stack.polarization,
            chosen_direction: chosen_direction.to_owned(),
            chosen_neighbor_burst_ids: chosen_burst_ids.into_iter().collect(),
            total_dates,
            covered_dates,
            missing_boundary_dates,
            estimated_added_bytes: stack_added_bytes,
        });
    }

    S1BurstEsdNeighborLookupResponse {
        stacks,
        neighbors,
        total_single_burst_dates,
        covered_dates: total_covered_dates,
        missing_boundary_dates: total_missing_boundary_dates,
        estimated_added_bytes: total_estimated_added_bytes,
    }
}

pub fn lookup_s1_burst_esd_neighbors_blocking(
    request: &S1BurstEsdNeighborLookupRequest,
    network_policy: ProviderNetworkPolicy,
) -> Result<S1BurstEsdNeighborLookupResponse, String> {
    if request.anchors.is_empty() {
        return Ok(S1BurstEsdNeighborLookupResponse {
            stacks: Vec::new(),
            neighbors: Vec::new(),
            total_single_burst_dates: 0,
            covered_dates: 0,
            missing_boundary_dates: 0,
            estimated_added_bytes: 0,
        });
    }
    if request.anchors.len() > MAX_ANCHORS_PER_LOOKUP {
        return Err(format!(
            "单次 ESD 相邻 Burst 检索上限为 {MAX_ANCHORS_PER_LOOKUP} 期"
        ));
    }

    let mut grouped_anchors: BTreeMap<StackKey, Vec<&S1BurstEsdAnchorInput>> = BTreeMap::new();
    for anchor in &request.anchors {
        if anchor.track_number == 0 || anchor.relative_burst_id == 0 {
            continue;
        }
        let key = StackKey {
            track_number: anchor.track_number,
            pass_direction: normalize_pass_direction(&anchor.pass_direction),
            subswath: anchor.subswath.trim().to_ascii_uppercase(),
            polarization: anchor.polarization.trim().to_ascii_uppercase(),
        };
        grouped_anchors.entry(key).or_default().push(anchor);
    }

    if grouped_anchors.is_empty() {
        return Ok(S1BurstEsdNeighborLookupResponse {
            stacks: Vec::new(),
            neighbors: Vec::new(),
            total_single_burst_dates: 0,
            covered_dates: 0,
            missing_boundary_dates: 0,
            estimated_added_bytes: 0,
        });
    }

    let client = AsfHttpClient::production_with_network_policy(network_policy)
        .map_err(|err| format!("ASF HTTP client init failed: {}", err.user_message))?;

    let mut all_candidates = Vec::new();
    for (stack, stack_anchors) in &grouped_anchors {
        let param_batches = build_asf_esd_query_params(stack, stack_anchors);
        for params in param_batches {
            let value = client
                .asf_geojson(&params, &|| false)
                .map_err(|err| format!("ASF ESD neighbor query failed: {}", err.user_message))?;
            all_candidates.extend(parse_asf_esd_geojson_features(&value));
        }
    }

    Ok(select_uniform_direction_neighbors(
        &request.anchors,
        &all_candidates,
    ))
}

#[tauri::command]
pub async fn lookup_s1_burst_esd_neighbors(
    window: tauri::WebviewWindow,
    request: S1BurstEsdNeighborLookupRequest,
) -> Result<S1BurstEsdNeighborLookupResponse, ShellError> {
    crate::commands::validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let proxy_policy = app
        .state::<ApplicationServiceState>()
        .channel_proxy_policy(insar_core::NetworkSourceChannel::Earthdata);
    let network_policy = ProviderNetworkPolicy::from(proxy_policy);
    tauri::async_runtime::spawn_blocking(move || {
        lookup_s1_burst_esd_neighbors_blocking(&request, network_policy).map_err(|err| {
            ShellError::application_service_with_context("S1_BURST_ESD_LOOKUP_FAILED", err)
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn make_anchor(
        track: u32,
        pass: &str,
        sw: &str,
        pol: &str,
        rel_id: u32,
        date: &str,
    ) -> S1BurstEsdAnchorInput {
        let dt_compact = date.replace('-', "");
        let product_id =
            format!("S1A_{track:03}_{rel_id:06}_{sw}_{dt_compact}T101234_{pol}_12AB-BURST");
        S1BurstEsdAnchorInput {
            source_item_id: format!("ASF::SLC-BURST::{product_id}"),
            product_id,
            track_number: track,
            pass_direction: pass.to_owned(),
            subswath: sw.to_owned(),
            polarization: pol.to_owned(),
            relative_burst_id: rel_id,
            acquisition_date: date.to_owned(),
            acquisition_datetime: Some(format!("{date}T10:12:34Z")),
            platform: Some("Sentinel-1A".to_owned()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn make_feature_json_with_time(
        track: u32,
        full_prefix_track: u32,
        pass: &str,
        sw: &str,
        pol: &str,
        rel_id: u32,
        start_time: &str,
        bytes: u64,
        host: &str,
    ) -> Value {
        let date = &start_time[..10];
        let hhmmss = start_time[11..19].replace(':', "");
        let dt_compact = format!("{}T{hhmmss}", date.replace('-', ""));
        let product_id = format!("S1A_{rel_id:06}_{sw}_{dt_compact}_{pol}_99CD-BURST");
        let full_id = format!("{full_prefix_track:03}_{rel_id:06}_{sw}");
        let parent_slc = format!("S1A_IW_SLC__1SDV_{dt_compact}_{dt_compact}_002661_002F66_99CD");
        json!({
            "type": "Feature",
            "geometry": {
                "type": "Polygon",
                "coordinates": [[[100.0, 30.0], [101.0, 30.0], [101.0, 31.0], [100.0, 31.0], [100.0, 30.0]]]
            },
            "properties": {
                "fileID": product_id,
                "sceneName": product_id,
                "url": format!("https://{host}/{parent_slc}/{sw}/{pol}/2.tiff"),
                "additionalUrls": [
                    format!("https://{host}/{parent_slc}/{sw}/{pol}/2.xml")
                ],
                "bytes": bytes,
                "pathNumber": track,
                "flightDirection": pass,
                "polarization": pol,
                "beamModeType": "IW",
                "platform": "Sentinel-1A",
                "startTime": start_time,
                "burst": {
                    "fullBurstID": full_id,
                    "relativeBurstID": rel_id,
                    "absoluteBurstID": u64::from(rel_id) + 1_000_000,
                    "subswath": sw,
                    "burstIndex": 2,
                    "parentID": format!("{parent_slc}-SLC")
                }
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn make_feature_json(
        track: u32,
        pass: &str,
        sw: &str,
        pol: &str,
        rel_id: u32,
        date: &str,
        bytes: u64,
        host: &str,
    ) -> Value {
        make_feature_json_with_time(
            track,
            track,
            pass,
            sw,
            pol,
            rel_id,
            &format!("{date}T10:12:37Z"),
            bytes,
            host,
        )
    }

    #[test]
    fn builds_official_asf_burst_query_params_with_relative_burst_id_and_buffered_window() {
        let a1 = make_anchor(139, "DESCENDING", "IW3", "VV", 301495, "2026-09-16");
        let a2 = make_anchor(139, "DESCENDING", "IW3", "VV", 301495, "2026-09-28");
        let stack = StackKey {
            track_number: 139,
            pass_direction: "DESCENDING".to_owned(),
            subswath: "IW3".to_owned(),
            polarization: "VV".to_owned(),
        };
        let queries = build_asf_esd_query_params(&stack, &[&a1, &a2]);
        assert_eq!(queries.len(), 1);
        let q = &queries[0];
        assert_eq!(q.get("dataset").map(String::as_str), Some("SENTINEL-1"));
        assert_eq!(q.get("processingLevel").map(String::as_str), Some("BURST"));
        assert_eq!(q.get("beamMode").map(String::as_str), Some("IW"));
        assert_eq!(q.get("relativeOrbit").map(String::as_str), Some("139"));
        assert_eq!(q.get("polarization").map(String::as_str), Some("VV"));
        assert_eq!(
            q.get("flightDirection").map(String::as_str),
            Some("DESCENDING")
        );
        // Must use native relativeBurstID, never hard-prepending relativeOrbit into fullBurstID.
        assert_eq!(q.get("fullBurstID"), None);
        assert_eq!(
            q.get("relativeBurstID").map(String::as_str),
            Some("301494,301496")
        );
        assert_eq!(q.get("maxResults").map(String::as_str), Some("2000"));
        assert_eq!(
            q.get("start").map(String::as_str),
            Some("2026-09-15T00:00:00Z")
        );
        assert_eq!(
            q.get("end").map(String::as_str),
            Some("2026-09-29T23:59:59Z")
        );
        assert_eq!(q.get("output").map(String::as_str), Some("geojson"));
    }

    #[test]
    fn parses_valid_geojson_parent_slc_and_rejects_untrusted_host_or_zero_size() {
        let payload = json!({
            "type": "FeatureCollection",
            "features": [
                make_feature_json_with_time(
                    139,
                    141, // orbit-boundary mismatch: pathNumber=139, fullBurstID=141_301496_IW3
                    "DESCENDING",
                    "IW3",
                    "VV",
                    301496,
                    "2014-10-03T05:42:37Z",
                    42_000_000,
                    ASF_BURST_ASSET_HOST
                ),
                make_feature_json(84, "ASCENDING", "IW1", "VV", 21657, "2026-09-16", 42_000_000, "evil.example.com"),
                make_feature_json(84, "ASCENDING", "IW1", "VV", 21659, "2026-09-28", 0, ASF_BURST_ASSET_HOST),
            ]
        });
        let parsed = parse_asf_esd_geojson_features(&payload);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].relative_orbit, 139);
        assert_eq!(parsed[0].full_burst_id.as_deref(), Some("141_301496_IW3"));
        assert_eq!(parsed[0].relative_burst_id, 301496);
        assert_eq!(
            parsed[0].parent_scene_id.as_deref(),
            Some("S1A_IW_SLC__1SDV_20141003T054237_20141003T054237_002661_002F66_99CD")
        );
        assert_eq!(parsed[0].tiff_file_name, "2.tiff");
        assert_eq!(parsed[0].xml_file_name, "2.xml");
        assert_eq!(parsed[0].tiff_size_bytes, 42_000_000);
    }

    #[test]
    fn pairs_adjacent_bursts_across_utc_midnight_boundary() {
        let anchor = S1BurstEsdAnchorInput {
            source_item_id: "ASF::SLC-BURST::S1A_301495_IW3_20260916T235958_VV_12AB-BURST"
                .to_owned(),
            product_id: "S1A_301495_IW3_20260916T235958_VV_12AB-BURST".to_owned(),
            track_number: 139,
            pass_direction: "DESCENDING".to_owned(),
            subswath: "IW3".to_owned(),
            polarization: "VV".to_owned(),
            relative_burst_id: 301495,
            acquisition_date: "2026-09-16".to_owned(),
            acquisition_datetime: Some("2026-09-16T23:59:58Z".to_owned()),
            platform: Some("Sentinel-1A".to_owned()),
        };
        let payload = json!({
            "type": "FeatureCollection",
            "features": [
                make_feature_json_with_time(
                    139,
                    141,
                    "DESCENDING",
                    "IW3",
                    "VV",
                    301496,
                    "2026-09-17T00:00:01Z",
                    38_000_000,
                    ASF_BURST_ASSET_HOST
                ),
            ]
        });
        let parsed = parse_asf_esd_geojson_features(&payload);
        let resp = select_uniform_direction_neighbors(&[anchor], &parsed);
        assert_eq!(resp.stacks.len(), 1);
        assert_eq!(resp.stacks[0].chosen_direction, "+1");
        assert_eq!(resp.stacks[0].covered_dates, 1);
        assert!(resp.stacks[0].missing_boundary_dates.is_empty());
        assert_eq!(resp.neighbors.len(), 1);
        assert_eq!(resp.neighbors[0].relative_burst_id, 301496);
        assert_eq!(resp.neighbors[0].acquisition_date, "2026-09-17");
        assert!(resp.neighbors[0].parent_scene_id.is_some());
    }

    #[test]
    fn enforces_uniform_stack_direction_preferring_higher_coverage_and_never_mixing() {
        let anchors = vec![
            make_anchor(84, "ASCENDING", "IW1", "VV", 21658, "2026-09-04"),
            make_anchor(84, "ASCENDING", "IW1", "VV", 21658, "2026-09-16"),
            make_anchor(84, "ASCENDING", "IW1", "VV", 21658, "2026-09-28"),
        ];
        let payload = json!({
            "type": "FeatureCollection",
            "features": [
                make_feature_json(84, "ASCENDING", "IW1", "VV", 21659, "2026-09-04", 30_000_000, ASF_BURST_ASSET_HOST),
                make_feature_json(84, "ASCENDING", "IW1", "VV", 21657, "2026-09-16", 31_000_000, ASF_BURST_ASSET_HOST),
                make_feature_json(84, "ASCENDING", "IW1", "VV", 21657, "2026-09-28", 32_000_000, ASF_BURST_ASSET_HOST),
            ]
        });
        let parsed = parse_asf_esd_geojson_features(&payload);
        let resp = select_uniform_direction_neighbors(&anchors, &parsed);
        assert_eq!(resp.stacks.len(), 1);
        let s = &resp.stacks[0];
        assert_eq!(s.chosen_direction, "-1");
        assert_eq!(s.chosen_neighbor_burst_ids, vec![21657]);
        assert_eq!(s.total_dates, 3);
        assert_eq!(s.covered_dates, 2);
        assert_eq!(s.missing_boundary_dates, vec!["2026-09-04".to_owned()]);
        assert_eq!(resp.neighbors.len(), 2);
        assert!(resp
            .neighbors
            .iter()
            .all(|n| n.relative_burst_id == 21657 && n.direction == "-1"));
        assert_eq!(resp.estimated_added_bytes, 63_000_000);
    }

    #[test]
    fn tie_prefers_plus_one_and_mixed_tracks_decide_independently() {
        let anchors = vec![
            make_anchor(84, "ASCENDING", "IW1", "VV", 21658, "2026-09-16"),
            make_anchor(84, "ASCENDING", "IW1", "VV", 21658, "2026-09-28"),
            make_anchor(11, "DESCENDING", "IW2", "VV", 90010, "2026-09-17"),
            make_anchor(11, "DESCENDING", "IW2", "VV", 90010, "2026-09-29"),
        ];
        let payload = json!({
            "type": "FeatureCollection",
            "features": [
                make_feature_json(84, "ASCENDING", "IW1", "VV", 21659, "2026-09-16", 20_000_000, ASF_BURST_ASSET_HOST),
                make_feature_json(84, "ASCENDING", "IW1", "VV", 21659, "2026-09-28", 20_000_000, ASF_BURST_ASSET_HOST),
                make_feature_json(84, "ASCENDING", "IW1", "VV", 21657, "2026-09-16", 20_000_000, ASF_BURST_ASSET_HOST),
                make_feature_json(84, "ASCENDING", "IW1", "VV", 21657, "2026-09-28", 20_000_000, ASF_BURST_ASSET_HOST),
                make_feature_json(11, "DESCENDING", "IW2", "VV", 90009, "2026-09-17", 25_000_000, ASF_BURST_ASSET_HOST),
                make_feature_json(11, "DESCENDING", "IW2", "VV", 90009, "2026-09-29", 25_000_000, ASF_BURST_ASSET_HOST),
            ]
        });
        let parsed = parse_asf_esd_geojson_features(&payload);
        let resp = select_uniform_direction_neighbors(&anchors, &parsed);
        assert_eq!(resp.stacks.len(), 2);
        let t11 = resp.stacks.iter().find(|s| s.track_number == 11).unwrap();
        let t84 = resp.stacks.iter().find(|s| s.track_number == 84).unwrap();
        assert_eq!(t84.chosen_direction, "+1");
        assert_eq!(t84.chosen_neighbor_burst_ids, vec![21659]);
        assert_eq!(t11.chosen_direction, "-1");
        assert_eq!(t11.chosen_neighbor_burst_ids, vec![90009]);
        assert_eq!(resp.covered_dates, 4);
        assert_eq!(resp.missing_boundary_dates, 0);
    }

    #[test]
    fn parses_neighbor_geometry_footprint_and_bbox_for_companion_envelope() {
        let anchors = vec![make_anchor(
            84,
            "ASCENDING",
            "IW1",
            "VV",
            21658,
            "2026-09-16",
        )];
        let mut feat = make_feature_json(
            84,
            "ASCENDING",
            "IW1",
            "VV",
            21659,
            "2026-09-16",
            20_000_000,
            ASF_BURST_ASSET_HOST,
        );
        feat["geometry"] = json!({
            "type": "Polygon",
            "coordinates": [[[110.0, 29.3], [110.5, 29.3], [110.5, 29.6], [110.0, 29.6], [110.0, 29.3]]]
        });
        let payload = json!({ "type": "FeatureCollection", "features": [feat] });
        let parsed = parse_asf_esd_geojson_features(&payload);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].bbox, Some([110.0, 29.3, 110.5, 29.6]));
        let resp = select_uniform_direction_neighbors(&anchors, &parsed);
        assert_eq!(resp.neighbors.len(), 1);
        assert_eq!(resp.neighbors[0].bbox, Some([110.0, 29.3, 110.5, 29.6]));
        assert!(resp.neighbors[0].footprint_geojson.is_some());
    }
}
