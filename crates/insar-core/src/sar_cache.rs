use std::collections::BTreeSet;

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::{
    canonical_geojson_hash, canonicalized_authoritative_polygonal_geojson, normalize_bbox,
    normalize_date, normalize_filter, CatalogSearchQuery, ContractError, FrozenSearchBatch,
    FrozenSearchStats, ProviderResult, SarBurstSelection, SarFilterRange, SarSearchQuery,
    SEARCH_SAFETY_CAP,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SarSearchCacheDecision {
    Reuse,
    Incremental {
        older_than: String,
        missing_results: u64,
    },
    Miss,
}

#[derive(Serialize)]
struct SarSearchCacheIdentity {
    version: u64,
    /// Search-route generation. The restricted legacy missions (ERS-1/2,
    /// RADARSAT-1, JERS-1) moved from the anonymous ASF `/param` endpoint to
    /// authenticated CMR; caches frozen by the older route (which could only
    /// ever hold an anonymous zero-row answer) must not be reused by the new
    /// route. Bumping this per-dataset discriminator changes only those
    /// datasets' cache keys; all other datasets keep their existing keys.
    route: u64,
    provider: String,
    dataset: String,
    platforms: Vec<String>,
    instrument: String,
    processing_levels: Vec<String>,
    product_families: Vec<String>,
    beam_modes: Vec<String>,
    polarizations: Vec<String>,
    flight_direction: String,
    look_direction: String,
    relative_orbit: Option<i64>,
    frame: Option<i64>,
    asf_frame: String,
    path: Option<i64>,
    start: String,
    end: String,
    track_range: Option<(String, String)>,
    frame_range: Option<(String, String)>,
    aoi_geojson_hash: String,
    aoi_wkt: String,
    bbox: Option<crate::CanonicalBbox>,
    target_when_aoi: Option<u64>,
    burst: Option<SarBurstCacheIdentity>,
}

#[derive(Serialize)]
struct SarBurstCacheIdentity {
    burst_id: String,
    full_burst_id: String,
    relative_burst_id: Option<i64>,
    absolute_burst_id: Option<i64>,
    subswath: String,
    burst_index: Option<i64>,
}

use std::sync::atomic::{AtomicU64, Ordering};

static ACTIVE_OVERLAY_REVISION: AtomicU64 = AtomicU64::new(0);

/// Record the active verified control-plane overlay revision (`0` for the
/// embedded baseline) so typed catalogue cache keys re-key whenever an overlay
/// changes without altering baseline cache keys.
pub fn set_active_control_plane_overlay_revision(revision: u64) {
    ACTIVE_OVERLAY_REVISION.store(revision, Ordering::Release);
}

/// Read the active verified control-plane overlay revision (`0` for embedded).
pub fn active_control_plane_overlay_revision() -> u64 {
    ACTIVE_OVERLAY_REVISION.load(Ordering::Acquire)
}

#[derive(Serialize)]
struct CatalogSearchCacheIdentity {
    family: &'static str,
    version: u64,
    /// Per-dataset route generation. Omitted when equal to `1` so existing
    /// non-NISAR cache keys remain byte-for-byte unchanged. NISAR L-band RSLC
    /// moved to `2` when typed catalog searches expanded from Provisional-only
    /// (`C2853145197-ASF`) to dual-tier Validated + Provisional, ensuring stale
    /// Provisional-only or post-cutoff empty batches never satisfy exact-key or
    /// superset reuse.
    #[serde(skip_serializing_if = "is_default_catalog_route")]
    route: u64,
    logical_dataset: String,
    provider_id: String,
    native_collection_id: String,
    aoi_geojson_hash: String,
    cursor: String,
    result_limit: Option<u64>,
    filters: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    overlay_revision: Option<u64>,
}

fn is_default_catalog_route(route: &u64) -> bool {
    *route == 1
}

fn catalog_route_generation(query: &CatalogSearchQuery) -> u64 {
    if catalog_dataset_family(&query.logical_dataset) == CatalogDatasetFamily::Nisar {
        2
    } else {
        1
    }
}

fn cache_error(
    code: &'static str,
    message: &'static str,
    reason: impl Into<String>,
) -> ContractError {
    ContractError::new(
        code,
        message,
        Map::from_iter([("reason".to_owned(), Value::String(reason.into()))]),
    )
    .expect("bounded SAR cache error context is safe")
}

fn normalized_set(values: &[String]) -> Vec<String> {
    let mut values = values
        .iter()
        .map(|value| normalize_filter(value))
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    values.sort();
    values.dedup();
    values
}

fn normalized_range(value: Option<&SarFilterRange>) -> Option<(String, String)> {
    value.map(|range| {
        (
            range
                .start
                .as_deref()
                .map(str::trim)
                .unwrap_or_default()
                .to_owned(),
            range
                .end
                .as_deref()
                .map(str::trim)
                .unwrap_or_default()
                .to_owned(),
        )
    })
}

fn normalized_burst(value: Option<&SarBurstSelection>) -> Option<SarBurstCacheIdentity> {
    value.map(|burst| SarBurstCacheIdentity {
        burst_id: normalize_filter(burst.burst_id.as_deref().unwrap_or_default()),
        full_burst_id: normalize_filter(burst.full_burst_id.as_deref().unwrap_or_default()),
        relative_burst_id: burst.relative_burst_id,
        absolute_burst_id: burst.absolute_burst_id,
        subswath: normalize_filter(burst.subswath.as_deref().unwrap_or_default()),
        burst_index: burst.burst_index,
    })
}

fn has_aoi(query: &SarSearchQuery) -> bool {
    query.aoi_geojson.is_some()
        || query
            .aoi_wkt
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
        || query.bbox.is_some()
}

pub fn catalog_search_cache_key(query: &CatalogSearchQuery) -> ProviderResult<String> {
    catalog_search_cache_key_with_route_and_overlay(
        query,
        catalog_route_generation(query),
        active_control_plane_overlay_revision(),
    )
}

/// Compute the typed-catalogue cache key against an explicit control-plane
/// overlay revision so an in-flight search spanning a hot update keeps one
/// consistent cache identity across lookup and sealing.
pub fn catalog_search_cache_key_with_overlay_revision(
    query: &CatalogSearchQuery,
    overlay_revision: u64,
) -> ProviderResult<String> {
    catalog_search_cache_key_with_route_and_overlay(
        query,
        catalog_route_generation(query),
        overlay_revision,
    )
}

#[cfg(test)]
fn catalog_search_cache_key_with_route(
    query: &CatalogSearchQuery,
    route: u64,
) -> ProviderResult<String> {
    catalog_search_cache_key_with_route_and_overlay(
        query,
        route,
        active_control_plane_overlay_revision(),
    )
}

fn catalog_search_cache_key_with_route_and_overlay(
    query: &CatalogSearchQuery,
    route: u64,
    overlay_revision: u64,
) -> ProviderResult<String> {
    query.validate().map_err(|reason| {
        cache_error(
            "CATALOG_CACHE_QUERY_INVALID",
            "目录缓存检索条件无效",
            reason,
        )
    })?;
    let aoi_geojson_hash = match query.aoi_geojson.as_ref() {
        Some(geometry) => canonicalized_authoritative_polygonal_geojson(geometry)
            .map(|geometry| canonical_geojson_hash(&Value::Object(geometry.geojson)))
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                cache_error(
                    "CATALOG_CACHE_QUERY_INVALID",
                    "目录缓存 AOI 无效",
                    "aoi_geojson",
                )
            })?,
        None => String::new(),
    };
    let identity = CatalogSearchCacheIdentity {
        family: "typed_catalogue",
        // 2: reviewed STAC sources sort dated searches newest-first.
        version: 2,
        route,
        logical_dataset: normalize_filter(&query.logical_dataset),
        provider_id: normalize_filter(&query.provider_id),
        native_collection_id: normalize_filter(&query.native_collection_id),
        aoi_geojson_hash,
        cursor: query
            .cursor
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .to_owned(),
        result_limit: query.result_limit,
        filters: Value::Object(query.filters.clone()),
        overlay_revision: (overlay_revision > 0).then_some(overlay_revision),
    };
    let raw = serde_json::to_vec(&identity).expect("catalogue cache identity always serializes");
    Ok(format!("{:x}", Sha256::digest(raw)))
}

/// Cache-route generation per dataset selector. The legacy restricted
/// missions (ERS, JERS-1, RADARSAT-1) moved to generation 2 with authenticated
/// CMR, and SENTINEL-1 moved to generation 2 when live 2026 CMR fallback was
/// expanded to Sentinel-1C/1D (`C3294057315-ASF` / `C3873123999-ASF`) with
/// attribute post-filtering so pre-fix zero-row caches are re-keyed; every
/// other dataset stays on generation 1 so existing cache rows remain valid.
fn legacy_cmr_route_generation(dataset: &str) -> u64 {
    let trimmed = dataset.trim();
    if ["ERS", "JERS-1", "RADARSAT-1", "SENTINEL-1"]
        .iter()
        .any(|selector| selector.eq_ignore_ascii_case(trimmed))
    {
        2
    } else {
        1
    }
}

pub fn sar_search_cache_key(query: &SarSearchQuery) -> ProviderResult<String> {
    query
        .validate()
        .map_err(|reason| cache_error("SAR_CACHE_QUERY_INVALID", "SAR 缓存检索条件无效", reason))?;
    cache_key_with_route(query, legacy_cmr_route_generation(&query.dataset))
}

/// The cache-key digest for one explicit route generation. `sar_search_cache_key`
/// derives the generation from the dataset; tests pass the pre-CMR generation
/// directly to prove the discriminator alone re-keys the restricted missions.
fn cache_key_with_route(query: &SarSearchQuery, route: u64) -> ProviderResult<String> {
    let aoi_geojson_hash = match query.aoi_geojson.as_ref() {
        Some(geometry) => canonicalized_authoritative_polygonal_geojson(geometry)
            .map(|geometry| canonical_geojson_hash(&Value::Object(geometry.geojson)))
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                cache_error(
                    "SAR_CACHE_QUERY_INVALID",
                    "SAR 缓存 AOI 无效",
                    "aoi_geojson",
                )
            })?,
        None => String::new(),
    };
    let identity = SarSearchCacheIdentity {
        version: 1,
        route,
        provider: normalize_filter(&query.provider),
        dataset: normalize_filter(&query.dataset),
        platforms: normalized_set(&query.platforms),
        instrument: normalize_filter(query.instrument.as_deref().unwrap_or_default()),
        processing_levels: normalized_set(&query.processing_levels),
        product_families: normalized_set(&query.product_families),
        beam_modes: normalized_set(&query.beam_modes),
        polarizations: normalized_set(&query.polarizations),
        flight_direction: normalize_filter(query.flight_direction.as_deref().unwrap_or_default()),
        look_direction: normalize_filter(query.look_direction.as_deref().unwrap_or_default()),
        relative_orbit: query.relative_orbit,
        frame: query.frame,
        asf_frame: query
            .asf_frame
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .to_owned(),
        path: query.path,
        start: normalize_date(query.start.as_deref().unwrap_or_default()),
        end: normalize_date(query.end.as_deref().unwrap_or_default()),
        track_range: normalized_range(query.track_range.as_ref()),
        frame_range: normalized_range(query.frame_range.as_ref()),
        aoi_geojson_hash,
        aoi_wkt: query
            .aoi_wkt
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .to_owned(),
        bbox: query
            .bbox
            .as_ref()
            .map(|bbox| normalize_bbox(bbox.west, bbox.east, bbox.south, bbox.north, &bbox.crs)),
        target_when_aoi: has_aoi(query).then_some(query.max_results).flatten(),
        burst: normalized_burst(query.burst.as_ref()),
    };
    let raw = serde_json::to_vec(&identity).expect("SAR cache identity always serializes");
    Ok(format!("{:x}", Sha256::digest(raw)))
}

fn canonical_acquisition(value: &str) -> Option<(DateTime<Utc>, String)> {
    let parsed = DateTime::parse_from_rfc3339(value)
        .ok()?
        .with_timezone(&Utc);
    let canonical = parsed.to_rfc3339_opts(SecondsFormat::AutoSi, true);
    (canonical == value).then_some((parsed, canonical))
}

pub fn decide_sar_search_cache(
    requested: &SarSearchQuery,
    cached: &FrozenSearchBatch,
    complete: bool,
) -> ProviderResult<SarSearchCacheDecision> {
    cached
        .validate()
        .map_err(|reason| cache_error("SAR_CACHE_BATCH_INVALID", "SAR 缓存批次无效", reason))?;
    let cached_query: SarSearchQuery = serde_json::from_value(Value::Object(cached.query.clone()))
        .map_err(|_| cache_error("SAR_CACHE_BATCH_INVALID", "SAR 缓存批次查询无效", "query"))?;
    if sar_search_cache_key(requested)? != sar_search_cache_key(&cached_query)? {
        return Ok(SarSearchCacheDecision::Miss);
    }
    // Records that were fetched but could not be mapped are a provider error,
    // not an empty answer; an empty batch frozen that way is searched again.
    if cached.candidates.is_empty()
        && cached.search_stats.as_ref().is_some_and(|stats| {
            matches!(
                (stats.fetched_record_count, stats.mapped_record_count),
                (Some(fetched), Some(mapped)) if mapped < fetched
            )
        })
    {
        return Ok(SarSearchCacheDecision::Miss);
    }

    let Some(requested_target) = requested.max_results else {
        return Ok(if complete {
            SarSearchCacheDecision::Reuse
        } else {
            SarSearchCacheDecision::Miss
        });
    };
    let available = u64::try_from(cached.candidates.len()).unwrap_or(u64::MAX);
    if complete || available >= requested_target {
        return Ok(SarSearchCacheDecision::Reuse);
    }
    if has_aoi(requested) || cached.candidates.is_empty() {
        return Ok(SarSearchCacheDecision::Miss);
    }

    let mut previous: Option<DateTime<Utc>> = None;
    let mut oldest = None;
    for candidate in &cached.candidates {
        let Some(value) = candidate.acquisition_datetime.as_deref() else {
            return Ok(SarSearchCacheDecision::Miss);
        };
        let Some((acquisition, canonical)) = canonical_acquisition(value) else {
            return Ok(SarSearchCacheDecision::Miss);
        };
        if previous.is_some_and(|previous| previous <= acquisition) {
            return Ok(SarSearchCacheDecision::Miss);
        }
        previous = Some(acquisition);
        oldest = Some(canonical);
    }
    Ok(SarSearchCacheDecision::Incremental {
        older_than: oldest.expect("non-empty canonical candidate list"),
        missing_results: requested_target - available,
    })
}

