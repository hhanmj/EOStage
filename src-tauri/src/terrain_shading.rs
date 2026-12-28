// SPDX-License-Identifier: GPL-3.0-or-later
//! Clean-room Mark (1992) Multi-Directional Oblique Weighted Hillshade (MDOW) engine,
//! pixel-level Multiply deformation blender, and pure-Rust CRS-agnostic GeoTIFF metadata/sample reader.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use crc32fast::Hasher as Crc32Hasher;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use insar_burst_l2::{write_wgs84_u8_geotiff, GeoTiffDem};
use serde::{Deserialize, Serialize};
use tauri::{Manager, WebviewWindow};

use crate::commands::validate_application_window;
use crate::error::ShellError;
use crate::hyp3::shell_err;
use crate::insar_burst_l2_cmd::validate_input_file_path;
use crate::workspace_commands::strip_windows_verbatim_disk_prefix;

pub const MDOW_AZIMUTHS_DEG: [f64; 4] = [225.0, 270.0, 315.0, 360.0];
pub const MDOW_ALTITUDE_DEG: f64 = 35.0;
pub const MDOW_DEFAULT_Z_FACTOR: f64 = 1.5;
const DEFAULT_MAX_DIM_PX: usize = 2048;
const MIN_DIM_PX: usize = 16;
const MAX_DIM_PX: usize = 4096;
const MAX_MERCATOR_LAT_DEG: f64 = 85.051_128_78;
const FLAT_SLOPE_EPS: f64 = 1e-12;
const MAX_TIFF_BLOCK_BYTES: usize = 32 * 1024 * 1024;
const MAX_PARSED_DEM_PIXELS: usize = 64_000_000;
const P98_TARGET_SAMPLES: usize = 220_000;
static TMP_NONCE: AtomicU64 = AtomicU64::new(0);

fn err(code: &'static str, msg: impl std::fmt::Display) -> ShellError {
    shell_err(code, &msg.to_string())
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct MdowHillshadeRequest {
    pub dem_path: String,
    pub output_dir: String,
    #[serde(default)]
    pub target_wgs84_bbox: Option<[f64; 4]>,
    #[serde(default)]
    pub max_dim_px: Option<usize>,
    #[serde(default)]
    pub target_width: Option<u32>,
    #[serde(default)]
    pub target_height: Option<u32>,
    #[serde(default)]
    pub z_factor: Option<f64>,
    #[serde(default)]
    pub write_geotiff: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MdowHillshadeResponse {
    pub png_path: String,
    pub png_data_url: String,
    pub geotiff_path: Option<String>,
    pub wgs84_bbox: [f64; 4],
    pub width: usize,
    pub height: usize,
    pub azimuths_deg: [f64; 4],
    pub altitude_deg: f64,
    pub z_factor: f64,
}

#[derive(Debug, Clone)]
pub(crate) struct GeoTiffMeta {
    pub width: usize,
    pub height: usize,
    pub epsg: u32,
    pub extent: [f64; 4], // [xmin, ymin, xmax, ymax]
}

// ---------------------------------------------------------------------------
// Pure-Rust CRS-agnostic GeoTIFF parser (Classic TIFF + BigTIFF, LE/BE,
// uncompressed, LZW & Deflate, predictors 1/2/3, strips & tiles, U8/U16/I16/F32/F64).
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Endian {
    Le,
    Be,
}

impl Endian {
    fn u16(self, b: &[u8]) -> u16 {
        let a = [b[0], b[1]];
        match self {
            Self::Le => u16::from_le_bytes(a),
            Self::Be => u16::from_be_bytes(a),
        }
    }
    fn u32(self, b: &[u8]) -> u32 {
        let a = [b[0], b[1], b[2], b[3]];
        match self {
            Self::Le => u32::from_le_bytes(a),
            Self::Be => u32::from_be_bytes(a),
        }
    }
    fn u64(self, b: &[u8]) -> u64 {
        let a = [b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]];
        match self {
            Self::Le => u64::from_le_bytes(a),
            Self::Be => u64::from_be_bytes(a),
        }
    }
    fn f64(self, b: &[u8]) -> f64 {
        let a = [b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]];
        match self {
            Self::Le => f64::from_le_bytes(a),
            Self::Be => f64::from_be_bytes(a),
        }
    }
}

struct IfdEntry {
    field_type: u16,
    count: u64,
    inline_bytes: [u8; 8],
    offset: u64,
    is_inline: bool,
}

struct ParsedGeoTiff {
    file: File,
    file_len: u64,
    endian: Endian,
    meta: GeoTiffMeta,
    bps: u16,
    sample_format: u16,
    samples_per_pixel: u16,
    compression: u16,
    predictor: u16,
    nodata: Option<f64>,
    is_tiled: bool,
    tile_w: usize,
    tile_h: usize,
    rows_per_strip: usize,
    block_offsets: Vec<u64>,
    block_counts: Vec<u64>,
}

fn tiff_type_size(ft: u16) -> Option<u64> {
    match ft {
        1 | 2 | 6 | 7 => Some(1),
        3 | 8 => Some(2),
        4 | 9 | 11 => Some(4),
        5 | 10 | 12 | 16 | 17 | 18 => Some(8),
        _ => None,
    }
}

fn read_exact_at(f: &mut File, offset: u64, len: usize, file_len: u64) -> Result<Vec<u8>, String> {
    let end = offset
        .checked_add(len as u64)
        .ok_or_else(|| "TIFF offset overflow".to_owned())?;
    if end > file_len {
        return Err("TIFF read past EOF".to_owned());
    }
    f.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("TIFF seek failed: {e}"))?;
    let mut buf = vec![0u8; len];
    f.read_exact(&mut buf)
        .map_err(|e| format!("TIFF read failed: {e}"))?;
    Ok(buf)
}

fn read_entry_bytes(
    f: &mut File,
    file_len: u64,
    entry: &IfdEntry,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let elem_sz = tiff_type_size(entry.field_type).ok_or_else(|| "Unknown TIFF type".to_owned())?;
    let total = entry
        .count
        .checked_mul(elem_sz)
        .ok_or_else(|| "TIFF tag size overflow".to_owned())?;
    if total > max_bytes as u64 {
        return Err("TIFF tag exceeds size limit".to_owned());
    }
    let total_usize = total as usize;
    if entry.is_inline {
        Ok(entry.inline_bytes[..total_usize].to_vec())
    } else {
        read_exact_at(f, entry.offset, total_usize, file_len)
    }
}

fn read_u64_vec(
    f: &mut File,
    file_len: u64,
    endian: Endian,
    entry: &IfdEntry,
) -> Result<Vec<u64>, String> {
    let raw = read_entry_bytes(f, file_len, entry, 16 * 1024 * 1024)?;
    let n = entry.count as usize;
    let mut out = Vec::with_capacity(n);
    match entry.field_type {
        1 => out.extend(raw.iter().take(n).map(|&b| u64::from(b))),
        3 => {
            for c in raw.as_chunks::<2>().0.iter().take(n) {
                out.push(u64::from(endian.u16(c)));
            }
        }
        4 => {
            for c in raw.as_chunks::<4>().0.iter().take(n) {
                out.push(u64::from(endian.u32(c)));
            }
        }
        16 => {
            for c in raw.as_chunks::<8>().0.iter().take(n) {
                out.push(endian.u64(c));
            }
        }
        _ => {
            return Err(format!(
                "Unsupported integer TIFF type {}",
                entry.field_type
            ))
        }
    }
    Ok(out)
}

fn read_f64_vec(
    f: &mut File,
    file_len: u64,
    endian: Endian,
    entry: &IfdEntry,
) -> Result<Vec<f64>, String> {
    let raw = read_entry_bytes(f, file_len, entry, 64 * 1024)?;
    let n = entry.count as usize;
    let mut out = Vec::with_capacity(n);
    match entry.field_type {
        12 => {
            for c in raw.as_chunks::<8>().0.iter().take(n) {
                out.push(endian.f64(c));
            }
        }
        11 => {
            for c in raw.as_chunks::<4>().0.iter().take(n) {
                let bits = endian.u32(c);
                out.push(f64::from(f32::from_bits(bits)));
            }
        }
        _ => return Err(format!("Unsupported float TIFF type {}", entry.field_type)),
    }
    Ok(out)
}

fn read_u16_vec(
    f: &mut File,
    file_len: u64,
    endian: Endian,
    entry: &IfdEntry,
) -> Result<Vec<u16>, String> {
    let raw = read_entry_bytes(f, file_len, entry, 64 * 1024)?;
    let n = entry.count as usize;
    if entry.field_type != 3 {
        return Err("Expected SHORT TIFF tag".to_owned());
    }
    Ok(raw
        .as_chunks::<2>()
        .0
        .iter()
        .take(n)
        .map(|c| endian.u16(c))
        .collect())
}

/// Bounded pure-Rust MSB-first TIFF 6.0 LZW decoder (Compression = 5, early-change bit widths).
fn decode_tiff_lzw(input: &[u8], expected: usize) -> Result<Vec<u8>, String> {
    const CLEAR_CODE: u16 = 256;
    const EOI_CODE: u16 = 257;
    const MAX_TABLE: usize = 4096;
    const NO_PREFIX: u16 = u16::MAX;

    let mut prefix = [NO_PREFIX; MAX_TABLE];
    let mut suffix = [0u8; MAX_TABLE];
    let mut first_byte = [0u8; MAX_TABLE];
    for i in 0..256usize {
        suffix[i] = i as u8;
        first_byte[i] = i as u8;
    }

    let mut next_code: usize = 258;
    let mut code_width: u8 = 9;
    let mut prev_code: Option<u16> = None;

    let mut byte_pos = 0usize;
    let mut bit_buf = 0u32;
    let mut bits_in_buf = 0u8;
    let mut read_code = |width: u8| -> Option<u16> {
        while bits_in_buf < width {
            if byte_pos >= input.len() {
                return None;
            }
            bit_buf = (bit_buf << 8) | u32::from(input[byte_pos]);
            byte_pos += 1;
            bits_in_buf += 8;
        }
        bits_in_buf -= width;
        Some(((bit_buf >> bits_in_buf) & ((1u32 << width) - 1)) as u16)
    };

    let mut out = Vec::with_capacity(expected);
    let mut stack = Vec::with_capacity(256);

    while out.len() < expected {
        let Some(code) = read_code(code_width) else {
            break;
        };
        if code == EOI_CODE {
            break;
        }
        if code == CLEAR_CODE {
            next_code = 258;
            code_width = 9;
            prev_code = None;
            continue;
        }

        let code_idx = usize::from(code);
        let first: u8;
        stack.clear();

        if code_idx < next_code {
            first = first_byte[code_idx];
            let mut cur = code;
            while cur != NO_PREFIX {
                if stack.len() >= MAX_TABLE {
                    return Err("Corrupt TIFF LZW dictionary cycle".to_owned());
                }
                let idx = usize::from(cur);
                stack.push(suffix[idx]);
                cur = prefix[idx];
            }
        } else if code_idx == next_code {
            let prev = prev_code
                .ok_or_else(|| "Invalid TIFF LZW KwKwK code without previous entry".to_owned())?;
            first = first_byte[usize::from(prev)];
            stack.push(first);
            let mut cur = prev;
            while cur != NO_PREFIX {
                if stack.len() >= MAX_TABLE {
                    return Err("Corrupt TIFF LZW dictionary cycle".to_owned());
                }
                let idx = usize::from(cur);
                stack.push(suffix[idx]);
                cur = prefix[idx];
            }
        } else {
            return Err(format!(
                "Invalid TIFF LZW code {code} (table size {next_code})"
            ));
        }

        let rem = expected - out.len();
        out.extend(stack.iter().rev().take(rem).copied());

        if let Some(prev) = prev_code {
            if next_code < MAX_TABLE {
                prefix[next_code] = prev;
                suffix[next_code] = first;
                first_byte[next_code] = first_byte[usize::from(prev)];
                next_code += 1;
                match next_code {
                    511 => code_width = 10,
                    1023 => code_width = 11,
                    2047 => code_width = 12,
                    _ => {}
                }
            }
        }
        prev_code = Some(code);
    }

    Ok(out)
}

