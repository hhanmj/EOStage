//! Two-pass disk-streamed pyramid overview generator for BigTIFF v43.
//!
//! Generates internal overview levels `[2, 4, 8, 16, ...]` (capped at 8 levels / `max(w, h) <= 256`)
//! by reading up to 4 child blocks (`2x2` superblock) directly from the output BigTIFF file handle,
//! downsampling with an alpha-weighted 2x2 box filter, and appending compressed parent blocks.
//!
//! Peak working memory is O(1) (~1.5 MiB) regardless of grid width or total tile count.

use crate::bigtiff_codec::{
    all_opaque_256_mask_deflate, bleed_rgb_into_masked_pixels, decode_1bit_mask_deflate,
    decode_deflate_rgba_block, decode_jpeg_block_to_rgb, decode_lzw_rgba_block,
    encode_1bit_mask_deflate, encode_deflate_rgba_block, encode_jpeg_ycbcr420_rgb,
    encode_lzw_rgba_block, BigTiffCompression, BigTiffError, BIGTIFF_TILE_PIXELS,
    BIGTIFF_TILE_SIZE,
};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};

/// Maximum number of pyramid overview levels (`2, 4, 8, 16, 32, 64, 128, 256`).
pub const MAX_OVERVIEW_LEVELS: usize = 8;

/// Planned dimensions and tile grid for one pyramid overview level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverviewLevelPlan {
    pub factor: u32,
    pub width: u32,
    pub height: u32,
    pub tiles_x: u32,
    pub tiles_y: u32,
}

/// Progress update emitted during streamed overview generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverviewProgress {
    pub level_index: usize,
    pub level_count: usize,
    pub factor: u32,
    pub tiles_done: u64,
    pub tiles_total: u64,
}

/// Tile offset/byte-count tables for one image level (base IFD or overview IFD).
#[derive(Clone, Debug)]
pub struct PyramidLevelData {
    pub factor: u32,
    pub width: u32,
    pub height: u32,
    pub tiles_x: u32,
    pub tiles_y: u32,
    pub tile_offsets: Vec<u64>,
    pub tile_byte_counts: Vec<u64>,
    pub mask_offsets: Option<Vec<u64>>,
    pub mask_byte_counts: Option<Vec<u64>>,
}

/// Compute overview level plans (`[2, 4, 8, ...]`) until `max(w, h) <= 256` (capped at 8 levels).
pub fn compute_overview_plan(base_width: u32, base_height: u32) -> Vec<OverviewLevelPlan> {
    let mut levels = Vec::new();
    let mut prev_w = base_width;
    let mut prev_h = base_height;
    let mut factor = 2u32;
    let tile_u32 = BIGTIFF_TILE_SIZE as u32;

    while prev_w.max(prev_h) > tile_u32 && levels.len() < MAX_OVERVIEW_LEVELS {
        let ov_w = prev_w.div_ceil(2);
        let ov_h = prev_h.div_ceil(2);
        levels.push(OverviewLevelPlan {
            factor,
            width: ov_w,
            height: ov_h,
            tiles_x: ov_w.div_ceil(tile_u32),
            tiles_y: ov_h.div_ceil(tile_u32),
        });
        prev_w = ov_w;
        prev_h = ov_h;
        factor = factor.saturating_mul(2);
    }
    levels
}

