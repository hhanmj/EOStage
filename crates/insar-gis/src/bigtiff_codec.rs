//! Clean-room pure-Rust block codecs, tile decoders, and Porter-Duff overlay
//! compositing for the streaming BigTIFF v43 writer.
//!
//! Supported BigTIFF tile compressions:
//! - `Deflate` (TIFF tag 8, Adobe Deflate / zlib + horizontal differencing `Predictor=2`)
//! - `Lzw` (TIFF tag 5, TIFF 6.0 §13 MSB-first early-change 9..12-bit LZW + `Predictor=2`)
//! - `Jpeg75` (TIFF tag 7, self-contained ITU-T T.81 baseline YCbCr 4:2:0 JPEG + 1-bit Deflate mask)

use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use serde::{Deserialize, Serialize};
use std::io::{Cursor, Read, Write};
use std::sync::OnceLock;
use thiserror::Error;

pub const BIGTIFF_TILE_SIZE: usize = 256;
pub const BIGTIFF_TILE_PIXELS: usize = BIGTIFF_TILE_SIZE * BIGTIFF_TILE_SIZE;
pub const BIGTIFF_MAX_DECODED_TILE_DIM: u32 = 4096;

/// Typed error for pure-Rust BigTIFF streaming, clipping, overview, and VRT operations.
#[derive(Debug, Error)]
pub enum BigTiffError {
    #[error("BIGTIFF_INVALID_ARGUMENT: {0}")]
    InvalidArgument(String),
    #[error(
        "XYZ_INSUFFICIENT_DISK_SPACE: required {required_bytes} bytes ({required_gib:.2} GiB) exceeds available {available_bytes} bytes ({available_gib:.2} GiB) at {path}",
        required_gib = (*required_bytes as f64) / (1024.0 * 1024.0 * 1024.0),
        available_gib = (*available_bytes as f64) / (1024.0 * 1024.0 * 1024.0)
    )]
    InsufficientDiskSpace {
        required_bytes: u64,
        available_bytes: u64,
        path: String,
    },
    #[error("BIGTIFF_TILE_LIMIT_EXCEEDED: requested {tile_count} tiles exceeds limit {max_tiles}")]
    TileLimitExceeded { tile_count: u64, max_tiles: u64 },
    #[error("BIGTIFF_CODEC_ERROR: {0}")]
    Codec(String),
    #[error("BIGTIFF_GEOMETRY_ERROR: {0}")]
    Geometry(String),
    #[error("BIGTIFF_CANCELLED: operation cancelled")]
    Cancelled,
    #[error("BIGTIFF_IO_ERROR: {0}")]
    Io(#[from] std::io::Error),
}

/// Supported BigTIFF compression modes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BigTiffCompression {
    #[default]
    #[serde(
        rename = "deflate",
        alias = "DEFLATE",
        alias = "Deflate",
        alias = "zlib",
        alias = "ZLIB"
    )]
    Deflate,
    #[serde(rename = "lzw", alias = "LZW", alias = "Lzw")]
    Lzw,
    #[serde(
        rename = "jpeg_75",
        alias = "jpeg75",
        alias = "jpeg",
        alias = "jpg",
        alias = "jpeg-75",
        alias = "JPEG",
        alias = "JPG",
        alias = "JPEG_75",
        alias = "JPEG75",
        alias = "Jpeg75"
    )]
    Jpeg75,
}

impl BigTiffCompression {
    pub fn parse_alias(raw: &str) -> Result<Self, BigTiffError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "deflate" | "zlib" => Ok(Self::Deflate),
            "lzw" => Ok(Self::Lzw),
            "jpeg" | "jpg" | "jpeg75" | "jpeg_75" | "jpeg-75" => Ok(Self::Jpeg75),
            other => Err(BigTiffError::InvalidArgument(format!(
                "unsupported BigTIFF compression: {other}"
            ))),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Deflate => "deflate",
            Self::Lzw => "lzw",
            Self::Jpeg75 => "jpeg_75",
        }
    }

    pub const fn tiff_compression_tag(self) -> u16 {
        match self {
            Self::Deflate => 8,
            Self::Lzw => 5,
            Self::Jpeg75 => 7,
        }
    }

    pub const fn samples_per_pixel(self) -> u16 {
        match self {
            Self::Deflate | Self::Lzw => 4,
            Self::Jpeg75 => 3,
        }
    }
}

/// Apply TIFF 6.0 §14 horizontal differencing (`Predictor = 2`) per scanline.
pub fn apply_horizontal_differencing(
    src: &[u8],
    width: usize,
    height: usize,
    samples_per_pixel: usize,
) -> Result<Vec<u8>, BigTiffError> {
    let expected = width
        .checked_mul(height)
        .and_then(|px| px.checked_mul(samples_per_pixel))
        .ok_or_else(|| BigTiffError::Codec("predictor buffer dimensions overflow".to_owned()))?;
    if src.len() != expected {
        return Err(BigTiffError::Codec(format!(
            "predictor input length {} != expected {}",
            src.len(),
            expected
        )));
    }
    let row_bytes = width * samples_per_pixel;
    let mut out = vec![0u8; expected];
    for r in 0..height {
        let base = r * row_bytes;
        let src_row = &src[base..base + row_bytes];
        let dst_row = &mut out[base..base + row_bytes];
        if width == 0 {
            continue;
        }
        dst_row[..samples_per_pixel].copy_from_slice(&src_row[..samples_per_pixel]);
        for i in samples_per_pixel..row_bytes {
            dst_row[i] = src_row[i].wrapping_sub(src_row[i - samples_per_pixel]);
        }
    }
    Ok(out)
}

/// Invert TIFF 6.0 §14 horizontal differencing (`Predictor = 2`) in-place.
pub fn unapply_horizontal_differencing(
    buf: &mut [u8],
    width: usize,
    height: usize,
    samples_per_pixel: usize,
) -> Result<(), BigTiffError> {
    let expected = width
        .checked_mul(height)
        .and_then(|px| px.checked_mul(samples_per_pixel))
        .ok_or_else(|| BigTiffError::Codec("predictor buffer dimensions overflow".to_owned()))?;
    if buf.len() != expected {
        return Err(BigTiffError::Codec(format!(
            "unpredictor buffer length {} != expected {}",
            buf.len(),
            expected
        )));
    }
    let row_bytes = width * samples_per_pixel;
    for r in 0..height {
        let base = r * row_bytes;
        let row = &mut buf[base..base + row_bytes];
        for i in samples_per_pixel..row_bytes {
            row[i] = row[i].wrapping_add(row[i - samples_per_pixel]);
        }
    }
    Ok(())
}

/// Encode an RGBA tile block with Adobe Deflate (zlib, tag 8) + Predictor=2.
pub fn encode_deflate_rgba_block(
    rgba: &[u8],
    width: usize,
    height: usize,
) -> Result<Vec<u8>, BigTiffError> {
    let pred = apply_horizontal_differencing(rgba, width, height, 4)?;
    let mut encoder = ZlibEncoder::new(Vec::with_capacity(pred.len() / 2), Compression::new(6));
    encoder
        .write_all(&pred)
        .map_err(|e| BigTiffError::Codec(format!("deflate write failed: {e}")))?;
    encoder
        .finish()
        .map_err(|e| BigTiffError::Codec(format!("deflate finish failed: {e}")))
}

/// Decode an Adobe Deflate (zlib, tag 8) + Predictor=2 RGBA tile block.
pub fn decode_deflate_rgba_block(
    compressed: &[u8],
    width: usize,
    height: usize,
) -> Result<Vec<u8>, BigTiffError> {
    let expected = width
        .checked_mul(height)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| BigTiffError::Codec("deflate decode dimensions overflow".to_owned()))?;
    let mut dec = ZlibDecoder::new(compressed).take((expected as u64) + 1);
    let mut out = Vec::with_capacity(expected);
    dec.read_to_end(&mut out)
        .map_err(|e| BigTiffError::Codec(format!("deflate decode failed: {e}")))?;
    if out.len() != expected {
        return Err(BigTiffError::Codec(format!(
            "deflate decoded {} bytes, expected {}",
            out.len(),
            expected
        )));
    }
    unapply_horizontal_differencing(&mut out, width, height, 4)?;
    Ok(out)
}

/// Encode a 1-bit MSB-first transparency mask (`mask[i] != 0` -> bit 1) using Adobe Deflate (tag 8).
pub fn encode_1bit_mask_deflate(
    mask: &[u8],
    width: usize,
    height: usize,
) -> Result<Vec<u8>, BigTiffError> {
    let expected_px = width
        .checked_mul(height)
        .ok_or_else(|| BigTiffError::Codec("mask dimensions overflow".to_owned()))?;
    if mask.len() != expected_px {
        return Err(BigTiffError::Codec(format!(
            "mask length {} != expected {}",
            mask.len(),
            expected_px
        )));
    }
    let row_bytes = width.div_ceil(8);
    let mut packed = vec![0u8; row_bytes * height];
    for y in 0..height {
        let src_row = &mask[y * width..(y + 1) * width];
        let dst_row = &mut packed[y * row_bytes..(y + 1) * row_bytes];
        for (x, &v) in src_row.iter().enumerate() {
            if v != 0 {
                dst_row[x >> 3] |= 1u8 << (7 - (x & 7));
            }
        }
    }
    let mut encoder = ZlibEncoder::new(Vec::with_capacity(256), Compression::new(6));
    encoder
        .write_all(&packed)
        .map_err(|e| BigTiffError::Codec(format!("mask deflate write failed: {e}")))?;
    encoder
        .finish()
        .map_err(|e| BigTiffError::Codec(format!("mask deflate finish failed: {e}")))
}

