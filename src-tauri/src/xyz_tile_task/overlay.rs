//! Pure-Rust overlay tile coordinate mapping, sub-pixel datum alignment
//! (`WGS-84 <-> GCJ-02`), URL resolution, and Porter-Duff `source-over`
//! compositing backed by `insar_gis::bigtiff_codec` (zero GDAL dependency).

use std::sync::Arc;

use insar_gis::lbs::{gcj02_to_wgs84, is_out_of_china, wgs84_to_gcj02};

use crate::geodata_tools::{build_xyz_overlay_url, xyz_overlay_is_gcj02, xyz_overlay_max_zoom};

const WEB_MERCATOR_MAX_LAT: f64 = 85.051_128_779_806_59;
const CHINA_GCJ02_LON_MIN: f64 = 72.004;
const CHINA_GCJ02_LON_MAX: f64 = 137.8347;
const CHINA_GCJ02_LAT_MIN: f64 = 0.8293;
const CHINA_GCJ02_LAT_MAX: f64 = 55.8271;

/// Mapped parent overlay tile coordinate and sub-tile crop parameters for a
/// base XYZ tile `(z, x, y)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayTileMapping {
    pub ov_z: u32,
    pub ov_x: u32,
    pub ov_y: u32,
    pub sub_x: u32,
    pub sub_y: u32,
    pub zoom_diff: u32,
}

/// Map a base tile `(z, x, y)` onto its overlay tile coordinate, clamping to
/// `xyz_overlay_max_zoom(overlay_key)` and computing sub-tile crop offsets when
/// `z > overlay_max_zoom`.
pub fn map_base_tile_to_overlay(overlay_key: &str, z: u32, x: u32, y: u32) -> OverlayTileMapping {
    let max_z = xyz_overlay_max_zoom(overlay_key);
    let ov_z = z.min(max_z);
    let zoom_diff = z.saturating_sub(ov_z).min(16);
    if zoom_diff == 0 {
        return OverlayTileMapping {
            ov_z,
            ov_x: x,
            ov_y: y,
            sub_x: 0,
            sub_y: 0,
            zoom_diff: 0,
        };
    }
    let ov_x = x >> zoom_diff;
    let ov_y = y >> zoom_diff;
    let mask = (1u32 << zoom_diff) - 1;
    OverlayTileMapping {
        ov_z,
        ov_x,
        ov_y,
        sub_x: x & mask,
        sub_y: y & mask,
        zoom_diff,
    }
}

/// Return `true` if the overlay source requires a Tianditu API token.
pub fn overlay_requires_tianditu_token(overlay_key: &str) -> bool {
    matches!(overlay_key, "tianditu_cia" | "tianditu_cva")
}

/// Return `true` if the overlay source is served in GCJ-02 coordinates.
pub fn overlay_source_is_gcj02(overlay_key: &str) -> bool {
    xyz_overlay_is_gcj02(overlay_key)
}

/// Return `true` if the overlay source is served in GCJ-02 coordinates.
pub fn overlay_is_gcj02(overlay_key: &str) -> bool {
    overlay_source_is_gcj02(overlay_key)
}

/// Return `true` when the active output base tile datum differs from the
/// requested overlay source datum and requires pure-Rust sub-pixel overlay
/// resampling onto the base tile grid (`TILE_LAYER_RECTIFIED_OVERLAY`).
pub fn overlay_needs_datum_alignment(
    base_is_gcj02: bool,
    rectify_gcj02: bool,
    overlay_key: &str,
) -> bool {
    if base_is_gcj02 && rectify_gcj02 {
        // Rectified GCJ-02 base composites GCJ-02 overlays before base warping
        // and outputs WGS-84 tiles that already match WGS-84 overlays.
        return false;
    }
    let effective_base_is_gcj02 = base_is_gcj02 && !rectify_gcj02;
    overlay_source_is_gcj02(overlay_key) != effective_base_is_gcj02
}

#[inline]
fn tile_xy_f64_to_lonlat(z: u32, tx_f: f64, ty_f: f64) -> (f64, f64) {
    let n = (1u64 << z.min(30)) as f64;
    let lon = (tx_f / n) * 360.0 - 180.0;
    let lat_rad = (std::f64::consts::PI * (1.0 - 2.0 * ty_f / n))
        .sinh()
        .atan();
    (lon, lat_rad.to_degrees())
}

