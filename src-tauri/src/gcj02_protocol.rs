//! Asynchronous Tauri URI scheme protocol (`gcj02://`) for zero-seam,
//! WGS84-aligned raster tiles from GCJ-02 basemap providers.
//!
//! Protocol URL format:
//! - macOS/Linux (WKWebView/WebKitGTK): `gcj02://localhost/{source}/{z}/{x}/{y}`
//! - Windows (WebView2): `http://gcj02.localhost/{source}/{z}/{x}/{y}`
//!
//! Behavior:
//! - Only allowlisted `source` keys (`gaodeMap`, `gaodeSatellite`) are served.
//! - `z <= 8`: passes source bytes through directly with zero resampling.
//! - `z >= 9` outside China bounds: passes source bytes through directly.
//! - `z >= 9` inside China bounds: evaluates `wgs84_to_gcj02` on a 4x4 subgrid
//!   (5x5 shared boundary nodes so adjacent tiles align with zero seam tearing),
//!   fetches the 1-4 covered source tiles through an in-memory LRU cache, and
//!   bilinearly resamples into a true WGS84 256x256 PNG tile.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::Read;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use flate2::read::ZlibDecoder;
use tauri::http::{header, Request, Response, StatusCode};
use tauri::{Manager, UriSchemeContext, UriSchemeResponder};
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

/// Maximum zoom supported by the allowlisted GCJ-02 basemap providers.
pub const GCJ02_MAX_ZOOM: u32 = 18;
/// At or below this zoom level, the GCJ-02 shift is sub-pixel at screen scale,
/// so source tile bytes are passed through without resampling.
pub const GCJ02_PASSTHROUGH_MAX_ZOOM: u32 = 8;
/// 4x4 subgrid cells (5x5 boundary-shared control points) per output tile.
pub const GCJ02_SUBGRID_DIVISIONS: usize = 4;
/// Standard Web Mercator raster tile edge length in pixels.
pub const GCJ02_OUTPUT_TILE_SIZE: u32 = 256;
/// Upper bound on downloaded upstream source tile bytes (2 MiB).
pub const MAX_SOURCE_TILE_BYTES: usize = 2 * 1024 * 1024;
/// Upper bound on decoded source tile edge length (guards decompression bombs).
pub const MAX_DECODED_TILE_DIM: u32 = 1024;
/// Raw tile LRU entry and total byte caps.
pub const DEFAULT_RAW_CACHE_ENTRIES: usize = 128;
pub const DEFAULT_RAW_CACHE_BYTES: usize = 16 * 1024 * 1024;
/// Decoded RGBA tile LRU entry and total byte caps.
pub const DEFAULT_DECODED_CACHE_ENTRIES: usize = 64;
pub const DEFAULT_DECODED_CACHE_BYTES: usize = 32 * 1024 * 1024;

const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const AUTONAVI_REFERER: &str = "https://www.amap.com/";
const PROTOCOL_USER_AGENT: &str = "EOStage-Desktop/0.1 (MapLibre GCJ02 Tile Bridge)";
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const JPEG_SIGNATURE: &[u8; 2] = &[0xFF, 0xD8];
const MAX_CACHED_HTTP_CLIENTS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Gcj02Source {
    GaodeMap,
    GaodeSatellite,
}

impl Gcj02Source {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "gaodeMap" => Some(Self::GaodeMap),
            "gaodeSatellite" => Some(Self::GaodeSatellite),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GaodeMap => "gaodeMap",
            Self::GaodeSatellite => "gaodeSatellite",
        }
    }

    pub const fn default_content_type(self) -> &'static str {
        match self {
            Self::GaodeMap => "image/png",
            Self::GaodeSatellite => "image/jpeg",
        }
    }

    pub fn upstream_url(self, z: u32, x: u32, y: u32) -> String {
        let subdomain = ((x as u64).wrapping_add(y as u64) % 4) + 1;
        match self {
            Self::GaodeMap => format!(
                "https://webrd0{subdomain}.is.autonavi.com/appmaptile?lang=zh_cn&size=1&scale=1&style=8&x={x}&y={y}&z={z}"
            ),
            Self::GaodeSatellite => format!(
                "https://webst0{subdomain}.is.autonavi.com/appmaptile?style=6&x={x}&y={y}&z={z}"
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TileCoord {
    pub source: Gcj02Source,
    pub z: u32,
    pub x: u32,
    pub y: u32,
}

impl TileCoord {
    pub fn new(source: Gcj02Source, z: u32, x: u32, y: u32) -> Result<Self, &'static str> {
        if z > GCJ02_MAX_ZOOM {
            return Err("zoom exceeds GCJ-02 maximum");
        }
        let max_tiles = 1u64 << z;
        if u64::from(x) >= max_tiles || u64::from(y) >= max_tiles {
            return Err("tile coordinate out of range for zoom");
        }
        Ok(Self { source, z, x, y })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawTile {
    pub bytes: Arc<Vec<u8>>,
    pub content_type: String,
}

#[derive(Clone, Debug)]
pub struct DecodedTile {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProtocolTileResponse {
    pub status: StatusCode,
    pub content_type: String,
    pub body: Vec<u8>,
    pub cache_control: &'static str,
    pub gcj02_status: &'static str,
}

impl ProtocolTileResponse {
    fn error(status: StatusCode, message: &'static str, gcj02_status: &'static str) -> Self {
        Self {
            status,
            content_type: "text/plain; charset=utf-8".to_owned(),
            body: message.as_bytes().to_vec(),
            cache_control: "no-store",
            gcj02_status,
        }
    }

    fn cors_preflight() -> Self {
        Self {
            status: StatusCode::NO_CONTENT,
            content_type: "text/plain; charset=utf-8".to_owned(),
            body: Vec::new(),
            cache_control: "public, max-age=86400",
            gcj02_status: "preflight",
        }
    }

    fn into_http_response(self) -> Response<Vec<u8>> {
        Response::builder()
            .status(self.status)
            .header(header::CONTENT_TYPE, self.content_type)
            .header(header::CACHE_CONTROL, self.cache_control)
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .header(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, OPTIONS")
            .header(header::VARY, "Origin")
            .header("X-EOStage-GCJ02-Status", self.gcj02_status)
            .body(self.body)
            .unwrap_or_else(|_| {
                Response::builder()
                    .status(StatusCode::INTERNAL_SERVER_ERROR)
                    .body(Vec::new())
                    .expect("static 500 response must build")
            })
    }
}

/// Strictly parses a `gcj02://localhost/{source}/{z}/{x}/{y}` (or
/// `http://gcj02.localhost/{source}/{z}/{x}/{y}`) URI into a validated `TileCoord`.
pub fn parse_gcj02_tile_uri(uri: &str) -> Result<TileCoord, &'static str> {
    let parsed = tauri::Url::parse(uri).map_err(|_| "invalid URI")?;
    match parsed.scheme() {
        "gcj02" => {
            if let Some(host) = parsed.host_str() {
                if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
                    return Err("unsupported host for gcj02 protocol");
                }
            }
        }
        "http" | "https" => {
            let host = parsed.host_str().unwrap_or("");
            if !host.eq_ignore_ascii_case("gcj02.localhost") {
                return Err("unsupported host for gcj02 protocol");
            }
        }
        _ => return Err("unsupported scheme"),
    }
    if parsed.port().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err("unexpected URI authority, query, or fragment");
    }

    let path = parsed.path().strip_prefix('/').unwrap_or(parsed.path());
    let mut parts = path.split('/');
    let source_raw = parts.next().ok_or("missing source")?;
    let z_raw = parts.next().ok_or("missing z")?;
    let x_raw = parts.next().ok_or("missing x")?;
    let y_raw = parts.next().ok_or("missing y")?;
    if parts.next().is_some() {
        return Err("unexpected extra path segment");
    }

    let source = Gcj02Source::parse(source_raw).ok_or("unknown GCJ-02 source")?;
    let z = parse_strict_u32(z_raw).ok_or("invalid z")?;
    let x = parse_strict_u32(x_raw).ok_or("invalid x")?;
    let y_stem = strip_optional_tile_ext(y_raw).ok_or("invalid tile extension")?;
    let y = parse_strict_u32(y_stem).ok_or("invalid y")?;

    TileCoord::new(source, z, x, y)
}

fn parse_strict_u32(raw: &str) -> Option<u32> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u32>().ok()
}

fn strip_optional_tile_ext(raw: &str) -> Option<&str> {
    if let Some((stem, ext)) = raw.split_once('.') {
        if matches!(ext, "png" | "jpg" | "jpeg") {
            Some(stem)
        } else {
            None
        }
    } else {
        Some(raw)
    }
}

/// Converts fractional Web Mercator tile coordinates `(tx_f, ty_f)` at zoom `z`
/// into WGS84 `(lon, lat)` degrees.
#[inline]
pub fn tile_xy_to_wgs84(z: u32, tx_f: f64, ty_f: f64) -> (f64, f64) {
    let n_tiles = f64::from(1u32 << z);
    let lon = tx_f / n_tiles * 360.0 - 180.0;
    let lat = (std::f64::consts::PI * (1.0 - 2.0 * ty_f / n_tiles))
        .sinh()
        .atan()
        .to_degrees();
    (lon, lat)
}

/// Converts `(lon, lat)` degrees into fractional Web Mercator tile coordinates
/// `(tx_f, ty_f)` at zoom `z`.
#[inline]
pub fn lonlat_to_tile_xy(z: u32, lon: f64, lat: f64) -> (f64, f64) {
    let n_tiles = f64::from(1u32 << z);
    let tx_f = (lon + 180.0) / 360.0 * n_tiles;
    let lat_rad = lat.clamp(-85.05112878, 85.05112878).to_radians();
    let ty_f =
        (1.0 - (lat_rad.tan() + 1.0 / lat_rad.cos()).ln() / std::f64::consts::PI) / 2.0 * n_tiles;
    (tx_f, ty_f)
}

/// Returns `true` when the tile's corners and center all lie strictly outside
/// the GCJ-02 China transform bounds (so zero shift applies).
pub fn is_tile_outside_china(z: u32, tx: u32, ty: u32) -> bool {
    let samples = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0), (0.5, 0.5)];
    for (u, v) in samples {
        let (lon, lat) = tile_xy_to_wgs84(z, f64::from(tx) + u, f64::from(ty) + v);
        if !insar_gis::lbs::is_out_of_china(lon, lat) {
            return false;
        }
    }
    true
}

