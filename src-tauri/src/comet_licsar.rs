use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use insar_gis::RasterProcessRequest;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::{
    atomic_replace_verified_file, attach_raster_preview_fields, bbox_cache_tag,
    current_geodata_cancel_flag, discover_native_gis_engine, execute_ssrf_guarded_get_for_channel,
    existing_valid_science_file_bytes, fetch_allowlisted_preview_data_url, file_dev_ino,
    filter_open_geodata_items_by_aoi, is_geodata_cancelled, is_trusted_builtin_geodata_host,
    is_trusted_stac_host, make_unique_tmp_path, open_file_readonly_nofollow,
    read_bytes_response_bounded, read_json_response_bounded, safe_canonical_asset_stem,
    validate_and_promote_temp_file, validate_tiff_ifd_structure_from_file,
    with_geodata_cancel_scope, OpenGeodataQueryRequest, MAX_JSON_METADATA_BYTES,
    MAX_SCIENCE_DOWNLOAD_BYTES,
};

pub(crate) const JASMIN_PRODUCTS_BASE: &str =
    "https://gws-access.jasmin.ac.uk/public/nceo_geohazards/LiCSAR_products";
pub(crate) const JASMIN_PRODUCTS_PUBLIC_BASE: &str =
    "https://gws-access.jasmin.ac.uk/public/nceo_geohazards/LiCSAR_products.public";

const MAX_FETCH_WORKERS: usize = 6;
const MAX_CANDIDATE_TRACKS: usize = 6;
const MAX_CANDIDATE_FRAMES_PER_TRACK: usize = 12;
const LICSAR_LAT_BAND_MARGIN_DEG: f64 = 6.0;
const MAX_FRAMES_PER_TRACK: usize = 3;
const MAX_SEARCH_SCENES: usize = 12;
const MAX_SEARCH_PAIRS_PER_FRAME: usize = 4;
const MAX_DOWNLOAD_PAIRS_PER_FRAME: usize = 2;
const LICSAR_REQUEST_TIMEOUT_SECS: u64 = 15;
const LICSAR_MAX_ATTEMPTS: usize = 2;
const LICSAR_MAX_HTML_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ERROR_SAMPLES: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LicsarProductKind {
    Coherence,
    Unwrapped,
    Wrapped,
    Dem,
    All,
}

impl LicsarProductKind {
    pub(crate) fn canonical_key(self) -> &'static str {
        match self {
            Self::Coherence => "coherence",
            Self::Unwrapped => "unwrapped",
            Self::Wrapped => "wrapped",
            Self::Dem => "dem",
            Self::All => "all",
        }
    }
}

pub(crate) fn deterministic_licsar_raw_download_path(
    out_dir: &Path,
    safe_frame: &str,
    bbox_tag: &str,
    safe_tif_fn: &str,
) -> std::path::PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(safe_frame.as_bytes());
    hasher.update(b"|");
    hasher.update(bbox_tag.as_bytes());
    hasher.update(b"|");
    hasher.update(safe_tif_fn.as_bytes());
    let digest = hasher.finalize();
    let tag = format!(
        "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5]
    );
    out_dir.join(format!(".licsar_raw_{safe_frame}_{tag}.tif"))
}

pub(crate) fn parse_licsar_product_kind(raw: Option<&str>) -> LicsarProductKind {
    let Some(token) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return LicsarProductKind::Coherence;
    };
    let upper = token.to_ascii_uppercase();
    match upper.as_str() {
        "ALL" => LicsarProductKind::All,
        "DEM" | "HGT" | "GEOCODED_HGT_GEOTIFF" => LicsarProductKind::Dem,
        "WRAPPED" | "DIFF_PHA" | "WRAPPED_PHA" | "PHA" | "GEOCODED_WRAPPED_PHA_GEOTIFF" => {
            LicsarProductKind::Wrapped
        }
        "UNWRAPPED" | "UNW" | "UNW_GEOTIFF" | "GEOCODED_UNW_GEOTIFF" => {
            LicsarProductKind::Unwrapped
        }
        "COHERENCE"
        | "COH"
        | "COH_GEOTIFF"
        | "CC"
        | "GEOCODED_COHERENCE_GEOTIFF"
        | "GEOCODED_UNW_COH" => LicsarProductKind::Coherence,
        _ => {
            if upper.contains("DEM") || upper.contains("HGT") {
                LicsarProductKind::Dem
            } else if upper.contains("DIFF_PHA") || upper.contains("WRAPPED") {
                LicsarProductKind::Wrapped
            } else if upper.contains("UNW") && !upper.contains("COH") && !upper.contains("CC") {
                LicsarProductKind::Unwrapped
            } else if upper == "EVERYTHING" || upper == "ALL_PRODUCTS" {
                LicsarProductKind::All
            } else {
                LicsarProductKind::Coherence
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct FetchFailureSummary {
    pub(crate) total_failures: usize,
    pub(crate) timeout_count: usize,
    pub(crate) not_found_count: usize,
    pub(crate) sample_errors: Vec<String>,
}

impl FetchFailureSummary {
    pub(crate) fn record(&mut self, err: &str) {
        self.total_failures = self.total_failures.saturating_add(1);
        if is_timeout_error(err) {
            self.timeout_count = self.timeout_count.saturating_add(1);
        }
        if is_not_found_error(err) {
            self.not_found_count = self.not_found_count.saturating_add(1);
        }
        let concise = concise_error_sample(err);
        if !concise.is_empty()
            && self.sample_errors.len() < MAX_ERROR_SAMPLES
            && !self.sample_errors.iter().any(|s| s == &concise)
        {
            self.sample_errors.push(concise);
        }
    }
}

fn is_timeout_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("deadline exceeded")
        || lower.contains("operation timed out")
}

fn is_cancelled_error(err: &str) -> bool {
    let upper = err.to_ascii_uppercase();
    upper.contains("CANCELLED") || upper.contains("CANCELED")
}

fn is_retryable_fetch_error(err: &str) -> bool {
    if is_cancelled_error(err) {
        return false;
    }
    let lower = err.to_ascii_lowercase();
    if lower.contains("http 404") || lower.contains("http 403") || lower.contains("http 401") {
        return false;
    }
    if lower.contains("ssrf_blocked")
        || lower.contains("invalid_")
        || lower.contains("unexpected_content_type")
        || lower.contains("unsupported_content_encoding")
    {
        return false;
    }
    true
}

fn concise_error_sample(raw: &str) -> String {
    let trimmed = raw.trim().replace(['\r', '\n'], " ");
    if trimmed.chars().count() <= 200 {
        trimmed
    } else {
        let mut out: String = trimmed.chars().take(197).collect();
        out.push_str("...");
        out
    }
}

fn is_not_found_error(err: &str) -> bool {
    let terminal_err = err
        .split_once("; fallback failed: ")
        .map_or(err, |(_, fb)| fb);
    let upper = terminal_err.to_ascii_uppercase();
    upper.contains("(HTTP 404")
        && !upper.contains("(HTTP 5")
        && !upper.contains("(HTTP 403")
        && !upper.contains("(HTTP 407")
        && !upper.contains("(HTTP 429")
        && !upper.contains("COMET_LICSAR_HTML_REQUEST_FAILED")
        && !upper.contains("SSRF_REJECTED")
        && !upper.contains("UNEXPECTED_CONTENT_TYPE")
        && !is_timeout_error(terminal_err)
}

pub(crate) fn classify_licsar_fetch_error(failures: &FetchFailureSummary) -> String {
    let sample = if failures.sample_errors.is_empty() {
        "unknown JASMIN error".to_owned()
    } else {
        failures.sample_errors.join("; ")
    };
    if failures.total_failures > 0 && failures.not_found_count == failures.total_failures {
        return format!(
            "LICSAR_UPSTREAM_NOT_FOUND: JASMIN LiCSAR 上游目录或产品不存在（HTTP 404，共 {} 次失败，示例: {sample}）。该轨道/Frame 可能尚未在 JASMIN 公开归档中发布或目录结构已迁移，请稍后重试或切换其他区域/时间窗口",
            failures.total_failures
        );
    }
    let is_timeout = failures.timeout_count > 0
        && failures.timeout_count.saturating_mul(2) >= failures.total_failures;
    let code = if is_timeout {
        "LICSAR_UPSTREAM_TIMEOUT"
    } else {
        "LICSAR_JASMIN_UNAVAILABLE"
    };
    format!(
        "{code}: JASMIN LiCSAR 上游请求失败（共 {} 次失败，示例: {sample}）。请检查设置中 COMET-LiCSAR 通道的系统代理或手动代理配置后重试",
        failures.total_failures
    )
}

pub(crate) struct VerifiedLicsarScene {
    pub(crate) item_id: String,
    pub(crate) track: i32,
    pub(crate) frame_id: String,
    pub(crate) base_url: &'static str,
    pub(crate) pair: Option<String>,
    pub(crate) datetime_iso: String,
    pub(crate) frame_bbox: [f64; 4],
    pub(crate) polygon_ring: Vec<[f64; 2]>,
    pub(crate) tif_url: String,
    pub(crate) browse_png_url: Option<String>,
    pub(crate) preview_data_url: Option<String>,
    pub(crate) product_type: String,
}

pub(crate) struct LicsarCollectOutput {
    pub(crate) scenes: Vec<VerifiedLicsarScene>,
    pub(crate) primary_endpoint: String,
    pub(crate) failures: FetchFailureSummary,
}

pub(crate) struct LicsarQueryParams<'a> {
    pub(crate) bbox: [f64; 4],
    pub(crate) req_track: Option<u32>,
    pub(crate) req_frame: Option<&'a str>,
    pub(crate) req_orbit: Option<&'a str>,
    pub(crate) explicit_product_type: Option<&'a str>,
    pub(crate) kw_sub_product: Option<&'a str>,
    pub(crate) start_date: Option<&'a str>,
    pub(crate) end_date: &'a str,
    pub(crate) has_date_filter: bool,
    pub(crate) should_download: bool,
    pub(crate) has_explicit_out_dir: bool,
    pub(crate) out_dir: &'a Path,
}

fn extract_requested_frame_id(tag: &str) -> Option<&str> {
    let stripped = tag.trim().strip_prefix("LiCSAR_").unwrap_or(tag.trim());
    let mut parts = stripped.split('_');
    let p0 = parts.next()?;
    let p1 = parts.next()?;
    let p2 = parts.next()?;
    let valid_p0 = p0.len() == 4
        && p0[..3].bytes().all(|b| b.is_ascii_digit())
        && matches!(p0.as_bytes()[3], b'A' | b'D');
    let valid_p1 = !p1.is_empty() && p1.bytes().all(|b| b.is_ascii_digit());
    let valid_p2 = !p2.is_empty() && p2.bytes().all(|b| b.is_ascii_digit());
    if valid_p0 && valid_p1 && valid_p2 {
        let len = p0.len() + 1 + p1.len() + 1 + p2.len();
        stripped.get(..len)
    } else {
        None
    }
}

fn is_http_path_fallback_error(err: &str) -> bool {
    let upper = err.to_ascii_uppercase();
    upper.contains("(HTTP 404") || upper.contains("(HTTP 403")
}

fn alternate_jasmin_base(base: &'static str) -> &'static str {
    if base == JASMIN_PRODUCTS_PUBLIC_BASE {
        JASMIN_PRODUCTS_BASE
    } else {
        JASMIN_PRODUCTS_PUBLIC_BASE
    }
}

fn fetch_jasmin_path_with_fallback(
    rel_path: &str,
    preferred_base: &'static str,
    fetch_text_retry: &(dyn Fn(&str) -> Result<String, String> + Sync),
) -> Result<(String, &'static str, String), String> {
    let primary_url = format!("{preferred_base}/{rel_path}");
    match fetch_text_retry(&primary_url) {
        Ok(body) => Ok((body, preferred_base, primary_url)),
        Err(primary_err) => {
            if is_cancelled_error(&primary_err) || !is_http_path_fallback_error(&primary_err) {
                return Err(primary_err);
            }
            let fallback_base = alternate_jasmin_base(preferred_base);
            let fallback_url = format!("{fallback_base}/{rel_path}");
            match fetch_text_retry(&fallback_url) {
                Ok(body) => Ok((body, fallback_base, fallback_url)),
                Err(fallback_err) => Err(format!(
                    "primary failed: {primary_err}; fallback failed: {fallback_err}"
                )),
            }
        }
    }
}

pub(crate) fn licsar_frame_matches(frame_id: &str, req_frame: &str) -> bool {
    let f_trim = req_frame.trim();
    if frame_id.eq_ignore_ascii_case(f_trim) {
        return true;
    }
    let f_up = f_trim.to_ascii_uppercase();
    frame_id
        .to_ascii_uppercase()
        .split('_')
        .any(|seg| seg == f_up)
}

fn run_bounded<T, R, F>(items: &[T], max_workers: usize, f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(usize, &T) -> R + Sync,
{
    if items.is_empty() {
        return Vec::new();
    }
    let worker_count = items.len().min(max_workers.max(1));
    if worker_count == 1 {
        return items
            .iter()
            .enumerate()
            .map(|(i, item)| f(i, item))
            .collect();
    }
    let next_idx = AtomicUsize::new(0);
    let slots: Vec<Mutex<Option<R>>> = (0..items.len()).map(|_| Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| loop {
                let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                if idx >= items.len() {
                    break;
                }
                let val = f(idx, &items[idx]);
                if let Ok(mut guard) = slots[idx].lock() {
                    *guard = Some(val);
                }
            });
        }
    });
    slots
        .into_iter()
        .filter_map(|m| m.into_inner().ok().flatten())
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn parse_track_frame_candidates(
    track: i32,
    track_html: &str,
    min_lat: f64,
    max_lat: f64,
    cy: f64,
    requested_item_tag: Option<&str>,
    req_frame: Option<&str>,
    req_orbit: Option<&str>,
) -> Vec<(f64, String)> {
    let asc_prefix = format!("{track:03}A_");
    let desc_prefix = format!("{track:03}D_");
    let lat_lo = min_lat - LICSAR_LAT_BAND_MARGIN_DEG;
    let lat_hi = max_lat + LICSAR_LAT_BAND_MARGIN_DEG;
    let requested_fid = requested_item_tag.and_then(extract_requested_frame_id);
    let mut frame_candidates: Vec<(f64, String)> = Vec::new();
    for part in track_html.split("href=\"") {
        if let Some(end_q) = part.find('"') {
            let link = part[..end_q].trim_end_matches('/');
            let is_asc = link.starts_with(&asc_prefix);
            let is_desc = link.starts_with(&desc_prefix);
            if link.len() < 15
                || (!is_asc && !is_desc)
                || !link.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                continue;
            }
            if req_orbit == Some("ASCENDING") && !is_asc {
                continue;
            }
            if req_orbit == Some("DESCENDING") && !is_desc {
                continue;
            }
            let exact_requested_frame = requested_fid
                .is_some_and(|fid| fid.eq_ignore_ascii_case(link))
                || requested_item_tag.is_some_and(|tag| tag.contains(link));
            let center_lat_opt = link
                .split('_')
                .nth(1)
                .and_then(|s| s.parse::<f64>().ok())
                .map(|colat100| 90.0 - colat100 / 100.0);
            if !exact_requested_frame {
                let Some(center_lat) = center_lat_opt else {
                    continue;
                };
                if center_lat < lat_lo || center_lat > lat_hi {
                    continue;
                }
            }
            let approx_lat_diff = if exact_requested_frame {
                -1.0
            } else {
                center_lat_opt.map(|lat| (lat - cy).abs()).unwrap_or(90.0)
            };
            if !frame_candidates.iter().any(|(_, f)| f == link) {
                frame_candidates.push((approx_lat_diff, link.to_owned()));
            }
        }
    }
    frame_candidates.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    if let Some(f_filter) = req_frame {
        frame_candidates.retain(|(_, fid)| licsar_frame_matches(fid, f_filter));
    }
    frame_candidates.truncate(MAX_CANDIDATE_FRAMES_PER_TRACK);
    frame_candidates
}

