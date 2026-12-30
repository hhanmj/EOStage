use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use flate2::read::ZlibDecoder;
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};

use crate::error::S1SafeError;

/// Default maximum bounded RAM buffer for TIFF strip decoding/encoding (32 MiB).
pub const MAX_TIFF_BUFFER_BYTES: usize = 32 * 1024 * 1024;

/// Maximum permitted IFD entry count to reject malformed headers before allocation.
const MAX_IFD_ENTRIES: usize = 1024;

/// Maximum permitted byte size of a single non-pixel tag array payload (16 MiB).
const MAX_TAG_PAYLOAD_BYTES: u64 = 16 * 1024 * 1024;

/// Strict Classic TIFF 32-bit safety limit: 3.8 GiB (below the 4 GiB u32 offset ceiling).
pub const MAX_CLASSIC_TIFF_BYTES: u64 = (38u64 * 1024 * 1024 * 1024) / 10;

/// TIFF byte order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TiffByteOrder {
    LittleEndian,
    BigEndian,
}

/// TIFF container version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TiffVersion {
    Classic,
    BigTiff,
}

/// Parsed TIFF image header and IFD metadata relevant to Sentinel-1 CInt16 SLC products.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TiffMetadata {
    pub byte_order: TiffByteOrder,
    pub version: TiffVersion,
    pub width: u32,
    pub height: u32,
    pub bits_per_sample: Vec<u16>,
    pub samples_per_pixel: u16,
    pub sample_format: Vec<u16>,
    pub compression: u16,
    pub predictor: u16,
    pub rows_per_strip: u32,
    pub photometric_interpretation: Option<u16>,
    pub planar_configuration: Option<u16>,
    pub image_description: Option<String>,
    pub software: Option<String>,
    pub date_time: Option<String>,
    pub strip_offsets: Vec<u64>,
    pub strip_byte_counts: Vec<u64>,
    pub model_tiepoints: Option<Vec<f64>>,
    pub geo_key_directory: Option<Vec<u16>>,
    pub geo_double_params: Option<Vec<f64>>,
    pub geo_ascii_params: Option<String>,
    pub file_size_bytes: u64,
    /// Ordered IFD tag IDs as stored in the file (used for strict sorted-tag verification).
    pub ifd_tag_ids: Vec<u16>,
}

/// TIFF tag IDs used by Sentinel-1 SLC GeoTIFF files.
pub mod tags {
    pub const IMAGE_WIDTH: u16 = 256;
    pub const IMAGE_LENGTH: u16 = 257;
    pub const BITS_PER_SAMPLE: u16 = 258;
    pub const COMPRESSION: u16 = 259;
    pub const PHOTOMETRIC_INTERPRETATION: u16 = 262;
    pub const IMAGE_DESCRIPTION: u16 = 270;
    pub const STRIP_OFFSETS: u16 = 273;
    pub const SAMPLES_PER_PIXEL: u16 = 277;
    pub const ROWS_PER_STRIP: u16 = 278;
    pub const STRIP_BYTE_COUNTS: u16 = 279;
    pub const PLANAR_CONFIGURATION: u16 = 284;
    pub const SOFTWARE: u16 = 305;
    pub const DATE_TIME: u16 = 306;
    pub const PREDICTOR: u16 = 317;
    pub const TILE_WIDTH: u16 = 322;
    pub const TILE_LENGTH: u16 = 323;
    pub const TILE_OFFSETS: u16 = 324;
    pub const TILE_BYTE_COUNTS: u16 = 325;
    pub const SAMPLE_FORMAT: u16 = 339;
    pub const MODEL_TIEPOINT: u16 = 33_922;
    pub const GEO_KEY_DIRECTORY: u16 = 34_735;
    pub const GEO_DOUBLE_PARAMS: u16 = 34_736;
    pub const GEO_ASCII_PARAMS: u16 = 34_737;
}

const TIFF_TYPE_BYTE: u16 = 1;
const TIFF_TYPE_ASCII: u16 = 2;
const TIFF_TYPE_SHORT: u16 = 3;
const TIFF_TYPE_LONG: u16 = 4;
const TIFF_TYPE_RATIONAL: u16 = 5;
const TIFF_TYPE_SBYTE: u16 = 6;
const TIFF_TYPE_UNDEFINED: u16 = 7;
const TIFF_TYPE_SSHORT: u16 = 8;
const TIFF_TYPE_SLONG: u16 = 9;
const TIFF_TYPE_SRATIONAL: u16 = 10;
const TIFF_TYPE_FLOAT: u16 = 11;
const TIFF_TYPE_DOUBLE: u16 = 12;
const TIFF_TYPE_LONG8: u16 = 16;
const TIFF_TYPE_SLONG8: u16 = 17;
const TIFF_TYPE_IFD8: u16 = 18;

const COMPRESSION_NONE: u16 = 1;
const COMPRESSION_ADOBE_DEFLATE: u16 = 8;
const COMPRESSION_DEFLATE_LEGACY: u16 = 32_946;

const PREDICTOR_NONE: u16 = 1;
const PREDICTOR_HORIZONTAL: u16 = 2;

const SAMPLE_FORMAT_INT: u16 = 2;
const SAMPLE_FORMAT_COMPLEX_INT: u16 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PixelEncoding {
    /// `BitsPerSample = [32], SamplesPerPixel = 1, SampleFormat = [5]`
    PackedCInt16,
    /// `BitsPerSample = [16, 16], SamplesPerPixel = 2, SampleFormat = [5, 5] | [2, 2]`
    InterleavedI16Pair,
}

/// Bounded-memory streaming TIFF / BigTIFF reader for Sentinel-1 `CInt16` bursts.
pub struct TiffReader<R: Read + Seek> {
    reader: R,
    metadata: TiffMetadata,
    encoding: PixelEncoding,
    effective_rows_per_strip: u32,
    max_buffer_bytes: usize,
    row_byte_len: usize,
    current_strip_idx: usize,
    strip_row_offset: u32,
    row_in_chunk: u32,
    chunk_rows_loaded: u32,
    next_row_idx: u32,
    strip_buf: Vec<u8>,
    compressed_buf: Vec<u8>,
}

impl TiffReader<File> {
    pub fn open(path: &Path) -> Result<Self, S1SafeError> {
        Self::open_with_budget(path, MAX_TIFF_BUFFER_BYTES)
    }

    pub fn open_with_budget(path: &Path, max_buffer_bytes: usize) -> Result<Self, S1SafeError> {
        let file = File::open(path)
            .map_err(|e| S1SafeError::io(format!("open TIFF '{}'", path.display()), e))?;
        Self::from_reader(file, max_buffer_bytes)
    }
}

impl<R: Read + Seek> TiffReader<R> {
    pub fn from_reader(mut reader: R, max_buffer_bytes: usize) -> Result<Self, S1SafeError> {
        let metadata = parse_tiff_metadata(&mut reader)?;
        let encoding = validate_s1_cint16_format(&metadata)?;

        let row_byte_len = usize::try_from(
            u64::from(metadata.width)
                .checked_mul(4)
                .ok_or_else(|| S1SafeError::overflow("TIFF row byte length"))?,
        )
        .map_err(|_| S1SafeError::overflow("TIFF row byte length usize"))?;

        if row_byte_len > max_buffer_bytes {
            return Err(S1SafeError::TiffBufferLimitExceeded {
                required_bytes: row_byte_len as u64,
                limit_bytes: max_buffer_bytes as u64,
            });
        }

        let effective_rows_per_strip = metadata.rows_per_strip.min(metadata.height);
        if metadata.compression != COMPRESSION_NONE {
            let max_strip_uncompressed = u64::from(effective_rows_per_strip)
                .checked_mul(row_byte_len as u64)
                .ok_or_else(|| S1SafeError::overflow("TIFF strip buffer size"))?;
            if max_strip_uncompressed > max_buffer_bytes as u64 {
                return Err(S1SafeError::TiffBufferLimitExceeded {
                    required_bytes: max_strip_uncompressed,
                    limit_bytes: max_buffer_bytes as u64,
                });
            }
        }

        Ok(Self {
            reader,
            metadata,
            encoding,
            effective_rows_per_strip,
            max_buffer_bytes,
            row_byte_len,
            current_strip_idx: 0,
            strip_row_offset: 0,
            row_in_chunk: 0,
            chunk_rows_loaded: 0,
            next_row_idx: 0,
            strip_buf: Vec::new(),
            compressed_buf: Vec::new(),
        })
    }

    pub fn metadata(&self) -> &TiffMetadata {
        &self.metadata
    }