/// Computes the 5x5 control-point grid (forming 4x4 subgrid cells) mapping
/// normalized output tile position `(u, v)` to fractional GCJ-02 tile coords.
pub fn compute_subgrid_gcj02_nodes(
    z: u32,
    target_tx: u32,
    target_ty: u32,
) -> [[(f64, f64); GCJ02_SUBGRID_DIVISIONS + 1]; GCJ02_SUBGRID_DIVISIONS + 1] {
    let n_tiles = f64::from(1u32 << z);
    let max_coord = (n_tiles - 1e-9).max(0.0);
    let mut nodes = [[(0.0, 0.0); GCJ02_SUBGRID_DIVISIONS + 1]; GCJ02_SUBGRID_DIVISIONS + 1];
    let step = 1.0 / (GCJ02_SUBGRID_DIVISIONS as f64);
    for (row_idx, row) in nodes.iter_mut().enumerate() {
        let v = (row_idx as f64) * step;
        let ty_f = f64::from(target_ty) + v;
        for (col_idx, cell) in row.iter_mut().enumerate() {
            let u = (col_idx as f64) * step;
            let tx_f = f64::from(target_tx) + u;
            let (wgs_lon, wgs_lat) = tile_xy_to_wgs84(z, tx_f, ty_f);
            let (gcj_lon, gcj_lat) = insar_gis::lbs::wgs84_to_gcj02(wgs_lon, wgs_lat);
            let (gx_f, gy_f) = lonlat_to_tile_xy(z, gcj_lon, gcj_lat);
            *cell = (gx_f, gy_f.clamp(0.0, max_coord));
        }
    }
    nodes
}

/// Collects the 1-4 (typically) unique source GCJ-02 tile coordinates covered
/// by the 4x4 subgrid for output WGS84 tile `(z, target_tx, target_ty)`.
pub fn covered_gcj02_source_tiles(z: u32, target_tx: u32, target_ty: u32) -> Vec<(u32, u32)> {
    let n_i64 = 1i64 << z;
    let max_idx = n_i64 - 1;
    let nodes = compute_subgrid_gcj02_nodes(z, target_tx, target_ty);
    let mut set = BTreeSet::new();
    for row in &nodes {
        for &(gx_f, gy_f) in row {
            // Include slight padding (1px at 256px) for bilinear border taps.
            for dx in [-1.0_f64 / 256.0, 0.0, 1.0_f64 / 256.0] {
                for dy in [-1.0_f64 / 256.0, 0.0, 1.0_f64 / 256.0] {
                    let sx = ((gx_f + dx).floor() as i64).rem_euclid(n_i64) as u32;
                    let sy = ((gy_f + dy).floor() as i64).clamp(0, max_idx) as u32;
                    set.insert((sx, sy));
                }
            }
        }
    }
    set.into_iter().collect()
}

/// Resamples covered GCJ-02 source tiles into a single true WGS84 RGBA tile
/// using a 4x4 subgrid of exact `wgs84_to_gcj02` control points and
/// premultiplied-alpha bilinear filtering across tile boundaries.
pub fn resample_gcj02_tile_subgrid_4x4<F>(
    z: u32,
    target_tx: u32,
    target_ty: u32,
    out_size: u32,
    mut get_source_tile: F,
) -> Option<(Vec<u8>, bool)>
where
    F: FnMut(u32, u32) -> Option<DecodedTile>,
{
    if out_size == 0 || z > GCJ02_MAX_ZOOM {
        return None;
    }
    let n_u64 = 1u64 << z;
    let n_i64 = n_u64 as i64;
    let max_idx = n_i64 - 1;
    let nodes = compute_subgrid_gcj02_nodes(z, target_tx, target_ty);

    // Pre-fetch the covered source tiles once into a tiny local map (1-4 tiles).
    let mut local_tiles: HashMap<(u32, u32), DecodedTile> = HashMap::new();
    let mut default_dims: Option<(u32, u32)> = None;
    for (sx, sy) in covered_gcj02_source_tiles(z, target_tx, target_ty) {
        if let Some(tile) = get_source_tile(sx, sy) {
            if tile.width > 0 && tile.height > 0 {
                if default_dims.is_none() {
                    default_dims = Some((tile.width, tile.height));
                }
                local_tiles.insert((sx, sy), tile);
            }
        }
    }
    let (src_w_u32, src_h_u32) = default_dims?;
    let sw = i64::from(src_w_u32);
    let sh = i64::from(src_h_u32);
    let sw_f = src_w_u32 as f64;
    let sh_f = src_h_u32 as f64;
    let ts = out_size as usize;
    let mut out = vec![0u8; ts.checked_mul(ts)?.checked_mul(4)?];
    let mut any_valid = false;
    let mut has_alpha = false;
    let divs_f = GCJ02_SUBGRID_DIVISIONS as f64;

    for py in 0..ts {
        let v = (py as f64 + 0.5) / (ts as f64);
        let gv = v * divs_f;
        let cy = (gv.floor() as usize).min(GCJ02_SUBGRID_DIVISIONS - 1);
        let fv = gv - (cy as f64);

        for px in 0..ts {
            let u = (px as f64 + 0.5) / (ts as f64);
            let gu = u * divs_f;
            let cx = (gu.floor() as usize).min(GCJ02_SUBGRID_DIVISIONS - 1);
            let fu = gu - (cx as f64);

            // Bilinearly interpolate source tile coordinates inside the 4x4 cell.
            let p00 = nodes[cy][cx];
            let p10 = nodes[cy][cx + 1];
            let p01 = nodes[cy + 1][cx];
            let p11 = nodes[cy + 1][cx + 1];

            // Handle horizontal antimeridian wrap inside a subgrid cell cleanly.
            let n_tiles_f = n_u64 as f64;
            let unwrap_x = |base: f64, val: f64| -> f64 {
                let d = val - base;
                if d > n_tiles_f * 0.5 {
                    val - n_tiles_f
                } else if d < -n_tiles_f * 0.5 {
                    val + n_tiles_f
                } else {
                    val
                }
            };
            let x00 = p00.0;
            let x10 = unwrap_x(x00, p10.0);
            let x01 = unwrap_x(x00, p01.0);
            let x11 = unwrap_x(x00, p11.0);

            let gx_f = ((1.0 - fu) * (1.0 - fv) * x00
                + fu * (1.0 - fv) * x10
                + (1.0 - fu) * fv * x01
                + fu * fv * x11)
                .rem_euclid(n_tiles_f);
            let gy_f = (1.0 - fu) * (1.0 - fv) * p00.1
                + fu * (1.0 - fv) * p10.1
                + (1.0 - fu) * fv * p01.1
                + fu * fv * p11.1;

            let global_px = gx_f * sw_f - 0.5;
            let global_py = gy_f * sh_f - 0.5;
            let ix0 = global_px.floor() as i64;
            let iy0 = global_py.floor() as i64;
            let fx = global_px - (ix0 as f64);
            let fy = global_py - (iy0 as f64);

            let taps = [
                (ix0, iy0, (1.0 - fx) * (1.0 - fy)),
                (ix0 + 1, iy0, fx * (1.0 - fy)),
                (ix0, iy0 + 1, (1.0 - fx) * fy),
                (ix0 + 1, iy0 + 1, fx * fy),
            ];

            let mut sum_r = 0.0_f64;
            let mut sum_g = 0.0_f64;
            let mut sum_b = 0.0_f64;
            let mut sum_a = 0.0_f64;
            let mut valid_w = 0.0_f64;

            for (sx_px, sy_px, w) in taps {
                if w <= 0.0 {
                    continue;
                }
                let stx = sx_px.div_euclid(sw).rem_euclid(n_i64) as u32;
                let sty_i = sy_px.div_euclid(sh);
                if sty_i < 0 || sty_i > max_idx {
                    continue;
                }
                let Some(tile) = local_tiles.get(&(stx, sty_i as u32)) else {
                    continue;
                };
                if tile.width != src_w_u32 || tile.height != src_h_u32 {
                    continue;
                }
                let lx = sx_px.rem_euclid(sw) as usize;
                let ly = sy_px.rem_euclid(sh) as usize;
                let idx = (ly * (tile.width as usize) + lx) * 4;
                if idx + 3 >= tile.rgba.len() {
                    continue;
                }
                let r = f64::from(tile.rgba[idx]);
                let g = f64::from(tile.rgba[idx + 1]);
                let b = f64::from(tile.rgba[idx + 2]);
                let a = f64::from(tile.rgba[idx + 3]) / 255.0;
                sum_r += r * a * w;
                sum_g += g * a * w;
                sum_b += b * a * w;
                sum_a += a * w;
                valid_w += w;
            }

            let out_idx = (py * ts + px) * 4;
            if valid_w <= 0.0 {
                has_alpha = true;
                continue;
            }
            any_valid = true;
            let norm_a = (sum_a / valid_w).clamp(0.0, 1.0);
            let out_a = (norm_a * 255.0).round() as u8;
            if out_a < 255 {
                has_alpha = true;
            }
            if sum_a > 1e-6 {
                out[out_idx] = (sum_r / sum_a).round().clamp(0.0, 255.0) as u8;
                out[out_idx + 1] = (sum_g / sum_a).round().clamp(0.0, 255.0) as u8;
                out[out_idx + 2] = (sum_b / sum_a).round().clamp(0.0, 255.0) as u8;
                out[out_idx + 3] = out_a;
            }
        }
    }

    any_valid.then_some((out, has_alpha))
}