fn parse_frame_polygon(
    poly_txt: &str,
    bbox: [f64; 4],
    exact_aoi: Option<&insar_provider::catalog::PreparedCatalogueAoi>,
) -> Option<([f64; 4], Vec<[f64; 2]>)> {
    let [min_lon, min_lat, max_lon, max_lat] = bbox;
    let mut ring: Vec<[f64; 2]> = Vec::new();
    let mut f_min_lon = f64::INFINITY;
    let mut f_max_lon = f64::NEG_INFINITY;
    let mut f_min_lat = f64::INFINITY;
    let mut f_max_lat = f64::NEG_INFINITY;
    for line in poly_txt.lines() {
        let mut nums = line.split_whitespace();
        if let (Some(lon_s), Some(lat_s)) = (nums.next(), nums.next()) {
            if let (Ok(lon), Ok(lat)) = (lon_s.parse::<f64>(), lat_s.parse::<f64>()) {
                f_min_lon = f_min_lon.min(lon);
                f_max_lon = f_max_lon.max(lon);
                f_min_lat = f_min_lat.min(lat);
                f_max_lat = f_max_lat.max(lat);
                ring.push([lon, lat]);
            }
        }
    }
    if ring.len() < 3 {
        return None;
    }
    if ring.first() != ring.last() {
        if let Some(&first_pt) = ring.first() {
            ring.push(first_pt);
        }
    }
    let intersects = f_max_lon >= min_lon
        && f_min_lon <= max_lon
        && f_max_lat >= min_lat
        && f_min_lat <= max_lat;
    if !intersects {
        return None;
    }
    if let Some(aoi) = exact_aoi {
        let frame_geom = json!({
            "type": "Polygon",
            "coordinates": [ring.clone()]
        });
        let geom_obj = frame_geom.as_object()?;
        if insar_core::validated_polygonal_geojson(geom_obj).is_none()
            || !aoi.intersects_footprint(geom_obj)
        {
            return None;
        }
    }
    Some(([f_min_lon, f_min_lat, f_max_lon, f_max_lat], ring))
}

fn parse_interferogram_pairs(
    ifg_html: &str,
    requested_item_tag: Option<&str>,
    start_ymd: Option<&str>,
    end_ymd: &str,
    has_date_filter: bool,
    max_pairs: usize,
) -> Vec<String> {
    let mut pairs: Vec<String> = Vec::new();
    for p in ifg_html.split("href=\"") {
        if let Some(eq) = p.find('"') {
            let entry = p[..eq].trim_end_matches('/');
            if entry.len() == 17
                && entry.as_bytes().get(8) == Some(&b'_')
                && entry.chars().all(|c| c.is_ascii_digit() || c == '_')
            {
                pairs.push(entry.to_owned());
            }
        }
    }
    pairs.sort();
    pairs.dedup();
    let mut candidate_pairs: Vec<String> = Vec::new();
    if let Some(tag) = requested_item_tag {
        for pr in &pairs {
            if tag.contains(pr) && !candidate_pairs.contains(pr) {
                candidate_pairs.push(pr.clone());
            }
        }
    }
    let filtered_by_date: Vec<String> = pairs
        .iter()
        .filter(|pr| {
            let sec = &pr[9..17];
            let after_start = start_ymd.map(|s| sec >= s).unwrap_or(true);
            let before_end = sec <= end_ymd;
            after_start && before_end
        })
        .cloned()
        .collect();
    // Never silently fall back to out-of-range historical pairs when a date window was requested.
    let source_pool = if has_date_filter {
        &filtered_by_date
    } else {
        &pairs
    };
    for pr in source_pool.iter().rev().take(max_pairs) {
        if !candidate_pairs.contains(pr) {
            candidate_pairs.push(pr.clone());
        }
    }
    candidate_pairs
}

fn fetch_ifg_index_with_fallback(
    track: i32,
    frame_id: &str,
    preferred_base: &'static str,
    fetch_text_retry: &(dyn Fn(&str) -> Result<String, String> + Sync),
) -> Result<(String, &'static str, String), String> {
    let rel = format!("{track}/{frame_id}/interferograms/");
    fetch_jasmin_path_with_fallback(&rel, preferred_base, fetch_text_retry)
}

struct SelectedPairProduct {
    tif_fn: String,
    product_type: &'static str,
    id_suffix: &'static str,
    png_prefs: &'static [&'static str],
}

fn select_pair_products(tifs: &[String], kind: LicsarProductKind) -> Vec<SelectedPairProduct> {
    let mut out = Vec::new();
    let push_if_found = |out: &mut Vec<SelectedPairProduct>,
                         suffix: &str,
                         product_type: &'static str,
                         id_suffix: &'static str,
                         png_prefs: &'static [&'static str]| {
        if let Some(tif_fn) = tifs.iter().find(|f| f.ends_with(suffix)) {
            out.push(SelectedPairProduct {
                tif_fn: tif_fn.clone(),
                product_type,
                id_suffix,
                png_prefs,
            });
        }
    };
    // Intentionally exclude `.geo.unw.png` from georeferenced quicklook draping: JASMIN's
    // `.geo.unw.png` is an opaque white-margin matplotlib figure with large English titles and
    // colorbars that overlap map city labels when draped onto the scene bbox. `.geo.diff_pha.png`,
    // `.geo.cc.png`, and frame `.geo.mli.png` are clean borderless georeferenced rasters.
    match kind {
        LicsarProductKind::Coherence => {
            push_if_found(
                &mut out,
                ".geo.cc.tif",
                "GEOCODED_COHERENCE_GEOTIFF",
                "cc",
                &[".geo.cc.png", ".geo.diff_pha.png"],
            );
        }
        LicsarProductKind::Unwrapped => {
            push_if_found(
                &mut out,
                ".geo.unw.tif",
                "GEOCODED_UNW_GEOTIFF",
                "unw",
                &[".geo.diff_pha.png", ".geo.cc.png"],
            );
        }
        LicsarProductKind::Wrapped => {
            push_if_found(
                &mut out,
                ".geo.diff_pha.tif",
                "GEOCODED_WRAPPED_PHA_GEOTIFF",
                "pha",
                &[".geo.diff_pha.png", ".geo.cc.png"],
            );
        }
        LicsarProductKind::All => {
            push_if_found(
                &mut out,
                ".geo.cc.tif",
                "GEOCODED_COHERENCE_GEOTIFF",
                "cc",
                &[".geo.cc.png", ".geo.diff_pha.png"],
            );
            push_if_found(
                &mut out,
                ".geo.unw.tif",
                "GEOCODED_UNW_GEOTIFF",
                "unw",
                &[".geo.diff_pha.png", ".geo.cc.png"],
            );
            push_if_found(
                &mut out,
                ".geo.diff_pha.tif",
                "GEOCODED_WRAPPED_PHA_GEOTIFF",
                "pha",
                &[".geo.diff_pha.png", ".geo.cc.png"],
            );
        }
        LicsarProductKind::Dem => {}
    }
    out
}

fn select_browse_png(pngs: &[String], prefs: &[&str]) -> Option<String> {
    for suffix in prefs {
        if let Some(found) = pngs.iter().find(|f| f.ends_with(suffix)) {
            return Some(found.clone());
        }
    }
    // Never fall back to matplotlib-annotated `.geo.unw.png`; returning None lets the caller
    // fall back to the borderless frame-level `.geo.mli.png` raster.
    pngs.iter().find(|f| !f.ends_with(".geo.unw.png")).cloned()
}