/// Decode a 1-bit MSB-first Deflate transparency mask into `0` / `255` per pixel.
pub fn decode_1bit_mask_deflate(
    compressed: &[u8],
    width: usize,
    height: usize,
) -> Result<Vec<u8>, BigTiffError> {
    let row_bytes = width.div_ceil(8);
    let expected_bytes = row_bytes
        .checked_mul(height)
        .ok_or_else(|| BigTiffError::Codec("mask decode dimensions overflow".to_owned()))?;
    let mut dec = ZlibDecoder::new(compressed).take((expected_bytes as u64) + 1);
    let mut packed = Vec::with_capacity(expected_bytes);
    dec.read_to_end(&mut packed)
        .map_err(|e| BigTiffError::Codec(format!("mask deflate decode failed: {e}")))?;
    if packed.len() != expected_bytes {
        return Err(BigTiffError::Codec(format!(
            "mask decoded {} bytes, expected {}",
            packed.len(),
            expected_bytes
        )));
    }
    let mut out = vec![0u8; width * height];
    for y in 0..height {
        let src_row = &packed[y * row_bytes..(y + 1) * row_bytes];
        let dst_row = &mut out[y * width..(y + 1) * width];
        for (x, slot) in dst_row.iter_mut().enumerate() {
            let bit = (src_row[x >> 3] >> (7 - (x & 7))) & 1;
            *slot = if bit != 0 { 255 } else { 0 };
        }
    }
    Ok(out)
}

/// Cached pre-compressed 256x256 all-opaque 1-bit Deflate mask tile (~32 bytes).
pub fn all_opaque_256_mask_deflate() -> &'static [u8] {
    static CACHED: OnceLock<Vec<u8>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            let packed = [0xFFu8; (BIGTIFF_TILE_SIZE / 8) * BIGTIFF_TILE_SIZE];
            let mut encoder = ZlibEncoder::new(Vec::with_capacity(64), Compression::new(6));
            let _ = encoder.write_all(&packed);
            encoder.finish().unwrap_or_default()
        })
        .as_slice()
}

// ============================================================================
// Clean-Room TIFF 6.0 §13 MSB-First Early-Change 9..12-bit LZW Codec
// ============================================================================

const LZW_CLEAR_CODE: u16 = 256;
const LZW_EOI_CODE: u16 = 257;
const LZW_FIRST_CODE: u16 = 258;
const LZW_MAX_ENCODER_CODE: u16 = 4094;
const LZW_HASH_SIZE: usize = 8192;
const LZW_HASH_MASK: usize = LZW_HASH_SIZE - 1;

struct MsbBitWriter {
    out: Vec<u8>,
    bit_buf: u64,
    bit_count: u32,
}

impl MsbBitWriter {
    fn with_capacity(cap: usize) -> Self {
        Self {
            out: Vec::with_capacity(cap),
            bit_buf: 0,
            bit_count: 0,
        }
    }

    #[inline]
    fn write_bits(&mut self, code: u16, width: u32) {
        self.bit_buf = (self.bit_buf << width) | u64::from(code);
        self.bit_count += width;
        while self.bit_count >= 8 {
            self.bit_count -= 8;
            self.out
                .push(((self.bit_buf >> self.bit_count) & 0xFF) as u8);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bit_count > 0 {
            let byte = ((self.bit_buf << (8 - self.bit_count)) & 0xFF) as u8;
            self.out.push(byte);
        }
        self.out
    }
}

struct MsbBitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bit_buf: u64,
    bit_count: u32,
}

impl<'a> MsbBitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            bit_buf: 0,
            bit_count: 0,
        }
    }

    #[inline]
    fn read_bits(&mut self, width: u32) -> Option<u16> {
        while self.bit_count < width {
            if self.pos >= self.data.len() {
                return None;
            }
            self.bit_buf = (self.bit_buf << 8) | u64::from(self.data[self.pos]);
            self.pos += 1;
            self.bit_count += 8;
        }
        self.bit_count -= width;
        let mask = (1u64 << width) - 1;
        Some(((self.bit_buf >> self.bit_count) & mask) as u16)
    }
}

/// Clean-room TIFF 6.0 §13 LZW encoder (MSB-first bit packing, 9..12-bit early change).
pub fn lzw_encode_tiff(input: &[u8]) -> Vec<u8> {
    let mut writer = MsbBitWriter::with_capacity(input.len() / 2 + 64);
    writer.write_bits(LZW_CLEAR_CODE, 9);
    if input.is_empty() {
        writer.write_bits(LZW_EOI_CODE, 9);
        return writer.finish();
    }

    let mut hash_keys = vec![0u32; LZW_HASH_SIZE];
    let mut hash_vals = vec![0u16; LZW_HASH_SIZE];
    let mut hash_gen = vec![0u32; LZW_HASH_SIZE];
    let mut cur_gen: u32 = 1;

    let mut next_code: u16 = LZW_FIRST_CODE;
    let mut code_size: u32 = 9;
    let mut omega: u16 = u16::from(input[0]);

    for &k in &input[1..] {
        let key = (u32::from(omega) << 8) | u32::from(k);
        let mut idx = ((key.wrapping_mul(2654435761)) >> 19) as usize & LZW_HASH_MASK;
        let mut found: Option<u16> = None;
        loop {
            if hash_gen[idx] != cur_gen {
                break;
            }
            if hash_keys[idx] == key {
                found = Some(hash_vals[idx]);
                break;
            }
            idx = (idx + 1) & LZW_HASH_MASK;
        }

        if let Some(code) = found {
            omega = code;
        } else {
            writer.write_bits(omega, code_size);
            hash_gen[idx] = cur_gen;
            hash_keys[idx] = key;
            hash_vals[idx] = next_code;
            next_code += 1;

            if next_code == 512 {
                code_size = 10;
            } else if next_code == 1024 {
                code_size = 11;
            } else if next_code == 2048 {
                code_size = 12;
            } else if next_code == LZW_MAX_ENCODER_CODE {
                writer.write_bits(LZW_CLEAR_CODE, code_size);
                cur_gen = cur_gen.wrapping_add(1);
                if cur_gen == 0 {
                    hash_gen.fill(0);
                    cur_gen = 1;
                }
                next_code = LZW_FIRST_CODE;
                code_size = 9;
            }
            omega = u16::from(k);
        }
    }

    writer.write_bits(omega, code_size);
    // TIFF 6.0 §13 early-change: after reading the final `omega`, the decoder inserts
    // entry `next_code - 1` and bumps its read width when `decoder.next_code` reaches
    // 511 / 1023 / 2047 (which corresponds to `encoder.next_code` == 511 / 1023 / 2047).
    if matches!(next_code, 511 | 1023 | 2047) {
        code_size += 1;
    }
    writer.write_bits(LZW_EOI_CODE, code_size);
    writer.finish()
}