/// Bounded in-memory LRU cache keyed by `TileCoord` with both entry-count and
/// total-byte eviction caps.
#[derive(Debug)]
pub struct ByteBoundedLru<K, V> {
    max_entries: usize,
    max_bytes: usize,
    used_bytes: usize,
    order: VecDeque<K>,
    entries: HashMap<K, (V, usize)>,
}

impl<K, V> ByteBoundedLru<K, V>
where
    K: Eq + std::hash::Hash + Copy,
    V: Clone,
{
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            max_entries,
            max_bytes,
            used_bytes: 0,
            order: VecDeque::new(),
            entries: HashMap::new(),
        }
    }

    pub fn get(&mut self, key: &K) -> Option<V> {
        let val = self.entries.get(key)?.0.clone();
        self.touch(key);
        Some(val)
    }

    pub fn insert(&mut self, key: K, value: V, size_bytes: usize) {
        if self.max_entries == 0 || size_bytes > self.max_bytes {
            return;
        }
        if let Some((_, old_size)) = self.entries.remove(&key) {
            self.used_bytes = self.used_bytes.saturating_sub(old_size);
            self.order.retain(|k| k != &key);
        }
        while !self.order.is_empty()
            && (self.entries.len() >= self.max_entries
                || self.used_bytes.saturating_add(size_bytes) > self.max_bytes)
        {
            if let Some(oldest) = self.order.pop_front() {
                if let Some((_, evicted_size)) = self.entries.remove(&oldest) {
                    self.used_bytes = self.used_bytes.saturating_sub(evicted_size);
                }
            }
        }
        self.used_bytes = self.used_bytes.saturating_add(size_bytes);
        self.order.push_back(key);
        self.entries.insert(key, (value, size_bytes));
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    fn touch(&mut self, key: &K) {
        self.order.retain(|k| k != key);
        self.order.push_back(*key);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ProxyConfigKey {
    Direct,
    System,
    Manual(String),
}

impl ProxyConfigKey {
    pub fn from_settings(
        settings: Option<&insar_application_service::ApplicationNetworkSettings>,
    ) -> Self {
        let Some(settings) = settings else {
            return Self::Direct;
        };
        match insar_core::resolve_global_proxy(settings) {
            insar_core::ResolvedProxyPolicy::Direct => Self::Direct,
            insar_core::ResolvedProxyPolicy::System => Self::System,
            insar_core::ResolvedProxyPolicy::Manual(url) => {
                let trimmed = url.trim();
                if trimmed.is_empty() {
                    Self::Direct
                } else {
                    Self::Manual(trimmed.to_owned())
                }
            }
        }
    }
}

struct InFlightSlot {
    done: Mutex<Option<Result<RawTile, &'static str>>>,
    cvar: Condvar,
}

impl InFlightSlot {
    fn new() -> Self {
        Self {
            done: Mutex::new(None),
            cvar: Condvar::new(),
        }
    }

    fn finish(&self, result: Result<RawTile, &'static str>) {
        if let Ok(mut guard) = self.done.lock() {
            if guard.is_none() {
                *guard = Some(result);
            }
            self.cvar.notify_all();
        }
    }

    fn wait(&self) -> Result<RawTile, &'static str> {
        let mut guard = self.done.lock().map_err(|_| "singleflight lock poisoned")?;
        while guard.is_none() {
            guard = self
                .cvar
                .wait(guard)
                .map_err(|_| "singleflight lock poisoned")?;
        }
        guard
            .clone()
            .unwrap_or(Err("singleflight leader finished without result"))
    }
}

struct InFlightGuard<'a> {
    inflight: &'a Mutex<HashMap<TileCoord, Arc<InFlightSlot>>>,
    key: TileCoord,
    slot: Arc<InFlightSlot>,
    completed: bool,
}

impl<'a> InFlightGuard<'a> {
    fn complete(mut self, result: Result<RawTile, &'static str>) {
        self.completed = true;
        if let Ok(mut map) = self.inflight.lock() {
            map.remove(&self.key);
        }
        self.slot.finish(result);
    }
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if !self.completed {
            if let Ok(mut map) = self.inflight.lock() {
                map.remove(&self.key);
            }
            self.slot.finish(Err("upstream tile fetch aborted"));
        }
    }
}

pub struct Gcj02TileCache {
    raw: Mutex<ByteBoundedLru<TileCoord, RawTile>>,
    decoded: Mutex<ByteBoundedLru<TileCoord, DecodedTile>>,
    inflight: Mutex<HashMap<TileCoord, Arc<InFlightSlot>>>,
}

impl Gcj02TileCache {
    pub fn new(
        raw_entries: usize,
        raw_bytes: usize,
        decoded_entries: usize,
        decoded_bytes: usize,
    ) -> Self {
        Self {
            raw: Mutex::new(ByteBoundedLru::new(raw_entries, raw_bytes)),
            decoded: Mutex::new(ByteBoundedLru::new(decoded_entries, decoded_bytes)),
            inflight: Mutex::new(HashMap::new()),
        }
    }

    pub fn default_bounded() -> Self {
        Self::new(
            DEFAULT_RAW_CACHE_ENTRIES,
            DEFAULT_RAW_CACHE_BYTES,
            DEFAULT_DECODED_CACHE_ENTRIES,
            DEFAULT_DECODED_CACHE_BYTES,
        )
    }

    pub fn get_raw(&self, key: &TileCoord) -> Option<RawTile> {
        self.raw.lock().ok()?.get(key)
    }

    pub fn insert_raw(&self, key: TileCoord, tile: RawTile) {
        let size = tile.bytes.len();
        if let Ok(mut cache) = self.raw.lock() {
            cache.insert(key, tile, size);
        }
    }

    /// Returns a cached raw tile or coalesces concurrent cold-cache fetches for
    /// the same `TileCoord` onto a single upstream request.
    pub fn get_or_fetch_raw_singleflight<F>(
        &self,
        key: TileCoord,
        fetch: F,
    ) -> Result<RawTile, &'static str>
    where
        F: FnOnce(TileCoord) -> Result<RawTile, &'static str>,
    {
        if let Some(hit) = self.get_raw(&key) {
            return Ok(hit);
        }

        let (slot, is_leader) = {
            let mut map = self
                .inflight
                .lock()
                .map_err(|_| "singleflight map lock poisoned")?;
            if let Some(hit) = self.get_raw(&key) {
                return Ok(hit);
            }
            if let Some(existing) = map.get(&key) {
                (Arc::clone(existing), false)
            } else {
                let created = Arc::new(InFlightSlot::new());
                map.insert(key, Arc::clone(&created));
                (created, true)
            }
        };

        if !is_leader {
            return slot.wait();
        }

        let guard = InFlightGuard {
            inflight: &self.inflight,
            key,
            slot,
            completed: false,
        };
        let result = fetch(key);
        if let Ok(ref tile) = result {
            self.insert_raw(key, tile.clone());
        }
        guard.complete(result.clone());
        result
    }

    pub fn get_decoded(&self, key: &TileCoord) -> Option<DecodedTile> {
        self.decoded.lock().ok()?.get(key)
    }

    pub fn insert_decoded(&self, key: TileCoord, tile: DecodedTile) {
        let size = tile.rgba.len();
        if let Ok(mut cache) = self.decoded.lock() {
            cache.insert(key, tile, size);
        }
    }
}