    pub fn row_byte_len(&self) -> usize {
        self.row_byte_len
    }

    /// Peak scratch buffer capacity currently allocated inside the reader.
    pub fn buffer_bytes(&self) -> usize {
        self.strip_buf
            .capacity()
            .saturating_add(self.compressed_buf.capacity())
    }

    /// Reads the next row as canonical little-endian `CInt16` (`[I_lo, I_hi, Q_lo, Q_hi]`).
    ///
    /// Returns `Ok(true)` if a row was written to `out`, or `Ok(false)` at EOF.
    pub fn read_next_row(&mut self, out: &mut [u8]) -> Result<bool, S1SafeError> {
        if self.next_row_idx >= self.metadata.height {
            return Ok(false);
        }
        if out.len() != self.row_byte_len {
            return Err(S1SafeError::TiffFormat {
                reason: format!(
                    "row output buffer length mismatch: expected {}, got {}",
                    self.row_byte_len,
                    out.len()
                ),
            });
        }

        if self.row_in_chunk >= self.chunk_rows_loaded {
            self.load_next_chunk()?;
            self.row_in_chunk = 0;
        }

        let start = (self.row_in_chunk as usize)
            .checked_mul(self.row_byte_len)
            .ok_or_else(|| S1SafeError::overflow("strip row slice start"))?;
        let end = start
            .checked_add(self.row_byte_len)
            .ok_or_else(|| S1SafeError::overflow("strip row slice end"))?;
        let src = self
            .strip_buf
            .get(start..end)
            .ok_or_else(|| S1SafeError::TiffTruncated {
                reason: format!("decoded strip truncated at row {}", self.next_row_idx),
            })?;
        out.copy_from_slice(src);
        self.row_in_chunk += 1;
        self.next_row_idx += 1;
        Ok(true)
    }

    fn load_next_chunk(&mut self) -> Result<(), S1SafeError> {
        let strip_idx = self.current_strip_idx;
        let offset = *self.metadata.strip_offsets.get(strip_idx).ok_or_else(|| {
            S1SafeError::TiffTruncated {
                reason: format!("missing strip offset for strip {strip_idx}"),
            }
        })?;
        let byte_count = *self
            .metadata
            .strip_byte_counts
            .get(strip_idx)
            .ok_or_else(|| S1SafeError::TiffTruncated {
                reason: format!("missing strip byte count for strip {strip_idx}"),
            })?;

        let end_off = offset
            .checked_add(byte_count)
            .ok_or_else(|| S1SafeError::overflow("strip offset + byte count"))?;
        if end_off > self.metadata.file_size_bytes {
            return Err(S1SafeError::TiffTruncated {
                reason: format!(
                    "strip {strip_idx} range [{offset}, {end_off}) exceeds file size {}",
                    self.metadata.file_size_bytes
                ),
            });
        }

        let strip_start_row = self.next_row_idx - self.strip_row_offset;
        let total_strip_rows =
            (self.metadata.height - strip_start_row).min(self.effective_rows_per_strip);
        let strip_rows_remaining = total_strip_rows - self.strip_row_offset;
        let total_strip_bytes = u64::from(total_strip_rows)
            .checked_mul(self.row_byte_len as u64)
            .ok_or_else(|| S1SafeError::overflow("expected strip byte count"))?;

        let loaded_rows = match self.metadata.compression {
            COMPRESSION_NONE => {
                if byte_count < total_strip_bytes {
                    return Err(S1SafeError::TiffTruncated {
                        reason: format!(
                            "uncompressed strip {strip_idx} has {byte_count} bytes, expected at least {total_strip_bytes}"
                        ),
                    });
                }
                let max_chunk_rows =
                    u32::try_from((self.max_buffer_bytes / self.row_byte_len).max(1))
                        .unwrap_or(u32::MAX);
                let chunk_rows = strip_rows_remaining.min(max_chunk_rows);
                let chunk_bytes = (chunk_rows as usize)
                    .checked_mul(self.row_byte_len)
                    .ok_or_else(|| S1SafeError::overflow("chunk byte count"))?;
                let chunk_offset = offset
                    .checked_add(
                        u64::from(self.strip_row_offset)
                            .checked_mul(self.row_byte_len as u64)
                            .ok_or_else(|| S1SafeError::overflow("chunk strip row offset"))?,
                    )
                    .ok_or_else(|| S1SafeError::overflow("chunk file offset"))?;

                self.reader
                    .seek(SeekFrom::Start(chunk_offset))
                    .map_err(|e| S1SafeError::io(format!("seek strip {strip_idx}"), e))?;
                self.strip_buf.resize(chunk_bytes, 0);
                self.reader
                    .read_exact(&mut self.strip_buf[..chunk_bytes])
                    .map_err(|e| S1SafeError::TiffTruncated {
                        reason: format!("read uncompressed strip {strip_idx}: {e}"),
                    })?;

                self.strip_row_offset += chunk_rows;
                if self.strip_row_offset >= total_strip_rows {
                    self.current_strip_idx += 1;
                    self.strip_row_offset = 0;
                }
                chunk_rows
            }
            COMPRESSION_ADOBE_DEFLATE | COMPRESSION_DEFLATE_LEGACY => {
                let expected_bytes = usize::try_from(total_strip_bytes)
                    .map_err(|_| S1SafeError::overflow("expected strip byte count usize"))?;
                if expected_bytes > self.max_buffer_bytes {
                    return Err(S1SafeError::TiffBufferLimitExceeded {
                        required_bytes: total_strip_bytes,
                        limit_bytes: self.max_buffer_bytes as u64,
                    });
                }
                if byte_count > self.max_buffer_bytes as u64 {
                    return Err(S1SafeError::TiffBufferLimitExceeded {
                        required_bytes: byte_count,
                        limit_bytes: self.max_buffer_bytes as u64,
                    });
                }
                self.reader
                    .seek(SeekFrom::Start(offset))
                    .map_err(|e| S1SafeError::io(format!("seek strip {strip_idx}"), e))?;
                self.strip_buf.resize(expected_bytes, 0);
                let comp_len = byte_count as usize;
                self.compressed_buf.resize(comp_len, 0);
                self.reader
                    .read_exact(&mut self.compressed_buf[..comp_len])
                    .map_err(|e| S1SafeError::TiffTruncated {
                        reason: format!("read deflate strip {strip_idx}: {e}"),
                    })?;
                let mut decoder = ZlibDecoder::new(&self.compressed_buf[..comp_len]);
                decoder
                    .read_exact(&mut self.strip_buf[..expected_bytes])
                    .map_err(|e| S1SafeError::TiffTruncated {
                        reason: format!("inflate deflate strip {strip_idx}: {e}"),
                    })?;
                let mut extra = [0u8; 1];
                let trailing = decoder
                    .read(&mut extra)
                    .map_err(|e| S1SafeError::TiffFormat {
                        reason: format!("deflate trailing check failed on strip {strip_idx}: {e}"),
                    })?;
                if trailing != 0 {
                    return Err(S1SafeError::TiffFormat {
                        reason: format!(
                            "deflate strip {strip_idx} inflated beyond expected {expected_bytes} bytes"
                        ),
                    });
                }
                self.current_strip_idx += 1;
                self.strip_row_offset = 0;
                total_strip_rows
            }
            other => {
                return Err(S1SafeError::UnsupportedTiffCompression { compression: other });
            }
        };

        // Apply horizontal differencing predictor and normalize to little-endian CInt16.
        for r in 0..(loaded_rows as usize) {
            let start = r * self.row_byte_len;
            let row = &mut self.strip_buf[start..start + self.row_byte_len];
            decode_and_normalize_row(
                row,
                self.metadata.byte_order,
                self.metadata.predictor,
                self.encoding,
            )?;
        }

        self.chunk_rows_loaded = loaded_rows;
        Ok(())
    }
}