/// Clean-room TIFF 6.0 §13 LZW decoder (MSB-first bit packing, 9..12-bit early change).
pub fn lzw_decode_tiff(input: &[u8], expected_len: usize) -> Result<Vec<u8>, BigTiffError> {
    let mut reader = MsbBitReader::new(input);
    let mut out = Vec::with_capacity(expected_len);

    // Prefix/suffix table for codes 0..4096.
    let mut prefix = [0u16; 4096];
    let mut suffix = [0u8; 4096];
    let mut first_byte = [0u8; 4096];
    for c in 0u16..256 {
        suffix[c as usize] = c as u8;
        first_byte[c as usize] = c as u8;
    }
    let mut stack = Vec::with_capacity(4096);

    let mut next_code: u16 = LZW_FIRST_CODE;
    let mut code_size: u32 = 9;
    let mut old_code: Option<u16> = None;

    while let Some(code) = reader.read_bits(code_size) {
        if code == LZW_EOI_CODE {
            break;
        }
        if code == LZW_CLEAR_CODE {
            next_code = LZW_FIRST_CODE;
            code_size = 9;
            old_code = None;
            continue;
        }

        let Some(prev) = old_code else {
            if code >= 256 {
                return Err(BigTiffError::Codec(format!(
                    "LZW first code after CLEAR out of range: {code}"
                )));
            }
            if out.len() >= expected_len {
                return Err(BigTiffError::Codec(
                    "LZW decoded output exceeds expected length".to_owned(),
                ));
            }
            out.push(code as u8);
            old_code = Some(code);
            continue;
        };

        let first_ch: u8;
        stack.clear();
        if code < next_code {
            first_ch = first_byte[code as usize];
            let mut cur = code;
            while cur >= 256 {
                stack.push(suffix[cur as usize]);
                cur = prefix[cur as usize];
                if stack.len() > 4096 {
                    return Err(BigTiffError::Codec(
                        "LZW dictionary cycle detected".to_owned(),
                    ));
                }
            }
            stack.push(cur as u8);
        } else if code == next_code {
            first_ch = first_byte[prev as usize];
            stack.push(first_ch);
            let mut cur = prev;
            while cur >= 256 {
                stack.push(suffix[cur as usize]);
                cur = prefix[cur as usize];
                if stack.len() > 4096 {
                    return Err(BigTiffError::Codec(
                        "LZW dictionary cycle detected".to_owned(),
                    ));
                }
            }
            stack.push(cur as u8);
        } else {
            return Err(BigTiffError::Codec(format!(
                "LZW invalid code {code} (next_code={next_code})"
            )));
        }

        if out.len() + stack.len() > expected_len {
            return Err(BigTiffError::Codec(format!(
                "LZW decoded length {} exceeds expected {}",
                out.len() + stack.len(),
                expected_len
            )));
        }
        for &b in stack.iter().rev() {
            out.push(b);
        }

        if next_code < 4096 {
            prefix[next_code as usize] = prev;
            suffix[next_code as usize] = first_ch;
            first_byte[next_code as usize] = first_byte[prev as usize];
            next_code += 1;
            // TIFF 6.0 §13 early-change: decoder bumps at 511 / 1023 / 2047 (matching libtiff).
            if next_code == 511 {
                code_size = 10;
            } else if next_code == 1023 {
                code_size = 11;
            } else if next_code == 2047 {
                code_size = 12;
            }
        }
        old_code = Some(code);
    }

    if out.len() != expected_len {
        return Err(BigTiffError::Codec(format!(
            "LZW decoded {} bytes, expected {}",
            out.len(),
            expected_len
        )));
    }
    Ok(out)
}

/// Encode an RGBA tile block with TIFF LZW (tag 5) + Predictor=2.
pub fn encode_lzw_rgba_block(
    rgba: &[u8],
    width: usize,
    height: usize,
) -> Result<Vec<u8>, BigTiffError> {
    let pred = apply_horizontal_differencing(rgba, width, height, 4)?;
    Ok(lzw_encode_tiff(&pred))
}

/// Decode a TIFF LZW (tag 5) + Predictor=2 RGBA tile block.
pub fn decode_lzw_rgba_block(
    compressed: &[u8],
    width: usize,
    height: usize,
) -> Result<Vec<u8>, BigTiffError> {
    let expected = width
        .checked_mul(height)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| BigTiffError::Codec("LZW decode dimensions overflow".to_owned()))?;
    let mut out = lzw_decode_tiff(compressed, expected)?;
    unapply_horizontal_differencing(&mut out, width, height, 4)?;
    Ok(out)
}

// ============================================================================
// Clean-Room ITU-T T.81 Baseline JPEG (YCbCr 4:2:0) Encoder + Edge Bleed
// ============================================================================

/// Zigzag order mapping zigzag position `k` -> natural 8x8 index `row * 8 + col`.
const JPEG_UNZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// ITU-T T.81 Table K.1 (Luminance quantization table in natural order).
const JPEG_STD_LUMA_QUANT: [u32; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113,
    92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];

/// ITU-T T.81 Table K.2 (Chrominance quantization table in natural order).
const JPEG_STD_CHROMA_QUANT: [u32; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];

/// ITU-T T.81 Table K.3 (Luminance DC Huffman).
const STD_DC_LUMA_BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const STD_DC_LUMA_VALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

/// ITU-T T.81 Table K.4 (Chrominance DC Huffman).
const STD_DC_CHROMA_BITS: [u8; 16] = [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0];
const STD_DC_CHROMA_VALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

/// ITU-T T.81 Table K.5 (Luminance AC Huffman).
const STD_AC_LUMA_BITS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d];
const STD_AC_LUMA_VALS: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07,
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0,
    0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28,
    0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
    0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7,
    0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5,
    0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

/// ITU-T T.81 Table K.6 (Chrominance AC Huffman).
const STD_AC_CHROMA_BITS: [u8; 16] = [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77];
const STD_AC_CHROMA_VALS: [u8; 162] = [
    0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71,
    0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0,
    0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26,
    0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48,
    0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
    0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
    0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5,
    0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
    0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda,
    0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

struct JpegStaticTables {
    cos: [[f32; 8]; 8],
    dc_luma: [(u16, u8); 256],
    dc_chroma: [(u16, u8); 256],
    ac_luma: [(u16, u8); 256],
    ac_chroma: [(u16, u8); 256],
}

fn build_huffman_lut(bits: &[u8; 16], vals: &[u8]) -> [(u16, u8); 256] {
    let mut lut = [(0u16, 0u8); 256];
    let mut code: u32 = 0;
    let mut idx = 0usize;
    for (len_minus_1, &count) in bits.iter().enumerate() {
        let bit_len = (len_minus_1 + 1) as u8;
        for _ in 0..count {
            let sym = vals[idx] as usize;
            lut[sym] = (code as u16, bit_len);
            code += 1;
            idx += 1;
        }
        code <<= 1;
    }
    lut
}

fn jpeg_tables() -> &'static JpegStaticTables {
    static TABLES: OnceLock<JpegStaticTables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let mut cos = [[0.0f32; 8]; 8];
        let inv_sqrt2 = std::f64::consts::FRAC_1_SQRT_2;
        for (u, row) in cos.iter_mut().enumerate() {
            let cu = if u == 0 { inv_sqrt2 } else { 1.0 };
            for (x, cell) in row.iter_mut().enumerate() {
                let angle = ((2 * x + 1) as f64) * (u as f64) * std::f64::consts::PI / 16.0;
                *cell = (0.5 * cu * angle.cos()) as f32;
            }
        }
        JpegStaticTables {
            cos,
            dc_luma: build_huffman_lut(&STD_DC_LUMA_BITS, &STD_DC_LUMA_VALS),
            dc_chroma: build_huffman_lut(&STD_DC_CHROMA_BITS, &STD_DC_CHROMA_VALS),
            ac_luma: build_huffman_lut(&STD_AC_LUMA_BITS, &STD_AC_LUMA_VALS),
            ac_chroma: build_huffman_lut(&STD_AC_CHROMA_BITS, &STD_AC_CHROMA_VALS),
        }
    })
}

fn scale_quant_table(base: &[u32; 64], quality: u8) -> [u8; 64] {
    let q = u32::from(quality.clamp(1, 100));
    let scale = if q < 50 { 5000 / q } else { 200 - 2 * q };
    let mut out = [1u8; 64];
    for i in 0..64 {
        let v = (base[i] * scale + 50) / 100;
        out[i] = v.clamp(1, 255) as u8;
    }
    out
}

struct JpegBitWriter {
    out: Vec<u8>,
    bit_buf: u64,
    bit_count: u32,
}

impl JpegBitWriter {
    fn new(out: Vec<u8>) -> Self {
        Self {
            out,
            bit_buf: 0,
            bit_count: 0,
        }
    }