/// Pure-Rust RFC 2083 PNG decoder supporting 8-bit non-interlaced Gray (0),
/// RGB (2), Palette (3), Gray+Alpha (4), and RGBA (6) with optional `tRNS`.
/// Zero external crate additions; reuses `flate2::read::ZlibDecoder`.
pub fn decode_png_rgba(bytes: &[u8]) -> Result<DecodedTile, &'static str> {
    if bytes.len() < 8 || &bytes[..8] != PNG_SIGNATURE {
        return Err("invalid PNG signature");
    }
    let mut offset = 8usize;
    let mut width: u32 = 0;
    let mut height: u32 = 0;
    let mut color_type: u8 = 0;
    let mut saw_ihdr = false;
    let mut saw_iend = false;
    let mut palette: Vec<[u8; 3]> = Vec::new();
    let mut trns: Vec<u8> = Vec::new();
    let mut idat: Vec<u8> = Vec::new();

    while offset + 12 <= bytes.len() {
        let len = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let chunk_type = &bytes[offset + 4..offset + 8];
        let data_start = offset + 8;
        let data_end = data_start.checked_add(len).ok_or("PNG chunk overflow")?;
        let crc_end = data_end.checked_add(4).ok_or("PNG CRC overflow")?;
        if crc_end > bytes.len() {
            return Err("truncated PNG chunk");
        }
        let data = &bytes[data_start..data_end];
        match chunk_type {
            b"IHDR" => {
                if saw_ihdr || len != 13 {
                    return Err("invalid PNG IHDR");
                }
                width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                let bit_depth = data[8];
                color_type = data[9];
                let compression = data[10];
                let filter = data[11];
                let interlace = data[12];
                if width == 0
                    || height == 0
                    || width > MAX_DECODED_TILE_DIM
                    || height > MAX_DECODED_TILE_DIM
                {
                    return Err("PNG dimensions out of bounds");
                }
                if compression != 0 || filter != 0 || interlace != 0 {
                    return Err("unsupported PNG encoding");
                }
                if bit_depth != 8 || !matches!(color_type, 0 | 2 | 3 | 4 | 6) {
                    return Err("unsupported PNG bit depth or color type");
                }
                saw_ihdr = true;
            }
            b"PLTE" => {
                if len == 0 || !len.is_multiple_of(3) || len > 768 {
                    return Err("invalid PNG PLTE");
                }
                palette.clear();
                for chunk in data.as_chunks::<3>().0 {
                    palette.push(*chunk);
                }
            }
            b"tRNS" => {
                if len > 256 {
                    return Err("invalid PNG tRNS");
                }
                trns = data.to_vec();
            }
            b"IDAT" => {
                if idat.len().saturating_add(len) > MAX_SOURCE_TILE_BYTES {
                    return Err("PNG IDAT exceeds limit");
                }
                idat.extend_from_slice(data);
            }
            b"IEND" => {
                saw_iend = true;
                break;
            }
            _ => {}
        }
        offset = crc_end;
    }

    if !saw_ihdr || !saw_iend || idat.is_empty() {
        return Err("incomplete PNG stream");
    }
    let bpp: usize = match color_type {
        0 => 1,
        2 => 3,
        3 => 1,
        4 => 2,
        6 => 4,
        _ => return Err("unsupported PNG color type"),
    };
    let stride = (width as usize)
        .checked_mul(bpp)
        .ok_or("PNG stride overflow")?;
    let expected_raw = (stride + 1)
        .checked_mul(height as usize)
        .ok_or("PNG buffer overflow")?;

    let mut decoder = ZlibDecoder::new(idat.as_slice());
    let mut raw = Vec::with_capacity(expected_raw);
    decoder
        .by_ref()
        .take((expected_raw as u64).saturating_add(1))
        .read_to_end(&mut raw)
        .map_err(|_| "corrupt PNG zlib stream")?;
    if raw.len() != expected_raw {
        return Err("PNG decompressed length mismatch");
    }

    // Reconstruct filtered scanlines.
    let mut recon = vec![0u8; stride * (height as usize)];
    for y in 0..(height as usize) {
        let filter = raw[y * (stride + 1)];
        let src = &raw[y * (stride + 1) + 1..(y + 1) * (stride + 1)];
        let row_start = y * stride;
        let prev_row_start = y.saturating_sub(1) * stride;
        for x in 0..stride {
            let a = if x >= bpp {
                recon[row_start + x - bpp]
            } else {
                0
            };
            let b = if y > 0 { recon[prev_row_start + x] } else { 0 };
            let c = if y > 0 && x >= bpp {
                recon[prev_row_start + x - bpp]
            } else {
                0
            };
            let val = match filter {
                0 => src[x],
                1 => src[x].wrapping_add(a),
                2 => src[x].wrapping_add(b),
                3 => src[x].wrapping_add(((u16::from(a) + u16::from(b)) / 2) as u8),
                4 => src[x].wrapping_add(paeth_predictor(a, b, c)),
                _ => return Err("unknown PNG filter type"),
            };
            recon[row_start + x] = val;
        }
    }

    // Convert reconstructed scanlines to tightly packed RGBA.
    let pixels = (width as usize)
        .checked_mul(height as usize)
        .ok_or("PNG pixel count overflow")?;
    let mut rgba = vec![0u8; pixels.checked_mul(4).ok_or("PNG RGBA overflow")?];
    let gray_trns = if color_type == 0 && trns.len() >= 2 {
        Some(u16::from_be_bytes([trns[0], trns[1]]))
    } else {
        None
    };
    let rgb_trns = if color_type == 2 && trns.len() >= 6 {
        Some([trns[1], trns[3], trns[5]])
    } else {
        None
    };

    for i in 0..pixels {
        let out = &mut rgba[i * 4..i * 4 + 4];
        match color_type {
            0 => {
                let g = recon[i];
                let a = if gray_trns == Some(u16::from(g)) {
                    0
                } else {
                    255
                };
                out.copy_from_slice(&[g, g, g, a]);
            }
            2 => {
                let r = recon[i * 3];
                let g = recon[i * 3 + 1];
                let b = recon[i * 3 + 2];
                let a = if rgb_trns == Some([r, g, b]) { 0 } else { 255 };
                out.copy_from_slice(&[r, g, b, a]);
            }
            3 => {
                let idx = recon[i] as usize;
                let rgb = *palette.get(idx).ok_or("PNG palette index out of range")?;
                let a = trns.get(idx).copied().unwrap_or(255);
                out.copy_from_slice(&[rgb[0], rgb[1], rgb[2], a]);
            }
            4 => {
                let g = recon[i * 2];
                let a = recon[i * 2 + 1];
                out.copy_from_slice(&[g, g, g, a]);
            }
            6 => {
                out.copy_from_slice(&recon[i * 4..i * 4 + 4]);
            }
            _ => return Err("unsupported PNG color type"),
        }
    }

    Ok(DecodedTile {
        width,
        height,
        rgba: Arc::new(rgba),
    })
}

#[inline]
fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
    let a = i32::from(a);
    let b = i32::from(b);
    let c = i32::from(c);
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

/// Pure-Rust JPEG decoder (Baseline & Progressive) via `zune-jpeg` with strict
/// dimension bounds and RGBA output. Zero C dependencies.
pub fn decode_jpeg_rgba(bytes: &[u8]) -> Result<DecodedTile, &'static str> {
    if bytes.len() < 2 || &bytes[..2] != JPEG_SIGNATURE {
        return Err("invalid JPEG signature");
    }
    let options = DecoderOptions::default()
        .set_max_width(MAX_DECODED_TILE_DIM as usize)
        .set_max_height(MAX_DECODED_TILE_DIM as usize)
        .jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = JpegDecoder::new_with_options(bytes, options);
    decoder
        .decode_headers()
        .map_err(|_| "invalid or oversized JPEG header")?;
    let info = decoder.info().ok_or("missing JPEG image info")?;
    let width = u32::from(info.width);
    let height = u32::from(info.height);
    if width == 0 || height == 0 || width > MAX_DECODED_TILE_DIM || height > MAX_DECODED_TILE_DIM {
        return Err("JPEG dimensions out of bounds");
    }
    let rgba = decoder.decode().map_err(|_| "corrupt JPEG pixel stream")?;
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or("JPEG RGBA overflow")?;
    if rgba.len() != expected {
        return Err("JPEG decoded length mismatch");
    }
    Ok(DecodedTile {
        width,
        height,
        rgba: Arc::new(rgba),
    })
}

fn decode_tile_bytes(
    raw: &RawTile,
    native_engine: Option<&insar_gis::LazyNativeGisEngine>,
) -> Result<DecodedTile, &'static str> {
    if raw.bytes.len() >= 8 && &raw.bytes[..8] == PNG_SIGNATURE {
        return decode_png_rgba(&raw.bytes);
    }
    if raw.bytes.len() >= 2 && &raw.bytes[..2] == JPEG_SIGNATURE {
        return decode_jpeg_rgba(&raw.bytes);
    }
    let Some(engine) = native_engine else {
        return Err("unsupported or unrecognized tile image format");
    };
    let (w, h, buf) = engine
        .decode_xyz_tile_rgba_bytes_reserved(&raw.bytes)
        .map_err(|_| "native tile decoder failed")?;
    if w == 0 || h == 0 || w > MAX_DECODED_TILE_DIM || h > MAX_DECODED_TILE_DIM {
        return Err("decoded tile dimensions out of bounds");
    }
    Ok(DecodedTile {
        width: w,
        height: h,
        rgba: Arc::new(buf.as_ref().to_vec()),
    })
}

fn build_http_client_for_proxy(
    proxy_key: &ProxyConfigKey,
) -> Result<reqwest::blocking::Client, &'static str> {
    let mut builder = reqwest::blocking::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .user_agent(PROTOCOL_USER_AGENT);
    match proxy_key {
        ProxyConfigKey::Direct => {
            builder = builder.no_proxy();
        }
        ProxyConfigKey::System => {
            // Default reqwest behavior honors OS/environment proxy settings.
        }
        ProxyConfigKey::Manual(url) => {
            let proxy = reqwest::Proxy::all(url).map_err(|_| "invalid manual proxy URL")?;
            builder = builder.proxy(proxy);
        }
    }
    builder
        .build()
        .map_err(|_| "failed to initialize HTTP client")
}

fn cached_http_client(
    proxy_key: &ProxyConfigKey,
) -> Result<reqwest::blocking::Client, &'static str> {
    static CLIENTS: OnceLock<Mutex<HashMap<ProxyConfigKey, reqwest::blocking::Client>>> =
        OnceLock::new();
    let map = CLIENTS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = map.lock() {
        if let Some(client) = guard.get(proxy_key) {
            return Ok(client.clone());
        }
    }
    let client = build_http_client_for_proxy(proxy_key)?;
    if let Ok(mut guard) = map.lock() {
        if guard.len() >= MAX_CACHED_HTTP_CLIENTS {
            guard.clear();
        }
        guard.insert(proxy_key.clone(), client.clone());
    }
    Ok(client)
}

fn fetch_source_tile_blocking(
    coord: TileCoord,
    proxy_key: &ProxyConfigKey,
) -> Result<RawTile, &'static str> {
    let client = cached_http_client(proxy_key)?;

    let url = coord.source.upstream_url(coord.z, coord.x, coord.y);
    let resp = client
        .get(&url)
        .header(reqwest::header::REFERER, AUTONAVI_REFERER)
        .send()
        .map_err(|_| "upstream tile request failed")?;
    if !resp.status().is_success() {
        return Err("upstream tile returned non-success status");
    }
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(';').next().unwrap_or(s).trim().to_ascii_lowercase())
        .unwrap_or_else(|| coord.source.default_content_type().to_owned());
    if !content_type.starts_with("image/") {
        return Err("upstream tile content-type is not an image");
    }
    let mut body = Vec::new();
    resp.take((MAX_SOURCE_TILE_BYTES as u64).saturating_add(1))
        .read_to_end(&mut body)
        .map_err(|_| "failed to read upstream tile body")?;
    if body.is_empty() || body.len() > MAX_SOURCE_TILE_BYTES {
        return Err("upstream tile size out of bounds");
    }
    Ok(RawTile {
        bytes: Arc::new(body),
        content_type,
    })
}