#[inline]
fn lonlat_to_tile_xy_f64(lon: f64, lat: f64, z: u32) -> (f64, f64) {
    let n = (1u64 << z.min(30)) as f64;
    let clamped_lon = lon.clamp(-180.0, 180.0);
    let clamped_lat = lat.clamp(-WEB_MERCATOR_MAX_LAT, WEB_MERCATOR_MAX_LAT);
    let tx_f = ((clamped_lon + 180.0) / 360.0) * n;
    let lat_rad = clamped_lat.to_radians();
    let ty_f = (1.0 - (lat_rad.tan() + 1.0 / lat_rad.cos()).ln() / std::f64::consts::PI) * 0.5 * n;
    (tx_f, ty_f)
}

#[inline]
fn map_base_pixel_to_overlay_global_px(
    z: u32,
    x: u32,
    y: u32,
    px: usize,
    py: usize,
    ov_z: u32,
    base_is_gcj02: bool,
) -> (f64, f64) {
    let tile_size = insar_gis::BIGTIFF_TILE_SIZE as f64;
    let tx_f = f64::from(x) + (px as f64 + 0.5) / tile_size;
    let ty_f = f64::from(y) + (py as f64 + 0.5) / tile_size;
    let (lon, lat) = tile_xy_f64_to_lonlat(z, tx_f, ty_f);
    if is_out_of_china(lon, lat) {
        let zoom_diff = z.saturating_sub(ov_z).min(30);
        let scale = 1.0 / ((1u64 << zoom_diff) as f64);
        let gx = (f64::from(x) * tile_size + px as f64 + 0.5) * scale;
        let gy = (f64::from(y) * tile_size + py as f64 + 0.5) * scale;
        return (gx, gy);
    }
    let (ov_lon, ov_lat) = if base_is_gcj02 {
        gcj02_to_wgs84(lon, lat)
    } else {
        wgs84_to_gcj02(lon, lat)
    };
    let (ov_tx, ov_ty) = lonlat_to_tile_xy_f64(ov_lon, ov_lat, ov_z);
    (ov_tx * tile_size, ov_ty * tile_size)
}

/// Plan all overlay tile coordinates `(ov_z, ov_x, ov_y)` overlapping a single
/// base tile `(z, x, y)` after transforming into the overlay's datum.
pub fn plan_datum_aligned_overlay_tiles(
    overlay_key: &str,
    base_is_gcj02: bool,
    z: u32,
    x: u32,
    y: u32,
) -> Vec<(u32, u32, u32)> {
    let max_z = xyz_overlay_max_zoom(overlay_key);
    let ov_z = z.min(max_z);
    let (lon_min, lat_max) = tile_xy_f64_to_lonlat(z, f64::from(x), f64::from(y));
    let (lon_max, lat_min) = tile_xy_f64_to_lonlat(z, f64::from(x + 1), f64::from(y + 1));

    // Completely outside China's GCJ-02 domain: datum transform is identity.
    if lon_max < CHINA_GCJ02_LON_MIN
        || lon_min > CHINA_GCJ02_LON_MAX
        || lat_max < CHINA_GCJ02_LAT_MIN
        || lat_min > CHINA_GCJ02_LAT_MAX
    {
        let m = map_base_tile_to_overlay(overlay_key, z, x, y);
        return vec![(m.ov_z, m.ov_x, m.ov_y)];
    }

    let max_tile_idx = ((1u64 << ov_z.min(30)).saturating_sub(1)) as i64;
    let max_px = ((1u64 << ov_z.min(30)) * (insar_gis::BIGTIFF_TILE_SIZE as u64)) as i64;
    let tile_size_i64 = insar_gis::BIGTIFF_TILE_SIZE as i64;

    // Sample the 4 corners, 4 edge midpoints, and center of the base tile so
    // non-linear datum shifts and low-zoom tiles cover all required bilinear
    // neighbor tiles.
    let sample_pixels = [
        (0usize, 0usize),
        (128, 0),
        (255, 0),
        (0, 128),
        (128, 128),
        (255, 128),
        (0, 255),
        (128, 255),
        (255, 255),
    ];

    let mut min_ox = max_tile_idx;
    let mut max_ox = 0i64;
    let mut min_oy = max_tile_idx;
    let mut max_oy = 0i64;

    for (px, py) in sample_pixels {
        let (gx, gy) = map_base_pixel_to_overlay_global_px(z, x, y, px, py, ov_z, base_is_gcj02);
        let sx = gx - 0.5;
        let sy = gy - 0.5;
        let ix0 = (sx.floor() as i64).clamp(0, max_px - 1);
        let ix1 = (sx.ceil() as i64).clamp(0, max_px - 1);
        let iy0 = (sy.floor() as i64).clamp(0, max_px - 1);
        let iy1 = (sy.ceil() as i64).clamp(0, max_px - 1);

        min_ox = min_ox.min(ix0 / tile_size_i64).min(ix1 / tile_size_i64);
        max_ox = max_ox.max(ix0 / tile_size_i64).max(ix1 / tile_size_i64);
        min_oy = min_oy.min(iy0 / tile_size_i64).min(iy1 / tile_size_i64);
        max_oy = max_oy.max(iy0 / tile_size_i64).max(iy1 / tile_size_i64);
    }

    let mut out = Vec::new();
    for oy in min_oy..=max_oy {
        for ox in min_ox..=max_ox {
            out.push((ov_z, ox as u32, oy as u32));
        }
    }
    out
}