    #[inline]
    fn write_bits(&mut self, bits: u16, count: u8) {
        if count == 0 {
            return;
        }
        let c = u32::from(count);
        let mask = (1u64 << c) - 1;
        self.bit_buf = (self.bit_buf << c) | (u64::from(bits) & mask);
        self.bit_count += c;
        while self.bit_count >= 8 {
            self.bit_count -= 8;
            let byte = ((self.bit_buf >> self.bit_count) & 0xFF) as u8;
            self.out.push(byte);
            if byte == 0xFF {
                self.out.push(0x00);
            }
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bit_count > 0 {
            let pad = (8 - self.bit_count) as u8;
            let pad_bits = (1u16 << pad) - 1;
            self.write_bits(pad_bits, pad);
        }
        self.out
    }
}

#[inline]
fn jpeg_category_and_bits(val: i16) -> (u8, u16) {
    if val == 0 {
        return (0, 0);
    }
    let abs_v = val.unsigned_abs();
    let cat = (16 - abs_v.leading_zeros()) as u8;
    let bits = if val > 0 {
        abs_v
    } else {
        ((1u16 << cat) - 1) - abs_v
    };
    (cat, bits)
}

#[inline]
fn encode_jpeg_block(
    samples: &[f32; 64],
    inv_quant: &[f32; 64],
    cos: &[[f32; 8]; 8],
    dc_lut: &[(u16, u8); 256],
    ac_lut: &[(u16, u8); 256],
    prev_dc: &mut i16,
    bw: &mut JpegBitWriter,
) {
    // Separable 2D Type-II FDCT: rows then columns.
    let mut tmp = [0.0f32; 64];
    for y in 0..8 {
        let row_off = y * 8;
        for u in 0..8 {
            let cu = &cos[u];
            let sum = samples[row_off] * cu[0]
                + samples[row_off + 1] * cu[1]
                + samples[row_off + 2] * cu[2]
                + samples[row_off + 3] * cu[3]
                + samples[row_off + 4] * cu[4]
                + samples[row_off + 5] * cu[5]
                + samples[row_off + 6] * cu[6]
                + samples[row_off + 7] * cu[7];
            tmp[row_off + u] = sum;
        }
    }

    let mut dct = [0.0f32; 64];
    for (v, cv) in cos.iter().enumerate() {
        let out_off = v * 8;
        for u in 0..8 {
            let sum = tmp[u] * cv[0]
                + tmp[8 + u] * cv[1]
                + tmp[16 + u] * cv[2]
                + tmp[24 + u] * cv[3]
                + tmp[32 + u] * cv[4]
                + tmp[40 + u] * cv[5]
                + tmp[48 + u] * cv[6]
                + tmp[56 + u] * cv[7];
            dct[out_off + u] = sum;
        }
    }

    let mut zz = [0i16; 64];
    for k in 0..64 {
        let nat = JPEG_UNZIGZAG[k];
        zz[k] = (dct[nat] * inv_quant[nat]).round() as i16;
    }

    // DC coefficient delta encoding.
    let dc_diff = zz[0] - *prev_dc;
    *prev_dc = zz[0];
    let (dc_cat, dc_bits) = jpeg_category_and_bits(dc_diff);
    let (h_code, h_len) = dc_lut[dc_cat as usize];
    bw.write_bits(h_code, h_len);
    bw.write_bits(dc_bits, dc_cat);

    // AC run-length encoding.
    let mut last_nonzero = 63usize;
    while last_nonzero > 0 && zz[last_nonzero] == 0 {
        last_nonzero -= 1;
    }
    if last_nonzero == 0 {
        let (eob_code, eob_len) = ac_lut[0x00];
        bw.write_bits(eob_code, eob_len);
        return;
    }

    let mut zero_run = 0u8;
    for &ac in &zz[1..=last_nonzero] {
        if ac == 0 {
            zero_run += 1;
            if zero_run == 16 {
                let (zrl_code, zrl_len) = ac_lut[0xF0];
                bw.write_bits(zrl_code, zrl_len);
                zero_run = 0;
            }
        } else {
            let (cat, bits) = jpeg_category_and_bits(ac);
            let sym = ((zero_run << 4) | cat) as usize;
            let (h_code, h_len) = ac_lut[sym];
            bw.write_bits(h_code, h_len);
            bw.write_bits(bits, cat);
            zero_run = 0;
        }
    }
    if last_nonzero < 63 {
        let (eob_code, eob_len) = ac_lut[0x00];
        bw.write_bits(eob_code, eob_len);
    }
}

fn write_dht(out: &mut Vec<u8>, tc_th: u8, bits: &[u8; 16], vals: &[u8]) {
    out.extend_from_slice(&[0xFF, 0xC4]);
    let len = (2 + 1 + 16 + vals.len()) as u16;
    out.extend_from_slice(&len.to_be_bytes());
    out.push(tc_th);
    out.extend_from_slice(bits);
    out.extend_from_slice(vals);
}

fn write_dqt(out: &mut Vec<u8>, table_id: u8, natural_quant: &[u8; 64]) {
    out.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x43, table_id]);
    for &nat in &JPEG_UNZIGZAG {
        out.push(natural_quant[nat]);
    }
}

/// Encode an RGB image into a self-contained ITU-T T.81 baseline YCbCr 4:2:0 JPEG stream
/// with embedded DQT and DHT tables (valid for TIFF `Compression=7`, `Photometric=6`,
/// `YCbCrSubSampling=[2,2]` as well as standalone `.jpg` files).
pub fn encode_jpeg_ycbcr420_rgb(
    rgb: &[u8],
    width: usize,
    height: usize,
    quality: u8,
) -> Result<Vec<u8>, BigTiffError> {
    if width == 0 || height == 0 || width > 65535 || height > 65535 {
        return Err(BigTiffError::InvalidArgument(format!(
            "JPEG dimensions {width}x{height} out of valid 1..=65535 range"
        )));
    }
    let expected = width
        .checked_mul(height)
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| BigTiffError::Codec("JPEG input dimensions overflow".to_owned()))?;
    if rgb.len() != expected {
        return Err(BigTiffError::Codec(format!(
            "JPEG RGB length {} != expected {}",
            rgb.len(),
            expected
        )));
    }

    let tables = jpeg_tables();
    let q_luma = scale_quant_table(&JPEG_STD_LUMA_QUANT, quality);
    let q_chroma = scale_quant_table(&JPEG_STD_CHROMA_QUANT, quality);
    let mut inv_q_luma = [0.0f32; 64];
    let mut inv_q_chroma = [0.0f32; 64];
    for i in 0..64 {
        inv_q_luma[i] = 1.0 / f32::from(q_luma[i]);
        inv_q_chroma[i] = 1.0 / f32::from(q_chroma[i]);
    }

    let mut out = Vec::with_capacity((width * height) / 4 + 1024);
    // SOI
    out.extend_from_slice(&[0xFF, 0xD8]);
    // DQT (0 = Luma, 1 = Chroma)
    write_dqt(&mut out, 0, &q_luma);
    write_dqt(&mut out, 1, &q_chroma);
    // SOF0 (Baseline DCT, 8-bit, 3 components YCbCr 4:2:0)
    out.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08]);
    out.extend_from_slice(&(height as u16).to_be_bytes());
    out.extend_from_slice(&(width as u16).to_be_bytes());
    out.extend_from_slice(&[
        0x03, // 3 components
        0x01, 0x22, 0x00, // Y:  H=2, V=2, Q=0
        0x02, 0x11, 0x01, // Cb: H=1, V=1, Q=1
        0x03, 0x11, 0x01, // Cr: H=1, V=1, Q=1
    ]);
    // DHT (Luma DC/AC, Chroma DC/AC)
    write_dht(&mut out, 0x00, &STD_DC_LUMA_BITS, &STD_DC_LUMA_VALS);
    write_dht(&mut out, 0x10, &STD_AC_LUMA_BITS, &STD_AC_LUMA_VALS);
    write_dht(&mut out, 0x01, &STD_DC_CHROMA_BITS, &STD_DC_CHROMA_VALS);
    write_dht(&mut out, 0x11, &STD_AC_CHROMA_BITS, &STD_AC_CHROMA_VALS);
    // SOS
    out.extend_from_slice(&[
        0xFF, 0xDA, 0x00, 0x0C, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3F, 0x00,
    ]);

    let mut bw = JpegBitWriter::new(out);
    let mut prev_dc_y = 0i16;
    let mut prev_dc_cb = 0i16;
    let mut prev_dc_cr = 0i16;

    let mcu_cols = width.div_ceil(16);
    let mcu_rows = height.div_ceil(16);
    let mut y_blocks = [[0.0f32; 64]; 4];
    let mut cb_block = [0.0f32; 64];
    let mut cr_block = [0.0f32; 64];

    for mcu_r in 0..mcu_rows {
        let base_y = mcu_r * 16;
        for mcu_c in 0..mcu_cols {
            let base_x = mcu_c * 16;
            // Sample 16x16 MCU into four 8x8 Y blocks and one 8x8 subsampled Cb/Cr pair.
            for sub_y in 0..8 {
                let y0 = (base_y + sub_y * 2).min(height - 1);
                let y1 = (base_y + sub_y * 2 + 1).min(height - 1);
                for sub_x in 0..8 {
                    let x0 = (base_x + sub_x * 2).min(width - 1);
                    let x1 = (base_x + sub_x * 2 + 1).min(width - 1);

                    let p00 = (y0 * width + x0) * 3;
                    let p01 = (y0 * width + x1) * 3;
                    let p10 = (y1 * width + x0) * 3;
                    let p11 = (y1 * width + x1) * 3;

                    let (r00, g00, b00) = (
                        f32::from(rgb[p00]),
                        f32::from(rgb[p00 + 1]),
                        f32::from(rgb[p00 + 2]),
                    );
                    let (r01, g01, b01) = (
                        f32::from(rgb[p01]),
                        f32::from(rgb[p01 + 1]),
                        f32::from(rgb[p01 + 2]),
                    );
                    let (r10, g10, b10) = (
                        f32::from(rgb[p10]),
                        f32::from(rgb[p10 + 1]),
                        f32::from(rgb[p10 + 2]),
                    );
                    let (r11, g11, b11) = (
                        f32::from(rgb[p11]),
                        f32::from(rgb[p11 + 1]),
                        f32::from(rgb[p11 + 2]),
                    );

                    let blk_idx = ((sub_y >> 2) << 1) | (sub_x >> 2);
                    let ly = (sub_y & 3) * 2;
                    let lx = (sub_x & 3) * 2;
                    y_blocks[blk_idx][ly * 8 + lx] =
                        0.299 * r00 + 0.587 * g00 + 0.114 * b00 - 128.0;
                    y_blocks[blk_idx][ly * 8 + lx + 1] =
                        0.299 * r01 + 0.587 * g01 + 0.114 * b01 - 128.0;
                    y_blocks[blk_idx][(ly + 1) * 8 + lx] =
                        0.299 * r10 + 0.587 * g10 + 0.114 * b10 - 128.0;
                    y_blocks[blk_idx][(ly + 1) * 8 + lx + 1] =
                        0.299 * r11 + 0.587 * g11 + 0.114 * b11 - 128.0;

                    let avg_r = 0.25 * (r00 + r01 + r10 + r11);
                    let avg_g = 0.25 * (g00 + g01 + g10 + g11);
                    let avg_b = 0.25 * (b00 + b01 + b10 + b11);
                    let c_idx = sub_y * 8 + sub_x;
                    cb_block[c_idx] = -0.168_736 * avg_r - 0.331_264 * avg_g + 0.5 * avg_b;
                    cr_block[c_idx] = 0.5 * avg_r - 0.418_688 * avg_g - 0.081_312 * avg_b;
                }
            }

            for y_blk in &y_blocks {
                encode_jpeg_block(
                    y_blk,
                    &inv_q_luma,
                    &tables.cos,
                    &tables.dc_luma,
                    &tables.ac_luma,
                    &mut prev_dc_y,
                    &mut bw,
                );
            }
            encode_jpeg_block(
                &cb_block,
                &inv_q_chroma,
                &tables.cos,
                &tables.dc_chroma,
                &tables.ac_chroma,
                &mut prev_dc_cb,
                &mut bw,
            );
            encode_jpeg_block(
                &cr_block,
                &inv_q_chroma,
                &tables.cos,
                &tables.dc_chroma,
                &tables.ac_chroma,
                &mut prev_dc_cr,
                &mut bw,
            );
        }
    }

    let mut finished = bw.finish();
    // EOI
    finished.extend_from_slice(&[0xFF, 0xD9]);
    Ok(finished)
}