fn stats_prove_complete_superset(
    stats: Option<&FrozenSearchStats>,
    limit: Option<u64>,
    candidates_len: usize,
) -> bool {
    let Some(stats) = stats else {
        return false;
    };
    if stats.truncated {
        return false;
    }
    if matches!(
        (stats.fetched_record_count, stats.mapped_record_count),
        (Some(fetched), Some(mapped)) if mapped < fetched
    ) {
        return false;
    }
    let available = u64::try_from(candidates_len).unwrap_or(u64::MAX);
    if stats
        .matched_count
        .is_some_and(|matched| matched != available)
    {
        return false;
    }
    let exhausted_by_matched = stats.matched_count == Some(available);
    match limit {
        Some(limit) => {
            exhausted_by_matched
                || (available < limit
                    && stats.provider_returned_count < limit
                    && available < SEARCH_SAFETY_CAP)
        }
        None => {
            exhausted_by_matched
                || (available < SEARCH_SAFETY_CAP
                    && stats.provider_returned_count < SEARCH_SAFETY_CAP)
        }
    }
}

/// Returns `true` only when a cached SAR search batch is mathematically proven
/// complete (not truncated at `max_results` or `SEARCH_SAFETY_CAP`), on the
/// current route generation, and free of mapping loss.
pub fn is_complete_sar_superset(
    cached_query: &SarSearchQuery,
    cached_key: &str,
    stats: Option<&FrozenSearchStats>,
    candidates_len: usize,
    complete_flag: bool,
) -> bool {
    if !complete_flag || cached_query.validate().is_err() {
        return false;
    }
    let Ok(expected_key) = sar_search_cache_key(cached_query) else {
        return false;
    };
    if expected_key != cached_key {
        return false;
    }
    stats_prove_complete_superset(stats, cached_query.max_results, candidates_len)
}

/// Returns `true` only when a cached typed-catalogue search batch is on the
/// current cache-key version, non-paginated (`cursor: None`), and proven
/// complete against `result_limit` and `SEARCH_SAFETY_CAP` (ignoring the
/// unconditionally-written `complete = 1` flag alone).
pub fn is_complete_catalog_superset(
    cached_query: &CatalogSearchQuery,
    cached_key: &str,
    stats: Option<&FrozenSearchStats>,
    candidates_len: usize,
    complete_flag: bool,
) -> bool {
    is_complete_catalog_superset_with_overlay_revision(
        cached_query,
        cached_key,
        stats,
        candidates_len,
        complete_flag,
        active_control_plane_overlay_revision(),
    )
}

pub fn is_complete_catalog_superset_with_overlay_revision(
    cached_query: &CatalogSearchQuery,
    cached_key: &str,
    stats: Option<&FrozenSearchStats>,
    candidates_len: usize,
    complete_flag: bool,
    overlay_revision: u64,
) -> bool {
    if !complete_flag || cached_query.cursor.is_some() || cached_query.validate().is_err() {
        return false;
    }
    let Ok(expected_key) =
        catalog_search_cache_key_with_overlay_revision(cached_query, overlay_revision)
    else {
        return false;
    };
    if expected_key != cached_key {
        return false;
    }
    stats_prove_complete_superset(stats, cached_query.result_limit, candidates_len)
}

fn canonical_aoi_hash_opt(geojson: Option<&Map<String, Value>>) -> Result<String, ()> {
    match geojson {
        Some(geometry) => canonicalized_authoritative_polygonal_geojson(geometry)
            .map(|canonical| canonical_geojson_hash(&Value::Object(canonical.geojson)))
            .filter(|hash| !hash.is_empty())
            .ok_or(()),
        None => Ok(String::new()),
    }
}

fn sar_aois_match_exactly(cached: &SarSearchQuery, requested: &SarSearchQuery) -> bool {
    let Ok(cached_hash) = canonical_aoi_hash_opt(cached.aoi_geojson.as_ref()) else {
        return false;
    };
    let Ok(requested_hash) = canonical_aoi_hash_opt(requested.aoi_geojson.as_ref()) else {
        return false;
    };
    if cached_hash != requested_hash {
        return false;
    }
    if cached.aoi_wkt.as_deref().map(str::trim).unwrap_or_default()
        != requested
            .aoi_wkt
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
    {
        return false;
    }
    let cached_bbox = cached
        .bbox
        .as_ref()
        .map(|bbox| normalize_bbox(bbox.west, bbox.east, bbox.south, bbox.north, &bbox.crs));
    let requested_bbox = requested
        .bbox
        .as_ref()
        .map(|bbox| normalize_bbox(bbox.west, bbox.east, bbox.south, bbox.north, &bbox.crs));
    cached_bbox == requested_bbox
}

fn parse_sar_bound(raw: Option<&str>, is_end: bool) -> Result<Option<DateTime<Utc>>, ()> {
    let Some(raw) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let normalized = normalize_date(raw);
    if normalized.len() == 10 {
        let date = NaiveDate::parse_from_str(&normalized, "%Y-%m-%d").map_err(|_| ())?;
        let naive = if is_end {
            date.and_hms_opt(23, 59, 59).ok_or(())?
        } else {
            date.and_hms_opt(0, 0, 0).ok_or(())?
        };
        return Ok(Some(naive.and_utc()));
    }
    DateTime::parse_from_rfc3339(&normalized)
        .map(|dt| Some(dt.with_timezone(&Utc)))
        .map_err(|_| ())
}

type SarTimeWindow = (Option<DateTime<Utc>>, Option<DateTime<Utc>>);

fn parse_sar_window(start: Option<&str>, end: Option<&str>) -> Result<SarTimeWindow, ()> {
    let start = parse_sar_bound(start, false)?;
    let end = parse_sar_bound(end, true)?;
    if let (Some(s), Some(e)) = (start, end) {
        if s > e {
            return Err(());
        }
    }
    Ok((start, end))
}

fn sar_windows_cover(cached: SarTimeWindow, requested: SarTimeWindow) -> bool {
    let start_ok = match (cached.0, requested.0) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(cs), Some(rs)) => cs <= rs,
    };
    let end_ok = match (cached.1, requested.1) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(ce), Some(re)) => ce >= re,
    };
    start_ok && end_ok
}

fn normalize_sar_token_set(values: &[String]) -> BTreeSet<String> {
    values
        .iter()
        .flat_map(|item| item.split([',', ';']))
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_ascii_uppercase)
        .collect()
}

fn normalize_sar_beam_set(dataset: &str, values: &[String]) -> BTreeSet<String> {
    let tokens = normalize_sar_token_set(values);
    if !dataset.trim().eq_ignore_ascii_case("SENTINEL-1") {
        return tokens;
    }
    let mut expanded = BTreeSet::new();
    for beam in tokens {
        if beam == "SM" {
            for submode in ["S1", "S2", "S3", "S4", "S5", "S6"] {
                expanded.insert(submode.to_owned());
            }
        } else {
            expanded.insert(beam);
        }
    }
    expanded
}

fn normalize_sar_polarization_token(value: &str) -> String {
    let normalized = value.trim().to_ascii_uppercase().replace(['-', '+'], "_");
    match normalized.as_str() {
        "DV" | "VV_VH" => "VV+VH".to_owned(),
        "DH" | "HH_HV" => "HH+HV".to_owned(),
        "SV" => "VV".to_owned(),
        "SH" => "HH".to_owned(),
        _ => normalized,
    }
}

fn normalize_sar_polarization_set(values: &[String]) -> BTreeSet<String> {
    values
        .iter()
        .flat_map(|item| item.split([',', ';']))
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(normalize_sar_polarization_token)
        .collect()
}

fn is_slc_burst_dataset(dataset: &str) -> bool {
    dataset.trim().eq_ignore_ascii_case("SLC-BURST")
}

fn normalize_sar_processing_levels_for_dataset(
    dataset: &str,
    values: &[String],
) -> BTreeSet<String> {
    let tokens = normalize_sar_token_set(values);
    if is_slc_burst_dataset(dataset) && tokens.is_empty() {
        return BTreeSet::from(["BURST".to_owned()]);
    }
    tokens
}

fn token_set_superset_contains(cached: &BTreeSet<String>, requested: &BTreeSet<String>) -> bool {
    cached.is_empty() || (!requested.is_empty() && requested.is_subset(cached))
}

fn normalize_sar_look_direction(raw: Option<&str>) -> Result<Option<&'static str>, ()> {
    let Some(trimmed) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    match trimmed.to_ascii_uppercase().as_str() {
        "L" | "LEFT" => Ok(Some("LEFT")),
        "R" | "RIGHT" => Ok(Some("RIGHT")),
        _ => Err(()),
    }
}

fn normalize_sar_flight_direction(raw: Option<&str>) -> Result<Option<&'static str>, ()> {
    let Some(trimmed) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    match trimmed.to_ascii_uppercase().as_str() {
        "ASCENDING" => Ok(Some("ASCENDING")),
        "DESCENDING" => Ok(Some("DESCENDING")),
        _ => Err(()),
    }
}

fn resolve_sar_numeric_range(
    single_a: Option<i64>,
    single_b_str: Option<&str>,
    single_c_num: Option<i64>,
    range: Option<&SarFilterRange>,
) -> Result<Option<(i64, i64)>, ()> {
    let parsed_b = match single_b_str
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) => Some(value.parse::<i64>().map_err(|_| ())?),
        None => None,
    };
    if let (Some(a), Some(c)) = (single_a, single_c_num) {
        if a != c {
            return Err(());
        }
    }
    let single_ac = single_a.or(single_c_num);
    if let (Some(ac), Some(b)) = (single_ac, parsed_b) {
        if ac != b {
            return Err(());
        }
    }
    let combined_single = single_ac.or(parsed_b);
    let parsed_range = if let Some(range) = range {
        let start = range
            .start
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or(())?
            .parse::<i64>()
            .map_err(|_| ())?;
        let end = range
            .end
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or(())?
            .parse::<i64>()
            .map_err(|_| ())?;
        if start > end {
            return Err(());
        }
        Some((start, end))
    } else {
        None
    };
    match (combined_single, parsed_range) {
        (Some(_), Some(_)) => Err(()),
        (Some(val), None) => Ok(Some((val, val))),
        (None, Some(bounds)) => Ok(Some(bounds)),
        (None, None) => Ok(None),
    }
}

fn numeric_range_superset_contains(
    cached: Option<(i64, i64)>,
    requested: Option<(i64, i64)>,
) -> bool {
    match (cached, requested) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some((c_min, c_max)), Some((r_min, r_max))) => c_min <= r_min && c_max >= r_max,
    }
}

fn limit_superset_contains(cached_limit: Option<u64>, requested_limit: Option<u64>) -> bool {
    match (cached_limit, requested_limit) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(cached), Some(requested)) => cached >= requested,
    }
}