/// Core testable handler for a `gcj02://` tile request.
pub fn resolve_gcj02_tile_request<F>(
    method: &str,
    uri: &str,
    cache: &Gcj02TileCache,
    native_engine: Option<&insar_gis::LazyNativeGisEngine>,
    fetch_raw: F,
) -> ProtocolTileResponse
where
    F: FnMut(TileCoord) -> Result<RawTile, &'static str>,
{
    if method.eq_ignore_ascii_case("OPTIONS") {
        return ProtocolTileResponse::cors_preflight();
    }
    if !method.eq_ignore_ascii_case("GET") {
        return ProtocolTileResponse::error(
            StatusCode::METHOD_NOT_ALLOWED,
            "method not allowed",
            "method-not-allowed",
        );
    }
    let coord = match parse_gcj02_tile_uri(uri) {
        Ok(c) => c,
        Err(msg) => {
            return ProtocolTileResponse::error(StatusCode::BAD_REQUEST, msg, "invalid-request");
        }
    };

    let fetch_cell = std::cell::RefCell::new(fetch_raw);

    // z <= 8: pass through source GCJ-02 tile directly with zero resampling.
    if coord.z <= GCJ02_PASSTHROUGH_MAX_ZOOM {
        return match cache.get_or_fetch_raw_singleflight(coord, |k| (fetch_cell.borrow_mut())(k)) {
            Ok(raw) => ProtocolTileResponse {
                status: StatusCode::OK,
                content_type: raw.content_type,
                body: (*raw.bytes).clone(),
                cache_control: "public, max-age=86400",
                gcj02_status: "passthrough-low-zoom",
            },
            Err(msg) => ProtocolTileResponse::error(StatusCode::BAD_GATEWAY, msg, "upstream-error"),
        };
    }

    // z >= 9 outside China bounds: GCJ-02 equals WGS84 identically.
    if is_tile_outside_china(coord.z, coord.x, coord.y) {
        return match cache.get_or_fetch_raw_singleflight(coord, |k| (fetch_cell.borrow_mut())(k)) {
            Ok(raw) => ProtocolTileResponse {
                status: StatusCode::OK,
                content_type: raw.content_type,
                body: (*raw.bytes).clone(),
                cache_control: "public, max-age=86400",
                gcj02_status: "passthrough-outside-china",
            },
            Err(msg) => ProtocolTileResponse::error(StatusCode::BAD_GATEWAY, msg, "upstream-error"),
        };
    }

    // z >= 9 inside China: 4x4 subgrid bilinear resampling across 1-4 cached tiles.
    let mut decode_failed = false;
    let mut fetch_failed = false;
    let warped = resample_gcj02_tile_subgrid_4x4(
        coord.z,
        coord.x,
        coord.y,
        GCJ02_OUTPUT_TILE_SIZE,
        |sx, sy| {
            let src_coord = TileCoord::new(coord.source, coord.z, sx, sy).ok()?;
            if let Some(decoded) = cache.get_decoded(&src_coord) {
                return Some(decoded);
            }
            let raw = match cache
                .get_or_fetch_raw_singleflight(src_coord, |k| (fetch_cell.borrow_mut())(k))
            {
                Ok(r) => r,
                Err(_) => {
                    fetch_failed = true;
                    return None;
                }
            };
            let decoded = match decode_tile_bytes(&raw, native_engine) {
                Ok(d) => d,
                Err(_) => {
                    decode_failed = true;
                    return None;
                }
            };
            cache.insert_decoded(src_coord, decoded.clone());
            Some(decoded)
        },
    );

    if decode_failed {
        // Never silently return unrectified, corrupt, or partially missing tiles as HTTP 200.
        ProtocolTileResponse::error(
            StatusCode::BAD_GATEWAY,
            "failed to decode GCJ-02 source tile",
            "decode-error",
        )
    } else if fetch_failed {
        // Never cache a partially missing tile as HTTP 200 when any required source tile fails.
        ProtocolTileResponse::error(
            StatusCode::BAD_GATEWAY,
            "failed to fetch GCJ-02 source tiles",
            "upstream-error",
        )
    } else if let Some((rgba, has_alpha)) = warped {
        match insar_gis::encode_rgba_png_bytes(
            GCJ02_OUTPUT_TILE_SIZE,
            GCJ02_OUTPUT_TILE_SIZE,
            &rgba,
            has_alpha,
        ) {
            Ok(png_bytes) => ProtocolTileResponse {
                status: StatusCode::OK,
                content_type: "image/png".to_owned(),
                body: png_bytes,
                cache_control: "public, max-age=86400",
                gcj02_status: "resampled-4x4",
            },
            Err(_) => ProtocolTileResponse::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to encode resampled PNG tile",
                "encode-error",
            ),
        }
    } else {
        ProtocolTileResponse::error(
            StatusCode::NOT_FOUND,
            "no GCJ-02 source tiles available",
            "empty",
        )
    }
}

fn shared_tile_cache() -> &'static Arc<Gcj02TileCache> {
    static CACHE: OnceLock<Arc<Gcj02TileCache>> = OnceLock::new();
    CACHE.get_or_init(|| Arc::new(Gcj02TileCache::default_bounded()))
}