fn decode_and_normalize_row(
    row: &mut [u8],
    byte_order: TiffByteOrder,
    predictor: u16,
    encoding: PixelEncoding,
) -> Result<(), S1SafeError> {
    let (pixels, rem) = row.as_chunks_mut::<4>();
    if !rem.is_empty() {
        return Err(S1SafeError::TiffFormat {
            reason: "row byte length is not a multiple of 4 bytes (CInt16)".to_string(),
        });
    }

    match (predictor, encoding) {
        (PREDICTOR_NONE, PixelEncoding::PackedCInt16)
        | (PREDICTOR_NONE, PixelEncoding::InterleavedI16Pair) => {
            if byte_order == TiffByteOrder::BigEndian {
                // Big-endian CInt16 stores each 16-bit (I, Q) component in network byte order.
                for px in pixels {
                    *px = [px[1], px[0], px[3], px[2]];
                }
            }
        }
        (PREDICTOR_HORIZONTAL, PixelEncoding::PackedCInt16) => {
            // libtiff horAcc32 / swabHorAcc32: Big-Endian files suppress TIFFSwabArrayOfShort,
            // difference native 32-bit words ((Q_u16 << 16) | I_u16), and byte-swap 32-bit words.
            // After wrapping_add in file byte order, `acc.to_le_bytes()` is already canonical
            // little-endian `[I_lo, I_hi, Q_lo, Q_hi]` for both endiannesses.
            let mut acc: u32 = 0;
            for px in pixels {
                let delta = match byte_order {
                    TiffByteOrder::LittleEndian => u32::from_le_bytes(*px),
                    TiffByteOrder::BigEndian => u32::from_be_bytes(*px),
                };
                acc = acc.wrapping_add(delta);
                *px = acc.to_le_bytes();
            }
        }
        (PREDICTOR_HORIZONTAL, PixelEncoding::InterleavedI16Pair) => {
            // Stride-2 wrapping u16 accumulation for (I, Q) components independently.
            let mut acc_i: u16 = 0;
            let mut acc_q: u16 = 0;
            for px in pixels {
                let (di, dq) = match byte_order {
                    TiffByteOrder::LittleEndian => (
                        u16::from_le_bytes([px[0], px[1]]),
                        u16::from_le_bytes([px[2], px[3]]),
                    ),
                    TiffByteOrder::BigEndian => (
                        u16::from_be_bytes([px[0], px[1]]),
                        u16::from_be_bytes([px[2], px[3]]),
                    ),
                };
                acc_i = acc_i.wrapping_add(di);
                acc_q = acc_q.wrapping_add(dq);
                let i_le = acc_i.to_le_bytes();
                let q_le = acc_q.to_le_bytes();
                *px = [i_le[0], i_le[1], q_le[0], q_le[1]];
            }
        }
        (other, _) => {
            return Err(S1SafeError::TiffFormat {
                reason: format!("unsupported TIFF predictor: {other}"),
            });
        }
    }

    Ok(())
}

fn validate_s1_cint16_format(meta: &TiffMetadata) -> Result<PixelEncoding, S1SafeError> {
    match meta.compression {
        COMPRESSION_NONE | COMPRESSION_ADOBE_DEFLATE | COMPRESSION_DEFLATE_LEGACY => {}
        other => {
            return Err(S1SafeError::UnsupportedTiffCompression { compression: other });
        }
    }

    let planar_cfg = meta.planar_configuration.unwrap_or(1);
    if planar_cfg != 1 {
        return Err(S1SafeError::TiffFormat {
            reason: format!("unsupported PlanarConfiguration {planar_cfg} (expected 1 / chunky)"),
        });
    }

    let encoding = if meta.samples_per_pixel == 1
        && meta.bits_per_sample == [32]
        && meta.sample_format == [SAMPLE_FORMAT_COMPLEX_INT]
    {
        PixelEncoding::PackedCInt16
    } else if meta.samples_per_pixel == 2
        && meta.bits_per_sample == [16, 16]
        && (meta.sample_format == [SAMPLE_FORMAT_COMPLEX_INT, SAMPLE_FORMAT_COMPLEX_INT]
            || meta.sample_format == [SAMPLE_FORMAT_COMPLEX_INT]
            || meta.sample_format == [SAMPLE_FORMAT_INT, SAMPLE_FORMAT_INT]
            || meta.sample_format == [SAMPLE_FORMAT_INT])
    {
        PixelEncoding::InterleavedI16Pair
    } else {
        return Err(S1SafeError::UnsupportedComplexFormat {
            sample_format: meta.sample_format.clone(),
            bits_per_sample: meta.bits_per_sample.clone(),
            samples_per_pixel: meta.samples_per_pixel,
        });
    };

    if meta.predictor != PREDICTOR_NONE && meta.predictor != PREDICTOR_HORIZONTAL {
        return Err(S1SafeError::UnsupportedTiffPredictor {
            predictor: meta.predictor,
            bits_per_sample: meta.bits_per_sample.clone(),
            samples_per_pixel: meta.samples_per_pixel,
        });
    }

    if meta.width == 0 || meta.height == 0 || meta.rows_per_strip == 0 {
        return Err(S1SafeError::TiffFormat {
            reason: format!(
                "invalid image dimensions width={}, height={}, rows_per_strip={}",
                meta.width, meta.height, meta.rows_per_strip
            ),
        });
    }

    let effective_rows_per_strip = meta.rows_per_strip.min(meta.height);
    let expected_strips = meta.height.div_ceil(effective_rows_per_strip) as usize;
    if meta.strip_offsets.len() != expected_strips
        || meta.strip_byte_counts.len() != expected_strips
    {
        return Err(S1SafeError::TiffFormat {
            reason: format!(
                "strip count mismatch: expected {expected_strips}, got offsets={} byte_counts={}",
                meta.strip_offsets.len(),
                meta.strip_byte_counts.len()
            ),
        });
    }

    for (idx, (&off, &cnt)) in meta
        .strip_offsets
        .iter()
        .zip(meta.strip_byte_counts.iter())
        .enumerate()
    {
        let end = off
            .checked_add(cnt)
            .ok_or_else(|| S1SafeError::overflow(format!("strip {idx} offset + byte_count")))?;
        if end > meta.file_size_bytes {
            return Err(S1SafeError::TiffTruncated {
                reason: format!(
                    "strip {idx} range [{off}, {end}) exceeds file size {}",
                    meta.file_size_bytes
                ),
            });
        }
    }

    Ok(encoding)
}

