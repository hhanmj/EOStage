use chrono::{Duration as ChronoDuration, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

pub const TILE_SCALE_LADDER: &[i64] = &[1, 2, 4, 8, 16];
pub const CLOUD_RELAX_LADDER: &[f64] = &[20.0, 40.0, 65.0, 85.0];
pub const WINDOW_EXPAND_DAYS: &[i64] = &[7, 15, 30];
pub const MAX_429_RETRIES: u32 = 4;
const BASE_429_BACKOFF_MS: u64 = 1_500;
const MAX_429_BACKOFF_MS: u64 = 15_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GeeErrorClass {
    MemoryLimitExceeded,
    ComputationTimedOut,
    EmptyCollection,
    RateLimited429,
    NonRetryable,
}

impl GeeErrorClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MemoryLimitExceeded => "MemoryLimitExceeded",
            Self::ComputationTimedOut => "ComputationTimedOut",
            Self::EmptyCollection => "EmptyCollection",
            Self::RateLimited429 => "RateLimited429",
            Self::NonRetryable => "NonRetryable",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct HealingEvent {
    pub action: String,
    pub error_class: String,
    pub detail: Value,
}

impl HealingEvent {
    pub fn new(action: &str, error_class: GeeErrorClass, detail: Value) -> Self {
        Self {
            action: action.to_owned(),
            error_class: error_class.as_str().to_owned(),
            detail,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct QuadrantReduceResult {
    pub mean: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub count: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct EmptyCollectionResolution {
    pub found: bool,
    pub effective_max_cloud: Option<f64>,
    pub effective_start_date: Option<String>,
    pub effective_end_date: Option<String>,
    pub scene_count: u64,
    pub suggested_alternative: Option<String>,
    pub message_zh: Option<String>,
    pub healing_log: Vec<HealingEvent>,
}

/// Deterministic classifier mapping GEE REST v1 / Python EE errors into self-healing buckets.
pub fn classify_gee_error(err: &str) -> GeeErrorClass {
    let lower = err.to_ascii_lowercase();

    // Hard non-retryable signatures first so bad syntax/auth/contract errors never trigger retries.
    if lower.contains("http 401")
        || lower.contains("http 403")
        || lower.contains("unknown function")
        || lower.contains("unknown parameter")
        || lower.contains("invalid_cloud_mask_mode")
        || lower.contains("incompatible_cloud_mask_mode")
        || lower.contains("invalid_index_operation")
        || lower.contains("unsupported_gee_index")
        || lower.contains("gee_aoi_too_large")
        || lower.contains("gee_script_blocked")
        || lower.contains("gee_script_approval")
        || lower.contains("gee_script_hash_mismatch")
        || lower.contains("gee_account_not_configured")
        || lower.contains("asset not found")
        || lower.contains("not found:")
        || lower.contains("syntaxerror")
    {
        return GeeErrorClass::NonRetryable;
    }

    if lower.contains("http 429")
        || lower.contains("429 too many requests")
        || lower.contains("too many requests")
        || lower.contains("rate limit")
        || lower.contains("parallelism_restricted=true")
        || lower.contains("concurrent request limit")
        || (lower.contains("quota") && lower.contains("exceeded"))
    {
        return GeeErrorClass::RateLimited429;
    }

    if lower.contains("user memory limit exceeded")
        || lower.contains("computed value is too large")
        || lower.contains("out of memory")
        || lower.contains("too many pixels in the region")
        || lower.contains("too many pixels")
    {
        return GeeErrorClass::MemoryLimitExceeded;
    }

    if lower.contains("computation timed out")
        || lower.contains("deadline exceeded")
        || lower.contains("http 504")
        || lower.contains("timed out")
        || lower.contains("gee_script_timeout")
    {
        return GeeErrorClass::ComputationTimedOut;
    }

    if lower.contains("gee_empty_collection")
        || lower.contains("parameter 'image' is required")
        || lower.contains("image.bandnames: parameter 'image'")
        || (lower.contains("collection.first") && lower.contains("empty"))
        || lower.contains("image collection is empty")
        || lower.contains("collection is empty")
        || lower.contains("no images found")
    {
        return GeeErrorClass::EmptyCollection;
    }

    GeeErrorClass::NonRetryable
}

/// Split a WGS-84 bounding box `[west, south, east, north]` into 4 non-overlapping 2x2 quadrants.
pub fn split_bbox_2x2(bbox: [f64; 4]) -> [[f64; 4]; 4] {
    let min_lon = bbox[0].min(bbox[2]);
    let max_lon = bbox[0].max(bbox[2]);
    let min_lat = bbox[1].min(bbox[3]);
    let max_lat = bbox[1].max(bbox[3]);
    let mid_lon = (min_lon + max_lon) * 0.5;
    let mid_lat = (min_lat + max_lat) * 0.5;
    [
        [min_lon, min_lat, mid_lon, mid_lat], // SW
        [mid_lon, min_lat, max_lon, mid_lat], // SE
        [min_lon, mid_lat, mid_lon, max_lat], // NW
        [mid_lon, mid_lat, max_lon, max_lat], // NE
    ]
}

/// Exact valid-pixel count-weighted merge across quadtree sub-tile reductions.
/// Never falls back to a naive arithmetic mean across quadrants.
pub fn merge_quadrant_stats(parts: &[QuadrantReduceResult]) -> QuadrantReduceResult {
    let mut total_count: u64 = 0;
    let mut weighted_sum: f64 = 0.0;
    let mut min_acc: Option<f64> = None;
    let mut max_acc: Option<f64> = None;

    for part in parts {
        if part.count == 0 {
            continue;
        }
        if let Some(m) = part.mean.filter(|v| v.is_finite()) {
            let c_f = part.count as f64;
            weighted_sum += m * c_f;
            total_count = total_count.saturating_add(part.count);
        }
        if let Some(mn) = part.min.filter(|v| v.is_finite()) {
            min_acc = Some(match min_acc {
                Some(cur) => cur.min(mn),
                None => mn,
            });
        }
        if let Some(mx) = part.max.filter(|v| v.is_finite()) {
            max_acc = Some(match max_acc {
                Some(cur) => cur.max(mx),
                None => mx,
            });
        }
    }

    let mean = if total_count > 0 {
        Some(weighted_sum / (total_count as f64))
    } else {
        None
    };

    QuadrantReduceResult {
        mean,
        min: min_acc,
        max: max_acc,
        count: total_count,
    }
}

/// Escalate `tileScale` (`1 -> 2 -> 4 -> 8 -> 16`) on memory/timeout errors; if still failing at
/// `tileScale=16`, execute exact count-weighted 2x2 quadtree spatial sub-tile reduction.
/// Preserves native `scale_m` (zero silent resolution degradation).
///
/// The closure receives `None` for the full original AOI geometry and `Some(sub_bbox)` for each
/// quadtree sub-tile.
pub fn run_reduce_with_tile_scale_and_quadtree<F>(
    bbox: [f64; 4],
    mut run_tile: F,
) -> Result<(QuadrantReduceResult, Vec<HealingEvent>), String>
where
    F: FnMut(Option<[f64; 4]>, i64) -> Result<QuadrantReduceResult, String>,
{
    let mut healing_log = Vec::new();
    let mut last_err = String::new();
    let mut last_class = GeeErrorClass::MemoryLimitExceeded;

    for (idx, &tile_scale) in TILE_SCALE_LADDER.iter().enumerate() {
        match run_tile(None, tile_scale) {
            Ok(res) => return Ok((res, healing_log)),
            Err(err) => {
                let err_class = classify_gee_error(&err);
                if !matches!(
                    err_class,
                    GeeErrorClass::MemoryLimitExceeded | GeeErrorClass::ComputationTimedOut
                ) {
                    return Err(err);
                }
                last_class = err_class;
                last_err = err;
                if let Some(&next_scale) = TILE_SCALE_LADDER.get(idx + 1) {
                    healing_log.push(HealingEvent::new(
                        "escalate_tile_scale",
                        err_class,
                        json!({
                            "from": tile_scale,
                            "to": next_scale,
                        }),
                    ));
                }
            }
        }
    }

    // All tileScale steps up to 16 exhausted: fall back to 2x2 quadtree reduction at tileScale=16.
    healing_log.push(HealingEvent::new(
        "spatial_chunked_reduce",
        last_class,
        json!({
            "grid": "2x2",
            "tile_scale": 16,
            "weighting": "valid_pixel_count",
        }),
    ));
    let quadrants = split_bbox_2x2(bbox);
    let mut results = Vec::with_capacity(4);
    for (q_idx, q_bbox) in quadrants.into_iter().enumerate() {
        match run_tile(Some(q_bbox), 16) {
            Ok(res) => results.push(res),
            Err(err) => {
                return Err(format!(
                    "{last_err}; quadtree_subtile_{q_idx}_failed: {err}"
                ));
            }
        }
    }
    Ok((merge_quadrant_stats(&results), healing_log))
}

pub fn suggest_alternative_sensor(asset_id: &str) -> Option<&'static str> {
    let upper = asset_id.trim().to_ascii_uppercase();
    if upper.contains("S2_SR")
        || upper.starts_with("LANDSAT/")
        || upper.starts_with("NASA/HLS/")
        || upper.contains("MOD13Q1")
        || upper.contains("MOD11A1")
        || upper.contains("MYD11A1")
    {
        Some("COPERNICUS/S1_GRD")
    } else if upper.contains("/CLCD") {
        Some("ESA/WorldCover/v200")
    } else {
        None
    }
}

/// Two-stage bounded empty-collection self-healing:
/// 1. If unfiltered scenes > 0 but cloud-filtered == 0: relax `max_cloud` stepwise (`20->40->65->85%`),
///    keeping pixel-level cloud masking enabled.
/// 2. If unfiltered scenes == 0 (and not a static timeless dataset): symmetrically expand date window
///    stepwise (`±7d -> ±15d -> ±30d`).
/// 3. If still empty: return honest empty status + actionable sensor alternative suggestion.
pub fn resolve_empty_collection_with_healing<F>(
    asset_id: &str,
    is_static_asset: bool,
    has_cloud_prop: bool,
    initial_max_cloud: Option<f64>,
    start_date: Option<&str>,
    end_date: Option<&str>,
    mut count_fn: F,
) -> Result<EmptyCollectionResolution, String>
where
    F: FnMut(Option<&str>, Option<&str>, Option<f64>) -> Result<u64, String>,
{
    let initial_count = count_fn(start_date, end_date, initial_max_cloud)?;
    if initial_count > 0 {
        return Ok(EmptyCollectionResolution {
            found: true,
            effective_max_cloud: initial_max_cloud,
            effective_start_date: start_date.map(str::to_owned),
            effective_end_date: end_date.map(str::to_owned),
            scene_count: initial_count,
            suggested_alternative: None,
            message_zh: None,
            healing_log: Vec::new(),
        });
    }

    let mut healing_log = Vec::new();
    let alt = suggest_alternative_sensor(asset_id).map(str::to_owned);

    if is_static_asset {
        let msg = if let Some(ref alt_id) = alt {
            format!(
                "当前研究区静态数据集 {asset_id} 无可用覆盖（0 景），可尝试替代数据集 {alt_id}。"
            )
        } else {
            format!("当前研究区静态数据集 {asset_id} 无可用覆盖（0 景）。")
        };
        healing_log.push(HealingEvent::new(
            "empty_exhausted_suggestion",
            GeeErrorClass::EmptyCollection,
            json!({
                "scenes_found": 0,
                "static_asset": true,
                "suggested_alternative": alt,
            }),
        ));
        return Ok(EmptyCollectionResolution {
            found: false,
            effective_max_cloud: initial_max_cloud,
            effective_start_date: start_date.map(str::to_owned),
            effective_end_date: end_date.map(str::to_owned),
            scene_count: 0,
            suggested_alternative: alt,
            message_zh: Some(msg),
            healing_log,
        });
    }

    // Stage 1: Check unfiltered count; if scenes exist, relax cloud threshold stepwise.
    let mut unfiltered_count = 0u64;
    if has_cloud_prop && initial_max_cloud.is_some() {
        unfiltered_count = count_fn(start_date, end_date, None)?;
        if unfiltered_count > 0 {
            let mut prev_cloud = initial_max_cloud.unwrap_or(0.0);
            for &cand_cloud in CLOUD_RELAX_LADDER {
                if cand_cloud <= prev_cloud + f64::EPSILON {
                    continue;
                }
                let cnt = count_fn(start_date, end_date, Some(cand_cloud))?;
                healing_log.push(HealingEvent::new(
                    "relax_cloud_threshold",
                    GeeErrorClass::EmptyCollection,
                    json!({
                        "from": prev_cloud,
                        "to": cand_cloud,
                        "scenes_found": cnt,
                        "pixel_mask_retained": true,
                    }),
                ));
                if cnt > 0 {
                    return Ok(EmptyCollectionResolution {
                        found: true,
                        effective_max_cloud: Some(cand_cloud),
                        effective_start_date: start_date.map(str::to_owned),
                        effective_end_date: end_date.map(str::to_owned),
                        scene_count: cnt,
                        suggested_alternative: None,
                        message_zh: None,
                        healing_log,
                    });
                }
                prev_cloud = cand_cloud;
            }
        }
    }

    // Stage 2: Symmetrically expand date window (±7d -> ±15d -> ±30d).
    let parsed_dates = match (
        start_date.and_then(|s| NaiveDate::parse_from_str(&s[..10.min(s.len())], "%Y-%m-%d").ok()),
        end_date.and_then(|e| NaiveDate::parse_from_str(&e[..10.min(e.len())], "%Y-%m-%d").ok()),
    ) {
        (Some(s), Some(e)) => Some((s, e)),
        _ => None,
    };

    if let Some((orig_s, orig_e)) = parsed_dates {
        let expand_cloud = if has_cloud_prop && unfiltered_count > 0 {
            Some(85.0_f64.max(initial_max_cloud.unwrap_or(0.0)))
        } else {
            initial_max_cloud
        };
        for &delta in WINDOW_EXPAND_DAYS {
            let exp_s = (orig_s - ChronoDuration::days(delta))
                .format("%Y-%m-%d")
                .to_string();
            let exp_e = (orig_e + ChronoDuration::days(delta))
                .format("%Y-%m-%d")
                .to_string();
            let cnt = count_fn(Some(&exp_s), Some(&exp_e), expand_cloud)?;
            healing_log.push(HealingEvent::new(
                "expand_date_window",
                GeeErrorClass::EmptyCollection,
                json!({
                    "delta_days": delta,
                    "from_start": start_date,
                    "from_end": end_date,
                    "to_start": exp_s,
                    "to_end": exp_e,
                    "max_cloud": expand_cloud,
                    "scenes_found": cnt,
                }),
            ));
            if cnt > 0 {
                return Ok(EmptyCollectionResolution {
                    found: true,
                    effective_max_cloud: expand_cloud,
                    effective_start_date: Some(exp_s),
                    effective_end_date: Some(exp_e),
                    scene_count: cnt,
                    suggested_alternative: None,
                    message_zh: None,
                    healing_log,
                });
            }
        }
    }

    // Stage 3: Honest empty result with actionable sensor alternative.
    let msg = if let Some(ref alt_id) = alt {
        format!(
            "在放宽云量（最高 85%）与对称扩窗（±30 天）后，{asset_id} 仍无可用影像（0 景）。若持续多云，建议切换全天候雷达数据源 {alt_id}。"
        )
    } else {
        format!("在对称扩窗（±30 天）后，{asset_id} 仍无可用影像（0 景），请调整时间范围或研究区。")
    };
    healing_log.push(HealingEvent::new(
        "empty_exhausted_suggestion",
        GeeErrorClass::EmptyCollection,
        json!({
            "scenes_found": 0,
            "suggested_alternative": alt,
        }),
    ));
    Ok(EmptyCollectionResolution {
        found: false,
        effective_max_cloud: initial_max_cloud,
        effective_start_date: start_date.map(str::to_owned),
        effective_end_date: end_date.map(str::to_owned),
        scene_count: 0,
        suggested_alternative: alt,
        message_zh: Some(msg),
        healing_log,
    })
}

/// Deterministic bounded exponential backoff with small hash-based jitter for HTTP 429 responses.
pub fn compute_429_backoff_ms(attempt: u32, jitter_seed: u64) -> u64 {
    let shift = attempt.min(6);
    let base = BASE_429_BACKOFF_MS.saturating_mul(1u64 << shift);
    let mut hasher = DefaultHasher::new();
    attempt.hash(&mut hasher);
    jitter_seed.hash(&mut hasher);
    let jitter = hasher.finish() % 251;
    base.saturating_add(jitter).min(MAX_429_BACKOFF_MS)
}

#[derive(Clone, Debug)]
pub struct AdaptiveThrottleState {
    pub current_concurrency: usize,
    pub min_concurrency: usize,
    pub max_retries: u32,
}

impl AdaptiveThrottleState {
    pub fn new(initial_concurrency: usize, max_retries: u32) -> Self {
        let clamped = initial_concurrency.clamp(1, 64);
        Self {
            current_concurrency: clamped,
            min_concurrency: 1,
            max_retries,
        }
    }

    /// Halve active concurrency and return `(delay_ms, HealingEvent)` while retries remain.
    pub fn on_rate_limit(&mut self, attempt: u32, jitter_seed: u64) -> Option<(u64, HealingEvent)> {
        if attempt >= self.max_retries {
            return None;
        }
        let prev = self.current_concurrency;
        let next = (prev / 2).max(self.min_concurrency);
        self.current_concurrency = next;
        let delay_ms = compute_429_backoff_ms(attempt, jitter_seed);
        Some((
            delay_ms,
            HealingEvent::new(
                "throttle_concurrency",
                GeeErrorClass::RateLimited429,
                json!({
                    "from": prev,
                    "to": next,
                    "attempt": attempt + 1,
                    "max_retries": self.max_retries,
                    "retry_delay_ms": delay_ms,
                }),
            ),
        ))
    }
}

/// Strictly whitelisted single-parameter computational rewrite for Track B custom scripts.
/// Only adjusts `tileScale` inside `.reduceRegion(...)` / `.reduceRegions(...)` on
/// `MemoryLimitExceeded` or `ComputationTimedOut` without changing algorithm semantics.
pub fn build_whitelisted_script_retry(
    script: &str,
    err_msg: &str,
) -> Option<(String, HealingEvent)> {
    let err_class = classify_gee_error(err_msg);
    if !matches!(
        err_class,
        GeeErrorClass::MemoryLimitExceeded | GeeErrorClass::ComputationTimedOut
    ) {
        return None;
    }

    // Only patch real `.reduceRegion(` or `.reduceRegions(` call spans (skipping comments & strings).
    let mut patched = script.to_owned();
    let mut changed: Option<(Option<i64>, i64)> = None;

    for call_pat in [".reduceRegion(", ".reduceRegions("] {
        let mut search_from = 0usize;
        while let Some(open_paren) = find_next_code_call(&patched, search_from, call_pat) {
            let Some(close_paren) = find_matching_close_paren(&patched, open_paren) else {
                break;
            };
            let inner = &patched[open_paren + 1..close_paren];
            if let Some((old_val, new_inner)) = bump_tilescale_kwarg(inner) {
                let next_val = next_tilescale_value(old_val);
                if changed.is_none() {
                    changed = Some((old_val, next_val));
                }
                patched.replace_range(open_paren + 1..close_paren, &new_inner);
                search_from = open_paren + 1 + new_inner.len() + 1;
            } else {
                search_from = close_paren + 1;
            }
        }
    }

    let (from_val, to_val) = changed?;
    Some((
        patched,
        HealingEvent::new(
            "script_whitelist_retry",
            err_class,
            json!({
                "param": "tileScale",
                "from": from_val,
                "to": to_val,
                "attempt": 1,
                "max_attempts": 1,
            }),
        ),
    ))
}

fn next_tilescale_value(current: Option<i64>) -> i64 {
    match current {
        None => 4,
        Some(v) if v < 2 => 2,
        Some(v) if v < 4 => 4,
        Some(v) if v < 8 => 8,
        Some(v) if v < 16 => 16,
        Some(v) => v,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PyScanState {
    Code,
    Comment,
    Single,
    Double,
    TripleSingle,
    TripleDouble,
}

fn find_next_code_call(src: &str, start: usize, call_pat: &str) -> Option<usize> {
    let bytes = src.as_bytes();
    let pat = call_pat.as_bytes();
    let mut state = PyScanState::Code;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        match state {
            PyScanState::Code => {
                if b == b'#' {
                    state = PyScanState::Comment;
                    i += 1;
                } else if bytes[i..].starts_with(b"'''") {
                    state = PyScanState::TripleSingle;
                    i += 3;
                } else if bytes[i..].starts_with(b"\"\"\"") {
                    state = PyScanState::TripleDouble;
                    i += 3;
                } else if b == b'\'' {
                    state = PyScanState::Single;
                    i += 1;
                } else if b == b'"' {
                    state = PyScanState::Double;
                    i += 1;
                } else if i >= start && bytes[i..].starts_with(pat) {
                    return Some(i + pat.len() - 1);
                } else {
                    i += 1;
                }
            }
            PyScanState::Comment => {
                if b == b'\n' {
                    state = PyScanState::Code;
                }
                i += 1;
            }
            PyScanState::Single => {
                if b == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if b == b'\'' {
                    state = PyScanState::Code;
                    i += 1;
                } else {
                    i += 1;
                }
            }
            PyScanState::Double => {
                if b == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if b == b'"' {
                    state = PyScanState::Code;
                    i += 1;
                } else {
                    i += 1;
                }
            }
            PyScanState::TripleSingle => {
                if b == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i..].starts_with(b"'''") {
                    state = PyScanState::Code;
                    i += 3;
                } else {
                    i += 1;
                }
            }
            PyScanState::TripleDouble => {
                if b == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i..].starts_with(b"\"\"\"") {
                    state = PyScanState::Code;
                    i += 3;
                } else {
                    i += 1;
                }
            }
        }
    }
    None
}

fn find_matching_close_paren(src: &str, open_paren: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut depth = 1usize;
    let mut state = PyScanState::Code;
    let mut j = open_paren + 1;
    while j < bytes.len() && depth > 0 {
        let b = bytes[j];
        match state {
            PyScanState::Code => {
                if b == b'#' {
                    state = PyScanState::Comment;
                    j += 1;
                } else if bytes[j..].starts_with(b"'''") {
                    state = PyScanState::TripleSingle;
                    j += 3;
                } else if bytes[j..].starts_with(b"\"\"\"") {
                    state = PyScanState::TripleDouble;
                    j += 3;
                } else if b == b'\'' {
                    state = PyScanState::Single;
                    j += 1;
                } else if b == b'"' {
                    state = PyScanState::Double;
                    j += 1;
                } else if b == b'(' {
                    depth += 1;
                    j += 1;
                } else if b == b')' {
                    depth -= 1;
                    if depth == 0 {
                        return Some(j);
                    }
                    j += 1;
                } else {
                    j += 1;
                }
            }
            PyScanState::Comment => {
                if b == b'\n' {
                    state = PyScanState::Code;
                }
                j += 1;
            }
            PyScanState::Single => {
                if b == b'\\' {
                    j = (j + 2).min(bytes.len());
                } else if b == b'\'' {
                    state = PyScanState::Code;
                    j += 1;
                } else {
                    j += 1;
                }
            }
            PyScanState::Double => {
                if b == b'\\' {
                    j = (j + 2).min(bytes.len());
                } else if b == b'"' {
                    state = PyScanState::Code;
                    j += 1;
                } else {
                    j += 1;
                }
            }
            PyScanState::TripleSingle => {
                if b == b'\\' {
                    j = (j + 2).min(bytes.len());
                } else if bytes[j..].starts_with(b"'''") {
                    state = PyScanState::Code;
                    j += 3;
                } else {
                    j += 1;
                }
            }
            PyScanState::TripleDouble => {
                if b == b'\\' {
                    j = (j + 2).min(bytes.len());
                } else if bytes[j..].starts_with(b"\"\"\"") {
                    state = PyScanState::Code;
                    j += 3;
                } else {
                    j += 1;
                }
            }
        }
    }
    None
}

fn find_last_code_end(inner: &str) -> usize {
    let bytes = inner.as_bytes();
    let mut state = PyScanState::Code;
    let mut last_code_end = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        match state {
            PyScanState::Code => {
                if b == b'#' {
                    state = PyScanState::Comment;
                    i += 1;
                } else if bytes[i..].starts_with(b"'''") {
                    state = PyScanState::TripleSingle;
                    i += 3;
                    last_code_end = i;
                } else if bytes[i..].starts_with(b"\"\"\"") {
                    state = PyScanState::TripleDouble;
                    i += 3;
                    last_code_end = i;
                } else if b == b'\'' {
                    state = PyScanState::Single;
                    i += 1;
                    last_code_end = i;
                } else if b == b'"' {
                    state = PyScanState::Double;
                    i += 1;
                    last_code_end = i;
                } else {
                    if !b.is_ascii_whitespace() {
                        last_code_end = i + 1;
                    }
                    i += 1;
                }
            }
            PyScanState::Comment => {
                if b == b'\n' {
                    state = PyScanState::Code;
                }
                i += 1;
            }
            PyScanState::Single => {
                if b == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if b == b'\'' {
                    state = PyScanState::Code;
                    i += 1;
                } else {
                    i += 1;
                }
                last_code_end = i;
            }
            PyScanState::Double => {
                if b == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if b == b'"' {
                    state = PyScanState::Code;
                    i += 1;
                } else {
                    i += 1;
                }
                last_code_end = i;
            }
            PyScanState::TripleSingle => {
                if b == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i..].starts_with(b"'''") {
                    state = PyScanState::Code;
                    i += 3;
                } else {
                    i += 1;
                }
                last_code_end = i;
            }
            PyScanState::TripleDouble => {
                if b == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i..].starts_with(b"\"\"\"") {
                    state = PyScanState::Code;
                    i += 3;
                } else {
                    i += 1;
                }
                last_code_end = i;
            }
        }
    }
    last_code_end
}

