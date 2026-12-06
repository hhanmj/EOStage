use base64::Engine as _;
use insar_agent_model::CancellationToken;
use insar_gis::sar_distortion::{
    compute_sar_distortion, decode_terrarium_png, recommend_orbit, SarDistortionParams,
    SarDistortionStats, SarLookSide, SarOrbitDirection,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const SPATIAL_TILE_CACHE_TTL_SECS: u64 = 7 * 24 * 3600;
const SPATIAL_TILE_CACHE_CAP_BYTES: u64 = 128 * 1024 * 1024;
const SPATIAL_TILE_CACHE_TARGET_BYTES: u64 = 96 * 1024 * 1024;
const SPATIAL_TILE_MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_ORBIT_CATALOG_BYTES: usize = 16 * 1024 * 1024;
const ORBIT_CACHE_REFRESH_MIN_SECS: u64 = 2 * 3600; // CelesTrak asks >= 2h between identical catalog fetches
const MAX_OVERLAY_CACHE_ENTRIES: usize = 24;
const MAX_DEM_TILES_PER_RUN: usize = 16;
const MAX_ANALYSIS_GRID_SIDE: usize = 384;
const MIN_ANALYSIS_GRID_SIDE: usize = 64;

static MAP_PROVIDERS_CONTRACT_JSON: &str = include_str!("../../contracts/map-providers.v1.json");
static OVERLAY_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
struct OverlayStore {
    order: VecDeque<String>,
    items: HashMap<String, SarDistortionAnalysisResult>,
}

static OVERLAY_STORE: OnceLock<Mutex<OverlayStore>> = OnceLock::new();
static ALLOWED_BASEMAP_ORIGINS: OnceLock<HashSet<String>> = OnceLock::new();

fn allowed_basemap_origins() -> &'static HashSet<String> {
    ALLOWED_BASEMAP_ORIGINS.get_or_init(|| {
        let mut set = HashSet::new();
        let Ok(parsed) = serde_json::from_str::<Value>(MAP_PROVIDERS_CONTRACT_JSON) else {
            return set;
        };
        for field in ["providers", "annotation_overlays"] {
            if let Some(arr) = parsed.get(field).and_then(Value::as_array) {
                for entry in arr {
                    let enabled = entry
                        .get("enabled_in_preview")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let prod = entry
                        .get("production_available")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if !enabled || !prod {
                        continue;
                    }
                    if let Some(origins) =
                        entry.get("exact_image_origins").and_then(Value::as_array)
                    {
                        for origin in origins {
                            if let Some(s) = origin.as_str() {
                                if s.starts_with("https://") {
                                    set.insert(s.to_owned());
                                }
                            }
                        }
                    }
                }
            }
        }
        set
    })
}

fn is_allowed_spatial_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    if matches!(
        host.as_str(),
        "s3.amazonaws.com" | "planetarycomputer.microsoft.com" | "celestrak.org"
    ) {
        return true;
    }
    allowed_basemap_origins().iter().any(|origin| {
        reqwest::Url::parse(origin)
            .ok()
            .and_then(|url| {
                url.host_str()
                    .map(|value| value.eq_ignore_ascii_case(&host))
            })
            .unwrap_or(false)
    })
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "cache path has no parent")
    })?;
    fs::create_dir_all(parent)?;
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "cache path is not UTF-8")
        })?;
    let tmp = parent.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        OVERLAY_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        #[cfg(windows)]
        if path.exists() {
            fs::remove_file(path)?;
        }
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

pub fn validate_spatial_tile_url(raw_url: &str) -> Result<reqwest::Url, String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return Err("INVALID_TILE_URL: URL length out of range".to_owned());
    }
    let url = reqwest::Url::parse(trimmed).map_err(|e| format!("INVALID_TILE_URL: {e}"))?;
    if url.scheme() != "https" {
        return Err("DISALLOWED_TILE_SCHEME: only HTTPS tile URLs are permitted".to_owned());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("DISALLOWED_TILE_AUTH: credentials in tile URL are forbidden".to_owned());
    }
    if url.port().is_some() {
        return Err("DISALLOWED_TILE_PORT: custom ports are not allowed".to_owned());
    }
    let Some(host) = url.host_str() else {
        return Err("INVALID_TILE_HOST: missing host".to_owned());
    };
    let host_lower = host.to_ascii_lowercase();
    if host_lower == "localhost"
        || host_lower.ends_with(".local")
        || host_lower.ends_with(".internal")
        || host_lower.parse::<std::net::IpAddr>().is_ok()
    {
        return Err("DISALLOWED_TILE_HOST: private/local tile host rejected".to_owned());
    }

    let path = url.path();
    if path.contains("..") {
        return Err("DISALLOWED_TILE_PATH: relative traversal rejected".to_owned());
    }
    let origin = format!("https://{host_lower}");

    if allowed_basemap_origins().contains(&origin) {
        return Ok(url);
    }
    if host_lower == "s3.amazonaws.com"
        && path.starts_with("/elevation-tiles-prod/terrarium/")
        && path.ends_with(".png")
    {
        return Ok(url);
    }
    if host_lower == "planetarycomputer.microsoft.com" && path.starts_with("/api/data/v1/") {
        return Ok(url);
    }

    Err(format!(
        "DISALLOWED_TILE_ORIGIN: {origin} is not on the reviewed spatial allowlist"
    ))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SpatialTileFetchResult {
    pub content_type: String,
    pub data_base64: String,
    pub cache_hit: bool,
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn sha256_hex(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn spatial_tile_cache_dir(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("cache").join("spatial_tiles")
}

fn prune_spatial_tile_cache(cache_dir: &Path) {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total: u64 = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if !meta.file_type().is_file() {
                continue;
            }
            let size = meta.len();
            let modified = meta.modified().unwrap_or(UNIX_EPOCH);
            total = total.saturating_add(size);
            files.push((path, size, modified));
        }
    }
    if total <= SPATIAL_TILE_CACHE_CAP_BYTES {
        return;
    }
    files.sort_by_key(|(_, _, mtime)| *mtime);
    for (path, size, _) in files {
        if total <= SPATIAL_TILE_CACHE_TARGET_BYTES {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(size);
        }
    }
}