/// Parses TIFF / BigTIFF metadata and IFD tables without reading pixel data.
pub fn parse_tiff_metadata<R: Read + Seek>(reader: &mut R) -> Result<TiffMetadata, S1SafeError> {
    let file_size_bytes = reader
        .seek(SeekFrom::End(0))
        .map_err(|e| S1SafeError::io("seek TIFF end", e))?;
    if file_size_bytes < 8 {
        return Err(S1SafeError::TiffTruncated {
            reason: format!("TIFF file is only {file_size_bytes} bytes"),
        });
    }
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| S1SafeError::io("seek TIFF start", e))?;

    let mut hdr8 = [0u8; 8];
    reader
        .read_exact(&mut hdr8)
        .map_err(|e| S1SafeError::TiffTruncated {
            reason: format!("read TIFF header: {e}"),
        })?;

    let byte_order = match &hdr8[0..2] {
        b"II" => TiffByteOrder::LittleEndian,
        b"MM" => TiffByteOrder::BigEndian,
        _ => {
            return Err(S1SafeError::TiffFormat {
                reason: "invalid TIFF byte-order marker (expected 'II' or 'MM')".to_string(),
            });
        }
    };

    let version_num = read_u16(&hdr8[2..4], byte_order);
    let (version, first_ifd_offset) = match version_num {
        42 => (
            TiffVersion::Classic,
            u64::from(read_u32(&hdr8[4..8], byte_order)),
        ),
        43 => {
            if file_size_bytes < 16 {
                return Err(S1SafeError::TiffTruncated {
                    reason: format!("BigTIFF header truncated: {file_size_bytes} bytes"),
                });
            }
            let mut hdr_ext = [0u8; 8];
            reader
                .read_exact(&mut hdr_ext)
                .map_err(|e| S1SafeError::TiffTruncated {
                    reason: format!("read BigTIFF header extension: {e}"),
                })?;
            let offset_size = read_u16(&hdr8[4..6], byte_order);
            let reserved = read_u16(&hdr8[6..8], byte_order);
            if offset_size != 8 || reserved != 0 {
                return Err(S1SafeError::TiffFormat {
                    reason: format!(
                        "unsupported BigTIFF header fields offset_size={offset_size}, reserved={reserved}"
                    ),
                });
            }
            (TiffVersion::BigTiff, read_u64(&hdr_ext, byte_order))
        }
        other => {
            return Err(S1SafeError::TiffFormat {
                reason: format!("invalid TIFF version magic {other} (expected 42 or 43)"),
            });
        }
    };

    if first_ifd_offset == 0 || first_ifd_offset >= file_size_bytes {
        return Err(S1SafeError::TiffTruncated {
            reason: format!(
                "IFD offset {first_ifd_offset} out of bounds for file size {file_size_bytes}"
            ),
        });
    }

    reader
        .seek(SeekFrom::Start(first_ifd_offset))
        .map_err(|e| S1SafeError::io("seek first IFD", e))?;

    let (num_entries, entry_size) = match version {
        TiffVersion::Classic => {
            let mut cnt_buf = [0u8; 2];
            reader
                .read_exact(&mut cnt_buf)
                .map_err(|e| S1SafeError::TiffTruncated {
                    reason: format!("read Classic IFD entry count: {e}"),
                })?;
            (usize::from(read_u16(&cnt_buf, byte_order)), 12usize)
        }
        TiffVersion::BigTiff => {
            let mut cnt_buf = [0u8; 8];
            reader
                .read_exact(&mut cnt_buf)
                .map_err(|e| S1SafeError::TiffTruncated {
                    reason: format!("read BigTIFF IFD entry count: {e}"),
                })?;
            let cnt = read_u64(&cnt_buf, byte_order);
            let cnt_usize = usize::try_from(cnt).map_err(|_| S1SafeError::TiffFormat {
                reason: format!("BigTIFF IFD entry count overflow: {cnt}"),
            })?;
            (cnt_usize, 20usize)
        }
    };

    if num_entries == 0 || num_entries > MAX_IFD_ENTRIES {
        return Err(S1SafeError::TiffFormat {
            reason: format!(
                "IFD entry count {num_entries} out of supported range 1..={MAX_IFD_ENTRIES}"
            ),
        });
    }

    let table_bytes = num_entries
        .checked_mul(entry_size)
        .ok_or_else(|| S1SafeError::overflow("IFD entry table size"))?;
    let table_end = first_ifd_offset
        .checked_add(if version == TiffVersion::Classic {
            2
        } else {
            8
        })
        .and_then(|v| v.checked_add(table_bytes as u64))
        .ok_or_else(|| S1SafeError::overflow("IFD entry table end"))?;
    if table_end > file_size_bytes {
        return Err(S1SafeError::TiffTruncated {
            reason: format!("IFD entry table end {table_end} exceeds file size {file_size_bytes}"),
        });
    }

    let mut raw_table = vec![0u8; table_bytes];
    reader
        .read_exact(&mut raw_table)
        .map_err(|e| S1SafeError::TiffTruncated {
            reason: format!("read IFD entry table: {e}"),
        })?;

    let mut entries = Vec::with_capacity(num_entries);
    let mut ifd_tag_ids = Vec::with_capacity(num_entries);
    for i in 0..num_entries {
        let e = &raw_table[i * entry_size..(i + 1) * entry_size];
        let entry = match version {
            TiffVersion::Classic => {
                let mut inline_bytes = [0u8; 8];
                inline_bytes[0..4].copy_from_slice(&e[8..12]);
                RawEntry {
                    tag: read_u16(&e[0..2], byte_order),
                    field_type: read_u16(&e[2..4], byte_order),
                    count: u64::from(read_u32(&e[4..8], byte_order)),
                    inline_bytes,
                    offset_value: u64::from(read_u32(&e[8..12], byte_order)),
                }
            }
            TiffVersion::BigTiff => {
                let mut inline_bytes = [0u8; 8];
                inline_bytes.copy_from_slice(&e[12..20]);
                RawEntry {
                    tag: read_u16(&e[0..2], byte_order),
                    field_type: read_u16(&e[2..4], byte_order),
                    count: read_u64(&e[4..12], byte_order),
                    inline_bytes,
                    offset_value: read_u64(&e[12..20], byte_order),
                }
            }
        };
        ifd_tag_ids.push(entry.tag);
        entries.push(entry);
    }

    let mut width: Option<u32> = None;
    let mut height: Option<u32> = None;
    let mut bits_per_sample: Option<Vec<u16>> = None;
    let mut samples_per_pixel: u16 = 1;
    let mut sample_format: Option<Vec<u16>> = None;
    let mut compression: u16 = COMPRESSION_NONE;
    let mut predictor: u16 = PREDICTOR_NONE;
    let mut rows_per_strip: Option<u32> = None;
    let mut photometric_interpretation: Option<u16> = None;
    let mut planar_configuration: Option<u16> = None;
    let mut image_description: Option<String> = None;
    let mut software: Option<String> = None;
    let mut date_time: Option<String> = None;
    let mut strip_offsets: Option<Vec<u64>> = None;
    let mut strip_byte_counts: Option<Vec<u64>> = None;
    let mut model_tiepoints: Option<Vec<f64>> = None;
    let mut geo_key_directory: Option<Vec<u16>> = None;
    let mut geo_double_params: Option<Vec<f64>> = None;
    let mut geo_ascii_params: Option<String> = None;

    for entry in entries {
        match entry.tag {
            tags::TILE_WIDTH | tags::TILE_LENGTH | tags::TILE_OFFSETS | tags::TILE_BYTE_COUNTS => {
                return Err(S1SafeError::TiffFormat {
                    reason: format!(
                        "tiled TIFF layout (tag {}) is not supported for Sentinel-1 SLC bursts",
                        entry.tag
                    ),
                });
            }
            tags::IMAGE_WIDTH => {
                let vals = read_tag_u64_vec(reader, &entry, byte_order, version, file_size_bytes)?;
                width = Some(single_u32(&vals, "ImageWidth")?);
            }
            tags::IMAGE_LENGTH => {
                let vals = read_tag_u64_vec(reader, &entry, byte_order, version, file_size_bytes)?;
                height = Some(single_u32(&vals, "ImageLength")?);
            }
            tags::BITS_PER_SAMPLE => {
                let vals = read_tag_u64_vec(reader, &entry, byte_order, version, file_size_bytes)?;
                bits_per_sample = Some(to_u16_vec(&vals, "BitsPerSample")?);
            }
            tags::COMPRESSION => {
                let vals = read_tag_u64_vec(reader, &entry, byte_order, version, file_size_bytes)?;
                compression = single_u16(&vals, "Compression")?;
            }
            tags::PHOTOMETRIC_INTERPRETATION => {
                let vals = read_tag_u64_vec(reader, &entry, byte_order, version, file_size_bytes)?;
                photometric_interpretation = Some(single_u16(&vals, "PhotometricInterpretation")?);
            }
            tags::IMAGE_DESCRIPTION => {
                image_description = Some(read_tag_ascii(reader, &entry, version, file_size_bytes)?);
            }
            tags::STRIP_OFFSETS => {
                strip_offsets = Some(read_tag_u64_vec(
                    reader,
                    &entry,
                    byte_order,
                    version,
                    file_size_bytes,
                )?);
            }
            tags::SAMPLES_PER_PIXEL => {
                let vals = read_tag_u64_vec(reader, &entry, byte_order, version, file_size_bytes)?;
                samples_per_pixel = single_u16(&vals, "SamplesPerPixel")?;
            }
            tags::ROWS_PER_STRIP => {
                let vals = read_tag_u64_vec(reader, &entry, byte_order, version, file_size_bytes)?;
                rows_per_strip = Some(single_u32(&vals, "RowsPerStrip")?);
            }
            tags::STRIP_BYTE_COUNTS => {
                strip_byte_counts = Some(read_tag_u64_vec(
                    reader,
                    &entry,
                    byte_order,
                    version,
                    file_size_bytes,
                )?);
            }
            tags::PLANAR_CONFIGURATION => {
                let vals = read_tag_u64_vec(reader, &entry, byte_order, version, file_size_bytes)?;
                planar_configuration = Some(single_u16(&vals, "PlanarConfiguration")?);
            }
            tags::SOFTWARE => {
                software = Some(read_tag_ascii(reader, &entry, version, file_size_bytes)?);
            }
            tags::DATE_TIME => {
                date_time = Some(read_tag_ascii(reader, &entry, version, file_size_bytes)?);
            }
            tags::PREDICTOR => {
                let vals = read_tag_u64_vec(reader, &entry, byte_order, version, file_size_bytes)?;
                predictor = single_u16(&vals, "Predictor")?;
            }
            tags::SAMPLE_FORMAT => {
                let vals = read_tag_u64_vec(reader, &entry, byte_order, version, file_size_bytes)?;
                sample_format = Some(to_u16_vec(&vals, "SampleFormat")?);
            }
            tags::MODEL_TIEPOINT => {
                model_tiepoints = Some(read_tag_f64_vec(
                    reader,
                    &entry,
                    byte_order,
                    version,
                    file_size_bytes,
                )?);
            }
            tags::GEO_KEY_DIRECTORY => {
                let vals = read_tag_u64_vec(reader, &entry, byte_order, version, file_size_bytes)?;
                geo_key_directory = Some(to_u16_vec(&vals, "GeoKeyDirectoryTag")?);
            }
            tags::GEO_DOUBLE_PARAMS => {
                geo_double_params = Some(read_tag_f64_vec(
                    reader,
                    &entry,
                    byte_order,
                    version,
                    file_size_bytes,
                )?);
            }
            tags::GEO_ASCII_PARAMS => {
                geo_ascii_params = Some(read_tag_ascii(reader, &entry, version, file_size_bytes)?);
            }
            _ => {}
        }
    }

    let width = width.ok_or_else(|| S1SafeError::TiffFormat {
        reason: "missing required ImageWidth tag (256)".to_string(),
    })?;
    let height = height.ok_or_else(|| S1SafeError::TiffFormat {
        reason: "missing required ImageLength tag (257)".to_string(),
    })?;
    let bits_per_sample = bits_per_sample.ok_or_else(|| S1SafeError::TiffFormat {
        reason: "missing required BitsPerSample tag (258)".to_string(),
    })?;
    let sample_format = sample_format.ok_or_else(|| S1SafeError::TiffFormat {
        reason: "missing required SampleFormat tag (339)".to_string(),
    })?;
    let strip_offsets = strip_offsets.ok_or_else(|| S1SafeError::TiffFormat {
        reason: "missing required StripOffsets tag (273)".to_string(),
    })?;
    let strip_byte_counts = strip_byte_counts.ok_or_else(|| S1SafeError::TiffFormat {
        reason: "missing required StripByteCounts tag (279)".to_string(),
    })?;
    let rows_per_strip = rows_per_strip.unwrap_or(height);

    Ok(TiffMetadata {
        byte_order,
        version,
        width,
        height,
        bits_per_sample,
        samples_per_pixel,
        sample_format,
        compression,
        predictor,
        rows_per_strip,
        photometric_interpretation,
        planar_configuration,
        image_description,
        software,
        date_time,
        strip_offsets,
        strip_byte_counts,
        model_tiepoints,
        geo_key_directory,
        geo_double_params,
        geo_ascii_params,
        file_size_bytes,
        ifd_tag_ids,
    })
}