fn unapply_predictor(
    buf: &mut [u8],
    row_pixels: usize,
    spp: usize,
    bps: u16,
    predictor: u16,
    endian: Endian,
) {
    let bytes_per_sample = (bps as usize) / 8;
    let row_bytes = row_pixels * spp * bytes_per_sample;
    if row_bytes == 0 || buf.len() < row_bytes {
        return;
    }
    if predictor == 2 {
        let stride = spp * bytes_per_sample;
        for row in buf.chunks_exact_mut(row_bytes) {
            match bytes_per_sample {
                1 => {
                    for i in stride..row.len() {
                        row[i] = row[i].wrapping_add(row[i - stride]);
                    }
                }
                2 => {
                    for i in (stride..row.len()).step_by(2) {
                        let prev = endian.u16(&row[i - stride..i - stride + 2]);
                        let cur = endian.u16(&row[i..i + 2]);
                        let sum = match endian {
                            Endian::Le => prev.wrapping_add(cur).to_le_bytes(),
                            Endian::Be => prev.wrapping_add(cur).to_be_bytes(),
                        };
                        row[i..i + 2].copy_from_slice(&sum);
                    }
                }
                4 => {
                    for i in (stride..row.len()).step_by(4) {
                        let prev = endian.u32(&row[i - stride..i - stride + 4]);
                        let cur = endian.u32(&row[i..i + 4]);
                        let sum = match endian {
                            Endian::Le => prev.wrapping_add(cur).to_le_bytes(),
                            Endian::Be => prev.wrapping_add(cur).to_be_bytes(),
                        };
                        row[i..i + 4].copy_from_slice(&sum);
                    }
                }
                8 => {
                    for i in (stride..row.len()).step_by(8) {
                        let prev = endian.u64(&row[i - stride..i - stride + 8]);
                        let cur = endian.u64(&row[i..i + 8]);
                        let sum = match endian {
                            Endian::Le => prev.wrapping_add(cur).to_le_bytes(),
                            Endian::Be => prev.wrapping_add(cur).to_be_bytes(),
                        };
                        row[i..i + 8].copy_from_slice(&sum);
                    }
                }
                _ => {}
            }
        }
    } else if predictor == 3 && (bytes_per_sample == 4 || bytes_per_sample == 8) {
        let samples_in_row = row_pixels * spp;
        let mut scratch = vec![0u8; row_bytes];
        for row in buf.chunks_exact_mut(row_bytes) {
            for i in 1..row.len() {
                row[i] = row[i].wrapping_add(row[i - 1]);
            }
            for s in 0..samples_in_row {
                for b in 0..bytes_per_sample {
                    let byte = row[b * samples_in_row + s];
                    let dst_idx = if matches!(endian, Endian::Le) {
                        s * bytes_per_sample + (bytes_per_sample - 1 - b)
                    } else {
                        s * bytes_per_sample + b
                    };
                    scratch[dst_idx] = byte;
                }
            }
            row.copy_from_slice(&scratch);
        }
    }
}

impl ParsedGeoTiff {
    fn open(path: &Path) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|e| format!("Failed to open TIFF: {e}"))?;
        let file_len = file
            .metadata()
            .map_err(|e| format!("Failed to stat TIFF: {e}"))?
            .len();
        if file_len < 16 {
            return Err("File is too small to be a valid TIFF".to_owned());
        }
        let mut hdr = [0u8; 16];
        file.read_exact(&mut hdr)
            .map_err(|e| format!("Failed to read TIFF header: {e}"))?;
        let endian = match &hdr[0..2] {
            b"II" => Endian::Le,
            b"MM" => Endian::Be,
            _ => return Err("Invalid TIFF byte-order magic".to_owned()),
        };
        let magic = endian.u16(&hdr[2..4]);
        let (is_big, ifd_offset) = match magic {
            42 => (false, u64::from(endian.u32(&hdr[4..8]))),
            43 => {
                let off_size = endian.u16(&hdr[4..6]);
                if off_size != 8 {
                    return Err("Unsupported BigTIFF offset size".to_owned());
                }
                (true, endian.u64(&hdr[8..16]))
            }
            _ => return Err("Unsupported TIFF magic number".to_owned()),
        };
        if ifd_offset == 0 || ifd_offset >= file_len {
            return Err("Invalid TIFF IFD0 offset".to_owned());
        }

        let (num_entries, entry_size, entries_start) = if is_big {
            let cnt_bytes = read_exact_at(&mut file, ifd_offset, 8, file_len)?;
            (endian.u64(&cnt_bytes) as usize, 20usize, ifd_offset + 8)
        } else {
            let cnt_bytes = read_exact_at(&mut file, ifd_offset, 2, file_len)?;
            (usize::from(endian.u16(&cnt_bytes)), 12usize, ifd_offset + 2)
        };
        if num_entries == 0 || num_entries > 4096 {
            return Err("Unreasonable TIFF IFD entry count".to_owned());
        }
        let table = read_exact_at(&mut file, entries_start, num_entries * entry_size, file_len)?;

        let mut tags = std::collections::HashMap::<u16, IfdEntry>::with_capacity(num_entries);
        for chunk in table.chunks_exact(entry_size) {
            let tag = endian.u16(&chunk[0..2]);
            let field_type = endian.u16(&chunk[2..4]);
            let (count, val_slice, inline_cap) = if is_big {
                (endian.u64(&chunk[4..12]), &chunk[12..20], 8u64)
            } else {
                (u64::from(endian.u32(&chunk[4..8])), &chunk[8..12], 4u64)
            };
            let Some(elem_sz) = tiff_type_size(field_type) else {
                continue;
            };
            let total_bytes = count.saturating_mul(elem_sz);
            let is_inline = total_bytes <= inline_cap;
            let mut inline_bytes = [0u8; 8];
            inline_bytes[..val_slice.len()].copy_from_slice(val_slice);
            let offset = if is_big {
                endian.u64(val_slice)
            } else {
                u64::from(endian.u32(val_slice))
            };
            tags.insert(
                tag,
                IfdEntry {
                    field_type,
                    count,
                    inline_bytes,
                    offset,
                    is_inline,
                },
            );
        }

        let get_first_u64 = |f: &mut File, tag: u16| -> Result<Option<u64>, String> {
            let Some(e) = tags.get(&tag) else {
                return Ok(None);
            };
            Ok(read_u64_vec(f, file_len, endian, e)?.into_iter().next())
        };

        let width = get_first_u64(&mut file, 256)?
            .filter(|&v| v > 0 && v <= 500_000)
            .ok_or_else(|| "Missing or invalid ImageWidth".to_owned())?
            as usize;
        let height = get_first_u64(&mut file, 257)?
            .filter(|&v| v > 0 && v <= 500_000)
            .ok_or_else(|| "Missing or invalid ImageLength".to_owned())?
            as usize;
        let bps = get_first_u64(&mut file, 258)?.unwrap_or(8) as u16;
        let compression = get_first_u64(&mut file, 259)?.unwrap_or(1) as u16;
        let samples_per_pixel = get_first_u64(&mut file, 277)?.unwrap_or(1) as u16;
        let planar_config = get_first_u64(&mut file, 284)?.unwrap_or(1) as u16;
        if planar_config != 1 && !(planar_config == 2 && samples_per_pixel <= 1) {
            return Err(format!(
                "Unsupported TIFF PlanarConfiguration {planar_config} for {samples_per_pixel} samples/pixel"
            ));
        }
        let predictor = get_first_u64(&mut file, 317)?.unwrap_or(1) as u16;
        let sample_format = get_first_u64(&mut file, 339)?.unwrap_or(1) as u16;

        let nodata = if let Some(e) = tags.get(&42113) {
            let raw = read_entry_bytes(&mut file, file_len, e, 256)?;
            let s = String::from_utf8_lossy(&raw);
            let cleaned = s.trim_matches(|c: char| c == '\0' || c.is_whitespace());
            cleaned.parse::<f64>().ok()
        } else {
            None
        };

        // GeoKeyDirectoryTag (34735)
        let gk_entry = tags
            .get(&34735)
            .ok_or_else(|| "GeoTIFF missing GeoKeyDirectoryTag (34735)".to_owned())?;
        let gk = read_u16_vec(&mut file, file_len, endian, gk_entry)?;
        if gk.len() < 4 {
            return Err("Malformed GeoKeyDirectoryTag".to_owned());
        }
        let num_keys = usize::from(gk[3]);
        let mut model_type: Option<u16> = None;
        let mut raster_type: Option<u16> = None;
        let mut geographic_epsg: Option<u32> = None;
        let mut projected_epsg: Option<u32> = None;
        for k in 0..num_keys {
            let base = 4 + k * 4;
            if base + 3 >= gk.len() {
                break;
            }
            let (key_id, loc, val) = (gk[base], gk[base + 1], gk[base + 3]);
            if loc == 0 {
                match key_id {
                    1024 => model_type = Some(val),
                    1025 => raster_type = Some(val),
                    2048 if val > 0 && val != 32767 => geographic_epsg = Some(u32::from(val)),
                    3072 if val > 0 && val != 32767 => projected_epsg = Some(u32::from(val)),
                    _ => {}
                }
            }
        }
        let epsg = match model_type {
            Some(1) => projected_epsg,
            Some(2) => geographic_epsg,
            _ => projected_epsg.or(geographic_epsg),
        }
        .ok_or_else(|| "GeoTIFF lacks a recognizable EPSG CRS code".to_owned())?;

        // Georeferencing extent
        let extent = if let Some(m_entry) = tags.get(&34264) {
            let m = read_f64_vec(&mut file, file_len, endian, m_entry)?;
            if m.len() < 12 || !m.iter().take(8).all(|v| v.is_finite()) {
                return Err("Invalid ModelTransformationTag".to_owned());
            }
            let half = if raster_type == Some(2) { 0.5 } else { 0.0 };
            let corners = [
                (-half, -half),
                (width as f64 - half, -half),
                (-half, height as f64 - half),
                (width as f64 - half, height as f64 - half),
            ];
            let (mut xmin, mut xmax) = (f64::INFINITY, f64::NEG_INFINITY);
            let (mut ymin, mut ymax) = (f64::INFINITY, f64::NEG_INFINITY);
            for (c, r) in corners {
                let x = m[0] * c + m[1] * r + m[3];
                let y = m[4] * c + m[5] * r + m[7];
                xmin = xmin.min(x);
                xmax = xmax.max(x);
                ymin = ymin.min(y);
                ymax = ymax.max(y);
            }
            [xmin, ymin, xmax, ymax]
        } else if let (Some(scale_e), Some(tie_e)) = (tags.get(&33550), tags.get(&33922)) {
            let sc = read_f64_vec(&mut file, file_len, endian, scale_e)?;
            let tp = read_f64_vec(&mut file, file_len, endian, tie_e)?;
            if sc.len() < 2
                || tp.len() < 6
                || !sc[0].is_finite()
                || !sc[1].is_finite()
                || sc[0] <= 0.0
                || sc[1] <= 0.0
                || !tp[0].is_finite()
                || !tp[1].is_finite()
                || !tp[3].is_finite()
                || !tp[4].is_finite()
            {
                return Err("Invalid ModelPixelScaleTag or ModelTiepointTag".to_owned());
            }
            let half = if raster_type == Some(2) { 0.5 } else { 0.0 };
            let x0 = tp[3] - (tp[0] + half) * sc[0];
            let y0 = tp[4] + (tp[1] + half) * sc[1];
            [
                x0,
                y0 - height as f64 * sc[1],
                x0 + width as f64 * sc[0],
                y0,
            ]
        } else {
            return Err("GeoTIFF missing geotransform tags (33550/33922 or 34264)".to_owned());
        };

        if !extent.iter().all(|v| v.is_finite()) || extent[0] >= extent[2] || extent[1] >= extent[3]
        {
            return Err("GeoTIFF has degenerate or non-finite extent".to_owned());
        }

        let (is_tiled, tile_w, tile_h, rows_per_strip, block_offsets, block_counts) =
            if let (Some(to), Some(tc)) = (tags.get(&324), tags.get(&325)) {
                let tw = get_first_u64(&mut file, 322)?
                    .filter(|&v| v > 0)
                    .ok_or_else(|| "Missing TileWidth".to_owned())?
                    as usize;
                let th = get_first_u64(&mut file, 323)?
                    .filter(|&v| v > 0)
                    .ok_or_else(|| "Missing TileLength".to_owned())?
                    as usize;
                let offs = read_u64_vec(&mut file, file_len, endian, to)?;
                let cnts = read_u64_vec(&mut file, file_len, endian, tc)?;
                let expected_blocks = width
                    .div_ceil(tw)
                    .checked_mul(height.div_ceil(th))
                    .ok_or_else(|| "TIFF tile count overflow".to_owned())?;
                if offs.len() != cnts.len()
                    || offs.len() < expected_blocks
                    || !cnts.iter().any(|&c| c > 0)
                {
                    return Err("Invalid or truncated TileOffsets/TileByteCounts".to_owned());
                }
                (true, tw, th, height, offs, cnts)
            } else if let (Some(so), Some(sc)) = (tags.get(&273), tags.get(&279)) {
                let rps = get_first_u64(&mut file, 278)?
                    .unwrap_or(height as u64)
                    .clamp(1, height as u64) as usize;
                let offs = read_u64_vec(&mut file, file_len, endian, so)?;
                let cnts = read_u64_vec(&mut file, file_len, endian, sc)?;
                let expected_blocks = height.div_ceil(rps);
                if offs.len() != cnts.len()
                    || offs.len() < expected_blocks
                    || !cnts.iter().any(|&c| c > 0)
                {
                    return Err("Invalid or truncated StripOffsets/StripByteCounts".to_owned());
                }
                (false, width, rps, rps, offs, cnts)
            } else {
                return Err("TIFF missing strip or tile data tags".to_owned());
            };

        Ok(Self {
            file,
            file_len,
            endian,
            meta: GeoTiffMeta {
                width,
                height,
                epsg,
                extent,
            },
            bps,
            sample_format,
            samples_per_pixel,
            compression,
            predictor,
            nodata,
            is_tiled,
            tile_w,
            tile_h,
            rows_per_strip,
            block_offsets,
            block_counts,
        })
    }

    fn decode_block(&mut self, idx: usize) -> Result<(Vec<u8>, usize, usize), String> {
        let off = *self
            .block_offsets
            .get(idx)
            .ok_or_else(|| "Block index out of range".to_owned())?;
        let cnt = *self
            .block_counts
            .get(idx)
            .ok_or_else(|| "Block count out of range".to_owned())?;
        if cnt == 0 || cnt as usize > MAX_TIFF_BLOCK_BYTES {
            return Err("TIFF block byte count invalid or too large".to_owned());
        }
        let (bw, bh) = if self.is_tiled {
            (self.tile_w, self.tile_h)
        } else {
            let row_start = idx.saturating_mul(self.rows_per_strip);
            let rows = self
                .meta
                .height
                .saturating_sub(row_start)
                .min(self.rows_per_strip);
            (self.meta.width, rows)
        };
        let bytes_per_sample = usize::from(self.bps / 8);
        let spp = usize::from(self.samples_per_pixel.max(1));
        let expected = bw
            .checked_mul(bh)
            .and_then(|v| v.checked_mul(spp))
            .and_then(|v| v.checked_mul(bytes_per_sample))
            .ok_or_else(|| "TIFF block size overflow".to_owned())?;
        if expected == 0 || expected > MAX_TIFF_BLOCK_BYTES {
            return Err("TIFF decoded block size exceeds limit".to_owned());
        }

        let raw = read_exact_at(&mut self.file, off, cnt as usize, self.file_len)?;
        let mut decoded = match self.compression {
            1 => raw,
            5 => decode_tiff_lzw(&raw, expected)?,
            8 | 32946 => {
                let mut dec = ZlibDecoder::new(raw.as_slice()).take((expected as u64) + 1);
                let mut out = Vec::with_capacity(expected);
                dec.read_to_end(&mut out)
                    .map_err(|e| format!("TIFF deflate decode failed: {e}"))?;
                out
            }
            other => return Err(format!("Unsupported TIFF compression {other}")),
        };
        if decoded.len() < expected {
            return Err("TIFF decoded block truncated".to_owned());
        }
        decoded.truncate(expected);
        if self.predictor == 2 || self.predictor == 3 {
            unapply_predictor(&mut decoded, bw, spp, self.bps, self.predictor, self.endian);
        }
        Ok((decoded, bw, bh))
    }

    fn decode_sample(&self, bytes: &[u8]) -> Result<f64, String> {
        let e = self.endian;
        match (self.sample_format, self.bps) {
            (1, 8) => Ok(f64::from(bytes[0])),
            (1, 16) => Ok(f64::from(e.u16(bytes))),
            (2, 16) => Ok(f64::from(e.u16(bytes) as i16)),
            (3, 32) => Ok(f64::from(f32::from_bits(e.u32(bytes)))),
            (3, 64) => Ok(e.f64(bytes)),
            (sf, bps) => Err(format!("Unsupported TIFF sample format ({sf}, {bps}-bit)")),
        }
    }

    fn is_nodata(&self, v: f64) -> bool {
        if !v.is_finite() {
            return true;
        }
        if let Some(nd) = self.nodata {
            if nd.is_nan() {
                return false;
            }
            return (v - nd).abs() <= 1e-6 * nd.abs().max(1.0);
        }
        false
    }
}