/// Fail-closed check whether `cached` SAR search criteria are an exact match or
/// strict logical superset of `requested` (with identical canonical AOI, route,
/// provider, and dataset).
pub fn sar_query_superset_contains(cached: &SarSearchQuery, requested: &SarSearchQuery) -> bool {
    if cached.validate().is_err() || requested.validate().is_err() {
        return false;
    }
    if !limit_superset_contains(cached.max_results, requested.max_results) {
        return false;
    }
    if normalize_filter(&cached.provider) != normalize_filter(&requested.provider)
        || normalize_filter(&cached.dataset) != normalize_filter(&requested.dataset)
        || legacy_cmr_route_generation(&cached.dataset)
            != legacy_cmr_route_generation(&requested.dataset)
    {
        return false;
    }
    if !sar_aois_match_exactly(cached, requested) {
        return false;
    }
    if normalize_filter(cached.instrument.as_deref().unwrap_or_default())
        != normalize_filter(requested.instrument.as_deref().unwrap_or_default())
        || normalized_set(&cached.product_families) != normalized_set(&requested.product_families)
        || normalized_burst(cached.burst.as_ref()).is_some()
            != normalized_burst(requested.burst.as_ref()).is_some()
    {
        return false;
    }
    if let (Some(cb), Some(rb)) = (
        normalized_burst(cached.burst.as_ref()),
        normalized_burst(requested.burst.as_ref()),
    ) {
        if cb.burst_id != rb.burst_id
            || cb.full_burst_id != rb.full_burst_id
            || cb.relative_burst_id != rb.relative_burst_id
            || cb.absolute_burst_id != rb.absolute_burst_id
            || cb.subswath != rb.subswath
            || cb.burst_index != rb.burst_index
        {
            return false;
        }
    }

    let Ok(cached_window) = parse_sar_window(cached.start.as_deref(), cached.end.as_deref()) else {
        return false;
    };
    let Ok(req_window) = parse_sar_window(requested.start.as_deref(), requested.end.as_deref())
    else {
        return false;
    };
    if !sar_windows_cover(cached_window, req_window) {
        return false;
    }

    let cached_platforms = normalize_sar_token_set(&cached.platforms);
    let req_platforms = normalize_sar_token_set(&requested.platforms);
    if !token_set_superset_contains(&cached_platforms, &req_platforms) {
        return false;
    }

    // SAR-REG-004 guard: broad legacy `"GRD"` must never collapse with or expand
    // into/from sub-qualifiers like `GRD_HD`, `GRD_HS`, `GRD_MD`, `GRD_MS`, `GRD_FD`.
    let cached_levels =
        normalize_sar_processing_levels_for_dataset(&cached.dataset, &cached.processing_levels);
    let req_levels = normalize_sar_processing_levels_for_dataset(
        &requested.dataset,
        &requested.processing_levels,
    );
    if (cached_levels.contains("GRD") || req_levels.contains("GRD")) && cached_levels != req_levels
    {
        return false;
    }
    if !token_set_superset_contains(&cached_levels, &req_levels) {
        return false;
    }

    let cached_beams = normalize_sar_beam_set(&cached.dataset, &cached.beam_modes);
    let req_beams = normalize_sar_beam_set(&requested.dataset, &requested.beam_modes);
    if !token_set_superset_contains(&cached_beams, &req_beams) {
        return false;
    }

    let cached_pols = normalize_sar_polarization_set(&cached.polarizations);
    let req_pols = normalize_sar_polarization_set(&requested.polarizations);
    if !token_set_superset_contains(&cached_pols, &req_pols) {
        return false;
    }

    let Ok(cached_flight) = normalize_sar_flight_direction(cached.flight_direction.as_deref())
    else {
        return false;
    };
    let Ok(req_flight) = normalize_sar_flight_direction(requested.flight_direction.as_deref())
    else {
        return false;
    };
    if cached_flight.is_some() && cached_flight != req_flight {
        return false;
    }

    let Ok(cached_look) = normalize_sar_look_direction(cached.look_direction.as_deref()) else {
        return false;
    };
    let Ok(req_look) = normalize_sar_look_direction(requested.look_direction.as_deref()) else {
        return false;
    };
    if cached_look.is_some() && cached_look != req_look {
        return false;
    }

    let Ok(cached_track) = resolve_sar_numeric_range(
        cached.relative_orbit,
        None,
        cached.path,
        cached.track_range.as_ref(),
    ) else {
        return false;
    };
    let Ok(req_track) = resolve_sar_numeric_range(
        requested.relative_orbit,
        None,
        requested.path,
        requested.track_range.as_ref(),
    ) else {
        return false;
    };
    if !numeric_range_superset_contains(cached_track, req_track) {
        return false;
    }

    let Ok(cached_frame) = resolve_sar_numeric_range(
        cached.frame,
        cached.asf_frame.as_deref(),
        None,
        cached.frame_range.as_ref(),
    ) else {
        return false;
    };
    let Ok(req_frame) = resolve_sar_numeric_range(
        requested.frame,
        requested.asf_frame.as_deref(),
        None,
        requested.frame_range.as_ref(),
    ) else {
        return false;
    };
    numeric_range_superset_contains(cached_frame, req_frame)
}

/// Filters a validated cached SAR superset batch locally for `requested`.
/// Returns `Ok(None)` if `cached` is invalid or does not fail-closed contain `requested`.
/// Otherwise returns `Ok(Some((filtered_batch, total_matched_before_limit)))`.
pub fn filter_sar_batch_for_subset(
    cached: &FrozenSearchBatch,
    requested: &SarSearchQuery,
) -> ProviderResult<Option<(FrozenSearchBatch, u64)>> {
    filter_sar_batch_for_subset_with_limit(cached, requested, None)
}

/// Like [`filter_sar_batch_for_subset`], with an optional override for the maximum
/// candidate count kept from cache (used by progressive unified-search callers whose
/// `max_results` is a remote first-page chunk size rather than the desired local cap).
pub fn filter_sar_batch_for_subset_with_limit(
    cached: &FrozenSearchBatch,
    requested: &SarSearchQuery,
    candidate_limit_override: Option<Option<u64>>,
) -> ProviderResult<Option<(FrozenSearchBatch, u64)>> {
    cached
        .validate()
        .map_err(|reason| cache_error("SAR_CACHE_BATCH_INVALID", "SAR 缓存批次无效", reason))?;
    let cached_query: SarSearchQuery = serde_json::from_value(Value::Object(cached.query.clone()))
        .map_err(|_| cache_error("SAR_CACHE_BATCH_INVALID", "SAR 缓存批次查询无效", "query"))?;
    if !sar_query_superset_contains(&cached_query, requested) {
        return Ok(None);
    }

    let Ok(req_window) = parse_sar_window(requested.start.as_deref(), requested.end.as_deref())
    else {
        return Ok(None);
    };
    let req_platforms = normalize_sar_token_set(&requested.platforms);
    let is_burst = is_slc_burst_dataset(&requested.dataset);
    let req_levels = normalize_sar_processing_levels_for_dataset(
        &requested.dataset,
        &requested.processing_levels,
    );
    let req_beams = normalize_sar_beam_set(&requested.dataset, &requested.beam_modes);
    let req_pols = normalize_sar_polarization_set(&requested.polarizations);
    let Ok(req_flight) = normalize_sar_flight_direction(requested.flight_direction.as_deref())
    else {
        return Ok(None);
    };
    let Ok(req_look) = normalize_sar_look_direction(requested.look_direction.as_deref()) else {
        return Ok(None);
    };
    let Ok(req_track) = resolve_sar_numeric_range(
        requested.relative_orbit,
        None,
        requested.path,
        requested.track_range.as_ref(),
    ) else {
        return Ok(None);
    };
    let Ok(req_frame) = resolve_sar_numeric_range(
        requested.frame,
        requested.asf_frame.as_deref(),
        None,
        requested.frame_range.as_ref(),
    ) else {
        return Ok(None);
    };

    let mut filtered = Vec::with_capacity(cached.candidates.len());
    for candidate in &cached.candidates {
        if req_window.0.is_some() || req_window.1.is_some() {
            let Some(acq_start) = candidate
                .acquisition_datetime
                .as_deref()
                .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
                .map(|value| value.with_timezone(&Utc))
            else {
                continue;
            };
            let acq_end = candidate
                .metadata
                .get("acquisition_stop")
                .and_then(Value::as_str)
                .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
                .map(|value| value.with_timezone(&Utc).max(acq_start))
                .unwrap_or(acq_start);
            if req_window.0.is_some_and(|start| acq_end < start)
                || req_window.1.is_some_and(|end| acq_start > end)
            {
                continue;
            }
        }
        if !req_platforms.is_empty() {
            let Some(platform) = candidate
                .metadata
                .get("platform")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_ascii_uppercase)
            else {
                continue;
            };
            if !req_platforms.contains(&platform) {
                continue;
            }
        }
        if !req_levels.is_empty() {
            let level = candidate
                .metadata
                .get("processing_level")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_ascii_uppercase);
            let burst_family_matches = is_burst
                && req_levels.len() == 1
                && req_levels.contains("BURST")
                && (candidate
                    .metadata
                    .get("product_family")
                    .and_then(Value::as_str)
                    .is_some_and(|pf| pf.trim().eq_ignore_ascii_case("BURST"))
                    || matches!(level.as_deref(), Some("BURST" | "L1")));
            if !burst_family_matches {
                let Some(level) = level else {
                    continue;
                };
                if !req_levels.contains(&level) {
                    continue;
                }
            }
        }
        if !req_beams.is_empty() {
            let Some(beam) = candidate
                .metadata
                .get("beam_mode")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_ascii_uppercase)
            else {
                continue;
            };
            if !req_beams.contains(&beam) {
                continue;
            }
        }
        if !req_pols.is_empty() {
            let Some(pol) = candidate
                .metadata
                .get("polarization")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(normalize_sar_polarization_token)
            else {
                continue;
            };
            if !req_pols.contains(&pol) {
                continue;
            }
        }
        if let Some(expected_flight) = req_flight {
            let Ok(Some(actual_flight)) = normalize_sar_flight_direction(
                candidate
                    .metadata
                    .get("flight_direction")
                    .and_then(Value::as_str),
            ) else {
                continue;
            };
            if actual_flight != expected_flight {
                continue;
            }
        }
        if let Some(expected_look) = req_look {
            let Ok(Some(actual_look)) = normalize_sar_look_direction(
                candidate
                    .metadata
                    .get("look_direction")
                    .and_then(Value::as_str),
            ) else {
                continue;
            };
            if actual_look != expected_look {
                continue;
            }
        }
        if let Some((min_track, max_track)) = req_track {
            let track_val = candidate
                .metadata
                .get("relative_orbit")
                .and_then(Value::as_i64)
                .or_else(|| candidate.metadata.get("path").and_then(Value::as_i64));
            let Some(track_val) = track_val else {
                continue;
            };
            if track_val < min_track || track_val > max_track {
                continue;
            }
        }
        if let Some((min_frame, max_frame)) = req_frame {
            let frame_val = candidate
                .metadata
                .get("frame")
                .and_then(Value::as_i64)
                .or_else(|| {
                    candidate
                        .metadata
                        .get("asf_frame")
                        .and_then(Value::as_str)
                        .and_then(|value| value.trim().parse::<i64>().ok())
                });
            let Some(frame_val) = frame_val else {
                continue;
            };
            if frame_val < min_frame || frame_val > max_frame {
                continue;
            }
        }
        filtered.push(candidate.clone());
    }

    let matched_count = u64::try_from(filtered.len()).unwrap_or(u64::MAX);
    let effective_limit = candidate_limit_override.unwrap_or(requested.max_results);
    if let Some(limit) = effective_limit {
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        filtered.truncate(limit);
    }

    let mut out = cached.clone();
    out.candidates = filtered;
    Ok(Some((out, matched_count)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CatalogDatasetFamily {
    Sentinel2,
    Sentinel3,
    LandsatC2L2,
    Hls,
    Nisar,
    Alos2,
    DatetimeOnly,
}

fn catalog_dataset_family(logical_dataset: &str) -> CatalogDatasetFamily {
    let trimmed = logical_dataset.trim();
    if trimmed == "optical.sentinel-2.l2a" || trimmed == "optical.sentinel-2.l1c" {
        CatalogDatasetFamily::Sentinel2
    } else if trimmed == "optical.sentinel-3.standard" || trimmed.starts_with("optical.sentinel-3.")
    {
        CatalogDatasetFamily::Sentinel3
    } else if trimmed == "optical.landsat.c2.l2" {
        CatalogDatasetFamily::LandsatC2L2
    } else if trimmed == "optical.hls.l30.v2" || trimmed == "optical.hls.s30.v2" {
        CatalogDatasetFamily::Hls
    } else if trimmed.starts_with("sar.nisar.l.rslc.") {
        CatalogDatasetFamily::Nisar
    } else if trimmed == "sar.alos-2.palsar-2.scansar.l1.1.v1" {
        CatalogDatasetFamily::Alos2
    } else {
        CatalogDatasetFamily::DatetimeOnly
    }
}

fn parse_catalog_datetime_window(value: &Value) -> Result<(DateTime<Utc>, DateTime<Utc>), ()> {
    let (start_raw, end_raw) = match value {
        Value::Object(map) => {
            if map.len() != 2 {
                return Err(());
            }
            let start = map.get("start").and_then(Value::as_str).ok_or(())?;
            let end = map.get("end").and_then(Value::as_str).ok_or(())?;
            (start, end)
        }
        Value::String(range) => {
            let mut parts = range.split('/');
            let start = parts.next().ok_or(())?;
            let end = parts.next().ok_or(())?;
            if parts.next().is_some() {
                return Err(());
            }
            (start, end)
        }
        _ => return Err(()),
    };
    let start = DateTime::parse_from_rfc3339(start_raw.trim())
        .map_err(|_| ())?
        .with_timezone(&Utc);
    let end = DateTime::parse_from_rfc3339(end_raw.trim())
        .map_err(|_| ())?
        .with_timezone(&Utc);
    if start > end {
        return Err(());
    }
    Ok((start, end))
}

fn parse_cloud_cover_lte(value: &Value) -> Result<f64, ()> {
    let threshold = value.as_f64().ok_or(())?;
    if !threshold.is_finite() || !(0.0..=100.0).contains(&threshold) {
        return Err(());
    }
    Ok(threshold)
}

fn parse_unique_string_list(value: &Value) -> Result<BTreeSet<String>, ()> {
    let arr = value
        .as_array()
        .filter(|items| !items.is_empty())
        .ok_or(())?;
    let mut out = BTreeSet::new();
    for item in arr {
        let s = item
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(())?
            .to_ascii_lowercase();
        if !out.insert(s) {
            return Err(());
        }
    }
    Ok(out)
}

fn parse_product_type_set(value: &Value) -> Result<BTreeSet<String>, ()> {
    match value {
        Value::String(single) => {
            let trimmed = single.trim();
            if trimmed.is_empty() {
                return Err(());
            }
            Ok(BTreeSet::from([trimmed.to_ascii_uppercase()]))
        }
        Value::Array(items) => {
            if items.is_empty() {
                return Err(());
            }
            let mut out = BTreeSet::new();
            for item in items {
                let s = item
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or(())?
                    .to_ascii_uppercase();
                if !out.insert(s) {
                    return Err(());
                }
            }
            Ok(out)
        }
        _ => Err(()),
    }
}

fn parse_alos2_polarizations(value: &Value) -> Result<Vec<String>, ()> {
    let items = value.as_array().filter(|arr| !arr.is_empty()).ok_or(())?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let s = item
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(())?
            .to_ascii_uppercase();
        if out.contains(&s) {
            return Err(());
        }
        out.push(s);
    }
    out.sort();
    Ok(out)
}

fn nisar_effective_track(filters: &Map<String, Value>) -> Result<Option<u64>, ()> {
    let track = match filters.get("track") {
        Some(value) => Some(value.as_u64().ok_or(())?),
        None => None,
    };
    let rel = match filters.get("relative_orbit") {
        Some(value) => Some(value.as_u64().ok_or(())?),
        None => None,
    };
    if let (Some(t), Some(r)) = (track, rel) {
        if t != r {
            return Err(());
        }
    }
    Ok(track.or(rel))
}

fn sentinel2_spacecraft_prefix(token: &str) -> Option<&'static str> {
    match token {
        "sentinel_2a" => Some("S2A_"),
        "sentinel_2b" => Some("S2B_"),
        "sentinel_2c" => Some("S2C_"),
        _ => None,
    }
}