fn tiff_type_size(field_type: u16) -> Result<u64, S1SafeError> {
    match field_type {
        TIFF_TYPE_BYTE | TIFF_TYPE_ASCII | TIFF_TYPE_SBYTE | TIFF_TYPE_UNDEFINED => Ok(1),
        TIFF_TYPE_SHORT | TIFF_TYPE_SSHORT => Ok(2),
        TIFF_TYPE_LONG | TIFF_TYPE_SLONG | TIFF_TYPE_FLOAT => Ok(4),
        TIFF_TYPE_RATIONAL | TIFF_TYPE_SRATIONAL | TIFF_TYPE_DOUBLE | TIFF_TYPE_LONG8
        | TIFF_TYPE_SLONG8 | TIFF_TYPE_IFD8 => Ok(8),
        other => Err(S1SafeError::TiffFormat {
            reason: format!("unsupported TIFF field type {other}"),
        }),
    }
}

fn read_tag_bytes<R: Read + Seek>(
    reader: &mut R,
    field_type: u16,
    count: u64,
    inline_bytes: &[u8; 8],
    offset_value: u64,
    version: TiffVersion,
    file_size_bytes: u64,
) -> Result<Vec<u8>, S1SafeError> {
    let elem_size = tiff_type_size(field_type)?;
    let total = count
        .checked_mul(elem_size)
        .ok_or_else(|| S1SafeError::overflow("TIFF tag payload byte count"))?;
    if total > MAX_TAG_PAYLOAD_BYTES {
        return Err(S1SafeError::TiffFormat {
            reason: format!("TIFF tag payload {total} bytes exceeds limit {MAX_TAG_PAYLOAD_BYTES}"),
        });
    }
    let inline_cap = match version {
        TiffVersion::Classic => 4u64,
        TiffVersion::BigTiff => 8u64,
    };
    if total <= inline_cap {
        return Ok(inline_bytes[..total as usize].to_vec());
    }
    let end = offset_value
        .checked_add(total)
        .ok_or_else(|| S1SafeError::overflow("TIFF tag payload end offset"))?;
    if end > file_size_bytes {
        return Err(S1SafeError::TiffTruncated {
            reason: format!(
                "tag payload range [{offset_value}, {end}) exceeds file size {file_size_bytes}"
            ),
        });
    }
    reader
        .seek(SeekFrom::Start(offset_value))
        .map_err(|e| S1SafeError::io("seek TIFF tag payload", e))?;
    let mut out = vec![0u8; total as usize];
    reader
        .read_exact(&mut out)
        .map_err(|e| S1SafeError::TiffTruncated {
            reason: format!("read TIFF tag payload: {e}"),
        })?;
    Ok(out)
}

fn read_tag_u64_vec<R: Read + Seek>(
    reader: &mut R,
    entry_tag: &impl TagView,
    byte_order: TiffByteOrder,
    version: TiffVersion,
    file_size_bytes: u64,
) -> Result<Vec<u64>, S1SafeError> {
    let bytes = read_tag_bytes(
        reader,
        entry_tag.field_type(),
        entry_tag.count(),
        entry_tag.inline_bytes(),
        entry_tag.offset_value(),
        version,
        file_size_bytes,
    )?;
    let mut out = Vec::with_capacity(entry_tag.count() as usize);
    match entry_tag.field_type() {
        TIFF_TYPE_BYTE => {
            for &b in &bytes {
                out.push(u64::from(b));
            }
        }
        TIFF_TYPE_SHORT => {
            for chunk in bytes.as_chunks::<2>().0 {
                out.push(u64::from(read_u16(chunk, byte_order)));
            }
        }
        TIFF_TYPE_LONG => {
            for chunk in bytes.as_chunks::<4>().0 {
                out.push(u64::from(read_u32(chunk, byte_order)));
            }
        }
        TIFF_TYPE_LONG8 | TIFF_TYPE_IFD8 => {
            for chunk in bytes.as_chunks::<8>().0 {
                out.push(read_u64(chunk, byte_order));
            }
        }
        other => {
            return Err(S1SafeError::TiffFormat {
                reason: format!(
                    "unexpected integer TIFF field type {other} for tag {}",
                    entry_tag.tag()
                ),
            });
        }
    }
    Ok(out)
}

fn read_tag_f64_vec<R: Read + Seek>(
    reader: &mut R,
    entry_tag: &impl TagView,
    byte_order: TiffByteOrder,
    version: TiffVersion,
    file_size_bytes: u64,
) -> Result<Vec<f64>, S1SafeError> {
    if entry_tag.field_type() != TIFF_TYPE_DOUBLE {
        return Err(S1SafeError::TiffFormat {
            reason: format!(
                "expected DOUBLE field type for tag {}, got {}",
                entry_tag.tag(),
                entry_tag.field_type()
            ),
        });
    }
    let bytes = read_tag_bytes(
        reader,
        entry_tag.field_type(),
        entry_tag.count(),
        entry_tag.inline_bytes(),
        entry_tag.offset_value(),
        version,
        file_size_bytes,
    )?;
    let mut out = Vec::with_capacity(entry_tag.count() as usize);
    for chunk in bytes.as_chunks::<8>().0 {
        out.push(match byte_order {
            TiffByteOrder::LittleEndian => f64::from_le_bytes(*chunk),
            TiffByteOrder::BigEndian => f64::from_be_bytes(*chunk),
        });
    }
    Ok(out)
}

fn read_tag_ascii<R: Read + Seek>(
    reader: &mut R,
    entry_tag: &impl TagView,
    version: TiffVersion,
    file_size_bytes: u64,
) -> Result<String, S1SafeError> {
    let bytes = read_tag_bytes(
        reader,
        entry_tag.field_type(),
        entry_tag.count(),
        entry_tag.inline_bytes(),
        entry_tag.offset_value(),
        version,
        file_size_bytes,
    )?;
    let trimmed = bytes.split(|&b| b == 0).next().unwrap_or(&bytes);
    Ok(String::from_utf8_lossy(trimmed).into_owned())
}

trait TagView {
    fn tag(&self) -> u16;
    fn field_type(&self) -> u16;
    fn count(&self) -> u64;
    fn inline_bytes(&self) -> &[u8; 8];
    fn offset_value(&self) -> u64;
}

