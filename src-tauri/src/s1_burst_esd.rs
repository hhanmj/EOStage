//! On-demand ASF Sentinel-1 Burst adjacent-neighbor lookup for TOPS ESD
//! fine coregistration.
//!
//! Queries the official ASF Search API (`processingLevel=BURST`,
//! `output=geojson`) beyond the current AOI search results, validates returned
//! `.tiff` + `.xml` assets against the authoritative ASF burst host, and
//! enforces **stack-wide uniform direction selection** (`+1` or `-1` across an
//! entire `(track, pass_direction, subswath, polarization)` stack) so SBAS
//! common burst stacks are never fractured by mixed directions.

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
const FULL_BURST_ID_CHUNK_SIZE: usize = 80;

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

pub(crate) fn format_full_burst_id(track: u32, relative_burst_id: u32, subswath: &str) -> String {
    format!(
        "{track:03}_{relative_burst_id:06}_{}",
        subswath.trim().to_ascii_uppercase()
    )
}

/// Builds one or more ASF Search API parameter maps for a single stack's
/// `relative_burst_id ± 1` lookup across the stack's date span.
pub(crate) fn build_asf_esd_query_params(
    stack: &StackKey,
    anchors: &[&S1BurstEsdAnchorInput],
) -> Vec<BTreeMap<String, String>> {
    if stack.track_number == 0 || anchors.is_empty() {
        return Vec::new();
    }
    let mut candidate_full_ids = BTreeSet::new();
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
            candidate_full_ids.insert(format_full_burst_id(
                stack.track_number,
                plus,
                &stack.subswath,
            ));
        }
        if anchor.relative_burst_id > 1 {
            candidate_full_ids.insert(format_full_burst_id(
                stack.track_number,
                anchor.relative_burst_id - 1,
                &stack.subswath,
            ));
        }
    }
    let (Some(start_date), Some(end_date)) = (min_date, max_date) else {
        return Vec::new();
    };
    if candidate_full_ids.is_empty() {
        return Vec::new();
    }
    let beam_mode = if stack.subswath.to_ascii_uppercase().starts_with("EW") {
        "EW"
    } else {
        "IW"
    };
    let all_ids: Vec<String> = candidate_full_ids.into_iter().collect();
    let mut queries = Vec::new();
    for chunk in all_ids.chunks(FULL_BURST_ID_CHUNK_SIZE) {
        let mut params = BTreeMap::new();
        params.insert("processingLevel".to_owned(), "BURST".to_owned());
        params.insert("beamMode".to_owned(), beam_mode.to_owned());
        params.insert("relativeOrbit".to_owned(), stack.track_number.to_string());
        params.insert(
            "polarization".to_owned(),
            stack.polarization.to_ascii_uppercase(),
        );
        params.insert("fullBurstID".to_owned(), chunk.join(","));
        params.insert("start".to_owned(), format!("{start_date}T00:00:00Z"));
        params.insert("end".to_owned(), format!("{end_date}T23:59:59Z"));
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

        parsed.push(ParsedAsfBurstFeature {
            product_id: product_id.to_owned(),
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
        });
    }
    parsed
}