/// Tauri asynchronous URI scheme handler registered under `"gcj02"`.
pub fn handle_tauri_request<R: tauri::Runtime>(
    ctx: UriSchemeContext<'_, R>,
    request: Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let method = request.method().as_str().to_owned();
    let uri = request.uri().to_string();
    let cache = Arc::clone(shared_tile_cache());
    let app_state = ctx
        .app_handle()
        .try_state::<crate::application::ApplicationServiceState>();
    let native_engine = app_state
        .as_ref()
        .and_then(|state| state.native_gis_engine());
    let proxy_key = ProxyConfigKey::from_settings(
        app_state
            .as_ref()
            .and_then(|state| state.get_network_settings().ok())
            .as_ref(),
    );

    tauri::async_runtime::spawn_blocking(move || {
        let response =
            resolve_gcj02_tile_request(&method, &uri, &cache, native_engine.as_ref(), |coord| {
                fetch_source_tile_blocking(coord, &proxy_key)
            });
        responder.respond(response.into_http_response());
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn make_solid_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut buf = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            buf.extend_from_slice(&rgba);
        }
        insar_gis::encode_rgba_png_bytes(w, h, &buf, rgba[3] < 255).expect("encode test png")
    }

    fn make_raw_png(bytes: Vec<u8>) -> RawTile {
        RawTile {
            bytes: Arc::new(bytes),
            content_type: "image/png".to_owned(),
        }
    }

    fn encode_custom_png(
        w: u32,
        h: u32,
        color_type: u8,
        plte: Option<&[[u8; 3]]>,
        trns: Option<&[u8]>,
        raw_scanlines: &[u8],
    ) -> Vec<u8> {
        use flate2::write::ZlibEncoder;
        use flate2::Compression;
        use std::io::Write;

        fn crc32(bytes: &[u8]) -> u32 {
            let mut crc: u32 = 0xffff_ffff;
            for &b in bytes {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xedb8_8320 & mask);
                }
            }
            !crc
        }
        fn push_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(chunk_type);
            out.extend_from_slice(data);
            let mut crc_buf = Vec::with_capacity(4 + data.len());
            crc_buf.extend_from_slice(chunk_type);
            crc_buf.extend_from_slice(data);
            out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
        }

        let mut out = PNG_SIGNATURE.to_vec();
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, color_type, 0, 0, 0]);
        push_chunk(&mut out, b"IHDR", &ihdr);
        if let Some(p) = plte {
            let mut data = Vec::with_capacity(p.len() * 3);
            for rgb in p {
                data.extend_from_slice(rgb);
            }
            push_chunk(&mut out, b"PLTE", &data);
        }
        if let Some(t) = trns {
            push_chunk(&mut out, b"tRNS", t);
        }
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(raw_scanlines).unwrap();
        let idat = encoder.finish().unwrap();
        push_chunk(&mut out, b"IDAT", &idat);
        push_chunk(&mut out, b"IEND", &[]);
        out
    }

    #[test]
    fn parse_accepts_valid_macos_and_windows_uris_and_rejects_invalid_inputs() {
        assert_eq!(
            parse_gcj02_tile_uri("gcj02://localhost/gaodeMap/12/3368/1650").unwrap(),
            TileCoord::new(Gcj02Source::GaodeMap, 12, 3368, 1650).unwrap()
        );
        assert_eq!(
            parse_gcj02_tile_uri("http://gcj02.localhost/gaodeSatellite/10/842/412.jpg").unwrap(),
            TileCoord::new(Gcj02Source::GaodeSatellite, 10, 842, 412).unwrap()
        );
        assert_eq!(
            parse_gcj02_tile_uri("gcj02://localhost/gaodeMap/8/200/100.png").unwrap(),
            TileCoord::new(Gcj02Source::GaodeMap, 8, 200, 100).unwrap()
        );

        let rejected = [
            "gcj02://evil.example/gaodeMap/8/0/0",
            "http://evil.localhost/gaodeMap/8/0/0",
            "gcj02://localhost/osm/8/0/0",
            "gcj02://localhost/gaodeMap/19/0/0",
            "gcj02://localhost/gaodeMap/2/4/0",
            "gcj02://localhost/gaodeMap/2/0/4",
            "gcj02://localhost/gaodeMap/2/-1/0",
            "gcj02://localhost/gaodeMap/2/+1/0",
            "gcj02://localhost/gaodeMap/2/0/0?foo=bar",
            "gcj02://localhost/gaodeMap/2/0/0#frag",
            "gcj02://localhost/gaodeMap/2/0/0.svg",
            "gcj02://localhost/gaodeMap/2/0/0/extra",
            "gcj02://localhost/gaodeMap/2/0",
            "file:///etc/passwd",
        ];
        for uri in rejected {
            assert!(
                parse_gcj02_tile_uri(uri).is_err(),
                "expected URI to be rejected: {uri}"
            );
        }
    }

    #[test]
    fn options_and_non_get_methods_are_handled_without_fetching() {
        let cache = Gcj02TileCache::default_bounded();
        let fetches = Cell::new(0usize);
        let preflight = resolve_gcj02_tile_request(
            "OPTIONS",
            "gcj02://localhost/gaodeMap/12/3368/1650",
            &cache,
            None,
            |_| {
                fetches.set(fetches.get() + 1);
                Err("must not fetch")
            },
        );
        assert_eq!(preflight.status, StatusCode::NO_CONTENT);
        assert_eq!(fetches.get(), 0);

        let post = resolve_gcj02_tile_request(
            "POST",
            "gcj02://localhost/gaodeMap/12/3368/1650",
            &cache,
            None,
            |_| {
                fetches.set(fetches.get() + 1);
                Err("must not fetch")
            },
        );
        assert_eq!(post.status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(fetches.get(), 0);
    }

    #[test]
    fn zoom_lte_8_passes_through_bytes_without_resampling_and_uses_lru_cache() {
        let cache = Gcj02TileCache::default_bounded();
        let sentinel = b"RAW_TILE_PAYLOAD_PASSTHROUGH".to_vec();
        let fetches = Cell::new(0usize);

        let r1 = resolve_gcj02_tile_request(
            "GET",
            "gcj02://localhost/gaodeMap/8/210/103",
            &cache,
            None,
            |_| {
                fetches.set(fetches.get() + 1);
                Ok(RawTile {
                    bytes: Arc::new(sentinel.clone()),
                    content_type: "image/png".to_owned(),
                })
            },
        );
        assert_eq!(r1.status, StatusCode::OK);
        assert_eq!(r1.gcj02_status, "passthrough-low-zoom");
        assert_eq!(r1.body, sentinel);
        assert_eq!(fetches.get(), 1);

        let r2 = resolve_gcj02_tile_request(
            "GET",
            "gcj02://localhost/gaodeMap/8/210/103",
            &cache,
            None,
            |_| {
                fetches.set(fetches.get() + 1);
                Err("should hit cache")
            },
        );
        assert_eq!(r2.status, StatusCode::OK);
        assert_eq!(r2.body, sentinel);
        assert_eq!(fetches.get(), 1);
    }

    #[test]
    fn zoom_gte_9_outside_china_passes_through_without_resampling() {
        let cache = Gcj02TileCache::default_bounded();
        // London at z=12
        let (tx_f, ty_f) = lonlat_to_tile_xy(12, -0.12, 51.5);
        let uri = format!(
            "gcj02://localhost/gaodeMap/12/{}/{}",
            tx_f.floor() as u32,
            ty_f.floor() as u32
        );
        let sentinel = b"LONDON_RAW".to_vec();
        let resp = resolve_gcj02_tile_request("GET", &uri, &cache, None, |_| {
            Ok(RawTile {
                bytes: Arc::new(sentinel.clone()),
                content_type: "image/png".to_owned(),
            })
        });
        assert_eq!(resp.status, StatusCode::OK);
        assert_eq!(resp.gcj02_status, "passthrough-outside-china");
        assert_eq!(resp.body, sentinel);
    }

    #[test]
    fn subgrid_4x4_resampling_aligns_landmark_within_one_pixel_and_has_zero_seam() {
        // Hefei, China (strong non-zero GCJ-02 shift ~500m).
        let z = 14u32;
        let landmark_wgs_lon = 117.227239_f64;
        let landmark_wgs_lat = 31.820586_f64;
        let (wgs_tx_f, wgs_ty_f) = lonlat_to_tile_xy(z, landmark_wgs_lon, landmark_wgs_lat);
        let target_tx = wgs_tx_f.floor() as u32;
        let target_ty = wgs_ty_f.floor() as u32;
        let expected_px = ((wgs_tx_f - f64::from(target_tx)) * 256.0).floor() as i32;
        let expected_py = ((wgs_ty_f - f64::from(target_ty)) * 256.0).floor() as i32;

        // Place a bright red marker at the landmark's GCJ-02 location.
        let (gcj_lon, gcj_lat) = insar_gis::lbs::wgs84_to_gcj02(landmark_wgs_lon, landmark_wgs_lat);
        let (gcj_tx_f, gcj_ty_f) = lonlat_to_tile_xy(z, gcj_lon, gcj_lat);
        let marker_tx = gcj_tx_f.floor() as u32;
        let marker_ty = gcj_ty_f.floor() as u32;
        let marker_px = ((gcj_tx_f - f64::from(marker_tx)) * 256.0).floor() as i32;
        let marker_py = ((gcj_ty_f - f64::from(marker_ty)) * 256.0).floor() as i32;

        let covered = covered_gcj02_source_tiles(z, target_tx, target_ty);
        assert!(
            (1..=4).contains(&covered.len()),
            "expected 1..=4 covered tiles, got {}",
            covered.len()
        );

        let cache = Gcj02TileCache::default_bounded();
        let uri = format!("gcj02://localhost/gaodeMap/{z}/{target_tx}/{target_ty}");
        let resp = resolve_gcj02_tile_request("GET", &uri, &cache, None, |coord| {
            let mut rgba = vec![0u8; 256 * 256 * 4];
            for px in rgba.as_chunks_mut::<4>().0 {
                px.copy_from_slice(&[10, 20, 30, 255]);
            }
            if coord.x == marker_tx && coord.y == marker_ty {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        let mx = marker_px + dx;
                        let my = marker_py + dy;
                        if (0..256).contains(&mx) && (0..256).contains(&my) {
                            let idx = ((my as usize) * 256 + (mx as usize)) * 4;
                            rgba[idx..idx + 4].copy_from_slice(&[255, 0, 0, 255]);
                        }
                    }
                }
            }
            let png = insar_gis::encode_rgba_png_bytes(256, 256, &rgba, false).unwrap();
            Ok(make_raw_png(png))
        });

        assert_eq!(resp.status, StatusCode::OK);
        assert_eq!(resp.gcj02_status, "resampled-4x4");
        assert_eq!(resp.content_type, "image/png");

        let decoded = decode_png_rgba(&resp.body).expect("decode resampled PNG");
        assert_eq!(decoded.width, 256);
        assert_eq!(decoded.height, 256);

        let mut best_x = 0i32;
        let mut best_y = 0i32;
        let mut best_r = -1i32;
        for y in 0..256i32 {
            for x in 0..256i32 {
                let idx = ((y as usize) * 256 + (x as usize)) * 4;
                let r = i32::from(decoded.rgba[idx]) - i32::from(decoded.rgba[idx + 2]);
                if r > best_r {
                    best_r = r;
                    best_x = x;
                    best_y = y;
                }
            }
        }
        assert!(
            best_r > 150,
            "expected strong red marker, got delta {best_r}"
        );
        assert!(
            (best_x - expected_px).abs() <= 1 && (best_y - expected_py).abs() <= 1,
            "marker at ({best_x},{best_y}) drifted from expected ({expected_px},{expected_py})"
        );

        // Verify zero-seam boundary node identity with eastern neighbor tile.
        let left_nodes = compute_subgrid_gcj02_nodes(z, target_tx, target_ty);
        let right_nodes = compute_subgrid_gcj02_nodes(z, target_tx + 1, target_ty);
        for row in 0..=GCJ02_SUBGRID_DIVISIONS {
            let l = left_nodes[row][GCJ02_SUBGRID_DIVISIONS];
            let r = right_nodes[row][0];
            assert!(
                (l.0 - r.0).abs() < 1e-12 && (l.1 - r.1).abs() < 1e-12,
                "boundary seam mismatch at row {row}: left={l:?} right={r:?}"
            );
        }
    }

    /// Minimal ITU-T T.81 baseline YCbCr 4:4:4 JPEG encoder (test-only) with
    /// unit quantization so `zune-jpeg` decodes exact pixel landmarks.
    fn encode_test_jpeg_256_rgb(rgb: &[u8]) -> Vec<u8> {
        const W: usize = 256;
        const H: usize = 256;
        assert_eq!(rgb.len(), W * H * 3);

        // Zigzag order mapping matrix index -> scan index.
        const ZIGZAG: [usize; 64] = [
            0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34,
            27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37,
            44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
        ];

        // Standard luminance/chrominance DC Huffman codes (bits len 1..=16, vals 0..=11).
        const DC_BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
        const DC_VALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
        // Minimal AC Huffman table covering EOB (0x00), ZRL (0xF0), and magnitude categories 1..=11 for run=0..=15.
        // Build canonical table with code lengths <= 16 directly from Annex K standard DC+AC luminance tables.
        const AC_BITS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d];
        const AC_VALS: [u8; 162] = [
            0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51,
            0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1,
            0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18,
            0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39,
            0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57,
            0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75,
            0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92,
            0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7,
            0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
            0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8,
            0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2,
            0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
        ];

        fn build_huff_map(bits: &[u8; 16], vals: &[u8]) -> [(u16, u8); 256] {
            let mut map = [(0u16, 0u8); 256];
            let mut code: u16 = 0;
            let mut idx = 0usize;
            for (len_idx, &count) in bits.iter().enumerate() {
                let len = (len_idx + 1) as u8;
                for _ in 0..count {
                    map[vals[idx] as usize] = (code, len);
                    idx += 1;
                    code += 1;
                }
                code <<= 1;
            }
            map
        }

        struct BitWriter {
            buf: Vec<u8>,
            cur: u32,
            nbits: u8,
        }
        impl BitWriter {
            fn write(&mut self, val: u16, nbits: u8) {
                if nbits == 0 {
                    return;
                }
                self.cur = (self.cur << nbits) | u32::from(val);
                self.nbits += nbits;
                while self.nbits >= 8 {
                    self.nbits -= 8;
                    let byte = ((self.cur >> self.nbits) & 0xff) as u8;
                    self.buf.push(byte);
                    if byte == 0xff {
                        self.buf.push(0x00);
                    }
                }
            }
            fn flush(&mut self) {
                if self.nbits > 0 {
                    let pad = 8 - self.nbits;
                    self.write((1u16 << pad) - 1, pad);
                }
            }
        }

        fn vli(val: i32) -> (u8, u16) {
            if val == 0 {
                return (0, 0);
            }
            let mag = val.unsigned_abs();
            let bits = (32 - mag.leading_zeros()) as u8;
            let code = if val > 0 {
                mag as u16
            } else {
                ((1u32 << bits) - 1 - mag) as u16
            };
            (bits, code)
        }

        fn dct_8x8(block: &[f64; 64]) -> [i32; 64] {
            const C_FACTOR: f64 = std::f64::consts::FRAC_1_SQRT_2;
            let pi_16 = std::f64::consts::PI / 16.0;
            // Separable 1D DCT on rows then columns.
            let mut tmp = [0.0f64; 64];
            for y in 0..8 {
                for u in 0..8 {
                    let cu = if u == 0 { C_FACTOR } else { 1.0 };
                    let mut sum = 0.0;
                    for x in 0..8 {
                        sum += block[y * 8 + x] * (((2 * x + 1) * u) as f64 * pi_16).cos();
                    }
                    tmp[y * 8 + u] = 0.5 * cu * sum;
                }
            }
            let mut out = [0i32; 64];
            for v in 0..8 {
                let cv = if v == 0 { C_FACTOR } else { 1.0 };
                for u in 0..8 {
                    let mut sum = 0.0;
                    for y in 0..8 {
                        sum += tmp[y * 8 + u] * (((2 * y + 1) * v) as f64 * pi_16).cos();
                    }
                    out[v * 8 + u] = (0.5 * cv * sum).round().clamp(-2047.0, 2047.0) as i32;
                }
            }
            out
        }

        fn write_block(
            bw: &mut BitWriter,
            coeffs: &[i32; 64],
            prev_dc: &mut i32,
            dc_map: &[(u16, u8); 256],
            ac_map: &[(u16, u8); 256],
        ) {
            let dc = coeffs[ZIGZAG[0]];
            let diff = dc - *prev_dc;
            *prev_dc = dc;
            let (dc_cat, dc_bits) = vli(diff);
            let (hc, hl) = dc_map[dc_cat as usize];
            bw.write(hc, hl);
            bw.write(dc_bits, dc_cat);

            let mut last_nz = 0usize;
            for k in (1..64).rev() {
                if coeffs[ZIGZAG[k]] != 0 {
                    last_nz = k;
                    break;
                }
            }
            let mut zeros = 0usize;
            for &zz in &ZIGZAG[1..=last_nz] {
                let val = coeffs[zz];
                if val == 0 {
                    zeros += 1;
                    if zeros == 16 {
                        let (hc, hl) = ac_map[0xf0];
                        bw.write(hc, hl);
                        zeros = 0;
                    }
                } else {
                    let (cat, bits) = vli(val);
                    let sym = (zeros << 4) | (cat as usize);
                    let (hc, hl) = ac_map[sym];
                    bw.write(hc, hl);
                    bw.write(bits, cat);
                    zeros = 0;
                }
            }
            if last_nz < 63 {
                let (hc, hl) = ac_map[0x00];
                bw.write(hc, hl);
            }
        }

        let dc_map = build_huff_map(&DC_BITS, &DC_VALS);
        let ac_map = build_huff_map(&AC_BITS, &AC_VALS);

        let mut out = vec![0xFF, 0xD8]; // SOI
                                        // DQT (quant = 1 for all 64 entries -> near-lossless pixel accuracy)
        out.extend_from_slice(&[0xFF, 0xDB, 0x00, 67, 0x00]);
        out.extend_from_slice(&[1u8; 64]);
        // SOF0: 8-bit, 256x256, 3 components, 1x1 sampling (4:4:4)
        out.extend_from_slice(&[
            0xFF, 0xC0, 0x00, 17, 8, 1, 0, 1, 0, 3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0,
        ]);
        // DHT DC table 0
        out.extend_from_slice(&[0xFF, 0xC4, 0x00, 31, 0x00]);
        out.extend_from_slice(&DC_BITS);
        out.extend_from_slice(&DC_VALS);
        // DHT AC table 0
        out.extend_from_slice(&[0xFF, 0xC4, 0x00, 181, 0x10]);
        out.extend_from_slice(&AC_BITS);
        out.extend_from_slice(&AC_VALS);
        // SOS
        out.extend_from_slice(&[0xFF, 0xDA, 0x00, 12, 3, 1, 0x00, 2, 0x00, 3, 0x00, 0, 63, 0]);

        let mut bw = BitWriter {
            buf: Vec::new(),
            cur: 0,
            nbits: 0,
        };
        let mut prev_dc = [0i32; 3];
        for by in 0..(H / 8) {
            for bx in 0..(W / 8) {
                let mut y_blk = [0.0f64; 64];
                let mut cb_blk = [0.0f64; 64];
                let mut cr_blk = [0.0f64; 64];
                for dy in 0..8 {
                    for dx in 0..8 {
                        let idx = ((by * 8 + dy) * W + (bx * 8 + dx)) * 3;
                        let r = f64::from(rgb[idx]);
                        let g = f64::from(rgb[idx + 1]);
                        let b = f64::from(rgb[idx + 2]);
                        let p = dy * 8 + dx;
                        y_blk[p] = 0.299 * r + 0.587 * g + 0.114 * b - 128.0;
                        cb_blk[p] = -0.168736 * r - 0.331264 * g + 0.5 * b;
                        cr_blk[p] = 0.5 * r - 0.418688 * g - 0.081312 * b;
                    }
                }
                let cy = dct_8x8(&y_blk);
                let ccb = dct_8x8(&cb_blk);
                let ccr = dct_8x8(&cr_blk);
                write_block(&mut bw, &cy, &mut prev_dc[0], &dc_map, &ac_map);
                write_block(&mut bw, &ccb, &mut prev_dc[1], &dc_map, &ac_map);
                write_block(&mut bw, &ccr, &mut prev_dc[2], &dc_map, &ac_map);
            }
        }
        bw.flush();
        out.extend_from_slice(&bw.buf);
        out.extend_from_slice(&[0xFF, 0xD9]); // EOI
        out
    }

    #[test]
    fn zoom_gte_9_jpeg_without_native_decoder_resamples_within_one_pixel() {
        let z = 14u32;
        let landmark_wgs_lon = 117.227239_f64;
        let landmark_wgs_lat = 31.820586_f64;
        let (wgs_tx_f, wgs_ty_f) = lonlat_to_tile_xy(z, landmark_wgs_lon, landmark_wgs_lat);
        let target_tx = wgs_tx_f.floor() as u32;
        let target_ty = wgs_ty_f.floor() as u32;
        let expected_px = ((wgs_tx_f - f64::from(target_tx)) * 256.0).floor() as i32;
        let expected_py = ((wgs_ty_f - f64::from(target_ty)) * 256.0).floor() as i32;

        let (gcj_lon, gcj_lat) = insar_gis::lbs::wgs84_to_gcj02(landmark_wgs_lon, landmark_wgs_lat);
        let (gcj_tx_f, gcj_ty_f) = lonlat_to_tile_xy(z, gcj_lon, gcj_lat);
        let marker_tx = gcj_tx_f.floor() as u32;
        let marker_ty = gcj_ty_f.floor() as u32;
        let marker_px = ((gcj_tx_f - f64::from(marker_tx)) * 256.0).floor() as i32;
        let marker_py = ((gcj_ty_f - f64::from(marker_ty)) * 256.0).floor() as i32;

        let cache = Gcj02TileCache::default_bounded();
        let uri = format!("gcj02://localhost/gaodeSatellite/{z}/{target_tx}/{target_ty}");
        let resp = resolve_gcj02_tile_request("GET", &uri, &cache, None, |coord| {
            let mut rgb = vec![0u8; 256 * 256 * 3];
            for px in rgb.as_chunks_mut::<3>().0 {
                px.copy_from_slice(&[12, 24, 36]);
            }
            if coord.x == marker_tx && coord.y == marker_ty {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        let mx = marker_px + dx;
                        let my = marker_py + dy;
                        if (0..256).contains(&mx) && (0..256).contains(&my) {
                            let idx = ((my as usize) * 256 + (mx as usize)) * 3;
                            rgb[idx..idx + 3].copy_from_slice(&[255, 0, 0]);
                        }
                    }
                }
            }
            let jpg = encode_test_jpeg_256_rgb(&rgb);
            Ok(RawTile {
                bytes: Arc::new(jpg),
                content_type: "image/jpeg".to_owned(),
            })
        });

        assert_eq!(resp.status, StatusCode::OK);
        assert_eq!(resp.gcj02_status, "resampled-4x4");
        assert_eq!(resp.content_type, "image/png");

        let decoded = decode_png_rgba(&resp.body).expect("decode resampled PNG from JPEG");
        let mut best_x = 0i32;
        let mut best_y = 0i32;
        let mut best_r = -1i32;
        for y in 0..256i32 {
            for x in 0..256i32 {
                let idx = ((y as usize) * 256 + (x as usize)) * 4;
                let r = i32::from(decoded.rgba[idx]) - i32::from(decoded.rgba[idx + 2]);
                if r > best_r {
                    best_r = r;
                    best_x = x;
                    best_y = y;
                }
            }
        }
        assert!(
            best_r > 150,
            "expected strong red JPEG marker, got {best_r}"
        );
        assert!(
            (best_x - expected_px).abs() <= 1 && (best_y - expected_py).abs() <= 1,
            "JPEG marker at ({best_x},{best_y}) drifted from expected ({expected_px},{expected_py})"
        );
    }

    #[test]
    fn zoom_gte_9_corrupt_or_unknown_bytes_return_502_bad_gateway() {
        let (tx_f, ty_f) = lonlat_to_tile_xy(12, 116.4, 39.9);
        let uri = format!(
            "gcj02://localhost/gaodeSatellite/12/{}/{}",
            tx_f.floor() as u32,
            ty_f.floor() as u32
        );
        for bad_bytes in [
            vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10], // truncated JPEG
            b"not-an-image-at-all".to_vec(),          // unrecognized bytes
        ] {
            let cache = Gcj02TileCache::default_bounded();
            let resp = resolve_gcj02_tile_request("GET", &uri, &cache, None, |_| {
                Ok(RawTile {
                    bytes: Arc::new(bad_bytes.clone()),
                    content_type: "image/jpeg".to_owned(),
                })
            });
            assert_eq!(resp.status, StatusCode::BAD_GATEWAY);
            assert_eq!(resp.gcj02_status, "decode-error");
            assert_eq!(resp.cache_control, "no-store");
        }
    }

    #[test]
    fn zoom_gte_9_partial_source_failure_returns_uncacheable_502_and_recovers_on_retry() {
        // Choose a tile inside China (Hefei) whose 4x4 subgrid requires >= 2 source tiles.
        let z = 14u32;
        let (wgs_tx_f, wgs_ty_f) = lonlat_to_tile_xy(z, 117.227239, 31.820586);
        let target_tx = wgs_tx_f.floor() as u32;
        let target_ty = wgs_ty_f.floor() as u32;
        let covered = covered_gcj02_source_tiles(z, target_tx, target_ty);
        assert!(
            covered.len() >= 2,
            "expected multi-tile coverage, got {}",
            covered.len()
        );
        let failing_tile = covered[covered.len() - 1];
        let uri = format!("gcj02://localhost/gaodeMap/{z}/{target_tx}/{target_ty}");
        let solid_png = make_solid_png(256, 256, [10, 20, 30, 255]);
        let cache = Gcj02TileCache::default_bounded();
        let failed_attempts = Cell::new(0usize);

        // First request: 1 of the required source tiles fails to fetch.
        let first = resolve_gcj02_tile_request("GET", &uri, &cache, None, |coord| {
            if (coord.x, coord.y) == failing_tile {
                failed_attempts.set(failed_attempts.get() + 1);
                return Err("transient upstream error");
            }
            Ok(make_raw_png(solid_png.clone()))
        });
        assert_eq!(first.status, StatusCode::BAD_GATEWAY);
        assert_eq!(first.gcj02_status, "upstream-error");
        assert_eq!(first.cache_control, "no-store");
        assert_eq!(failed_attempts.get(), 1);
        assert!(
            cache
                .get_raw(
                    &TileCoord::new(Gcj02Source::GaodeMap, z, failing_tile.0, failing_tile.1)
                        .unwrap()
                )
                .is_none(),
            "failed source tile must not be cached"
        );

        // Second request: transient failure clears -> recovers to HTTP 200 resampled-4x4.
        let second = resolve_gcj02_tile_request("GET", &uri, &cache, None, |coord| {
            if (coord.x, coord.y) == failing_tile {
                failed_attempts.set(failed_attempts.get() + 1);
            }
            Ok(make_raw_png(solid_png.clone()))
        });
        assert_eq!(second.status, StatusCode::OK);
        assert_eq!(second.gcj02_status, "resampled-4x4");
        assert_eq!(failed_attempts.get(), 2);

        // Partial decode failure across 2+ required tiles must also return uncacheable 502.
        let decode_cache = Gcj02TileCache::default_bounded();
        let partial_decode =
            resolve_gcj02_tile_request("GET", &uri, &decode_cache, None, |coord| {
                if (coord.x, coord.y) == failing_tile {
                    return Ok(RawTile {
                        bytes: Arc::new(b"corrupt-tile".to_vec()),
                        content_type: "image/png".to_owned(),
                    });
                }
                Ok(make_raw_png(solid_png.clone()))
            });
        assert_eq!(partial_decode.status, StatusCode::BAD_GATEWAY);
        assert_eq!(partial_decode.gcj02_status, "decode-error");
        assert_eq!(partial_decode.cache_control, "no-store");
    }

    #[test]
    fn singleflight_coalesces_concurrent_cold_tile_fetches() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Barrier;

        let cache = Arc::new(Gcj02TileCache::default_bounded());
        let coord = TileCoord::new(Gcj02Source::GaodeMap, 8, 210, 103).unwrap();
        let fetch_count = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(4));

        let mut handles = Vec::new();
        for _ in 0..4 {
            let cache = Arc::clone(&cache);
            let fetch_count = Arc::clone(&fetch_count);
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                cache.get_or_fetch_raw_singleflight(coord, |_| {
                    fetch_count.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(40));
                    Ok(RawTile {
                        bytes: Arc::new(b"COALESCED_TILE".to_vec()),
                        content_type: "image/png".to_owned(),
                    })
                })
            }));
        }
        for h in handles {
            let res = h.join().unwrap().unwrap();
            assert_eq!(res.bytes.as_slice(), b"COALESCED_TILE");
        }
        assert_eq!(fetch_count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn proxy_config_key_tracks_direct_system_and_manual_settings() {
        use insar_application_service::ApplicationNetworkSettings;
        use insar_core::GlobalProxyMode;

        assert_eq!(ProxyConfigKey::from_settings(None), ProxyConfigKey::Direct);
        let direct = ApplicationNetworkSettings {
            global_mode: Some(GlobalProxyMode::Direct),
            ..ApplicationNetworkSettings::default()
        };
        assert_eq!(
            ProxyConfigKey::from_settings(Some(&direct)),
            ProxyConfigKey::Direct
        );
        let system = ApplicationNetworkSettings {
            global_mode: Some(GlobalProxyMode::System),
            ..ApplicationNetworkSettings::default()
        };
        assert_eq!(
            ProxyConfigKey::from_settings(Some(&system)),
            ProxyConfigKey::System
        );
        let manual = ApplicationNetworkSettings {
            global_mode: Some(GlobalProxyMode::Manual),
            proxy_url: "http://127.0.0.1:7897".to_owned(),
            ..ApplicationNetworkSettings::default()
        };
        assert_eq!(
            ProxyConfigKey::from_settings(Some(&manual)),
            ProxyConfigKey::Manual("http://127.0.0.1:7897".to_owned())
        );

        assert!(build_http_client_for_proxy(&ProxyConfigKey::Direct).is_ok());
        assert!(build_http_client_for_proxy(&ProxyConfigKey::System).is_ok());
        assert!(build_http_client_for_proxy(&ProxyConfigKey::Manual(
            "http://127.0.0.1:7897".to_owned()
        ))
        .is_ok());
    }

    #[test]
    fn lru_cache_evicts_oldest_entries_and_respects_byte_budget() {
        let mut lru = ByteBoundedLru::new(2, 100);
        assert!(lru.is_empty());
        lru.insert(1u32, "a", 40);
        lru.insert(2u32, "b", 40);
        assert_eq!(lru.used_bytes(), 80);
        // Touch 1 so 2 becomes oldest.
        assert_eq!(lru.get(&1), Some("a"));
        lru.insert(3u32, "c", 40);
        assert_eq!(lru.len(), 2);
        assert_eq!(lru.get(&2), None);
        assert_eq!(lru.get(&1), Some("a"));
        assert_eq!(lru.get(&3), Some("c"));
        // Oversized item is skipped without clearing valid entries.
        lru.insert(4u32, "huge", 200);
        assert_eq!(lru.get(&4), None);
        assert_eq!(lru.len(), 2);
    }

    #[test]
    fn png_decoder_supports_palette_trns_and_all_filters_and_rejects_corrupt_streams() {
        // 2x2 palette PNG with alpha in tRNS.
        let raw_pal = [0, 0, 1, 0, 1, 0];
        let pal_png = encode_custom_png(
            2,
            2,
            3,
            Some(&[[255, 0, 0], [0, 255, 0]]),
            Some(&[255, 128]),
            &raw_pal,
        );
        let pal = decode_png_rgba(&pal_png).unwrap();
        assert_eq!(&pal.rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(&pal.rgba[4..8], &[0, 255, 0, 128]);

        // 2x4 RGB PNG exercising None (0), Sub (1), Up (2), Avg (3), Paeth (4).
        let filtered_rgb = [
            0, 10, 20, 30, 15, 25, 35, // row 0 (None): [10,20,30], [15,25,35]
            1, 10, 20, 30, 5, 5, 5, // row 1 (Sub): [10,20,30], [15,25,35]
            2, 1, 2, 3, 4, 0, 0, // row 2 (Up): [11,22,33], [19,25,35]
            3, 1, 1, 1, 0, 0, 0, // row 3 (Avg): [6,12,17], [12,18,26]
        ];
        let rgb_png = encode_custom_png(2, 4, 2, None, None, &filtered_rgb);
        let rgb = decode_png_rgba(&rgb_png).unwrap();
        assert_eq!(&rgb.rgba[0..4], &[10, 20, 30, 255]);
        assert_eq!(&rgb.rgba[4..8], &[15, 25, 35, 255]);
        assert_eq!(&rgb.rgba[16..20], &[11, 22, 33, 255]);
        assert_eq!(&rgb.rgba[20..24], &[19, 25, 35, 255]);
        assert_eq!(&rgb.rgba[24..28], &[6, 12, 17, 255]);

        let paeth_rgb = [
            0, 10, 20, 30, 15, 25, 35, // row 0 (None)
            4, 1, 2, 3, 4, 5, 6, // row 1 (Paeth): [11,22,33], [19,30,41]
        ];
        let paeth_png = encode_custom_png(2, 2, 2, None, None, &paeth_rgb);
        let paeth = decode_png_rgba(&paeth_png).unwrap();
        assert_eq!(&paeth.rgba[8..12], &[11, 22, 33, 255]);
        assert_eq!(&paeth.rgba[12..16], &[19, 30, 41, 255]);

        // Adversarial negative checks.
        assert!(decode_png_rgba(b"not a png").is_err());
        assert!(decode_png_rgba(&pal_png[..pal_png.len() - 6]).is_err());
        let oversized = encode_custom_png(2048, 1, 0, None, None, &[0u8; 2049]);
        assert!(decode_png_rgba(&oversized).is_err());
        let solid = make_solid_png(4, 4, [12, 34, 56, 255]);
        assert_eq!(decode_png_rgba(&solid).unwrap().width, 4);
    }
}