/// Resample datum-mismatched overlay tiles onto base tile `(z, x, y)` using
/// pure-Rust sub-pixel Web Mercator datum mapping and alpha-premultiplied
/// bilinear interpolation.
///
/// Returns `Ok(None)` when no fetched overlay pixels contribute non-zero alpha.
pub fn warp_overlay_tiles_for_base_tile_rgba<F>(
    overlay_key: &str,
    base_is_gcj02: bool,
    z: u32,
    x: u32,
    y: u32,
    mut fetch_decoded_256_rgba: F,
) -> Result<Option<Vec<u8>>, String>
where
    F: FnMut(u32, u32, u32) -> Option<Arc<Vec<u8>>>,
{
    let max_z = xyz_overlay_max_zoom(overlay_key);
    let ov_z = z.min(max_z);
    let tile_size = insar_gis::BIGTIFF_TILE_SIZE;
    let tile_size_i64 = tile_size as i64;
    let max_px = ((1u64 << ov_z.min(30)) * (tile_size as u64)) as i64;

    // Tiny local lookup table (a single base tile overlaps at most ~4 overlay tiles).
    type DecodedOverlayTileEntry = ((u32, u32), Option<Arc<Vec<u8>>>);
    let mut tile_refs: Vec<DecodedOverlayTileEntry> = Vec::with_capacity(4);
    let mut sample_rgba = |ix: i64, iy: i64| -> [u8; 4] {
        if ix < 0 || iy < 0 || ix >= max_px || iy >= max_px {
            return [0, 0, 0, 0];
        }
        let ox = (ix / tile_size_i64) as u32;
        let oy = (iy / tile_size_i64) as u32;
        let lx = (ix % tile_size_i64) as usize;
        let ly = (iy % tile_size_i64) as usize;
        let cached = if let Some((_, entry)) = tile_refs.iter().find(|(k, _)| *k == (ox, oy)) {
            entry.as_ref()
        } else {
            let loaded = fetch_decoded_256_rgba(ov_z, ox, oy);
            tile_refs.push(((ox, oy), loaded));
            tile_refs.last().and_then(|(_, e)| e.as_ref())
        };
        let Some(buf) = cached else {
            return [0, 0, 0, 0];
        };
        let off = (ly * tile_size + lx) * 4;
        if off + 4 > buf.len() {
            return [0, 0, 0, 0];
        }
        [buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]
    };

    let mut out = vec![0u8; tile_size * tile_size * 4];
    let mut any_opaque = false;

    for py in 0..tile_size {
        for px in 0..tile_size {
            let (gx, gy) =
                map_base_pixel_to_overlay_global_px(z, x, y, px, py, ov_z, base_is_gcj02);
            let sx = gx - 0.5;
            let sy = gy - 0.5;
            let ix0 = sx.floor() as i64;
            let iy0 = sy.floor() as i64;
            let fx = (sx - ix0 as f64).clamp(0.0, 1.0);
            let fy = (sy - iy0 as f64).clamp(0.0, 1.0);

            let w00 = (1.0 - fx) * (1.0 - fy);
            let w10 = fx * (1.0 - fy);
            let w01 = (1.0 - fx) * fy;
            let w11 = fx * fy;

            let p00 = if w00 > 0.0 {
                sample_rgba(ix0, iy0)
            } else {
                [0, 0, 0, 0]
            };
            let p10 = if w10 > 0.0 {
                sample_rgba(ix0 + 1, iy0)
            } else {
                [0, 0, 0, 0]
            };
            let p01 = if w01 > 0.0 {
                sample_rgba(ix0, iy0 + 1)
            } else {
                [0, 0, 0, 0]
            };
            let p11 = if w11 > 0.0 {
                sample_rgba(ix0 + 1, iy0 + 1)
            } else {
                [0, 0, 0, 0]
            };

            let mut sum_pr = 0.0f64;
            let mut sum_pg = 0.0f64;
            let mut sum_pb = 0.0f64;
            let mut sum_a = 0.0f64;
            for (p, w) in [(p00, w00), (p10, w10), (p01, w01), (p11, w11)] {
                if w > 0.0 && p[3] > 0 {
                    let a = f64::from(p[3]) / 255.0;
                    let wa = w * a;
                    sum_pr += f64::from(p[0]) * wa;
                    sum_pg += f64::from(p[1]) * wa;
                    sum_pb += f64::from(p[2]) * wa;
                    sum_a += wa;
                }
            }

            if sum_a > 1e-6 {
                let dst = (py * tile_size + px) * 4;
                out[dst] = (sum_pr / sum_a).round().clamp(0.0, 255.0) as u8;
                out[dst + 1] = (sum_pg / sum_a).round().clamp(0.0, 255.0) as u8;
                out[dst + 2] = (sum_pb / sum_a).round().clamp(0.0, 255.0) as u8;
                let alpha_u8 = (sum_a * 255.0).round().clamp(0.0, 255.0) as u8;
                out[dst + 3] = alpha_u8;
                if alpha_u8 > 0 {
                    any_opaque = true;
                }
            }
        }
    }

    if any_opaque {
        Ok(Some(out))
    } else {
        Ok(None)
    }
}