/// Core stack-wide uniform direction selection algorithm.
///
/// For each `(track_number, pass_direction, subswath, polarization)` stack:
/// - Evaluates full-date coverage of `+1` vs `-1` candidates independently.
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
            let Some(&anchor) = dates_map.get(&candidate.acquisition_date) else {
                continue;
            };
            if candidate.product_id == anchor.product_id {
                continue;
            }
            if candidate.relative_burst_id == anchor.relative_burst_id.saturating_add(1) {
                plus_by_date
                    .entry(candidate.acquisition_date.clone())
                    .or_insert((anchor, candidate));
            } else if anchor.relative_burst_id > 1
                && candidate.relative_burst_id == anchor.relative_burst_id - 1
            {
                minus_by_date
                    .entry(candidate.acquisition_date.clone())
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
            platform: Some("Sentinel-1A".to_owned()),
        }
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
        let dt_compact = date.replace('-', "");
        let product_id =
            format!("S1A_{track:03}_{rel_id:06}_{sw}_{dt_compact}T101237_{pol}_99CD-BURST");
        let full_id = format!("{track:03}_{rel_id:06}_{sw}");
        json!({
            "type": "Feature",
            "geometry": {
                "type": "Polygon",
                "coordinates": [[[100.0, 30.0], [101.0, 30.0], [101.0, 31.0], [100.0, 31.0], [100.0, 30.0]]]
            },
            "properties": {
                "fileID": product_id,
                "sceneName": product_id,
                "url": format!("https://{host}/S1A_IW_SLC__1SDV_{dt_compact}T101237/{sw}/{pol}/2.tiff"),
                "additionalUrls": [
                    format!("https://{host}/S1A_IW_SLC__1SDV_{dt_compact}T101237/{sw}/{pol}/2.xml")
                ],
                "bytes": bytes,
                "pathNumber": track,
                "flightDirection": pass,
                "polarization": pol,
                "beamModeType": "IW",
                "platform": "Sentinel-1A",
                "startTime": format!("{date}T10:12:37Z"),
                "burst": {
                    "fullBurstID": full_id,
                    "relativeBurstID": rel_id,
                    "absoluteBurstID": u64::from(rel_id) + 1_000_000,
                    "subswath": sw,
                    "burstIndex": 2
                }
            }
        })
    }

    #[test]
    fn builds_official_asf_burst_query_params() {
        let a1 = make_anchor(84, "ASCENDING", "IW1", "VV", 21658, "2026-09-16");
        let a2 = make_anchor(84, "ASCENDING", "IW1", "VV", 21658, "2026-09-28");
        let stack = StackKey {
            track_number: 84,
            pass_direction: "ASCENDING".to_owned(),
            subswath: "IW1".to_owned(),
            polarization: "VV".to_owned(),
        };
        let queries = build_asf_esd_query_params(&stack, &[&a1, &a2]);
        assert_eq!(queries.len(), 1);
        let q = &queries[0];
        assert_eq!(q.get("processingLevel").map(String::as_str), Some("BURST"));
        assert_eq!(q.get("beamMode").map(String::as_str), Some("IW"));
        assert_eq!(q.get("relativeOrbit").map(String::as_str), Some("84"));
        assert_eq!(q.get("polarization").map(String::as_str), Some("VV"));
        assert_eq!(
            q.get("flightDirection").map(String::as_str),
            Some("ASCENDING")
        );
        assert_eq!(
            q.get("fullBurstID").map(String::as_str),
            Some("084_021657_IW1,084_021659_IW1")
        );
        assert_eq!(
            q.get("start").map(String::as_str),
            Some("2026-09-16T00:00:00Z")
        );
        assert_eq!(
            q.get("end").map(String::as_str),
            Some("2026-09-28T23:59:59Z")
        );
        assert_eq!(q.get("output").map(String::as_str), Some("geojson"));
    }

    #[test]
    fn parses_valid_geojson_and_rejects_untrusted_host_or_zero_size() {
        let payload = json!({
            "type": "FeatureCollection",
            "features": [
                make_feature_json(84, "ASCENDING", "IW1", "VV", 21659, "2026-09-16", 42_000_000, ASF_BURST_ASSET_HOST),
                make_feature_json(84, "ASCENDING", "IW1", "VV", 21657, "2026-09-16", 42_000_000, "evil.example.com"),
                make_feature_json(84, "ASCENDING", "IW1", "VV", 21659, "2026-09-28", 0, ASF_BURST_ASSET_HOST),
            ]
        });
        let parsed = parse_asf_esd_geojson_features(&payload);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].relative_burst_id, 21659);
        assert_eq!(parsed[0].tiff_file_name, "2.tiff");
        assert_eq!(parsed[0].xml_file_name, "2.xml");
        assert_eq!(parsed[0].tiff_size_bytes, 42_000_000);
    }

    #[test]
    fn enforces_uniform_stack_direction_preferring_higher_coverage_and_never_mixing() {
        // 3 dates on Track 84 ASC IW1 VV anchor=21658:
        // +1 (21659) only exists on date 1; -1 (21657) exists on dates 2 and 3.
        // Algorithm MUST pick -1 uniformly for the whole stack (2/3 covered, date 1 boundary-missing),
        // NEVER picking +1 for date 1 and -1 for dates 2 & 3!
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
        // Track 84 ASC: tie (both +1 and -1 cover 2/2) -> must choose +1.
        // Track 11 DESC: only -1 covers 2/2 (+1 covers 0/2) -> must choose -1.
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
}
