//! Pure-Rust overlay tile coordinate mapping, URL resolution, and Porter-Duff
//! `source-over` compositing backed by `insar_gis::bigtiff_codec`.

use crate::geodata_tools::{build_xyz_overlay_url, xyz_overlay_is_gcj02, xyz_overlay_max_zoom};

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
pub fn overlay_is_gcj02(overlay_key: &str) -> bool {
    xyz_overlay_is_gcj02(overlay_key)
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