fn bump_tilescale_kwarg(inner: &str) -> Option<(Option<i64>, String)> {
    // Check if `tileScale=<int>` already exists at top level in real Python code (skipping comments/strings).
    let needle = "tileScale";
    let bytes = inner.as_bytes();
    let mut depth = 0usize;
    let mut state = PyScanState::Code;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        match state {
            PyScanState::Code => {
                if b == b'#' {
                    state = PyScanState::Comment;
                    i += 1;
                    continue;
                }
                if bytes[i..].starts_with(b"'''") {
                    state = PyScanState::TripleSingle;
                    i += 3;
                    continue;
                }
                if bytes[i..].starts_with(b"\"\"\"") {
                    state = PyScanState::TripleDouble;
                    i += 3;
                    continue;
                }
                if b == b'\'' {
                    state = PyScanState::Single;
                    i += 1;
                    continue;
                }
                if b == b'"' {
                    state = PyScanState::Double;
                    i += 1;
                    continue;
                }
                match b {
                    b'(' | b'[' | b'{' => depth += 1,
                    b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                    _ if depth == 0 && inner[i..].starts_with(needle) => {
                        let prev_ok = i == 0 || {
                            let pc = bytes[i - 1];
                            !pc.is_ascii_alphanumeric() && pc != b'_'
                        };
                        if prev_ok {
                            let after_name = i + needle.len();
                            let rest = &inner[after_name..];
                            let ws_len = rest.len() - rest.trim_start().len();
                            let after_ws = &rest[ws_len..];
                            if let Some(after_eq) = after_ws.strip_prefix('=') {
                                let eq_ws_len = after_eq.len() - after_eq.trim_start().len();
                                let val_slice = &after_eq[eq_ws_len..];
                                let digits_len =
                                    val_slice.bytes().take_while(|d| d.is_ascii_digit()).count();
                                if digits_len > 0 {
                                    let cur_val = val_slice[..digits_len].parse::<i64>().ok()?;
                                    let next_val = next_tilescale_value(Some(cur_val));
                                    if next_val <= cur_val {
                                        return None;
                                    }
                                    let val_start = after_name + ws_len + 1 + eq_ws_len;
                                    let val_end = val_start + digits_len;
                                    let mut out = String::with_capacity(inner.len() + 2);
                                    out.push_str(&inner[..val_start]);
                                    out.push_str(&next_val.to_string());
                                    out.push_str(&inner[val_end..]);
                                    return Some((Some(cur_val), out));
                                }
                            }
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            PyScanState::Comment => {
                if b == b'\n' {
                    state = PyScanState::Code;
                }
                i += 1;
            }
            PyScanState::Single => {
                if b == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if b == b'\'' {
                    state = PyScanState::Code;
                    i += 1;
                } else {
                    i += 1;
                }
            }
            PyScanState::Double => {
                if b == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if b == b'"' {
                    state = PyScanState::Code;
                    i += 1;
                } else {
                    i += 1;
                }
            }
            PyScanState::TripleSingle => {
                if b == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i..].starts_with(b"'''") {
                    state = PyScanState::Code;
                    i += 3;
                } else {
                    i += 1;
                }
            }
            PyScanState::TripleDouble => {
                if b == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i..].starts_with(b"\"\"\"") {
                    state = PyScanState::Code;
                    i += 3;
                } else {
                    i += 1;
                }
            }
        }
    }

    // Inject `tileScale=4` strictly at the end of real code, before any trailing `# comment`.
    let code_end = find_last_code_end(inner);
    if code_end == 0 {
        return None;
    }
    let code_head = &inner[..code_end];
    let tail = &inner[code_end..];
    let sep = if code_head.trim_end().ends_with(',') {
        " "
    } else {
        ", "
    };
    Some((None, format!("{code_head}{sep}tileScale=4{tail}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_error_classifier_covers_all_categories() {
        assert_eq!(
            classify_gee_error("GEE_API_ERROR (HTTP 400): User memory limit exceeded."),
            GeeErrorClass::MemoryLimitExceeded
        );
        assert_eq!(
            classify_gee_error("Computed value is too large."),
            GeeErrorClass::MemoryLimitExceeded
        );
        assert_eq!(
            classify_gee_error("Computation timed out."),
            GeeErrorClass::ComputationTimedOut
        );
        assert_eq!(
            classify_gee_error("GEE_API_ERROR (HTTP 504): Deadline exceeded"),
            GeeErrorClass::ComputationTimedOut
        );
        assert_eq!(
            classify_gee_error("GEE_EMPTY_COLLECTION: no images"),
            GeeErrorClass::EmptyCollection
        );
        assert_eq!(
            classify_gee_error("Image.bandNames: Parameter 'image' is required."),
            GeeErrorClass::EmptyCollection
        );
        assert_eq!(
            classify_gee_error("GEE_API_ERROR (HTTP 429): Too Many Requests"),
            GeeErrorClass::RateLimited429
        );
        assert_eq!(
            classify_gee_error("GEE_API_ERROR (HTTP 403): Permission denied"),
            GeeErrorClass::NonRetryable
        );
        assert_eq!(
            classify_gee_error("GEE_API_ERROR (HTTP 400): Unknown function: 'Foo.bar'."),
            GeeErrorClass::NonRetryable
        );
    }

    #[test]
    fn unit_quadtree_count_weighted_merge_beats_naive_mean() {
        // Skewed valid-pixel counts:
        // Q0: 10 pixels with mean 0.10 (sum = 1.0)
        // Q1: 90 pixels with mean 0.90 (sum = 81.0)
        // Q2: 0 valid pixels (all masked cloud/water) -> ignored
        // Q3: 100 pixels with mean 0.50 (sum = 50.0)
        // True weighted mean = (1 + 81 + 50) / 200 = 132 / 200 = 0.66
        // Naive arithmetic mean of non-empty quadrants = (0.10 + 0.90 + 0.50) / 3 = 0.50 (WRONG!)
        let parts = vec![
            QuadrantReduceResult {
                mean: Some(0.10),
                min: Some(0.02),
                max: Some(0.25),
                count: 10,
            },
            QuadrantReduceResult {
                mean: Some(0.90),
                min: Some(0.70),
                max: Some(0.98),
                count: 90,
            },
            QuadrantReduceResult {
                mean: None,
                min: None,
                max: None,
                count: 0,
            },
            QuadrantReduceResult {
                mean: Some(0.50),
                min: Some(-0.05),
                max: Some(0.80),
                count: 100,
            },
        ];
        let merged = merge_quadrant_stats(&parts);
        assert_eq!(merged.count, 200);
        assert!((merged.mean.unwrap() - 0.66).abs() < 1e-6);
        assert!((merged.mean.unwrap() - 0.50).abs() > 0.10);
        assert!((merged.min.unwrap() - (-0.05)).abs() < 1e-9);
        assert!((merged.max.unwrap() - 0.98).abs() < 1e-9);

        // All-empty quadrants stay honest None
        let empty = merge_quadrant_stats(&[QuadrantReduceResult {
            mean: None,
            min: None,
            max: None,
            count: 0,
        }]);
        assert_eq!(empty.mean, None);
        assert_eq!(empty.min, None);
        assert_eq!(empty.max, None);
        assert_eq!(empty.count, 0);
    }

    #[test]
    fn unit_tilescale_escalation_and_quadtree_fallback() {
        let bbox = [117.0, 31.0, 118.0, 32.0];

        // Case 1: Succeeds at tileScale=4
        let mut seen_scales = Vec::new();
        let (res, log) = run_reduce_with_tile_scale_and_quadtree(bbox, |sub_bbox, ts| {
            assert!(
                sub_bbox.is_none(),
                "quadtree should not run when tileScale=4 succeeds"
            );
            seen_scales.push(ts);
            if ts < 4 {
                Err("GEE_API_ERROR (HTTP 400): User memory limit exceeded".into())
            } else {
                Ok(QuadrantReduceResult {
                    mean: Some(0.42),
                    min: Some(0.1),
                    max: Some(0.8),
                    count: 1000,
                })
            }
        })
        .expect("heals at tileScale=4");
        assert_eq!(seen_scales, vec![1, 2, 4]);
        assert_eq!(res.mean, Some(0.42));
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].action, "escalate_tile_scale");
        assert_eq!(log[0].detail["from"], 1);
        assert_eq!(log[0].detail["to"], 2);
        assert_eq!(log[1].detail["from"], 2);
        assert_eq!(log[1].detail["to"], 4);

        // Case 2: Fails all tileScale steps through 16 -> falls back to 2x2 quadtree
        let mut seen_all = Vec::new();
        let mut quad_idx = 0usize;
        let quad_data = [(0.2, 25u64), (0.8, 75u64), (0.4, 50u64), (0.6, 50u64)];
        let (q_res, q_log) = run_reduce_with_tile_scale_and_quadtree(bbox, |sub_bbox, ts| {
            if sub_bbox.is_none() {
                seen_all.push(ts);
                Err("User memory limit exceeded".into())
            } else {
                assert_eq!(ts, 16);
                let (m, c) = quad_data[quad_idx];
                quad_idx += 1;
                Ok(QuadrantReduceResult {
                    mean: Some(m),
                    min: Some(m - 0.1),
                    max: Some(m + 0.1),
                    count: c,
                })
            }
        })
        .expect("heals via 2x2 quadtree");
        assert_eq!(seen_all, vec![1, 2, 4, 8, 16]);
        assert_eq!(quad_idx, 4);
        let expected_mean = (0.2 * 25.0 + 0.8 * 75.0 + 0.4 * 50.0 + 0.6 * 50.0) / 200.0;
        assert!((q_res.mean.unwrap() - expected_mean).abs() < 1e-6);
        assert_eq!(q_log.last().unwrap().action, "spatial_chunked_reduce");
        assert_eq!(q_log.last().unwrap().detail["grid"], "2x2");

        // Case 3: NonRetryable error stops immediately on attempt 1
        let mut non_retry_calls = 0;
        let err = run_reduce_with_tile_scale_and_quadtree(bbox, |sub_bbox, _ts| {
            assert!(sub_bbox.is_none(), "must not fallback on 403");
            non_retry_calls += 1;
            Err("GEE_API_ERROR (HTTP 403): Permission denied".into())
        })
        .expect_err("403 must fail fast");
        assert_eq!(non_retry_calls, 1);
        assert!(err.contains("403"));
    }

    #[test]
    fn unit_empty_collection_cloud_relax_window_expand_and_honest_termination() {
        // 1. Unfiltered scenes > 0 -> relaxes cloud threshold stepwise (5% -> 20% -> 40%)
        let r1 = resolve_empty_collection_with_healing(
            "COPERNICUS/S2_SR_HARMONIZED",
            false,
            true,
            Some(5.0),
            Some("2024-07-01"),
            Some("2024-07-04"),
            |_s, _e, mc| match mc {
                None => Ok(3),
                Some(c) if c >= 40.0 => Ok(2),
                _ => Ok(0),
            },
        )
        .unwrap();
        assert!(r1.found);
        assert_eq!(r1.effective_max_cloud, Some(40.0));
        assert_eq!(r1.scene_count, 2);
        assert!(r1
            .healing_log
            .iter()
            .any(|e| e.action == "relax_cloud_threshold" && e.detail["to"] == 40.0));

        // 2. Unfiltered scenes == 0 -> expands date window symmetrically (±7 -> ±15)
        let r2 = resolve_empty_collection_with_healing(
            "COPERNICUS/S2_SR_HARMONIZED",
            false,
            true,
            Some(30.0),
            Some("2024-07-01"),
            Some("2024-07-03"),
            |s, _e, _mc| {
                if s == Some("2024-06-16") {
                    Ok(4)
                } else {
                    Ok(0)
                }
            },
        )
        .unwrap();
        assert!(r2.found);
        assert_eq!(r2.effective_start_date.as_deref(), Some("2024-06-16"));
        assert_eq!(r2.effective_end_date.as_deref(), Some("2024-07-18"));
        assert!(r2
            .healing_log
            .iter()
            .any(|e| e.action == "expand_date_window" && e.detail["delta_days"] == 15));

        // 3. Always empty -> terminates honestly with S1_GRD alternative suggestion
        let mut calls = 0usize;
        let r3 = resolve_empty_collection_with_healing(
            "COPERNICUS/S2_SR_HARMONIZED",
            false,
            true,
            Some(10.0),
            Some("2024-07-01"),
            Some("2024-07-03"),
            |_s, _e, _mc| {
                calls += 1;
                Ok(0)
            },
        )
        .unwrap();
        assert!(!r3.found);
        assert_eq!(r3.scene_count, 0);
        assert_eq!(
            r3.suggested_alternative.as_deref(),
            Some("COPERNICUS/S1_GRD")
        );
        assert!(
            calls <= 10,
            "empty healing must be strictly bounded: {calls}"
        );
        assert_eq!(
            r3.healing_log.last().unwrap().action,
            "empty_exhausted_suggestion"
        );
    }

    #[test]
    fn unit_429_adaptive_throttle_and_backoff_bounds() {
        let mut state = AdaptiveThrottleState::new(16, 4);
        let mut prev_delay = 0u64;
        for attempt in 0..4u32 {
            let (delay, ev) = state
                .on_rate_limit(attempt, 42)
                .expect("retry allowed while attempt < max_retries");
            assert!(delay >= prev_delay);
            assert!(delay <= MAX_429_BACKOFF_MS);
            assert_eq!(ev.action, "throttle_concurrency");
            prev_delay = delay;
        }
        assert_eq!(state.current_concurrency, 1);
        assert!(state.on_rate_limit(4, 42).is_none());
    }

    #[test]
    fn unit_script_whitelist_retry_bumps_only_tilescale() {
        let script = "res = img.reduceRegion(reducer=ee.Reducer.mean(), geometry=AOI, scale=10, maxPixels=1e9, tileScale=2)\nRESULT = res.getInfo()";
        let (patched, ev) = build_whitelisted_script_retry(script, "User memory limit exceeded")
            .expect("memory error should produce whitelisted tileScale bump");
        assert!(patched.contains("tileScale=4"));
        assert!(!patched.contains("tileScale=2"));
        assert_eq!(ev.action, "script_whitelist_retry");
        assert_eq!(ev.detail["from"], 2);
        assert_eq!(ev.detail["to"], 4);
        assert_eq!(ev.detail["max_attempts"], 1);

        let no_ts = "res = img.reduceRegion(reducer=ee.Reducer.mean(), geometry=AOI, scale=10)";
        let (injected, ev2) = build_whitelisted_script_retry(no_ts, "Computation timed out")
            .expect("timeout should inject tileScale=4");
        assert!(injected.contains("tileScale=4"));
        assert_eq!(ev2.detail["to"], 4);

        let at_max =
            "res = img.reduceRegion(reducer=ee.Reducer.mean(), geometry=AOI, tileScale=16)";
        assert!(build_whitelisted_script_retry(at_max, "User memory limit exceeded").is_none());

        assert!(build_whitelisted_script_retry(script, "HTTP 403 Forbidden").is_none());

        // Comment-blind regression checks [P1-5]:
        // 1. Trailing inline comment on last arg must receive tileScale=4 BEFORE `# comment`
        let commented_last = "res = img.reduceRegion(\n    reducer=ee.Reducer.mean(),\n    geometry=AOI,\n    scale=10  # native 10m\n)\nRESULT = res.getInfo()";
        let (patched_c1, _) =
            build_whitelisted_script_retry(commented_last, "User memory limit exceeded")
                .expect("should patch multiline call with trailing comment");
        assert!(
            patched_c1.contains("scale=10, tileScale=4  # native 10m"),
            "tileScale=4 must be injected before `# comment`, got:\n{patched_c1}"
        );

        // 2. Parenthesis & unmatched quote inside inline `# comment` must not corrupt matching
        let comment_with_paren = "res = img.reduceRegion(\n    reducer=ee.Reducer.mean(),\n    scale=10,  # meters (native) don't change\n    geometry=AOI\n)\nRESULT = res.getInfo()";
        let (patched_c2, _) =
            build_whitelisted_script_retry(comment_with_paren, "Computation timed out")
                .expect("comment with paren/quote must not break call span matching");
        assert!(
            patched_c2.contains("geometry=AOI, tileScale=4\n)"),
            "expected tileScale=4 after geometry=AOI, got:\n{patched_c2}"
        );

        // 3. Commented-out `.reduceRegion(...)` line must be ignored
        let only_commented = "# old = img.reduceRegion(scale=10)\nval = 1";
        assert!(
            build_whitelisted_script_retry(only_commented, "User memory limit exceeded").is_none()
        );
    }
}