/// Build the overlay tile URL for `(ov_z, ov_x, ov_y)`.
pub fn build_overlay_tile_url(
    overlay_key: &str,
    ov_z: u32,
    ov_x: u32,
    ov_y: u32,
    tianditu_token: &str,
) -> Option<String> {
    build_xyz_overlay_url(overlay_key, ov_z, ov_x, ov_y, tianditu_token)
}

/// Pure-Rust decode + optional Porter-Duff `source-over` overlay compositing into
/// a canonical `256x256` RGBA8 buffer (`262_144` bytes).
pub fn decode_and_composite_256_rgba(
    base_bytes: &[u8],
    overlay: Option<(&[u8], OverlayTileMapping)>,
) -> Result<Vec<u8>, String> {
    let ov_tuple = overlay.map(|(bytes, m)| (bytes, m.sub_x, m.sub_y, m.zoom_diff));
    insar_gis::decode_and_composite_tile_256(base_bytes, ov_tuple)
        .map_err(|e| format!("XYZ_OVERLAY_COMPOSITE_FAILED: {e}"))
}

/// Composite a base tile with an optional overlay tile and encode back into
/// standalone PNG bytes (for `pmtiles`, `mbtiles`, `zip`, `raw_folder`, or
/// staging inputs).
pub fn composite_tile_to_png_bytes(
    base_bytes: &[u8],
    overlay: Option<(&[u8], OverlayTileMapping)>,
) -> Result<Vec<u8>, String> {
    let rgba = decode_and_composite_256_rgba(base_bytes, overlay)?;
    insar_gis::encode_rgba_png_bytes(
        insar_gis::BIGTIFF_TILE_SIZE as u32,
        insar_gis::BIGTIFF_TILE_SIZE as u32,
        &rgba,
        true,
    )
    .map_err(|e| format!("XYZ_OVERLAY_PNG_ENCODE_FAILED: {e}"))
}