pub(crate) fn read_geotiff_meta(path: &Path) -> Result<GeoTiffMeta, ShellError> {
    let parsed = ParsedGeoTiff::open(path).map_err(|e| err("QGIS_EXPORT_INVALID_TIFF", e))?;
    Ok(parsed.meta)
}

#[cfg(test)]
pub(crate) fn estimate_geotiff_p98_abs(path: &Path) -> Result<Option<f64>, ShellError> {
    let mut tiff = ParsedGeoTiff::open(path).map_err(|e| err("QGIS_EXPORT_INVALID_TIFF", e))?;
    let total_pixels = tiff.meta.width.saturating_mul(tiff.meta.height);
    let px_stride = (total_pixels / P98_TARGET_SAMPLES).max(1);
    let spp = usize::from(tiff.samples_per_pixel.max(1));
    let bps_bytes = usize::from(tiff.bps / 8);
    if bps_bytes == 0 {
        return Err(err("QGIS_EXPORT_INVALID_TIFF", "Invalid BitsPerSample."));
    }
    let pixel_bytes = spp * bps_bytes;
    let tiles_x = if tiff.is_tiled {
        tiff.meta.width.div_ceil(tiff.tile_w)
    } else {
        1
    };

    let mut vals = Vec::with_capacity(P98_TARGET_SAMPLES.min(total_pixels));
    let mut global_idx = 0usize;

    for b_idx in 0..tiff.block_offsets.len() {
        let (x_origin, y_origin) = if tiff.is_tiled {
            (
                (b_idx % tiles_x) * tiff.tile_w,
                (b_idx / tiles_x) * tiff.tile_h,
            )
        } else {
            (0, b_idx * tiff.rows_per_strip)
        };
        let (bw_est, bh_est) = if tiff.is_tiled {
            (tiff.tile_w, tiff.tile_h)
        } else {
            (
                tiff.meta.width,
                tiff.meta
                    .height
                    .saturating_sub(y_origin)
                    .min(tiff.rows_per_strip),
            )
        };
        let valid_w = tiff.meta.width.saturating_sub(x_origin).min(bw_est);
        let valid_h = tiff.meta.height.saturating_sub(y_origin).min(bh_est);
        if tiff.block_counts[b_idx] == 0 {
            global_idx += valid_w * valid_h;
            continue;
        }
        let (buf, bw, bh) = tiff
            .decode_block(b_idx)
            .map_err(|e| err("QGIS_EXPORT_INVALID_TIFF", e))?;
        let valid_w = tiff.meta.width.saturating_sub(x_origin).min(bw);
        let valid_h = tiff.meta.height.saturating_sub(y_origin).min(bh);

        for r in 0..valid_h {
            let row_off = r * bw * pixel_bytes;
            for c in 0..valid_w {
                let idx = global_idx;
                global_idx += 1;
                if !idx.is_multiple_of(px_stride) {
                    continue;
                }
                let off = row_off + c * pixel_bytes;
                let v = tiff
                    .decode_sample(&buf[off..off + bps_bytes])
                    .map_err(|e| err("QGIS_EXPORT_INVALID_TIFF", e))?;
                if !tiff.is_nodata(v) {
                    vals.push(v.abs());
                }
            }
        }
    }

    if vals.is_empty() {
        return Ok(None);
    }
    vals.sort_by(f64::total_cmp);
    let p98 = vals[(((vals.len() - 1) as f64 * 0.98).round() as usize).min(vals.len() - 1)];
    if p98.is_finite() && p98 >= 1e-4 {
        Ok(Some(p98))
    } else {
        Ok(None)
    }
}

pub(crate) fn estimate_geotiff_robust_bounds(
    path: &Path,
    kind: insar_colormap::BoundsKind,
) -> Result<Option<insar_colormap::RobustBoundsEstimate>, ShellError> {
    let mut tiff = ParsedGeoTiff::open(path).map_err(|e| err("QGIS_EXPORT_INVALID_TIFF", e))?;
    let total_pixels = tiff.meta.width.saturating_mul(tiff.meta.height);
    let px_stride = (total_pixels / P98_TARGET_SAMPLES).max(1);
    let spp = usize::from(tiff.samples_per_pixel.max(1));
    let bps_bytes = usize::from(tiff.bps / 8);
    if bps_bytes == 0 {
        return Err(err("QGIS_EXPORT_INVALID_TIFF", "Invalid BitsPerSample."));
    }
    let pixel_bytes = spp * bps_bytes;
    let tiles_x = if tiff.is_tiled {
        tiff.meta.width.div_ceil(tiff.tile_w)
    } else {
        1
    };

    let mut vals = Vec::with_capacity(P98_TARGET_SAMPLES.min(total_pixels));
    let mut global_idx = 0usize;

    for b_idx in 0..tiff.block_offsets.len() {
        let (x_origin, y_origin) = if tiff.is_tiled {
            (
                (b_idx % tiles_x) * tiff.tile_w,
                (b_idx / tiles_x) * tiff.tile_h,
            )
        } else {
            (0, b_idx * tiff.rows_per_strip)
        };
        let (bw_est, bh_est) = if tiff.is_tiled {
            (tiff.tile_w, tiff.tile_h)
        } else {
            (
                tiff.meta.width,
                tiff.meta
                    .height
                    .saturating_sub(y_origin)
                    .min(tiff.rows_per_strip),
            )
        };
        let valid_w = tiff.meta.width.saturating_sub(x_origin).min(bw_est);
        let valid_h = tiff.meta.height.saturating_sub(y_origin).min(bh_est);
        if tiff.block_counts[b_idx] == 0 {
            global_idx += valid_w * valid_h;
            continue;
        }
        let (buf, bw, bh) = tiff
            .decode_block(b_idx)
            .map_err(|e| err("QGIS_EXPORT_INVALID_TIFF", e))?;
        let valid_w = tiff.meta.width.saturating_sub(x_origin).min(bw);
        let valid_h = tiff.meta.height.saturating_sub(y_origin).min(bh);

        for r in 0..valid_h {
            let row_off = r * bw * pixel_bytes;
            for c in 0..valid_w {
                let idx = global_idx;
                global_idx += 1;
                if !idx.is_multiple_of(px_stride) {
                    continue;
                }
                let off = row_off + c * pixel_bytes;
                let v = tiff
                    .decode_sample(&buf[off..off + bps_bytes])
                    .map_err(|e| err("QGIS_EXPORT_INVALID_TIFF", e))?;
                if !tiff.is_nodata(v) {
                    vals.push(v);
                }
            }
        }
    }

    if vals.is_empty() {
        return Ok(None);
    }
    Ok(Some(insar_colormap::estimate_robust_insar_bounds(
        &vals, kind,
    )))
}