/// Build all pyramid overview levels by streaming `2x2` child blocks directly from `file`
/// and appending compressed parent blocks at `*current_end`.
pub fn build_streamed_overviews<F>(
    file: &mut File,
    current_end: &mut u64,
    base_level: &PyramidLevelData,
    compression: BigTiffCompression,
    has_mask: bool,
    on_progress: &mut F,
) -> Result<Vec<PyramidLevelData>, BigTiffError>
where
    F: FnMut(OverviewProgress) -> Result<(), BigTiffError>,
{
    let plans = compute_overview_plan(base_level.width, base_level.height);
    if plans.is_empty() {
        return Ok(Vec::new());
    }

    let total_ov_tiles: u64 = plans
        .iter()
        .map(|p| u64::from(p.tiles_x) * u64::from(p.tiles_y))
        .sum();
    let mut tiles_done = 0u64;

    // Constant O(1) (~1.2 MiB) scratch buffers reused across all levels and tiles.
    let mut raw_read_buf: Vec<u8> = Vec::with_capacity(256 * 1024);
    let mut raw_mask_buf: Vec<u8> = Vec::with_capacity(4096);
    let mut child_rgba: Vec<u8> = vec![0u8; BIGTIFF_TILE_PIXELS * 4];
    let mut parent_rgba: Vec<u8> = vec![0u8; BIGTIFF_TILE_PIXELS * 4];
    let mut parent_rgb: Vec<u8> = vec![0u8; BIGTIFF_TILE_PIXELS * 3];
    let mut parent_mask: Vec<u8> = vec![0u8; BIGTIFF_TILE_PIXELS];

    let mut built_levels: Vec<PyramidLevelData> = Vec::with_capacity(plans.len());

    for (level_index, plan) in plans.iter().enumerate() {
        let prev = if level_index == 0 {
            base_level
        } else {
            &built_levels[level_index - 1]
        };

        let tile_count = (plan.tiles_x as usize)
            .checked_mul(plan.tiles_y as usize)
            .ok_or_else(|| {
                BigTiffError::InvalidArgument("overview tile count overflow".to_owned())
            })?;
        let mut tile_offsets = vec![0u64; tile_count];
        let mut tile_byte_counts = vec![0u64; tile_count];
        let mut mask_offsets = has_mask.then(|| vec![0u64; tile_count]);
        let mut mask_byte_counts = has_mask.then(|| vec![0u64; tile_count]);

        for pty in 0..plan.tiles_y {
            for ptx in 0..plan.tiles_x {
                let pidx = (pty as usize) * (plan.tiles_x as usize) + (ptx as usize);
                parent_rgba.fill(0);
                parent_mask.fill(0);

                let mut any_valid_pixel = false;
                let mut all_opaque = true;

                for qy in 0..2u32 {
                    let cty = pty * 2 + qy;
                    for qx in 0..2u32 {
                        let ctx = ptx * 2 + qx;
                        if ctx >= prev.tiles_x || cty >= prev.tiles_y {
                            all_opaque = false;
                            continue;
                        }
                        let cidx = (cty as usize) * (prev.tiles_x as usize) + (ctx as usize);
                        let c_off = prev.tile_offsets[cidx];
                        let c_len = prev.tile_byte_counts[cidx];
                        if c_off == 0 || c_len == 0 {
                            all_opaque = false;
                            continue;
                        }

                        read_child_block_rgba(
                            file,
                            c_off,
                            c_len,
                            compression,
                            has_mask.then(|| {
                                (
                                    prev.mask_offsets.as_ref().map_or(0, |v| v[cidx]),
                                    prev.mask_byte_counts.as_ref().map_or(0, |v| v[cidx]),
                                )
                            }),
                            &mut raw_read_buf,
                            &mut raw_mask_buf,
                            &mut child_rgba,
                        )?;

                        let valid_cw = u64::from(prev.width)
                            .saturating_sub(u64::from(ctx) * (BIGTIFF_TILE_SIZE as u64))
                            .min(BIGTIFF_TILE_SIZE as u64)
                            as usize;
                        let valid_ch = u64::from(prev.height)
                            .saturating_sub(u64::from(cty) * (BIGTIFF_TILE_SIZE as u64))
                            .min(BIGTIFF_TILE_SIZE as u64)
                            as usize;

                        let dst_x_base = (qx as usize) * (BIGTIFF_TILE_SIZE / 2);
                        let dst_y_base = (qy as usize) * (BIGTIFF_TILE_SIZE / 2);

                        for ly in 0..(BIGTIFF_TILE_SIZE / 2) {
                            let sy0 = ly * 2;
                            let sy1 = sy0 + 1;
                            let dy = dst_y_base + ly;
                            let abs_py = u64::from(pty) * (BIGTIFF_TILE_SIZE as u64) + (dy as u64);
                            if abs_py >= u64::from(plan.height) {
                                all_opaque = false;
                                continue;
                            }

                            for lx in 0..(BIGTIFF_TILE_SIZE / 2) {
                                let sx0 = lx * 2;
                                let sx1 = sx0 + 1;
                                let dx = dst_x_base + lx;
                                let abs_px =
                                    u64::from(ptx) * (BIGTIFF_TILE_SIZE as u64) + (dx as u64);
                                if abs_px >= u64::from(plan.width) {
                                    all_opaque = false;
                                    continue;
                                }

                                let mut sum_r = 0u32;
                                let mut sum_g = 0u32;
                                let mut sum_b = 0u32;
                                let mut sum_a = 0u32;
                                let mut valid_cnt = 0u32;
                                let mut sampled_cnt = 0u32;

                                for &sy in &[sy0, sy1] {
                                    if sy >= valid_ch {
                                        continue;
                                    }
                                    for &sx in &[sx0, sx1] {
                                        if sx >= valid_cw {
                                            continue;
                                        }
                                        sampled_cnt += 1;
                                        let ci = (sy * BIGTIFF_TILE_SIZE + sx) * 4;
                                        let a = u32::from(child_rgba[ci + 3]);
                                        if a > 0 {
                                            sum_r += u32::from(child_rgba[ci]) * a;
                                            sum_g += u32::from(child_rgba[ci + 1]) * a;
                                            sum_b += u32::from(child_rgba[ci + 2]) * a;
                                            sum_a += a;
                                            valid_cnt += 1;
                                        }
                                    }
                                }

                                let di = dy * BIGTIFF_TILE_SIZE + dx;
                                let di4 = di * 4;
                                if let Some(out_r) = (sum_r + sum_a / 2).checked_div(sum_a) {
                                    parent_rgba[di4] = out_r as u8;
                                    parent_rgba[di4 + 1] = ((sum_g + sum_a / 2) / sum_a) as u8;
                                    parent_rgba[di4 + 2] = ((sum_b + sum_a / 2) / sum_a) as u8;
                                    let denom = sampled_cnt.max(1);
                                    let out_a = ((sum_a + denom / 2) / denom).min(255) as u8;
                                    parent_rgba[di4 + 3] = out_a;

                                    let mask_valid = valid_cnt * 2 >= sampled_cnt.max(1);
                                    if mask_valid {
                                        parent_mask[di] = 255;
                                    } else {
                                        parent_mask[di] = 0;
                                        all_opaque = false;
                                    }
                                    match compression {
                                        BigTiffCompression::Deflate | BigTiffCompression::Lzw => {
                                            if out_a > 0 {
                                                any_valid_pixel = true;
                                            }
                                        }
                                        BigTiffCompression::Jpeg75 => {
                                            if mask_valid {
                                                any_valid_pixel = true;
                                            }
                                        }
                                    }
                                    if out_a < 255 {
                                        all_opaque = false;
                                    }
                                } else {
                                    all_opaque = false;
                                }
                            }
                        }
                    }
                }

                // Also mark non-opaque if any part of this tile falls outside image bounds.
                let tile_end_x = (u64::from(ptx) + 1) * (BIGTIFF_TILE_SIZE as u64);
                let tile_end_y = (u64::from(pty) + 1) * (BIGTIFF_TILE_SIZE as u64);
                if tile_end_x > u64::from(plan.width) || tile_end_y > u64::from(plan.height) {
                    all_opaque = false;
                }

                if any_valid_pixel {
                    file.seek(SeekFrom::Start(*current_end))?;
                    match compression {
                        BigTiffCompression::Deflate => {
                            let encoded = encode_deflate_rgba_block(
                                &parent_rgba,
                                BIGTIFF_TILE_SIZE,
                                BIGTIFF_TILE_SIZE,
                            )?;
                            file.write_all(&encoded)?;
                            tile_offsets[pidx] = *current_end;
                            tile_byte_counts[pidx] = encoded.len() as u64;
                            *current_end = current_end
                                .checked_add(encoded.len() as u64)
                                .ok_or_else(|| {
                                    BigTiffError::Codec("BigTIFF offset overflow".to_owned())
                                })?;
                        }
                        BigTiffCompression::Lzw => {
                            let encoded = encode_lzw_rgba_block(
                                &parent_rgba,
                                BIGTIFF_TILE_SIZE,
                                BIGTIFF_TILE_SIZE,
                            )?;
                            file.write_all(&encoded)?;
                            tile_offsets[pidx] = *current_end;
                            tile_byte_counts[pidx] = encoded.len() as u64;
                            *current_end = current_end
                                .checked_add(encoded.len() as u64)
                                .ok_or_else(|| {
                                    BigTiffError::Codec("BigTIFF offset overflow".to_owned())
                                })?;
                        }
                        BigTiffCompression::Jpeg75 => {
                            for i in 0..BIGTIFF_TILE_PIXELS {
                                parent_rgb[i * 3] = parent_rgba[i * 4];
                                parent_rgb[i * 3 + 1] = parent_rgba[i * 4 + 1];
                                parent_rgb[i * 3 + 2] = parent_rgba[i * 4 + 2];
                            }
                            if !all_opaque {
                                bleed_rgb_into_masked_pixels(
                                    &mut parent_rgb,
                                    &parent_mask,
                                    BIGTIFF_TILE_SIZE,
                                    BIGTIFF_TILE_SIZE,
                                );
                            }
                            let encoded = encode_jpeg_ycbcr420_rgb(
                                &parent_rgb,
                                BIGTIFF_TILE_SIZE,
                                BIGTIFF_TILE_SIZE,
                                75,
                            )?;
                            file.write_all(&encoded)?;
                            tile_offsets[pidx] = *current_end;
                            tile_byte_counts[pidx] = encoded.len() as u64;
                            *current_end = current_end
                                .checked_add(encoded.len() as u64)
                                .ok_or_else(|| {
                                    BigTiffError::Codec("BigTIFF offset overflow".to_owned())
                                })?;

                            if let (Some(m_offs), Some(m_cnts)) =
                                (mask_offsets.as_mut(), mask_byte_counts.as_mut())
                            {
                                let mask_bytes: Vec<u8>;
                                let slice: &[u8] = if all_opaque {
                                    all_opaque_256_mask_deflate()
                                } else {
                                    mask_bytes = encode_1bit_mask_deflate(
                                        &parent_mask,
                                        BIGTIFF_TILE_SIZE,
                                        BIGTIFF_TILE_SIZE,
                                    )?;
                                    &mask_bytes
                                };
                                file.write_all(slice)?;
                                m_offs[pidx] = *current_end;
                                m_cnts[pidx] = slice.len() as u64;
                                *current_end = current_end
                                    .checked_add(slice.len() as u64)
                                    .ok_or_else(|| {
                                        BigTiffError::Codec("BigTIFF offset overflow".to_owned())
                                    })?;
                            }
                        }
                    }
                }

                tiles_done += 1;
                on_progress(OverviewProgress {
                    level_index,
                    level_count: plans.len(),
                    factor: plan.factor,
                    tiles_done,
                    tiles_total: total_ov_tiles,
                })?;
            }
        }

        built_levels.push(PyramidLevelData {
            factor: plan.factor,
            width: plan.width,
            height: plan.height,
            tiles_x: plan.tiles_x,
            tiles_y: plan.tiles_y,
            tile_offsets,
            tile_byte_counts,
            mask_offsets,
            mask_byte_counts,
        });
    }

    Ok(built_levels)
}