/// Bleed valid edge pixel colors into masked-out pixels (`mask[i] == 0`) so 8x8 DCT / 16x16 MCU
/// boundaries inside JPEG-75 tiles never introduce black ringing fringes in QGIS/ArcGIS.
pub fn bleed_rgb_into_masked_pixels(rgb: &mut [u8], mask: &[u8], width: usize, height: usize) {
    let total = width.saturating_mul(height);
    if total == 0 || mask.len() != total || rgb.len() != total * 3 {
        return;
    }

    let mut valid_count: u64 = 0;
    let mut sum_r: u64 = 0;
    let mut sum_g: u64 = 0;
    let mut sum_b: u64 = 0;
    for (i, &m) in mask.iter().enumerate() {
        if m != 0 {
            valid_count += 1;
            sum_r += u64::from(rgb[i * 3]);
            sum_g += u64::from(rgb[i * 3 + 1]);
            sum_b += u64::from(rgb[i * 3 + 2]);
        }
    }
    if valid_count == 0 || valid_count == total as u64 {
        return;
    }
    let avg_r = (sum_r / valid_count) as u8;
    let avg_g = (sum_g / valid_count) as u8;
    let avg_b = (sum_b / valid_count) as u8;

    let mut filled: Vec<u8> = mask.iter().map(|&m| u8::from(m != 0)).collect();
    let mut next_filled = filled.clone();
    let mut next_rgb = rgb.to_vec();

    // 16 dilation iterations cover a complete 16x16 YCbCr 4:2:0 MCU across any clipped border.
    for _ in 0..16 {
        let mut changed = false;
        for y in 0..height {
            for x in 0..width {
                let idx = y * width + x;
                if filled[idx] != 0 {
                    continue;
                }
                let mut acc_r = 0u32;
                let mut acc_g = 0u32;
                let mut acc_b = 0u32;
                let mut n = 0u32;
                if x > 0 && filled[idx - 1] != 0 {
                    let p = (idx - 1) * 3;
                    acc_r += u32::from(rgb[p]);
                    acc_g += u32::from(rgb[p + 1]);
                    acc_b += u32::from(rgb[p + 2]);
                    n += 1;
                }
                if x + 1 < width && filled[idx + 1] != 0 {
                    let p = (idx + 1) * 3;
                    acc_r += u32::from(rgb[p]);
                    acc_g += u32::from(rgb[p + 1]);
                    acc_b += u32::from(rgb[p + 2]);
                    n += 1;
                }
                if y > 0 && filled[idx - width] != 0 {
                    let p = (idx - width) * 3;
                    acc_r += u32::from(rgb[p]);
                    acc_g += u32::from(rgb[p + 1]);
                    acc_b += u32::from(rgb[p + 2]);
                    n += 1;
                }
                if y + 1 < height && filled[idx + width] != 0 {
                    let p = (idx + width) * 3;
                    acc_r += u32::from(rgb[p]);
                    acc_g += u32::from(rgb[p + 1]);
                    acc_b += u32::from(rgb[p + 2]);
                    n += 1;
                }
                if let Some(avg_r) = (acc_r + n / 2).checked_div(n) {
                    let p = idx * 3;
                    next_rgb[p] = avg_r as u8;
                    next_rgb[p + 1] = ((acc_g + n / 2) / n) as u8;
                    next_rgb[p + 2] = ((acc_b + n / 2) / n) as u8;
                    next_filled[idx] = 1;
                    changed = true;
                }
            }
        }
        rgb.copy_from_slice(&next_rgb);
        filled.copy_from_slice(&next_filled);
        if !changed {
            break;
        }
    }

    // Fill any remaining distant exterior pixels with the tile's mean valid color.
    for (idx, &f) in filled.iter().enumerate() {
        if f == 0 {
            let p = idx * 3;
            rgb[p] = avg_r;
            rgb[p + 1] = avg_g;
            rgb[p + 2] = avg_b;
        }
    }
}

/// Decode a self-contained JPEG block to interleaved RGB (`3 * width * height`) using `zune-jpeg`.
pub fn decode_jpeg_block_to_rgb(
    jpeg_bytes: &[u8],
    expected_w: usize,
    expected_h: usize,
) -> Result<Vec<u8>, BigTiffError> {
    let mut decoder = zune_jpeg::JpegDecoder::new(jpeg_bytes);
    decoder
        .decode_headers()
        .map_err(|e| BigTiffError::Codec(format!("JPEG header decode failed: {e}")))?;
    let info = decoder
        .info()
        .ok_or_else(|| BigTiffError::Codec("JPEG decoder missing image info".to_owned()))?;
    if usize::from(info.width) != expected_w || usize::from(info.height) != expected_h {
        return Err(BigTiffError::Codec(format!(
            "JPEG block size {}x{} != expected {}x{}",
            info.width, info.height, expected_w, expected_h
        )));
    }
    let decoded = decoder
        .decode()
        .map_err(|e| BigTiffError::Codec(format!("JPEG pixel decode failed: {e}")))?;
    let px = expected_w * expected_h;
    if decoded.len() == px * 3 {
        Ok(decoded)
    } else if decoded.len() == px {
        let mut rgb = Vec::with_capacity(px * 3);
        for &g in &decoded {
            rgb.push(g);
            rgb.push(g);
            rgb.push(g);
        }
        Ok(rgb)
    } else if decoded.len() == px * 4 {
        let mut rgb = Vec::with_capacity(px * 3);
        for chunk in decoded.as_chunks::<4>().0 {
            rgb.extend_from_slice(&chunk[..3]);
        }
        Ok(rgb)
    } else {
        Err(BigTiffError::Codec(format!(
            "unexpected JPEG decoded byte count {} for {}x{}",
            decoded.len(),
            expected_w,
            expected_h
        )))
    }
}

// ============================================================================
// Pure-Rust Tile Decoding & Porter-Duff Source-Over Overlay Compositing
// ============================================================================

/// Decode a PNG or JPEG XYZ tile payload into tightly packed RGBA8 (`4 * w * h`).
pub fn decode_tile_image_to_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), BigTiffError> {
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        decode_png_to_rgba(bytes)
    } else if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        decode_jpeg_to_rgba(bytes)
    } else {
        Err(BigTiffError::Codec(
            "unsupported tile image format (expected PNG or JPEG)".to_owned(),
        ))
    }
}