// ---------------------------------------------------------------------------
// DEM Source wrapper (insar_burst_l2::GeoTiffDem + ParsedGeoTiff WGS84 fallback)
// ---------------------------------------------------------------------------

enum DemSource {
    BurstDem(Box<GeoTiffDem>),
    ParsedWgs84 {
        width: usize,
        height: usize,
        bbox: [f64; 4],
        data: Vec<f32>,
    },
}

impl DemSource {
    fn open(path: &Path) -> Result<Self, ShellError> {
        if let Ok(dem) = GeoTiffDem::open(path) {
            return Ok(Self::BurstDem(Box::new(dem)));
        }
        let mut tiff = ParsedGeoTiff::open(path).map_err(|e| err("MDOW_DEM_READ_FAILED", e))?;
        if tiff.meta.epsg != 4326 {
            return Err(err(
                "MDOW_DEM_READ_FAILED",
                format!("DEM must be EPSG:4326 (found EPSG:{}).", tiff.meta.epsg),
            ));
        }
        if !matches!(
            (tiff.sample_format, tiff.bps),
            (1, 8) | (1, 16) | (2, 16) | (3, 32) | (3, 64)
        ) {
            return Err(err(
                "MDOW_DEM_READ_FAILED",
                format!(
                    "Unsupported DEM format (sample_format={}, bps={}).",
                    tiff.sample_format, tiff.bps
                ),
            ));
        }
        let (w, h) = (tiff.meta.width, tiff.meta.height);
        let total = w
            .checked_mul(h)
            .filter(|&n| n > 0 && n <= MAX_PARSED_DEM_PIXELS)
            .ok_or_else(|| {
                err(
                    "MDOW_DEM_READ_FAILED",
                    "DEM dimensions exceed fallback buffer limit.",
                )
            })?;
        let mut data = vec![f32::NAN; total];
        let spp = usize::from(tiff.samples_per_pixel.max(1));
        let bps_bytes = usize::from(tiff.bps / 8);
        let pixel_bytes = spp * bps_bytes;
        let tiles_x = if tiff.is_tiled {
            w.div_ceil(tiff.tile_w)
        } else {
            1
        };
        for b_idx in 0..tiff.block_offsets.len() {
            if tiff.block_counts[b_idx] == 0 {
                continue;
            }
            let (buf, bw, bh) = tiff
                .decode_block(b_idx)
                .map_err(|e| err("MDOW_DEM_READ_FAILED", e))?;
            let (x_origin, y_origin) = if tiff.is_tiled {
                (
                    (b_idx % tiles_x) * tiff.tile_w,
                    (b_idx / tiles_x) * tiff.tile_h,
                )
            } else {
                (0, b_idx * tiff.rows_per_strip)
            };
            let valid_w = w.saturating_sub(x_origin).min(bw);
            let valid_h = h.saturating_sub(y_origin).min(bh);
            for r in 0..valid_h {
                let row_off = r * bw * pixel_bytes;
                let dst_row = (y_origin + r) * w + x_origin;
                for c in 0..valid_w {
                    let off = row_off + c * pixel_bytes;
                    let v = tiff
                        .decode_sample(&buf[off..off + bps_bytes])
                        .map_err(|e| err("MDOW_DEM_READ_FAILED", e))?;
                    if !tiff.is_nodata(v) {
                        data[dst_row + c] = v as f32;
                    }
                }
            }
        }
        Ok(Self::ParsedWgs84 {
            width: w,
            height: h,
            bbox: tiff.meta.extent,
            data,
        })
    }

    fn bbox_wgs84(&self) -> [f64; 4] {
        match self {
            Self::BurstDem(d) => d.bbox_wgs84(),
            Self::ParsedWgs84 { bbox, .. } => *bbox,
        }
    }

    fn width(&self) -> usize {
        match self {
            Self::BurstDem(d) => d.width(),
            Self::ParsedWgs84 { width, .. } => *width,
        }
    }

    fn height(&self) -> usize {
        match self {
            Self::BurstDem(d) => d.height(),
            Self::ParsedWgs84 { height, .. } => *height,
        }
    }

    fn sample_parsed_bilinear(
        width: usize,
        height: usize,
        bbox: [f64; 4],
        data: &[f32],
        lat: f64,
        lon: f64,
    ) -> Option<f64> {
        let [west, south, east, north] = bbox;
        if lon < west || lon > east || lat < south || lat > north {
            return None;
        }
        let fx = ((lon - west) / (east - west)) * (width as f64) - 0.5;
        let fy = ((north - lat) / (north - south)) * (height as f64) - 0.5;
        let c0 = fx.floor().clamp(0.0, (width - 1) as f64) as usize;
        let r0 = fy.floor().clamp(0.0, (height - 1) as f64) as usize;
        let c1 = (c0 + 1).min(width - 1);
        let r1 = (r0 + 1).min(height - 1);
        let tx = (fx - c0 as f64).clamp(0.0, 1.0);
        let ty = (fy - r0 as f64).clamp(0.0, 1.0);
        let z00 = f64::from(data[r0 * width + c0]);
        let z10 = f64::from(data[r0 * width + c1]);
        let z01 = f64::from(data[r1 * width + c0]);
        let z11 = f64::from(data[r1 * width + c1]);
        if z00.is_finite() && z10.is_finite() && z01.is_finite() && z11.is_finite() {
            let top = z00 * (1.0 - tx) + z10 * tx;
            let bot = z01 * (1.0 - tx) + z11 * tx;
            Some(top * (1.0 - ty) + bot * ty)
        } else {
            let nr = fy.round().clamp(0.0, (height - 1) as f64) as usize;
            let nc = fx.round().clamp(0.0, (width - 1) as f64) as usize;
            let v = f64::from(data[nr * width + nc]);
            v.is_finite().then_some(v)
        }
    }
}

pub fn mdow_flat_neutral_gray() -> u8 {
    (MDOW_ALTITUDE_DEG.to_radians().sin() * 255.0)
        .round()
        .clamp(0.0, 255.0) as u8
}