fn sentinel3_spacecraft_prefix(token: &str) -> Option<&'static str> {
    match token {
        "sentinel_3a" => Some("S3A_"),
        "sentinel_3b" => Some("S3B_"),
        _ => None,
    }
}

fn candidate_properties(candidate: &crate::SnapshotItem) -> Option<&Map<String, Value>> {
    candidate
        .metadata
        .get("properties")
        .and_then(Value::as_object)
}

/// Fail-closed check whether `cached` typed-catalogue query is an exact match or
/// strict logical superset of `requested` (identical source, AOI, non-paginated).
pub fn catalog_query_superset_contains(
    cached: &CatalogSearchQuery,
    requested: &CatalogSearchQuery,
) -> bool {
    if cached.validate().is_err() || requested.validate().is_err() {
        return false;
    }
    if cached.cursor.is_some() || requested.cursor.is_some() {
        return false;
    }
    if !limit_superset_contains(cached.result_limit, requested.result_limit) {
        return false;
    }
    if normalize_filter(&cached.logical_dataset) != normalize_filter(&requested.logical_dataset)
        || normalize_filter(&cached.provider_id) != normalize_filter(&requested.provider_id)
        || normalize_filter(&cached.native_collection_id)
            != normalize_filter(&requested.native_collection_id)
    {
        return false;
    }
    let Ok(cached_hash) = canonical_aoi_hash_opt(cached.aoi_geojson.as_ref()) else {
        return false;
    };
    let Ok(req_hash) = canonical_aoi_hash_opt(requested.aoi_geojson.as_ref()) else {
        return false;
    };
    if cached_hash != req_hash {
        return false;
    }

    let family = catalog_dataset_family(&requested.logical_dataset);

    // 1. `datetime` whitelist applies to all typed-catalogue families.
    match (
        cached.filters.get("datetime"),
        requested.filters.get("datetime"),
    ) {
        (None, None) => {}
        (None, Some(rv)) => {
            if parse_catalog_datetime_window(rv).is_err() {
                return false;
            }
        }
        (Some(_), None) => return false,
        (Some(cv), Some(rv)) => {
            let Ok((cs, ce)) = parse_catalog_datetime_window(cv) else {
                return false;
            };
            let Ok((rs, re)) = parse_catalog_datetime_window(rv) else {
                return false;
            };
            if cs > rs || ce < re {
                return false;
            }
        }
    }

    let mut handled_keys = BTreeSet::from(["datetime"]);

    // 2. Family-specific whitelisted filters.
    match family {
        CatalogDatasetFamily::Sentinel2
        | CatalogDatasetFamily::Sentinel3
        | CatalogDatasetFamily::LandsatC2L2
        | CatalogDatasetFamily::Hls => {
            // `cloud_cover_lte` — cached = 100.0 MUST NOT cover absent (Sentinel-3 SRAL null).
            handled_keys.insert("cloud_cover_lte");
            match (
                cached.filters.get("cloud_cover_lte"),
                requested.filters.get("cloud_cover_lte"),
            ) {
                (None, None) => {}
                (None, Some(rv)) => {
                    if parse_cloud_cover_lte(rv).is_err() {
                        return false;
                    }
                }
                (Some(_), None) => return false,
                (Some(cv), Some(rv)) => {
                    let Ok(c_max) = parse_cloud_cover_lte(cv) else {
                        return false;
                    };
                    let Ok(r_max) = parse_cloud_cover_lte(rv) else {
                        return false;
                    };
                    if r_max > c_max {
                        return false;
                    }
                }
            }

            // `spacecraft`
            handled_keys.insert("spacecraft");
            match (
                cached.filters.get("spacecraft"),
                requested.filters.get("spacecraft"),
            ) {
                (None, None) => {}
                (None, Some(rv)) => {
                    let Ok(req_set) = parse_unique_string_list(rv) else {
                        return false;
                    };
                    if family == CatalogDatasetFamily::Sentinel2
                        && req_set
                            .iter()
                            .any(|token| sentinel2_spacecraft_prefix(token).is_none())
                    {
                        return false;
                    }
                    if family == CatalogDatasetFamily::Sentinel3
                        && req_set
                            .iter()
                            .any(|token| sentinel3_spacecraft_prefix(token).is_none())
                    {
                        return false;
                    }
                }
                (Some(_), None) => return false,
                (Some(cv), Some(rv)) => {
                    let Ok(c_set) = parse_unique_string_list(cv) else {
                        return false;
                    };
                    let Ok(r_set) = parse_unique_string_list(rv) else {
                        return false;
                    };
                    if !r_set.is_subset(&c_set) {
                        return false;
                    }
                    if family == CatalogDatasetFamily::Sentinel2
                        && (c_set
                            .iter()
                            .any(|token| sentinel2_spacecraft_prefix(token).is_none())
                            || r_set
                                .iter()
                                .any(|token| sentinel2_spacecraft_prefix(token).is_none()))
                    {
                        return false;
                    }
                    if family == CatalogDatasetFamily::Sentinel3
                        && (c_set
                            .iter()
                            .any(|token| sentinel3_spacecraft_prefix(token).is_none())
                            || r_set
                                .iter()
                                .any(|token| sentinel3_spacecraft_prefix(token).is_none()))
                    {
                        return false;
                    }
                }
            }

            if family == CatalogDatasetFamily::LandsatC2L2 {
                handled_keys.insert("processing_levels");
                match (
                    cached.filters.get("processing_levels"),
                    requested.filters.get("processing_levels"),
                ) {
                    (None, None) => {}
                    (None, Some(rv)) => {
                        if parse_unique_string_list(rv).is_err() {
                            return false;
                        }
                    }
                    (Some(_), None) => return false,
                    (Some(cv), Some(rv)) => {
                        let Ok(c_set) = parse_unique_string_list(cv) else {
                            return false;
                        };
                        let Ok(r_set) = parse_unique_string_list(rv) else {
                            return false;
                        };
                        if !r_set.is_subset(&c_set) {
                            return false;
                        }
                    }
                }
            }

            if matches!(
                family,
                CatalogDatasetFamily::Sentinel2 | CatalogDatasetFamily::Sentinel3
            ) {
                handled_keys.insert("product_type");
                match (
                    cached.filters.get("product_type"),
                    requested.filters.get("product_type"),
                ) {
                    (None, None) => {}
                    (None, Some(rv)) => {
                        if parse_product_type_set(rv).is_err() {
                            return false;
                        }
                    }
                    (Some(_), None) => return false,
                    (Some(cv), Some(rv)) => {
                        let Ok(c_set) = parse_product_type_set(cv) else {
                            return false;
                        };
                        let Ok(r_set) = parse_product_type_set(rv) else {
                            return false;
                        };
                        if !r_set.is_subset(&c_set) {
                            return false;
                        }
                    }
                }
            }
        }
        CatalogDatasetFamily::Nisar => {
            for key in [
                "production_configuration",
                "frame_coverage",
                "frequency_a_polarization",
                "frequency_b_polarization",
                "range_bandwidth",
                "flight_direction",
                "look_direction",
            ] {
                handled_keys.insert(key);
                match (cached.filters.get(key), requested.filters.get(key)) {
                    (None, None) => {}
                    (None, Some(rv)) => {
                        if rv.as_str().is_none() {
                            return false;
                        }
                    }
                    (Some(_), None) => return false,
                    (Some(cv), Some(rv)) => {
                        let (Some(cs), Some(rs)) = (cv.as_str(), rv.as_str()) else {
                            return false;
                        };
                        if !cs.trim().eq_ignore_ascii_case(rs.trim()) {
                            return false;
                        }
                    }
                }
            }

            handled_keys.insert("joint_observation");
            match (
                cached.filters.get("joint_observation"),
                requested.filters.get("joint_observation"),
            ) {
                (None, None) => {}
                (None, Some(rv)) => {
                    if rv.as_bool().is_none() {
                        return false;
                    }
                }
                (Some(_), None) => return false,
                (Some(cv), Some(rv)) => {
                    let (Some(cb), Some(rb)) = (cv.as_bool(), rv.as_bool()) else {
                        return false;
                    };
                    if cb != rb {
                        return false;
                    }
                }
            }

            handled_keys.insert("frame");
            match (cached.filters.get("frame"), requested.filters.get("frame")) {
                (None, None) => {}
                (None, Some(rv)) => {
                    if rv.as_u64().is_none() {
                        return false;
                    }
                }
                (Some(_), None) => return false,
                (Some(cv), Some(rv)) => {
                    let (Some(cf), Some(rf)) = (cv.as_u64(), rv.as_u64()) else {
                        return false;
                    };
                    if cf != rf {
                        return false;
                    }
                }
            }

            handled_keys.insert("track");
            handled_keys.insert("relative_orbit");
            let Ok(c_track) = nisar_effective_track(&cached.filters) else {
                return false;
            };
            let Ok(r_track) = nisar_effective_track(&requested.filters) else {
                return false;
            };
            if c_track.is_some() && c_track != r_track {
                return false;
            }
        }
        CatalogDatasetFamily::Alos2 => {
            for key in ["beam_mode", "flight_direction", "look_direction"] {
                handled_keys.insert(key);
                match (cached.filters.get(key), requested.filters.get(key)) {
                    (None, None) => {}
                    (None, Some(rv)) => {
                        if rv.as_str().is_none() {
                            return false;
                        }
                    }
                    (Some(_), None) => return false,
                    (Some(cv), Some(rv)) => {
                        let (Some(cs), Some(rs)) = (cv.as_str(), rv.as_str()) else {
                            return false;
                        };
                        if !cs.trim().eq_ignore_ascii_case(rs.trim()) {
                            return false;
                        }
                    }
                }
            }

            for key in ["path", "frame"] {
                handled_keys.insert(key);
                match (cached.filters.get(key), requested.filters.get(key)) {
                    (None, None) => {}
                    (None, Some(rv)) => {
                        if rv.as_u64().is_none() {
                            return false;
                        }
                    }
                    (Some(_), None) => return false,
                    (Some(cv), Some(rv)) => {
                        let (Some(cn), Some(rn)) = (cv.as_u64(), rv.as_u64()) else {
                            return false;
                        };
                        if cn != rn {
                            return false;
                        }
                    }
                }
            }

            handled_keys.insert("polarizations");
            match (
                cached.filters.get("polarizations"),
                requested.filters.get("polarizations"),
            ) {
                (None, None) => {}
                (None, Some(rv)) => {
                    if parse_alos2_polarizations(rv).is_err() {
                        return false;
                    }
                }
                (Some(_), None) => return false,
                (Some(cv), Some(rv)) => {
                    let Ok(c_pols) = parse_alos2_polarizations(cv) else {
                        return false;
                    };
                    let Ok(r_pols) = parse_alos2_polarizations(rv) else {
                        return false;
                    };
                    if c_pols != r_pols {
                        return false;
                    }
                }
            }
        }
        CatalogDatasetFamily::DatetimeOnly => {}
    }

    // 3. Any un-whitelisted filter key MUST match identically on both sides.
    for key in cached.filters.keys().chain(requested.filters.keys()) {
        if handled_keys.contains(key.as_str()) {
            continue;
        }
        if cached.filters.get(key) != requested.filters.get(key) {
            return false;
        }
    }

    true
}

fn catalog_datetime_end_is_exclusive(family: CatalogDatasetFamily, provider_id: &str) -> bool {
    matches!(
        family,
        CatalogDatasetFamily::Nisar | CatalogDatasetFamily::Alos2
    ) || provider_id
        .trim()
        .eq_ignore_ascii_case("copernicus.dataspace.odata")
        || provider_id.trim().eq_ignore_ascii_case("usgs.eros.m2m")
}