impl TagView for RawEntry {
    fn tag(&self) -> u16 {
        self.tag
    }
    fn field_type(&self) -> u16 {
        self.field_type
    }
    fn count(&self) -> u64 {
        self.count
    }
    fn inline_bytes(&self) -> &[u8; 8] {
        &self.inline_bytes
    }
    fn offset_value(&self) -> u64 {
        self.offset_value
    }
}

struct RawEntry {
    tag: u16,
    field_type: u16,
    count: u64,
    inline_bytes: [u8; 8],
    offset_value: u64,
}

fn single_u32(vals: &[u64], name: &str) -> Result<u32, S1SafeError> {
    if vals.len() != 1 {
        return Err(S1SafeError::TiffFormat {
            reason: format!("expected 1 value for {name}, got {}", vals.len()),
        });
    }
    u32::try_from(vals[0]).map_err(|_| S1SafeError::TiffFormat {
        reason: format!("{name} value {} exceeds u32", vals[0]),
    })
}

fn single_u16(vals: &[u64], name: &str) -> Result<u16, S1SafeError> {
    if vals.len() != 1 {
        return Err(S1SafeError::TiffFormat {
            reason: format!("expected 1 value for {name}, got {}", vals.len()),
        });
    }
    u16::try_from(vals[0]).map_err(|_| S1SafeError::TiffFormat {
        reason: format!("{name} value {} exceeds u16", vals[0]),
    })
}

fn to_u16_vec(vals: &[u64], name: &str) -> Result<Vec<u16>, S1SafeError> {
    vals.iter()
        .map(|&v| {
            u16::try_from(v).map_err(|_| S1SafeError::TiffFormat {
                reason: format!("{name} element {v} exceeds u16"),
            })
        })
        .collect()
}

fn read_u16(b: &[u8], bo: TiffByteOrder) -> u16 {
    let arr = [b[0], b[1]];
    match bo {
        TiffByteOrder::LittleEndian => u16::from_le_bytes(arr),
        TiffByteOrder::BigEndian => u16::from_be_bytes(arr),
    }
}

fn read_u32(b: &[u8], bo: TiffByteOrder) -> u32 {
    let arr = [b[0], b[1], b[2], b[3]];
    match bo {
        TiffByteOrder::LittleEndian => u32::from_le_bytes(arr),
        TiffByteOrder::BigEndian => u32::from_be_bytes(arr),
    }
}

fn read_u64(b: &[u8], bo: TiffByteOrder) -> u64 {
    let arr = [b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]];
    match bo {
        TiffByteOrder::LittleEndian => u64::from_le_bytes(arr),
        TiffByteOrder::BigEndian => u64::from_be_bytes(arr),
    }
}

// ============================================================================
// Zero-Seek Streaming Uncompressed CInt16 Classic TIFF Writer
// ============================================================================

/// Standard WGS84 Geographic (EPSG:4326) GeoKeyDirectoryTag values matching ESA/ASF S1 SLC TIFFs.
pub fn default_wgs84_geo_key_directory() -> Vec<u16> {
    vec![
        1, 1, 0, 7, // KeyDirectoryVersion=1, KeyRevision=1, Minor=0, NumberOfKeys=7
        1024, 0, 1, 2, // GTModelTypeGeoKey = ModelTypeGeographic
        1025, 0, 1, 1, // GTRasterTypeGeoKey = RasterPixelIsArea
        2048, 0, 1, 4326, // GeographicTypeGeoKey = GCS_WGS_84
        2049, 34_737, 7, 0, // GeogCitationGeoKey = "WGS 84|"
        2054, 0, 1, 9102, // GeogAngularUnitsGeoKey = Angular_Degree
        2057, 34_736, 1, 1, // GeogSemiMajorAxisGeoKey -> GeoDoubleParams[1]
        2059, 34_736, 1, 0, // GeogInvFlatteningGeoKey -> GeoDoubleParams[0]
    ]
}

/// Standard WGS84 ellipsoid parameters matching `default_wgs84_geo_key_directory()`.
pub fn default_wgs84_geo_double_params() -> Vec<f64> {
    vec![298.257_223_563, 6_378_137.0]
}

/// Standard GeoAsciiParamsTag matching `default_wgs84_geo_key_directory()`.
pub const DEFAULT_GEO_ASCII_PARAMS: &str = "WGS 84|";

/// Metadata header configuration for the zero-seek ESA measurement TIFF writer.
#[derive(Debug, Clone, PartialEq)]
pub struct MeasurementTiffSpec {
    pub width: u32,
    pub height: u32,
    pub image_description: String,
    pub software: String,
    pub date_time: String,
    pub model_tiepoints: Option<Vec<f64>>,
    pub geo_key_directory: Vec<u16>,
    pub geo_double_params: Vec<f64>,
    pub geo_ascii_params: String,
}

impl MeasurementTiffSpec {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            image_description: "Sentinel-1 IW SLC L1".to_string(),
            software: concat!("EOStage insar-s1-safe ", env!("CARGO_PKG_VERSION")).to_string(),
            date_time: "2000:01:01 00:00:00".to_string(),
            model_tiepoints: None,
            geo_key_directory: default_wgs84_geo_key_directory(),
            geo_double_params: default_wgs84_geo_double_params(),
            geo_ascii_params: DEFAULT_GEO_ASCII_PARAMS.to_string(),
        }
    }
}

/// Pre-calculated deterministic layout of a zero-seek Classic TIFF measurement file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeasurementTiffLayout {
    pub width: u32,
    pub height: u32,
    pub row_byte_count: u32,
    pub pixel_data_offset: u64,
    pub total_pixel_bytes: u64,
    pub total_file_bytes: u64,
    pub ifd_entry_count: u16,
}

/// Running Welford online statistics over valid non-zero complex `CInt16` samples.
///
/// Uses population standard deviation (`sqrt(M2 / N)`), matching ESA PSD `imageStatistics`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ImageStatistics {
    pub mean_re: f64,
    pub mean_im: f64,
    pub std_re: f64,
    pub std_im: f64,
    pub valid_sample_count: u64,
    pub total_sample_count: u64,
}

#[derive(Default)]
struct ComplexStatsAccumulator {
    valid_count: u64,
    total_count: u64,
    mean_re: f64,
    mean_im: f64,
    m2_re: f64,
    m2_im: f64,
}

impl ComplexStatsAccumulator {
    fn update_row(&mut self, row_le_cint16: &[u8]) {
        for px in row_le_cint16.as_chunks::<4>().0 {
            self.total_count += 1;
            let re = i16::from_le_bytes([px[0], px[1]]);
            let im = i16::from_le_bytes([px[2], px[3]]);
            if re == 0 && im == 0 {
                continue;
            }
            self.valid_count += 1;
            let n = self.valid_count as f64;
            let x_re = f64::from(re);
            let x_im = f64::from(im);

            let d_re = x_re - self.mean_re;
            self.mean_re += d_re / n;
            let d2_re = x_re - self.mean_re;
            self.m2_re += d_re * d2_re;

            let d_im = x_im - self.mean_im;
            self.mean_im += d_im / n;
            let d2_im = x_im - self.mean_im;
            self.m2_im += d_im * d2_im;
        }
    }

    fn finish(&self) -> ImageStatistics {
        if self.valid_count == 0 {
            return ImageStatistics {
                mean_re: 0.0,
                mean_im: 0.0,
                std_re: 0.0,
                std_im: 0.0,
                valid_sample_count: 0,
                total_sample_count: self.total_count,
            };
        }
        let n = self.valid_count as f64;
        ImageStatistics {
            mean_re: self.mean_re,
            mean_im: self.mean_im,
            std_re: (self.m2_re / n).max(0.0).sqrt(),
            std_im: (self.m2_im / n).max(0.0).sqrt(),
            valid_sample_count: self.valid_count,
            total_sample_count: self.total_count,
        }
    }
}

struct PreparedTag {
    tag: u16,
    field_type: u16,
    count: u32,
    align: usize,
    payload: Vec<u8>,
}

fn c_ascii_bytes(s: &str) -> Vec<u8> {
    let mut b = s.as_bytes().to_vec();
    if b.last() != Some(&0) {
        b.push(0);
    }
    b
}