/// Computes Mark (1992) MDOW 8-bit grayscale hillshade over a north-up elevation grid.
pub fn compute_mdow_grid(
    elev: &[f32],
    width: usize,
    height: usize,
    dx_m: f64,
    dy_m: f64,
    z_factor: f64,
) -> Result<Vec<u8>, String> {
    let expected = width
        .checked_mul(height)
        .filter(|&n| n > 0)
        .ok_or_else(|| "MDOW grid dimensions must be non-zero without overflow.".to_owned())?;
    if elev.len() != expected {
        return Err(format!(
            "MDOW buffer length {} != {width}x{height}.",
            elev.len()
        ));
    }
    if !dx_m.is_finite()
        || !dy_m.is_finite()
        || dx_m <= 0.0
        || dy_m <= 0.0
        || !z_factor.is_finite()
        || z_factor <= 0.0
    {
        return Err("MDOW dx_m, dy_m, and z_factor must be finite and positive.".to_owned());
    }

    let z_rad = (90.0 - MDOW_ALTITUDE_DEG).to_radians();
    let (cos_z, sin_z) = (z_rad.cos(), z_rad.sin());
    let az_rads = MDOW_AZIMUTHS_DEG.map(f64::to_radians);
    let mut out = vec![mdow_flat_neutral_gray(); expected];

    let sample = |r: isize, c: isize, ctr: f64| -> f64 {
        let rr = r.clamp(0, (height - 1) as isize) as usize;
        let cc = c.clamp(0, (width - 1) as isize) as usize;
        let v = elev[rr * width + cc] as f64;
        if v.is_finite() {
            v
        } else {
            ctr
        }
    };

    for r in 0..height {
        let ri = r as isize;
        for c in 0..width {
            let ctr = elev[r * width + c] as f64;
            if !ctr.is_finite() {
                continue;
            }
            let ci = c as isize;
            let a = sample(ri - 1, ci - 1, ctr);
            let b = sample(ri - 1, ci, ctr);
            let c_ne = sample(ri - 1, ci + 1, ctr);
            let d = sample(ri, ci - 1, ctr);
            let f = sample(ri, ci + 1, ctr);
            let g = sample(ri + 1, ci - 1, ctr);
            let h = sample(ri + 1, ci, ctr);
            let i = sample(ri + 1, ci + 1, ctr);

            let dz_dx = ((c_ne + 2.0 * f + i) - (a + 2.0 * d + g)) / (8.0 * dx_m);
            let dz_dy_s = ((g + 2.0 * h + i) - (a + 2.0 * b + c_ne)) / (8.0 * dy_m);
            let grad = dz_dx.hypot(dz_dy_s);
            if !grad.is_finite() || grad < FLAT_SLOPE_EPS {
                continue;
            }
            let slope = (z_factor * grad).atan();
            let (cos_s, sin_s) = (slope.cos(), slope.sin());
            let aspect = (-dz_dx).atan2(dz_dy_s).rem_euclid(std::f64::consts::TAU);

            let (mut ws, mut wt, mut raw) = (0.0, 0.0, 0.0);
            for az in az_rads {
                let hk = (cos_z * cos_s + sin_z * sin_s * (az - aspect).cos()).clamp(0.0, 1.0);
                let wk = (aspect - az).sin().powi(2);
                ws += wk * hk;
                wt += wk;
                raw += hk;
            }
            let mdow = if wt > FLAT_SLOPE_EPS {
                ws / wt
            } else {
                raw / 4.0
            };
            out[r * width + c] = (mdow.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    Ok(out)
}

/// Pixel-level Multiply blend (`out_rgb = round(def_rgb * mdow_gray / 255)`, preserving alpha).
pub fn blend_deformation_with_mdow(def_rgba: &[u8], mdow_gray: &[u8]) -> Result<Vec<u8>, String> {
    let expected = mdow_gray
        .len()
        .checked_mul(4)
        .ok_or_else(|| "Multiply blend overflow.".to_owned())?;
    if def_rgba.len() != expected {
        return Err(format!("RGBA length {} != {expected}.", def_rgba.len()));
    }
    let mut out = vec![0u8; def_rgba.len()];
    for (idx, &gray) in mdow_gray.iter().enumerate() {
        let (g, b) = (u16::from(gray), idx * 4);
        out[b] = ((u16::from(def_rgba[b]) * g + 127) / 255) as u8;
        out[b + 1] = ((u16::from(def_rgba[b + 1]) * g + 127) / 255) as u8;
        out[b + 2] = ((u16::from(def_rgba[b + 2]) * g + 127) / 255) as u8;
        out[b + 3] = def_rgba[b + 3];
    }
    Ok(out)
}

#[cfg(target_os = "macos")]
fn is_macos_root_symlink(path: &Path) -> bool {
    let exp = match path.to_str() {
        Some("/var") => "private/var",
        Some("/tmp") => "private/tmp",
        Some("/etc") => "private/etc",
        _ => return false,
    };
    fs::read_link(path)
        .is_ok_and(|t| t.to_string_lossy() == exp || t.to_string_lossy() == format!("/{exp}"))
}

#[cfg(not(target_os = "macos"))]
fn is_macos_root_symlink(_path: &Path) -> bool {
    false
}

fn is_absolute_cross_platform(raw: &str) -> bool {
    if raw.starts_with('/') {
        return true;
    }
    let b = raw.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

fn is_blocked_unix_system_dir(path: &Path) -> bool {
    if path == Path::new("/") {
        return true;
    }
    let lower = path.to_string_lossy().to_ascii_lowercase();
    let trimmed = lower.trim_end_matches('/');
    if trimmed == "/var" || trimmed == "/private/var" {
        return true;
    }
    if trimmed.starts_with("/var/") || trimmed.starts_with("/private/var/") {
        let allowed_temp = trimmed.starts_with("/var/folders/")
            || trimmed.starts_with("/private/var/folders/")
            || trimmed.starts_with("/var/tmp/")
            || trimmed.starts_with("/private/var/tmp/");
        return !allowed_temp;
    }
    const BLOCKED: &[&str] = &[
        "/etc",
        "/private/etc",
        "/system",
        "/library",
        "/usr",
        "/bin",
        "/sbin",
        "/dev",
        "/proc",
        "/sys",
        "/boot",
        "/root",
    ];
    BLOCKED
        .iter()
        .any(|p| trimmed == *p || trimmed.starts_with(&format!("{p}/")))
}

fn is_blocked_windows_system_dir(raw: &str) -> bool {
    let norm = raw.trim().replace('/', "\\").to_ascii_lowercase();
    let trimmed = norm.trim_end_matches('\\');
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        return true;
    }
    let mut blocked = vec![
        r"c:\windows".to_owned(),
        r"c:\program files".to_owned(),
        r"c:\program files (x86)".to_owned(),
        r"c:\programdata".to_owned(),
        r"c:\system volume information".to_owned(),
        r"c:\$recycle.bin".to_owned(),
    ];
    for var in [
        "SystemRoot",
        "windir",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
    ] {
        if let Ok(val) = std::env::var(var) {
            let n = val
                .trim()
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_ascii_lowercase();
            if !n.is_empty() {
                blocked.push(n);
            }
        }
    }
    blocked
        .iter()
        .any(|p| trimmed == *p || trimmed.starts_with(&format!("{p}\\")))
}

fn normalize_cmp_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped =
        strip_windows_verbatim_disk_prefix(&raw).unwrap_or_else(|_| raw.trim().to_owned());
    let mut norm = stripped.replace('\\', "/");
    while norm.len() > 1 && norm.ends_with('/') {
        norm.pop();
    }
    let b = norm.as_bytes();
    if cfg!(windows) || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') {
        norm.make_ascii_lowercase();
    }
    norm
}

fn canonicalize_existing_prefix(path: &Path) -> Option<PathBuf> {
    let mut suffix: Vec<&std::ffi::OsStr> = Vec::new();
    for ancestor in path.ancestors() {
        if let Ok(mut canon) = fs::canonicalize(ancestor) {
            for comp in suffix.iter().rev() {
                canon.push(comp);
            }
            return Some(canon);
        }
        if let Some(name) = ancestor.file_name() {
            suffix.push(name);
        } else {
            break;
        }
    }
    None
}

fn is_same_or_descendant(candidate: &Path, ancestor: &Path) -> bool {
    let mut c_keys = vec![normalize_cmp_key(candidate)];
    if let Some(canon) = canonicalize_existing_prefix(candidate) {
        let k = normalize_cmp_key(&canon);
        if !c_keys.contains(&k) {
            c_keys.push(k);
        }
    }
    let mut a_keys = vec![normalize_cmp_key(ancestor)];
    if let Some(canon) = canonicalize_existing_prefix(ancestor) {
        let k = normalize_cmp_key(&canon);
        if !a_keys.contains(&k) {
            a_keys.push(k);
        }
    }
    c_keys.iter().any(|ck| {
        a_keys.iter().any(|ak| {
            !ak.is_empty() && (ck == ak || ck.strip_prefix(ak).is_some_and(|r| r.starts_with('/')))
        })
    })
}

fn is_sensitive_cred_or_vault(path: &Path, data_root: Option<&Path>) -> bool {
    if let Some(root) = data_root {
        if is_same_or_descendant(path, root) {
            return true;
        }
    }
    let norm = path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    let trimmed = norm.trim_end_matches('/');
    const CRED_SEGMENTS: &[&str] = &[
        "/.ssh",
        "/.aws",
        "/.gnupg",
        "/.config",
        "/.kube",
        "/library/keychains",
        "/appdata/roaming",
        "/appdata/local/microsoft/credentials",
        "/appdata/local/google/cloud sdk",
    ];
    if CRED_SEGMENTS
        .iter()
        .any(|seg| trimmed.ends_with(seg) || trimmed.contains(&format!("{seg}/")))
    {
        return true;
    }
    if let Ok(val) = std::env::var("APPDATA") {
        let n = val
            .trim()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase();
        if !n.is_empty() && (trimmed == n || trimmed.starts_with(&format!("{n}/"))) {
            return true;
        }
    }
    false
}

/// Validates an output directory path (absolute, no control chars, no UNC/device paths,
/// no `..`, no symlinks, no OS system/credential dirs, and no EOStage data_root vault).
pub(crate) fn validate_output_dir_path_with_root(
    label: &str,
    raw: &str,
    data_root: Option<&Path>,
) -> Result<PathBuf, ShellError> {
    let trimmed = raw.trim();
    if raw.chars().any(char::is_control) || trimmed.is_empty() {
        return Err(err(
            "TERRAIN_SHADING_INVALID_PATH",
            format!("{label} is invalid."),
        ));
    }
    let cleaned = strip_windows_verbatim_disk_prefix(trimmed).map_err(|_| {
        err(
            "TERRAIN_SHADING_UNSAFE_PATH",
            format!("{label} path is unsafe."),
        )
    })?;
    let path = PathBuf::from(&cleaned);
    if cleaned.starts_with("\\\\")
        || cleaned.starts_with("//")
        || (!path.is_absolute() && !is_absolute_cross_platform(&cleaned))
        || path.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(err(
            "TERRAIN_SHADING_UNSAFE_PATH",
            format!("{label} path is unsafe."),
        ));
    }
    if is_blocked_unix_system_dir(&path)
        || is_blocked_windows_system_dir(&cleaned)
        || is_sensitive_cred_or_vault(&path, data_root)
    {
        return Err(err(
            "TERRAIN_SHADING_UNSAFE_PATH",
            format!("{label} points to a protected system or credential directory."),
        ));
    }
    let mut accum = PathBuf::new();
    for comp in path.components() {
        accum.push(comp.as_os_str());
        if let Ok(md) = fs::symlink_metadata(&accum) {
            if md.file_type().is_symlink() && !is_macos_root_symlink(&accum) {
                return Err(err(
                    "TERRAIN_SHADING_UNSAFE_PATH",
                    format!("{label} uses a symlink."),
                ));
            }
            if accum == path && !md.is_dir() {
                return Err(err(
                    "TERRAIN_SHADING_UNSAFE_PATH",
                    format!("{label} is not a directory."),
                ));
            }
        }
    }
    if let Some(canon) = canonicalize_existing_prefix(&path) {
        let canon_str = strip_windows_verbatim_disk_prefix(&canon.to_string_lossy())
            .unwrap_or_else(|_| canon.to_string_lossy().into_owned());
        let canon_clean = PathBuf::from(&canon_str);
        if is_blocked_unix_system_dir(&canon_clean)
            || is_blocked_windows_system_dir(&canon_str)
            || is_sensitive_cred_or_vault(&canon_clean, data_root)
        {
            return Err(err(
                "TERRAIN_SHADING_UNSAFE_PATH",
                format!("{label} resolves to a protected directory."),
            ));
        }
    }
    Ok(path)
}

fn lat_to_merc_y(lat_deg: f64) -> f64 {
    let rad = lat_deg
        .clamp(-MAX_MERCATOR_LAT_DEG, MAX_MERCATOR_LAT_DEG)
        .to_radians();
    (std::f64::consts::FRAC_PI_4 + rad * 0.5).tan().ln()
}

fn merc_y_to_lat(y: f64) -> f64 {
    (2.0 * y.exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees()
}

fn sample_dem_grid(
    dem: &DemSource,
    w: usize,
    h: usize,
    bbox: [f64; 4],
    merc: bool,
) -> Result<Vec<f32>, ShellError> {
    let [west, south, east, north] = bbox;
    let (lon_span, lat_span) = (east - west, north - south);
    let (ys, yn) = (lat_to_merc_y(south), lat_to_merc_y(north));
    let mut elev = vec![f32::NAN; w * h];

    match dem {
        DemSource::BurstDem(gdem) => {
            let subgrid = gdem
                .extract_subgrid(bbox, 0.01)
                .map_err(|e| err("MDOW_DEM_READ_FAILED", e))?;
            for r in 0..h {
                let fy = (r as f64 + 0.5) / h as f64;
                let lat = if merc {
                    merc_y_to_lat(yn - fy * (yn - ys))
                } else {
                    north - fy * lat_span
                };
                for c in 0..w {
                    let lon = west + ((c as f64 + 0.5) / w as f64) * lon_span;
                    let sampled = if let Some(ref sg) = subgrid {
                        sg.sample_bilinear(lat, lon)
                    } else {
                        gdem.sample_bilinear(lat, lon)
                            .map_err(|e| err("MDOW_DEM_READ_FAILED", e))?
                    };
                    if let Some(v) = sampled {
                        elev[r * w + c] = v as f32;
                    }
                }
            }
        }
        DemSource::ParsedWgs84 {
            width,
            height,
            bbox: db,
            data,
        } => {
            for r in 0..h {
                let fy = (r as f64 + 0.5) / h as f64;
                let lat = if merc {
                    merc_y_to_lat(yn - fy * (yn - ys))
                } else {
                    north - fy * lat_span
                };
                for c in 0..w {
                    let lon = west + ((c as f64 + 0.5) / w as f64) * lon_span;
                    if let Some(v) =
                        DemSource::sample_parsed_bilinear(*width, *height, *db, data, lat, lon)
                    {
                        elev[r * w + c] = v as f32;
                    }
                }
            }
        }
    }
    Ok(elev)
}

fn encode_grayscale_png(width: usize, height: usize, gray: &[u8]) -> Result<Vec<u8>, ShellError> {
    let mut scanlines = Vec::with_capacity(height * (width + 1));
    for row in gray.chunks_exact(width) {
        scanlines.push(0u8);
        scanlines.extend_from_slice(row);
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&scanlines)
        .map_err(|e| err("MDOW_PNG_ENCODE_ERROR", e))?;
    let idat = enc.finish().map_err(|e| err("MDOW_PNG_ENCODE_ERROR", e))?;

    let mut png = Vec::with_capacity(64 + idat.len());
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(height as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
    for (kind, data) in [
        (b"IHDR", ihdr.as_slice()),
        (b"IDAT", idat.as_slice()),
        (b"IEND", &[][..]),
    ] {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        png.extend_from_slice(kind);
        png.extend_from_slice(data);
        let mut h = Crc32Hasher::new();
        h.update(kind);
        h.update(data);
        png.extend_from_slice(&h.finalize().to_be_bytes());
    }
    Ok(png)
}

fn atomic_tmp_path(dir: &Path, ext: &str) -> PathBuf {
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        ^ (TMP_NONCE.fetch_add(1, Ordering::Relaxed) as u128);
    dir.join(format!(".tmp_mdow_{}_{n:x}{ext}", std::process::id()))
}

fn ensure_writable_target(target: &Path) -> Result<(), ShellError> {
    if let Ok(md) = fs::symlink_metadata(target) {
        if md.file_type().is_symlink() || md.is_dir() {
            return Err(err(
                "TERRAIN_SHADING_UNSAFE_PATH",
                "Target must not be symlink/dir.",
            ));
        }
    }
    Ok(())
}

fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), ShellError> {
    ensure_writable_target(target)?;
    let parent = target
        .parent()
        .ok_or_else(|| err("TERRAIN_SHADING_UNSAFE_PATH", "No parent."))?;
    let tmp = atomic_tmp_path(parent, "");
    if let Err(e) = File::create(&tmp).and_then(|mut f| {
        f.write_all(bytes)?;
        f.sync_all()
    }) {
        let _ = fs::remove_file(&tmp);
        return Err(err("MDOW_IO_ERROR", e));
    }
    fs::rename(&tmp, target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        err("MDOW_IO_ERROR", e)
    })
}