/// Filters a validated cached typed-catalogue superset batch locally for `requested`.
/// Returns `Ok(None)` if `cached` is invalid or does not fail-closed contain `requested`.
/// Otherwise returns `Ok(Some((filtered_batch, total_matched_before_limit)))`.
pub fn filter_catalog_batch_for_subset(
    cached: &FrozenSearchBatch,
    requested: &CatalogSearchQuery,
) -> ProviderResult<Option<(FrozenSearchBatch, u64)>> {
    cached
        .validate()
        .map_err(|reason| cache_error("CATALOG_CACHE_BATCH_INVALID", "目录缓存批次无效", reason))?;
    let cached_query: CatalogSearchQuery =
        serde_json::from_value(Value::Object(cached.query.clone())).map_err(|_| {
            cache_error(
                "CATALOG_CACHE_BATCH_INVALID",
                "目录缓存批次查询无效",
                "query",
            )
        })?;
    if !catalog_query_superset_contains(&cached_query, requested) {
        return Ok(None);
    }

    let family = catalog_dataset_family(&requested.logical_dataset);
    let datetime_window = match requested.filters.get("datetime") {
        Some(val) => {
            let Ok(window) = parse_catalog_datetime_window(val) else {
                return Ok(None);
            };
            Some(window)
        }
        None => None,
    };

    let cloud_limit = match requested.filters.get("cloud_cover_lte") {
        Some(val) => {
            let Ok(limit) = parse_cloud_cover_lte(val) else {
                return Ok(None);
            };
            Some(limit)
        }
        None => None,
    };
    let spacecraft_set = match requested.filters.get("spacecraft") {
        Some(val) => {
            let Ok(set) = parse_unique_string_list(val) else {
                return Ok(None);
            };
            Some(set)
        }
        None => None,
    };
    let processing_levels_set = match requested.filters.get("processing_levels") {
        Some(val) => {
            let Ok(set) = parse_unique_string_list(val) else {
                return Ok(None);
            };
            Some(set)
        }
        None => None,
    };
    let product_type_set = match requested.filters.get("product_type") {
        Some(val) => {
            let Ok(set) = parse_product_type_set(val) else {
                return Ok(None);
            };
            Some(set)
        }
        None => None,
    };
    let nisar_track = if family == CatalogDatasetFamily::Nisar {
        let Ok(track) = nisar_effective_track(&requested.filters) else {
            return Ok(None);
        };
        track
    } else {
        None
    };
    let alos2_pols = if family == CatalogDatasetFamily::Alos2 {
        match requested.filters.get("polarizations") {
            Some(val) => {
                let Ok(pols) = parse_alos2_polarizations(val) else {
                    return Ok(None);
                };
                Some(pols)
            }
            None => None,
        }
    } else {
        None
    };

    let mut filtered = Vec::with_capacity(cached.candidates.len());
    for candidate in &cached.candidates {
        if let Some((start, end)) = datetime_window {
            let Some(acq) = candidate
                .acquisition_datetime
                .as_deref()
                .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
                .map(|value| value.with_timezone(&Utc))
            else {
                continue;
            };
            let outside_end = if catalog_datetime_end_is_exclusive(family, &requested.provider_id) {
                acq >= end
            } else {
                acq > end
            };
            if acq < start || outside_end {
                continue;
            }
        }

        match family {
            CatalogDatasetFamily::Sentinel2
            | CatalogDatasetFamily::Sentinel3
            | CatalogDatasetFamily::LandsatC2L2
            | CatalogDatasetFamily::Hls => {
                let Some(props) = candidate_properties(candidate) else {
                    continue;
                };
                if let Some(max_cloud) = cloud_limit {
                    let Some(actual_cloud) = props
                        .get("cloud_cover")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite())
                    else {
                        continue;
                    };
                    if actual_cloud > max_cloud {
                        continue;
                    }
                }
                if let Some(expected_spacecraft) = &spacecraft_set {
                    let matched = match family {
                        CatalogDatasetFamily::LandsatC2L2 => props
                            .get("spacecraft")
                            .and_then(Value::as_str)
                            .map(|s| s.trim().to_ascii_lowercase())
                            .is_some_and(|s| expected_spacecraft.contains(&s)),
                        CatalogDatasetFamily::Hls => props
                            .get("platform")
                            .and_then(Value::as_str)
                            .map(|s| s.trim().to_ascii_lowercase())
                            .is_some_and(|s| expected_spacecraft.contains(&s)),
                        CatalogDatasetFamily::Sentinel2 => {
                            expected_spacecraft.iter().any(|token| {
                                sentinel2_spacecraft_prefix(token).is_some_and(|prefix| {
                                    candidate.display_name.starts_with(prefix)
                                })
                            })
                        }
                        CatalogDatasetFamily::Sentinel3 => {
                            expected_spacecraft.iter().any(|token| {
                                sentinel3_spacecraft_prefix(token).is_some_and(|prefix| {
                                    candidate.display_name.starts_with(prefix)
                                })
                            })
                        }
                        _ => false,
                    };
                    if !matched {
                        continue;
                    }
                }
                if family == CatalogDatasetFamily::LandsatC2L2 {
                    if let Some(expected_levels) = &processing_levels_set {
                        let matched = props
                            .get("processing_level")
                            .and_then(Value::as_str)
                            .map(|s| s.trim().to_ascii_lowercase())
                            .is_some_and(|s| expected_levels.contains(&s));
                        if !matched {
                            continue;
                        }
                    }
                }
                if matches!(
                    family,
                    CatalogDatasetFamily::Sentinel2 | CatalogDatasetFamily::Sentinel3
                ) {
                    if let Some(expected_types) = &product_type_set {
                        let matched = props
                            .get("product_type")
                            .and_then(Value::as_str)
                            .map(|s| s.trim().to_ascii_uppercase())
                            .is_some_and(|s| expected_types.contains(&s));
                        if !matched {
                            continue;
                        }
                    }
                }
            }
            CatalogDatasetFamily::Nisar => {
                let Some(props) = candidate_properties(candidate) else {
                    continue;
                };
                let mut ok = true;
                for key in [
                    "production_configuration",
                    "frame_coverage",
                    "frequency_a_polarization",
                    "frequency_b_polarization",
                    "range_bandwidth",
                    "flight_direction",
                    "look_direction",
                ] {
                    if let Some(expected) = requested.filters.get(key).and_then(Value::as_str) {
                        if !props
                            .get(key)
                            .and_then(Value::as_str)
                            .is_some_and(|actual| {
                                actual.trim().eq_ignore_ascii_case(expected.trim())
                            })
                        {
                            ok = false;
                            break;
                        }
                    }
                }
                if !ok {
                    continue;
                }
                if let Some(expected) = requested
                    .filters
                    .get("joint_observation")
                    .and_then(Value::as_bool)
                {
                    if props.get("joint_observation").and_then(Value::as_bool) != Some(expected) {
                        continue;
                    }
                }
                if let Some(expected) = requested.filters.get("frame").and_then(Value::as_u64) {
                    if props.get("frame").and_then(Value::as_u64) != Some(expected) {
                        continue;
                    }
                }
                if let Some(expected) = nisar_track {
                    let prop_match = if requested.filters.contains_key("track") {
                        props
                            .get("track")
                            .and_then(Value::as_u64)
                            .or_else(|| props.get("relative_orbit").and_then(Value::as_u64))
                            == Some(expected)
                    } else {
                        props
                            .get("relative_orbit")
                            .and_then(Value::as_u64)
                            .or_else(|| props.get("track").and_then(Value::as_u64))
                            == Some(expected)
                    };
                    if !prop_match {
                        continue;
                    }
                }
            }
            CatalogDatasetFamily::Alos2 => {
                let Some(props) = candidate_properties(candidate) else {
                    continue;
                };
                let mut ok = true;
                for key in ["beam_mode", "flight_direction", "look_direction"] {
                    if let Some(expected) = requested.filters.get(key).and_then(Value::as_str) {
                        if !props
                            .get(key)
                            .and_then(Value::as_str)
                            .is_some_and(|actual| {
                                actual.trim().eq_ignore_ascii_case(expected.trim())
                            })
                        {
                            ok = false;
                            break;
                        }
                    }
                }
                if !ok {
                    continue;
                }
                for key in ["path", "frame"] {
                    if let Some(expected) = requested.filters.get(key).and_then(Value::as_u64) {
                        if props.get(key).and_then(Value::as_u64) != Some(expected) {
                            ok = false;
                            break;
                        }
                    }
                }
                if !ok {
                    continue;
                }
                if let Some(expected_pols) = &alos2_pols {
                    let Some(actual_pols) = props
                        .get("polarizations")
                        .and_then(|val| parse_alos2_polarizations(val).ok())
                    else {
                        continue;
                    };
                    if &actual_pols != expected_pols {
                        continue;
                    }
                }
            }
            CatalogDatasetFamily::DatetimeOnly => {}
        }

        filtered.push(candidate.clone());
    }

    let matched_count = u64::try_from(filtered.len()).unwrap_or(u64::MAX);
    if let Some(limit) = requested.result_limit {
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        filtered.truncate(limit);
    }

    let mut out = cached.clone();
    out.candidates = filtered;
    Ok(Some((out, matched_count)))
}

#[cfg(test)]
mod route_generation_tests {
    use super::*;

    fn legacy_query(dataset: &str) -> SarSearchQuery {
        serde_json::from_value(serde_json::json!({
            "provider": "ASF",
            "dataset": dataset,
            "start": "1995-01-01T00:00:00Z",
            "end": "2000-12-31T23:59:59Z",
            "max_results": 250,
            "aoi_geojson": {
                "type": "Polygon",
                "coordinates": [[
                    [-147.82, 64.78], [-147.52, 64.78], [-147.52, 64.88],
                    [-147.82, 64.88], [-147.82, 64.78]
                ]]
            }
        }))
        .expect("valid legacy SAR query")
    }

    /// The restricted missions moved from the anonymous `/param` route to
    /// authenticated CMR (2026-10-31). Their caches — which under the old
    /// route could only ever hold an anonymous zero-row answer frozen as
    /// complete — must be re-keyed, so a stored pre-fix row can never satisfy
    /// `decide_sar_search_cache` for the new route. All other datasets keep
    /// their generation-1 keys so unrelated caches stay valid.
    #[test]
    fn restricted_missions_are_rekeyed_and_other_datasets_keep_their_keys() {
        for dataset in [
            "ERS",
            "JERS-1",
            "RADARSAT-1",
            "SENTINEL-1",
            " jers-1 ",
            " sentinel-1 ",
        ] {
            let query = legacy_query(dataset);
            let current = sar_search_cache_key(&query).expect("current route-2 key");
            let pre_cmr = cache_key_with_route(&query, 1).expect("route-1 key");
            assert_ne!(
                current, pre_cmr,
                "{dataset}: route-2 migration must change the cache key"
            );
        }

        for control in ["SEASAT", "ALOS PALSAR", "NISAR"] {
            let query = legacy_query(control);
            let current = sar_search_cache_key(&query).expect("control key");
            let generation_one = cache_key_with_route(&query, 1).expect("generation-1 key");
            assert_eq!(
                current, generation_one,
                "{control}: an unaffected dataset must keep its generation-1 key"
            );
        }
    }

    /// The store caches SAR batches by `cache_key` (see
    /// `TaskStore::load_sar_cache_decision`: `WHERE cache_key = ?1`). A row
    /// the pre-fix route wrote carries the route-1 key; the updated route
    /// computes the route-2 key, so the lookup misses and a fresh provider
    /// search runs. This test proves the two keys differ — the exact condition
    /// that makes the stored row invisible to the new route.
    #[test]
    fn a_pre_cmr_cache_row_key_never_matches_the_authenticated_route_key() {
        for dataset in ["ERS", "JERS-1", "RADARSAT-1", "SENTINEL-1"] {
            let query = legacy_query(dataset);
            let authenticated_route_key =
                sar_search_cache_key(&query).expect("authenticated route key");
            let pre_cmr_route_key = cache_key_with_route(&query, 1).expect("pre-cmr route key");
            assert_ne!(
                authenticated_route_key, pre_cmr_route_key,
                "{dataset}: a pre-fix route-1 cache row must not match"
            );
        }
    }

    #[test]
    fn nisar_dual_tier_rekeys_typed_catalog_cache_and_rejects_old_superset() {
        let aoi: Map<String, Value> = serde_json::from_value(serde_json::json!({
            "type": "Polygon",
            "coordinates": [[
                [91.2, 30.5], [93.0, 30.5], [93.0, 32.1], [91.2, 32.1], [91.2, 30.5]
            ]]
        }))
        .expect("valid polygon");
        let make_catalog_query =
            |logical_dataset: &str, provider_id: &str, collection_id: &str| CatalogSearchQuery {
                logical_dataset: logical_dataset.to_owned(),
                provider_id: provider_id.to_owned(),
                native_collection_id: collection_id.to_owned(),
                aoi_geojson: Some(aoi.clone()),
                cursor: None,
                result_limit: Some(50),
                filters: Map::from_iter([(
                    "datetime".to_owned(),
                    Value::String("2026-12-08T00:00:00Z/2026-12-23T23:59:59Z".to_owned()),
                )]),
            };

        let exhausted_empty_stats = FrozenSearchStats {
            matched_count: Some(0),
            fetched_record_count: Some(0),
            mapped_record_count: Some(0),
            provider_returned_count: 0,
            frozen_candidate_count: 0,
            truncated: false,
            source_attempts: vec![],
            source: "TYPED_CATALOG".to_owned(),
        };

        for (logical_dataset, collection_id) in [
            ("sar.nisar.l.rslc.provisional.v1", "C2853145197-ASF"),
            ("sar.nisar.l.rslc.validated.v1", "C3622236985-ASF"),
        ] {
            let query = make_catalog_query(logical_dataset, "asf.nasa.earthdata", collection_id);
            let old_key = catalog_search_cache_key_with_route(&query, 1).expect("route-1 key");
            let new_key = catalog_search_cache_key(&query).expect("route-2 key");
            assert_ne!(
                new_key, old_key,
                "{logical_dataset}: dual-tier expansion must re-key typed catalog cache"
            );
            assert!(
                !is_complete_catalog_superset(
                    &query,
                    &old_key,
                    Some(&exhausted_empty_stats),
                    0,
                    true,
                ),
                "{logical_dataset}: old provisional-only cache row must not satisfy superset reuse"
            );
            assert!(
                is_complete_catalog_superset(
                    &query,
                    &new_key,
                    Some(&exhausted_empty_stats),
                    0,
                    true,
                ),
                "{logical_dataset}: new route-2 cache row must satisfy superset reuse"
            );
        }

        // Non-NISAR typed catalog datasets keep their exact route-1 cache keys untouched.
        for (logical_dataset, provider_id, collection_id) in [
            (
                "sar.alos-2.palsar-2.scansar.l1.1.v1",
                "asf.nasa.earthdata",
                "C3315903479-ASF",
            ),
            (
                "sar.opera.s1.disp.v1",
                "asf.nasa.earthdata",
                "C3294057315-ASF",
            ),
            ("optical.sentinel-2.l2a.v1", "cdse.copernicus", "SENTINEL-2"),
        ] {
            let query = make_catalog_query(logical_dataset, provider_id, collection_id);
            assert_eq!(
                catalog_search_cache_key(&query).expect("current key"),
                catalog_search_cache_key_with_route(&query, 1).expect("route-1 key"),
                "{logical_dataset}: non-NISAR cache keys must stay unchanged"
            );
        }
    }
}