fn decode_png_to_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), BigTiffError> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| BigTiffError::Codec(format!("PNG header decode failed: {e}")))?;
    let info = reader.info();
    let w = info.width;
    let h = info.height;
    if w == 0 || h == 0 || w > BIGTIFF_MAX_DECODED_TILE_DIM || h > BIGTIFF_MAX_DECODED_TILE_DIM {
        return Err(BigTiffError::Codec(format!(
            "PNG tile dimensions {w}x{h} outside allowed 1..={BIGTIFF_MAX_DECODED_TILE_DIM}"
        )));
    }
    let out_buf_size = reader.output_buffer_size();
    let max_buf =
        (BIGTIFF_MAX_DECODED_TILE_DIM as usize) * (BIGTIFF_MAX_DECODED_TILE_DIM as usize) * 4;
    if out_buf_size > max_buf {
        return Err(BigTiffError::Codec(format!(
            "PNG output buffer {out_buf_size} exceeds safety cap"
        )));
    }
    let mut buf = vec![0u8; out_buf_size];
    let frame = reader
        .next_frame(&mut buf)
        .map_err(|e| BigTiffError::Codec(format!("PNG frame decode failed: {e}")))?;
    let raw = &buf[..frame.buffer_size()];
    let px = (w as usize) * (h as usize);
    let rgba = match frame.color_type {
        png::ColorType::Rgba => {
            if raw.len() != px * 4 {
                return Err(BigTiffError::Codec("truncated RGBA PNG frame".to_owned()));
            }
            raw.to_vec()
        }
        png::ColorType::Rgb => {
            if raw.len() != px * 3 {
                return Err(BigTiffError::Codec("truncated RGB PNG frame".to_owned()));
            }
            let mut out = Vec::with_capacity(px * 4);
            for c in raw.as_chunks::<3>().0 {
                out.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            if raw.len() != px * 2 {
                return Err(BigTiffError::Codec("truncated GA PNG frame".to_owned()));
            }
            let mut out = Vec::with_capacity(px * 4);
            for c in raw.as_chunks::<2>().0 {
                out.extend_from_slice(&[c[0], c[0], c[0], c[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            if raw.len() != px {
                return Err(BigTiffError::Codec("truncated Gray PNG frame".to_owned()));
            }
            let mut out = Vec::with_capacity(px * 4);
            for &g in raw {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        other => {
            return Err(BigTiffError::Codec(format!(
                "unexpected expanded PNG color type: {other:?}"
            )));
        }
    };
    Ok((w, h, rgba))
}

fn decode_jpeg_to_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), BigTiffError> {
    let mut decoder = zune_jpeg::JpegDecoder::new(bytes);
    decoder
        .decode_headers()
        .map_err(|e| BigTiffError::Codec(format!("JPEG header decode failed: {e}")))?;
    let info = decoder
        .info()
        .ok_or_else(|| BigTiffError::Codec("JPEG info missing after header decode".to_owned()))?;
    let w = u32::from(info.width);
    let h = u32::from(info.height);
    if w == 0 || h == 0 || w > BIGTIFF_MAX_DECODED_TILE_DIM || h > BIGTIFF_MAX_DECODED_TILE_DIM {
        return Err(BigTiffError::Codec(format!(
            "JPEG tile dimensions {w}x{h} outside allowed 1..={BIGTIFF_MAX_DECODED_TILE_DIM}"
        )));
    }
    let decoded = decoder
        .decode()
        .map_err(|e| BigTiffError::Codec(format!("JPEG pixel decode failed: {e}")))?;
    let px = (w as usize) * (h as usize);
    let mut rgba = Vec::with_capacity(px * 4);
    if decoded.len() == px * 3 {
        for c in decoded.as_chunks::<3>().0 {
            rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
    } else if decoded.len() == px {
        for &g in &decoded {
            rgba.extend_from_slice(&[g, g, g, 255]);
        }
    } else if decoded.len() == px * 4 {
        // CMYK or RGBA fallback: treat first 3 channels as RGB with full opacity.
        for c in decoded.as_chunks::<4>().0 {
            rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
    } else {
        return Err(BigTiffError::Codec(format!(
            "unexpected JPEG byte length {} for {}x{}",
            decoded.len(),
            w,
            h
        )));
    }
    Ok((w, h, rgba))
}

/// Bilinearly resize an RGBA8 buffer to `dst_w x dst_h`.
pub fn resize_rgba_bilinear(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Result<Vec<u8>, BigTiffError> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return Err(BigTiffError::InvalidArgument(
            "resize dimensions must be non-zero".to_owned(),
        ));
    }
    let expected = (src_w as usize) * (src_h as usize) * 4;
    if src.len() != expected {
        return Err(BigTiffError::InvalidArgument(format!(
            "resize source length {} != expected {}",
            src.len(),
            expected
        )));
    }
    if src_w == dst_w && src_h == dst_h {
        return Ok(src.to_vec());
    }
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut dst = vec![0u8; dw * dh * 4];
    let scale_x = (sw as f64) / (dw as f64);
    let scale_y = (sh as f64) / (dh as f64);

    for dy in 0..dh {
        let sy = ((dy as f64 + 0.5) * scale_y - 0.5).clamp(0.0, (sh - 1) as f64);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let fy = sy - (y0 as f64);
        let wy0 = 1.0 - fy;
        let wy1 = fy;
        for dx in 0..dw {
            let sx = ((dx as f64 + 0.5) * scale_x - 0.5).clamp(0.0, (sw - 1) as f64);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let fx = sx - (x0 as f64);
            let wx0 = 1.0 - fx;
            let wx1 = fx;

            let i00 = (y0 * sw + x0) * 4;
            let i01 = (y0 * sw + x1) * 4;
            let i10 = (y1 * sw + x0) * 4;
            let i11 = (y1 * sw + x1) * 4;
            let o = (dy * dw + dx) * 4;

            let px =
                sample_bilinear_rgba_premultiplied(src, i00, i01, i10, i11, wx0, wx1, wy0, wy1);
            dst[o..o + 4].copy_from_slice(&px);
        }
    }
    Ok(dst)
}

/// Alpha-premultiplied bilinear sample of four RGBA8 corners so transparent `[0, 0, 0, 0]`
/// background pixels never bleed dark gray halos into adjacent opaque overlay glyphs.
#[inline]
#[allow(clippy::too_many_arguments)]
fn sample_bilinear_rgba_premultiplied(
    src: &[u8],
    i00: usize,
    i01: usize,
    i10: usize,
    i11: usize,
    wx0: f64,
    wx1: f64,
    wy0: f64,
    wy1: f64,
) -> [u8; 4] {
    let aw00 = (wx0 * wy0) * f64::from(src[i00 + 3]);
    let aw01 = (wx1 * wy0) * f64::from(src[i01 + 3]);
    let aw10 = (wx0 * wy1) * f64::from(src[i10 + 3]);
    let aw11 = (wx1 * wy1) * f64::from(src[i11 + 3]);
    let out_a = aw00 + aw01 + aw10 + aw11;
    if out_a <= 1e-6 {
        return [0, 0, 0, 0];
    }
    let r = (f64::from(src[i00]) * aw00
        + f64::from(src[i01]) * aw01
        + f64::from(src[i10]) * aw10
        + f64::from(src[i11]) * aw11)
        / out_a;
    let g = (f64::from(src[i00 + 1]) * aw00
        + f64::from(src[i01 + 1]) * aw01
        + f64::from(src[i10 + 1]) * aw10
        + f64::from(src[i11 + 1]) * aw11)
        / out_a;
    let b = (f64::from(src[i00 + 2]) * aw00
        + f64::from(src[i01 + 2]) * aw01
        + f64::from(src[i10 + 2]) * aw10
        + f64::from(src[i11 + 2]) * aw11)
        / out_a;
    [
        r.round().clamp(0.0, 255.0) as u8,
        g.round().clamp(0.0, 255.0) as u8,
        b.round().clamp(0.0, 255.0) as u8,
        out_a.round().clamp(0.0, 255.0) as u8,
    ]
}

/// Crop a child-tile quadrant from an ancestor overlay tile (when `z > overlay_max_zoom`)
/// and bilinearly upsample it to `dst_w x dst_h`.
#[allow(clippy::too_many_arguments)]
pub fn crop_and_upsample_rgba_bilinear(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    sub_x: u32,
    sub_y: u32,
    zoom_diff: u32,
    dst_w: u32,
    dst_h: u32,
) -> Result<Vec<u8>, BigTiffError> {
    if zoom_diff == 0 {
        return resize_rgba_bilinear(src, src_w, src_h, dst_w, dst_h);
    }
    if zoom_diff > 10 {
        return Err(BigTiffError::InvalidArgument(format!(
            "overlay zoom_diff {zoom_diff} exceeds supported limit 10"
        )));
    }
    let scale = 1u32 << zoom_diff;
    if sub_x >= scale || sub_y >= scale {
        return Err(BigTiffError::InvalidArgument(format!(
            "overlay sub-tile ({sub_x}, {sub_y}) out of range for scale {scale}"
        )));
    }
    let expected = (src_w as usize) * (src_h as usize) * 4;
    if src.len() != expected || src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return Err(BigTiffError::InvalidArgument(
            "invalid source or destination dimensions for overlay upsample".to_owned(),
        ));
    }
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let sub_w_f = (sw as f64) / f64::from(scale);
    let sub_h_f = (sh as f64) / f64::from(scale);
    let origin_x = f64::from(sub_x) * sub_w_f;
    let origin_y = f64::from(sub_y) * sub_h_f;

    let mut dst = vec![0u8; dw * dh * 4];
    for dy in 0..dh {
        let sy = (origin_y + ((dy as f64 + 0.5) / (dh as f64)) * sub_h_f - 0.5)
            .clamp(0.0, (sh - 1) as f64);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let fy = sy - (y0 as f64);
        let wy0 = 1.0 - fy;
        let wy1 = fy;
        for dx in 0..dw {
            let sx = (origin_x + ((dx as f64 + 0.5) / (dw as f64)) * sub_w_f - 0.5)
                .clamp(0.0, (sw - 1) as f64);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let fx = sx - (x0 as f64);
            let wx0 = 1.0 - fx;
            let wx1 = fx;

            let i00 = (y0 * sw + x0) * 4;
            let i01 = (y0 * sw + x1) * 4;
            let i10 = (y1 * sw + x0) * 4;
            let i11 = (y1 * sw + x1) * 4;
            let o = (dy * dw + dx) * 4;

            let px =
                sample_bilinear_rgba_premultiplied(src, i00, i01, i10, i11, wx0, wx1, wy0, wy1);
            dst[o..o + 4].copy_from_slice(&px);
        }
    }
    Ok(dst)
}

/// Composite `overlay` over `base` in-place using Porter-Duff `source-over` blending.
/// Both slices must have identical length (a multiple of 4, RGBA8).
pub fn composite_overlay_rgba(base: &mut [u8], overlay: &[u8]) -> Result<(), BigTiffError> {
    if base.len() != overlay.len() || !base.len().is_multiple_of(4) {
        return Err(BigTiffError::InvalidArgument(format!(
            "overlay composite length mismatch: base={} overlay={}",
            base.len(),
            overlay.len()
        )));
    }
    for (b_px, o_px) in base
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(overlay.as_chunks::<4>().0.iter())
    {
        let ov_a_u8 = o_px[3];
        if ov_a_u8 == 0 {
            continue;
        }
        if ov_a_u8 == 255 {
            b_px.copy_from_slice(o_px);
            continue;
        }
        let ov_a = f32::from(ov_a_u8) / 255.0;
        let base_a = f32::from(b_px[3]) / 255.0;
        let inv_ov = 1.0 - ov_a;
        let out_a = ov_a + base_a * inv_ov;
        if out_a <= 1e-6 {
            b_px.copy_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        for c in 0..3 {
            let out_c = (f32::from(o_px[c]) * ov_a + f32::from(b_px[c]) * base_a * inv_ov) / out_a;
            b_px[c] = out_c.round().clamp(0.0, 255.0) as u8;
        }
        b_px[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
    }
    Ok(())
}

/// Decode a base tile payload (and optional overlay payload, upsampled if needed) into a
/// canonical `256x256` RGBA8 tile buffer ready for `BigTiffWriter`.
pub fn decode_and_composite_tile_256(
    base_bytes: &[u8],
    overlay: Option<(&[u8], u32, u32, u32)>,
) -> Result<Vec<u8>, BigTiffError> {
    let (bw, bh, base_raw) = decode_tile_image_to_rgba(base_bytes)?;
    let mut base = if bw == BIGTIFF_TILE_SIZE as u32 && bh == BIGTIFF_TILE_SIZE as u32 {
        base_raw
    } else {
        resize_rgba_bilinear(
            &base_raw,
            bw,
            bh,
            BIGTIFF_TILE_SIZE as u32,
            BIGTIFF_TILE_SIZE as u32,
        )?
    };
    if let Some((ov_bytes, sub_x, sub_y, zoom_diff)) = overlay {
        let (ow, oh, ov_raw) = decode_tile_image_to_rgba(ov_bytes)?;
        let ov_256 = crop_and_upsample_rgba_bilinear(
            &ov_raw,
            ow,
            oh,
            sub_x,
            sub_y,
            zoom_diff,
            BIGTIFF_TILE_SIZE as u32,
            BIGTIFF_TILE_SIZE as u32,
        )?;
        composite_overlay_rgba(&mut base, &ov_256)?;
    }
    Ok(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lzw_roundtrips_complex_rgba_predictor_tile() {
        let mut rgba = vec![0u8; BIGTIFF_TILE_PIXELS * 4];
        for y in 0..BIGTIFF_TILE_SIZE {
            for x in 0..BIGTIFF_TILE_SIZE {
                let i = (y * BIGTIFF_TILE_SIZE + x) * 4;
                rgba[i] = ((x * 7 + y * 13) ^ (x >> 2)) as u8;
                rgba[i + 1] = ((x.wrapping_mul(31) ^ y.wrapping_mul(17)) & 0xFF) as u8;
                rgba[i + 2] = ((x + y * 3) % 251) as u8;
                rgba[i + 3] = if (x + y) % 5 == 0 { 0 } else { 255 };
            }
        }
        let encoded = encode_lzw_rgba_block(&rgba, BIGTIFF_TILE_SIZE, BIGTIFF_TILE_SIZE).unwrap();
        let decoded =
            decode_lzw_rgba_block(&encoded, BIGTIFF_TILE_SIZE, BIGTIFF_TILE_SIZE).unwrap();
        assert_eq!(decoded, rgba);
    }

    #[test]
    fn lzw_roundtrips_table_reset_stress() {
        // Pseudo-random data > 4096 distinct strings to exercise 9->10->11->12 bit bumps and CLEAR resets.
        let mut data = Vec::with_capacity(65_536);
        let mut state: u32 = 0x1234_5678;
        for _ in 0..65_536 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            data.push((state >> 24) as u8);
        }
        let encoded = lzw_encode_tiff(&data);
        let decoded = lzw_decode_tiff(&encoded, data.len()).unwrap();
        assert_eq!(decoded, data);
    }

    #[test]
    fn jpeg75_roundtrips_with_zune_jpeg() {
        let mut rgb = vec![0u8; BIGTIFF_TILE_PIXELS * 3];
        for y in 0..BIGTIFF_TILE_SIZE {
            for x in 0..BIGTIFF_TILE_SIZE {
                let i = (y * BIGTIFF_TILE_SIZE + x) * 3;
                rgb[i] = 200;
                rgb[i + 1] = 80;
                rgb[i + 2] = 40;
            }
        }
        let jpeg =
            encode_jpeg_ycbcr420_rgb(&rgb, BIGTIFF_TILE_SIZE, BIGTIFF_TILE_SIZE, 75).unwrap();
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
        assert!(jpeg.ends_with(&[0xFF, 0xD9]));
        let decoded =
            decode_jpeg_block_to_rgb(&jpeg, BIGTIFF_TILE_SIZE, BIGTIFF_TILE_SIZE).unwrap();
        let center = (128 * BIGTIFF_TILE_SIZE + 128) * 3;
        assert!((i32::from(decoded[center]) - 200).abs() <= 4);
        assert!((i32::from(decoded[center + 1]) - 80).abs() <= 4);
        assert!((i32::from(decoded[center + 2]) - 40).abs() <= 4);
    }

    #[test]
    fn porter_duff_source_over_blends_semi_transparent_overlay() {
        let mut base = vec![0, 0, 200, 255];
        let overlay = vec![200, 0, 0, 128];
        composite_overlay_rgba(&mut base, &overlay).unwrap();
        assert!((i32::from(base[0]) - 100).abs() <= 2);
        assert_eq!(base[1], 0);
        assert!((i32::from(base[2]) - 100).abs() <= 2);
        assert_eq!(base[3], 255);
    }

    fn simulate_lzw_final_state(input: &[u8]) -> (u16, usize) {
        if input.is_empty() {
            return (LZW_FIRST_CODE, 9);
        }
        let mut hash_keys = vec![0u32; LZW_HASH_SIZE];
        let mut hash_vals = vec![0u16; LZW_HASH_SIZE];
        let mut hash_gen = vec![0u32; LZW_HASH_SIZE];
        let mut cur_gen: u32 = 1;
        let mut next_code: u16 = LZW_FIRST_CODE;
        let mut code_size: u32 = 9;
        let mut omega: u16 = u16::from(input[0]);
        let mut total_bits: usize = 9; // initial CLEAR

        for &k in &input[1..] {
            let key = (u32::from(omega) << 8) | u32::from(k);
            let mut idx = ((key.wrapping_mul(2654435761)) >> 19) as usize & LZW_HASH_MASK;
            let mut found = None;
            loop {
                if hash_gen[idx] != cur_gen {
                    break;
                }
                if hash_keys[idx] == key {
                    found = Some(hash_vals[idx]);
                    break;
                }
                idx = (idx + 1) & LZW_HASH_MASK;
            }
            if let Some(code) = found {
                omega = code;
            } else {
                total_bits += code_size as usize;
                hash_gen[idx] = cur_gen;
                hash_keys[idx] = key;
                hash_vals[idx] = next_code;
                next_code += 1;
                if next_code == 512 {
                    code_size = 10;
                } else if next_code == 1024 {
                    code_size = 11;
                } else if next_code == 2048 {
                    code_size = 12;
                } else if next_code == LZW_MAX_ENCODER_CODE {
                    total_bits += code_size as usize;
                    cur_gen = cur_gen.wrapping_add(1);
                    if cur_gen == 0 {
                        hash_gen.fill(0);
                        cur_gen = 1;
                    }
                    next_code = LZW_FIRST_CODE;
                    code_size = 9;
                }
                omega = u16::from(k);
            }
        }
        total_bits += code_size as usize; // final omega
        if matches!(next_code, 511 | 1023 | 2047) {
            code_size += 1;
        }
        total_bits += code_size as usize; // EOI
        (next_code, total_bits % 8)
    }

    #[test]
    fn lzw_early_change_eoi_boundary_roundtrips_all_thresholds_and_bit_alignments() {
        let targets: &[u16] = &[
            510, 511, 512, 1022, 1023, 1024, 2046, 2047, 2048, 4093, 4094,
        ];
        let mut covered = [[false; 8]; 11];

        // One full LZW dictionary cycle (258..4094 + 12-bit CLEAR) advances total_bits by
        // 43234 ≡ 2 (mod 8), so 4+ cycles cover all 4 parity-reachable bit alignments of
        // `lzw_encode_tiff` for every threshold in `targets`. We additionally verify all 8 bit
        // alignments `0..8` by prepending `0..8` 9-bit `CLEAR_CODE`s (`gcd(9, 8) == 1`).
        let mut state: u32 = 0x9E37_79B9;
        let mut stream = Vec::with_capacity(48_000);
        for _ in 0..48_000 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            stream.push((state >> 24) as u8);
        }

        let mut hash_keys = vec![0u32; LZW_HASH_SIZE];
        let mut hash_vals = vec![0u16; LZW_HASH_SIZE];
        let mut hash_gen = vec![0u32; LZW_HASH_SIZE];
        let mut cur_gen: u32 = 1;
        let mut next_code: u16 = LZW_FIRST_CODE;
        let mut omega: u16 = u16::from(stream[0]);

        let verify_all_8_alignments = |slice: &[u8], label_code: u16| {
            let encoded = lzw_encode_tiff(slice);
            let decoded = lzw_decode_tiff(&encoded, slice.len()).unwrap_or_else(|e| {
                panic!(
                    "LZW roundtrip failed at next_code={label_code}, len={}: {e}",
                    slice.len()
                )
            });
            assert_eq!(decoded, slice);

            // Shift the entire bitstream by 1..=7 bits using leading 9-bit CLEAR codes (gcd(9,8)=1)
            // so the final omega + EOI + padding lands on all 8 byte-boundary bit alignments.
            for extra_clears in 1usize..8 {
                let mut shifted = MsbBitWriter::with_capacity(encoded.len() + 12);
                for _ in 0..extra_clears {
                    shifted.write_bits(LZW_CLEAR_CODE, 9);
                }
                for &b in &encoded {
                    shifted.write_bits(u16::from(b), 8);
                }
                let shifted_bytes = shifted.finish();
                let dec_shifted =
                    lzw_decode_tiff(&shifted_bytes, slice.len()).unwrap_or_else(|e| {
                        panic!(
                            "LZW shifted roundtrip failed at next_code={label_code}, extra_clears={extra_clears}: {e}"
                        )
                    });
                assert_eq!(dec_shifted, slice);
            }
        };

        for (pos, &k) in stream.iter().enumerate().skip(1) {
            let key = (u32::from(omega) << 8) | u32::from(k);
            let mut idx = ((key.wrapping_mul(2654435761)) >> 19) as usize & LZW_HASH_MASK;
            let mut found = None;
            loop {
                if hash_gen[idx] != cur_gen {
                    break;
                }
                if hash_keys[idx] == key {
                    found = Some(hash_vals[idx]);
                    break;
                }
                idx = (idx + 1) & LZW_HASH_MASK;
            }
            if let Some(code) = found {
                omega = code;
            } else {
                hash_gen[idx] = cur_gen;
                hash_keys[idx] = key;
                hash_vals[idx] = next_code;
                next_code += 1;
                if next_code == LZW_MAX_ENCODER_CODE {
                    if let Some(t_idx) = targets.iter().position(|&t| t == LZW_MAX_ENCODER_CODE) {
                        let slice = &stream[..=pos];
                        let (_, bit_align) = simulate_lzw_final_state(slice);
                        if !covered[t_idx][bit_align] {
                            verify_all_8_alignments(slice, LZW_MAX_ENCODER_CODE);
                            covered[t_idx][bit_align] = true;
                        }
                    }
                    cur_gen = cur_gen.wrapping_add(1);
                    if cur_gen == 0 {
                        hash_gen.fill(0);
                        cur_gen = 1;
                    }
                    next_code = LZW_FIRST_CODE;
                }
                omega = u16::from(k);
            }

            if let Some(t_idx) = targets.iter().position(|&t| t == next_code) {
                let slice = &stream[..=pos];
                let (actual_next, bit_align) = simulate_lzw_final_state(slice);
                if actual_next == next_code && !covered[t_idx][bit_align] {
                    verify_all_8_alignments(slice, actual_next);
                    covered[t_idx][bit_align] = true;
                }
            }

            if covered
                .iter()
                .all(|row| row.iter().filter(|&&b| b).count() == 4)
            {
                break;
            }
        }

        for (t_idx, &target) in targets.iter().enumerate() {
            let hits = covered[t_idx].iter().filter(|&&b| b).count();
            assert_eq!(
                hits, 4,
                "expected all 4 native parity bit alignments (each tested across 8 shifted alignments) for LZW next_code={target}"
            );
        }
    }

    #[test]
    fn bigtiff_compression_serde_canonical_and_aliases() {
        assert_eq!(
            serde_json::to_string(&BigTiffCompression::Deflate).unwrap(),
            "\"deflate\""
        );
        assert_eq!(
            serde_json::to_string(&BigTiffCompression::Lzw).unwrap(),
            "\"lzw\""
        );
        assert_eq!(
            serde_json::to_string(&BigTiffCompression::Jpeg75).unwrap(),
            "\"jpeg_75\""
        );

        for (raw, expected) in [
            ("\"deflate\"", BigTiffCompression::Deflate),
            ("\"DEFLATE\"", BigTiffCompression::Deflate),
            ("\"zlib\"", BigTiffCompression::Deflate),
            ("\"lzw\"", BigTiffCompression::Lzw),
            ("\"LZW\"", BigTiffCompression::Lzw),
            ("\"jpeg_75\"", BigTiffCompression::Jpeg75),
            ("\"jpeg75\"", BigTiffCompression::Jpeg75),
            ("\"jpeg\"", BigTiffCompression::Jpeg75),
            ("\"jpg\"", BigTiffCompression::Jpeg75),
            ("\"JPEG\"", BigTiffCompression::Jpeg75),
            ("\"JPEG_75\"", BigTiffCompression::Jpeg75),
            ("\"JPEG75\"", BigTiffCompression::Jpeg75),
        ] {
            let parsed: BigTiffCompression = serde_json::from_str(raw)
                .unwrap_or_else(|e| panic!("failed to deserialize {raw}: {e}"));
            assert_eq!(parsed, expected);
        }
    }

    #[test]
    fn premultiplied_bilinear_upsample_preserves_white_overlay_rgb_without_dark_halo() {
        // 2x2 tile: left column opaque white [255,255,255,255], right column transparent [0,0,0,0].
        let src = vec![
            255, 255, 255, 255, 0, 0, 0, 0, // row 0
            255, 255, 255, 255, 0, 0, 0, 0, // row 1
        ];

        let resized = resize_rgba_bilinear(&src, 2, 2, 8, 8).unwrap();
        let mut saw_partial_alpha = false;
        for px in resized.as_chunks::<4>().0 {
            if px[3] > 0 {
                assert_eq!(
                    [px[0], px[1], px[2]],
                    [255, 255, 255],
                    "upsampled white glyph pixel with alpha={} must not darken to gray halo: {px:?}",
                    px[3]
                );
                if px[3] < 255 {
                    saw_partial_alpha = true;
                }
            } else {
                assert_eq!(*px, [0, 0, 0, 0]);
            }
        }
        assert!(
            saw_partial_alpha,
            "expected partial-alpha boundary pixels in upsampled overlay"
        );

        // Also test crop_and_upsample_rgba_bilinear (zoom_diff = 1, 4x4 source -> 8x8 quadrant).
        let mut src4 = vec![0u8; 4 * 4 * 4];
        for y in 0..4usize {
            let i = (y * 4) * 4;
            src4[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
        }
        let upsampled = crop_and_upsample_rgba_bilinear(&src4, 4, 4, 0, 0, 1, 8, 8).unwrap();
        let mut saw_crop_partial = false;
        for px in upsampled.as_chunks::<4>().0 {
            if px[3] > 0 {
                assert_eq!(
                    [px[0], px[1], px[2]],
                    [255, 255, 255],
                    "cropped+upsampled white overlay pixel must preserve pure white RGB: {px:?}"
                );
                if px[3] < 255 {
                    saw_crop_partial = true;
                }
            } else {
                assert_eq!(*px, [0, 0, 0, 0]);
            }
        }
        assert!(
            saw_crop_partial,
            "expected partial-alpha boundary pixels in cropped+upsampled overlay"
        );
    }
}