pub fn generate_mdow_hillshade_sync(
    req: &MdowHillshadeRequest,
) -> Result<MdowHillshadeResponse, ShellError> {
    generate_mdow_hillshade_sync_with_root(req, None)
}

pub(crate) fn generate_mdow_hillshade_sync_with_root(
    req: &MdowHillshadeRequest,
    data_root: Option<&Path>,
) -> Result<MdowHillshadeResponse, ShellError> {
    let dem_path = validate_input_file_path("dem_path", &req.dem_path)?;
    let out_dir = validate_output_dir_path_with_root("output_dir", &req.output_dir, data_root)?;
    let z_factor = req.z_factor.unwrap_or(MDOW_DEFAULT_Z_FACTOR);
    if !z_factor.is_finite() || z_factor <= 0.0 || z_factor > 50.0 {
        return Err(err(
            "MDOW_INVALID_PARAM",
            "z_factor must be in (0.0, 50.0].",
        ));
    }
    let max_dim = req
        .max_dim_px
        .unwrap_or(DEFAULT_MAX_DIM_PX)
        .clamp(MIN_DIM_PX, MAX_DIM_PX);

    let dem = DemSource::open(&dem_path)?;
    let dem_bbox = dem.bbox_wgs84();
    let b = req.target_wgs84_bbox.unwrap_or(dem_bbox);
    if !b.iter().all(|v| v.is_finite())
        || b[0] < -180.0
        || b[2] > 180.0
        || b[1] < -90.0
        || b[3] > 90.0
        || b[0] >= b[2]
        || b[1] >= b[3]
    {
        return Err(err("MDOW_INVALID_BBOX", "target_wgs84_bbox is invalid."));
    }
    if b[2] <= dem_bbox[0] || b[0] >= dem_bbox[2] || b[3] <= dem_bbox[1] || b[1] >= dem_bbox[3] {
        return Err(err(
            "MDOW_DEM_NO_OVERLAP",
            "target_wgs84_bbox does not overlap DEM coverage.",
        ));
    }

    let [west, south, east, north] = b;
    let (lon_span, lat_span) = (east - west, north - south);
    let my_span = (lat_to_merc_y(north) - lat_to_merc_y(south)).max(1e-9);
    let mx_span = lon_span.to_radians().max(1e-9);

    let (width, height) = match (req.target_width, req.target_height) {
        (Some(tw), Some(th)) => (
            (tw as usize).clamp(MIN_DIM_PX, MAX_DIM_PX),
            (th as usize).clamp(MIN_DIM_PX, MAX_DIM_PX),
        ),
        (Some(tw), None) => {
            let w = (tw as usize).clamp(MIN_DIM_PX, MAX_DIM_PX);
            let h =
                ((w as f64 * (my_span / mx_span)).round() as usize).clamp(MIN_DIM_PX, MAX_DIM_PX);
            (w, h)
        }
        (None, Some(th)) => {
            let h = (th as usize).clamp(MIN_DIM_PX, MAX_DIM_PX);
            let w =
                ((h as f64 * (mx_span / my_span)).round() as usize).clamp(MIN_DIM_PX, MAX_DIM_PX);
            (w, h)
        }
        (None, None) => {
            let dem_lon = (dem_bbox[2] - dem_bbox[0]).max(1e-12);
            let dem_lat = (dem_bbox[3] - dem_bbox[1]).max(1e-12);
            let native_w = ((lon_span / dem_lon) * dem.width() as f64).ceil() as usize;
            let native_h = ((lat_span / dem_lat) * dem.height() as f64).ceil() as usize;
            if mx_span >= my_span {
                let w = max_dim.min(native_w.max(MIN_DIM_PX)).max(MIN_DIM_PX);
                let h =
                    ((w as f64 * (my_span / mx_span)).round() as usize).clamp(MIN_DIM_PX, max_dim);
                (w, h)
            } else {
                let h = max_dim.min(native_h.max(MIN_DIM_PX)).max(MIN_DIM_PX);
                let w =
                    ((h as f64 * (mx_span / my_span)).round() as usize).clamp(MIN_DIM_PX, max_dim);
                (w, h)
            }
        }
    };

    let cos_lat = (0.5 * (south + north)).to_radians().cos().abs().max(0.05);
    let dx_m = ((lon_span / width as f64) * 111_320.0 * cos_lat).max(1e-3);
    let dy_m = ((lat_span / height as f64) * 110_574.0).max(1e-3);

    let elev_merc = sample_dem_grid(&dem, width, height, b, true)?;
    if !elev_merc.iter().any(|v| v.is_finite()) {
        return Err(err(
            "MDOW_DEM_NO_OVERLAP",
            "DEM contains zero finite elevation samples within target_wgs84_bbox.",
        ));
    }
    let mdow_gray = compute_mdow_grid(&elev_merc, width, height, dx_m, dy_m, z_factor)
        .map_err(|e| err("MDOW_COMPUTE_FAILED", e))?;

    fs::create_dir_all(&out_dir).map_err(|e| err("MDOW_IO_ERROR", e))?;
    let png_bytes = encode_grayscale_png(width, height, &mdow_gray)?;
    let png_path = out_dir.join("mdow_hillshade_3857.png");
    write_file_atomic(&png_path, &png_bytes)?;

    let geotiff_path = if req.write_geotiff.unwrap_or(false) {
        let elev_wgs = sample_dem_grid(&dem, width, height, b, false)?;
        let mut mdow_wgs = compute_mdow_grid(&elev_wgs, width, height, dx_m, dy_m, z_factor)
            .map_err(|e| err("MDOW_COMPUTE_FAILED", e))?;
        // write_wgs84_u8_geotiff sets GDAL_NODATA="0"; reserve 0 strictly for DEM NoData
        // and clamp all finite-DEM hillshade pixels to 1..=255 so deep shadows stay opaque.
        for (px, &z) in mdow_wgs.iter_mut().zip(elev_wgs.iter()) {
            if z.is_finite() {
                *px = (*px).max(1);
            } else {
                *px = 0;
            }
        }
        let target = out_dir.join("mdow_hillshade.tif");
        ensure_writable_target(&target)?;
        let tmp = atomic_tmp_path(&out_dir, ".tif");
        write_wgs84_u8_geotiff(
            &tmp,
            width,
            height,
            &mdow_wgs,
            west,
            north,
            lon_span / width as f64,
            lat_span / height as f64,
        )
        .map_err(|e| {
            let _ = fs::remove_file(&tmp);
            err("MDOW_TIFF_ENCODE_FAILED", e)
        })?;
        fs::rename(&tmp, &target).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            err("MDOW_IO_ERROR", e)
        })?;
        Some(target.to_string_lossy().into_owned())
    } else {
        None
    };

    Ok(MdowHillshadeResponse {
        png_path: png_path.to_string_lossy().into_owned(),
        png_data_url: format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&png_bytes)
        ),
        geotiff_path,
        wgs84_bbox: b,
        width,
        height,
        azimuths_deg: MDOW_AZIMUTHS_DEG,
        altitude_deg: MDOW_ALTITUDE_DEG,
        z_factor,
    })
}