#[allow(clippy::too_many_arguments)]
fn read_child_block_rgba(
    file: &mut File,
    offset: u64,
    byte_count: u64,
    compression: BigTiffCompression,
    mask_loc: Option<(u64, u64)>,
    raw_read_buf: &mut Vec<u8>,
    raw_mask_buf: &mut Vec<u8>,
    out_rgba: &mut [u8],
) -> Result<(), BigTiffError> {
    let len = usize::try_from(byte_count)
        .map_err(|_| BigTiffError::Codec("child tile byte count exceeds usize".to_owned()))?;
    if len > 16 * 1024 * 1024 {
        return Err(BigTiffError::Codec(format!(
            "child tile byte count {len} exceeds 16 MiB safety bound"
        )));
    }
    raw_read_buf.resize(len, 0);
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(raw_read_buf)?;

    match compression {
        BigTiffCompression::Deflate => {
            let decoded =
                decode_deflate_rgba_block(raw_read_buf, BIGTIFF_TILE_SIZE, BIGTIFF_TILE_SIZE)?;
            out_rgba.copy_from_slice(&decoded);
        }
        BigTiffCompression::Lzw => {
            let decoded =
                decode_lzw_rgba_block(raw_read_buf, BIGTIFF_TILE_SIZE, BIGTIFF_TILE_SIZE)?;
            out_rgba.copy_from_slice(&decoded);
        }
        BigTiffCompression::Jpeg75 => {
            let rgb = decode_jpeg_block_to_rgb(raw_read_buf, BIGTIFF_TILE_SIZE, BIGTIFF_TILE_SIZE)?;
            let decoded_mask = match mask_loc {
                Some((m_off, m_len)) if m_off > 0 && m_len > 0 => {
                    let m_size = usize::try_from(m_len).map_err(|_| {
                        BigTiffError::Codec("child mask byte count exceeds usize".to_owned())
                    })?;
                    if m_size > 1024 * 1024 {
                        return Err(BigTiffError::Codec(
                            "child mask byte count exceeds safety bound".to_owned(),
                        ));
                    }
                    raw_mask_buf.resize(m_size, 0);
                    file.seek(SeekFrom::Start(m_off))?;
                    file.read_exact(raw_mask_buf)?;
                    Some(decode_1bit_mask_deflate(
                        raw_mask_buf,
                        BIGTIFF_TILE_SIZE,
                        BIGTIFF_TILE_SIZE,
                    )?)
                }
                Some(_) => {
                    // Mask IFD is active, but this tile has sparse (0, 0) mask -> fully transparent.
                    out_rgba.fill(0);
                    return Ok(());
                }
                None => None,
            };

            for i in 0..BIGTIFF_TILE_PIXELS {
                out_rgba[i * 4] = rgb[i * 3];
                out_rgba[i * 4 + 1] = rgb[i * 3 + 1];
                out_rgba[i * 4 + 2] = rgb[i * 3 + 2];
                out_rgba[i * 4 + 3] = decoded_mask.as_ref().map_or(255, |m| m[i]);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overview_plan_stops_at_256_and_caps_at_8_levels() {
        assert!(compute_overview_plan(256, 256).is_empty());

        let plan_1024 = compute_overview_plan(1024, 512);
        assert_eq!(plan_1024.len(), 2);
        assert_eq!(plan_1024[0].factor, 2);
        assert_eq!((plan_1024[0].width, plan_1024[0].height), (512, 256));
        assert_eq!(plan_1024[1].factor, 4);
        assert_eq!((plan_1024[1].width, plan_1024[1].height), (256, 128));

        let plan_huge = compute_overview_plan(262_144, 262_144);
        assert_eq!(plan_huge.len(), MAX_OVERVIEW_LEVELS);
        assert_eq!(plan_huge.last().unwrap().factor, 256);
    }
}