fn fetch_allowlisted_bytes(
    app_data_dir: &Path,
    raw_url: &str,
    use_disk_cache: bool,
    cancel: Option<&CancellationToken>,
) -> Result<(String, Vec<u8>, bool), String> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err("SPATIAL_CANCELLED".to_owned());
    }
    let url = validate_spatial_tile_url(raw_url)?;
    let cache_dir = spatial_tile_cache_dir(app_data_dir);
    let cache_key = sha256_hex(url.as_str());
    let cache_path = cache_dir.join(format!("{cache_key}.bin"));

    if use_disk_cache && cache_path.is_file() {
        if let Ok(meta) = fs::symlink_metadata(&cache_path) {
            if meta.file_type().is_file() && meta.len() <= (SPATIAL_TILE_MAX_BYTES + 1024) as u64 {
                let age_secs = meta
                    .modified()
                    .ok()
                    .and_then(|m| SystemTime::now().duration_since(m).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(u64::MAX);
                if age_secs <= SPATIAL_TILE_CACHE_TTL_SECS {
                    if let Ok(raw) = fs::read(&cache_path) {
                        if let Some(nl) = raw.iter().position(|&b| b == b'\n') {
                            let ctype = String::from_utf8_lossy(&raw[..nl]).trim().to_owned();
                            let bytes = raw[nl + 1..].to_vec();
                            if !bytes.is_empty() && bytes.len() <= SPATIAL_TILE_MAX_BYTES {
                                return Ok((
                                    if ctype.is_empty() {
                                        "application/octet-stream".to_owned()
                                    } else {
                                        ctype
                                    },
                                    bytes,
                                    true,
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    let resp = crate::geodata_tools::execute_ssrf_guarded_get(
        app_data_dir,
        url.as_str(),
        None,
        None,
        Some(is_allowed_spatial_host),
        false,
        20,
        "SPATIAL_FETCH",
    )?;

    // Verify the final URL after any validated redirects remains strictly allowlisted.
    validate_spatial_tile_url(resp.url().as_str())?;

    if !resp.status().is_success() {
        return Err(format!("SPATIAL_HTTP_{}", resp.status().as_u16()));
    }
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .split(';')
        .next()
        .unwrap_or("application/octet-stream")
        .trim()
        .to_owned();
    let bytes = crate::geodata_tools::read_bytes_response_bounded(
        resp,
        SPATIAL_TILE_MAX_BYTES as u64,
        "SPATIAL_FETCH",
        true,
        false,
    )?;
    if bytes.len() > SPATIAL_TILE_MAX_BYTES {
        return Err("SPATIAL_TILE_TOO_LARGE".to_owned());
    }

    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err("SPATIAL_CANCELLED".to_owned());
    }
    if use_disk_cache && !bytes.is_empty() {
        let mut payload = Vec::with_capacity(content_type.len() + 1 + bytes.len());
        payload.extend_from_slice(content_type.as_bytes());
        payload.push(b'\n');
        payload.extend_from_slice(&bytes);
        if write_atomic(&cache_path, &payload).is_ok() {
            prune_spatial_tile_cache(&cache_dir);
        }
    }

    Ok((content_type, bytes, false))
}

pub fn fetch_spatial_tile(
    app_data_dir: &Path,
    url: &str,
) -> Result<SpatialTileFetchResult, String> {
    let (content_type, bytes, cache_hit) = fetch_allowlisted_bytes(app_data_dir, url, true, None)?;
    Ok(SpatialTileFetchResult {
        content_type,
        data_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
        cache_hit,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SpatialOrbitCatalogResponse {
    pub ok: bool,
    pub fetched_at_unix: u64,
    pub source: String,
    pub cache_hit: bool,
    pub stale: bool,
    pub count: usize,
    pub satellites: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning_zh: Option<String>,
}

pub fn fetch_spatial_orbit_catalog(
    app_data_dir: &Path,
    force_refresh: bool,
) -> Result<SpatialOrbitCatalogResponse, String> {
    let cache_dir = app_data_dir.join("cache");
    let cache_path = cache_dir.join("spatial_orbit_catalog.json");
    let now_secs = now_unix_secs();

    let cached: Option<SpatialOrbitCatalogResponse> = fs::symlink_metadata(&cache_path)
        .ok()
        .filter(|meta| meta.file_type().is_file() && meta.len() <= MAX_ORBIT_CATALOG_BYTES as u64)
        .and_then(|_| fs::read_to_string(&cache_path).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .filter(|value: &SpatialOrbitCatalogResponse| {
            value.ok
                && value.count == value.satellites.len()
                && value.fetched_at_unix <= now_secs.saturating_add(300)
        });

    if let Some(ref c) = cached {
        let age = now_secs.saturating_sub(c.fetched_at_unix);
        // Honor CelesTrak 2-hour rate policy even when force_refresh is requested.
        if age < ORBIT_CACHE_REFRESH_MIN_SECS || !force_refresh && age < 6 * 3600 {
            let mut hit = c.clone();
            hit.cache_hit = true;
            return Ok(hit);
        }
    }

    let mut by_norad: HashMap<i64, Value> = HashMap::new();
    let mut group_errors: Vec<String> = Vec::new();
    for group in ["resource", "weather", "stations"] {
        let url = format!("https://celestrak.org/NORAD/elements/gp.php?GROUP={group}&FORMAT=json");
        let result = (|| -> Result<Vec<Value>, String> {
            let resp = crate::geodata_tools::execute_ssrf_guarded_get(
                app_data_dir,
                &url,
                None,
                None,
                Some(is_allowed_spatial_host),
                false,
                25,
                "CELESTRAK_FETCH",
            )?;
            if !resp.status().is_success() {
                return Err(format!("HTTP {}", resp.status().as_u16()));
            }
            let bytes = crate::geodata_tools::read_bytes_response_bounded(
                resp,
                MAX_ORBIT_CATALOG_BYTES as u64,
                "CELESTRAK_FETCH",
                true,
                true,
            )?;
            serde_json::from_slice(&bytes).map_err(|err| format!("JSON parse failed: {err}"))
        })();
        match result {
            Ok(items) => {
                for item in items {
                    if let Some(norad) = item.get("NORAD_CAT_ID").and_then(Value::as_i64) {
                        by_norad.insert(norad, item);
                    }
                }
            }
            Err(err) => group_errors.push(format!("{group}: {err}")),
        }
    }

    if by_norad.is_empty() {
        if let Some(mut stale) = cached {
            stale.cache_hit = true;
            stale.stale = true;
            stale.warning_zh = Some(format!(
                "CelesTrak 星历刷新失败（{}），已回退使用上次本地缓存",
                group_errors.join("; ")
            ));
            return Ok(stale);
        }
        return Err(format!(
            "CELESTRAK_FETCH_FAILED: {}",
            group_errors.join("; ")
        ));
    }

    let mut satellites: Vec<Value> = by_norad.into_values().collect();
    satellites.sort_by_key(|v| v.get("NORAD_CAT_ID").and_then(Value::as_i64).unwrap_or(0));
    let response = SpatialOrbitCatalogResponse {
        ok: true,
        fetched_at_unix: now_secs,
        source: "CelesTrak GP (resource/weather/stations)".to_owned(),
        cache_hit: false,
        stale: false,
        count: satellites.len(),
        satellites,
        warning_zh: if group_errors.is_empty() {
            None
        } else {
            Some(format!("部分星历分组跳过：{}", group_errors.join("; ")))
        },
    };

    if let Ok(serialized) = serde_json::to_vec(&response) {
        let _ = write_atomic(&cache_path, &serialized);
    }
    Ok(response)
}

#[derive(Clone, Debug, Deserialize)]
pub struct SarDistortionAnalyzeRequest {
    pub bbox: [f64; 4],
    #[serde(default = "default_orbit_mode")]
    pub orbit_direction: String,
    #[serde(default)]
    pub look_side: SarLookSide,
    #[serde(default = "default_incidence")]
    pub incidence_angle_deg: f64,
    #[serde(default = "default_foreshortening_slope")]
    pub foreshortening_slope_deg: f64,
    #[serde(default)]
    pub heading_deg: Option<f64>,
}

fn default_orbit_mode() -> String {
    "both".to_owned()
}
const fn default_incidence() -> f64 {
    39.0
}
const fn default_foreshortening_slope() -> f64 {
    12.0
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SarDistortionOrbitResult {
    pub stats: SarDistortionStats,
    pub overlay_png_data_url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SarDistortionAnalysisResult {
    pub ok: bool,
    pub overlay_id: String,
    pub bbox: [f64; 4],
    pub dem_source: String,
    pub dem_zoom: u8,
    pub grid_width: u32,
    pub grid_height: u32,
    pub pixel_size_m: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ascending: Option<SarDistortionOrbitResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub descending: Option<SarDistortionOrbitResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended_orbit: Option<SarOrbitDirection>,
    pub summary_zh: String,
}

fn lon_to_tile_x_f(lon: f64, zoom: u8) -> f64 {
    let n = f64::from(1u32 << zoom);
    ((lon + 180.0) / 360.0) * n
}

fn lat_to_tile_y_f(lat: f64, zoom: u8) -> f64 {
    let clamped = lat.clamp(-85.051_128_78, 85.051_128_78).to_radians();
    let n = f64::from(1u32 << zoom);
    ((1.0 - (clamped.tan() + 1.0 / clamped.cos()).ln() / std::f64::consts::PI) / 2.0) * n
}

pub fn pick_terrarium_zoom(bbox: [f64; 4]) -> u8 {
    let [west, south, east, north] = bbox;
    for zoom in (7u8..=12u8).rev() {
        let n = (1i64 << zoom) - 1;
        let tx0 = (lon_to_tile_x_f(west, zoom).floor() as i64).clamp(0, n);
        let tx1 = ((lon_to_tile_x_f(east, zoom) - 1e-9).floor() as i64).clamp(0, n);
        let ty0 = (lat_to_tile_y_f(north, zoom).floor() as i64).clamp(0, n);
        let ty1 = ((lat_to_tile_y_f(south, zoom) - 1e-9).floor() as i64).clamp(0, n);
        let count = ((tx1 - tx0 + 1) * (ty1 - ty0 + 1)) as usize;
        if count <= MAX_DEM_TILES_PER_RUN {
            return zoom;
        }
    }
    7
}

fn build_dem_grid_from_tiles(
    app_data_dir: &Path,
    bbox: [f64; 4],
    cancel: Option<&CancellationToken>,
) -> Result<(u32, u32, Vec<f32>, u8, usize), String> {
    let [west, south, east, north] = bbox;
    let zoom = pick_terrarium_zoom(bbox);
    let n = (1i64 << zoom) - 1;
    let tx0 = (lon_to_tile_x_f(west, zoom).floor() as i64).clamp(0, n);
    let tx1 = ((lon_to_tile_x_f(east, zoom) - 1e-9).floor() as i64).clamp(0, n);
    let ty0 = (lat_to_tile_y_f(north, zoom).floor() as i64).clamp(0, n);
    let ty1 = ((lat_to_tile_y_f(south, zoom) - 1e-9).floor() as i64).clamp(0, n);

    let cols_tiles = (tx1 - tx0 + 1) as usize;
    let rows_tiles = (ty1 - ty0 + 1) as usize;
    if cols_tiles * rows_tiles > MAX_DEM_TILES_PER_RUN {
        return Err("AOI_TOO_LARGE: 请缩小研究区范围后重试（单次 DEM 瓦片上限 16 块）".to_owned());
    }

    let canvas_w = cols_tiles * 256;
    let canvas_h = rows_tiles * 256;
    let mut canvas = vec![f32::NAN; canvas_w * canvas_h];

    let mut tile_count = 0usize;
    for ty in ty0..=ty1 {
        for tx in tx0..=tx1 {
            if cancel.is_some_and(CancellationToken::is_cancelled) {
                return Err("SPATIAL_CANCELLED".to_owned());
            }
            let url = format!(
                "https://s3.amazonaws.com/elevation-tiles-prod/terrarium/{zoom}/{tx}/{ty}.png"
            );
            let (_, png_bytes, _) = fetch_allowlisted_bytes(app_data_dir, &url, true, cancel)?;
            let (tw, th, elevs) = decode_terrarium_png(&png_bytes)?;
            if tw != 256 || th != 256 || elevs.len() != 256 * 256 {
                return Err(format!("TERRARIUM_UNEXPECTED_SIZE: {tw}x{th}"));
            }
            tile_count += 1;
            let ox = (tx - tx0) as usize * 256;
            let oy = (ty - ty0) as usize * 256;
            for r in 0..256 {
                let dst_start = (oy + r) * canvas_w + ox;
                let src_start = r * 256;
                canvas[dst_start..dst_start + 256]
                    .copy_from_slice(&elevs[src_start..src_start + 256]);
            }
        }
    }

    // Resample onto uniform geographic grid matching bbox aspect ratio
    let px_w = (lon_to_tile_x_f(west, zoom) - tx0 as f64) * 256.0;
    let px_e = (lon_to_tile_x_f(east, zoom) - tx0 as f64) * 256.0;
    let py_n = (lat_to_tile_y_f(north, zoom) - ty0 as f64) * 256.0;
    let py_s = (lat_to_tile_y_f(south, zoom) - ty0 as f64) * 256.0;

    let raw_w = (px_e - px_w).abs().max(1.0);
    let raw_h = (py_s - py_n).abs().max(1.0);
    let scale = (MAX_ANALYSIS_GRID_SIDE as f64 / raw_w.max(raw_h)).min(1.0);
    let out_w =
        ((raw_w * scale).round() as usize).clamp(MIN_ANALYSIS_GRID_SIDE, MAX_ANALYSIS_GRID_SIDE);
    let out_h =
        ((raw_h * scale).round() as usize).clamp(MIN_ANALYSIS_GRID_SIDE, MAX_ANALYSIS_GRID_SIDE);

    let mut dem = vec![f32::NAN; out_w * out_h];
    for r in 0..out_h {
        let lat = north - ((r as f64 + 0.5) / out_h as f64) * (north - south);
        let sy =
            ((lat_to_tile_y_f(lat, zoom) - ty0 as f64) * 256.0).clamp(0.0, (canvas_h - 1) as f64);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(canvas_h - 1);
        let ty_frac = sy - y0 as f64;
        for c in 0..out_w {
            let lon = west + ((c as f64 + 0.5) / out_w as f64) * (east - west);
            let sx = ((lon_to_tile_x_f(lon, zoom) - tx0 as f64) * 256.0)
                .clamp(0.0, (canvas_w - 1) as f64);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(canvas_w - 1);
            let tx_frac = sx - x0 as f64;

            let z00 = f64::from(canvas[y0 * canvas_w + x0]);
            let z10 = f64::from(canvas[y0 * canvas_w + x1]);
            let z01 = f64::from(canvas[y1 * canvas_w + x0]);
            let z11 = f64::from(canvas[y1 * canvas_w + x1]);
            if z00.is_finite() && z10.is_finite() && z01.is_finite() && z11.is_finite() {
                let top = z00 * (1.0 - tx_frac) + z10 * tx_frac;
                let bot = z01 * (1.0 - tx_frac) + z11 * tx_frac;
                dem[r * out_w + c] = (top * (1.0 - ty_frac) + bot * ty_frac) as f32;
            } else {
                dem[r * out_w + c] = canvas[sy.round() as usize * canvas_w + sx.round() as usize];
            }
        }
    }

    Ok((out_w as u32, out_h as u32, dem, zoom, tile_count))
}

fn store_overlay(result: &SarDistortionAnalysisResult) {
    let store = OVERLAY_STORE.get_or_init(|| Mutex::new(OverlayStore::default()));
    let Ok(mut guard) = store.lock() else {
        return;
    };
    if guard.items.contains_key(&result.overlay_id) {
        guard
            .items
            .insert(result.overlay_id.clone(), result.clone());
        return;
    }
    if guard.order.len() >= MAX_OVERLAY_CACHE_ENTRIES {
        if let Some(evicted) = guard.order.pop_front() {
            guard.items.remove(&evicted);
        }
    }
    guard.order.push_back(result.overlay_id.clone());
    guard
        .items
        .insert(result.overlay_id.clone(), result.clone());
}

pub fn get_stored_spatial_overlay(overlay_id: &str) -> Option<SarDistortionAnalysisResult> {
    let store = OVERLAY_STORE.get()?;
    let guard = store.lock().ok()?;
    guard.items.get(overlay_id).cloned()
}

fn validate_spatial_bbox(bbox: [f64; 4]) -> Result<(), String> {
    let [west, south, east, north] = bbox;
    if !(west.is_finite()
        && south.is_finite()
        && east.is_finite()
        && north.is_finite()
        && west < east
        && south < north
        && west >= -180.0
        && east <= 180.0
        && south >= -85.05
        && north <= 85.05)
    {
        return Err("INVALID_BBOX: 需要合法经纬度 [west, south, east, north]".to_owned());
    }
    if (east - west) < 0.002 || (north - south) < 0.002 {
        return Err("AOI_TOO_SMALL: 研究区边长过小（建议大于 0.002°）".to_owned());
    }
    if (east - west) > 4.0 || (north - south) > 4.0 {
        return Err(
            "AOI_TOO_LARGE: 单次几何畸变计算范围不能超过 4° × 4°，请缩小区域后重试".to_owned(),
        );
    }
    Ok(())
}

fn validate_sar_distortion_request(request: &SarDistortionAnalyzeRequest) -> Result<(), String> {
    validate_spatial_bbox(request.bbox)?;
    let mode = request.orbit_direction.trim().to_ascii_lowercase();
    if !matches!(
        mode.as_str(),
        "both" | "ascending" | "asc" | "descending" | "desc"
    ) {
        return Err(
            "INVALID_ORBIT_DIRECTION: orbit_direction 需为 both / ascending / descending"
                .to_owned(),
        );
    }
    if !request.incidence_angle_deg.is_finite()
        || !(15.0..=65.0).contains(&request.incidence_angle_deg)
    {
        return Err("INVALID_INCIDENCE_ANGLE: incidence_angle_deg 需为 15..=65 度".to_owned());
    }
    if !request.foreshortening_slope_deg.is_finite()
        || !(1.0..=45.0).contains(&request.foreshortening_slope_deg)
    {
        return Err(
            "INVALID_FORESHORTENING_SLOPE: foreshortening_slope_deg 需为 1..=45 度".to_owned(),
        );
    }
    if request
        .heading_deg
        .is_some_and(|heading| !heading.is_finite() || !(0.0..=360.0).contains(&heading))
    {
        return Err("INVALID_HEADING: heading_deg 需为 0..=360 度".to_owned());
    }
    Ok(())
}

pub fn run_sar_distortion_analysis(
    app_data_dir: &Path,
    request: &SarDistortionAnalyzeRequest,
) -> Result<SarDistortionAnalysisResult, String> {
    run_sar_distortion_analysis_cancellable_inner(app_data_dir, request, None)
}

pub fn run_sar_distortion_analysis_cancellable(
    app_data_dir: &Path,
    request: &SarDistortionAnalyzeRequest,
    cancel: &CancellationToken,
) -> Result<SarDistortionAnalysisResult, String> {
    run_sar_distortion_analysis_cancellable_inner(app_data_dir, request, Some(cancel))
}

fn run_sar_distortion_analysis_cancellable_inner(
    app_data_dir: &Path,
    request: &SarDistortionAnalyzeRequest,
    cancel: Option<&CancellationToken>,
) -> Result<SarDistortionAnalysisResult, String> {
    validate_sar_distortion_request(request)?;
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err("SPATIAL_CANCELLED".to_owned());
    }
    let (grid_w, grid_h, dem, zoom, tile_count) =
        build_dem_grid_from_tiles(app_data_dir, request.bbox, cancel)?;
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err("SPATIAL_CANCELLED".to_owned());
    }

    let mode = request.orbit_direction.trim().to_ascii_lowercase();
    let run_asc = mode == "both" || mode == "ascending" || mode == "asc";
    let run_desc = mode == "both" || mode == "descending" || mode == "desc";

    let make_orbit = |dir: SarOrbitDirection| -> Result<SarDistortionOrbitResult, String> {
        let out = compute_sar_distortion(
            &dem,
            grid_w,
            grid_h,
            request.bbox,
            &SarDistortionParams {
                orbit_direction: dir,
                look_side: request.look_side,
                heading_deg: request.heading_deg,
                incidence_angle_deg: request.incidence_angle_deg,
                foreshortening_slope_deg: request.foreshortening_slope_deg,
            },
        )?;
        let data_url = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&out.overlay_png)
        );
        Ok(SarDistortionOrbitResult {
            stats: out.stats,
            overlay_png_data_url: data_url,
        })
    };

    let ascending = if run_asc {
        Some(make_orbit(SarOrbitDirection::Ascending)?)
    } else {
        None
    };
    let descending = if run_desc {
        Some(make_orbit(SarOrbitDirection::Descending)?)
    } else {
        None
    };

    let (recommended_orbit, summary_zh) = recommend_orbit(
        ascending.as_ref().map(|o| &o.stats),
        descending.as_ref().map(|o| &o.stats),
    );

    let mid_lat = 0.5 * (request.bbox[1] + request.bbox[3]);
    let width_m = (request.bbox[2] - request.bbox[0])
        * 111_194.926_6
        * mid_lat.to_radians().cos().abs().max(0.05);
    let pixel_size_m = ((width_m / f64::from(grid_w)) * 10.0).round() / 10.0;

    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err("SPATIAL_CANCELLED".to_owned());
    }
    let seq = OVERLAY_SEQ.fetch_add(1, Ordering::Relaxed);
    let overlay_id = format!("sar-dist-{}-{seq}", now_unix_secs());

    let result = SarDistortionAnalysisResult {
        ok: true,
        overlay_id,
        bbox: request.bbox,
        dem_source: format!("AWS Terrarium DEM (Z{zoom}, {tile_count} tiles)"),
        dem_zoom: zoom,
        grid_width: grid_w,
        grid_height: grid_h,
        pixel_size_m,
        ascending,
        descending,
        recommended_orbit,
        summary_zh,
    };
    store_overlay(&result);
    Ok(result)
}

pub fn strip_overlay_images_for_agent(res: &SarDistortionAnalysisResult) -> Value {
    json!({
        "ok": res.ok,
        "overlay_id": res.overlay_id,
        "bbox": res.bbox,
        "dem_source": res.dem_source,
        "dem_zoom": res.dem_zoom,
        "grid_width": res.grid_width,
        "grid_height": res.grid_height,
        "pixel_size_m": res.pixel_size_m,
        "ascending": res.ascending.as_ref().map(|o| &o.stats),
        "descending": res.descending.as_ref().map(|o| &o.stats),
        "recommended_orbit": res.recommended_orbit,
        "summary_zh": res.summary_zh,
    })
}

#[derive(Clone, Debug, Deserialize)]
pub struct OpticalAoiCloudCheckRequest {
    pub collection: String,
    pub item_id: String,
    pub bbox: [f64; 4],
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OpticalAoiCloudCheckResult {
    pub ok: bool,
    pub collection: String,
    pub item_id: String,
    pub bbox: [f64; 4],
    pub clear_pct: f64,
    pub cloud_pct: f64,
    pub cirrus_pct: f64,
    pub shadow_pct: f64,
    pub nodata_pct: f64,
    pub valid_cells: usize,
    pub total_cells: usize,
    pub verdict: String,
    pub summary_zh: String,
}

fn parse_npy_numeric(bytes: &[u8]) -> Result<(usize, usize, usize, Vec<f64>), String> {
    if bytes.len() < 12 || &bytes[0..6] != b"\x93NUMPY" {
        return Err("NPY_INVALID_MAGIC".to_owned());
    }
    let major = bytes[6];
    let (hlen, hstart) = match major {
        1 => (u16::from_le_bytes([bytes[8], bytes[9]]) as usize, 10usize),
        2 | 3 => (
            u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize,
            12usize,
        ),
        other => return Err(format!("NPY_UNSUPPORTED_VERSION: {other}")),
    };
    let hend = hstart
        .checked_add(hlen)
        .filter(|&end| end <= bytes.len())
        .ok_or_else(|| "NPY_HEADER_OUT_OF_BOUNDS".to_owned())?;
    let header =
        std::str::from_utf8(&bytes[hstart..hend]).map_err(|_| "NPY_HEADER_NOT_UTF8".to_owned())?;
    if header.contains("'fortran_order': True") {
        return Err("NPY_FORTRAN_ORDER_UNSUPPORTED".to_owned());
    }
    let descr =
        extract_quoted_field(header, "'descr':").ok_or_else(|| "NPY_MISSING_DESCR".to_owned())?;
    let shape_str =
        extract_parens_field(header, "'shape':").ok_or_else(|| "NPY_MISSING_SHAPE".to_owned())?;
    let dims: Vec<usize> = shape_str
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<usize>().map_err(|_| "NPY_BAD_SHAPE".to_owned()))
        .collect::<Result<Vec<_>, _>>()?;
    let (bands, h, w) = match dims.as_slice() {
        [h, w] => (1usize, *h, *w),
        [b, h, w] => (*b, *h, *w),
        _ => return Err(format!("NPY_UNEXPECTED_DIMS: {dims:?}")),
    };
    let count = bands
        .checked_mul(h)
        .and_then(|v| v.checked_mul(w))
        .ok_or_else(|| "NPY_SHAPE_OVERFLOW".to_owned())?;
    let data = &bytes[hend..];
    let values = match descr.as_str() {
        "|u1" | "<u1" => {
            if data.len() < count {
                return Err("NPY_TRUNCATED".to_owned());
            }
            data[..count].iter().map(|&b| f64::from(b)).collect()
        }
        "<u2" => {
            if data.len() < count * 2 {
                return Err("NPY_TRUNCATED".to_owned());
            }
            data[..count * 2]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| f64::from(u16::from_le_bytes([c[0], c[1]])))
                .collect()
        }
        "<i2" => {
            if data.len() < count * 2 {
                return Err("NPY_TRUNCATED".to_owned());
            }
            data[..count * 2]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| f64::from(i16::from_le_bytes([c[0], c[1]])))
                .collect()
        }
        "<u4" => {
            if data.len() < count * 4 {
                return Err("NPY_TRUNCATED".to_owned());
            }
            data[..count * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| f64::from(u32::from_le_bytes([c[0], c[1], c[2], c[3]])))
                .collect()
        }
        "<f4" => {
            if data.len() < count * 4 {
                return Err("NPY_TRUNCATED".to_owned());
            }
            data[..count * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| f64::from(f32::from_le_bytes([c[0], c[1], c[2], c[3]])))
                .collect()
        }
        other => return Err(format!("NPY_UNSUPPORTED_DTYPE: {other}")),
    };
    Ok((bands, h, w, values))
}

fn extract_quoted_field(haystack: &str, marker: &str) -> Option<String> {
    let idx = haystack.find(marker)?;
    let after = &haystack[idx + marker.len()..];
    let q1 = after.find('\'')?;
    let rest = &after[q1 + 1..];
    let q2 = rest.find('\'')?;
    Some(rest[..q2].to_owned())
}

fn extract_parens_field(haystack: &str, marker: &str) -> Option<String> {
    let idx = haystack.find(marker)?;
    let after = &haystack[idx + marker.len()..];
    let p1 = after.find('(')?;
    let rest = &after[p1 + 1..];
    let p2 = rest.find(')')?;
    Some(rest[..p2].to_owned())
}

pub fn summarize_optical_mask_values(
    collection: &str,
    item_id: &str,
    bbox: [f64; 4],
    bands: usize,
    h: usize,
    w: usize,
    values: &[f64],
) -> OpticalAoiCloudCheckResult {
    let n = h * w;
    let has_valid_band = bands >= 2 && values.len() >= bands * n;
    let mut clear = 0usize;
    let mut cloud = 0usize;
    let mut cirrus = 0usize;
    let mut shadow = 0usize;
    let mut nodata = 0usize;

    for i in 0..n {
        let valid = !has_valid_band || values[(bands - 1) * n + i] > 0.0;
        if !valid || !values[i].is_finite() {
            nodata += 1;
            continue;
        }
        let v = values[i].round() as i64;
        if collection == "sentinel-2-l2a" {
            match v {
                0 | 1 => nodata += 1,
                8 | 9 => cloud += 1,
                10 => cirrus += 1,
                3 => shadow += 1,
                _ => clear += 1,
            }
        } else {
            let bits = v.max(0) as u32;
            if (bits & 1) != 0 {
                nodata += 1;
            } else if (bits & ((1 << 1) | (1 << 2) | (1 << 3))) != 0 {
                cloud += 1;
            } else if (bits & (1 << 4)) != 0 {
                shadow += 1;
            } else {
                clear += 1;
            }
        }
    }

    let valid_cells = n.saturating_sub(nodata);
    let pct_valid = |count: usize| -> f64 {
        if valid_cells == 0 {
            0.0
        } else {
            ((count as f64 / valid_cells as f64) * 1000.0).round() / 10.0
        }
    };
    let clear_pct = pct_valid(clear);
    let cloud_pct = pct_valid(cloud);
    let cirrus_pct = pct_valid(cirrus);
    let shadow_pct = pct_valid(shadow);
    let nodata_pct = if n == 0 {
        100.0
    } else {
        ((nodata as f64 / n as f64) * 1000.0).round() / 10.0
    };

    let verdict = if valid_cells == 0 {
        "unknown"
    } else if clear_pct >= 80.0 {
        "clear"
    } else if clear_pct >= 40.0 {
        "partly_cloudy"
    } else {
        "cloudy"
    }
    .to_owned();

    let summary_zh = if valid_cells == 0 {
        format!("研究区落在该景有效像元之外或掩膜不可用（无数据占比 {nodata_pct:.1}%）。")
    } else {
        format!(
            "研究区 AOI 实测晴空率 {clear_pct:.1}%（云 {cloud_pct:.1}% / 薄卷云 {cirrus_pct:.1}% / 云影 {shadow_pct:.1}%，有效像元 {valid_cells}/{n}）。"
        )
    };

    OpticalAoiCloudCheckResult {
        ok: true,
        collection: collection.to_owned(),
        item_id: item_id.to_owned(),
        bbox,
        clear_pct,
        cloud_pct,
        cirrus_pct,
        shadow_pct,
        nodata_pct,
        valid_cells,
        total_cells: n,
        verdict,
        summary_zh,
    }
}

pub fn run_optical_aoi_cloud_check(
    app_data_dir: &Path,
    request: &OpticalAoiCloudCheckRequest,
) -> Result<OpticalAoiCloudCheckResult, String> {
    let collection = request.collection.trim();
    if collection != "sentinel-2-l2a" && collection != "landsat-c2-l2" {
        return Err("UNSUPPORTED_COLLECTION: 仅支持 sentinel-2-l2a 与 landsat-c2-l2".to_owned());
    }
    let item_id = request.item_id.trim();
    if item_id.is_empty()
        || item_id.len() > 256
        || !item_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
    {
        return Err("INVALID_ITEM_ID: 非法的 STAC item_id".to_owned());
    }
    let [west, south, east, north] = request.bbox;
    if !(west.is_finite()
        && south.is_finite()
        && east.is_finite()
        && north.is_finite()
        && west < east
        && south < north
        && (-180.0..=180.0).contains(&west)
        && (-180.0..=180.0).contains(&east)
        && (-85.05..=85.05).contains(&south)
        && (-85.05..=85.05).contains(&north))
    {
        return Err("INVALID_BBOX: 需要合法的 [west, south, east, north]".to_owned());
    }
    let asset = if collection == "sentinel-2-l2a" {
        "SCL"
    } else {
        "qa_pixel"
    };
    let url = format!(
        "https://planetarycomputer.microsoft.com/api/data/v1/item/bbox/{west:.6},{south:.6},{east:.6},{north:.6}/64x64.npy?collection={collection}&item={item_id}&assets={asset}"
    );
    let (_, bytes, _) = fetch_allowlisted_bytes(app_data_dir, &url, true, None)?;
    let (bands, h, w, values) = parse_npy_numeric(&bytes)?;
    Ok(summarize_optical_mask_values(
        collection,
        item_id,
        request.bbox,
        bands,
        h,
        w,
        &values,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_cache_write_replaces_existing_file() {
        let root = std::env::temp_dir().join(format!(
            "eostage-spatial-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("tile.bin");
        write_atomic(&path, b"first").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"first");
        write_atomic(&path, b"second").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"second");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn spatial_host_allowlist_matches_reviewed_providers() {
        assert!(is_allowed_spatial_host("tile.openstreetmap.org"));
        assert!(is_allowed_spatial_host("s3.amazonaws.com"));
        assert!(is_allowed_spatial_host("planetarycomputer.microsoft.com"));
        assert!(is_allowed_spatial_host("celestrak.org"));
        assert!(!is_allowed_spatial_host("evil.example.com"));
    }

    #[test]
    fn allowlist_accepts_reviewed_origins_and_rejects_arbitrary_hosts() {
        assert!(validate_spatial_tile_url("https://tile.openstreetmap.org/5/12/10.png").is_ok());
        assert!(validate_spatial_tile_url(
            "https://s3.amazonaws.com/elevation-tiles-prod/terrarium/10/512/340.png"
        )
        .is_ok());
        assert!(validate_spatial_tile_url(
            "https://planetarycomputer.microsoft.com/api/data/v1/item/bbox/117,31,117.2,31.2/64x64.npy?collection=sentinel-2-l2a"
        )
        .is_ok());

        // Reject arbitrary external hosts, HTTP, private IPs, and path traversal
        assert!(validate_spatial_tile_url("https://evil.example.com/tile.png").is_err());
        assert!(validate_spatial_tile_url("http://tile.openstreetmap.org/5/1/1.png").is_err());
        assert!(validate_spatial_tile_url("https://127.0.0.1/tile.png").is_err());
        assert!(
            validate_spatial_tile_url("https://s3.amazonaws.com/other-bucket/secret.png").is_err()
        );
        assert!(validate_spatial_tile_url(
            "https://s3.amazonaws.com/elevation-tiles-prod/terrarium/../secret.png"
        )
        .is_err());
    }

    #[test]
    fn optical_mask_parser_handles_sentinel2_scl_and_landsat_qa() {
        // 2x2 SCL grid + validity band: [clear(4), cloud(9), cirrus(10), shadow(3)]
        let mut payload = Vec::new();
        let header = "{'descr': '|u1', 'fortran_order': False, 'shape': (2, 2, 2), }          \n";
        payload.extend_from_slice(b"\x93NUMPY\x01\x00");
        payload.extend_from_slice(&(header.len() as u16).to_le_bytes());
        payload.extend_from_slice(header.as_bytes());
        payload.extend_from_slice(&[4, 9, 10, 3, 255, 255, 255, 255]);

        let (bands, h, w, vals) = parse_npy_numeric(&payload).expect("parse npy");
        assert_eq!((bands, h, w), (2, 2, 2));
        let summary = summarize_optical_mask_values(
            "sentinel-2-l2a",
            "S2B_TEST",
            [117.0, 31.0, 117.1, 31.1],
            bands,
            h,
            w,
            &vals,
        );
        assert_eq!(summary.valid_cells, 4);
        assert_eq!(summary.clear_pct, 25.0);
        assert_eq!(summary.cloud_pct, 25.0);
        assert_eq!(summary.cirrus_pct, 25.0);
        assert_eq!(summary.shadow_pct, 25.0);
        assert_eq!(summary.verdict, "cloudy");
    }

    #[test]
    fn npy_parser_decodes_supported_numeric_dtypes_and_rejects_truncation() {
        fn payload(descr: &str, data: &[u8]) -> Vec<u8> {
            let header = format!(
                "{{'descr': '{descr}', 'fortran_order': False, 'shape': (2, 2), }}          \n"
            );
            let mut bytes = Vec::new();
            bytes.extend_from_slice(b"\x93NUMPY\x01\x00");
            bytes.extend_from_slice(&(header.len() as u16).to_le_bytes());
            bytes.extend_from_slice(header.as_bytes());
            bytes.extend_from_slice(data);
            bytes
        }

        let cases: [(&str, Vec<u8>, [f64; 4]); 4] = [
            (
                "<u2",
                vec![0, 0, 1, 0, 0, 1, 255, 255],
                [0.0, 1.0, 256.0, 65_535.0],
            ),
            (
                "<i2",
                vec![0, 128, 255, 255, 0, 0, 255, 127],
                [-32_768.0, -1.0, 0.0, 32_767.0],
            ),
            (
                "<u4",
                vec![0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 1, 0, 255, 255, 255, 255],
                [0.0, 1.0, 65_536.0, 4_294_967_295.0],
            ),
            (
                "<f4",
                vec![0, 0, 0, 63, 0, 0, 160, 191, 0, 0, 0, 64, 0, 0, 96, 64],
                [0.5, -1.25, 2.0, 3.5],
            ),
        ];
        for (descr, data, expected) in cases {
            let (_, _, _, values) = parse_npy_numeric(&payload(descr, &data)).expect("parse npy");
            assert_eq!(values, expected, "{descr}");
            let truncated = &payload(descr, &data)[..payload(descr, &data).len() - 1];
            assert!(parse_npy_numeric(truncated).is_err(), "{descr} truncation");
        }
    }

    #[test]
    fn invalid_sar_requests_are_rejected_before_cache_or_network_io() {
        let root = std::env::temp_dir().join(format!(
            "eostage-spatial-invalid-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let base = SarDistortionAnalyzeRequest {
            bbox: [102.05, 29.55, 102.25, 29.75],
            orbit_direction: "both".to_owned(),
            look_side: SarLookSide::Right,
            incidence_angle_deg: 39.0,
            foreshortening_slope_deg: 12.0,
            heading_deg: None,
        };
        let cases = [
            (
                SarDistortionAnalyzeRequest {
                    orbit_direction: "sideways".to_owned(),
                    ..base.clone()
                },
                "INVALID_ORBIT_DIRECTION",
            ),
            (
                SarDistortionAnalyzeRequest {
                    incidence_angle_deg: 90.0,
                    ..base.clone()
                },
                "INVALID_INCIDENCE_ANGLE",
            ),
            (
                SarDistortionAnalyzeRequest {
                    foreshortening_slope_deg: 0.0,
                    ..base.clone()
                },
                "INVALID_FORESHORTENING_SLOPE",
            ),
            (
                SarDistortionAnalyzeRequest {
                    heading_deg: Some(361.0),
                    ..base
                },
                "INVALID_HEADING",
            ),
        ];
        for (request, expected) in cases {
            let error = run_sar_distortion_analysis(&root, &request).expect_err("must reject");
            assert!(error.starts_with(expected), "{error}");
            assert!(
                !root.exists(),
                "rejected request must not create cache directories"
            );
        }
    }

    #[test]
    fn invalid_optical_bbox_is_rejected_before_cache_or_network_io() {
        let root = std::env::temp_dir().join(format!(
            "eostage-spatial-invalid-optical-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let request = OpticalAoiCloudCheckRequest {
            collection: "sentinel-2-l2a".to_owned(),
            item_id: "S2B_TEST".to_owned(),
            bbox: [200.0, 31.0, 201.0, 32.0],
        };
        let error = run_optical_aoi_cloud_check(&root, &request).expect_err("must reject");
        assert!(error.starts_with("INVALID_BBOX"), "{error}");
        assert!(
            !root.exists(),
            "rejected request must not create cache directories"
        );
    }

    #[test]
    fn cancelled_spatial_analysis_stops_before_cache_or_network_io() {
        let root = std::env::temp_dir().join(format!(
            "eostage-spatial-cancelled-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cancel = CancellationToken::new();
        cancel.cancel();
        let request = SarDistortionAnalyzeRequest {
            bbox: [102.05, 29.55, 102.25, 29.75],
            orbit_direction: "both".to_owned(),
            look_side: SarLookSide::Right,
            incidence_angle_deg: 39.0,
            foreshortening_slope_deg: 12.0,
            heading_deg: None,
        };
        let error = run_sar_distortion_analysis_cancellable(&root, &request, &cancel)
            .expect_err("cancelled analysis must reject");
        assert!(error.starts_with("SPATIAL_CANCELLED"), "{error}");
        assert!(
            !root.exists(),
            "cancelled analysis must not create cache directories"
        );
    }

    #[test]
    #[ignore = "Requires live network access to AWS Terrarium DEM and CelesTrak GP"]
    fn live_smoke_terrarium_sar_distortion_and_celestrak() {
        let uniq = format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(format!("eostage-spatial-smoke-{uniq}"));
        std::fs::create_dir_all(&root).expect("temp root");

        let req = SarDistortionAnalyzeRequest {
            bbox: [102.05, 29.55, 102.25, 29.75],
            orbit_direction: "both".to_owned(),
            look_side: SarLookSide::Right,
            incidence_angle_deg: 39.0,
            foreshortening_slope_deg: 12.0,
            heading_deg: None,
        };
        let sar_res =
            run_sar_distortion_analysis(&root, &req).expect("live SAR distortion analysis");
        assert!(sar_res.ok);
        let asc = sar_res.ascending.as_ref().expect("asc stats");
        let desc = sar_res.descending.as_ref().expect("desc stats");
        assert!(asc
            .overlay_png_data_url
            .starts_with("data:image/png;base64,"));
        assert!(desc
            .overlay_png_data_url
            .starts_with("data:image/png;base64,"));
        println!(
            "[SMOKE_SAR] dem={} grid={}x{} asc_usable={:.1}% (layover={:.1}% shadow={:.1}%) desc_usable={:.1}% (layover={:.1}% shadow={:.1}%) rec={:?}",
            sar_res.dem_source,
            sar_res.grid_width,
            sar_res.grid_height,
            asc.stats.usable_pct,
            asc.stats.layover_pct,
            asc.stats.shadow_pct,
            desc.stats.usable_pct,
            desc.stats.layover_pct,
            desc.stats.shadow_pct,
            sar_res.recommended_orbit
        );

        let orbits = fetch_spatial_orbit_catalog(&root, false).expect("live CelesTrak GP catalog");
        assert!(
            orbits.ok && orbits.count > 10,
            "expected real satellites, got {}",
            orbits.count
        );
        println!(
            "[SMOKE_ORBITS] source={} count={} stale={}",
            orbits.source, orbits.count, orbits.stale
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