#[tauri::command]
pub async fn generate_mdow_hillshade(
    window: WebviewWindow,
    request: MdowHillshadeRequest,
) -> Result<MdowHillshadeResponse, ShellError> {
    validate_application_window(&window)?;
    let data_root = window
        .app_handle()
        .try_state::<crate::agent::AgentHostState>()
        .and_then(|s| s.application().data_root());
    tauri::async_runtime::spawn_blocking(move || {
        generate_mdow_hillshade_sync_with_root(&request, data_root.as_deref())
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use insar_burst_l2::write_wgs84_float32_geotiff;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = atomic_tmp_path(&std::env::temp_dir(), &format!("_{tag}"));
        fs::create_dir_all(&d).expect("mkdir");
        d
    }

    #[allow(clippy::too_many_arguments)]
    fn write_test_uint16_wgs84_geotiff(
        path: &Path,
        width: usize,
        height: usize,
        pixels: &[u16],
        west: f64,
        north: f64,
        dx: f64,
        dy: f64,
    ) {
        let mut buf: Vec<u8> = Vec::new();
        buf.extend_from_slice(b"II");
        buf.extend_from_slice(&42u16.to_le_bytes());
        buf.extend_from_slice(&8u32.to_le_bytes());
        let num_entries: u16 = 13;
        buf.extend_from_slice(&num_entries.to_le_bytes());
        let ifd_start = buf.len();
        buf.resize(ifd_start + usize::from(num_entries) * 12 + 4, 0);

        let scale_off = buf.len() as u32;
        for v in [dx, dy, 0.0_f64] {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        let tie_off = buf.len() as u32;
        for v in [0.0_f64, 0.0, 0.0, west, north, 0.0] {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        let gk_off = buf.len() as u32;
        for v in [
            1u16, 1, 0, 3, 1024, 0, 1, 2, 1025, 0, 1, 1, 2048, 0, 1, 4326,
        ] {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        let data_off = buf.len() as u32;
        for &p in pixels {
            buf.extend_from_slice(&p.to_le_bytes());
        }
        let byte_count = (pixels.len() * 2) as u32;

        let entries: [(u16, u16, u32, u32); 13] = [
            (256, 4, 1, width as u32),
            (257, 4, 1, height as u32),
            (258, 3, 1, 16),
            (259, 3, 1, 1),
            (262, 3, 1, 1),
            (273, 4, 1, data_off),
            (277, 3, 1, 1),
            (278, 4, 1, height as u32),
            (279, 4, 1, byte_count),
            (339, 3, 1, 1), // UInt
            (33550, 12, 3, scale_off),
            (33922, 12, 6, tie_off),
            (34735, 3, 16, gk_off),
        ];
        for (i, (tag, ty, cnt, val)) in entries.into_iter().enumerate() {
            let p = ifd_start + i * 12;
            buf[p..p + 2].copy_from_slice(&tag.to_le_bytes());
            buf[p + 2..p + 4].copy_from_slice(&ty.to_le_bytes());
            buf[p + 4..p + 8].copy_from_slice(&cnt.to_le_bytes());
            buf[p + 8..p + 12].copy_from_slice(&val.to_le_bytes());
        }
        fs::write(path, &buf).expect("write uint16 geotiff");
    }

    #[test]
    fn flat_terrain_produces_uniform_neutral_gray() {
        let g = compute_mdow_grid(&[1250.0_f32; 1024], 32, 32, 30.0, 30.0, 1.5).expect("ok");
        assert!(g.iter().all(|&v| v == mdow_flat_neutral_gray()));
    }

    #[test]
    fn sloped_terrain_shows_directional_shading_symmetry_and_bounds() {
        let (w, h) = (33usize, 33usize);
        let mut elev = vec![0.0_f32; w * h];
        for r in 0..h {
            for c in 0..w {
                let d = ((c as f64 - 16.0) * 30.0).hypot((r as f64 - 16.0) * 30.0);
                elev[r * w + c] = (500.0 - 0.5 * d).max(0.0) as f32;
            }
        }
        let g = compute_mdow_grid(&elev, w, h, 30.0, 30.0, 1.0).expect("cone");
        assert!(g[10 * w + 10] > g[22 * w + 22]);
        assert!((g[16 * w + 10] as i16 - g[10 * w + 10] as i16).abs() <= 1);
        assert!((g[22 * w + 10] as i16 - g[10 * w + 16] as i16).abs() <= 1);
    }

    #[test]
    fn nan_dem_pixels_do_not_panic_or_corrupt_neighbors() {
        let mut elev = [100.0_f32; 81];
        (elev[40], elev[0], elev[80]) = (f32::NAN, f32::INFINITY, f32::NEG_INFINITY);
        let g = compute_mdow_grid(&elev, 9, 9, 30.0, 30.0, 1.5).expect("nan");
        let n = mdow_flat_neutral_gray();
        assert_eq!([g[40], g[0], g[80], g[41]], [n, n, n, n]);
    }

    #[test]
    fn multiply_blend_exactness_rounding_and_alpha_preservation() {
        // 128*128 = 16384; (16384 + 127) / 255 = 64; 100*254 = 25400 -> (25400+127)/255 = 100 (not 99)
        let rgba = [255, 128, 0, 200, 100, 200, 50, 0, 255, 255, 255, 255];
        let gray = [128, 254, 146];
        assert_eq!(
            blend_deformation_with_mdow(&rgba, &gray).expect("b"),
            vec![128, 64, 0, 200, 100, 199, 50, 0, 146, 146, 146, 255]
        );
        assert!(blend_deformation_with_mdow(&rgba[..8], &gray).is_err());
    }

    #[test]
    fn steep_se_cliff_clamps_to_one_and_dem_nan_writes_zero_in_geotiff() {
        let dir = tmp_dir("cliff_nodata");
        let dem = dir.join("cliff.tif");
        // Steep ESE-facing cliff (opposite mean MDOW illumination 292.5 deg WNW, raw MDOW = 0) with a NaN corner in the NW.
        let (w, h) = (24usize, 24usize);
        let mut elev = vec![0.0_f32; w * h];
        for r in 0..h {
            for c in 0..w {
                // Elevation drops rapidly toward East and moderately toward South -> ~112 deg ESE cliff
                elev[r * w + c] = 20000.0 - (c as f32) * 300.0 - (r as f32) * 130.0;
            }
        }
        // Create a NaN block at the top-left corner so bilinear sampling returns None there.
        for r in 0..4 {
            for c in 0..4 {
                elev[r * w + c] = f32::NAN;
            }
        }
        write_wgs84_float32_geotiff(&dem, w, h, &elev, 100.0, 31.0, 0.001, 0.001).expect("dem");
        let resp = generate_mdow_hillshade_sync(&MdowHillshadeRequest {
            dem_path: dem.to_string_lossy().into_owned(),
            output_dir: dir.join("out").to_string_lossy().into_owned(),
            target_width: Some(24),
            target_height: Some(24),
            z_factor: Some(1.5),
            write_geotiff: Some(true),
            ..Default::default()
        })
        .expect("mdow");
        let tif_path = PathBuf::from(resp.geotiff_path.expect("tif"));
        let mut parsed = ParsedGeoTiff::open(&tif_path).expect("parse mdow tif");
        let mut full_buf = Vec::with_capacity(24 * 24);
        for b_idx in 0..parsed.block_offsets.len() {
            let (buf, bw, _bh) = parsed.decode_block(b_idx).expect("decode");
            assert_eq!(bw, 24);
            full_buf.extend_from_slice(&buf);
        }
        assert_eq!(full_buf.len(), 24 * 24);
        // Top-left NaN pixel must be encoded as 0 (GDAL_NODATA)
        assert_eq!(full_buf[0], 0);
        // Steep SE-facing finite interior pixels must be clamped to 1 (never 0)
        assert_eq!(full_buf[12 * 24 + 12], 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn supports_uint16_dem_disjoint_bbox_rejection_and_native_span_capping() {
        let dir = tmp_dir("uint16_span");
        let dem = dir.join("dem_u16.tif");
        let (w, h) = (64usize, 64usize);
        let px: Vec<u16> = (0..w * h)
            .map(|i| 1000 + ((i / w) * 8 + (i % w) * 6) as u16)
            .collect();
        write_test_uint16_wgs84_geotiff(&dem, w, h, &px, 100.0, 32.0, 0.01, 0.01);

        // Disjoint bbox must fail closed with MDOW_DEM_NO_OVERLAP
        let err_disjoint = generate_mdow_hillshade_sync(&MdowHillshadeRequest {
            dem_path: dem.to_string_lossy().into_owned(),
            output_dir: dir.join("out_bad").to_string_lossy().into_owned(),
            target_wgs84_bbox: Some([120.0, 10.0, 121.0, 11.0]),
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(err_disjoint.code, "MDOW_DEM_NO_OVERLAP");

        // Small AOI subtending ~16x16 native DEM pixels must NOT be upsampled to 64x64
        let resp_small = generate_mdow_hillshade_sync(&MdowHillshadeRequest {
            dem_path: dem.to_string_lossy().into_owned(),
            output_dir: dir.join("out_small").to_string_lossy().into_owned(),
            target_wgs84_bbox: Some([100.10, 31.50, 100.26, 31.66]),
            max_dim_px: Some(1024),
            ..Default::default()
        })
        .expect("uint16 small aoi");
        assert!(resp_small.width <= 20 && resp_small.height <= 20);

        // Explicit target_width/target_height overrides native capping
        let resp_explicit = generate_mdow_hillshade_sync(&MdowHillshadeRequest {
            dem_path: dem.to_string_lossy().into_owned(),
            output_dir: dir.join("out_exp").to_string_lossy().into_owned(),
            target_wgs84_bbox: Some([100.10, 31.50, 100.26, 31.66]),
            target_width: Some(48),
            target_height: Some(36),
            ..Default::default()
        })
        .expect("explicit dims");
        assert_eq!((resp_explicit.width, resp_explicit.height), (48, 36));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn end_to_end_geotiff_dem_writes_valid_png_and_optional_geotiff() {
        let dir = tmp_dir("e2e");
        let dem = dir.join("dem.tif");
        let elev: Vec<f32> = (0..576)
            .map(|i| 500.0 + (i / 24) as f32 * 15.0 + (i % 24) as f32 * 10.0)
            .collect();
        write_wgs84_float32_geotiff(&dem, 24, 24, &elev, 100.0, 31.0, 0.001, 0.001).expect("dem");
        let resp = generate_mdow_hillshade_sync(&MdowHillshadeRequest {
            dem_path: dem.to_string_lossy().into_owned(),
            output_dir: dir.join("out").to_string_lossy().into_owned(),
            max_dim_px: Some(64),
            z_factor: Some(1.5),
            write_geotiff: Some(true),
            ..Default::default()
        })
        .expect("mdow");
        assert_eq!(
            &fs::read(&resp.png_path).expect("png")[0..8],
            b"\x89PNG\r\n\x1a\n"
        );
        assert!(resp.png_data_url.starts_with("data:image/png;base64,"));
        assert_eq!(
            &fs::read(resp.geotiff_path.expect("tif")).expect("read")[0..2],
            b"II"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_traversal_unc_system_credential_vault_and_symlinks() {
        use std::os::unix::fs::symlink;
        let dir = tmp_dir("sec");
        let vault = dir.join("vault_root");
        fs::create_dir_all(&vault).expect("vault");
        let real = dir.join("r.tif");
        write_wgs84_float32_geotiff(&real, 8, 8, &[100.0_f32; 64], 100.0, 31.0, 0.01, 0.01)
            .expect("dem");
        let (ldem, rout, lout) = (dir.join("l.tif"), dir.join("out"), dir.join("lout"));
        fs::create_dir_all(&rout).expect("mkdir");
        symlink(&real, &ldem).expect("s1");
        symlink(&rout, &lout).expect("s2");
        for (d, o) in [(&ldem, &rout), (&real, &lout)] {
            assert!(generate_mdow_hillshade_sync(&MdowHillshadeRequest {
                dem_path: d.to_string_lossy().into_owned(),
                output_dir: o.to_string_lossy().into_owned(),
                max_dim_px: Some(32),
                ..Default::default()
            })
            .is_err());
        }
        for bad in [
            "/tmp/../etc",
            "\\\\srv\\share\\out",
            "//srv/share/out",
            "\\\\?\\UNC\\srv\\share",
            "\\\\.\\PhysicalDrive0",
            "rel/dir",
            "/",
            "/etc",
            "/System/Library",
            "/var/log",
            "C:\\Windows\\System32",
            "/Users/demo/.ssh",
            "/Users/demo/.aws/sub",
            "/Users/demo/.config/eostage",
        ] {
            assert!(
                validate_output_dir_path_with_root("output_dir", bad, None).is_err(),
                "Expected rejection for {bad}"
            );
        }
        assert!(validate_output_dir_path_with_root(
            "output_dir",
            &vault.join("sub").to_string_lossy(),
            Some(&vault)
        )
        .is_err());
        // 2-level non-existent output_dir inside data_root (including canonicalized root mismatch)
        let nested_two_lvl = vault.join("new_lvl1").join("new_lvl2");
        assert!(validate_output_dir_path_with_root(
            "output_dir",
            &nested_two_lvl.to_string_lossy(),
            Some(&vault)
        )
        .is_err());
        let canon_vault = fs::canonicalize(&vault).expect("canon vault");
        assert!(validate_output_dir_path_with_root(
            "output_dir",
            &nested_two_lvl.to_string_lossy(),
            Some(&canon_vault)
        )
        .is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    /// Minimal MSB-first TIFF 6.0 LZW encoder (early-change bit widths) for unit testing.
    fn encode_tiff_lzw(data: &[u8]) -> Vec<u8> {
        const CLEAR_CODE: u16 = 256;
        const EOI_CODE: u16 = 257;
        const MAX_TABLE: usize = 4096;

        let mut out = Vec::new();
        let mut bit_buf: u32 = 0;
        let mut bits_in_buf: u8 = 0;
        let mut write_code = |code: u16, width: u8| {
            bit_buf = (bit_buf << width) | u32::from(code);
            bits_in_buf += width;
            while bits_in_buf >= 8 {
                bits_in_buf -= 8;
                out.push(((bit_buf >> bits_in_buf) & 0xFF) as u8);
            }
        };

        let mut table: std::collections::HashMap<(u16, u8), u16> = std::collections::HashMap::new();
        let mut next_code: usize = 258;
        let mut code_width: u8 = 9;
        write_code(CLEAR_CODE, code_width);

        if let Some(&first) = data.first() {
            let mut cur = u16::from(first);
            for &b in &data[1..] {
                if let Some(&existing) = table.get(&(cur, b)) {
                    cur = existing;
                } else {
                    write_code(cur, code_width);
                    if next_code < MAX_TABLE {
                        table.insert((cur, b), next_code as u16);
                        next_code += 1;
                        match next_code {
                            512 => code_width = 10,
                            1024 => code_width = 11,
                            2048 => code_width = 12,
                            _ => {}
                        }
                    } else {
                        write_code(CLEAR_CODE, code_width);
                        table.clear();
                        next_code = 258;
                        code_width = 9;
                    }
                    cur = u16::from(b);
                }
            }
            write_code(cur, code_width);
        }
        write_code(EOI_CODE, code_width);
        if bits_in_buf > 0 {
            out.push(((bit_buf << (8 - bits_in_buf)) & 0xFF) as u8);
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn write_custom_geotiff(
        path: &Path,
        big_endian: bool,
        width: usize,
        height: usize,
        bps: u16,
        sample_format: u16,
        spp: u16,
        planar_config: u16,
        compression: u16,
        predictor: u16,
        tile_dims: Option<(usize, usize)>,
        blocks: &[Option<Vec<u8>>],
    ) {
        let put_u16 = |b: &mut Vec<u8>, v: u16| {
            if big_endian {
                b.extend_from_slice(&v.to_be_bytes());
            } else {
                b.extend_from_slice(&v.to_le_bytes());
            }
        };
        let put_u32 = |b: &mut Vec<u8>, v: u32| {
            if big_endian {
                b.extend_from_slice(&v.to_be_bytes());
            } else {
                b.extend_from_slice(&v.to_le_bytes());
            }
        };
        let put_f64 = |b: &mut Vec<u8>, v: f64| {
            if big_endian {
                b.extend_from_slice(&v.to_be_bytes());
            } else {
                b.extend_from_slice(&v.to_le_bytes());
            }
        };

        let mut buf: Vec<u8> = Vec::new();
        buf.extend_from_slice(if big_endian { b"MM" } else { b"II" });
        put_u16(&mut buf, 42);
        put_u32(&mut buf, 8);

        // Entries: Width, Height, BPS, Compression, Photometric, SPP, PlanarConfig,
        // Predictor, SampleFormat, Scale, Tie, GeoKeys + (tiled: 4 tags | stripped: 3 tags)
        let num_entries: u16 = if tile_dims.is_some() { 16 } else { 15 };
        put_u16(&mut buf, num_entries);
        let ifd_start = buf.len();
        buf.resize(ifd_start + usize::from(num_entries) * 12 + 4, 0);

        let scale_off = buf.len() as u32;
        for v in [0.001_f64, 0.001, 0.0] {
            put_f64(&mut buf, v);
        }
        let tie_off = buf.len() as u32;
        for v in [0.0_f64, 0.0, 0.0, 100.0, 31.0, 0.0] {
            put_f64(&mut buf, v);
        }
        let gk_off = buf.len() as u32;
        for v in [
            1u16, 1, 0, 3, 1024, 0, 1, 2, 1025, 0, 1, 1, 2048, 0, 1, 4326,
        ] {
            put_u16(&mut buf, v);
        }

        let mut offs = Vec::with_capacity(blocks.len());
        let mut cnts = Vec::with_capacity(blocks.len());
        for blk in blocks {
            if let Some(bytes) = blk {
                offs.push(buf.len() as u32);
                cnts.push(bytes.len() as u32);
                buf.extend_from_slice(bytes);
            } else {
                offs.push(0);
                cnts.push(0);
            }
        }
        let offs_val = if offs.len() == 1 {
            offs[0]
        } else {
            let p = buf.len() as u32;
            for &o in &offs {
                put_u32(&mut buf, o);
            }
            p
        };
        let cnts_val = if cnts.len() == 1 {
            cnts[0]
        } else {
            let p = buf.len() as u32;
            for &c in &cnts {
                put_u32(&mut buf, c);
            }
            p
        };

        let inline_u16 = |v: u16| -> [u8; 4] {
            let b = if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            };
            [b[0], b[1], 0, 0]
        };
        let inline_u32 = |v: u32| -> [u8; 4] {
            if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };

        let mut entries: Vec<(u16, u16, u32, [u8; 4])> = vec![
            (256, 4, 1, inline_u32(width as u32)),
            (257, 4, 1, inline_u32(height as u32)),
            (258, 3, 1, inline_u16(bps)),
            (259, 3, 1, inline_u16(compression)),
            (262, 3, 1, inline_u16(1)),
            (277, 3, 1, inline_u16(spp)),
            (284, 3, 1, inline_u16(planar_config)),
            (317, 3, 1, inline_u16(predictor)),
            (339, 3, 1, inline_u16(sample_format)),
            (33550, 12, 3, inline_u32(scale_off)),
            (33922, 12, 6, inline_u32(tie_off)),
            (34735, 3, 16, inline_u32(gk_off)),
        ];
        if let Some((tw, th)) = tile_dims {
            entries.push((322, 4, 1, inline_u32(tw as u32)));
            entries.push((323, 4, 1, inline_u32(th as u32)));
            entries.push((324, 4, offs.len() as u32, inline_u32(offs_val)));
            entries.push((325, 4, cnts.len() as u32, inline_u32(cnts_val)));
        } else {
            entries.push((273, 4, offs.len() as u32, inline_u32(offs_val)));
            entries.push((278, 4, 1, inline_u32(height as u32)));
            entries.push((279, 4, cnts.len() as u32, inline_u32(cnts_val)));
        }
        entries.sort_by_key(|e| e.0);

        for (i, (tag, ty, cnt, val)) in entries.into_iter().enumerate() {
            let p = ifd_start + i * 12;
            let mut rec = Vec::with_capacity(12);
            put_u16(&mut rec, tag);
            put_u16(&mut rec, ty);
            put_u32(&mut rec, cnt);
            rec.extend_from_slice(&val);
            buf[p..p + 12].copy_from_slice(&rec);
        }
        fs::write(path, &buf).expect("write custom geotiff");
    }

    #[test]
    fn supports_tiff_lzw_compression_for_dem_and_p98() {
        let dir = tmp_dir("lzw");
        let dem = dir.join("dem_lzw.tif");
        let (w, h) = (32usize, 32usize);
        let mut raw = Vec::with_capacity(w * h * 4);
        for r in 0..h {
            for c in 0..w {
                let elev = 500.0_f32 + (r as f32) * 12.0 + (c as f32) * 8.0;
                raw.extend_from_slice(&elev.to_le_bytes());
            }
        }
        let lzw_bytes = encode_tiff_lzw(&raw);
        assert!(lzw_bytes.len() < raw.len());
        write_custom_geotiff(
            &dem,
            false,
            w,
            h,
            32,
            3,
            1,
            1,
            5,
            1,
            None,
            &[Some(lzw_bytes)],
        );

        let p98 = estimate_geotiff_p98_abs(&dem)
            .expect("p98 ok")
            .expect("some p98");
        assert!(
            (p98 - 1076.0).abs() < 40.0,
            "unexpected LZW P98 value: {p98}"
        );

        let resp = generate_mdow_hillshade_sync(&MdowHillshadeRequest {
            dem_path: dem.to_string_lossy().into_owned(),
            output_dir: dir.join("out").to_string_lossy().into_owned(),
            target_width: Some(32),
            target_height: Some(32),
            ..Default::default()
        })
        .expect("lzw dem mdow");
        assert_eq!((resp.width, resp.height), (32, 32));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn handles_sparse_zero_byte_tiles_and_rejects_all_empty_block_tables() {
        let dir = tmp_dir("sparse");
        let sparse_tif = dir.join("sparse_tiled.tif");
        let (w, h, tw, th) = (32usize, 32usize, 16usize, 16usize);
        let mut tile1 = Vec::with_capacity(tw * th * 4);
        let mut tile2 = Vec::with_capacity(tw * th * 4);
        for r in 0..th {
            for c in 0..tw {
                tile1.extend_from_slice(&(100.0_f32 + (r + c) as f32).to_le_bytes());
                tile2.extend_from_slice(&(-(50.0_f32 + (r * 2 + c) as f32)).to_le_bytes());
            }
        }
        // Tiles 0 and 3 are GDAL sparse zero-byte tiles (cnt == 0).
        write_custom_geotiff(
            &sparse_tif,
            false,
            w,
            h,
            32,
            3,
            1,
            1,
            1,
            1,
            Some((tw, th)),
            &[None, Some(tile1), Some(tile2), None],
        );

        let p98 = estimate_geotiff_p98_abs(&sparse_tif)
            .expect("sparse p98 ok")
            .expect("some p98");
        assert!(
            (p98 - 128.0).abs() < 5.0,
            "unexpected sparse tiled P98: {p98}"
        );

        let resp = generate_mdow_hillshade_sync(&MdowHillshadeRequest {
            dem_path: sparse_tif.to_string_lossy().into_owned(),
            output_dir: dir.join("out").to_string_lossy().into_owned(),
            target_width: Some(32),
            target_height: Some(32),
            ..Default::default()
        })
        .expect("sparse dem mdow");
        assert_eq!((resp.width, resp.height), (32, 32));

        // All-empty block table must fail closed
        let empty_tif = dir.join("all_empty.tif");
        write_custom_geotiff(
            &empty_tif,
            false,
            w,
            h,
            32,
            3,
            1,
            1,
            1,
            1,
            Some((tw, th)),
            &[None, None, None, None],
        );
        assert!(ParsedGeoTiff::open(&empty_tif).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn decodes_big_endian_predictor2_16_32_64_and_predictor3_float32() {
        // Direct Big-Endian Predictor 2 round-trip for 16-bit, 32-bit, and 64-bit samples
        let u16_vals: [u16; 4] = [100, 125, 110, 400];
        let mut b16 = Vec::new();
        for i in 0..u16_vals.len() {
            let d = if i == 0 {
                u16_vals[0]
            } else {
                u16_vals[i].wrapping_sub(u16_vals[i - 1])
            };
            b16.extend_from_slice(&d.to_be_bytes());
        }
        unapply_predictor(&mut b16, 4, 1, 16, 2, Endian::Be);
        let decoded16: Vec<u16> = b16
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| Endian::Be.u16(c))
            .collect();
        assert_eq!(decoded16, u16_vals);

        let u32_vals: [u32; 4] = [1000, 50_000, 49_000, 1_000_000];
        let mut b32 = Vec::new();
        for i in 0..u32_vals.len() {
            let d = if i == 0 {
                u32_vals[0]
            } else {
                u32_vals[i].wrapping_sub(u32_vals[i - 1])
            };
            b32.extend_from_slice(&d.to_be_bytes());
        }
        unapply_predictor(&mut b32, 4, 1, 32, 2, Endian::Be);
        let decoded32: Vec<u32> = b32
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| Endian::Be.u32(c))
            .collect();
        assert_eq!(decoded32, u32_vals);

        let u64_vals: [u64; 4] = [10, 1_000_000_000_000, 999_999_999_500, 5_000_000_000_000];
        let mut b64 = Vec::new();
        for i in 0..u64_vals.len() {
            let d = if i == 0 {
                u64_vals[0]
            } else {
                u64_vals[i].wrapping_sub(u64_vals[i - 1])
            };
            b64.extend_from_slice(&d.to_be_bytes());
        }
        unapply_predictor(&mut b64, 4, 1, 64, 2, Endian::Be);
        let decoded64: Vec<u64> = b64
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| Endian::Be.u64(c))
            .collect();
        assert_eq!(decoded64, u64_vals);

        // Full Big-Endian ("MM") Deflate + Predictor 3 Float32 GeoTIFF
        let dir = tmp_dir("be_pred3");
        let tif = dir.join("be_pred3_f32.tif");
        let (w, h) = (16usize, 16usize);
        let mut pred_bytes = Vec::with_capacity(w * h * 4);
        for r in 0..h {
            let row_vals: Vec<f32> = (0..w).map(|c| (r * 5 + c) as f32 * 0.5 - 20.0).collect();
            let mut planar = vec![0u8; w * 4];
            for (s, &v) in row_vals.iter().enumerate() {
                let be = v.to_be_bytes();
                for b in 0..4 {
                    planar[b * w + s] = be[b];
                }
            }
            for i in (1..planar.len()).rev() {
                planar[i] = planar[i].wrapping_sub(planar[i - 1]);
            }
            pred_bytes.extend_from_slice(&planar);
        }
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&pred_bytes).expect("deflate");
        let deflated = enc.finish().expect("finish");

        write_custom_geotiff(&tif, true, w, h, 32, 3, 1, 1, 8, 3, None, &[Some(deflated)]);
        let p98 = estimate_geotiff_p98_abs(&tif)
            .expect("be pred3 p98 ok")
            .expect("some p98");
        assert!((p98 - 23.0).abs() < 2.0, "unexpected BE pred3 P98: {p98}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_truncated_block_tables_and_planar_config_2_multiband() {
        let dir = tmp_dir("bad_tables");
        let trunc_tif = dir.join("truncated_tiles.tif");
        // 32x32 with 16x16 tiles expects 4 tiles, but only 2 are provided.
        let tile = vec![0u8; 16 * 16 * 4];
        write_custom_geotiff(
            &trunc_tif,
            false,
            32,
            32,
            32,
            3,
            1,
            1,
            1,
            1,
            Some((16, 16)),
            &[Some(tile.clone()), Some(tile)],
        );
        assert!(ParsedGeoTiff::open(&trunc_tif).is_err());

        // Multi-sample TIFF with PlanarConfiguration = 2 (band-separate) must fail closed.
        let planar2_tif = dir.join("planar2_spp2.tif");
        let strip = vec![0u8; 8 * 8 * 2 * 4];
        write_custom_geotiff(
            &planar2_tif,
            false,
            8,
            8,
            32,
            3,
            2,
            2,
            1,
            1,
            None,
            &[Some(strip)],
        );
        assert!(ParsedGeoTiff::open(&planar2_tif).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