#[cfg(test)]
mod superset_cache_tests {
    use super::*;
    use crate::SnapshotItem;
    use serde_json::json;

    fn sample_polygon() -> Map<String, Value> {
        json!({
            "type": "Polygon",
            "coordinates": [[[110.0, 30.0], [111.0, 30.0], [111.0, 31.0], [110.0, 31.0], [110.0, 30.0]]]
        })
        .as_object()
        .unwrap()
        .clone()
    }

    fn other_polygon() -> Map<String, Value> {
        json!({
            "type": "Polygon",
            "coordinates": [[[112.0, 32.0], [113.0, 32.0], [113.0, 33.0], [112.0, 33.0], [112.0, 32.0]]]
        })
        .as_object()
        .unwrap()
        .clone()
    }

    fn sar_stats(matched_count: Option<u64>, returned: u64, truncated: bool) -> FrozenSearchStats {
        FrozenSearchStats {
            matched_count,
            fetched_record_count: Some(returned),
            mapped_record_count: Some(returned),
            provider_returned_count: returned,
            frozen_candidate_count: returned,
            truncated,
            source: "ASF".to_owned(),
            source_attempts: vec![],
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn sar_item(
        id: &str,
        acquired: &str,
        platform: Option<&str>,
        level: Option<&str>,
        beam: Option<&str>,
        pol: Option<&str>,
        flight: Option<&str>,
        track: Option<i64>,
        frame: Option<i64>,
    ) -> SnapshotItem {
        let mut metadata = Map::new();
        if let Some(v) = platform {
            metadata.insert("platform".to_owned(), json!(v));
        }
        if let Some(v) = level {
            metadata.insert("processing_level".to_owned(), json!(v));
        }
        if let Some(v) = beam {
            metadata.insert("beam_mode".to_owned(), json!(v));
        }
        if let Some(v) = pol {
            metadata.insert("polarization".to_owned(), json!(v));
        }
        if let Some(v) = flight {
            metadata.insert("flight_direction".to_owned(), json!(v));
        }
        if let Some(v) = track {
            metadata.insert("relative_orbit".to_owned(), json!(v));
        }
        if let Some(v) = frame {
            metadata.insert("frame".to_owned(), json!(v));
        }
        SnapshotItem {
            item_id: id.to_owned(),
            provider_id: "asf.catalog".to_owned(),
            display_name: id.to_owned(),
            acquisition_datetime: Some(acquired.to_owned()),
            footprint_geojson: None,
            metadata,
            payload: Map::new(),
            asset_access: None,
            execution_policy: None,
        }
    }

    fn catalog_item(id: &str, display_name: &str, acquired: &str, props: Value) -> SnapshotItem {
        let mut metadata = Map::new();
        metadata.insert("properties".to_owned(), props);
        SnapshotItem {
            item_id: id.to_owned(),
            provider_id: "copernicus.dataspace.odata".to_owned(),
            display_name: display_name.to_owned(),
            acquisition_datetime: Some(acquired.to_owned()),
            footprint_geojson: None,
            metadata,
            payload: Map::new(),
            asset_access: None,
            execution_policy: None,
        }
    }

    #[test]
    fn completeness_rejects_capped_truncated_lossy_missing_stats_and_old_route() {
        let sar_q: SarSearchQuery = serde_json::from_value(json!({
            "provider": "ASF",
            "dataset": "SENTINEL-1",
            "start": "2026-01-01",
            "end": "2026-02-01",
            "max_results": 50,
            "aoi_geojson": sample_polygon(),
        }))
        .unwrap();
        let sar_key = sar_search_cache_key(&sar_q).unwrap();

        // Eligible: 10 < 50 with matching stats.
        assert!(is_complete_sar_superset(
            &sar_q,
            &sar_key,
            Some(&sar_stats(Some(10), 10, false)),
            10,
            true,
        ));
        // Eligible even at limit when matched_count proves exhaustion.
        assert!(is_complete_sar_superset(
            &sar_q,
            &sar_key,
            Some(&sar_stats(Some(50), 50, false)),
            50,
            true,
        ));
        // Rejected: capped at max_results without matched_count exhaustion proof.
        assert!(!is_complete_sar_superset(
            &sar_q,
            &sar_key,
            Some(&sar_stats(None, 50, false)),
            50,
            true,
        ));
        // Rejected: complete flag false.
        assert!(!is_complete_sar_superset(
            &sar_q,
            &sar_key,
            Some(&sar_stats(Some(10), 10, false)),
            10,
            false,
        ));
        // Rejected: stats missing.
        assert!(!is_complete_sar_superset(&sar_q, &sar_key, None, 10, true));
        // Rejected: truncated flag true.
        assert!(!is_complete_sar_superset(
            &sar_q,
            &sar_key,
            Some(&sar_stats(Some(10), 10, true)),
            10,
            true,
        ));
        // Rejected: mapping loss.
        let mut lossy = sar_stats(None, 5, false);
        lossy.fetched_record_count = Some(6);
        lossy.mapped_record_count = Some(5);
        assert!(!is_complete_sar_superset(
            &sar_q,
            &sar_key,
            Some(&lossy),
            5,
            true
        ));
        // Rejected: pre-CMR route-1 key for SENTINEL-1.
        let route1_key = cache_key_with_route(&sar_q, 1).expect("route-1 key");
        assert!(!is_complete_sar_superset(
            &sar_q,
            &route1_key,
            Some(&sar_stats(Some(10), 10, false)),
            10,
            true,
        ));

        // Catalogue completeness check rejects capped complete=1, cursor, and safety cap.
        let cat_q: CatalogSearchQuery = serde_json::from_value(json!({
            "logical_dataset": "optical.sentinel-2.l2a",
            "provider_id": "copernicus.dataspace.odata",
            "native_collection_id": "SENTINEL-2",
            "aoi_geojson": sample_polygon(),
            "cursor": null,
            "result_limit": 50,
            "filters": {
                "datetime": {"start": "2026-01-01T00:00:00Z", "end": "2026-02-01T00:00:00Z"}
            }
        }))
        .unwrap();
        let cat_key = catalog_search_cache_key(&cat_q).unwrap();
        assert!(!is_complete_catalog_superset(
            &cat_q,
            &cat_key,
            Some(&sar_stats(None, 50, false)),
            50,
            true,
        ));
        assert!(is_complete_catalog_superset(
            &cat_q,
            &cat_key,
            Some(&sar_stats(None, 12, false)),
            12,
            true,
        ));
        let mut cursor_q = cat_q.clone();
        cursor_q.cursor = Some("page=2".to_owned());
        let cursor_key = catalog_search_cache_key(&cursor_q).unwrap();
        assert!(!is_complete_catalog_superset(
            &cursor_q,
            &cursor_key,
            Some(&sar_stats(Some(5), 5, false)),
            5,
            true,
        ));

        let all_q: CatalogSearchQuery = serde_json::from_value(json!({
            "logical_dataset": "optical.sentinel-2.l2a",
            "provider_id": "copernicus.dataspace.odata",
            "native_collection_id": "SENTINEL-2",
            "aoi_geojson": sample_polygon(),
            "cursor": null,
            "result_limit": null,
            "filters": {}
        }))
        .unwrap();
        let all_key = catalog_search_cache_key(&all_q).unwrap();
        assert!(!is_complete_catalog_superset(
            &all_q,
            &all_key,
            Some(&sar_stats(None, SEARCH_SAFETY_CAP, false)),
            SEARCH_SAFETY_CAP as usize,
            true,
        ));
    }

    #[test]
    fn sar_superset_filters_narrows_and_enforces_sar_reg_004_and_006() {
        let wide: SarSearchQuery = serde_json::from_value(json!({
            "provider": "ASF",
            "dataset": "SENTINEL-1",
            "beam_modes": ["IW", "SM"],
            "polarizations": ["VV+VH"],
            "start": "2026-01-01",
            "end": "2026-01-31",
            "max_results": 250,
            "aoi_geojson": sample_polygon(),
        }))
        .unwrap();

        let batch = FrozenSearchBatch {
            schema_version: 1,
            batch_id: "sar-wide".to_owned(),
            provider_id: "asf.catalog".to_owned(),
            created_at: "2026-02-01T00:00:00Z".to_owned(),
            aoi_name: "Test".to_owned(),
            aoi_geojson: Some(sample_polygon()),
            query: serde_json::to_value(&wide)
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
            search_stats: Some(sar_stats(Some(4), 4, false)),
            candidates: vec![
                sar_item(
                    "S1A-MATCH-IW",
                    "2026-01-10T10:00:00Z",
                    Some("Sentinel-1A"),
                    Some("SLC"),
                    Some("IW"),
                    Some("DV"),
                    Some("ASCENDING"),
                    Some(40),
                    Some(97),
                ),
                sar_item(
                    "S1B-MATCH-S3",
                    "2026-01-12T10:00:00Z",
                    Some("Sentinel-1B"),
                    Some("SLC"),
                    Some("S3"),
                    Some("VV-VH"),
                    Some("ASCENDING"),
                    Some(41),
                    Some(98),
                ),
                // SAR-REG-006: missing flight_direction must be excluded when flight_direction is requested.
                sar_item(
                    "S1B-MISSING-DIR",
                    "2026-01-14T10:00:00Z",
                    Some("Sentinel-1B"),
                    Some("SLC"),
                    Some("IW"),
                    Some("VV+VH"),
                    None,
                    Some(40),
                    Some(97),
                ),
                // Out of narrow date range.
                sar_item(
                    "S1A-OUT-OF-DATE",
                    "2026-01-25T10:00:00Z",
                    Some("Sentinel-1A"),
                    Some("SLC"),
                    Some("IW"),
                    Some("VV+VH"),
                    Some("ASCENDING"),
                    Some(40),
                    Some(97),
                ),
            ],
        };

        // SM expands to S1..S6, polarization VV_VH normalizes to VV+VH, track_range/frame_range match.
        let narrow_sm: SarSearchQuery = serde_json::from_value(json!({
            "provider": "ASF",
            "dataset": "SENTINEL-1",
            "platforms": ["Sentinel-1B"],
            "processing_levels": ["SLC"],
            "beam_modes": ["S3"],
            "polarizations": ["VV_VH"],
            "flight_direction": "ASCENDING",
            "track_range": {"start": "40", "end": "42"},
            "frame_range": {"start": "95", "end": "100"},
            "start": "2026-01-05",
            "end": "2026-01-20",
            "max_results": 10,
            "aoi_geojson": sample_polygon(),
        }))
        .unwrap();
        let (filtered, matched) = filter_sar_batch_for_subset(&batch, &narrow_sm)
            .unwrap()
            .expect("narrow SM subset reuses wide SENTINEL-1 superset");
        assert_eq!(matched, 1);
        assert_eq!(filtered.candidates.len(), 1);
        assert_eq!(filtered.candidates[0].item_id, "S1B-MATCH-S3");

        // Excluding missing flight_direction (SAR-REG-006) while matching ASCENDING.
        let narrow_dir: SarSearchQuery = serde_json::from_value(json!({
            "provider": "ASF",
            "dataset": "SENTINEL-1",
            "beam_modes": ["IW"],
            "polarizations": ["VV+VH"],
            "flight_direction": "ASCENDING",
            "start": "2026-01-01",
            "end": "2026-01-20",
            "max_results": 1,
            "aoi_geojson": sample_polygon(),
        }))
        .unwrap();
        let (filtered, matched) = filter_sar_batch_for_subset(&batch, &narrow_dir)
            .unwrap()
            .unwrap();
        assert_eq!(matched, 1);
        assert_eq!(filtered.candidates[0].item_id, "S1A-MATCH-IW");

        // Negative: different AOI must miss.
        let mut wrong_aoi = narrow_sm.clone();
        wrong_aoi.aoi_geojson = Some(other_polygon());
        assert!(!sar_query_superset_contains(&wide, &wrong_aoi));

        // Negative: SAR-REG-004 broad "GRD" must NOT reuse or be reused by "GRD_HD".
        let mut wide_grd = wide.clone();
        wide_grd.processing_levels = vec!["GRD".to_owned()];
        let mut narrow_grd_hd = wide.clone();
        narrow_grd_hd.processing_levels = vec!["GRD_HD".to_owned()];
        assert!(!sar_query_superset_contains(&wide_grd, &narrow_grd_hd));
        assert!(!sar_query_superset_contains(&narrow_grd_hd, &wide_grd));

        // Negative: conflicting relative_orbit vs path fails closed.
        let mut bad_track = narrow_sm.clone();
        bad_track.track_range = None;
        bad_track.relative_orbit = Some(40);
        bad_track.path = Some(41);
        assert!(!sar_query_superset_contains(&wide, &bad_track));
    }

    #[test]
    fn catalogue_superset_filters_optical_nisar_alos2_and_rejects_unsafe_cases() {
        // 1. Sentinel-2 L2A: datetime + cloud_cover_lte + spacecraft (via display_name prefix).
        let s2_wide: CatalogSearchQuery = serde_json::from_value(json!({
            "logical_dataset": "optical.sentinel-2.l2a",
            "provider_id": "copernicus.dataspace.odata",
            "native_collection_id": "SENTINEL-2",
            "aoi_geojson": sample_polygon(),
            "cursor": null,
            "result_limit": 250,
            "filters": {
                "datetime": {"start": "2026-05-01T00:00:00Z", "end": "2026-06-01T00:00:00Z"},
                "cloud_cover_lte": 80.0,
                "product_type": "S2MSI2A"
            }
        }))
        .unwrap();
        let s2_batch = FrozenSearchBatch {
            schema_version: 1,
            batch_id: "s2-wide".to_owned(),
            provider_id: "copernicus.dataspace.odata".to_owned(),
            created_at: "2026-06-02T00:00:00Z".to_owned(),
            aoi_name: "AOI".to_owned(),
            aoi_geojson: Some(sample_polygon()),
            query: serde_json::to_value(&s2_wide)
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
            search_stats: Some(sar_stats(Some(3), 3, false)),
            candidates: vec![
                catalog_item(
                    "s2a-ok",
                    "S2A_MSIL2A_20260510T020000_N0510",
                    "2026-05-10T02:00:00Z",
                    json!({"product_type": "S2MSI2A", "cloud_cover": 12.5}),
                ),
                catalog_item(
                    "s2b-ok",
                    "S2B_MSIL2A_20260512T020000_N0510",
                    "2026-05-12T02:00:00Z",
                    json!({"product_type": "S2MSI2A", "cloud_cover": 15.0}),
                ),
                catalog_item(
                    "s2a-cloudy",
                    "S2A_MSIL2A_20260515T020000_N0510",
                    "2026-05-15T02:00:00Z",
                    json!({"product_type": "S2MSI2A", "cloud_cover": 45.0}),
                ),
            ],
        };
        let s2_narrow: CatalogSearchQuery = serde_json::from_value(json!({
            "logical_dataset": "optical.sentinel-2.l2a",
            "provider_id": "copernicus.dataspace.odata",
            "native_collection_id": "SENTINEL-2",
            "aoi_geojson": sample_polygon(),
            "cursor": null,
            "result_limit": 250,
            "filters": {
                "datetime": {"start": "2026-05-05T00:00:00Z", "end": "2026-05-20T00:00:00Z"},
                "cloud_cover_lte": 25.0,
                "spacecraft": ["sentinel_2a"],
                "product_type": "S2MSI2A"
            }
        }))
        .unwrap();
        let (filtered, matched) = filter_catalog_batch_for_subset(&s2_batch, &s2_narrow)
            .unwrap()
            .unwrap();
        assert_eq!(matched, 1);
        assert_eq!(filtered.candidates[0].item_id, "s2a-ok");

        // Negative: widening cloud_cover_lte or removing it must fail closed.
        let mut s2_unbounded_cloud = s2_narrow.clone();
        s2_unbounded_cloud.filters.remove("cloud_cover_lte");
        assert!(!catalog_query_superset_contains(
            &s2_wide,
            &s2_unbounded_cloud
        ));

        // 2. Sentinel-3 null cloud_cover exclusion & cloud_cover=100 vs absent check.
        let mut s3_no_cloud: CatalogSearchQuery = serde_json::from_value(json!({
            "logical_dataset": "optical.sentinel-3.standard",
            "provider_id": "copernicus.dataspace.odata",
            "native_collection_id": "SENTINEL-3",
            "aoi_geojson": sample_polygon(),
            "cursor": null,
            "result_limit": 250,
            "filters": {
                "datetime": {"start": "2026-05-01T00:00:00Z", "end": "2026-06-01T00:00:00Z"},
                "product_type": "SR_2_LAN___"
            }
        }))
        .unwrap();
        let s3_batch = FrozenSearchBatch {
            schema_version: 1,
            batch_id: "s3-wide".to_owned(),
            provider_id: "copernicus.dataspace.odata".to_owned(),
            created_at: "2026-06-02T00:00:00Z".to_owned(),
            aoi_name: "AOI".to_owned(),
            aoi_geojson: Some(sample_polygon()),
            query: serde_json::to_value(&s3_no_cloud)
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
            search_stats: Some(sar_stats(Some(1), 1, false)),
            candidates: vec![catalog_item(
                "s3a-sral",
                "S3A_SR_2_LAN____20260510T020000",
                "2026-05-10T02:00:00Z",
                json!({"product_type": "SR_2_LAN___", "cloud_cover": null}),
            )],
        };
        let mut s3_with_cloud = s3_no_cloud.clone();
        s3_with_cloud
            .filters
            .insert("cloud_cover_lte".to_owned(), json!(100.0));
        let (filtered, matched) = filter_catalog_batch_for_subset(&s3_batch, &s3_with_cloud)
            .unwrap()
            .unwrap();
        assert_eq!(
            matched, 0,
            "null cloud_cover must be excluded when cloud_cover_lte is set"
        );
        assert!(filtered.candidates.is_empty());

        // Cached cloud_cover_lte=100 MUST NOT satisfy absent cloud_cover_lte.
        s3_no_cloud.filters.remove("cloud_cover_lte");
        assert!(!catalog_query_superset_contains(
            &s3_with_cloud,
            &s3_no_cloud
        ));

        // 3. ALOS-2 exact polarization set equality & NISAR track/relative_orbit alias.
        let alos_wide: CatalogSearchQuery = serde_json::from_value(json!({
            "logical_dataset": "sar.alos-2.palsar-2.scansar.l1.1.v1",
            "provider_id": "asf.nasa.earthdata",
            "native_collection_id": "ALOS2-L1.1",
            "aoi_geojson": sample_polygon(),
            "cursor": null,
            "result_limit": 250,
            "filters": {
                "polarizations": ["HH", "HV"]
            }
        }))
        .unwrap();
        let mut alos_hh_only = alos_wide.clone();
        alos_hh_only
            .filters
            .insert("polarizations".to_owned(), json!(["HH"]));
        assert!(!catalog_query_superset_contains(&alos_wide, &alos_hh_only));

        // Unknown filter mismatch fails closed.
        let mut nisar_l: CatalogSearchQuery = serde_json::from_value(json!({
            "logical_dataset": "sar.nisar.l.rslc.provisional.v1",
            "provider_id": "asf.nasa.earthdata",
            "native_collection_id": "C2853145197-ASF",
            "aoi_geojson": sample_polygon(),
            "cursor": null,
            "result_limit": 250,
            "filters": {
                "band": "L",
                "track": 42
            }
        }))
        .unwrap();
        let mut nisar_rel_orbit = nisar_l.clone();
        nisar_rel_orbit.filters.remove("track");
        nisar_rel_orbit
            .filters
            .insert("relative_orbit".to_owned(), json!(42));
        assert!(catalog_query_superset_contains(&nisar_l, &nisar_rel_orbit));
        nisar_l.filters.insert("band".to_owned(), json!("S"));
        assert!(!catalog_query_superset_contains(&nisar_l, &nisar_rel_orbit));

        // 4. HLS platform spacecraft + Landsat processing_levels filtering.
        let hls_wide: CatalogSearchQuery = serde_json::from_value(json!({
            "logical_dataset": "optical.hls.l30.v2",
            "provider_id": "microsoft.planetary-computer",
            "native_collection_id": "hls2-l30",
            "aoi_geojson": sample_polygon(),
            "cursor": null,
            "result_limit": 250,
            "filters": {
                "datetime": {"start": "2026-05-01T00:00:00Z", "end": "2026-06-01T00:00:00Z"},
                "spacecraft": ["landsat_8", "landsat_9"]
            }
        }))
        .unwrap();
        let mut hls_l8 = catalog_item(
            "hls-l8",
            "HLS.L30.T49RGP.2026130T020000.v2.0",
            "2026-05-10T02:00:00Z",
            json!({"platform": "landsat_8", "cloud_cover": 5.0}),
        );
        hls_l8.provider_id = "microsoft.planetary-computer".to_owned();
        let mut hls_l9 = catalog_item(
            "hls-l9",
            "HLS.L30.T49RGP.2026135T020000.v2.0",
            "2026-05-15T02:00:00Z",
            json!({"platform": "landsat_9", "cloud_cover": 8.0}),
        );
        hls_l9.provider_id = "microsoft.planetary-computer".to_owned();
        let hls_batch = FrozenSearchBatch {
            schema_version: 1,
            batch_id: "hls-wide".to_owned(),
            provider_id: "microsoft.planetary-computer".to_owned(),
            created_at: "2026-06-02T00:00:00Z".to_owned(),
            aoi_name: "AOI".to_owned(),
            aoi_geojson: Some(sample_polygon()),
            query: serde_json::to_value(&hls_wide)
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
            search_stats: Some(sar_stats(Some(2), 2, false)),
            candidates: vec![hls_l8, hls_l9],
        };
        let mut hls_l9 = hls_wide.clone();
        hls_l9
            .filters
            .insert("spacecraft".to_owned(), json!(["landsat_9"]));
        let (hls_filtered, hls_matched) = filter_catalog_batch_for_subset(&hls_batch, &hls_l9)
            .unwrap()
            .unwrap();
        assert_eq!(hls_matched, 1);
        assert_eq!(hls_filtered.candidates[0].item_id, "hls-l9");

        let landsat_wide: CatalogSearchQuery = serde_json::from_value(json!({
            "logical_dataset": "optical.landsat.c2.l2",
            "provider_id": "usgs.eros.m2m",
            "native_collection_id": "landsat_ot_c2_l2",
            "aoi_geojson": sample_polygon(),
            "cursor": null,
            "result_limit": 250,
            "filters": {
                "processing_levels": ["l2sp", "l2sr"],
                "spacecraft": ["landsat_8", "landsat_9"]
            }
        }))
        .unwrap();
        let mut ls_sp = catalog_item(
            "ls-l2sp",
            "LC09_L2SP",
            "2026-05-10T02:00:00Z",
            json!({"spacecraft": "landsat_9", "processing_level": "l2sp", "cloud_cover": 5.0}),
        );
        ls_sp.provider_id = "usgs.eros.m2m".to_owned();
        let mut ls_sr = catalog_item(
            "ls-l2sr",
            "LC08_L2SR",
            "2026-05-12T02:00:00Z",
            json!({"spacecraft": "landsat_8", "processing_level": "l2sr", "cloud_cover": 5.0}),
        );
        ls_sr.provider_id = "usgs.eros.m2m".to_owned();
        let landsat_batch = FrozenSearchBatch {
            schema_version: 1,
            batch_id: "landsat-wide".to_owned(),
            provider_id: "usgs.eros.m2m".to_owned(),
            created_at: "2026-06-02T00:00:00Z".to_owned(),
            aoi_name: "AOI".to_owned(),
            aoi_geojson: Some(sample_polygon()),
            query: serde_json::to_value(&landsat_wide)
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
            search_stats: Some(sar_stats(Some(2), 2, false)),
            candidates: vec![ls_sp, ls_sr],
        };
        let mut landsat_sp_only = landsat_wide.clone();
        landsat_sp_only
            .filters
            .insert("processing_levels".to_owned(), json!(["l2sp"]));
        let (ls_filtered, ls_matched) =
            filter_catalog_batch_for_subset(&landsat_batch, &landsat_sp_only)
                .unwrap()
                .unwrap();
        assert_eq!(ls_matched, 1);
        assert_eq!(ls_filtered.candidates[0].item_id, "ls-l2sp");

        // 5. Limit monotonicity: bounded cached result_limit never satisfies wider or ALL (`None`),
        // while ALL (`None`) satisfies bounded and narrower requests.
        let mut s2_limit_50 = s2_wide.clone();
        s2_limit_50.result_limit = Some(50);
        let mut s2_limit_100 = s2_wide.clone();
        s2_limit_100.result_limit = Some(100);
        let mut s2_limit_all = s2_wide.clone();
        s2_limit_all.result_limit = None;
        assert!(!catalog_query_superset_contains(
            &s2_limit_50,
            &s2_limit_100
        ));
        assert!(!catalog_query_superset_contains(
            &s2_limit_50,
            &s2_limit_all
        ));
        assert!(catalog_query_superset_contains(&s2_limit_all, &s2_limit_50));
        assert!(catalog_query_superset_contains(
            &s2_limit_all,
            &s2_limit_all
        ));
        assert!(catalog_query_superset_contains(&s2_limit_100, &s2_limit_50));

        // 6. SLC-BURST processing_levels: ["BURST"] <-> [] reuse + candidate matching (product_family/L1).
        let burst_unfiltered: SarSearchQuery = serde_json::from_value(json!({
            "provider": "ASF",
            "dataset": "SLC-BURST",
            "start": "2026-01-01",
            "end": "2026-01-31",
            "max_results": 500,
            "aoi_geojson": sample_polygon(),
        }))
        .unwrap();
        let mut burst_item = sar_item(
            "BURST-1",
            "2026-01-10T00:00:00Z",
            Some("Sentinel-1A"),
            Some("L1"),
            Some("IW"),
            Some("VV"),
            Some("ASCENDING"),
            Some(40),
            None,
        );
        burst_item
            .metadata
            .insert("product_family".to_owned(), json!("BURST"));
        let mut burst_batch = FrozenSearchBatch {
            schema_version: 1,
            batch_id: "burst-wide".to_owned(),
            provider_id: "asf.catalog".to_owned(),
            created_at: "2026-02-01T00:00:00Z".to_owned(),
            aoi_name: "AOI".to_owned(),
            aoi_geojson: Some(sample_polygon()),
            query: serde_json::to_value(&burst_unfiltered)
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
            search_stats: Some(sar_stats(Some(1), 1, false)),
            candidates: vec![burst_item],
        };
        let mut burst_with_level = burst_unfiltered.clone();
        burst_with_level.processing_levels = vec!["BURST".to_owned()];
        burst_with_level.max_results = Some(250);
        let (filtered_burst, matched_burst) =
            filter_sar_batch_for_subset(&burst_batch, &burst_with_level)
                .unwrap()
                .expect(
                    "SLC-BURST processing_levels=[\"BURST\"] must reuse unfiltered burst batch",
                );
        assert_eq!(matched_burst, 1);
        assert_eq!(filtered_burst.candidates.len(), 1);
        assert_eq!(filtered_burst.candidates[0].item_id, "BURST-1");

        // `filter_sar_batch_for_subset_with_limit` preserves >250 items under continuation cap override.
        let many_bursts = (0..300)
            .map(|i| {
                let mut item = sar_item(
                    &format!("BURST-{i}"),
                    "2026-01-10T00:00:00Z",
                    Some("Sentinel-1A"),
                    Some("L1"),
                    Some("IW"),
                    Some("VV"),
                    Some("ASCENDING"),
                    Some(40),
                    None,
                );
                item.metadata
                    .insert("product_family".to_owned(), json!("BURST"));
                item
            })
            .collect::<Vec<_>>();
        burst_batch.candidates = many_bursts;
        burst_batch.search_stats = Some(sar_stats(Some(300), 300, false));
        let (overridden, over_matched) = filter_sar_batch_for_subset_with_limit(
            &burst_batch,
            &burst_with_level,
            Some(Some(2_000)),
        )
        .unwrap()
        .unwrap();
        assert_eq!(over_matched, 300);
        assert_eq!(overridden.candidates.len(), 300);

        // Date-only `end` aligns with ASF's 23:59:59Z (never accepts 23:59:59.500Z).
        let mut rfc_end_past = burst_unfiltered.clone();
        rfc_end_past.end = Some("2026-01-31T23:59:59.500Z".to_owned());
        assert!(!sar_query_superset_contains(
            &burst_unfiltered,
            &rfc_end_past
        ));

        // Malformed SAR AOI (Polygon with empty coordinates) returns Err / false and never panics.
        let mut bad_aoi_sar = burst_unfiltered.clone();
        bad_aoi_sar.aoi_geojson = Some(
            json!({"type": "Polygon", "coordinates": []})
                .as_object()
                .unwrap()
                .clone(),
        );
        assert!(sar_search_cache_key(&bad_aoi_sar).is_err());
        assert!(!is_complete_sar_superset(
            &bad_aoi_sar,
            &"f".repeat(64),
            Some(&sar_stats(Some(1), 1, false)),
            1,
            true,
        ));

        // SAR polarization tokens SV <-> VV and SH <-> HH match equivalently.
        let mut pol_wide: SarSearchQuery = serde_json::from_value(json!({
            "provider": "ASF",
            "dataset": "SENTINEL-1",
            "polarizations": ["SV", "SH"],
            "start": "2026-01-01",
            "end": "2026-02-01",
            "max_results": 250,
            "aoi_geojson": sample_polygon()
        }))
        .unwrap();
        pol_wide.polarizations = vec!["SV".to_owned(), "SH".to_owned()];
        let mut pol_narrow = pol_wide.clone();
        pol_narrow.polarizations = vec!["VV".to_owned(), "HH".to_owned()];
        assert!(sar_query_superset_contains(&pol_wide, &pol_narrow));
        let pol_wide_batch = FrozenSearchBatch {
            schema_version: 1,
            batch_id: "pol-sv-sh".to_owned(),
            provider_id: "asf.catalog".to_owned(),
            created_at: "2026-02-01T00:00:00Z".to_owned(),
            aoi_name: "AOI".to_owned(),
            aoi_geojson: Some(sample_polygon()),
            query: serde_json::to_value(&pol_wide)
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
            search_stats: Some(sar_stats(Some(2), 2, false)),
            candidates: vec![
                sar_item(
                    "ITEM-VV",
                    "2026-01-10T00:00:00Z",
                    None,
                    None,
                    None,
                    Some("VV"),
                    None,
                    None,
                    None,
                ),
                sar_item(
                    "ITEM-HH",
                    "2026-01-10T00:00:00Z",
                    None,
                    None,
                    None,
                    Some("HH"),
                    None,
                    None,
                    None,
                ),
            ],
        };
        let (pol_filtered, pol_matched) = filter_sar_batch_for_subset(&pol_wide_batch, &pol_narrow)
            .unwrap()
            .expect("SV/SH superset matches VV/HH subset");
        assert_eq!(pol_matched, 2);
        assert_eq!(pol_filtered.candidates.len(), 2);

        // STAC providers (MPC / Earth Search) use inclusive datetime end, whereas
        // CDSE OData, USGS M2M, and NISAR/ALOS-2 CMR use half-open [start, end).
        let mpc_boundary_wide: CatalogSearchQuery = serde_json::from_value(json!({
            "logical_dataset": "optical.sentinel-2.l2a",
            "provider_id": "microsoft.planetary-computer",
            "native_collection_id": "sentinel-2-l2a",
            "aoi_geojson": sample_polygon(),
            "cursor": null,
            "result_limit": 50,
            "filters": {
                "product_type": "S2MSI2A",
                "datetime": {"start": "2026-01-01T00:00:00Z", "end": "2026-02-01T00:00:00Z"}
            }
        }))
        .unwrap();
        let mut mpc_at_end_item = sar_item(
            "MPC-S2-END-INCLUSIVE",
            "2026-01-15T12:00:00Z",
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        );
        mpc_at_end_item.provider_id = "microsoft.planetary-computer".to_owned();
        mpc_at_end_item.display_name = "S2A_END".to_owned();
        mpc_at_end_item.metadata.insert(
            "properties".to_owned(),
            json!({"product_type": "S2MSI2A", "cloud_cover": 10.0}),
        );
        mpc_at_end_item.payload.clear();
        let mpc_boundary_batch = FrozenSearchBatch {
            schema_version: 1,
            batch_id: "mpc-s2-end-boundary".to_owned(),
            provider_id: "microsoft.planetary-computer".to_owned(),
            created_at: "2026-02-01T00:00:00Z".to_owned(),
            aoi_name: "AOI".to_owned(),
            aoi_geojson: Some(sample_polygon()),
            query: serde_json::to_value(&mpc_boundary_wide)
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
            search_stats: Some(sar_stats(Some(1), 1, false)),
            candidates: vec![mpc_at_end_item],
        };
        let mut mpc_boundary_narrow = mpc_boundary_wide.clone();
        mpc_boundary_narrow.filters.insert(
            "datetime".to_owned(),
            json!({"start": "2026-01-10T00:00:00Z", "end": "2026-01-15T12:00:00Z"}),
        );
        let (mpc_filtered, mpc_matched) =
            filter_catalog_batch_for_subset(&mpc_boundary_batch, &mpc_boundary_narrow)
                .unwrap()
                .unwrap();
        assert_eq!(mpc_matched, 1);
        assert_eq!(mpc_filtered.candidates.len(), 1);

        let cdse_boundary_wide: CatalogSearchQuery = serde_json::from_value(json!({
            "logical_dataset": "optical.sentinel-2.l2a",
            "provider_id": "copernicus.dataspace.odata",
            "native_collection_id": "SENTINEL-2",
            "aoi_geojson": sample_polygon(),
            "cursor": null,
            "result_limit": 50,
            "filters": {
                "datetime": {"start": "2026-01-01T00:00:00Z", "end": "2026-02-01T00:00:00Z"}
            }
        }))
        .unwrap();
        let mut cdse_at_end_item = sar_item(
            "CDSE-END-HALFOPEN",
            "2026-01-15T12:00:00Z",
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        );
        cdse_at_end_item.provider_id = "copernicus.dataspace.odata".to_owned();
        cdse_at_end_item.display_name = "S2A_CDSE_END".to_owned();
        cdse_at_end_item
            .metadata
            .insert("properties".to_owned(), json!({"cloud_cover": 10.0}));
        cdse_at_end_item.payload.clear();
        let cdse_boundary_batch = FrozenSearchBatch {
            schema_version: 1,
            batch_id: "cdse-end-boundary".to_owned(),
            provider_id: "copernicus.dataspace.odata".to_owned(),
            created_at: "2026-02-01T00:00:00Z".to_owned(),
            aoi_name: "AOI".to_owned(),
            aoi_geojson: Some(sample_polygon()),
            query: serde_json::to_value(&cdse_boundary_wide)
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
            search_stats: Some(sar_stats(Some(1), 1, false)),
            candidates: vec![cdse_at_end_item],
        };
        let mut cdse_boundary_narrow = cdse_boundary_wide.clone();
        cdse_boundary_narrow.filters.insert(
            "datetime".to_owned(),
            json!({"start": "2026-01-10T00:00:00Z", "end": "2026-01-15T12:00:00Z"}),
        );
        let (cdse_filtered, cdse_matched) =
            filter_catalog_batch_for_subset(&cdse_boundary_batch, &cdse_boundary_narrow)
                .unwrap()
                .unwrap();
        assert_eq!(cdse_matched, 0);
        assert!(cdse_filtered.candidates.is_empty());

        let usgs_boundary_wide: CatalogSearchQuery = serde_json::from_value(json!({
            "logical_dataset": "optical.landsat.c2.l2",
            "provider_id": "usgs.eros.m2m",
            "native_collection_id": "landsat_ot_c2_l2",
            "aoi_geojson": sample_polygon(),
            "cursor": null,
            "result_limit": 50,
            "filters": {
                "datetime": {"start": "2026-01-01T00:00:00Z", "end": "2026-02-01T00:00:00Z"},
                "cloud_cover_lte": 80.0
            }
        }))
        .unwrap();
        let mut usgs_at_end_item = sar_item(
            "USGS-END-HALFOPEN",
            "2026-01-15T12:00:00Z",
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        );
        usgs_at_end_item.provider_id = "usgs.eros.m2m".to_owned();
        usgs_at_end_item
            .metadata
            .insert("properties".to_owned(), json!({"cloud_cover": 10.0}));
        usgs_at_end_item.payload.clear();
        let usgs_boundary_batch = FrozenSearchBatch {
            schema_version: 1,
            batch_id: "usgs-end-boundary".to_owned(),
            provider_id: "usgs.eros.m2m".to_owned(),
            created_at: "2026-02-01T00:00:00Z".to_owned(),
            aoi_name: "AOI".to_owned(),
            aoi_geojson: Some(sample_polygon()),
            query: serde_json::to_value(&usgs_boundary_wide)
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
            search_stats: Some(sar_stats(Some(1), 1, false)),
            candidates: vec![usgs_at_end_item],
        };
        let mut usgs_boundary_narrow = usgs_boundary_wide.clone();
        usgs_boundary_narrow.filters.insert(
            "datetime".to_owned(),
            json!({"start": "2026-01-10T00:00:00Z", "end": "2026-01-15T12:00:00Z"}),
        );
        let (usgs_filtered, usgs_matched) =
            filter_catalog_batch_for_subset(&usgs_boundary_batch, &usgs_boundary_narrow)
                .unwrap()
                .unwrap();
        assert_eq!(usgs_matched, 0);
        assert!(usgs_filtered.candidates.is_empty());

        let nisar_boundary_wide: CatalogSearchQuery = serde_json::from_value(json!({
            "logical_dataset": "sar.nisar.l.rslc.provisional.v1",
            "provider_id": "asf.nisar.cmr",
            "native_collection_id": "NISAR_L_RSLC_PROVISIONAL",
            "aoi_geojson": sample_polygon(),
            "cursor": null,
            "result_limit": 50,
            "filters": {
                "datetime": {"start": "2026-01-01T00:00:00Z", "end": "2026-02-01T00:00:00Z"}
            }
        }))
        .unwrap();
        let mut nisar_at_end_item = sar_item(
            "NISAR-END-HALFOPEN",
            "2026-01-15T12:00:00Z",
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        );
        nisar_at_end_item.provider_id = "asf.nisar.cmr".to_owned();
        nisar_at_end_item.metadata.insert(
            "properties".to_owned(),
            json!({"flight_direction": "ASCENDING"}),
        );
        nisar_at_end_item.payload.clear();
        let nisar_boundary_batch = FrozenSearchBatch {
            schema_version: 1,
            batch_id: "nisar-end-boundary".to_owned(),
            provider_id: "asf.nisar.cmr".to_owned(),
            created_at: "2026-02-01T00:00:00Z".to_owned(),
            aoi_name: "AOI".to_owned(),
            aoi_geojson: Some(sample_polygon()),
            query: serde_json::to_value(&nisar_boundary_wide)
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
            search_stats: Some(sar_stats(Some(1), 1, false)),
            candidates: vec![nisar_at_end_item],
        };
        let mut nisar_boundary_narrow = nisar_boundary_wide.clone();
        nisar_boundary_narrow.filters.insert(
            "datetime".to_owned(),
            json!({"start": "2026-01-10T00:00:00Z", "end": "2026-01-15T12:00:00Z"}),
        );
        let (nisar_filtered, nisar_matched) =
            filter_catalog_batch_for_subset(&nisar_boundary_batch, &nisar_boundary_narrow)
                .unwrap()
                .unwrap();
        assert_eq!(nisar_matched, 0);
        assert!(nisar_filtered.candidates.is_empty());

        // NISAR lowercase filter canonicalizes case-insensitively during superset containment and local filtering.
        let mut nisar_lowercase_subset = nisar_boundary_wide.clone();
        nisar_lowercase_subset
            .filters
            .insert("flight_direction".to_owned(), json!("ascending"));
        let (nisar_case_filtered, nisar_case_matched) =
            filter_catalog_batch_for_subset(&nisar_boundary_batch, &nisar_lowercase_subset)
                .unwrap()
                .expect("lowercase flight_direction matches uppercase ASCENDING metadata");
        assert_eq!(nisar_case_matched, 1);
        assert_eq!(nisar_case_filtered.candidates.len(), 1);
    }
}