fn build_sorted_ifd_tags(
    spec: &MeasurementTiffSpec,
    strip_offsets_placeholder: Vec<u8>,
    strip_byte_counts_bytes: Vec<u8>,
) -> Result<Vec<PreparedTag>, S1SafeError> {
    if spec.width == 0 || spec.height == 0 {
        return Err(S1SafeError::TiffFormat {
            reason: format!(
                "invalid output TIFF dimensions {}x{}",
                spec.width, spec.height
            ),
        });
    }

    let mut list = vec![
        PreparedTag {
            tag: tags::IMAGE_WIDTH,
            field_type: TIFF_TYPE_LONG,
            count: 1,
            align: 4,
            payload: spec.width.to_le_bytes().to_vec(),
        },
        PreparedTag {
            tag: tags::IMAGE_LENGTH,
            field_type: TIFF_TYPE_LONG,
            count: 1,
            align: 4,
            payload: spec.height.to_le_bytes().to_vec(),
        },
        PreparedTag {
            tag: tags::BITS_PER_SAMPLE,
            field_type: TIFF_TYPE_SHORT,
            count: 1,
            align: 2,
            payload: 32u16.to_le_bytes().to_vec(),
        },
        PreparedTag {
            tag: tags::COMPRESSION,
            field_type: TIFF_TYPE_SHORT,
            count: 1,
            align: 2,
            payload: COMPRESSION_NONE.to_le_bytes().to_vec(),
        },
        PreparedTag {
            tag: tags::PHOTOMETRIC_INTERPRETATION,
            field_type: TIFF_TYPE_SHORT,
            count: 1,
            align: 2,
            payload: 1u16.to_le_bytes().to_vec(),
        },
        {
            let b = c_ascii_bytes(&spec.image_description);
            let cnt = u32::try_from(b.len())
                .map_err(|_| S1SafeError::overflow("ImageDescription length"))?;
            PreparedTag {
                tag: tags::IMAGE_DESCRIPTION,
                field_type: TIFF_TYPE_ASCII,
                count: cnt,
                align: 1,
                payload: b,
            }
        },
        PreparedTag {
            tag: tags::STRIP_OFFSETS,
            field_type: TIFF_TYPE_LONG,
            count: spec.height,
            align: 4,
            payload: strip_offsets_placeholder,
        },
        PreparedTag {
            tag: tags::SAMPLES_PER_PIXEL,
            field_type: TIFF_TYPE_SHORT,
            count: 1,
            align: 2,
            payload: 1u16.to_le_bytes().to_vec(),
        },
        PreparedTag {
            tag: tags::ROWS_PER_STRIP,
            field_type: TIFF_TYPE_SHORT,
            count: 1,
            align: 2,
            payload: 1u16.to_le_bytes().to_vec(),
        },
        PreparedTag {
            tag: tags::STRIP_BYTE_COUNTS,
            field_type: TIFF_TYPE_LONG,
            count: spec.height,
            align: 4,
            payload: strip_byte_counts_bytes,
        },
        PreparedTag {
            tag: tags::PLANAR_CONFIGURATION,
            field_type: TIFF_TYPE_SHORT,
            count: 1,
            align: 2,
            payload: 1u16.to_le_bytes().to_vec(),
        },
        {
            let b = c_ascii_bytes(&spec.software);
            let cnt =
                u32::try_from(b.len()).map_err(|_| S1SafeError::overflow("Software length"))?;
            PreparedTag {
                tag: tags::SOFTWARE,
                field_type: TIFF_TYPE_ASCII,
                count: cnt,
                align: 1,
                payload: b,
            }
        },
        {
            let b = c_ascii_bytes(&spec.date_time);
            let cnt =
                u32::try_from(b.len()).map_err(|_| S1SafeError::overflow("DateTime length"))?;
            PreparedTag {
                tag: tags::DATE_TIME,
                field_type: TIFF_TYPE_ASCII,
                count: cnt,
                align: 1,
                payload: b,
            }
        },
        PreparedTag {
            tag: tags::SAMPLE_FORMAT,
            field_type: TIFF_TYPE_SHORT,
            count: 1,
            align: 2,
            payload: SAMPLE_FORMAT_COMPLEX_INT.to_le_bytes().to_vec(),
        },
    ];

    if let Some(tiepoints) = &spec.model_tiepoints {
        if !tiepoints.is_empty() {
            if tiepoints.len() % 6 != 0 {
                return Err(S1SafeError::TiffFormat {
                    reason: format!(
                        "ModelTiepointTag length {} must be a multiple of 6",
                        tiepoints.len()
                    ),
                });
            }
            let mut payload = Vec::with_capacity(tiepoints.len() * 8);
            for &v in tiepoints {
                payload.extend_from_slice(&v.to_le_bytes());
            }
            let cnt = u32::try_from(tiepoints.len())
                .map_err(|_| S1SafeError::overflow("ModelTiepointTag length"))?;
            list.push(PreparedTag {
                tag: tags::MODEL_TIEPOINT,
                field_type: TIFF_TYPE_DOUBLE,
                count: cnt,
                align: 8,
                payload,
            });
        }
    }

    if !spec.geo_key_directory.is_empty() {
        let mut payload = Vec::with_capacity(spec.geo_key_directory.len() * 2);
        for &v in &spec.geo_key_directory {
            payload.extend_from_slice(&v.to_le_bytes());
        }
        let cnt = u32::try_from(spec.geo_key_directory.len())
            .map_err(|_| S1SafeError::overflow("GeoKeyDirectoryTag length"))?;
        list.push(PreparedTag {
            tag: tags::GEO_KEY_DIRECTORY,
            field_type: TIFF_TYPE_SHORT,
            count: cnt,
            align: 2,
            payload,
        });
    }

    if !spec.geo_double_params.is_empty() {
        let mut payload = Vec::with_capacity(spec.geo_double_params.len() * 8);
        for &v in &spec.geo_double_params {
            payload.extend_from_slice(&v.to_le_bytes());
        }
        let cnt = u32::try_from(spec.geo_double_params.len())
            .map_err(|_| S1SafeError::overflow("GeoDoubleParamsTag length"))?;
        list.push(PreparedTag {
            tag: tags::GEO_DOUBLE_PARAMS,
            field_type: TIFF_TYPE_DOUBLE,
            count: cnt,
            align: 8,
            payload,
        });
    }

    if !spec.geo_ascii_params.is_empty() {
        let b = c_ascii_bytes(&spec.geo_ascii_params);
        let cnt = u32::try_from(b.len())
            .map_err(|_| S1SafeError::overflow("GeoAsciiParamsTag length"))?;
        list.push(PreparedTag {
            tag: tags::GEO_ASCII_PARAMS,
            field_type: TIFF_TYPE_ASCII,
            count: cnt,
            align: 1,
            payload: b,
        });
    }

    list.sort_by_key(|t| t.tag);
    Ok(list)
}

fn align_up(value: u64, align: u64) -> Result<u64, S1SafeError> {
    if align <= 1 {
        return Ok(value);
    }
    let rem = value % align;
    if rem == 0 {
        Ok(value)
    } else {
        value
            .checked_add(align - rem)
            .ok_or_else(|| S1SafeError::overflow("alignment padding"))
    }
}

/// Pre-calculates the exact deterministic Classic TIFF header/IFD/pixel layout and enforces
/// the strict `< 3.8 GiB` Classic TIFF safety guard before any file is created.
pub fn compute_measurement_tiff_layout(
    spec: &MeasurementTiffSpec,
) -> Result<MeasurementTiffLayout, S1SafeError> {
    let row_bytes_u64 = u64::from(spec.width)
        .checked_mul(4)
        .ok_or_else(|| S1SafeError::overflow("output row byte count"))?;
    let row_byte_count = u32::try_from(row_bytes_u64)
        .map_err(|_| S1SafeError::overflow("output row byte count u32"))?;
    let total_pixel_bytes = u64::from(spec.height)
        .checked_mul(row_bytes_u64)
        .ok_or_else(|| S1SafeError::overflow("output total pixel bytes"))?;

    let strip_table_bytes = usize::try_from(
        u64::from(spec.height)
            .checked_mul(4)
            .ok_or_else(|| S1SafeError::overflow("strip offset table size"))?,
    )
    .map_err(|_| S1SafeError::overflow("strip offset table size usize"))?;

    // Build tags using zero-filled placeholder buffers of exact size to calculate offsets.
    let placeholder_offsets = Vec::new();
    let placeholder_counts = Vec::new();
    let mut tags = build_sorted_ifd_tags(spec, placeholder_offsets, placeholder_counts)?;

    let ifd_entry_count =
        u16::try_from(tags.len()).map_err(|_| S1SafeError::overflow("IFD entry count"))?;
    let ifd_bytes = 2u64
        .checked_add(u64::from(ifd_entry_count) * 12)
        .and_then(|v| v.checked_add(4))
        .ok_or_else(|| S1SafeError::overflow("IFD size"))?;
    let mut cursor = 8u64
        .checked_add(ifd_bytes)
        .ok_or_else(|| S1SafeError::overflow("extended tag start offset"))?;

    for tag in &mut tags {
        let payload_len = if tag.tag == tags::STRIP_OFFSETS || tag.tag == tags::STRIP_BYTE_COUNTS {
            strip_table_bytes as u64
        } else {
            tag.payload.len() as u64
        };
        if payload_len > 4 {
            cursor = align_up(cursor, tag.align as u64)?;
            cursor = cursor
                .checked_add(payload_len)
                .ok_or_else(|| S1SafeError::overflow("extended tag cursor"))?;
        }
    }

    let pixel_data_offset = align_up(cursor, 8)?;
    let total_file_bytes =
        pixel_data_offset
            .checked_add(total_pixel_bytes)
            .ok_or(S1SafeError::BigTiffRequired {
                estimated_bytes: u64::MAX,
                limit_bytes: MAX_CLASSIC_TIFF_BYTES,
            })?;

    if total_file_bytes >= MAX_CLASSIC_TIFF_BYTES || total_file_bytes > u64::from(u32::MAX) {
        return Err(S1SafeError::BigTiffRequired {
            estimated_bytes: total_file_bytes,
            limit_bytes: MAX_CLASSIC_TIFF_BYTES,
        });
    }

    Ok(MeasurementTiffLayout {
        width: spec.width,
        height: spec.height,
        row_byte_count,
        pixel_data_offset,
        total_pixel_bytes,
        total_file_bytes,
        ifd_entry_count,
    })
}