struct AcceptedFrame {
    track: i32,
    frame_id: String,
    base_url: &'static str,
    frame_bbox: [f64; 4],
    polygon_ring: Vec<[f64; 2]>,
    meta_mli_png: String,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn collect_licsar_verified_scenes(
    candidate_tracks: &[i32],
    bbox: [f64; 4],
    cy: f64,
    req_frame: Option<&str>,
    req_orbit: Option<&str>,
    requested_item_tag: Option<&str>,
    product_kind: LicsarProductKind,
    start_ymd: Option<&str>,
    end_ymd: &str,
    end_dt: &str,
    has_date_filter: bool,
    exact_aoi: Option<&insar_provider::catalog::PreparedCatalogueAoi>,
    max_scenes: usize,
    max_pairs_per_frame: usize,
    skip_previews: bool,
    fetch_text_retry: &(dyn Fn(&str) -> Result<String, String> + Sync),
    fetch_preview_data_url: &(dyn Fn(&str) -> Option<String> + Sync),
) -> LicsarCollectOutput {
    let min_lat = bbox[1].min(bbox[3]);
    let max_lat = bbox[1].max(bbox[3]);
    let tracks: Vec<i32> = candidate_tracks
        .iter()
        .copied()
        .take(MAX_CANDIDATE_TRACKS)
        .collect();
    let mut failures = FetchFailureSummary::default();
    let mut primary_endpoint = tracks
        .first()
        .map(|t| format!("{JASMIN_PRODUCTS_PUBLIC_BASE}/{t}/"))
        .unwrap_or_default();
    let mut first_winning_track: Option<(&'static str, i32)> = None;

    // Stage 1: Fetch track directory listings concurrently (LiCSAR_products.public primary, LiCSAR_products fallback).
    type TrackFramesOutcome = Result<(&'static str, Vec<(f64, String)>), String>;
    let track_results: Vec<TrackFramesOutcome> =
        run_bounded(&tracks, MAX_FETCH_WORKERS, |_, &track| {
            let rel = format!("{track}/");
            fetch_jasmin_path_with_fallback(&rel, JASMIN_PRODUCTS_PUBLIC_BASE, fetch_text_retry)
                .map(|(html, winning_base, _)| {
                    (
                        winning_base,
                        parse_track_frame_candidates(
                            track,
                            &html,
                            min_lat,
                            max_lat,
                            cy,
                            requested_item_tag,
                            req_frame,
                            req_orbit,
                        ),
                    )
                })
        });

    // Stage 2: Resolve exact intersecting frame polygons in bounded waves per track
    // so bbox-only false hits cannot starve genuine intersecting frames.
    let mut accepted_frames: Vec<AcceptedFrame> = Vec::new();
    for (&track, res) in tracks.iter().zip(track_results) {
        if accepted_frames.len() >= max_scenes {
            break;
        }
        let (track_base, candidates) = match res {
            Ok(pair) => pair,
            Err(err) => {
                failures.record(&err);
                continue;
            }
        };
        if first_winning_track.is_none() {
            first_winning_track = Some((track_base, track));
        }
        let mut accepted_for_track = 0usize;
        let mut cursor = 0usize;
        while cursor < candidates.len()
            && accepted_for_track < MAX_FRAMES_PER_TRACK
            && accepted_frames.len() < max_scenes
        {
            let end = (cursor + MAX_FETCH_WORKERS).min(candidates.len());
            let wave = &candidates[cursor..end];
            let poly_results = run_bounded(wave, MAX_FETCH_WORKERS, |_, (_, frame_id)| {
                let rel = format!("{track}/{frame_id}/metadata/{frame_id}-poly.txt");
                fetch_jasmin_path_with_fallback(&rel, track_base, fetch_text_retry)
            });
            for ((_, frame_id), poly_res) in wave.iter().zip(poly_results) {
                if accepted_for_track >= MAX_FRAMES_PER_TRACK || accepted_frames.len() >= max_scenes
                {
                    break;
                }
                let (poly_txt, frame_base, _) = match poly_res {
                    Ok(res) => res,
                    Err(err) => {
                        failures.record(&err);
                        continue;
                    }
                };
                if let Some((frame_bbox, polygon_ring)) =
                    parse_frame_polygon(&poly_txt, bbox, exact_aoi)
                {
                    let meta_mli_png =
                        format!("{frame_base}/{track}/{frame_id}/metadata/{frame_id}.geo.mli.png");
                    accepted_frames.push(AcceptedFrame {
                        track,
                        frame_id: frame_id.clone(),
                        base_url: frame_base,
                        frame_bbox,
                        polygon_ring,
                        meta_mli_png,
                    });
                    accepted_for_track += 1;
                }
            }
            cursor = end;
        }
    }

    if accepted_frames.is_empty() {
        if let Some((winning_base, winning_track)) = first_winning_track {
            primary_endpoint = format!("{winning_base}/{winning_track}/");
        }
        return LicsarCollectOutput {
            scenes: Vec::new(),
            primary_endpoint,
            failures,
        };
    }

    // Fast path for frame-level DEM: skip interferograms/ listings completely.
    if product_kind == LicsarProductKind::Dem {
        let mut scenes: Vec<VerifiedLicsarScene> = accepted_frames
            .into_iter()
            .take(max_scenes)
            .map(|frame| {
                let hgt_url = format!(
                    "{}/{}/{}/metadata/{}.geo.hgt.tif",
                    frame.base_url, frame.track, frame.frame_id, frame.frame_id
                );
                VerifiedLicsarScene {
                    item_id: format!("LiCSAR_{}", frame.frame_id),
                    track: frame.track,
                    frame_id: frame.frame_id,
                    base_url: frame.base_url,
                    pair: None,
                    datetime_iso: format!("{end_dt}T00:00:00Z"),
                    frame_bbox: frame.frame_bbox,
                    polygon_ring: frame.polygon_ring,
                    tif_url: hgt_url,
                    browse_png_url: Some(frame.meta_mli_png),
                    preview_data_url: None,
                    product_type: "GEOCODED_HGT_GEOTIFF".to_owned(),
                }
            })
            .collect();
        if !skip_previews {
            attach_previews_parallel(&mut scenes, fetch_preview_data_url);
        }
        if let Some(first_scene) = scenes.first() {
            primary_endpoint = format!("{}/{}/", first_scene.base_url, first_scene.track);
        } else if let Some((winning_base, winning_track)) = first_winning_track {
            primary_endpoint = format!("{winning_base}/{winning_track}/");
        }
        return LicsarCollectOutput {
            scenes,
            primary_endpoint,
            failures,
        };
    }

    // Stage 3: Fetch interferograms/ index concurrently (LiCSAR_products.public primary, LiCSAR_products fallback).
    let ifg_results = run_bounded(&accepted_frames, MAX_FETCH_WORKERS, |_, frame| {
        fetch_ifg_index_with_fallback(
            frame.track,
            &frame.frame_id,
            frame.base_url,
            fetch_text_retry,
        )
    });

    struct PairJob {
        frame_idx: usize,
        track: i32,
        frame_id: String,
        pair: String,
        ifg_base: &'static str,
    }

    let mut pair_jobs: Vec<PairJob> = Vec::new();
    let mut dem_fallback_frames: Vec<usize> = Vec::new();
    let max_pair_jobs = max_scenes.saturating_mul(2).max(max_pairs_per_frame);

    for (frame_idx, (frame, res)) in accepted_frames.iter().zip(ifg_results).enumerate() {
        let (ifg_html, winning_ifg_base, _) = match res {
            Ok(res) => res,
            Err(err) => {
                failures.record(&err);
                continue;
            }
        };
        let candidate_pairs = parse_interferogram_pairs(
            &ifg_html,
            requested_item_tag,
            start_ymd,
            end_ymd,
            has_date_filter,
            max_pairs_per_frame,
        );
        if candidate_pairs.is_empty() {
            if product_kind == LicsarProductKind::All {
                dem_fallback_frames.push(frame_idx);
            }
            continue;
        }
        for pair in candidate_pairs {
            if pair_jobs.len() >= max_pair_jobs {
                break;
            }
            pair_jobs.push(PairJob {
                frame_idx,
                track: frame.track,
                frame_id: frame.frame_id.clone(),
                pair,
                ifg_base: winning_ifg_base,
            });
        }
    }

    // Stage 4: Fetch candidate pair directories concurrently (with HTTP 404/403 fallback across JASMIN roots).
    let pair_results = run_bounded(&pair_jobs, MAX_FETCH_WORKERS, |_, job| {
        let rel = format!(
            "{}/{}/interferograms/{}/",
            job.track, job.frame_id, job.pair
        );
        fetch_jasmin_path_with_fallback(&rel, job.ifg_base, fetch_text_retry)
    });

    let mut scenes: Vec<VerifiedLicsarScene> = Vec::new();
    for (job, res) in pair_jobs.into_iter().zip(pair_results) {
        if scenes.len() >= max_scenes {
            break;
        }
        let (pair_html, _, winning_pair_dir) = match res {
            Ok(res) => res,
            Err(err) => {
                failures.record(&err);
                continue;
            }
        };
        let mut tifs: Vec<String> = Vec::new();
        let mut pngs: Vec<String> = Vec::new();
        for p in pair_html.split("href=\"") {
            if let Some(eq) = p.find('"') {
                let fn_entry = &p[..eq];
                if !fn_entry.contains(['/', '\\', '?', '#']) && !fn_entry.contains("..") {
                    if fn_entry.ends_with(".tif") {
                        tifs.push(fn_entry.to_owned());
                    } else if fn_entry.ends_with(".png") {
                        pngs.push(fn_entry.to_owned());
                    }
                }
            }
        }
        let selected = select_pair_products(&tifs, product_kind);
        if selected.is_empty() {
            continue;
        }
        let frame = &accepted_frames[job.frame_idx];
        let sec_dt = format!(
            "{}-{}-{}T00:00:00Z",
            &job.pair[9..13],
            &job.pair[13..15],
            &job.pair[15..17]
        );
        for prod in selected {
            if scenes.len() >= max_scenes {
                break;
            }
            let item_id = format!("LiCSAR_{}_{}_{}", frame.frame_id, job.pair, prod.id_suffix);
            let browse_png_url = select_browse_png(&pngs, prod.png_prefs)
                .map(|f| format!("{winning_pair_dir}{f}"))
                .unwrap_or_else(|| frame.meta_mli_png.clone());
            scenes.push(VerifiedLicsarScene {
                item_id,
                track: frame.track,
                frame_id: frame.frame_id.clone(),
                base_url: frame.base_url,
                pair: Some(job.pair.clone()),
                datetime_iso: sec_dt.clone(),
                frame_bbox: frame.frame_bbox,
                polygon_ring: frame.polygon_ring.clone(),
                tif_url: format!("{winning_pair_dir}{}", prod.tif_fn),
                browse_png_url: Some(browse_png_url),
                preview_data_url: None,
                product_type: prod.product_type.to_owned(),
            });
        }
    }

    if product_kind == LicsarProductKind::All {
        for frame_idx in dem_fallback_frames {
            if scenes.len() >= max_scenes {
                break;
            }
            let frame = &accepted_frames[frame_idx];
            let hgt_url = format!(
                "{}/{}/{}/metadata/{}.geo.hgt.tif",
                frame.base_url, frame.track, frame.frame_id, frame.frame_id
            );
            scenes.push(VerifiedLicsarScene {
                item_id: format!("LiCSAR_{}", frame.frame_id),
                track: frame.track,
                frame_id: frame.frame_id.clone(),
                base_url: frame.base_url,
                pair: None,
                datetime_iso: format!("{end_dt}T00:00:00Z"),
                frame_bbox: frame.frame_bbox,
                polygon_ring: frame.polygon_ring.clone(),
                tif_url: hgt_url,
                browse_png_url: Some(frame.meta_mli_png.clone()),
                preview_data_url: None,
                product_type: "GEOCODED_HGT_GEOTIFF".to_owned(),
            });
        }
    }

    // Stage 5: Fetch browse quicklook previews concurrently (bounded) for search only.
    if !skip_previews {
        attach_previews_parallel(&mut scenes, fetch_preview_data_url);
    }
    if let Some(first_scene) = scenes.first() {
        primary_endpoint = format!("{}/{}/", first_scene.base_url, first_scene.track);
    } else if let Some((winning_base, winning_track)) = first_winning_track {
        primary_endpoint = format!("{winning_base}/{winning_track}/");
    }

    LicsarCollectOutput {
        scenes,
        primary_endpoint,
        failures,
    }
}

fn attach_previews_parallel(
    scenes: &mut [VerifiedLicsarScene],
    fetch_preview_data_url: &(dyn Fn(&str) -> Option<String> + Sync),
) {
    if scenes.is_empty() {
        return;
    }
    let preview_urls: Vec<(String, String)> = scenes
        .iter()
        .map(|s| {
            let fallback = format!(
                "{}/{}/{}/metadata/{}.geo.mli.png",
                s.base_url, s.track, s.frame_id, s.frame_id
            );
            let primary = s.browse_png_url.clone().unwrap_or_else(|| fallback.clone());
            (primary, fallback)
        })
        .collect();
    let previews = run_bounded(
        &preview_urls,
        MAX_FETCH_WORKERS,
        |_, (primary, fallback)| {
            fetch_preview_data_url(primary).or_else(|| {
                if primary != fallback {
                    fetch_preview_data_url(fallback)
                } else {
                    None
                }
            })
        },
    );
    for (scene, data_url) in scenes.iter_mut().zip(previews) {
        scene.preview_data_url = data_url;
    }
}

fn read_licsar_text_response_bounded(
    resp: reqwest::blocking::Response,
    max_bytes: u64,
    context_tag: &str,
) -> Result<String, String> {
    if let Some(ce_raw) = resp.headers().get(reqwest::header::CONTENT_ENCODING) {
        let ce_val = ce_raw
            .to_str()
            .map_err(|_| format!("{context_tag}: MALFORMED_CONTENT_ENCODING"))?;
        let ce = ce_val.trim().to_ascii_lowercase();
        if !ce.is_empty() && ce != "identity" {
            return Err(format!(
                "{context_tag}: UNSUPPORTED_CONTENT_ENCODING ({ce})"
            ));
        }
    }
    if let Some(ct_raw) = resp.headers().get(reqwest::header::CONTENT_TYPE) {
        let ct_val = ct_raw
            .to_str()
            .map_err(|_| format!("{context_tag}: MALFORMED_CONTENT_TYPE"))?;
        let media = ct_val
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !media.is_empty()
            && !matches!(
                media.as_str(),
                "text/html" | "application/xhtml+xml" | "text/plain" | "application/octet-stream"
            )
        {
            return Err(format!("{context_tag}: UNEXPECTED_CONTENT_TYPE ({media})"));
        }
    }
    // JASMIN Apache directory indexes return Content-Type: text/html;charset=UTF-8,
    // which the generic read_text_response_bounded header guard rejects.
    let buf = read_bytes_response_bounded(resp, max_bytes, context_tag, false, false)
        .map_err(|e| e.replacen(": PAYLOAD_TOO_LARGE", ": TEXT_PAYLOAD_TOO_LARGE", 1))?;
    String::from_utf8(buf).map_err(|e| format!("{context_tag}: TEXT_UTF8_FAILED ({e})"))
}

fn fetch_text_with_retry(
    app_data_dir: &Path,
    cancel_flag: Option<&AtomicBool>,
    url: &str,
) -> Result<String, String> {
    let mut last_e = String::new();
    for attempt in 0..LICSAR_MAX_ATTEMPTS {
        if is_geodata_cancelled(cancel_flag) {
            return Err("COMET_LICSAR_HTML: CANCELLED".to_owned());
        }
        match execute_ssrf_guarded_get_for_channel(
            app_data_dir,
            url,
            insar_core::NetworkSourceChannel::CometLicsar,
            Some(is_trusted_builtin_geodata_host),
            LICSAR_REQUEST_TIMEOUT_SECS,
            "COMET_LICSAR_HTML",
        ) {
            Ok(r) if r.status().is_success() => {
                match read_licsar_text_response_bounded(
                    r,
                    LICSAR_MAX_HTML_BYTES,
                    "COMET_LICSAR_HTML",
                ) {
                    Ok(t) => return Ok(t),
                    Err(e) => last_e = e,
                }
            }
            Ok(r) => last_e = format!("HTTP {}", r.status()),
            Err(e) => last_e = e,
        }
        if attempt + 1 >= LICSAR_MAX_ATTEMPTS || !is_retryable_fetch_error(&last_e) {
            break;
        }
    }
    Err(format!("{url} ({last_e})"))
}

fn scene_matches_requested_tag(vs: &VerifiedLicsarScene, tag: &str) -> bool {
    if vs.item_id == tag || vs.frame_id == tag || tag == format!("LiCSAR_{}", vs.frame_id) {
        return true;
    }
    if let Some(ref pair) = vs.pair {
        let base_pair_id = format!("LiCSAR_{}_{pair}", vs.frame_id);
        if tag == base_pair_id {
            return true;
        }
    }
    false
}

fn resolve_empty_tracks_result(
    cmr_error: Option<&str>,
    cmr_url: &str,
    product_kind: LicsarProductKind,
    should_download: bool,
) -> Result<Value, String> {
    if let Some(err) = cmr_error {
        if is_cancelled_error(err) {
            return Err(format!("COMET_LICSAR_CANCELLED: {err}"));
        }
        if is_timeout_error(err) {
            return Err(format!(
                "LICSAR_UPSTREAM_TIMEOUT: ASF CMR 轨道检索超时（{}）。请检查网络或代理设置后重试",
                concise_error_sample(err)
            ));
        }
        return Err(format!(
            "LICSAR_TRACK_DISCOVERY_FAILED: 无法从 ASF CMR 检索覆盖当前 AOI 的 Sentinel-1 真实相对轨道号 ({})",
            concise_error_sample(err)
        ));
    }
    if should_download {
        return Err(
            "LICSAR_NO_INTERSECTING_FRAMES: 当前 AOI 未检索到覆盖的 Sentinel-1 相对轨道与 LiCSAR Frame"
                .to_owned(),
        );
    }
    Ok(json!({
        "ok": true,
        "dataset": "comet_licsar",
        "product_kind": product_kind.canonical_key(),
        "candidate_tracks": [],
        "live_query_endpoint": cmr_url,
        "count": 0,
        "already_exists": false,
        "target_item_id": Value::Null,
        "downloaded_file": Value::Null,
        "downloaded_path": Value::Null,
        "downloaded_bytes": 0,
        "items": []
    }))
}

pub(crate) fn execute_comet_licsar_query(
    app_data_dir: &Path,
    req: &OpenGeodataQueryRequest,
    params: LicsarQueryParams<'_>,
) -> Result<Value, String> {
    let bbox = params.bbox;
    let min_lon = bbox[0].min(bbox[2]);
    let min_lat = bbox[1].min(bbox[3]);
    let max_lon = bbox[0].max(bbox[2]);
    let max_lat = bbox[1].max(bbox[3]);
    let cy = (min_lat + max_lat) * 0.5;
    let start_ymd = params.start_date.map(|s| s.replace('-', ""));
    let end_ymd = params.end_date.replace('-', "");
    let requested_item_tag = req
        .osm_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let product_kind = parse_licsar_product_kind(
        params
            .explicit_product_type
            .filter(|s| !s.trim().is_empty())
            .or(params.kw_sub_product),
    );
    let cancel_flag = current_geodata_cancel_flag();

    // 1. Discover real Sentinel-1 relative orbit tracks intersecting the AOI via NASA ASF CMR.
    let mut candidate_tracks: Vec<i32> = Vec::new();
    let mut cmr_error: Option<String> = None;
    let cmr_url = format!(
        "https://cmr.earthdata.nasa.gov/search/granules.umm_json?short_name=SENTINEL-1A_SLC&bounding_box={min_lon},{min_lat},{max_lon},{max_lat}&page_size=40"
    );
    if let Some(explicit_t) = params.req_track {
        candidate_tracks.push(explicit_t as i32);
    } else {
        if let Some(code_track) = req
            .code
            .as_deref()
            .and_then(|c| c.trim().parse::<i32>().ok())
            .filter(|t| (1..=175).contains(t))
        {
            candidate_tracks.push(code_track);
        }
        if let Some(tag) = requested_item_tag {
            let stripped = tag.strip_prefix("LiCSAR_").unwrap_or(tag);
            if stripped.len() >= 3 {
                if let Ok(tag_track) = stripped[..3].parse::<i32>() {
                    if (1..=175).contains(&tag_track) && !candidate_tracks.contains(&tag_track) {
                        candidate_tracks.push(tag_track);
                    }
                }
            }
        }
        match execute_ssrf_guarded_get_for_channel(
            app_data_dir,
            &cmr_url,
            insar_core::NetworkSourceChannel::CometLicsar,
            Some(is_trusted_stac_host),
            LICSAR_REQUEST_TIMEOUT_SECS,
            "COMET_CMR",
        ) {
            Ok(cmr_resp) if cmr_resp.status().is_success() => {
                match read_json_response_bounded(cmr_resp, MAX_JSON_METADATA_BYTES, "COMET_CMR") {
                    Ok(cmr_json) => {
                        if let Some(arr) = cmr_json["items"].as_array() {
                            for it in arr {
                                if let Some(attrs) = it["umm"]["AdditionalAttributes"].as_array() {
                                    for attr in attrs {
                                        if attr["Name"].as_str() == Some("PATH_NUMBER") {
                                            if let Some(v_str) = attr["Values"]
                                                .as_array()
                                                .and_then(|vs| vs.first())
                                                .and_then(|v| v.as_str())
                                            {
                                                if let Ok(t) = v_str.trim().parse::<i32>() {
                                                    if (1..=175).contains(&t)
                                                        && !candidate_tracks.contains(&t)
                                                    {
                                                        candidate_tracks.push(t);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => cmr_error = Some(e),
                }
            }
            Ok(cmr_resp) => cmr_error = Some(format!("HTTP {}", cmr_resp.status())),
            Err(e) => cmr_error = Some(e),
        }
    }
    if candidate_tracks.is_empty() {
        return resolve_empty_tracks_result(
            cmr_error.as_deref(),
            &cmr_url,
            product_kind,
            params.should_download,
        );
    }

    // 2. Query JASMIN LiCSAR track directories & verify real frame footprints + browse quicklooks.
    let exact_aoi = req
        .aoi_geojson
        .as_ref()
        .and_then(Value::as_object)
        .and_then(insar_provider::catalog::PreparedCatalogueAoi::from_geojson);
    let max_scenes = if params.should_download && requested_item_tag.is_some() {
        3
    } else if params.should_download {
        4
    } else {
        MAX_SEARCH_SCENES
    };
    let max_pairs_per_frame = if params.should_download {
        MAX_DOWNLOAD_PAIRS_PER_FRAME
    } else {
        MAX_SEARCH_PAIRS_PER_FRAME
    };

    let fetch_text = |url: &str| -> Result<String, String> {
        with_geodata_cancel_scope(cancel_flag.clone(), || {
            fetch_text_with_retry(app_data_dir, cancel_flag.as_deref(), url)
        })
    };
    let fetch_preview = |url: &str| -> Option<String> {
        with_geodata_cancel_scope(cancel_flag.clone(), || {
            fetch_allowlisted_preview_data_url(app_data_dir, url).ok()
        })
    };

    let effective_req_frame = if params.should_download {
        requested_item_tag
            .and_then(extract_requested_frame_id)
            .or(params.req_frame)
    } else {
        params.req_frame
    };

    let collect_out = collect_licsar_verified_scenes(
        &candidate_tracks,
        bbox,
        cy,
        effective_req_frame,
        params.req_orbit,
        requested_item_tag,
        product_kind,
        start_ymd.as_deref(),
        &end_ymd,
        params.end_date,
        params.has_date_filter,
        exact_aoi.as_ref(),
        max_scenes,
        max_pairs_per_frame,
        params.should_download,
        &fetch_text,
        &fetch_preview,
    );

    if is_geodata_cancelled(cancel_flag.as_deref()) {
        return Err("COMET_LICSAR_CANCELLED: CANCELLED".to_owned());
    }

    let mut verified_scenes = collect_out.scenes;
    let primary_endpoint = collect_out.primary_endpoint;
    let failures = collect_out.failures;

    // Never silently swallow JASMIN fetch failures into an empty 0-scene success!
    if verified_scenes.is_empty() && failures.total_failures > 0 {
        return Err(classify_licsar_fetch_error(&failures));
    }

    let licsar_bbox_tag = bbox_cache_tag(bbox);
    let mut items = Vec::new();
    for vs in &verified_scenes {
        let tif_filename = vs
            .tif_url
            .rsplit('/')
            .next()
            .filter(|s| s.ends_with(".tif"))
            .unwrap_or("licsar_product.tif");
        let safe_frame = safe_canonical_asset_stem(&vs.frame_id, "frame");
        let safe_tif_fn = safe_canonical_asset_stem(tif_filename, "licsar_product.tif");
        let expected_out_name = format!("LiCSAR_{safe_frame}_{licsar_bbox_tag}_{safe_tif_fn}");
        let existing_local = params
            .has_explicit_out_dir
            .then(|| params.out_dir.join(&expected_out_name))
            .and_then(|p| existing_valid_science_file_bytes(&p).map(|sz| (p, sz)));
        let licsar_orbit_dir = if vs.frame_id.contains('A') {
            Some("ASCENDING")
        } else if vs.frame_id.contains('D') {
            Some("DESCENDING")
        } else {
            None
        };
        items.push(json!({
            "id": vs.item_id,
            "title": expected_out_name,
            "datetime": vs.datetime_iso,
            "frame_id": vs.frame_id,
            "pair": vs.pair,
            "track": vs.track,
            "flight_direction": licsar_orbit_dir,
            "product_type": vs.product_type,
            "href": vs.tif_url,
            "browse_url": vs.browse_png_url,
            "thumbnail_url": vs.preview_data_url,
            "preview_url": vs.preview_data_url,
            "already_downloaded": existing_local.is_some(),
            "local_file_path": existing_local.as_ref().map(|(p, _)| p.to_string_lossy().to_string()),
            "size_bytes": existing_local.as_ref().map(|(_, sz)| *sz),
            "bbox": vs.frame_bbox,
            "geometry": {
                "type": "Polygon",
                "coordinates": [vs.polygon_ring]
            }
        }));
    }
    filter_open_geodata_items_by_aoi(&mut items, req.aoi_geojson.as_ref());
    verified_scenes.retain(|vs| {
        items
            .iter()
            .any(|it| it["id"].as_str() == Some(vs.item_id.as_str()))
    });

    let mut downloaded_file: Option<String> = None;
    let mut downloaded_bytes: u64 = 0;
    let mut already_exists = false;
    let mut target_item_id_out: Option<String> = None;
    if params.should_download {
        let chosen_vs = if let Some(tag) = requested_item_tag {
            verified_scenes
                .iter()
                .find(|vs| scene_matches_requested_tag(vs, tag))
                .ok_or_else(|| {
                    format!(
                        "LICSAR_TARGET_NOT_FOUND: 未在当前检索结果中找到目标 LiCSAR Frame ({tag})"
                    )
                })?
        } else {
            verified_scenes.first().ok_or_else(|| {
                "LICSAR_NO_INTERSECTING_FRAMES: JASMIN 公共归档中未找到真实边界覆盖当前 AOI 的 LiCSAR Frame"
                    .to_owned()
            })?
        };
        target_item_id_out = Some(chosen_vs.item_id.clone());
        let tif_filename = chosen_vs
            .tif_url
            .rsplit('/')
            .next()
            .filter(|s| s.ends_with(".tif"))
            .unwrap_or("licsar_product.tif");
        let safe_frame = safe_canonical_asset_stem(&chosen_vs.frame_id, "frame");
        let safe_tif_fn = safe_canonical_asset_stem(tif_filename, "licsar_product.tif");
        let out_file = params.out_dir.join(format!(
            "LiCSAR_{safe_frame}_{licsar_bbox_tag}_{safe_tif_fn}"
        ));

        if let Some(existing_len) = existing_valid_science_file_bytes(&out_file) {
            already_exists = true;
            downloaded_bytes = existing_len;
            downloaded_file = Some(out_file.to_string_lossy().to_string());
        } else {
            // Use a deterministic per-item raw path (no pid/nanos/seq) so Pause/Resume
            // and Retry reuse the exact same `.eostage-stage.part` instead of restarting
            // from byte 0 and orphaning partial files.
            let raw_dl_file = deterministic_licsar_raw_download_path(
                params.out_dir,
                &safe_frame,
                &licsar_bbox_tag,
                &safe_tif_fn,
            );
            let done = crate::direct_download_bridge::download_direct_validated(
                crate::direct_download_bridge::DirectBridgeParams {
                    app_data_dir,
                    url: &chosen_vs.tif_url,
                    dest: &raw_dl_file,
                    domain_profile: insar_download::DomainProfile::CometLicsar,
                    max_bytes: MAX_SCIENCE_DOWNLOAD_BYTES,
                    expected_size: None,
                    checksum: None,
                    strict_part_context: false,
                    allow_loopback: false,
                    timeout_secs: 300,
                    context_tag: "LICSAR_GEOTIFF_DOWNLOAD",
                    host_allowlist_fn: Some(is_trusted_builtin_geodata_host),
                    cancel_flag: cancel_flag.as_deref(),
                },
                &insar_download::TransferAuth::None,
                |f, _| {
                    validate_tiff_ifd_structure_from_file(f).map(|_| ()).map_err(|err| {
                        format!(
                            "LICSAR_INVALID_TIFF_STRUCTURE: 下载的 LiCSAR 文件未通过 GeoTIFF IFD 结构校验 ({err})"
                        )
                    })
                },
            )
            .map_err(|err| {
                if err.cancelled || err.paused {
                    if err.cancelled {
                        let _ = fs::remove_file(&raw_dl_file);
                    }
                    return crate::direct_download_bridge::format_direct_error(
                        "LICSAR_GEOTIFF_DOWNLOAD",
                        err,
                    );
                }
                let _ = fs::remove_file(&raw_dl_file);
                if err.code == "VALIDATION_FAILED" {
                    err.reason_zh
                } else {
                    format!(
                        "LICSAR_GEOTIFF_DOWNLOAD_FAILED: 无法从 JASMIN 下载真实 GeoTIFF ({}): {}",
                        chosen_vs.tif_url, err.reason_zh
                    )
                }
            })?;
            downloaded_bytes = done.bytes_written;
            let raw_file = open_file_readonly_nofollow(&raw_dl_file, "LICSAR_DOWNLOAD")?;
            let raw_dev_ino = file_dev_ino(&raw_file);
            #[cfg(not(unix))]
            drop(raw_file);

            let engine = discover_native_gis_engine();
            let mut clipped_local = false;
            if engine.is_discovered() {
                let clip_tmp =
                    make_unique_tmp_path(params.out_dir, &chosen_vs.frame_id, "clip.tif");
                let proc_req = RasterProcessRequest {
                    sources: vec![raw_dl_file.to_string_lossy().to_string()],
                    output_path: clip_tmp.clone(),
                    operation: "clip".to_owned(),
                    crop_bbox: Some(bbox),
                    band_a: Some(1),
                    ..Default::default()
                };
                if let Ok(proc_res) = engine.process_raster_window(&proc_req) {
                    if proc_res["ok"] == true && clip_tmp.is_file() {
                        if let Ok(written) = validate_and_promote_temp_file(
                            &clip_tmp,
                            &out_file,
                            "LICSAR_CLIP",
                            |f| validate_tiff_ifd_structure_from_file(f).map(|_| ()),
                        ) {
                            downloaded_bytes = written;
                            clipped_local = true;
                        }
                    }
                }
                if !clipped_local {
                    let _ = fs::remove_file(&clip_tmp);
                }
            }
            if clipped_local {
                #[cfg(unix)]
                drop(raw_file);
                let _ = fs::remove_file(&raw_dl_file);
            } else {
                atomic_replace_verified_file(
                    &raw_dl_file,
                    &out_file,
                    raw_dev_ino,
                    "LICSAR_DOWNLOAD",
                )?;
                #[cfg(unix)]
                drop(raw_file);
            }
            downloaded_file = Some(out_file.to_string_lossy().to_string());
        }
    }

    let primary_track = verified_scenes
        .first()
        .map(|f| f.track)
        .unwrap_or_else(|| candidate_tracks[0]);
    let mut out_json = json!({
        "ok": true,
        "dataset": "comet_licsar",
        "track": primary_track,
        "product_kind": product_kind.canonical_key(),
        "candidate_tracks": candidate_tracks,
        "live_query_endpoint": primary_endpoint,
        "count": items.len(),
        "already_exists": already_exists,
        "target_item_id": target_item_id_out,
        "downloaded_file": downloaded_file,
        "downloaded_path": downloaded_file,
        "downloaded_bytes": downloaded_bytes,
        "items": items,
    });
    if failures.total_failures > 0 {
        out_json["partial_fetch_failures"] = json!(failures.total_failures);
        out_json["warning"] = json!(format!(
            "部分 JASMIN 请求失败（{} 次），已返回其余 {} 条已验证结果",
            failures.total_failures,
            out_json["count"].as_u64().unwrap_or(0)
        ));
    }
    if let Some(ref dl_s) = downloaded_file {
        attach_raster_preview_fields(&mut out_json, Path::new(dl_s));
    } else if let Some(first_vs) = verified_scenes.first() {
        if let Some(ref pdata) = first_vs.preview_data_url {
            out_json["preview_data_url"] = json!(pdata);
            out_json["mosaic_bbox"] = json!(first_vs.frame_bbox);
        }
    }
    Ok(out_json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    const SAMPLE_PAIR_HTML: &str = r#"
        <a href="20240507_20240519.geo.cc.tif">cc</a>
        <a href="20240507_20240519.geo.unw.tif">unw</a>
        <a href="20240507_20240519.geo.diff_pha.tif">pha</a>
        <a href="20240507_20240519.geo.cc.png">cc.png</a>
        <a href="20240507_20240519.geo.unw.png">unw.png</a>
        <a href="20240507_20240519.geo.diff_pha.png">pha.png</a>
    "#;

    #[test]
    fn parse_licsar_product_kind_supports_canonical_and_legacy_tokens() {
        assert_eq!(
            parse_licsar_product_kind(None),
            LicsarProductKind::Coherence
        );
        assert_eq!(
            parse_licsar_product_kind(Some("coherence")),
            LicsarProductKind::Coherence
        );
        assert_eq!(
            parse_licsar_product_kind(Some("GEOCODED_UNW_COH")),
            LicsarProductKind::Coherence
        );
        assert_eq!(
            parse_licsar_product_kind(Some("COH_GEOTIFF")),
            LicsarProductKind::Coherence
        );
        assert_eq!(
            parse_licsar_product_kind(Some("unwrapped")),
            LicsarProductKind::Unwrapped
        );
        assert_eq!(
            parse_licsar_product_kind(Some("UNW_GEOTIFF")),
            LicsarProductKind::Unwrapped
        );
        assert_eq!(
            parse_licsar_product_kind(Some("wrapped")),
            LicsarProductKind::Wrapped
        );
        assert_eq!(
            parse_licsar_product_kind(Some("DIFF_PHA")),
            LicsarProductKind::Wrapped
        );
        assert_eq!(
            parse_licsar_product_kind(Some("dem")),
            LicsarProductKind::Dem
        );
        assert_eq!(
            parse_licsar_product_kind(Some("GEOCODED_HGT_GEOTIFF")),
            LicsarProductKind::Dem
        );
        assert_eq!(
            parse_licsar_product_kind(Some("all")),
            LicsarProductKind::All
        );
    }

    #[test]
    fn licsar_filters_exact_aoi_before_frame_and_scene_caps() {
        let concave_aoi = json!({
            "type": "Polygon",
            "coordinates": [[
                [110.0, 18.0], [112.0, 18.0], [112.0, 19.0],
                [111.0, 19.0], [111.0, 20.0], [110.0, 20.0], [110.0, 18.0]
            ]]
        });
        let prepared = insar_provider::catalog::PreparedCatalogueAoi::from_geojson(
            concave_aoi.as_object().unwrap(),
        )
        .expect("prepared concave AOI");

        let mut frame_links = String::new();
        for idx in 0..7 {
            let fid = format!("042A_{:05}_131313", 7100 - idx);
            frame_links.push_str(&format!("<a href=\"{fid}/\">{fid}/</a>\n"));
        }
        let genuine_fid = "042A_07000_131313";
        frame_links.push_str(&format!("<a href=\"{genuine_fid}/\">{genuine_fid}/</a>\n"));

        let fetch_text = |url: &str| -> Result<String, String> {
            if url.ends_with("/LiCSAR_products.public/42/") {
                return Ok(frame_links.clone());
            }
            if url.contains(genuine_fid) && url.ends_with("-poly.txt") {
                return Ok(
                    "110.2 18.2\n110.8 18.2\n110.8 18.8\n110.2 18.8\n110.2 18.2\n".to_owned(),
                );
            }
            if url.ends_with("-poly.txt") {
                return Ok(
                    "111.2 19.2\n111.8 19.2\n111.8 19.8\n111.2 19.8\n111.2 19.2\n".to_owned(),
                );
            }
            if url.ends_with("/interferograms/") {
                return Ok("<a href=\"20240507_20240519/\">pair</a>".to_owned());
            }
            if url.ends_with("/20240507_20240519/") {
                return Ok(SAMPLE_PAIR_HTML.to_owned());
            }
            Err(format!("unexpected URL: {url}"))
        };

        let out = collect_licsar_verified_scenes(
            &[42],
            [110.0, 18.0, 112.0, 20.0],
            19.0,
            None,
            None,
            None,
            LicsarProductKind::Coherence,
            None,
            "20240630",
            "2024-06-30",
            false,
            Some(&prepared),
            6,
            4,
            false,
            &fetch_text,
            &|_| None,
        );
        assert_eq!(out.scenes.len(), 1);
        assert_eq!(out.scenes[0].frame_id, genuine_fid);
        assert_eq!(out.scenes[0].product_type, "GEOCODED_COHERENCE_GEOTIFF");
        assert!(out.scenes[0]
            .tif_url
            .contains("/LiCSAR_products.public/42/042A_07000_131313/interferograms/"));
        assert_eq!(out.failures.total_failures, 0);
    }

    #[test]
    fn subproduct_selection_maps_all_four_types_and_all_mode_accurately() {
        let fetch_text = |url: &str| -> Result<String, String> {
            if url.ends_with("/LiCSAR_products.public/142/") {
                return Ok("<a href=\"142A_05897_131313/\">f</a>".to_owned());
            }
            if url.ends_with("-poly.txt") {
                return Ok(
                    "116.5 31.2\n117.8 31.2\n117.8 32.5\n116.5 32.5\n116.5 31.2\n".to_owned(),
                );
            }
            if url.ends_with("/interferograms/") {
                return Ok("<a href=\"20240507_20240519/\">p</a>".to_owned());
            }
            if url.ends_with("/20240507_20240519/") {
                return Ok(SAMPLE_PAIR_HTML.to_owned());
            }
            Err(format!("unexpected URL: {url}"))
        };

        for (kind, expected_type, expected_suffix) in [
            (
                LicsarProductKind::Coherence,
                "GEOCODED_COHERENCE_GEOTIFF",
                ".geo.cc.tif",
            ),
            (
                LicsarProductKind::Unwrapped,
                "GEOCODED_UNW_GEOTIFF",
                ".geo.unw.tif",
            ),
            (
                LicsarProductKind::Wrapped,
                "GEOCODED_WRAPPED_PHA_GEOTIFF",
                ".geo.diff_pha.tif",
            ),
            (
                LicsarProductKind::Dem,
                "GEOCODED_HGT_GEOTIFF",
                ".geo.hgt.tif",
            ),
        ] {
            let out = collect_licsar_verified_scenes(
                &[142],
                [116.8, 31.4, 117.7, 32.2],
                31.8,
                None,
                None,
                None,
                kind,
                Some("20240101"),
                "20241231",
                "2024-12-31",
                true,
                None,
                12,
                4,
                false,
                &fetch_text,
                &|_| None,
            );
            assert_eq!(out.scenes.len(), 1, "kind={kind:?}");
            assert_eq!(out.scenes[0].product_type, expected_type, "kind={kind:?}");
            assert!(
                out.scenes[0].tif_url.ends_with(expected_suffix),
                "expected suffix {expected_suffix}, got {}",
                out.scenes[0].tif_url
            );
            match kind {
                LicsarProductKind::Coherence => {
                    assert!(out.scenes[0].item_id.ends_with("_cc"));
                }
                LicsarProductKind::Unwrapped => {
                    assert!(out.scenes[0].item_id.ends_with("_unw"));
                }
                LicsarProductKind::Wrapped => {
                    assert!(out.scenes[0].item_id.ends_with("_pha"));
                }
                LicsarProductKind::Dem => {
                    assert_eq!(out.scenes[0].item_id, "LiCSAR_142A_05897_131313");
                }
                LicsarProductKind::All => {}
            }
        }

        let all_out = collect_licsar_verified_scenes(
            &[142],
            [116.8, 31.4, 117.7, 32.2],
            31.8,
            None,
            None,
            None,
            LicsarProductKind::All,
            Some("20240101"),
            "20241231",
            "2024-12-31",
            true,
            None,
            12,
            4,
            false,
            &fetch_text,
            &|_| None,
        );
        assert_eq!(all_out.scenes.len(), 3);
        let types: Vec<&str> = all_out
            .scenes
            .iter()
            .map(|s| s.product_type.as_str())
            .collect();
        assert_eq!(
            types,
            vec![
                "GEOCODED_COHERENCE_GEOTIFF",
                "GEOCODED_UNW_GEOTIFF",
                "GEOCODED_WRAPPED_PHA_GEOTIFF"
            ]
        );
        assert_eq!(
            all_out.scenes[0].item_id,
            "LiCSAR_142A_05897_131313_20240507_20240519_cc"
        );
        assert!(scene_matches_requested_tag(
            &all_out.scenes[1],
            "LiCSAR_142A_05897_131313_20240507_20240519"
        ));
    }

    #[test]
    fn prefers_public_products_path_and_falls_back_to_legacy_products_on_http_404_or_403() {
        let legacy_calls = AtomicUsize::new(0);
        let fetch_public_ok = |url: &str| -> Result<String, String> {
            if url.contains("/LiCSAR_products/") {
                legacy_calls.fetch_add(1, Ordering::Relaxed);
            }
            if url.ends_with("/LiCSAR_products.public/142/") {
                return Ok("<a href=\"142A_05897_131313/\">f</a>".to_owned());
            }
            if url.contains("/LiCSAR_products.public/") && url.ends_with("-poly.txt") {
                return Ok(
                    "116.5 31.2\n117.8 31.2\n117.8 32.5\n116.5 32.5\n116.5 31.2\n".to_owned(),
                );
            }
            if url.contains("/LiCSAR_products.public/") && url.ends_with("/interferograms/") {
                return Ok("<a href=\"20240507_20240519/\">p</a>".to_owned());
            }
            if url.contains("/LiCSAR_products.public/") && url.ends_with("/20240507_20240519/") {
                return Ok(SAMPLE_PAIR_HTML.to_owned());
            }
            Err(format!("unexpected URL: {url}"))
        };
        let public_out = collect_licsar_verified_scenes(
            &[142],
            [116.8, 31.4, 117.7, 32.2],
            31.8,
            None,
            None,
            None,
            LicsarProductKind::Unwrapped,
            None,
            "20241231",
            "2024-12-31",
            false,
            None,
            12,
            4,
            false,
            &fetch_public_ok,
            &|_| None,
        );
        assert_eq!(legacy_calls.load(Ordering::Relaxed), 0);
        assert!(public_out
            .primary_endpoint
            .contains("/LiCSAR_products.public/142/"));
        assert_eq!(public_out.scenes.len(), 1);
        assert!(public_out.scenes[0]
            .tif_url
            .contains("/LiCSAR_products.public/142/"));

        // Fallback at interferograms/ index level on HTTP 404 from LiCSAR_products.public -> LiCSAR_products
        let fetch_ifg_fallback = |url: &str| -> Result<String, String> {
            if url.ends_with("/LiCSAR_products.public/142/") {
                return Ok("<a href=\"142A_05897_131313/\">f</a>".to_owned());
            }
            if url.ends_with("-poly.txt") {
                return Ok(
                    "116.5 31.2\n117.8 31.2\n117.8 32.5\n116.5 32.5\n116.5 31.2\n".to_owned(),
                );
            }
            if url.contains("/LiCSAR_products.public/") && url.ends_with("/interferograms/") {
                return Err(format!("{url} (HTTP 404 Not Found)"));
            }
            if url.contains("/LiCSAR_products/") && url.ends_with("/interferograms/") {
                return Ok("<a href=\"20240507_20240519/\">p</a>".to_owned());
            }
            if url.contains("/LiCSAR_products/") && url.ends_with("/20240507_20240519/") {
                return Ok(SAMPLE_PAIR_HTML.to_owned());
            }
            Err(format!("unexpected URL: {url}"))
        };
        let fallback_out = collect_licsar_verified_scenes(
            &[142],
            [116.8, 31.4, 117.7, 32.2],
            31.8,
            None,
            None,
            None,
            LicsarProductKind::Unwrapped,
            None,
            "20241231",
            "2024-12-31",
            false,
            None,
            12,
            4,
            false,
            &fetch_ifg_fallback,
            &|_| None,
        );
        assert_eq!(fallback_out.scenes.len(), 1);
        assert!(fallback_out.scenes[0]
            .tif_url
            .contains("/LiCSAR_products/142/"));

        // Fallback at per-pair directory level on HTTP 403 from LiCSAR_products.public -> LiCSAR_products
        let fetch_pair_fallback = |url: &str| -> Result<String, String> {
            if url.ends_with("/LiCSAR_products.public/142/") {
                return Ok("<a href=\"142A_05897_131313/\">f</a>".to_owned());
            }
            if url.ends_with("-poly.txt") {
                return Ok(
                    "116.5 31.2\n117.8 31.2\n117.8 32.5\n116.5 32.5\n116.5 31.2\n".to_owned(),
                );
            }
            if url.contains("/LiCSAR_products.public/") && url.ends_with("/interferograms/") {
                return Ok("<a href=\"20240507_20240519/\">p</a>".to_owned());
            }
            if url.contains("/LiCSAR_products.public/") && url.ends_with("/20240507_20240519/") {
                return Err(format!("{url} (HTTP 403 Forbidden)"));
            }
            if url.contains("/LiCSAR_products/") && url.ends_with("/20240507_20240519/") {
                return Ok(SAMPLE_PAIR_HTML.to_owned());
            }
            Err(format!("unexpected URL: {url}"))
        };
        let pair_fallback_out = collect_licsar_verified_scenes(
            &[142],
            [116.8, 31.4, 117.7, 32.2],
            31.8,
            None,
            None,
            None,
            LicsarProductKind::Coherence,
            None,
            "20241231",
            "2024-12-31",
            false,
            None,
            12,
            4,
            false,
            &fetch_pair_fallback,
            &|_| None,
        );
        assert_eq!(pair_fallback_out.scenes.len(), 1);
        assert!(pair_fallback_out.scenes[0]
            .tif_url
            .contains("/LiCSAR_products/142/"));

        // All-HTTP-404 failures must NOT misleadingly blame proxy configuration
        let fetch_all_404 =
            |url: &str| -> Result<String, String> { Err(format!("{url} (HTTP 404 Not Found)")) };
        let out_404 = collect_licsar_verified_scenes(
            &[128],
            [103.5, 30.2, 104.5, 31.1],
            30.65,
            None,
            None,
            None,
            LicsarProductKind::Coherence,
            None,
            "20261231",
            "2026-12-31",
            false,
            None,
            12,
            4,
            false,
            &fetch_all_404,
            &|_| None,
        );
        assert!(out_404.scenes.is_empty());
        assert_eq!(out_404.failures.total_failures, 1);
        assert_eq!(out_404.failures.not_found_count, 1);
        let msg_404 = classify_licsar_fetch_error(&out_404.failures);
        assert!(
            msg_404.starts_with("LICSAR_UPSTREAM_NOT_FOUND:"),
            "{msg_404}"
        );
        assert!(msg_404.contains("HTTP 404"), "{msg_404}");
        assert!(!msg_404.contains("代理"), "{msg_404}");
    }

    #[test]
    fn is_not_found_error_parses_terminal_fallback_error_accurately() {
        // primary = HTTP 404 + fallback = transport / 429 / 407 -> NOT a 404 (must classify as LICSAR_JASMIN_UNAVAILABLE)
        for fb_suffix in [
            "(COMET_LICSAR_HTML_REQUEST_FAILED: Connection reset by peer)",
            "(HTTP 429 Too Many Requests)",
            "(HTTP 407 Proxy Authentication Required)",
        ] {
            let mut summary = FetchFailureSummary::default();
            let combined = format!(
                "primary failed: {JASMIN_PRODUCTS_PUBLIC_BASE}/128/ (HTTP 404 Not Found); fallback failed: {JASMIN_PRODUCTS_BASE}/128/ {fb_suffix}"
            );
            summary.record(&combined);
            assert_eq!(summary.total_failures, 1, "fb={fb_suffix}");
            assert_eq!(summary.not_found_count, 0, "fb={fb_suffix}");
            let msg = classify_licsar_fetch_error(&summary);
            assert!(msg.starts_with("LICSAR_JASMIN_UNAVAILABLE:"), "{msg}");
        }

        // primary = HTTP 403 + fallback = HTTP 404 -> terminal error is pure 404 (LICSAR_UPSTREAM_NOT_FOUND)
        let mut summary_403_404 = FetchFailureSummary::default();
        let combined_403_404 = format!(
            "primary failed: {JASMIN_PRODUCTS_PUBLIC_BASE}/128/ (HTTP 403 Forbidden); fallback failed: {JASMIN_PRODUCTS_BASE}/128/ (HTTP 404 Not Found)"
        );
        summary_403_404.record(&combined_403_404);
        assert_eq!(summary_403_404.total_failures, 1);
        assert_eq!(summary_403_404.not_found_count, 1);
        let msg_403_404 = classify_licsar_fetch_error(&summary_403_404);
        assert!(
            msg_403_404.starts_with("LICSAR_UPSTREAM_NOT_FOUND:"),
            "{msg_403_404}"
        );
    }

    #[test]
    fn legacy_only_frame_propagates_winning_base_to_stage5_fallback_and_primary_endpoint() {
        let fetch_legacy_only = |url: &str| -> Result<String, String> {
            if url.contains("/LiCSAR_products.public/") {
                return Err(format!("{url} (HTTP 404 Not Found)"));
            }
            if url.ends_with("/LiCSAR_products/142/") {
                return Ok("<a href=\"142A_05897_131313/\">f</a>".to_owned());
            }
            if url.contains("/LiCSAR_products/") && url.ends_with("-poly.txt") {
                return Ok(
                    "116.5 31.2\n117.8 31.2\n117.8 32.5\n116.5 32.5\n116.5 31.2\n".to_owned(),
                );
            }
            if url.contains("/LiCSAR_products/") && url.ends_with("/interferograms/") {
                return Ok("<a href=\"20240507_20240519/\">p</a>".to_owned());
            }
            if url.contains("/LiCSAR_products/") && url.ends_with("/20240507_20240519/") {
                return Ok(SAMPLE_PAIR_HTML.to_owned());
            }
            Err(format!("unexpected URL: {url}"))
        };
        let preview_requests = Mutex::new(Vec::<String>::new());
        let fetch_preview = |url: &str| -> Option<String> {
            if let Ok(mut guard) = preview_requests.lock() {
                guard.push(url.to_owned());
            }
            if url
                == format!(
                    "{JASMIN_PRODUCTS_BASE}/142/142A_05897_131313/metadata/142A_05897_131313.geo.mli.png"
                )
            {
                Some("data:image/png;base64,LEGACY_MLI".to_owned())
            } else {
                None
            }
        };

        let out = collect_licsar_verified_scenes(
            &[142],
            [116.8, 31.4, 117.7, 32.2],
            31.8,
            None,
            None,
            None,
            LicsarProductKind::Unwrapped,
            None,
            "20241231",
            "2024-12-31",
            false,
            None,
            12,
            4,
            false,
            &fetch_legacy_only,
            &fetch_preview,
        );
        assert_eq!(out.scenes.len(), 1);
        assert_eq!(out.primary_endpoint, format!("{JASMIN_PRODUCTS_BASE}/142/"));
        assert_eq!(
            out.scenes[0].preview_data_url.as_deref(),
            Some("data:image/png;base64,LEGACY_MLI")
        );
        let reqs = preview_requests.into_inner().unwrap();
        assert!(
            reqs.iter().any(|u| u.ends_with(
                "/LiCSAR_products/142/142A_05897_131313/metadata/142A_05897_131313.geo.mli.png"
            )),
            "expected legacy metadata .geo.mli.png fallback in {reqs:?}"
        );
        assert!(
            reqs.iter().all(|u| !u.contains("/LiCSAR_products.public/")),
            "must not request LiCSAR_products.public for legacy-only frame: {reqs:?}"
        );
    }

    #[test]
    fn quicklook_selection_never_drapes_matplotlib_geo_unw_png() {
        let fetch_unw_pair = |url: &str| -> Result<String, String> {
            if url.ends_with("/LiCSAR_products.public/142/") {
                return Ok("<a href=\"142A_05897_131313/\">f</a>".to_owned());
            }
            if url.ends_with("-poly.txt") {
                return Ok(
                    "116.5 31.2\n117.8 31.2\n117.8 32.5\n116.5 32.5\n116.5 31.2\n".to_owned(),
                );
            }
            if url.ends_with("/interferograms/") {
                return Ok("<a href=\"20240507_20240519/\">p</a>".to_owned());
            }
            if url.ends_with("/20240507_20240519/") {
                return Ok(SAMPLE_PAIR_HTML.to_owned());
            }
            Err(format!("unexpected URL: {url}"))
        };
        let out = collect_licsar_verified_scenes(
            &[142],
            [116.8, 31.4, 117.7, 32.2],
            31.8,
            None,
            None,
            None,
            LicsarProductKind::Unwrapped,
            None,
            "20241231",
            "2024-12-31",
            false,
            None,
            12,
            4,
            true,
            &fetch_unw_pair,
            &|_| None,
        );
        assert_eq!(out.scenes.len(), 1);
        let browse = out.scenes[0].browse_png_url.as_deref().unwrap_or("");
        assert!(
            browse.ends_with(".geo.diff_pha.png"),
            "expected borderless .geo.diff_pha.png quicklook, got {browse}"
        );
        assert!(!browse.ends_with(".geo.unw.png"), "{browse}");

        // When only .geo.unw.png exists in the pair directory, fall back to borderless frame .geo.mli.png.
        let fetch_unw_only_png = |url: &str| -> Result<String, String> {
            if url.ends_with("/20240507_20240519/") {
                return Ok(concat!(
                    "<a href=\"20240507_20240519.geo.unw.tif\">unw</a>",
                    "<a href=\"20240507_20240519.geo.unw.png\">unw.png</a>"
                )
                .to_owned());
            }
            fetch_unw_pair(url)
        };
        let fallback_out = collect_licsar_verified_scenes(
            &[142],
            [116.8, 31.4, 117.7, 32.2],
            31.8,
            None,
            None,
            None,
            LicsarProductKind::Unwrapped,
            None,
            "20241231",
            "2024-12-31",
            false,
            None,
            12,
            4,
            true,
            &fetch_unw_only_png,
            &|_| None,
        );
        assert_eq!(fallback_out.scenes.len(), 1);
        let fallback_browse = fallback_out.scenes[0]
            .browse_png_url
            .as_deref()
            .unwrap_or("");
        assert!(
            fallback_browse.ends_with("/metadata/142A_05897_131313.geo.mli.png"),
            "expected borderless .geo.mli.png fallback, got {fallback_browse}"
        );
        assert!(
            !fallback_browse.ends_with(".geo.unw.png"),
            "{fallback_browse}"
        );
    }

    #[test]
    fn negative_jasmin_failures_classify_as_explicit_errors_not_silent_empty() {
        let fetch_http_503 = |url: &str| -> Result<String, String> {
            Err(format!("{url} (HTTP 503 Service Unavailable)"))
        };
        let out_503 = collect_licsar_verified_scenes(
            &[40, 142],
            [116.8, 31.4, 117.7, 32.2],
            31.8,
            None,
            None,
            None,
            LicsarProductKind::Coherence,
            None,
            "20241231",
            "2024-12-31",
            false,
            None,
            12,
            4,
            false,
            &fetch_http_503,
            &|_| None,
        );
        assert!(out_503.scenes.is_empty());
        assert_eq!(out_503.failures.total_failures, 2);
        let msg_503 = classify_licsar_fetch_error(&out_503.failures);
        assert!(
            msg_503.starts_with("LICSAR_JASMIN_UNAVAILABLE:"),
            "{msg_503}"
        );
        assert!(msg_503.contains("COMET-LiCSAR"));

        let fetch_timeout = |url: &str| -> Result<String, String> {
            Err(format!(
                "{url} (error sending request: operation timed out)"
            ))
        };
        let out_to = collect_licsar_verified_scenes(
            &[40, 142],
            [116.8, 31.4, 117.7, 32.2],
            31.8,
            None,
            None,
            None,
            LicsarProductKind::Unwrapped,
            None,
            "20241231",
            "2024-12-31",
            false,
            None,
            12,
            4,
            false,
            &fetch_timeout,
            &|_| None,
        );
        assert!(out_to.scenes.is_empty());
        assert_eq!(out_to.failures.timeout_count, 2);
        let msg_to = classify_licsar_fetch_error(&out_to.failures);
        assert!(msg_to.starts_with("LICSAR_UPSTREAM_TIMEOUT:"), "{msg_to}");
        assert!(msg_to.contains("COMET-LiCSAR"));

        // Partial failure: one track fails, another track succeeds -> keep valid scenes & failure count.
        let fetch_partial = |url: &str| -> Result<String, String> {
            if url.ends_with("/LiCSAR_products.public/40/") {
                return Err(format!("{url} (operation timed out)"));
            }
            if url.ends_with("/LiCSAR_products.public/142/") {
                return Ok("<a href=\"142A_05897_131313/\">f</a>".to_owned());
            }
            if url.ends_with("-poly.txt") {
                return Ok(
                    "116.5 31.2\n117.8 31.2\n117.8 32.5\n116.5 32.5\n116.5 31.2\n".to_owned(),
                );
            }
            if url.ends_with("/interferograms/") {
                return Ok("<a href=\"20240507_20240519/\">p</a>".to_owned());
            }
            if url.ends_with("/20240507_20240519/") {
                return Ok(SAMPLE_PAIR_HTML.to_owned());
            }
            Err(format!("unexpected URL: {url}"))
        };
        let partial_out = collect_licsar_verified_scenes(
            &[40, 142],
            [116.8, 31.4, 117.7, 32.2],
            31.8,
            None,
            None,
            None,
            LicsarProductKind::Coherence,
            None,
            "20241231",
            "2024-12-31",
            false,
            None,
            12,
            4,
            false,
            &fetch_partial,
            &|_| None,
        );
        assert_eq!(partial_out.scenes.len(), 1);
        assert_eq!(partial_out.failures.total_failures, 1);

        // Clean HTTP 200 with zero frames -> 0 scenes AND 0 failures (legitimate empty).
        let fetch_empty = |_url: &str| -> Result<String, String> { Ok("<html></html>".to_owned()) };
        let empty_out = collect_licsar_verified_scenes(
            &[40],
            [116.8, 31.4, 117.7, 32.2],
            31.8,
            None,
            None,
            None,
            LicsarProductKind::Coherence,
            None,
            "20241231",
            "2024-12-31",
            false,
            None,
            12,
            4,
            false,
            &fetch_empty,
            &|_| None,
        );
        assert!(empty_out.scenes.is_empty());
        assert_eq!(empty_out.failures.total_failures, 0);
    }

    #[test]
    fn bounded_parallel_runner_preserves_order_for_many_items() {
        let items: Vec<usize> = (0..18).collect();
        let out = run_bounded(&items, MAX_FETCH_WORKERS, |i, &v| (i, v * 2));
        assert_eq!(out.len(), 18);
        for (i, (ri, rv)) in out.into_iter().enumerate() {
            assert_eq!(ri, i);
            assert_eq!(rv, i * 2);
        }
    }

    #[test]
    fn empty_cmr_tracks_returns_zero_scene_success_on_search_and_error_on_download_or_cmr_failure()
    {
        let url = "https://cmr.earthdata.nasa.gov/search/granules.umm_json";
        let ok = resolve_empty_tracks_result(None, url, LicsarProductKind::Coherence, false)
            .expect("open ocean search must return 0-scene success");
        assert_eq!(ok["ok"], true);
        assert_eq!(ok["count"], 0);
        assert_eq!(ok["items"].as_array().map(Vec::len), Some(0));

        let dl_err = resolve_empty_tracks_result(None, url, LicsarProductKind::Coherence, true)
            .expect_err("download with zero tracks must fail explicitly");
        assert!(dl_err.starts_with("LICSAR_NO_INTERSECTING_FRAMES:"));

        let to_err = resolve_empty_tracks_result(
            Some("operation timed out"),
            url,
            LicsarProductKind::Unwrapped,
            false,
        )
        .expect_err("CMR timeout must surface LICSAR_UPSTREAM_TIMEOUT");
        assert!(to_err.starts_with("LICSAR_UPSTREAM_TIMEOUT:"));

        let fail_err = resolve_empty_tracks_result(
            Some("HTTP 503 Service Unavailable"),
            url,
            LicsarProductKind::Coherence,
            false,
        )
        .expect_err("CMR 503 must surface LICSAR_TRACK_DISCOVERY_FAILED");
        assert!(fail_err.starts_with("LICSAR_TRACK_DISCOVERY_FAILED:"));
    }

    #[test]
    fn explicit_comet_licsar_channel_routes_cmr_through_licsar_proxy_setting() {
        let dir = std::env::temp_dir().join(format!(
            "licsar_cmr_proxy_route_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("network-settings.json"),
            r#"{"global_mode":"direct","proxy_url":"http://127.0.0.1:7899","source_overrides":{"earthdata":"follow_global","comet_licsar":"manual"}}"#,
        )
        .unwrap();
        let cmr_url =
            reqwest::Url::parse("https://cmr.earthdata.nasa.gov/search/granules.umm_json").unwrap();
        let (_, _, default_proxy) =
            super::super::resolve_geodata_proxy_setting_for_url(&dir, &cmr_url, false).unwrap();
        assert_eq!(
            default_proxy, None,
            "default URL routing uses Earthdata=Direct"
        );
        let (_, _, explicit_proxy) =
            super::super::resolve_geodata_proxy_setting_for_url_and_channel(
                &dir,
                &cmr_url,
                Some(insar_core::NetworkSourceChannel::CometLicsar),
                false,
            )
            .unwrap();
        assert_eq!(
            explicit_proxy.as_deref(),
            Some("http://127.0.0.1:7899"),
            "CometLicsar channel override must govern Step-1 CMR discovery"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn honors_orbit_direction_and_never_falls_back_from_empty_date_window() {
        let html = concat!(
            "<a href=\"040A_05800_131313/\">a</a>",
            "<a href=\"040D_05800_131313/\">d</a>",
            "<a href=\"040A_01500_131313/\">arctic</a>",
            "<a href=\"040A_14500_131313/\">antarctic</a>",
            "<a href=\"040A_05800_../\">bad</a>",
            "<a href=\"040A_05800_131313?x=1/\">query</a>",
            "<a href=\"040A_05800_131313#frag/\">frag</a>"
        );
        let asc =
            parse_track_frame_candidates(40, html, 31.4, 32.2, 31.8, None, None, Some("ASCENDING"));
        assert_eq!(asc.len(), 1);
        assert_eq!(asc[0].1, "040A_05800_131313");

        let desc = parse_track_frame_candidates(
            40,
            html,
            31.4,
            32.2,
            31.8,
            None,
            None,
            Some("DESCENDING"),
        );
        assert_eq!(desc.len(), 1);
        assert_eq!(desc[0].1, "040D_05800_131313");

        let ifg_html = "<a href=\"20230501_20230513/\">old</a>";
        let empty_filtered =
            parse_interferogram_pairs(ifg_html, None, Some("20260101"), "20260301", true, 4);
        assert!(
            empty_filtered.is_empty(),
            "empty date-window match must never fall back to 2023 pair"
        );
        let unfiltered = parse_interferogram_pairs(ifg_html, None, None, "20261231", false, 4);
        assert_eq!(unfiltered, vec!["20230501_20230513"]);
    }

    #[test]
    fn timeout_does_not_cascade_to_legacy_fallback_and_dem_target_download_skips_previews() {
        let legacy_calls = AtomicUsize::new(0);
        let timeout_fetch = |url: &str| -> Result<String, String> {
            if url.contains("/LiCSAR_products/") {
                legacy_calls.fetch_add(1, Ordering::Relaxed);
            }
            Err(format!(
                "{url} (error sending request: operation timed out)"
            ))
        };
        let err = fetch_ifg_index_with_fallback(
            142,
            "142A_05897_131313",
            JASMIN_PRODUCTS_PUBLIC_BASE,
            &timeout_fetch,
        )
        .expect_err("timeout must propagate without cascading");
        assert_eq!(legacy_calls.load(Ordering::Relaxed), 0);
        assert!(is_timeout_error(&err));

        // Targeted DEM fallback download in `all` mode must succeed even when sibling frame has pairs,
        // and skip Stage-5 quicklook previews.
        let preview_calls = AtomicUsize::new(0);
        let fetch_mixed = |url: &str| -> Result<String, String> {
            if url.ends_with("/LiCSAR_products.public/142/") {
                return Ok(
                    "<a href=\"142A_05897_131313/\">a</a><a href=\"142A_05898_131313/\">b</a>"
                        .to_owned(),
                );
            }
            if url.ends_with("-poly.txt") {
                return Ok(
                    "116.5 31.2\n117.8 31.2\n117.8 32.5\n116.5 32.5\n116.5 31.2\n".to_owned(),
                );
            }
            if url.contains("142A_05897_131313") && url.ends_with("/interferograms/") {
                return Ok("<a href=\"20240507_20240519/\">p</a>".to_owned());
            }
            if url.contains("142A_05897_131313") && url.ends_with("/20240507_20240519/") {
                return Ok(SAMPLE_PAIR_HTML.to_owned());
            }
            if url.contains("142A_05898_131313") && url.ends_with("/interferograms/") {
                return Ok("<html></html>".to_owned());
            }
            Err(format!("unexpected URL: {url}"))
        };
        let target_tag = "LiCSAR_142A_05898_131313";
        let target_fid = extract_requested_frame_id(target_tag);
        assert_eq!(target_fid, Some("142A_05898_131313"));
        let out = collect_licsar_verified_scenes(
            &[142],
            [116.8, 31.4, 117.7, 32.2],
            31.8,
            target_fid,
            None,
            Some(target_tag),
            LicsarProductKind::All,
            None,
            "20241231",
            "2024-12-31",
            false,
            None,
            3,
            2,
            true,
            &fetch_mixed,
            &|_| {
                preview_calls.fetch_add(1, Ordering::Relaxed);
                None
            },
        );
        assert_eq!(preview_calls.load(Ordering::Relaxed), 0);
        assert_eq!(out.scenes.len(), 1);
        assert_eq!(out.scenes[0].item_id, "LiCSAR_142A_05898_131313");
        assert_eq!(out.scenes[0].product_type, "GEOCODED_HGT_GEOTIFF");

        // Stage 4 must ignore hrefs with query/fragment/backslash/parent-dir traversal.
        let evil_pair = concat!(
            "<a href=\"20240507_20240519.geo.cc.tif?evil=1\">q</a>",
            "<a href=\"20240507_20240519.geo.cc.tif#frag\">f</a>",
            "<a href=\"..\\20240507_20240519.geo.cc.tif\">bs</a>",
            "<a href=\"20240507_20240519.geo.unw.tif\">ok</a>"
        );
        let evil_fetch = |url: &str| -> Result<String, String> {
            if url.ends_with("/LiCSAR_products.public/142/") {
                return Ok("<a href=\"142A_05897_131313/\">a</a>".to_owned());
            }
            if url.ends_with("-poly.txt") {
                return Ok(
                    "116.5 31.2\n117.8 31.2\n117.8 32.5\n116.5 32.5\n116.5 31.2\n".to_owned(),
                );
            }
            if url.ends_with("/interferograms/") {
                return Ok("<a href=\"20240507_20240519/\">p</a>".to_owned());
            }
            if url.ends_with("/20240507_20240519/") {
                return Ok(evil_pair.to_owned());
            }
            Err(format!("unexpected URL: {url}"))
        };
        let sanitized = collect_licsar_verified_scenes(
            &[142],
            [116.8, 31.4, 117.7, 32.2],
            31.8,
            None,
            None,
            None,
            LicsarProductKind::All,
            None,
            "20241231",
            "2024-12-31",
            false,
            None,
            12,
            4,
            true,
            &evil_fetch,
            &|_| None,
        );
        assert_eq!(sanitized.scenes.len(), 1);
        assert!(sanitized.scenes[0].tif_url.ends_with(".geo.unw.tif"));

        // Unique raw intermediate paths prevent concurrent overwrites on same frame.
        let p1 = make_unique_tmp_path(
            Path::new("/tmp"),
            "142A_05897_131313_cc.tif",
            "licsar_raw.tif",
        );
        let p2 = make_unique_tmp_path(
            Path::new("/tmp"),
            "142A_05897_131313_unw.tif",
            "licsar_raw.tif",
        );
        assert_ne!(p1, p2);
    }

    #[test]
    fn licsar_text_reader_accepts_jasmin_html_and_rejects_unsafe_types() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let spawn_once = |headers: &'static str, body: &'static str| -> String {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
            let addr = listener.local_addr().expect("local addr");
            std::thread::spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 1024];
                    let _ = stream.read(&mut buf);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
            });
            format!("http://{addr}/public/nceo_geohazards/LiCSAR_products/62/")
        };

        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .expect("client");

        // Regression: JASMIN Apache directory index returns text/html;charset=UTF-8
        let html_url = spawn_once(
            "Content-Type: text/html;charset=UTF-8\r\n",
            "<html><body><a href=\"062D_05831_131313/\">062D_05831_131313/</a></body></html>",
        );
        let html_resp = client.get(&html_url).send().expect("html resp");
        let html = read_licsar_text_response_bounded(html_resp, 1024 * 1024, "COMET_LICSAR_HTML")
            .expect("JASMIN text/html directory listing must be accepted");
        assert!(html.contains("062D_05831_131313/"));

        // Metadata -poly.txt returns text/plain
        let txt_url = spawn_once("Content-Type: text/plain\r\n", "102.3 30.4\n105.4 32.9\n");
        let txt_resp = client.get(&txt_url).send().expect("txt resp");
        let txt = read_licsar_text_response_bounded(txt_resp, 1024 * 1024, "COMET_LICSAR_HTML")
            .expect("text/plain polygon metadata must be accepted");
        assert!(txt.contains("102.3 30.4"));

        // Unsafe/unexpected types must still be rejected
        let pdf_url = spawn_once("Content-Type: application/pdf\r\n", "%PDF-1.7");
        let pdf_resp = client.get(&pdf_url).send().expect("pdf resp");
        let pdf_err = read_licsar_text_response_bounded(pdf_resp, 1024 * 1024, "COMET_LICSAR_HTML")
            .expect_err("application/pdf must be rejected");
        assert!(pdf_err.contains("UNEXPECTED_CONTENT_TYPE"), "{pdf_err}");
        assert!(!is_retryable_fetch_error(&pdf_err));
    }

    #[test]
    fn deterministic_licsar_raw_download_path_is_stable_across_retries() {
        let dir = Path::new("/tmp/licsar_out");
        let p1 = deterministic_licsar_raw_download_path(
            dir,
            "062D_05831_131313",
            "102_30_105_32",
            "20240101_20240113.geo.cc.tif",
        );
        let p2 = deterministic_licsar_raw_download_path(
            dir,
            "062D_05831_131313",
            "102_30_105_32",
            "20240101_20240113.geo.cc.tif",
        );
        let p3 = deterministic_licsar_raw_download_path(
            dir,
            "062D_05831_131313",
            "102_30_105_32",
            "20240113_20240125.geo.cc.tif",
        );
        assert_eq!(p1, p2, "raw download path must be deterministic for resume");
        assert_ne!(p1, p3, "distinct products must map to distinct raw paths");
    }
}