/// Output summary produced by finishing a `MeasurementTiffWriter`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeasurementTiffSummary {
    pub layout: MeasurementTiffLayout,
    pub md5_hex: String,
    pub image_statistics: ImageStatistics,
}

/// Zero-seek streaming writer that computes exact Classic TIFF IFD tables upfront and
/// hashes the entire output file with MD5 while accumulating complex sample statistics.
pub struct MeasurementTiffWriter<W: Write> {
    inner: BufWriter<W>,
    hasher: Md5,
    layout: MeasurementTiffLayout,
    stats: ComplexStatsAccumulator,
    rows_written: u32,
}

impl<W: Write> MeasurementTiffWriter<W> {
    /// Creates a new zero-seek streaming writer, immediately emitting header, sorted IFD,
    /// extended tag payloads, and 8-byte alignment padding BEFORE row 0.
    pub fn new(writer: W, spec: &MeasurementTiffSpec) -> Result<Self, S1SafeError> {
        let layout = compute_measurement_tiff_layout(spec)?;

        let mut strip_offsets_bytes = Vec::with_capacity((spec.height as usize) * 4);
        let mut strip_byte_counts_bytes = Vec::with_capacity((spec.height as usize) * 4);
        let row_bytes_u64 = u64::from(layout.row_byte_count);
        for row in 0..spec.height {
            let off = layout.pixel_data_offset + u64::from(row) * row_bytes_u64;
            let off_u32 = u32::try_from(off).map_err(|_| S1SafeError::BigTiffRequired {
                estimated_bytes: layout.total_file_bytes,
                limit_bytes: MAX_CLASSIC_TIFF_BYTES,
            })?;
            strip_offsets_bytes.extend_from_slice(&off_u32.to_le_bytes());
            strip_byte_counts_bytes.extend_from_slice(&layout.row_byte_count.to_le_bytes());
        }

        let tags = build_sorted_ifd_tags(spec, strip_offsets_bytes, strip_byte_counts_bytes)?;
        let ifd_entry_count =
            u16::try_from(tags.len()).map_err(|_| S1SafeError::overflow("IFD entry count"))?;
        let ifd_bytes = 2u64 + u64::from(ifd_entry_count) * 12 + 4;
        let mut ext_cursor = 8u64 + ifd_bytes;

        let mut ifd_entries_buf = Vec::with_capacity(ifd_bytes as usize);
        ifd_entries_buf.extend_from_slice(&ifd_entry_count.to_le_bytes());
        let mut ext_buf = Vec::new();

        for tag in &tags {
            ifd_entries_buf.extend_from_slice(&tag.tag.to_le_bytes());
            ifd_entries_buf.extend_from_slice(&tag.field_type.to_le_bytes());
            ifd_entries_buf.extend_from_slice(&tag.count.to_le_bytes());

            if tag.payload.len() <= 4 {
                let mut inline = [0u8; 4];
                inline[..tag.payload.len()].copy_from_slice(&tag.payload);
                ifd_entries_buf.extend_from_slice(&inline);
            } else {
                let aligned = align_up(ext_cursor, tag.align as u64)?;
                let pad_len = (aligned - ext_cursor) as usize;
                if pad_len > 0 {
                    ext_buf.resize(ext_buf.len() + pad_len, 0);
                    ext_cursor = aligned;
                }
                let off_u32 =
                    u32::try_from(ext_cursor).map_err(|_| S1SafeError::BigTiffRequired {
                        estimated_bytes: layout.total_file_bytes,
                        limit_bytes: MAX_CLASSIC_TIFF_BYTES,
                    })?;
                ifd_entries_buf.extend_from_slice(&off_u32.to_le_bytes());
                ext_buf.extend_from_slice(&tag.payload);
                ext_cursor += tag.payload.len() as u64;
            }
        }
        // Next IFD offset = 0
        ifd_entries_buf.extend_from_slice(&0u32.to_le_bytes());

        let final_pad_len = (layout.pixel_data_offset - ext_cursor) as usize;
        if final_pad_len > 0 {
            ext_buf.resize(ext_buf.len() + final_pad_len, 0);
        }

        let mut this = Self {
            inner: BufWriter::with_capacity(256 * 1024, writer),
            hasher: Md5::new(),
            layout,
            stats: ComplexStatsAccumulator::default(),
            rows_written: 0,
        };

        // Classic TIFF LE header: 'II', 42, IFD offset = 8.
        let mut header = [0u8; 8];
        header[0] = b'I';
        header[1] = b'I';
        header[2..4].copy_from_slice(&42u16.to_le_bytes());
        header[4..8].copy_from_slice(&8u32.to_le_bytes());

        this.write_hashed(&header, "write TIFF header")?;
        this.write_hashed(&ifd_entries_buf, "write TIFF IFD")?;
        this.write_hashed(&ext_buf, "write TIFF extended tag values")?;

        Ok(this)
    }

    pub fn layout(&self) -> &MeasurementTiffLayout {
        &self.layout
    }

    /// Streams one row of little-endian `CInt16` pixels (`width * 4` bytes).
    pub fn write_row(&mut self, row_le_cint16: &[u8]) -> Result<(), S1SafeError> {
        if self.rows_written >= self.layout.height {
            return Err(S1SafeError::TiffFormat {
                reason: format!("attempted to write more than {} rows", self.layout.height),
            });
        }
        if row_le_cint16.len() != self.layout.row_byte_count as usize {
            return Err(S1SafeError::TiffFormat {
                reason: format!(
                    "row length mismatch: expected {} bytes, got {}",
                    self.layout.row_byte_count,
                    row_le_cint16.len()
                ),
            });
        }
        self.stats.update_row(row_le_cint16);
        self.write_hashed(row_le_cint16, "write TIFF pixel row")?;
        self.rows_written += 1;
        Ok(())
    }

    /// Flushes the underlying writer, verifies exact row count, and returns MD5 + image statistics.
    pub fn finish(mut self) -> Result<(W, MeasurementTiffSummary), S1SafeError> {
        if self.rows_written != self.layout.height {
            return Err(S1SafeError::TiffFormat {
                reason: format!(
                    "incomplete TIFF output: wrote {} rows, expected {}",
                    self.rows_written, self.layout.height
                ),
            });
        }
        self.inner
            .flush()
            .map_err(|e| S1SafeError::io("flush TIFF output", e))?;
        let writer = self.inner.into_inner().map_err(|e| {
            S1SafeError::io(
                "finalize TIFF buffered writer",
                io::Error::new(e.error().kind(), e.error().to_string()),
            )
        })?;
        let digest = self.hasher.finalize();
        let md5_hex = encode_lower_hex(&digest);
        let summary = MeasurementTiffSummary {
            layout: self.layout,
            md5_hex,
            image_statistics: self.stats.finish(),
        };
        Ok((writer, summary))
    }

    fn write_hashed(&mut self, bytes: &[u8], context: &str) -> Result<(), S1SafeError> {
        self.hasher.update(bytes);
        self.inner
            .write_all(bytes)
            .map_err(|e| S1SafeError::io(context, e))
    }
}

fn encode_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}
